#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

use kanso_vk::cmd_ir::{
    chunk_ubo_updates, decode_rec_handle, make_rec_handle, map_nvn_stage_slot, OvkCmd,
    OVK_MAX_COLOR_TARGETS, OVK_MAX_IMG_BINDS, OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_SSBOS,
    OVK_MAX_TEX_BINDS, OVK_MAX_UBOS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS,
};
use kanso_vk::nvn_shadow::{
    NvnCopyRegion, NvnTexViewShadow, OVK_VIEW_HAS_LAYERS, OVK_VIEW_HAS_LEVELS,
};
use kanso_vk::origin::align_cmd_block_4_to_8;
use kanso_vk::target_layers::recorded_target_layer;

use crate::ovk_nvn::{ovk_find_cb, ovk_find_samp_pool, ovk_find_tex_pool, NVN_TABLES};
use crate::ovk_types::{OunceCmdBuf, RecordedCmdBatch};
use crate::shims::core::log_rust;

#[repr(C)]
#[derive(Clone, Copy)]
struct NvnBufRange {
    addr: u64,
    size: u64,
}

unsafe fn find_or_alloc_cb(cb_obj: *mut c_void) -> *mut OunceCmdBuf {
    let key = cb_obj as usize as u64;
    {
        let mut tbl = NVN_TABLES.lock();
        if let Some(c) = tbl
            .cmdbufs
            .iter_mut()
            .find(|c| c.in_use && c.key_obj == key)
        {
            return &mut **c as *mut OunceCmdBuf;
        }
    }
    let guard = crate::shims::core::kanso_shims_tls_enter();
    let ptr = {
        let mut tbl = NVN_TABLES.lock();
        if let Some(c) = tbl
            .cmdbufs
            .iter_mut()
            .find(|c| c.in_use && c.key_obj == key)
        {
            &mut **c as *mut OunceCmdBuf
        } else if let Some(free_slot) = tbl.cmdbufs.iter_mut().find(|c| !c.in_use) {
            *free_slot.as_mut() = OunceCmdBuf::default();
            free_slot.in_use = true;
            free_slot.key_obj = key;
            &mut **free_slot as *mut OunceCmdBuf
        } else {
            let mut boxed = Box::new(OunceCmdBuf::default());
            boxed.in_use = true;
            boxed.key_obj = key;
            let ptr = &mut *boxed as *mut OunceCmdBuf;
            tbl.cmdbufs.push(boxed);
            ptr
        }
    };
    crate::shims::core::kanso_shims_tls_exit(guard);
    ptr
}

unsafe fn cb_push_cmd(cb_obj: *mut c_void, cmd: OvkCmd) {
    let c = find_or_alloc_cb(cb_obj);
    if !c.is_null() {
        (*c).cmds.push(cmd);
    }
}

unsafe fn cb_adjust_tex_handle(c: *const OunceCmdBuf, h: u64) -> u64 {
    let tb = if c.is_null() { 0 } else { (*c).tex_pool_base };
    let sb = if c.is_null() { 0 } else { (*c).samp_pool_base };
    let tid = ((h & 0xF_FFFF) as u32).wrapping_add(tb);
    let sid = (((h >> 20) & 0xFFF) as u32).wrapping_add(sb);
    (tid as u64) | ((sid as u64) << 32)
}

pub(crate) fn resolve_recorded_cmds(handle: u64) -> Option<Vec<OvkCmd>> {
    let guard = unsafe { crate::shims::core::kanso_shims_tls_enter() };
    let res = if let Some(slot) = decode_rec_handle(handle) {
        let tbl = NVN_TABLES.lock();
        tbl.recorded_batches.get(&slot).map(|b| b.cmds.clone())
    } else {
        let cb = unsafe { ovk_find_cb(handle as usize as *const c_void) };
        if cb.is_null() {
            None
        } else {
            Some(unsafe { (*cb).cmds.clone() })
        }
    };
    unsafe { crate::shims::core::kanso_shims_tls_exit(guard) };
    res
}

unsafe extern "C" fn ovk_nvnCbInit(cb: *mut c_void, _dev: *mut c_void) -> i32 {
    static FIRST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !FIRST.swap(true, core::sync::atomic::Ordering::Relaxed) {
        log_rust(format_args!(
            "[ouncevk] first nvnCommandBufferInitialize cb={:p}",
            cb
        ));
    }
    if find_or_alloc_cb(cb).is_null() {
        0
    } else {
        1
    }
}

unsafe extern "C" fn ovk_nvnCbFinalize(cb: *mut c_void) {
    let key = cb as usize as u64;
    let guard = crate::shims::core::kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        tbl.recorded_batches.retain(|_, b| b.owner_cb != key);
        if let Some(c) = tbl
            .cmdbufs
            .iter_mut()
            .find(|c| c.in_use && c.key_obj == key)
        {
            c.cmds.clear();
            c.in_use = false;
        }
    }
    crate::shims::core::kanso_shims_tls_exit(guard);
}

unsafe extern "C" fn ovk_nvnCbBegin(cb: *mut c_void) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).cmds.clear();
        (*c).recording = true;
        (*c).copy_row_stride = 0;
        (*c).copy_image_stride = 0;
        (*c).has_clear = false;
    }
}

unsafe extern "C" fn ovk_nvnCbEnd(cb: *mut c_void) -> u64 {
    let c = find_or_alloc_cb(cb);
    if c.is_null() {
        return cb as usize as u64;
    }
    (*c).recording = false;
    let guard = crate::shims::core::kanso_shims_tls_enter();
    let id = {
        let cmds = (*c).cmds.clone();
        let owner_cb = (*c).key_obj;
        let mut tbl = NVN_TABLES.lock();
        let id = tbl.next_rec_id;
        tbl.next_rec_id = tbl.next_rec_id.wrapping_add(1).max(1);
        tbl.recorded_batches
            .insert(id, RecordedCmdBatch { owner_cb, cmds });
        id
    };
    crate::shims::core::kanso_shims_tls_exit(guard);
    make_rec_handle(id)
}

unsafe extern "C" fn ovk_nvnCbIsRecording(cb: *const c_void) -> i32 {
    let c = ovk_find_cb(cb);
    if !c.is_null() && (*c).recording {
        1
    } else {
        0
    }
}

unsafe extern "C" fn ovk_nvnCbCallCommands(cb: *mut c_void, n_handles: i32, handles: *const u64) {
    if handles.is_null() || n_handles <= 0 {
        return;
    }
    for i in 0..(n_handles as usize) {
        if let Some(src) = resolve_recorded_cmds(*handles.add(i)) {
            for cmd in src {
                cb_push_cmd(cb, cmd);
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnCbSetTexturePool(cb: *mut c_void, tp: *const c_void) {
    let c = find_or_alloc_cb(cb);
    let p = ovk_find_tex_pool(tp);
    if !c.is_null() {
        (*c).tex_pool_base = if p.is_null() { 0 } else { (*p).base_slot };
    }
}

unsafe extern "C" fn ovk_nvnCbSetSamplerPool(cb: *mut c_void, sp: *const c_void) {
    let c = find_or_alloc_cb(cb);
    let p = ovk_find_samp_pool(sp);
    if !c.is_null() {
        (*c).samp_pool_base = if p.is_null() { 0 } else { (*p).base_slot };
    }
}

unsafe extern "C" fn ovk_nvnCbSetRenderTargets(
    cb: *mut c_void,
    n: i32,
    colors: *const *mut c_void,
    views: *const *const NvnTexViewShadow,
    depth: *mut c_void,
    dview: *const NvnTexViewShadow,
) {
    let num_colors = n.clamp(0, OVK_MAX_COLOR_TARGETS as i32) as usize;
    let mut cols = [0u64; OVK_MAX_COLOR_TARGETS];
    let mut color_mips = [0u8; OVK_MAX_COLOR_TARGETS];
    let mut color_layers = [0u16; OVK_MAX_COLOR_TARGETS];
    if !colors.is_null() {
        for (c, &src) in core::slice::from_raw_parts(colors, num_colors)
            .iter()
            .enumerate()
        {
            cols[c] = src as usize as u64;
            // A target without a view, or with a view that selects no layers, has all layers of its texture.
            color_layers[c] = recorded_target_layer(None);
            if !views.is_null() {
                let vp = *views.add(c);
                if !vp.is_null() {
                    let v = &*vp;
                    if (v.flags & OVK_VIEW_HAS_LEVELS) != 0 {
                        color_mips[c] = v.min_level;
                    }
                    if (v.flags & OVK_VIEW_HAS_LAYERS) != 0 {
                        color_layers[c] = recorded_target_layer(Some((v.min_layer, v.num_layers)));
                    }
                }
            }
        }
    }
    let (depth_mip, depth_layer) = if !dview.is_null() {
        let dv = &*dview;
        (
            if (dv.flags & OVK_VIEW_HAS_LEVELS) != 0 {
                dv.min_level
            } else {
                0
            },
            if (dv.flags & OVK_VIEW_HAS_LAYERS) != 0 {
                recorded_target_layer(Some((dv.min_layer, dv.num_layers)))
            } else {
                recorded_target_layer(None)
            },
        )
    } else if depth.is_null() {
        (0, 0)
    } else {
        (0, recorded_target_layer(None))
    };
    cb_push_cmd(
        cb,
        OvkCmd::SetRenderTargets {
            colors: cols,
            color_mips,
            color_layers,
            depth: depth as usize as u64,
            depth_mip,
            depth_layer,
            num_colors,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetViewport(cb: *mut c_void, x: i32, y: i32, w: i32, h: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetViewport {
            x: x as f32,
            y: y as f32,
            w: w as f32,
            h: h as f32,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetViewports(cb: *mut c_void, first: i32, n: i32, vp: *const f32) {
    if vp.is_null() || n <= 0 || first != 0 {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::SetViewport {
            x: *vp,
            y: *vp.add(1),
            w: *vp.add(2),
            h: *vp.add(3),
        },
    );
}

/// Records viewport 0's 4-`u32` `NVNviewportSwizzle` (`[x, y, z, w]`, 16 bytes per viewport;
/// `n` is the viewport count, matching `ovk_nvnCbSetViewports` / `ovk_nvnCbSetScissors`).
unsafe extern "C" fn ovk_nvnCbSetViewportSwizzles(
    cb: *mut c_void,
    first: i32,
    n: i32,
    swizzles: *const u32,
) {
    if swizzles.is_null() || n <= 0 || first != 0 {
        return;
    }
    let sw = core::ptr::read_unaligned(swizzles as *const [u32; 4]);
    cb_push_cmd(cb, OvkCmd::SetViewportSwizzles { first, swizzle: sw });
}

unsafe extern "C" fn ovk_nvnCbSetDepthRange(cb: *mut c_void, near_val: f32, far_val: f32) {
    cb_push_cmd(cb, OvkCmd::SetDepthRange { near_val, far_val });
}

unsafe extern "C" fn ovk_nvnCbSetDepthRanges(
    cb: *mut c_void,
    first: i32,
    n: i32,
    ranges: *const f32,
) {
    if ranges.is_null() || n <= 0 || first != 0 {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::SetDepthRange {
            near_val: *ranges,
            far_val: *ranges.add(1),
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetScissor(cb: *mut c_void, x: i32, y: i32, w: i32, h: i32) {
    cb_push_cmd(cb, OvkCmd::SetScissor { x, y, w, h });
}

unsafe extern "C" fn ovk_nvnCbSetScissors(cb: *mut c_void, first: i32, n: i32, sc: *const i32) {
    if !sc.is_null() && n > 0 && first == 0 {
        ovk_nvnCbSetScissor(cb, *sc, *sc.add(1), *sc.add(2), *sc.add(3));
    }
}

unsafe extern "C" fn ovk_nvnCbSetBlendColor(cb: *mut c_void, rgba: *const [f32; 4]) {
    if !rgba.is_null() {
        cb_push_cmd(cb, OvkCmd::SetBlendColor { rgba: *rgba });
    }
}

unsafe extern "C" fn ovk_nvnCbSetStencilValMask(cb: *mut c_void, face: i32, mask: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetStencilValueMask {
            face,
            mask: mask as u32,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetStencilMask(cb: *mut c_void, face: i32, mask: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetStencilMask {
            face,
            mask: mask as u32,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetStencilRef(cb: *mut c_void, face: i32, stencil_ref: i32) {
    cb_push_cmd(cb, OvkCmd::SetStencilRef { face, stencil_ref });
}

unsafe extern "C" fn ovk_nvnCbSetCopyRowStride(cb: *mut c_void, s: usize) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).copy_row_stride = s as u32;
    }
}
unsafe extern "C" fn ovk_nvnCbSetCopyImgStride(cb: *mut c_void, s: usize) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).copy_image_stride = s as u32;
    }
}
unsafe extern "C" fn ovk_nvnCbGetCopyRowStride(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if c.is_null() {
        0
    } else {
        (*c).copy_row_stride as usize
    }
}
unsafe extern "C" fn ovk_nvnCbGetCopyImgStride(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if c.is_null() {
        0
    } else {
        (*c).copy_image_stride as usize
    }
}

unsafe extern "C" fn ovk_nvnCbClearColor(
    cb: *mut c_void,
    idx: i32,
    rgba: *const [f32; 4],
    mask: i32,
) {
    if rgba.is_null() {
        return;
    }
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).has_clear = true;
        (*c).clear_rgba = *rgba;
    }
    cb_push_cmd(
        cb,
        OvkCmd::ClearColor {
            idx,
            mask,
            is_int: false,
            rgba: *rgba,
            u32_val: [0; 4],
        },
    );
}

unsafe extern "C" fn ovk_nvnCbClearColori(
    cb: *mut c_void,
    idx: i32,
    val: *const [u32; 4],
    mask: i32,
) {
    if val.is_null() {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::ClearColor {
            idx,
            mask,
            is_int: true,
            rgba: [0.0; 4],
            u32_val: *val,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbClearDepthStencil(
    cb: *mut c_void,
    depth: f32,
    depth_mask: i32,
    stencil: i32,
    stencil_mask: i32,
) {
    cb_push_cmd(
        cb,
        OvkCmd::ClearDepth {
            depth,
            depth_mask: depth_mask != 0,
            stencil,
            stencil_mask: stencil_mask as u32,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbClearTex(
    cb: *mut c_void,
    tex: *const c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    rgba: *const [f32; 4],
    _mask: i32,
) {
    if tex.is_null() || rgba.is_null() {
        return;
    }
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*view).min_level as i32
    } else {
        0
    };
    cb_push_cmd(
        cb,
        OvkCmd::ClearTex {
            tex: tex as usize as u64,
            reg: if reg.is_null() {
                NvnCopyRegion::default()
            } else {
                *reg
            },
            mip_level: mip,
            is_int: false,
            rgba: *rgba,
            u32_val: [0; 4],
        },
    );
}

unsafe extern "C" fn ovk_nvnCbClearTexi(
    cb: *mut c_void,
    tex: *const c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    val: *const [u32; 4],
    _mask: i32,
) {
    if tex.is_null() || val.is_null() {
        return;
    }
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*view).min_level as i32
    } else {
        0
    };
    cb_push_cmd(
        cb,
        OvkCmd::ClearTex {
            tex: tex as usize as u64,
            reg: if reg.is_null() {
                NvnCopyRegion::default()
            } else {
                *reg
            },
            mip_level: mip,
            is_int: true,
            rgba: [0.0; 4],
            u32_val: *val,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindProgram(cb: *mut c_void, prog: *const c_void, stages: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::BindProgram {
            prog: prog as usize as u64,
            stages,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindBlendState(cb: *mut c_void, st: *const u64) {
    cb_push_cmd(
        cb,
        OvkCmd::BindBlend {
            val: if st.is_null() { 0 } else { *st },
        },
    );
}
unsafe extern "C" fn ovk_nvnCbBindColorState(cb: *mut c_void, st: *const u32) {
    cb_push_cmd(
        cb,
        OvkCmd::BindColor {
            val: if st.is_null() { 0 } else { *st },
        },
    );
}
unsafe extern "C" fn ovk_nvnCbBindChMaskState(cb: *mut c_void, st: *const u32) {
    cb_push_cmd(
        cb,
        OvkCmd::BindChMask {
            val: if st.is_null() { 0 } else { *st },
        },
    );
}
unsafe extern "C" fn ovk_nvnCbBindPolyState(cb: *mut c_void, st: *const u32) {
    cb_push_cmd(
        cb,
        OvkCmd::BindPoly {
            val: if st.is_null() { 0 } else { *st },
        },
    );
}
unsafe extern "C" fn ovk_nvnCbBindDepthState(cb: *mut c_void, st: *const u64) {
    cb_push_cmd(
        cb,
        OvkCmd::BindDepth {
            val: if st.is_null() { 0 } else { *st },
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindVtxAttribState(cb: *mut c_void, n: i32, states: *const u32) {
    let cnt = n.clamp(0, OVK_MAX_VTX_ATTRIBS as i32) as usize;
    let mut packed = [0u32; OVK_MAX_VTX_ATTRIBS];
    if !states.is_null() {
        for (dst, src) in packed
            .iter_mut()
            .zip(core::slice::from_raw_parts(states, cnt))
        {
            *dst = *src;
        }
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindVtxAttribs {
            count: cnt as u32,
            packed,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindVtxStreamState(cb: *mut c_void, n: i32, states: *const u64) {
    let cnt = n.clamp(0, OVK_MAX_VTX_STREAMS as i32) as usize;
    let mut packed = [0u64; OVK_MAX_VTX_STREAMS];
    if !states.is_null() {
        for (dst, src) in packed
            .iter_mut()
            .zip(core::slice::from_raw_parts(states, cnt))
        {
            *dst = *src;
        }
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindVtxStreams {
            count: cnt as u32,
            packed,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindVtxBuf(cb: *mut c_void, idx: i32, addr: u64, size: usize) {
    if idx < 0 || (idx as usize) >= OVK_MAX_VTX_STREAMS {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindVtxBuf {
            idx: idx as usize,
            addr,
            size: size as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindVtxBufs(
    cb: *mut c_void,
    first: i32,
    n: i32,
    ranges: *const NvnBufRange,
) {
    if ranges.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        let r = *ranges.add(i);
        ovk_nvnCbBindVtxBuf(cb, first + i as i32, r.addr, r.size as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbBindUbo(
    cb: *mut c_void,
    stage: i32,
    idx: i32,
    addr: u64,
    size: usize,
) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_UBOS {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindUbo {
            stage: s,
            slot: idx as usize,
            addr,
            size: size as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindUbos(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    ranges: *const NvnBufRange,
) {
    if ranges.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        let r = *ranges.add(i);
        ovk_nvnCbBindUbo(cb, stage, first + i as i32, r.addr, r.size as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbBindUbosDeferred(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    ranges: *const c_void,
) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if ranges.is_null() || n <= 0 {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindUboDeferred {
            stage: s,
            first,
            count: n,
            ranges_ptr: ranges as usize as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindSsbo(
    cb: *mut c_void,
    stage: i32,
    idx: i32,
    addr: u64,
    size: usize,
) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_SSBOS {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindSsbo {
            stage: s,
            slot: idx as usize,
            addr,
            size: size as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindSsbos(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    ranges: *const NvnBufRange,
) {
    if ranges.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        let r = *ranges.add(i);
        ovk_nvnCbBindSsbo(cb, stage, first + i as i32, r.addr, r.size as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbBindSsbosDeferred(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    ranges: *const c_void,
) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if ranges.is_null() || n <= 0 {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::BindSsboDeferred {
            stage: s,
            first,
            count: n,
            ranges_ptr: ranges as usize as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindTex(cb: *mut c_void, stage: i32, idx: i32, handle: u64) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_TEX_BINDS {
        return;
    }
    let c = find_or_alloc_cb(cb);
    let adj = cb_adjust_tex_handle(c, handle);
    cb_push_cmd(
        cb,
        OvkCmd::BindTex {
            stage: s,
            slot: idx as usize,
            handle: adj,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindTexs(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    handles: *const u64,
) {
    if handles.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        ovk_nvnCbBindTex(cb, stage, first + i as i32, *handles.add(i));
    }
}

unsafe extern "C" fn ovk_nvnCbBindTexsDeferred(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    handles: *const c_void,
) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if handles.is_null() || n <= 0 {
        return;
    }
    let c = find_or_alloc_cb(cb);
    let (tb, sb) = if c.is_null() {
        (0, 0)
    } else {
        ((*c).tex_pool_base, (*c).samp_pool_base)
    };
    cb_push_cmd(
        cb,
        OvkCmd::BindTexDeferred {
            stage: s,
            first,
            count: n,
            handles_ptr: handles as usize as u64,
            tex_base: tb,
            samp_base: sb,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindSepTex(cb: *mut c_void, stage: i32, idx: i32, handle: u64) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_SEP_TEX {
        return;
    }
    let c = find_or_alloc_cb(cb);
    let tb = if c.is_null() { 0 } else { (*c).tex_pool_base };
    let tid = ((handle & 0xF_FFFF) as u32).wrapping_add(tb);
    cb_push_cmd(
        cb,
        OvkCmd::BindSepTex {
            stage: s,
            slot: idx as usize,
            handle: tid as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindSepTexs(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    handles: *const u64,
) {
    if handles.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        ovk_nvnCbBindSepTex(cb, stage, first + i as i32, *handles.add(i));
    }
}

unsafe extern "C" fn ovk_nvnCbBindSepSamp(cb: *mut c_void, stage: i32, idx: i32, handle: u64) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_SEP_SAMP {
        return;
    }
    let c = find_or_alloc_cb(cb);
    let sb = if c.is_null() { 0 } else { (*c).samp_pool_base };
    let sid = (((handle >> 20) & 0xFFF) as u32).wrapping_add(sb);
    cb_push_cmd(
        cb,
        OvkCmd::BindSepSamp {
            stage: s,
            slot: idx as usize,
            handle: sid as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindSepSamps(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    handles: *const u64,
) {
    if handles.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        ovk_nvnCbBindSepSamp(cb, stage, first + i as i32, *handles.add(i));
    }
}

unsafe extern "C" fn ovk_nvnCbBindImg(cb: *mut c_void, stage: i32, idx: i32, handle: u64) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_IMG_BINDS {
        return;
    }
    let c = find_or_alloc_cb(cb);
    let tb = if c.is_null() { 0 } else { (*c).tex_pool_base };
    let tid = ((handle & 0xF_FFFF) as u32).wrapping_add(tb);
    cb_push_cmd(
        cb,
        OvkCmd::BindImg {
            stage: s,
            slot: idx as usize,
            handle: tid as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbBindImgs(
    cb: *mut c_void,
    stage: i32,
    first: i32,
    n: i32,
    handles: *const u64,
) {
    if handles.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        ovk_nvnCbBindImg(cb, stage, first + i as i32, *handles.add(i));
    }
}

unsafe extern "C" fn ovk_nvnCbDispatchCompute(cb: *mut c_void, gx: i32, gy: i32, gz: i32) {
    if gx <= 0 || gy <= 0 || gz <= 0 {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::DispatchCompute {
            gx: gx as u32,
            gy: gy as u32,
            gz: gz as u32,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDispatchComputeIndirect(cb: *mut c_void, indirect: u64) {
    cb_push_cmd(
        cb,
        OvkCmd::DispatchComputeIndirect {
            indirect_addr: indirect,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbCopyBufToTex(
    cb: *mut c_void,
    src: u64,
    dst_tex: *const c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    flags: i32,
) {
    let c = find_or_alloc_cb(cb);
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*view).min_level as i32
    } else {
        0
    };
    cb_push_cmd(
        cb,
        OvkCmd::CopyBufToTex {
            src_addr: src,
            dst_tex: dst_tex as usize as u64,
            reg: if reg.is_null() {
                NvnCopyRegion::default()
            } else {
                *reg
            },
            mip_level: mip,
            row_stride: if c.is_null() { 0 } else { (*c).copy_row_stride },
            img_stride: if c.is_null() {
                0
            } else {
                (*c).copy_image_stride
            },
            flags,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbCopyTexToTex(
    cb: *mut c_void,
    stex: *const c_void,
    sview: *const NvnTexViewShadow,
    sreg: *const NvnCopyRegion,
    dtex: *const c_void,
    dview: *const NvnTexViewShadow,
    dreg: *const NvnCopyRegion,
    flags: i32,
) {
    let src_mip = if !sview.is_null() && ((*sview).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*sview).min_level as i32
    } else {
        0
    };
    let dst_mip = if !dview.is_null() && ((*dview).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*dview).min_level as i32
    } else {
        0
    };
    cb_push_cmd(
        cb,
        OvkCmd::CopyTexToTex {
            src_tex: stex as usize as u64,
            dst_tex: dtex as usize as u64,
            src_reg: if sreg.is_null() {
                NvnCopyRegion::default()
            } else {
                *sreg
            },
            dst_reg: if dreg.is_null() {
                NvnCopyRegion::default()
            } else {
                *dreg
            },
            src_mip,
            dst_mip,
            flags,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbCopyTexToBuf(
    cb: *mut c_void,
    src_tex: *const c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    dst: u64,
    flags: i32,
) {
    let c = find_or_alloc_cb(cb);
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*view).min_level as i32
    } else {
        0
    };
    cb_push_cmd(
        cb,
        OvkCmd::CopyTexToBuf {
            src_tex: src_tex as usize as u64,
            dst_addr: dst,
            reg: if reg.is_null() {
                NvnCopyRegion::default()
            } else {
                *reg
            },
            mip_level: mip,
            row_stride: if c.is_null() { 0 } else { (*c).copy_row_stride },
            img_stride: if c.is_null() {
                0
            } else {
                (*c).copy_image_stride
            },
            flags,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbUpdateUbo(
    cb: *mut c_void,
    buf: u64,
    _buf_sz: usize,
    off: i64,
    sz: usize,
    data: *const c_void,
) {
    if data.is_null() || sz == 0 || off < 0 {
        return;
    }
    let slice = core::slice::from_raw_parts(data as *const u8, sz);
    for cmd in chunk_ubo_updates(buf, off, slice) {
        cb_push_cmd(cb, cmd);
    }
}

unsafe extern "C" fn ovk_nvnCbDrawTex(
    cb: *mut c_void,
    handle: u64,
    dst: *const [f32; 4],
    src: *const [f32; 4],
) {
    let c = find_or_alloc_cb(cb);
    let adj = cb_adjust_tex_handle(c, handle);
    cb_push_cmd(
        cb,
        OvkCmd::DrawTex {
            handle: adj,
            dst: if dst.is_null() { [0.0; 4] } else { *dst },
            src: if src.is_null() { [0.0; 4] } else { *src },
        },
    );
}

unsafe extern "C" fn ovk_nvnCbCopyBufToBuf(
    cb: *mut c_void,
    src: u64,
    dst: u64,
    size: usize,
    flags: i32,
) {
    cb_push_cmd(
        cb,
        OvkCmd::CopyBufToBuf {
            src_addr: src,
            dst_addr: dst,
            size: size as u64,
            flags,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbClearBuffer(cb: *mut c_void, addr: u64, size: usize, val: u32) {
    if addr == 0 || size == 0 {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::ClearBuf {
            addr,
            size: size as u64,
            val,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawArrays(cb: *mut c_void, mode: i32, first: i32, count: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawArrays {
            mode,
            first,
            count,
            base_inst: 0,
            inst_count: 1,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawArraysInstanced(
    cb: *mut c_void,
    mode: i32,
    first: i32,
    count: i32,
    base_inst: i32,
    inst_count: i32,
) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawArrays {
            mode,
            first,
            count,
            base_inst,
            inst_count,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawElements(
    cb: *mut c_void,
    mode: i32,
    index_type: i32,
    count: i32,
    index_addr: u64,
) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawElements {
            mode,
            index_type,
            count,
            index_addr,
            base_vertex: 0,
            base_inst: 0,
            inst_count: 1,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawElementsBaseVertex(
    cb: *mut c_void,
    mode: i32,
    index_type: i32,
    count: i32,
    index_addr: u64,
    base_vertex: i32,
) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawElements {
            mode,
            index_type,
            count,
            index_addr,
            base_vertex,
            base_inst: 0,
            inst_count: 1,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawElementsInstanced(
    cb: *mut c_void,
    mode: i32,
    index_type: i32,
    count: i32,
    index_addr: u64,
    base_vertex: i32,
    base_inst: i32,
    inst_count: i32,
) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawElements {
            mode,
            index_type,
            count,
            index_addr,
            base_vertex,
            base_inst,
            inst_count,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawArraysIndirect(cb: *mut c_void, mode: i32, indirect: u64) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawArraysIndirect {
            mode,
            indirect_addr: indirect,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDrawElementsIndirect(
    cb: *mut c_void,
    mode: i32,
    index_type: i32,
    index_buf: u64,
    indirect: u64,
) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawElementsIndirect {
            mode,
            index_type,
            index_addr: index_buf,
            indirect_addr: indirect,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetRenderEnable(cb: *mut c_void, enable: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetRenderEnable {
            enable: enable != 0,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetRenderEnableConditional(cb: *mut c_void, mode: i32, addr: u64) {
    cb_push_cmd(cb, OvkCmd::SetRenderEnableConditional { mode, addr });
}

unsafe extern "C" fn ovk_nvnCbResetCounter(cb: *mut c_void, kind: i32) {
    cb_push_cmd(cb, OvkCmd::ResetCounter { kind });
}

unsafe extern "C" fn ovk_nvnCbSetRasterizerDiscard(cb: *mut c_void, discard: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetRasterizerDiscard {
            discard: discard != 0,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetDepthClamp(cb: *mut c_void, clamp: i32) {
    cb_push_cmd(cb, OvkCmd::SetDepthClamp { enable: clamp != 0 });
}

/// `nvnCommandBufferSetDepthBounds(cmdBuf, enable, n, f)`: `enable` is an NVNboolean (one byte), `n` and `f` the
/// min and max depth that the test keeps. Only the low byte of the enable register is defined, so it is read as `u8`.
unsafe extern "C" fn ovk_nvnCbSetDepthBounds(cb: *mut c_void, enable: u8, n: f32, f: f32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetDepthBounds {
            enable: enable != 0,
            min: n,
            max: f,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetPolygonOffsetClamp(
    cb: *mut c_void,
    factor: f32,
    units: f32,
    clamp: f32,
) {
    cb_push_cmd(
        cb,
        OvkCmd::SetPolygonOffsetClamp {
            factor,
            units,
            clamp,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbSetPrimitiveRestart(cb: *mut c_void, enable: i32, index: i32) {
    cb_push_cmd(
        cb,
        OvkCmd::SetPrimitiveRestart {
            enable: enable != 0,
            index,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbDownsample(cb: *mut c_void, src: *const c_void, dst: *const c_void) {
    if src.is_null() || dst.is_null() {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::Downsample {
            src: src as usize as u64,
            dst: dst as usize as u64,
        },
    );
}

unsafe extern "C" fn ovk_nvnCbGetCmdSize(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if !c.is_null() && (*c).cmd_mem_size > 0 {
        (*c).cmd_mem_size
    } else {
        65536
    }
}
unsafe extern "C" fn ovk_nvnCbGetCtrlSize(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if !c.is_null() && (*c).ctrl_mem_size > 0 {
        (*c).ctrl_mem_size
    } else {
        65536
    }
}
unsafe extern "C" fn ovk_nvnCbGetUsed(_cb: *const c_void) -> usize {
    0
}
unsafe extern "C" fn ovk_nvnCbSetMemCb(cb: *mut c_void, f: *mut c_void) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).mem_cb = f as usize;
    }
}
unsafe extern "C" fn ovk_nvnCbSetMemCbData(cb: *mut c_void, d: *mut c_void) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).mem_cb_data = d as usize;
    }
}
unsafe extern "C" fn ovk_nvnCbGetMemCb(cb: *const c_void) -> *mut c_void {
    let c = ovk_find_cb(cb);
    if c.is_null() {
        null_mut()
    } else {
        (*c).mem_cb as *mut c_void
    }
}
unsafe extern "C" fn ovk_nvnCbGetMemCbData(cb: *const c_void) -> *mut c_void {
    let c = ovk_find_cb(cb);
    if c.is_null() {
        null_mut()
    } else {
        (*c).mem_cb_data as *mut c_void
    }
}

/// Accepts 4-byte aligned NVN command memory blocks (`sz % 4 == 0`, `align_cmd_block_4_to_8`).
unsafe extern "C" fn ovk_nvnCbAddCmdMem(
    cb: *mut c_void,
    _pool: *const c_void,
    off: i64,
    sz: usize,
) {
    if !sz.is_multiple_of(4) || (off & 3) != 0 {
        return;
    }
    let (_, aligned_len) = align_cmd_block_4_to_8(off as u64, sz as u64);
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).cmd_mem_size = (*c).cmd_mem_size.saturating_add(aligned_len as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbAddCtrlMem(cb: *mut c_void, _mem: *mut c_void, sz: usize) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).ctrl_mem_size = (*c).ctrl_mem_size.saturating_add(sz);
    }
}

/// Deferred GPU value report: recorded in command IR and landed when `VkFence` completes.
unsafe extern "C" fn ovk_nvnCbReportValue(cb: *mut c_void, val: u32, addr: u64) {
    cb_push_cmd(cb, OvkCmd::ReportValue { val, addr });
}

/// Deferred GPU counter/timestamp report: recorded in command IR and landed when `VkFence` completes.
unsafe extern "C" fn ovk_nvnCbReportCounter(cb: *mut c_void, kind: i32, addr: u64) {
    cb_push_cmd(cb, OvkCmd::ReportCounter { kind, addr });
}

unsafe extern "C" fn ovk_nvnCbNoop() {}

/// `nvnCommandBufferSignalEvent`: the event's counter gets `value` (or grows by it) when the GPU reaches this
/// point. Recorded as a value report, which lands in the pool memory when the batch's fence completes.
///
/// `location` (where in the pipeline the signal happens) and `flags` change nothing here: the value lands
/// after the whole batch.
unsafe extern "C" fn ovk_nvnCbSignalEvent(
    cb: *mut c_void,
    event: *mut crate::ovk_nvn::device::NvnEventShadow,
    mode: i32,
    _location: i32,
    _flags: i32,
    value: u32,
) {
    if let Some((val, addr)) = crate::ovk_nvn::device::event_record_gpu_signal(event, mode, value) {
        cb_push_cmd(cb, OvkCmd::ReportValue { val, addr });
    }
}

/// `nvnCommandBufferBindMultisampleState`. The loader renders with one sample per pixel, which is what a
/// state that was never set up asks for (all bytes zero; the `nvnMultisampleStateSet*` functions are not
/// there, so a game that wants more samples shows up in the list of missing calls first). A state with other
/// bytes is logged one time, as the evidence for real multisampling.
unsafe extern "C" fn ovk_nvnCbBindMultisampleState(_cb: *mut c_void, state: *const [u8; 16]) {
    static SEEN_SET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if state.is_null() || SEEN_SET.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let bytes = *state;
    if bytes.iter().any(|&b| b != 0) && !SEEN_SET.swap(true, core::sync::atomic::Ordering::Relaxed)
    {
        crate::shims::core::log_rust(format_args!(
            "[ouncevk] nvnCommandBufferBindMultisampleState: a state that is not all zero: {bytes:02x?} (multisampling is not there)"
        ));
    }
}

pub fn register_cmdbuf_procs(table: &mut BTreeMap<&'static str, usize>) {
    let entries: &[(&'static str, usize)] = &[
        (
            "nvnCommandBufferInitialize",
            ovk_nvnCbInit as *const () as usize,
        ),
        (
            "nvnCommandBufferFinalize",
            ovk_nvnCbFinalize as *const () as usize,
        ),
        (
            "nvnCommandBufferBeginRecording",
            ovk_nvnCbBegin as *const () as usize,
        ),
        (
            "nvnCommandBufferEndRecording",
            ovk_nvnCbEnd as *const () as usize,
        ),
        (
            "nvnCommandBufferIsRecording",
            ovk_nvnCbIsRecording as *const () as usize,
        ),
        (
            "nvnCommandBufferCallCommands",
            ovk_nvnCbCallCommands as *const () as usize,
        ),
        (
            "nvnCommandBufferCopyCommands",
            ovk_nvnCbCallCommands as *const () as usize,
        ),
        (
            "nvnCommandBufferSetTexturePool",
            ovk_nvnCbSetTexturePool as *const () as usize,
        ),
        (
            "nvnCommandBufferSetSamplerPool",
            ovk_nvnCbSetSamplerPool as *const () as usize,
        ),
        (
            "nvnCommandBufferSetRenderTargets",
            ovk_nvnCbSetRenderTargets as *const () as usize,
        ),
        (
            "nvnCommandBufferSetViewport",
            ovk_nvnCbSetViewport as *const () as usize,
        ),
        (
            "nvnCommandBufferSetViewports",
            ovk_nvnCbSetViewports as *const () as usize,
        ),
        (
            "nvnCommandBufferSetViewportSwizzles",
            ovk_nvnCbSetViewportSwizzles as *const () as usize,
        ),
        (
            "nvnCommandBufferSetDepthRange",
            ovk_nvnCbSetDepthRange as *const () as usize,
        ),
        (
            "nvnCommandBufferSetDepthRanges",
            ovk_nvnCbSetDepthRanges as *const () as usize,
        ),
        (
            "nvnCommandBufferSetScissor",
            ovk_nvnCbSetScissor as *const () as usize,
        ),
        (
            "nvnCommandBufferSetScissors",
            ovk_nvnCbSetScissors as *const () as usize,
        ),
        (
            "nvnCommandBufferSetBlendColor",
            ovk_nvnCbSetBlendColor as *const () as usize,
        ),
        (
            "nvnCommandBufferSetStencilValueMask",
            ovk_nvnCbSetStencilValMask as *const () as usize,
        ),
        (
            "nvnCommandBufferSetStencilMask",
            ovk_nvnCbSetStencilMask as *const () as usize,
        ),
        (
            "nvnCommandBufferSetStencilRef",
            ovk_nvnCbSetStencilRef as *const () as usize,
        ),
        (
            "nvnCommandBufferSetCopyRowStride",
            ovk_nvnCbSetCopyRowStride as *const () as usize,
        ),
        (
            "nvnCommandBufferSetCopyImageStride",
            ovk_nvnCbSetCopyImgStride as *const () as usize,
        ),
        (
            "nvnCommandBufferGetCopyRowStride",
            ovk_nvnCbGetCopyRowStride as *const () as usize,
        ),
        (
            "nvnCommandBufferGetCopyImageStride",
            ovk_nvnCbGetCopyImgStride as *const () as usize,
        ),
        (
            "nvnCommandBufferClearColor",
            ovk_nvnCbClearColor as *const () as usize,
        ),
        (
            "nvnCommandBufferClearColori",
            ovk_nvnCbClearColori as *const () as usize,
        ),
        (
            "nvnCommandBufferClearColorui",
            ovk_nvnCbClearColori as *const () as usize,
        ),
        (
            "nvnCommandBufferClearDepthStencil",
            ovk_nvnCbClearDepthStencil as *const () as usize,
        ),
        (
            "nvnCommandBufferClearTexture",
            ovk_nvnCbClearTex as *const () as usize,
        ),
        (
            "nvnCommandBufferClearTexturei",
            ovk_nvnCbClearTexi as *const () as usize,
        ),
        (
            "nvnCommandBufferClearTextureui",
            ovk_nvnCbClearTexi as *const () as usize,
        ),
        (
            "nvnCommandBufferBindProgram",
            ovk_nvnCbBindProgram as *const () as usize,
        ),
        (
            "nvnCommandBufferBindBlendState",
            ovk_nvnCbBindBlendState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindColorState",
            ovk_nvnCbBindColorState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindChannelMaskState",
            ovk_nvnCbBindChMaskState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindPolygonState",
            ovk_nvnCbBindPolyState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindDepthStencilState",
            ovk_nvnCbBindDepthState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindVertexAttribState",
            ovk_nvnCbBindVtxAttribState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindVertexStreamState",
            ovk_nvnCbBindVtxStreamState as *const () as usize,
        ),
        (
            "nvnCommandBufferBindVertexBuffer",
            ovk_nvnCbBindVtxBuf as *const () as usize,
        ),
        (
            "nvnCommandBufferBindVertexBuffers",
            ovk_nvnCbBindVtxBufs as *const () as usize,
        ),
        (
            "nvnCommandBufferBindUniformBuffer",
            ovk_nvnCbBindUbo as *const () as usize,
        ),
        (
            "nvnCommandBufferBindUniformBuffers",
            ovk_nvnCbBindUbos as *const () as usize,
        ),
        (
            "nvnCommandBufferBindUniformBuffersDeferred",
            ovk_nvnCbBindUbosDeferred as *const () as usize,
        ),
        (
            "nvnCommandBufferBindStorageBuffer",
            ovk_nvnCbBindSsbo as *const () as usize,
        ),
        (
            "nvnCommandBufferBindStorageBuffers",
            ovk_nvnCbBindSsbos as *const () as usize,
        ),
        (
            "nvnCommandBufferBindStorageBuffersDeferred",
            ovk_nvnCbBindSsbosDeferred as *const () as usize,
        ),
        (
            "nvnCommandBufferUpdateUniformBuffer",
            ovk_nvnCbUpdateUbo as *const () as usize,
        ),
        (
            "nvnCommandBufferBindTexture",
            ovk_nvnCbBindTex as *const () as usize,
        ),
        (
            "nvnCommandBufferBindTextures",
            ovk_nvnCbBindTexs as *const () as usize,
        ),
        (
            "nvnCommandBufferBindTexturesDeferred",
            ovk_nvnCbBindTexsDeferred as *const () as usize,
        ),
        (
            "nvnCommandBufferBindSeparateTexture",
            ovk_nvnCbBindSepTex as *const () as usize,
        ),
        (
            "nvnCommandBufferBindSeparateTextures",
            ovk_nvnCbBindSepTexs as *const () as usize,
        ),
        (
            "nvnCommandBufferBindSeparateSampler",
            ovk_nvnCbBindSepSamp as *const () as usize,
        ),
        (
            "nvnCommandBufferBindSeparateSamplers",
            ovk_nvnCbBindSepSamps as *const () as usize,
        ),
        (
            "nvnCommandBufferBindImage",
            ovk_nvnCbBindImg as *const () as usize,
        ),
        (
            "nvnCommandBufferBindImages",
            ovk_nvnCbBindImgs as *const () as usize,
        ),
        (
            "nvnCommandBufferDispatchCompute",
            ovk_nvnCbDispatchCompute as *const () as usize,
        ),
        (
            "nvnCommandBufferDispatchComputeIndirect",
            ovk_nvnCbDispatchComputeIndirect as *const () as usize,
        ),
        (
            "nvnCommandBufferCopyBufferToTexture",
            ovk_nvnCbCopyBufToTex as *const () as usize,
        ),
        (
            "nvnCommandBufferCopyTextureToTexture",
            ovk_nvnCbCopyTexToTex as *const () as usize,
        ),
        (
            "nvnCommandBufferCopyTextureToBuffer",
            ovk_nvnCbCopyTexToBuf as *const () as usize,
        ),
        (
            "nvnCommandBufferCopyBufferToBuffer",
            ovk_nvnCbCopyBufToBuf as *const () as usize,
        ),
        (
            "nvnCommandBufferClearBuffer",
            ovk_nvnCbClearBuffer as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawTexture",
            ovk_nvnCbDrawTex as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawArrays",
            ovk_nvnCbDrawArrays as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawArraysInstanced",
            ovk_nvnCbDrawArraysInstanced as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawArraysIndirect",
            ovk_nvnCbDrawArraysIndirect as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawElements",
            ovk_nvnCbDrawElements as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawElementsBaseVertex",
            ovk_nvnCbDrawElementsBaseVertex as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawElementsInstanced",
            ovk_nvnCbDrawElementsInstanced as *const () as usize,
        ),
        (
            "nvnCommandBufferDrawElementsIndirect",
            ovk_nvnCbDrawElementsIndirect as *const () as usize,
        ),
        (
            "nvnCommandBufferSetRenderEnable",
            ovk_nvnCbSetRenderEnable as *const () as usize,
        ),
        (
            "nvnCommandBufferSetRenderEnableConditional",
            ovk_nvnCbSetRenderEnableConditional as *const () as usize,
        ),
        (
            "nvnCommandBufferResetCounter",
            ovk_nvnCbResetCounter as *const () as usize,
        ),
        (
            "nvnCommandBufferSetRasterizerDiscard",
            ovk_nvnCbSetRasterizerDiscard as *const () as usize,
        ),
        (
            "nvnCommandBufferSetDepthClamp",
            ovk_nvnCbSetDepthClamp as *const () as usize,
        ),
        (
            "nvnCommandBufferSetDepthBounds",
            ovk_nvnCbSetDepthBounds as *const () as usize,
        ),
        (
            "nvnCommandBufferSetPolygonOffsetClamp",
            ovk_nvnCbSetPolygonOffsetClamp as *const () as usize,
        ),
        (
            "nvnCommandBufferSetPrimitiveRestart",
            ovk_nvnCbSetPrimitiveRestart as *const () as usize,
        ),
        (
            "nvnCommandBufferDownsample",
            ovk_nvnCbDownsample as *const () as usize,
        ),
        (
            "nvnCommandBufferTiledDownsample",
            ovk_nvnCbDownsample as *const () as usize,
        ),
        (
            "nvnCommandBufferSetMemoryCallback",
            ovk_nvnCbSetMemCb as *const () as usize,
        ),
        (
            "nvnCommandBufferSetMemoryCallbackData",
            ovk_nvnCbSetMemCbData as *const () as usize,
        ),
        (
            "nvnCommandBufferGetMemoryCallback",
            ovk_nvnCbGetMemCb as *const () as usize,
        ),
        (
            "nvnCommandBufferGetMemoryCallbackData",
            ovk_nvnCbGetMemCbData as *const () as usize,
        ),
        (
            "nvnCommandBufferAddCommandMemory",
            ovk_nvnCbAddCmdMem as *const () as usize,
        ),
        (
            "nvnCommandBufferAddControlMemory",
            ovk_nvnCbAddCtrlMem as *const () as usize,
        ),
        (
            "nvnCommandBufferGetCommandMemorySize",
            ovk_nvnCbGetCmdSize as *const () as usize,
        ),
        (
            "nvnCommandBufferGetControlMemorySize",
            ovk_nvnCbGetCtrlSize as *const () as usize,
        ),
        (
            "nvnCommandBufferGetCommandMemoryFree",
            ovk_nvnCbGetCmdSize as *const () as usize,
        ),
        (
            "nvnCommandBufferGetControlMemoryFree",
            ovk_nvnCbGetCtrlSize as *const () as usize,
        ),
        (
            "nvnCommandBufferGetCommandMemoryUsed",
            ovk_nvnCbGetUsed as *const () as usize,
        ),
        (
            "nvnCommandBufferGetControlMemoryUsed",
            ovk_nvnCbGetUsed as *const () as usize,
        ),
        (
            "nvnCommandBufferReportValue",
            ovk_nvnCbReportValue as *const () as usize,
        ),
        (
            "nvnCommandBufferReportCounter",
            ovk_nvnCbReportCounter as *const () as usize,
        ),
        (
            "nvnCommandBufferSignalEvent",
            ovk_nvnCbSignalEvent as *const () as usize,
        ),
        (
            "nvnCommandBufferBindMultisampleState",
            ovk_nvnCbBindMultisampleState as *const () as usize,
        ),
        // ZCull is a depth-test shortcut of the console's GPU. Saving and restoring its data has no effect on
        // the picture, and this GPU keeps no such data.
        (
            "nvnCommandBufferSaveZCullData",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferRestoreZCullData",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferBarrier",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferWaitSync",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferFenceSync",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferSetShaderScratchMemory",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferSetTiledCacheAction",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferSetTiledCacheTileSize",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferDiscardColor",
            ovk_nvnCbNoop as *const () as usize,
        ),
        (
            "nvnCommandBufferDiscardDepthStencil",
            ovk_nvnCbNoop as *const () as usize,
        ),
    ];
    for &(name, addr) in entries {
        table.insert(name, addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdbuf_add_memory_4byte_alignment_and_deferred_ir_recording() {
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, core::ptr::null_mut()), 1);

            // Reject unaligned size/offset; accept 4-byte aligned blocks
            ovk_nvnCbAddCmdMem(cb, core::ptr::null(), 0, 3);
            ovk_nvnCbAddCmdMem(cb, core::ptr::null(), 2, 64);
            assert_eq!(ovk_nvnCbGetCmdSize(cb), 65536);

            ovk_nvnCbAddCmdMem(cb, core::ptr::null(), 4, 1020);
            assert_eq!(ovk_nvnCbGetCmdSize(cb), 1016);

            ovk_nvnCbBegin(cb);
            assert_eq!(ovk_nvnCbIsRecording(cb), 1);

            let swz = [1u32, 3u32, 4u32, 6u32]; // NEGATIVE_Y on index 1
            ovk_nvnCbSetViewportSwizzles(cb, 0, 1, swz.as_ptr());
            ovk_nvnCbClearDepthStencil(cb, 1.0, 1, 0, 0xFF);
            ovk_nvnCbReportValue(cb, 0x1234, 0x8000_0000);
            ovk_nvnCbReportCounter(cb, 1, 0x8000_0010);
            let rec_h = ovk_nvnCbEnd(cb);
            assert_eq!(ovk_nvnCbIsRecording(cb), 0);

            let cmds = resolve_recorded_cmds(rec_h).expect("recorded batch present");
            assert_eq!(cmds.len(), 4);
            assert!(
                matches!(cmds[0], OvkCmd::SetViewportSwizzles { first: 0, swizzle } if swizzle == swz)
            );
            assert!(matches!(
                cmds[1],
                OvkCmd::ClearDepth {
                    depth_mask: true,
                    stencil_mask: 0xFF,
                    ..
                }
            ));
            assert!(matches!(
                cmds[2],
                OvkCmd::ReportValue {
                    val: 0x1234,
                    addr: 0x8000_0000
                }
            ));
            assert!(matches!(
                cmds[3],
                OvkCmd::ReportCounter {
                    kind: 1,
                    addr: 0x8000_0010
                }
            ));

            ovk_nvnCbFinalize(cb);
            assert!(resolve_recorded_cmds(rec_h).is_none());
        }
    }

    #[test]
    fn bind_sep_samp_decodes_bits_20_to_31_with_sampler_pool_base() {
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        let mut sp_obj = [0u8; 64];
        let sp = sp_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.samp_pools
                    .push(Box::new(crate::ovk_types::OunceDescPool {
                        in_use: true,
                        key_obj: sp as usize as u64,
                        pool: null_mut(),
                        offset: 0,
                        num_descriptors: 64,
                        base_slot: 100,
                    }));
            }
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbBegin(cb);

            // Base 0: sid = 3 and sid = 0xFFF (matching nvnDeviceGetSeparateSamplerHandle << 20)
            ovk_nvnCbBindSepSamp(cb, 0, 0, 3u64 << 20);
            ovk_nvnCbBindSepSamp(cb, 1, 1, 0xFFFu64 << 20);

            // Non-zero samp_pool_base = 100
            ovk_nvnCbSetSamplerPool(cb, sp);
            ovk_nvnCbBindSepSamp(cb, 2, 0, 3u64 << 20);

            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(cmds.len(), 3);
            assert!(matches!(
                cmds[0],
                OvkCmd::BindSepSamp {
                    stage: 0,
                    slot: 0,
                    handle: 3
                }
            ));
            assert!(matches!(
                cmds[1],
                OvkCmd::BindSepSamp {
                    stage: 1,
                    slot: 1,
                    handle: 0xFFF
                }
            ));
            assert!(matches!(
                cmds[2],
                OvkCmd::BindSepSamp {
                    stage: 3,
                    slot: 0,
                    handle: 103
                }
            ));

            ovk_nvnCbFinalize(cb);
            NVN_TABLES
                .lock()
                .samp_pools
                .retain(|p| p.key_obj != sp as usize as u64);
        }
    }

    #[test]
    fn set_render_targets_captures_views_and_depth_ranges_clear_buffer_record() {
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbBegin(cb);

            let v0 = NvnTexViewShadow {
                flags: OVK_VIEW_HAS_LEVELS | OVK_VIEW_HAS_LAYERS,
                min_level: 3,
                min_layer: 2,
                ..NvnTexViewShadow::default()
            };
            let dv = NvnTexViewShadow {
                flags: OVK_VIEW_HAS_LEVELS | OVK_VIEW_HAS_LAYERS,
                min_level: 1,
                min_layer: 4,
                ..NvnTexViewShadow::default()
            };
            let cols = [0x1000usize as *mut c_void, 0x2000usize as *mut c_void];
            let views = [&v0 as *const NvnTexViewShadow, core::ptr::null()];
            ovk_nvnCbSetRenderTargets(
                cb,
                2,
                cols.as_ptr(),
                views.as_ptr(),
                0x3000usize as *mut c_void,
                &dv,
            );

            let ranges = [0.25f32, 0.75f32];
            ovk_nvnCbSetDepthRanges(cb, 0, 1, ranges.as_ptr());
            ovk_nvnCbClearBuffer(cb, 0x1_0000_0000, 256, 0xDEAD_BEEF);

            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(cmds.len(), 3);
            match cmds[0] {
                OvkCmd::SetRenderTargets {
                    colors,
                    color_mips,
                    color_layers,
                    depth,
                    depth_mip,
                    depth_layer,
                    num_colors,
                } => {
                    assert_eq!(num_colors, 2);
                    assert_eq!(colors[0], 0x1000);
                    assert_eq!(colors[1], 0x2000);
                    assert_eq!(color_mips[0], 3);
                    assert_eq!(color_layers[0], 2);
                    assert_eq!(color_mips[1], 0);
                    // The second colour target has no view: all layers of its texture.
                    assert_eq!(color_layers[1], kanso_vk::target_layers::ALL_LAYERS);
                    assert_eq!(color_layers[2], 0);
                    assert_eq!(depth, 0x3000);
                    assert_eq!(depth_mip, 1);
                    assert_eq!(depth_layer, 4);
                }
                _ => panic!("expected SetRenderTargets"),
            }
            assert!(
                matches!(cmds[1], OvkCmd::SetDepthRange { near_val, far_val } if near_val == 0.25 && far_val == 0.75)
            );
            assert!(matches!(
                cmds[2],
                OvkCmd::ClearBuf {
                    addr: 0x1_0000_0000,
                    size: 256,
                    val: 0xDEAD_BEEF
                }
            ));

            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn sep_tex_and_samp_slots_up_to_127_and_new_nvn_commands_record() {
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbBegin(cb);

            ovk_nvnCbBindSepTex(cb, 1, 127, 42);
            ovk_nvnCbBindSepTex(cb, 1, 128, 43); // out of bounds, dropped
            ovk_nvnCbBindSepSamp(cb, 1, 127, 7u64 << 20);
            ovk_nvnCbBindSepSamp(cb, 1, 128, 8u64 << 20); // out of bounds, dropped

            ovk_nvnCbDrawArraysIndirect(cb, 4, 0x1_0000_0000);
            ovk_nvnCbDrawElementsIndirect(cb, 4, 2, 0x1_0000_0100, 0x1_0000_0200);
            ovk_nvnCbDispatchComputeIndirect(cb, 0x1_0000_0300);
            ovk_nvnCbSetRenderEnable(cb, 0);
            ovk_nvnCbSetRenderEnableConditional(cb, 1, 0x1_0000_0400);
            ovk_nvnCbResetCounter(cb, 2);
            ovk_nvnCbSetRasterizerDiscard(cb, 1);
            ovk_nvnCbSetDepthClamp(cb, 1);
            ovk_nvnCbSetPolygonOffsetClamp(cb, 1.25, -2.5, 0.5);
            ovk_nvnCbSetPrimitiveRestart(cb, 1, -1);
            ovk_nvnCbDownsample(
                cb,
                0x2000usize as *const c_void,
                0x3000usize as *const c_void,
            );

            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(cmds.len(), 13);
            assert!(matches!(
                cmds[0],
                OvkCmd::BindSepTex {
                    stage: 1,
                    slot: 127,
                    handle: 42
                }
            ));
            assert!(matches!(
                cmds[1],
                OvkCmd::BindSepSamp {
                    stage: 1,
                    slot: 127,
                    handle: 7
                }
            ));
            assert!(matches!(
                cmds[2],
                OvkCmd::DrawArraysIndirect {
                    mode: 4,
                    indirect_addr: 0x1_0000_0000
                }
            ));
            assert!(matches!(
                cmds[3],
                OvkCmd::DrawElementsIndirect {
                    mode: 4,
                    index_type: 2,
                    index_addr: 0x1_0000_0100,
                    indirect_addr: 0x1_0000_0200,
                }
            ));
            assert!(matches!(
                cmds[4],
                OvkCmd::DispatchComputeIndirect {
                    indirect_addr: 0x1_0000_0300
                }
            ));
            assert!(matches!(cmds[5], OvkCmd::SetRenderEnable { enable: false }));
            assert!(matches!(
                cmds[6],
                OvkCmd::SetRenderEnableConditional {
                    mode: 1,
                    addr: 0x1_0000_0400
                }
            ));
            assert!(matches!(cmds[7], OvkCmd::ResetCounter { kind: 2 }));
            assert!(matches!(
                cmds[8],
                OvkCmd::SetRasterizerDiscard { discard: true }
            ));
            assert!(matches!(cmds[9], OvkCmd::SetDepthClamp { enable: true }));
            assert!(matches!(
                cmds[10],
                OvkCmd::SetPolygonOffsetClamp {
                    factor: 1.25,
                    units: -2.5,
                    clamp: 0.5
                }
            ));
            assert!(matches!(
                cmds[11],
                OvkCmd::SetPrimitiveRestart {
                    enable: true,
                    index: -1
                }
            ));
            assert!(matches!(
                cmds[12],
                OvkCmd::Downsample {
                    src: 0x2000,
                    dst: 0x3000
                }
            ));

            ovk_nvnCbFinalize(cb);

            let mut table = BTreeMap::new();
            register_cmdbuf_procs(&mut table);
            assert_eq!(
                table.get("nvnCommandBufferDownsample").copied(),
                table.get("nvnCommandBufferTiledDownsample").copied()
            );
            assert!(table.contains_key("nvnCommandBufferDrawArraysIndirect"));
            assert!(table.contains_key("nvnCommandBufferDrawElementsIndirect"));
            assert!(table.contains_key("nvnCommandBufferDispatchComputeIndirect"));
            assert!(table.contains_key("nvnCommandBufferSetRenderEnable"));
            assert!(table.contains_key("nvnCommandBufferSetRenderEnableConditional"));
            assert!(table.contains_key("nvnCommandBufferResetCounter"));
            assert!(table.contains_key("nvnCommandBufferSetRasterizerDiscard"));
            assert!(table.contains_key("nvnCommandBufferSetDepthClamp"));
            assert!(table.contains_key("nvnCommandBufferSetPolygonOffsetClamp"));
            assert!(table.contains_key("nvnCommandBufferSetPrimitiveRestart"));
        }
    }

    #[test]
    fn set_depth_bounds_records_and_is_registered() {
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbSetDepthBounds(cb, 1, 0.25, 0.5);
            // Any non-zero NVNboolean turns the test on; zero turns it off.
            ovk_nvnCbSetDepthBounds(cb, 0x80, 0.0, 1.0);
            ovk_nvnCbSetDepthBounds(cb, 0, 0.0, 1.0);
            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(
                *cmds,
                [
                    OvkCmd::SetDepthBounds {
                        enable: true,
                        min: 0.25,
                        max: 0.5
                    },
                    OvkCmd::SetDepthBounds {
                        enable: true,
                        min: 0.0,
                        max: 1.0
                    },
                    OvkCmd::SetDepthBounds {
                        enable: false,
                        min: 0.0,
                        max: 1.0
                    },
                ]
            );
            ovk_nvnCbFinalize(cb);
        }
        let mut table = BTreeMap::new();
        register_cmdbuf_procs(&mut table);
        assert_eq!(
            table.get("nvnCommandBufferSetDepthBounds").copied(),
            Some(ovk_nvnCbSetDepthBounds as *const () as usize)
        );
    }
}
