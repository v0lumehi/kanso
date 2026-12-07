//! The buffers of the descriptor sets that a traced frame binds.
//!
//! A descriptor set binding can be an array of buffers, and a game can write its sets with
//! `vkUpdateDescriptorSets` or with an update template. The table keeps each buffer by set, binding and
//! array element, so that a trace can say which buffer, offset and range a shader reads from.

use alloc::vec::Vec;

/// Sets the table keeps. A game that makes sets for each frame fills the table; then a new set takes the
/// place of the oldest one.
pub const TR_MAX_DS: usize = 2048;
/// Buffers the table keeps for one set.
pub const DS_SLOTS: usize = 16;
/// Update templates the table keeps.
pub const TR_MAX_TPL: usize = 64;
/// Entries the table keeps for one update template.
pub const TPL_ENTRIES: usize = 8;

/// `VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC` and `VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC`.
pub const fn is_dynamic_buffer(dtype: u8) -> bool {
    dtype == 8 || dtype == 9
}

/// The four buffer descriptor types (uniform, storage, and their dynamic variants).
pub const fn is_buffer_type(dtype: u32) -> bool {
    dtype >= 6 && dtype <= 9
}

/// One buffer of a set.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrDsSlot {
    pub bind: u8,
    pub elem: u8,
    pub dtype: u8,
    pub buf: u64,
    pub off: u64,
    pub rng: u64,
}

/// The buffers of one descriptor set.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrDs {
    pub ds: u64,
    pub cnt: u8,
    pub slots: [TrDsSlot; DS_SLOTS],
}

impl TrDs {
    /// The slots in the order in which Vulkan gives the dynamic offsets: by binding, then by array element.
    pub fn ordered(&self) -> ([TrDsSlot; DS_SLOTS], usize) {
        let n = (self.cnt as usize).min(DS_SLOTS);
        let mut out = self.slots;
        out[..n].sort_unstable_by_key(|s| (s.bind, s.elem));
        (out, n)
    }

    /// Whether a binding of the set is an array (has an element other than the first).
    pub fn has_array(&self) -> bool {
        self.slots[..(self.cnt as usize).min(DS_SLOTS)]
            .iter()
            .any(|s| s.elem != 0)
    }
}

/// One entry of an update template that writes buffers.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrTplEntry {
    pub bind: u32,
    pub elem: u32,
    pub count: u32,
    pub dtype: u32,
    /// Offset of the first `VkDescriptorBufferInfo` in the data the game gives with the update.
    pub offset: usize,
    /// Bytes from one `VkDescriptorBufferInfo` to the next.
    pub stride: usize,
}

/// The buffer entries of one update template.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrTpl {
    pub tpl: u64,
    pub cnt: u8,
    pub entries: [TrTplEntry; TPL_ENTRIES],
}

/// The sets and update templates of a traced device.
#[derive(Clone, Debug, Default)]
pub struct DsTable {
    sets: Vec<TrDs>,
    /// The place the next new set takes when the table is full.
    next: usize,
    tpls: Vec<TrTpl>,
    /// Buffer writes the table saw.
    pub writes: u32,
    /// Of those, the writes that came through an update template.
    pub tpl_writes: u32,
    /// Sets that took the place of an older set.
    pub replaced: u32,
    /// Buffer writes that found no free slot in their set.
    pub no_slot: u32,
    /// Buffers that a set got as a copy from another set.
    pub copies: u32,
}

impl DsTable {
    pub fn find(&self, ds: u64) -> Option<&TrDs> {
        self.sets.iter().find(|d| d.ds == ds)
    }

    /// Records that element `elem` of binding `bind` in set `ds` is `rng` bytes of `buf` from `off`.
    #[allow(clippy::too_many_arguments)]
    pub fn write(&mut self, ds: u64, bind: u8, elem: u8, dtype: u8, buf: u64, off: u64, rng: u64) {
        self.writes = self.writes.saturating_add(1);
        let at = if let Some(i) = self.sets.iter().position(|d| d.ds == ds) {
            i
        } else if self.sets.len() < TR_MAX_DS {
            self.sets.push(TrDs { ds, ..TrDs::default() });
            self.sets.len() - 1
        } else {
            let i = self.next % TR_MAX_DS;
            self.next = (i + 1) % TR_MAX_DS;
            self.sets[i] = TrDs { ds, ..TrDs::default() };
            self.replaced = self.replaced.saturating_add(1);
            i
        };
        let d = &mut self.sets[at];
        let used = (d.cnt as usize).min(DS_SLOTS);
        let slot = match d.slots[..used].iter().position(|s| s.bind == bind && s.elem == elem) {
            Some(k) => k,
            None if used < DS_SLOTS => {
                d.cnt += 1;
                used
            }
            None => {
                self.no_slot = self.no_slot.saturating_add(1);
                return;
            }
        };
        d.slots[slot] = TrDsSlot { bind, elem, dtype, buf, off, rng };
    }

    /// Records a `VkCopyDescriptorSet`: `count` elements from element `selem` of binding `sbind` in set `src`
    /// go to set `dst`, from element `delem` of binding `dbind`. Elements that `src` does not have are not
    /// copied.
    #[allow(clippy::too_many_arguments)]
    pub fn copy(&mut self, src: u64, sbind: u8, selem: u8, dst: u64, dbind: u8, delem: u8, count: u8) {
        let Some(from) = self.find(src).copied() else {
            return;
        };
        let used = (from.cnt as usize).min(DS_SLOTS);
        for i in 0..count {
            let want = selem.saturating_add(i);
            if let Some(sl) = from.slots[..used].iter().find(|s| s.bind == sbind && s.elem == want) {
                self.copies = self.copies.saturating_add(1);
                self.write(dst, dbind, delem.saturating_add(i), sl.dtype, sl.buf, sl.off, sl.rng);
            }
        }
    }

    /// Keeps the buffer entries of update template `tpl`.
    pub fn create_tpl(&mut self, tpl: u64, entries: &[TrTplEntry]) {
        let mut t = TrTpl { tpl, ..TrTpl::default() };
        for e in entries.iter().filter(|e| is_buffer_type(e.dtype)) {
            if (t.cnt as usize) < TPL_ENTRIES {
                t.entries[t.cnt as usize] = *e;
                t.cnt += 1;
            }
        }
        if let Some(old) = self.tpls.iter_mut().find(|o| o.tpl == tpl) {
            *old = t;
        } else if self.tpls.len() < TR_MAX_TPL {
            self.tpls.push(t);
        }
    }

    pub fn tpl(&self, tpl: u64) -> Option<TrTpl> {
        self.tpls.iter().find(|t| t.tpl == tpl).copied()
    }

    /// As [`DsTable::write`], for a write that came through an update template.
    #[allow(clippy::too_many_arguments)]
    pub fn write_from_tpl(&mut self, ds: u64, bind: u8, elem: u8, dtype: u8, buf: u64, off: u64, rng: u64) {
        self.tpl_writes = self.tpl_writes.saturating_add(1);
        self.write(ds, bind, elem, dtype, buf, off, rng);
    }
}

/// The smallest and the largest value in the `u32` triples of a vertex attribute: `vcnt` vertices of `stride`
/// bytes in `vb`, the triple at `off` in each. `None` when `vb` holds no whole triple.
pub fn u32x3_span(vb: &[u8], stride: usize, off: usize, vcnt: usize) -> Option<(u32, u32)> {
    let mut span: Option<(u32, u32)> = None;
    for v in 0..vcnt {
        let base = v.checked_mul(stride)?.checked_add(off)?;
        let Some(raw) = vb.get(base..base + 12) else { break };
        for c in raw.chunks_exact(4) {
            let x = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            span = Some(span.map_or((x, x), |(lo, hi)| (lo.min(x), hi.max(x))));
        }
    }
    span
}
