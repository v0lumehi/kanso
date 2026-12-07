//! Payload layouts of the sections of a batch capture file.
//!
//! The container is in [`crate::cap_format`]. Each table section holds a
//! `u32` record count and then the records. A record is its fields in the
//! order of the struct below, with the field encoding of the command codec
//! ([`crate::cmd_codec`]) and three additions:
//!
//! * `i64`: 8 bytes, little-endian.
//! * `Vec<u8>` and `String`: a `u32` byte length, then the bytes.
//! * `Vec<record>`: a `u32` count, then the records.
//!
//! Every value that names something in the game (object addresses, GPU
//! addresses, slot numbers, shader keys) is written as the loader holds it.
//!
//! | section        | payload                                             |
//! |----------------|-----------------------------------------------------|
//! | `STATE`        | `cmd_codec_state::encode_replay_state`              |
//! | `CMDS`         | submit handle `u64`, then `cmd_codec::encode_stream`|
//! | `DEFERRED`     | list of [`CapDeferred`]                             |
//! | `MEM`          | GPU address `u64`, then the bytes                   |
//! | `TEXTURES`     | list of [`CapTexture`]                              |
//! | `PROGRAMS`     | list of [`CapProgram`]                              |
//! | `SHADERS`      | list of [`CapShader`]                               |
//! | `SPIRV`        | shader key (8 bytes), then the SPIR-V bytes         |
//! | `TEX_SLOTS`    | list of [`CapTexSlot`]                              |
//! | `SAMP_SLOTS`   | list of [`CapSampSlot`]                             |
//! | `POOLS`        | list of [`CapPool`]                                 |
//! | `GLOBALS`      | list of [`CapGlobal`]                               |
//! | `GPU_WRITTEN`  | list of [`CapGpuRange`]                             |
//! | `NOTES`        | list of [`CapNote`]                                 |

use alloc::string::String;
use alloc::vec::Vec;

use crate::cap_format::{section, CapWriter};
use crate::cmd_codec::{encode_stream, ByteReader, ByteSink, DecodeError, Wire};
use crate::cmd_codec_state::encode_replay_state;
use crate::cmd_ir::{OvkCmd, OvkReplayState};

/// One value of a capture record.
pub trait Field: Sized {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S);
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError>;
}

impl<T: Wire> Field for T {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S) {
        self.put(out);
    }
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        T::read(r)
    }
}

impl Field for i64 {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S) {
        out.put_bytes(&self.to_le_bytes());
    }
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        Ok(i64::from_le_bytes(r.take_array()?))
    }
}

impl Field for Vec<u8> {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S) {
        // A blob in a capture is far below 4 GiB; saturate to be safe.
        let n = u32::try_from(self.len()).unwrap_or(u32::MAX);
        n.put(out);
        out.put_bytes(self.get(..n as usize).unwrap_or(&[]));
    }
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        let n = u32::read(r)? as usize;
        Ok(r.take(n)?.to_vec())
    }
}

impl Field for String {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S) {
        let n = u32::try_from(self.len()).unwrap_or(u32::MAX);
        n.put(out);
        out.put_bytes(self.as_bytes().get(..n as usize).unwrap_or(&[]));
    }
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        let n = u32::read(r)? as usize;
        Ok(String::from_utf8_lossy(r.take(n)?).into_owned())
    }
}

impl<const N: usize> Field for [Vec<u8>; N] {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S) {
        for v in self {
            v.put_field(out);
        }
    }
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        let mut out = [const { Vec::new() }; N];
        for v in out.iter_mut() {
            *v = Vec::<u8>::read_field(r)?;
        }
        Ok(out)
    }
}

/// A record of a table section.
pub trait CapRecord: Sized {
    fn put_record<S: ByteSink + ?Sized>(&self, out: &mut S);
    fn read_record(r: &mut ByteReader<'_>) -> Result<Self, DecodeError>;
}

impl<T: CapRecord> Field for Vec<T> {
    fn put_field<S: ByteSink + ?Sized>(&self, out: &mut S) {
        let n = u32::try_from(self.len()).unwrap_or(u32::MAX);
        n.put(out);
        for item in self.iter().take(n as usize) {
            item.put_record(out);
        }
    }
    fn read_field(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        let n = u32::read(r)? as usize;
        // Do not trust the count for the allocation: reserve at most as
        // many bytes as the payload has left (a record is at least one
        // byte long, but its value in memory can be hundreds of bytes).
        let cap = r.remaining() / core::mem::size_of::<T>().max(1);
        let mut out = Vec::with_capacity(n.min(cap));
        for _ in 0..n {
            out.push(T::read_record(r)?);
        }
        Ok(out)
    }
}

macro_rules! cap_record {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Debug, Default, PartialEq)]
        pub struct $name {
            $($(#[$fm])* pub $field: $ty,)*
        }

        impl CapRecord for $name {
            fn put_record<S: ByteSink + ?Sized>(&self, out: &mut S) {
                $(self.$field.put_field(out);)*
            }
            fn read_record(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
                Ok(Self { $($field: Field::read_field(r)?,)* })
            }
        }
    };
}

/// Bits of [`CapTexture::state`].
pub mod tex_state {
    pub const FINALIZED: u32 = 1 << 0;
    /// The loader has a Vulkan image for the texture.
    pub const VK_CREATED: u32 = 1 << 1;
    /// Replay uploads the guest storage again before the next use. Without
    /// this bit and with `VK_CREATED`, the pixels that replay uses are in
    /// the Vulkan image only (for example a render target of an earlier
    /// batch) and the capture does not hold them.
    pub const CONTENT_DIRTY: u32 = 1 << 2;
    pub const SWAPCHAIN_TARGET: u32 = 1 << 3;
    pub const IS_DEPTH: u32 = 1 << 4;
    pub const HAS_STENCIL: u32 = 1 << 5;
    pub const COMPRESSED: u32 = 1 << 6;
    /// The storage is in a virtual memory pool.
    pub const POOL_VIRTUAL: u32 = 1 << 7;
    /// The texture has packaged data outside its memory pool.
    pub const PACKAGED_DATA: u32 = 1 << 8;
    /// The Vulkan image can be bound as a storage image.
    pub const STORAGE_OK: u32 = 1 << 9;
}

/// Values of [`CapTexture::contents`].
pub mod tex_contents {
    /// The texture has no guest storage (no memory pool).
    pub const NONE: u8 = 0;
    /// A guest-view `MEM` snapshot covers `storage_addr..+storage_len`.
    pub const GUEST: u8 = 1;
    /// Left out: the texture budget of the capture was used up.
    pub const OVER_BUDGET: u8 = 2;
    /// Left out: the storage address did not resolve to guest memory.
    pub const UNMAPPED: u8 = 3;
}

cap_record! {
    /// One texture: what the game declared and where its storage is.
    CapTexture {
        /// Guest address of the `NVNtexture` object.
        key: u64,
        target: i32,
        width: i32,
        height: i32,
        depth: i32,
        levels: i32,
        format: i32,
        samples: i32,
        flags: i32,
        stride: u32,
        has_packaged_layout: u8,
        packaged_block: u8,
        swizzle: [u8; 4],
        depth_stencil_mode: u8,
        /// The Vulkan format the loader chose.
        vk_format: u32,
        /// Bytes per texel as the loader's copy commands use it.
        bpp: u32,
        /// See [`tex_state`].
        state: u32,
        /// Guest address of the `NVNmemoryPool` object, 0 for none.
        pool_key: u64,
        pool_offset: i64,
        /// GPU address of the storage (pool base + pool offset).
        storage_addr: u64,
        /// Size of the storage in bytes, from the Tegra layout.
        storage_len: u64,
        /// See [`tex_contents`].
        contents: u8,
    }
}

cap_record! {
    /// One program: its stages by shader key.
    CapProgram {
        /// Guest address of the `NVNprogram` object.
        key: u64,
        stage_count: u32,
        stage_types: [u8; 6],
        /// Shader key per stage; see [`CapShader::hash`].
        hashes: [[u8; 8]; 6],
        /// Per stage: the constant data that replay binds as uniform
        /// buffer slot 1. Empty for a stage without it.
        c1_data: [Vec<u8>; 6],
    }
}

cap_record! {
    /// One binding of a shader, as the loader's shader pack declares it.
    CapBinding {
        set: u32,
        binding: u32,
        kind: u8,
        writable: u8,
        nvn_slot: i32,
        size_bytes: u32,
        is_texel_buf: bool,
        texel_storage: bool,
    }
}

cap_record! {
    /// One shader of a captured program.
    CapShader {
        /// The shader key (the lookup key of the shader pack).
        hash: [u8; 8],
        stage: u8,
        vk_stage: u32,
        push_const_size: u32,
        uses_c1: bool,
        /// Byte length of the shader's `SPIRV` section, 0 if the capture
        /// has none for it.
        spirv_len: u32,
        bindings: Vec<CapBinding>,
    }
}

cap_record! {
    /// One texture pool slot (pool base already added).
    CapTexSlot {
        slot: u32,
        /// Guest address of the slot's `NVNtexture`, 0 for an empty slot.
        tex_key: u64,
        has_view: bool,
        view_flags: u8,
        view_target: u8,
        min_level: u8,
        num_levels: u8,
        view_format: u16,
        min_layer: u16,
        num_layers: u16,
        view_swizzle: [u8; 4],
        view_depth_stencil: u8,
    }
}

cap_record! {
    /// One sampler pool slot (pool base already added).
    CapSampSlot {
        slot: u32,
        has_sampler: bool,
        min_filter: u8,
        mag_filter: u8,
        wrap_s: u8,
        wrap_t: u8,
        wrap_r: u8,
        compare_mode: u8,
        compare_func: u8,
        reduction: u8,
        lod_min: f32,
        lod_max: f32,
        lod_bias: f32,
        max_anisotropy: f32,
        border: [f32; 4],
    }
}

/// Bits of [`CapPool::bits`].
pub mod pool_bits {
    pub const VIRTUAL: u32 = 1 << 0;
    /// The pool has a Vulkan buffer that is mapped (a `MEM_VIEW_MAPPED` view).
    pub const MAPPED: u32 = 1 << 1;
    pub const HOST_VISIBLE: u32 = 1 << 2;
    /// The pool has guest memory (a `MEM_VIEW_GUEST` view).
    pub const HAS_CPU: u32 = 1 << 3;
}

cap_record! {
    /// One memory pool of the game: a piece of the GPU address map.
    CapPool {
        /// Guest address of the `NVNmemoryPool` object.
        key: u64,
        gpu_base: u64,
        size: u64,
        flags: i32,
        /// See [`pool_bits`].
        bits: u32,
    }
}

cap_record! {
    /// What replay reads through the live pointer of one deferred bind.
    CapDeferred {
        /// Position of the command buffer in the batch.
        cmdbuf: u32,
        /// Position of the command in that buffer.
        cmd: u32,
        /// The pointer that the command holds.
        ptr: u64,
        /// The first entry that replay reads; `data` starts at this entry.
        skip: u32,
        /// Bytes per entry: 16 for buffer ranges, 8 for texture handles.
        entry_size: u32,
        data: Vec<u8>,
    }
}

/// Keys of [`CapGlobal`]. A number is never reused or changed.
pub mod global {
    pub const DEPTH_MODE: u32 = 1;
    pub const WINDOW_ORIGIN_MODE: u32 = 2;
    pub const FLIP_Y: u32 = 3;
    pub const REMAP_NDC_Z: u32 = 4;
    pub const DEPTH_CLIP_CONTROL: u32 = 5;
    pub const SWAPCHAIN_WIDTH: u32 = 6;
    pub const SWAPCHAIN_HEIGHT: u32 = 7;
}

cap_record! {
    /// One loader setting that changes how replay draws. See [`global`].
    CapGlobal {
        key: u32,
        value: u64,
    }
}

cap_record! {
    /// One GPU address range.
    CapGpuRange {
        addr: u64,
        len: u64,
    }
}

cap_record! {
    /// One line about something the capture could not save.
    CapNote {
        text: String,
    }
}

/// Encodes a table section payload: record count, then the records.
pub fn encode_list<T: CapRecord>(items: &[T]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = u32::try_from(items.len()).unwrap_or(u32::MAX);
    n.put(&mut out);
    for item in items.iter().take(n as usize) {
        item.put_record(&mut out);
    }
    out
}

/// Decodes a table section payload that [`encode_list`] wrote.
pub fn decode_list<T: CapRecord>(payload: &[u8]) -> Result<Vec<T>, DecodeError> {
    let mut r = ByteReader::new(payload);
    let out = Vec::<T>::read_field(&mut r)?;
    r.finish()?;
    Ok(out)
}

impl<S: ByteSink + ?Sized> CapWriter<'_, S> {
    /// Writes a table section.
    pub fn table<T: CapRecord>(&mut self, kind: u32, items: &[T]) {
        self.section(kind, 0, &encode_list(items));
    }

    /// Writes the replay state at the start of the batch.
    pub fn state(&mut self, st: &OvkReplayState) {
        self.section(section::STATE, 0, &encode_replay_state(st));
    }

    /// Writes one command buffer of the batch.
    pub fn cmdbuf(&mut self, position: u32, handle: u64, cmds: &[OvkCmd]) {
        let stream = encode_stream(cmds);
        self.begin_section(section::CMDS, position, 8 + stream.len() as u64);
        self.put(&handle.to_le_bytes());
        self.put(&stream);
        self.end_section();
    }

    /// Starts a memory snapshot of `len` bytes at GPU address `addr`. Give
    /// the bytes with [`CapWriter::put`], then call
    /// [`CapWriter::end_section`].
    pub fn begin_mem(&mut self, view: u32, addr: u64, len: u64) {
        self.begin_section(section::MEM, view, len.saturating_add(8));
        self.put(&addr.to_le_bytes());
    }

    /// Starts the SPIR-V section of the shader `hash` with `len` code bytes.
    pub fn begin_spirv(&mut self, hash: [u8; 8], len: u64) {
        self.begin_section(section::SPIRV, 0, len.saturating_add(8));
        self.put(&hash);
    }
}
