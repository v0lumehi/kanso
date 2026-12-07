//! What a batch capture must save: the pure part of the capture step.
//!
//! [`CapPlan`] walks the replay state at the start of a batch and then the
//! commands of the batch, and collects every guest object, pool slot and
//! GPU memory range that replay can read for them. It uses the inventories
//! [`crate::cmd_guest_refs::guest_refs`] and
//! [`crate::cmd_state_refs::state_guest_refs`], so a new command variant is
//! covered as soon as it is sorted into the inventory.
//!
//! The plan is a superset: it takes every range that is bound at any time in
//! the batch, also when no draw reads it. It does not look at which bind
//! slots a shader uses.
//!
//! The loader does the parts that need the running game: it reads the live
//! pointers of the deferred binds (and gives the bytes to
//! [`CapPlan::add_cmd`]), resolves slots and objects through its tables, and
//! computes the lengths that depend on them with the helpers at the end of
//! this file.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use crate::cmd_guest_refs::{guest_refs, Access, GuestRef, GuestRefKind};
use crate::cmd_ir::{OvkCmd, OvkReplayState};
use crate::cmd_state_refs::state_guest_refs;
use crate::nvn_shadow::NvnCopyRegion;

/// A set of half-open address ranges. Ranges that overlap or touch are
/// merged, so each byte is in the set once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RangeSet {
    /// Sorted, disjoint, non-touching `(start, end)` pairs.
    ranges: Vec<(u64, u64)>,
}

impl RangeSet {
    pub const fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    /// Adds `len` bytes at `addr`. A range that would pass the end of the
    /// address space is cut there. An empty range adds nothing.
    pub fn add(&mut self, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let mut start = addr;
        let mut end = addr.saturating_add(len);
        // First range that ends at or after `start` (touching counts).
        let lo = self.ranges.partition_point(|&(_, e)| e < start);
        let mut hi = lo;
        while let Some(&(s, e)) = self.ranges.get(hi) {
            if s > end {
                break;
            }
            start = start.min(s);
            end = end.max(e);
            hi += 1;
        }
        self.ranges.splice(lo..hi, [(start, end)]);
    }

    /// The merged ranges as `(addr, len)`, in address order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.ranges.iter().map(|&(s, e)| (s, e - s))
    }

    /// The number of merged ranges.
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// The number of bytes in the set.
    pub fn total_bytes(&self) -> u64 {
        self.ranges
            .iter()
            .fold(0u64, |n, &(s, e)| n.saturating_add(e - s))
    }

    /// True if at least one byte of `addr..addr + len` is in the set.
    pub fn intersects(&self, addr: u64, len: u64) -> bool {
        let end = addr.saturating_add(len);
        let i = self.ranges.partition_point(|&(_, e)| e <= addr);
        matches!(self.ranges.get(i), Some(&(s, _)) if s < end && len > 0)
    }

    /// True if every byte of `addr..addr + len` is in the set.
    pub fn contains(&self, addr: u64, len: u64) -> bool {
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        let i = self.ranges.partition_point(|&(_, e)| e <= addr);
        len == 0 || matches!(self.ranges.get(i), Some(&(s, e)) if s <= addr && end <= e)
    }
}

/// The live-pointer read of one deferred bind command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DeferredRead {
    /// The pointer that the command holds.
    pub ptr: u64,
    /// The first entry that replay reads.
    pub skip: u32,
    /// The number of entries that replay reads.
    pub count: u32,
    /// Bytes per entry.
    pub entry_size: u32,
}

impl DeferredRead {
    /// The guest address of the first byte that replay reads.
    pub const fn start(&self) -> u64 {
        self.ptr
            .wrapping_add(self.skip as u64 * self.entry_size as u64)
    }

    /// The number of bytes that replay reads.
    pub const fn byte_len(&self) -> usize {
        self.count as usize * self.entry_size as usize
    }
}

/// What replay reads through the live pointer of `cmd`, or `None` if the
/// command has no live pointer or replay reads nothing through it (a null
/// pointer, or no bind slot in range).
pub fn deferred_read(cmd: &OvkCmd) -> Option<DeferredRead> {
    let mut found = None;
    guest_refs(cmd, &mut |r: GuestRef| {
        let (skip, count) = match r.kind {
            GuestRefKind::LiveBufRanges { skip, count }
            | GuestRefKind::LiveTexHandles { skip, count } => (skip, count),
            _ => return,
        };
        let entry_size = r.kind.live_entry_size().unwrap_or(0) as u32;
        if r.value != 0 && count != 0 && entry_size != 0 {
            found = Some(DeferredRead {
                ptr: r.value,
                skip,
                count,
                entry_size,
            });
        }
    });
    found
}

/// A buffer-to-texture copy whose source length depends on the texture.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PendingTexCopy {
    pub src_addr: u64,
    pub tex: u64,
    pub reg: NvnCopyRegion,
    pub mip_level: i32,
    pub row_stride: u32,
    pub img_stride: u32,
}

/// An indexed indirect draw: the index range depends on the indirect buffer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PendingIndirect {
    pub index_type: i32,
    pub index_addr: u64,
    pub indirect_addr: u64,
}

/// Everything a batch refers to. See the module text.
#[derive(Clone, Debug, Default)]
pub struct CapPlan {
    /// Guest addresses of `NVNtexture` objects.
    pub textures: BTreeSet<u64>,
    /// Guest addresses of `NVNprogram` objects.
    pub programs: BTreeSet<u64>,
    /// Texture pool slots (pool base added).
    pub tex_slots: BTreeSet<u32>,
    /// Sampler pool slots (pool base added).
    pub samp_slots: BTreeSet<u32>,
    /// GPU ranges that replay reads, with a known length.
    pub reads: RangeSet,
    /// GPU addresses that replay reads with a length the loader must pick
    /// (a buffer bind with size 0).
    pub open_reads: BTreeSet<u64>,
    pub tex_copies: Vec<PendingTexCopy>,
    pub indirect_draws: Vec<PendingIndirect>,
    pub commands: u32,
    pub draws: u32,
}

/// True for the commands that draw (not compute dispatches, clears, copies).
pub const fn is_draw(cmd: &OvkCmd) -> bool {
    matches!(
        cmd,
        OvkCmd::DrawArrays { .. }
            | OvkCmd::DrawElements { .. }
            | OvkCmd::DrawArraysIndirect { .. }
            | OvkCmd::DrawElementsIndirect { .. }
            | OvkCmd::DrawTex { .. }
    )
}

impl CapPlan {
    pub fn new() -> Self {
        Self::default()
    }

    fn add_ref(&mut self, r: GuestRef) {
        match r.kind {
            GuestRefKind::TextureObject => {
                if r.value != 0 {
                    self.textures.insert(r.value);
                }
            }
            GuestRefKind::ProgramObject => {
                if r.value != 0 {
                    self.programs.insert(r.value);
                }
            }
            GuestRefKind::CombinedTexHandle => {
                self.tex_slots.insert(r.value as u32);
                self.samp_slots.insert((r.value >> 32) as u32);
            }
            GuestRefKind::TexSlot => {
                self.tex_slots.insert(r.value as u32);
            }
            GuestRefKind::SamplerSlot => {
                self.samp_slots.insert(r.value as u32);
            }
            GuestRefKind::GpuRange { len, access } => {
                if r.value == 0 || access == Access::Write {
                    return;
                }
                match len {
                    Some(n) => self.reads.add(r.value, n),
                    None => {
                        self.open_reads.insert(r.value);
                    }
                }
            }
            // The bytes behind a live pointer come through `add_cmd`.
            GuestRefKind::LiveBufRanges { .. } | GuestRefKind::LiveTexHandles { .. } => {}
        }
    }

    /// Adds what the replay state at the start of the batch refers to.
    pub fn add_state(&mut self, st: &OvkReplayState) {
        state_guest_refs(st, &mut |r| self.add_ref(r));
    }

    /// Adds what `cmd` refers to. For a deferred bind, `live` is the bytes
    /// that [`deferred_read`] describes (`None` if the loader could not
    /// read them).
    pub fn add_cmd(&mut self, cmd: &OvkCmd, live: Option<&[u8]>) {
        self.commands = self.commands.saturating_add(1);
        if is_draw(cmd) {
            self.draws = self.draws.saturating_add(1);
        }
        // True if the command's unknown length goes to a pending list, not
        // to `open_reads`.
        let mut pending = false;
        match *cmd {
            OvkCmd::CopyBufToTex {
                src_addr,
                dst_tex,
                reg,
                mip_level,
                row_stride,
                img_stride,
                ..
            } => {
                pending = true;
                self.tex_copies.push(PendingTexCopy {
                    src_addr,
                    tex: dst_tex,
                    reg,
                    mip_level,
                    row_stride,
                    img_stride,
                });
            }
            OvkCmd::DrawElementsIndirect {
                index_type,
                index_addr,
                indirect_addr,
                ..
            } => {
                pending = true;
                self.indirect_draws.push(PendingIndirect {
                    index_type,
                    index_addr,
                    indirect_addr,
                });
            }
            OvkCmd::BindUboDeferred { .. } | OvkCmd::BindSsboDeferred { .. } => {
                for pair in live.unwrap_or(&[]).chunks_exact(16) {
                    let addr = le_u64(pair.get(..8));
                    let size = le_u64(pair.get(8..));
                    if addr == 0 {
                        continue;
                    }
                    if size == 0 {
                        self.open_reads.insert(addr);
                    } else {
                        self.reads.add(addr, size);
                    }
                }
            }
            OvkCmd::BindTexDeferred {
                tex_base,
                samp_base,
                ..
            } => {
                for raw in live.unwrap_or(&[]).chunks_exact(8) {
                    let h = le_u64(Some(raw));
                    // The same split as replay: 20 bits texture, 12 bits sampler.
                    self.tex_slots
                        .insert(((h & 0xF_FFFF) as u32).wrapping_add(tex_base));
                    self.samp_slots
                        .insert((((h >> 20) & 0xFFF) as u32).wrapping_add(samp_base));
                }
            }
            _ => {}
        }
        guest_refs(cmd, &mut |r| {
            let unknown_len = matches!(r.kind, GuestRefKind::GpuRange { len: None, .. });
            if !(pending && unknown_len) {
                self.add_ref(r);
            }
        });
    }
}

fn le_u64(bytes: Option<&[u8]>) -> u64 {
    let mut raw = [0u8; 8];
    if let Some(b) = bytes.and_then(|b| b.get(..8)) {
        raw.copy_from_slice(b);
    }
    u64::from_le_bytes(raw)
}

/// The Vulkan-side shape of a texture, as the loader's `vk_tex_dims` and
/// `OunceTexture` give it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TexCopyShape {
    /// The NVN texture target.
    pub target: i32,
    pub vk_w: u32,
    pub vk_h: u32,
    pub vk_d: u32,
    pub vk_mips: u32,
    /// Bytes per texel.
    pub bpp: u32,
}

/// The number of source bytes that replay reads for a buffer-to-texture
/// copy, counted from the copy's source address. `None` if replay skips the
/// copy. This repeats the arithmetic of the loader's `copy_buf_to_tex_locked`.
pub fn copy_buf_to_tex_span(
    t: &TexCopyShape,
    reg: &NvnCopyRegion,
    mip_level: i32,
    row_stride: u32,
    img_stride: u32,
) -> Option<u64> {
    let is_1d = t.target == 0 || t.target == 3;
    let is_3d = t.target == 2;
    let mip = mip_level.max(0) as u32;
    if mip >= t.vk_mips {
        return None;
    }
    let at_mip = |v: u32| v.checked_shr(mip).unwrap_or(0).max(1);
    let mip_w = at_mip(t.vk_w);
    let mip_h = if is_1d { 1 } else { at_mip(t.vk_h) };
    let mip_d = if is_3d { at_mip(t.vk_d) } else { 1 };
    let pick = |v: i32, fallback: u32| if v > 0 { v as u32 } else { fallback };
    let raw_w = pick(reg.width, mip_w);
    let raw_h = if is_1d { 1 } else { pick(reg.height, mip_h) };
    let raw_d = if is_3d { pick(reg.depth, 1) } else { 1 };
    let bpp = u64::from(t.bpp.max(1));

    let is_buf_fold = t.target == 10
        && reg.xoffset == 0
        && reg.yoffset == 0
        && reg.height <= 1
        && raw_w > t.vk_w
        && t.vk_w > 0;
    if is_buf_fold {
        let copy_h = raw_w.div_ceil(t.vk_w).min(t.vk_h);
        let total = (u64::from(t.vk_w) * u64::from(copy_h)).saturating_mul(bpp);
        let span = (u64::from(raw_w) * bpp).min(total);
        return (span > 0).then_some(span);
    }

    let ox = reg.xoffset.max(0) as u32;
    let oy = if is_1d { 0 } else { reg.yoffset.max(0) as u32 };
    let oz = if is_3d { reg.zoffset.max(0) as u32 } else { 0 };
    if ox >= mip_w || oy >= mip_h || oz >= mip_d {
        return None;
    }
    let cw = u64::from(raw_w.min(mip_w - ox));
    let ch = u64::from(raw_h.min(mip_h - oy));
    let cd = u64::from(raw_d.min(mip_d - oz));
    if cw == 0 || ch == 0 || cd == 0 {
        return None;
    }
    let row_bytes = cw.saturating_mul(bpp);
    let row_step = if row_stride > 0 {
        u64::from(row_stride)
    } else {
        row_bytes
    };
    let img_step = if img_stride > 0 {
        u64::from(img_stride)
    } else {
        row_step.saturating_mul(ch)
    };
    // The last row that replay reads starts at this offset. Saturating: the
    // sizes come from the game, and the caller cuts the span at the end of
    // the source memory.
    let last = (cd - 1)
        .saturating_mul(img_step)
        .saturating_add((ch - 1).saturating_mul(row_step));
    Some(last.saturating_add(row_bytes))
}

/// The index range `(addr, len)` that replay reads for an indexed indirect
/// draw, from the five words of its indirect buffer. `None` if the draw has
/// no index buffer or no indices.
pub fn indirect_index_range(draw: &PendingIndirect, words: &[u32; 5]) -> Option<(u64, u64)> {
    let elem: u64 = match draw.index_type {
        0 => 1,
        2 => 4,
        _ => 2,
    };
    // Replay takes the count as `i32` and skips the draw when it is not positive.
    let count = words[0] as i32;
    let first_index = u64::from(words[2]);
    if draw.index_addr == 0 || count <= 0 {
        return None;
    }
    let addr = draw.index_addr.wrapping_add(first_index.wrapping_mul(elem));
    Some((addr, count as u64 * elem))
}
