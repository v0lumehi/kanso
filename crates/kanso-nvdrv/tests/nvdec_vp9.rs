//! VP9 through the engine: the registers and buffers that a game sets, what the decoder gets for them,
//! and where the picture goes. The check of the rebuilt frames against a real decoder is in
//! `nvdec_vp9_ffmpeg.rs`.

mod nvdec_common;

use kanso_nvdrv::nvdec::regs;
use kanso_nvdrv::nvdec::vp9::defaults::DEFAULT_PROBS;
use kanso_nvdrv::nvdec::vp9::header::hidden_marker_frame;
use kanso_nvdrv::nvdec::vp9::picinfo::{FrameSize, Vp9PicInfo};
use kanso_nvdrv::nvdec::vp9::COUNTERS_SIZE;
use kanso_nvdrv::video::Codec;
use nvdec_common::Rig;

const PIC_INFO_AT: u64 = 0x10_0000;
const BITSTREAM_AT: u64 = 0x20_0000;
const PROBS_AT: u64 = 0x30_0000;
const COUNTERS_AT: u64 = 0x40_0000;
/// The luma planes of the surfaces: index 0 to 2 are the references, 3 is the picture to decode.
const SURFACE: [u64; 4] = [0x1000_0000, 0x1100_0000, 0x1200_0000, 0x1300_0000];

/// Stand-in for tile data: its first byte is below 0x80, as that of real tile data.
const TILES: [u8; 6] = [0x00, 0x00, 0x00, 0x02, 0x5A, 0xA5];

fn info(key_frame: bool) -> Vp9PicInfo {
    let size = FrameSize { width: 64, height: 64 };
    Vp9PicInfo {
        stream_len: TILES.len() as u32,
        size,
        ref_sizes: [size; 3],
        key_frame,
        last_show_frame: true,
        base_q_idx: 40,
        tx_mode: 4,
        ..Vp9PicInfo::default()
    }
}

/// A rig with the buffers of a VP9 picture; `current` is the surface that gets the picture.
fn rig() -> Rig {
    let mut rig = Rig::default();
    rig.write(regs::SET_APPLICATION_ID, 9);
    rig.buffer(regs::SET_IN_BUF_BASE_OFFSET, BITSTREAM_AT, TILES.to_vec());
    rig.buffer(regs::VP9_SET_PROB_TAB_BUF_OFFSET, PROBS_AT, DEFAULT_PROBS.encode());
    rig.buffer(regs::VP9_SET_CTX_COUNTER_BUF_OFFSET, COUNTERS_AT, vec![0xEE; COUNTERS_SIZE + 16]);
    rig
}

fn submit(rig: &mut Rig, info: &Vp9PicInfo, surfaces: [u64; 4]) {
    for (index, iova) in surfaces.into_iter().enumerate() {
        rig.luma(index as u32, iova);
    }
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, info.encode());
    rig.execute();
}

#[test]
fn tile_data_gets_new_headers_and_the_picture_goes_to_the_current_surface() {
    let mut rig = rig();
    rig.host.trace = true;
    submit(&mut rig, &info(true), SURFACE);

    assert_eq!(rig.host.decoded.len(), 1);
    let (codec, frame) = &rig.host.decoded[0];
    assert_eq!(*codec, Codec::Vp9);
    // Frame marker, profile 0, key frame, shown; the sync code; BT.601, 64x64 (63 in 16 bits, twice).
    assert_eq!(frame[..8], [0x82, 0x49, 0x83, 0x42, 0x20, 0x03, 0xF0, 0x03]);
    assert_eq!(frame[8] & 0xF0, 0xF0);
    assert!(frame.ends_with(&TILES), "the tile data follows the headers unchanged");
    assert_eq!(rig.frames.len(), 1);
    assert!(rig.frames.get(SURFACE[3]).is_some());

    // The log says which path is taken, then one line per frame.
    assert_eq!(rig.host.logs.len(), 2, "{:?}", rig.host.logs);
    assert!(rig.host.logs[0].contains("tile data"), "{:?}", rig.host.logs);
    for part in ["frame 0", "vp9 key frame 64x64", "16x16"] {
        assert!(rig.host.logs[1].contains(part), "{part:?} is not in {:?}", rig.host.logs[1]);
    }
    assert_eq!(rig.host.dump("nvdec_0_vp9.bin"), Some(&frame[..]));
    assert_eq!(rig.host.dump("nvdec_0_bitstream.bin"), Some(&TILES[..]));
    assert_eq!(rig.host.dump("nvdec_0_picinfo.bin").map(<[u8]>::len), Some(0x100));
    assert_eq!(rig.host.dump("nvdec_0_probs.bin").map(<[u8]>::len), Some(0xEA0));

    // The symbol counts are zero, so the SDK leaves its probabilities as they are.
    let counters = &rig.host.buffers[&COUNTERS_AT];
    assert!(counters[..COUNTERS_SIZE].iter().all(|&b| b == 0));
    assert!(counters[COUNTERS_SIZE..].iter().all(|&b| b == 0xEE), "nothing is written past the counters");
}

#[test]
fn without_trace_only_the_path_is_logged() {
    let mut rig = rig();
    submit(&mut rig, &info(true), SURFACE);
    submit(&mut rig, &info(false), [SURFACE[3], SURFACE[3], SURFACE[3], SURFACE[0]]);
    assert_eq!(rig.host.logs.len(), 1, "{:?}", rig.host.logs);
    assert!(rig.host.dumps.is_empty());
    assert_eq!(rig.host.decoded.len(), 2);
    assert!(rig.frames.get(SURFACE[0]).is_some() && rig.frames.get(SURFACE[3]).is_some());
    // An inter frame: frame marker, not a key frame, shown.
    assert_eq!(rig.host.decoded[1].1[0], 0x86);
}

/// The header of an intra-only frame cannot show it, so a second frame of one byte shows its slot.
#[test]
fn an_intra_only_frame_is_shown_by_a_second_frame() {
    let mut rig = rig();
    submit(&mut rig, &info(true), SURFACE);
    let mut calls = 0;
    rig.host.decoder = Box::new(move |_, data| {
        calls += 1;
        // The decoder gives no picture for the hidden frame itself.
        Ok((calls != 1).then(|| kanso_nvdrv::video::DecodedFrame { width: data.len() as u32, ..Default::default() }))
    });
    let intra_only = Vp9PicInfo { intra_only: true, ..info(false) };
    submit(&mut rig, &intra_only, [SURFACE[3], SURFACE[3], SURFACE[3], SURFACE[1]]);

    assert_eq!(rig.host.decoded.len(), 3);
    assert_eq!(rig.host.decoded[1].1[0], 0x84, "frame marker, not a key frame, not shown");
    let show = &rig.host.decoded[2].1;
    assert_eq!((show.len(), show[0] & 0xF8), (1, 0x88), "show_existing_frame");
    assert_eq!(rig.frames.get(SURFACE[1]).map(|f| f.width), Some(1));
}

/// After a frame that the stream did not show, the decoder must not predict motion vectors from the frame
/// before. A small hidden frame tells it so.
#[test]
fn a_marker_frame_follows_a_frame_that_was_not_shown() {
    let mut rig = rig();
    submit(&mut rig, &info(true), SURFACE);
    let after_hidden = Vp9PicInfo { last_show_frame: false, ..info(false) };
    submit(&mut rig, &after_hidden, [SURFACE[3], SURFACE[3], SURFACE[3], SURFACE[0]]);
    assert_eq!(rig.host.decoded.len(), 3);
    assert_eq!(rig.host.decoded[1].1, hidden_marker_frame(64, 64));
    assert_eq!(rig.host.decoded[2].1[0], 0x86);
    assert!(rig.host.logs.iter().all(|l| !l.contains("refused")), "{:?}", rig.host.logs);

    // Not for a frame in error resilient mode: it never predicts from the frame before.
    let mut rig = self::rig();
    submit(&mut rig, &info(true), SURFACE);
    let resilient = Vp9PicInfo { error_resilient: true, ..after_hidden };
    submit(&mut rig, &resilient, [SURFACE[3], SURFACE[3], SURFACE[3], SURFACE[0]]);
    assert_eq!(rig.host.decoded.len(), 2);
}

/// A bitstream buffer that holds the whole frame goes to the decoder as it is.
#[test]
fn a_complete_frame_is_passed_on_unchanged() {
    // A key frame header: marker, sync code, BT.709, 64x64.
    let frame = vec![0x82, 0x49, 0x83, 0x42, 0x40, 0x03, 0xF0, 0x03, 0xF0, 0x00, 0x11, 0x22];
    let mut rig = rig();
    rig.buffer(regs::SET_IN_BUF_BASE_OFFSET, BITSTREAM_AT, frame.clone());
    submit(&mut rig, &Vp9PicInfo { stream_len: frame.len() as u32, ..info(true) }, SURFACE);
    assert_eq!(rig.host.decoded, [(Codec::Vp9, frame)]);
    assert!(rig.frames.get(SURFACE[3]).is_some());
    assert_eq!(rig.host.logs.len(), 1);
    assert!(rig.host.logs[0].contains("complete frames"), "{:?}", rig.host.logs);
}

#[test]
fn failures_are_logged_a_few_times_only() {
    // No probabilities.
    let mut rig = rig();
    rig.write(regs::VP9_SET_PROB_TAB_BUF_OFFSET, 0);
    for _ in 0..20 {
        submit(&mut rig, &info(true), SURFACE);
    }
    assert!(rig.host.decoded.is_empty() && rig.frames.is_empty());
    assert_eq!(rig.host.logs.iter().filter(|l| l.contains("probabilities")).count(), 4, "{:?}", rig.host.logs);

    // A size of zero, a picture without surface register, a picture info of noise: no panic.
    let mut rig = self::rig();
    submit(&mut rig, &Vp9PicInfo { size: FrameSize::default(), ..info(true) }, SURFACE);
    assert!(rig.host.decoded.is_empty());
    submit(&mut rig, &info(true), [0; 4]);
    assert!(rig.frames.is_empty());
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, vec![0xFF; 0x100]);
    rig.execute();
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, vec![0xFF; 0x40]);
    rig.execute();
}

#[test]
fn async_submit_evicts_stale_frame_and_preserves_marker_harvested_frame() {
    use kanso_nvdrv::engine::{Engine, EngineHost, FrameStore};
    use kanso_nvdrv::nvdec::Nvdec;
    use kanso_nvdrv::video::{DecodeError, DecodedFrame};
    use nvdec_common::FakeHost;

    struct AsyncHost {
        inner: FakeHost,
        next_submit: Option<(u64, DecodedFrame)>,
        recycled: usize,
    }

    impl EngineHost for AsyncHost {
        fn read(&mut self, iova: u64, out: &mut [u8]) -> bool {
            self.inner.read(iova, out)
        }
        fn write(&mut self, iova: u64, data: &[u8]) -> bool {
            self.inner.write(iova, data)
        }
        fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
            self.inner.decode(codec, data)
        }
        fn submit_decode(
            &mut self,
            codec: Codec,
            data: &[u8],
            _tag: u64,
        ) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
            self.inner.decoded.push((codec, data.to_vec()));
            Ok(self.next_submit.take())
        }
        fn recycle_frame(&mut self, _frame: DecodedFrame) {
            self.recycled += 1;
        }
        fn log(&mut self, args: std::fmt::Arguments<'_>) {
            self.inner.log(args);
        }
        fn trace(&self) -> bool {
            self.inner.trace()
        }
        fn dump(&mut self, name: &str, data: &[u8]) {
            EngineHost::dump(&mut self.inner, name, data);
        }
    }

    fn exec(
        nvdec: &mut Nvdec,
        host: &mut AsyncHost,
        frames: &mut FrameStore,
        info: &Vp9PicInfo,
        surfaces: [u64; 4],
    ) {
        host.inner.buffers.insert(PIC_INFO_AT, info.encode());
        for (method, val) in [
            (regs::SET_APPLICATION_ID, 9),
            (regs::SET_IN_BUF_BASE_OFFSET, (BITSTREAM_AT >> 8) as u32),
            (regs::VP9_SET_PROB_TAB_BUF_OFFSET, (PROBS_AT >> 8) as u32),
            (regs::VP9_SET_CTX_COUNTER_BUF_OFFSET, (COUNTERS_AT >> 8) as u32),
            (regs::SET_DRV_PIC_SETUP_OFFSET, (PIC_INFO_AT >> 8) as u32),
        ] {
            nvdec.write_method(method, val, host, frames);
        }
        for (i, iova) in surfaces.into_iter().enumerate() {
            nvdec.write_method(regs::SET_PICTURE_LUMA_OFFSET0 + i as u32, (iova >> 8) as u32, host, frames);
        }
        nvdec.write_method(regs::EXECUTE, 1, host, frames);
    }

    let mut nvdec = Nvdec::default();
    let mut frames = FrameStore::default();
    let mut host = AsyncHost {
        inner: FakeHost::default(),
        next_submit: None,
        recycled: 0,
    };
    host.inner.buffers.insert(BITSTREAM_AT, TILES.to_vec());
    host.inner.buffers.insert(PROBS_AT, DEFAULT_PROBS.encode());
    host.inner.buffers.insert(COUNTERS_AT, vec![0; COUNTERS_SIZE + 16]);

    // Pre-populate a stale frame at SURFACE[3] from an earlier video.
    frames.insert(SURFACE[3], DecodedFrame { width: 32, height: 32, ..DecodedFrame::default() });

    // Async submit must evict the stale SURFACE[3] frame immediately so VIC won't reuse it.
    exec(&mut nvdec, &mut host, &mut frames, &info(true), SURFACE);
    assert!(frames.get(SURFACE[3]).is_none());
    assert_eq!(host.recycled, 1);

    // Next submit triggers `hidden_marker_frame`; returning the finished SURFACE[3] frame from
    // `submit_hidden` must retain it in `FrameStore`.
    host.next_submit = Some((SURFACE[3], DecodedFrame { width: 64, height: 64, ..DecodedFrame::default() }));
    let after_hidden = Vp9PicInfo { last_show_frame: false, ..info(false) };
    exec(&mut nvdec, &mut host, &mut frames, &after_hidden, [SURFACE[3], SURFACE[3], SURFACE[3], SURFACE[0]]);
    assert_eq!(frames.get(SURFACE[3]).map(|f| f.width), Some(64));
}
