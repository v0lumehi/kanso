#![allow(dead_code, non_snake_case)]

use alloc::format;
use alloc::vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::cmd_ir::OVK_FIF;
use kanso_vk::upscale::UpscaleMode;

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, rename, stat,
    svcSleepThread, unlink, write, O_CREAT, O_TRUNC, O_WRONLY,
};
use crate::ovk_nvn::{ovk_find_texture, OVK_VK};
use crate::ovk_types::{OunceWindow, OVK_MAX_SW_IMAGES};
use crate::ovk_vk::core::{cmd_barrier_image, ensure_cap_buffer_locked, get_cmd_pool, DEVICE_LOST};
use crate::ovk_vk::init::maybe_save_pipeline_cache;
use crate::ovk_vk::tex::cmd_transition_tex;
use crate::ovk_vk::toast::{
    hud_update, render_overlays_before_present, toast_push, toast_take_exec_stats,
};
use crate::ovk_vk::upscale::{select_mode_for_frame, upscale_init_locked, upscale_record_locked};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::vk_ffi::{
    vkAcquireNextImageKHR, vkAllocateCommandBuffers, vkBeginCommandBuffer, vkCmdBlitImage,
    vkCmdClearColorImage, vkCmdCopyImageToBuffer, vkCreateFence, vkDestroyFence, vkDeviceWaitIdle,
    vkEndCommandBuffer, vkGetFenceStatus, vkQueuePresentKHR, vkQueueSubmit, vkResetCommandBuffer,
    vkResetFences, vkWaitForFences, VkBool32, VkBufferImageCopy, VkClearColorValue,
    VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkDevice, VkExtent3D,
    VkFence, VkFenceCreateInfo, VkImageBlit, VkImageSubresourceLayers, VkImageSubresourceRange,
    VkOffset3D, VkPresentInfoKHR, VkResult, VkSubmitInfo, VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, VK_ERROR_DEVICE_LOST,
    VK_FENCE_CREATE_SIGNALED_BIT, VK_FILTER_LINEAR, VK_FORMAT_B8G8R8A8_SRGB,
    VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, VK_FORMAT_R8G8B8A8_UNORM,
    VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    VK_IMAGE_LAYOUT_UNDEFINED, VK_NOT_READY, VK_NULL_HANDLE,
    VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
    VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_SUBOPTIMAL_KHR, VK_SUCCESS, VK_TIMEOUT, VK_TRUE,
};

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
    fps_max_dt_us: u64,
    pres_us_sum: u64,
    acq_us_sum: u64,
    startup_toast: bool,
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
            fps_max_dt_us: 0,
            pres_us_sum: 0,
            acq_us_sum: 0,
            startup_toast: false,
        }
    }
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
    if PRES.lock().ready {
        kanso_shims_tls_exit(guard);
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
        kanso_shims_tls_exit(guard);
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
            kanso_shims_tls_exit(guard);
            return false;
        }
    }
    {
        let mut ps = PRES.lock();
        ps.cmds = cmds;
        ps.fences = fences;
        ps.ready = true;
    }
    kanso_shims_tls_exit(guard);
    true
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

    let fd = open(
        tmp_path.as_ptr() as *const c_char,
        O_WRONLY | O_CREAT | O_TRUNC,
        0o644,
    );
    if fd < 0 {
        return false;
    }
    let mut row = vec![0u8; row_stride];
    let mut ok = write(fd, hdr.as_ptr() as *const c_void, hdr.len()) == hdr.len() as isize;
    for y in (0..h as usize).rev() {
        if !ok {
            break;
        }
        let src_row = rgba.add(y * (w as usize) * 4);
        for x in 0..w as usize {
            let p = src_row.add(x * 4);
            let b0 = *p;
            let b1 = *p.add(1);
            let b2 = *p.add(2);
            row[x * 3] = if is_bgra { b0 } else { b2 };
            row[x * 3 + 1] = b1;
            row[x * 3 + 2] = if is_bgra { b2 } else { b0 };
        }
        if write(fd, row.as_ptr() as *const c_void, row_stride) != row_stride as isize {
            ok = false;
        }
    }
    if ok {
        let _ = fsync(fd);
    }
    let _ = close(fd);
    if !ok {
        let _ = unlink(tmp_path.as_ptr() as *const c_char);
        return false;
    }
    let _ = unlink(final_path.as_ptr() as *const c_char);
    rename(
        tmp_path.as_ptr() as *const c_char,
        final_path.as_ptr() as *const c_char,
    ) == 0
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
    if !active
        || DEVICE_LOST.load(Ordering::Acquire)
        || dev.is_null()
        || swapchain == VK_NULL_HANDLE
    {
        return;
    }
    if !ensure_present_sync() {
        return;
    }

    if !FIRST_ENTER_LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!(
            "[ouncevk] ovk_present_frame first enter win={:p} idx={}",
            win, tex_idx
        ));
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

    let t_pres0 = arm_get_system_tick();
    unsafe fn live_status(d: VkDevice, f: VkFence) -> VkResult {
        vkGetFenceStatus(d, f)
    }
    unsafe fn live_wait(d: VkDevice, n: u32, f: *const VkFence, a: VkBool32, t: u64) -> VkResult {
        vkWaitForFences(d, n, f, a, t)
    }
    unsafe fn live_idle(d: VkDevice) -> VkResult {
        vkDeviceWaitIdle(d)
    }
    unsafe fn live_sleep(ns: i64) {
        svcSleepThread(ns)
    }
    let fence_rc = wait_present_fence_with_ops(
        dev,
        pfence,
        20_000,
        live_status,
        live_wait,
        live_idle,
        live_sleep,
    );
    if fence_rc != VK_SUCCESS {
        if PREFENCE_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
            log_rust(format_args!(
                "[ouncevk] present pre-fence rc={} count={}",
                fence_rc,
                present_count()
            ));
        }
        return;
    }

    let gpu_sync = crate::ovk_vk::core::GPU_SYNC.load(Ordering::Relaxed);
    if gpu_sync {
        log_rust(format_args!("[gpu-sync] present enter idx={tex_idx}"));
    }
    let mut img_idx = 0u32;
    let mut acq = VK_NOT_READY;
    let t_acq0 = arm_get_system_tick();
    let mut guard_opt = None;
    for tries in 0..20_000u32 {
        let g = kanso_shims_tls_enter();
        acq = vkAcquireNextImageKHR(dev, swapchain, 0, sem_avail, VK_NULL_HANDLE, &mut img_idx);
        if acq == VK_SUCCESS || acq == VK_SUBOPTIMAL_KHR {
            guard_opt = Some(g);
            break;
        }
        kanso_shims_tls_exit(g);
        if acq != VK_TIMEOUT && acq != VK_NOT_READY {
            if acq == VK_ERROR_DEVICE_LOST {
                DEVICE_LOST.store(true, Ordering::Release);
            }
            log_rust(format_args!(
                "[ouncevk] ovk_present_frame acquire failed rc={} fence={}",
                acq, fence_rc
            ));
            return;
        }
        svcSleepThread(if tries < 16 { 0 } else { 50_000 });
    }
    let t_acq1 = arm_get_system_tick();
    let Some(guard) = guard_opt else {
        log_rust(format_args!(
            "[ouncevk] ovk_present_frame acquire timeout rc={} fence={}",
            acq, fence_rc
        ));
        return;
    };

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
    let (can_cap, cap_bgra) = if !src.is_null()
        && (*src).vk_img != VK_NULL_HANDLE
        && phys_w > 0
        && phys_h > 0
        && !(*src).is_depth
    {
        match (*src).vk_format {
            VK_FORMAT_R8G8B8A8_UNORM | VK_FORMAT_R8G8B8A8_SRGB => (true, false),
            VK_FORMAT_B8G8R8A8_UNORM | VK_FORMAT_B8G8R8A8_SRGB => (true, true),
            _ => (false, false),
        }
    } else {
        (false, false)
    };

    let mut cap_info = None;
    if !cap_disabled && can_cap {
        // Test mode asks through an atomic (its deadline thread does no file I/O).
        let asked = crate::autotest::take_capture_request();
        if asked || (next_frame.is_multiple_of(60) && file_exists(b"sdmc:/kanso/capture_frame\0")) {
            if !asked {
                let _ = unlink(c"sdmc:/kanso/capture_frame".as_ptr());
            }
            cap_info = ensure_cap_buffer_locked((phys_w as usize) * (phys_h as usize) * 4);
        }
    }
    if next_frame.is_multiple_of(60) {
        // Re-read the trace channel file, so a channel can be switched while the game runs. The shim
        // lock is held here and no table lock; `load_from_file` enters the shim lock again.
        crate::tracechan::load_from_file(crate::tracechan::TRACE_FILE);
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
    let mut up_mode = UpscaleMode::Off;

    if !src.is_null()
        && (*src).vk_img != VK_NULL_HANDLE
        && phys_w > 0
        && phys_h > 0
        && !(*src).is_depth
    {
        let mut cx = if !win.is_null() { (*win).crop_x } else { 0 };
        let mut cy = if !win.is_null() { (*win).crop_y } else { 0 };
        let mut cw = if !win.is_null() {
            (*win).crop_w
        } else {
            phys_w
        };
        let mut ch = if !win.is_null() {
            (*win).crop_h
        } else {
            phys_h
        };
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
                imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                imageExtent: VkExtent3D {
                    width: phys_w as u32,
                    height: phys_h as u32,
                    depth: 1,
                },
            };
            vkCmdCopyImageToBuffer(
                pcmd,
                (*src).vk_img,
                VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                cap_buf,
                1,
                &bic,
            );
            did_cap = true;
        }

        let src_view = (*src).vk_sample_view;
        up_mode = if src_view != VK_NULL_HANDLE {
            select_mode_for_frame(cw, ch)
        } else {
            UpscaleMode::Off
        };
        if up_mode != UpscaleMode::Off {
            cmd_transition_tex(pcmd, src, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
            if upscale_record_locked(
                pcmd, ps, sw_i, src_view, phys_w, phys_h, cx, cy, cw, ch, up_mode,
            ) {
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
                srcOffsets: [
                    VkOffset3D { x: cx, y: cy, z: 0 },
                    VkOffset3D {
                        x: cx + cw,
                        y: cy + ch,
                        z: 1,
                    },
                ],
                dstSubresource: VkImageSubresourceLayers {
                    aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                    mipLevel: 0,
                    baseArrayLayer: 0,
                    layerCount: 1,
                },
                dstOffsets: [
                    VkOffset3D { x: 0, y: 0, z: 0 },
                    VkOffset3D {
                        x: sw_w as i32,
                        y: sw_h as i32,
                        z: 1,
                    },
                ],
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
        vkCmdClearColorImage(
            pcmd,
            target,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            &cv,
            1,
            &rng,
        );
    }

    render_overlays_before_present(
        pcmd,
        target,
        sw_w,
        sw_h,
        &mut cur_swap_layout,
        show_perf,
        show_log,
    );
    cmd_barrier_image(
        pcmd,
        target,
        VK_IMAGE_ASPECT_COLOR_BIT,
        1,
        1,
        cur_swap_layout,
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
    );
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
        log_rust(format_args!(
            "[gpu-sync] present acq={acq} img={img_idx} sub={sub_rc}"
        ));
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
    if gpu_sync {
        log_rust(format_args!("[gpu-sync] present pres={pres_rc}"));
    }
    if sub_rc == VK_ERROR_DEVICE_LOST || pres_rc == VK_ERROR_DEVICE_LOST {
        DEVICE_LOST.store(true, Ordering::Release);
    }

    let mut cap_saved = false;
    if did_cap && sub_rc == VK_SUCCESS {
        if let Some((cap_ptr, _)) = cap_info {
            if vkWaitForFences(dev, 1, &pfence, VK_TRUE, 1_000_000_000) == VK_SUCCESS {
                use crate::shims::run_logs;
                cap_saved = write_bmp24_locked(
                    run_logs::path("frame.tmp").as_bytes_with_nul(),
                    run_logs::path(run_logs::FRAME).as_bytes_with_nul(),
                    cap_ptr,
                    src_w,
                    src_h,
                    cap_bgra,
                );
            }
        }
    }

    let hb_count = PRES_COUNT.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    OVK_VK.lock().frame_count = hb_count;
    kanso_shims_tls_exit(guard);
    crate::ovk_vk::diag_frame::on_present(hb_count, src);

    if cap_saved {
        log_rust(format_args!(
            "[ouncevk] captured frame #{} -> {} ({}x{})",
            hb_count,
            crate::shims::run_logs::path(crate::shims::run_logs::FRAME).as_str(),
            src_w,
            src_h
        ));
    }
    if did_blit && !FIRST_BLIT_LOGGED.swap(true, Ordering::Relaxed) {
        let crop = if win.is_null() {
            [0; 4]
        } else {
            [(*win).crop_x, (*win).crop_y, (*win).crop_w, (*win).crop_h]
        };
        log_rust(format_args!(
            "[ouncevk] first present BLIT src={}x{} crop={},{} {}x{} -> swap={}x{} up={:?}",
            src_w, src_h, crop[0], crop[1], crop[2], crop[3], sw_w, sw_h, up_mode
        ));
    }
    if !did_blit && (hb_count == 1 || hb_count == 30) {
        let raw_tex = if !win.is_null() && (0..8).contains(&tex_idx) {
            (*win).textures[tex_idx as usize]
        } else {
            0
        };
        let (vk_img, fmt, is_d) = if !src.is_null() {
            ((*src).vk_img, (*src).vk_format, (*src).is_depth as u8)
        } else {
            (0, 0, 0)
        };
        log_rust(format_args!(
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
        log_rust(format_args!(
            "[ouncevk] ovk_present_frame done count={} acq={} sub={} pres={} blit={}",
            hb_count, acq, sub_rc, pres_rc, did_blit as u8
        ));
    }
    if matches!(hb_count, 10 | 15 | 20 | 25 | 30 | 60 | 120 | 300 | 600) {
        log_rust(format_args!(
            "[ouncevk] present heartbeat count={}",
            hb_count
        ));
        if hb_count == 30 {
            crate::ovk_vk::init::log_vi2_state("f30");
        }
    }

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
            toast_push(
                &format!(
                    "{} | {}x{}->{}x{}{}",
                    mode_s, src_w, src_h, sw_w, sw_h, up_s
                ),
                0,
                220,
            );
        }
    }

    maybe_save_pipeline_cache(hb_count);

    let now_tick = arm_get_system_tick();
    let freq = arm_get_system_tick_freq();
    if let (Some(acq_us), Some(pres_us)) = (
        t_acq1
            .saturating_sub(t_acq0)
            .saturating_mul(1_000_000)
            .checked_div(freq),
        now_tick
            .saturating_sub(t_pres0)
            .saturating_mul(1_000_000)
            .checked_div(freq),
    ) {
        let mut perf_log = None;
        let mut hud_vals = None;
        {
            let mut pr = PRES.lock();
            pr.acq_us_sum = pr.acq_us_sum.saturating_add(acq_us);
            pr.pres_us_sum = pr.pres_us_sum.saturating_add(pres_us);
            if pr.fps_win_start == 0 {
                pr.fps_win_start = now_tick;
                pr.hud_win_start = now_tick;
                pr.fps_last_tick = now_tick;
            } else {
                let dt_us = (now_tick
                    .saturating_sub(pr.fps_last_tick)
                    .saturating_mul(1_000_000))
                    / freq;
                if dt_us > pr.fps_max_dt_us {
                    pr.fps_max_dt_us = dt_us;
                }
                pr.fps_last_tick = now_tick;
                pr.fps_win_frames += 1;
                pr.hud_win_frames += 1;
                if show_perf && now_tick.saturating_sub(pr.hud_win_start) >= freq / 4 {
                    let hsecs = (now_tick - pr.hud_win_start) as f64 / (freq as f64);
                    let hfps = if hsecs > 0.0 {
                        (pr.hud_win_frames as f64) / hsecs
                    } else {
                        0.0
                    };
                    hud_vals = Some((hfps, (dt_us as f64) / 1000.0));
                    pr.hud_win_start = now_tick;
                    pr.hud_win_frames = 0;
                }
                if now_tick.saturating_sub(pr.fps_win_start) >= freq * 5 {
                    let secs = (now_tick - pr.fps_win_start) as f64 / (freq as f64);
                    let fps = if secs > 0.0 {
                        (pr.fps_win_frames as f64) / secs
                    } else {
                        0.0
                    };
                    let wf = pr.fps_win_frames.max(1) as f64;
                    let pr_ms = (pr.pres_us_sum as f64) / (1000.0 * wf);
                    let aq_ms = (pr.acq_us_sum as f64) / (1000.0 * wf);
                    let max_ms = (pr.fps_max_dt_us as f64) / 1000.0;
                    let n = pr.fps_win_frames;
                    pr.pres_us_sum = 0;
                    pr.acq_us_sum = 0;
                    pr.fps_win_start = now_tick;
                    pr.fps_win_frames = 0;
                    pr.fps_max_dt_us = 0;
                    perf_log = Some((fps, n, max_ms, pr_ms, aq_ms));
                }
            }
        }
        if let Some((hfps, dt_ms)) = hud_vals {
            hud_update(hfps, dt_ms, src_w, src_h, sw_w, sw_h);
        }
        if let Some((fps, n, max_ms, pr_ms, aq_ms)) = perf_log {
            let (ex_us, ex_n) = toast_take_exec_stats();
            let ex_ms = if ex_n > 0 {
                (ex_us as f64) / (1000.0 * (ex_n as f64))
            } else {
                0.0
            };
            log_rust(format_args!(
                "[ouncevk] perf: fps={:.1} frames={} dt_max={:.1}ms exec={:.2}ms pres={:.2}ms acq={:.2}ms total={}",
                fps, n, max_ms, ex_ms, pr_ms, aq_ms, hb_count
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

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
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Poll cap hit with VK_NOT_READY -> blocking vkWaitForFences succeeds.
            reset_mocks(VK_NOT_READY, VK_SUCCESS, VK_SUCCESS, VK_SUCCESS);
            let rc1 = wait_present_fence_with_ops(
                null_mut(),
                1,
                3,
                mock_get_status,
                mock_wait,
                mock_idle,
                mock_sleep,
            );
            assert_eq!(rc1, VK_SUCCESS);
            assert_eq!(MOCK_WAIT_CALLS.with(|c| c.get()), 1);
            assert_eq!(MOCK_IDLE_CALLS.with(|c| c.get()), 0);

            // 2. Blocking wait times out -> vkDeviceWaitIdle + vkGetFenceStatus recovers VK_SUCCESS.
            reset_mocks(VK_NOT_READY, VK_TIMEOUT, VK_SUCCESS, VK_SUCCESS);
            let rc2 = wait_present_fence_with_ops(
                null_mut(),
                1,
                3,
                mock_get_status,
                mock_wait,
                mock_idle,
                mock_sleep,
            );
            assert_eq!(rc2, VK_SUCCESS);
            assert_eq!(MOCK_WAIT_CALLS.with(|c| c.get()), 1);
            assert_eq!(MOCK_IDLE_CALLS.with(|c| c.get()), 1);

            // 3. Fence remains VK_NOT_READY after idle -> returns VK_NOT_READY so caller skips reset.
            reset_mocks(VK_NOT_READY, VK_TIMEOUT, VK_SUCCESS, VK_NOT_READY);
            let rc3 = wait_present_fence_with_ops(
                null_mut(),
                1,
                3,
                mock_get_status,
                mock_wait,
                mock_idle,
                mock_sleep,
            );
            assert_eq!(rc3, VK_NOT_READY);
            assert!(!DEVICE_LOST.load(Ordering::Acquire));

            // 4. VK_ERROR_DEVICE_LOST sets DEVICE_LOST and aborts cleanly.
            reset_mocks(VK_NOT_READY, VK_ERROR_DEVICE_LOST, VK_SUCCESS, VK_SUCCESS);
            let rc4 = wait_present_fence_with_ops(
                null_mut(),
                1,
                3,
                mock_get_status,
                mock_wait,
                mock_idle,
                mock_sleep,
            );
            assert_eq!(rc4, VK_ERROR_DEVICE_LOST);
            assert!(DEVICE_LOST.load(Ordering::Acquire));
            DEVICE_LOST.store(false, Ordering::Release);
        }
    }
}
