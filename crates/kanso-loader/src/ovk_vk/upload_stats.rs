//! Measurement: what fills the upload buffer, and why a texture is uploaded again.
//!
//! Runs 2026-12-09-ssbu25, -27 and -28 (Super Smash Bros. Ultimate) went from about 9 MiB of uploads per frame to
//! 160..180 MiB per frame once a fight was loaded (about 1200 textures), at 19 fps, and the console crashed soon
//! after each time. The total did not say whether buffer slices or textures made it, nor which texture and why.
//!
//! The upload code names its source in [`Source`] while it fills the buffer ([`with_source`]); a texture names
//! the reason it is dirty ([`Reason`], `OunceTexture::dirty_by`). Each perf line of the present thread is followed
//! by one `[upload]` line with the MiB of each source since the line before and the textures and slices that took
//! the most.
//!
//! Run 2026-12-10-ssbu29 showed that buffer slices and the uploads without a texture made almost all of it (about
//! 1400 and 740 MiB in 267 frames), and that the 750 MiB per 270 ms before the crash came after the last perf line.
//! So the slices are named by what the draw reads them as and the other uploads by their site, the line also counts
//! the flushes of a full upload buffer, and the heartbeat writes the line early once a window has 256 MiB
//! ([`STATS`]`.due()`).
//!
//! Run 2026-12-10-ssbu30 named uniform buffers and program constants (about 470 and 240 MiB per 265 ms before the
//! crash), each bind 64 KiB: the shader's declared size, while the bound ranges are 0x100 to 0x300 bytes apart. The
//! counts are the space taken in the upload buffer, which is more than what is copied, so the line also gives the
//! bytes copied, and the caller adds the memory in use.
//!
//! Always on: a few relaxed atomics per upload.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

/// Why a texture is dirty (`OunceTexture::dirty_by`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    /// Created, or dirty for a reason that sets no other value.
    New = 0,
    /// `nvnMemoryPoolFlushMappedRange` covered it.
    PoolFlush = 1,
    /// `nvnMemoryPoolMapVirtual` changed its virtual pool.
    MapVirtual = 2,
    /// The virtual-pool watch saw its pages change.
    Watch = 3,
    /// `nvnTextureFlushTexels`.
    FlushTexels = 4,
    /// The CPU changed a linear texture (`cpu_linear`).
    CpuLinear = 5,
    /// Initial data supplied directly by the texture builder, outside batch replay.
    Packaged = 6,
    /// A direct write of a texture region.
    Immediate = 7,
}

const REASONS: [&str; 8] =
    ["new", "pool-flush", "map-virtual", "watch", "flush-texels", "cpu-linear", "packaged", "immediate"];

/// What the upload buffer is filled for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Source {
    Other = 0,
    /// A slice of pool memory that a draw reads as a vertex buffer.
    Vertex = 1,
    /// A slice of pool memory that a draw reads as an index buffer.
    Index = 2,
    /// A slice of pool memory bound as a storage buffer.
    Ssbo = 3,
    /// A slice of pool memory bound as a uniform buffer.
    Ubo = 4,
    /// The constant buffer of a program (`c1`).
    Const = 5,
    /// Quad indices expanded to triangles.
    QuadIndex = 6,
    /// 8-bit indices widened to 16 bits.
    ByteIndex = 7,
    /// A buffer or texture copy of the replay.
    Replay = 8,
    /// A texture; the reason is added to this value.
    Texture = 9,
}

const SITES: [&str; 9] = ["other", "vertex", "index", "ssbo", "ubo", "const", "quad-index", "byte-index", "replay"];

/// Bytes in one window that make the heartbeat write the line early.
pub const EARLY_BYTES: u64 = 256 << 20;

const BUCKETS: usize = Source::Texture as usize + REASONS.len();
const SLOTS: usize = 12;

/// The counters of one window.
pub struct UploadStats {
    current: AtomicU8,
    current_tex: AtomicU64,
    window: AtomicU64,
    ring_flushes: AtomicU32,
    copied: AtomicU64,
    since_ms: AtomicU64,
    bytes: [AtomicU64; BUCKETS],
    tex_key: [AtomicU64; SLOTS],
    tex_bytes: [AtomicU64; SLOTS],
    tex_count: [AtomicU32; SLOTS],
    tex_reason: [AtomicU8; SLOTS],
}

impl Default for UploadStats {
    fn default() -> Self {
        Self::new()
    }
}

impl UploadStats {
    pub const fn new() -> Self {
        Self {
            current: AtomicU8::new(0),
            current_tex: AtomicU64::new(0),
            window: AtomicU64::new(0),
            ring_flushes: AtomicU32::new(0),
            copied: AtomicU64::new(0),
            since_ms: AtomicU64::new(0),
            bytes: [const { AtomicU64::new(0) }; BUCKETS],
            tex_key: [const { AtomicU64::new(0) }; SLOTS],
            tex_bytes: [const { AtomicU64::new(0) }; SLOTS],
            tex_count: [const { AtomicU32::new(0) }; SLOTS],
            tex_reason: [const { AtomicU8::new(0) }; SLOTS],
        }
    }

    /// Anchor the first report to renderer startup, not the console's boot time.
    pub fn start_window(&self, now_ms: u64) {
        let _ = self.since_ms.compare_exchange(0, now_ms, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// Sets the source of the uploads that follow. `key` names the item in the list of the biggest: the texture's key
    /// for [`Source::Texture`], the pool address for a slice, 0 for none.
    pub fn set(&self, source: Source, reason: u8, key: u64) {
        let bucket = match source {
            Source::Texture => Source::Texture as u8 + reason.min(REASONS.len() as u8 - 1),
            s => s as u8,
        };
        self.current.store(bucket, Ordering::Relaxed);
        self.current_tex.store(key, Ordering::Relaxed);
        if key != 0 {
            self.count_item(key, bucket);
        }
    }

    /// Bytes written into the upload buffer (data and zero fill), as against the space taken ([`Self::add`]).
    pub fn copied(&self, bytes: u64) {
        self.copied.fetch_add(bytes, Ordering::Relaxed);
    }

    /// A full upload buffer was flushed to make room.
    pub fn ring_flush(&self) {
        self.ring_flushes.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether the window has [`EARLY_BYTES`], so that the heartbeat writes the line before the next perf line.
    pub fn due(&self) -> bool {
        self.window.load(Ordering::Relaxed) >= EARLY_BYTES
    }

    /// Bytes copied into the upload buffer for the current source.
    pub fn add(&self, bytes: u64) {
        let bucket = usize::from(self.current.load(Ordering::Relaxed)).min(BUCKETS - 1);
        self.bytes[bucket].fetch_add(bytes, Ordering::Relaxed);
        self.window.fetch_add(bytes, Ordering::Relaxed);
        let key = self.current_tex.load(Ordering::Relaxed);
        if key != 0 {
            if let Some(i) = self.tex_key.iter().position(|k| k.load(Ordering::Relaxed) == key) {
                self.tex_bytes[i].fetch_add(bytes, Ordering::Relaxed);
            }
        }
    }

    fn count_item(&self, key: u64, bucket: u8) {
        let i = match self.tex_key.iter().position(|k| k.load(Ordering::Relaxed) == key) {
            Some(i) => i,
            None => {
                // The slot of the texture with the fewest bytes goes to the new one.
                let i = (0..SLOTS).min_by_key(|&i| self.tex_bytes[i].load(Ordering::Relaxed)).unwrap_or(0);
                self.tex_key[i].store(key, Ordering::Relaxed);
                self.tex_bytes[i].store(0, Ordering::Relaxed);
                self.tex_count[i].store(0, Ordering::Relaxed);
                i
            }
        };
        self.tex_count[i].fetch_add(1, Ordering::Relaxed);
        self.tex_reason[i].store(bucket, Ordering::Relaxed);
    }

    /// Accounts for `count` uploads from the same `source` and `key` without toggling `current` per item.
    pub fn record_batch(&self, source: Source, key: u64, alloc_bytes: u64, copied_bytes: u64, count: u32) {
        if alloc_bytes == 0 && copied_bytes == 0 && count == 0 {
            return;
        }
        let bucket = (source as u8).min((BUCKETS - 1) as u8);
        self.bytes[usize::from(bucket)].fetch_add(alloc_bytes, Ordering::Relaxed);
        self.window.fetch_add(alloc_bytes, Ordering::Relaxed);
        if copied_bytes > 0 {
            self.copied.fetch_add(copied_bytes, Ordering::Relaxed);
        }
        if key != 0 && count > 0 {
            let i = match self.tex_key.iter().position(|k| k.load(Ordering::Relaxed) == key) {
                Some(i) => i,
                None => {
                    let i = (0..SLOTS).min_by_key(|&i| self.tex_bytes[i].load(Ordering::Relaxed)).unwrap_or(0);
                    self.tex_key[i].store(key, Ordering::Relaxed);
                    self.tex_bytes[i].store(0, Ordering::Relaxed);
                    self.tex_count[i].store(0, Ordering::Relaxed);
                    i
                }
            };
            self.tex_bytes[i].fetch_add(alloc_bytes, Ordering::Relaxed);
            self.tex_count[i].fetch_add(count, Ordering::Relaxed);
            self.tex_reason[i].store(bucket, Ordering::Relaxed);
        }
    }

    /// Back to [`Source::Other`].
    pub fn clear_source(&self) {
        self.current.store(Source::Other as u8, Ordering::Relaxed);
        self.current_tex.store(0, Ordering::Relaxed);
    }

    /// Writes the `[upload]` line of this window and starts the next one. `now_ms` is the time of the line, for the
    /// length of the window.
    pub fn report_and_reset(&self, now_ms: u64, sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
        let mib = |i: usize| self.bytes[i].swap(0, Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
        self.window.store(0, Ordering::Relaxed);
        let ms = now_ms.saturating_sub(self.since_ms.swap(now_ms, Ordering::Relaxed));
        let flushes = self.ring_flushes.swap(0, Ordering::Relaxed);
        let copied = self.copied.swap(0, Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
        let mut line = crate::prof::StackBuf::<1024>::new();
        let mut put = |a: core::fmt::Arguments<'_>| {
            let _ = core::fmt::Write::write_fmt(&mut line, a);
        };
        put(format_args!("[upload] MiB taken in {ms} ms:"));
        for (i, name) in SITES.iter().enumerate() {
            put(format_args!(" {name}={:.1}", mib(i)));
        }
        put(format_args!(" | tex"));
        for (r, name) in REASONS.iter().enumerate() {
            put(format_args!(" {name}={:.1}", mib(Source::Texture as usize + r)));
        }
        put(format_args!(" | copied={copied:.1} full-buffer flushes={flushes} | most:"));
        let mut order: [usize; SLOTS] = core::array::from_fn(|i| i);
        order.sort_by_key(|&i| core::cmp::Reverse(self.tex_bytes[i].load(Ordering::Relaxed)));
        for &i in order.iter().take(6) {
            let bytes = self.tex_bytes[i].load(Ordering::Relaxed);
            if bytes == 0 {
                continue;
            }
            put(format_args!(
                " 0x{:x}:{:.1}MiB/{}x/{}",
                self.tex_key[i].load(Ordering::Relaxed),
                bytes as f64 / (1024.0 * 1024.0),
                self.tex_count[i].load(Ordering::Relaxed),
                bucket_name(self.tex_reason[i].load(Ordering::Relaxed))
            ));
        }
        for i in 0..SLOTS {
            self.tex_key[i].store(0, Ordering::Relaxed);
            self.tex_bytes[i].store(0, Ordering::Relaxed);
            self.tex_count[i].store(0, Ordering::Relaxed);
        }
        sink(format_args!("{}", core::str::from_utf8(line.as_bytes()).unwrap_or("[upload] ?")));
    }
}

fn bucket_name(bucket: u8) -> &'static str {
    let b = usize::from(bucket);
    match SITES.get(b) {
        Some(name) => name,
        None => REASONS.get(b - SITES.len()).copied().unwrap_or("?"),
    }
}

pub static STATS: UploadStats = UploadStats::new();

/// Runs `f` with `source` as the source of its uploads.
#[inline]
pub fn with_source<R>(source: Source, reason: u8, tex: u64, f: impl FnOnce() -> R) -> R {
    STATS.set(source, reason, tex);
    let r = f();
    STATS.clear_source();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    #[test]
    fn uploads_are_counted_by_source_and_reason_and_the_biggest_items_are_named() {
        let s = UploadStats::new();
        s.report_and_reset(1000, &mut |_| {});
        s.set(Source::Vertex, 0, 0x2c00_0000);
        s.add(2 << 20);
        s.set(Source::Texture, Reason::PoolFlush as u8, 0xabc);
        s.add(8 << 20);
        s.set(Source::Texture, Reason::PoolFlush as u8, 0xabc);
        s.add(8 << 20);
        s.set(Source::Const, 0, 0);
        s.add(1 << 20);
        s.clear_source();
        s.add(1 << 20);
        s.ring_flush();
        s.copied(3 << 20);
        let mut lines: Vec<String> = Vec::new();
        s.report_and_reset(1270, &mut |a| lines.push(a.to_string()));
        let l = &lines[0];
        assert!(l.starts_with("[upload] MiB taken in 270 ms: other=1.0 vertex=2.0 index=0.0"), "{l}");
        assert!(l.contains(" const=1.0 "), "{l}");
        assert!(l.contains("| tex new=0.0 pool-flush=16.0 map-virtual=0.0"), "{l}");
        assert!(
            l.contains(
                "| copied=3.0 full-buffer flushes=1 | most: 0xabc:16.0MiB/2x/pool-flush 0x2c000000:2.0MiB/1x/vertex"
            ),
            "{l}"
        );
        let mut again: Vec<String> = Vec::new();
        s.report_and_reset(1300, &mut |a| again.push(a.to_string()));
        assert!(again[0].contains("vertex=0.0") && again[0].ends_with("most:"), "{}", again[0]);
    }

    #[test]
    fn direct_texture_writes_are_separate_from_other_uploads_and_system_uptime() {
        let stats = UploadStats::new();
        stats.start_window(149_440_000);
        stats.set(Source::Texture, Reason::Packaged as u8, 42);
        stats.add(128 << 20);
        stats.set(Source::Texture, Reason::Immediate as u8, 43);
        stats.add(8 << 20);
        stats.clear_source();
        stats.start_window(149_442_000);
        stats.report_and_reset(149_443_111, &mut |line| {
            let text = line.to_string();
            assert!(text.starts_with("[upload] MiB taken in 3111 ms: other=0.0"));
            assert!(text.contains("packaged=128.0 immediate=8.0"));
        });
    }

    #[test]
    fn a_window_is_due_early_at_256_mib() {
        let s = UploadStats::new();
        s.set(Source::Ssbo, 0, 0x1000);
        s.add(EARLY_BYTES - 1);
        assert!(!s.due());
        s.add(1);
        assert!(s.due());
        s.report_and_reset(0, &mut |_| {});
        assert!(!s.due());
    }
}
