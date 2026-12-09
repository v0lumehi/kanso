//! The part of the SDK above NVDEC for H.264, for the tests: it reads the SPS and the PPS of a real
//! stream (ITU-T H.264 clauses 7.3.2.1 and 7.3.2.2) and makes the picture info that the SDK gives the
//! hardware. Progressive streams only.

use kanso_nvdrv::nvdec::picinfo::H264PicInfo;

/// The payload of a NAL unit without its emulation prevention bytes.
pub fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    for &byte in nal.iter().skip(1) {
        if byte == 3 && out.ends_with(&[0, 0]) {
            continue;
        }
        out.push(byte);
    }
    out
}

pub struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub fn get(&mut self, count: u32) -> u32 {
        let mut value = 0;
        for _ in 0..count {
            value = value << 1 | u32::from(self.data[self.at / 8] >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        value
    }

    pub fn flag(&mut self) -> bool {
        self.get(1) != 0
    }

    pub fn ue(&mut self) -> u32 {
        let mut zeros = 0;
        while !self.flag() {
            zeros += 1;
        }
        (1 << zeros) - 1 + self.get(zeros)
    }

    pub fn se(&mut self) -> i32 {
        let code = self.ue() as i32;
        if code & 1 == 1 {
            (code + 1) / 2
        } else {
            -(code / 2)
        }
    }

    /// `true` when more than the stop bit is left (`more_rbsp_data`).
    fn more_data(&self) -> bool {
        let last_one = self.data.len() * 8 - 1 - self.data.last().map_or(0, |b| b.trailing_zeros() as usize);
        self.at < last_one
    }
}

const ZIGZAG_4X4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

fn zigzag_8x8() -> [usize; 64] {
    // The zig-zag scan of an 8x8 block, made by walking the anti-diagonals.
    let mut order = [0usize; 64];
    let mut n = 0;
    for sum in 0..15usize {
        let cells: Vec<(usize, usize)> = (0..8).filter(|&x| sum >= x && sum - x < 8).map(|x| (x, sum - x)).collect();
        // Even diagonals run from the bottom left up, odd ones from the top right down.
        let ordered: Vec<_> = if sum % 2 == 0 { cells } else { cells.into_iter().rev().collect() };
        for (x, y) in ordered {
            order[n] = y * 8 + x;
            n += 1;
        }
    }
    order
}

/// Reads one scaling list in stream order. `None`: the list says "use the default list".
fn scaling_list(b: &mut Bits, size: usize) -> Option<Vec<u8>> {
    let mut list = vec![0u8; size];
    let (mut last, mut next) = (8i32, 8i32);
    for (j, entry) in list.iter_mut().enumerate() {
        if next != 0 {
            next = (last + b.se() + 256) % 256;
            if j == 0 && next == 0 {
                return None;
            }
        }
        *entry = if next == 0 { last } else { next } as u8;
        last = i32::from(*entry);
    }
    Some(list)
}

/// What the stream said so far.
#[derive(Default)]
pub struct H264Sdk {
    info: H264PicInfo,
    pub profile: u32,
    pub num_ref_frames: u32,
    pub cropped: bool,
    pub has_scaling_lists: bool,
}

impl H264Sdk {
    pub fn sps(&mut self, nal: &[u8]) {
        let data = rbsp(nal);
        let mut b = Bits::new(&data);
        self.profile = b.get(8);
        b.get(16);
        assert_eq!(b.ue(), 0, "one SPS with id 0");
        let info = &mut self.info;
        info.chroma_format_idc = 1;
        if [100, 110, 122, 244, 44, 83, 86, 118, 128].contains(&self.profile) {
            info.chroma_format_idc = b.ue();
            assert_eq!(info.chroma_format_idc, 1);
            assert_eq!((b.ue(), b.ue()), (0, 0), "8 bit");
            info.qpprime_y_zero_transform_bypass = b.flag();
            assert!(!b.flag(), "scaling lists in the SPS are not read by this test");
        }
        info.log2_max_frame_num_minus4 = b.ue();
        info.pic_order_cnt_type = b.ue();
        match info.pic_order_cnt_type {
            0 => info.log2_max_pic_order_cnt_lsb_minus4 = b.ue(),
            1 => panic!("picture order count type 1 is not read by this test"),
            _ => {}
        }
        self.num_ref_frames = b.ue();
        b.flag();
        info.width_mbs = b.ue() + 1;
        info.height_mbs = b.ue() + 1;
        info.frame_mbs_only = b.flag();
        assert!(info.frame_mbs_only, "progressive streams only");
        info.direct_8x8_inference = b.flag();
        self.cropped = b.flag();
    }

    pub fn pps(&mut self, nal: &[u8]) -> u32 {
        let data = rbsp(nal);
        let mut b = Bits::new(&data);
        let id = b.ue();
        assert_eq!(b.ue(), 0);
        let info = &mut self.info;
        info.entropy_coding_mode = b.flag();
        info.pic_order_present = b.flag();
        assert_eq!(b.ue(), 0, "one slice group");
        info.num_ref_idx_l0_active_minus1 = b.ue();
        info.num_ref_idx_l1_active_minus1 = b.ue();
        info.weighted_pred = b.flag();
        info.weighted_bipred_idc = b.get(2);
        info.pic_init_qp_minus26 = b.se();
        b.se();
        info.chroma_qp_index_offset = b.se();
        info.second_chroma_qp_index_offset = info.chroma_qp_index_offset;
        info.deblocking_filter_control_present = b.flag();
        info.constrained_intra_pred = b.flag();
        info.redundant_pic_cnt_present = b.flag();
        info.transform_8x8_mode = false;
        info.scaling_4x4 = [[16; 16]; 6];
        info.scaling_8x8 = [[16; 64]; 2];
        if b.more_data() {
            info.transform_8x8_mode = b.flag();
            if b.flag() {
                self.has_scaling_lists = true;
                // Without lists in the SPS, a list that is not present falls back to the list before it;
                // the first of each kind would fall back to a default list, which this test does not have.
                let zigzag_8x8 = zigzag_8x8();
                for i in 0..6 + 2 * usize::from(info.transform_8x8_mode) {
                    let present = b.flag();
                    if i < 6 {
                        if present {
                            let list = scaling_list(&mut b, 16).expect("default lists are not read by this test");
                            for (j, &value) in list.iter().enumerate() {
                                info.scaling_4x4[i][ZIGZAG_4X4[j]] = value;
                            }
                        } else {
                            assert!(i != 0 && i != 3, "default lists are not read by this test");
                            info.scaling_4x4[i] = info.scaling_4x4[i - 1];
                        }
                    } else {
                        assert!(present, "default lists are not read by this test");
                        let list = scaling_list(&mut b, 64).expect("default lists are not read by this test");
                        for (j, &value) in list.iter().enumerate() {
                            info.scaling_8x8[i - 6][zigzag_8x8[j]] = value;
                        }
                    }
                }
            }
            info.second_chroma_qp_index_offset = b.se();
        }
        id
    }

    /// The picture info for a picture whose slices take `stream_len` bytes.
    pub fn picture(&self, stream_len: u32, slice_count: u32, output_index: u32) -> H264PicInfo {
        H264PicInfo { stream_len, slice_count, output_index, ..self.info.clone() }
    }
}

/// `first_mb_in_slice` of a slice NAL unit.
pub fn first_mb(nal: &[u8]) -> u32 {
    Bits::new(&rbsp(nal)).ue()
}
