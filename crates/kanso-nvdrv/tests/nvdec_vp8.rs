//! VP8 through the engine, and the codecs that the engine does not decode.

mod nvdec_common;

use kanso_nvdrv::nvdec::regs;
use kanso_nvdrv::nvdec::vp8::Vp8PicInfo;
use kanso_nvdrv::video::Codec;
use nvdec_common::Rig;

const PIC_INFO_AT: u64 = 0x10_0000;
const BITSTREAM_AT: u64 = 0x20_0000;
const CURRENT_LUMA: u64 = 0x1300_0000;

/// Stand-in for the frame after its tag (the first partition).
const BODY: [u8; 5] = [0x01, 0x02, 0x03, 0x04, 0x05];

fn rig(codec_id: u32, info: Vec<u8>, bitstream: Vec<u8>) -> Rig {
    let mut rig = Rig::default();
    rig.write(regs::SET_APPLICATION_ID, codec_id);
    rig.luma(3, CURRENT_LUMA);
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, info);
    rig.buffer(regs::SET_IN_BUF_BASE_OFFSET, BITSTREAM_AT, bitstream);
    rig
}

fn key_frame() -> Vp8PicInfo {
    Vp8PicInfo {
        width: 640,
        height: 360,
        key_frame: true,
        version: 0,
        first_part_size: 0x1234,
        stream_len: BODY.len() as u32,
    }
}

#[test]
fn a_frame_without_tag_gets_its_tag_back() {
    let mut rig = rig(5, key_frame().encode(), BODY.to_vec());
    rig.host.trace = true;
    rig.execute();
    // The tag (see the test of `frame_tag` in the engine), then the frame.
    let expected = [&[0x90, 0x46, 0x02, 0x9D, 0x01, 0x2A, 0x80, 0x02, 0x68, 0x01][..], &BODY].concat();
    assert_eq!(rig.host.decoded, [(Codec::Vp8, expected.clone())]);
    assert!(rig.frames.get(CURRENT_LUMA).is_some());
    assert_eq!(rig.host.logs.len(), 2, "{:?}", rig.host.logs);
    assert!(rig.host.logs[0].contains("without tag"));
    assert!(rig.host.logs[1].contains("vp8 key frame 640x360"), "{:?}", rig.host.logs);
    assert_eq!(rig.host.dump("nvdec_0_vp8.bin"), Some(&expected[..]));
    assert_eq!(rig.host.dump("nvdec_0_bitstream.bin"), Some(&BODY[..]));
    assert_eq!(rig.host.dump("nvdec_0_picinfo.bin").map(<[u8]>::len), Some(0xC0));
}

#[test]
fn a_complete_frame_is_passed_on_unchanged() {
    let frame = [&key_frame().frame_tag()[..], &BODY].concat();
    let info = Vp8PicInfo { stream_len: frame.len() as u32, ..key_frame() };
    let mut rig = rig(5, info.encode(), frame.clone());
    rig.execute();
    rig.execute();
    assert_eq!(rig.host.decoded, [(Codec::Vp8, frame.clone()), (Codec::Vp8, frame)]);
    assert_eq!(rig.host.logs.len(), 1, "the form is logged once: {:?}", rig.host.logs);
    assert!(rig.host.logs[0].contains("complete frames"));
    assert!(rig.host.dumps.is_empty());
}

#[test]
fn other_codecs_are_named_once_and_dumped_with_the_trace() {
    let mut rig = rig(7, vec![0x11; 0x400], vec![0x22; 0x800]);
    for _ in 0..3 {
        rig.execute();
    }
    assert_eq!(rig.host.logs.len(), 1, "{:?}", rig.host.logs);
    assert!(rig.host.logs[0].contains("id 7") && rig.host.logs[0].contains("not supported"), "{:?}", rig.host.logs);
    assert!(rig.host.decoded.is_empty() && rig.host.dumps.is_empty() && rig.frames.is_empty());

    // Another codec gets its own line. The sizes of the buffers are not known: the dumps hold what can be read.
    rig.write(regs::SET_APPLICATION_ID, 1);
    rig.host.trace = true;
    rig.execute();
    assert_eq!(rig.host.logs.len(), 2, "{:?}", rig.host.logs);
    assert!(rig.host.logs[1].contains("id 1"));
    assert_eq!(rig.host.dump("nvdec_3_picinfo.bin"), Some(&[0x11; 0x400][..]));
    assert_eq!(rig.host.dump("nvdec_3_bitstream.bin"), Some(&[0x22; 0x800][..]));
    // An id that is no codec at all.
    rig.write(regs::SET_APPLICATION_ID, 0xFFFF_FFFF);
    rig.execute();
    assert!(rig.host.decoded.is_empty());
}
