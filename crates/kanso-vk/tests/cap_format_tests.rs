//! Host tests for the batch capture file: container, tables and reader.

mod cmd_samples;

use cmd_samples::one_of_each;
use kanso_vk::cap_format::{
    section, CapError, CapFile, CapHeader, CapWriter, CAP_HEADER_LEN, CAP_TRAILER_LEN,
    INDEX_ENTRY_LEN, MEM_VIEW_GUEST, MEM_VIEW_MAPPED, SECTION_HEADER_LEN,
};
use kanso_vk::cap_read::CapBatch;
use kanso_vk::cap_tables::{
    decode_list, encode_list, global, pool_bits, tex_contents, tex_state, CapBinding, CapDeferred,
    CapGlobal, CapGpuRange, CapNote, CapPool, CapProgram, CapSampSlot, CapShader, CapTexSlot,
    CapTexture,
};
use kanso_vk::cmd_codec::{ByteSink, DecodeError};
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState};

/// A sink like the device's file sink: it holds at most `cap` bytes and then
/// "writes" them. `max_held` shows that the writer never needs more.
struct ChunkSink {
    file: Vec<u8>,
    chunk: Vec<u8>,
    cap: usize,
    max_held: usize,
    writes: usize,
}

impl ChunkSink {
    fn new(cap: usize) -> Self {
        Self {
            file: Vec::new(),
            chunk: Vec::with_capacity(cap),
            cap,
            max_held: 0,
            writes: 0,
        }
    }

    fn flush(&mut self) {
        if !self.chunk.is_empty() {
            self.file.extend_from_slice(&self.chunk);
            self.chunk.clear();
            self.writes += 1;
        }
    }
}

impl ByteSink for ChunkSink {
    fn put_bytes(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let n = (self.cap - self.chunk.len()).min(bytes.len());
            self.chunk.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            self.max_held = self.max_held.max(self.chunk.len());
            if self.chunk.len() == self.cap {
                self.flush();
            }
        }
    }
}

const HEADER: CapHeader = CapHeader {
    title_id: 0x0100_ABCD_1234_E000,
    frame: 4711,
    batch_seq: 99,
    cmdbuf_count: 2,
};

struct Sample {
    state: OvkReplayState,
    bufs: Vec<(u64, Vec<OvkCmd>)>,
    deferred: Vec<CapDeferred>,
    guest_mem: Vec<u8>,
    mapped_mem: Vec<u8>,
    textures: Vec<CapTexture>,
    programs: Vec<CapProgram>,
    shaders: Vec<CapShader>,
    spirv: Vec<u8>,
    tex_slots: Vec<CapTexSlot>,
    samp_slots: Vec<CapSampSlot>,
    pools: Vec<CapPool>,
    globals: Vec<CapGlobal>,
    gpu_written: Vec<CapGpuRange>,
    notes: Vec<CapNote>,
}

const GUEST_ADDR: u64 = 0xA_0000_1000;
const MAPPED_ADDR: u64 = 0xA_0000_8000;
const SHADER_KEY: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

fn sample() -> Sample {
    let mut state = OvkReplayState::new();
    state.num_colors = 1;
    state.colors[0] = 0x8000_1000;
    state.vb_addr[0] = GUEST_ADDR;
    state.vb_size[0] = 512;
    state.tex_bound[1][3] = true;
    state.tex_handle[1][3] = 300 | (40 << 32);

    let all = one_of_each();
    let (first, second) = all.split_at(all.len() / 2);
    let mut c1 = <[Vec<u8>; 6]>::default();
    c1[1] = vec![9; 48];

    Sample {
        state,
        bufs: vec![
            (0x4F56_4B00_0000_0007, first.to_vec()),
            (0x4F56_4B00_0000_0008, second.to_vec()),
        ],
        deferred: vec![CapDeferred {
            cmdbuf: 0,
            cmd: 21,
            ptr: 0x7F_1234_5000,
            skip: 2,
            entry_size: 16,
            data: (0u8..64).collect(),
        }],
        guest_mem: (0..5000u32).map(|i| (i * 7) as u8).collect(),
        mapped_mem: (0..300u32).map(|i| (i * 3 + 1) as u8).collect(),
        textures: vec![CapTexture {
            key: 0x8000_1000,
            target: 1,
            width: 256,
            height: 128,
            depth: 1,
            levels: 9,
            format: 0x25,
            samples: 0,
            flags: 0x8,
            stride: 0,
            has_packaged_layout: 1,
            packaged_block: 0x24,
            swizzle: [2, 3, 4, 5],
            depth_stencil_mode: 0,
            vk_format: 37,
            bpp: 4,
            state: tex_state::FINALIZED | tex_state::CONTENT_DIRTY,
            pool_key: 0x7000_0000,
            pool_offset: -1,
            storage_addr: GUEST_ADDR + 0x100,
            storage_len: 0x800,
            contents: tex_contents::GUEST,
        }],
        programs: vec![CapProgram {
            key: 0x80_1000,
            stage_count: 2,
            stage_types: [0, 1, 0, 0, 0, 0],
            hashes: [SHADER_KEY, [8; 8], [0; 8], [0; 8], [0; 8], [0; 8]],
            c1_data: c1,
        }],
        shaders: vec![CapShader {
            hash: SHADER_KEY,
            stage: 1,
            vk_stage: 0x10,
            push_const_size: 16,
            uses_c1: true,
            spirv_len: 20,
            bindings: vec![
                CapBinding {
                    set: 1,
                    binding: 4,
                    kind: 2,
                    writable: 0,
                    nvn_slot: -1,
                    size_bytes: 0,
                    is_texel_buf: true,
                    texel_storage: false,
                },
                CapBinding {
                    set: 1,
                    binding: 0,
                    kind: 0,
                    writable: 1,
                    nvn_slot: 5,
                    size_bytes: 256,
                    is_texel_buf: false,
                    texel_storage: true,
                },
            ],
        }],
        spirv: (0u8..20).collect(),
        tex_slots: vec![CapTexSlot {
            slot: 300,
            tex_key: 0x8000_1000,
            has_view: true,
            view_flags: 0x15,
            view_target: 1,
            min_level: 1,
            num_levels: 3,
            view_format: 0x26,
            min_layer: 2,
            num_layers: 4,
            view_swizzle: [5, 4, 3, 2],
            view_depth_stencil: 1,
        }],
        samp_slots: vec![CapSampSlot {
            slot: 40,
            has_sampler: true,
            min_filter: 4,
            mag_filter: 1,
            wrap_s: 1,
            wrap_t: 2,
            wrap_r: 3,
            compare_mode: 1,
            compare_func: 2,
            reduction: 0,
            lod_min: -1.5,
            lod_max: 1000.0,
            lod_bias: 0.25,
            max_anisotropy: 16.0,
            border: [0.0, 0.5, 1.0, f32::from_bits(0x7FC0_1234)],
        }],
        pools: vec![CapPool {
            key: 0x7000_0000,
            gpu_base: 0xA_0000_0000,
            size: 0x10_0000,
            flags: -3,
            bits: pool_bits::MAPPED | pool_bits::HAS_CPU,
        }],
        globals: vec![
            CapGlobal {
                key: global::DEPTH_MODE,
                value: 1,
            },
            CapGlobal {
                key: global::FLIP_Y,
                value: 1,
            },
        ],
        gpu_written: vec![CapGpuRange {
            addr: MAPPED_ADDR,
            len: 300,
        }],
        notes: vec![CapNote {
            text: "texture 0x1: contents left out".to_string(),
        }],
    }
}

/// Writes the sample in the order the loader uses. Memory goes in pieces,
/// as it does from guest memory.
fn write_sample<S: ByteSink + ?Sized>(out: &mut S, s: &Sample, extra: Option<(u32, &[u8])>) -> u64 {
    let mut w = CapWriter::begin(out, &HEADER);
    w.state(&s.state);
    for (i, (handle, cmds)) in s.bufs.iter().enumerate() {
        w.cmdbuf(i as u32, *handle, cmds);
    }
    w.table(section::DEFERRED, &s.deferred);
    if let Some((kind, payload)) = extra {
        w.section(kind, 7, payload);
    }
    w.table(section::GLOBALS, &s.globals);
    w.table(section::GPU_WRITTEN, &s.gpu_written);
    w.table(section::POOLS, &s.pools);
    w.table(section::TEX_SLOTS, &s.tex_slots);
    w.table(section::SAMP_SLOTS, &s.samp_slots);
    w.table(section::TEXTURES, &s.textures);
    w.table(section::PROGRAMS, &s.programs);
    w.begin_spirv(SHADER_KEY, s.spirv.len() as u64);
    w.put(&s.spirv);
    w.end_section();
    w.table(section::SHADERS, &s.shaders);
    w.begin_mem(MEM_VIEW_GUEST, GUEST_ADDR, s.guest_mem.len() as u64);
    for piece in s.guest_mem.chunks(777) {
        w.put(piece);
    }
    w.end_section();
    w.begin_mem(MEM_VIEW_MAPPED, MAPPED_ADDR, s.mapped_mem.len() as u64);
    w.put(&s.mapped_mem);
    w.end_section();
    w.table(section::NOTES, &s.notes);
    let (bytes, bad) = w.finish();
    assert_eq!(bad, 0);
    bytes
}

fn sample_file() -> (Sample, Vec<u8>) {
    let s = sample();
    let mut out = Vec::new();
    let bytes = write_sample(&mut out, &s, None);
    assert_eq!(bytes, out.len() as u64);
    (s, out)
}

fn assert_matches_sample(b: &CapBatch<'_>, s: &Sample) {
    assert_eq!(b.header, HEADER);
    assert_eq!(*b.state, s.state);
    assert_eq!(b.cmdbufs.len(), 2);
    for (got, want) in b.cmdbufs.iter().zip(&s.bufs) {
        assert_eq!(got.handle, want.0);
        assert_eq!(got.cmds, want.1);
    }
    assert_eq!(b.deferred, s.deferred);
    assert_eq!(b.textures, s.textures);
    assert_eq!(b.programs, s.programs);
    assert_eq!(b.shaders, s.shaders);
    assert_eq!(b.tex_slots.len(), 1);
    assert_eq!(b.tex_slots, s.tex_slots);
    // A NaN in the border color must keep its bits, so compare the bits.
    let bits = |v: &CapSampSlot| v.border.map(f32::to_bits);
    assert_eq!(bits(&b.samp_slots[0]), bits(&s.samp_slots[0]));
    assert_eq!(b.samp_slots[0].slot, 40);
    assert_eq!(b.samp_slots[0].lod_min, -1.5);
    assert_eq!(b.pools, s.pools);
    assert_eq!(b.globals, s.globals);
    assert_eq!(b.gpu_written, s.gpu_written);
    assert_eq!(b.notes, s.notes);
    assert_eq!(b.spirv_for(SHADER_KEY), Some(&s.spirv[..]));
    assert_eq!(b.spirv_for([0; 8]), None);
    assert_eq!(b.global(global::DEPTH_MODE), Some(1));
    assert_eq!(b.global(global::REMAP_NDC_Z), None);
    assert_eq!(b.deferred_for(0, 21).map(|d| d.skip), Some(2));
    assert!(b.deferred_for(1, 21).is_none());
}

#[test]
fn capture_round_trips_through_a_chunked_sink() {
    let s = sample();
    let mut sink = ChunkSink::new(64);
    let bytes = write_sample(&mut sink, &s, None);
    sink.flush();
    assert_eq!(bytes, sink.file.len() as u64);
    assert_eq!(sink.max_held, 64, "the sink never holds more than a chunk");
    assert!(sink.writes > 100, "the file went out in many chunks");

    // The chunked file is byte for byte the file a plain Vec gets.
    let (_, plain) = sample_file();
    assert_eq!(sink.file, plain);

    let b = CapBatch::read(&sink.file).expect("read");
    assert_matches_sample(&b, &s);
    assert_eq!(b.mem.len(), 2);
    assert_eq!(b.guest_mem(GUEST_ADDR, 5000), Some(&s.guest_mem[..]));
    assert_eq!(
        b.guest_mem(GUEST_ADDR + 100, 16),
        Some(&s.guest_mem[100..116])
    );
    assert_eq!(b.guest_mem(GUEST_ADDR + 4990, 11), None, "past the end");
    assert_eq!(b.guest_mem(GUEST_ADDR - 1, 2), None, "before the start");
    assert_eq!(b.guest_mem(MAPPED_ADDR, 4), None, "wrong view");
    assert_eq!(
        b.mem_at(MEM_VIEW_MAPPED, MAPPED_ADDR + 1, 299),
        Some(&s.mapped_mem[1..])
    );
    assert_eq!(b.mem_at(7, GUEST_ADDR, 1), None);
}

#[test]
fn index_lists_every_section_and_unknown_kinds_are_skipped() {
    let s = sample();
    let mut out = Vec::new();
    write_sample(&mut out, &s, Some((0x7777, b"from a later version")));
    let file = CapFile::parse(&out).expect("parse");
    let kinds: Vec<u32> = file.sections().iter().map(|x| x.kind).collect();
    assert_eq!(
        kinds,
        [1, 2, 2, 3, 0x7777, 12, 13, 11, 9, 10, 5, 6, 8, 7, 4, 4, 14]
    );
    let unknown = file.of_kind(0x7777).next().expect("unknown section");
    assert_eq!(unknown.param, 7);
    assert_eq!(file.payload(unknown), b"from a later version");
    // Sections are back to back from the header to the index.
    let mut at = CAP_HEADER_LEN as u64;
    for sec in file.sections() {
        assert_eq!(sec.offset, at);
        at += SECTION_HEADER_LEN as u64 + sec.len;
    }
    let index_len = SECTION_HEADER_LEN + file.sections().len() * INDEX_ENTRY_LEN;
    assert_eq!(at as usize + index_len + CAP_TRAILER_LEN, out.len());

    // The typed reader ignores the kind it does not know.
    let b = CapBatch::read(&out).expect("read");
    assert_matches_sample(&b, &s);

    // The same sections come from a walk without the index.
    let (scanned, complete) = CapFile::scan(&out).expect("scan");
    assert!(complete);
    assert_eq!(scanned.sections(), file.sections());
}

#[test]
fn every_truncation_is_an_error_and_never_a_panic() {
    let (s, out) = sample_file();
    let full = CapFile::parse(&out).expect("parse");
    for cut in 0..out.len() {
        let part = &out[..cut];
        let err = CapFile::parse(part).expect_err("a cut file must not parse");
        if cut < CAP_HEADER_LEN {
            assert!(
                matches!(err, CapError::Decode(DecodeError::UnexpectedEof { .. })),
                "cut {cut}: {err:?}"
            );
            assert!(CapFile::scan(part).is_err());
            continue;
        }
        // Past the header every cut is found by the trailer check or a
        // bounds check: no index entry can point into the trailer.
        assert!(
            matches!(
                err,
                CapError::NoTrailer | CapError::BadIndex { .. } | CapError::Decode(_)
            ),
            "cut {cut}: {err:?}"
        );
        assert!(CapBatch::read(part).is_err());

        // The walk gives exactly the sections that are complete.
        // It is complete as soon as the whole index section is there (only
        // the trailer is cut then).
        let (scanned, complete) = CapFile::scan(part).expect("scan");
        assert_eq!(complete, cut >= out.len() - CAP_TRAILER_LEN, "cut {cut}");
        let whole = full
            .sections()
            .iter()
            .filter(|x| x.offset + SECTION_HEADER_LEN as u64 + x.len <= cut as u64)
            .count();
        assert_eq!(scanned.sections(), &full.sections()[..whole], "cut {cut}");
    }

    // A capture that stopped in the memory part still gives the batch.
    let mem = full.of_kind(section::MEM).next().expect("mem section");
    let cut = mem.offset as usize + 100;
    let (scanned, complete) = CapFile::scan(&out[..cut]).expect("scan");
    assert!(!complete);
    let b = CapBatch::from_file(&scanned).expect("partial batch");
    assert_eq!(b.cmdbufs[1].cmds, s.bufs[1].1);
    assert_eq!(b.textures, s.textures);
    assert!(b.mem.is_empty() && b.notes.is_empty());

    // Without the state section there is no batch.
    let state = full.of_kind(section::STATE).next().expect("state");
    let (scanned, _) = CapFile::scan(&out[..state.offset as usize + 5]).expect("scan");
    assert_eq!(
        CapBatch::from_file(&scanned).err(),
        Some(CapError::MissingSection(section::STATE))
    );
}

#[test]
fn bad_header_is_rejected() {
    let (_, good) = sample_file();
    let patched = |at: usize, v: u8| {
        let mut b = good.clone();
        b[at] = v;
        b
    };
    assert_eq!(
        CapFile::parse(&patched(0, b'X')).err(),
        Some(CapError::Decode(DecodeError::BadMagic { found: *b"XVKP" }))
    );
    assert_eq!(
        CapFile::parse(&patched(4, 2)).err(),
        Some(CapError::Decode(DecodeError::UnsupportedVersion(2)))
    );
    assert_eq!(
        CapFile::scan(&patched(6, 1)).err(),
        Some(CapError::Decode(DecodeError::BadFlags(1)))
    );
    assert_eq!(
        CapFile::parse(&[]).err().map(|e| e.to_string()).is_some(),
        true
    );
}

#[test]
fn damaged_index_and_trailer_give_named_errors() {
    let (_, good) = sample_file();
    let n = good.len();
    let index_offset = u64::from_le_bytes(good[n - 16..n - 8].try_into().unwrap());
    let count = u32::from_le_bytes(good[n - 8..n - 4].try_into().unwrap());
    let put = |at: usize, bytes: &[u8]| {
        let mut b = good.clone();
        b[at..at + bytes.len()].copy_from_slice(bytes);
        b
    };

    assert_eq!(
        CapFile::parse(&put(n - 1, b"X")).err(),
        Some(CapError::NoTrailer)
    );
    // The trailer points outside the file, into the header, or at a
    // section that is not the index.
    for bad in [n as u64 * 2, 8, CAP_HEADER_LEN as u64, u64::MAX] {
        assert_eq!(
            CapFile::parse(&put(n - 16, &bad.to_le_bytes())).err(),
            Some(CapError::BadIndex { offset: bad })
        );
    }
    let len = count as u64 * INDEX_ENTRY_LEN as u64;
    assert_eq!(
        CapFile::parse(&put(n - 8, &(count - 1).to_le_bytes())).err(),
        Some(CapError::IndexLength {
            entries: count - 1,
            payload_len: len
        })
    );

    // First index entry: kind at +0, offset at +8, length at +16.
    let entry0 = index_offset as usize + SECTION_HEADER_LEN;
    let err = CapFile::parse(&put(entry0 + 8, &index_offset.to_le_bytes())).err();
    assert!(
        matches!(err, Some(CapError::SectionOutOfRange { kind: 1, .. })),
        "{err:?}"
    );
    let err = CapFile::parse(&put(entry0 + 16, &u64::MAX.to_le_bytes())).err();
    assert!(
        matches!(err, Some(CapError::SectionOutOfRange { .. })),
        "{err:?}"
    );
    assert_eq!(
        CapFile::parse(&put(entry0, &9u32.to_le_bytes())).err(),
        Some(CapError::IndexMismatch {
            kind: 9,
            offset: CAP_HEADER_LEN as u64
        })
    );
    for e in [
        CapError::NoTrailer,
        CapError::BadIndex { offset: 1 },
        CapError::MissingSection(1),
    ] {
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn writer_keeps_the_framing_when_a_payload_has_the_wrong_length() {
    let mut out = Vec::new();
    let mut w = CapWriter::begin(&mut out, &HEADER);
    w.state(&OvkReplayState::new());
    // Too short: filled with zero bytes.
    w.begin_section(0x100, 0, 10);
    w.put(&[1, 2, 3, 4]);
    assert_eq!(w.section_left(), 6);
    w.end_section();
    // Too long: the rest is dropped.
    w.begin_section(0x101, 0, 3);
    w.put(&[9, 9, 9, 9, 9]);
    // A new section ends the open one.
    w.begin_section(0x102, 5, 2);
    w.section(0x103, 0, b"ok");
    assert_eq!(w.section_count(), 5);
    let (bytes, bad) = w.finish();
    assert_eq!(bytes, out.len() as u64);
    assert_eq!(bad, 3);

    let file = CapFile::parse(&out).expect("parse");
    let payload = |kind| file.first(kind).expect("section");
    assert_eq!(payload(0x100), [1, 2, 3, 4, 0, 0, 0, 0, 0, 0]);
    assert_eq!(payload(0x101), [9, 9, 9]);
    assert_eq!(payload(0x102), [0, 0]);
    assert_eq!(payload(0x103), b"ok");
    assert_eq!(
        file.first(0x104).err(),
        Some(CapError::MissingSection(0x104))
    );
}

#[test]
fn table_payloads_reject_truncation_and_trailing_bytes() {
    let s = sample();
    let payload = encode_list(&s.shaders);
    assert_eq!(decode_list::<CapShader>(&payload).as_ref(), Ok(&s.shaders));
    for cut in 0..payload.len() {
        assert!(
            matches!(
                decode_list::<CapShader>(&payload[..cut]),
                Err(DecodeError::UnexpectedEof { .. })
            ),
            "cut {cut}"
        );
    }
    let mut long = payload.clone();
    long.push(0);
    assert_eq!(
        decode_list::<CapShader>(&long),
        Err(DecodeError::TrailingBytes(1))
    );
    // A count that the payload cannot hold does not make a huge allocation.
    let mut lying = encode_list::<CapPool>(&[]);
    lying[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_list::<CapPool>(&lying).is_err());
    // A bool byte other than 0 or 1 is an error, as in the command codec.
    let mut slots = encode_list(&s.tex_slots);
    slots[4 + 4 + 8] = 2;
    assert_eq!(
        decode_list::<CapTexSlot>(&slots),
        Err(DecodeError::BadBool(2))
    );
    // Programs carry byte blobs; an empty list is four zero bytes.
    let programs = encode_list(&s.programs);
    assert_eq!(decode_list::<CapProgram>(&programs), Ok(s.programs));
    assert_eq!(encode_list::<CapNote>(&[]), [0, 0, 0, 0]);
}
