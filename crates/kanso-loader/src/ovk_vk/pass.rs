#![allow(dead_code, non_snake_case)]

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::Ordering;

use kanso_vk::config::compute_window_dims;
use kanso_vk::pass::{mask_physical_device_features, FEATURE_COUNT};

use crate::elf_link::Linker;
use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, nwindowGetDefault, nwindowSetFrameRates,
    nwindowSetModeDimensions, setenv, svcSleepThread,
};
use crate::ovk_nvn::OVK_VK;
use crate::ovk_vk::pass_cmds::pass_cmd_entries;
use crate::ovk_vk::pass_present::{
    on_device_created_locked, on_device_destroy_locked, pass_acquire_next_image,
    pass_create_compute_pipelines, pass_create_graphics_pipelines, pass_create_swapchain,
    pass_destroy_swapchain, pass_get_swapchain_images, pass_queue_present,
};
use crate::ovk_vk::tensor::create_device_with_coop_locked;
use crate::prof::{SpinLock, PROF_IN_VK, PROF_VK_WF_TICKS};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::shims::fs::cstr_bytes;
use crate::splash::close as splash_close;
use crate::vk_ffi::{
    vkCreateInstance, vkCreateViSurfaceNN, vkDestroyDevice, vkDestroyInstance,
    vkEnumerateDeviceExtensionProperties, vkEnumerateInstanceExtensionProperties,
    vkEnumeratePhysicalDevices, vkGetDeviceProcAddr, vkGetInstanceProcAddr,
    vkGetPhysicalDeviceFeatures, vkWaitForFences, vk_make_api_version, PFN_vkVoidFunction,
    VkAllocationCallbacks, VkApplicationInfo, VkBool32, VkDevice, VkDeviceCreateInfo,
    VkExtensionProperties, VkFence, VkInstance, VkInstanceCreateInfo, VkPhysicalDevice,
    VkPhysicalDeviceFeatures, VkResult, VkSurfaceKHR, VkViSurfaceCreateInfoNN,
    VK_ERROR_INITIALIZATION_FAILED, VK_SUCCESS, VK_TIMEOUT,
};

static PASS_TABLE: SpinLock<Option<BTreeMap<&'static str, usize>>> =
    SpinLock::new_ranked(None, "PASS_TABLE", 35);
static PASS_INST: SpinLock<usize> = SpinLock::new_ranked(0, "PASS_INST", 35);
static PASS_PHYS: SpinLock<usize> = SpinLock::new_ranked(0, "PASS_PHYS", 35);
static PASS_DEV: SpinLock<usize> = SpinLock::new_ranked(0, "PASS_DEV", 35);

unsafe extern "C" fn pass_vkCreateInstance(
    ci: *const VkInstanceCreateInfo,
    _alloc: *const VkAllocationCallbacks,
    out: *mut VkInstance,
) -> VkResult {
    if ci.is_null() || out.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci_ref = &*ci;
    let g = kanso_shims_tls_enter();
    splash_close();
    setenv(c"MESA_LOG".as_ptr(), c"file".as_ptr(), 1);
    let mesa_log = crate::shims::run_logs::path(crate::shims::run_logs::MESA_LOG);
    setenv(c"MESA_LOG_FILE".as_ptr(), mesa_log.as_ptr(), 1);
    setenv(c"MESA_LOG_LEVEL".as_ptr(), c"info".as_ptr(), 1);

    let mut ecnt = 0u32;
    vkEnumerateInstanceExtensionProperties(null(), &mut ecnt, null_mut());
    let mut exts = vec![VkExtensionProperties::default(); ecnt as usize];
    if ecnt > 0
        && vkEnumerateInstanceExtensionProperties(null(), &mut ecnt, exts.as_mut_ptr())
            != VK_SUCCESS
    {
        ecnt = 0;
    }

    let mut kept: Vec<*const c_char> = Vec::new();
    for i in 0..(ci_ref.enabledExtensionCount as usize).min(32) {
        let nm = *ci_ref.ppEnabledExtensionNames.add(i);
        if nm.is_null() {
            continue;
        }
        let nb = cstr_bytes(nm, 256);
        let ok = exts[..ecnt as usize].iter().any(|e| {
            cstr_bytes(
                e.extensionName.as_ptr() as *const c_char,
                e.extensionName.len(),
            ) == nb
        });
        if ok {
            kept.push(nm);
        }
    }

    let mut lapp = if !ci_ref.pApplicationInfo.is_null() {
        *ci_ref.pApplicationInfo
    } else {
        VkApplicationInfo {
            sType: crate::vk_ffi::VK_STRUCTURE_TYPE_APPLICATION_INFO,
            pNext: null(),
            pApplicationName: null(),
            applicationVersion: 0,
            pEngineName: null(),
            engineVersion: 0,
            apiVersion: vk_make_api_version(0, 1, 2, 0),
        }
    };
    if lapp.apiVersion < vk_make_api_version(0, 1, 2, 0) {
        lapp.apiVersion = vk_make_api_version(0, 1, 2, 0);
    }
    let lci = VkInstanceCreateInfo {
        sType: ci_ref.sType,
        pNext: ci_ref.pNext,
        flags: ci_ref.flags,
        pApplicationInfo: &lapp,
        enabledLayerCount: 0,
        ppEnabledLayerNames: null(),
        enabledExtensionCount: kept.len() as u32,
        ppEnabledExtensionNames: if kept.is_empty() {
            null()
        } else {
            kept.as_ptr()
        },
    };
    let rc = vkCreateInstance(&lci, null(), out);
    if rc == VK_SUCCESS {
        *PASS_INST.lock() = *out as usize;
        let mut pc = 1u32;
        let mut pdev = null_mut();
        let _ = vkEnumeratePhysicalDevices(*out, &mut pc, &mut pdev);
        *PASS_PHYS.lock() = pdev as usize;
    }
    kanso_shims_tls_exit(g);
    log_rust(format_args!(
        "[vk-pass] vkCreateInstance -> rc={} req_exts={} kept={}",
        rc,
        ci_ref.enabledExtensionCount,
        kept.len()
    ));
    rc
}

unsafe extern "C" fn pass_vkDestroyInstance(
    inst: VkInstance,
    _alloc: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyInstance(inst, null());
    if inst as usize == *PASS_INST.lock() {
        *PASS_INST.lock() = 0;
        *PASS_PHYS.lock() = 0;
    }
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateViSurfaceNN(
    inst: VkInstance,
    ci: *const VkViSurfaceCreateInfoNN,
    _alloc: *const VkAllocationCallbacks,
    out: *mut VkSurfaceKHR,
) -> VkResult {
    if ci.is_null() || out.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let (dims, target_fps) = {
        let vk = OVK_VK.lock();
        (compute_window_dims(&vk.cfg), vk.cfg.pack.target_fps)
    };
    let req_120 = if target_fps >= 120 { 120 } else { 60 };
    let g = kanso_shims_tls_enter();
    splash_close();
    let win = if !(*ci).window.is_null() {
        (*ci).window as *mut crate::ffi_switch::NWindow
    } else {
        nwindowGetDefault()
    };
    let _ = nwindowSetModeDimensions(
        win,
        dims.handheld_w,
        dims.handheld_h,
        dims.docked_w,
        dims.docked_h,
    );
    let fr_rc = nwindowSetFrameRates(win, req_120, 60, true);
    let mut lci = *ci;
    lci.window = win as *mut c_void;
    let rc = vkCreateViSurfaceNN(inst, &lci, null(), out);
    kanso_shims_tls_exit(g);
    log_rust(format_args!(
        "[vk-pass] vkCreateViSurfaceNN win={:p} req={}Hz fr=0x{:x} rc={}",
        win, req_120, fr_rc, rc
    ));
    rc
}

unsafe extern "C" fn pass_vkCreateDevice(
    phys: VkPhysicalDevice,
    ci: *const VkDeviceCreateInfo,
    _alloc: *const VkAllocationCallbacks,
    out: *mut VkDevice,
) -> VkResult {
    if ci.is_null() || out.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if *PASS_PHYS.lock() == 0 {
        *PASS_PHYS.lock() = phys as usize;
    }
    let ci_ref = &*ci;
    let g = kanso_shims_tls_enter();
    splash_close();

    let mut ecnt = 0u32;
    vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, null_mut());
    let mut exts = vec![VkExtensionProperties::default(); ecnt as usize];
    if ecnt > 0
        && vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, exts.as_mut_ptr())
            != VK_SUCCESS
    {
        ecnt = 0;
    }

    let mut kept: Vec<*const c_char> = Vec::new();
    for i in 0..(ci_ref.enabledExtensionCount as usize).min(64) {
        let nm = *ci_ref.ppEnabledExtensionNames.add(i);
        if nm.is_null() {
            continue;
        }
        let nb = cstr_bytes(nm, 256);
        let ok = exts[..ecnt as usize].iter().any(|e| {
            cstr_bytes(
                e.extensionName.as_ptr() as *const c_char,
                e.extensionName.len(),
            ) == nb
        });
        if ok {
            kept.push(nm);
        }
    }

    let mut sup_f = VkPhysicalDeviceFeatures::default();
    let mut masked_f = VkPhysicalDeviceFeatures::default();
    let mut lci = *ci_ref;
    lci.enabledLayerCount = 0;
    lci.ppEnabledLayerNames = null();
    if !ci_ref.pEnabledFeatures.is_null() {
        vkGetPhysicalDeviceFeatures(phys, &mut sup_f);
        let req_arr = *(ci_ref.pEnabledFeatures as *const [u32; FEATURE_COUNT]);
        let sup_arr = *(&sup_f as *const VkPhysicalDeviceFeatures as *const [u32; FEATURE_COUNT]);
        let res = mask_physical_device_features(&req_arr, &sup_arr);
        *(&mut masked_f as *mut VkPhysicalDeviceFeatures as *mut [u32; FEATURE_COUNT]) = res.masked;
        lci.pEnabledFeatures = &masked_f;
    }

    let mut fp16_ok = false;
    let mut coop_ok = false;
    let rc = create_device_with_coop_locked(
        phys,
        &lci,
        &kept,
        true,
        true,
        out,
        &mut fp16_ok,
        &mut coop_ok,
    );
    if rc == VK_SUCCESS {
        *PASS_DEV.lock() = *out as usize;
        let qf = if ci_ref.queueCreateInfoCount > 0 && !ci_ref.pQueueCreateInfos.is_null() {
            (*ci_ref.pQueueCreateInfos).queueFamilyIndex
        } else {
            0
        };
        on_device_created_locked(phys, *out, qf, fp16_ok, coop_ok);
    }
    kanso_shims_tls_exit(g);
    log_rust(format_args!(
        "[vk-pass] vkCreateDevice -> rc={} req_exts={} fp16={} coop={}",
        rc, ci_ref.enabledExtensionCount, fp16_ok as u8, coop_ok as u8
    ));
    rc
}

unsafe extern "C" fn pass_vkDestroyDevice(dev: VkDevice, _alloc: *const VkAllocationCallbacks) {
    let g = kanso_shims_tls_enter();
    on_device_destroy_locked(dev);
    vkDestroyDevice(dev, null());
    if dev as usize == *PASS_DEV.lock() {
        *PASS_DEV.lock() = 0;
    }
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkWaitForFences(
    dev: VkDevice,
    cnt: u32,
    fences: *const VkFence,
    wait_all: VkBool32,
    timeout: u64,
) -> VkResult {
    let freq = arm_get_system_tick_freq();
    let start = arm_get_system_tick();
    PROF_IN_VK.store(4, Ordering::Relaxed);
    for tries in 0u32.. {
        let g = kanso_shims_tls_enter();
        let rc = vkWaitForFences(dev, cnt, fences, wait_all, 0);
        kanso_shims_tls_exit(g);
        if rc != VK_TIMEOUT {
            PROF_IN_VK.store(0, Ordering::Relaxed);
            PROF_VK_WF_TICKS.fetch_add(
                arm_get_system_tick().saturating_sub(start),
                Ordering::Relaxed,
            );
            return rc;
        }
        if timeout == 0 {
            PROF_IN_VK.store(0, Ordering::Relaxed);
            PROF_VK_WF_TICKS.fetch_add(
                arm_get_system_tick().saturating_sub(start),
                Ordering::Relaxed,
            );
            return VK_TIMEOUT;
        }
        if timeout != u64::MAX && freq > 0 {
            let el_ns = (arm_get_system_tick()
                .saturating_sub(start)
                .saturating_mul(1_000_000_000))
                / freq;
            if el_ns >= timeout {
                PROF_IN_VK.store(0, Ordering::Relaxed);
                PROF_VK_WF_TICKS.fetch_add(
                    arm_get_system_tick().saturating_sub(start),
                    Ordering::Relaxed,
                );
                return VK_TIMEOUT;
            }
        }
        svcSleepThread(if tries < 16 { 0 } else { 50_000 });
    }
    VK_TIMEOUT
}

fn ensure_pass_table() {
    if PASS_TABLE.lock().is_some() {
        return;
    }
    let tls_guard = unsafe { kanso_shims_tls_enter() };
    let mut g = PASS_TABLE.lock();
    if g.is_some() {
        drop(g);
        unsafe { kanso_shims_tls_exit(tls_guard) };
        return;
    }
    let mut map = BTreeMap::new();
    let top: [(&'static str, usize); 16] = [
        (
            "vkCreateInstance",
            pass_vkCreateInstance as *const () as usize,
        ),
        (
            "vkDestroyInstance",
            pass_vkDestroyInstance as *const () as usize,
        ),
        (
            "vkCreateViSurfaceNN",
            pass_vkCreateViSurfaceNN as *const () as usize,
        ),
        ("vkCreateDevice", pass_vkCreateDevice as *const () as usize),
        (
            "vkDestroyDevice",
            pass_vkDestroyDevice as *const () as usize,
        ),
        (
            "vkCreateSwapchainKHR",
            pass_create_swapchain as *const () as usize,
        ),
        (
            "vkDestroySwapchainKHR",
            pass_destroy_swapchain as *const () as usize,
        ),
        (
            "vkGetSwapchainImagesKHR",
            pass_get_swapchain_images as *const () as usize,
        ),
        (
            "vkAcquireNextImageKHR",
            pass_acquire_next_image as *const () as usize,
        ),
        (
            "vkWaitForFences",
            pass_vkWaitForFences as *const () as usize,
        ),
        (
            "vkQueuePresentKHR",
            pass_queue_present as *const () as usize,
        ),
        (
            "vkCreateGraphicsPipelines",
            pass_create_graphics_pipelines as *const () as usize,
        ),
        (
            "vkCreateComputePipelines",
            pass_create_compute_pipelines as *const () as usize,
        ),
        (
            "vkGetInstanceProcAddr",
            pass_vkGetInstanceProcAddr as *const () as usize,
        ),
        (
            "vk_icdGetInstanceProcAddr",
            pass_vkGetInstanceProcAddr as *const () as usize,
        ),
        (
            "vkGetDeviceProcAddr",
            pass_vkGetDeviceProcAddr as *const () as usize,
        ),
    ];
    for (k, v) in top {
        map.insert(k, v);
    }
    for (k, v) in pass_cmd_entries() {
        map.insert(k, v);
    }
    *g = Some(map);
    drop(g);
    unsafe { kanso_shims_tls_exit(tls_guard) };
}

unsafe fn lookup_pass_fn(name: *const c_char) -> PFN_vkVoidFunction {
    if name.is_null() {
        return None;
    }
    let nb = cstr_bytes(name, 128);
    if !nb.starts_with(b"vk") {
        return None;
    }
    let Ok(ns) = core::str::from_utf8(nb) else {
        return None;
    };
    ensure_pass_table();
    let g = PASS_TABLE.lock();
    let map = g.as_ref()?;
    if let Some(&addr) = map.get(ns) {
        return Some(core::mem::transmute::<usize, unsafe extern "C" fn()>(addr));
    }
    if let Some(base) = ns.strip_suffix("KHR") {
        if let Some(&addr) = map.get(base) {
            return Some(core::mem::transmute::<usize, unsafe extern "C" fn()>(addr));
        }
    }
    None
}

unsafe extern "C" fn pass_vkGetInstanceProcAddr(
    inst: VkInstance,
    name: *const c_char,
) -> PFN_vkVoidFunction {
    if let Some(f) = lookup_pass_fn(name) {
        return Some(f);
    }
    if name.is_null() || !cstr_bytes(name, 128).starts_with(b"vk") {
        return None;
    }
    let g = kanso_shims_tls_enter();
    let f = vkGetInstanceProcAddr(inst, name);
    kanso_shims_tls_exit(g);
    f
}

unsafe extern "C" fn pass_vkGetDeviceProcAddr(
    dev: VkDevice,
    name: *const c_char,
) -> PFN_vkVoidFunction {
    if let Some(f) = lookup_pass_fn(name) {
        return Some(f);
    }
    if dev.is_null() || name.is_null() || !cstr_bytes(name, 128).starts_with(b"vk") {
        return None;
    }
    let g = kanso_shims_tls_enter();
    let f = vkGetDeviceProcAddr(dev, name);
    kanso_shims_tls_exit(g);
    f
}

pub fn register_shims(linker: &mut Linker) {
    ensure_pass_table();
    let mut entries = alloc::vec::Vec::new();
    {
        let g = PASS_TABLE.lock();
        if let Some(ref map) = *g {
            for (&name, &addr) in map.iter() {
                entries.push((name, addr));
            }
        }
    }
    for (name, addr) in entries {
        linker.register_shim(name, addr);
    }
}
