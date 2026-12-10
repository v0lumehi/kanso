//! The frame picture of a Vulkan title (the passthrough).
//!
//! The present of the passthrough copies the game's own image to a buffer and writes it as a `.bmp`:
//!
//! - Test mode asks for one picture near the end of the run: `frame.bmp` in the run folder (`shims::run_logs`).
//! - The flag file `sdmc:/kanso/capture_frame` asks for one picture (an empty file) or for a series
//!   (`every=<presents> count=<n>`): `frame_<k>.bmp` in the run folder, `k` from 1. The file is looked for each
//!   60 presents and deleted when it is read.
//!
//! The picture is the game's image before the upscaler and the overlays. A game that draws straight to the
//! screen's images (same size and format as the screen) gets no picture; the log says so one time.

use alloc::format;
use core::ffi::c_char;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::trace_schedule::{parse_trace_arm, series_index};

use crate::ffi_switch::{stat, unlink, CStat};
use crate::nso_loader::read_file_bytes;
use crate::ovk_vk::core::{cmd_barrier_image, ensure_cap_buffer_locked};
use crate::ovk_vk::present::write_bmp24_locked;
use crate::shims::core::log_rust_locked;
use crate::vk_ffi::{
    vkCmdCopyImageToBuffer, vkWaitForFences, VkBuffer, VkBufferImageCopy, VkCommandBuffer, VkDevice, VkExtent3D,
    VkFence, VkFormat, VkImage, VkImageSubresourceLayers, VkOffset3D, VK_FORMAT_B8G8R8A8_SRGB,
    VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_SUCCESS, VK_TRUE,
};

const FLAG_FILE: &core::ffi::CStr = c"sdmc:/kanso/capture_frame";

/// The schedule of a series: a picture each `SERIES_EVERY` presents, `SERIES_COUNT` times. 0: no series.
static SERIES_EVERY: AtomicU32 = AtomicU32::new(0);
static SERIES_COUNT: AtomicU32 = AtomicU32::new(0);
static NO_PICTURE_LOGGED: AtomicBool = AtomicBool::new(false);

/// One picture that the present in work records.
pub(crate) struct PassCapture {
    ptr: *mut u8,
    buf: VkBuffer,
    bgra: bool,
    /// 0: `frame.bmp`. Other values: `frame_<series>.bmp`.
    series: u32,
}

/// Whether the texels of `fmt` are 4 bytes that the `.bmp` writer takes, and whether blue is the first byte.
fn bmp_layout(fmt: VkFormat) -> Option<bool> {
    match fmt {
        VK_FORMAT_R8G8B8A8_UNORM | VK_FORMAT_R8G8B8A8_SRGB => Some(false),
        VK_FORMAT_B8G8R8A8_UNORM | VK_FORMAT_B8G8R8A8_SRGB => Some(true),
        _ => None,
    }
}

/// Which picture present number `present` gives: `None` for no picture, 0 for one picture, `k` for the
/// picture `k` of a series. Reads the flag file each 60 presents. The shim lock is held. The NVN present
/// (`present.rs`) asks here too.
pub(crate) unsafe fn wanted_locked(present: u32) -> Option<u32> {
    if crate::autotest::take_capture_request() {
        return Some(0);
    }
    if let Some(k) = crate::input_script::take_capture() {
        return Some(k);
    }
    if present.is_multiple_of(60) {
        let mut st = CStat::default();
        if stat(FLAG_FILE.as_ptr().cast::<c_char>(), &mut st) == 0 {
            let raw = read_file_bytes("sdmc:/kanso/capture_frame").unwrap_or_default();
            let _ = unlink(FLAG_FILE.as_ptr().cast::<c_char>());
            let (every, count) = parse_trace_arm(core::str::from_utf8(&raw).unwrap_or(""));
            SERIES_EVERY.store(every, Ordering::Relaxed);
            SERIES_COUNT.store(count, Ordering::Relaxed);
            if every == 0 {
                return Some(0);
            }
            log_rust_locked(format_args!("[vk-pass] frame pictures: {count}, one each {every} presents"));
        }
    }
    series_index(SERIES_EVERY.load(Ordering::Relaxed), SERIES_COUNT.load(Ordering::Relaxed), present)
}

/// Says if present number `present` gives a picture of the game's image (`w` x `h` texels of `fmt`), and
/// gets the buffer for it. `has_own_image` is `false` when the game draws to the screen's images. The shim
/// lock is held.
pub(crate) unsafe fn begin_locked(
    present: u32,
    has_own_image: bool,
    w: u32,
    h: u32,
    fmt: VkFormat,
) -> Option<PassCapture> {
    let series = wanted_locked(present)?;
    let layout = if has_own_image && w > 0 && h > 0 { bmp_layout(fmt) } else { None };
    let Some(bgra) = layout else {
        if !NO_PICTURE_LOGGED.swap(true, Ordering::Relaxed) {
            log_rust_locked(format_args!(
                "[vk-pass] no frame picture: own image={} {w}x{h} format {fmt}",
                has_own_image as u8
            ));
        }
        return None;
    };
    let (ptr, buf) = ensure_cap_buffer_locked((w as usize) * (h as usize) * 4)?;
    Some(PassCapture { ptr, buf, bgra, series })
}

/// Records the copy of `img` into the buffer of `cap`. `img` is in the present layout before and after.
pub(crate) unsafe fn record(cmd: VkCommandBuffer, img: VkImage, w: u32, h: u32, cap: &PassCapture) {
    cmd_barrier_image(
        cmd,
        img,
        VK_IMAGE_ASPECT_COLOR_BIT,
        1,
        1,
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    );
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
        imageExtent: VkExtent3D { width: w, height: h, depth: 1 },
    };
    vkCmdCopyImageToBuffer(cmd, img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, cap.buf, 1, &bic);
    cmd_barrier_image(
        cmd,
        img,
        VK_IMAGE_ASPECT_COLOR_BIT,
        1,
        1,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
    );
}

/// Waits for the commands of the present (`fence`) and writes the picture. The shim lock is held.
pub(crate) unsafe fn finish_locked(dev: VkDevice, fence: VkFence, cap: &PassCapture, w: u32, h: u32, present: u32) {
    if vkWaitForFences(dev, 1, &fence, VK_TRUE, 1_000_000_000) != VK_SUCCESS {
        log_rust_locked(format_args!(
            "[vk-pass] frame picture of present #{present} not written: the commands did not end in 1 s"
        ));
        return;
    }
    use crate::shims::run_logs;
    let name = if cap.series == 0 {
        format!("{}\0", run_logs::path(run_logs::FRAME).as_str())
    } else {
        format!("{}\0", run_logs::path(&format!("frame_{}.bmp", cap.series)).as_str())
    };
    let saved = write_bmp24_locked(
        run_logs::path("frame.tmp").as_bytes_with_nul(),
        name.as_bytes(),
        cap.ptr,
        w as i32,
        h as i32,
        cap.bgra,
    );
    log_rust_locked(format_args!(
        "[vk-pass] frame picture of present #{present} -> {} ({w}x{h}) saved={}",
        name.trim_end_matches('\0'),
        saved as u8
    ));
}
