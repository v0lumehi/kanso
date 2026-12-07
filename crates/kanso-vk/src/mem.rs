//! Slab sub-allocator state machine decoupled from Vulkan memory FFI (`ovk_vk_mem.c`).

use alloc::vec::Vec;

pub const MEM_SLAB_SIZE: u64 = 8 * 1024 * 1024;
pub const MAX_MEM_SLABS: usize = 256;
pub const MAX_SPANS_PER_SLAB: usize = 256;
pub const MIN_IMAGE_ALIGN: u64 = 256;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FreeSpan {
    pub off: u64,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemSlab<H> {
    pub in_use: bool,
    pub dedicated: bool,
    pub mem_type: u32,
    pub mem: Option<H>,
    pub cap: u64,
    pub alloc_count: u32,
    pub spans: Vec<FreeSpan>,
}

impl<H> Default for MemSlab<H> {
    fn default() -> Self {
        Self {
            in_use: false,
            dedicated: false,
            mem_type: 0,
            mem: None,
            cap: 0,
            alloc_count: 0,
            spans: Vec::new(),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MemReq {
    pub size: u64,
    pub alignment: u64,
    pub mem_type: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SlabAllocPlan<H> {
    Suballocated {
        mem: H,
        off: u64,
        slab_idx: u16,
        size: u64,
    },
    NeedNewSlab {
        slab_idx: u16,
        mem_type: u32,
        size: u64,
        cap: u64,
        dedicated: bool,
    },
    OutOfSlabs,
}

pub const fn align_up_u64(v: u64, a: u64) -> u64 {
    if a <= 1 {
        return v;
    }
    let rem = v % a;
    if rem == 0 {
        v
    } else {
        v.saturating_add(a - rem)
    }
}

fn carve_span<H>(slab: &mut MemSlab<H>, idx: usize, aligned: u64, size: u64) -> bool {
    if idx >= slab.spans.len() {
        return false;
    }
    let start = slab.spans[idx].off;
    let Some(end) = start.checked_add(slab.spans[idx].size) else {
        return false;
    };
    let Some(alloc_end) = aligned.checked_add(size) else {
        return false;
    };
    if aligned < start || alloc_end > end {
        return false;
    }
    let lead = aligned - start;
    let trail = end - alloc_end;

    if lead > 0 && trail > 0 {
        if slab.spans.len() >= MAX_SPANS_PER_SLAB {
            return false;
        }
        slab.spans[idx] = FreeSpan { off: start, size: lead };
        slab.spans.insert(
            idx + 1,
            FreeSpan {
                off: alloc_end,
                size: trail,
            },
        );
    } else if lead > 0 {
        slab.spans[idx].size = lead;
    } else if trail > 0 {
        slab.spans[idx].off = alloc_end;
        slab.spans[idx].size = trail;
    } else {
        slab.spans.remove(idx);
    }
    true
}

#[derive(Clone, Debug)]
pub struct SlabAllocator<H> {
    slabs: Vec<MemSlab<H>>,
    slab_count: u32,
    slab_bytes: u64,
}

impl<H: Copy + Eq> Default for SlabAllocator<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H: Copy + Eq> SlabAllocator<H> {
    pub fn new() -> Self {
        let mut slabs = Vec::with_capacity(MAX_MEM_SLABS);
        for _ in 0..MAX_MEM_SLABS {
            slabs.push(MemSlab::default());
        }
        Self {
            slabs,
            slab_count: 0,
            slab_bytes: 0,
        }
    }

    pub fn stats(&self) -> (u32, u64) {
        (self.slab_count, self.slab_bytes)
    }

    pub fn slab(&self, idx: usize) -> Option<&MemSlab<H>> {
        self.slabs.get(idx)
    }

    /// Attempts sub-allocation from existing pooled slabs, or returns `NeedNewSlab`.
    pub fn plan_alloc(&mut self, req: MemReq) -> SlabAllocPlan<H> {
        let align = req.alignment.max(MIN_IMAGE_ALIGN);
        let size = if req.size > 0 { req.size } else { align };

        if size <= MEM_SLAB_SIZE {
            for (si, slab) in self.slabs.iter_mut().enumerate() {
                if !slab.in_use || slab.dedicated || slab.mem_type != req.mem_type {
                    continue;
                }
                let Some(mem) = slab.mem else {
                    continue;
                };
                for pi in 0..slab.spans.len() {
                    let span = slab.spans[pi];
                    let aligned = align_up_u64(span.off, align);
                    let Some(end) = span.off.checked_add(span.size) else {
                        continue;
                    };
                    let Some(alloc_end) = aligned.checked_add(size) else {
                        continue;
                    };
                    if aligned >= span.off
                        && alloc_end <= end
                        && carve_span(slab, pi, aligned, size)
                    {
                        slab.alloc_count = slab.alloc_count.saturating_add(1);
                        return SlabAllocPlan::Suballocated {
                            mem,
                            off: aligned,
                            slab_idx: si as u16,
                            size,
                        };
                    }
                }
            }
        }

        let Some(free_idx) = self.slabs.iter().position(|s| !s.in_use) else {
            return SlabAllocPlan::OutOfSlabs;
        };

        let dedicated = size > MEM_SLAB_SIZE;
        let cap = if dedicated { size } else { MEM_SLAB_SIZE };
        SlabAllocPlan::NeedNewSlab {
            slab_idx: free_idx as u16,
            mem_type: req.mem_type,
            size,
            cap,
            dedicated,
        }
    }

    /// Commits a newly allocated backend slab into slot `slab_idx` (with offset `0` assigned to caller).
    pub fn commit_new_slab(
        &mut self,
        slab_idx: u16,
        mem_type: u32,
        mem: H,
        size: u64,
        cap: u64,
        dedicated: bool,
    ) -> bool {
        let idx = usize::from(slab_idx);
        let Some(slab) = self.slabs.get_mut(idx) else {
            return false;
        };
        if slab.in_use {
            return false;
        }
        slab.in_use = true;
        slab.dedicated = dedicated;
        slab.mem_type = mem_type;
        slab.mem = Some(mem);
        slab.cap = cap;
        slab.alloc_count = 1;
        slab.spans.clear();
        if cap > size {
            slab.spans.push(FreeSpan {
                off: size,
                size: cap - size,
            });
        }
        self.slab_count = self.slab_count.saturating_add(1);
        self.slab_bytes = self.slab_bytes.saturating_add(cap);
        true
    }

    /// Frees an allocation; returns `Some(mem)` if the backend slab should be freed.
    pub fn free(&mut self, slab_idx: i16, off: u64, size: u64) -> Option<H> {
        if slab_idx < 0 || (slab_idx as usize) >= self.slabs.len() {
            return None;
        }
        let idx = slab_idx as usize;
        if !self.slabs[idx].in_use || self.slabs[idx].alloc_count == 0 || size == 0 {
            return None;
        }
        let end = off.checked_add(size)?;
        if end > self.slabs[idx].cap {
            return None;
        }
        if self.slabs[idx].dedicated {
            if off != 0 || size != self.slabs[idx].cap {
                return None;
            }
            self.slabs[idx].alloc_count = 0;
            return self.release_slab(idx);
        }

        let mut ins = 0usize;
        {
            let spans = &self.slabs[idx].spans;
            while ins < spans.len() && spans[ins].off < off {
                ins += 1;
            }
            if ins > 0
                && spans[ins - 1]
                    .off
                    .checked_add(spans[ins - 1].size)
                    .is_none_or(|prev_end| prev_end > off)
            {
                return None;
            }
            if ins < spans.len() && end > spans[ins].off {
                return None;
            }
        }

        self.slabs[idx].alloc_count -= 1;

        if self.slabs[idx].alloc_count == 0 {
            let cap = self.slabs[idx].cap;
            let mem_type = self.slabs[idx].mem_type;
            self.slabs[idx].spans.clear();
            self.slabs[idx].spans.push(FreeSpan { off: 0, size: cap });

            let empty_same = self
                .slabs
                .iter()
                .filter(|s| s.in_use && !s.dedicated && s.mem_type == mem_type && s.alloc_count == 0)
                .count();
            if empty_same > 2 {
                return self.release_slab(idx);
            }
            return None;
        }

        let slab = &mut self.slabs[idx];
        if ins > 0
            && slab.spans[ins - 1]
                .off
                .checked_add(slab.spans[ins - 1].size)
                == Some(off)
        {
            slab.spans[ins - 1].size = slab.spans[ins - 1].size.saturating_add(size);
            if ins < slab.spans.len()
                && slab.spans[ins - 1]
                    .off
                    .checked_add(slab.spans[ins - 1].size)
                    == Some(slab.spans[ins].off)
            {
                slab.spans[ins - 1].size = slab.spans[ins - 1]
                    .size
                    .saturating_add(slab.spans[ins].size);
                slab.spans.remove(ins);
            }
            return None;
        }
        if ins < slab.spans.len() && end == slab.spans[ins].off {
            slab.spans[ins].off = off;
            slab.spans[ins].size = slab.spans[ins].size.saturating_add(size);
            return None;
        }
        if slab.spans.len() < MAX_SPANS_PER_SLAB {
            slab.spans.insert(ins, FreeSpan { off, size });
        }
        None
    }

    pub fn destroy_all(&mut self) -> Vec<H> {
        let mut released = Vec::new();
        for idx in 0..self.slabs.len() {
            if self.slabs[idx].in_use {
                if let Some(mem) = self.release_slab(idx) {
                    released.push(mem);
                }
            }
        }
        self.slab_count = 0;
        self.slab_bytes = 0;
        released
    }

    fn release_slab(&mut self, idx: usize) -> Option<H> {
        let slab = &mut self.slabs[idx];
        let mem = slab.mem.take();
        *slab = MemSlab::default();
        self.slab_count = self.slabs.iter().filter(|s| s.in_use).count() as u32;
        self.slab_bytes = self
            .slabs
            .iter()
            .filter(|s| s.in_use)
            .fold(0u64, |acc, s| acc.saturating_add(s.cap));
        mem
    }
}
