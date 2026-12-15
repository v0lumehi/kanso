//! `/dev/nvmap`: the memory handles of the game.
//!
//! A handle is created with a size (`CREATE`), then gets memory (`ALLOC`: the game passes the address of its
//! own memory; with address 0 the service takes memory of the platform). The channels map a handle to a
//! device address (see [`crate::iova`]). Handles are shared by all sessions and fds of the service, like the
//! static handle table of Ryujinx `NvMapDeviceFile`.
//!
//! Ioctls (type 0x01), layouts from Ryujinx `NvMapDeviceFile.cs` and its `Types/NvMap*.cs` (MIT), checked
//! against the SDK of Super Mario Galaxy (`NvRmMemHandleCreate` 0xC0080101, `NvRmMemHandleFromId`
//! 0xC0080103, the alloc in `NvRmMemHandleAllocAttr` 0xC0200104, `NvRmMemHandleFree` 0xC0180105,
//! `NvRmMemGetSize` 0xC00C0109, `NvRmMemGetId` 0xC008010E):
//! - 0x01 CREATE `{u32 size; u32 handle (out)}`
//! - 0x03 FROM_ID `{u32 id; u32 handle (out)}`
//! - 0x04 ALLOC `{u32 handle; u32 heap_mask; u32 flags; u32 align; u8 kind; u8 pad[7]; u64 address}`
//! - 0x05 FREE `{u32 handle; u32 pad; u64 address (out); u32 size (out); u32 flags (out)}`
//! - 0x09 PARAM `{u32 handle; u32 param; u32 result (out)}`
//! - 0x0E GET_ID `{u32 id (out); u32 handle}`

use alloc::vec::Vec;

use crate::ioctl::{get_u32, get_u64, put_u32, put_u64};
use crate::iova::IovaSpace;
use crate::platform::NvPlatform;
use crate::result;

/// Page size of the memory of a handle.
pub const PAGE: u32 = 0x1000;
/// Most handles at the same time (bounds the table on bad input).
pub const MAX_HANDLES: usize = 65536;
/// FREE answers this flag when other references keep the handle (Ryujinx `FlagNotFreedYet`).
const FLAG_NOT_FREED_YET: u32 = 1;
/// PARAM numbers (Ryujinx `NvMapHandleParam`).
const PARAM_SIZE: u32 = 1;
const PARAM_ALIGN: u32 = 2;
const PARAM_HEAP: u32 = 4;
const PARAM_KIND: u32 = 5;
const PARAM_COMPR: u32 = 6;

/// One nvmap handle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapHandle {
    /// Size in bytes, page aligned.
    pub size: u32,
    pub align: u32,
    pub kind: u8,
    /// CPU address of the memory (0 before ALLOC).
    pub addr: u64,
    pub allocated: bool,
    /// The memory came from [`NvPlatform::alloc`] (the service frees it).
    own: bool,
    refs: u32,
    /// Device address, once a channel mapped the handle.
    pub iova: Option<u64>,
}

/// The table of nvmap handles. Handle `n` is at index `n - 1`.
#[derive(Default)]
pub struct NvMap {
    handles: Vec<Option<MapHandle>>,
}

impl NvMap {
    /// An empty table.
    pub const fn new() -> Self {
        Self { handles: Vec::new() }
    }

    /// The handle `handle`, when it exists.
    pub fn get(&self, handle: u32) -> Option<&MapHandle> {
        let i = (handle as usize).checked_sub(1)?;
        self.handles.get(i)?.as_ref()
    }

    fn get_mut(&mut self, handle: u32) -> Option<&mut MapHandle> {
        let i = (handle as usize).checked_sub(1)?;
        self.handles.get_mut(i)?.as_mut()
    }

    /// Number of live handles.
    pub fn len(&self) -> usize {
        self.handles.iter().filter(|h| h.is_some()).count()
    }

    /// `true` when there is no live handle.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The device address of `handle`; maps it first when it has none. `None` when the handle does not exist,
    /// has no memory, or the device address space is full.
    pub fn iova_of(&mut self, handle: u32, space: &mut IovaSpace) -> Option<u64> {
        let h = self.get_mut(handle)?;
        if let Some(iova) = h.iova {
            return Some(iova);
        }
        if !h.allocated || h.addr == 0 {
            return None;
        }
        let iova = space.map(h.addr, u64::from(h.size))?;
        h.iova = Some(iova);
        Some(iova)
    }

    /// Registers an external (NVN pool-backed) CPU range as an unowned `nvmap` handle, or increments the
    /// refcount of a matching existing external handle.
    pub fn register_external(&mut self, addr: u64, size: u32, align: u32, kind: u8) -> Option<u32> {
        if addr == 0 || size == 0 || (align & align.wrapping_sub(1) != 0) {
            return None;
        }
        let align = align.max(PAGE);
        let aligned_size = size.checked_add(PAGE - 1).map(|s| s & !(PAGE - 1))?;
        for (i, slot) in self.handles.iter_mut().enumerate() {
            if let Some(h) = slot.as_mut() {
                if h.allocated && !h.own && h.addr == addr && h.size >= aligned_size {
                    h.refs = h.refs.saturating_add(1);
                    return Some(i as u32 + 1);
                }
            }
        }
        let h = MapHandle { size: aligned_size, align, kind, addr, allocated: true, own: false, refs: 1, iova: None };
        let slot = match self.handles.iter().position(|h| h.is_none()) {
            Some(i) => i,
            None if self.handles.len() < MAX_HANDLES => {
                self.handles.push(None);
                self.handles.len() - 1
            }
            None => return None,
        };
        if let Some(s) = self.handles.get_mut(slot) {
            *s = Some(h);
        }
        Some(slot as u32 + 1)
    }

    /// Drops an external reference added by [`Self::register_external`]; removes the slot and unmaps its IOVA
    /// once `refs` reaches 0 (never frees platform memory).
    pub fn release_external(&mut self, handle: u32, space: &mut IovaSpace) {
        let Some(h) = self.get_mut(handle) else {
            return;
        };
        h.refs = h.refs.saturating_sub(1);
        if h.refs > 0 {
            return;
        }
        let iova = h.iova;
        if let Some(slot) = (handle as usize).checked_sub(1).and_then(|i| self.handles.get_mut(i)) {
            *slot = None;
        }
        if let Some(iova) = iova {
            space.unmap(iova);
        }
    }

    /// Runs the nvmap ioctl number `nr` on `args` (the struct, already read; the answer is written back into
    /// it). Returns the NvResult.
    pub fn ioctl(&mut self, nr: u8, args: &mut [u8], plat: &mut dyn NvPlatform, space: &mut IovaSpace) -> u32 {
        let trace = plat.trace();
        match nr {
            0x01 => {
                let in_size = get_u32(args, 0).unwrap_or(0);
                let rc = self.create(args);
                if trace {
                    let out_h = get_u32(args, 4).unwrap_or(0);
                    plat.log(format_args!("nvmap CREATE size={in_size:#x} -> h={out_h} rc={rc:#x}"));
                }
                rc
            }
            0x03 => {
                let in_id = get_u32(args, 0).unwrap_or(0);
                let rc = self.handle_from_id(args);
                if trace {
                    let out_h = get_u32(args, 4).unwrap_or(0);
                    plat.log(format_args!("nvmap FROM_ID id={in_id} -> h={out_h} rc={rc:#x}"));
                }
                rc
            }
            0x04 => {
                let in_h = get_u32(args, 0).unwrap_or(0);
                let in_align = get_u32(args, 0xC).unwrap_or(0);
                let in_kind = args.get(0x10).copied().unwrap_or(0);
                let in_addr = get_u64(args, 0x18).unwrap_or(0);
                let rc = self.alloc(args, plat);
                if trace {
                    let info = self.get(in_h).map(|m| (m.addr, m.size, m.own));
                    plat.log(format_args!(
                        "nvmap ALLOC h={in_h} align={in_align:#x} kind={in_kind:#x} addr_in={in_addr:#x} -> rc={rc:#x} ({info:?})"
                    ));
                }
                rc
            }
            0x05 => {
                let in_h = get_u32(args, 0).unwrap_or(0);
                let rc = self.free(args, plat, space);
                if trace {
                    let out_addr = get_u64(args, 8).unwrap_or(0);
                    let out_size = get_u32(args, 0x10).unwrap_or(0);
                    let out_flags = get_u32(args, 0x14).unwrap_or(0);
                    plat.log(format_args!(
                        "nvmap FREE h={in_h} -> addr={out_addr:#x} size={out_size:#x} flags={out_flags:#x} rc={rc:#x}"
                    ));
                }
                rc
            }
            0x09 => {
                let in_h = get_u32(args, 0).unwrap_or(0);
                let in_param = get_u32(args, 4).unwrap_or(0);
                let rc = self.param(args);
                if trace {
                    let out_val = get_u32(args, 8).unwrap_or(0);
                    plat.log(format_args!("nvmap PARAM h={in_h} param={in_param} -> val={out_val:#x} rc={rc:#x}"));
                }
                rc
            }
            0x0E => {
                let in_h = get_u32(args, 4).unwrap_or(0);
                let rc = self.get_id(args);
                if trace {
                    let out_id = get_u32(args, 0).unwrap_or(0);
                    plat.log(format_args!("nvmap GET_ID h={in_h} -> id={out_id} rc={rc:#x}"));
                }
                rc
            }
            // Ryujinx answers these with NotSupported.
            0x02 | 0x06..=0x08 | 0x0A | 0x0C | 0x0D | 0x0F..=0x11 => result::NOT_SUPPORTED,
            _ => result::NOT_IMPLEMENTED,
        }
    }

    fn create(&mut self, args: &mut [u8]) -> u32 {
        let (Some(size), true) = (get_u32(args, 0), args.len() >= 8) else {
            return result::INVALID_SIZE;
        };
        if size == 0 {
            return result::BAD_VALUE;
        }
        let Some(size) = size.checked_add(PAGE - 1).map(|s| s & !(PAGE - 1)) else {
            return result::BAD_VALUE;
        };
        let h = MapHandle { size, align: PAGE, refs: 1, ..MapHandle::default() };
        let slot = match self.handles.iter().position(|h| h.is_none()) {
            Some(i) => i,
            None if self.handles.len() < MAX_HANDLES => {
                self.handles.push(None);
                self.handles.len() - 1
            }
            None => return result::INSUFFICIENT_MEMORY,
        };
        if let Some(s) = self.handles.get_mut(slot) {
            *s = Some(h);
        }
        put_u32(args, 4, slot as u32 + 1);
        result::SUCCESS
    }

    fn handle_from_id(&mut self, args: &mut [u8]) -> u32 {
        let (Some(id), true) = (get_u32(args, 0), args.len() >= 8) else {
            return result::INVALID_SIZE;
        };
        let Some(h) = self.get_mut(id) else {
            return result::BAD_VALUE;
        };
        h.refs = h.refs.saturating_add(1);
        put_u32(args, 4, id);
        result::SUCCESS
    }

    fn alloc(&mut self, args: &mut [u8], plat: &mut dyn NvPlatform) -> u32 {
        let (Some(handle), Some(align), Some(addr)) = (get_u32(args, 0), get_u32(args, 0xC), get_u64(args, 0x18))
        else {
            return result::INVALID_SIZE;
        };
        let kind = args.get(0x10).copied().unwrap_or(0);
        let Some(h) = self.get_mut(handle) else {
            return result::BAD_VALUE;
        };
        if align & align.wrapping_sub(1) != 0 {
            return result::BAD_VALUE;
        }
        let align = align.max(PAGE);
        if h.allocated {
            return result::SUCCESS;
        }
        let (addr, own) = if addr == 0 {
            match plat.alloc(u64::from(h.size), u64::from(align)) {
                Some(a) => (a, true),
                None => return result::INSUFFICIENT_MEMORY,
            }
        } else {
            (addr, false)
        };
        h.addr = addr;
        h.own = own;
        h.align = align;
        h.kind = kind;
        h.allocated = true;
        result::SUCCESS
    }

    fn free(&mut self, args: &mut [u8], plat: &mut dyn NvPlatform, space: &mut IovaSpace) -> u32 {
        let Some(handle) = get_u32(args, 0) else {
            return result::INVALID_SIZE;
        };
        if args.len() < 0x18 {
            return result::INVALID_SIZE;
        }
        let Some(h) = self.get_mut(handle) else {
            return result::BAD_VALUE;
        };
        h.refs = h.refs.saturating_sub(1);
        let snapshot = *h;
        if snapshot.refs > 0 {
            put_u64(args, 8, 0);
            put_u32(args, 0x10, snapshot.size);
            put_u32(args, 0x14, FLAG_NOT_FREED_YET);
            return result::SUCCESS;
        }
        if let Some(slot) = (handle as usize).checked_sub(1).and_then(|i| self.handles.get_mut(i)) {
            *slot = None;
        }
        if let Some(iova) = snapshot.iova {
            space.unmap(iova);
        }
        // The memory of the platform goes back to the platform; the game frees its own memory with the
        // address of the answer.
        let addr = if snapshot.own {
            plat.free(snapshot.addr, u64::from(snapshot.size), u64::from(snapshot.align));
            0
        } else {
            snapshot.addr
        };
        put_u64(args, 8, addr);
        put_u32(args, 0x10, snapshot.size);
        put_u32(args, 0x14, 0);
        result::SUCCESS
    }

    fn param(&mut self, args: &mut [u8]) -> u32 {
        let (Some(handle), Some(param)) = (get_u32(args, 0), get_u32(args, 4)) else {
            return result::INVALID_SIZE;
        };
        let Some(h) = self.get(handle) else {
            return result::BAD_VALUE;
        };
        let value = match param {
            PARAM_SIZE => h.size,
            PARAM_ALIGN => h.align,
            PARAM_HEAP => 0x4000_0000,
            PARAM_KIND => u32::from(h.kind),
            PARAM_COMPR => 0,
            // Ryujinx: "Base is not supported and returns an error", like any other value.
            _ => return result::BAD_VALUE,
        };
        if !put_u32(args, 8, value) {
            return result::INVALID_SIZE;
        }
        result::SUCCESS
    }

    fn get_id(&mut self, args: &mut [u8]) -> u32 {
        let Some(handle) = get_u32(args, 4) else {
            return result::INVALID_SIZE;
        };
        if self.get(handle).is_none() {
            return result::BAD_VALUE;
        }
        put_u32(args, 0, handle);
        result::SUCCESS
    }
}
