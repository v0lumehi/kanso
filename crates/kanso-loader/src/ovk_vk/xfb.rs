//! Hardware Transform Feedback (`VK_EXT_transform_feedback`) dispatch and barrier helpers.

use core::ptr::null;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::shims::core::log_rust_locked;
use crate::vk_ffi::{
    vkCmdPipelineBarrier, vkGetDeviceProcAddr, PFN_vkCmdBeginTransformFeedbackEXT,
    PFN_vkCmdBindTransformFeedbackBuffersEXT, PFN_vkCmdEndTransformFeedbackEXT, VkBuffer, VkCommandBuffer, VkDevice,
    VkDeviceSize, VkMemoryBarrier, VK_ACCESS_INDIRECT_COMMAND_READ_BIT, VK_ACCESS_SHADER_READ_BIT,
    VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFORM_FEEDBACK_WRITE_BIT_EXT, VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT,
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_PIPELINE_STAGE_TRANSFORM_FEEDBACK_BIT_EXT, VK_PIPELINE_STAGE_VERTEX_INPUT_BIT,
    VK_PIPELINE_STAGE_VERTEX_SHADER_BIT, VK_STRUCTURE_TYPE_MEMORY_BARRIER,
};

static XFB_ENABLED: AtomicBool = AtomicBool::new(false);
static PFN_BIND_TF_BUFFERS: AtomicUsize = AtomicUsize::new(0);
static PFN_BEGIN_TF: AtomicUsize = AtomicUsize::new(0);
static PFN_END_TF: AtomicUsize = AtomicUsize::new(0);

/// Loads `VK_EXT_transform_feedback` entry points for `dev` and records availability.
///
/// # Safety
/// `dev` must be a valid device or null.
pub(crate) unsafe fn init(dev: VkDevice, feature_enabled: bool) {
    XFB_ENABLED.store(false, Ordering::Release);
    PFN_BIND_TF_BUFFERS.store(0, Ordering::Release);
    PFN_BEGIN_TF.store(0, Ordering::Release);
    PFN_END_TF.store(0, Ordering::Release);

    if feature_enabled && !dev.is_null() {
        let bind_p = vkGetDeviceProcAddr(dev, c"vkCmdBindTransformFeedbackBuffersEXT".as_ptr());
        let begin_p = vkGetDeviceProcAddr(dev, c"vkCmdBeginTransformFeedbackEXT".as_ptr());
        let end_p = vkGetDeviceProcAddr(dev, c"vkCmdEndTransformFeedbackEXT".as_ptr());
        if let (Some(bind_f), Some(begin_f), Some(end_f)) = (bind_p, begin_p, end_p) {
            PFN_BIND_TF_BUFFERS.store(bind_f as usize, Ordering::Release);
            PFN_BEGIN_TF.store(begin_f as usize, Ordering::Release);
            PFN_END_TF.store(end_f as usize, Ordering::Release);
            XFB_ENABLED.store(true, Ordering::Release);
            log_rust_locked(format_args!("[ouncevk] transform feedback (VK_EXT_transform_feedback): on"));
            return;
        }
    }
    log_rust_locked(format_args!("[ouncevk] transform feedback (VK_EXT_transform_feedback): off"));
}

#[inline]
pub(crate) fn enabled() -> bool {
    XFB_ENABLED.load(Ordering::Acquire)
}

/// Calls `vkCmdBindTransformFeedbackBuffersEXT` when Transform Feedback is enabled.
///
/// # Safety
/// `buffers`, `offsets`, and `sizes` must point to at least `count` valid elements.
pub(crate) unsafe fn cmd_bind_tf_buffers(
    cmd: VkCommandBuffer,
    first: u32,
    count: u32,
    buffers: *const VkBuffer,
    offsets: *const VkDeviceSize,
    sizes: *const VkDeviceSize,
) {
    let addr = PFN_BIND_TF_BUFFERS.load(Ordering::Acquire);
    if addr == 0 || cmd.is_null() || count == 0 {
        return;
    }
    let f: PFN_vkCmdBindTransformFeedbackBuffersEXT = core::mem::transmute(addr);
    f(cmd, first, count, buffers, offsets, sizes);
}

/// Calls `vkCmdBeginTransformFeedbackEXT` without counter buffers.
///
/// # Safety
/// `cmd` must be inside an active render pass in recording state.
pub(crate) unsafe fn cmd_begin_tf(cmd: VkCommandBuffer) {
    let addr = PFN_BEGIN_TF.load(Ordering::Acquire);
    if addr == 0 || cmd.is_null() {
        return;
    }
    let f: PFN_vkCmdBeginTransformFeedbackEXT = core::mem::transmute(addr);
    f(cmd, 0, 0, null(), null());
}

/// Calls `vkCmdEndTransformFeedbackEXT` without counter buffers.
///
/// # Safety
/// `cmd` must have an active Transform Feedback pass in recording state.
pub(crate) unsafe fn cmd_end_tf(cmd: VkCommandBuffer) {
    let addr = PFN_END_TF.load(Ordering::Acquire);
    if addr == 0 || cmd.is_null() {
        return;
    }
    let f: PFN_vkCmdEndTransformFeedbackEXT = core::mem::transmute(addr);
    f(cmd, 0, 0, null(), null());
}

/// Emits a pipeline barrier making Transform Feedback writes visible to subsequent draws/compute/transfers.
///
/// # Safety
/// `cmd` must be outside any active render pass in recording state.
pub(crate) unsafe fn cmd_barrier_tf_write(cmd: VkCommandBuffer) {
    if !enabled() || cmd.is_null() {
        return;
    }
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_TRANSFORM_FEEDBACK_WRITE_BIT_EXT,
        dstAccessMask: VK_ACCESS_INDIRECT_COMMAND_READ_BIT
            | VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT
            | VK_ACCESS_SHADER_READ_BIT
            | VK_ACCESS_TRANSFER_READ_BIT,
    };
    vkCmdPipelineBarrier(
        cmd,
        VK_PIPELINE_STAGE_TRANSFORM_FEEDBACK_BIT_EXT,
        VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT
            | VK_PIPELINE_STAGE_VERTEX_INPUT_BIT
            | VK_PIPELINE_STAGE_VERTEX_SHADER_BIT
            | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
            | VK_PIPELINE_STAGE_TRANSFER_BIT,
        0,
        1,
        &mb,
        0,
        null(),
        0,
        null(),
    );
}
