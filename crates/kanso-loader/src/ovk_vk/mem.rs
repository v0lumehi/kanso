#![allow(dead_code)]

use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use kanso_vk::mem::{MemReq, SlabAllocPlan, SlabAllocator, MAX_MEM_SLABS};

use crate::ovk_nvn::OVK_VK;
use crate::prof::SpinLock;
use crate::shims::core::log_rust_locked;
use crate::vk_ffi::{
    vkAllocateMemory, vkFreeMemory, VkDeviceMemory, VkMemoryAllocateInfo, VkMemoryRequirements,
    VkPhysicalDeviceMemoryProperties, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_NULL_HANDLE,
    VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_SUCCESS,
};

static SLAB_ALLOC: SpinLock<Option<SlabAllocator<VkDeviceMemory>>> =
    SpinLock::new_ranked(None, "SLAB_ALLOC", 35);

pub(crate) fn find_mem_type_from_props(
    mp: &VkPhysicalDeviceMemoryProperties,
    type_filter: u32,
    props: u32,
) -> i32 {
    for i in 0..mp.memoryTypeCount {
        if (type_filter & (1u32 << i)) != 0
            && (mp.memoryTypes[i as usize].propertyFlags & props) == props
        {
            return i as i32;
        }
    }
    -1
}

pub(crate) unsafe fn find_mem_type(type_filter: u32, props: u32) -> i32 {
    let mp = OVK_VK.lock().mem_props;
    find_mem_type_from_props(&mp, type_filter, props)
}

/// How many times memory for an image was refused.
static IMAGE_MEM_REFUSED: AtomicU32 = AtomicU32::new(0);

/// Whether refusal number `n` (from 0) gets a line in the log: the first 8, then each power of two.
pub(crate) const fn refusal_is_logged(n: u32) -> bool {
    n < 8 || n.is_power_of_two()
}

/// Writes why an image got no memory. The caller holds the shim lock and no table lock.
unsafe fn note_image_mem_refused(what: &str, rc: i32, req: &VkMemoryRequirements, asked: u64) {
    let n = IMAGE_MEM_REFUSED.fetch_add(1, Ordering::Relaxed);
    if !refusal_is_logged(n) {
        return;
    }
    let (slabs, bytes) = SLAB_ALLOC
        .lock()
        .as_ref()
        .map_or((0, 0), SlabAllocator::stats);
    log_rust_locked(format_args!(
        "[ouncevk] image memory refused (number {}): {what}, result {rc}; image size=0x{:x} align=0x{:x} types=0x{:x}, asked the driver for 0x{asked:x}; in use: {slabs} of {MAX_MEM_SLABS} blocks, {} MiB; host heap free {} of {} MiB",
        n + 1,
        req.size,
        req.alignment,
        req.memoryTypeBits,
        bytes >> 20,
        crate::ffi_switch::heapGetFreeSize() >> 20,
        crate::ffi_switch::heapGetTotalSize() >> 20
    ));
}

pub(crate) unsafe fn mem_alloc_image_locked(
    req: &VkMemoryRequirements,
    out_mem: *mut VkDeviceMemory,
    out_off: *mut u64,
    out_slab: *mut i32,
    out_size: *mut u64,
) -> bool {
    let dev = OVK_VK.lock().dev;
    if dev.is_null() || out_mem.is_null() || out_off.is_null() || out_slab.is_null() {
        return false;
    }
    let mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if mt < 0 {
        note_image_mem_refused("no device-local memory type fits", 0, req, 0);
        return false;
    }

    let plan = {
        let mut g = SLAB_ALLOC.lock();
        if g.is_none() {
            *g = Some(SlabAllocator::new());
        }
        g.as_mut().unwrap().plan_alloc(MemReq {
            size: req.size,
            alignment: req.alignment.max(512),
            mem_type: mt as u32,
        })
    };

    match plan {
        SlabAllocPlan::Suballocated {
            mem,
            off,
            slab_idx,
            size,
        } => {
            *out_mem = mem;
            *out_off = off;
            *out_slab = slab_idx as i32;
            if !out_size.is_null() {
                *out_size = size;
            }
            true
        }
        SlabAllocPlan::NeedNewSlab {
            slab_idx,
            mem_type,
            size,
            cap,
            dedicated,
        } => {
            let ai = VkMemoryAllocateInfo {
                sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                pNext: core::ptr::null(),
                allocationSize: cap,
                memoryTypeIndex: mem_type,
            };
            let mut mem = VK_NULL_HANDLE;
            let rc = vkAllocateMemory(dev, &ai, core::ptr::null(), &mut mem);
            if rc != VK_SUCCESS || mem == VK_NULL_HANDLE {
                note_image_mem_refused("vkAllocateMemory for a new block failed", rc, req, cap);
                return false;
            }
            let committed = {
                let mut g = SLAB_ALLOC.lock();
                g.as_mut()
                    .map(|a| a.commit_new_slab(slab_idx, mem_type, mem, size, cap, dedicated))
                    .unwrap_or(false)
            };
            if committed {
                *out_mem = mem;
                *out_off = 0;
                *out_slab = slab_idx as i32;
                if !out_size.is_null() {
                    *out_size = size;
                }
                true
            } else {
                vkFreeMemory(dev, mem, core::ptr::null());
                note_image_mem_refused("the block table did not take the new block", 0, req, cap);
                false
            }
        }
        SlabAllocPlan::OutOfSlabs => {
            let ai = VkMemoryAllocateInfo {
                sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                pNext: core::ptr::null(),
                allocationSize: req.size,
                memoryTypeIndex: mt as u32,
            };
            let mut mem = VK_NULL_HANDLE;
            let rc = vkAllocateMemory(dev, &ai, core::ptr::null(), &mut mem);
            if rc != VK_SUCCESS || mem == VK_NULL_HANDLE {
                note_image_mem_refused(
                    "all blocks in use and vkAllocateMemory for the image alone failed",
                    rc,
                    req,
                    req.size,
                );
                return false;
            }
            *out_mem = mem;
            *out_off = 0;
            *out_slab = -1;
            if !out_size.is_null() {
                *out_size = req.size;
            }
            true
        }
    }
}

pub(crate) unsafe fn mem_free_image_locked(
    slab_idx: i32,
    mem: VkDeviceMemory,
    off: u64,
    size: u64,
) {
    let dev = OVK_VK.lock().dev;
    if slab_idx < 0 {
        if !dev.is_null() && mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, mem, core::ptr::null());
        }
        return;
    }
    let to_free = SLAB_ALLOC
        .lock()
        .as_mut()
        .and_then(|a| a.free(slab_idx as i16, off, size));
    if let Some(m) = to_free {
        if !dev.is_null() && m != VK_NULL_HANDLE {
            vkFreeMemory(dev, m, core::ptr::null());
        }
    }
}

pub(crate) unsafe fn mem_shutdown_locked() {
    let dev = OVK_VK.lock().dev;
    let mems: Vec<VkDeviceMemory> = {
        let mut g = SLAB_ALLOC.lock();
        let mut out = Vec::new();
        if let Some(a) = g.take() {
            for i in 0..MAX_MEM_SLABS {
                if let Some(s) = a.slab(i) {
                    if s.in_use {
                        if let Some(m) = s.mem {
                            out.push(m);
                        }
                    }
                }
            }
        }
        out
    };
    if !dev.is_null() {
        for m in mems {
            if m != VK_NULL_HANDLE {
                vkFreeMemory(dev, m, core::ptr::null());
            }
        }
    }
    let _ = null_mut::<c_void>();
}

#[cfg(test)]
mod tests {
    use super::refusal_is_logged;

    #[test]
    fn the_first_refusals_and_then_each_power_of_two_are_logged() {
        let logged: alloc::vec::Vec<u32> = (0..70).filter(|&n| refusal_is_logged(n)).collect();
        assert_eq!(logged, [0, 1, 2, 3, 4, 5, 6, 7, 8, 16, 32, 64]);
    }
}
