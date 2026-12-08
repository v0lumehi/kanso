//! Captures one submitted batch of NVN command buffers to a file, complete enough to replay it on another machine.
//!
//! Off by default. The file `sdmc:/kanso/capture_cmds` arms it (looked for once per [`POLL_EVERY_FRAMES`] frames).
//! Each request has a folder of its own, `sdmc:/kanso/<title id>/cap<n>` with the first `n` that is free, so a run can hold many.
//! When armed, the next batch with at least one draw goes to `cmds.ovkcap` in that folder, the flag file is
//! deleted, and the log gets one summary line and one line per thing that could not be saved. The flag file can
//! hold `frame=<n>` (arm only from that frame on) and `batches=<k>` (also save the `k - 1` batches after the
//! first, with or without draws, as `cmds_1.ovkcap`, `cmds_2.ovkcap`, ...). With `every=<s>` and `count=<n>` the
//! file asks for `n` captures, one each `s` seconds (the first after `s` seconds), each in its own folder: for a
//! fault in a scene that the user must walk to. With `when=layers` (without `every=`) the capture waits for
//! the first batch that has a pass with all layers of a cube map or an array texture, for example the batch
//! that draws the shadow map of a point light; each layer of such a target is written as a picture
//! (`pass_..._l<layer>.raw`). `skip=<n>` lets the first `n` such batches go by, for a target that the game
//! draws again each frame. `watch` or `watch=<n>` (with `when=layers`) keeps a watch on the depth textures
//! of that batch: after each batch that follows (each `n`th with `watch=<n>`, which keeps the game fast), a
//! line in the log says when the contents of one of them changed, and at the first depth outside 0..1 the
//! next batches are captured too. Each pass, copy, upload or clear that writes into one of these textures
//! gets a line as well ([`watch_write`], [`watch_pass`]), also when it writes through a different texture
//! that has the same Vulkan image. With `quiet` the batch that starts the watch is not captured (a capture
//! waits for the GPU after each pass, and a fault that comes from the order of the work on the GPU is not
//! there then); `probe=<1|2|3|4>` are tests for such a fault ([`watch_probe`]). The file format is in
//! `kanso_vk::cap_format` and `kanso_vk::cap_tables`; `kanso_vk::cap_read::CapBatch` reads it back.
//!
//! The capture runs before the batch is replayed, on the replay thread, so it sees the guest memory, the live
//! pointers of the deferred binds and the loader's tables as replay is about to read them.
//!
//! # Locks
//!
//! `execute_cmdbufs` calls in here with the work lock (rank 10) and the shim lock (rank 20) held and no table lock.
//! Everything below keeps that: a table lock (`OVK_VK` rank 32, `NVN_TABLES` rank 35) is held only to copy plain
//! values into space that was reserved before, never across an allocation, a log line or file I/O. Texture, program
//! and pool objects are read through their table pointers without a lock, as replay reads them.
//!
//! # What the file does not hold
//!
//! * The pixels of a texture whose content is only in its Vulkan image (a render target of an earlier batch, or a
//!   texture uploaded before): the file holds the guest storage bytes, and the texture record says which case it is.
//! * Memory past the budgets below. Each cut is a line in the log and in the file's notes section.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};
use core::fmt;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use kanso_nvn::layout::tex_calc_layout;
use kanso_vk::cap_format::{section, CapHeader, CapWriter, MEM_VIEW_GUEST, MEM_VIEW_MAPPED};
use kanso_vk::cap_plan::{
    copy_buf_to_tex_span, deferred_read, indirect_index_range, is_draw, CapPlan, RangeSet,
    TexCopyShape,
};
use kanso_vk::cap_tables::{
    global, pool_bits, tex_contents, tex_state, CapBinding, CapDeferred, CapGlobal, CapGpuRange,
    CapNote, CapPool, CapProgram, CapSampSlot, CapShader, CapTexSlot, CapTexture,
};
use kanso_vk::cmd_codec::ByteSink;
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState};
use kanso_vk::target_layers::bound_layers;

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, mkdir, open, read, rename, unlink,
    write, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY,
};
use crate::ovk_nvn::cmdbuf::resolve_recorded_cmds;
use crate::ovk_nvn::{ovk_cpu_ptr_range, ovk_find_program, ovk_find_texture, NVN_TABLES, OVK_VK};
use crate::ovk_types::{OunceTexture, OvkSubmitCtx};
use crate::ovk_vk::core::find_pool_range_for_gpu;
use crate::ovk_vk::tex::vk_tex_dims;
use crate::prof::SpinLock;
use crate::shims::core::{
    ensure_dir_tree, kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked,
};
use crate::vk_ffi::{
    vkAllocateCommandBuffers, vkBeginCommandBuffer, vkCmdCopyImageToBuffer, vkEndCommandBuffer,
    vkGetDeviceProcAddr, vkQueueSubmit, VkBufferImageCopy, VkCommandBuffer,
    VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkExtent3D, VkImageSubresourceLayers,
    VkOffset3D, VkSubmitInfo, VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, VK_FORMAT_D16_UNORM, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED,
    VK_NULL_HANDLE, VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_SUCCESS,
};

/// Most bytes of texture storage in one capture. Textures past it keep their record and lose their contents.
const TEX_BUDGET: u64 = 32 * 1024 * 1024;
/// Most bytes of buffer memory (vertex, index, uniform, storage buffers) in one capture.
const MEM_BUDGET: u64 = 48 * 1024 * 1024;
/// Most bytes of SPIR-V in one capture.
const SPIRV_BUDGET: u64 = 8 * 1024 * 1024;
/// What is saved for a buffer bind with size 0: replay (`upload_slice_cached_locked`) reads to the end of the pool
/// and stops at this many bytes.
const OPEN_READ_CAP: u64 = 8 * 1024 * 1024;
/// The flag file is looked for when the frame number enters a new block of this many frames.
const POLL_EVERY_FRAMES: u32 = 60;
/// Most "could not capture" lines in the log and in the file. More are counted in one last line.
const MAX_NOTES: usize = 48;
/// `gpu_written_ssbos` never holds more entries (`bind_shader_descriptor_set_locked` stops at 256).
const GPU_WRITTEN_MAX: usize = 256;
/// The file is written in chunks of this size.
const FILE_CHUNK: usize = 256 * 1024;

const FLAG_PATH: &core::ffi::CStr = c"sdmc:/kanso/capture_cmds";

/// Bit of [`CTL`]: a capture is asked for.
const ARMED: u32 = 1 << 31;
/// The other bits of [`CTL`]: the block of frames in which the flag file was looked for last.
const BLOCK_MASK: u32 = ARMED - 1;

/// Armed bit and last polled frame block in one word, so that a batch reads one atomic. Written only on the replay
/// thread (under the work lock), and by [`arm`].
static CTL: AtomicU32 = AtomicU32::new(0);

/// `when=layers` in the flag file: the capture waits for a batch with a pass that has all layers of a cube
/// map or an array (the shadow map of a point light, for example), and not for the next batch with a draw.
static WAIT_FOR_LAYERS: AtomicU32 = AtomicU32::new(0);
/// `skip=<n>` with `when=layers`: the batches with such a pass that the capture still lets go by.
static LAYER_BATCHES_TO_SKIP: AtomicU32 = AtomicU32::new(0);

/// `watch` in the flag file, with `when=layers`: after the capture, the depth textures that its batch bound
/// with all layers are read back after each batch (see [`watch_locked`]). 0: off, 1: asked for, 2: runs.
static WATCH: AtomicU32 = AtomicU32::new(0);
/// The textures that the watch reads, and how many of them.
static WATCH_KEYS: [AtomicU64; MAX_WATCHED] = [const { AtomicU64::new(0) }; MAX_WATCHED];
static WATCH_N: AtomicU32 = AtomicU32::new(0);
/// The sum of the bytes of each watched texture at the last look, to see a change.
static WATCH_SUMS: [AtomicU64; MAX_WATCHED] = [const { AtomicU64::new(0) }; MAX_WATCHED];
/// How many batches the watch has looked at, how many lines it wrote, and whether the capture of the batches
/// after a find is still to arm (1) or armed (2).
static WATCH_BATCHES: AtomicU32 = AtomicU32::new(0);
static WATCH_LINES: AtomicU32 = AtomicU32::new(0);
static WATCH_FOLLOW_UP: AtomicU32 = AtomicU32::new(0);
/// `watch=<n>`: the watch reads the textures after each `n`th batch (1: after each batch). A read costs a
/// wait for the GPU, so `n` sets how much slower the game runs while the watch is on.
static WATCH_EVERY: AtomicU32 = AtomicU32::new(1);
/// The Vulkan image of each watched texture at the last look (0: not known yet).
static WATCH_IMGS: [AtomicU64; MAX_WATCHED] = [const { AtomicU64::new(0) }; MAX_WATCHED];
/// The frame and the batch that the replay is in, for the lines of [`watch_write`].
static WATCH_FRAME: AtomicU64 = AtomicU64::new(0);
static WATCH_SEQ: AtomicU64 = AtomicU64::new(0);
/// How many lines [`watch_write`] and [`watch_pass`] wrote.
static WATCH_WRITE_LINES: AtomicU32 = AtomicU32::new(0);
/// `quiet` with `watch`: the batch that starts the watch is not captured and its passes are not read back,
/// so it goes to the GPU in one piece as each other batch does. The watch reads the textures first after
/// the batch that follows, and writes them as pictures then (`texgpu_<key>[_l<layer>].raw`).
static WATCH_QUIET: AtomicU32 = AtomicU32::new(0);
/// 1 until the watch has written the pictures of its first read.
static WATCH_PICTURES: AtomicU32 = AtomicU32::new(0);
/// `probe=<n>` with `watch`: a test on the passes of the batch that starts the watch (see [`watch_probe`]).
static WATCH_PROBE: AtomicU32 = AtomicU32::new(0);
/// How far the probe is (see [`watch_probe`]).
static WATCH_PROBE_AFTER: AtomicU32 = AtomicU32::new(0);
const MAX_WATCHED: usize = 8;
/// The watch ends after this number of batches.
const WATCH_MAX_BATCHES: u32 = 24000;
/// The lines about writes to a watched texture are no more than this.
const WATCH_MAX_WRITE_LINES: u32 = 240;
/// The watch writes no more lines than this.
const WATCH_MAX_LINES: u32 = 96;

/// Batches still to save in the capture that runs now (0: none runs).
static BATCHES_LEFT: AtomicU32 = AtomicU32::new(0);
/// How many batches the capture that runs now saved so far: the number in the next file's name.
static BATCH_INDEX: AtomicU32 = AtomicU32::new(0);
/// How many batches one request saves (`batches=` in the flag file).
static BATCHES_WANTED: AtomicU32 = AtomicU32::new(1);
/// Most batches one request can save.
const MAX_BATCHES: u32 = 32;
/// The number of the request that runs now or ran last: its files are in `cap<n>` of the title's folder.
static REQUEST_NO: AtomicU32 = AtomicU32::new(0);
/// Most request folders in a title's folder. With all of them there, a request writes over the last one.
const MAX_REQUEST_DIRS: u32 = 99;

/// The folder of the request that runs now: `sdmc:/kanso/<title>/cap<n>`.
fn request_dir() -> String {
    let (tid, tid_len) = title_dir();
    let tid_str = core::str::from_utf8(&tid[..tid_len]).unwrap_or("0");
    format!(
        "sdmc:/kanso/{tid_str}/cap{}",
        REQUEST_NO.load(Ordering::Relaxed)
    )
}

/// Makes the folder of a new request: the first `cap<n>` that is not there yet, so that a request never
/// writes over the files of an earlier one (of this run or of a run before).
unsafe fn begin_request_dir() {
    let (tid, tid_len) = title_dir();
    let tid_str = core::str::from_utf8(&tid[..tid_len]).unwrap_or("0");
    let parent = format!("sdmc:/kanso/{tid_str}");
    ensure_dir_tree(parent.as_bytes());
    let mut number = MAX_REQUEST_DIRS;
    for n in 1..=MAX_REQUEST_DIRS {
        let path = format!("{parent}/cap{n}\0");
        if mkdir(path.as_ptr() as *const c_char, 0o755u32) == 0 {
            number = n;
            break;
        }
    }
    REQUEST_NO.store(number, Ordering::Relaxed);
}

/// The number after `key` in the flag file's text (`frame=120 batches=4`), when it is there.
fn flag_number(text: &[u8], key: &[u8]) -> Option<u32> {
    let at = text.windows(key.len()).position(|w| w == key)? + key.len();
    let digits = text[at..].iter().take_while(|c| c.is_ascii_digit());
    let mut value: Option<u32> = None;
    for &c in digits {
        value = Some(
            value
                .unwrap_or(0)
                .saturating_mul(10)
                .saturating_add(u32::from(c - b'0')),
        );
    }
    value
}

/// Captures still to come from an `every=` request (0: none).
static REPEAT_LEFT: AtomicU32 = AtomicU32::new(0);
/// How many captures the `every=` request asked for.
static REPEAT_COUNT: AtomicU32 = AtomicU32::new(0);
/// Milliseconds between the captures of an `every=` request.
static REPEAT_EVERY_MS: AtomicU64 = AtomicU64::new(0);
/// The time (milliseconds of the system tick) of the next capture of an `every=` request.
static REPEAT_NEXT_MS: AtomicU64 = AtomicU64::new(0);
/// Most captures one `every=` request can ask for.
const MAX_REPEATS: u32 = 20;

/// One step of an `every=` request at the time `now_ms`: when a capture is due, the captures that are left
/// after it and the time of the next one.
fn repeat_step(left: u32, next_ms: u64, every_ms: u64, now_ms: u64) -> Option<(u32, u64)> {
    if left == 0 || now_ms < next_ms {
        return None;
    }
    Some((left - 1, now_ms.saturating_add(every_ms)))
}

fn now_ms() -> u64 {
    arm_get_system_tick().saturating_mul(1000) / arm_get_system_tick_freq().max(1)
}

/// Asks for a capture of the next batch with a draw, without the flag file.
pub(crate) fn arm() {
    CTL.fetch_or(ARMED, Ordering::Relaxed);
}

pub(crate) fn is_armed() -> bool {
    CTL.load(Ordering::Relaxed) & ARMED != 0
}

/// The hook before the replay of a batch. Not armed: one relaxed atomic load. Returns the control word for
/// [`after_replay_locked`].
///
/// # Safety
/// The caller holds the shim lock and no table lock; `handles` are the handles the batch was submitted with.
#[inline(always)]
pub(crate) unsafe fn before_replay_locked(handles: &[u64], st: &OvkReplayState) -> u32 {
    let ctl = CTL.load(Ordering::Relaxed);
    if ctl & ARMED != 0 {
        capture_if_draws(handles, st);
    }
    ctl
}

/// The hook after the replay of a batch: looks for the flag file when `frame` is in a new block of frames. `ctl` is
/// what [`before_replay_locked`] returned, so this costs no second atomic.
///
/// # Safety
/// The caller holds the shim lock and no table lock.
#[inline(always)]
pub(crate) unsafe fn after_replay_locked(ctl: u32, frame: u32) {
    let block = (frame / POLL_EVERY_FRAMES) & BLOCK_MASK;
    if block != ctl & BLOCK_MASK {
        poll_flag_file(block);
    }
}

#[cold]
#[inline(never)]
unsafe fn poll_flag_file(block: u32) {
    let guard = kanso_shims_tls_enter();
    let mut next = (CTL.load(Ordering::Relaxed) & ARMED) | block;
    if next & ARMED == 0 {
        let left = REPEAT_LEFT.load(Ordering::Relaxed);
        let every_ms = REPEAT_EVERY_MS.load(Ordering::Relaxed);
        let next_ms = REPEAT_NEXT_MS.load(Ordering::Relaxed);
        if let Some((left, next_ms)) = repeat_step(left, next_ms, every_ms, now_ms()) {
            REPEAT_LEFT.store(left, Ordering::Relaxed);
            REPEAT_NEXT_MS.store(next_ms, Ordering::Relaxed);
            next |= ARMED;
            let count = REPEAT_COUNT.load(Ordering::Relaxed);
            log_rust_locked(format_args!(
                "[capture] armed by the timer: capture {} of {count}",
                count - left
            ));
        }
    }
    if next & ARMED == 0 {
        let fd = open(FLAG_PATH.as_ptr(), O_RDONLY, 0u32);
        if fd >= 0 {
            let mut text = [0u8; 96];
            let got = read(fd, text.as_mut_ptr().cast(), text.len());
            let _ = close(fd);
            let text = &text[..usize::try_from(got).unwrap_or(0).min(text.len())];
            let from_frame = flag_number(text, b"frame=").unwrap_or(0);
            let every_s = flag_number(text, b"every=").unwrap_or(0);
            if every_s > 0 {
                // A request for some captures, one each `every` seconds: the first one after that time.
                let count = flag_number(text, b"count=")
                    .unwrap_or(1)
                    .clamp(1, MAX_REPEATS);
                let batches = flag_number(text, b"batches=")
                    .unwrap_or(1)
                    .clamp(1, MAX_BATCHES);
                let every_ms = u64::from(every_s) * 1000;
                BATCHES_WANTED.store(batches, Ordering::Relaxed);
                REPEAT_COUNT.store(count, Ordering::Relaxed);
                REPEAT_LEFT.store(count, Ordering::Relaxed);
                REPEAT_EVERY_MS.store(every_ms, Ordering::Relaxed);
                REPEAT_NEXT_MS.store(now_ms().saturating_add(every_ms), Ordering::Relaxed);
                // The request is taken: without the file the next look does not start it again.
                let _ = unlink(FLAG_PATH.as_ptr());
                log_rust_locked(format_args!(
                    "[capture] {count} captures of {batches} batches, one each {every_s} s; the first in {every_s} s"
                ));
            } else if block.saturating_mul(POLL_EVERY_FRAMES) >= from_frame {
                let batches = flag_number(text, b"batches=")
                    .unwrap_or(1)
                    .clamp(1, MAX_BATCHES);
                BATCHES_WANTED.store(batches, Ordering::Relaxed);
                next |= ARMED;
                let layers = text.windows(11).any(|w| w == b"when=layers");
                WAIT_FOR_LAYERS.store(u32::from(layers), Ordering::Relaxed);
                let watch = layers && text.windows(5).any(|w| w == b"watch");
                WATCH.store(u32::from(watch), Ordering::Relaxed);
                WATCH_EVERY.store(
                    flag_number(text, b"watch=").unwrap_or(1).max(1),
                    Ordering::Relaxed,
                );
                let quiet = watch && text.windows(5).any(|w| w == b"quiet");
                WATCH_QUIET.store(u32::from(quiet), Ordering::Relaxed);
                WATCH_PROBE.store(flag_number(text, b"probe=").unwrap_or(0), Ordering::Relaxed);
                LAYER_BATCHES_TO_SKIP
                    .store(flag_number(text, b"skip=").unwrap_or(0), Ordering::Relaxed);
                // The request is taken: a wait for a batch with layers can be long, and the file is looked
                // for again each block of frames.
                let _ = unlink(FLAG_PATH.as_ptr());
                log_rust_locked(format_args!(
                    "[capture] armed: the next batch with {} goes to cmds.ovkcap ({batches} batches in all)",
                    if layers { "a pass that has all layers of a texture" } else { "a draw" }
                ));
            }
        }
    }
    CTL.store(next, Ordering::Relaxed);
    kanso_shims_tls_exit(guard);
}

/// The limits of one capture. A test uses small ones.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Budgets {
    pub tex: u64,
    pub mem: u64,
    pub spirv: u64,
}

const DEVICE_BUDGETS: Budgets = Budgets {
    tex: TEX_BUDGET,
    mem: MEM_BUDGET,
    spirv: SPIRV_BUDGET,
};

/// What one capture wrote.
#[derive(Clone, Debug, Default)]
pub(crate) struct CaptureStats {
    pub bytes: u64,
    pub commands: u32,
    pub mem_ranges: u32,
    pub textures: u32,
    /// Sections whose payload did not have the declared length. Not 0 means a defect in this file.
    pub bad_sections: u32,
    /// One line per thing that is not in the file.
    pub notes: Vec<String>,
    /// The textures of the batch whose pixels are in a Vulkan image and not in guest memory (keys).
    pub gpu_textures: Vec<u64>,
}

/// The "could not capture" lines, limited to [`MAX_NOTES`].
struct Notes {
    lines: Vec<String>,
    dropped: u32,
}

impl Notes {
    fn add(&mut self, args: fmt::Arguments<'_>) {
        if self.lines.len() < MAX_NOTES {
            self.lines.push(format!("{args}"));
        } else {
            self.dropped += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.dropped > 0 {
            self.lines
                .push(format!("{} more things, not listed", self.dropped));
        }
        self.lines
    }
}

/// Writes a file in chunks of [`FILE_CHUNK`] bytes. Guest memory is copied into the chunk first, so `write` only
/// sees the loader's own heap.
struct FileSink {
    fd: c_int,
    chunk: Vec<u8>,
    failed: bool,
}

impl FileSink {
    fn new(fd: c_int) -> Self {
        Self {
            fd,
            chunk: Vec::with_capacity(FILE_CHUNK),
            failed: false,
        }
    }

    /// Writes the chunk to the file. After a failed write, nothing more is written.
    unsafe fn flush(&mut self) {
        let mut off = 0usize;
        while !self.failed && off < self.chunk.len() {
            let n = write(
                self.fd,
                self.chunk[off..].as_ptr() as *const c_void,
                self.chunk.len() - off,
            );
            if n <= 0 {
                self.failed = true;
            } else {
                off += n as usize;
            }
        }
        self.chunk.clear();
    }
}

impl ByteSink for FileSink {
    fn put_bytes(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let room = FILE_CHUNK - self.chunk.len();
            let n = room.min(bytes.len());
            self.chunk.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if self.chunk.len() >= FILE_CHUNK {
                // SAFETY: the sink lives only inside `capture_to_file`, which holds the shim lock.
                unsafe { self.flush() };
            }
        }
    }
}

/// Captures the batch if it has a draw. Without a draw it stays armed for the next batch.
#[cold]
#[inline(never)]
unsafe fn capture_if_draws(handles: &[u64], st: &OvkReplayState) {
    let guard = kanso_shims_tls_enter();
    let mut bufs: Vec<(u64, Vec<OvkCmd>)> = Vec::with_capacity(handles.len());
    for &h in handles {
        // The same lookup as replay makes; a handle it cannot resolve is skipped there too.
        if let Some(cmds) = resolve_recorded_cmds(h) {
            bufs.push((h, cmds));
        }
    }
    let mut left = BATCHES_LEFT.load(Ordering::Relaxed);
    let first = left == 0;
    // The first batch of a request must have a draw (or, with `when=layers`, a pass with all layers of a
    // texture). The batches after it are saved as they come: a batch that only copies or uploads is part of
    // the picture too.
    let wanted = if first && WAIT_FOR_LAYERS.load(Ordering::Relaxed) != 0 {
        let has_layers = bufs
            .iter()
            .any(|(_, cmds)| cmds.iter().any(|c| binds_all_layers(c)));
        let to_skip = LAYER_BATCHES_TO_SKIP.load(Ordering::Relaxed);
        if has_layers && to_skip > 0 {
            LAYER_BATCHES_TO_SKIP.store(to_skip - 1, Ordering::Relaxed);
        }
        has_layers && to_skip == 0
    } else {
        bufs.iter().any(|(_, cmds)| cmds.iter().any(is_draw))
    };
    if !first || wanted {
        if first {
            if WAIT_FOR_LAYERS.load(Ordering::Relaxed) != 0 && WATCH.load(Ordering::Relaxed) == 1 {
                watch_begin(&bufs);
                if WATCH_QUIET.load(Ordering::Relaxed) != 0 {
                    // The batch is not captured: it must go to the GPU as a batch without a capture does.
                    WAIT_FOR_LAYERS.store(0, Ordering::Relaxed);
                    CTL.fetch_and(!ARMED, Ordering::Relaxed);
                    let _ = unlink(FLAG_PATH.as_ptr());
                    begin_request_dir();
                    log_rust_locked(format_args!(
                        "[capture] watch: quiet, the batch is not captured (probe {})",
                        WATCH_PROBE.load(Ordering::Relaxed)
                    ));
                    kanso_shims_tls_exit(guard);
                    return;
                }
            }
            WAIT_FOR_LAYERS.store(0, Ordering::Relaxed);
            left = BATCHES_WANTED.load(Ordering::Relaxed).clamp(1, MAX_BATCHES);
            BATCH_INDEX.store(0, Ordering::Relaxed);
            // One try per request: delete the flag first, so a failure cannot repeat every batch.
            let _ = unlink(FLAG_PATH.as_ptr());
            begin_request_dir();
        }
        left -= 1;
        BATCHES_LEFT.store(left, Ordering::Relaxed);
        if left == 0 {
            CTL.fetch_and(!ARMED, Ordering::Relaxed);
        }
        let index = BATCH_INDEX.fetch_add(1, Ordering::Relaxed);
        capture_to_file(&bufs, st, index);
        if first {
            PASS_BYTES_LEFT.store(PASS_DUMP_BUDGET, Ordering::Relaxed);
        }
        PASS_SEQ.store(0, Ordering::Relaxed);
        // The targets that are bound now can get draws before the first `SetRenderTargets` of the batch.
        PASS_USED.store(0, Ordering::Relaxed);
        PASS_DUMP.store(index + 1, Ordering::Relaxed);
    }
    kanso_shims_tls_exit(guard);
}

/// `true` for a `SetRenderTargets` with a target that has all layers of a texture with more than one layer.
unsafe fn binds_all_layers(cmd: &OvkCmd) -> bool {
    let OvkCmd::SetRenderTargets {
        colors,
        color_layers,
        depth,
        depth_layer,
        num_colors,
        ..
    } = cmd
    else {
        return false;
    };
    let layered = |key: u64, recorded: u16| {
        let t = ovk_find_texture(key as usize as *const c_void);
        !t.is_null() && bound_layers(recorded, crate::ovk_vk::tex::tex_layer_count(&*t)).count > 1
    };
    layered(*depth, *depth_layer)
        || colors
            .iter()
            .zip(color_layers)
            .take(*num_colors)
            .any(|(&key, &l)| layered(key, l))
}

/// Starts the watch: takes the depth textures that the batch binds with all their layers.
unsafe fn watch_begin(bufs: &[(u64, Vec<OvkCmd>)]) {
    let mut n = 0usize;
    for cmd in bufs.iter().flat_map(|(_, cmds)| cmds.iter()) {
        let OvkCmd::SetRenderTargets { depth, .. } = cmd else {
            continue;
        };
        if !binds_all_layers(cmd)
            || n >= MAX_WATCHED
            || WATCH_KEYS[..n]
                .iter()
                .any(|k| k.load(Ordering::Relaxed) == *depth)
        {
            continue;
        }
        let t = ovk_find_texture(*depth as usize as *const c_void);
        if t.is_null() || !(*t).is_depth || crate::ovk_vk::tex::tex_layer_count(&*t) < 2 {
            continue;
        }
        WATCH_KEYS[n].store(*depth, Ordering::Relaxed);
        WATCH_SUMS[n].store(0, Ordering::Relaxed);
        WATCH_IMGS[n].store((*t).vk_img, Ordering::Relaxed);
        n += 1;
    }
    WATCH_N.store(n as u32, Ordering::Relaxed);
    WATCH_BATCHES.store(0, Ordering::Relaxed);
    WATCH_LINES.store(0, Ordering::Relaxed);
    WATCH_FOLLOW_UP.store(0, Ordering::Relaxed);
    WATCH_WRITE_LINES.store(0, Ordering::Relaxed);
    WATCH_PICTURES.store(1, Ordering::Relaxed);
    WATCH_PROBE_AFTER.store(0, Ordering::Relaxed);
    {
        let vk = OVK_VK.lock();
        WATCH_FRAME.store(u64::from(vk.frame_count), Ordering::Relaxed);
        WATCH_SEQ.store(vk.submit_seq, Ordering::Relaxed);
    }
    WATCH.store(if n > 0 { 2 } else { 0 }, Ordering::Relaxed);
    log_rust_locked(format_args!(
        "[capture] watch: {n} depth textures with layers, read after each {} batches; each write to one of them gets a line",
        WATCH_EVERY.load(Ordering::Relaxed)
    ));
}

/// The index of the watched texture that `tex` is, or whose Vulkan image `tex` has. The second value is
/// `true` when only the image is the same: a different texture then writes into the image of a watched one.
unsafe fn watched_index(tex: *const OunceTexture) -> Option<(usize, bool)> {
    if tex.is_null() {
        return None;
    }
    let (key, img) = ((*tex).key_obj, (*tex).vk_img);
    let n = (WATCH_N.load(Ordering::Relaxed) as usize).min(MAX_WATCHED);
    for i in 0..n {
        if WATCH_KEYS[i].load(Ordering::Relaxed) == key {
            return Some((i, false));
        }
        if img != VK_NULL_HANDLE && WATCH_IMGS[i].load(Ordering::Relaxed) == img {
            return Some((i, true));
        }
    }
    None
}

/// Tells the watch that the code `what` writes into the Vulkan image of `tex` now (a copy, an upload, a
/// clear, a pass that is not a pass of the game). When `tex` is a watched texture, or has the image of one,
/// the log gets a line.
///
/// # Safety
/// The shim lock is held; `tex` is null or a live texture.
#[inline(always)]
pub(crate) unsafe fn watch_write(tex: *const OunceTexture, what: &str) {
    if watch_active() {
        watch_write_cold(tex, what, None);
    }
}

/// Tells the watch that a pass of the game begins with `tex` as a target: `layers` layers from layer
/// `first_layer`, `w` x `h` texels.
///
/// # Safety
/// As [`watch_write`].
#[inline(always)]
pub(crate) unsafe fn watch_pass(
    sc: &OvkSubmitCtx,
    tex: *const OunceTexture,
    first_layer: u32,
    layers: u32,
    w: u32,
    h: u32,
    gs: bool,
) {
    if watch_active() {
        let pass = [
            first_layer,
            layers,
            w,
            h,
            u32::from(gs),
            sc.flush_count,
            sc.draw_count,
        ];
        watch_write_cold(tex, "a pass", Some(pass));
    }
}

/// The probe of the watch (`probe=<n>`), a test that says where the contents of a watched texture go wrong
/// when the batch is not captured. Call it where a pass of the game begins, before the pass is begun, with
/// the depth target of the pass. In the batch that starts the watch it gives the commands recorded so far
/// to the GPU and waits for them
///
/// - with `probe=1`: before the pass on the second watched texture. The first texture is then drawn at once
///   and in the command buffer of the passes before it; the others are drawn in a new command buffer and
///   only when the batch ends. A fault in the first one only comes from what was recorded before its pass;
///   a fault in the others only comes from what is recorded (or done) after their passes.
/// - with `probe=2`: after the pass on the fourth watched texture (at the pass that follows it). All watched
///   textures are then drawn before the rest of the batch is recorded.
///
/// `probe=3` does not give the commands to the GPU and does not wait. It does one different thing before the
/// pass on each watched texture after the first, so one run says which of them makes a pass right (the first
/// texture has nothing done and shows the fault as it is):
///
/// - second texture: the cache of uploaded buffer ranges of the loader is emptied;
/// - third texture: an empty secondary command buffer is run, after which the driver forgets all the state
///   that it tracks for the command buffer (it records no reset of the caches of the GPU);
/// - fourth texture: the command buffer is ended and queued, and the batch goes on in a new command buffer
///   (the driver starts it with its reset of the caches of the GPU and with no tracked state).
///
/// `probe=4` leaves draws out instead ([`watch_skip_draw`]).
///
/// # Safety
/// The shim lock and the work lock are held; `sc` has an open work command buffer and no render pass.
#[inline(always)]
pub(crate) unsafe fn watch_probe(sc: &mut OvkSubmitCtx, depth: *const OunceTexture) {
    if watch_active() && WATCH_PROBE.load(Ordering::Relaxed) != 0 {
        watch_probe_cold(sc, depth);
    }
}

#[cold]
#[inline(never)]
unsafe fn watch_probe_cold(sc: &mut OvkSubmitCtx, depth: *const OunceTexture) {
    if WATCH_BATCHES.load(Ordering::Relaxed) != 0 {
        return;
    }
    let probe = WATCH_PROBE.load(Ordering::Relaxed);
    let index = watched_index(depth).map(|(i, _)| i);
    if probe == 3 {
        watch_probe_one_thing(sc, index);
        return;
    }
    // 0: nothing done yet. 1: the pass on the fourth texture began. 2: done.
    let state = WATCH_PROBE_AFTER.load(Ordering::Relaxed);
    let what = match (probe, index, state) {
        (1, Some(1), 0) => "before the pass on the second watched texture",
        (2, Some(3), 0) => {
            WATCH_PROBE_AFTER.store(1, Ordering::Relaxed);
            return;
        }
        (2, Some(3), 1) => return,
        (2, _, 1) => "after the pass on the fourth watched texture",
        _ => return,
    };
    WATCH_PROBE_AFTER.store(2, Ordering::Relaxed);
    let (flushes, draws) = (sc.flush_count, sc.draw_count);
    crate::ovk_vk::core::flush_work_cmd_locked(sc, false);
    log_rust_locked(format_args!(
        "[capture] watch: probe {probe}: gave the commands to the GPU {what} (flushes before {flushes}, draws {draws})"
    ));
}

/// One input of a draw in a pass on a watched texture: the bytes that the game gave (`guest`) and the bytes
/// that the GPU reads when it runs the draw (`gpu`, in the upload buffer or in the Vulkan buffer of a memory
/// pool). The pointers are numbers so that the list can be a static.
#[derive(Clone, Copy)]
struct WatchInput {
    kind: &'static str,
    texture: u8,
    stage: u8,
    slot: u8,
    draw: u32,
    addr: u64,
    len: u32,
    guest: usize,
    gpu: usize,
    hash: u32,
}

/// The inputs of the draws in the passes on the watched textures, in the batch that starts the watch.
static WATCH_INPUTS: SpinLock<Vec<WatchInput>> = SpinLock::new_ranked(Vec::new(), "WATCH_INPUTS", 37);
/// The list of inputs has no more entries than this.
const WATCH_MAX_INPUTS: usize = 600;
/// The hash of an input is over no more bytes than this.
const WATCH_INPUT_HASH_BYTES: usize = 256 * 1024;

/// FNV-1a over `len` bytes at `p`.
unsafe fn watch_hash(p: *const u8, len: usize) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in core::slice::from_raw_parts(p, len) {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h
}

/// Tells the watch about one input of the draw that is recorded now: `len` bytes that the game has at `guest`
/// (guest address `addr`) and that the GPU reads at `gpu`. In the batch that starts the watch, when the depth
/// target of the pass is a watched texture, the log gets a line with a hash of the bytes, and the input is
/// kept for [`watch_inputs_check`]. `kind` is `"ubo"`, `"vertex"`, `"index"` or `"texel"`.
///
/// The lines answer one question about a fault that is there only when the batch is not captured: does the
/// loader give the GPU the bytes of the game, and do they stay as they are until the GPU has run the draw?
///
/// # Safety
/// The shim lock is held; `guest` and `gpu` are null or valid for `len` bytes.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn watch_input(
    sc: &OvkSubmitCtx,
    kind: &'static str,
    stage: u8,
    slot: u8,
    addr: u64,
    len: usize,
    guest: *const u8,
    gpu: *const u8,
) {
    if watch_active() && WATCH_BATCHES.load(Ordering::Relaxed) == 0 {
        watch_input_cold(sc, kind, stage, slot, addr, len, guest, gpu);
    }
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
unsafe fn watch_input_cold(
    sc: &OvkSubmitCtx,
    kind: &'static str,
    stage: u8,
    slot: u8,
    addr: u64,
    len: usize,
    guest: *const u8,
    gpu: *const u8,
) {
    let Some((texture, _)) = watched_index(sc.cur_rt_depth) else {
        return;
    };
    if guest.is_null() || gpu.is_null() || len == 0 {
        return;
    }
    let hashed = len.min(WATCH_INPUT_HASH_BYTES);
    let (hash, guest_hash) = (watch_hash(gpu, hashed), watch_hash(guest, hashed));
    let input = WatchInput {
        kind,
        texture: texture as u8,
        stage,
        slot,
        draw: sc.draw_count,
        addr,
        len: hashed as u32,
        guest: guest as usize,
        gpu: gpu as usize,
        hash,
    };
    {
        let mut list = WATCH_INPUTS.lock();
        if list.len() >= WATCH_MAX_INPUTS {
            return;
        }
        list.push(input);
    }
    // The first 16 numbers of a uniform block: a block of a mesh starts with its matrix.
    let mut numbers = String::new();
    if kind == "ubo" && len >= 64 {
        use core::fmt::Write;
        for k in 0..16 {
            let v = core::ptr::read_unaligned(gpu.add(k * 4) as *const f32);
            let _ = write!(numbers, " {v:.3}");
        }
    }
    log_rust_locked(format_args!(
        "[capture] watch: input: texture {} draw {} {kind} stage {stage} slot {slot} guest {addr:#x} len {len} gpu {:#x} hash {hash:08x}{}{numbers}",
        texture + 1,
        sc.draw_count,
        gpu as usize,
        if hash == guest_hash { "" } else { " THE GPU BYTES ARE NOT THE BYTES OF THE GAME" }
    ));
}

/// The input of a draw that is a buffer texture (see [`watch_input`]): the bytes of the texture in the
/// memory pool of the game, and the same range in the Vulkan buffer of the pool, which the GPU reads.
///
/// # Safety
/// The shim lock is held; `tex` is null or a live texture.
#[inline(always)]
pub(crate) unsafe fn watch_input_texel(sc: &OvkSubmitCtx, stage: u8, slot: u8, tex: *const OunceTexture) {
    if watch_active() && WATCH_BATCHES.load(Ordering::Relaxed) == 0 && !tex.is_null() {
        let t = &*tex;
        let pool = t.pool;
        if pool.is_null() || (*pool).cpu.is_null() || (*pool).mapped.is_null() || t.pool_offset < 0 {
            return;
        }
        let offset = t.pool_offset as usize;
        let len = (t.width.max(1) as usize)
            .saturating_mul(t.bpp.max(1) as usize)
            .min((*pool).size.saturating_sub(offset));
        log_rust_locked(format_args!(
            "[capture] watch: input: buffer texture of draw {} slot {slot}: record {:p} of object {:#x}, view {:#x}, format {}, pool offset {offset}, {len} bytes",
            sc.draw_count,
            tex,
            t.key_obj,
            t.vk_buf_view,
            t.vk_format
        ));
        watch_input_cold(
            sc,
            "texel",
            stage,
            slot,
            t.pool_offset as u64,
            len,
            (*pool).cpu.add(offset) as *const u8,
            ((*pool).mapped as *const u8).add(offset),
        );
    }
}

/// Tells the watch that the commands recorded so far go to the GPU now, in the middle of a batch (the
/// loader then waits for the GPU and uses the upload buffer from its start again). In the batch that starts
/// the watch, the inputs that [`watch_input`] kept are read again first: they must be as they were when their
/// draws were recorded. They are forgotten after it, because the GPU has run their draws when the upload
/// buffer is used again.
///
/// # Safety
/// The shim lock is held.
#[inline(always)]
pub(crate) unsafe fn watch_flush(sc: &OvkSubmitCtx) {
    if watch_active() && WATCH_BATCHES.load(Ordering::Relaxed) == 0 {
        watch_flush_cold(sc);
    }
}

#[cold]
#[inline(never)]
unsafe fn watch_flush_cold(sc: &OvkSubmitCtx) {
    log_rust_locked(format_args!(
        "[capture] watch: the commands recorded so far go to the GPU in the middle of the batch (flush {} of the batch, after {} draws)",
        sc.flush_count + 1,
        sc.draw_count
    ));
    watch_inputs_check("before these commands go to the GPU", false);
}

/// Tells the watch that the GPU has run the commands of a flush in the middle of a batch ([`watch_flush`])
/// and that the loader has waited for it. The upload buffer is not used again yet, so the inputs that
/// [`watch_input`] kept must still be as they were: only the GPU can have changed them (a write of the GPU
/// into the memory of a uniform buffer, for example). They are forgotten after this check.
///
/// # Safety
/// The shim lock is held.
#[inline(always)]
pub(crate) unsafe fn watch_flushed() {
    if watch_active() && WATCH_BATCHES.load(Ordering::Relaxed) == 0 {
        watch_inputs_check("after the GPU ran these commands", true);
    }
}

/// `probe=4` of the watch: says which kind of draw puts the wrong triangles into a watched texture. In the
/// batch that starts the watch, the pass on the second watched texture loses its draws that have a fragment
/// shader, and the pass on the third one loses its draws that have none. Returns `true` when the draw that
/// is about to be recorded is to be left out.
///
/// # Safety
/// The shim lock is held.
#[inline(always)]
pub(crate) unsafe fn watch_skip_draw(sc: &OvkSubmitCtx, has_fragment_shader: bool) -> bool {
    watch_active()
        && WATCH_PROBE.load(Ordering::Relaxed) == 4
        && WATCH_BATCHES.load(Ordering::Relaxed) == 0
        && watch_skip_draw_cold(sc, has_fragment_shader)
}

#[cold]
#[inline(never)]
unsafe fn watch_skip_draw_cold(sc: &OvkSubmitCtx, has_fragment_shader: bool) -> bool {
    let skip = match watched_index(sc.cur_rt_depth) {
        Some((1, _)) => has_fragment_shader,
        Some((2, _)) => !has_fragment_shader,
        _ => false,
    };
    if skip {
        log_rust_locked(format_args!(
            "[capture] watch: probe 4: left out a draw {} a fragment shader (after {} draws of the batch)",
            if has_fragment_shader { "with" } else { "without" },
            sc.draw_count
        ));
    }
    skip
}

/// Reads the inputs that [`watch_input`] kept again, and writes a line for each one that is not as it was
/// when its draw was recorded: on the side of the GPU, or in the memory of the game. `when` says where in
/// the run this is. With `forget` the list is emptied after it.
///
/// # Safety
/// The shim lock is held, and the memory pools and the upload buffer of the kept inputs are still there.
unsafe fn watch_inputs_check(when: &str, forget: bool) {
    let inputs: Vec<WatchInput> = {
        let mut list = WATCH_INPUTS.lock();
        if forget {
            core::mem::take(&mut *list)
        } else {
            list.clone()
        }
    };
    if inputs.is_empty() {
        return;
    }
    let (mut gpu_changed, mut guest_changed) = (0u32, 0u32);
    for i in &inputs {
        let len = i.len as usize;
        let gpu_now = watch_hash(i.gpu as *const u8, len);
        let guest_now = watch_hash(i.guest as *const u8, len);
        if gpu_now == i.hash && guest_now == i.hash {
            continue;
        }
        gpu_changed += u32::from(gpu_now != i.hash);
        guest_changed += u32::from(guest_now != i.hash);
        log_rust_locked(format_args!(
            "[capture] watch: input changed ({when}): texture {} draw {} {} stage {} slot {} guest {:#x} len {}: recorded {:08x}, the GPU side has {gpu_now:08x}, the game has {guest_now:08x}",
            i.texture + 1,
            i.draw,
            i.kind,
            i.stage,
            i.slot,
            i.addr,
            i.len,
            i.hash
        ));
        // Where the two sides differ, when the game still has the recorded bytes: the first byte, the
        // number of bytes, and the bytes of both sides there.
        if gpu_now != i.hash && guest_now == i.hash {
            let gpu = core::slice::from_raw_parts(i.gpu as *const u8, len);
            let guest = core::slice::from_raw_parts(i.guest as *const u8, len);
            let d = kanso_vk::byte_diff::byte_difference(guest, gpu);
            let end = (d.first + 16).min(len);
            log_rust_locked(format_args!(
                "[capture] watch: input changed: {} bytes differ, from byte {} to byte {}; at byte {} the game has {:02x?} and the GPU side has {:02x?}",
                d.count,
                d.first,
                d.last,
                d.first,
                &guest[d.first..end],
                &gpu[d.first..end]
            ));
        }
    }
    log_rust_locked(format_args!(
        "[capture] watch: {} inputs of the draws on the watched textures read again ({when}): {gpu_changed} changed on the side of the GPU, {guest_changed} changed in the memory of the game",
        inputs.len()
    ));
}

/// `probe=3` (see [`watch_probe`]): the one thing before the pass on watched texture `index`.
unsafe fn watch_probe_one_thing(sc: &mut OvkSubmitCtx, index: Option<usize>) {
    let Some(i) = index.filter(|i| (1..=3).contains(i)) else {
        return;
    };
    // In `WATCH_PROBE_AFTER`, bit `i` says that the thing for texture `i` is done.
    let bit = 1u32 << i;
    if WATCH_PROBE_AFTER.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
        return;
    }
    let (flushes, draws) = (sc.flush_count, sc.draw_count);
    let (done, what) = match i {
        1 => {
            crate::ovk_vk::core::invalidate_slice_cache();
            (true, "emptied the cache of uploaded buffer ranges")
        }
        2 => (
            probe_run_empty_secondary(sc),
            "ran an empty secondary command buffer",
        ),
        _ => (
            probe_new_command_buffer(sc),
            "went on in a new command buffer without a wait for the GPU",
        ),
    };
    log_rust_locked(format_args!(
        "[capture] watch: probe 3, before the pass on watched texture {}: {}{what} (flushes before {flushes}, draws {draws})",
        i + 1,
        if done { "" } else { "FAILED, did not do this: " }
    ));
}

/// `VkCommandBufferInheritanceInfo`, which a secondary command buffer needs when it begins.
#[repr(C)]
struct ProbeInheritanceInfo {
    s_type: u32,
    p_next: *const c_void,
    render_pass: u64,
    subpass: u32,
    framebuffer: u64,
    occlusion_query_enable: u32,
    query_flags: u32,
    pipeline_statistics: u32,
}

const VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO: u32 = 41;
const VK_COMMAND_BUFFER_LEVEL_SECONDARY: u32 = 1;

/// One command buffer of the work pool for the probe. It is not freed: the probe runs once in a session.
unsafe fn probe_alloc_command_buffer(level: u32) -> Option<VkCommandBuffer> {
    let dev = OVK_VK.lock().dev;
    let pool = crate::ovk_vk::core::get_cmd_pool();
    if dev.is_null() || pool == VK_NULL_HANDLE {
        return None;
    }
    let info = VkCommandBufferAllocateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        pNext: core::ptr::null(),
        commandPool: pool,
        level,
        commandBufferCount: 1,
    };
    let mut cmd: VkCommandBuffer = core::ptr::null_mut();
    (vkAllocateCommandBuffers(dev, &info, &mut cmd) == VK_SUCCESS && !cmd.is_null()).then_some(cmd)
}

/// Records an empty secondary command buffer into the work command buffer. Vulkan says that all state of
/// the primary command buffer is undefined after it, so the driver forgets the state that it tracks.
unsafe fn probe_run_empty_secondary(sc: &OvkSubmitCtx) -> bool {
    let dev = OVK_VK.lock().dev;
    let Some(execute) = vkGetDeviceProcAddr(dev, c"vkCmdExecuteCommands".as_ptr()) else {
        return false;
    };
    let execute: unsafe extern "C" fn(VkCommandBuffer, u32, *const VkCommandBuffer) =
        core::mem::transmute(execute);
    let Some(secondary) = probe_alloc_command_buffer(VK_COMMAND_BUFFER_LEVEL_SECONDARY) else {
        return false;
    };
    let inherit = ProbeInheritanceInfo {
        s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_INHERITANCE_INFO,
        p_next: core::ptr::null(),
        render_pass: 0,
        subpass: 0,
        framebuffer: 0,
        occlusion_query_enable: 0,
        query_flags: 0,
        pipeline_statistics: 0,
    };
    let begin = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        pNext: core::ptr::null(),
        flags: 0,
        pInheritanceInfo: &inherit as *const ProbeInheritanceInfo as *const c_void,
    };
    if vkBeginCommandBuffer(secondary, &begin) != VK_SUCCESS
        || vkEndCommandBuffer(secondary) != VK_SUCCESS
    {
        return false;
    }
    execute(sc.cmd, 1, &secondary);
    // The loader records the depth bounds only when they change: record them again.
    crate::ovk_vk::depth_bounds::reapply_after_begin(sc);
    true
}

/// Ends the work command buffer and queues it with no fence and no wait, and makes a new command buffer the
/// work command buffer of the slot. The upload buffer, its cache and the descriptor pool stay as they are.
/// The fence of the slot comes with the rest of the batch, which the queue runs after this part.
unsafe fn probe_new_command_buffer(sc: &mut OvkSubmitCtx) -> bool {
    let Some(fresh) = probe_alloc_command_buffer(VK_COMMAND_BUFFER_LEVEL_PRIMARY) else {
        return false;
    };
    let queue = OVK_VK.lock().q;
    let old = sc.cmd;
    vkEndCommandBuffer(old);
    let submit = VkSubmitInfo {
        sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        pNext: core::ptr::null(),
        waitSemaphoreCount: 0,
        pWaitSemaphores: core::ptr::null(),
        pWaitDstStageMask: core::ptr::null(),
        commandBufferCount: 1,
        pCommandBuffers: &old,
        signalSemaphoreCount: 0,
        pSignalSemaphores: core::ptr::null(),
    };
    let queued = vkQueueSubmit(queue, 1, &submit, VK_NULL_HANDLE);
    let begin = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        pNext: core::ptr::null(),
        flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
        pInheritanceInfo: core::ptr::null(),
    };
    vkBeginCommandBuffer(fresh, &begin);
    OVK_VK.lock().slots[sc.slot].cmd = fresh;
    sc.cmd = fresh;
    crate::ovk_vk::depth_bounds::reapply_after_begin(sc);
    queued == VK_SUCCESS
}

#[cold]
#[inline(never)]
unsafe fn watch_write_cold(tex: *const OunceTexture, what: &str, pass: Option<[u32; 7]>) {
    let Some((i, image_only)) = watched_index(tex) else {
        return;
    };
    if WATCH_WRITE_LINES.fetch_add(1, Ordering::Relaxed) >= WATCH_MAX_WRITE_LINES {
        return;
    }
    let watched = WATCH_KEYS[i].load(Ordering::Relaxed);
    let (frame, seq) = (
        WATCH_FRAME.load(Ordering::Relaxed),
        WATCH_SEQ.load(Ordering::Relaxed),
    );
    let other = if image_only {
        " THROUGH A DIFFERENT TEXTURE"
    } else {
        ""
    };
    match pass {
        Some([first, layers, w, h, gs, flushes, draws]) => log_rust_locked(format_args!(
            "[capture] watch: {what} writes texture {watched:#x}{other} (bound texture {:#x}): layers {first}..{} {w}x{h} geometry shader={gs}, flushes {flushes} and draws {draws} of the batch before it, after frame {frame} batch {seq}",
            (*tex).key_obj,
            first + layers
        )),
        None => log_rust_locked(format_args!(
            "[capture] watch: {what} writes texture {watched:#x}{other} (bound texture {:#x}), after frame {frame} batch {seq}",
            (*tex).key_obj
        )),
    }
}

/// Writes a line for each texture that has a part of the image memory of the watched texture `t`: two
/// images in one piece of memory change each other's contents.
unsafe fn watch_note_shared_memory(t: *const OunceTexture) {
    let (key, mem, off, size) = (
        (*t).key_obj,
        (*t).vk_mem,
        (*t).vk_slab_off,
        (*t).vk_slab_size,
    );
    let mut found = [(0u64, 0u64, 0u64); 4];
    let mut n = 0usize;
    {
        let tbl = NVN_TABLES.lock();
        for o in tbl.textures.iter() {
            if !o.in_use
                || !o.vk_created
                || o.key_obj == key
                || o.vk_mem != mem
                || mem == VK_NULL_HANDLE
            {
                continue;
            }
            if o.vk_slab_off < off.saturating_add(size)
                && off < o.vk_slab_off.saturating_add(o.vk_slab_size)
                && n < 4
            {
                found[n] = (o.key_obj, o.vk_slab_off, o.vk_slab_size);
                n += 1;
            }
        }
    }
    log_rust_locked(format_args!(
        "[capture] watch: texture {key:#x} has image {:#x} in memory {mem:#x} bytes {off}..{} (slab {}); {n} other textures have a part of these bytes",
        (*t).vk_img,
        off.saturating_add(size),
        (*t).vk_slab_idx
    ));
    for &(okey, ooff, osize) in found.iter().take(n) {
        log_rust_locked(format_args!(
            "[capture] watch: texture {okey:#x} has bytes {ooff}..{} of the same memory as texture {key:#x}",
            ooff.saturating_add(osize)
        ));
    }
}

/// `true` while the watch runs. One relaxed load.
#[inline(always)]
pub(crate) fn watch_active() -> bool {
    WATCH.load(Ordering::Relaxed) == 2
}

/// The watch, after the replay of a batch: reads each watched depth texture back (all its layers) and
/// writes a line when its contents changed since the last batch, with the number of depths below 0 and
/// above 1 in each layer. A depth outside 0..1 is not a depth that a draw of a game can write. At the first
/// such find it arms a capture of the next batches (4, or `batches=` of the request), so that the pass that
/// writes the texture is in a capture if it comes each frame.
///
/// # Safety
/// The caller holds the shim lock and the work lock; `sc` has an open work command buffer and no render pass.
#[cold]
#[inline(never)]
pub(crate) unsafe fn watch_locked(sc: &mut OvkSubmitCtx) {
    let batch = WATCH_BATCHES.fetch_add(1, Ordering::Relaxed);
    if WATCH_FOLLOW_UP.load(Ordering::Relaxed) == 1 && BATCHES_LEFT.load(Ordering::Relaxed) == 0 {
        WATCH_FOLLOW_UP.store(2, Ordering::Relaxed);
        WAIT_FOR_LAYERS.store(0, Ordering::Relaxed);
        CTL.fetch_or(ARMED, Ordering::Relaxed);
        log_rust_locked(format_args!(
            "[capture] watch: armed a capture of the next batches"
        ));
    }
    if batch >= WATCH_MAX_BATCHES || WATCH_LINES.load(Ordering::Relaxed) >= WATCH_MAX_LINES {
        WATCH.store(0, Ordering::Relaxed);
        log_rust_locked(format_args!("[capture] watch: ends after {batch} batches"));
        return;
    }
    let (frame, seq) = {
        let vk = OVK_VK.lock();
        (vk.frame_count, vk.submit_seq)
    };
    WATCH_FRAME.store(u64::from(frame), Ordering::Relaxed);
    WATCH_SEQ.store(seq, Ordering::Relaxed);
    let quiet = WATCH_QUIET.load(Ordering::Relaxed) != 0;
    match batch {
        0 => watch_inputs_check("at the end of the batch, before it goes to the GPU", false),
        1 => watch_inputs_check("after the replay of the batch that follows", true),
        _ => {}
    }
    if (quiet && batch == 0)
        || (batch % WATCH_EVERY.load(Ordering::Relaxed).max(1) != 0 && !(quiet && batch == 1))
    {
        return;
    }
    let pictures = WATCH_PICTURES.swap(0, Ordering::Relaxed) != 0 && quiet;
    let n = (WATCH_N.load(Ordering::Relaxed) as usize).min(MAX_WATCHED);
    for i in 0..n {
        let key = WATCH_KEYS[i].load(Ordering::Relaxed);
        let t = ovk_find_texture(key as usize as *const c_void);
        if t.is_null() {
            continue;
        }
        let img = (*t).vk_img;
        let img_before = WATCH_IMGS[i].swap(img, Ordering::Relaxed);
        if img_before != img && img_before != VK_NULL_HANDLE {
            log_rust_locked(format_args!(
                "[capture] watch: texture {key:#x} has a new image {img:#x} (was {img_before:#x}), frame {frame} batch {seq}"
            ));
        }
        if batch <= 1 && img != VK_NULL_HANDLE && (batch == 0 || quiet) {
            watch_note_shared_memory(t);
        }
        if pictures {
            let dir = request_dir();
            let layers = crate::ovk_vk::tex::tex_layer_count(&*t).min(MAX_PASS_LAYERS);
            for l in 0..layers {
                let path = if l == 0 {
                    format!("{dir}/texgpu_{key:x}.raw\0")
                } else {
                    format!("{dir}/texgpu_{key:x}_l{l}.raw\0")
                };
                let _ = readback_tex_locked(sc, t, 0, l, &path, READBACK_MAX_BYTES);
            }
        }
        let (w, h, layers) = {
            let tex = &*t;
            if !tex.vk_created
                || tex.vk_img == VK_NULL_HANDLE
                || tex.vk_layout == VK_IMAGE_LAYOUT_UNDEFINED
                || !tex.is_depth
                || tex.vk_format == VK_FORMAT_D16_UNORM
            {
                continue;
            }
            let (w, h, _, _, _) = vk_tex_dims(tex);
            (
                w,
                h,
                crate::ovk_vk::tex::tex_layer_count(tex).min(MAX_PASS_LAYERS),
            )
        };
        let layer_texels = (w as usize) * (h as usize);
        let total = layer_texels * 4 * layers as usize;
        if total == 0 || total > READBACK_MAX_BYTES {
            continue;
        }
        let Some((ptr, buf)) = crate::ovk_vk::core::ensure_cap_buffer_locked(total) else {
            continue;
        };
        let prev = (*t).vk_layout;
        crate::ovk_vk::tex::cmd_transition_tex(sc.cmd, t, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
        let bic = VkBufferImageCopy {
            bufferOffset: 0,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers {
                aspectMask: VK_IMAGE_ASPECT_DEPTH_BIT,
                mipLevel: 0,
                baseArrayLayer: 0,
                layerCount: layers,
            },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D {
                width: w,
                height: h,
                depth: 1,
            },
        };
        vkCmdCopyImageToBuffer(
            sc.cmd,
            (*t).vk_img,
            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            buf,
            1,
            &bic,
        );
        crate::ovk_vk::tex::cmd_transition_tex(sc.cmd, t, prev);
        crate::ovk_vk::core::flush_work_cmd_locked(sc, false);

        let bytes = core::slice::from_raw_parts(ptr, total);
        let mut sum = 0u64;
        let mut outside = [0u32; MAX_PASS_LAYERS as usize];
        let mut drawn = [0u32; MAX_PASS_LAYERS as usize];
        let mut min = f32::INFINITY;
        for (ti, b) in bytes.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            sum = sum.wrapping_mul(31).wrapping_add(u64::from(word));
            let depth = f32::from_bits(word);
            let layer = (ti / layer_texels).min(MAX_PASS_LAYERS as usize - 1);
            // `!(..)` so that a value that is not a number counts as outside too.
            if !(0.0..=1.0).contains(&depth) {
                outside[layer] += 1;
            } else if depth < 1.0 {
                drawn[layer] += 1;
            }
            if depth < min {
                min = depth;
            }
        }
        if WATCH_SUMS[i].swap(sum, Ordering::Relaxed) == sum {
            continue;
        }
        WATCH_LINES.fetch_add(1, Ordering::Relaxed);
        log_rust_locked(format_args!(
            "[capture] watch: texture {key:#x} changed in batch {batch} of the watch (frame {frame}, batch {seq}): texels below 1 per layer {drawn:?}, outside 0..1 per layer {outside:?}, min {min}"
        ));
        if outside.iter().any(|&c| c > 0) && WATCH_FOLLOW_UP.load(Ordering::Relaxed) == 0 {
            WATCH_FOLLOW_UP.store(1, Ordering::Relaxed);
        }
    }
}

fn parse_hex_u64(s: &[u8]) -> u64 {
    s.iter().fold(0u64, |v, &c| match (c as char).to_digit(16) {
        Some(d) => (v << 4) | u64::from(d),
        None => v,
    })
}

unsafe fn capture_to_file(bufs: &[(u64, Vec<OvkCmd>)], st: &OvkReplayState, index: u32) {
    let (tid, tid_len, frame, seq) = {
        let vk = OVK_VK.lock();
        (
            vk.tid_hex,
            vk.tid_hex_len.min(vk.tid_hex.len()),
            vk.frame_count,
            vk.submit_seq,
        )
    };
    let tid_str = core::str::from_utf8(&tid[..tid_len]).unwrap_or("0");
    let header = CapHeader {
        title_id: parse_hex_u64(tid_str.as_bytes()),
        frame: u64::from(frame),
        batch_seq: seq as u32,
        cmdbuf_count: bufs.len() as u32,
    };
    let dir = request_dir();
    // The first batch of a request has the plain name, the batches after it a number.
    let name = if index == 0 {
        String::from("cmds")
    } else {
        format!("cmds_{index}")
    };
    let path = format!("{dir}/{name}.ovkcap\0");
    let tmp = format!("{dir}/{name}.ovkcap.tmp\0");
    ensure_dir_tree(dir.as_bytes());
    let fd = open(
        tmp.as_ptr() as *const c_char,
        O_WRONLY | O_CREAT | O_TRUNC,
        0o644u32,
    );
    if fd < 0 {
        log_rust_locked(format_args!(
            "[capture] failed: cannot create {dir}/cmds.ovkcap.tmp"
        ));
        return;
    }
    let mut sink = FileSink::new(fd);
    let stats = write_capture(&mut sink, &header, bufs, st, &DEVICE_BUDGETS);
    sink.flush();
    let _ = fsync(fd);
    let _ = close(fd);
    let failed = sink.failed;
    drop(sink);
    if failed {
        let _ = unlink(tmp.as_ptr() as *const c_char);
        log_rust_locked(format_args!(
            "[capture] failed: write error after part of {} bytes (card full?)",
            stats.bytes
        ));
        return;
    }
    let _ = unlink(path.as_ptr() as *const c_char);
    if rename(
        tmp.as_ptr() as *const c_char,
        path.as_ptr() as *const c_char,
    ) != 0
    {
        log_rust_locked(format_args!(
            "[capture] failed: cannot rename cmds.ovkcap.tmp, the capture stays under that name"
        ));
        return;
    }
    log_rust_locked(format_args!(
        "[capture] wrote {name}.ovkcap: frame {frame} batch {seq}, {} bytes, {} commands, {} memory ranges, {} textures",
        stats.bytes, stats.commands, stats.mem_ranges, stats.textures
    ));
    if stats.bad_sections != 0 {
        log_rust_locked(format_args!(
            "[capture] not captured: {} sections have a wrong length (defect in the capture code)",
            stats.bad_sections
        ));
    }
    for line in &stats.notes {
        log_rust_locked(format_args!("[capture] not captured: {line}"));
    }
    for &key in &stats.gpu_textures {
        readback_ask(key);
    }
}

/// Most textures that one capture request reads back from the GPU.
const MAX_READBACKS: usize = 256;
/// Most bytes of one texture level that is read back.
const READBACK_MAX_BYTES: usize = 16 * 1024 * 1024;
/// The most layers of one target that a pass writes as pictures.
const MAX_PASS_LAYERS: u32 = 6;
/// Most bytes that the passes of one capture request write (`pass_*.raw`).
const PASS_DUMP_BUDGET: u64 = 512 * 1024 * 1024;
/// The keys of the textures to read back, and how many of them. Only the replay thread uses them.
static READBACK_KEYS: [AtomicU64; MAX_READBACKS] = [const { AtomicU64::new(0) }; MAX_READBACKS];
static READBACK_N: AtomicU32 = AtomicU32::new(0);
/// How many textures this run has read back (the file names carry the key, so a key is written one time).
static READBACK_DONE: AtomicU32 = AtomicU32::new(0);
/// Not 0: the batch that replays now was captured as batch `PASS_DUMP - 1`, and each of its passes writes its
/// render targets when it ends. Only the replay thread uses these.
static PASS_DUMP: AtomicU32 = AtomicU32::new(0);
/// The number of the pass in the batch (one per `SetRenderTargets`), and whether it drew or cleared.
static PASS_SEQ: AtomicU32 = AtomicU32::new(0);
static PASS_USED: AtomicU32 = AtomicU32::new(0);
static PASS_BYTES_LEFT: AtomicU64 = AtomicU64::new(0);
static PASS_FILES: AtomicU32 = AtomicU32::new(0);

fn readback_ask(key: u64) {
    let n = READBACK_N.load(Ordering::Relaxed) as usize;
    if n >= MAX_READBACKS || READBACK_KEYS[..n].iter().any(|k| k.load(Ordering::Relaxed) == key) {
        return;
    }
    READBACK_KEYS[n].store(key, Ordering::Relaxed);
    READBACK_N.store(n as u32 + 1, Ordering::Relaxed);
}

/// Reads one level of a texture back from the GPU and writes it to `path`: 16 bytes of header (width, height,
/// Vulkan format, and bytes per texel in the low 16 bits with the depth of a 3D texture above them, each a
/// little-endian `u32`), then the texels, row after row and slice after slice. A depth texture gives its depth
/// aspect (4 bytes per texel, 2 for a 16-bit format). Returns the bytes of texels, 0 when nothing was written.
///
/// Left out: compressed textures, buffer textures, textures without a Vulkan image, and levels over `max_bytes`.
///
/// # Safety
/// The caller holds the shim lock and the work lock; `sc` has an open work command buffer and no render pass;
/// `t` is a live texture; `path` ends with a NUL.
unsafe fn readback_tex_locked(
    sc: &mut OvkSubmitCtx,
    t: *mut OunceTexture,
    mip: u32,
    layer: u32,
    path: &str,
    max_bytes: usize,
) -> usize {
    let (w, h, d, vk_format, bpp, aspect) = {
        let tex = &*t;
        if !tex.vk_created
            || tex.vk_img == VK_NULL_HANDLE
            || tex.vk_layout == VK_IMAGE_LAYOUT_UNDEFINED
            || tex.is_compressed
            || tex.target == 10
        {
            return 0;
        }
        let (w0, h0, d0, _, mips) = vk_tex_dims(tex);
        if mip >= mips.max(1) {
            return 0;
        }
        let (aspect, bpp) = if tex.is_depth {
            let bytes = if tex.vk_format == VK_FORMAT_D16_UNORM { 2 } else { 4 };
            (VK_IMAGE_ASPECT_DEPTH_BIT, bytes)
        } else {
            (VK_IMAGE_ASPECT_COLOR_BIT, tex.bpp.max(1))
        };
        (
            (w0 >> mip).max(1),
            (h0 >> mip).max(1),
            (d0 >> mip).max(1),
            tex.vk_format,
            bpp,
            aspect,
        )
    };
    let total = (w as usize)
        .saturating_mul(h as usize)
        .saturating_mul(d as usize)
        .saturating_mul(bpp as usize);
    if total == 0 || total > max_bytes {
        return 0;
    }
    let Some((ptr, buf)) = crate::ovk_vk::core::ensure_cap_buffer_locked(total) else {
        return 0;
    };
    let prev = (*t).vk_layout;
    crate::ovk_vk::tex::cmd_transition_tex(sc.cmd, t, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    let bic = VkBufferImageCopy {
        bufferOffset: 0,
        bufferRowLength: 0,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: aspect,
            mipLevel: mip,
            baseArrayLayer: if d > 1 { 0 } else { layer },
            layerCount: 1,
        },
        imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
        imageExtent: VkExtent3D {
            width: w,
            height: h,
            depth: d,
        },
    };
    vkCmdCopyImageToBuffer(
        sc.cmd,
        (*t).vk_img,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        buf,
        1,
        &bic,
    );
    crate::ovk_vk::tex::cmd_transition_tex(sc.cmd, t, prev);
    crate::ovk_vk::core::flush_work_cmd_locked(sc, false);

    let fd = open(
        path.as_ptr() as *const c_char,
        O_WRONLY | O_CREAT | O_TRUNC,
        0o644u32,
    );
    if fd < 0 {
        return 0;
    }
    let mut sink = FileSink::new(fd);
    let depth_word = if d > 1 { d << 16 } else { 0 };
    for v in [w, h, vk_format, bpp | depth_word] {
        sink.put_bytes(&v.to_le_bytes());
    }
    sink.put_bytes(core::slice::from_raw_parts(ptr, total));
    sink.flush();
    let _ = close(fd);
    total
}

fn title_dir() -> ([u8; 24], usize) {
    let vk = OVK_VK.lock();
    (vk.tid_hex, vk.tid_hex_len.min(vk.tid_hex.len()))
}

/// Reads back from the GPU the textures the last capture asked for, and writes each to
/// `sdmc:/kanso/<title>/texgpu_<key>.raw` (see [`readback_tex_locked`] for the file), level 0 of each layer.
/// This is what the GPU samples; the capture file itself has only the guest storage of such a texture.
///
/// # Safety
/// The caller holds the shim lock and the work lock, `sc` has an open work command buffer and no render pass.
pub(crate) unsafe fn readback_asked_locked(sc: &mut OvkSubmitCtx) {
    let n = READBACK_N.load(Ordering::Relaxed) as usize;
    if n == 0 {
        return;
    }
    READBACK_N.store(0, Ordering::Relaxed);
    let dir = request_dir();
    for slot in READBACK_KEYS.iter().take(n) {
        let key = slot.load(Ordering::Relaxed);
        let t = ovk_find_texture(key as usize as *const c_void);
        if t.is_null() {
            continue;
        }
        // A cube map or an array gives one file for each layer: `texgpu_<key>_l<layer>.raw` for the layers
        // after the first one. A depth texture gives its depth (the shadow map that a light samples).
        let layers = crate::ovk_vk::tex::tex_layer_count(&*t).min(MAX_PASS_LAYERS);
        let mut wrote = false;
        for l in 0..layers {
            let path = if l == 0 {
                format!("{dir}/texgpu_{key:x}.raw\0")
            } else {
                format!("{dir}/texgpu_{key:x}_l{l}.raw\0")
            };
            wrote |= readback_tex_locked(sc, t, 0, l, &path, READBACK_MAX_BYTES) != 0;
        }
        if wrote {
            READBACK_DONE.fetch_add(1, Ordering::Relaxed);
        }
    }
    log_rust_locked(format_args!(
        "[capture] read back from the GPU: {} textures so far (texgpu_<key>.raw)",
        READBACK_DONE.load(Ordering::Relaxed)
    ));
}

/// Not 0 when the batch that replays now writes its passes (see [`pass_dump_cmd_locked`]). One relaxed load.
#[inline(always)]
pub(crate) fn pass_dump_active() -> bool {
    PASS_DUMP.load(Ordering::Relaxed) != 0
}

/// Call before the replay of each command of a batch whose passes are written. Before a `SetRenderTargets`
/// it writes the targets of the pass that ends, if that pass drew or cleared:
/// `sdmc:/kanso/<title>/pass_<batch>_<pass>_c<i>_<key>.raw` for colour target `i` and `..._d_<key>.raw` for
/// the depth target. `<pass>` counts the `SetRenderTargets` commands of the batch from 1; pass 0 has the
/// targets that were bound when the batch began.
///
/// # Safety
/// The caller holds the shim lock and the work lock; `sc` has an open work command buffer.
#[cold]
#[inline(never)]
pub(crate) unsafe fn pass_dump_cmd_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState, cmd: &OvkCmd) {
    match cmd {
        OvkCmd::SetRenderTargets { .. } => {
            pass_dump_write_locked(sc, st);
            PASS_SEQ.fetch_add(1, Ordering::Relaxed);
        }
        OvkCmd::ClearColor { .. }
        | OvkCmd::ClearDepth { .. }
        | OvkCmd::DrawTex { .. }
        | OvkCmd::DrawArrays { .. }
        | OvkCmd::DrawElements { .. }
        | OvkCmd::DrawArraysIndirect { .. }
        | OvkCmd::DrawElementsIndirect { .. } => PASS_USED.store(1, Ordering::Relaxed),
        _ => {}
    }
}

/// Call after the last command of a batch whose passes are written: writes the last pass and ends the mode.
///
/// # Safety
/// As [`pass_dump_cmd_locked`].
#[cold]
#[inline(never)]
pub(crate) unsafe fn pass_dump_end_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState) {
    pass_dump_write_locked(sc, st);
    log_rust_locked(format_args!(
        "[capture] batch {}: wrote the render targets of its passes ({} files so far, pass_*.raw)",
        PASS_DUMP.load(Ordering::Relaxed).saturating_sub(1),
        PASS_FILES.load(Ordering::Relaxed)
    ));
    PASS_DUMP.store(0, Ordering::Relaxed);
    PASS_SEQ.store(0, Ordering::Relaxed);
}

unsafe fn pass_dump_write_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState) {
    if PASS_USED.swap(0, Ordering::Relaxed) == 0 {
        return;
    }
    crate::ovk_vk::draw::end_rp_locked(sc);
    let batch = PASS_DUMP.load(Ordering::Relaxed).saturating_sub(1);
    let pass = PASS_SEQ.load(Ordering::Relaxed);
    let dir = request_dir();
    let colors = st.num_colors.min(st.colors.len());
    for i in 0..=colors {
        // The entry after the colour targets is the depth target.
        let (key, mip, layer, tag) = if i < colors {
            (st.colors[i], st.color_mips[i], st.color_layers[i], format!("c{i}"))
        } else {
            (st.depth, st.depth_mip, st.depth_layer, String::from("d"))
        };
        if key == 0 {
            continue;
        }
        let t = ovk_find_texture(key as usize as *const c_void);
        if t.is_null() {
            continue;
        }
        // A target with all layers of its texture gives one file for each layer: `..._l<layer>.raw` for
        // the layers after the first one.
        let bound = bound_layers(layer, crate::ovk_vk::tex::tex_layer_count(&*t));
        for l in bound.base..bound.base + bound.count.min(MAX_PASS_LAYERS) {
            let left = PASS_BYTES_LEFT.load(Ordering::Relaxed);
            let max = (READBACK_MAX_BYTES as u64).min(left) as usize;
            let path = if l == bound.base {
                format!("{dir}/pass_{batch}_{pass:03}_{tag}_{key:x}.raw\0")
            } else {
                format!("{dir}/pass_{batch}_{pass:03}_{tag}_{key:x}_l{l}.raw\0")
            };
            let wrote = readback_tex_locked(sc, t, u32::from(mip), l, &path, max);
            if wrote != 0 {
                PASS_BYTES_LEFT.store(left.saturating_sub(wrote as u64), Ordering::Relaxed);
                PASS_FILES.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The number of bytes that replay can read at `addr` in the guest view, 0 if the address does not resolve.
unsafe fn guest_avail(addr: u64) -> u64 {
    let mut avail = 0usize;
    if ovk_cpu_ptr_range(addr, &mut avail).is_null() {
        0
    } else {
        avail as u64
    }
}

/// Where the bytes of `addr` are in one memory view, and how many follow in one piece. Null if not mapped.
unsafe fn resolve_view(view: u32, addr: u64) -> (*const u8, usize) {
    if view == MEM_VIEW_MAPPED {
        match find_pool_range_for_gpu(addr) {
            Some((pool, off, avail)) if !(*pool).mapped.is_null() => {
                (((*pool).mapped as *const u8).add(off), avail)
            }
            _ => (core::ptr::null(), 0),
        }
    } else {
        let mut avail = 0usize;
        let p = ovk_cpu_ptr_range(addr, &mut avail);
        (p, if p.is_null() { 0 } else { avail })
    }
}

/// Reads five words at a GPU address the way replay's `read_gpu_words` does: from the mapped pool where a shader
/// wrote the range, else from guest memory.
unsafe fn read_indirect_words(addr: u64, gpu_written: &[CapGpuRange]) -> Option<[u32; 5]> {
    const NEED: usize = 20;
    if addr == 0 {
        return None;
    }
    let end = addr.saturating_add(NEED as u64);
    let written = gpu_written
        .iter()
        .any(|w| addr < w.addr.saturating_add(w.len) && end > w.addr);
    let (mut src, mut avail) = (core::ptr::null(), 0usize);
    if written {
        let (p, a) = resolve_view(MEM_VIEW_MAPPED, addr);
        if !p.is_null() && a >= NEED {
            (src, avail) = (p, a);
        }
    }
    if src.is_null() {
        (src, avail) = resolve_view(MEM_VIEW_GUEST, addr);
    }
    if src.is_null() || avail < NEED {
        return None;
    }
    let mut out = [0u32; 5];
    for (i, word) in out.iter_mut().enumerate() {
        *word = core::ptr::read_unaligned((src as *const u32).add(i));
    }
    Some(out)
}

const fn next_page(addr: u64) -> u64 {
    (addr | 0xFFF).saturating_add(1)
}

/// Writes one memory snapshot. An unmapped start is cut off; an unmapped piece inside is written as zero bytes (as
/// the loader's texture upload reads it). Returns `false` if nothing of the range is mapped.
unsafe fn write_mem<S: ByteSink + ?Sized>(
    w: &mut CapWriter<'_, S>,
    view: u32,
    addr: u64,
    len: u64,
    notes: &mut Notes,
) -> bool {
    static ZERO_PAGE: [u8; 4096] = [0; 4096];
    let name = if view == MEM_VIEW_MAPPED {
        "mapped"
    } else {
        "guest"
    };
    let end = addr.saturating_add(len);
    let mut cur = addr;
    while cur < end && resolve_view(view, cur).0.is_null() {
        cur = next_page(cur).min(end);
    }
    if cur >= end {
        notes.add(format_args!(
            "{name} memory 0x{addr:x}+0x{len:x}: not mapped"
        ));
        return false;
    }
    if cur != addr {
        notes.add(format_args!(
            "{name} memory 0x{addr:x}+0x{len:x}: the first 0x{:x} bytes are not mapped",
            cur - addr
        ));
    }
    w.begin_mem(view, cur, end - cur);
    let mut holes = 0u64;
    while cur < end {
        let (p, avail) = resolve_view(view, cur);
        let left = end - cur;
        if p.is_null() || avail == 0 {
            let n = (next_page(cur) - cur).min(left);
            w.put(&ZERO_PAGE[..n as usize]);
            holes += n;
            cur += n;
        } else {
            let n = (avail as u64).min(left);
            // SAFETY: the table gave `avail` readable bytes at `p`; replay reads the same bytes.
            w.put(core::slice::from_raw_parts(p, n as usize));
            cur += n;
        }
    }
    w.end_section();
    if holes > 0 {
        notes.add(format_args!(
            "{name} memory 0x{addr:x}+0x{len:x}: 0x{holes:x} bytes inside are not mapped, written as zero"
        ));
    }
    true
}

/// The record of one texture, and the range of its Vulkan-buffer view if it is a buffer texture (replay binds
/// those as texel buffers on the pool's Vulkan buffer).
unsafe fn describe_texture(key: u64, tex: &OunceTexture) -> (CapTexture, Option<(u64, u64)>) {
    let mut state = 0u32;
    for (on, bit) in [
        (tex.finalized, tex_state::FINALIZED),
        (tex.vk_created, tex_state::VK_CREATED),
        (tex.content_dirty, tex_state::CONTENT_DIRTY),
        (tex.is_swapchain_target, tex_state::SWAPCHAIN_TARGET),
        (tex.is_depth, tex_state::IS_DEPTH),
        (tex.has_stencil, tex_state::HAS_STENCIL),
        (tex.is_compressed, tex_state::COMPRESSED),
        (!tex.packaged_data.is_null(), tex_state::PACKAGED_DATA),
        (tex.vk_storage_ok, tex_state::STORAGE_OK),
    ] {
        if on {
            state |= bit;
        }
    }
    let mut rec = CapTexture {
        key,
        target: tex.target,
        width: tex.width,
        height: tex.height,
        depth: tex.depth,
        levels: tex.levels,
        format: tex.format,
        samples: tex.samples,
        flags: tex.flags,
        stride: tex.stride,
        has_packaged_layout: tex.has_packaged_layout,
        packaged_block: tex.packaged_block,
        swizzle: tex.swizzle,
        depth_stencil_mode: tex.depth_stencil_mode,
        vk_format: tex.vk_format,
        bpp: tex.bpp,
        state,
        pool_key: 0,
        pool_offset: tex.pool_offset,
        storage_addr: 0,
        storage_len: 0,
        contents: tex_contents::NONE,
    };
    let mut texel_view = None;
    // The pool pointer is read as `upload_from_pool_locked` reads it.
    if !tex.pool.is_null() && (*tex.pool).in_use {
        let pool = &*tex.pool;
        rec.pool_key = pool.key_obj;
        rec.storage_addr = pool.gpu_base.wrapping_add(tex.pool_offset as u64);
        rec.storage_len = tex_calc_layout(&tex.to_desc()).size as u64;
        if pool.is_virtual {
            rec.state |= tex_state::POOL_VIRTUAL;
        } else if tex.target == 10 && !pool.mapped.is_null() && tex.pool_offset >= 0 {
            let elem_bytes = (tex.width.max(1) as u64).saturating_mul(u64::from(tex.bpp.max(1)));
            let in_pool = (pool.size as u64).saturating_sub(tex.pool_offset as u64);
            texel_view = Some((rec.storage_addr, elem_bytes.min(in_pool)));
        }
    }
    (rec, texel_view)
}

/// Writes the capture of one batch to `out`: the function the device runs, with any sink.
///
/// # Safety
/// The caller holds the shim lock and no table lock, and runs on the replay thread before the batch is replayed.
/// The live pointers of the deferred binds in `bufs` are read as replay reads them.
pub(crate) unsafe fn write_capture<S: ByteSink + ?Sized>(
    out: &mut S,
    header: &CapHeader,
    bufs: &[(u64, Vec<OvkCmd>)],
    st: &OvkReplayState,
    budgets: &Budgets,
) -> CaptureStats {
    let mut notes = Notes {
        lines: Vec::new(),
        dropped: 0,
    };

    // 1. What the batch refers to. No lock. The deferred binds are read through their live pointers here.
    let mut plan = CapPlan::new();
    plan.add_state(st);
    let mut deferred: Vec<CapDeferred> = Vec::new();
    for (bi, (_, cmds)) in bufs.iter().enumerate() {
        for (ci, cmd) in cmds.iter().enumerate() {
            let Some(d) = deferred_read(cmd) else {
                plan.add_cmd(cmd, None);
                continue;
            };
            // SAFETY: replay reads exactly these entries of the game's array when it replays this command.
            let data =
                core::slice::from_raw_parts(d.start() as usize as *const u8, d.byte_len()).to_vec();
            plan.add_cmd(cmd, Some(&data));
            deferred.push(CapDeferred {
                cmdbuf: bi as u32,
                cmd: ci as u32,
                ptr: d.ptr,
                skip: d.skip,
                entry_size: d.entry_size,
                data,
            });
        }
    }

    // 2. Loader settings and the GPU-written ranges. OVK_VK is held to copy plain values into reserved space.
    let mut gpu_written: Vec<CapGpuRange> = Vec::with_capacity(GPU_WRITTEN_MAX);
    let globals = {
        let vk = OVK_VK.lock();
        for &(addr, len) in vk.gpu_written_ssbos.iter().take(GPU_WRITTEN_MAX) {
            gpu_written.push(CapGpuRange { addr, len });
        }
        [
            (global::DEPTH_MODE, vk.depth_mode as i64 as u64),
            (
                global::WINDOW_ORIGIN_MODE,
                vk.window_origin_mode as i64 as u64,
            ),
            (global::FLIP_Y, u64::from(vk.cfg.pack.flip_y)),
            (global::REMAP_NDC_Z, u64::from(vk.cfg.pack.remap_ndc_z)),
            (
                global::DEPTH_CLIP_CONTROL,
                u64::from(vk.has_depth_clip_control),
            ),
            (global::SWAPCHAIN_WIDTH, u64::from(vk.sw_w)),
            (global::SWAPCHAIN_HEIGHT, u64::from(vk.sw_h)),
        ]
        .map(|(key, value)| CapGlobal { key, value })
    };

    // 3. Pool slots. NVN_TABLES is held to copy the slots into reserved space.
    let mut tex_slots: Vec<CapTexSlot> = Vec::with_capacity(plan.tex_slots.len());
    let mut samp_slots: Vec<CapSampSlot> = Vec::with_capacity(plan.samp_slots.len());
    {
        let tbl = NVN_TABLES.lock();
        for &slot in &plan.tex_slots {
            let Some(s) = tbl.tex_slots.get(slot as usize) else {
                continue;
            };
            tex_slots.push(CapTexSlot {
                slot,
                // SAFETY: a slot's texture pointer is into the pointer-stable texture table.
                tex_key: if s.tex.is_null() { 0 } else { (*s.tex).key_obj },
                has_view: s.has_view,
                view_flags: s.view.flags,
                view_target: s.view.target,
                min_level: s.view.min_level,
                num_levels: s.view.num_levels,
                view_format: s.view.format,
                min_layer: s.view.min_layer,
                num_layers: s.view.num_layers,
                view_swizzle: s.view.swizzle,
                view_depth_stencil: s.view.depth_stencil,
            });
        }
        for &slot in &plan.samp_slots {
            let Some(s) = tbl.samp_slots.get(slot as usize) else {
                continue;
            };
            samp_slots.push(CapSampSlot {
                slot,
                has_sampler: s.has_sampler,
                min_filter: s.params.min_filter,
                mag_filter: s.params.mag_filter,
                wrap_s: s.params.wrap_s,
                wrap_t: s.params.wrap_t,
                wrap_r: s.params.wrap_r,
                compare_mode: s.params.compare_mode,
                compare_func: s.params.compare_func,
                reduction: s.params.reduction,
                lod_min: s.params.lod_min,
                lod_max: s.params.lod_max,
                lod_bias: s.params.lod_bias,
                max_anisotropy: s.params.max_anisotropy,
                border: s.params.border,
            });
        }
    }
    let missing_slots =
        (plan.tex_slots.len() - tex_slots.len()) + (plan.samp_slots.len() - samp_slots.len());
    if missing_slots > 0 {
        notes.add(format_args!(
            "{missing_slots} texture or sampler slots are past the end of the slot tables"
        ));
    }
    for s in &tex_slots {
        if s.tex_key != 0 {
            plan.textures.insert(s.tex_key);
        }
    }

    // 4. Memory pools: the GPU address map. Count, reserve, then copy under the lock.
    let pool_count = NVN_TABLES.lock().pools.len();
    let mut pools: Vec<CapPool> = Vec::with_capacity(pool_count + 8);
    {
        let tbl = NVN_TABLES.lock();
        for p in tbl.pools.iter().filter(|p| p.in_use) {
            if pools.len() == pools.capacity() {
                break;
            }
            let mut bits = 0u32;
            for (on, bit) in [
                (p.is_virtual, pool_bits::VIRTUAL),
                (!p.mapped.is_null(), pool_bits::MAPPED),
                (p.host_visible, pool_bits::HOST_VISIBLE),
                (!p.cpu.is_null(), pool_bits::HAS_CPU),
            ] {
                if on {
                    bits |= bit;
                }
            }
            pools.push(CapPool {
                key: p.key_obj,
                gpu_base: p.gpu_base,
                size: p.size as u64,
                flags: p.flags,
                bits,
            });
        }
    }

    // 5. Textures. Each lookup takes NVN_TABLES for the search only; the object is read without a lock.
    let mut textures: Vec<CapTexture> = Vec::with_capacity(plan.textures.len());
    let mut texel_views: Vec<(u64, u64)> = Vec::new();
    for &key in &plan.textures {
        let t = ovk_find_texture(key as usize as *const c_void);
        if t.is_null() {
            notes.add(format_args!(
                "texture object 0x{key:x}: not in the texture table"
            ));
            continue;
        }
        let (rec, texel_view) = describe_texture(key, &*t);
        textures.push(rec);
        texel_views.extend(texel_view);
    }
    // Contents within the budget. First the textures that replay uploads from guest memory before their next use,
    // then the ones whose pixels are in the Vulkan image (their guest storage is what they were uploaded from, or
    // nothing useful for a render target).
    let mut tex_ranges = RangeSet::new();
    let mut tex_left = budgets.tex;
    let from_guest = |rec: &CapTexture| {
        rec.state & tex_state::CONTENT_DIRTY != 0 || rec.state & tex_state::VK_CREATED == 0
    };
    let gpu_only = textures.iter().filter(|rec| !from_guest(rec)).count();
    // Small textures first in each pass: when the budget is used up, the largest are left out (often render
    // targets, whose guest storage says little), not the ones that come late in the table.
    let mut by_size: Vec<usize> = (0..textures.len()).collect();
    by_size.sort_by_key(|&i| textures[i].storage_len);
    for pass in 0..2 {
        for &i in &by_size {
            let rec = &mut textures[i];
            if from_guest(rec) != (pass == 0) || rec.pool_key == 0 || rec.storage_len == 0 {
                continue;
            }
            rec.contents = if guest_avail(rec.storage_addr) == 0 {
                tex_contents::UNMAPPED
            } else if rec.storage_len > tex_left {
                tex_contents::OVER_BUDGET
            } else {
                tex_left -= rec.storage_len;
                tex_ranges.add(rec.storage_addr, rec.storage_len);
                tex_contents::GUEST
            };
            if rec.contents != tex_contents::GUEST {
                let why = if rec.contents == tex_contents::UNMAPPED {
                    "storage not mapped"
                } else {
                    "texture budget used up"
                };
                notes.add(format_args!(
                    "texture 0x{:x} {}x{}x{} format 0x{:x}: contents ({} bytes) left out, {why}",
                    rec.key, rec.width, rec.height, rec.depth, rec.format, rec.storage_len
                ));
            }
        }
    }
    if gpu_only > 0 {
        notes.add(format_args!(
            "{gpu_only} textures have their pixels in a Vulkan image (render target or uploaded earlier); the file has their guest storage bytes, not a GPU readback"
        ));
    }

    // 6. Programs and their shaders, read through the table pointers as `find_prog_stage` reads them.
    let mut programs: Vec<CapProgram> = Vec::with_capacity(plan.programs.len());
    let mut shaders: Vec<CapShader> = Vec::new();
    for &key in &plan.programs {
        let p = ovk_find_program(key as usize as *const c_void);
        if p.is_null() {
            notes.add(format_args!(
                "program object 0x{key:x}: not in the program table"
            ));
            continue;
        }
        let prog = &*p;
        let stages = (prog.stage_count.max(0) as usize).min(prog.shaders.len());
        let mut rec = CapProgram {
            key,
            stage_count: stages as u32,
            stage_types: prog.stage_types,
            hashes: prog.hashes,
            ..CapProgram::default()
        };
        for s in 0..stages {
            rec.c1_data[s] = prog.c1_data[s].clone();
            if prog.shaders[s].is_null() {
                notes.add(format_args!(
                    "program 0x{key:x} stage {s}: no shader for key {:02x?} (not in the shader pack)",
                    prog.hashes[s]
                ));
                continue;
            }
            let cs = &*prog.shaders[s];
            if shaders.iter().any(|x| x.hash == cs.hash) {
                continue;
            }
            let flag = |v: &Vec<bool>, i: usize| v.get(i).copied().unwrap_or(false);
            shaders.push(CapShader {
                hash: cs.hash,
                stage: cs.stage,
                vk_stage: cs.vk_stage,
                push_const_size: cs.push_const_size,
                uses_c1: cs.uses_c1,
                spirv_len: 0,
                bindings: cs
                    .bindings
                    .iter()
                    .enumerate()
                    .map(|(i, b)| CapBinding {
                        set: b.set,
                        binding: b.binding,
                        kind: b.kind,
                        writable: b.writable,
                        nvn_slot: b.nvn_slot,
                        size_bytes: b.size_bytes,
                        is_texel_buf: flag(&cs.binding_is_texel_buf, i),
                        texel_storage: flag(&cs.binding_texel_storage, i),
                    })
                    .collect(),
            });
        }
        programs.push(rec);
    }

    // 7. The lengths that need the tables: binds with size 0, buffer-to-texture copies, indexed indirect draws.
    for &addr in &plan.open_reads {
        match guest_avail(addr) {
            0 => notes.add(format_args!(
                "buffer bind with size 0 at 0x{addr:x}: address not mapped"
            )),
            avail => plan.reads.add(addr, avail.min(OPEN_READ_CAP)),
        }
    }
    for c in &plan.tex_copies {
        let t = ovk_find_texture(c.tex as usize as *const c_void);
        if t.is_null() {
            continue; // Replay skips the copy; the missing texture has its own line.
        }
        let (vk_w, vk_h, vk_d, _, vk_mips) = vk_tex_dims(&*t);
        let shape = TexCopyShape {
            target: (*t).target,
            vk_w,
            vk_h,
            vk_d,
            vk_mips,
            bpp: (*t).bpp,
        };
        if let Some(span) =
            copy_buf_to_tex_span(&shape, &c.reg, c.mip_level, c.row_stride, c.img_stride)
        {
            // Replay copies only the rows that end inside the source's memory (`s_off + row_bytes <= avail`).
            plan.reads
                .add(c.src_addr, span.min(guest_avail(c.src_addr)));
        }
    }
    for d in &plan.indirect_draws {
        match read_indirect_words(d.indirect_addr, &gpu_written) {
            Some(words) => {
                if let Some((addr, len)) = indirect_index_range(d, &words) {
                    // Replay skips the draw when the indices do not fit in the memory at `addr`.
                    if len <= guest_avail(addr) {
                        plan.reads.add(addr, len);
                    } else {
                        notes.add(format_args!(
                            "indirect draw at 0x{:x}: indices 0x{addr:x}+0x{len:x} pass the end of their memory, replay skips the draw",
                            d.indirect_addr
                        ));
                    }
                }
            }
            None => notes.add(format_args!(
                "indirect draw at 0x{:x}: indirect buffer not mapped, index range unknown",
                d.indirect_addr
            )),
        }
    }

    // 8. The memory to save, within the budget. Ranges that overlap or touch are one range.
    let mut guest = RangeSet::new();
    let mut mem_left = budgets.mem;
    for (addr, len) in plan.reads.iter() {
        let take = len.min(mem_left);
        if take < len {
            notes.add(format_args!(
                "guest memory 0x{addr:x}+0x{len:x}: 0x{:x} bytes left out, memory budget used up",
                len - take
            ));
        }
        guest.add(addr, take);
        mem_left -= take;
    }
    for (addr, len) in tex_ranges.iter() {
        guest.add(addr, len);
    }
    // The mapped view: every read range that touches a range a shader wrote, and buffer textures. Replay reads
    // the whole range from the mapped view as soon as one byte of it was written (`read_gpu_words`, the
    // `CopyBufToBuf` source, a storage buffer bound on the pool's Vulkan buffer), not only the written bytes.
    let mut mapped = RangeSet::new();
    let touches_written = |addr: u64, len: u64| {
        let end = addr.saturating_add(len);
        gpu_written
            .iter()
            .any(|w| addr < w.addr.saturating_add(w.len) && end > w.addr)
    };
    let wanted = plan
        .reads
        .iter()
        .filter(|&(addr, len)| touches_written(addr, len))
        .chain(texel_views.iter().copied());
    for (addr, len) in wanted {
        let take = len.min(mem_left);
        if take < len {
            notes.add(format_args!(
                "mapped memory 0x{addr:x}+0x{len:x}: 0x{:x} bytes left out, memory budget used up",
                len - take
            ));
        }
        mapped.add(addr, take);
        mem_left -= take;
    }

    // 9. Write. No table lock is held while bytes go to the sink.
    let mut w = CapWriter::begin(out, header);
    w.reserve_sections(16 + bufs.len() + shaders.len() + guest.len() + mapped.len());
    w.state(st);
    for (i, (handle, cmds)) in bufs.iter().enumerate() {
        w.cmdbuf(i as u32, *handle, cmds);
    }
    w.table(section::DEFERRED, &deferred);
    w.table(section::GLOBALS, &globals);
    w.table(section::GPU_WRITTEN, &gpu_written);
    w.table(section::POOLS, &pools);
    w.table(section::TEX_SLOTS, &tex_slots);
    w.table(section::SAMP_SLOTS, &samp_slots);
    w.table(section::TEXTURES, &textures);
    w.table(section::PROGRAMS, &programs);
    let mut spirv_left = budgets.spirv;
    let mut code: Vec<u8> = Vec::new();
    for sh in shaders.iter_mut() {
        let len = spirv_len(sh.hash);
        if len == 0 || len as u64 > spirv_left {
            let why = if len == 0 {
                "not in the shader pack"
            } else {
                "SPIR-V budget used up"
            };
            notes.add(format_args!("SPIR-V of shader {:02x?}: {why}", sh.hash));
            continue;
        }
        code.clear();
        code.reserve(len);
        if spirv_copy(sh.hash, &mut code) {
            w.begin_spirv(sh.hash, code.len() as u64);
            w.put(&code);
            w.end_section();
            sh.spirv_len = code.len() as u32;
            spirv_left -= code.len() as u64;
        }
    }
    w.table(section::SHADERS, &shaders);
    let mut mem_ranges = 0u32;
    for (addr, len) in guest.iter() {
        mem_ranges += u32::from(write_mem(&mut w, MEM_VIEW_GUEST, addr, len, &mut notes));
    }
    for (addr, len) in mapped.iter() {
        mem_ranges += u32::from(write_mem(&mut w, MEM_VIEW_MAPPED, addr, len, &mut notes));
    }
    let notes = notes.finish();
    let note_recs: Vec<CapNote> = notes
        .iter()
        .map(|text| CapNote { text: text.clone() })
        .collect();
    w.table(section::NOTES, &note_recs);
    let (bytes, bad_sections) = w.finish();
    let gpu_textures = textures
        .iter()
        .filter(|rec| {
            rec.state & tex_state::VK_CREATED != 0 && rec.state & tex_state::CONTENT_DIRTY == 0
        })
        .map(|rec| rec.key)
        .collect();
    CaptureStats {
        bytes,
        commands: plan.commands,
        mem_ranges,
        textures: textures.len() as u32,
        bad_sections,
        notes,
        gpu_textures,
    }
}

/// The byte length of a shader's SPIR-V in the shader pack, 0 if it is not there.
unsafe fn spirv_len(hash: [u8; 8]) -> usize {
    let vk = OVK_VK.lock();
    vk.spv_pack
        .as_ref()
        .and_then(|p| p.lookup(hash))
        .map_or(0, |v| v.spv_bytes.len())
}

/// Copies a shader's SPIR-V into `code`, which must have the capacity for it: OVK_VK is held, so this must not
/// allocate.
unsafe fn spirv_copy(hash: [u8; 8], code: &mut Vec<u8>) -> bool {
    let vk = OVK_VK.lock();
    match vk.spv_pack.as_ref().and_then(|p| p.lookup(hash)) {
        Some(v) if v.spv_bytes.len() <= code.capacity() - code.len() => {
            code.extend_from_slice(v.spv_bytes);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_request_is_due_one_time_per_interval() {
        // Three captures, one each 60 s, asked for at 1000 ms: the first is due at 61000 ms.
        assert_eq!(repeat_step(3, 61_000, 60_000, 1_000), None);
        assert_eq!(repeat_step(3, 61_000, 60_000, 60_999), None);
        assert_eq!(repeat_step(3, 61_000, 60_000, 61_000), Some((2, 121_000)));
        // The look comes late: the next one is a whole interval after it, not after the planned time.
        assert_eq!(repeat_step(2, 121_000, 60_000, 125_500), Some((1, 185_500)));
        assert_eq!(repeat_step(1, 185_500, 60_000, 200_000), Some((0, 260_000)));
        // None left: nothing is due, at any time.
        assert_eq!(repeat_step(0, 260_000, 60_000, u64::MAX), None);
    }

    use crate::ovk_types::{CachedShader, OuncePool, OunceProgram, RecordedCmdBatch};
    use crate::spvpack::{SpvPack, HEADER_SIZE, MAGIC, SPIRV_MAGIC, VERSION};
    use alloc::boxed::Box;
    use kanso_vk::cap_read::CapBatch;
    use kanso_vk::cmd_ir::make_rec_handle;
    use kanso_vk::spv::ShaderBindingRecord;

    const GPU_BASE: u64 = 0xC_0000_0000;
    const POOL_KEY: u64 = 0xCA91_0001;
    const TEX_GUEST: u64 = 0xCA91_0100;
    const TEX_GPU: u64 = 0xCA91_0101;
    const TEX_MISSING: u64 = 0xCA91_01FF;
    const PROG: u64 = 0xCA91_0200;
    const HASH_VS: [u8; 8] = [0xCA, 0x91, 1, 2, 3, 4, 5, 6];
    const HASH_FS: [u8; 8] = [0xCA, 0x91, 9, 9, 9, 9, 9, 9];
    const TEX_SLOT: usize = 5;
    const SAMP_SLOT: usize = 3;
    const POOL_LEN: usize = 0x2000;
    const TEX_GUEST_OFF: i64 = 0x400;
    const TEX_GPU_OFF: i64 = 0xA00;
    const UNMAPPED: u64 = 0xDEAD_0000_0000;

    /// A shader pack with one entry: `hash` and five words of SPIR-V.
    fn one_entry_pack(hash: [u8; 8]) -> (SpvPack, Vec<u8>) {
        let mut refl = Vec::new();
        refl.extend_from_slice(&[0u8; 12]);
        refl.extend_from_slice(&4u16.to_le_bytes()); // entry name length
        refl.extend_from_slice(&[0u8; 18]);
        refl.extend_from_slice(b"main");
        let mut spv = Vec::new();
        for word in [SPIRV_MAGIC, 0x0001_0500, 7, 8, 9] {
            spv.extend_from_slice(&word.to_le_bytes());
        }
        let index_offset = HEADER_SIZE as u64;
        let refl_offset = index_offset + 32;
        let spv_offset = refl_offset + refl.len() as u64;
        let mut bin = Vec::new();
        bin.extend_from_slice(MAGIC);
        for v in [VERSION, 0, 1, HEADER_SIZE as u32] {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        for v in [
            index_offset,
            refl_offset,
            spv_offset,
            spv_offset + spv.len() as u64,
            0,
        ] {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        bin.extend_from_slice(&hash);
        bin.extend_from_slice(&[0u8; 4]);
        bin.extend_from_slice(&5u32.to_le_bytes()); // words
        bin.extend_from_slice(&0u64.to_le_bytes()); // SPIR-V offset
        bin.extend_from_slice(&0u32.to_le_bytes()); // reflection offset
        bin.extend_from_slice(&(refl.len() as u32).to_le_bytes());
        bin.extend_from_slice(&refl);
        bin.extend_from_slice(&spv);
        (SpvPack::parse(bin).expect("test pack"), spv)
    }

    /// The loader tables of one small scene. `Drop` takes it out of the tables again.
    struct Scene {
        cpu: Vec<u8>,
        mapped: Vec<u8>,
        spv: Vec<u8>,
        old_pack: Option<SpvPack>,
        old_tex_slots: usize,
        old_samp_slots: usize,
    }

    impl Scene {
        unsafe fn new() -> Self {
            let mut cpu: Vec<u8> = (0..POOL_LEN).map(|i| (i * 7 + 3) as u8).collect();
            let mut mapped: Vec<u8> = (0..POOL_LEN).map(|i| (i * 13 + 5) as u8).collect();
            let (pack, spv) = one_entry_pack(HASH_VS);
            let mut pool = Box::new(OuncePool {
                in_use: true,
                key_obj: POOL_KEY,
                cpu: cpu.as_mut_ptr(),
                size: POOL_LEN,
                gpu_base: GPU_BASE,
                mapped: mapped.as_mut_ptr() as *mut c_void,
                ..OuncePool::default()
            });
            let pool_ptr: *mut OuncePool = &mut *pool;
            let tex = |key: u64, offset: i64, on_gpu: bool| {
                Box::new(OunceTexture {
                    in_use: true,
                    finalized: true,
                    key_obj: key,
                    pool: pool_ptr,
                    pool_offset: offset,
                    target: 1,
                    width: 4,
                    height: 4,
                    depth: 1,
                    levels: 1,
                    format: 0x25,
                    bpp: 4,
                    vk_created: on_gpu,
                    ..OunceTexture::default()
                })
            };
            let mut tex_guest = tex(TEX_GUEST, TEX_GUEST_OFF, false);
            let tex_guest_ptr: *mut OunceTexture = &mut *tex_guest;
            let mut shader = Box::new(CachedShader {
                in_use: true,
                hash: HASH_VS,
                stage: 0,
                vk_stage: 1,
                bindings: alloc::vec![ShaderBindingRecord {
                    set: 0,
                    binding: 2,
                    kind: 1,
                    writable: 0,
                    nvn_slot: 4,
                    sampler_slot: -1,
                    size_bytes: 0x30,
                }],
                binding_is_texel_buf: alloc::vec![false],
                binding_texel_storage: alloc::vec![false],
                push_const_size: 16,
                uses_c1: true,
                ..CachedShader::default()
            });
            let mut prog = Box::new(OunceProgram {
                in_use: true,
                key_obj: PROG,
                stage_count: 2,
                ..OunceProgram::default()
            });
            prog.hashes[0] = HASH_VS;
            prog.hashes[1] = HASH_FS;
            prog.stage_types[1] = 1;
            prog.shaders[0] = &mut *shader;
            prog.c1_data[0] = alloc::vec![1, 2, 3];

            let (old_tex_slots, old_samp_slots);
            {
                let mut tbl = NVN_TABLES.lock();
                old_tex_slots = tbl.tex_slots.len();
                old_samp_slots = tbl.samp_slots.len();
                if old_tex_slots <= TEX_SLOT {
                    tbl.tex_slots.resize_with(TEX_SLOT + 1, Default::default);
                }
                if old_samp_slots <= SAMP_SLOT {
                    tbl.samp_slots.resize_with(SAMP_SLOT + 1, Default::default);
                }
                tbl.tex_slots[TEX_SLOT].tex = tex_guest_ptr;
                tbl.samp_slots[SAMP_SLOT].has_sampler = true;
                tbl.samp_slots[SAMP_SLOT].params.wrap_s = 2;
                tbl.samp_slots[SAMP_SLOT].params.lod_max = 9.5;
                tbl.pools.push(pool);
                tbl.textures.push(tex_guest);
                tbl.textures.push(tex(TEX_GPU, TEX_GPU_OFF, true));
                tbl.shaders.push(shader);
                tbl.programs.push(prog);
            }
            let old_pack = {
                let mut vk = OVK_VK.lock();
                vk.gpu_written_ssbos.push((GPU_BASE + 0x1800, 0x40));
                vk.spv_pack.replace(pack)
            };
            Self {
                cpu,
                mapped,
                spv,
                old_pack,
                old_tex_slots,
                old_samp_slots,
            }
        }
    }

    impl Drop for Scene {
        fn drop(&mut self) {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.tex_slots[TEX_SLOT] = Default::default();
                tbl.samp_slots[SAMP_SLOT] = Default::default();
                tbl.tex_slots.truncate(self.old_tex_slots);
                tbl.samp_slots.truncate(self.old_samp_slots);
                tbl.programs.retain(|p| p.key_obj != PROG);
                tbl.shaders.retain(|s| s.hash != HASH_VS);
                tbl.textures
                    .retain(|t| t.key_obj != TEX_GUEST && t.key_obj != TEX_GPU);
                tbl.pools.retain(|p| p.key_obj != POOL_KEY);
            }
            let mut vk = OVK_VK.lock();
            vk.gpu_written_ssbos
                .retain(|&(a, _)| a != GPU_BASE + 0x1800);
            vk.spv_pack = self.old_pack.take();
        }
    }

    fn words_as_bytes(words: &[u64]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// Two command buffers that use the scene, and the state before them. The arrays behind the deferred binds
    /// are `ubo_ranges` and `tex_handles`, which the caller keeps alive.
    fn batch(
        ubo_ranges: &[u64; 4],
        tex_handles: &[u64; 1],
    ) -> (Vec<(u64, Vec<OvkCmd>)>, OvkReplayState) {
        let mut st = OvkReplayState::new();
        st.colors[0] = TEX_GPU;
        st.num_colors = 1;
        st.depth = TEX_MISSING;
        let first = alloc::vec![
            OvkCmd::BindProgram {
                prog: PROG,
                stages: 3,
            },
            OvkCmd::BindVtxBuf {
                idx: 0,
                addr: GPU_BASE + 0x10,
                size: 0x20,
            },
            OvkCmd::BindUboDeferred {
                stage: 0,
                first: 0,
                count: 2,
                ranges_ptr: ubo_ranges.as_ptr() as u64,
            },
            OvkCmd::BindTexDeferred {
                stage: 1,
                first: 0,
                count: 1,
                handles_ptr: tex_handles.as_ptr() as u64,
                tex_base: 0,
                samp_base: 0,
            },
            OvkCmd::BindSsbo {
                stage: 1,
                slot: 0,
                addr: GPU_BASE + 0x1800,
                size: 0x40,
            },
            OvkCmd::BindUbo {
                stage: 1,
                slot: 1,
                addr: UNMAPPED,
                size: 0x10,
            },
            OvkCmd::DrawElements {
                mode: 4,
                index_type: 1,
                count: 6,
                index_addr: GPU_BASE + 0x1300,
                base_vertex: 0,
                base_inst: 0,
                inst_count: 1,
            },
        ];
        let second = alloc::vec![OvkCmd::DrawArrays {
            mode: 4,
            first: 0,
            count: 3,
            base_inst: 0,
            inst_count: 1,
        }];
        (alloc::vec![(0x1111, first), (0x2222, second)], st)
    }

    const HEADER: CapHeader = CapHeader {
        title_id: 0x0100_ABCD_0000_1000,
        frame: 1234,
        batch_seq: 77,
        cmdbuf_count: 2,
    };

    fn has_note(notes: &[String], part: &str) -> bool {
        notes.iter().any(|n| n.contains(part))
    }

    /// The device's writer, with the locks the device holds: the shim lock and no table lock. The lock-rank check
    /// of the test build fails the test if the writer takes a lock in the wrong order.
    unsafe fn capture(
        bufs: &[(u64, Vec<OvkCmd>)],
        st: &OvkReplayState,
        budgets: &Budgets,
    ) -> (Vec<u8>, CaptureStats) {
        let guard = kanso_shims_tls_enter();
        let mut out = Vec::new();
        let stats = write_capture(&mut out, &HEADER, bufs, st, budgets);
        kanso_shims_tls_exit(guard);
        (out, stats)
    }

    #[test]
    fn the_device_writer_makes_a_file_that_reads_back() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let scene = Scene::new();
            // Slot 0: a uniform buffer with a size. Slot 1: size 0, read to the end of the pool.
            let ubo_ranges = [GPU_BASE + 0x40, 0x30, GPU_BASE + 0x1000, 0];
            let tex_handles = [TEX_SLOT as u64 | ((SAMP_SLOT as u64) << 20)];
            let (bufs, st) = batch(&ubo_ranges, &tex_handles);
            let (out, stats) = capture(&bufs, &st, &DEVICE_BUDGETS);
            let cap = CapBatch::read(&out).expect("the capture reads back");

            assert_eq!(cap.header, HEADER);
            assert_eq!(stats.bytes, out.len() as u64);
            assert_eq!(stats.bad_sections, 0);
            assert_eq!(stats.commands, 8);
            assert_eq!(*cap.state, st);
            assert_eq!(cap.cmdbufs.len(), 2);
            for (got, want) in cap.cmdbufs.iter().zip(&bufs) {
                assert_eq!((got.handle, &got.cmds), (want.0, &want.1));
            }

            // The arrays behind the deferred binds, as they were at capture time.
            let d = cap.deferred_for(0, 2).expect("uniform ranges");
            assert_eq!(
                (d.ptr, d.skip, d.entry_size),
                (ubo_ranges.as_ptr() as u64, 0, 16)
            );
            assert_eq!(d.data, words_as_bytes(&ubo_ranges));
            let d = cap.deferred_for(0, 3).expect("texture handles");
            assert_eq!(d.data, words_as_bytes(&tex_handles));
            assert!(cap.deferred_for(0, 1).is_none());

            // Guest memory: vertex buffer, sized uniform buffer, the open bind to the end of the pool (which
            // holds the index buffer), and the texture storage.
            let cpu = |off: usize, len: usize| &scene.cpu[off..off + len];
            assert_eq!(cap.guest_mem(GPU_BASE + 0x10, 0x20), Some(cpu(0x10, 0x20)));
            assert_eq!(cap.guest_mem(GPU_BASE + 0x40, 0x30), Some(cpu(0x40, 0x30)));
            assert_eq!(
                cap.guest_mem(GPU_BASE + 0x1000, POOL_LEN - 0x1000),
                Some(cpu(0x1000, POOL_LEN - 0x1000))
            );
            assert_eq!(cap.guest_mem(GPU_BASE + 0x1300, 12), Some(cpu(0x1300, 12)));
            assert!(
                cap.guest_mem(GPU_BASE + 0x30, 1).is_none(),
                "not referred to"
            );
            assert!(cap.guest_mem(UNMAPPED, 1).is_none());
            // The range a shader wrote is there in the Vulkan-mapped view too.
            assert_eq!(
                cap.mem_at(MEM_VIEW_MAPPED, GPU_BASE + 0x1800, 0x40),
                Some(&scene.mapped[0x1800..0x1840])
            );
            assert_eq!(cap.gpu_written.len(), 1);
            assert_eq!(
                (cap.gpu_written[0].addr, cap.gpu_written[0].len),
                (GPU_BASE + 0x1800, 0x40)
            );
            assert_eq!(stats.mem_ranges, 6);
            assert_eq!(cap.mem.len(), 6);

            // Textures: the one behind the slot (uploaded from guest memory) and the render target of the state.
            assert_eq!(stats.textures, 2);
            let t = cap
                .textures
                .iter()
                .find(|t| t.key == TEX_GUEST)
                .expect("slot texture");
            assert_eq!(
                (t.width, t.height, t.format, t.pool_key),
                (4, 4, 0x25, POOL_KEY)
            );
            assert_eq!(t.storage_addr, GPU_BASE + TEX_GUEST_OFF as u64);
            // The length of the storage is the layout's, with its alignment; the two textures stay apart.
            let len = t.storage_len as usize;
            assert!((64..=0x600).contains(&len), "storage length {len}");
            assert_eq!(t.contents, tex_contents::GUEST);
            assert_eq!(t.state & tex_state::VK_CREATED, 0);
            assert_eq!(cap.guest_mem(t.storage_addr, len), Some(cpu(0x400, len)));
            let t = cap
                .textures
                .iter()
                .find(|t| t.key == TEX_GPU)
                .expect("render target");
            assert_ne!(t.state & tex_state::VK_CREATED, 0);
            assert_eq!(t.contents, tex_contents::GUEST);

            let slot = &cap.tex_slots[0];
            assert_eq!(
                (cap.tex_slots.len(), slot.slot, slot.tex_key),
                (1, TEX_SLOT as u32, TEX_GUEST)
            );
            let samp = &cap.samp_slots[0];
            assert_eq!(
                (cap.samp_slots.len(), samp.slot, samp.has_sampler),
                (1, SAMP_SLOT as u32, true)
            );
            assert_eq!((samp.wrap_s, samp.lod_max), (2, 9.5));

            let pool = cap.pools.iter().find(|p| p.key == POOL_KEY).expect("pool");
            assert_eq!((pool.gpu_base, pool.size), (GPU_BASE, POOL_LEN as u64));
            assert_eq!(pool.bits, pool_bits::MAPPED | pool_bits::HAS_CPU);

            // Program, shader record and SPIR-V.
            assert_eq!(cap.programs.len(), 1);
            let p = &cap.programs[0];
            assert_eq!((p.key, p.stage_count), (PROG, 2));
            assert_eq!((p.hashes[0], p.hashes[1]), (HASH_VS, HASH_FS));
            assert_eq!(p.c1_data[0], [1, 2, 3]);
            assert_eq!(cap.shaders.len(), 1);
            let s = &cap.shaders[0];
            assert_eq!((s.hash, s.push_const_size, s.uses_c1), (HASH_VS, 16, true));
            assert_eq!(s.spirv_len as usize, scene.spv.len());
            assert_eq!(s.bindings.len(), 1);
            assert_eq!(
                (
                    s.bindings[0].binding,
                    s.bindings[0].nvn_slot,
                    s.bindings[0].size_bytes
                ),
                (2, 4, 0x30)
            );
            assert_eq!(cap.spirv_for(HASH_VS), Some(&scene.spv[..]));
            assert!(cap.spirv_for(HASH_FS).is_none());

            assert!(cap.global(global::SWAPCHAIN_WIDTH).is_some());
            assert!(cap.global(global::DEPTH_MODE).is_some());

            // One line per thing that is not in the file; the file has the same lines.
            let file_notes: Vec<String> = cap.notes.iter().map(|n| n.text.clone()).collect();
            assert_eq!(file_notes, stats.notes);
            for part in [
                "texture object 0xca9101ff: not in the texture table",
                "stage 1: no shader for key",
                "guest memory 0xdead00000000+0x10: not mapped",
                "1 textures have their pixels in a Vulkan image",
            ] {
                assert!(has_note(&stats.notes, part), "{part}: {:?}", stats.notes);
            }
            assert_eq!(stats.notes.len(), 4, "{:?}", stats.notes);
        }
    }

    #[test]
    fn small_budgets_leave_contents_out_and_say_so() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let scene = Scene::new();
            let ubo_ranges = [GPU_BASE + 0x40, 0x30, 0, 0];
            let tex_handles = [TEX_SLOT as u64 | ((SAMP_SLOT as u64) << 20)];
            let (bufs, st) = batch(&ubo_ranges, &tex_handles);
            // Room for one texture, for the vertex buffer and half of the next range, and for no SPIR-V.
            let tex_len = {
                let t = ovk_find_texture(TEX_GUEST as usize as *const c_void);
                tex_calc_layout(&(*t).to_desc()).size as u64
            };
            let budgets = Budgets {
                tex: tex_len,
                mem: 0x20 + 0x18,
                spirv: 4,
            };
            let (out, stats) = capture(&bufs, &st, &budgets);
            let cap = CapBatch::read(&out).expect("the capture reads back");
            assert_eq!(stats.bad_sections, 0);

            // The texture that replay uploads from guest memory comes first.
            let contents = |key: u64| {
                cap.textures
                    .iter()
                    .find(|t| t.key == key)
                    .map(|t| t.contents)
            };
            assert_eq!(contents(TEX_GUEST), Some(tex_contents::GUEST));
            assert_eq!(contents(TEX_GPU), Some(tex_contents::OVER_BUDGET));
            assert_eq!(
                cap.guest_mem(GPU_BASE + 0x400, tex_len as usize),
                Some(&scene.cpu[0x400..0x400 + tex_len as usize])
            );
            assert!(cap.guest_mem(GPU_BASE + 0xA00, 1).is_none());

            assert_eq!(
                cap.guest_mem(GPU_BASE + 0x10, 0x20),
                Some(&scene.cpu[0x10..0x30])
            );
            assert_eq!(
                cap.guest_mem(GPU_BASE + 0x40, 0x18),
                Some(&scene.cpu[0x40..0x58])
            );
            assert!(cap.guest_mem(GPU_BASE + 0x40, 0x19).is_none());
            assert!(cap.guest_mem(GPU_BASE + 0x1300, 1).is_none());
            assert!(cap.mem_at(MEM_VIEW_MAPPED, GPU_BASE + 0x1800, 1).is_none());

            assert_eq!(cap.shaders[0].spirv_len, 0);
            assert!(cap.spirv.is_empty());

            for part in [
                "texture 0xca910101 4x4x1 format 0x25: contents",
                "guest memory 0xc00000040+0x30: 0x18 bytes left out, memory budget used up",
                "guest memory 0xc00001300+0xc: 0xc bytes left out, memory budget used up",
                "mapped memory 0xc00001800+0x40: 0x40 bytes left out, memory budget used up",
                "texture budget used up",
                "SPIR-V budget used up",
            ] {
                assert!(has_note(&stats.notes, part), "{part}: {:?}", stats.notes);
            }
        }
    }

    #[test]
    fn many_missing_things_are_counted_and_not_all_listed() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let cmds: Vec<OvkCmd> = (0..MAX_NOTES as u64 + 10)
            .map(|i| OvkCmd::BindProgram {
                prog: 0xCA92_0000 + i,
                stages: 1,
            })
            .collect();
        let st = OvkReplayState::new();
        let (out, stats) = unsafe { capture(&[(1, cmds)], &st, &DEVICE_BUDGETS) };
        assert_eq!(stats.notes.len(), MAX_NOTES + 1);
        assert_eq!(stats.notes[MAX_NOTES], "10 more things, not listed");
        let cap = CapBatch::read(&out).expect("the capture reads back");
        assert_eq!(cap.notes.len(), MAX_NOTES + 1);
        assert!(cap.mem.is_empty() && cap.textures.is_empty() && cap.programs.is_empty());
    }

    #[test]
    fn armed_bit_and_poll_block_share_one_word() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let st = OvkReplayState::new();
        let slot = 0x00F0_CA91u32;
        let handle = make_rec_handle(slot);
        unsafe {
            let guard = kanso_shims_tls_enter();
            CTL.store(0, Ordering::Relaxed);
            let ctl = before_replay_locked(&[], &st);
            assert_eq!(ctl, 0);
            after_replay_locked(ctl, POLL_EVERY_FRAMES - 1);
            assert_eq!(
                CTL.load(Ordering::Relaxed),
                0,
                "same block: no look at the card"
            );
            // A new block: the flag file is looked for (the host has none) and the block is remembered.
            after_replay_locked(ctl, POLL_EVERY_FRAMES);
            assert_eq!(CTL.load(Ordering::Relaxed), 1);
            assert!(!is_armed());

            arm();
            assert!(is_armed());
            // A batch with no draw does not use the request up; a poll keeps the request.
            NVN_TABLES.lock().recorded_batches.insert(
                slot,
                RecordedCmdBatch {
                    owner_cb: 0,
                    cmds: alloc::vec![OvkCmd::SetRenderEnable { enable: true }],
                },
            );
            let ctl = before_replay_locked(&[handle], &st);
            assert_eq!(ctl, ARMED | 1);
            assert!(is_armed());
            after_replay_locked(ctl, 2 * POLL_EVERY_FRAMES + 5);
            assert_eq!(CTL.load(Ordering::Relaxed), ARMED | 2);

            // A batch with a draw uses the request up, also when the file cannot be made (the host has no card).
            if let Some(b) = NVN_TABLES.lock().recorded_batches.get_mut(&slot) {
                b.cmds[0] = OvkCmd::DrawArrays {
                    mode: 4,
                    first: 0,
                    count: 3,
                    base_inst: 0,
                    inst_count: 1,
                };
            }
            before_replay_locked(&[handle], &st);
            assert!(!is_armed());
            assert_eq!(CTL.load(Ordering::Relaxed), 2);

            NVN_TABLES.lock().recorded_batches.remove(&slot);
            CTL.store(0, Ordering::Relaxed);
            kanso_shims_tls_exit(guard);
        }
    }

    #[test]
    fn file_sink_stops_after_a_failed_write() {
        // The host's `write` fails every time.
        let mut sink = FileSink::new(3);
        sink.put_bytes(&[7u8; 100]);
        assert!(!sink.failed, "nothing written yet");
        sink.put_bytes(&alloc::vec![7u8; FILE_CHUNK]);
        assert!(sink.failed);
        assert_eq!(
            sink.chunk.len(),
            100,
            "the chunk does not grow past its size"
        );
        sink.put_bytes(&alloc::vec![7u8; 3 * FILE_CHUNK]);
        assert!(sink.chunk.len() <= FILE_CHUNK);
        assert_eq!(sink.chunk.capacity(), FILE_CHUNK);
    }
}
