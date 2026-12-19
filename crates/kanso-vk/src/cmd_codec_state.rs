//! Byte codec for [`OvkReplayState`], the state that replay carries from one
//! submit to the next.
//!
//! # Wire format (version 2)
//!
//! | offset | size | field                                         |
//! |--------|------|-----------------------------------------------|
//! | 0      | 4    | magic, the ASCII bytes `OVKS`                 |
//! | 4      | 2    | format version (`u16`, currently 2)           |
//! | 6      | 2    | reserved flags (`u16`, must be 0)             |
//! | 8      | 4    | payload length in bytes (`u32`)               |
//! | 12     | n    | every public field, in the order of the table |
//!
//! Fields use the same encoding as the command codec ([`crate::cmd_codec`]).
//! Nested arrays such as `[[u64; 16]; 4]` are written row by row.
//!
//! Every field of the struct is a plain value, so the whole state is encoded.
//! Many fields are guest-relative (render target and program object
//! addresses, buffer GPU addresses, texture and sampler slot handles). They
//! are written as they are, like in the command codec.
//!
//! The state has no tag table: any change to the field list needs a new
//! format version. The struct literal in [`decode_replay_state`] names every
//! field, so a new field does not compile until it is added here.
//!
//! Version 2 adds the depth bounds fields at the end of the payload. A
//! version 1 state is still read; its depth bounds fields get the values of
//! [`OvkReplayState::new`] (test off, range `0.0..1.0`).

use alloc::vec::Vec;

use crate::cmd_codec::{ByteReader, ByteSink, DecodeError, Wire};
use crate::cmd_state::OvkReplayState;

/// Magic bytes at the start of an encoded replay state.
pub const STATE_MAGIC: [u8; 4] = *b"OVKS";
/// Current replay state format version.
pub const STATE_VERSION: u16 = 6;
/// The oldest replay state format version that [`decode_replay_state`] reads.
pub const STATE_VERSION_MIN: u16 = 1;

/// Builds `put_fields` and `read_fields` from the field list.
macro_rules! state_table {
    ($($field:ident),* $(,)? ; v2: $($v2:ident),* $(,)? ; v3: $($v3:ident),* $(,)? ; v4: $($v4:ident),* $(,)? ; v5: $($v5:ident),* $(,)? ; v6: $($v6:ident),* $(,)?) => {
        fn put_fields<S: ByteSink + ?Sized>(st: &OvkReplayState, out: &mut S) {
            let OvkReplayState { $($field,)* $($v2,)* $($v3,)* $($v4,)* $($v5,)* $($v6,)* } = st;
            $(Wire::put($field, out);)*
            $(Wire::put($v2, out);)*
            $(Wire::put($v3, out);)*
            $(Wire::put($v4, out);)*
            $(Wire::put($v5, out);)*
            $(Wire::put($v6, out);)*
        }

        fn read_fields(
            r: &mut ByteReader<'_>,
            version: u16,
        ) -> Result<OvkReplayState, DecodeError> {
            let defaults = OvkReplayState::new();
            Ok(OvkReplayState {
                $($field: Wire::read(r)?,)*
                $($v2: if version >= 2 { Wire::read(r)? } else { defaults.$v2 },)*
                $($v3: if version >= 3 { Wire::read(r)? } else { defaults.$v3 },)*
                $($v4: if version >= 4 { Wire::read(r)? } else { defaults.$v4 },)*
                $($v5: if version >= 5 { Wire::read(r)? } else { defaults.$v5 },)*
                $($v6: if version >= 6 { Wire::read(r)? } else { defaults.$v6 },)*
            })
        }
    };
}

state_table! {
    colors, color_mips, color_layers, depth, depth_mip, depth_layer, num_colors,
    has_vp, vp_x, vp_y, vp_w, vp_h, vp_swizzle,
    has_depth_range, depth_near, depth_far,
    has_scissor, sc_x, sc_y, sc_w, sc_h,
    blend_color, stencil_val_mask, stencil_write_mask, stencil_ref,
    prog_vs, prog_fs, prog_gs, prog_cs,
    blend, color_state, chmask, poly, depth_state,
    num_attribs, attribs, num_streams, streams, vb_addr, vb_size,
    ubo_addr, ubo_size, ssbo_addr, ssbo_size,
    tex_bound, tex_handle, sep_tex_bound, sep_tex_handle,
    sep_samp_bound, sep_samp_handle, img_bound, img_handle,
    render_enable, rasterizer_discard, depth_clamp, prim_restart,
    depth_bias_factor, depth_bias_units, depth_bias_clamp;
    v2: depth_bounds_enable, depth_bounds_min, depth_bounds_max;
    v3: tf_addr, tf_size, tf_active;
    v4: tex_pool_base, samp_pool_base;
    v5: tf_control;
    v6: color_formats,
}

/// Encodes a replay state with its header.
pub fn encode_replay_state(st: &OvkReplayState) -> Vec<u8> {
    let mut body = Vec::new();
    put_fields(st, &mut body);
    let mut out = Vec::with_capacity(12 + body.len());
    out.put_bytes(&STATE_MAGIC);
    STATE_VERSION.put(&mut out);
    0u16.put(&mut out);
    // The state is a few kilobytes, so its length always fits in u32.
    (body.len() as u32).put(&mut out);
    out.put_bytes(&body);
    out
}

/// Decodes a replay state that [`encode_replay_state`] wrote.
pub fn decode_replay_state(bytes: &[u8]) -> Result<OvkReplayState, DecodeError> {
    let mut r = ByteReader::new(bytes);
    let found: [u8; 4] = r.take_array()?;
    if found != STATE_MAGIC {
        return Err(DecodeError::BadMagic { found });
    }
    let version = u16::read(&mut r)?;
    if !(STATE_VERSION_MIN..=STATE_VERSION).contains(&version) {
        return Err(DecodeError::UnsupportedVersion(version));
    }
    let flags = u16::read(&mut r)?;
    if flags != 0 {
        return Err(DecodeError::BadFlags(flags));
    }
    let declared = u32::read(&mut r)? as usize;
    let mut body = ByteReader::new(r.take(declared)?);
    let st = read_fields(&mut body, version)?;
    body.finish()?;
    r.finish()?;
    Ok(st)
}
