#![allow(dead_code, non_snake_case)]

use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};

use kanso_vk::toast::{
    rasterize_hud, rasterize_toast, HudState, ToastQueue, HUD_H, HUD_W, LOG_COLS, LOG_H, LOG_LINES,
    LOG_W, TOAST_H, TOAST_W,
};

use crate::ovk_nvn::OVK_VK;
use crate::ovk_vk::mem::find_mem_type;
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit};
use crate::shims::fs::cstr_bytes;
use crate::vk_ffi::{
    vkAllocateMemory, vkBindBufferMemory, vkBindImageMemory, vkCmdBlitImage,
    vkCmdCopyBufferToImage, vkCmdPipelineBarrier, vkCreateBuffer, vkCreateImage, vkDestroyBuffer,
    vkDestroyImage, vkFreeMemory, vkGetBufferMemoryRequirements, vkGetImageMemoryRequirements,
    vkMapMemory, vkUnmapMemory, VkBuffer, VkBufferCreateInfo, VkBufferImageCopy, VkCommandBuffer,
    VkDeviceMemory, VkExtent3D, VkImage, VkImageBlit, VkImageCreateInfo, VkImageLayout,
    VkImageMemoryBarrier, VkImageSubresourceLayers, VkImageSubresourceRange, VkMemoryAllocateInfo,
    VkMemoryRequirements, VkOffset3D, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
    VK_FILTER_LINEAR, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_LINEAR,
    VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_2D, VK_IMAGE_USAGE_TRANSFER_DST_BIT,
    VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_NULL_HANDLE,
    VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_QUEUE_FAMILY_IGNORED, VK_SAMPLE_COUNT_1_BIT, VK_SHARING_MODE_EXCLUSIVE,
    VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_SUCCESS,
};

struct OvkOverlaySurf {
    img: VkImage,
    mem: VkDeviceMemory,
    layout: VkImageLayout,
    stage_buf: VkBuffer,
    stage_mem: VkDeviceMemory,
    stage_ptr: *mut u32,
    w: u32,
    h: u32,
    ready: bool,
}

unsafe impl Send for OvkOverlaySurf {}

impl OvkOverlaySurf {
    const fn empty() -> Self {
        Self {
            img: VK_NULL_HANDLE,
            mem: VK_NULL_HANDLE,
            layout: VK_IMAGE_LAYOUT_UNDEFINED,
            stage_buf: VK_NULL_HANDLE,
            stage_mem: VK_NULL_HANDLE,
            stage_ptr: null_mut(),
            w: 0,
            h: 0,
            ready: false,
        }
    }
}

/// Standalone Level 4 zero-allocation static ring buffer for live log overlay.
pub(crate) struct StaticLogRing {
    lines: [[u8; LOG_COLS]; LOG_LINES],
    lens: [u8; LOG_LINES],
    head: usize,
    count: usize,
    pub(crate) dirty: bool,
}

impl StaticLogRing {
    pub(crate) const fn new() -> Self {
        Self {
            lines: [[0u8; LOG_COLS]; LOG_LINES],
            lens: [0u8; LOG_LINES],
            head: 0,
            count: 0,
            dirty: false,
        }
    }

    pub(crate) fn push_bytes(&mut self, line: &[u8]) {
        if line.is_empty() {
            return;
        }
        let mut tmp = [0u8; LOG_COLS];
        let mut n = 0usize;
        for &b in line {
            if b == b'\r' || b == b'\n' || n >= LOG_COLS - 1 {
                break;
            }
            tmp[n] = if (32..=126).contains(&b) { b } else { b' ' };
            n += 1;
        }
        while n > 0 && tmp[n - 1] == b' ' {
            n -= 1;
        }
        if n == 0 {
            return;
        }
        self.lines[self.head][..n].copy_from_slice(&tmp[..n]);
        self.lens[self.head] = n as u8;
        self.head = (self.head + 1) % LOG_LINES;
        if self.count < LOG_LINES {
            self.count += 1;
        }
        self.dirty = true;
    }

    pub(crate) fn snapshot_into(
        &mut self,
        out_lines: &mut [[u8; LOG_COLS]; LOG_LINES],
        out_lens: &mut [u8; LOG_LINES],
        clear_dirty: bool,
    ) -> usize {
        let start = (self.head + LOG_LINES - self.count) % LOG_LINES;
        for i in 0..self.count {
            let idx = (start + i) % LOG_LINES;
            let len = (self.lens[idx] as usize).min(LOG_COLS);
            out_lines[i][..len].copy_from_slice(&self.lines[idx][..len]);
            out_lens[i] = len as u8;
        }
        if clear_dirty {
            self.dirty = false;
        }
        self.count
    }
}

static LOG_RING: SpinLock<StaticLogRing> =
    SpinLock::new_ranked(StaticLogRing::new(), "LOG_RING", 40);

struct ToastSys {
    toast_q: ToastQueue,
    toast_surf: OvkOverlaySurf,
    hud: HudState,
    hud_surf: OvkOverlaySurf,
    log_surf: OvkOverlaySurf,
}

static TOAST_SYS: SpinLock<Option<ToastSys>> = SpinLock::new_ranked(None, "TOAST_SYS", 31);

fn with_sys_locked<R>(f: impl FnOnce(&mut ToastSys) -> R) -> R {
    let mut g = TOAST_SYS.lock();
    if g.is_none() {
        *g = Some(ToastSys {
            toast_q: ToastQueue::new(),
            toast_surf: OvkOverlaySurf::empty(),
            hud: HudState::default(),
            hud_surf: OvkOverlaySurf::empty(),
            log_surf: OvkOverlaySurf::empty(),
        });
    }
    f(g.as_mut().unwrap())
}

pub fn push_log_line(line: &[u8]) {
    if line.is_empty() {
        return;
    }
    LOG_RING.lock().push_bytes(line);
}

/// Pushes a NUL-terminated C log line into the zero-alloc live log ring buffer.
///
/// # Safety
/// `line` must be a valid NUL-terminated C string when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ovk_vk_log_push(line: *const c_char) {
    if line.is_null() {
        return;
    }
    let b = cstr_bytes(line, 256);
    push_log_line(b);
}

pub fn toast_push_locked(text: &str, accent: u8, frames: u32) {
    with_sys_locked(|sys| {
        sys.toast_q.show(text, frames, accent);
    });
}

pub fn toast_push(text: &str, accent: u8, frames: u32) {
    unsafe {
        let g = kanso_shims_tls_enter();
        toast_push_locked(text, accent, frames);
        kanso_shims_tls_exit(g);
    }
}

pub fn hud_update(fps: f64, dt_ms: f64, src_w: i32, src_h: i32, swap_w: u32, swap_h: u32) {
    unsafe {
        let g = kanso_shims_tls_enter();
        with_sys_locked(|sys| {
            sys.hud.update(fps, dt_ms, src_w, src_h, swap_w, swap_h);
        });
        kanso_shims_tls_exit(g);
    }
}

unsafe fn ensure_surf_locked(surf: &mut OvkOverlaySurf, w: u32, h: u32) -> bool {
    if surf.ready && surf.w == w && surf.h == h {
        return true;
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return false;
    }

    let ici = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        imageType: VK_IMAGE_TYPE_2D,
        format: VK_FORMAT_R8G8B8A8_UNORM,
        extent: VkExtent3D {
            width: w,
            height: h,
            depth: 1,
        },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
    };
    let mut img = VK_NULL_HANDLE;
    if vkCreateImage(dev, &ici, null(), &mut img) != VK_SUCCESS {
        return false;
    }
    let mut ireq = VkMemoryRequirements::default();
    vkGetImageMemoryRequirements(dev, img, &mut ireq);
    let mt_img = find_mem_type(ireq.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if mt_img < 0 {
        vkDestroyImage(dev, img, null());
        return false;
    }
    let mai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        pNext: null(),
        allocationSize: ireq.size,
        memoryTypeIndex: mt_img as u32,
    };
    let mut imem = VK_NULL_HANDLE;
    if vkAllocateMemory(dev, &mai, null(), &mut imem) != VK_SUCCESS {
        vkDestroyImage(dev, img, null());
        return false;
    }
    let _ = vkBindImageMemory(dev, img, imem, 0);

    let bsz = (w as u64) * (h as u64) * 4;
    let bci = VkBufferCreateInfo {
        sType: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        size: bsz,
        usage: VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
    };
    let mut sbuf = VK_NULL_HANDLE;
    if vkCreateBuffer(dev, &bci, null(), &mut sbuf) != VK_SUCCESS {
        vkDestroyImage(dev, img, null());
        vkFreeMemory(dev, imem, null());
        return false;
    }
    let mut breq = VkMemoryRequirements::default();
    vkGetBufferMemoryRequirements(dev, sbuf, &mut breq);
    let mt_buf = find_mem_type(
        breq.memoryTypeBits,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    );
    if mt_buf < 0 {
        vkDestroyBuffer(dev, sbuf, null());
        vkDestroyImage(dev, img, null());
        vkFreeMemory(dev, imem, null());
        return false;
    }
    let bmai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        pNext: null(),
        allocationSize: breq.size,
        memoryTypeIndex: mt_buf as u32,
    };
    let mut smem = VK_NULL_HANDLE;
    if vkAllocateMemory(dev, &bmai, null(), &mut smem) != VK_SUCCESS {
        vkDestroyBuffer(dev, sbuf, null());
        vkDestroyImage(dev, img, null());
        vkFreeMemory(dev, imem, null());
        return false;
    }
    let _ = vkBindBufferMemory(dev, sbuf, smem, 0);
    let mut ptr: *mut c_void = null_mut();
    if vkMapMemory(dev, smem, 0, bsz, 0, &mut ptr) != VK_SUCCESS || ptr.is_null() {
        vkDestroyBuffer(dev, sbuf, null());
        vkFreeMemory(dev, smem, null());
        vkDestroyImage(dev, img, null());
        vkFreeMemory(dev, imem, null());
        return false;
    }

    surf.img = img;
    surf.mem = imem;
    surf.layout = VK_IMAGE_LAYOUT_UNDEFINED;
    surf.stage_buf = sbuf;
    surf.stage_mem = smem;
    surf.stage_ptr = ptr as *mut u32;
    surf.w = w;
    surf.h = h;
    surf.ready = true;
    true
}

unsafe fn destroy_surf(surf: &mut OvkOverlaySurf) {
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        *surf = OvkOverlaySurf::empty();
        return;
    }
    if surf.stage_mem != VK_NULL_HANDLE {
        if !surf.stage_ptr.is_null() {
            vkUnmapMemory(dev, surf.stage_mem);
        }
        vkFreeMemory(dev, surf.stage_mem, null());
    }
    if surf.stage_buf != VK_NULL_HANDLE {
        vkDestroyBuffer(dev, surf.stage_buf, null());
    }
    if surf.img != VK_NULL_HANDLE {
        vkDestroyImage(dev, surf.img, null());
    }
    if surf.mem != VK_NULL_HANDLE {
        vkFreeMemory(dev, surf.mem, null());
    }
    *surf = OvkOverlaySurf::empty();
}

#[allow(clippy::too_many_arguments)]
unsafe fn upload_and_blit_surf(
    cmd: VkCommandBuffer,
    surf: &mut OvkOverlaySurf,
    swap_img: VkImage,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    upload: bool,
) {
    if !surf.ready || swap_img == VK_NULL_HANDLE {
        return;
    }
    if upload {
        let mut bar = VkImageMemoryBarrier {
            sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
            pNext: null(),
            srcAccessMask: if surf.layout == VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL {
                VK_ACCESS_TRANSFER_READ_BIT
            } else {
                0
            },
            dstAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT,
            oldLayout: surf.layout,
            newLayout: VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
            dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
            image: surf.img,
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        vkCmdPipelineBarrier(
            cmd,
            VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT,
            0,
            0,
            null(),
            0,
            null(),
            1,
            &bar,
        );
        let region = VkBufferImageCopy {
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
                width: surf.w,
                height: surf.h,
                depth: 1,
            },
        };
        vkCmdCopyBufferToImage(
            cmd,
            surf.stage_buf,
            surf.img,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            1,
            &region,
        );
        bar.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        bar.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
        bar.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        bar.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        vkCmdPipelineBarrier(
            cmd,
            VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT,
            0,
            0,
            null(),
            0,
            null(),
            1,
            &bar,
        );
        surf.layout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    }

    if surf.layout != VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL {
        return;
    }

    let blit = VkImageBlit {
        srcSubresource: VkImageSubresourceLayers {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        srcOffsets: [
            VkOffset3D { x: 0, y: 0, z: 0 },
            VkOffset3D {
                x: surf.w as i32,
                y: surf.h as i32,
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
            VkOffset3D {
                x: dst_x,
                y: dst_y,
                z: 0,
            },
            VkOffset3D {
                x: dst_x + dst_w,
                y: dst_y + dst_h,
                z: 1,
            },
        ],
    };
    vkCmdBlitImage(
        cmd,
        surf.img,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        swap_img,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        1,
        &blit,
        VK_FILTER_LINEAR,
    );
}

fn rasterize_static_log_ring(
    fb: &mut [u32],
    lines: &[[u8; LOG_COLS]; LOG_LINES],
    lens: &[u8; LOG_LINES],
    cnt: usize,
) {
    let w = LOG_W as i32;
    let h = LOG_H as i32;
    kanso_vk::toast::draw_card_frame(fb, w, h, kanso_vk::toast::rgba_u32(56, 189, 248, 255), 4);
    for i in 0..cnt.min(LOG_LINES) {
        let len = (lens[i] as usize).min(LOG_COLS);
        if let Ok(line) = core::str::from_utf8(&lines[i][..len]) {
            let col = kanso_vk::toast::log_line_color(line);
            kanso_vk::toast::draw_text_2x(fb, w, h, 14, 12 + (i as i32) * 19, line, col, w - 12);
        }
    }
}

pub(crate) unsafe fn render_overlays_before_present(
    cmd: VkCommandBuffer,
    swap_img: VkImage,
    swap_w: u32,
    swap_h: u32,
    swap_layout: &mut VkImageLayout,
    show_perf_hud: bool,
    show_debug_log: bool,
) {
    let mut need_dst_barrier = false;
    with_sys_locked(|sys| {
        let (toast_msg, toast_upload) = sys.toast_q.step_frame();
        let draw_toast = toast_msg.is_some();
        let draw_hud = show_perf_hud && sys.hud.has_data;
        let draw_log = show_debug_log;

        if !draw_toast && !draw_hud && !draw_log {
            return;
        }

        if *swap_layout != VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL {
            let bar = VkImageMemoryBarrier {
                sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                pNext: null(),
                srcAccessMask: VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_TRANSFER_WRITE_BIT,
                dstAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT,
                oldLayout: *swap_layout,
                newLayout: VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
                dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
                image: swap_img,
                subresourceRange: VkImageSubresourceRange {
                    aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                    baseMipLevel: 0,
                    levelCount: 1,
                    baseArrayLayer: 0,
                    layerCount: 1,
                },
            };
            vkCmdPipelineBarrier(
                cmd,
                VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_TRANSFER_BIT,
                VK_PIPELINE_STAGE_TRANSFER_BIT,
                0,
                0,
                null(),
                0,
                null(),
                1,
                &bar,
            );
            *swap_layout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
            need_dst_barrier = true;
        }

        let scale = if swap_w >= 1920 {
            1.0f32
        } else {
            (swap_w as f32 / 1920.0).max(0.5)
        };

        if let Some(msg) = toast_msg {
            if ensure_surf_locked(&mut sys.toast_surf, TOAST_W as u32, TOAST_H as u32) {
                if toast_upload {
                    let fb = core::slice::from_raw_parts_mut(
                        sys.toast_surf.stage_ptr,
                        TOAST_W * TOAST_H,
                    );
                    rasterize_toast(fb, &msg);
                }
                let dw = ((TOAST_W as f32) * scale) as i32;
                let dh = ((TOAST_H as f32) * scale) as i32;
                upload_and_blit_surf(
                    cmd,
                    &mut sys.toast_surf,
                    swap_img,
                    24,
                    24,
                    dw,
                    dh,
                    toast_upload,
                );
            }
        }

        if draw_hud && ensure_surf_locked(&mut sys.hud_surf, HUD_W as u32, HUD_H as u32) {
            let up = sys.hud.dirty;
            if up {
                let fb = core::slice::from_raw_parts_mut(sys.hud_surf.stage_ptr, HUD_W * HUD_H);
                rasterize_hud(fb, &sys.hud);
                sys.hud.dirty = false;
            }
            let dw = ((HUD_W as f32) * scale) as i32;
            let dh = ((HUD_H as f32) * scale) as i32;
            let dx = (swap_w as i32 - dw - 24).max(0);
            upload_and_blit_surf(cmd, &mut sys.hud_surf, swap_img, dx, 24, dw, dh, up);
        }

        if draw_log && ensure_surf_locked(&mut sys.log_surf, LOG_W as u32, LOG_H as u32) {
            let mut snap_lines = [[0u8; LOG_COLS]; LOG_LINES];
            let mut snap_lens = [0u8; LOG_LINES];
            let (up, cnt) = {
                let mut ring = LOG_RING.lock();
                if ring.dirty {
                    let c = ring.snapshot_into(&mut snap_lines, &mut snap_lens, true);
                    (true, c)
                } else {
                    (false, 0)
                }
            };
            if up {
                let fb = core::slice::from_raw_parts_mut(sys.log_surf.stage_ptr, LOG_W * LOG_H);
                rasterize_static_log_ring(fb, &snap_lines, &snap_lens, cnt);
            }
            let dw = ((LOG_W as f32) * scale).min((swap_w as i32 - 32) as f32) as i32;
            let dh = ((LOG_H as f32) * scale) as i32;
            let dy = (swap_h as i32 - dh - 24).max(0);
            upload_and_blit_surf(cmd, &mut sys.log_surf, swap_img, 16, dy, dw, dh, up);
        }
    });
    let _ = (
        need_dst_barrier,
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
        VK_IMAGE_TILING_LINEAR,
        vec![0u8; 0],
        Vec::<u8>::new(),
    );
}

pub(crate) unsafe fn toast_shutdown() {
    let mut g = TOAST_SYS.lock();
    if let Some(ref mut sys) = *g {
        destroy_surf(&mut sys.toast_surf);
        destroy_surf(&mut sys.hud_surf);
        destroy_surf(&mut sys.log_surf);
        sys.toast_q.clear();
    }
    *g = None;
}

static EXEC_US_SUM: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static EXEC_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub fn toast_record_exec_us(us: u64) {
    EXEC_US_SUM.fetch_add(us, core::sync::atomic::Ordering::Relaxed);
    EXEC_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

pub fn toast_take_exec_stats() -> (u64, u32) {
    let us = EXEC_US_SUM.swap(0, core::sync::atomic::Ordering::Relaxed);
    let cnt = EXEC_COUNT.swap(0, core::sync::atomic::Ordering::Relaxed);
    (us, cnt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_log_ring_zero_alloc_push_sanitize_wrap_and_snapshot() {
        let mut ring = StaticLogRing::new();
        ring.push_bytes(b"   ");
        assert!(!ring.dirty);

        ring.push_bytes(b"hello\x01world  \nignored");
        assert!(ring.dirty);
        let mut lines = [[0u8; LOG_COLS]; LOG_LINES];
        let mut lens = [0u8; LOG_LINES];
        let c = ring.snapshot_into(&mut lines, &mut lens, true);
        assert_eq!(c, 1);
        assert!(!ring.dirty);
        assert_eq!(&lines[0][..lens[0] as usize], b"hello world");

        for i in 0..(LOG_LINES + 5) {
            let msg = alloc::format!("line-{}", i);
            ring.push_bytes(msg.as_bytes());
        }
        assert!(ring.dirty);
        let c2 = ring.snapshot_into(&mut lines, &mut lens, true);
        assert_eq!(c2, LOG_LINES);
        assert_eq!(&lines[0][..lens[0] as usize], b"line-5");
        assert_eq!(
            &lines[LOG_LINES - 1][..lens[LOG_LINES - 1] as usize],
            alloc::format!("line-{}", LOG_LINES + 4).as_bytes()
        );
    }
}
