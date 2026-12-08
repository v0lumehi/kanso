//! H.264 against a real decoder: `ffmpeg` (Homebrew, with libx264) encodes a clip; the test reads its SPS
//! and PPS like the SDK does, fills the picture info of NVDEC with their values, sends each picture
//! through the engine (which writes SPS and PPS again), and lets `ffmpeg` decode what the engine made. The
//! pictures must be the same as those of the original clip.
//!
//! The tests need the external tool, so they are ignored by default:
//! `cargo test -p kanso-nvdrv --test nvdec_h264_ffmpeg -- --ignored`

mod nvdec_common;

use kanso_nvdrv::nvdec::annexb::nal_units;
use kanso_nvdrv::nvdec::regs;
use nvdec_common::h264_sdk::{first_mb, H264Sdk};
use nvdec_common::{ffmpeg, frame_md5s, work_dir, Rig};

const PIC_INFO_AT: u64 = 0x10_0000;
const BITSTREAM_AT: u64 = 0x20_0000;
const OFFSETS_AT: u64 = 0x30_0000;

/// How the test hands the slices to the engine.
#[derive(Clone, Copy, PartialEq)]
enum Form {
    /// With a start code before each slice.
    StartCodes,
    /// Without start codes; the slice offsets buffer says where each slice begins.
    Offsets,
}

/// Encodes a clip with `encoder_args`, runs it through the engine, compares the pictures. `in_order`: the
/// stream has no B-frames, so the decode order is the display order.
fn round_trip(name: &str, form: Form, in_order: bool, encoder_args: &[&str]) -> H264Sdk {
    let dir = work_dir(name);
    let original = dir.join("original.h264");
    let mut args = vec!["-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30", "-frames:v", "40", "-pix_fmt", "yuv420p"];
    args.extend_from_slice(&["-c:v", "libx264", "-threads", "1"]);
    args.extend_from_slice(encoder_args);
    args.extend_from_slice(&["-f", "h264", original.to_str().unwrap()]);
    ffmpeg(&args);
    let expected = frame_md5s(&original, "h264");
    assert_eq!(expected.len(), 40);

    // The access units: the slices of each picture.
    let stream = std::fs::read(&original).unwrap();
    let mut sdk = H264Sdk::default();
    let mut pps_ids = Vec::new();
    let mut pictures: Vec<Vec<&[u8]>> = Vec::new();
    for nal in nal_units(&stream) {
        // A NAL unit ends before the next start code; with a 4 byte start code one zero byte is left.
        let nal = if nal.last() == Some(&0) { &nal[..nal.len() - 1] } else { nal };
        match nal[0] & 0x1F {
            7 => sdk.sps(nal),
            8 => pps_ids.push(sdk.pps(nal)),
            1 | 5 => {
                if first_mb(nal) == 0 {
                    pictures.push(Vec::new());
                }
                pictures.last_mut().unwrap().push(nal);
            }
            _ => {}
        }
    }
    assert_eq!(pictures.len(), 40);
    assert!(!sdk.cropped, "the engine does not crop; the clip must have whole macroblocks");

    let mut rig = Rig::default();
    rig.write(regs::SET_APPLICATION_ID, 3);
    for index in 0..17 {
        rig.luma(index, 0x1000_0000 + u64::from(index) * 0x10_0000);
    }
    for (n, slices) in pictures.iter().enumerate() {
        let mut bitstream = Vec::new();
        let mut offsets = Vec::new();
        for slice in slices {
            offsets.extend_from_slice(&(bitstream.len() as u32).to_le_bytes());
            if form == Form::StartCodes {
                bitstream.extend_from_slice(&[0, 0, 1]);
            }
            bitstream.extend_from_slice(slice);
        }
        let output_index = (n % 17) as u32;
        let info = sdk.picture(bitstream.len() as u32, slices.len() as u32, output_index);
        rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, info.encode());
        rig.buffer(regs::SET_IN_BUF_BASE_OFFSET, BITSTREAM_AT, bitstream);
        rig.buffer(regs::SET_SLICE_OFFSETS_BUF_OFFSET, OFFSETS_AT, offsets);
        rig.execute();
        assert!(rig.frames.get(0x1000_0000 + u64::from(output_index) * 0x10_0000).is_some());
    }
    assert_eq!(rig.host.logs, [""; 0]);
    assert_eq!(rig.host.decoded.len(), 40);

    let rebuilt = dir.join("rebuilt.h264");
    let all: Vec<u8> = rig.host.decoded.iter().flat_map(|(_, data)| data.clone()).collect();
    std::fs::write(&rebuilt, all).unwrap();
    let got = frame_md5s(&rebuilt, "h264");
    if in_order {
        assert_eq!(got, expected, "the pictures of the rebuilt stream differ from the original");
    } else {
        // KNOWN LIMIT. The SPS of the engine says "no reordering", so that the decoder gives each picture
        // in the call that decodes it. FFmpeg then drops a picture whose display position is before a
        // picture that it gave already (a B-frame). The pictures that come out must be right; the count
        // shows how many are lost. See the note in `h264::write_vui`.
        assert!(got.iter().all(|md5| expected.contains(md5)), "a picture of the rebuilt stream is wrong");
        assert!(got.len() < expected.len(), "FFmpeg keeps reordered pictures now: make this an exact check");
        println!("{name}: {} of {} pictures come out", got.len(), expected.len());
    }
    let _ = std::fs::remove_dir_all(&dir);
    sdk
}

/// Baseline profile (CAVLC, no B-frames), like the "baseline profile level 3.0" of the video library.
#[test]
#[ignore = "needs ffmpeg with libx264"]
fn baseline_stream() {
    let sdk = round_trip("baseline", Form::StartCodes, true, &["-profile:v", "baseline", "-level", "3.0"]);
    assert_eq!(sdk.profile, 66);
}

/// Main profile: CABAC, B-frames, weighted prediction, several reference frames. B-frames are a known
/// limit (see `round_trip`): the pictures that come out are right, the reordered ones are lost.
#[test]
#[ignore = "needs ffmpeg with libx264"]
fn main_stream_with_b_frames() {
    let args = ["-profile:v", "main", "-level", "3.0", "-bf", "3", "-refs", "4"];
    let sdk = round_trip("main", Form::StartCodes, false, &args);
    assert_eq!(sdk.profile, 77);
}

/// High profile: 8x8 transform and scaling lists that are not flat; three slices per picture.
#[test]
#[ignore = "needs ffmpeg with libx264"]
fn high_stream_with_scaling_lists_and_slices() {
    let cqm4: Vec<String> = (0..16).map(|i| (12 + i * 3).to_string()).collect();
    let cqm8: Vec<String> = (0..64).map(|i| (10 + i).to_string()).collect();
    let params = format!("slices=3:8x8dct=1:cqm4={}:cqm8={}", cqm4.join(","), cqm8.join(","));
    let args = ["-profile:v", "high", "-bf", "0", "-x264-params", &params];
    let sdk = round_trip("high", Form::StartCodes, true, &args);
    assert!(sdk.has_scaling_lists, "the clip has no scaling lists");
}

/// Slices without start codes: the engine splits them with the slice offsets buffer.
#[test]
#[ignore = "needs ffmpeg with libx264"]
fn slices_without_start_codes() {
    let args = ["-profile:v", "main", "-bf", "0", "-x264-params", "slices=4"];
    round_trip("offsets", Form::Offsets, true, &args);
}
