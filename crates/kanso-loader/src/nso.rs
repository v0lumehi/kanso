//! NSO0 decompression, optional IPS/IPS32 patching, `.data.rel.ro` boundary adjustment,
//! and conversion into page-aligned NRO0 images loadable by `ldrRoLoadNro`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use kanso_core::nso_patch::{lz4_decompress_block_into, patch_nso_bytes, read_nso_build_id};

pub const PAGE_SIZE: usize = 0x1000;
const NSO_HEADER_SIZE: usize = 0x100;

/// Callback for decompressing a transcoded Zstd frame into `dst` (returns decompressed bytes, or 0 on error).
pub type ZstdDecompressFn = unsafe extern "C" fn(dst: *mut u8, dst_cap: usize, src: *const u8, src_len: usize) -> usize;

/// Converted NRO0 executable ready to map via `ldrRoLoadNro`.
#[derive(Clone, Debug)]
pub struct Nro0Image {
    pub nro_bytes: Vec<u8>,
    pub bss_size: usize,
    pub build_id: [u8; 32],
    pub game_base_offset: usize,
    pub text_size_raw: usize,
    pub ro_start: usize,
    pub data_start: usize,
    pub mod0_offset: usize,
}

#[inline]
pub(crate) fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
pub(crate) fn rd64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7]])
}

#[inline]
pub(crate) fn wr32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
pub(crate) fn align_up(val: usize, align: usize) -> usize {
    (val + align - 1) & !(align - 1)
}

#[inline]
fn align_down(val: usize, align: usize) -> usize {
    val & !(align - 1)
}

/// Scans `MOD0` -> `PT_DYNAMIC` inside `flat` to find the `.bss` end offset and lowest
/// relocation target inside `[ro_start, data_start)` so `.data.rel.ro` gets mapped `RW-`.
fn inspect_flat_relro(flat: &[u8], ro_start: usize, data_start: usize) -> (Option<usize>, usize) {
    if flat.len() < 8 {
        return (None, 0);
    }
    let mod0_off = rd32(flat, 4) as usize;
    if mod0_off.saturating_add(0x1C) > flat.len() || &flat[mod0_off..mod0_off + 4] != b"MOD0" {
        return (None, 0);
    }

    let dyn_rel = rd32(flat, mod0_off + 4) as i32 as isize;
    let bss_end_rel = rd32(flat, mod0_off + 12) as i32 as isize;
    let dyn_off = (mod0_off as isize + dyn_rel) as usize;
    let mod0_bss_end = (mod0_off as isize + bss_end_rel).max(0) as usize;

    if dyn_off >= flat.len() {
        return (None, mod0_bss_end);
    }

    let mut rela_off = 0usize;
    let mut rela_sz = 0usize;
    let mut jmprel_off = 0usize;
    let mut pltrel_sz = 0usize;
    let mut relr_off = 0usize;
    let mut relr_sz = 0usize;

    let mut cur = dyn_off;
    while cur + 16 <= flat.len() {
        let tag = rd64(flat, cur) as i64;
        let val = rd64(flat, cur + 8) as usize;
        cur += 16;
        match tag {
            0 => break,
            7 => rela_off = val,
            8 => rela_sz = val,
            23 => jmprel_off = val,
            2 => pltrel_sz = val,
            35 => relr_sz = val,
            36 => relr_off = val,
            _ => {}
        }
    }

    let mut min_ro: Option<usize> = None;
    let mut consider = |off: usize| {
        if off >= ro_start && off < data_start {
            min_ro = Some(min_ro.map_or(off, |m| m.min(off)));
        }
    };

    for (tab_off, tab_sz) in [(rela_off, rela_sz), (jmprel_off, pltrel_sz)] {
        if tab_off == 0 || tab_sz == 0 || tab_off >= flat.len() {
            continue;
        }
        let end = tab_off.saturating_add(tab_sz).min(flat.len());
        let mut p = tab_off;
        while p + 24 <= end {
            let r_offset = rd64(flat, p) as usize;
            consider(r_offset);
            p += 24;
        }
    }

    if relr_off != 0 && relr_sz != 0 && relr_off < flat.len() {
        let end = relr_off.saturating_add(relr_sz).min(flat.len());
        let mut p = relr_off;
        let mut where_addr = 0usize;
        while p + 8 <= end {
            let entry = rd64(flat, p);
            p += 8;
            if (entry & 1) == 0 {
                where_addr = entry as usize;
                consider(where_addr);
                where_addr = where_addr.saturating_add(8);
            } else {
                let mut bits = entry >> 1;
                for i in 0..63 {
                    if (bits & 1) != 0 {
                        consider(where_addr + i * 8);
                    }
                    bits >>= 1;
                }
                where_addr = where_addr.saturating_add(63 * 8);
            }
        }
    }

    (min_ro, mod0_bss_end)
}

/// Converts a raw NSO0 binary (with optional `.ips`/`.ips32` patch blobs) into a page-aligned
/// `NRO0` image suitable for `ldrRoLoadNro`.
pub fn nso_to_nro0(nso_bytes: &[u8], patches: &[&[u8]]) -> Result<Nro0Image, String> {
    nso_to_nro0_with_zstd(nso_bytes, patches, None)
}

/// Converts a raw NSO0 binary (LZ4 or Switch 2 SDK 22+ ZBIC compressed) into a page-aligned
/// `NRO0` image suitable for `ldrRoLoadNro`.
pub fn nso_to_nro0_with_zstd(
    nso_bytes: &[u8],
    patches: &[&[u8]],
    zstd_fn: Option<ZstdDecompressFn>,
) -> Result<Nro0Image, String> {
    let patched_owned;
    let nso: &[u8] = if !patches.is_empty() {
        patched_owned = patch_nso_bytes(nso_bytes.to_vec(), patches)?;
        &patched_owned
    } else {
        nso_bytes
    };
    let mut nro = vec![0u8; nro0_size(nso)?];
    let layout = nso_to_nro0_into(nso, zstd_fn, &mut nro)?;
    Ok(Nro0Image {
        nro_bytes: nro,
        bss_size: layout.bss_size,
        build_id: layout.build_id,
        game_base_offset: layout.game_base_offset,
        text_size_raw: layout.text_size_raw,
        ro_start: layout.ro_start,
        data_start: layout.data_start,
        mod0_offset: layout.mod0_offset,
    })
}

/// Where the parts of a converted `NRO0` image lie (the image itself is in the caller's buffer).
#[derive(Clone, Copy, Debug)]
pub struct Nro0Layout {
    pub bss_size: usize,
    pub build_id: [u8; 32],
    pub game_base_offset: usize,
    pub text_size_raw: usize,
    pub ro_start: usize,
    pub data_start: usize,
    pub mod0_offset: usize,
}

/// One NSO segment as its header gives it.
#[derive(Clone, Copy)]
struct Segment {
    file_off: usize,
    mem_off: usize,
    decomp_sz: usize,
    packed_sz: usize,
    compressed: bool,
    /// Bytes the segment fills in memory.
    len: usize,
}

fn read_segments_from_header(hdr: &[u8], file_len: usize) -> Result<[Segment; 3], String> {
    if hdr.len() < NSO_HEADER_SIZE || &hdr[0..4] != b"NSO0" {
        return Err(String::from("Invalid NSO0 header"));
    }
    let flags = rd32(hdr, 0x0C);
    let mut segs = [Segment { file_off: 0, mem_off: 0, decomp_sz: 0, packed_sz: 0, compressed: false, len: 0 }; 3];
    for (i, seg) in segs.iter_mut().enumerate() {
        let off = 0x10 + i * 0x10;
        let file_off = rd32(hdr, off) as usize;
        let mem_off = rd32(hdr, off + 4) as usize;
        let decomp_sz = rd32(hdr, off + 8) as usize;
        let compressed = (flags & (1u32 << i)) != 0;
        let packed_sz = if compressed { rd32(hdr, 0x60 + i * 4) as usize } else { decomp_sz };
        if file_off > file_len || packed_sz > file_len - file_off || (packed_sz > 0 && file_off < NSO_HEADER_SIZE) {
            return Err(format!("NSO segment {i} out of bounds"));
        }
        // A compressed segment with no size given keeps its packed bytes, as an uncompressed one does.
        let len = if compressed && decomp_sz > 0 { decomp_sz } else { packed_sz };
        *seg = Segment { file_off, mem_off, decomp_sz, packed_sz, compressed, len };
    }
    Ok(segs)
}

fn read_segments(nso: &[u8]) -> Result<[Segment; 3], String> {
    read_segments_from_header(nso, nso.len())
}

/// Offsets of the flat image (without the NRO header page): text end, rodata start and end,
/// data start before the `.data.rel.ro` check, and the flat length.
fn flat_offsets(segs: &[Segment; 3]) -> (usize, usize, usize, usize) {
    let text_size_raw = segs[0].mem_off.saturating_add(segs[0].len);
    let text_end = align_up(text_size_raw, PAGE_SIZE);
    let ro_start = if segs[1].len == 0 && segs[1].mem_off == 0 {
        text_end
    } else {
        align_down(segs[1].mem_off, PAGE_SIZE).max(text_end)
    };
    let ro_end = align_up(segs[1].mem_off.saturating_add(segs[1].len), PAGE_SIZE).max(ro_start);
    let data_start = if segs[2].len == 0 && segs[2].mem_off == 0 {
        ro_end
    } else {
        align_down(segs[2].mem_off, PAGE_SIZE).max(ro_end)
    };
    let data_end = segs[2].mem_off.saturating_add(segs[2].len).max(data_start);
    (ro_start, data_start, text_size_raw, align_up(data_end, PAGE_SIZE))
}

/// Size in bytes of the `NRO0` image for an NSO0 whose header (`>= 0x100`) and file length are known.
pub fn nro0_size_from_header(hdr: &[u8], file_len: usize) -> Result<usize, String> {
    let segs = read_segments_from_header(hdr, file_len)?;
    let (_, _, _, flat_len) = flat_offsets(&segs);
    Ok(PAGE_SIZE + flat_len)
}

/// Size in bytes of the `NRO0` image that [`nso_to_nro0_into`] writes for `nso` (already patched).
pub fn nro0_size(nso: &[u8]) -> Result<usize, String> {
    nro0_size_from_header(nso, nso.len())
}

fn decompress_segment_into(
    i: usize,
    is_zbic: bool,
    seg: &Segment,
    raw: &[u8],
    dst: &mut [u8],
    zstd_fn: Option<ZstdDecompressFn>,
) -> Result<(), String> {
    if seg.compressed && seg.decomp_sz > 0 {
        if is_zbic && raw.len() >= 4 && &raw[0..4] == b"ZBIC" {
            let zstd_cb = zstd_fn.ok_or_else(|| String::from("ZBIC NSO requires zstd decompressor"))?;
            let frames = crate::zbic::zbic_to_zstd(raw)?;
            let got = unsafe { zstd_cb(dst.as_mut_ptr(), dst.len(), frames.as_ptr(), frames.len()) };
            if got != seg.decomp_sz {
                return Err(format!(
                    "ZBIC Zstd decompression failed for NSO segment {i} (got {got}, expected {})",
                    seg.decomp_sz
                ));
            }
        } else if !lz4_decompress_block_into(raw, dst) {
            return Err(format!("LZ4 decompression failed for NSO segment {i}"));
        }
    } else {
        dst.copy_from_slice(raw);
    }
    Ok(())
}

fn finalize_nro0(hdr: &[u8], segs: &[Segment; 3], out: &mut [u8]) -> Nro0Layout {
    let (ro_start, mut data_start, text_size_raw, flat_len) = flat_offsets(segs);
    let build_id = read_nso_build_id(hdr).unwrap_or([0u8; 32]);
    let nso_bss_size = rd32(hdr, 0x3C) as usize;
    let total_size = PAGE_SIZE + flat_len;

    let flat = &out[PAGE_SIZE..];
    let (min_ro_reloc, mod0_bss_end) = inspect_flat_relro(flat, ro_start, data_start);
    if let Some(min_off) = min_ro_reloc {
        data_start = align_down(min_off, PAGE_SIZE).max(ro_start);
    }
    let orig_w0 = if flat.len() >= 4 { rd32(flat, 0) } else { 0 };
    let orig_mod0 = if flat.len() >= 8 { rd32(flat, 4) as usize } else { 0 };
    let orig_w2 = if flat.len() >= 12 { rd32(flat, 8) as usize } else { 0 };
    let extra_bss = mod0_bss_end.saturating_sub(flat_len);
    let bss_size = align_up(nso_bss_size.max(extra_bss), PAGE_SIZE);

    // NroStart at 0x00..0x0C (carry Switch 2 SDK module-table second word when present)
    wr32(out, 0x00, orig_w0);
    wr32(out, 0x04, (PAGE_SIZE + orig_mod0) as u32);
    wr32(out, 0x08, if orig_w2 != 0 { (PAGE_SIZE + orig_w2) as u32 } else { 0 });
    // NroHeader at 0x10
    out[0x10..0x14].copy_from_slice(b"NRO0");
    wr32(out, 0x18, total_size as u32);
    // segments[0]: header page + .text (mapped R-X)
    wr32(out, 0x20, 0);
    wr32(out, 0x24, (PAGE_SIZE + ro_start) as u32);
    // segments[1]: .rodata (mapped R--)
    wr32(out, 0x28, (PAGE_SIZE + ro_start) as u32);
    wr32(out, 0x2C, (data_start - ro_start) as u32);
    // segments[2]: .data (mapped RW-)
    wr32(out, 0x30, (PAGE_SIZE + data_start) as u32);
    wr32(out, 0x34, (flat_len - data_start) as u32);
    // bss_size & build_id
    wr32(out, 0x38, bss_size as u32);
    out[0x40..0x60].copy_from_slice(&build_id);

    Nro0Layout {
        bss_size,
        build_id,
        game_base_offset: PAGE_SIZE,
        text_size_raw,
        ro_start,
        data_start,
        mod0_offset: orig_mod0,
    }
}

/// Converts `nso` (already patched) into an `NRO0` image in `out`, which must be [`nro0_size`] bytes.
/// Each segment is decompressed straight into its place in `out`: a large game module needs no
/// second whole copy on the heap (Mario Kart World's main is 55 MiB; the loader's heap is 256 MiB
/// in blocks of 32 MiB, and the copies did not fit).
pub fn nso_to_nro0_into(nso: &[u8], zstd_fn: Option<ZstdDecompressFn>, out: &mut [u8]) -> Result<Nro0Layout, String> {
    let segs = read_segments(nso)?;
    let (_, _, _, flat_len) = flat_offsets(&segs);
    let total_size = PAGE_SIZE + flat_len;
    if out.len() != total_size {
        return Err(format!("NRO0 buffer is {} bytes, the image needs {total_size}", out.len()));
    }
    out.fill(0);
    let is_zbic = (rd32(nso, 0x0C) & 0x80) != 0;
    {
        let flat = &mut out[PAGE_SIZE..];
        for (i, seg) in segs.iter().enumerate() {
            if seg.len == 0 {
                continue;
            }
            let raw = &nso[seg.file_off..seg.file_off + seg.packed_sz];
            let dst = &mut flat[seg.mem_off..seg.mem_off + seg.len];
            decompress_segment_into(i, is_zbic, seg, raw, dst, zstd_fn)?;
        }
    }
    Ok(finalize_nro0(nso, &segs, out))
}

/// Streams an unpatched `NSO0` one segment at a time directly into `out`, holding only the single
/// active compressed segment on the heap (and zero heap buffers for uncompressed segments).
pub fn nso_to_nro0_streaming<R>(
    hdr: &[u8],
    file_len: usize,
    zstd_fn: Option<ZstdDecompressFn>,
    out: &mut [u8],
    mut read_range: R,
) -> Result<Nro0Layout, String>
where
    R: FnMut(usize, &mut [u8]) -> Result<(), String>,
{
    let segs = read_segments_from_header(hdr, file_len)?;
    let (_, _, _, flat_len) = flat_offsets(&segs);
    let total_size = PAGE_SIZE + flat_len;
    if out.len() != total_size {
        return Err(format!("NRO0 buffer is {} bytes, the image needs {total_size}", out.len()));
    }
    out.fill(0);
    let is_zbic = (rd32(hdr, 0x0C) & 0x80) != 0;
    {
        let flat = &mut out[PAGE_SIZE..];
        for (i, seg) in segs.iter().enumerate() {
            if seg.len == 0 {
                continue;
            }
            let dst = &mut flat[seg.mem_off..seg.mem_off + seg.len];
            if !seg.compressed || seg.decomp_sz == 0 {
                read_range(seg.file_off, dst)?;
            } else {
                let mut packed = vec![0u8; seg.packed_sz];
                read_range(seg.file_off, &mut packed)?;
                decompress_segment_into(i, is_zbic, seg, &packed, dst, zstd_fn)?;
            }
        }
    }
    Ok(finalize_nro0(hdr, &segs, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_nso0_and_lowers_data_start_for_rodata_relro() {
        let mut flat = vec![0u8; 0x4000];
        // MOD0 at 0x100
        wr32(&mut flat, 0x04, 0x100);
        flat[0x100..0x104].copy_from_slice(b"MOD0");
        // dynamic at 0x120 -> rel from 0x100 = +0x20
        wr32(&mut flat, 0x104, 0x20);
        // bss end = 0x5200 (mod0 + 0x5100)
        wr32(&mut flat, 0x10C, 0x5100);

        // PT_DYNAMIC at 0x120: DT_RELA (0x1500), DT_RELASZ (24), DT_NULL
        let write_dyn = |buf: &mut [u8], idx: usize, tag: i64, val: u64| {
            let off = 0x120 + idx * 16;
            buf[off..off + 8].copy_from_slice(&tag.to_le_bytes());
            buf[off + 8..off + 16].copy_from_slice(&val.to_le_bytes());
        };
        write_dyn(&mut flat, 0, 7, 0x1500);
        write_dyn(&mut flat, 1, 8, 24);
        write_dyn(&mut flat, 2, 0, 0);

        // Relocation inside .rodata at offset 0x2200 (.data.rel.ro page at 0x2000)
        flat[0x1500..0x1508].copy_from_slice(&0x2200u64.to_le_bytes());
        flat[0x1508..0x1510].copy_from_slice(&1027u64.to_le_bytes());

        // Pack into uncompressed NSO0 with text=[0..0x1000], ro=[0x1000..0x3000], data=[0x3000..0x4000]
        let mut nso = vec![0u8; 0x100 + flat.len()];
        nso[0..4].copy_from_slice(b"NSO0");
        wr32(&mut nso, 0x10, 0x100);
        wr32(&mut nso, 0x14, 0x0000);
        wr32(&mut nso, 0x18, 0x1000);
        wr32(&mut nso, 0x20, 0x1100);
        wr32(&mut nso, 0x24, 0x1000);
        wr32(&mut nso, 0x28, 0x2000);
        wr32(&mut nso, 0x30, 0x3100);
        wr32(&mut nso, 0x34, 0x3000);
        wr32(&mut nso, 0x38, 0x1000);
        wr32(&mut nso, 0x3C, 0x400);
        nso[0x40..0x44].copy_from_slice(b"\xAA\xBB\xCC\xDD");
        nso[0x100..].copy_from_slice(&flat);

        let img = nso_to_nro0(&nso, &[]).unwrap();
        assert_eq!(&img.nro_bytes[0x10..0x14], b"NRO0");
        assert_eq!(rd32(&img.nro_bytes, 0x04), 0x1100);
        assert_eq!(img.ro_start, 0x1000);
        // Relocated .rodata page 0x2000 moved into RW .data!
        assert_eq!(img.data_start, 0x2000);
        assert_eq!(rd32(&img.nro_bytes, 0x24), 0x2000); // text size = 0x1000 hdr + 0x1000 text
        assert_eq!(rd32(&img.nro_bytes, 0x2C), 0x1000); // ro size = 0x1000
        assert_eq!(rd32(&img.nro_bytes, 0x34), 0x2000); // data size = 0x2000
        assert_eq!(img.bss_size, 0x2000); // aligned from MOD0 bss_end 0x5200 - 0x4000 = 0x1200 -> 0x2000
    }

    /// An NSO with an LZ4 text segment (8 literal bytes) at 0 and an uncompressed data segment at 0x1000.
    fn small_lz4_nso() -> Vec<u8> {
        let text_lz4: [u8; 9] = [0x80, 1, 2, 3, 4, 5, 6, 7, 8];
        let data = [0xEEu8; 0x10];
        let mut nso = vec![0u8; 0x100 + text_lz4.len() + data.len()];
        nso[0..4].copy_from_slice(b"NSO0");
        wr32(&mut nso, 0x0C, 0x1); // text compressed
        wr32(&mut nso, 0x10, 0x100);
        wr32(&mut nso, 0x14, 0x0);
        wr32(&mut nso, 0x18, 8);
        wr32(&mut nso, 0x60, text_lz4.len() as u32);
        let data_off = 0x100 + text_lz4.len();
        wr32(&mut nso, 0x30, data_off as u32);
        wr32(&mut nso, 0x34, 0x1000);
        wr32(&mut nso, 0x38, data.len() as u32);
        nso[0x100..data_off].copy_from_slice(&text_lz4);
        nso[data_off..].copy_from_slice(&data);
        nso
    }

    #[test]
    fn writes_the_image_straight_into_the_callers_buffer() {
        let nso = small_lz4_nso();
        let size = nro0_size(&nso).unwrap();
        assert_eq!(size, PAGE_SIZE + 0x2000);
        // A dirty buffer, as the NSO arena may hand out: every byte outside the segments must be 0.
        let mut out = vec![0x5Au8; size];
        let layout = nso_to_nro0_into(&nso, None, &mut out).unwrap();
        assert_eq!(&out[0x10..0x14], b"NRO0");
        assert_eq!(rd32(&out, 0x18) as usize, size);
        assert_eq!(&out[PAGE_SIZE..PAGE_SIZE + 8], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(out[PAGE_SIZE + 8..PAGE_SIZE + 0x1000].iter().all(|&b| b == 0));
        assert_eq!(&out[PAGE_SIZE + 0x1000..PAGE_SIZE + 0x1010], &[0xEE; 0x10]);
        assert!(out[PAGE_SIZE + 0x1010..].iter().all(|&b| b == 0));
        assert_eq!(layout.data_start, 0x1000);
        // The Vec form gives the same bytes.
        assert_eq!(nso_to_nro0(&nso, &[]).unwrap().nro_bytes, out);
    }

    #[test]
    fn refuses_a_buffer_of_the_wrong_size() {
        let nso = small_lz4_nso();
        let size = nro0_size(&nso).unwrap();
        let mut out = vec![0u8; size - PAGE_SIZE];
        assert!(nso_to_nro0_into(&nso, None, &mut out).is_err());
    }

    #[test]
    fn streaming_conversion_matches_in_memory_conversion_byte_for_byte() {
        let nso = small_lz4_nso();
        let hdr = &nso[..NSO_HEADER_SIZE];
        let size = nro0_size_from_header(hdr, nso.len()).unwrap();
        assert_eq!(size, nro0_size(&nso).unwrap());

        let mut expected = vec![0u8; size];
        let expected_layout = nso_to_nro0_into(&nso, None, &mut expected).unwrap();

        let mut streamed = vec![0xA5u8; size];
        let streamed_layout = nso_to_nro0_streaming(hdr, nso.len(), None, &mut streamed, |off, dst| {
            dst.copy_from_slice(&nso[off..off + dst.len()]);
            Ok(())
        })
        .unwrap();

        assert_eq!(streamed, expected);
        assert_eq!(streamed_layout.bss_size, expected_layout.bss_size);
        assert_eq!(streamed_layout.data_start, expected_layout.data_start);
        assert_eq!(streamed_layout.build_id, expected_layout.build_id);
    }
}
