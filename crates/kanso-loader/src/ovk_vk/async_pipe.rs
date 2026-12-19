//! Asynchronous graphics pipeline compiler pool.
//!
//! Moves cold Vulkan `vkCreateGraphicsPipelines` shader/pipeline compilations off the render thread
//! onto background Cortex-A78C worker threads (each with a 1 MiB stack), while using
//! `VK_EXT_pipeline_creation_cache_control` (`FAIL_ON_PIPELINE_COMPILE_REQUIRED`) when available so
//! cache hits stay instant on the draw thread.
//!
//! Lock order & TLS rules:
//! - `ASYNC_PIPE_Q` has rank 32 (below `SHIM_LOCK`=20, `OVK_VK`=25) and is NEVER held across Vulkan calls.
//! - Worker threads NEVER call `kanso_shims_tls_enter()` / `SHIM_LOCK`, avoiding contention or shutdown deadlock.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use kanso_vk::cmd_ir::{OVK_MAX_COLOR_TARGETS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq, svcSleepThread};
use crate::ovk_types::OvkPipeKey;
use crate::prof::SpinLock;
use crate::svc::kanso_call_on_big_stack;
use crate::vk_ffi::{
    vkCreateGraphicsPipelines, vkDestroyPipeline, vkDestroyPipelineLayout, VkDevice, VkDynamicState,
    VkGraphicsPipelineCreateInfo, VkPipeline, VkPipelineCache, VkPipelineColorBlendAttachmentState,
    VkPipelineColorBlendStateCreateInfo, VkPipelineDepthStencilStateCreateInfo, VkPipelineDynamicStateCreateInfo,
    VkPipelineInputAssemblyStateCreateInfo, VkPipelineLayout, VkPipelineMultisampleStateCreateInfo,
    VkPipelineRasterizationStateCreateInfo, VkPipelineShaderStageCreateInfo, VkPipelineVertexInputStateCreateInfo,
    VkPipelineViewportDepthClipControlCreateInfoEXT, VkPipelineViewportStateCreateInfo, VkRenderPass, VkResult,
    VkShaderModule, VkVertexInputAttributeDescription, VkVertexInputBindingDescription, VK_FALSE, VK_NULL_HANDLE,
    VK_POLYGON_MODE_FILL, VK_SAMPLE_COUNT_1_BIT, VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_DEPTH_CLIP_CONTROL_CREATE_INFO_EXT,
    VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, VK_SUCCESS, VK_TRUE,
};

const MAX_PENDING_JOBS: usize = 512;
const MAX_FAILED_KEYS: usize = 256;
const WORKER_COUNT: usize = 2;
const WORKER_STACK_SIZE: usize = 0x10_0000;

/// Owned descriptor of a graphics pipeline build job safe to send across threads.
#[derive(Clone)]
pub(crate) struct AsyncGfxPipeJob {
    pub key: OvkPipeKey,
    pub key_hash: u64,
    pub dev: VkDevice,
    pub pipe_cache: VkPipelineCache,
    pub layout: VkPipelineLayout,
    pub rp: VkRenderPass,
    pub stage_cnt: u32,
    pub stage_flags: [u32; 3],
    pub stage_modules: [VkShaderModule; 3],
    pub vk_attrs: [VkVertexInputAttributeDescription; OVK_MAX_VTX_ATTRIBS],
    pub attr_cnt: u32,
    pub vk_binds: [VkVertexInputBindingDescription; OVK_MAX_VTX_STREAMS],
    pub bind_cnt: u32,
    pub topo: u32,
    pub prim_restart_effective: bool,
    pub neg_one_to_one: bool,
    pub depth_clamp: bool,
    pub eff_raster_discard: bool,
    pub cull_mode: u32,
    pub front_face: u32,
    pub depth_bias_enable: bool,
    pub depth_bias_units: f32,
    pub depth_bias_clamp: f32,
    pub depth_bias_factor: f32,
    pub ds: VkPipelineDepthStencilStateCreateInfo,
    pub cba: [VkPipelineColorBlendAttachmentState; OVK_MAX_COLOR_TARGETS],
    pub n_cols: u32,
    pub dyn_states: [VkDynamicState; 16],
    pub dyn_count: u32,
}

unsafe impl Send for AsyncGfxPipeJob {}

struct AsyncPipeQueue {
    pending: VecDeque<AsyncGfxPipeJob>,
    in_flight: Vec<(u64, OvkPipeKey)>,
    failed: Vec<(u64, OvkPipeKey)>,
}

impl AsyncPipeQueue {
    const fn new() -> Self {
        Self { pending: VecDeque::new(), in_flight: Vec::new(), failed: Vec::new() }
    }
}

static ASYNC_PIPE_Q: SpinLock<AsyncPipeQueue> = SpinLock::new_ranked(AsyncPipeQueue::new(), "ASYNC_PIPE_Q", 32);
static WORKERS_STARTED: AtomicBool = AtomicBool::new(false);
static STOP_FLAG: AtomicBool = AtomicBool::new(false);
static ACTIVE_WORKERS: AtomicU32 = AtomicU32::new(0);
static IN_FLIGHT_COUNT: AtomicU32 = AtomicU32::new(0);
static FAILED_COUNT: AtomicU32 = AtomicU32::new(0);
static COMPILED_TOTAL: AtomicU32 = AtomicU32::new(0);
static CACHE_HITS_TOTAL: AtomicU32 = AtomicU32::new(0);
static SKIPPED_DRAWS_TOTAL: AtomicU32 = AtomicU32::new(0);
static FAILED_TOTAL: AtomicU32 = AtomicU32::new(0);
static COMPILE_US_TOTAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AsyncPipeStats {
    pub compiled: u32,
    pub cache_hits: u32,
    pub pending: u32,
    pub skipped: u32,
    pub failed: u32,
    pub compile_us: u64,
}

pub(crate) fn is_active() -> bool {
    WORKERS_STARTED.load(Ordering::Acquire) && !STOP_FLAG.load(Ordering::Acquire)
}

pub(crate) fn note_cache_hit() {
    CACHE_HITS_TOTAL.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_skipped_draw() {
    SKIPPED_DRAWS_TOTAL.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn stats() -> AsyncPipeStats {
    AsyncPipeStats {
        compiled: COMPILED_TOTAL.load(Ordering::Relaxed),
        cache_hits: CACHE_HITS_TOTAL.load(Ordering::Relaxed),
        pending: IN_FLIGHT_COUNT.load(Ordering::Relaxed),
        skipped: SKIPPED_DRAWS_TOTAL.load(Ordering::Relaxed),
        failed: FAILED_TOTAL.load(Ordering::Relaxed),
        compile_us: COMPILE_US_TOTAL.load(Ordering::Relaxed),
    }
}

/// Fast-path membership check avoiding lock contention when no keys are queued/failed.
pub(crate) fn is_in_flight_or_failed(key_hash: u64, key: &OvkPipeKey) -> bool {
    if IN_FLIGHT_COUNT.load(Ordering::Acquire) == 0 && FAILED_COUNT.load(Ordering::Acquire) == 0 {
        return false;
    }
    let q = ASYNC_PIPE_Q.lock();
    q.in_flight.iter().any(|(h, k)| *h == key_hash && k == key)
        || q.failed.iter().any(|(h, k)| *h == key_hash && k == key)
}

/// Constructs `VkGraphicsPipelineCreateInfo` from owned `AsyncGfxPipeJob` fields and calls
/// `vkCreateGraphicsPipelines(job.dev, job.pipe_cache, 1, &gpci, null(), &mut pipe)`.
///
/// # Safety
/// `job.dev`, `job.layout`, `job.rp`, and `job.stage_modules` must be live Vulkan handles.
pub(crate) unsafe fn build_and_create_pipeline(job: &AsyncGfxPipeJob, flags: u32) -> (VkResult, VkPipeline) {
    let mut stages = [VkPipelineShaderStageCreateInfo::default(); 3];
    let stage_cnt = (job.stage_cnt as usize).min(3);
    for i in 0..stage_cnt {
        stages[i] = VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            stage: job.stage_flags[i],
            module: job.stage_modules[i],
            pName: c"main".as_ptr(),
            pSpecializationInfo: null(),
        };
    }

    let vi = VkPipelineVertexInputStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        vertexBindingDescriptionCount: job.bind_cnt,
        pVertexBindingDescriptions: if job.bind_cnt > 0 { job.vk_binds.as_ptr() } else { null() },
        vertexAttributeDescriptionCount: job.attr_cnt,
        pVertexAttributeDescriptions: if job.attr_cnt > 0 { job.vk_attrs.as_ptr() } else { null() },
    };
    let ia = VkPipelineInputAssemblyStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        topology: job.topo,
        primitiveRestartEnable: if job.prim_restart_effective { VK_TRUE } else { VK_FALSE },
    };
    let dcc_ci = VkPipelineViewportDepthClipControlCreateInfoEXT {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_DEPTH_CLIP_CONTROL_CREATE_INFO_EXT,
        pNext: null(),
        negativeOneToOne: VK_TRUE,
    };
    let vps = VkPipelineViewportStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        pNext: if job.neg_one_to_one { &dcc_ci as *const _ as *const c_void } else { null() },
        flags: 0,
        viewportCount: 1,
        pViewports: null(),
        scissorCount: 1,
        pScissors: null(),
    };
    let rs = VkPipelineRasterizationStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        depthClampEnable: if job.depth_clamp { VK_TRUE } else { VK_FALSE },
        rasterizerDiscardEnable: if job.eff_raster_discard { VK_TRUE } else { VK_FALSE },
        polygonMode: VK_POLYGON_MODE_FILL,
        cullMode: job.cull_mode,
        frontFace: job.front_face,
        depthBiasEnable: if job.depth_bias_enable { VK_TRUE } else { VK_FALSE },
        depthBiasConstantFactor: if job.depth_bias_enable { job.depth_bias_units } else { 0.0 },
        depthBiasClamp: if job.depth_bias_enable { job.depth_bias_clamp } else { 0.0 },
        depthBiasSlopeFactor: if job.depth_bias_enable { job.depth_bias_factor } else { 0.0 },
        lineWidth: 1.0,
    };
    let ms = VkPipelineMultisampleStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        rasterizationSamples: VK_SAMPLE_COUNT_1_BIT,
        sampleShadingEnable: VK_FALSE,
        minSampleShading: 0.0,
        pSampleMask: null(),
        alphaToCoverageEnable: VK_FALSE,
        alphaToOneEnable: VK_FALSE,
    };
    let mut ds = job.ds;
    ds.pNext = null();
    let cb = VkPipelineColorBlendStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        logicOpEnable: VK_FALSE,
        logicOp: 0,
        attachmentCount: job.n_cols,
        pAttachments: if job.n_cols > 0 { job.cba.as_ptr() } else { null() },
        blendConstants: [0.0; 4],
    };
    let dyn_ci = VkPipelineDynamicStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        dynamicStateCount: job.dyn_count,
        pDynamicStates: if job.dyn_count > 0 { job.dyn_states.as_ptr() } else { null() },
    };
    let gpci = VkGraphicsPipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        pNext: null(),
        flags,
        stageCount: job.stage_cnt,
        pStages: stages.as_ptr(),
        pVertexInputState: &vi,
        pInputAssemblyState: &ia,
        pTessellationState: null(),
        pViewportState: &vps,
        pRasterizationState: &rs,
        pMultisampleState: &ms,
        pDepthStencilState: &ds,
        pColorBlendState: &cb,
        pDynamicState: &dyn_ci,
        layout: job.layout,
        renderPass: job.rp,
        subpass: 0,
        basePipelineHandle: VK_NULL_HANDLE,
        basePipelineIndex: -1,
    };
    let mut pipe = VK_NULL_HANDLE;
    let rc = vkCreateGraphicsPipelines(job.dev, job.pipe_cache, 1, &gpci, null(), &mut pipe);
    (rc, pipe)
}

#[repr(C)]
struct BigStackCreateCtx {
    job: *const AsyncGfxPipeJob,
    flags: u32,
    rc: VkResult,
    pipe: VkPipeline,
}

unsafe extern "C" fn big_stack_create_trampoline(arg: *mut c_void) {
    let c = &mut *(arg as *mut BigStackCreateCtx);
    let (rc, pipe) = build_and_create_pipeline(&*c.job, c.flags);
    c.rc = rc;
    c.pipe = pipe;
}

/// Calls `build_and_create_pipeline` on the 512 KiB helper stack when running on the render thread.
///
/// # Safety
/// Must be called with `SHIM_LOCK` held (per `kanso_call_on_big_stack`) and valid handles in `job`.
pub(crate) unsafe fn create_pipeline_on_big_stack(job: &AsyncGfxPipeJob, flags: u32) -> (VkResult, VkPipeline) {
    let mut ctx = BigStackCreateCtx { job, flags, rc: -13, pipe: VK_NULL_HANDLE };
    if crate::ovk_vk::async_queue::on_async_queue_thread() {
        big_stack_create_trampoline(&mut ctx as *mut _ as *mut c_void);
    } else {
        kanso_call_on_big_stack(big_stack_create_trampoline, &mut ctx as *mut _ as *mut c_void);
    }
    (ctx.rc, ctx.pipe)
}

unsafe fn destroy_layout_if_live(dev: VkDevice, layout: VkPipelineLayout) {
    if !dev.is_null() && layout != VK_NULL_HANDLE {
        vkDestroyPipelineLayout(dev, layout, null());
    }
}

/// Enqueues `job` for background compilation, deduplicating in-flight and failed keys.
/// Consumes `job.layout` (destroying it if the job is rejected).
///
/// # Safety
/// Caller may only pass valid `VkDevice` / `VkPipelineLayout` handles (or null in host tests).
pub(crate) unsafe fn enqueue(job: AsyncGfxPipeJob) -> bool {
    if STOP_FLAG.load(Ordering::Acquire) {
        destroy_layout_if_live(job.dev, job.layout);
        return false;
    }
    let dev = job.dev;
    let layout = job.layout;
    let accepted = {
        let mut q = ASYNC_PIPE_Q.lock();
        let dup = q.in_flight.iter().any(|(h, k)| *h == job.key_hash && *k == job.key)
            || q.failed.iter().any(|(h, k)| *h == job.key_hash && *k == job.key);
        if dup || q.pending.len() >= MAX_PENDING_JOBS || STOP_FLAG.load(Ordering::Acquire) {
            false
        } else {
            q.in_flight.push((job.key_hash, job.key.clone()));
            q.pending.push_back(job);
            IN_FLIGHT_COUNT.store(q.in_flight.len() as u32, Ordering::Release);
            true
        }
    };
    if !accepted {
        destroy_layout_if_live(dev, layout);
    }
    accepted
}

unsafe fn run_one_job(job: AsyncGfxPipeJob) {
    let t0 = arm_get_system_tick();
    let (rc, pipe) = build_and_create_pipeline(&job, 0);
    let freq = arm_get_system_tick_freq().max(1);
    let compile_us = arm_get_system_tick().saturating_sub(t0).saturating_mul(1_000_000) / freq;

    let mut failed_entry = None;
    if rc == VK_SUCCESS && pipe != VK_NULL_HANDLE && !STOP_FLAG.load(Ordering::Acquire) {
        crate::ovk_vk::pipe::insert_compiled_gfx_pipe(job.key.clone(), job.key_hash, job.layout, pipe);
        COMPILED_TOTAL.fetch_add(1, Ordering::Relaxed);
        COMPILE_US_TOTAL.fetch_add(compile_us, Ordering::Relaxed);
        crate::ovk_vk::init::note_pipeline_created_async();
    } else {
        if !job.dev.is_null() && pipe != VK_NULL_HANDLE {
            vkDestroyPipeline(job.dev, pipe, null());
        }
        destroy_layout_if_live(job.dev, job.layout);
        if !STOP_FLAG.load(Ordering::Acquire) {
            failed_entry = Some((job.key_hash, job.key.clone()));
            FAILED_TOTAL.fetch_add(1, Ordering::Relaxed);
        }
    }

    let mut q = ASYNC_PIPE_Q.lock();
    if let Some(pos) = q.in_flight.iter().position(|(h, k)| *h == job.key_hash && *k == job.key) {
        q.in_flight.swap_remove(pos);
    }
    if let Some(fail) = failed_entry {
        if q.failed.len() < MAX_FAILED_KEYS && !q.failed.iter().any(|(h, k)| *h == fail.0 && *k == fail.1) {
            q.failed.push(fail);
            FAILED_COUNT.store(q.failed.len() as u32, Ordering::Release);
        }
    }
    IN_FLIGHT_COUNT.store(q.in_flight.len() as u32, Ordering::Release);
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" fn async_pipe_worker_entry(_arg: *mut c_void) {
    while !STOP_FLAG.load(Ordering::Acquire) {
        let next = {
            let mut q = ASYNC_PIPE_Q.lock();
            q.pending.pop_front()
        };
        let Some(job) = next else {
            svcSleepThread(1_000_000);
            continue;
        };
        ACTIVE_WORKERS.fetch_add(1, Ordering::AcqRel);
        if STOP_FLAG.load(Ordering::Acquire) {
            destroy_layout_if_live(job.dev, job.layout);
            let mut q = ASYNC_PIPE_Q.lock();
            if let Some(pos) = q.in_flight.iter().position(|(h, k)| *h == job.key_hash && *k == job.key) {
                q.in_flight.swap_remove(pos);
            }
            IN_FLIGHT_COUNT.store(q.in_flight.len() as u32, Ordering::Release);
        } else {
            run_one_job(job);
        }
        ACTIVE_WORKERS.fetch_sub(1, Ordering::Release);
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) unsafe fn start_workers_locked() {
    use core::alloc::Layout;

    use crate::ffi_switch::{stat, threadCreate, threadStart, CStat, Thread};
    use crate::shims::core::log_rust_locked;

    let mut st = CStat::default();
    if stat(c"sdmc:/kanso/no_async_pipes".as_ptr(), &mut st) == 0 {
        log_rust_locked(format_args!("[ouncevk] async pipe workers disabled by sdmc:/kanso/no_async_pipes"));
        return;
    }
    if WORKERS_STARTED.load(Ordering::Acquire) {
        return;
    }
    STOP_FLAG.store(false, Ordering::Release);

    static mut WORKER_THREADS: [core::mem::MaybeUninit<Thread>; WORKER_COUNT] =
        [const { core::mem::MaybeUninit::zeroed() }; WORKER_COUNT];

    let mut started = 0usize;
    let Ok(layout) = Layout::from_size_align(WORKER_STACK_SIZE, 4096) else {
        return;
    };
    for idx in 0..WORKER_COUNT {
        let stk = alloc::alloc::alloc(layout);
        if stk.is_null() {
            break;
        }
        let thr = (&raw mut WORKER_THREADS[idx]).cast::<Thread>();
        let mut rc = 1;
        for prio in [0x32, 0x38, 0x2E] {
            rc = threadCreate(
                thr,
                async_pipe_worker_entry,
                core::ptr::null_mut(),
                stk.cast(),
                WORKER_STACK_SIZE,
                prio,
                -2,
            );
            if rc == 0 {
                rc = threadStart(thr);
                break;
            }
        }
        if rc == 0 {
            let _ = crate::bootwd::allow_all_cores(thr);
            started += 1;
        } else {
            alloc::alloc::dealloc(stk, layout);
            break;
        }
    }
    if started > 0 {
        WORKERS_STARTED.store(true, Ordering::Release);
        log_rust_locked(format_args!("[ouncevk] async pipe workers started (n={started}, stack=1MiB)"));
    }
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub(crate) unsafe fn start_workers_locked() {}

/// Signals all async workers to stop, drains pending jobs, and waits for active compiles to finish
/// before shader modules, render passes, or the device are destroyed.
///
/// # Safety
/// Must be called before destroying Vulkan pipeline caches or shader modules during shutdown.
pub(crate) unsafe fn stop_workers() {
    STOP_FLAG.store(true, Ordering::Release);
    let drained: Vec<(VkDevice, VkPipelineLayout)> = {
        let mut q = ASYNC_PIPE_Q.lock();
        let out = q.pending.drain(..).map(|j| (j.dev, j.layout)).collect();
        q.in_flight.clear();
        q.failed.clear();
        IN_FLIGHT_COUNT.store(0, Ordering::Release);
        FAILED_COUNT.store(0, Ordering::Release);
        out
    };
    for (dev, layout) in drained {
        destroy_layout_if_live(dev, layout);
    }
    for _ in 0..3000 {
        if ACTIVE_WORKERS.load(Ordering::Acquire) == 0 {
            break;
        }
        svcSleepThread(1_000_000);
    }
    WORKERS_STARTED.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_job(tag: u8) -> AsyncGfxPipeJob {
        let mut key = OvkPipeKey::default();
        key.vs_hash[0] = tag;
        AsyncGfxPipeJob {
            key,
            key_hash: u64::from(tag) + 1,
            dev: core::ptr::null_mut(),
            pipe_cache: VK_NULL_HANDLE,
            layout: VK_NULL_HANDLE,
            rp: VK_NULL_HANDLE,
            stage_cnt: 1,
            stage_flags: [0; 3],
            stage_modules: [VK_NULL_HANDLE; 3],
            vk_attrs: [VkVertexInputAttributeDescription::default(); OVK_MAX_VTX_ATTRIBS],
            attr_cnt: 0,
            vk_binds: [VkVertexInputBindingDescription::default(); OVK_MAX_VTX_STREAMS],
            bind_cnt: 0,
            topo: 3,
            prim_restart_effective: false,
            neg_one_to_one: false,
            depth_clamp: false,
            eff_raster_discard: false,
            cull_mode: 0,
            front_face: 0,
            depth_bias_enable: false,
            depth_bias_units: 0.0,
            depth_bias_clamp: 0.0,
            depth_bias_factor: 0.0,
            ds: VkPipelineDepthStencilStateCreateInfo {
                sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                depthTestEnable: 0,
                depthWriteEnable: 0,
                depthCompareOp: 0,
                depthBoundsTestEnable: 0,
                stencilTestEnable: 0,
                front: Default::default(),
                back: Default::default(),
                minDepthBounds: 0.0,
                maxDepthBounds: 1.0,
            },
            cba: [VkPipelineColorBlendAttachmentState::default(); OVK_MAX_COLOR_TARGETS],
            n_cols: 1,
            dyn_states: [0; 16],
            dyn_count: 0,
        }
    }

    #[test]
    fn enqueue_deduplicates_tracks_in_flight_and_stops_cleanly() {
        unsafe {
            stop_workers();
            STOP_FLAG.store(false, Ordering::Release);

            let j1 = test_job(11);
            let k1 = j1.key.clone();
            let h1 = j1.key_hash;
            assert!(!is_in_flight_or_failed(h1, &k1));
            assert!(enqueue(j1));
            assert!(is_in_flight_or_failed(h1, &k1));
            // Duplicate enqueue must be rejected cleanly.
            assert!(!enqueue(test_job(11)));
            assert_eq!(IN_FLIGHT_COUNT.load(Ordering::Acquire), 1);

            stop_workers();
            assert!(!is_in_flight_or_failed(h1, &k1));
            assert_eq!(IN_FLIGHT_COUNT.load(Ordering::Acquire), 0);
            STOP_FLAG.store(false, Ordering::Release);
        }
    }
}
