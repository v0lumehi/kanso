//! Objects the game gave up while command buffers that use them can still run.
//!
//! A Vulkan object must stay until every command buffer that refers to it has completed. To wait for the GPU at
//! each release stops the game's render thread several times per frame (a game that makes a texture buffer anew
//! for each draw releases one for each draw). A [`RetireList`] keeps the object instead and says when no frame in
//! flight can refer to it any more.
//!
//! The rule: at the time of the release, each of the frame slots can hold a command buffer that uses the object:
//! the slot that records now, and the slots that were submitted before. The object is free when each slot has
//! completed one time after the release. A slot that is not in use completes when it is used the next time, or
//! when the caller says that the GPU has no work left ([`RetireList::all_done`]).
//!
//! The list has a fixed size and never asks the allocator for memory: the release runs on a game thread.

/// The retired objects: a handle and the frame slots that must complete before it is destroyed.
pub struct RetireList<H: Copy, const N: usize> {
    items: [Option<(H, u8)>; N],
    /// Entries in `items`.
    held: usize,
    /// Entries whose slots have all completed.
    free: usize,
}

impl<H: Copy, const N: usize> Default for RetireList<H, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H: Copy, const N: usize> RetireList<H, N> {
    pub const fn new() -> Self {
        Self {
            items: [None; N],
            held: 0,
            free: 0,
        }
    }

    /// The bit mask of `slots` frame slots.
    pub const fn all_slots(slots: usize) -> u8 {
        if slots >= 8 {
            u8::MAX
        } else {
            (1u8 << slots) - 1
        }
    }

    /// How many objects the list holds.
    pub const fn len(&self) -> usize {
        self.held
    }

    pub const fn is_empty(&self) -> bool {
        self.held == 0
    }

    /// Takes `handle`, which the slots in `waits_for` (a bit per slot) can still use. `false` when the list is
    /// full: the caller keeps the object and must release it in another way.
    pub fn retire(&mut self, handle: H, waits_for: u8) -> bool {
        let Some(place) = self.items.iter_mut().find(|i| i.is_none()) else {
            return false;
        };
        *place = Some((handle, waits_for));
        self.held += 1;
        if waits_for == 0 {
            self.free += 1;
        }
        true
    }

    /// Frame slot `slot` has completed.
    pub fn slot_done(&mut self, slot: usize) {
        if slot >= 8 || self.held == self.free {
            return;
        }
        let bit = 1u8 << slot;
        for (_, waits_for) in self.items.iter_mut().flatten() {
            if *waits_for & bit != 0 {
                *waits_for &= !bit;
                if *waits_for == 0 {
                    self.free += 1;
                }
            }
        }
    }

    /// The GPU has no work left and no command buffer is being recorded: every object is free.
    pub fn all_done(&mut self) {
        for (_, waits_for) in self.items.iter_mut().flatten() {
            *waits_for = 0;
        }
        self.free = self.held;
    }

    /// One object that no slot can use any more, taken out of the list. The caller destroys it.
    pub fn pop_free(&mut self) -> Option<H> {
        if self.free == 0 {
            return None;
        }
        for item in &mut self.items {
            if let Some((handle, 0)) = *item {
                *item = None;
                self.held -= 1;
                self.free -= 1;
                return Some(handle);
            }
        }
        self.free = 0;
        None
    }
}
