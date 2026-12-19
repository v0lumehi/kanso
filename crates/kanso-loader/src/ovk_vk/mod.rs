#![allow(dead_code)]

pub mod async_pipe;
pub(crate) mod async_queue;
pub mod clip_probe;
pub mod cmd_capture;
pub mod core;
pub mod cpu_linear;
pub mod depth_bounds;
pub mod diag_frame;
pub mod draw;
pub mod eds_state;
pub mod gl_pass;
pub mod gpu_prof;
pub mod guard_thunk;
pub mod hang_batch;
pub mod init;
pub mod mem;
pub mod pack_file;
pub mod pass;
pub mod pass_capture;
pub mod pass_cmds;
pub mod pass_present;
pub mod pipe;
pub mod pipe_record;
pub(crate) mod pool_retire;
pub mod present;
pub mod progress;
pub mod replay;
pub mod shader;
pub mod shader_writes;
pub mod tensor;
pub mod tex;
pub mod toast;
pub mod trace;
pub mod uniform_space;
pub mod upload_stats;
pub mod upscale;
pub mod xfb;

/// Shared progress counter for the watchdog and test runner. Vulkan passthrough
/// does not increment the NVN translator's counter.
pub(crate) fn total_presents() -> u32 {
    present::present_count().saturating_add(pass_present::pass_present_count())
}

/// # Safety
/// Must be called after NVN dispatch / hook tables are initialized or during valid NVN lifecycle calls.
pub unsafe fn ovk_vk_ensure_nvn_device() -> bool {
    init::ensure_nvn_device()
}
