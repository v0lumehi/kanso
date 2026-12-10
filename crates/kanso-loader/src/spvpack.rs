//! `shaders.spvpack` v1 reader, `switch2_pack.json` parser, and Maxwell `ShaderKey` SHA-256.
//!
//! A pack is the header, a sorted index, the reflection records and the SPIR-V code, in this order. The code is
//! most of it: Super Smash Bros. Ultimate's pack has 2076 MiB, and with a donor title of 6869 MiB it left the game
//! 539 MiB of heap, too little to start (run ssbu44, 2026-12-10). So the pack can keep only its first three parts
//! in memory and read each shader's code from the file when it is asked for ([`SpvPack::parse_lazy`]).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"SPVPACK\0";
pub const VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 64;
pub const INDEX_ENTRY_SIZE: usize = 32;
pub const REFL_HEADER_SIZE: usize = 32;
pub const SPIRV_MAGIC: u32 = 0x0723_0203;
pub const PACK_BINDING_SIZE: usize = 24;
pub const PACK_PUSH_CONST_SIZE: usize = 8;

const NVN2_MAGIC: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
const NVN2_KEY_LEN: usize = 0x48;
const NVN1_KEY_MAX: usize = 0x880;
const CODE_LIMIT: u32 = 1 << 24;

fn rd16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn rd32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn rd64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

#[inline]
fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// Reads the bytes of a pack file at an offset: where the SPIR-V code of a lazy pack comes from.
pub trait CodeSource: Send {
    /// Fills `out` from byte `off` of the file; `false` when it cannot.
    fn read_at(&mut self, off: u64, out: &mut [u8]) -> bool;
}

/// Owned `shaders.spvpack` v1 binary archive.
pub struct SpvPack {
    /// The whole pack, or for a lazy pack the bytes before the code.
    bytes: Vec<u8>,
    /// The code's source for a lazy pack; `None` when `bytes` holds all of it.
    source: Option<Box<dyn CodeSource>>,
    /// The size of the pack file.
    file_len: usize,
    entry_count: usize,
    index_offset: usize,
    refl_offset: usize,
    spv_offset: usize,
}

/// The offsets of a pack's header.
struct Layout {
    entry_count: usize,
    index_offset: usize,
    refl_offset: usize,
    spv_offset: usize,
    total_size: usize,
}

/// Reads and checks a pack header (the first [`HEADER_SIZE`] bytes) against a file of `file_len` bytes.
fn parse_header(bytes: &[u8], file_len: usize) -> Result<Layout, String> {
    if bytes.len() < HEADER_SIZE {
        return Err(String::from("spvpack: buffer shorter than 64-byte header"));
    }
    if &bytes[0..8] != MAGIC {
        return Err(String::from("spvpack: invalid magic"));
    }
    let version = rd32(bytes, 8);
    if version != VERSION {
        return Err(format!("spvpack: unsupported version {version}"));
    }
    let flags = rd32(bytes, 12);
    if flags != 0 {
        return Err(format!("spvpack: unsupported flags 0x{flags:x}"));
    }
    let entry_count = rd32(bytes, 16) as usize;
    let header_size = rd32(bytes, 20) as usize;
    if header_size != HEADER_SIZE {
        return Err(format!("spvpack: unexpected header_size {header_size}"));
    }
    let index_offset = rd64(bytes, 24) as usize;
    let refl_offset = rd64(bytes, 32) as usize;
    let spv_offset = rd64(bytes, 40) as usize;
    let total_size = rd64(bytes, 48) as usize;
    if total_size > file_len {
        return Err(format!("spvpack: truncated buffer ({file_len} < header total_size {total_size})"));
    }
    let index_bytes =
        entry_count.checked_mul(INDEX_ENTRY_SIZE).ok_or_else(|| String::from("spvpack: entry_count overflow"))?;
    let index_end =
        index_offset.checked_add(index_bytes).ok_or_else(|| String::from("spvpack: index_offset overflow"))?;
    if index_end > file_len || refl_offset > file_len || spv_offset > file_len {
        return Err(String::from("spvpack: section offset out of bounds"));
    }
    Ok(Layout { entry_count, index_offset, refl_offset, spv_offset, total_size })
}

/// The bytes a lazy pack keeps in memory: everything before the code, when the index and the reflection
/// records come before it. `None` for a pack in another order: it is then read whole.
pub fn lazy_head_len(header: &[u8], file_len: usize) -> Option<usize> {
    let l = parse_header(header, file_len).ok()?;
    let index_end = l.index_offset + l.entry_count * INDEX_ENTRY_SIZE;
    (index_end <= l.spv_offset && l.refl_offset <= l.spv_offset && l.spv_offset <= l.total_size).then_some(l.spv_offset)
}

/// Where an entry's SPIR-V is in the pack file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpvCode {
    pub offset: usize,
    pub len: usize,
}

/// Borrowed lookup result from [`SpvPack::lookup`].
pub struct SpvEntryView<'a> {
    pub stage: u8,
    pub entry_flags: u8,
    pub binding_count: u16,
    pub push_const_count: u16,
    pub input_count: u16,
    pub output_count: u16,
    pub spv_word_count: u32,
    /// Where the SPIR-V is: read it with [`SpvPack::read_spv`].
    pub code: SpvCode,
    pub bindings_bytes: &'a [u8],
    pub push_consts_bytes: &'a [u8],
    pub builtin_in_mask: u32,
    pub builtin_out_mask: u32,
    pub local_size: [u32; 3],
    pub entry_point: &'a str,
}

impl SpvPack {
    /// Parses and bounds-checks a whole `shaders.spvpack` v1 buffer.
    pub fn parse(bytes: Vec<u8>) -> Result<Self, String> {
        let l = parse_header(&bytes, bytes.len())?;
        Ok(Self {
            file_len: bytes.len(),
            bytes,
            source: None,
            entry_count: l.entry_count,
            index_offset: l.index_offset,
            refl_offset: l.refl_offset,
            spv_offset: l.spv_offset,
        })
    }

    /// A pack that keeps `head` (the first [`lazy_head_len`] bytes of a file of `file_len` bytes) in memory and
    /// reads the code from `source`.
    pub fn parse_lazy(head: Vec<u8>, file_len: usize, source: Box<dyn CodeSource>) -> Result<Self, String> {
        let l = parse_header(&head, file_len)?;
        if lazy_head_len(&head, file_len) != Some(head.len()) {
            return Err(String::from("spvpack: the head is not the part before the code"));
        }
        Ok(Self {
            bytes: head,
            source: Some(source),
            file_len,
            entry_count: l.entry_count,
            index_offset: l.index_offset,
            refl_offset: l.refl_offset,
            spv_offset: l.spv_offset,
        })
    }

    /// The SPIR-V at `code` as a slice, for a pack that holds all of its bytes; `None` for a lazy pack.
    pub fn whole_code(&self, code: SpvCode) -> Option<&[u8]> {
        if self.source.is_some() {
            return None;
        }
        self.bytes.get(code.offset..code.offset + code.len)
    }

    /// Bytes of the pack held in memory.
    pub fn resident_size(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// Appends the SPIR-V at `code` (from [`SpvEntryView::code`]) to `out`, in `out`'s spare capacity only: it
    /// never allocates, so it may run under a lock. `false` (and `out` unchanged) when the capacity is short or the
    /// code cannot be read.
    pub fn read_spv(&mut self, code: SpvCode, out: &mut Vec<u8>) -> bool {
        let n = code.len;
        let start = out.len();
        if out.capacity() - start < n {
            return false;
        }
        let ok = match self.source.as_mut() {
            None => match self.bytes.get(code.offset..code.offset + n) {
                Some(bytes) => {
                    out.extend_from_slice(bytes);
                    true
                }
                None => false,
            },
            Some(src) => {
                out.resize(start + n, 0);
                code.offset + n <= self.file_len && src.read_at(code.offset as u64, &mut out[start..])
            }
        };
        if !ok || n < 4 || rd32(&out[start..], 0) != SPIRV_MAGIC {
            out.truncate(start);
            return false;
        }
        true
    }

    pub fn entry_count(&self) -> u32 {
        self.entry_count as u32
    }

    pub fn total_size(&self) -> u64 {
        self.file_len as u64
    }

    /// Binary-searches the sorted 32-byte index table by 8-byte Maxwell `ShaderKey` hash.
    pub fn lookup(&self, hash: [u8; 8]) -> Option<SpvEntryView<'_>> {
        let mut lo = 0usize;
        let mut hi = self.entry_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let off = self.index_offset + mid * INDEX_ENTRY_SIZE;
            let entry_hash = &self.bytes[off..off + 8];
            match entry_hash.cmp(&hash[..]) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => {
                    return self.parse_entry_at(off);
                }
            }
        }
        None
    }

    fn parse_entry_at(&self, off: usize) -> Option<SpvEntryView<'_>> {
        let e = &self.bytes[off..off + INDEX_ENTRY_SIZE];
        let stage = e[8];
        let entry_flags = e[9];
        let spv_word_count = rd32(e, 12);
        let spv_rel = rd64(e, 16) as usize;
        let refl_rel = rd32(e, 24) as usize;
        let refl_byte_len = rd32(e, 28) as usize;

        let spv_abs = self.spv_offset.checked_add(spv_rel)?;
        let spv_bytes_len = (spv_word_count as usize).checked_mul(4)?;
        let spv_end = spv_abs.checked_add(spv_bytes_len)?;
        if spv_bytes_len < 4 || spv_end > self.file_len || (spv_abs & 3) != 0 {
            return None;
        }
        // A whole pack checks the SPIR-V magic here; a lazy one when it reads the code (read_spv).
        if self.source.is_none() && rd32(&self.bytes, spv_abs) != SPIRV_MAGIC {
            return None;
        }

        let refl_abs = self.refl_offset.checked_add(refl_rel)?;
        let refl_end = refl_abs.checked_add(refl_byte_len)?;
        if refl_byte_len < REFL_HEADER_SIZE || refl_end > self.bytes.len() {
            return None;
        }
        let r = &self.bytes[refl_abs..refl_end];
        let local_size = [rd32(r, 0), rd32(r, 4), rd32(r, 8)];
        let entry_len = rd16(r, 12) as usize;
        let binding_count = rd16(r, 14);
        let push_const_count = rd16(r, 16);
        let input_count = rd16(r, 18);
        let output_count = rd16(r, 20);
        let builtin_in_mask = rd32(r, 24);
        let builtin_out_mask = rd32(r, 28);

        let entry_start = REFL_HEADER_SIZE;
        let entry_end = entry_start.checked_add(entry_len)?;
        let bindings_start = align4(entry_end);
        let bindings_bytes_len = (binding_count as usize).checked_mul(PACK_BINDING_SIZE)?;
        let push_start = bindings_start.checked_add(bindings_bytes_len)?;
        let push_bytes_len = (push_const_count as usize).checked_mul(PACK_PUSH_CONST_SIZE)?;
        let push_end = push_start.checked_add(push_bytes_len)?;
        if push_end > r.len() {
            return None;
        }

        let entry_point = core::str::from_utf8(&r[entry_start..entry_end]).unwrap_or("main");
        Some(SpvEntryView {
            stage,
            entry_flags,
            binding_count,
            push_const_count,
            input_count,
            output_count,
            spv_word_count,
            code: SpvCode { offset: spv_abs, len: spv_bytes_len },
            bindings_bytes: &r[bindings_start..push_start],
            push_consts_bytes: &r[push_start..push_end],
            builtin_in_mask,
            builtin_out_mask,
            local_size,
            entry_point,
        })
    }
}

/// Runtime settings decoded from `switch2_pack.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Switch2PackConfig {
    pub resolution_scale: f32,
    pub present_interval: i32,
    pub target_fps: u32,
    pub docked_width: u32,
    pub docked_height: u32,
    pub handheld_width: u32,
    pub handheld_height: u32,
    pub flip_y: bool,
    pub remap_ndc_z: bool,
}

impl Default for Switch2PackConfig {
    fn default() -> Self {
        Self {
            resolution_scale: 1.0,
            present_interval: -1,
            target_fps: 60,
            docked_width: 1920,
            docked_height: 1080,
            handheld_width: 1280,
            handheld_height: 720,
            flip_y: false,
            remap_ndc_z: false,
        }
    }
}

fn json_value_after_key<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = text;
    let needle = format!("\"{key}\"");
    while let Some(pos) = rest.find(&needle) {
        let after_key = rest[pos + needle.len()..].trim_start();
        if let Some(after_colon) = after_key.strip_prefix(':') {
            return Some(after_colon.trim_start());
        }
        rest = &rest[pos + needle.len()..];
    }
    None
}

fn parse_json_u32(text: &str, key: &str) -> Option<u32> {
    let val = json_value_after_key(text, key)?;
    let end = val.find(|c: char| !c.is_ascii_digit()).unwrap_or(val.len());
    val[..end].parse::<u32>().ok()
}

fn parse_json_i32_nullable(text: &str, key: &str) -> Option<i32> {
    let val = json_value_after_key(text, key)?;
    if val.starts_with("null") {
        return Some(-1);
    }
    let end = val.find(|c: char| !(c.is_ascii_digit() || c == '-')).unwrap_or(val.len());
    val[..end].parse::<i32>().ok()
}

fn parse_json_f32(text: &str, key: &str) -> Option<f32> {
    let val = json_value_after_key(text, key)?;
    let end = val.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(val.len());
    val[..end].parse::<f32>().ok()
}

fn parse_json_bool(text: &str, key: &str) -> Option<bool> {
    let val = json_value_after_key(text, key)?;
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Parses `switch2_pack.json` without allocating a DOM.
pub fn parse_switch2_pack_meta(json: &str) -> Switch2PackConfig {
    let mut cfg = Switch2PackConfig::default();
    if let Some(s) = parse_json_f32(json, "resolution_scale") {
        if s > 0.0 && s <= 4.0 {
            cfg.resolution_scale = s;
        }
    }
    if let Some(pi) = parse_json_i32_nullable(json, "present_interval") {
        cfg.present_interval = pi;
    }
    if let Some(fps) = parse_json_u32(json, "target_fps") {
        cfg.target_fps = fps;
    }
    if let Some(w) = parse_json_u32(json, "docked_width") {
        if w >= 640 {
            cfg.docked_width = w;
        }
    }
    if let Some(h) = parse_json_u32(json, "docked_height") {
        if h >= 360 {
            cfg.docked_height = h;
        }
    }
    if let Some(w) = parse_json_u32(json, "handheld_width") {
        if w >= 640 {
            cfg.handheld_width = w;
        }
    }
    if let Some(h) = parse_json_u32(json, "handheld_height") {
        if h >= 360 {
            cfg.handheld_height = h;
        }
    }
    if let Some(b) = parse_json_bool(json, "flip_y") {
        cfg.flip_y = b;
    }
    if let Some(b) = parse_json_bool(json, "remap_ndc_z") {
        cfg.remap_ndc_z = b;
    }
    cfg
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    len: u64,
    block: [u8; 64],
    pos: usize,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            len: 0,
            block: [0u8; 64],
            pos: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (dst, chunk) in w[..16].iter_mut().zip(block.as_chunks::<4>().0) {
            *dst = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        let mut idx = 0usize;
        if self.pos > 0 {
            let take = (64 - self.pos).min(data.len());
            self.block[self.pos..self.pos + take].copy_from_slice(&data[..take]);
            self.pos += take;
            idx += take;
            if self.pos == 64 {
                Self::compress(&mut self.state, &self.block);
                self.pos = 0;
            }
        }
        while idx + 64 <= data.len() {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[idx..idx + 64]);
            Self::compress(&mut self.state, &blk);
            idx += 64;
        }
        if idx < data.len() {
            let rem = data.len() - idx;
            self.block[..rem].copy_from_slice(&data[idx..]);
            self.pos = rem;
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bits = self.len.wrapping_mul(8);
        self.update(&[0x80]);
        if self.pos > 56 {
            while self.pos < 64 {
                self.block[self.pos] = 0;
                self.pos += 1;
            }
            Self::compress(&mut self.state, &self.block);
            self.pos = 0;
        }
        while self.pos < 56 {
            self.block[self.pos] = 0;
            self.pos += 1;
        }
        self.block[56..64].copy_from_slice(&bits.to_be_bytes());
        Self::compress(&mut self.state, &self.block);

        let mut out = [0u8; 32];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

pub fn sha256_two(a: &[u8], b: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(a);
    h.update(b);
    h.finalize()
}

pub fn compute_shader_key(control: &[u8], code: &[u8]) -> [u8; 8] {
    let digest = sha256_two(control, code);
    let mut key = [0u8; 8];
    key.copy_from_slice(&digest[..8]);
    key
}

/// Computes the 8-byte Maxwell `ShaderKey` directly from a Switch 1 `NVNshaderData` control section
/// and GPU code slice, matching `nxkit-rt/src/nvn/program.rs`.
pub fn compute_nvn_stage_key(
    control_head: &[u8; NVN2_KEY_LEN],
    control_full_fn: impl FnOnce(usize) -> Option<Vec<u8>>,
    code_gpu_addr: u64,
    code_slice_fn: impl FnOnce(usize) -> Option<&'static [u8]>,
) -> Option<[u8; 8]> {
    let is_nvn2 = control_head[..4] == NVN2_MAGIC && control_head[4..8] == [0xc9, 0, 0, 0];
    let (key_bytes, code_len) = if is_nvn2 {
        let mut kb = control_head.to_vec();
        kb[0x30..0x34].fill(0);
        (kb, rd32(control_head, 0x44))
    } else {
        let own = rd32(control_head, 0x20) as usize;
        let sec_len = if (0x760..NVN1_KEY_MAX).contains(&own) { own } else { NVN1_KEY_MAX };
        let sec = control_full_fn(sec_len)?;
        let clen = if sec.len() >= 0x708 { rd32(&sec, 0x704) } else { 0 };
        (sec, clen)
    };

    if code_gpu_addr != 0 && code_len > 0 && code_len < CODE_LIMIT {
        if let Some(code) = code_slice_fn(code_len as usize) {
            return Some(compute_shader_key(&key_bytes, code));
        }
    }
    Some(compute_shader_key(&key_bytes, &[]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    fn push_u64(v: &mut Vec<u8>, x: u64) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    #[test]
    fn sha256_matches_nist_abc_vector() {
        let d = sha256_two(b"a", b"bc");
        let expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23, 0xb0, 0x03,
            0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(d, expected);
    }

    const H_A: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
    const H_B: [u8; 8] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];

    /// A pack with two shaders, A (vertex) and B (fragment).
    fn sample_pack() -> Vec<u8> {
        let (h_a, h_b) = (H_A, H_B);

        // Reflection record (32B header + "main" = 36B each)
        let mut refl = Vec::new();
        for _ in 0..3 {
            push_u32(&mut refl, 0);
        }
        refl.extend_from_slice(&4u16.to_le_bytes()); // entry_len
        refl.extend_from_slice(&0u16.to_le_bytes());
        refl.extend_from_slice(&0u16.to_le_bytes());
        refl.extend_from_slice(&0u16.to_le_bytes());
        refl.extend_from_slice(&0u16.to_le_bytes());
        refl.extend_from_slice(&0u16.to_le_bytes());
        push_u32(&mut refl, 1); // builtin_in_mask
        push_u32(&mut refl, 1); // builtin_out_mask
        refl.extend_from_slice(b"main");

        let refl_b_off = refl.len() as u32;
        refl.extend_from_within(..36);

        // Two minimal SPIR-V blobs
        let mut spv = Vec::new();
        for word in [SPIRV_MAGIC, 0x0001_0500, 0, 1, 0] {
            push_u32(&mut spv, word);
        }
        let spv_b_off = spv.len() as u64;
        for word in [SPIRV_MAGIC, 0x0001_0500, 1, 2, 0] {
            push_u32(&mut spv, word);
        }

        let index_offset = HEADER_SIZE as u64;
        let refl_offset = index_offset + 2 * INDEX_ENTRY_SIZE as u64;
        let spv_offset = refl_offset + refl.len() as u64;
        let total_size = spv_offset + spv.len() as u64;

        let mut bin = Vec::new();
        bin.extend_from_slice(MAGIC);
        push_u32(&mut bin, VERSION);
        push_u32(&mut bin, 0);
        push_u32(&mut bin, 2);
        push_u32(&mut bin, HEADER_SIZE as u32);
        push_u64(&mut bin, index_offset);
        push_u64(&mut bin, refl_offset);
        push_u64(&mut bin, spv_offset);
        push_u64(&mut bin, total_size);
        push_u64(&mut bin, 0);

        // Entry A
        bin.extend_from_slice(&h_a);
        bin.push(0); // Vertex
        bin.push(0);
        bin.extend_from_slice(&0u16.to_le_bytes());
        push_u32(&mut bin, 5);
        push_u64(&mut bin, 0);
        push_u32(&mut bin, 0);
        push_u32(&mut bin, 36);

        // Entry B
        bin.extend_from_slice(&h_b);
        bin.push(1); // Fragment
        bin.push(0);
        bin.extend_from_slice(&0u16.to_le_bytes());
        push_u32(&mut bin, 5);
        push_u64(&mut bin, spv_b_off);
        push_u32(&mut bin, refl_b_off);
        push_u32(&mut bin, 36);

        bin.extend_from_slice(&refl);
        bin.extend_from_slice(&spv);
        bin
    }

    /// The code source of a lazy pack in the tests: the file in memory, with a count of reads.
    struct MemFile(Vec<u8>, alloc::sync::Arc<core::sync::atomic::AtomicUsize>);

    impl CodeSource for MemFile {
        fn read_at(&mut self, off: u64, out: &mut [u8]) -> bool {
            self.1.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let off = off as usize;
            match self.0.get(off..off + out.len()) {
                Some(b) => {
                    out.copy_from_slice(b);
                    true
                }
                None => false,
            }
        }
    }

    fn lazy(bin: &[u8]) -> (SpvPack, alloc::sync::Arc<core::sync::atomic::AtomicUsize>) {
        let head = lazy_head_len(&bin[..HEADER_SIZE], bin.len()).unwrap();
        let reads = alloc::sync::Arc::new(core::sync::atomic::AtomicUsize::new(0));
        let src = Box::new(MemFile(bin.to_vec(), reads.clone()));
        (SpvPack::parse_lazy(bin[..head].to_vec(), bin.len(), src).unwrap(), reads)
    }

    fn code_of(pack: &mut SpvPack, hash: [u8; 8]) -> Option<Vec<u8>> {
        let code = pack.lookup(hash)?.code;
        let mut out = Vec::with_capacity(code.len);
        pack.read_spv(code, &mut out).then_some(out)
    }

    #[test]
    fn a_lazy_pack_keeps_only_the_part_before_the_code_and_gives_the_same_shaders() {
        let bin = sample_pack();
        let mut whole = SpvPack::parse(bin.clone()).unwrap();
        let (mut part, reads) = lazy(&bin);
        assert!(part.resident_size() < whole.resident_size());
        assert_eq!(part.resident_size(), (bin.len() - 40) as u64, "the 40 bytes of code stay in the file");
        assert_eq!(part.total_size(), whole.total_size());
        for h in [H_A, H_B] {
            let (a, b) = (whole.lookup(h).unwrap(), part.lookup(h).unwrap());
            assert_eq!(
                (a.stage, a.spv_word_count, a.code, a.entry_point),
                (b.stage, b.spv_word_count, b.code, b.entry_point)
            );
            assert_eq!(code_of(&mut whole, h), code_of(&mut part, h));
        }
        assert_eq!(reads.load(core::sync::atomic::Ordering::Relaxed), 2, "one read per shader");
        assert!(part.lookup([0xFF; 8]).is_none());
    }

    #[test]
    fn reading_code_never_allocates_and_checks_the_spirv() {
        let bin = sample_pack();
        let (mut part, _) = lazy(&bin);
        let code = part.lookup(H_A).unwrap().code;
        // Too little spare room: nothing is read, nothing grows.
        let mut small = Vec::with_capacity(code.len - 1);
        assert!(!part.read_spv(code, &mut small));
        assert!(small.is_empty() && small.capacity() == code.len - 1);
        // A file whose code is not SPIR-V: refused, the buffer stays as it was.
        let mut bad = bin.clone();
        let at = code.offset;
        bad[at] ^= 0xFF;
        let (mut broken, _) = lazy(&bad);
        let mut out = Vec::with_capacity(64);
        out.push(7);
        assert!(!broken.read_spv(code, &mut out));
        assert_eq!(out, [7]);
    }

    #[test]
    fn a_pack_with_the_code_before_the_index_is_read_whole() {
        let mut bin = sample_pack();
        // spv_offset before index_offset: no lazy head.
        bin[40..48].copy_from_slice(&(HEADER_SIZE as u64).to_le_bytes());
        assert_eq!(lazy_head_len(&bin[..HEADER_SIZE], bin.len()), None);
    }

    #[test]
    fn parses_v1_spvpack_and_looks_up_sorted_hashes() {
        let (h_a, h_b) = (H_A, H_B);
        let mut pack = SpvPack::parse(sample_pack()).unwrap();
        assert_eq!(pack.entry_count(), 2);

        let view_a = pack.lookup(h_a).unwrap();
        assert_eq!(view_a.stage, 0);
        assert_eq!(view_a.spv_word_count, 5);
        assert_eq!(view_a.entry_point, "main");
        assert_eq!(view_a.builtin_in_mask, 1);

        let view_b = pack.lookup(h_b).unwrap();
        assert_eq!(view_b.stage, 1);
        assert_eq!(rd32(&code_of(&mut pack, h_b).unwrap(), 8), 1);

        assert!(pack.lookup([0xFF; 8]).is_none());
    }

    #[test]
    fn parses_switch2_pack_json_overrides() {
        let json = r#"{
  "schema_version": 1,
  "title_id": "01002b30028f6000",
  "resolution_scale": 1.5,
  "present_interval": 1,
  "target_fps": 60,
  "docked_width": 2560,
  "docked_height": 1440,
  "handheld_width": 1280,
  "handheld_height": 720,
  "flip_y": true,
  "remap_ndc_z": false
}"#;
        let cfg = parse_switch2_pack_meta(json);
        assert_eq!(cfg.resolution_scale, 1.5);
        assert_eq!(cfg.present_interval, 1);
        assert_eq!(cfg.target_fps, 60);
        assert_eq!(cfg.docked_width, 2560);
        assert_eq!(cfg.docked_height, 1440);
        assert!(cfg.flip_y);
        assert!(!cfg.remap_ndc_z);

        let null_pi = parse_switch2_pack_meta(r#"{"present_interval": null}"#);
        assert_eq!(null_pi.present_interval, -1);
    }
}
