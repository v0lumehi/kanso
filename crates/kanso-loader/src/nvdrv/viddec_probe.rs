//! Flag-gated hardware video decoder probe for Switch 2 (`sdmc:/kanso/viddec_probe` /
//! `sdmc:/kanso/viddec_probe_1080`).
//!
//! Tests whether HOS permits `libounce`'s native GSV1 `viddec` / `videoDecoder*` hardware decoder
//! inside Kanso's process alongside OunceVK by decoding a minimal 64x64 Baseline H.264 Annex B frame.

use alloc::boxed::Box;

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, gsvCheckVideoDecoderAccess, gsvExit,
    gsvInitialize, heapGetFreeSize, videoDecoderClose, videoDecoderCreate, videoDecoderGetFrame,
    videoDecoderReleaseFrame, videoDecoderSubmit, VideoDecoder, VideoDecoderConfig, VideoFrame,
};
use crate::nso_loader::file_exists_non_dir;
use crate::shims::core::log_rust_locked;

const PROBE_FLAG: &str = "sdmc:/kanso/viddec_probe";
const PROBE_1080_FLAG: &str = "sdmc:/kanso/viddec_probe_1080";

/// Solid blue 64x64 Baseline H.264 SPS + PPS (Annex B with 4-byte start codes).
const SPS_PPS: [u8; 35] = [
    0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x0a, 0xda, 0x10, 0x9b, 0x01, 0x10, 0x00, 0x00, 0x03,
    0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x22, 0x6a, 0x00, 0x00, 0x00, 0x01, 0x68, 0xce,
    0x0f, 0x2c, 0x80,
];

/// Solid blue 64x64 Baseline H.264 IDR slice (decodes to Y=0x29, U=0xf0, V=0x6e).
const IDR_SLICE: [u8; 35] = [
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x0a, 0xf1, 0x18, 0xa0, 0x00, 0x27, 0xa7, 0x1c, 0x00,
    0x04, 0xbe, 0x23, 0x80, 0x00, 0x82, 0xec, 0x9c, 0x9c, 0x9d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d,
    0x75, 0xd7, 0x5e,
];

unsafe fn ticks_to_us(delta: u64) -> u64 {
    let freq = arm_get_system_tick_freq().max(1);
    delta.saturating_mul(1_000_000) / freq
}

/// Runs once from `probe_nv_devices_locked` with the SHIM lock held.
pub(crate) unsafe fn run_locked() {
    let probe_1080 = file_exists_non_dir(PROBE_1080_FLAG);
    let probe_64 = file_exists_non_dir(PROBE_FLAG);
    if !probe_1080 && !probe_64 {
        return;
    }

    let (cfg_w, cfg_h) = if probe_1080 { (1920u32, 1080u32) } else { (64u32, 64u32) };
    log_rust_locked(format_args!(
        "[viddec_probe] starting probe ({cfg_w}x{cfg_h}, free_heap={} KiB)",
        heapGetFreeSize() / 1024
    ));

    let rc_gsv = gsvInitialize();
    log_rust_locked(format_args!("[viddec_probe] gsvInitialize -> {rc_gsv:#x}"));
    if rc_gsv != 0 {
        return;
    }

    let rc_acc = gsvCheckVideoDecoderAccess();
    log_rust_locked(format_args!("[viddec_probe] gsvCheckVideoDecoderAccess -> {rc_acc:#x}"));

    let cfg = VideoDecoderConfig {
        codec: 0,        // ViddecCodec_H264
        width: cfg_w,
        height: cfg_h,
        image_count: 2,
        frame_rate: 60,
        tiling: 1,       // ViddecTilingMode_PitchLinear
        color_policy: 0, // auto
        _pad: 0,
        max_sample_size: 1 << 20,
        codec_config: SPS_PPS.as_ptr().cast(),
        codec_config_size: SPS_PPS.len(),
    };

    let mut dec = Box::new(VideoDecoder::default());
    let heap_before = heapGetFreeSize();
    log_rust_locked(format_args!(
        "[viddec_probe] videoDecoderCreate({cfg_w}x{cfg_h}, images=2): calling (free_heap={} KiB)",
        heap_before / 1024
    ));
    let t0 = arm_get_system_tick();
    let rc_create = videoDecoderCreate(&mut *dec, &cfg);
    let dt_create = ticks_to_us(arm_get_system_tick().saturating_sub(t0));
    let heap_after = heapGetFreeSize();
    log_rust_locked(format_args!(
        "[viddec_probe] videoDecoderCreate -> {rc_create:#x} in {dt_create} us (free_heap={} KiB, delta={} KiB)",
        heap_after / 1024,
        (heap_before as i64 - heap_after as i64) / 1024
    ));

    if rc_create == 0 {
        let t1 = arm_get_system_tick();
        let rc_sub = videoDecoderSubmit(
            &mut *dec,
            IDR_SLICE.as_ptr().cast(),
            IDR_SLICE.len(),
            12_345,
            true,
            1_000_000_000,
        );
        let dt_sub = ticks_to_us(arm_get_system_tick().saturating_sub(t1));
        log_rust_locked(format_args!(
            "[viddec_probe] videoDecoderSubmit -> {rc_sub:#x} in {dt_sub} us"
        ));

        let mut frame = VideoFrame::default();
        let t2 = arm_get_system_tick();
        let rc_get = videoDecoderGetFrame(&mut *dec, &mut frame, 1_000_000_000);
        let dt_get = ticks_to_us(arm_get_system_tick().saturating_sub(t2));
        log_rust_locked(format_args!(
            "[viddec_probe] videoDecoderGetFrame -> {rc_get:#x} in {dt_get} us"
        ));

        if rc_get == 0 {
            log_rust_locked(format_args!(
                "[viddec_probe] frame: {}x{} ts={} eos={} tiling={} pitches={:?} slot={}",
                frame.width,
                frame.height,
                frame.timestamp_ns,
                frame.end_of_stream,
                frame.tiling,
                frame.pitches,
                frame.slot
            ));
            if !frame.planes[0].is_null() && !frame.planes[1].is_null() {
                let y = core::slice::from_raw_parts(frame.planes[0], 4);
                let uv = core::slice::from_raw_parts(frame.planes[1], 4);
                log_rust_locked(format_args!(
                    "[viddec_probe] pixels: Y={:02x} {:02x} {:02x} {:02x}, UV={:02x} {:02x} {:02x} {:02x}",
                    y[0], y[1], y[2], y[3], uv[0], uv[1], uv[2], uv[3]
                ));
            }
            videoDecoderReleaseFrame(&mut *dec, &mut frame);
        }

        let t3 = arm_get_system_tick();
        videoDecoderClose(&mut *dec);
        let dt_close = ticks_to_us(arm_get_system_tick().saturating_sub(t3));
        log_rust_locked(format_args!(
            "[viddec_probe] videoDecoderClose done in {dt_close} us (free_heap={} KiB)",
            heapGetFreeSize() / 1024
        ));
    }

    gsvExit();
    log_rust_locked(format_args!("[viddec_probe] finished"));
}
