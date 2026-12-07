//! Host tests for the NVN command stream codec and the replay state codec.

mod cmd_samples;

use cmd_samples::{expected_tag, one_of_each};
use kanso_vk::cmd_codec::{
    cmd_tag, decode_cmd, decode_stream, encode_cmd, encode_stream, ByteReader, DecodeError,
    ALL_TAGS, STREAM_HEADER_LEN,
};
use kanso_vk::cmd_codec_state::{decode_replay_state, encode_replay_state};
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState};

fn encode_one(cmd: &OvkCmd) -> Vec<u8> {
    let mut out = Vec::new();
    encode_cmd(cmd, &mut out);
    out
}

#[test]
fn samples_cover_every_tag_once() {
    let mut seen: Vec<u16> = one_of_each().iter().map(cmd_tag).collect();
    seen.sort_unstable();
    let mut all = ALL_TAGS.to_vec();
    all.sort_unstable();
    assert_eq!(
        seen, all,
        "one_of_each must hold exactly one value per variant"
    );
    assert_eq!(all, (1..=54).collect::<Vec<u16>>());
}

#[test]
fn tags_are_stable() {
    for cmd in one_of_each() {
        assert_eq!(cmd_tag(&cmd), expected_tag(&cmd), "{}", cmd.name());
        let bytes = encode_one(&cmd);
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), expected_tag(&cmd));
    }
}

#[test]
fn every_variant_round_trips() {
    for cmd in one_of_each() {
        let bytes = encode_one(&cmd);
        let len = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) as usize;
        assert_eq!(len + 6, bytes.len(), "{}", cmd.name());
        let mut r = ByteReader::new(&bytes);
        let back = decode_cmd(&mut r).unwrap_or_else(|e| panic!("{}: {e}", cmd.name()));
        assert_eq!(back, cmd);
        assert_eq!(r.remaining(), 0);
    }
}

#[test]
fn known_bytes_for_one_command() {
    let bytes = encode_one(&OvkCmd::BindProgram {
        prog: 0x1122_3344_5566_7788,
        stages: -2,
    });
    assert_eq!(
        bytes,
        [
            12, 0, 12, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0xFE, 0xFF, 0xFF,
            0xFF
        ]
    );
}

#[test]
fn stream_round_trips_and_has_header() {
    let cmds = one_of_each();
    let bytes = encode_stream(&cmds);
    assert_eq!(&bytes[0..4], b"OVKC");
    assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 1);
    assert_eq!(
        u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        54
    );
    assert_eq!(decode_stream(&bytes), Ok(cmds));
    assert_eq!(decode_stream(&encode_stream(&[])), Ok(Vec::new()));
}

#[test]
fn every_truncation_is_an_error() {
    let bytes = encode_stream(&one_of_each());
    for cut in 0..bytes.len() {
        let res = decode_stream(&bytes[..cut]);
        assert!(res.is_err(), "cut at {cut} decoded");
    }
    assert!(decode_stream(&bytes).is_ok());
}

#[test]
fn bad_headers_and_records_are_named() {
    let good = encode_stream(&[OvkCmd::BindColor { val: 1 }]);
    let mut b = good.clone();
    b[0] = b'X';
    assert!(matches!(
        decode_stream(&b),
        Err(DecodeError::BadMagic { .. })
    ));
    let mut b = good.clone();
    b[4] = 9;
    assert_eq!(decode_stream(&b), Err(DecodeError::UnsupportedVersion(9)));
    let mut b = good.clone();
    b[6] = 1;
    assert_eq!(decode_stream(&b), Err(DecodeError::BadFlags(1)));
    let mut b = good.clone();
    b[STREAM_HEADER_LEN] = 0xE7;
    b[STREAM_HEADER_LEN + 1] = 0x03;
    assert_eq!(decode_stream(&b), Err(DecodeError::UnknownTag(999)));
    assert!(DecodeError::UnknownTag(999).to_string().contains("999"));
    let mut b = good.clone();
    b.push(0);
    assert_eq!(decode_stream(&b), Err(DecodeError::TrailingBytes(1)));
    // Payload length says 5 bytes, BindColor uses 4: the extra byte is found.
    let mut b = good.clone();
    b[STREAM_HEADER_LEN + 2] = 5;
    b.push(0);
    assert!(matches!(
        decode_stream(&b),
        Err(DecodeError::PayloadLength { tag: 14, .. })
    ));
    // A bool byte of 2 is rejected.
    let mut b = encode_stream(&[OvkCmd::SetDepthClamp { enable: true }]);
    let last = b.len() - 1;
    b[last] = 2;
    assert_eq!(decode_stream(&b), Err(DecodeError::BadBool(2)));
    // A count that is far too large does not allocate or panic.
    let mut b = good;
    b[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        decode_stream(&b),
        Err(DecodeError::UnexpectedEof { .. })
    ));
}

/// A small xorshift generator, so the garbage is the same on every run.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn garbage_never_panics() {
    let valid = encode_stream(&one_of_each());
    for seed in 1..=64u64 {
        let mut rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let len = (rng.next() % 2048) as usize;
        let pure: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = decode_stream(&pure);
        let _ = decode_cmd(&mut ByteReader::new(&pure));
        let _ = decode_replay_state(&pure);
        // A valid header in front of garbage reaches the record decoder.
        let mut headed = valid[..STREAM_HEADER_LEN].to_vec();
        headed.extend_from_slice(&pure);
        let _ = decode_stream(&headed);
        // A valid stream with a few flipped bytes.
        let mut flipped = valid.clone();
        for _ in 0..4 {
            let at = (rng.next() as usize) % flipped.len();
            flipped[at] ^= rng.next() as u8 | 1;
        }
        let _ = decode_stream(&flipped);
    }
}

fn busy_state() -> OvkReplayState {
    let mut st = OvkReplayState::new();
    for cmd in one_of_each() {
        st.apply_state_cmd(&cmd);
    }
    st.ubo_addr[3][15] = 0xFFFF_0000_1111;
    st.img_bound[1][31] = true;
    st.sep_samp_handle[2][127] = 99;
    st
}

#[test]
fn replay_state_round_trips() {
    for st in [OvkReplayState::new(), busy_state()] {
        let bytes = encode_replay_state(&st);
        assert_eq!(&bytes[0..4], b"OVKS");
        assert_eq!(decode_replay_state(&bytes), Ok(st));
    }
}

#[test]
fn replay_state_truncation_is_an_error() {
    let bytes = encode_replay_state(&busy_state());
    for cut in 0..bytes.len() {
        assert!(decode_replay_state(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    let mut long = bytes.clone();
    long.push(0);
    assert_eq!(
        decode_replay_state(&long),
        Err(DecodeError::TrailingBytes(1))
    );
}

#[test]
fn depth_bounds_command_has_known_bytes_and_sets_the_state() {
    let cmd = OvkCmd::SetDepthBounds {
        enable: true,
        min: 0.25,
        max: 1.0,
    };
    let bytes = encode_one(&cmd);
    // Tag 54, body length 9: one enable byte, then min and max as f32 bits.
    assert_eq!(
        bytes,
        [54, 0, 9, 0, 0, 0, 1, 0x00, 0x00, 0x80, 0x3E, 0x00, 0x00, 0x80, 0x3F]
    );

    let mut st = OvkReplayState::new();
    assert!(!st.depth_bounds_enable);
    assert_eq!((st.depth_bounds_min, st.depth_bounds_max), (0.0, 1.0));
    st.apply_state_cmd(&cmd);
    assert!(st.depth_bounds_enable);
    assert_eq!((st.depth_bounds_min, st.depth_bounds_max), (0.25, 1.0));
    st.apply_state_cmd(&OvkCmd::SetDepthBounds {
        enable: false,
        min: 0.5,
        max: 0.5,
    });
    assert!(!st.depth_bounds_enable);
    assert_eq!((st.depth_bounds_min, st.depth_bounds_max), (0.5, 0.5));
}

#[test]
fn replay_state_carries_depth_bounds_and_reads_version_1() {
    let mut st = busy_state();
    assert!(st.depth_bounds_enable, "one_of_each turns the test on");
    st.depth_bounds_min = 0.3;
    st.depth_bounds_max = 0.6;
    let v2 = encode_replay_state(&st);
    assert_eq!(u16::from_le_bytes([v2[4], v2[5]]), 2);
    assert_eq!(decode_replay_state(&v2), Ok(st.clone()));

    // A version 1 state is the version 2 payload without the 9 depth bounds
    // bytes at its end. It decodes with the depth bounds defaults.
    let mut v1 = v2[..v2.len() - 9].to_vec();
    v1[4..6].copy_from_slice(&1u16.to_le_bytes());
    let body_len = (v1.len() - 12) as u32;
    v1[8..12].copy_from_slice(&body_len.to_le_bytes());
    let mut want = st.clone();
    want.depth_bounds_enable = false;
    want.depth_bounds_min = 0.0;
    want.depth_bounds_max = 1.0;
    assert_eq!(decode_replay_state(&v1), Ok(want));

    // Version 1 with the version 2 tail still in it has trailing bytes.
    let mut v1_long = v2.clone();
    v1_long[4..6].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        decode_replay_state(&v1_long),
        Err(DecodeError::TrailingBytes(9))
    );

    let mut v3 = v2.clone();
    v3[4..6].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(
        decode_replay_state(&v3),
        Err(DecodeError::UnsupportedVersion(3))
    );
}
