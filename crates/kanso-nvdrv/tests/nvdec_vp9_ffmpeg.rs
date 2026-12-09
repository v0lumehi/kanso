//! VP9 against a real decoder: `ffmpeg` (Homebrew, with libvpx) encodes a clip; the test takes each frame
//! apart like the SDK does (picture info, probability buffer, tile data, surfaces; see
//! `nvdec_common::vp9_sdk`), sends that through the NVDEC engine, and lets `ffmpeg` decode the frames that
//! the engine made. The pictures must be the same, bit for bit, as those of the original clip.
//!
//! The tests need the external tool, so they are ignored by default:
//! `cargo test -p kanso-nvdrv --test nvdec_vp9_ffmpeg -- --ignored`

mod nvdec_common;

use std::collections::HashMap;
use std::path::Path;

use kanso_nvdrv::nvdec::regs;
use kanso_nvdrv::video::DecodedFrame;
use nvdec_common::vp9_sdk::{split_superframe, Step, Vp9Sdk};
use nvdec_common::{ffmpeg, frame_md5s, read_ivf, work_dir, write_ivf, Rig};

const PIC_INFO_AT: u64 = 0x10_0000;
const BITSTREAM_AT: u64 = 0x20_0000;
const PROBS_AT: u64 = 0x30_0000;
const COUNTERS_AT: u64 = 0x40_0000;

/// Encodes `frames` frames of a moving test picture with `encoder_args`, runs them through the engine, and
/// compares the pictures. Gives the reader of the stream, for its counts of what the stream used.
fn round_trip(name: &str, size: (u16, u16), frames: u32, two_pass: bool, encoder_args: &[&str]) -> Vp9Sdk {
    let dir = work_dir(name);
    let original = dir.join("original.ivf");
    let source = format!("testsrc2=size={}x{}:rate=30", size.0, size.1);
    let count = frames.to_string();
    let mut args = vec!["-f", "lavfi", "-i", &source, "-frames:v", &count, "-pix_fmt", "yuv420p", "-c:v", "libvpx-vp9"];
    args.extend_from_slice(encoder_args);
    let pass_log = dir.join("pass");
    if two_pass {
        // libvpx makes alt-ref frames (which a stream does not show) only with the statistics of a first pass.
        let first =
            [&args[..], &["-pass", "1", "-passlogfile", pass_log.to_str().unwrap(), "-f", "null", "-"]].concat();
        ffmpeg(&first);
        args.extend_from_slice(&["-pass", "2", "-passlogfile", pass_log.to_str().unwrap()]);
    }
    args.extend_from_slice(&["-f", "ivf", original.to_str().unwrap()]);
    ffmpeg(&args);
    let sdk = check_stream(&dir, &original, Some(frames as usize));
    sdk
}

/// Runs the frames of the IVF file `original` through the engine and compares the pictures of the rebuilt
/// frames (written to `dir`) with the pictures of the original.
fn check_stream(dir: &Path, original: &Path, frames: Option<usize>) -> Vp9Sdk {
    let expected = frame_md5s(original, "ivf");
    assert!(!expected.is_empty() && frames.is_none_or(|n| n == expected.len()));

    let mut rig = Rig::default();
    // Like a real decoder: a frame that its header does not show gives no picture.
    rig.host.decoder = Box::new(|_, data| {
        let shown = data[0] & 0x08 != 0 || data[0] & 0x02 != 0;
        assert!(!data.is_empty());
        Ok(shown.then(DecodedFrame::default))
    });
    rig.write(regs::SET_APPLICATION_ID, 9);
    rig.buffer(regs::VP9_SET_CTX_COUNTER_BUF_OFFSET, COUNTERS_AT, vec![0xEE; 0x4000]);

    let mut sdk = Vp9Sdk::new((0..10).map(|i| 0x1000_0000 + i * 0x100_0000).collect());
    // For each surface: which picture (by the number of its decode) it holds.
    let mut picture_of = HashMap::new();
    let mut displayed = Vec::new();
    let mut made: Vec<Vec<u8>> = Vec::new();
    let mut executes = 0;
    let mut size = (0, 0);
    for packet in read_ivf(&std::fs::read(original).unwrap()) {
        for frame in split_superframe(&packet) {
            let sub = match sdk.frame(frame) {
                Step::Show(surface) => {
                    displayed.push(picture_of[&surface]);
                    continue;
                }
                Step::Decode(sub) => sub,
            };
            size = (sub.info.size.width, sub.info.size.height);
            rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, sub.info.encode());
            rig.buffer(regs::SET_IN_BUF_BASE_OFFSET, BITSTREAM_AT, sub.tiles.clone());
            rig.buffer(regs::VP9_SET_PROB_TAB_BUF_OFFSET, PROBS_AT, sub.probs.encode());
            for (index, surface) in sub.refs.into_iter().chain([sub.current]).enumerate() {
                rig.luma(index as u32, surface);
            }
            let before = rig.host.decoded.len();
            rig.execute();
            // One picture per decode: the engine shows also what the stream hides.
            assert!(
                rig.frames.get(sub.current).is_some(),
                "frame {executes} gave no picture; log: {:?}",
                rig.host.logs
            );
            // What the decoder got for this picture: the frame, and at times a small frame before or after.
            made.extend(rig.host.decoded[before..].iter().map(|(_, data)| data.clone()));
            picture_of.insert(sub.current, executes);
            if sub.shown {
                displayed.push(executes);
            }
            executes += 1;
        }
    }
    assert_eq!(rig.host.logs, ["NVDEC: VP9 bitstream buffer holds tile data, the frame headers are rebuilt"]);
    assert!(rig.host.buffers[&COUNTERS_AT][..13264].iter().all(|&b| b == 0), "the counters are cleared");

    let rebuilt = dir.join("rebuilt.ivf");
    std::fs::write(&rebuilt, write_ivf(b"VP90", size.0, size.1, &made)).unwrap();
    let got = frame_md5s(&rebuilt, "ivf");
    assert_eq!(got.len(), executes, "one picture per decode");
    let shown: Vec<&String> = displayed.iter().map(|&i| &got[i]).collect();
    let expected: Vec<&String> = expected.iter().collect();
    assert_eq!(shown, expected, "the pictures of the rebuilt frames differ from the original");
    sdk
}

/// The settings of the videos of Super Mario Galaxy, as far as the head of one file shows them: frame
/// parallel mode, 4 tile columns, no segmentation. With alt-ref frames, which the stream does not show.
#[test]
#[ignore = "needs ffmpeg with libvpx"]
fn frame_parallel_stream_with_hidden_frames() {
    let args = ["-frame-parallel", "1", "-auto-alt-ref", "1", "-lag-in-frames", "25", "-tile-columns", "2"];
    let args = [&args[..], &["-b:v", "900k", "-g", "60", "-cpu-used", "2"]].concat();
    let sdk = round_trip("parallel", (1024, 576), 60, true, &args);
    assert!(sdk.seen_hidden > 0, "the clip has no hidden frame");
    assert!(sdk.seen_compound > 0, "the clip has no compound prediction");
}

/// Alt-ref frames in several layers: the stream shows hidden frames later with `show_existing_frame`.
#[test]
#[ignore = "needs ffmpeg with libvpx"]
fn frame_parallel_stream_with_show_existing_frames() {
    let args = ["-frame-parallel", "1", "-auto-alt-ref", "6", "-lag-in-frames", "25", "-tile-columns", "2"];
    let args = [&args[..], &["-b:v", "600k", "-g", "120", "-cpu-used", "2"]].concat();
    let sdk = round_trip("layers", (1024, 576), 60, true, &args);
    assert!(sdk.seen_hidden > 0 && sdk.seen_show_existing > 0, "the clip shows no hidden frame later");
}

/// Error resilient frames, a size that is no multiple of 8, and segmentation (adaptive quantizer).
#[test]
#[ignore = "needs ffmpeg with libvpx"]
fn error_resilient_stream_with_segmentation() {
    let args = ["-error-resilient", "1", "-aq-mode", "3", "-b:v", "300k", "-g", "12", "-cpu-used", "4"];
    let sdk = round_trip("resilient", (322, 182), 30, false, &args);
    assert!(sdk.seen_segmentation > 0, "the clip has no segmentation");
}

/// Segmentation with a map that stays from frame to frame, and one tile.
#[test]
#[ignore = "needs ffmpeg with libvpx"]
fn frame_parallel_stream_with_segmentation() {
    let args =
        ["-frame-parallel", "1", "-aq-mode", "1", "-auto-alt-ref", "0", "-crf", "40", "-b:v", "0", "-cpu-used", "2"];
    let sdk = round_trip("segments", (480, 270), 30, false, &args);
    assert!(sdk.seen_segmentation > 0, "the clip has no segmentation");
}

/// Lossless frames (no transform mode in the header) and the best speed setting.
#[test]
#[ignore = "needs ffmpeg with libvpx"]
fn lossless_stream() {
    round_trip("lossless", (160, 96), 12, false, &["-frame-parallel", "1", "-lossless", "1", "-cpu-used", "5"]);
}

/// A real file: set `KANSO_VP9_SAMPLE` to a VP9 video (WebM or IVF; a cut-off head of a file works, its
/// last frame is dropped), for example a video of a game.
/// `KANSO_VP9_SAMPLE=/path/video.webm cargo test -p kanso-nvdrv --test nvdec_vp9_ffmpeg -- --ignored sample`
#[test]
#[ignore = "needs ffmpeg and a file named by KANSO_VP9_SAMPLE"]
fn sample_file() {
    let Ok(sample) = std::env::var("KANSO_VP9_SAMPLE") else {
        eprintln!("KANSO_VP9_SAMPLE is not set; nothing checked");
        return;
    };
    let dir = work_dir("sample");
    let original = dir.join("original.ivf");
    // Copy the video stream into an IVF file. A cut-off input makes `ffmpeg` complain, so no check here;
    // the last packet may be cut off and is dropped below.
    let _ = std::process::Command::new(nvdec_common::FFMPEG)
        .args(["-hide_banner", "-loglevel", "quiet", "-y", "-i", &sample, "-map", "0:v:0", "-c", "copy", "-f", "ivf"])
        .arg(&original)
        .status();
    let mut packets = read_ivf(&std::fs::read(&original).expect("ffmpeg made no IVF file"));
    packets.pop();
    assert!(!packets.is_empty(), "the sample has less than two frames");
    // The size in the IVF header is not used by the decoder.
    std::fs::write(&original, write_ivf(b"VP90", 0, 0, &packets)).unwrap();
    let sdk = check_stream(&dir, &original, None);
    eprintln!(
        "sample: {} frames checked; hidden {}, intra-only {}, compound {}, segmentation {}, show-existing {}",
        packets.len(),
        sdk.seen_hidden,
        sdk.seen_intra_only,
        sdk.seen_compound,
        sdk.seen_segmentation,
        sdk.seen_show_existing
    );
    let _ = std::fs::remove_dir_all(&dir);
}
