//! Hardware Transform Feedback (`VK_EXT_transform_feedback`) dispatch and barrier helpers.

use core::ptr::null;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::shims::core::log_rust_locked;
use crate::vk_ffi::{
    vkCmdPipelineBarrier, vkGetDeviceProcAddr, PFN_vkCmdBeginTransformFeedbackEXT,
    PFN_vkCmdBindTransformFeedbackBuffersEXT, PFN_vkCmdDrawIndirectByteCountEXT, PFN_vkCmdEndTransformFeedbackEXT,
    VkBuffer, VkCommandBuffer, VkDevice, VkDeviceSize, VkMemoryBarrier, VK_ACCESS_INDIRECT_COMMAND_READ_BIT,
    VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFORM_FEEDBACK_COUNTER_READ_BIT_EXT,
    VK_ACCESS_TRANSFORM_FEEDBACK_COUNTER_WRITE_BIT_EXT, VK_ACCESS_TRANSFORM_FEEDBACK_WRITE_BIT_EXT,
    VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT,
    VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFORM_FEEDBACK_BIT_EXT, VK_PIPELINE_STAGE_VERTEX_INPUT_BIT,
    VK_PIPELINE_STAGE_VERTEX_SHADER_BIT, VK_STRUCTURE_TYPE_MEMORY_BARRIER,
};

static XFB_ENABLED: AtomicBool = AtomicBool::new(false);
static PFN_BIND_TF_BUFFERS: AtomicUsize = AtomicUsize::new(0);
static PFN_BEGIN_TF: AtomicUsize = AtomicUsize::new(0);
static PFN_END_TF: AtomicUsize = AtomicUsize::new(0);
static PFN_DRAW_INDIRECT_BYTE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Loads `VK_EXT_transform_feedback` entry points for `dev` and records availability.
///
/// # Safety
/// `dev` must be a valid device or null.
pub(crate) unsafe fn init(dev: VkDevice, feature_enabled: bool) {
    XFB_ENABLED.store(false, Ordering::Release);
    PFN_BIND_TF_BUFFERS.store(0, Ordering::Release);
    PFN_BEGIN_TF.store(0, Ordering::Release);
    PFN_END_TF.store(0, Ordering::Release);
    PFN_DRAW_INDIRECT_BYTE_COUNT.store(0, Ordering::Release);

    if feature_enabled && !dev.is_null() {
        let bind_p = vkGetDeviceProcAddr(dev, c"vkCmdBindTransformFeedbackBuffersEXT".as_ptr());
        let begin_p = vkGetDeviceProcAddr(dev, c"vkCmdBeginTransformFeedbackEXT".as_ptr());
        let end_p = vkGetDeviceProcAddr(dev, c"vkCmdEndTransformFeedbackEXT".as_ptr());
        if let (Some(bind_f), Some(begin_f), Some(end_f)) = (bind_p, begin_p, end_p) {
            PFN_BIND_TF_BUFFERS.store(bind_f as usize, Ordering::Release);
            PFN_BEGIN_TF.store(begin_f as usize, Ordering::Release);
            PFN_END_TF.store(end_f as usize, Ordering::Release);
            if let Some(draw_f) = vkGetDeviceProcAddr(dev, c"vkCmdDrawIndirectByteCountEXT".as_ptr()) {
                PFN_DRAW_INDIRECT_BYTE_COUNT.store(draw_f as usize, Ordering::Release);
            }
            XFB_ENABLED.store(true, Ordering::Release);
            log_rust_locked(format_args!(
                "[ouncevk] transform feedback (VK_EXT_transform_feedback): on (byte_count={})",
                draw_indirect_byte_count_enabled()
            ));
            return;
        }
    }
    log_rust_locked(format_args!("[ouncevk] transform feedback (VK_EXT_transform_feedback): off"));
}

#[inline]
pub(crate) fn enabled() -> bool {
    XFB_ENABLED.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn draw_indirect_byte_count_enabled() -> bool {
    PFN_DRAW_INDIRECT_BYTE_COUNT.load(Ordering::Acquire) != 0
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

/// Calls `vkCmdEndTransformFeedbackEXT`, optionally writing the byte count of stream 0 into `counter`.
///
/// # Safety
/// `cmd` must have an active Transform Feedback pass in recording state, and if `counter` is `Some`,
/// the buffer must remain valid with `VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_COUNTER_BUFFER_BIT_EXT`.
pub(crate) unsafe fn cmd_end_tf(cmd: VkCommandBuffer, counter: Option<(VkBuffer, VkDeviceSize)>) {
    let addr = PFN_END_TF.load(Ordering::Acquire);
    if addr == 0 || cmd.is_null() {
        return;
    }
    let f: PFN_vkCmdEndTransformFeedbackEXT = core::mem::transmute(addr);
    if let Some((buf, off)) = counter.filter(|&(b, _)| b != 0) {
        f(cmd, 0, 1, &buf, &off);
    } else {
        f(cmd, 0, 0, null(), null());
    }
}

/// Calls `vkCmdDrawIndirectByteCountEXT` for `nvnCommandBufferDrawTransformFeedback`.
///
/// # Safety
/// `cmd` must be inside an active render pass in recording state with a valid counter buffer.
pub(crate) unsafe fn cmd_draw_indirect_byte_count(
    cmd: VkCommandBuffer,
    instance_count: u32,
    first_instance: u32,
    counter_buf: VkBuffer,
    counter_off: VkDeviceSize,
    counter_bias: u32,
    vertex_stride: u32,
) {
    let addr = PFN_DRAW_INDIRECT_BYTE_COUNT.load(Ordering::Acquire);
    if addr == 0 || cmd.is_null() || counter_buf == 0 || vertex_stride == 0 {
        return;
    }
    let f: PFN_vkCmdDrawIndirectByteCountEXT = core::mem::transmute(addr);
    f(cmd, instance_count, first_instance, counter_buf, counter_off, counter_bias, vertex_stride);
}

/// Emits a pipeline barrier making Transform Feedback writes (buffers and counters) visible to subsequent draws/compute/transfers.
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
        srcAccessMask: VK_ACCESS_TRANSFORM_FEEDBACK_WRITE_BIT_EXT | VK_ACCESS_TRANSFORM_FEEDBACK_COUNTER_WRITE_BIT_EXT,
        dstAccessMask: VK_ACCESS_INDIRECT_COMMAND_READ_BIT
            | VK_ACCESS_TRANSFORM_FEEDBACK_COUNTER_READ_BIT_EXT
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
