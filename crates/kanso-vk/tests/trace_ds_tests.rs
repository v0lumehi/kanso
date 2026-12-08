//! Tests for the descriptor part of the Vulkan frame trace: arrays of buffers, the order of the dynamic
//! offsets, update templates, and a full table.

use kanso_vk::trace::{TraceCollector, TraceCpuView, TracePresentAction, VK_INDEX_TYPE_UINT16};
use kanso_vk::trace_ds::{DsTable, TrTplEntry, DS_SLOTS, TR_MAX_DS};

struct MemMapView<'a> {
    data: &'a [u8],
}

impl TraceCpuView for MemMapView<'_> {
    fn read_mapped(&self, _map_ptr: u64, rel_off: u64, out_len: usize) -> Option<&[u8]> {
        let s = rel_off as usize;
        let e = s.checked_add(out_len)?;
        self.data.get(s..e)
    }
}

#[test]
fn an_array_of_dynamic_buffers_gets_its_offsets_by_binding_then_element() {
    let mut tc = TraceCollector::new(true);
    assert!(matches!(tc.on_present(900), TracePresentAction::Started { .. }));
    let backing = [0u8; 4096];
    tc.alloc_mem(1, 4096, 0);
    tc.map_mem(1, 0, 4096, 0x1000);
    tc.create_buf(10, 4096, 0xFF);
    tc.bind_buf(10, 1, 0);
    // The game writes binding 1 first and the elements of binding 0 from the last to the first.
    tc.update_ds_elem(77, 1, 0, 8, 10, 0, 64);
    for elem in (0..4u8).rev() {
        tc.update_ds_elem(77, 0, elem, 8, 10, 0, 256);
    }
    tc.cmd_bind_ib(10, 0, VK_INDEX_TYPE_UINT16);
    tc.cmd_bind_ds(3, &[77], &[1024, 1280, 1536, 1792, 2100]);
    let view = MemMapView { data: &backing };
    tc.cmd_draw_indexed(&view, 3, 1, 0, 0, 0);
    let TracePresentAction::Finished { text, .. } = tc.on_present(901) else {
        panic!("expected Finished");
    };
    assert!(text.contains("DS[3].b0[0] ty=8 buf=a off=0 dyn=1024 rng=256 mod64=0"), "{text}");
    assert!(text.contains("DS[3].b0[3] ty=8 buf=a off=0 dyn=1792 rng=256 mod64=0"), "{text}");
    // 2100 is not a multiple of 64: the line says so.
    assert!(text.contains("DS[3].b1[0] ty=8 buf=a off=0 dyn=2100 rng=64 mod64=52"), "{text}");
    assert!(text.contains("ds_writes=5 by_template=0 copies=0 sets_replaced=0 no_slot=0"), "{text}");
}

#[test]
fn a_set_the_table_does_not_know_is_named_in_the_trace() {
    let mut tc = TraceCollector::new(true);
    assert!(matches!(tc.on_present(900), TracePresentAction::Started { .. }));
    tc.cmd_bind_ds(0, &[0x55], &[]);
    let view = MemMapView { data: &[0u8; 64] };
    tc.cmd_draw_indexed(&view, 3, 1, 0, 0, 0);
    let TracePresentAction::Finished { text, .. } = tc.on_present(901) else {
        panic!("expected Finished");
    };
    assert!(text.contains("DS[0] set=55 not in the table"), "{text}");
}

#[test]
fn a_template_keeps_only_its_buffer_entries() {
    let mut table = DsTable::default();
    let entries = [
        TrTplEntry { bind: 0, elem: 0, count: 4, dtype: 8, offset: 0, stride: 24 },
        // A combined image sampler: not a buffer.
        TrTplEntry { bind: 4, elem: 0, count: 1, dtype: 1, offset: 96, stride: 24 },
        TrTplEntry { bind: 3, elem: 0, count: 1, dtype: 6, offset: 120, stride: 24 },
    ];
    table.create_tpl(9, &entries);
    let t = table.tpl(9).expect("template kept");
    assert_eq!(t.cnt, 2);
    assert_eq!(t.entries[1].bind, 3);
    assert!(table.tpl(8).is_none());
    table.write_from_tpl(77, 0, 2, 8, 10, 512, 256);
    assert_eq!((table.writes, table.tpl_writes), (1, 1));
    let set = table.find(77).expect("set kept");
    assert_eq!((set.cnt, set.slots[0].elem, set.slots[0].off), (1, 2, 512));
    assert!(set.has_array());
}

#[test]
fn a_full_table_gives_the_oldest_place_to_a_new_set() {
    let mut table = DsTable::default();
    for ds in 1..=(TR_MAX_DS as u64 + 2) {
        table.write(ds, 0, 0, 6, 10, 0, 64);
    }
    assert_eq!(table.replaced, 2);
    assert!(table.find(1).is_none());
    assert!(table.find(2).is_none());
    assert!(table.find(3).is_some());
    assert!(table.find(TR_MAX_DS as u64 + 2).is_some());
    // A set has room for DS_SLOTS buffers; one more is counted and not kept.
    for elem in 0..=(DS_SLOTS as u8) {
        table.write(5, 1, elem, 6, 10, 0, 64);
    }
    assert_eq!(table.no_slot, 2);
}

#[test]
fn a_copy_gives_the_destination_the_buffers_of_the_source() {
    let mut t = DsTable::default();
    t.write(1, 0, 0, 6, 0xA, 0, 256);
    t.write(1, 0, 1, 6, 0xB, 256, 256);
    t.copy(1, 0, 0, 2, 0, 0, 4);
    let d = t.find(2).expect("the destination set");
    assert_eq!(d.cnt, 2);
    assert_eq!(t.copies, 2);
    let (slots, n) = d.ordered();
    assert_eq!((slots[0].buf, slots[1].buf, n), (0xA, 0xB, 2));
}

#[test]
fn the_span_of_matrix_indexes_covers_every_vertex() {
    let mut vb = Vec::new();
    for v in [[0u32, 3, 6], [21, 0, 0], [9, 12, 48]] {
        for x in v {
            vb.extend_from_slice(&x.to_le_bytes());
        }
    }
    assert_eq!(kanso_vk::trace_ds::u32x3_span(&vb, 12, 0, 3), Some((0, 48)));
    assert_eq!(kanso_vk::trace_ds::u32x3_span(&vb, 12, 0, 8), Some((0, 48)));
    assert_eq!(kanso_vk::trace_ds::u32x3_span(&vb[..8], 12, 0, 1), None);
}
