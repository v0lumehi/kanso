//! The draws recorded since the last GPU submit that finished, for the log when the GPU does not finish one.
//!
//! Only in `GPU_SYNC` mode (`sdmc:/kanso/gpu_sync`), where every submit is awaited: then the draws noted since the
//! last finished submit are exactly the draws of the submit that hangs. `gpu_sync_wait_log` clears the list after
//! a submit that finished and writes it to the log after one that did not. Dispatches are logged in that mode
//! already (`draw.rs`).

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::ovk_vk::core::GPU_SYNC;
use crate::prof::SpinLock;
use crate::shims::core::log_rust_locked;

/// Most draws kept; later ones are counted only.
const CAP: usize = 1024;

#[derive(Clone, Copy)]
pub(crate) struct HangDraw {
    pub vs: [u8; 8],
    pub fs: [u8; 8],
    pub gs: [u8; 8],
    pub mode: i32,
    pub indexed: bool,
    pub count: i32,
    pub instances: u32,
    pub rt_w: u32,
    pub rt_h: u32,
    pub colors: u32,
    pub depth: bool,
}

struct Noted {
    draws: Vec<(HangDraw, Vec<String>)>,
    /// Details noted for the draw that is being set up (textures, targets), until `note_draw`.
    pending: Vec<String>,
    dropped: u32,
}

static NOTED: SpinLock<Noted> =
    SpinLock::new_ranked(Noted { draws: Vec::new(), pending: Vec::new(), dropped: 0 }, "HANG_BATCH", 36);

/// A detail of the draw that is being set up, for example a texture it reads.
pub(crate) fn note_detail(args: core::fmt::Arguments<'_>) {
    if !enabled() {
        return;
    }
    let line = alloc::fmt::format(args);
    let mut n = NOTED.lock();
    if n.pending.len() < 160 {
        n.pending.push(line);
    }
}

/// One line about a texture: what the GPU reads or writes for it.
pub(crate) unsafe fn texture_text(t: *const crate::ovk_types::OunceTexture) -> String {
    if t.is_null() {
        return String::from("none");
    }
    let t = &*t;
    let (pool_in_use, pool_gpu, pool_size) =
        if t.pool.is_null() { (false, 0, 0) } else { ((*t.pool).in_use, (*t.pool).gpu_base, (*t.pool).size) };
    alloc::format!(
        "key=0x{:x} {}x{}x{} levels={} target={} vk_format={} samples={} in_use={} created={} img={} layout={} \
         pool_in_use={} pool_gpu=0x{:x} pool_size={} pool_offset={}",
        t.key_obj,
        t.width,
        t.height,
        t.depth,
        t.levels,
        t.target,
        t.vk_format,
        t.samples,
        t.in_use,
        t.vk_created,
        t.vk_img != crate::vk_ffi::VK_NULL_HANDLE,
        t.current_layout(),
        pool_in_use,
        pool_gpu,
        pool_size,
        t.pool_offset
    )
}

pub(crate) fn enabled() -> bool {
    GPU_SYNC.load(Ordering::Relaxed)
}

pub(crate) fn note_draw(d: HangDraw) {
    if !enabled() {
        return;
    }
    let mut n = NOTED.lock();
    let details = core::mem::take(&mut n.pending);
    if n.draws.len() < CAP {
        n.draws.push((d, details));
    } else {
        n.dropped = n.dropped.saturating_add(1);
    }
}

/// After a submit that finished.
pub(crate) fn clear() {
    let mut n = NOTED.lock();
    n.draws.clear();
    n.pending.clear();
    n.dropped = 0;
}

fn hex4(h: &[u8; 8]) -> u32 {
    u32::from_be_bytes([h[0], h[1], h[2], h[3]])
}

/// After a submit that did not finish. Caller holds the shim lock.
pub(crate) unsafe fn dump_locked(submit: u32, kind: &str) {
    let (draws, dropped) = {
        let mut n = NOTED.lock();
        let d = core::mem::take(&mut n.draws);
        let dropped = n.dropped;
        n.dropped = 0;
        (d, dropped)
    };
    log_rust_locked(format_args!(
        "[gpu-hang] submit #{submit} {kind} did not finish: {} draws since the last finished submit ({} not kept)",
        draws.len(),
        dropped
    ));
    for (i, (d, details)) in draws.iter().enumerate() {
        log_rust_locked(format_args!(
            "[gpu-hang] draw {i}: vs={:08x} fs={:08x} gs={:08x} mode={} indexed={} count={} instances={} rt={}x{} colors={} depth={}",
            hex4(&d.vs),
            hex4(&d.fs),
            hex4(&d.gs),
            d.mode,
            d.indexed,
            d.count,
            d.instances,
            d.rt_w,
            d.rt_h,
            d.colors,
            d.depth
        ));
        for line in details {
            log_rust_locked(format_args!("[gpu-hang]   {line}"));
        }
    }
}
