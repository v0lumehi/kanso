#![no_std]

//! Pure `#![no_std]` + `alloc` OVK/NVN-HLE and Vulkan domain logic for Kanso.

extern crate alloc;

pub mod bitpack;
pub mod byte_diff;
pub mod cap_format;
pub mod cap_plan;
pub mod cap_read;
pub mod cap_tables;
pub mod clip_probe;
pub mod cmd_codec;
pub mod cmd_codec_state;
pub mod cmd_codec_table;
pub mod cmd_guest_refs;
pub mod cmd_ir;
pub mod cmd_state;
pub mod cmd_state_refs;
pub mod config;
pub mod driver_env;
pub mod font5x7;
pub mod mem;
pub mod nvn_shadow;
pub mod origin;
pub mod pass;
pub mod pass_surface;
pub mod pipe;
pub mod pipe_gaps;
pub mod retire;
pub mod shaders;
pub mod spv;
pub mod spv_array_layer;
pub mod spv_frag_out;
pub mod spv_nonuniform;
pub mod spv_ubo;
pub mod spv_vs_outputs;
pub mod spv_xfb;
pub mod target_layers;
pub mod toast;
pub mod trace;
pub mod trace_chan;
pub mod trace_ds;
pub mod trace_schedule;
pub mod upscale;
