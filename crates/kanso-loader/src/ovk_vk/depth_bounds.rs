//! The NVN depth bounds test (`nvnCommandBufferSetDepthBounds`) on Vulkan.
//!
//! In NVN the test is command buffer state, so Kanso uses Vulkan dynamic state for it:
//! `VK_DYNAMIC_STATE_DEPTH_BOUNDS` (core 1.0, needs the `depthBounds` device feature) for the range and
//! `VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE` for the on/off switch. The instance asks for Vulkan 1.2, so the
//! switch comes from VK_EXT_extended_dynamic_state: its function is found with `vkGetDeviceProcAddr`.
//!
//! One flag (the function address below) says whether the device has all of this. When it is 0, the
//! pipelines do not list the two dynamic states and replay does not record the two commands: the game's
//! depth bounds commands are then recorded and kept in the replay state, but have no effect.
//!
//! Replay records the state before each draw, like the other dynamic state. A flush that begins a new
//! Vulkan command buffer in the middle of a draw records it again (see `reapply_after_begin`).

use core::sync::atomic::{AtomicUsize, Ordering};

use kanso_vk::cmd_ir::OvkReplayState;

use crate::ovk_types::OvkSubmitCtx;
use crate::vk_ffi::{
    vkCmdSetDepthBounds, vkGetDeviceProcAddr, PFN_vkCmdSetDepthBoundsTestEnable, VkCommandBuffer,
    VkDevice, VkDynamicState, VK_DYNAMIC_STATE_DEPTH_BOUNDS,
    VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE, VK_FALSE, VK_TRUE,
};

/// The address of `vkCmdSetDepthBoundsTestEnableEXT`, or 0 when the device cannot do the depth bounds test.
/// Set once at device creation; read by the pipeline and replay code.
static SET_TEST_ENABLE: AtomicUsize = AtomicUsize::new(0);

/// The dynamic states that every guest graphics pipeline lists when the test is available.
const DYNAMIC_STATES: [VkDynamicState; 2] = [
    VK_DYNAMIC_STATE_DEPTH_BOUNDS,
    VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE,
];

/// The depth bounds state recorded into a command buffer: test on or off, min, max.
pub(crate) type DepthBounds = (bool, f32, f32);

/// The state of a new command buffer before the game sets anything: test off, range `0.0..1.0`.
pub(crate) const DEPTH_BOUNDS_OFF: DepthBounds = (false, 0.0, 1.0);

/// Why the depth bounds test is not available, for the one log line at device creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Missing {
    /// The physical device does not report the `depthBounds` feature.
    Feature,
    /// The device does not have VK_EXT_extended_dynamic_state (or its feature).
    ExtendedDynamicState,
    /// `vkGetDeviceProcAddr` gave no `vkCmdSetDepthBoundsTestEnableEXT`.
    Function,
}

impl Missing {
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Missing::Feature => "the GPU does not report the depthBounds feature",
            Missing::ExtendedDynamicState => "VK_EXT_extended_dynamic_state is not available",
            Missing::Function => "vkCmdSetDepthBoundsTestEnableEXT was not found",
        }
    }
}

/// Finds the functions after the device is created. `feature` is the `depthBounds` feature as the device was
/// created with it, `eds` whether VK_EXT_extended_dynamic_state was enabled. Returns why the test is not
/// available, or `None` when it is. The caller logs the reason once.
///
/// # Safety
/// `dev` must be a valid device or null.
pub(crate) unsafe fn init_for_device(dev: VkDevice, feature: bool, eds: bool) -> Option<Missing> {
    SET_TEST_ENABLE.store(0, Ordering::Release);
    if !feature {
        return Some(Missing::Feature);
    }
    if !eds {
        return Some(Missing::ExtendedDynamicState);
    }
    if dev.is_null() {
        return Some(Missing::Function);
    }
    match vkGetDeviceProcAddr(dev, c"vkCmdSetDepthBoundsTestEnableEXT".as_ptr()) {
        Some(f) => {
            SET_TEST_ENABLE.store(f as usize, Ordering::Release);
            None
        }
        None => Some(Missing::Function),
    }
}

/// Whether the device can do the depth bounds test.
pub(crate) fn available() -> bool {
    SET_TEST_ENABLE.load(Ordering::Acquire) != 0
}

/// The extra dynamic states for a guest graphics pipeline: both depth bounds states, or none when the device
/// cannot do the test.
pub(crate) fn pipeline_dynamic_states() -> &'static [VkDynamicState] {
    if available() {
        &DYNAMIC_STATES
    } else {
        &[]
    }
}

/// Makes the range valid for `vkCmdSetDepthBounds`: without VK_EXT_depth_range_unrestricted both values must
/// be in `0.0..=1.0`. A NaN becomes the end of the full range, so the test then keeps everything.
pub(crate) fn clamp_bounds(min: f32, max: f32) -> (f32, f32) {
    let lo = if min.is_nan() {
        0.0
    } else {
        min.clamp(0.0, 1.0)
    };
    let hi = if max.is_nan() {
        1.0
    } else {
        max.clamp(0.0, 1.0)
    };
    (lo, hi)
}

/// The state that replay must record for the game's state `st`.
pub(crate) fn wanted(st: &OvkReplayState) -> DepthBounds {
    if !st.depth_bounds_enable {
        return DEPTH_BOUNDS_OFF;
    }
    let (lo, hi) = clamp_bounds(st.depth_bounds_min, st.depth_bounds_max);
    (true, lo, hi)
}

/// Records `db` into `cmd`. Does nothing when the test is not available.
unsafe fn record(cmd: VkCommandBuffer, db: DepthBounds) {
    let addr = SET_TEST_ENABLE.load(Ordering::Acquire);
    if addr == 0 || cmd.is_null() {
        return;
    }
    // SAFETY: `addr` is the non-null address that vkGetDeviceProcAddr gave for this function.
    let set_enable: PFN_vkCmdSetDepthBoundsTestEnable = core::mem::transmute(addr);
    set_enable(cmd, if db.0 { VK_TRUE } else { VK_FALSE });
    vkCmdSetDepthBounds(cmd, db.1, db.2);
}

/// Records the game's depth bounds state into the current command buffer, before a draw, and keeps it in
/// `sc` so that a new command buffer after a flush gets it too. Takes no lock.
///
/// # Safety
/// `sc.cmd` must be a command buffer in the recording state, or null.
pub(crate) unsafe fn apply_for_draw(sc: &mut OvkSubmitCtx, st: &OvkReplayState) {
    if !available() {
        return;
    }
    let db = wanted(st);
    sc.depth_bounds = Some(db);
    record(sc.cmd, db);
}

/// Records the last depth bounds state again after `flush_work_cmd_locked` began a new command buffer, so a
/// draw that was in progress during the flush does not run with unset dynamic state. Takes no lock.
///
/// # Safety
/// `sc.cmd` must be a command buffer in the recording state, or null.
pub(crate) unsafe fn reapply_after_begin(sc: &OvkSubmitCtx) {
    if let Some(db) = sc.depth_bounds {
        record(sc.cmd, db);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_valid_ranges_and_fixes_bad_ones() {
        assert_eq!(clamp_bounds(0.25, 0.75), (0.25, 0.75));
        assert_eq!(clamp_bounds(-1.0, 2.0), (0.0, 1.0));
        assert_eq!(clamp_bounds(f32::NAN, f32::NAN), (0.0, 1.0));
        // An empty range stays empty: the test then rejects every fragment, as in NVN.
        assert_eq!(clamp_bounds(0.8, 0.2), (0.8, 0.2));
    }

    #[test]
    fn wanted_state_follows_the_replay_state() {
        let mut st = OvkReplayState::new();
        assert_eq!(wanted(&st), DEPTH_BOUNDS_OFF);
        st.depth_bounds_min = 0.1;
        st.depth_bounds_max = 0.9;
        // The range is kept in the state but not used while the test is off.
        assert_eq!(wanted(&st), DEPTH_BOUNDS_OFF);
        st.depth_bounds_enable = true;
        assert_eq!(wanted(&st), (true, 0.1, 0.9));
        st.depth_bounds_max = 3.0;
        assert_eq!(wanted(&st), (true, 0.1, 1.0));
    }

    #[test]
    fn unavailable_device_lists_no_dynamic_state_and_records_nothing() {
        // Host stubs: no device, so init reports what is missing and the flag stays off.
        unsafe {
            assert_eq!(
                init_for_device(core::ptr::null_mut(), false, true),
                Some(Missing::Feature)
            );
            assert_eq!(
                init_for_device(core::ptr::null_mut(), true, false),
                Some(Missing::ExtendedDynamicState)
            );
            assert_eq!(
                init_for_device(core::ptr::null_mut(), true, true),
                Some(Missing::Function)
            );
        }
        assert!(!available());
        assert!(pipeline_dynamic_states().is_empty());

        let mut sc = OvkSubmitCtx::default();
        let mut st = OvkReplayState::new();
        st.depth_bounds_enable = true;
        unsafe { apply_for_draw(&mut sc, &st) };
        assert_eq!(sc.depth_bounds, None);
    }
}
