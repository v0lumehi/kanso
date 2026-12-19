#![allow(dead_code, non_snake_case)]

use alloc::format;
use alloc::vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::cmd_ir::OVK_FIF;
use kanso_vk::upscale::UpscaleMode;

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, rename, stat, svcSleepThread, unlink, write,
    O_CREAT, O_TRUNC, O_WRONLY,
};
use crate::ovk_nvn::{ovk_find_texture, OVK_VK};
use crate::ovk_types::{OunceWindow, OVK_MAX_SW_IMAGES};
use crate::ovk_vk::core::{cmd_barrier_image, ensure_cap_buffer_locked, get_cmd_pool, DEVICE_LOST};
use crate::ovk_vk::init::maybe_save_pipeline_cache;
use crate::ovk_vk::tex::cmd_transition_tex;
use crate::ovk_vk::toast::{hud_update, render_overlays_before_present, toast_push, toast_take_exec_stats};
use crate::ovk_vk::upscale::{select_mode_for_frame, upscale_init_locked, upscale_record_locked};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked, log_rust_nosync};
use crate::vk_ffi::{
    vkAcquireNextImageKHR, vkAllocateCommandBuffers, vkBeginCommandBuffer, vkCmdBlitImage, vkCmdClearColorImage,
    vkCmdCopyImageToBuffer, vkCreateFence, vkDestroyFence, vkDeviceWaitIdle, vkEndCommandBuffer, vkGetFenceStatus,
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR, vkQueuePresentKHR, vkQueueSubmit, vkResetCommandBuffer, vkResetFences,
    vkWaitForFences, VkBool32, VkBufferImageCopy, VkClearColorValue, VkCommandBuffer, VkCommandBufferAllocateInfo,
    VkCommandBufferBeginInfo, VkDevice, VkExtent3D, VkFence, VkFenceCreateInfo, VkImageBlit, VkImageSubresourceLayers,
    VkImageSubresourceRange, VkOffset3D, VkPresentInfoKHR, VkResult, VkSubmitInfo, VkSurfaceCapabilitiesKHR,
    VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, VK_ERROR_DEVICE_LOST,
    VK_ERROR_OUT_OF_DATE_KHR, VK_FENCE_CREATE_SIGNALED_BIT, VK_FILTER_LINEAR, VK_FORMAT_B8G8R8A8_SRGB,
    VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_NOT_READY, VK_NULL_HANDLE,
    VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, VK_STRUCTURE_TYPE_SUBMIT_INFO,
    VK_SUBOPTIMAL_KHR, VK_SUCCESS, VK_TIMEOUT, VK_TRUE,
};

#[derive(Clone, Copy, Default)]
struct FramePacing {
    over_20ms: u32,
    over_50ms: u32,
    captures: u32,
    worst_frame: u32,
    worst_dt: u64,
    worst_compile: u64,
    worst_capture: bool,
}

impl FramePacing {
    fn observe(&mut self, frame: u32, dt: u64, compile: u64, capture: bool) {
        self.over_20ms += u32::from(dt > 20_000);
        self.over_50ms += u32::from(dt > 50_000);
        self.captures += u32::from(capture);
        if dt > self.worst_dt {
            self.worst_frame = frame;
            self.worst_dt = dt;
            self.worst_compile = compile;
            self.worst_capture = capture;
        }
    }
}

struct PresentSync {
    ready: bool,
    slot: usize,
    cmds: [VkCommandBuffer; OVK_FIF],
    fences: [VkFence; OVK_FIF],
    cap_checked: bool,
    cap_disabled: bool,
    fps_win_start: u64,
    hud_win_start: u64,
    fps_last_tick: u64,
    fps_win_frames: u32,
    hud_win_frames: u32,
    last_compile_us: u64,
    pacing: FramePacing,
    auto_up: kanso_vk::upscale::AutoUpscalerBudget,
    pres_us_sum: u64,
    acq_us_sum: u64,
    startup_toast: bool,
    pace_next_tick: u64,
}

unsafe impl Send for PresentSync {}

impl PresentSync {
    const fn new() -> Self {
        Self {
            ready: false,
            slot: 0,
            cmds: [null_mut(); OVK_FIF],
            fences: [VK_NULL_HANDLE; OVK_FIF],
            cap_checked: false,
            cap_disabled: false,
            fps_win_start: 0,
            hud_win_start: 0,
            fps_last_tick: 0,
            fps_win_frames: 0,
            hud_win_frames: 0,
            last_compile_us: 0,
            pacing: FramePacing {
                over_20ms: 0,
                over_50ms: 0,
                captures: 0,
                worst_frame: 0,
                worst_dt: 0,
                worst_compile: 0,
                worst_capture: false,
            },
            auto_up: kanso_vk::upscale::AutoUpscalerBudget::new(),
            pres_us_sum: 0,
            acq_us_sum: 0,
            startup_toast: false,
            pace_next_tick: 0,
        }
    }
}

fn pace_present_deadline(now_tick: u64, freq: u64, eff_interval: u32, next_tick: &mut u64) -> Option<i64> {
    if eff_interval < 2 || freq == 0 {
        *next_tick = 0;
        return None;
    }
    let period_ticks = ((freq as u128 * eff_interval as u128) / 60).max(1) as u64;
    if *next_tick == 0 || now_tick >= next_tick.saturating_add(period_ticks) {
        *next_tick = now_tick.saturating_add(period_ticks);
        return None;
    }
    if now_tick < *next_tick {
        let rem_ticks = *next_tick - now_tick;
        let sleep_ns = ((rem_ticks as u128 * 1_000_000_000) / freq as u128) as i64;
        *next_tick = next_tick.saturating_add(period_ticks);
        return (sleep_ns > 0).then_some(sleep_ns);
    }
    *next_tick = next_tick.saturating_add(period_ticks);
    None
}

static PRES: SpinLock<PresentSync> = SpinLock::new_ranked(PresentSync::new(), "PRES", 30);
static PRES_COUNT: AtomicU32 = AtomicU32::new(0);
static FIRST_ENTER_LOGGED: AtomicBool = AtomicBool::new(false);
static FIRST_BLIT_LOGGED: AtomicBool = AtomicBool::new(false);
static FIRST_DONE_LOGGED: AtomicBool = AtomicBool::new(false);
static PREFENCE_LOGS: AtomicU32 = AtomicU32::new(0);

pub fn present_count() -> u32 {
    PRES_COUNT.load(Ordering::Relaxed)
}

#[repr(C)]
struct EnsurePresentSyncCtx {
    dev: VkDevice,
    cp: crate::vk_ffi::VkCommandPool,
    ok: bool,
}

unsafe extern "C" fn ensure_present_sync_trampoline(p: *mut c_void) {
    let ctx = &mut *(p as *mut EnsurePresentSyncCtx);
    ctx.ok = ensure_present_sync_locked(ctx.dev, ctx.cp);
}

#[inline(never)]
unsafe fn ensure_present_sync_locked(dev: VkDevice, cp: crate::vk_ffi::VkCommandPool) -> bool {
    if PRES.lock().ready {
        return true;
    }
    let mut cmds = [null_mut(); OVK_FIF];
    let cbai = VkCommandBufferAllocateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        pNext: null(),
        commandPool: cp,
        level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        commandBufferCount: OVK_FIF as u32,
    };
    if vkAllocateCommandBuffers(dev, &cbai, cmds.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }
    let mut fences = [VK_NULL_HANDLE; OVK_FIF];
    let fci = VkFenceCreateInfo {
        sType: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
        pNext: null(),
        flags: VK_FENCE_CREATE_SIGNALED_BIT,
    };
    for i in 0..OVK_FIF {
        if vkCreateFence(dev, &fci, null(), &mut fences[i]) != VK_SUCCESS {
            for &f in fences.iter().take(i) {
                vkDestroyFence(dev, f, null());
            }
            return false;
        }
    }
    {
        let mut ps = PRES.lock();
        ps.cmds = cmds;
        ps.fences = fences;
        ps.ready = true;
    }
    true
}

unsafe fn ensure_present_sync() -> bool {
    if PRES.lock().ready {
        return true;
    }
    let dev = OVK_VK.lock().dev;
    let cp = get_cmd_pool();
    if dev.is_null() || cp == VK_NULL_HANDLE {
        return false;
    }
    let guard = kanso_shims_tls_enter();
    let mut ctx = EnsurePresentSyncCtx { dev, cp, ok: false };
    crate::svc::kanso_call_on_big_stack(ensure_present_sync_trampoline, &mut ctx as *mut _ as *mut c_void);
    kanso_shims_tls_exit(guard);
    ctx.ok
}

// BMP rows are bottom-up and padded to four bytes. Batch them to avoid an
// SD filesystem request per scanline while the presenter is blocked.
fn bmp_rows(src: &[u8], width: usize, bgra: bool, batch: &mut [u8], mut emit: impl FnMut(&[u8]) -> bool) -> bool {
    let stride = (width * 3 + 3) & !3;
    let mut used = 0;
    for input in src.rchunks_exact(width * 4) {
        let row = &mut batch[used..used + stride];
        for (dst, pixel) in row.chunks_exact_mut(3).zip(input.chunks_exact(4)) {
            dst[0] = if bgra { pixel[0] } else { pixel[2] };
            dst[1] = pixel[1];
            dst[2] = if bgra { pixel[2] } else { pixel[0] };
        }
        row[width * 3..].fill(0);
        used += stride;
        if batch.len() - used < stride {
            if !emit(&batch[..used]) {
                return false;
            }
            used = 0;
        }
    }
    used == 0 || emit(&batch[..used])
}

unsafe fn maybe_hot_dock_rebuild_nvn(dev: VkDevice, cur_sw_w: u32, cur_sw_h: u32, force: bool) -> bool {
    let g = kanso_shims_tls_enter();
    let mode_changed = crate::shims::pump_applet_messages_locked();
    let (phys, surf) = {
        let vk = OVK_VK.lock();
        (vk.phys, vk.surface)
    };
    if phys.is_null() || dev.is_null() || surf == VK_NULL_HANDLE {
        kanso_shims_tls_exit(g);
        return false;
    }
    let mut caps = VkSurfaceCapabilitiesKHR::default();
    if vkGetPhysicalDeviceSurfaceCapabilitiesKHR(phys, surf, &mut caps) != VK_SUCCESS {
        kanso_shims_tls_exit(g);
        return false;
    }
    let (want_w, want_h) = if caps.currentExtent.width != 0 && caps.currentExtent.width != u32::MAX {
        (caps.currentExtent.width, caps.currentExtent.height)
    } else if force {
        (cur_sw_w, cur_sw_h)
    } else {
        kanso_shims_tls_exit(g);
        return false;
    };
    if want_w == 0 || want_h == 0 || (!force && want_w == cur_sw_w && want_h == cur_sw_h) {
        kanso_shims_tls_exit(g);
        return false;
    }
    let _ = vkDeviceWaitIdle(dev);
    crate::ovk_vk::upscale::upscale_shutdown_locked();
    let ok = crate::ovk_vk::init::create_swapchain_and_sync(want_w, want_h);
    if ok {
        upscale_init_locked();
    }
    let (nw, nh) = {
        let vk = OVK_VK.lock();
        (vk.sw_w, vk.sw_h)
    };
    log_rust_locked(format_args!(
        "[ouncevk] hot-dock swapchain rebuilt: {}x{} -> {}x{} (ok={} console_op={} mode_changed={})",
        cur_sw_w,
        cur_sw_h,
        nw,
        nh,
        ok as u8,
        crate::shims::cached_console_op_mode(),
        mode_changed as u8
    ));
    kanso_shims_tls_exit(g);
    if ok {
        toast_push(&format!("Display: {}x{}", nw, nh), 0, 180);
    }
    ok
}

pub(crate) unsafe fn write_bmp24_locked(
    tmp_path: &[u8],
    final_path: &[u8],
    rgba: *const u8,
    w: i32,
    h: i32,
    is_bgra: bool,
) -> bool {
    if rgba.is_null() || w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return false;
    }
    let row_bytes = (w as usize) * 3;
    let row_stride = (row_bytes + 3) & !3;
    let pixel_bytes = row_stride * (h as usize);

    let mut hdr = [0u8; 54];
    hdr[0] = b'B';
    hdr[1] = b'M';
    hdr[2..6].copy_from_slice(&((54 + pixel_bytes) as u32).to_le_bytes());
    hdr[10..14].copy_from_slice(&54u32.to_le_bytes());
    hdr[14..18].copy_from_slice(&40u32.to_le_bytes());
    hdr[18..22].copy_from_slice(&(w as u32).to_le_bytes());
    hdr[22..26].copy_from_slice(&(h as u32).to_le_bytes());
    hdr[26..28].copy_from_slice(&1u16.to_le_bytes());
    hdr[28..30].copy_from_slice(&24u16.to_le_bytes());
    hdr[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

    let fd = open(tmp_path.as_ptr() as *const c_char, O_WRONLY | O_CREAT | O_TRUNC, 0o644);
    if fd < 0 {
        return false;
    }
    let mut batch = vec![0u8; pixel_bytes.min(256 * 1024)];
    let src = core::slice::from_raw_parts(rgba, w as usize * h as usize * 4);
    let emit = |bytes: &[u8]| write(fd, bytes.as_ptr() as *const c_void, bytes.len()) == bytes.len() as isize;
    let ok = emit(&hdr) && bmp_rows(src, w as usize, is_bgra, &mut batch, emit);
    if ok {
        let _ = fsync(fd);
    }
    let _ = close(fd);
    if !ok {
        let _ = unlink(tmp_path.as_ptr() as *const c_char);
        return false;
    }
    let _ = unlink(final_path.as_ptr() as *const c_char);
    rename(tmp_path.as_ptr() as *const c_char, final_path.as_ptr() as *const c_char) == 0
}

unsafe fn file_exists(path_z: &[u8]) -> bool {
    let mut st = crate::ffi_switch::CStat::default();
    stat(path_z.as_ptr() as *const c_char, &mut st) == 0
}

unsafe fn wait_present_fence_with_ops(
    dev: VkDevice,
    pfence: VkFence,
    poll_iters: u32,
    get_status: unsafe fn(VkDevice, VkFence) -> VkResult,
    wait_fences: unsafe fn(VkDevice, u32, *const VkFence, VkBool32, u64) -> VkResult,
    dev_wait_idle: unsafe fn(VkDevice) -> VkResult,
    sleep_fn: unsafe fn(i64),
) -> VkResult {
    for tries in 0..poll_iters {
        let fg = kanso_shims_tls_enter();
        let fence_rc = get_status(dev, pfence);
        kanso_shims_tls_exit(fg);
        if fence_rc != VK_NOT_READY {
            if fence_rc == VK_ERROR_DEVICE_LOST {
                DEVICE_LOST.store(true, Ordering::Release);
            }
            return fence_rc;
        }
        sleep_fn(if tries < 16 { 0 } else { 50_000 });
    }
    let fg = kanso_shims_tls_enter();
    let mut w_rc = wait_fences(dev, 1, &pfence, VK_TRUE, 2_000_000_000);
    if w_rc == VK_ERROR_DEVICE_LOST {
        DEVICE_LOST.store(true, Ordering::Release);
        kanso_shims_tls_exit(fg);
        return VK_ERROR_DEVICE_LOST;
    }
    if w_rc != VK_SUCCESS {
        let idle_rc = dev_wait_idle(dev);
        if idle_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
            kanso_shims_tls_exit(fg);
            return VK_ERROR_DEVICE_LOST;
        }
        w_rc = get_status(dev, pfence);
        if w_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
    }
    kanso_shims_tls_exit(fg);
    w_rc
}

#[repr(C)]
struct AcquireCtx {
    dev: VkDevice,
    swapchain: crate::vk_ffi::VkSwapchainKHR,
    sem_avail: crate::vk_ffi::VkSemaphore,
    img_idx: *mut u32,
    rc: VkResult,
}

unsafe extern "C" fn acquire_trampoline(p: *mut c_void) {
    let c = &mut *(p as *mut AcquireCtx);
    c.rc = vkAcquireNextImageKHR(c.dev, c.swapchain, 0, c.sem_avail, VK_NULL_HANDLE, c.img_idx);
}

unsafe fn acquire_next_image_big_stack(
    dev: VkDevice,
    swapchain: crate::vk_ffi::VkSwapchainKHR,
    sem_avail: crate::vk_ffi::VkSemaphore,
    img_idx: &mut u32,
) -> VkResult {
    if crate::ovk_vk::async_queue::on_async_queue_thread() {
        return vkAcquireNextImageKHR(dev, swapchain, 0, sem_avail, VK_NULL_HANDLE, img_idx);
    }
    let mut ctx = AcquireCtx { dev, swapchain, sem_avail, img_idx, rc: VK_NOT_READY };
    crate::svc::kanso_call_on_big_stack(acquire_trampoline, &mut ctx as *mut _ as *mut c_void);
    ctx.rc
}

#[repr(C)]
struct PresentFrameCtx {
    win: *mut OunceWindow,
    src: *mut crate::ovk_types::OunceTexture,
    tex_idx: i32,
    dev: VkDevice,
    q: crate::vk_ffi::VkQueue,
    swapchain: crate::vk_ffi::VkSwapchainKHR,
    sw_w: u32,
    sw_h: u32,
    sw_cnt: usize,
    show_perf: bool,
    show_log: bool,
    ps: usize,
    pcmd: VkCommandBuffer,
    pfence: VkFence,
    sem_avail: crate::vk_ffi::VkSemaphore,
    sem_done: crate::vk_ffi::VkSemaphore,
    img_idx: u32,
    acq: VkResult,
    gpu_sync: bool,
    gpu_sync_lines: bool,
    hb_count: u32,
    did_blit: bool,
    cap_saved: bool,
    src_w: i32,
    src_h: i32,
    render_w: i32,
    render_h: i32,
    up_mode: UpscaleMode,
    pres_rc: VkResult,
}

unsafe extern "C" fn present_frame_big_stack_trampoline(p: *mut c_void) {
    let ctx = &mut *(p as *mut PresentFrameCtx);
    present_frame_locked(ctx);
}

#[inline(never)]
unsafe fn present_frame_locked(ctx: &mut PresentFrameCtx) {
    let win = ctx.win;
    let src = ctx.src;
    let tex_idx = ctx.tex_idx;
    let dev = ctx.dev;
    let q = ctx.q;
    let swapchain = ctx.swapchain;
    let sw_w = ctx.sw_w;
    let sw_h = ctx.sw_h;
    let sw_cnt = ctx.sw_cnt;
    let show_perf = ctx.show_perf;
    let show_log = ctx.show_log;
    let ps = ctx.ps;
    let pcmd = ctx.pcmd;
    let pfence = ctx.pfence;
    let sem_avail = ctx.sem_avail;
    let sem_done = ctx.sem_done;
    let img_idx = ctx.img_idx;
    let acq = ctx.acq;
    let gpu_sync = ctx.gpu_sync;
    let gpu_sync_lines = ctx.gpu_sync_lines;

    upscale_init_locked();

    let cap_disabled = {
        let mut pr = PRES.lock();
        if !pr.cap_checked {
            pr.cap_checked = true;
            pr.cap_disabled = file_exists(b"sdmc:/kanso/no_frame_capture\0");
        }
        pr.cap_disabled
    };

    let next_frame = present_count().wrapping_add(1);
    let phys_w = if !src.is_null() { (*src).width } else { 0 };
    let phys_h = if !src.is_null() { (*src).height } else { 0 };
    let (can_cap, cap_bgra) =
        if !src.is_null() && (*src).vk_img != VK_NULL_HANDLE && phys_w > 0 && phys_h > 0 && !(*src).is_depth {
            match (*src).vk_format {
                VK_FORMAT_R8G8B8A8_UNORM | VK_FORMAT_R8G8B8A8_SRGB => (true, false),
                VK_FORMAT_B8G8R8A8_UNORM | VK_FORMAT_B8G8R8A8_SRGB => (true, true),
                _ => (false, false),
            }
        } else {
            (false, false)
        };

    let mut cap_info = None;
    // 0: `frame.bmp`; k: picture k of a series (`frame_<k>.bmp`), as for a Vulkan title.
    let mut cap_series = 0u32;
    if !cap_disabled && can_cap {
        // Test mode asks through an atomic (its deadline thread does no file I/O).
        if let Some(series) = crate::ovk_vk::pass_capture::wanted_locked(next_frame) {
            cap_series = series;
            cap_info = ensure_cap_buffer_locked((phys_w as usize) * (phys_h as usize) * 4);
        }
    }
    vkResetCommandBuffer(pcmd, 0);
    let bi = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        pNext: null(),
        flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
        pInheritanceInfo: null(),
    };
    vkBeginCommandBuffer(pcmd, &bi);

    let sw_i = (img_idx as usize).min(OVK_MAX_SW_IMAGES.min(sw_cnt).saturating_sub(1));
    let (target, old_swap) = {
        let vk = OVK_VK.lock();
        (vk.sw_imgs[sw_i], vk.sw_layouts[sw_i])
    };
    let mut cur_swap_layout = if old_swap == VK_IMAGE_LAYOUT_PRESENT_SRC_KHR {
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR
    } else {
        VK_IMAGE_LAYOUT_UNDEFINED
    };

    let mut did_blit = false;
    let mut did_cap = false;
    let mut src_w = 0;
    let mut src_h = 0;
    let mut render_w = 0;
    let mut render_h = 0;
    let mut cap_w = 0;
    let mut cap_h = 0;
    let mut up_mode = UpscaleMode::Off;

    if !src.is_null() && (*src).vk_img != VK_NULL_HANDLE && phys_w > 0 && phys_h > 0 && !(*src).is_depth {
        let mut cx = if !win.is_null() { (*win).crop_x } else { 0 };
        let mut cy = if !win.is_null() { (*win).crop_y } else { 0 };
        let mut cw = if !win.is_null() { (*win).crop_w } else { phys_w };
        let mut ch = if !win.is_null() { (*win).crop_h } else { phys_h };
        if cw <= 0 || cx + cw > phys_w {
            cx = 0;
            cw = phys_w;
        }
        if ch <= 0 || cy + ch > phys_h {
            cy = 0;
            ch = phys_h;
        }

        if let Some((_, cap_buf)) = cap_info {
            cmd_transition_tex(pcmd, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
            let bic = VkBufferImageCopy {
                bufferOffset: 0,
                bufferRowLength: 0,
                bufferImageHeight: 0,
                imageSubresource: VkImageSubresourceLayers {
                    aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                    mipLevel: 0,
                    baseArrayLayer: 0,
                    layerCount: 1,
                },
                imageOffset: VkOffset3D { x: cx, y: cy, z: 0 },
                imageExtent: VkExtent3D { width: cw as u32, height: ch as u32, depth: 1 },
            };
            vkCmdCopyImageToBuffer(pcmd, (*src).vk_img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, cap_buf, 1, &bic);
            did_cap = true;
            cap_w = cw;
            cap_h = ch;
        }

        let src_view = (*src).vk_sample_view;
        up_mode = if src_view != VK_NULL_HANDLE { select_mode_for_frame(cw, ch) } else { UpscaleMode::Off };
        if up_mode != UpscaleMode::Off {
            cmd_transition_tex(pcmd, src, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
            if upscale_record_locked(pcmd, ps, sw_i, src_view, phys_w, phys_h, cx, cy, cw, ch, up_mode) {
                cur_swap_layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
            } else {
                up_mode = UpscaleMode::Off;
            }
        }
        if up_mode == UpscaleMode::Off {
            cmd_barrier_image(
                pcmd,
                target,
                VK_IMAGE_ASPECT_COLOR_BIT,
                1,
                1,
                cur_swap_layout,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            );
            cur_swap_layout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
            cmd_transition_tex(pcmd, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
            let ib = VkImageBlit {
                srcSubresource: VkImageSubresourceLayers {
                    aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                    mipLevel: 0,
                    baseArrayLayer: 0,
                    layerCount: 1,
                },
                srcOffsets: [VkOffset3D { x: cx, y: cy, z: 0 }, VkOffset3D { x: cx + cw, y: cy + ch, z: 1 }],
                dstSubresource: VkImageSubresourceLayers {
                    aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                    mipLevel: 0,
                    baseArrayLayer: 0,
                    layerCount: 1,
                },
                dstOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: sw_w as i32, y: sw_h as i32, z: 1 }],
            };
            vkCmdBlitImage(
                pcmd,
                (*src).vk_img,
                VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                target,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                1,
                &ib,
                VK_FILTER_LINEAR,
            );
        }
        cmd_transition_tex(pcmd, src, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        did_blit = true;
        src_w = phys_w;
        src_h = phys_h;
        render_w = cw;
        render_h = ch;
    } else {
        cmd_barrier_image(
            pcmd,
            target,
            VK_IMAGE_ASPECT_COLOR_BIT,
            1,
            1,
            cur_swap_layout,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        );
        cur_swap_layout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        let mut cv = VkClearColorValue::default();
        cv.float32 = [0.06, 0.08, 0.14, 1.0];
        let rng = VkImageSubresourceRange {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            baseMipLevel: 0,
            levelCount: 1,
            baseArrayLayer: 0,
            layerCount: 1,
        };
        vkCmdClearColorImage(pcmd, target, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &cv, 1, &rng);
    }

    render_overlays_before_present(pcmd, target, sw_w, sw_h, &mut cur_swap_layout, show_perf, show_log);
    cmd_barrier_image(pcmd, target, VK_IMAGE_ASPECT_COLOR_BIT, 1, 1, cur_swap_layout, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    vkEndCommandBuffer(pcmd);
    OVK_VK.lock().sw_layouts[sw_i] = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;

    let wait_stage = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_TRANSFER_BIT;
    let si = VkSubmitInfo {
        sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        pNext: null(),
        waitSemaphoreCount: 1,
        pWaitSemaphores: &sem_avail,
        pWaitDstStageMask: &wait_stage,
        commandBufferCount: 1,
        pCommandBuffers: &pcmd,
        signalSemaphoreCount: 1,
        pSignalSemaphores: &sem_done,
    };
    vkResetFences(dev, 1, &pfence);
    let sub_rc = vkQueueSubmit(q, 1, &si, pfence);
    if gpu_sync {
        if gpu_sync_lines {
            log_rust_locked(format_args!("[gpu-sync] present acq={acq} img={img_idx} sub={sub_rc}"));
        }
        if sub_rc == VK_SUCCESS {
            crate::ovk_vk::core::gpu_sync_wait_log(dev, pfence, "present-blit");
        }
    }
    let pi = VkPresentInfoKHR {
        sType: VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
        pNext: null(),
        waitSemaphoreCount: 1,
        pWaitSemaphores: &sem_done,
        swapchainCount: 1,
        pSwapchains: &swapchain,
        pImageIndices: &img_idx,
        pResults: null_mut(),
    };
    let pres_rc = vkQueuePresentKHR(q, &pi);
    if gpu_sync_lines {
        log_rust_locked(format_args!("[gpu-sync] present pres={pres_rc}"));
    }
    if sub_rc == VK_ERROR_DEVICE_LOST || pres_rc == VK_ERROR_DEVICE_LOST {
        DEVICE_LOST.store(true, Ordering::Release);
    }

    let mut cap_saved = false;
    let mut cap_name = alloc::string::String::new();
    let cap_bmp_w = if cap_w > 0 { cap_w } else { src_w };
    let cap_bmp_h = if cap_h > 0 { cap_h } else { src_h };
    if did_cap && sub_rc == VK_SUCCESS {
        if let Some((cap_ptr, _)) = cap_info {
            if vkWaitForFences(dev, 1, &pfence, VK_TRUE, 1_000_000_000) == VK_SUCCESS {
                use crate::shims::run_logs;
                cap_name = if cap_series == 0 {
                    alloc::format!("{}\0", run_logs::path(run_logs::FRAME).as_str())
                } else {
                    alloc::format!("{}\0", run_logs::path(&alloc::format!("frame_{cap_series}.bmp")).as_str())
                };
                cap_saved = write_bmp24_locked(
                    run_logs::path("frame.tmp").as_bytes_with_nul(),
                    cap_name.as_bytes(),
                    cap_ptr,
                    cap_bmp_w,
                    cap_bmp_h,
                    cap_bgra,
                );
            }
        }
    }

    let hb_count = PRES_COUNT.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    if hb_count == 1 {
        crate::prof::BOOT_DONE.store(true, Ordering::Release);
    }
    OVK_VK.lock().frame_count = hb_count;

    if cap_saved {
        log_rust_locked(format_args!(
            "[ouncevk] captured frame #{} -> {} ({}x{})",
            hb_count,
            cap_name.trim_end_matches('\0'),
            cap_bmp_w,
            cap_bmp_h
        ));
    }
    if did_blit && !FIRST_BLIT_LOGGED.swap(true, Ordering::Relaxed) {
        let crop = if win.is_null() { [0; 4] } else { [(*win).crop_x, (*win).crop_y, (*win).crop_w, (*win).crop_h] };
        log_rust_locked(format_args!(
            "[ouncevk] first present BLIT src={}x{} crop={},{} {}x{} -> swap={}x{} up={:?}",
            src_w, src_h, crop[0], crop[1], crop[2], crop[3], sw_w, sw_h, up_mode
        ));
    }
    if !did_blit && (hb_count == 1 || hb_count == 30) {
        let raw_tex = if !win.is_null() && (0..8).contains(&tex_idx) { (*win).textures[tex_idx as usize] } else { 0 };
        let (vk_img, fmt, is_d) =
            if !src.is_null() { ((*src).vk_img, (*src).vk_format, (*src).is_depth as u8) } else { (0, 0, 0) };
        log_rust_locked(format_args!(
            "[ouncevk] present no-blit f={} idx={} raw=0x{:x} src={:p} img=0x{:x} {}x{} fmt={:#x} d={}",
            hb_count, tex_idx, raw_tex, src, vk_img, phys_w, phys_h, fmt, is_d
        ));
    }
    if !FIRST_DONE_LOGGED.load(Ordering::Relaxed)
        || sub_rc != VK_SUCCESS
        || (pres_rc != VK_SUCCESS && pres_rc != VK_SUBOPTIMAL_KHR)
    {
        if sub_rc == VK_SUCCESS && (pres_rc == VK_SUCCESS || pres_rc == VK_SUBOPTIMAL_KHR) {
            FIRST_DONE_LOGGED.store(true, Ordering::Relaxed);
        }
        log_rust_locked(format_args!(
            "[ouncevk] ovk_present_frame done count={} acq={} sub={} pres={} blit={}",
            hb_count, acq, sub_rc, pres_rc, did_blit as u8
        ));
    }

    ctx.hb_count = hb_count;
    ctx.did_blit = did_blit;
    ctx.cap_saved = cap_saved;
    ctx.src_w = src_w;
    ctx.src_h = src_h;
    ctx.render_w = render_w;
    ctx.render_h = render_h;
    ctx.up_mode = up_mode;
    ctx.pres_rc = pres_rc;
}

pub(crate) unsafe fn present_frame(win: *mut OunceWindow, tex_idx: i32) {
    let (active, dev, q, swapchain, sw_w, sw_h, sw_cnt, show_perf, show_log, cfg) = {
        let vk = OVK_VK.lock();
        (
            vk.active,
            vk.dev,
            vk.q,
            vk.swapchain,
            vk.sw_w,
            vk.sw_h,
            vk.sw_img_cnt as usize,
            vk.settings.show_perf_hud,
            vk.settings.show_debug_log,
            vk.cfg,
        )
    };
    if !active || DEVICE_LOST.load(Ordering::Acquire) || dev.is_null() || swapchain == VK_NULL_HANDLE {
        return;
    }
    if !ensure_present_sync() {
        return;
    }

    if !FIRST_ENTER_LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!("[ouncevk] ovk_present_frame first enter win={:p} idx={}", win, tex_idx));
    }

    let src = if !win.is_null() && (0..8).contains(&tex_idx) {
        ovk_find_texture((*win).textures[tex_idx as usize] as usize as *const c_void)
    } else {
        null_mut()
    };

    let (ps, pcmd, pfence) = {
        let mut pr = PRES.lock();
        let s = pr.slot % OVK_FIF;
        pr.slot = (s + 1) % OVK_FIF;
        (s, pr.cmds[s], pr.fences[s])
    };
    let (sem_avail, sem_done) = {
        let vk = OVK_VK.lock();
        (vk.sw_acq_sems[ps], vk.sw_pres_sems[ps])
    };
    let _ = ps;

    let on_worker = crate::ovk_vk::async_queue::on_async_queue_thread();
    let t_pres0 = arm_get_system_tick();
    unsafe fn live_status(d: VkDevice, f: VkFence) -> VkResult {
        if crate::ovk_vk::async_queue::on_async_queue_thread() {
            return vkGetFenceStatus(d, f);
        }
        #[repr(C)]
        struct Ctx {
            d: VkDevice,
            f: VkFence,
            rc: VkResult,
        }
        unsafe extern "C" fn tramp(p: *mut c_void) {
            let c = &mut *(p as *mut Ctx);
            c.rc = vkGetFenceStatus(c.d, c.f);
        }
        let mut ctx = Ctx { d, f, rc: VK_NOT_READY };
        crate::svc::kanso_call_on_big_stack(tramp, &mut ctx as *mut _ as *mut c_void);
        ctx.rc
    }
    unsafe fn live_wait(d: VkDevice, n: u32, f: *const VkFence, a: VkBool32, t: u64) -> VkResult {
        if crate::ovk_vk::async_queue::on_async_queue_thread() {
            return vkWaitForFences(d, n, f, a, t);
        }
        #[repr(C)]
        struct Ctx {
            d: VkDevice,
            n: u32,
            f: *const VkFence,
            a: VkBool32,
            t: u64,
            rc: VkResult,
        }
        unsafe extern "C" fn tramp(p: *mut c_void) {
            let c = &mut *(p as *mut Ctx);
            c.rc = vkWaitForFences(c.d, c.n, c.f, c.a, c.t);
        }
        let mut ctx = Ctx { d, n, f, a, t, rc: VK_TIMEOUT };
        crate::svc::kanso_call_on_big_stack(tramp, &mut ctx as *mut _ as *mut c_void);
        ctx.rc
    }
    unsafe fn live_idle(d: VkDevice) -> VkResult {
        if crate::ovk_vk::async_queue::on_async_queue_thread() {
            return vkDeviceWaitIdle(d);
        }
        #[repr(C)]
        struct Ctx {
            d: VkDevice,
            rc: VkResult,
        }
        unsafe extern "C" fn tramp(p: *mut c_void) {
            let c = &mut *(p as *mut Ctx);
            c.rc = vkDeviceWaitIdle(c.d);
        }
        let mut ctx = Ctx { d, rc: VK_NOT_READY };
        crate::svc::kanso_call_on_big_stack(tramp, &mut ctx as *mut _ as *mut c_void);
        ctx.rc
    }
    unsafe fn live_sleep(ns: i64) {
        svcSleepThread(ns)
    }
    let fence_rc = wait_present_fence_with_ops(dev, pfence, 20_000, live_status, live_wait, live_idle, live_sleep);
    if fence_rc != VK_SUCCESS {
        if PREFENCE_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
            log_rust(format_args!("[ouncevk] present pre-fence rc={} count={}", fence_rc, present_count()));
        }
        return;
    }

    let gpu_sync = crate::ovk_vk::core::GPU_SYNC.load(Ordering::Relaxed);
    let gpu_sync_lines = gpu_sync && !crate::ovk_vk::core::GPU_SYNC_QUIET.load(Ordering::Relaxed);
    if gpu_sync_lines {
        log_rust(format_args!("[gpu-sync] present enter idx={tex_idx}"));
    }
    let mut img_idx = 0u32;
    let mut acq = VK_NOT_READY;
    let t_acq0 = arm_get_system_tick();
    let mut guard_opt = None;
    let mut acq_ok = false;
    for tries in 0..20_000u32 {
        let g = if on_worker { None } else { Some(kanso_shims_tls_enter()) };
        acq = acquire_next_image_big_stack(dev, swapchain, sem_avail, &mut img_idx);
        if acq == VK_SUCCESS || acq == VK_SUBOPTIMAL_KHR {
            guard_opt = g;
            acq_ok = true;
            break;
        }
        if let Some(g) = g {
            kanso_shims_tls_exit(g);
        }
        if acq != VK_TIMEOUT && acq != VK_NOT_READY {
            if acq == VK_ERROR_DEVICE_LOST {
                DEVICE_LOST.store(true, Ordering::Release);
            } else if acq == VK_ERROR_OUT_OF_DATE_KHR {
                let _ = maybe_hot_dock_rebuild_nvn(dev, sw_w, sw_h, true);
                return;
            }
            log_rust(format_args!("[ouncevk] ovk_present_frame acquire failed rc={} fence={}", acq, fence_rc));
            return;
        }
        svcSleepThread(if tries < 16 { 0 } else { 50_000 });
    }
    let t_acq1 = arm_get_system_tick();
    if !acq_ok {
        log_rust(format_args!("[ouncevk] ovk_present_frame acquire timeout rc={} fence={}", acq, fence_rc));
        return;
    }

    let mut ctx = PresentFrameCtx {
        win,
        src,
        tex_idx,
        dev,
        q,
        swapchain,
        sw_w,
        sw_h,
        sw_cnt,
        show_perf,
        show_log,
        ps,
        pcmd,
        pfence,
        sem_avail,
        sem_done,
        img_idx,
        acq,
        gpu_sync,
        gpu_sync_lines,
        hb_count: 0,
        did_blit: false,
        cap_saved: false,
        src_w: 0,
        src_h: 0,
        render_w: 0,
        render_h: 0,
        up_mode: UpscaleMode::Off,
        pres_rc: VK_SUCCESS,
    };
    if on_worker {
        present_frame_locked(&mut ctx);
    } else {
        crate::svc::kanso_call_on_big_stack(present_frame_big_stack_trampoline, &mut ctx as *mut _ as *mut c_void);
    }
    if let Some(guard) = guard_opt {
        kanso_shims_tls_exit(guard);
    }

    let hb_count = ctx.hb_count;
    let did_blit = ctx.did_blit;
    let cap_saved = ctx.cap_saved;
    let src_w = ctx.src_w;
    let src_h = ctx.src_h;
    let render_w = ctx.render_w;
    let render_h = ctx.render_h;
    let up_mode = ctx.up_mode;
    let pres_rc = ctx.pres_rc;
    crate::ovk_vk::core::try_poll_completed_reports();
    crate::ovk_vk::diag_frame::on_present(hb_count, src);
    crate::ovk_vk::gpu_prof::on_present(hb_count);

    if matches!(hb_count, 10 | 15 | 20 | 25 | 30 | 60 | 120 | 300 | 600) {
        log_rust(format_args!("[ouncevk] present heartbeat count={}", hb_count));
        if hb_count == 30 {
            crate::ovk_vk::init::log_vi2_state("f30");
        }
    }
    crate::ovk_nvn::cmdbuf::trim_recorded_batches_if_needed(hb_count);

    let game_interval = if !win.is_null() { (*win).present_interval } else { 1 };
    let eff_interval = {
        let mut vk = OVK_VK.lock();
        kanso_vk::config::effective_present_interval(&mut vk.caps, &cfg.pack, game_interval)
    };

    if did_blit && hb_count >= 20 {
        let show = {
            let mut pr = PRES.lock();
            if !pr.startup_toast {
                pr.startup_toast = true;
                true
            } else {
                false
            }
        };
        if show {
            let mode_s = if cfg.pack.target_fps >= 120 {
                "120Hz"
            } else if eff_interval >= 2 {
                "30"
            } else if cfg.pack.present_interval >= 0 {
                "60"
            } else {
                "Stock"
            };
            let up_s = match up_mode {
                UpscaleMode::Fsr1 => " FSR1",
                UpscaleMode::PixelSharp => " Sharp",
                UpscaleMode::Tensor3D => " Tensor3D",
                UpscaleMode::Tensor2D => " Tensor2D",
                UpscaleMode::Off => "",
            };
            let hud_w = if render_w > 0 && render_h > 0 { render_w } else { src_w };
            let hud_h = if render_w > 0 && render_h > 0 { render_h } else { src_h };
            toast_push(&format!("{} | {}x{}->{}x{}{}", mode_s, hud_w, hud_h, sw_w, sw_h, up_s), 0, 220);
        }
    }

    maybe_save_pipeline_cache(hb_count);

    let freq = arm_get_system_tick_freq();
    let t_pres1 = arm_get_system_tick();
    let pace_sleep_ns = {
        let mut pr = PRES.lock();
        pace_present_deadline(t_pres1, freq, eff_interval, &mut pr.pace_next_tick)
    };
    if let Some(ns) = pace_sleep_ns {
        svcSleepThread(ns);
    }
    let now_tick = arm_get_system_tick();
    if let (Some(acq_us), Some(pres_us)) = (
        t_acq1.saturating_sub(t_acq0).saturating_mul(1_000_000).checked_div(freq),
        t_pres1.saturating_sub(t_pres0).saturating_mul(1_000_000).checked_div(freq),
    ) {
        let mut perf_log = None;
        let mut hud_vals = None;
        let mut auto_step = None;
        {
            let mut pr = PRES.lock();
            let total = crate::ovk_vk::pipe_record::TOTALS.compile_us_total.load(Ordering::Relaxed);
            let compile_us = total.saturating_sub(pr.last_compile_us);
            pr.last_compile_us = total;
            if pr.fps_win_start == 0 {
                pr.fps_win_start = now_tick;
                pr.hud_win_start = now_tick;
                pr.fps_last_tick = now_tick;
            } else {
                let dt_us = (now_tick.saturating_sub(pr.fps_last_tick).saturating_mul(1_000_000)) / freq;
                pr.acq_us_sum = pr.acq_us_sum.saturating_add(acq_us);
                pr.pres_us_sum = pr.pres_us_sum.saturating_add(pres_us);
                pr.pacing.observe(hb_count, dt_us, compile_us, cap_saved);
                auto_step = pr.auto_up.observe(&cfg, u64::from(hb_count), up_mode, dt_us, compile_us, cap_saved);
                pr.fps_last_tick = now_tick;
                pr.fps_win_frames += 1;
                pr.hud_win_frames += 1;
                if show_perf && now_tick.saturating_sub(pr.hud_win_start) >= freq / 4 {
                    let hsecs = (now_tick - pr.hud_win_start) as f64 / (freq as f64);
                    let hfps = if hsecs > 0.0 { (pr.hud_win_frames as f64) / hsecs } else { 0.0 };
                    hud_vals = Some((hfps, (dt_us as f64) / 1000.0));
                    pr.hud_win_start = now_tick;
                    pr.hud_win_frames = 0;
                }
                if now_tick.saturating_sub(pr.fps_win_start) >= freq * 5 {
                    let secs = (now_tick - pr.fps_win_start) as f64 / (freq as f64);
                    let fps = if secs > 0.0 { (pr.fps_win_frames as f64) / secs } else { 0.0 };
                    let wf = pr.fps_win_frames.max(1) as f64;
                    let pr_ms = (pr.pres_us_sum as f64) / (1000.0 * wf);
                    let aq_ms = (pr.acq_us_sum as f64) / (1000.0 * wf);
                    let n = pr.fps_win_frames;
                    pr.pres_us_sum = 0;
                    pr.acq_us_sum = 0;
                    pr.fps_win_start = now_tick;
                    pr.fps_win_frames = 0;
                    perf_log = Some((fps, n, core::mem::take(&mut pr.pacing), pr_ms, aq_ms));
                }
            }
        }
        if let Some((next_mode, avg_us, thresh_us)) = auto_step {
            let level = if next_mode == UpscaleMode::Off { 2 } else { 1 };
            crate::ovk_vk::upscale::set_auto_fallback_level(level);
            let label = if next_mode == UpscaleMode::Off { "FSR1 -> Off (bilinear)" } else { "Tensor3D -> FSR1" };
            log_rust_nosync(format_args!(
                "[ouncevk] auto upscaler: {} (avg {}.{}ms > {}.{}ms)",
                label,
                avg_us / 1000,
                (avg_us % 1000) / 100,
                thresh_us / 1000,
                (thresh_us % 1000) / 100,
            ));
        }
        if let Some((hfps, dt_ms)) = hud_vals {
            let hud_w = if render_w > 0 && render_h > 0 { render_w } else { src_w };
            let hud_h = if render_w > 0 && render_h > 0 { render_h } else { src_h };
            hud_update(hfps, dt_ms, hud_w, hud_h, sw_w, sw_h);
        }
        if let Some((fps, n, pacing, pr_ms, aq_ms)) = perf_log {
            let max_ms = pacing.worst_dt as f64 / 1000.0;
            let (ex_us, ex_n) = toast_take_exec_stats();
            let ex_ms = if ex_n > 0 { (ex_us as f64) / (1000.0 * (ex_n as f64)) } else { 0.0 };
            log_rust_nosync(format_args!(
                "[ouncevk] perf: fps={:.1} frames={} dt_max={:.1}ms exec={:.2}ms pres={:.2}ms acq={:.2}ms total={}",
                fps, n, max_ms, ex_ms, pr_ms, aq_ms, hb_count
            ));
            log_rust_nosync(format_args!(
                "[ouncevk] pacing: over20ms={} over50ms={} captures={} worst_frame={} compile_in_interval_us={} captured={}",
                pacing.over_20ms, pacing.over_50ms, pacing.captures, pacing.worst_frame,
                pacing.worst_compile, pacing.worst_capture
            ));
            crate::ovk_vk::upload_stats::STATS
                .report_and_reset(crate::ovk_vk::progress::now_ms(), &mut |a| log_rust_nosync(a));
            let ap = crate::ovk_vk::async_pipe::stats();
            if ap.compiled > 0 || ap.cache_hits > 0 || ap.pending > 0 || ap.skipped > 0 || ap.failed > 0 {
                let avg_ms =
                    if ap.compiled > 0 { (ap.compile_us as f64) / (1000.0 * (ap.compiled as f64)) } else { 0.0 };
                log_rust_nosync(format_args!(
                    "[ouncevk] async-pipes: compiled={} cache_hits={} pending={} skipped={} failed={} avg_ms={:.1}",
                    ap.compiled, ap.cache_hits, ap.pending, ap.skipped, ap.failed, avg_ms
                ));
            }
            crate::ovk_vk::progress::log_memory(&mut |a| log_rust_nosync(a));
        }
    }

    let need_rebuild = acq == VK_SUBOPTIMAL_KHR || pres_rc == VK_SUBOPTIMAL_KHR || pres_rc == VK_ERROR_OUT_OF_DATE_KHR;
    if need_rebuild || (hb_count % 15 == 0) {
        let _ = maybe_hot_dock_rebuild_nvn(dev, sw_w, sw_h, need_rebuild);
    }
    if hb_count % 30 == 0 {
        crate::shims::hid_applet::poll_controller_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn pacing_keeps_pipeline_time_and_capture_on_the_right_frame() {
        let mut window = FramePacing::default();
        window.observe(1519, 323_700, 0, true);
        window.observe(1654, 1_040_500, 955_000, false);
        window.observe(1707, 310_000, 200, true);
        window.observe(1708, 22_900, 0, false);
        let report = core::mem::take(&mut window);
        assert_eq!((report.over_20ms, report.over_50ms, report.captures), (4, 3, 2));
        assert_eq!((report.worst_frame, report.worst_compile, report.worst_capture), (1654, 955_000, false));
        window.observe(1709, 16_667, 0, false);
        assert_eq!((window.worst_frame, window.over_20ms, window.captures), (1709, 0, 0));
    }

    #[test]
    fn bmp_batches_preserve_orientation_padding_and_partial_tail() {
        let pixels = [1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0];
        let mut blocks = vec![];
        assert!(bmp_rows(&pixels, 1, false, &mut [255; 10], |bytes| {
            blocks.push(bytes.to_vec());
            true
        }));
        assert_eq!(blocks, [vec![9, 8, 7, 0, 6, 5, 4, 0], vec![3, 2, 1, 0]]);
        assert!(!bmp_rows(&pixels, 1, true, &mut [255; 4], |bytes| {
            assert_eq!(bytes, [7, 8, 9, 0]);
            false
        }));
    }

    std::thread_local! {
        static MOCK_STATUS: Cell<VkResult> = const { Cell::new(VK_NOT_READY) };
        static MOCK_AFTER_IDLE_STATUS: Cell<VkResult> = const { Cell::new(VK_NOT_READY) };
        static MOCK_WAIT_RC: Cell<VkResult> = const { Cell::new(VK_SUCCESS) };
        static MOCK_IDLE_RC: Cell<VkResult> = const { Cell::new(VK_SUCCESS) };
        static MOCK_WAIT_CALLS: Cell<u32> = const { Cell::new(0) };
        static MOCK_IDLE_CALLS: Cell<u32> = const { Cell::new(0) };
    }

    unsafe fn mock_get_status(_: VkDevice, _: VkFence) -> VkResult {
        if MOCK_IDLE_CALLS.with(|c| c.get()) > 0 {
            MOCK_AFTER_IDLE_STATUS.with(|c| c.get())
        } else {
            MOCK_STATUS.with(|c| c.get())
        }
    }
    unsafe fn mock_wait(_: VkDevice, _: u32, _: *const VkFence, _: VkBool32, _: u64) -> VkResult {
        MOCK_WAIT_CALLS.with(|c| c.set(c.get() + 1));
        MOCK_WAIT_RC.with(|c| c.get())
    }
    unsafe fn mock_idle(_: VkDevice) -> VkResult {
        MOCK_IDLE_CALLS.with(|c| c.set(c.get() + 1));
        MOCK_IDLE_RC.with(|c| c.get())
    }
    unsafe fn mock_sleep(_: i64) {}

    fn reset_mocks(st: VkResult, wait_rc: VkResult, idle_rc: VkResult, after_idle: VkResult) {
        MOCK_STATUS.with(|c| c.set(st));
        MOCK_WAIT_RC.with(|c| c.set(wait_rc));
        MOCK_IDLE_RC.with(|c| c.set(idle_rc));
        MOCK_AFTER_IDLE_STATUS.with(|c| c.set(after_idle));
        MOCK_WAIT_CALLS.with(|c| c.set(0));
        MOCK_IDLE_CALLS.with(|c| c.set(0));
        DEVICE_LOST.store(false, Ordering::Release);
    }

    #[test]
    fn wait_present_fence_falls_back_to_blocking_wait_and_never_resets_when_still_not_ready() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Poll cap hit with VK_NOT_READY -> blocking vkWaitForFences succeeds.
            reset_mocks(VK_NOT_READY, VK_SUCCESS, VK_SUCCESS, VK_SUCCESS);
            let rc1 = wait_present_fence_with_ops(null_mut(), 1, 3, mock_get_status, mock_wait, mock_idle, mock_sleep);
            assert_eq!(rc1, VK_SUCCESS);
            assert_eq!(MOCK_WAIT_CALLS.with(|c| c.get()), 1);
            assert_eq!(MOCK_IDLE_CALLS.with(|c| c.get()), 0);

            // 2. Blocking wait times out -> vkDeviceWaitIdle + vkGetFenceStatus recovers VK_SUCCESS.
            reset_mocks(VK_NOT_READY, VK_TIMEOUT, VK_SUCCESS, VK_SUCCESS);
            let rc2 = wait_present_fence_with_ops(null_mut(), 1, 3, mock_get_status, mock_wait, mock_idle, mock_sleep);
            assert_eq!(rc2, VK_SUCCESS);
            assert_eq!(MOCK_WAIT_CALLS.with(|c| c.get()), 1);
            assert_eq!(MOCK_IDLE_CALLS.with(|c| c.get()), 1);

            // 3. Fence remains VK_NOT_READY after idle -> returns VK_NOT_READY so caller skips reset.
            reset_mocks(VK_NOT_READY, VK_TIMEOUT, VK_SUCCESS, VK_NOT_READY);
            let rc3 = wait_present_fence_with_ops(null_mut(), 1, 3, mock_get_status, mock_wait, mock_idle, mock_sleep);
            assert_eq!(rc3, VK_NOT_READY);
            assert!(!DEVICE_LOST.load(Ordering::Acquire));

            // 4. VK_ERROR_DEVICE_LOST sets DEVICE_LOST and aborts cleanly.
            reset_mocks(VK_NOT_READY, VK_ERROR_DEVICE_LOST, VK_SUCCESS, VK_SUCCESS);
            let rc4 = wait_present_fence_with_ops(null_mut(), 1, 3, mock_get_status, mock_wait, mock_idle, mock_sleep);
            assert_eq!(rc4, VK_ERROR_DEVICE_LOST);
            assert!(DEVICE_LOST.load(Ordering::Acquire));
            DEVICE_LOST.store(false, Ordering::Release);
        }
    }

    #[test]
    fn pace_present_deadline_paces_30fps_without_drift_or_hitch_burst() {
        let freq = 19_200_000u64; // Tegra X1 / Switch 2CNTFRQ
        let period = (freq * 2) / 60; // 640_000 ticks = 33.333... ms
        let mut next = 123_456u64;

        // eff_interval = 1 resets deadline and never sleeps.
        assert_eq!(pace_present_deadline(1_000_000, freq, 1, &mut next), None);
        assert_eq!(next, 0);

        // First frame at eff_interval = 2 sets deadline t0 + period, returns None.
        let t0 = 10_000_000u64;
        assert_eq!(pace_present_deadline(t0, freq, 2, &mut next), None);
        assert_eq!(next, t0 + period);

        // Fast frame 5ms after t0 sleeps ~28.333ms and advances deadline by exact period.
        let t1 = t0 + (freq / 200);
        let sleep = pace_present_deadline(t1, freq, 2, &mut next).expect("should sleep to 30 FPS deadline");
        let expected_rem = (t0 + period) - t1;
        let expected_ns = ((expected_rem as u128 * 1_000_000_000) / freq as u128) as i64;
        assert_eq!(sleep, expected_ns);
        assert!((sleep - 28_333_333).abs() <= 10);
        assert_eq!(next, t0 + 2 * period);

        // Slightly behind (< 1 period past deadline) returns None and advances deadline.
        let t2 = next + period / 4;
        assert_eq!(pace_present_deadline(t2, freq, 2, &mut next), None);
        assert_eq!(next, t0 + 3 * period);

        // Hitch (> 1 full period past deadline) resets deadline from now, preventing catch-up bursts.
        let t3 = next + period + 50_000;
        assert_eq!(pace_present_deadline(t3, freq, 2, &mut next), None);
        assert_eq!(next, t3 + period);
    }

    #[test]
    fn present_frame_returns_safely_when_inactive() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            present_frame(null_mut(), 0);
        }
    }
}
