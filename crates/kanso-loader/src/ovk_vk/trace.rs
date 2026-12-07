#![allow(dead_code, non_snake_case)]

use alloc::format;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};

use kanso_vk::trace::{
    dump_shader_name, TrPipe, TrTplEntry, TraceCollector, TraceCpuView, TracePresentAction, DS_SLOTS,
};

use crate::ffi_switch::{close, open, stat, unlink, write, CStat, O_CREAT, O_TRUNC, O_WRONLY};
use crate::prof::SpinLock;
use crate::shims::core::{
    ensure_dir_tree, kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked,
};
use crate::vk_ffi::{
    VkBuffer, VkCommandBuffer, VkDescriptorBufferInfo, VkDescriptorSet, VkDeviceMemory, VkDeviceSize,
    VkGraphicsPipelineCreateInfo, VkImageMemoryBarrier, VkMemoryBarrier, VkPipeline,
    VkShaderModule, VkWriteDescriptorSet,
};
use core::sync::atomic::{AtomicBool, Ordering};

struct RawTraceCpuView;

impl TraceCpuView for RawTraceCpuView {
    fn read_mapped(&self, map_ptr: u64, rel_off: u64, out_len: usize) -> Option<&[u8]> {
        if map_ptr == 0 || out_len == 0 {
            return None;
        }
        let ptr = (map_ptr as usize).checked_add(rel_off as usize)? as *const u8;
        Some(unsafe { core::slice::from_raw_parts(ptr, out_len) })
    }
}

static TRACE_ARMED: AtomicBool = AtomicBool::new(false);
static TRACE_INITED: AtomicBool = AtomicBool::new(false);
static TRACE: SpinLock<Option<TraceCollector>> = SpinLock::new_ranked(None, "TRACE", 35);

fn with_tr<R>(f: impl FnOnce(&mut TraceCollector) -> R) -> Option<R> {
    if !TRACE_ARMED.load(Ordering::Relaxed) {
        return None;
    }
    let guard = unsafe { kanso_shims_tls_enter() };
    let res = {
        let mut g = TRACE.lock();
        g.as_mut().map(f)
    };
    unsafe { kanso_shims_tls_exit(guard) };
    res
}

pub(crate) unsafe fn trace_init_locked() {
    let mut st = CStat::default();
    let armed = stat(c"sdmc:/kanso/trace.arm".as_ptr().cast::<c_char>(), &mut st) == 0;
    let (mut every, mut count) = (0, 0);
    if armed {
        if let Some(raw) = crate::nso_loader::read_file_bytes("sdmc:/kanso/trace.arm") {
            (every, count) = kanso_vk::trace::parse_trace_arm(core::str::from_utf8(&raw).unwrap_or(""));
        }
        let _ = unlink(c"sdmc:/kanso/trace.arm".as_ptr().cast::<c_char>());
        if every == 0 {
            log_rust_locked(format_args!("[trace] ARMED for frames 900, 2100, 3600"));
        } else {
            log_rust_locked(format_args!(
                "[trace] ARMED for {count} frames, one each {every} frames"
            ));
        }
    }
    TRACE_ARMED.store(armed, Ordering::Relaxed);
    TRACE_INITED.store(true, Ordering::Relaxed);
    *TRACE.lock() = Some(TraceCollector::with_schedule(armed, every, count));
}

pub(crate) unsafe fn trace_init() {
    let guard = kanso_shims_tls_enter();
    trace_init_locked();
    kanso_shims_tls_exit(guard);
}

pub(crate) unsafe fn trace_on_present(frame_num: u32) {
    if !TRACE_INITED.load(Ordering::Relaxed) {
        trace_init();
    }
    if !TRACE_ARMED.load(Ordering::Relaxed) {
        return;
    }
    let guard = kanso_shims_tls_enter();
    let act = {
        let mut g = TRACE.lock();
        g.as_mut()
            .map(|tc| tc.on_present(frame_num))
            .unwrap_or(TracePresentAction::None)
    };
    match act {
        TracePresentAction::Started { cap_idx, frame_num } => {
            log_rust_locked(format_args!(
                "[trace] START cap #{} at frame {}",
                cap_idx, frame_num
            ));
        }
        TracePresentAction::Finished {
            cap_idx,
            draws,
            flushes,
            text,
            ..
        } => {
            ensure_dir_tree(b"sdmc:/kanso");
            let path = format!("sdmc:/kanso/vk_trace_{}.txt\0", cap_idx);
            let fd = open(
                path.as_ptr().cast::<c_char>(),
                O_WRONLY | O_CREAT | O_TRUNC,
                0o644u32,
            );
            if fd >= 0 {
                let bytes = text.as_bytes();
                let mut off = 0usize;
                while off < bytes.len() {
                    let w = write(
                        fd,
                        bytes[off..].as_ptr().cast::<c_void>(),
                        bytes.len() - off,
                    );
                    if w <= 0 {
                        break;
                    }
                    off += w as usize;
                }
                let _ = close(fd);
            }
            // Dump used VS/GS SPIR-V modules once
            let mut dumps: Vec<(alloc::string::String, Vec<u32>)> = Vec::new();
            if let Some(ref mut tc) = *TRACE.lock() {
                for (i, s) in tc.shds.iter_mut().enumerate() {
                    if s.used && !s.dumped && !s.code.is_empty() {
                        s.dumped = true;
                        dumps.push((dump_shader_name(i, s.stage), s.code.clone()));
                    }
                }
            }
            for (name, words) in dumps {
                let spath = format!("sdmc:/kanso/{}\0", name);
                let sfd = open(
                    spath.as_ptr().cast::<c_char>(),
                    O_WRONLY | O_CREAT | O_TRUNC,
                    0o644u32,
                );
                if sfd >= 0 {
                    let _ = write(sfd, words.as_ptr().cast::<c_void>(), words.len() * 4);
                    let _ = close(sfd);
                }
            }
            log_rust_locked(format_args!(
                "[trace] SAVED vk_trace_{}.txt ({} draws, {} flushes)",
                cap_idx, draws, flushes
            ));
        }
        TracePresentAction::None => {}
    }
    kanso_shims_tls_exit(guard);
}

pub fn trace_alloc_mem(mem: VkDeviceMemory, size: VkDeviceSize, mt: u32) {
    with_tr(|t| t.alloc_mem(mem, size, mt));
}
pub fn trace_free_mem(mem: VkDeviceMemory) {
    with_tr(|t| t.free_mem(mem));
}
pub fn trace_map_mem(mem: VkDeviceMemory, off: VkDeviceSize, sz: VkDeviceSize, ptr: *mut c_void) {
    with_tr(|t| t.map_mem(mem, off, sz, ptr as usize as u64));
}
pub fn trace_unmap_mem(mem: VkDeviceMemory) {
    with_tr(|t| t.unmap_mem(mem));
}
pub fn trace_create_buf(buf: VkBuffer, size: VkDeviceSize, usage: u32) {
    with_tr(|t| t.create_buf(buf, size, usage));
}
pub fn trace_bind_buf(buf: VkBuffer, mem: VkDeviceMemory, off: VkDeviceSize) {
    with_tr(|t| t.bind_buf(buf, mem, off));
}
pub fn trace_destroy_buf(buf: VkBuffer) {
    with_tr(|t| t.destroy_buf(buf));
}
pub fn trace_create_shader(mod_h: VkShaderModule, words: &[u32]) {
    with_tr(|t| t.create_shader(mod_h, words));
}

pub(crate) unsafe fn trace_create_gfx_pipe(ci: &VkGraphicsPipelineCreateInfo, pipe: VkPipeline) {
    with_tr(|tc| {
        if !tc.armed || pipe == 0 {
            return;
        }
        let mut tp = TrPipe {
            pipe,
            ..TrPipe::default()
        };
        if !ci.pInputAssemblyState.is_null() {
            let ia = &*ci.pInputAssemblyState;
            tp.topo = ia.topology as u8;
            tp.restart = if ia.primitiveRestartEnable != 0 { 1 } else { 0 };
        }
        if !ci.pRasterizationState.is_null() {
            tp.discard = if (*ci.pRasterizationState).rasterizerDiscardEnable != 0 {
                1
            } else {
                0
            };
        }
        if !ci.pStages.is_null() {
            for s in 0..(ci.stageCount as usize) {
                let st = &*ci.pStages.add(s);
                if st.stage == 0x01 {
                    tp.vs_idx = tc.find_shd_idx(st.module);
                } else if st.stage == 0x08 {
                    tp.has_gs = 1;
                    tp.gs_idx = tc.find_shd_idx(st.module);
                }
            }
        }
        if !ci.pVertexInputState.is_null() {
            let vi = &*ci.pVertexInputState;
            if !vi.pVertexBindingDescriptions.is_null() {
                tp.vb_cnt = vi.vertexBindingDescriptionCount.min(8) as u8;
                for i in 0..(tp.vb_cnt as usize) {
                    let b = &*vi.pVertexBindingDescriptions.add(i);
                    if (b.binding as usize) < 8 {
                        tp.vb_stride[b.binding as usize] = b.stride as u16;
                    }
                }
            }
            if !vi.pVertexAttributeDescriptions.is_null() {
                tp.va_cnt = vi.vertexAttributeDescriptionCount.min(16) as u8;
                for i in 0..(tp.va_cnt as usize) {
                    let a = &*vi.pVertexAttributeDescriptions.add(i);
                    tp.va_loc[i] = a.location as u8;
                    tp.va_bind[i] = a.binding as u8;
                    tp.va_fmt[i] = a.format as u8;
                    tp.va_off[i] = a.offset as u16;
                }
            }
        }
        tc.create_gfx_pipe(tp);
    });
}

pub(crate) unsafe fn trace_update_ds(writes: &[VkWriteDescriptorSet]) {
    with_tr(|tc| {
        if !tc.armed {
            return;
        }
        for w in writes {
            if w.descriptorType < 6 || w.descriptorType > 9 || w.pBufferInfo.is_null() {
                continue;
            }
            for i in 0..w.descriptorCount.min(DS_SLOTS as u32) {
                let bi = &*w.pBufferInfo.add(i as usize);
                tc.update_ds_elem(
                    w.dstSet,
                    w.dstBinding as u8,
                    w.dstArrayElement.saturating_add(i) as u8,
                    w.descriptorType as u8,
                    bi.buffer,
                    bi.offset,
                    bi.range,
                );
            }
        }
    });
}

/// `VkCopyDescriptorSet`.
#[repr(C)]
struct CopyDsFfi {
    sType: u32,
    pNext: *const c_void,
    srcSet: u64,
    srcBinding: u32,
    srcArrayElement: u32,
    dstSet: u64,
    dstBinding: u32,
    dstArrayElement: u32,
    descriptorCount: u32,
}

/// Records the `count` descriptor copies at `copies`, so that the table of a traced device has the buffers
/// that a set got from another set.
pub(crate) unsafe fn trace_copy_ds(copies: *const c_void, count: u32) {
    if copies.is_null() || count == 0 {
        return;
    }
    with_tr(|tc| {
        if !tc.armed {
            return;
        }
        for c in core::slice::from_raw_parts(copies as *const CopyDsFfi, count as usize) {
            tc.dss.copy(
                c.srcSet,
                c.srcBinding as u8,
                c.srcArrayElement as u8,
                c.dstSet,
                c.dstBinding as u8,
                c.dstArrayElement as u8,
                c.descriptorCount.min(DS_SLOTS as u32) as u8,
            );
        }
    });
}

/// `VkDescriptorUpdateTemplateEntry`.
#[repr(C)]
struct TplEntryFfi {
    dstBinding: u32,
    dstArrayElement: u32,
    descriptorCount: u32,
    descriptorType: u32,
    offset: usize,
    stride: usize,
}

/// The start of `VkDescriptorUpdateTemplateCreateInfo`, up to the entries.
#[repr(C)]
struct TplCreateInfoFfi {
    sType: u32,
    pNext: *const c_void,
    flags: u32,
    descriptorUpdateEntryCount: u32,
    pDescriptorUpdateEntries: *const TplEntryFfi,
}

/// Keeps the buffer entries of a new update template, so that [`trace_update_ds_tpl`] can read the writes.
pub(crate) unsafe fn trace_create_tpl(ci: *const c_void, tpl: u64) {
    if ci.is_null() || tpl == 0 {
        return;
    }
    with_tr(|tc| {
        if !tc.armed {
            return;
        }
        let ci = &*(ci as *const TplCreateInfoFfi);
        if ci.pDescriptorUpdateEntries.is_null() {
            return;
        }
        let mut entries = [TrTplEntry::default(); 16];
        let n = (ci.descriptorUpdateEntryCount as usize).min(entries.len());
        for (i, out) in entries[..n].iter_mut().enumerate() {
            let e = &*ci.pDescriptorUpdateEntries.add(i);
            *out = TrTplEntry {
                bind: e.dstBinding,
                elem: e.dstArrayElement,
                count: e.descriptorCount,
                dtype: e.descriptorType,
                offset: e.offset,
                stride: e.stride,
            };
        }
        tc.dss.create_tpl(tpl, &entries[..n]);
    });
}

/// Records the buffers that an update through template `tpl` writes to set `ds`.
pub(crate) unsafe fn trace_update_ds_tpl(ds: VkDescriptorSet, tpl: u64, data: *const c_void) {
    if data.is_null() {
        return;
    }
    with_tr(|tc| {
        if !tc.armed {
            return;
        }
        let Some(t) = tc.dss.tpl(tpl) else {
            return;
        };
        for e in &t.entries[..(t.cnt as usize)] {
            for i in 0..(e.count as usize).min(DS_SLOTS) {
                let at = (data as usize) + e.offset + i * e.stride;
                let bi = core::ptr::read_unaligned(at as *const VkDescriptorBufferInfo);
                tc.dss.write_from_tpl(
                    ds,
                    e.bind as u8,
                    e.elem.saturating_add(i as u32) as u8,
                    e.dtype as u8,
                    bi.buffer,
                    bi.offset,
                    bi.range,
                );
            }
        }
    });
}

pub fn trace_flush_mem(mem: VkDeviceMemory, off: VkDeviceSize, sz: VkDeviceSize) {
    with_tr(|tc| tc.flush_mem(mem, off, sz));
}
pub fn trace_cmd_bind_pipe(pipe: VkPipeline) {
    with_tr(|tc| tc.cmd_bind_pipe(pipe));
}
pub fn trace_cmd_bind_vb(first: u32, bufs: &[VkBuffer], offs: &[VkDeviceSize]) {
    with_tr(|tc| tc.cmd_bind_vb(first, bufs, offs));
}
pub fn trace_cmd_bind_ib(buf: VkBuffer, off: VkDeviceSize, ty: u32) {
    with_tr(|tc| tc.cmd_bind_ib(buf, off, ty));
}
pub fn trace_cmd_bind_ds(first: u32, sets: &[VkDescriptorSet], dyn_offs: &[u32]) {
    with_tr(|tc| tc.cmd_bind_ds(first, sets, dyn_offs));
}
pub fn trace_cmd_push_const(stages: u32, off: u32, words: &[u32]) {
    with_tr(|tc| tc.cmd_push_const(stages, off, words));
}
pub fn trace_cmd_barrier(
    ss: u32,
    ds: u32,
    mb: &[VkMemoryBarrier],
    _bmb_cnt: u32,
    imb: &[VkImageMemoryBarrier],
) {
    with_tr(|tc| tc.cmd_barrier(ss, ds, mb.len() as u32, _bmb_cnt, imb.len() as u32));
}
pub fn trace_cmd_draw(vc: u32, ic: u32, fv: u32, fi: u32) {
    with_tr(|tc| tc.cmd_draw(vc, ic, fv, fi));
}
pub fn trace_cmd_draw_indexed(idxc: u32, ic: u32, fi: u32, vo: i32, finst: u32) {
    let view = RawTraceCpuView;
    with_tr(|tc| tc.cmd_draw_indexed(&view, idxc, ic, fi, vo, finst));
}
pub fn trace_cmd_noop(_cmd: VkCommandBuffer) {}
