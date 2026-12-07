//! NVN pipeline state objects using exact bit-packing matching `ovk_nvn_state.c`
//! and `ovk_vk_pipe.c` for bit-for-bit Vulkan replay compatibility.

use core::ffi::{c_char, c_void};
use core::ptr;
use kanso_abi::OvkProcEntry;

type Field = (u32, u32);
const TARGETS: i32 = 8;
const BLEND_ADV_MODE_MAX: i32 = 0x32;

const BL_TARGET: Field = (0, 3);
const BL_SRC_RGB: Field = (3, 7);
const BL_DST_RGB: Field = (10, 7);
const BL_SRC_A: Field = (17, 7);
const BL_DST_A: Field = (24, 7);
const BL_EQ_RGB: Field = (31, 3);
const BL_EQ_A: Field = (34, 3);
const BL_ADV: Field = (37, 6);
const BL_ADV_NPM: Field = (43, 1);
const BL_ADV_OVL: Field = (44, 2);
const BL_ADV_DST_FREE: Field = (46, 1);
const COLOR_BLEND_EN: Field = (0, 8);
const COLOR_LOGIC_OP: Field = (8, 4);
const COLOR_ALPHA_FUNC: Field = (12, 4);
const PO_CULL: Field = (0, 2);
const PO_FRONT: Field = (2, 1);
const PO_MODE: Field = (3, 2);
const PO_OFFSET: Field = (5, 3);
const DS_DT: Field = (0, 1);
const DS_DW: Field = (1, 1);
const DS_DF: Field = (2, 4);
const DS_ST: Field = (6, 1);
const DS_SF_F: Field = (7, 4);
const DS_SF_B: Field = (11, 4);
const DS_FAIL_F: Field = (15, 4);
const DS_ZFAIL_F: Field = (19, 4);
const DS_ZPASS_F: Field = (23, 4);
const DS_FAIL_B: Field = (27, 4);
const DS_ZFAIL_B: Field = (31, 4);
const DS_ZPASS_B: Field = (35, 4);
const VA_FMT: Field = (0, 8);
const VA_OFFSET: Field = (8, 19);
const VA_STREAM: Field = (27, 5);
const MS_SIZE: usize = 10;
const MS_ENABLE: usize = 0;
const MS_SAMPLES: usize = 1;
const MS_A2C: usize = 2;
const MS_A2C_DITHER: usize = 3;
const MS_RASTER: usize = 4;
const MS_COV_MOD: usize = 5;
const MS_C2C_EN: usize = 6;
const MS_C2C_OUT: usize = 7;
const MS_SL_EN: usize = 8;
const MS_SL_GRID: usize = 9;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BlendState {
    pub target: u32, pub src_rgb: u32, pub dst_rgb: u32, pub src_alpha: u32, pub dst_alpha: u32,
    pub eq_rgb: u32, pub eq_alpha: u32, pub advanced_mode: u32,
    pub premultiplied_src: bool, pub normalized_dst: bool, pub overlap: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ColorState { pub blend_enable: u8, pub logic_op: u32, pub alpha_func: u32 }

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChannelMaskState { pub mask: u32 }
impl ChannelMaskState {
    pub const fn channels(&self, idx: u32) -> u8 {
        if idx < 8 { ((self.mask >> (idx * 4)) & 0xF) as u8 } else { 0 }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StencilFace { pub func: u32, pub fail: u32, pub zfail: u32, pub zpass: u32 }

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DepthStencilState {
    pub depth_test: bool, pub depth_write: bool, pub depth_func: u32,
    pub stencil_test: bool, pub front: StencilFace, pub back: StencilFace,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MultisampleState {
    pub enable: bool, pub samples: u8, pub alpha_to_coverage: bool, pub alpha_to_coverage_dither: bool,
    pub raster_samples: u8, pub coverage_modulation: u8, pub coverage_to_color: bool,
    pub coverage_to_color_output: u8, pub sample_locations: bool, pub sample_locations_grid: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PolygonState { pub cull_face: u32, pub front_face: u32, pub mode: u32, pub offset_enables: u32 }

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VertexAttribState { pub format: u32, pub offset: u32, pub stream: u32 }

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VertexStreamState { pub stride: u32, pub divisor: u32 }

const fn mask64(f: Field) -> u64 { (if f.1 >= 64 { u64::MAX } else { (1u64 << f.1) - 1 }) << f.0 }
const fn pack64(word: u64, f: Field, val: u32) -> u64 { (word & !mask64(f)) | (((val as u64) << f.0) & mask64(f)) }
const fn unpack64(word: u64, f: Field) -> u32 { ((word & mask64(f)) >> f.0) as u32 }
const fn arg_bool(v: u32) -> bool { (v & 0xFF) != 0 }
unsafe fn load32(s: *const c_void, def: u32) -> u32 { if s.is_null() { def } else { ptr::read_unaligned(s as *const u32) } }
unsafe fn store32(s: *mut c_void, w: u32) { if !s.is_null() { ptr::write_unaligned(s as *mut u32, w); } }
unsafe fn load64(s: *const c_void, def: u64) -> u64 { if s.is_null() { def } else { ptr::read_unaligned(s as *const u64) } }
unsafe fn store64(s: *mut c_void, w: u64) { if !s.is_null() { ptr::write_unaligned(s as *mut u64, w); } }
unsafe fn put32(s: *mut c_void, f: Field, v: u32) { if !s.is_null() { store32(s, pack64(load32(s, 0) as u64, f, v) as u32); } }
unsafe fn put64(s: *mut c_void, f: Field, v: u32) { if !s.is_null() { store64(s, pack64(load64(s, 0), f, v)); } }
unsafe fn out_i32(p: *mut i32, v: u32) { if !p.is_null() { ptr::write_unaligned(p, v as i32); } }
unsafe fn out_bool(p: *mut u8, v: bool) { if !p.is_null() { ptr::write_unaligned(p, u8::from(v)); } }

pub const BLEND_DEFAULTS: u64 = pack64(pack64(pack64(pack64(pack64(pack64(0,
    BL_SRC_RGB, 2), BL_DST_RGB, 1), BL_SRC_A, 2), BL_DST_A, 1), BL_EQ_RGB, 1), BL_EQ_A, 1);
pub const COLOR_DEFAULTS: u32 = pack64(pack64(0, COLOR_LOGIC_OP, 3), COLOR_ALPHA_FUNC, 8) as u32;
pub const POLY_DEFAULTS: u32 = pack64(pack64(0, PO_FRONT, 1), PO_MODE, 2) as u32;
pub const DEPTH_STENCIL_DEFAULTS: u64 = pack64(pack64(pack64(pack64(pack64(pack64(pack64(pack64(
    pack64(pack64(0, DS_DW, 1), DS_DF, 2), DS_SF_F, 8), DS_SF_B, 8), DS_FAIL_F, 1),
    DS_ZFAIL_F, 1), DS_ZPASS_F, 1), DS_FAIL_B, 1), DS_ZFAIL_B, 1), DS_ZPASS_B, 1);

pub const fn decode_blend(w: u64) -> BlendState {
    BlendState {
        target: unpack64(w, BL_TARGET), src_rgb: unpack64(w, BL_SRC_RGB),
        dst_rgb: unpack64(w, BL_DST_RGB), src_alpha: unpack64(w, BL_SRC_A),
        dst_alpha: unpack64(w, BL_DST_A), eq_rgb: unpack64(w, BL_EQ_RGB),
        eq_alpha: unpack64(w, BL_EQ_A), advanced_mode: unpack64(w, BL_ADV),
        premultiplied_src: unpack64(w, BL_ADV_NPM) == 0,
        normalized_dst: unpack64(w, BL_ADV_DST_FREE) == 0, overlap: unpack64(w, BL_ADV_OVL),
    }
}
pub const fn decode_color(w: u32) -> ColorState {
    let w = w as u64;
    ColorState { blend_enable: unpack64(w, COLOR_BLEND_EN) as u8, logic_op: unpack64(w, COLOR_LOGIC_OP), alpha_func: unpack64(w, COLOR_ALPHA_FUNC) }
}
pub const fn decode_polygon(w: u32) -> PolygonState {
    let w = w as u64;
    PolygonState { cull_face: unpack64(w, PO_CULL), front_face: unpack64(w, PO_FRONT), mode: unpack64(w, PO_MODE), offset_enables: unpack64(w, PO_OFFSET) }
}
pub const fn decode_depth_stencil(w: u64) -> DepthStencilState {
    DepthStencilState {
        depth_test: unpack64(w, DS_DT) != 0, depth_write: unpack64(w, DS_DW) != 0,
        depth_func: unpack64(w, DS_DF), stencil_test: unpack64(w, DS_ST) != 0,
        front: StencilFace { func: unpack64(w, DS_SF_F), fail: unpack64(w, DS_FAIL_F), zfail: unpack64(w, DS_ZFAIL_F), zpass: unpack64(w, DS_ZPASS_F) },
        back: StencilFace { func: unpack64(w, DS_SF_B), fail: unpack64(w, DS_FAIL_B), zfail: unpack64(w, DS_ZFAIL_B), zpass: unpack64(w, DS_ZPASS_B) },
    }
}
pub const fn decode_multisample(b: [u8; MS_SIZE]) -> MultisampleState {
    MultisampleState {
        enable: b[MS_ENABLE] != 0, samples: b[MS_SAMPLES], alpha_to_coverage: b[MS_A2C] != 0,
        alpha_to_coverage_dither: b[MS_A2C_DITHER] != 0, raster_samples: b[MS_RASTER],
        coverage_modulation: b[MS_COV_MOD], coverage_to_color: b[MS_C2C_EN] != 0,
        coverage_to_color_output: b[MS_C2C_OUT], sample_locations: b[MS_SL_EN] != 0,
        sample_locations_grid: b[MS_SL_GRID] != 0,
    }
}
pub const fn decode_vertex_attrib(w: u32) -> VertexAttribState {
    let w = w as u64;
    VertexAttribState { format: unpack64(w, VA_FMT), offset: unpack64(w, VA_OFFSET), stream: unpack64(w, VA_STREAM) }
}
pub const fn decode_vertex_stream(w: u64) -> VertexStreamState {
    VertexStreamState { stride: w as u32, divisor: (w >> 32) as u32 }
}

macro_rules! field_rw {
    (u32, $set:ident, $get:ident, $field:expr, $def:expr) => {
        unsafe extern "C" fn $set(s: *mut c_void, v: i32) { put32(s, $field, v as u32); }
        unsafe extern "C" fn $get(s: *const c_void) -> i32 { unpack64(load32(s, $def) as u64, $field) as i32 }
    };
    (u64, $set:ident, $get:ident, $field:expr, $def:expr) => {
        unsafe extern "C" fn $set(s: *mut c_void, v: i32) { put64(s, $field, v as u32); }
        unsafe extern "C" fn $get(s: *const c_void) -> i32 { unpack64(load64(s, $def), $field) as i32 }
    };
    (flag64, $set:ident, $get:ident, $field:expr, $def:expr) => {
        unsafe extern "C" fn $set(s: *mut c_void, v: u32) { put64(s, $field, u32::from(arg_bool(v))); }
        unsafe extern "C" fn $get(s: *const c_void) -> u32 { u32::from(unpack64(load64(s, $def), $field) != 0) }
    };
    (ms_flag, $set:ident, $get:ident, $off:expr) => {
        unsafe extern "C" fn $set(s: *mut c_void, v: u32) { if !s.is_null() { ptr::write((s as *mut u8).add($off), u8::from(arg_bool(v))); } }
        unsafe extern "C" fn $get(s: *const c_void) -> u32 { if s.is_null() { 0 } else { u32::from(ptr::read((s as *const u8).add($off)) != 0) } }
    };
    (ms_int, $set:ident, $get:ident, $off:expr) => {
        unsafe extern "C" fn $set(s: *mut c_void, v: i32) { if !s.is_null() { ptr::write((s as *mut u8).add($off), v as u8); } }
        unsafe extern "C" fn $get(s: *const c_void) -> i32 { if s.is_null() { 0 } else { i32::from(ptr::read((s as *const u8).add($off))) } }
    };
}

unsafe extern "C" fn blend_set_defaults(s: *mut c_void) { store64(s, BLEND_DEFAULTS); }
field_rw!(u64, blend_set_target, blend_get_target, BL_TARGET, 0);
field_rw!(u64, blend_set_overlap, blend_get_overlap, BL_ADV_OVL, 0);
unsafe extern "C" fn blend_set_adv_mode(s: *mut c_void, mode: i32) {
    put64(s, BL_ADV, if (0..=BLEND_ADV_MODE_MAX).contains(&mode) { mode as u32 } else { 0 });
}
unsafe extern "C" fn blend_get_adv_mode(s: *const c_void) -> i32 { unpack64(load64(s, 0), BL_ADV) as i32 }
unsafe extern "C" fn blend_set_func(s: *mut c_void, sr: i32, dr: i32, sa: i32, da: i32) {
    if s.is_null() { return; }
    let w = pack64(pack64(pack64(pack64(load64(s, 0), BL_SRC_RGB, sr as u32), BL_DST_RGB, dr as u32), BL_SRC_A, sa as u32), BL_DST_A, da as u32);
    store64(s, w);
}
unsafe extern "C" fn blend_set_equation(s: *mut c_void, er: i32, ea: i32) {
    if s.is_null() { return; }
    store64(s, pack64(pack64(load64(s, 0), BL_EQ_RGB, er as u32), BL_EQ_A, ea as u32));
}
unsafe extern "C" fn blend_set_premultiplied(s: *mut c_void, v: u32) { put64(s, BL_ADV_NPM, u32::from(!arg_bool(v))); }
unsafe extern "C" fn blend_set_normalized(s: *mut c_void, v: u32) { put64(s, BL_ADV_DST_FREE, u32::from(!arg_bool(v))); }
unsafe extern "C" fn blend_get_premultiplied(s: *const c_void) -> u32 { u32::from(unpack64(load64(s, 0), BL_ADV_NPM) == 0) }
unsafe extern "C" fn blend_get_normalized(s: *const c_void) -> u32 { u32::from(unpack64(load64(s, 0), BL_ADV_DST_FREE) == 0) }
unsafe extern "C" fn blend_get_func(s: *const c_void, sr: *mut i32, dr: *mut i32, sa: *mut i32, da: *mut i32) {
    let w = load64(s, 0);
    out_i32(sr, unpack64(w, BL_SRC_RGB)); out_i32(dr, unpack64(w, BL_DST_RGB));
    out_i32(sa, unpack64(w, BL_SRC_A)); out_i32(da, unpack64(w, BL_DST_A));
}
unsafe extern "C" fn blend_get_equation(s: *const c_void, er: *mut i32, ea: *mut i32) {
    let w = load64(s, 0);
    out_i32(er, unpack64(w, BL_EQ_RGB)); out_i32(ea, unpack64(w, BL_EQ_A));
}

unsafe extern "C" fn color_set_defaults(s: *mut c_void) { store32(s, COLOR_DEFAULTS); }
unsafe extern "C" fn color_set_blend_enable(s: *mut c_void, idx: i32, en: u32) {
    if s.is_null() || !(0..TARGETS).contains(&idx) { return; }
    let w = load32(s, 0);
    let bit = 1u32 << idx;
    store32(s, if arg_bool(en) { w | bit } else { w & !bit });
}
unsafe extern "C" fn color_get_blend_enable(s: *const c_void, idx: i32) -> u32 {
    if s.is_null() || !(0..TARGETS).contains(&idx) { 0 } else { (load32(s, 0) >> idx) & 1 }
}
field_rw!(u32, color_set_logic_op, color_get_logic_op, COLOR_LOGIC_OP, COLOR_DEFAULTS);
field_rw!(u32, color_set_alpha_test, color_get_alpha_test, COLOR_ALPHA_FUNC, COLOR_DEFAULTS);

unsafe extern "C" fn chmask_set_defaults(s: *mut c_void) { store32(s, u32::MAX); }
unsafe extern "C" fn chmask_set(s: *mut c_void, idx: i32, r: u32, g: u32, b: u32, a: u32) {
    if s.is_null() || !(0..TARGETS).contains(&idx) { return; }
    let m = u32::from(arg_bool(r)) | (u32::from(arg_bool(g)) << 1) | (u32::from(arg_bool(b)) << 2) | (u32::from(arg_bool(a)) << 3);
    let sh = (idx as u32) * 4;
    store32(s, (load32(s, 0) & !(0xFu32 << sh)) | (m << sh));
}
unsafe extern "C" fn chmask_get(s: *const c_void, idx: i32, r: *mut u8, g: *mut u8, b: *mut u8, a: *mut u8) {
    let m = if (0..TARGETS).contains(&idx) { (load32(s, u32::MAX) >> ((idx as u32) * 4)) & 0xF } else { 0 };
    out_bool(r, (m & 1) != 0); out_bool(g, (m & 2) != 0); out_bool(b, (m & 4) != 0); out_bool(a, (m & 8) != 0);
}

unsafe extern "C" fn poly_set_defaults(s: *mut c_void) { store32(s, POLY_DEFAULTS); }
field_rw!(u32, poly_set_cull, poly_get_cull, PO_CULL, 0);
field_rw!(u32, poly_set_front, poly_get_front, PO_FRONT, 1 << 2);
field_rw!(u32, poly_set_mode, poly_get_mode, PO_MODE, 2 << 3);
field_rw!(u32, poly_set_offset, poly_get_offset, PO_OFFSET, 0);

unsafe extern "C" fn ds_set_defaults(s: *mut c_void) { store64(s, DEPTH_STENCIL_DEFAULTS); }
field_rw!(flag64, ds_set_test, ds_get_test, DS_DT, 0);
field_rw!(flag64, ds_set_write, ds_get_write, DS_DW, 2);
field_rw!(u64, ds_set_func, ds_get_func, DS_DF, 8);
field_rw!(flag64, ds_set_stencil_test, ds_get_stencil_test, DS_ST, 0);
unsafe extern "C" fn ds_set_stencil_func(s: *mut c_void, faces: i32, func: i32) {
    if s.is_null() { return; }
    let mut w = load64(s, 0);
    if (faces & 1) != 0 { w = pack64(w, DS_SF_F, func as u32); }
    if (faces & 2) != 0 { w = pack64(w, DS_SF_B, func as u32); }
    store64(s, w);
}
unsafe extern "C" fn ds_set_stencil_op(s: *mut c_void, faces: i32, fail: i32, zfail: i32, zpass: i32) {
    if s.is_null() { return; }
    let mut w = load64(s, 0);
    if (faces & 1) != 0 {
        w = pack64(pack64(pack64(w, DS_FAIL_F, fail as u32), DS_ZFAIL_F, zfail as u32), DS_ZPASS_F, zpass as u32);
    }
    if (faces & 2) != 0 {
        w = pack64(pack64(pack64(w, DS_FAIL_B, fail as u32), DS_ZFAIL_B, zfail as u32), DS_ZPASS_B, zpass as u32);
    }
    store64(s, w);
}
unsafe extern "C" fn ds_get_stencil_func(s: *const c_void, face: i32) -> i32 {
    unpack64(load64(s, 0), if (face & 2) != 0 { DS_SF_B } else { DS_SF_F }) as i32
}
unsafe extern "C" fn ds_get_stencil_op(s: *const c_void, face: i32, fail: *mut i32, zfail: *mut i32, zpass: *mut i32) {
    let w = load64(s, 0);
    let (f0, f1, f2) = if (face & 2) != 0 { (DS_FAIL_B, DS_ZFAIL_B, DS_ZPASS_B) } else { (DS_FAIL_F, DS_ZFAIL_F, DS_ZPASS_F) };
    out_i32(fail, unpack64(w, f0)); out_i32(zfail, unpack64(w, f1)); out_i32(zpass, unpack64(w, f2));
}

unsafe extern "C" fn ms_set_defaults(s: *mut c_void) {
    if !s.is_null() {
        ptr::write_bytes(s as *mut u8, 0, MS_SIZE);
        ptr::write((s as *mut u8).add(MS_ENABLE), 1);
    }
}
field_rw!(ms_flag, ms_set_enable, ms_get_enable, MS_ENABLE);
field_rw!(ms_int, ms_set_samples, ms_get_samples, MS_SAMPLES);
field_rw!(ms_flag, ms_set_a2c, ms_get_a2c, MS_A2C);
field_rw!(ms_flag, ms_set_a2c_dither, ms_get_a2c_dither, MS_A2C_DITHER);
field_rw!(ms_int, ms_set_raster, ms_get_raster, MS_RASTER);
field_rw!(ms_int, ms_set_cov_mod, ms_get_cov_mod, MS_COV_MOD);
field_rw!(ms_flag, ms_set_c2c_en, ms_get_c2c_en, MS_C2C_EN);
field_rw!(ms_int, ms_set_c2c_out, ms_get_c2c_out, MS_C2C_OUT);
field_rw!(ms_flag, ms_set_sl_en, ms_get_sl_en, MS_SL_EN);
field_rw!(ms_flag, ms_set_sl_grid, ms_get_sl_grid, MS_SL_GRID);
unsafe extern "C" fn ms_set_sample_locations(_s: *mut c_void, _start: i32, _n: i32, _v: *const f32) {}

unsafe extern "C" fn va_set_defaults(s: *mut c_void) { store32(s, 0); }
unsafe extern "C" fn va_set_format(s: *mut c_void, fmt: i32, off: i64) {
    if !s.is_null() { store32(s, pack64(pack64(load32(s, 0) as u64, VA_FMT, fmt as u32), VA_OFFSET, off as u32) as u32); }
}
field_rw!(u32, va_set_stream, va_get_stream, VA_STREAM, 0);
unsafe extern "C" fn va_get_format(s: *const c_void, fmt: *mut i32, off: *mut i64) {
    let w = load32(s, 0) as u64;
    out_i32(fmt, unpack64(w, VA_FMT));
    if !off.is_null() { ptr::write_unaligned(off, i64::from(unpack64(w, VA_OFFSET))); }
}

unsafe extern "C" fn vs_set_defaults(s: *mut c_void) { store64(s, 0); }
unsafe extern "C" fn vs_set_stride(s: *mut c_void, st: i64) { if !s.is_null() { store64(s, pack64(load64(s, 0), (0, 32), st as u32)); } }
unsafe extern "C" fn vs_set_divisor(s: *mut c_void, dv: i32) { if !s.is_null() { store64(s, pack64(load64(s, 0), (32, 32), dv as u32)); } }
unsafe extern "C" fn vs_get_stride(s: *const c_void) -> i64 { i64::from(load64(s, 0) as u32) }
unsafe extern "C" fn vs_get_divisor(s: *const c_void) -> i32 { (load64(s, 0) >> 32) as u32 as i32 }

const fn entry(name: &'static [u8], fn_ptr: *mut c_void) -> OvkProcEntry {
    OvkProcEntry { name: name.as_ptr() as *const c_char, fn_ptr }
}

static STATE_PROCS: [OvkProcEntry; 79] = [
    entry(b"nvnBlendStateSetDefaults\0", blend_set_defaults as *mut c_void),
    entry(b"nvnBlendStateSetBlendTarget\0", blend_set_target as *mut c_void),
    entry(b"nvnBlendStateSetBlendFunc\0", blend_set_func as *mut c_void),
    entry(b"nvnBlendStateSetBlendEquation\0", blend_set_equation as *mut c_void),
    entry(b"nvnBlendStateSetAdvancedMode\0", blend_set_adv_mode as *mut c_void),
    entry(b"nvnBlendStateSetAdvancedOverlap\0", blend_set_overlap as *mut c_void),
    entry(b"nvnBlendStateSetAdvancedPremultipliedSrc\0", blend_set_premultiplied as *mut c_void),
    entry(b"nvnBlendStateSetAdvancedNormalizedDst\0", blend_set_normalized as *mut c_void),
    entry(b"nvnBlendStateGetBlendTarget\0", blend_get_target as *mut c_void),
    entry(b"nvnBlendStateGetBlendFunc\0", blend_get_func as *mut c_void),
    entry(b"nvnBlendStateGetBlendEquation\0", blend_get_equation as *mut c_void),
    entry(b"nvnBlendStateGetAdvancedMode\0", blend_get_adv_mode as *mut c_void),
    entry(b"nvnBlendStateGetAdvancedOverlap\0", blend_get_overlap as *mut c_void),
    entry(b"nvnBlendStateGetAdvancedPremultipliedSrc\0", blend_get_premultiplied as *mut c_void),
    entry(b"nvnBlendStateGetAdvancedNormalizedDst\0", blend_get_normalized as *mut c_void),
    entry(b"nvnColorStateSetDefaults\0", color_set_defaults as *mut c_void),
    entry(b"nvnColorStateSetBlendEnable\0", color_set_blend_enable as *mut c_void),
    entry(b"nvnColorStateSetLogicOp\0", color_set_logic_op as *mut c_void),
    entry(b"nvnColorStateSetAlphaTest\0", color_set_alpha_test as *mut c_void),
    entry(b"nvnColorStateGetBlendEnable\0", color_get_blend_enable as *mut c_void),
    entry(b"nvnColorStateGetLogicOp\0", color_get_logic_op as *mut c_void),
    entry(b"nvnColorStateGetAlphaTest\0", color_get_alpha_test as *mut c_void),
    entry(b"nvnChannelMaskStateSetDefaults\0", chmask_set_defaults as *mut c_void),
    entry(b"nvnChannelMaskStateSetChannelMask\0", chmask_set as *mut c_void),
    entry(b"nvnChannelMaskStateGetChannelMask\0", chmask_get as *mut c_void),
    entry(b"nvnPolygonStateSetDefaults\0", poly_set_defaults as *mut c_void),
    entry(b"nvnPolygonStateSetCullFace\0", poly_set_cull as *mut c_void),
    entry(b"nvnPolygonStateSetFrontFace\0", poly_set_front as *mut c_void),
    entry(b"nvnPolygonStateSetPolygonMode\0", poly_set_mode as *mut c_void),
    entry(b"nvnPolygonStateSetPolygonOffsetEnables\0", poly_set_offset as *mut c_void),
    entry(b"nvnPolygonStateGetCullFace\0", poly_get_cull as *mut c_void),
    entry(b"nvnPolygonStateGetFrontFace\0", poly_get_front as *mut c_void),
    entry(b"nvnPolygonStateGetPolygonMode\0", poly_get_mode as *mut c_void),
    entry(b"nvnPolygonStateGetPolygonOffsetEnables\0", poly_get_offset as *mut c_void),
    entry(b"nvnDepthStencilStateSetDefaults\0", ds_set_defaults as *mut c_void),
    entry(b"nvnDepthStencilStateSetDepthTestEnable\0", ds_set_test as *mut c_void),
    entry(b"nvnDepthStencilStateSetDepthWriteEnable\0", ds_set_write as *mut c_void),
    entry(b"nvnDepthStencilStateSetDepthFunc\0", ds_set_func as *mut c_void),
    entry(b"nvnDepthStencilStateSetStencilTestEnable\0", ds_set_stencil_test as *mut c_void),
    entry(b"nvnDepthStencilStateSetStencilFunc\0", ds_set_stencil_func as *mut c_void),
    entry(b"nvnDepthStencilStateSetStencilOp\0", ds_set_stencil_op as *mut c_void),
    entry(b"nvnDepthStencilStateGetDepthTestEnable\0", ds_get_test as *mut c_void),
    entry(b"nvnDepthStencilStateGetDepthWriteEnable\0", ds_get_write as *mut c_void),
    entry(b"nvnDepthStencilStateGetDepthFunc\0", ds_get_func as *mut c_void),
    entry(b"nvnDepthStencilStateGetStencilTestEnable\0", ds_get_stencil_test as *mut c_void),
    entry(b"nvnDepthStencilStateGetStencilFunc\0", ds_get_stencil_func as *mut c_void),
    entry(b"nvnDepthStencilStateGetStencilOp\0", ds_get_stencil_op as *mut c_void),
    entry(b"nvnMultisampleStateSetDefaults\0", ms_set_defaults as *mut c_void),
    entry(b"nvnMultisampleStateSetMultisampleEnable\0", ms_set_enable as *mut c_void),
    entry(b"nvnMultisampleStateSetSamples\0", ms_set_samples as *mut c_void),
    entry(b"nvnMultisampleStateSetAlphaToCoverageEnable\0", ms_set_a2c as *mut c_void),
    entry(b"nvnMultisampleStateSetAlphaToCoverageDither\0", ms_set_a2c_dither as *mut c_void),
    entry(b"nvnMultisampleStateSetRasterSamples\0", ms_set_raster as *mut c_void),
    entry(b"nvnMultisampleStateSetCoverageModulationMode\0", ms_set_cov_mod as *mut c_void),
    entry(b"nvnMultisampleStateSetCoverageToColorEnable\0", ms_set_c2c_en as *mut c_void),
    entry(b"nvnMultisampleStateSetCoverageToColorOutput\0", ms_set_c2c_out as *mut c_void),
    entry(b"nvnMultisampleStateSetSampleLocationsEnable\0", ms_set_sl_en as *mut c_void),
    entry(b"nvnMultisampleStateSetSampleLocationsGridEnable\0", ms_set_sl_grid as *mut c_void),
    entry(b"nvnMultisampleStateSetSampleLocations\0", ms_set_sample_locations as *mut c_void),
    entry(b"nvnMultisampleStateGetMultisampleEnable\0", ms_get_enable as *mut c_void),
    entry(b"nvnMultisampleStateGetSamples\0", ms_get_samples as *mut c_void),
    entry(b"nvnMultisampleStateGetAlphaToCoverageEnable\0", ms_get_a2c as *mut c_void),
    entry(b"nvnMultisampleStateGetAlphaToCoverageDither\0", ms_get_a2c_dither as *mut c_void),
    entry(b"nvnMultisampleStateGetRasterSamples\0", ms_get_raster as *mut c_void),
    entry(b"nvnMultisampleStateGetCoverageModulationMode\0", ms_get_cov_mod as *mut c_void),
    entry(b"nvnMultisampleStateGetCoverageToColorEnable\0", ms_get_c2c_en as *mut c_void),
    entry(b"nvnMultisampleStateGetCoverageToColorOutput\0", ms_get_c2c_out as *mut c_void),
    entry(b"nvnMultisampleStateGetSampleLocationsEnable\0", ms_get_sl_en as *mut c_void),
    entry(b"nvnMultisampleStateGetSampleLocationsGridEnable\0", ms_get_sl_grid as *mut c_void),
    entry(b"nvnVertexAttribStateSetDefaults\0", va_set_defaults as *mut c_void),
    entry(b"nvnVertexAttribStateSetFormat\0", va_set_format as *mut c_void),
    entry(b"nvnVertexAttribStateSetStreamIndex\0", va_set_stream as *mut c_void),
    entry(b"nvnVertexAttribStateGetFormat\0", va_get_format as *mut c_void),
    entry(b"nvnVertexAttribStateGetStreamIndex\0", va_get_stream as *mut c_void),
    entry(b"nvnVertexStreamStateSetDefaults\0", vs_set_defaults as *mut c_void),
    entry(b"nvnVertexStreamStateSetStride\0", vs_set_stride as *mut c_void),
    entry(b"nvnVertexStreamStateSetDivisor\0", vs_set_divisor as *mut c_void),
    entry(b"nvnVertexStreamStateGetStride\0", vs_get_stride as *mut c_void),
    entry(b"nvnVertexStreamStateGetDivisor\0", vs_get_divisor as *mut c_void),
];

/// Copies up to `out.len()` NVN state procedure entries into `out` and returns the count written.
///
/// # Safety
/// Every entry's `name` is a static NUL-terminated ASCII C string and `fn_ptr` points to the
/// corresponding `extern "C"` state function.
pub unsafe fn fill_state_procs(out: &mut [OvkProcEntry]) -> usize {
    let n = STATE_PROCS.len().min(out.len());
    out[..n].copy_from_slice(&STATE_PROCS[..n]);
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ffi::CStr;

    #[test]
    fn blend_state_bit_packing_and_advanced_fields() {
        let mut buf = [0u64; 2];
        let p = buf.as_mut_ptr() as *mut c_void;
        unsafe {
            blend_set_defaults(p);
            let d = decode_blend(buf[0]);
            assert_eq!((d.src_rgb, d.dst_rgb, d.src_alpha, d.dst_alpha), (2, 1, 2, 1));
            assert_eq!((d.eq_rgb, d.eq_alpha, d.advanced_mode), (1, 1, 0));
            assert!(d.premultiplied_src && d.normalized_dst);
            blend_set_target(p, 7);
            blend_set_func(p, 0x61, 0x62, 5, 6);
            blend_set_equation(p, 3, 4);
            blend_set_adv_mode(p, 0x32);
            blend_set_overlap(p, 3);
            blend_set_premultiplied(p, 0);
            blend_set_normalized(p, 0);
            let b = decode_blend(buf[0]);
            assert_eq!((b.target, b.src_rgb, b.dst_rgb, b.src_alpha, b.dst_alpha), (7, 0x61, 0x62, 5, 6));
            assert_eq!((b.eq_rgb, b.eq_alpha, b.advanced_mode, b.overlap), (3, 4, 0x32, 3));
            assert!(!b.premultiplied_src && !b.normalized_dst);
            assert_eq!((blend_get_premultiplied(p), blend_get_normalized(p)), (0, 0));
            blend_set_adv_mode(p, 0x33);
            assert_eq!(blend_get_adv_mode(p), 0);
            let (mut sr, mut dr, mut sa, mut da, mut er, mut ea) = (0, 0, 0, 0, 0, 0);
            blend_get_func(p, &mut sr, &mut dr, &mut sa, &mut da);
            blend_get_equation(p, &mut er, &mut ea);
            assert_eq!((sr, dr, sa, da, er, ea), (0x61, 0x62, 5, 6, 3, 4));
        }
    }

    #[test]
    fn color_and_channel_mask_match_ovk_replay() {
        let (mut cbuf, mut mbuf) = (0u32, 0u32);
        let (cp, mp) = (&mut cbuf as *mut u32 as *mut c_void, &mut mbuf as *mut u32 as *mut c_void);
        unsafe {
            color_set_defaults(cp);
            assert_eq!(cbuf, COLOR_DEFAULTS);
            color_set_blend_enable(cp, 2, 0x101);
            color_set_blend_enable(cp, 8, 1);
            color_set_logic_op(cp, 5);
            color_set_alpha_test(cp, 4);
            let c = decode_color(cbuf);
            assert_eq!((c.blend_enable, c.logic_op, c.alpha_func), (0b100, 5, 4));
            assert_eq!((color_get_blend_enable(cp, 2), color_get_blend_enable(cp, -1)), (1, 0));
            chmask_set_defaults(mp);
            assert_eq!(mbuf, u32::MAX);
            chmask_set(mp, 1, 1, 0, 1, 0);
            assert_eq!(ChannelMaskState { mask: mbuf }.channels(1), 0b0101);
            let mut rgba = [0u8; 4];
            chmask_get(mp, 1, &mut rgba[0], &mut rgba[1], &mut rgba[2], &mut rgba[3]);
            assert_eq!(rgba, [1, 0, 1, 0]);
        }
    }

    #[test]
    fn poly_depth_ms_and_vertex_states_round_trip() {
        let (mut pbuf, mut dbuf, mut vabuf, mut vsbuf) = (0u32, 0u64, 0u32, 0u64);
        let mut msbuf = [0xAAu8; 16];
        unsafe {
            let pp = &mut pbuf as *mut u32 as *mut c_void;
            poly_set_defaults(pp);
            assert_eq!(pbuf, POLY_DEFAULTS);
            poly_set_cull(pp, 2); poly_set_front(pp, 0); poly_set_mode(pp, 1); poly_set_offset(pp, 7);
            let po = decode_polygon(pbuf);
            assert_eq!((po.cull_face, po.front_face, po.mode, po.offset_enables), (2, 0, 1, 7));
            let dp = &mut dbuf as *mut u64 as *mut c_void;
            ds_set_defaults(dp);
            assert_eq!(dbuf, DEPTH_STENCIL_DEFAULTS);
            ds_set_test(dp, 1); ds_set_stencil_test(dp, 1);
            ds_set_stencil_func(dp, 2, 3); ds_set_stencil_op(dp, 1, 4, 5, 6);
            let ds = decode_depth_stencil(dbuf);
            assert!(ds.depth_test && ds.depth_write && ds.stencil_test);
            assert_eq!((ds.front.func, ds.back.func, ds.front.fail, ds.front.zfail, ds.front.zpass, ds.back.zpass), (8, 3, 4, 5, 6, 1));
            let mp = msbuf.as_mut_ptr() as *mut c_void;
            ms_set_defaults(mp);
            ms_set_samples(mp, 4); ms_set_cov_mod(mp, 2); ms_set_c2c_en(mp, 1);
            ms_set_c2c_out(mp, 3); ms_set_sl_en(mp, 1); ms_set_sl_grid(mp, 1);
            ms_set_sample_locations(mp, 0, 4, ptr::null());
            let mut raw = [0u8; MS_SIZE];
            raw.copy_from_slice(&msbuf[..MS_SIZE]);
            let ms = decode_multisample(raw);
            assert!(ms.enable && ms.coverage_to_color && ms.sample_locations && ms.sample_locations_grid);
            assert_eq!((ms.samples, ms.coverage_modulation, ms.coverage_to_color_output), (4, 2, 3));
            let vap = &mut vabuf as *mut u32 as *mut c_void;
            va_set_defaults(vap); va_set_format(vap, 0x2A, 0x7_FFFF); va_set_stream(vap, 31);
            let va = decode_vertex_attrib(vabuf);
            assert_eq!((va.format, va.offset, va.stream), (0x2A, 0x7_FFFF, 31));
            let vsp = &mut vsbuf as *mut u64 as *mut c_void;
            vs_set_defaults(vsp); vs_set_stride(vsp, 0x1_0000_0020); vs_set_divisor(vsp, 3);
            let vs = decode_vertex_stream(vsbuf);
            assert_eq!((vs.stride, vs.divisor), (0x20, 3));
        }
    }

    #[test]
    fn fill_state_procs_exports_unique_nul_terminated_entries() {
        let mut table = [OvkProcEntry { name: ptr::null(), fn_ptr: ptr::null_mut() }; 96];
        let n = unsafe { fill_state_procs(&mut table) };
        assert_eq!(n, 79);
        let mut names = std::collections::HashSet::new();
        for entry in &table[..n] {
            assert!(!entry.name.is_null() && !entry.fn_ptr.is_null());
            let s = unsafe { CStr::from_ptr(entry.name) }.to_str().expect("utf8");
            assert!(names.insert(s), "duplicate proc {s}");
        }
        assert!(names.contains("nvnBlendStateSetAdvancedMode"));
        assert!(names.contains("nvnMultisampleStateSetCoverageModulationMode"));
        let mut small = [OvkProcEntry { name: ptr::null(), fn_ptr: ptr::null_mut() }; 4];
        assert_eq!(unsafe { fill_state_procs(&mut small) }, 4);
    }
}
