#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

use kanso_vk::cmd_ir::{
    decode_rec_handle, iter_ubo_updates, make_rec_handle, map_nvn_stage_slot, OvkCmd, OVK_MAX_COLOR_TARGETS,
    OVK_MAX_IMG_BINDS, OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS,
    OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS,
};
use kanso_vk::nvn_shadow::{
    NvnCopyRegion, NvnTexViewShadow, OVK_VIEW_HAS_FORMAT, OVK_VIEW_HAS_LAYERS, OVK_VIEW_HAS_LEVELS,
};
use kanso_vk::origin::align_cmd_block_4_to_8;
use kanso_vk::target_layers::recorded_target_layer;

use crate::ovk_nvn::{cb_from_index, cb_to_index, ovk_find_cb, ovk_find_samp_pool, ovk_find_tex_pool, NVN_TABLES};
use crate::ovk_types::{CmdMemChunk, OunceCmdBuf, RecordedCmdBatch};
use crate::shims::core::log_rust;

#[repr(C)]
#[derive(Clone, Copy)]
struct NvnBufRange {
    addr: u64,
    size: u64,
}

unsafe fn find_or_alloc_cb(cb_obj: *mut c_void) -> *mut OunceCmdBuf {
    let key = cb_obj as usize as u64;
    let hit = cb_from_index(key);
    if !hit.is_null() {
        return hit;
    }
    {
        let mut tbl = NVN_TABLES.lock();
        if let Some(c) = tbl.cmdbufs.iter_mut().find(|c| c.in_use && c.key_obj == key) {
            let c = &mut **c as *mut OunceCmdBuf;
            cb_to_index(key, c);
            return c;
        }
    }
    let guard = crate::shims::core::kanso_shims_tls_enter();
    let ptr = {
        let mut tbl = NVN_TABLES.lock();
        let ptr = if let Some(c) = tbl.cmdbufs.iter_mut().find(|c| c.in_use && c.key_obj == key) {
            &mut **c as *mut OunceCmdBuf
        } else if let Some(free_slot) = tbl.cmdbufs.iter_mut().find(|c| !c.in_use) {
            *free_slot.as_mut() = OunceCmdBuf::default();
            free_slot.key_obj = key;
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            free_slot.in_use = true;
            &mut **free_slot as *mut OunceCmdBuf
        } else {
            let mut boxed = Box::new(OunceCmdBuf::default());
            boxed.key_obj = key;
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            boxed.in_use = true;
            let ptr = &mut *boxed as *mut OunceCmdBuf;
            tbl.cmdbufs.push(boxed);
            ptr
        };
        cb_to_index(key, ptr);
        ptr
    };
    crate::shims::core::kanso_shims_tls_exit(guard);
    ptr
}

/// Command memory bytes charged per IR command (~12-16 B average on Tegra X1 pushbuffers, 8-byte aligned).
const CMD_MEM_PER_CMD: usize = 16;
/// Control memory bytes charged once for the initial GPFIFO segment header + end token.
const CTRL_MEM_SEGMENT: usize = 32;
/// Control memory bytes charged when `AddCommandMemory` supplies a new segment mid-recording.
const CTRL_MEM_EXTRA_SEGMENT: usize = 24;
/// Control memory bytes charged per `CallCommands` / `CopyCommands` GPFIFO jump token.
const CTRL_MEM_PER_CALL: usize = 16;

unsafe fn cb_push_cmd(cb_obj: *mut c_void, cmd: OvkCmd) {
    let c = find_or_alloc_cb(cb_obj);
    if !c.is_null() {
        (*c).cmds.push(cmd);
        (*c).cmd_mem_used = (*c).cmd_mem_used.saturating_add(CMD_MEM_PER_CMD);
        (*c).cmd_used_in_cur_chunk = (*c).cmd_used_in_cur_chunk.saturating_add(CMD_MEM_PER_CMD);
        (*c).cmd_mem_free = (*c).cmd_mem_free.saturating_sub(CMD_MEM_PER_CMD);
        if (*c).ctrl_mem_used == 0 {
            (*c).ctrl_mem_used = CTRL_MEM_SEGMENT;
            (*c).ctrl_used_in_cur_chunk = (*c).ctrl_used_in_cur_chunk.saturating_add(CTRL_MEM_SEGMENT);
            (*c).ctrl_mem_free = (*c).ctrl_mem_free.saturating_sub(CTRL_MEM_SEGMENT);
        }
    }
}

fn trim_or_drop_rec_tail(rec_chunks: &mut Vec<CmdMemChunk>, is_cmd: bool, used_in_cur: usize, cursor: &mut usize) {
    if let Some(idx) = rec_chunks.iter().rposition(|ch| (ch.space != 0) == is_cmd) {
        if used_in_cur == 0 {
            rec_chunks.remove(idx);
        } else {
            let ch = &mut rec_chunks[idx];
            ch.len = (used_in_cur as u64).min(ch.len);
            *cursor = cursor.saturating_add(used_in_cur);
        }
    }
}

unsafe fn cb_adjust_tex_handle(c: *const OunceCmdBuf, h: u64) -> u64 {
    let tb = if c.is_null() { 0 } else { (*c).tex_pool_base };
    let sb = if c.is_null() { 0 } else { (*c).samp_pool_base };
    let tid = ((h & 0xF_FFFF) as u32).wrapping_add(tb);
    let sid = (((h >> 20) & 0xFFF) as u32).wrapping_add(sb);
    (tid as u64) | ((sid as u64) << 32)
}

/// Sentinel slot returned for empty command buffer recordings (`nvnCommandBufferEndRecording` with 0 commands)
/// so they never allocate an entry in `OvkNvnTables::recorded_batches`. Real batch IDs start at 1.
pub(crate) const EMPTY_REC_SLOT: u32 = 0;

pub(crate) fn resolve_recorded_cmds(handle: u64) -> Option<Arc<Vec<OvkCmd>>> {
    if let Some(slot) = decode_rec_handle(handle) {
        if slot == EMPTY_REC_SLOT {
            return Some(Arc::new(Vec::new()));
        }
        let cur = crate::ovk_vk::present::present_count();
        let tbl = NVN_TABLES.lock();
        return tbl.recorded_batches.get(&slot).map(|b| {
            b.last_used_present.store(cur, core::sync::atomic::Ordering::Relaxed);
            Arc::clone(&b.cmds)
        });
    }
    // A live command buffer can still be changed, so this compatibility path needs a snapshot.
    let guard = unsafe { crate::shims::core::kanso_shims_tls_enter() };
    let cb = unsafe { ovk_find_cb(handle as usize as *const c_void) };
    let res = if cb.is_null() { None } else { Some(unsafe { Arc::new((*cb).cmds.clone()) }) };
    unsafe { crate::shims::core::kanso_shims_tls_exit(guard) };
    res
}

unsafe extern "C" fn ovk_nvnCbInit(cb: *mut c_void, _dev: *mut c_void) -> i32 {
    static FIRST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !FIRST.swap(true, core::sync::atomic::Ordering::Relaxed) {
        log_rust(format_args!("[ouncevk] first nvnCommandBufferInitialize cb={:p}", cb));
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
        if let Some(mut old) = tbl.cmdbufs.iter_mut().find(|c| c.in_use && c.key_obj == key).map(|c| {
            c.in_use = false;
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            c.key_obj = 0;
            core::mem::take(&mut c.cmds)
        }) {
            if old.capacity() >= 1024 && tbl.recycled_cmd_vecs.len() < 8 {
                old.clear();
                tbl.recycled_cmd_vecs.push(old);
            }
        }
    }
    crate::shims::core::kanso_shims_tls_exit(guard);
}

/// Frees any recorded command batches whose command chunks are backed by `pool_key` (`NVN_TABLES` already held).
pub(crate) fn free_recorded_batches_for_pool_locked(tbl: &mut crate::ovk_types::OvkNvnTables, pool_key: u64) {
    let (freed_count, freed_bytes) = tbl.free_batches_for_pool(pool_key);
    if freed_count > 0 {
        record_removed_batches(freed_count, freed_bytes);
        RECORDED_FINALIZED.fetch_add(freed_count as u64, core::sync::atomic::Ordering::Relaxed);
    }
}

unsafe extern "C" fn ovk_nvnCbBegin(cb: *mut c_void) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).cmds.clear();
        if (*c).cmds.capacity() == 0 {
            if let Some(mut tbl) = NVN_TABLES.try_lock() {
                if let Some(v) = tbl.recycled_cmd_vecs.pop() {
                    (*c).cmds = v;
                }
            }
        }
        (*c).rec_chunks.clear();
        if let Some(ch) = (*c).cur_cmd_chunk {
            let rem = ch.len.saturating_sub((*c).cmd_chunk_cursor as u64);
            if rem > 0 {
                (*c).rec_chunks.push(CmdMemChunk {
                    space: ch.space,
                    start: ch.start.saturating_add((*c).cmd_chunk_cursor as u64),
                    len: rem,
                });
            }
        }
        if let Some(ch) = (*c).cur_ctrl_chunk {
            let rem = ch.len.saturating_sub((*c).ctrl_chunk_cursor as u64);
            if rem > 0 {
                (*c).rec_chunks.push(CmdMemChunk {
                    space: ch.space,
                    start: ch.start.saturating_add((*c).ctrl_chunk_cursor as u64),
                    len: rem,
                });
            }
        }
        (*c).recording = true;
        (*c).cmd_mem_used = 0;
        (*c).ctrl_mem_used = 0;
        (*c).cmd_used_in_cur_chunk = 0;
        (*c).ctrl_used_in_cur_chunk = 0;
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
    trim_or_drop_rec_tail(&mut (*c).rec_chunks, true, (*c).cmd_used_in_cur_chunk, &mut (*c).cmd_chunk_cursor);
    trim_or_drop_rec_tail(&mut (*c).rec_chunks, false, (*c).ctrl_used_in_cur_chunk, &mut (*c).ctrl_chunk_cursor);
    if (*c).cmds.is_empty() {
        let chunks = core::mem::take(&mut (*c).rec_chunks);
        if !chunks.is_empty() {
            let guard = crate::shims::core::kanso_shims_tls_enter();
            let (freed_count, freed_bytes) = NVN_TABLES.lock().free_batches_overlapping_chunks(&chunks);
            if freed_count > 0 {
                record_removed_batches(freed_count, freed_bytes);
                RECORDED_FREED.fetch_add(freed_count as u64, core::sync::atomic::Ordering::Relaxed);
            }
            crate::shims::core::kanso_shims_tls_exit(guard);
        }
        return make_rec_handle(EMPTY_REC_SLOT);
    }
    let guard = crate::shims::core::kanso_shims_tls_enter();
    let id = {
        let chunks = core::mem::take(&mut (*c).rec_chunks);
        let owner_cb = (*c).key_obj;
        let cur = crate::ovk_vk::present::present_count();
        let mut tbl = NVN_TABLES.lock();
        let (freed_count, freed_bytes) = tbl.free_batches_overlapping_chunks(&chunks);
        if freed_count > 0 {
            record_removed_batches(freed_count, freed_bytes);
            RECORDED_FREED.fetch_add(freed_count as u64, core::sync::atomic::Ordering::Relaxed);
        }
        let cmds_vec = if (*c).cmds.capacity() >= 1024 && (*c).cmds.len().saturating_mul(4) < (*c).cmds.capacity() {
            let exact = (*c).cmds.clone();
            let mut big = core::mem::take(&mut (*c).cmds);
            big.clear();
            if tbl.recycled_cmd_vecs.len() < 8 {
                tbl.recycled_cmd_vecs.push(big);
            }
            exact
        } else {
            core::mem::take(&mut (*c).cmds)
        };
        let approx_bytes = cmds_vec.capacity().saturating_mul(core::mem::size_of::<OvkCmd>()).max(64);
        let cmds = Arc::new(cmds_vec);
        let id = tbl.next_rec_id;
        tbl.next_rec_id = tbl.next_rec_id.wrapping_add(1).max(1);
        tbl.insert_recorded_batch(
            id,
            RecordedCmdBatch {
                owner_cb,
                cmds,
                chunks,
                last_used_present: core::sync::atomic::AtomicU32::new(cur),
                approx_bytes,
            },
        );
        record_added_batch(approx_bytes);
        RECORDED_MADE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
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

static RECORDED_CALL_MISS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(crate) fn log_recorded_cmd_miss(op: &str, handle: u64) {
    let miss_n = RECORDED_CALL_MISS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    if miss_n > 16 {
        return;
    }
    let slot = decode_rec_handle(handle);
    let freed = RECORDED_FREED.load(core::sync::atomic::Ordering::Relaxed);
    let fin = RECORDED_FINALIZED.load(core::sync::atomic::Ordering::Relaxed);
    let ev = RECORDED_EVICTED.load(core::sync::atomic::Ordering::Relaxed);
    let guard = unsafe { crate::shims::core::kanso_shims_tls_enter() };
    let diag = {
        let tbl = NVN_TABLES.lock();
        slot.and_then(|id| tbl.recent_freed_batches.iter().rev().find(|e| e.0 == id).cloned())
    };
    unsafe { crate::shims::core::kanso_shims_tls_exit(guard) };
    if let Some((id, reason, trigger, chunks)) = diag {
        let rname = match reason {
            1 => "chunk_recycle",
            2 => "pool_finalize",
            3 => "handle_finalize",
            4 => "evict",
            _ => "unknown",
        };
        log_rust(format_args!(
            "[ouncevk] {op} miss #{miss_n}: handle={handle:#x} slot=Some({id}) freed={freed} fin={fin} ev={ev} diag={rname} trigger={trigger:?} batch_chunks={chunks:?}"
        ));
    } else {
        log_rust(format_args!(
            "[ouncevk] {op} miss #{miss_n}: handle={handle:#x} slot={slot:?} freed={freed} fin={fin} ev={ev} diag=none"
        ));
    }
}

unsafe fn charge_ctrl_call(c: *mut OunceCmdBuf) {
    let add = if (*c).ctrl_mem_used == 0 { CTRL_MEM_SEGMENT } else { CTRL_MEM_PER_CALL };
    (*c).ctrl_mem_used = (*c).ctrl_mem_used.saturating_add(add);
    (*c).ctrl_used_in_cur_chunk = (*c).ctrl_used_in_cur_chunk.saturating_add(add);
    (*c).ctrl_mem_free = (*c).ctrl_mem_free.saturating_sub(add);
}

/// Appends a recorded command batch directly into `(*c).cmds` without taking `SHIM_LOCK` or cloning `Arc`.
/// Drops `NVN_TABLES` (rank 35) before calling `Vec::reserve` so any allocator `SHIM_LOCK` (rank 20) obeys lock order.
unsafe fn append_recorded_handle_fast(c: *mut OunceCmdBuf, h: u64, cur_present: u32, op: &str) -> Option<usize> {
    if let Some(slot) = decode_rec_handle(h) {
        if slot == EMPTY_REC_SLOT {
            return Some(0);
        }
        loop {
            let tbl = NVN_TABLES.lock();
            let Some(b) = tbl.recorded_batches.get(&slot) else {
                drop(tbl);
                log_recorded_cmd_miss(op, h);
                return None;
            };
            b.last_used_present.store(cur_present, core::sync::atomic::Ordering::Relaxed);
            let src = b.cmds.as_slice();
            let need = src.len();
            let dst = &mut (*c).cmds;
            if dst.capacity() - dst.len() >= need {
                let old_len = dst.len();
                core::ptr::copy_nonoverlapping(src.as_ptr(), dst.as_mut_ptr().add(old_len), need);
                dst.set_len(old_len + need);
                drop(tbl);
                return Some(need);
            }
            drop(tbl);
            dst.reserve(need.max(4096));
        }
    }
    if let Some(src) = resolve_recorded_cmds(h) {
        (*c).cmds.extend_from_slice(&src);
        Some(src.len())
    } else {
        if h != 0 {
            log_recorded_cmd_miss(op, h);
        }
        None
    }
}

unsafe extern "C" fn ovk_nvnCbCallCommands(cb: *mut c_void, n_handles: i32, handles: *const u64) {
    if handles.is_null() || n_handles <= 0 {
        return;
    }
    let c = find_or_alloc_cb(cb);
    if c.is_null() {
        return;
    }
    let cur_present = crate::ovk_vk::present::present_count();
    for i in 0..(n_handles as usize) {
        let h = *handles.add(i);
        if append_recorded_handle_fast(c, h, cur_present, "CallCommands").is_some() {
            charge_ctrl_call(c);
        }
    }
}

unsafe extern "C" fn ovk_nvnCbCopyCommands(cb: *mut c_void, n_handles: i32, handles: *const u64) {
    if handles.is_null() || n_handles <= 0 {
        return;
    }
    let c = find_or_alloc_cb(cb);
    if c.is_null() {
        return;
    }
    let cur_present = crate::ovk_vk::present::present_count();
    for i in 0..(n_handles as usize) {
        let h = *handles.add(i);
        if let Some(n) = append_recorded_handle_fast(c, h, cur_present, "CopyCommands") {
            if n > 0 {
                let cmd_add = n.saturating_mul(CMD_MEM_PER_CMD);
                (*c).cmd_mem_used = (*c).cmd_mem_used.saturating_add(cmd_add);
                (*c).cmd_used_in_cur_chunk = (*c).cmd_used_in_cur_chunk.saturating_add(cmd_add);
                (*c).cmd_mem_free = (*c).cmd_mem_free.saturating_sub(cmd_add);
                if (*c).ctrl_mem_used == 0 {
                    (*c).ctrl_mem_used = CTRL_MEM_SEGMENT;
                    (*c).ctrl_used_in_cur_chunk = (*c).ctrl_used_in_cur_chunk.saturating_add(CTRL_MEM_SEGMENT);
                    (*c).ctrl_mem_free = (*c).ctrl_mem_free.saturating_sub(CTRL_MEM_SEGMENT);
                }
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnCbSetTexturePool(cb: *mut c_void, tp: *const c_void) {
    let c = find_or_alloc_cb(cb);
    let p = ovk_find_tex_pool(tp);
    let base = if p.is_null() { 0 } else { (*p).base_slot };
    if !c.is_null() {
        (*c).tex_pool_base = base;
    }
    cb_push_cmd(cb, OvkCmd::SetTexPoolBase { base });
}

unsafe extern "C" fn ovk_nvnCbSetSamplerPool(cb: *mut c_void, sp: *const c_void) {
    let c = find_or_alloc_cb(cb);
    let p = ovk_find_samp_pool(sp);
    let base = if p.is_null() { 0 } else { (*p).base_slot };
    if !c.is_null() {
        (*c).samp_pool_base = base;
    }
    cb_push_cmd(cb, OvkCmd::SetSampPoolBase { base });
}

static UNRESOLVED_RT_TEX_LOGS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[cold]
#[inline(never)]
unsafe fn log_unresolved_rt_tex(tex: *const c_void) {
    #[cfg(not(test))]
    {
        if UNRESOLVED_RT_TEX_LOGS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            let mark = super::read_tex_mark(tex);
            crate::shims::core::log_rust(format_args!(
                "[ouncevk] SetRenderTargets unresolved tex=0x{:x} mark=[0x{:x}, 0x{:x}]",
                tex as usize as u64, mark[0], mark[1]
            ));
        }
    }
    #[cfg(test)]
    {
        let _ = (tex, &UNRESOLVED_RT_TEX_LOGS);
    }
}

unsafe fn resolve_rt_tex_key(tex: *const c_void) -> u64 {
    if tex.is_null() {
        return 0;
    }
    match super::ovk_resolve_texture_key_with_mark(tex, || super::read_tex_mark(tex)) {
        Some(k) => k,
        None => {
            log_unresolved_rt_tex(tex);
            tex as usize as u64
        }
    }
}

unsafe fn record_set_render_targets(
    cb: *mut c_void,
    n: i32,
    colors: *const *mut c_void,
    views: *const *const NvnTexViewShadow,
    depth: *mut c_void,
    dview: *const NvnTexViewShadow,
    resolve_tex: impl Fn(*const c_void) -> u64,
) {
    let num_colors = n.clamp(0, OVK_MAX_COLOR_TARGETS as i32) as usize;
    let mut cols = [0u64; OVK_MAX_COLOR_TARGETS];
    let mut color_mips = [0u8; OVK_MAX_COLOR_TARGETS];
    let mut color_layers = [0u16; OVK_MAX_COLOR_TARGETS];
    let mut color_formats = [0u16; OVK_MAX_COLOR_TARGETS];
    let mut any_format = false;
    if !colors.is_null() {
        for (c, &src) in core::slice::from_raw_parts(colors, num_colors).iter().enumerate() {
            cols[c] = resolve_tex(src as *const c_void);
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
                    if (v.flags & OVK_VIEW_HAS_FORMAT) != 0 && v.format != 0 {
                        color_formats[c] = v.format;
                        any_format = true;
                    }
                }
            }
        }
    }
    let depth_key = resolve_tex(depth as *const c_void);
    let (depth_mip, depth_layer) = if !dview.is_null() {
        let dv = &*dview;
        (
            if (dv.flags & OVK_VIEW_HAS_LEVELS) != 0 { dv.min_level } else { 0 },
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
            depth: depth_key,
            depth_mip,
            depth_layer,
            num_colors,
        },
    );
    if any_format {
        cb_push_cmd(cb, OvkCmd::SetRenderTargetFormats { color_formats });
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
    record_set_render_targets(cb, n, colors, views, depth, dview, |p| resolve_rt_tex_key(p));
}

unsafe extern "C" fn ovk_nvnCbSetViewport(cb: *mut c_void, x: i32, y: i32, w: i32, h: i32) {
    cb_push_cmd(cb, OvkCmd::SetViewport { x: x as f32, y: y as f32, w: w as f32, h: h as f32 });
}

unsafe extern "C" fn ovk_nvnCbSetViewports(cb: *mut c_void, first: i32, n: i32, vp: *const f32) {
    if vp.is_null() || n <= 0 || first != 0 {
        return;
    }
    cb_push_cmd(cb, OvkCmd::SetViewport { x: *vp, y: *vp.add(1), w: *vp.add(2), h: *vp.add(3) });
}

/// Records viewport 0's 4-`u32` `NVNviewportSwizzle` (`[x, y, z, w]`, 16 bytes per viewport;
/// `n` is the viewport count, matching `ovk_nvnCbSetViewports` / `ovk_nvnCbSetScissors`).
unsafe extern "C" fn ovk_nvnCbSetViewportSwizzles(cb: *mut c_void, first: i32, n: i32, swizzles: *const u32) {
    if swizzles.is_null() || n <= 0 || first != 0 {
        return;
    }
    let sw = core::ptr::read_unaligned(swizzles as *const [u32; 4]);
    cb_push_cmd(cb, OvkCmd::SetViewportSwizzles { first, swizzle: sw });
}

unsafe extern "C" fn ovk_nvnCbSetDepthRange(cb: *mut c_void, near_val: f32, far_val: f32) {
    cb_push_cmd(cb, OvkCmd::SetDepthRange { near_val, far_val });
}

unsafe extern "C" fn ovk_nvnCbSetDepthRanges(cb: *mut c_void, first: i32, n: i32, ranges: *const f32) {
    if ranges.is_null() || n <= 0 || first != 0 {
        return;
    }
    cb_push_cmd(cb, OvkCmd::SetDepthRange { near_val: *ranges, far_val: *ranges.add(1) });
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
    cb_push_cmd(cb, OvkCmd::SetStencilValueMask { face, mask: mask as u32 });
}

unsafe extern "C" fn ovk_nvnCbSetStencilMask(cb: *mut c_void, face: i32, mask: i32) {
    cb_push_cmd(cb, OvkCmd::SetStencilMask { face, mask: mask as u32 });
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

unsafe extern "C" fn ovk_nvnCbClearColor(cb: *mut c_void, idx: i32, rgba: *const [f32; 4], mask: i32) {
    if rgba.is_null() {
        return;
    }
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        (*c).has_clear = true;
        (*c).clear_rgba = *rgba;
    }
    cb_push_cmd(cb, OvkCmd::ClearColor { idx, mask, is_int: false, rgba: *rgba, u32_val: [0; 4] });
}

unsafe extern "C" fn ovk_nvnCbClearColori(cb: *mut c_void, idx: i32, val: *const [u32; 4], mask: i32) {
    if val.is_null() {
        return;
    }
    cb_push_cmd(cb, OvkCmd::ClearColor { idx, mask, is_int: true, rgba: [0.0; 4], u32_val: *val });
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
        OvkCmd::ClearDepth { depth, depth_mask: depth_mask != 0, stencil, stencil_mask: stencil_mask as u32 },
    );
}

pub(crate) fn apply_view_layers_to_region(
    tex_target: i32,
    view: Option<&NvnTexViewShadow>,
    reg: Option<NvnCopyRegion>,
) -> NvnCopyRegion {
    let mut r = reg.unwrap_or_default();
    if let Some(v) = view {
        if (v.flags & OVK_VIEW_HAS_LAYERS) != 0 {
            if tex_target == 3 {
                r.yoffset = r.yoffset.saturating_add(v.min_layer as i32);
                if r.height <= 0 && v.num_layers > 0 {
                    r.height = v.num_layers as i32;
                }
            } else if tex_target != 10 {
                r.zoffset = r.zoffset.saturating_add(v.min_layer as i32);
                if r.depth <= 0 && v.num_layers > 0 {
                    r.depth = v.num_layers as i32;
                }
            }
        }
    }
    r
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
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*view).min_level as i32 } else { 0 };
    let (tex_key, tex_target) = super::ovk_resolve_texture_key_and_target(tex);
    let adj_reg = apply_view_layers_to_region(
        tex_target,
        if view.is_null() { None } else { Some(&*view) },
        if reg.is_null() { None } else { Some(*reg) },
    );
    cb_push_cmd(
        cb,
        OvkCmd::ClearTex { tex: tex_key, reg: adj_reg, mip_level: mip, is_int: false, rgba: *rgba, u32_val: [0; 4] },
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
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*view).min_level as i32 } else { 0 };
    let (tex_key, tex_target) = super::ovk_resolve_texture_key_and_target(tex);
    let adj_reg = apply_view_layers_to_region(
        tex_target,
        if view.is_null() { None } else { Some(&*view) },
        if reg.is_null() { None } else { Some(*reg) },
    );
    cb_push_cmd(
        cb,
        OvkCmd::ClearTex { tex: tex_key, reg: adj_reg, mip_level: mip, is_int: true, rgba: [0.0; 4], u32_val: *val },
    );
}

static PROGRAM_COPIES_LOGGED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

unsafe extern "C" fn ovk_nvnCbBindProgram(cb: *mut c_void, prog: *const c_void, stages: i32) {
    let mut key = prog as usize as u64;
    // A copy of a program object binds as the program it was copied from (see `copied_program_key`). The object is
    // valid here, while the game binds it; later Kanso only has the address.
    if !prog.is_null() {
        let head = core::ptr::read_unaligned(prog.cast::<[u64; 2]>());
        if let Some(orig) = crate::ovk_nvn::copied_program_key(head, key) {
            if PROGRAM_COPIES_LOGGED.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                crate::shims::core::log_rust(format_args!(
                    "[ouncevk] program 0x{key:x} is a copy of program 0x{orig:x}"
                ));
            }
            key = orig;
        }
    }
    cb_push_cmd(cb, OvkCmd::BindProgram { prog: key, stages });
}

unsafe extern "C" fn ovk_nvnCbBindBlendState(cb: *mut c_void, st: *const u64) {
    cb_push_cmd(cb, OvkCmd::BindBlend { val: if st.is_null() { 0 } else { *st } });
}
unsafe extern "C" fn ovk_nvnCbBindColorState(cb: *mut c_void, st: *const u32) {
    cb_push_cmd(cb, OvkCmd::BindColor { val: if st.is_null() { 0 } else { *st } });
}
unsafe extern "C" fn ovk_nvnCbBindChMaskState(cb: *mut c_void, st: *const u32) {
    cb_push_cmd(cb, OvkCmd::BindChMask { val: if st.is_null() { 0 } else { *st } });
}
unsafe extern "C" fn ovk_nvnCbBindPolyState(cb: *mut c_void, st: *const u32) {
    cb_push_cmd(cb, OvkCmd::BindPoly { val: if st.is_null() { 0 } else { *st } });
}
unsafe extern "C" fn ovk_nvnCbBindDepthState(cb: *mut c_void, st: *const u64) {
    cb_push_cmd(cb, OvkCmd::BindDepth { val: if st.is_null() { 0 } else { *st } });
}

unsafe extern "C" fn ovk_nvnCbBindVtxAttribState(cb: *mut c_void, n: i32, states: *const u32) {
    let cnt = n.clamp(0, OVK_MAX_VTX_ATTRIBS as i32) as usize;
    let mut packed = [0u32; OVK_MAX_VTX_ATTRIBS];
    if !states.is_null() {
        for (dst, src) in packed.iter_mut().zip(core::slice::from_raw_parts(states, cnt)) {
            *dst = *src;
        }
    }
    cb_push_cmd(cb, OvkCmd::BindVtxAttribs { count: cnt as u32, packed });
}

unsafe extern "C" fn ovk_nvnCbBindVtxStreamState(cb: *mut c_void, n: i32, states: *const u64) {
    let cnt = n.clamp(0, OVK_MAX_VTX_STREAMS as i32) as usize;
    let mut packed = [0u64; OVK_MAX_VTX_STREAMS];
    if !states.is_null() {
        for (dst, src) in packed.iter_mut().zip(core::slice::from_raw_parts(states, cnt)) {
            *dst = *src;
        }
    }
    cb_push_cmd(cb, OvkCmd::BindVtxStreams { count: cnt as u32, packed });
}

unsafe extern "C" fn ovk_nvnCbBindVtxBuf(cb: *mut c_void, idx: i32, addr: u64, size: usize) {
    if idx < 0 || (idx as usize) >= OVK_MAX_VTX_STREAMS {
        return;
    }
    cb_push_cmd(cb, OvkCmd::BindVtxBuf { idx: idx as usize, addr, size: size as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindVtxBufs(cb: *mut c_void, first: i32, n: i32, ranges: *const NvnBufRange) {
    if ranges.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        let r = *ranges.add(i);
        ovk_nvnCbBindVtxBuf(cb, first + i as i32, r.addr, r.size as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbBindUbo(cb: *mut c_void, stage: i32, idx: i32, addr: u64, size: usize) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_UBOS {
        return;
    }
    cb_push_cmd(cb, OvkCmd::BindUbo { stage: s, slot: idx as usize, addr, size: size as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindUbos(cb: *mut c_void, stage: i32, first: i32, n: i32, ranges: *const NvnBufRange) {
    if ranges.is_null() || n <= 0 {
        return;
    }
    for i in 0..(n as usize) {
        let r = *ranges.add(i);
        ovk_nvnCbBindUbo(cb, stage, first + i as i32, r.addr, r.size as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbBindUbosDeferred(cb: *mut c_void, stage: i32, first: i32, n: i32, ranges: *const c_void) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if ranges.is_null() || n <= 0 {
        return;
    }
    cb_push_cmd(cb, OvkCmd::BindUboDeferred { stage: s, first, count: n, ranges_ptr: ranges as usize as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindSsbo(cb: *mut c_void, stage: i32, idx: i32, addr: u64, size: usize) {
    let Some(s) = map_nvn_stage_slot(stage) else {
        return;
    };
    if idx < 0 || (idx as usize) >= OVK_MAX_SSBOS {
        return;
    }
    cb_push_cmd(cb, OvkCmd::BindSsbo { stage: s, slot: idx as usize, addr, size: size as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindSsbos(cb: *mut c_void, stage: i32, first: i32, n: i32, ranges: *const NvnBufRange) {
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
    cb_push_cmd(cb, OvkCmd::BindSsboDeferred { stage: s, first, count: n, ranges_ptr: ranges as usize as u64 });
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
    cb_push_cmd(cb, OvkCmd::BindTex { stage: s, slot: idx as usize, handle: adj });
}

unsafe extern "C" fn ovk_nvnCbBindTexs(cb: *mut c_void, stage: i32, first: i32, n: i32, handles: *const u64) {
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
    let (tb, sb) = if c.is_null() { (0, 0) } else { ((*c).tex_pool_base, (*c).samp_pool_base) };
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
    cb_push_cmd(cb, OvkCmd::BindSepTex { stage: s, slot: idx as usize, handle: tid as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindSepTexs(cb: *mut c_void, stage: i32, first: i32, n: i32, handles: *const u64) {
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
    cb_push_cmd(cb, OvkCmd::BindSepSamp { stage: s, slot: idx as usize, handle: sid as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindSepSamps(cb: *mut c_void, stage: i32, first: i32, n: i32, handles: *const u64) {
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
    cb_push_cmd(cb, OvkCmd::BindImg { stage: s, slot: idx as usize, handle: tid as u64 });
}

unsafe extern "C" fn ovk_nvnCbBindImgs(cb: *mut c_void, stage: i32, first: i32, n: i32, handles: *const u64) {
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
    cb_push_cmd(cb, OvkCmd::DispatchCompute { gx: gx as u32, gy: gy as u32, gz: gz as u32 });
}

unsafe extern "C" fn ovk_nvnCbDispatchComputeIndirect(cb: *mut c_void, indirect: u64) {
    cb_push_cmd(cb, OvkCmd::DispatchComputeIndirect { indirect_addr: indirect });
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
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*view).min_level as i32 } else { 0 };
    let (dst_key, dst_target) = super::ovk_resolve_texture_key_and_target(dst_tex);
    let adj_reg = apply_view_layers_to_region(
        dst_target,
        if view.is_null() { None } else { Some(&*view) },
        if reg.is_null() { None } else { Some(*reg) },
    );
    cb_push_cmd(
        cb,
        OvkCmd::CopyBufToTex {
            src_addr: src,
            dst_tex: dst_key,
            reg: adj_reg,
            mip_level: mip,
            row_stride: if c.is_null() { 0 } else { (*c).copy_row_stride },
            img_stride: if c.is_null() { 0 } else { (*c).copy_image_stride },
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
    let src_mip =
        if !sview.is_null() && ((*sview).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*sview).min_level as i32 } else { 0 };
    let dst_mip =
        if !dview.is_null() && ((*dview).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*dview).min_level as i32 } else { 0 };
    let (src_key, src_target) = super::ovk_resolve_texture_key_and_target(stex);
    let (dst_key, dst_target) = super::ovk_resolve_texture_key_and_target(dtex);
    let adj_sreg = apply_view_layers_to_region(
        src_target,
        if sview.is_null() { None } else { Some(&*sview) },
        if sreg.is_null() { None } else { Some(*sreg) },
    );
    let adj_dreg = apply_view_layers_to_region(
        dst_target,
        if dview.is_null() { None } else { Some(&*dview) },
        if dreg.is_null() { None } else { Some(*dreg) },
    );
    cb_push_cmd(
        cb,
        OvkCmd::CopyTexToTex {
            src_tex: src_key,
            dst_tex: dst_key,
            src_reg: adj_sreg,
            dst_reg: adj_dreg,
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
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*view).min_level as i32 } else { 0 };
    let (src_key, src_target) = super::ovk_resolve_texture_key_and_target(src_tex);
    let adj_reg = apply_view_layers_to_region(
        src_target,
        if view.is_null() { None } else { Some(&*view) },
        if reg.is_null() { None } else { Some(*reg) },
    );
    cb_push_cmd(
        cb,
        OvkCmd::CopyTexToBuf {
            src_tex: src_key,
            dst_addr: dst,
            reg: adj_reg,
            mip_level: mip,
            row_stride: if c.is_null() { 0 } else { (*c).copy_row_stride },
            img_stride: if c.is_null() { 0 } else { (*c).copy_image_stride },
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
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        let slice = core::slice::from_raw_parts(data as *const u8, sz);
        (*c).cmds.extend(iter_ubo_updates(buf, off, slice));
    }
}

unsafe extern "C" fn ovk_nvnCbDrawTex(cb: *mut c_void, handle: u64, dst: *const [f32; 4], src: *const [f32; 4]) {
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

unsafe extern "C" fn ovk_nvnCbCopyBufToBuf(cb: *mut c_void, src: u64, dst: u64, size: usize, flags: i32) {
    cb_push_cmd(cb, OvkCmd::CopyBufToBuf { src_addr: src, dst_addr: dst, size: size as u64, flags });
}

unsafe extern "C" fn ovk_nvnCbClearBuffer(cb: *mut c_void, addr: u64, size: usize, val: u32) {
    if addr == 0 || size == 0 {
        return;
    }
    cb_push_cmd(cb, OvkCmd::ClearBuf { addr, size: size as u64, val });
}

unsafe extern "C" fn ovk_nvnCbDrawArrays(cb: *mut c_void, mode: i32, first: i32, count: i32) {
    cb_push_cmd(cb, OvkCmd::DrawArrays { mode, first, count, base_inst: 0, inst_count: 1 });
}

unsafe extern "C" fn ovk_nvnCbDrawArraysInstanced(
    cb: *mut c_void,
    mode: i32,
    first: i32,
    count: i32,
    base_inst: i32,
    inst_count: i32,
) {
    cb_push_cmd(cb, OvkCmd::DrawArrays { mode, first, count, base_inst, inst_count });
}

unsafe extern "C" fn ovk_nvnCbDrawElements(cb: *mut c_void, mode: i32, index_type: i32, count: i32, index_addr: u64) {
    cb_push_cmd(
        cb,
        OvkCmd::DrawElements { mode, index_type, count, index_addr, base_vertex: 0, base_inst: 0, inst_count: 1 },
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
        OvkCmd::DrawElements { mode, index_type, count, index_addr, base_vertex, base_inst: 0, inst_count: 1 },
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
    cb_push_cmd(cb, OvkCmd::DrawElements { mode, index_type, count, index_addr, base_vertex, base_inst, inst_count });
}

unsafe extern "C" fn ovk_nvnCbDrawArraysIndirect(cb: *mut c_void, mode: i32, indirect: u64) {
    cb_push_cmd(cb, OvkCmd::DrawArraysIndirect { mode, indirect_addr: indirect });
}

unsafe extern "C" fn ovk_nvnCbDrawElementsIndirect(
    cb: *mut c_void,
    mode: i32,
    index_type: i32,
    index_buf: u64,
    indirect: u64,
) {
    cb_push_cmd(cb, OvkCmd::DrawElementsIndirect { mode, index_type, index_addr: index_buf, indirect_addr: indirect });
}

unsafe extern "C" fn ovk_nvnCbSetRenderEnable(cb: *mut c_void, enable: i32) {
    cb_push_cmd(cb, OvkCmd::SetRenderEnable { enable: enable != 0 });
}

unsafe extern "C" fn ovk_nvnCbSetRenderEnableConditional(cb: *mut c_void, mode: i32, addr: u64) {
    cb_push_cmd(cb, OvkCmd::SetRenderEnableConditional { mode, addr });
}

unsafe extern "C" fn ovk_nvnCbResetCounter(cb: *mut c_void, kind: i32) {
    cb_push_cmd(cb, OvkCmd::ResetCounter { kind });
}

unsafe extern "C" fn ovk_nvnCbSetRasterizerDiscard(cb: *mut c_void, discard: i32) {
    cb_push_cmd(cb, OvkCmd::SetRasterizerDiscard { discard: discard != 0 });
}

unsafe extern "C" fn ovk_nvnCbSetDepthClamp(cb: *mut c_void, clamp: i32) {
    cb_push_cmd(cb, OvkCmd::SetDepthClamp { enable: clamp != 0 });
}

/// `nvnCommandBufferSetDepthBounds(cmdBuf, enable, n, f)`: `enable` is an NVNboolean (one byte), `n` and `f` the
/// min and max depth that the test keeps. Only the low byte of the enable register is defined, so it is read as `u8`.
unsafe extern "C" fn ovk_nvnCbSetDepthBounds(cb: *mut c_void, enable: u8, n: f32, f: f32) {
    cb_push_cmd(cb, OvkCmd::SetDepthBounds { enable: enable != 0, min: n, max: f });
}

unsafe extern "C" fn ovk_nvnCbBindTransformFeedbackBuffer(cb: *mut c_void, idx: i32, addr: u64, size: usize) {
    if (0..4).contains(&idx) {
        cb_push_cmd(cb, OvkCmd::BindTransformFeedbackBuffer { index: idx as u8, addr, size: size as u64 });
    }
}

unsafe extern "C" fn ovk_nvnCbBindTransformFeedbackBuffers(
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
        ovk_nvnCbBindTransformFeedbackBuffer(cb, first + i as i32, r.addr, r.size as usize);
    }
}

unsafe extern "C" fn ovk_nvnCbBeginTransformFeedback(cb: *mut c_void, control: u64) {
    cb_push_cmd(cb, OvkCmd::BeginTransformFeedback { control });
}

unsafe extern "C" fn ovk_nvnCbEndTransformFeedback(cb: *mut c_void, control: u64) {
    cb_push_cmd(cb, OvkCmd::EndTransformFeedback { control });
}

unsafe extern "C" fn ovk_nvnCbDrawTransformFeedback(cb: *mut c_void, mode: i32, buffer: u64) {
    cb_push_cmd(cb, OvkCmd::DrawTransformFeedback { mode, control_addr: buffer });
}

unsafe extern "C" fn ovk_nvnCbSetPolygonOffsetClamp(cb: *mut c_void, factor: f32, units: f32, clamp: f32) {
    cb_push_cmd(cb, OvkCmd::SetPolygonOffsetClamp { factor, units, clamp });
}

unsafe extern "C" fn ovk_nvnCbSetPrimitiveRestart(cb: *mut c_void, enable: i32, index: i32) {
    cb_push_cmd(cb, OvkCmd::SetPrimitiveRestart { enable: enable != 0, index });
}

unsafe extern "C" fn ovk_nvnCbDownsample(cb: *mut c_void, src: *const c_void, dst: *const c_void) {
    if src.is_null() || dst.is_null() {
        return;
    }
    cb_push_cmd(
        cb,
        OvkCmd::Downsample { src: super::ovk_resolve_texture_key(src), dst: super::ovk_resolve_texture_key(dst) },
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
unsafe extern "C" fn ovk_nvnCbGetCmdFree(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if !c.is_null() && (*c).cmd_mem_size > 0 {
        (*c).cmd_mem_free
    } else {
        65536
    }
}
unsafe extern "C" fn ovk_nvnCbGetCtrlFree(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if !c.is_null() && (*c).ctrl_mem_size > 0 {
        (*c).ctrl_mem_free
    } else {
        65536
    }
}
unsafe extern "C" fn ovk_nvnCbGetCmdUsed(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if c.is_null() {
        0
    } else {
        (*c).cmd_mem_used
    }
}
unsafe extern "C" fn ovk_nvnCbGetCtrlUsed(cb: *const c_void) -> usize {
    let c = ovk_find_cb(cb);
    if c.is_null() {
        0
    } else {
        (*c).ctrl_mem_used
    }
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
unsafe extern "C" fn ovk_nvnCbAddCmdMem(cb: *mut c_void, pool: *const c_void, off: i64, sz: usize) {
    if !sz.is_multiple_of(4) || (off & 3) != 0 {
        return;
    }
    let (_, aligned_len) = align_cmd_block_4_to_8(off as u64, sz as u64);
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        let len = aligned_len as usize;
        if (*c).recording {
            (*c).cmd_mem_size = (*c).cmd_mem_size.saturating_add(len);
            (*c).ctrl_mem_used = (*c).ctrl_mem_used.saturating_add(CTRL_MEM_EXTRA_SEGMENT);
            (*c).ctrl_used_in_cur_chunk = (*c).ctrl_used_in_cur_chunk.saturating_add(CTRL_MEM_EXTRA_SEGMENT);
            (*c).ctrl_mem_free = (*c).ctrl_mem_free.saturating_sub(CTRL_MEM_EXTRA_SEGMENT);
        } else {
            (*c).cmd_mem_size = len;
        }
        (*c).cmd_mem_free = len;
        (*c).cmd_chunk_cursor = 0;
        (*c).cmd_used_in_cur_chunk = 0;
        let chunk = CmdMemChunk { space: pool as usize as u64, start: off as u64, len: sz as u64 };
        cb_memory_given(c, chunk, false);
    }
}

unsafe extern "C" fn ovk_nvnCbAddCtrlMem(cb: *mut c_void, mem: *mut c_void, sz: usize) {
    let c = find_or_alloc_cb(cb);
    if !c.is_null() {
        if (*c).recording {
            (*c).ctrl_mem_size = (*c).ctrl_mem_size.saturating_add(sz);
        } else {
            (*c).ctrl_mem_size = sz;
        }
        (*c).ctrl_mem_free = sz;
        (*c).ctrl_chunk_cursor = 0;
        (*c).ctrl_used_in_cur_chunk = 0;
        let chunk = CmdMemChunk { space: 0, start: mem as usize as u64, len: sz as u64 };
        cb_memory_given(c, chunk, true);
    }
}

/// Recorded batches dropped because the game gave their memory to a command buffer again (boot watchdog line).
pub(crate) static RECORDED_FREED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Recorded batches dropped by `FinalizeCommandHandle` (boot watchdog line).
pub(crate) static RECORDED_FINALIZED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Batches recorded (`EndRecording`) in all (boot watchdog line).
pub(crate) static RECORDED_MADE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static RECORDED_LIVE_BYTES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static RECORDED_LIVE_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static RECORDED_EVICTED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

const RECORDED_MAX_BYTES: usize = 96 << 20;
const RECORDED_TARGET_BYTES: usize = 48 << 20;
const RECORDED_MAX_COUNT: usize = 131_072;
const RECORDED_MIN_AGE_FRAMES: u32 = 8;

fn sub_sat_usize(atom: &core::sync::atomic::AtomicUsize, n: usize) {
    let _ = atom.try_update(core::sync::atomic::Ordering::Relaxed, core::sync::atomic::Ordering::Relaxed, |v| {
        Some(v.saturating_sub(n))
    });
}

fn record_added_batch(bytes: usize) {
    RECORDED_LIVE_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    RECORDED_LIVE_BYTES.fetch_add(bytes, core::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn record_removed_batches(count: usize, bytes: usize) {
    sub_sat_usize(&RECORDED_LIVE_COUNT, count);
    sub_sat_usize(&RECORDED_LIVE_BYTES, bytes);
}

pub(crate) fn recorded_mem_stats() -> (usize, usize, u64) {
    (
        RECORDED_LIVE_COUNT.load(core::sync::atomic::Ordering::Relaxed),
        RECORDED_LIVE_BYTES.load(core::sync::atomic::Ordering::Relaxed),
        RECORDED_EVICTED.load(core::sync::atomic::Ordering::Relaxed),
    )
}

/// Trims stale recorded command batches once per frame when live heap usage exceeds the cap.
pub(crate) fn trim_recorded_batches_if_needed(cur_present: u32) {
    let live_bytes = RECORDED_LIVE_BYTES.load(core::sync::atomic::Ordering::Relaxed);
    let live_count = RECORDED_LIVE_COUNT.load(core::sync::atomic::Ordering::Relaxed);
    if live_bytes <= RECORDED_MAX_BYTES && live_count <= RECORDED_MAX_COUNT {
        return;
    }
    let guard = unsafe { crate::shims::core::kanso_shims_tls_enter() };
    let (evicted_count, evicted_bytes) = {
        let mut tbl_guard = NVN_TABLES.lock();
        let tbl = &mut *tbl_guard;
        let actual_bytes = RECORDED_LIVE_BYTES.load(core::sync::atomic::Ordering::Relaxed);
        tbl.evict_stale_recorded_batches_indexed(
            cur_present,
            actual_bytes,
            RECORDED_MAX_BYTES,
            RECORDED_TARGET_BYTES,
            RECORDED_MAX_COUNT,
            RECORDED_MIN_AGE_FRAMES,
        )
    };
    unsafe { crate::shims::core::kanso_shims_tls_exit(guard) };
    if evicted_count > 0 {
        record_removed_batches(evicted_count, evicted_bytes);
        RECORDED_EVICTED.fetch_add(evicted_count as u64, core::sync::atomic::Ordering::Relaxed);
    }
}

/// The game gives command buffer `c` a block of command or control memory. Later `EndRecording` drops any
/// recorded batch whose written memory overlaps what was actually recorded into the block.
unsafe fn cb_memory_given(c: *mut OunceCmdBuf, chunk: CmdMemChunk, control: bool) {
    if control {
        (*c).cur_ctrl_chunk = Some(chunk);
    } else {
        (*c).cur_cmd_chunk = Some(chunk);
    }
    if (*c).recording && !(*c).rec_chunks.contains(&chunk) {
        (*c).rec_chunks.push(chunk);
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

unsafe extern "C" fn ovk_nvnCbFenceSync(cb: *mut c_void, sync: *mut c_void, _cond: i32, _flags: i32) {
    if sync.is_null() {
        return;
    }
    crate::ovk_nvn::device::sync_mark_pending(sync as *mut crate::ovk_nvn::device::NvnSyncInline);
    cb_push_cmd(cb, OvkCmd::FenceSync { sync_addr: sync as usize as u64 });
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
    if bytes.iter().any(|&b| b != 0) && !SEEN_SET.swap(true, core::sync::atomic::Ordering::Relaxed) {
        crate::shims::core::log_rust(format_args!(
            "[ouncevk] nvnCommandBufferBindMultisampleState: a state that is not all zero: {bytes:02x?} (multisampling is not there)"
        ));
    }
}

pub fn register_cmdbuf_procs(table: &mut BTreeMap<&'static str, usize>) {
    let entries: &[(&'static str, usize)] = &[
        ("nvnCommandBufferInitialize", ovk_nvnCbInit as *const () as usize),
        ("nvnCommandBufferFinalize", ovk_nvnCbFinalize as *const () as usize),
        ("nvnCommandBufferBeginRecording", ovk_nvnCbBegin as *const () as usize),
        ("nvnCommandBufferEndRecording", ovk_nvnCbEnd as *const () as usize),
        ("nvnCommandBufferIsRecording", ovk_nvnCbIsRecording as *const () as usize),
        ("nvnCommandBufferCallCommands", ovk_nvnCbCallCommands as *const () as usize),
        ("nvnCommandBufferCopyCommands", ovk_nvnCbCopyCommands as *const () as usize),
        ("nvnCommandBufferSetTexturePool", ovk_nvnCbSetTexturePool as *const () as usize),
        ("nvnCommandBufferSetSamplerPool", ovk_nvnCbSetSamplerPool as *const () as usize),
        ("nvnCommandBufferSetRenderTargets", ovk_nvnCbSetRenderTargets as *const () as usize),
        ("nvnCommandBufferSetViewport", ovk_nvnCbSetViewport as *const () as usize),
        ("nvnCommandBufferSetViewports", ovk_nvnCbSetViewports as *const () as usize),
        ("nvnCommandBufferSetViewportSwizzles", ovk_nvnCbSetViewportSwizzles as *const () as usize),
        ("nvnCommandBufferSetDepthRange", ovk_nvnCbSetDepthRange as *const () as usize),
        ("nvnCommandBufferSetDepthRanges", ovk_nvnCbSetDepthRanges as *const () as usize),
        ("nvnCommandBufferSetScissor", ovk_nvnCbSetScissor as *const () as usize),
        ("nvnCommandBufferSetScissors", ovk_nvnCbSetScissors as *const () as usize),
        ("nvnCommandBufferSetBlendColor", ovk_nvnCbSetBlendColor as *const () as usize),
        ("nvnCommandBufferSetStencilValueMask", ovk_nvnCbSetStencilValMask as *const () as usize),
        ("nvnCommandBufferSetStencilMask", ovk_nvnCbSetStencilMask as *const () as usize),
        ("nvnCommandBufferSetStencilRef", ovk_nvnCbSetStencilRef as *const () as usize),
        ("nvnCommandBufferSetCopyRowStride", ovk_nvnCbSetCopyRowStride as *const () as usize),
        ("nvnCommandBufferSetCopyImageStride", ovk_nvnCbSetCopyImgStride as *const () as usize),
        ("nvnCommandBufferGetCopyRowStride", ovk_nvnCbGetCopyRowStride as *const () as usize),
        ("nvnCommandBufferGetCopyImageStride", ovk_nvnCbGetCopyImgStride as *const () as usize),
        ("nvnCommandBufferClearColor", ovk_nvnCbClearColor as *const () as usize),
        ("nvnCommandBufferClearColori", ovk_nvnCbClearColori as *const () as usize),
        ("nvnCommandBufferClearColorui", ovk_nvnCbClearColori as *const () as usize),
        ("nvnCommandBufferClearDepthStencil", ovk_nvnCbClearDepthStencil as *const () as usize),
        ("nvnCommandBufferClearTexture", ovk_nvnCbClearTex as *const () as usize),
        ("nvnCommandBufferClearTexturei", ovk_nvnCbClearTexi as *const () as usize),
        ("nvnCommandBufferClearTextureui", ovk_nvnCbClearTexi as *const () as usize),
        ("nvnCommandBufferBindProgram", ovk_nvnCbBindProgram as *const () as usize),
        ("nvnCommandBufferBindBlendState", ovk_nvnCbBindBlendState as *const () as usize),
        ("nvnCommandBufferBindColorState", ovk_nvnCbBindColorState as *const () as usize),
        ("nvnCommandBufferBindChannelMaskState", ovk_nvnCbBindChMaskState as *const () as usize),
        ("nvnCommandBufferBindPolygonState", ovk_nvnCbBindPolyState as *const () as usize),
        ("nvnCommandBufferBindDepthStencilState", ovk_nvnCbBindDepthState as *const () as usize),
        ("nvnCommandBufferBindVertexAttribState", ovk_nvnCbBindVtxAttribState as *const () as usize),
        ("nvnCommandBufferBindVertexStreamState", ovk_nvnCbBindVtxStreamState as *const () as usize),
        ("nvnCommandBufferBindVertexBuffer", ovk_nvnCbBindVtxBuf as *const () as usize),
        ("nvnCommandBufferBindVertexBuffers", ovk_nvnCbBindVtxBufs as *const () as usize),
        ("nvnCommandBufferBindUniformBuffer", ovk_nvnCbBindUbo as *const () as usize),
        ("nvnCommandBufferBindUniformBuffers", ovk_nvnCbBindUbos as *const () as usize),
        ("nvnCommandBufferBindUniformBuffersDeferred", ovk_nvnCbBindUbosDeferred as *const () as usize),
        ("nvnCommandBufferBindStorageBuffer", ovk_nvnCbBindSsbo as *const () as usize),
        ("nvnCommandBufferBindStorageBuffers", ovk_nvnCbBindSsbos as *const () as usize),
        ("nvnCommandBufferBindStorageBuffersDeferred", ovk_nvnCbBindSsbosDeferred as *const () as usize),
        ("nvnCommandBufferUpdateUniformBuffer", ovk_nvnCbUpdateUbo as *const () as usize),
        ("nvnCommandBufferBindTexture", ovk_nvnCbBindTex as *const () as usize),
        ("nvnCommandBufferBindTextures", ovk_nvnCbBindTexs as *const () as usize),
        ("nvnCommandBufferBindTexturesDeferred", ovk_nvnCbBindTexsDeferred as *const () as usize),
        ("nvnCommandBufferBindSeparateTexture", ovk_nvnCbBindSepTex as *const () as usize),
        ("nvnCommandBufferBindSeparateTextures", ovk_nvnCbBindSepTexs as *const () as usize),
        ("nvnCommandBufferBindSeparateSampler", ovk_nvnCbBindSepSamp as *const () as usize),
        ("nvnCommandBufferBindSeparateSamplers", ovk_nvnCbBindSepSamps as *const () as usize),
        ("nvnCommandBufferBindImage", ovk_nvnCbBindImg as *const () as usize),
        ("nvnCommandBufferBindImages", ovk_nvnCbBindImgs as *const () as usize),
        ("nvnCommandBufferDispatchCompute", ovk_nvnCbDispatchCompute as *const () as usize),
        ("nvnCommandBufferDispatchComputeIndirect", ovk_nvnCbDispatchComputeIndirect as *const () as usize),
        ("nvnCommandBufferCopyBufferToTexture", ovk_nvnCbCopyBufToTex as *const () as usize),
        ("nvnCommandBufferCopyTextureToTexture", ovk_nvnCbCopyTexToTex as *const () as usize),
        ("nvnCommandBufferCopyTextureToBuffer", ovk_nvnCbCopyTexToBuf as *const () as usize),
        ("nvnCommandBufferCopyBufferToBuffer", ovk_nvnCbCopyBufToBuf as *const () as usize),
        ("nvnCommandBufferClearBuffer", ovk_nvnCbClearBuffer as *const () as usize),
        ("nvnCommandBufferDrawTexture", ovk_nvnCbDrawTex as *const () as usize),
        ("nvnCommandBufferDrawArrays", ovk_nvnCbDrawArrays as *const () as usize),
        ("nvnCommandBufferDrawArraysInstanced", ovk_nvnCbDrawArraysInstanced as *const () as usize),
        ("nvnCommandBufferDrawArraysIndirect", ovk_nvnCbDrawArraysIndirect as *const () as usize),
        ("nvnCommandBufferDrawElements", ovk_nvnCbDrawElements as *const () as usize),
        ("nvnCommandBufferDrawElementsBaseVertex", ovk_nvnCbDrawElementsBaseVertex as *const () as usize),
        ("nvnCommandBufferDrawElementsInstanced", ovk_nvnCbDrawElementsInstanced as *const () as usize),
        ("nvnCommandBufferDrawElementsIndirect", ovk_nvnCbDrawElementsIndirect as *const () as usize),
        ("nvnCommandBufferSetRenderEnable", ovk_nvnCbSetRenderEnable as *const () as usize),
        ("nvnCommandBufferSetRenderEnableConditional", ovk_nvnCbSetRenderEnableConditional as *const () as usize),
        ("nvnCommandBufferResetCounter", ovk_nvnCbResetCounter as *const () as usize),
        ("nvnCommandBufferSetRasterizerDiscard", ovk_nvnCbSetRasterizerDiscard as *const () as usize),
        ("nvnCommandBufferSetDepthClamp", ovk_nvnCbSetDepthClamp as *const () as usize),
        ("nvnCommandBufferSetDepthBounds", ovk_nvnCbSetDepthBounds as *const () as usize),
        ("nvnCommandBufferSetPolygonOffsetClamp", ovk_nvnCbSetPolygonOffsetClamp as *const () as usize),
        ("nvnCommandBufferSetPrimitiveRestart", ovk_nvnCbSetPrimitiveRestart as *const () as usize),
        ("nvnCommandBufferDownsample", ovk_nvnCbDownsample as *const () as usize),
        ("nvnCommandBufferTiledDownsample", ovk_nvnCbDownsample as *const () as usize),
        ("nvnCommandBufferSetMemoryCallback", ovk_nvnCbSetMemCb as *const () as usize),
        ("nvnCommandBufferSetMemoryCallbackData", ovk_nvnCbSetMemCbData as *const () as usize),
        ("nvnCommandBufferGetMemoryCallback", ovk_nvnCbGetMemCb as *const () as usize),
        ("nvnCommandBufferGetMemoryCallbackData", ovk_nvnCbGetMemCbData as *const () as usize),
        ("nvnCommandBufferAddCommandMemory", ovk_nvnCbAddCmdMem as *const () as usize),
        ("nvnCommandBufferAddControlMemory", ovk_nvnCbAddCtrlMem as *const () as usize),
        ("nvnCommandBufferGetCommandMemorySize", ovk_nvnCbGetCmdSize as *const () as usize),
        ("nvnCommandBufferGetControlMemorySize", ovk_nvnCbGetCtrlSize as *const () as usize),
        ("nvnCommandBufferGetCommandMemoryFree", ovk_nvnCbGetCmdFree as *const () as usize),
        ("nvnCommandBufferGetControlMemoryFree", ovk_nvnCbGetCtrlFree as *const () as usize),
        ("nvnCommandBufferGetCommandMemoryUsed", ovk_nvnCbGetCmdUsed as *const () as usize),
        ("nvnCommandBufferGetControlMemoryUsed", ovk_nvnCbGetCtrlUsed as *const () as usize),
        ("nvnCommandBufferReportValue", ovk_nvnCbReportValue as *const () as usize),
        ("nvnCommandBufferReportCounter", ovk_nvnCbReportCounter as *const () as usize),
        ("nvnCommandBufferSignalEvent", ovk_nvnCbSignalEvent as *const () as usize),
        // Kanso serializes all command submissions on a single Vulkan queue in submission order.
        ("nvnCommandBufferWaitEvent", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferBindMultisampleState", ovk_nvnCbBindMultisampleState as *const () as usize),
        // ZCull is a depth-test shortcut of the console's GPU. Saving and restoring its data has no effect on
        // the picture, and this GPU keeps no such data.
        ("nvnCommandBufferSaveZCullData", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferRestoreZCullData", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferBarrier", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferWaitSync", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferFenceSync", ovk_nvnCbFenceSync as *const () as usize),
        ("nvnCommandBufferSetShaderScratchMemory", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferSetTiledCacheAction", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferSetTiledCacheTileSize", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferDiscardColor", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferDiscardDepthStencil", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferBindTransformFeedbackBuffer", ovk_nvnCbBindTransformFeedbackBuffer as *const () as usize),
        ("nvnCommandBufferBindTransformFeedbackBuffers", ovk_nvnCbBindTransformFeedbackBuffers as *const () as usize),
        ("nvnCommandBufferBeginTransformFeedback", ovk_nvnCbBeginTransformFeedback as *const () as usize),
        ("nvnCommandBufferEndTransformFeedback", ovk_nvnCbEndTransformFeedback as *const () as usize),
        ("nvnCommandBufferDrawTransformFeedback", ovk_nvnCbDrawTransformFeedback as *const () as usize),
        ("nvnCommandBufferSetAlphaRef", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferSetConservativeRasterEnable", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferSetPointSize", ovk_nvnCbNoop as *const () as usize),
        ("nvnCommandBufferSetLineWidth", ovk_nvnCbNoop as *const () as usize),
    ];
    for &(name, addr) in entries {
        table.insert(name, addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recording into a known command buffer must not wait for `NVN_TABLES`: the replay holds it often, and three
    /// recording threads waiting for it held Super Smash Bros. Ultimate at about 21 fps (run 2026-12-10-ssbu33).
    #[test]
    fn recording_into_a_known_command_buffer_does_not_wait_for_the_table_lock() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let cb_obj = Box::leak(Box::new([0u8; 64]));
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        let key = cb as usize;
        let first = unsafe { find_or_alloc_cb(cb) } as usize;
        assert_ne!(first, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let tbl = NVN_TABLES.lock();
        std::thread::spawn(move || {
            let again = unsafe { find_or_alloc_cb(key as *mut c_void) } as usize;
            let found = unsafe { ovk_find_cb(key as *const c_void) } as usize;
            let _ = tx.send((again, found));
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(5));
        drop(tbl);
        assert_eq!(got, Ok((first, first)), "the lookup waited for NVN_TABLES");
        unsafe { ovk_nvnCbFinalize(cb) };
        // An ended command buffer is not found through the index any more.
        assert!(unsafe { ovk_find_cb(cb) }.is_null());
    }

    #[test]
    fn cmdbuf_add_memory_4byte_alignment_and_deferred_ir_recording() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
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
            assert!(Arc::ptr_eq(&cmds, &resolve_recorded_cmds(rec_h).unwrap()));
            assert_eq!(cmds.len(), 4);
            assert!(matches!(cmds[0], OvkCmd::SetViewportSwizzles { first: 0, swizzle } if swizzle == swz));
            assert!(matches!(cmds[1], OvkCmd::ClearDepth { depth_mask: true, stencil_mask: 0xFF, .. }));
            assert!(matches!(cmds[2], OvkCmd::ReportValue { val: 0x1234, addr: 0x8000_0000 }));
            assert!(matches!(cmds[3], OvkCmd::ReportCounter { kind: 1, addr: 0x8000_0010 }));

            ovk_nvnCbFinalize(cb);
            // NVN recorded command handles outlive nvnCommandBufferFinalize until explicitly finalized or overwritten.
            assert!(resolve_recorded_cmds(rec_h).is_some());
            assert!(matches!(cmds[3], OvkCmd::ReportCounter { kind: 1, addr: 0x8000_0010 }));

            if let Some(slot) = decode_rec_handle(rec_h) {
                let mut tbl = NVN_TABLES.lock();
                if let Some(removed) = tbl.remove_recorded_batch(slot) {
                    record_removed_batches(1, removed.approx_bytes);
                }
            }
            assert!(resolve_recorded_cmds(rec_h).is_none());
        }
    }

    #[test]
    fn bind_sep_samp_decodes_bits_20_to_31_with_sampler_pool_base() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        let mut sp_obj = [0u8; 64];
        let sp = sp_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.samp_pools.push(Box::new(crate::ovk_types::OunceDescPool {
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
            assert_eq!(cmds.len(), 4);
            assert!(matches!(cmds[0], OvkCmd::BindSepSamp { stage: 0, slot: 0, handle: 3 }));
            assert!(matches!(cmds[1], OvkCmd::BindSepSamp { stage: 1, slot: 1, handle: 0xFFF }));
            assert!(matches!(cmds[2], OvkCmd::SetSampPoolBase { base: 100 }));
            assert!(matches!(cmds[3], OvkCmd::BindSepSamp { stage: 3, slot: 0, handle: 103 }));

            ovk_nvnCbFinalize(cb);
            NVN_TABLES.lock().samp_pools.retain(|p| p.key_obj != sp as usize as u64);
        }
    }

    #[test]
    fn set_render_targets_captures_views_and_depth_ranges_clear_buffer_record() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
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
            let mut t0 = [0u64; 2];
            let mut t1 = [0u64; 2];
            let mut td = [0u64; 2];
            let t0_addr = t0.as_ptr() as usize as u64;
            let t1_addr = t1.as_ptr() as usize as u64;
            let td_addr = td.as_ptr() as usize as u64;
            let cols = [t0.as_mut_ptr() as *mut c_void, t1.as_mut_ptr() as *mut c_void];
            let views = [&v0 as *const NvnTexViewShadow, core::ptr::null()];
            ovk_nvnCbSetRenderTargets(cb, 2, cols.as_ptr(), views.as_ptr(), td.as_mut_ptr() as *mut c_void, &dv);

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
                    assert_eq!(colors[0], t0_addr);
                    assert_eq!(colors[1], t1_addr);
                    assert_eq!(color_mips[0], 3);
                    assert_eq!(color_layers[0], 2);
                    assert_eq!(color_mips[1], 0);
                    // The second colour target has no view: all layers of its texture.
                    assert_eq!(color_layers[1], kanso_vk::target_layers::ALL_LAYERS);
                    assert_eq!(color_layers[2], 0);
                    assert_eq!(depth, td_addr);
                    assert_eq!(depth_mip, 1);
                    assert_eq!(depth_layer, 4);
                }
                _ => panic!("expected SetRenderTargets"),
            }
            assert!(
                matches!(cmds[1], OvkCmd::SetDepthRange { near_val, far_val } if near_val == 0.25 && far_val == 0.75)
            );
            assert!(matches!(cmds[2], OvkCmd::ClearBuf { addr: 0x1_0000_0000, size: 256, val: 0xDEAD_BEEF }));

            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn set_render_targets_emits_formats_only_when_view_has_format() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        let mut t0 = [0u64; 2];
        let v_no_fmt = NvnTexViewShadow { flags: OVK_VIEW_HAS_LEVELS, min_level: 1, ..NvnTexViewShadow::default() };
        let v_fmt = NvnTexViewShadow {
            flags: OVK_VIEW_HAS_LEVELS | OVK_VIEW_HAS_FORMAT,
            min_level: 0,
            format: 0x2f,
            ..NvnTexViewShadow::default()
        };
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            let cols = [t0.as_mut_ptr() as *mut c_void];

            ovk_nvnCbBegin(cb);
            let views_no = [&v_no_fmt as *const NvnTexViewShadow];
            ovk_nvnCbSetRenderTargets(cb, 1, cols.as_ptr(), views_no.as_ptr(), null_mut(), core::ptr::null());
            let cmds_no = resolve_recorded_cmds(ovk_nvnCbEnd(cb)).expect("cmds_no");
            assert_eq!(cmds_no.len(), 1);
            assert!(matches!(cmds_no[0], OvkCmd::SetRenderTargets { .. }));

            ovk_nvnCbBegin(cb);
            let views_yes = [&v_fmt as *const NvnTexViewShadow];
            ovk_nvnCbSetRenderTargets(cb, 1, cols.as_ptr(), views_yes.as_ptr(), null_mut(), core::ptr::null());
            let cmds_yes = resolve_recorded_cmds(ovk_nvnCbEnd(cb)).expect("cmds_yes");
            assert_eq!(cmds_yes.len(), 2);
            assert!(matches!(cmds_yes[0], OvkCmd::SetRenderTargets { .. }));
            assert_eq!(cmds_yes[1], OvkCmd::SetRenderTargetFormats { color_formats: [0x2f, 0, 0, 0, 0, 0, 0, 0] });

            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn sep_tex_and_samp_slots_up_to_127_and_new_nvn_commands_record() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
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
            let ds_src = [0u64; 2];
            let ds_dst = [0u64; 2];
            let ds_src_addr = ds_src.as_ptr() as usize as u64;
            let ds_dst_addr = ds_dst.as_ptr() as usize as u64;
            ovk_nvnCbDownsample(cb, ds_src.as_ptr() as *const c_void, ds_dst.as_ptr() as *const c_void);

            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(cmds.len(), 13);
            assert!(matches!(cmds[0], OvkCmd::BindSepTex { stage: 1, slot: 127, handle: 42 }));
            assert!(matches!(cmds[1], OvkCmd::BindSepSamp { stage: 1, slot: 127, handle: 7 }));
            assert!(matches!(cmds[2], OvkCmd::DrawArraysIndirect { mode: 4, indirect_addr: 0x1_0000_0000 }));
            assert!(matches!(
                cmds[3],
                OvkCmd::DrawElementsIndirect {
                    mode: 4,
                    index_type: 2,
                    index_addr: 0x1_0000_0100,
                    indirect_addr: 0x1_0000_0200,
                }
            ));
            assert!(matches!(cmds[4], OvkCmd::DispatchComputeIndirect { indirect_addr: 0x1_0000_0300 }));
            assert!(matches!(cmds[5], OvkCmd::SetRenderEnable { enable: false }));
            assert!(matches!(cmds[6], OvkCmd::SetRenderEnableConditional { mode: 1, addr: 0x1_0000_0400 }));
            assert!(matches!(cmds[7], OvkCmd::ResetCounter { kind: 2 }));
            assert!(matches!(cmds[8], OvkCmd::SetRasterizerDiscard { discard: true }));
            assert!(matches!(cmds[9], OvkCmd::SetDepthClamp { enable: true }));
            assert!(matches!(cmds[10], OvkCmd::SetPolygonOffsetClamp { factor: 1.25, units: -2.5, clamp: 0.5 }));
            assert!(matches!(cmds[11], OvkCmd::SetPrimitiveRestart { enable: true, index: -1 }));
            assert!(matches!(cmds[12], OvkCmd::Downsample { src, dst } if src == ds_src_addr && dst == ds_dst_addr));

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
            assert!(table.contains_key("nvnCommandBufferDrawTransformFeedback"));
        }
    }

    #[test]
    fn draw_transform_feedback_records_cmd_and_is_registered() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbDrawTransformFeedback(cb, 4, 0x1_0000_5000);
            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(cmds.len(), 1);
            assert!(matches!(cmds[0], OvkCmd::DrawTransformFeedback { mode: 4, control_addr: 0x1_0000_5000 }));
            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn set_depth_bounds_records_and_is_registered() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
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
                    OvkCmd::SetDepthBounds { enable: true, min: 0.25, max: 0.5 },
                    OvkCmd::SetDepthBounds { enable: true, min: 0.0, max: 1.0 },
                    OvkCmd::SetDepthBounds { enable: false, min: 0.0, max: 1.0 },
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

    /// Pokemon Brilliant Diamond records command sets into a ring of command memory and never finalizes the
    /// handles: the copies piled up on the host heap (about 30 MiB/s) until an allocation failed (run bdsp37).
    #[test]
    fn a_recorded_batch_is_dropped_when_its_command_memory_is_given_again() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 16];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, core::ptr::null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x1000, 0x1000);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 256);

            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 1, 0x8000_0000);
            let first = ovk_nvnCbEnd(cb);

            // New memory for the next recording: the first batch stays valid.
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x2000, 0x1000);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 2, 0x8000_0000);
            let second = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(first).is_some());
            assert!(resolve_recorded_cmds(second).is_some());

            // Sub-allocating the unused tail (0x1800) and recording into it does not invalidate `first` (`0x1000..0x1010`).
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x1800, 0x100);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 3, 0x8000_0000);
            let _tail = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(first).is_some());
            assert!(resolve_recorded_cmds(second).is_some());

            // Re-recording into the actual recorded range (`0x1000..0x1010`) invalidates `first` while keeping `second`.
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x1000, 0x100);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 4, 0x8000_0000);
            let _overwrite = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(first).is_none());
            assert!(resolve_recorded_cmds(second).is_some());

            // The same offsets in another pool are other memory.
            let other = [0u8; 16];
            ovk_nvnCbAddCmdMem(cb, other.as_ptr() as *const c_void, 0x2000, 0x1000);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 5, 0x8000_0000);
            let _other_rec = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(second).is_some());

            // Re-recording into control memory (`ctrl_p`) drops batches previously written into those control bytes,
            // even when using a non-overlapping command memory offset (`0x3000`).
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x3000, 0x1000);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 256);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 6, 0x8000_0000);
            let _ctrl1 = ovk_nvnCbEnd(cb);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 7, 0x8000_0000);
            let _ctrl2 = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(second).is_none());
            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn apply_view_layers_to_region_offsets_cubemap_and_1d_array() {
        let mut cube_view = NvnTexViewShadow::default();
        cube_view.set_layers(3, 1);
        assert_eq!(
            apply_view_layers_to_region(8, Some(&cube_view), None),
            NvnCopyRegion { zoffset: 3, depth: 1, ..NvnCopyRegion::default() }
        );
        let partial = NvnCopyRegion { xoffset: 4, yoffset: 8, zoffset: 1, width: 16, height: 16, depth: 2 };
        assert_eq!(
            apply_view_layers_to_region(8, Some(&cube_view), Some(partial)),
            NvnCopyRegion { xoffset: 4, yoffset: 8, zoffset: 4, width: 16, height: 16, depth: 2 }
        );

        let mut arr1d_view = NvnTexViewShadow::default();
        arr1d_view.set_layers(2, 3);
        assert_eq!(
            apply_view_layers_to_region(3, Some(&arr1d_view), None),
            NvnCopyRegion { yoffset: 2, height: 3, ..NvnCopyRegion::default() }
        );
        // Buffer textures (target=10) never receive array layer offsets.
        assert_eq!(apply_view_layers_to_region(10, Some(&cube_view), Some(partial)), partial);
    }

    #[test]
    fn ovk_nvn_cb_end_and_memory_given_recycle_cmd_vec() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        NVN_TABLES.lock().recycled_cmd_vecs.clear();

        let mut cb_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 64];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, core::ptr::null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x3000, 0x1000);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 256);

            ovk_nvnCbBegin(cb);
            for i in 0..1024u32 {
                ovk_nvnCbReportValue(cb, i, 0x8000_0000);
            }
            let h1 = ovk_nvnCbEnd(cb);
            let cap1 = resolve_recorded_cmds(h1).expect("first batch").capacity();
            assert!(cap1 >= 1024);

            // Re-recording over `0x3000` frees `h1`, returning its large Vec for `cb`'s next recording (`h3`).
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x3000, 0x1000);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 77, 0x8000_0000);
            let h2 = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(h1).is_none());
            let b2 = resolve_recorded_cmds(h2).expect("second batch");
            assert_eq!(b2.len(), 1);

            // A tiny recording must not hoard the recycled large buffer capacity; it clones an exact-fit Vec
            // and leaves the large capacity in `recycled_cmd_vecs` for another large recording.
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 88, 0x8000_0000);
            let h3 = ovk_nvnCbEnd(cb);
            let b3 = resolve_recorded_cmds(h3).expect("third batch");
            assert_eq!(b3.len(), 1);
            assert!(b3.capacity() < cap1);
            assert!(!NVN_TABLES.lock().recycled_cmd_vecs.is_empty());

            // A subsequent large recording reuses the recycled Vec with preserved capacity.
            ovk_nvnCbBegin(cb);
            for i in 0..1024u32 {
                ovk_nvnCbReportValue(cb, i, 0x8000_0000);
            }
            let h4 = ovk_nvnCbEnd(cb);
            let b4 = resolve_recorded_cmds(h4).expect("fourth batch");
            assert_eq!(b4.len(), 1024);
            assert!(b4.capacity() >= cap1);

            ovk_nvnCbFinalize(cb);
        }
        NVN_TABLES.lock().recycled_cmd_vecs.clear();
    }

    #[test]
    fn command_and_control_memory_used_track_segments_without_per_cmd_ctrl_bloat() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        NVN_TABLES.lock().recycled_cmd_vecs.clear();

        let mut cb_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 64];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, core::ptr::null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x1000, 0x2000);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 1024);

            ovk_nvnCbBegin(cb);
            assert_eq!(ovk_nvnCbGetCmdUsed(cb), 0);
            assert_eq!(ovk_nvnCbGetCtrlUsed(cb), 0);

            for i in 0..100u32 {
                ovk_nvnCbReportValue(cb, i, 0x8000_0000);
            }
            assert_eq!(ovk_nvnCbGetCmdUsed(cb), 100 * CMD_MEM_PER_CMD);
            assert_eq!(ovk_nvnCbGetCmdUsed(cb) % 8, 0);
            assert_eq!(ovk_nvnCbGetCmdFree(cb), 0x2000 - 100 * CMD_MEM_PER_CMD);
            assert_eq!(ovk_nvnCbGetCtrlUsed(cb), CTRL_MEM_SEGMENT);
            assert_eq!(ovk_nvnCbGetCtrlFree(cb), 1024 - CTRL_MEM_SEGMENT);

            // Adding another command memory chunk mid-recording charges one segment descriptor.
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x4000, 0x1000);
            assert_eq!(ovk_nvnCbGetCtrlUsed(cb), CTRL_MEM_SEGMENT + CTRL_MEM_EXTRA_SEGMENT);
            assert_eq!(ovk_nvnCbGetCtrlFree(cb), 1024 - CTRL_MEM_SEGMENT - CTRL_MEM_EXTRA_SEGMENT);

            let recorded = ovk_nvnCbEnd(cb);

            let mut ctrl2 = [0u8; 1024];
            let ctrl2_p = ctrl2.as_mut_ptr() as *mut c_void;
            // Calling a recorded command buffer charges only control memory, not command memory.
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x5000, 0x2000);
            ovk_nvnCbAddCtrlMem(cb, ctrl2_p, 1024);
            ovk_nvnCbBegin(cb);
            assert_eq!(ovk_nvnCbGetCmdUsed(cb), 0);
            assert_eq!(ovk_nvnCbGetCtrlUsed(cb), 0);

            ovk_nvnCbCallCommands(cb, 1, &recorded);
            assert_eq!(ovk_nvnCbGetCmdUsed(cb), 0);
            assert_eq!(ovk_nvnCbGetCtrlUsed(cb), CTRL_MEM_SEGMENT);
            assert_eq!(ovk_nvnCbGetCtrlFree(cb), 1024 - CTRL_MEM_SEGMENT);

            ovk_nvnCbCallCommands(cb, 1, &recorded);
            assert_eq!(ovk_nvnCbGetCmdUsed(cb), 0);
            assert_eq!(ovk_nvnCbGetCtrlUsed(cb), CTRL_MEM_SEGMENT + CTRL_MEM_PER_CALL);
            assert_eq!(ovk_nvnCbGetCtrlFree(cb), 1024 - CTRL_MEM_SEGMENT - CTRL_MEM_PER_CALL);

            ovk_nvnCbFinalize(cb);
        }
        NVN_TABLES.lock().recycled_cmd_vecs.clear();
    }

    #[test]
    fn finalizing_backing_pool_frees_only_batches_in_that_pool() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        NVN_TABLES.lock().recycled_cmd_vecs.clear();

        let mut cb_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let pool_a = [0u8; 64];
        let pool_b = [0u8; 64];
        let mut ctrl = [0u8; 512];
        let pool_a_p = pool_a.as_ptr() as *const c_void;
        let pool_b_p = pool_b.as_ptr() as *const c_void;
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, core::ptr::null_mut()), 1);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 512);

            ovk_nvnCbAddCmdMem(cb, pool_a_p, 0x1000, 0x1000);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 10, 0x8000_0000);
            let h_a = ovk_nvnCbEnd(cb);

            ovk_nvnCbAddCmdMem(cb, pool_b_p, 0x1000, 0x1000);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 20, 0x8000_0000);
            let h_b = ovk_nvnCbEnd(cb);

            ovk_nvnCbFinalize(cb);
            assert!(resolve_recorded_cmds(h_a).is_some());
            assert!(resolve_recorded_cmds(h_b).is_some());

            {
                let mut tbl = NVN_TABLES.lock();
                free_recorded_batches_for_pool_locked(&mut tbl, pool_a_p as usize as u64);
            }
            assert!(resolve_recorded_cmds(h_a).is_none());
            assert!(resolve_recorded_cmds(h_b).is_some());

            {
                let mut tbl = NVN_TABLES.lock();
                free_recorded_batches_for_pool_locked(&mut tbl, pool_b_p as usize as u64);
            }
            assert!(resolve_recorded_cmds(h_b).is_none());
        }
        NVN_TABLES.lock().recycled_cmd_vecs.clear();
    }

    #[test]
    fn call_commands_only_batch_does_not_claim_command_memory() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_mem = [0u8; 256];
        let mut cb_call_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let cb_call = cb_call_mem.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 64];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        let mut ctrl_call = [0u8; 1024];
        let ctrl_call_p = ctrl_call.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x2000, 0x1000);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 1024);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 1, 0x8000_0000);
            let h_sub = ovk_nvnCbEnd(cb);

            assert_eq!(ovk_nvnCbInit(cb_call, null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb_call, pool_p, 0x1000, 0x1000);
            ovk_nvnCbAddCtrlMem(cb_call, ctrl_call_p, 1024);
            ovk_nvnCbBegin(cb_call);
            ovk_nvnCbCallCommands(cb_call, 1, &h_sub);
            let h1 = ovk_nvnCbEnd(cb_call);
            assert_eq!(ovk_nvnCbGetCmdUsed(cb_call), 0);

            // Reusing the command memory at 0x1000 must NOT free the CallCommands-only batch `h1`.
            ovk_nvnCbAddCmdMem(cb_call, pool_p, 0x1000, 0x1000);
            assert!(resolve_recorded_cmds(h1).is_some());

            ovk_nvnCbFinalize(cb);
            ovk_nvnCbFinalize(cb_call);
        }
    }

    #[test]
    fn copy_commands_charges_command_memory_and_advances_cursor() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_mem = [0u8; 256];
        let mut cb_copy_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let cb_copy = cb_copy_mem.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 64];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        let mut ctrl_copy = [0u8; 1024];
        let ctrl_copy_p = ctrl_copy.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x1000, 0x1000);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 1024);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 1, 0x8000_0000);
            ovk_nvnCbReportValue(cb, 2, 0x8000_0004);
            let h_src = ovk_nvnCbEnd(cb);

            assert_eq!(ovk_nvnCbInit(cb_copy, null_mut()), 1);
            let base = 0x4000i64;
            ovk_nvnCbAddCmdMem(cb_copy, pool_p, base, 0x1000);
            ovk_nvnCbAddCtrlMem(cb_copy, ctrl_copy_p, 1024);
            ovk_nvnCbBegin(cb_copy);
            ovk_nvnCbCopyCommands(cb_copy, 1, &h_src);
            let used = ovk_nvnCbGetCmdUsed(cb_copy);
            assert_eq!(used, 2 * CMD_MEM_PER_CMD);
            let h_copy = ovk_nvnCbEnd(cb_copy);

            // Sub-allocating immediately after `used` preserves `h_copy`.
            ovk_nvnCbAddCmdMem(cb_copy, pool_p, base + used as i64, 0x100);
            assert!(resolve_recorded_cmds(h_copy).is_some());

            ovk_nvnCbFinalize(cb);
            ovk_nvnCbFinalize(cb_copy);
        }
    }

    #[test]
    fn multi_chunk_recording_trims_last_chunk_for_tail_suballocation() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 64];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x1000, 0x100);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 1024);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 1, 0x8000_0000);

            ovk_nvnCbAddCmdMem(cb, pool_p, 0x2000, 0x1000);
            ovk_nvnCbReportValue(cb, 2, 0x8000_0004);
            let h = ovk_nvnCbEnd(cb);

            // Tail sub-allocation at 0x2000 + CMD_MEM_PER_CMD keeps `h` alive.
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x2000 + CMD_MEM_PER_CMD as i64, 0x100);
            assert!(resolve_recorded_cmds(h).is_some());

            // Re-recording over 0x2000 frees `h`.
            ovk_nvnCbAddCmdMem(cb, pool_p, 0x2000, 0x100);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbReportValue(cb, 3, 0x8000_0008);
            let _h2 = ovk_nvnCbEnd(cb);
            assert!(resolve_recorded_cmds(h).is_none());

            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn add_command_memory_min_size_512_preserves_adjacent_packed_batch() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let pool = [0u8; 64];
        let pool_p = pool.as_ptr() as *const c_void;
        let mut ctrl = [0u8; 1024];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbAddCmdMem(cb, pool_p, 4608, 4096);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 1024);

            // Batch A uses 15 cmds (4608..4848, ctrl 0..32); Batch B follows immediately at 4848..4976 (ctrl 32..64).
            ovk_nvnCbBegin(cb);
            for i in 0..15u32 {
                ovk_nvnCbReportValue(cb, i, 0x8000_0000);
            }
            let h_a = ovk_nvnCbEnd(cb);

            ovk_nvnCbBegin(cb);
            for i in 0..8u32 {
                ovk_nvnCbReportValue(cb, 100 + i, 0x8000_0000);
            }
            let h_b = ovk_nvnCbEnd(cb);

            // Re-record Batch A using NVN's minimum command/control chunk sizes (512 / 256) extending past 4848.
            // Because overlap invalidation checks the actual written range (4608..4848, ctrl 0..32) at EndRecording,
            // adjacent Batch B must remain intact.
            ovk_nvnCbAddCmdMem(cb, pool_p, 4608, 512);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 256);
            ovk_nvnCbBegin(cb);
            for i in 0..15u32 {
                ovk_nvnCbReportValue(cb, 200 + i, 0x8000_0000);
            }
            let h_a2 = ovk_nvnCbEnd(cb);

            assert!(resolve_recorded_cmds(h_a).is_none());
            assert!(resolve_recorded_cmds(h_a2).is_some());
            assert!(resolve_recorded_cmds(h_b).is_some());

            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn empty_recording_returns_sentinel_without_leaking_recorded_batch_count() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut cb_mem = [0u8; 256];
        let cb = cb_mem.as_mut_ptr() as *mut c_void;
        let mut ctrl = [0u8; 256];
        let ctrl_p = ctrl.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbAddCtrlMem(cb, ctrl_p, 256);

            let (count_before, bytes_before, _) = recorded_mem_stats();
            let batches_before = NVN_TABLES.lock().recorded_batches.len();

            ovk_nvnCbBegin(cb);
            let h_empty = ovk_nvnCbEnd(cb);
            assert_eq!(h_empty, make_rec_handle(EMPTY_REC_SLOT));

            let (count_after, bytes_after, _) = recorded_mem_stats();
            assert_eq!(count_after, count_before);
            assert_eq!(bytes_after, bytes_before);
            assert_eq!(NVN_TABLES.lock().recorded_batches.len(), batches_before);

            let resolved = resolve_recorded_cmds(h_empty).expect("empty sentinel resolves");
            assert!(resolved.is_empty());

            let misses_before = RECORDED_CALL_MISS.load(core::sync::atomic::Ordering::Relaxed);
            ovk_nvnCbBegin(cb);
            ovk_nvnCbCallCommands(cb, 1, &h_empty);
            ovk_nvnCbCopyCommands(cb, 1, &h_empty);
            let h_outer = ovk_nvnCbEnd(cb);
            assert_eq!(h_outer, make_rec_handle(EMPTY_REC_SLOT));
            assert_eq!(RECORDED_CALL_MISS.load(core::sync::atomic::Ordering::Relaxed), misses_before);

            crate::ovk_nvn::device::ovk_nvnDeviceFinalizeCommandHandle(null_mut(), h_empty);
            assert_eq!(NVN_TABLES.lock().recorded_batches.len(), batches_before);

            ovk_nvnCbFinalize(cb);
        }
    }

    #[test]
    fn wait_event_is_registered_in_cmdbuf_procs() {
        let mut table = alloc::collections::BTreeMap::new();
        register_cmdbuf_procs(&mut table);
        assert_ne!(table.get("nvnCommandBufferWaitEvent").copied().unwrap_or(0), 0);
    }

    #[test]
    fn set_render_targets_resolves_reused_copied_texture_slot_at_record_time() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut procs = alloc::collections::BTreeMap::new();
        crate::ovk_nvn::tex::register_tex_procs(&mut procs);
        let tb_defaults: unsafe extern "C" fn(*mut c_void) =
            unsafe { core::mem::transmute(procs["nvnTextureBuilderSetDefaults"]) };
        let tb_size2d: unsafe extern "C" fn(*mut c_void, i32, i32) =
            unsafe { core::mem::transmute(procs["nvnTextureBuilderSetSize2D"]) };
        let tb_fmt: unsafe extern "C" fn(*mut c_void, i32) =
            unsafe { core::mem::transmute(procs["nvnTextureBuilderSetFormat"]) };
        let tex_init: unsafe extern "C" fn(*mut c_void, *const c_void) -> i32 =
            unsafe { core::mem::transmute(procs["nvnTextureInitialize"]) };
        let tex_fin: unsafe extern "C" fn(*mut c_void) = unsafe { core::mem::transmute(procs["nvnTextureFinalize"]) };

        let mut tb = [0u8; 256];
        let mut tex_a = [0u64; 24];
        let mut tex_b = [0u64; 24];
        let mut tex_d = [0u64; 24];
        let mut color_slot = [0u64; 24];
        let mut depth_slot = [0u64; 24];
        let mut cb_obj = [0u8; 64];
        let cb = cb_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            let tbp = tb.as_mut_ptr() as *mut c_void;
            tb_defaults(tbp);
            tb_size2d(tbp, 128, 128);
            tb_fmt(tbp, 0x25);
            assert_eq!(tex_init(tex_a.as_mut_ptr() as *mut c_void, tbp), 1);
            assert_eq!(tex_init(tex_b.as_mut_ptr() as *mut c_void, tbp), 1);
            tb_fmt(tbp, 0x32);
            assert_eq!(tex_init(tex_d.as_mut_ptr() as *mut c_void, tbp), 1);

            let key_a = tex_a[1];
            let key_b = tex_b[1];
            let key_d = tex_d[1];
            assert!(crate::ovk_nvn::is_synthetic_tex_key(key_a));
            assert!(crate::ovk_nvn::is_synthetic_tex_key(key_b));
            assert!(crate::ovk_nvn::is_synthetic_tex_key(key_d));
            let slot_c_addr = color_slot.as_ptr() as usize as u64;
            let slot_d_addr = depth_slot.as_ptr() as usize as u64;
            let resolve = |p: *const c_void| {
                if p.is_null() {
                    0
                } else {
                    crate::ovk_nvn::ovk_resolve_texture_key_with_mark(p, || {
                        core::ptr::read_unaligned(p as *const [u64; 2])
                    })
                    .unwrap_or(p as usize as u64)
                }
            };

            assert_eq!(ovk_nvnCbInit(cb, null_mut()), 1);
            ovk_nvnCbBegin(cb);

            color_slot.copy_from_slice(&tex_a);
            depth_slot.copy_from_slice(&tex_d);
            let cols = [color_slot.as_mut_ptr() as *mut c_void];
            record_set_render_targets(
                cb,
                1,
                cols.as_ptr(),
                core::ptr::null(),
                depth_slot.as_mut_ptr() as *mut c_void,
                core::ptr::null(),
                resolve,
            );

            color_slot.copy_from_slice(&tex_b);
            record_set_render_targets(cb, 1, cols.as_ptr(), core::ptr::null(), null_mut(), core::ptr::null(), resolve);

            color_slot.fill(0);
            depth_slot.fill(0);

            let rec_h = ovk_nvnCbEnd(cb);
            let cmds = resolve_recorded_cmds(rec_h).expect("recorded cmds");
            assert_eq!(cmds.len(), 2);
            match cmds[0] {
                OvkCmd::SetRenderTargets { colors, depth, num_colors, .. } => {
                    assert_eq!(num_colors, 1);
                    assert_eq!(colors[0], key_a);
                    assert_ne!(colors[0], slot_c_addr);
                    assert_eq!(depth, key_d);
                    assert_ne!(depth, slot_d_addr);
                }
                _ => panic!("expected SetRenderTargets for cmd 0"),
            }
            match cmds[1] {
                OvkCmd::SetRenderTargets { colors, depth, num_colors, .. } => {
                    assert_eq!(num_colors, 1);
                    assert_eq!(colors[0], key_b);
                    assert_ne!(colors[0], slot_c_addr);
                    assert_eq!(depth, 0);
                }
                _ => panic!("expected SetRenderTargets for cmd 1"),
            }

            ovk_nvnCbFinalize(cb);
            tex_fin(tex_a.as_mut_ptr() as *mut c_void);
            tex_fin(tex_b.as_mut_ptr() as *mut c_void);
            tex_fin(tex_d.as_mut_ptr() as *mut c_void);
        }
    }

    #[test]
    fn call_and_copy_commands_fast_path_grows_and_reuses_capacity() {
        let mut src_cb = [0u8; 64];
        let mut dst_cb = [0u8; 64];
        let src = src_cb.as_mut_ptr() as *mut c_void;
        let dst = dst_cb.as_mut_ptr() as *mut c_void;
        unsafe {
            assert_eq!(ovk_nvnCbInit(src, null_mut()), 1);
            assert_eq!(ovk_nvnCbInit(dst, null_mut()), 1);
            ovk_nvnCbBegin(src);
            cb_push_cmd(src, OvkCmd::BindColor { val: 11 });
            cb_push_cmd(src, OvkCmd::BindPoly { val: 22 });
            let rec_h = ovk_nvnCbEnd(src);

            let empty_h = make_rec_handle(EMPTY_REC_SLOT);
            let handles = [rec_h, empty_h, rec_h];

            // First call grows dst from capacity 0 (drops NVN_TABLES before reserve), then reuses capacity.
            ovk_nvnCbBegin(dst);
            ovk_nvnCbCallCommands(dst, handles.len() as i32, handles.as_ptr());
            let dst_rec_1 = ovk_nvnCbEnd(dst);
            let out1 = resolve_recorded_cmds(dst_rec_1).expect("call cmds");
            assert_eq!(out1.len(), 4);
            assert_eq!(out1[0], OvkCmd::BindColor { val: 11 });
            assert_eq!(out1[1], OvkCmd::BindPoly { val: 22 });
            assert_eq!(out1[2], OvkCmd::BindColor { val: 11 });
            assert_eq!(out1[3], OvkCmd::BindPoly { val: 22 });

            // CopyCommands on a fresh CB exercises both growth and spare-capacity memcpy fast path.
            ovk_nvnCbBegin(dst);
            ovk_nvnCbCopyCommands(dst, 1, &rec_h);
            ovk_nvnCbCopyCommands(dst, 1, &rec_h);
            let dst_rec_2 = ovk_nvnCbEnd(dst);
            let out2 = resolve_recorded_cmds(dst_rec_2).expect("copy cmds");
            assert_eq!(out2.len(), 4);
            assert_eq!(out2[0], OvkCmd::BindColor { val: 11 });
            assert_eq!(out2[3], OvkCmd::BindPoly { val: 22 });

            ovk_nvnCbFinalize(src);
            ovk_nvnCbFinalize(dst);
        }
    }
}
