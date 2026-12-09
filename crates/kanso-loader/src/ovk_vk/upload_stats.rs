//! Measurement: what fills the upload buffer, and why a texture is uploaded again.
//!
//! Runs 2026-12-09-ssbu25, -27 and -28 (Super Smash Bros. Ultimate) went from about 9 MiB of uploads per frame to
//! 160..180 MiB per frame once a fight was loaded (about 1200 textures), at 19 fps, and the console crashed soon
//! after each time. The total did not say whether buffer slices or textures made it, nor which texture and why.
//!
//! The upload code names its source in [`Source`] while it fills the buffer ([`with_source`]); a texture names
//! the reason it is dirty ([`Reason`], `OunceTexture::dirty_by`). Each perf line of the present thread is followed
//! by one `[upload]` line with the MiB of each source since the line before and the textures that took the most.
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
}

const REASONS: [&str; 6] = ["new", "pool-flush", "map-virtual", "watch", "flush-texels", "cpu-linear"];

/// What the upload buffer is filled for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Source {
    Other = 0,
    /// A slice of pool memory that a draw reads as a buffer.
    Slice = 1,
    /// A texture; the reason is added to this value.
    Texture = 2,
}

const BUCKETS: usize = 2 + REASONS.len();
const SLOTS: usize = 8;

/// The counters of one window.
pub struct UploadStats {
    current: AtomicU8,
    current_tex: AtomicU64,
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
            bytes: [const { AtomicU64::new(0) }; BUCKETS],
            tex_key: [const { AtomicU64::new(0) }; SLOTS],
            tex_bytes: [const { AtomicU64::new(0) }; SLOTS],
            tex_count: [const { AtomicU32::new(0) }; SLOTS],
            tex_reason: [const { AtomicU8::new(0) }; SLOTS],
        }
    }

    /// Sets the source of the uploads that follow; `tex` is the texture's key for [`Source::Texture`].
    pub fn set(&self, source: Source, reason: u8, tex: u64) {
        let bucket = match source {
            Source::Texture => Source::Texture as u8 + reason.min(REASONS.len() as u8 - 1),
            s => s as u8,
        };
        self.current.store(bucket, Ordering::Relaxed);
        self.current_tex.store(if source == Source::Texture { tex } else { 0 }, Ordering::Relaxed);
        if source == Source::Texture {
            self.count_texture(tex, reason);
        }
    }

    /// Bytes copied into the upload buffer for the current source.
    pub fn add(&self, bytes: u64) {
        let bucket = usize::from(self.current.load(Ordering::Relaxed)).min(BUCKETS - 1);
        self.bytes[bucket].fetch_add(bytes, Ordering::Relaxed);
        let key = self.current_tex.load(Ordering::Relaxed);
        if key != 0 {
            if let Some(i) = self.tex_key.iter().position(|k| k.load(Ordering::Relaxed) == key) {
                self.tex_bytes[i].fetch_add(bytes, Ordering::Relaxed);
            }
        }
    }

    fn count_texture(&self, key: u64, reason: u8) {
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
        self.tex_reason[i].store(reason, Ordering::Relaxed);
    }

    /// Back to [`Source::Other`].
    pub fn clear_source(&self) {
        self.current.store(Source::Other as u8, Ordering::Relaxed);
        self.current_tex.store(0, Ordering::Relaxed);
    }

    /// Writes the `[upload]` line of this window and starts the next one.
    pub fn report_and_reset(&self, sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
        let mib = |i: usize| self.bytes[i].swap(0, Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
        let other = mib(Source::Other as usize);
        let slice = mib(Source::Slice as usize);
        let mut tex = [0f64; REASONS.len()];
        for (r, v) in tex.iter_mut().enumerate() {
            *v = mib(Source::Texture as usize + r);
        }
        let mut order: [usize; SLOTS] = core::array::from_fn(|i| i);
        order.sort_by_key(|&i| core::cmp::Reverse(self.tex_bytes[i].load(Ordering::Relaxed)));
        let mut top = crate::prof::StackBuf::<512>::new();
        for &i in order.iter().take(4) {
            let bytes = self.tex_bytes[i].load(Ordering::Relaxed);
            if bytes == 0 {
                continue;
            }
            let reason = REASONS.get(usize::from(self.tex_reason[i].load(Ordering::Relaxed))).copied().unwrap_or("?");
            let _ = core::fmt::Write::write_fmt(
                &mut top,
                format_args!(
                    " key=0x{:x}:{:.1}MiB/{}x/{}",
                    self.tex_key[i].load(Ordering::Relaxed),
                    bytes as f64 / (1024.0 * 1024.0),
                    self.tex_count[i].load(Ordering::Relaxed),
                    reason
                ),
            );
        }
        for i in 0..SLOTS {
            self.tex_key[i].store(0, Ordering::Relaxed);
            self.tex_bytes[i].store(0, Ordering::Relaxed);
            self.tex_count[i].store(0, Ordering::Relaxed);
        }
        sink(format_args!(
            "[upload] MiB since the last line: slice={slice:.1} other={other:.1} tex new={:.1} pool-flush={:.1} map-virtual={:.1} watch={:.1} flush-texels={:.1} cpu-linear={:.1} | most:{}",
            tex[0],
            tex[1],
            tex[2],
            tex[3],
            tex[4],
            tex[5],
            core::str::from_utf8(top.as_bytes()).unwrap_or("?")
        ));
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
    fn uploads_are_counted_by_source_and_reason_and_the_biggest_texture_is_named() {
        let s = UploadStats::new();
        s.set(Source::Slice, 0, 0);
        s.add(2 << 20);
        s.set(Source::Texture, Reason::PoolFlush as u8, 0xabc);
        s.add(8 << 20);
        s.set(Source::Texture, Reason::PoolFlush as u8, 0xabc);
        s.add(8 << 20);
        s.set(Source::Texture, Reason::New as u8, 0xdef);
        s.add(1 << 20);
        s.clear_source();
        s.add(1 << 20);
        let mut lines: Vec<String> = Vec::new();
        s.report_and_reset(&mut |a| lines.push(a.to_string()));
        let l = &lines[0];
        assert!(l.contains("slice=2.0 other=1.0 tex new=1.0 pool-flush=16.0 map-virtual=0.0"), "{l}");
        assert!(l.contains("| most: key=0xabc:16.0MiB/2x/pool-flush key=0xdef:1.0MiB/1x/new"), "{l}");
        let mut again: Vec<String> = Vec::new();
        s.report_and_reset(&mut |a| again.push(a.to_string()));
        assert!(again[0].contains("slice=0.0") && again[0].ends_with("most:"), "{}", again[0]);
    }
}
