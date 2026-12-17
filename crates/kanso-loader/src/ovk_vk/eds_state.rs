//! Extended dynamic state (`VK_EXT_extended_dynamic_state`) for cull mode, front face,
//! depth test/write/compare, and stencil test/op so guest pipelines are not duplicated across
//! raster/depth-stencil state permutations.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use kanso_vk::bitpack::{ovk_unpack32, ovk_unpack64};
use kanso_vk::cmd_ir::OvkReplayState;
use kanso_vk::origin::compute_front_face;
use kanso_vk::pipe::{nvn_compare_func_to_vk, nvn_cull_mode_to_vk, nvn_stencil_op_to_vk};

use crate::ovk_types::OvkSubmitCtx;
use crate::vk_ffi::{
    vkGetDeviceProcAddr, PFN_vkCmdSetCullMode, PFN_vkCmdSetDepthCompareOp, PFN_vkCmdSetDepthTestEnable,
    PFN_vkCmdSetDepthWriteEnable, PFN_vkCmdSetFrontFace, PFN_vkCmdSetStencilOp, PFN_vkCmdSetStencilTestEnable,
    VkDevice, VkDynamicState, VK_DYNAMIC_STATE_CULL_MODE, VK_DYNAMIC_STATE_DEPTH_COMPARE_OP,
    VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE, VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE, VK_DYNAMIC_STATE_FRONT_FACE,
    VK_DYNAMIC_STATE_STENCIL_OP, VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE, VK_FALSE, VK_STENCIL_FACE_BACK_BIT,
    VK_STENCIL_FACE_FRONT_BIT, VK_TRUE,
};

static EDS_DYN_AVAILABLE: AtomicBool = AtomicBool::new(false);
static FN_SET_CULL_MODE: AtomicUsize = AtomicUsize::new(0);
static FN_SET_FRONT_FACE: AtomicUsize = AtomicUsize::new(0);
static FN_SET_DEPTH_TEST_EN: AtomicUsize = AtomicUsize::new(0);
static FN_SET_DEPTH_WRITE_EN: AtomicUsize = AtomicUsize::new(0);
static FN_SET_DEPTH_CMP_OP: AtomicUsize = AtomicUsize::new(0);
static FN_SET_STENCIL_TEST_EN: AtomicUsize = AtomicUsize::new(0);
static FN_SET_STENCIL_OP: AtomicUsize = AtomicUsize::new(0);

const DYNAMIC_STATES: [VkDynamicState; 7] = [
    VK_DYNAMIC_STATE_CULL_MODE,
    VK_DYNAMIC_STATE_FRONT_FACE,
    VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE,
    VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE,
    VK_DYNAMIC_STATE_DEPTH_COMPARE_OP,
    VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE,
    VK_DYNAMIC_STATE_STENCIL_OP,
];

/// Resolves all 7 `VK_EXT_extended_dynamic_state` command-buffer setters after device creation.
///
/// # Safety
/// `dev` must be a valid `VkDevice` or null.
pub(crate) unsafe fn init_for_device(dev: VkDevice, eds_ok: bool) -> bool {
    EDS_DYN_AVAILABLE.store(false, Ordering::Release);
    for slot in [
        &FN_SET_CULL_MODE,
        &FN_SET_FRONT_FACE,
        &FN_SET_DEPTH_TEST_EN,
        &FN_SET_DEPTH_WRITE_EN,
        &FN_SET_DEPTH_CMP_OP,
        &FN_SET_STENCIL_TEST_EN,
        &FN_SET_STENCIL_OP,
    ] {
        slot.store(0, Ordering::Release);
    }
    if !eds_ok || dev.is_null() {
        return false;
    }
    let pairs: [(&AtomicUsize, &core::ffi::CStr); 7] = [
        (&FN_SET_CULL_MODE, c"vkCmdSetCullModeEXT"),
        (&FN_SET_FRONT_FACE, c"vkCmdSetFrontFaceEXT"),
        (&FN_SET_DEPTH_TEST_EN, c"vkCmdSetDepthTestEnableEXT"),
        (&FN_SET_DEPTH_WRITE_EN, c"vkCmdSetDepthWriteEnableEXT"),
        (&FN_SET_DEPTH_CMP_OP, c"vkCmdSetDepthCompareOpEXT"),
        (&FN_SET_STENCIL_TEST_EN, c"vkCmdSetStencilTestEnableEXT"),
        (&FN_SET_STENCIL_OP, c"vkCmdSetStencilOpEXT"),
    ];
    for (slot, name) in pairs {
        let Some(f) = vkGetDeviceProcAddr(dev, name.as_ptr()) else {
            return false;
        };
        slot.store(f as usize, Ordering::Release);
    }
    EDS_DYN_AVAILABLE.store(true, Ordering::Release);
    true
}

pub(crate) fn available() -> bool {
    EDS_DYN_AVAILABLE.load(Ordering::Acquire)
}

pub(crate) fn pipeline_dynamic_states() -> &'static [VkDynamicState] {
    if available() {
        &DYNAMIC_STATES
    } else {
        &[]
    }
}

/// Emits dirty-checked dynamic raster & depth-stencil states before each draw when enabled.
///
/// # Safety
/// `sc.cmd` must be a command buffer in the recording state, or null.
pub(crate) unsafe fn apply_for_draw(sc: &mut OvkSubmitCtx, st: &OvkReplayState, flip_wind: bool) {
    if !available() || sc.cmd.is_null() {
        return;
    }
    let poly_bits = st.poly & 0x7;
    if !sc.dyn_eds_set || sc.cur_eds_poly != poly_bits || sc.cur_eds_flip_wind != flip_wind {
        let cull_fn: PFN_vkCmdSetCullMode = core::mem::transmute(FN_SET_CULL_MODE.load(Ordering::Acquire));
        let ff_fn: PFN_vkCmdSetFrontFace = core::mem::transmute(FN_SET_FRONT_FACE.load(Ordering::Acquire));
        cull_fn(sc.cmd, nvn_cull_mode_to_vk(ovk_unpack32(st.poly, 0, 2)));
        ff_fn(sc.cmd, compute_front_face(ovk_unpack32(st.poly, 2, 1), flip_wind) as u32);
        sc.cur_eds_poly = poly_bits;
        sc.cur_eds_flip_wind = flip_wind;
    }
    if !sc.dyn_eds_set || sc.cur_eds_depth != st.depth_state {
        let dtest_fn: PFN_vkCmdSetDepthTestEnable = core::mem::transmute(FN_SET_DEPTH_TEST_EN.load(Ordering::Acquire));
        let dwrite_fn: PFN_vkCmdSetDepthWriteEnable =
            core::mem::transmute(FN_SET_DEPTH_WRITE_EN.load(Ordering::Acquire));
        let dcmp_fn: PFN_vkCmdSetDepthCompareOp = core::mem::transmute(FN_SET_DEPTH_CMP_OP.load(Ordering::Acquire));
        let stest_fn: PFN_vkCmdSetStencilTestEnable =
            core::mem::transmute(FN_SET_STENCIL_TEST_EN.load(Ordering::Acquire));
        let sop_fn: PFN_vkCmdSetStencilOp = core::mem::transmute(FN_SET_STENCIL_OP.load(Ordering::Acquire));

        let dtest = if ovk_unpack64(st.depth_state, 0, 1) != 0 { VK_TRUE } else { VK_FALSE };
        let dwrite = if ovk_unpack64(st.depth_state, 1, 1) != 0 { VK_TRUE } else { VK_FALSE };
        let dcmp = nvn_compare_func_to_vk(ovk_unpack64(st.depth_state, 2, 4) as u32);
        let stest = if ovk_unpack64(st.depth_state, 6, 1) != 0 { VK_TRUE } else { VK_FALSE };

        dtest_fn(sc.cmd, dtest);
        dwrite_fn(sc.cmd, dwrite);
        dcmp_fn(sc.cmd, dcmp);
        stest_fn(sc.cmd, stest);
        sop_fn(
            sc.cmd,
            VK_STENCIL_FACE_FRONT_BIT,
            nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 15, 4) as u32),
            nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 23, 4) as u32),
            nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 19, 4) as u32),
            nvn_compare_func_to_vk(ovk_unpack64(st.depth_state, 7, 4) as u32),
        );
        sop_fn(
            sc.cmd,
            VK_STENCIL_FACE_BACK_BIT,
            nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 27, 4) as u32),
            nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 35, 4) as u32),
            nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 31, 4) as u32),
            nvn_compare_func_to_vk(ovk_unpack64(st.depth_state, 11, 4) as u32),
        );
        sc.cur_eds_depth = st.depth_state;
    }
    sc.dyn_eds_set = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_dynamic_states_track_eds_availability() {
        EDS_DYN_AVAILABLE.store(false, Ordering::Release);
        assert!(pipeline_dynamic_states().is_empty());

        EDS_DYN_AVAILABLE.store(true, Ordering::Release);
        assert_eq!(
            pipeline_dynamic_states(),
            &[
                VK_DYNAMIC_STATE_CULL_MODE,
                VK_DYNAMIC_STATE_FRONT_FACE,
                VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE,
                VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE,
                VK_DYNAMIC_STATE_DEPTH_COMPARE_OP,
                VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE,
                VK_DYNAMIC_STATE_STENCIL_OP,
            ]
        );
        EDS_DYN_AVAILABLE.store(false, Ordering::Release);
    }
}
