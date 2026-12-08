//! The 8 reference slots of a VP9 decoder, as the engine fills them.
//!
//! A VP9 stream keeps 8 reference pictures in numbered slots; each frame header says which 3 slots the
//! frame predicts from and which slots get the new picture. NVDEC does not see slot numbers: the SDK
//! gives it the surfaces of the 3 references and the surface for the new picture. The engine numbers the
//! slots of the software decoder itself and remembers which surface is in which slot.
//!
//! The SDK does not say when it drops a picture. The engine keeps a picture until its slot is needed:
//! a new picture goes into the slots that hold an older picture of the same surface (that one is gone),
//! else into an empty slot, else into a slot whose picture is also in another slot, else into the slot
//! that was not used for the longest time and is not a reference of the new frame. The SDK has at most 8
//! live references, so a picture that the stream still needs is used again before 8 other pictures come
//! between - as long as the stream predicts from recent pictures, as encoders do.

/// Number of reference slots of VP9.
pub const SLOT_COUNT: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    /// Device address of the luma plane of the surface whose picture is in the slot.
    surface: u64,
    /// When the slot was last filled or used as a reference.
    last_use: u64,
}

/// Which surface is in which slot of the software decoder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefSlots {
    slots: [Option<Slot>; SLOT_COUNT],
    clock: u64,
}

/// The slots for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotPlan {
    /// The slots of the last, golden and alt-ref references.
    pub ref_slots: [u8; 3],
    /// How many of the 3 reference surfaces are in no slot (slot 0 stands in for them).
    pub unknown_refs: u32,
    /// The slots that get the new picture, one bit per slot (`refresh_frame_flags`).
    pub refresh_mask: u8,
}

impl SlotPlan {
    /// The lowest slot that gets the new picture.
    pub fn first_refreshed(&self) -> u8 {
        (self.refresh_mask.trailing_zeros() & 7) as u8
    }
}

impl RefSlots {
    /// Forgets all pictures (a new decoder has none).
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// `true` when no slot has a picture.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    fn holds(&self, index: usize, surface: u64) -> bool {
        matches!(self.slots.get(index), Some(Some(slot)) if slot.surface == surface)
    }

    /// A key frame fills all slots with its picture.
    pub fn key_frame(&mut self, current: u64) -> SlotPlan {
        self.clock += 1;
        self.slots = [Some(Slot { surface: current, last_use: self.clock }); SLOT_COUNT];
        SlotPlan { ref_slots: [0; 3], unknown_refs: 0, refresh_mask: 0xFF }
    }

    /// Plans a frame that is not a key frame: `refs` are the surfaces of the last, golden and alt-ref
    /// references (not used by an intra-only frame, but still kept), `current` gets the new picture.
    pub fn frame(&mut self, refs: [u64; 3], current: u64) -> SlotPlan {
        self.clock += 1;
        let clock = self.clock;
        let mut ref_slots = [0u8; 3];
        let mut unknown_refs = 0;
        for (out, &surface) in ref_slots.iter_mut().zip(&refs) {
            match (0..SLOT_COUNT).find(|&i| self.holds(i, surface)) {
                Some(index) => *out = index as u8,
                None => unknown_refs += 1,
            }
        }
        for slot in self.slots.iter_mut().flatten() {
            if refs.contains(&slot.surface) {
                slot.last_use = clock;
            }
        }

        let mut refresh_mask = 0u8;
        for index in 0..SLOT_COUNT {
            if self.holds(index, current) {
                refresh_mask |= 1 << index;
            }
        }
        if refresh_mask == 0 {
            refresh_mask = 1 << self.victim(&refs);
        }
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if refresh_mask & (1 << index) != 0 {
                *slot = Some(Slot { surface: current, last_use: clock });
            }
        }
        SlotPlan { ref_slots, unknown_refs, refresh_mask }
    }

    /// The slot that a picture of a new surface replaces.
    fn victim(&self, refs: &[u64; 3]) -> usize {
        if let Some(empty) = self.slots.iter().position(Option::is_none) {
            return empty;
        }
        let filled = || self.slots.iter().enumerate().filter_map(|(i, slot)| slot.map(|s| (i, s)));
        let copies = |surface: u64| filled().filter(|(_, s)| s.surface == surface).count();
        // A picture that is in more than one slot stays in the decoder when one of the slots goes.
        if let Some((index, _)) = filled().filter(|(_, s)| copies(s.surface) > 1).min_by_key(|(_, s)| s.last_use) {
            return index;
        }
        let oldest = |skip_refs: bool| {
            filled().filter(|(_, s)| !(skip_refs && refs.contains(&s.surface))).min_by_key(|(_, s)| s.last_use)
        };
        oldest(true).or_else(|| oldest(false)).map_or(0, |(index, _)| index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_frame_fills_all_slots() {
        let mut slots = RefSlots::default();
        assert!(slots.is_empty());
        let plan = slots.key_frame(0xA000);
        assert_eq!(plan.refresh_mask, 0xFF);
        assert!((0..SLOT_COUNT).all(|i| slots.holds(i, 0xA000)));
    }

    #[test]
    fn new_surfaces_take_copies_first_and_references_are_found() {
        let mut slots = RefSlots::default();
        slots.key_frame(0xA000);
        // Frame 2 predicts from the key frame and goes to a new surface: it takes one of the 8 copies.
        let plan = slots.frame([0xA000; 3], 0xB000);
        assert_eq!((plan.unknown_refs, plan.refresh_mask.count_ones()), (0, 1));
        let slot_b = plan.first_refreshed();
        // Frame 3 predicts from frame 2 (last) and the key frame (golden, alt-ref).
        let plan = slots.frame([0xB000, 0xA000, 0xA000], 0xC000);
        assert_eq!(plan.ref_slots[0], slot_b);
        assert_ne!(plan.ref_slots[1], slot_b);
        assert_ne!(plan.first_refreshed(), slot_b);
        assert_eq!(plan.unknown_refs, 0);
    }

    #[test]
    fn a_surface_that_is_used_again_replaces_its_old_picture() {
        let mut slots = RefSlots::default();
        slots.key_frame(0xA000);
        let first = slots.frame([0xA000; 3], 0xB000);
        slots.frame([0xB000, 0xA000, 0xA000], 0xC000);
        // The SDK decodes into surface B again: the old picture of B is gone, its slot gets the new one.
        let again = slots.frame([0xC000, 0xA000, 0xA000], 0xB000);
        assert_eq!(again.refresh_mask, first.refresh_mask);
    }

    #[test]
    fn the_golden_reference_survives_many_frames() {
        let mut slots = RefSlots::default();
        slots.key_frame(0x1000);
        let mut last = 0x1000;
        // 40 frames on a pool of 10 surfaces; each predicts from the frame before and from the key frame.
        for n in 1..40u64 {
            let current = 0x2000 + (n % 10) * 0x1000;
            let plan = slots.frame([last, 0x1000, 0x1000], current);
            assert_eq!(plan.unknown_refs, 0, "frame {n}");
            assert_eq!(plan.refresh_mask.count_ones(), 1);
            last = current;
        }
    }

    #[test]
    fn unknown_references_are_counted() {
        let mut slots = RefSlots::default();
        let plan = slots.frame([0x1000, 0x2000, 0x3000], 0x4000);
        assert_eq!((plan.unknown_refs, plan.ref_slots, plan.refresh_mask), (3, [0; 3], 1));
    }
}
