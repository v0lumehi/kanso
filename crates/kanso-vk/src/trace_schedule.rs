//! When the Vulkan trace ([`crate::trace`]) records a frame, and how much of it.

/// The frames that are recorded when the arm file gives no schedule.
pub const TRIGGER_FRAMES: [u32; 3] = [900, 2100, 3600];

/// The draws of a frame that are written with their buffers and descriptor sets; the draws after them get
/// one line. A character of a 3D scene is often not in the first 256 draws.
pub const DETAIL_DRAWS: u32 = 1024;

/// The schedule in the text of the arm file: `every=<frames> count=<n>` gives a trace of one frame each
/// `every` frames, `n` times (`count` is 1 when absent). An empty file gives `(0, 0)`: the frames in
/// [`TRIGGER_FRAMES`]. For a fault in a scene that the user must walk to.
pub fn parse_trace_arm(text: &str) -> (u32, u32) {
    let (mut every, mut count) = (0u32, 0u32);
    for word in text.split_whitespace() {
        if let Some(v) = word.strip_prefix("every=") {
            every = v.parse().unwrap_or(0);
        } else if let Some(v) = word.strip_prefix("count=") {
            count = v.parse().unwrap_or(0);
        }
    }
    if every == 0 {
        (0, 0)
    } else {
        (every, count.max(1))
    }
}

/// Whether the frame after present number `frame_num` is recorded, for the schedule `(every, count)`.
pub fn is_trigger_frame(every: u32, count: u32, frame_num: u32) -> bool {
    if every == 0 {
        TRIGGER_FRAMES.contains(&frame_num)
    } else {
        frame_num > 0 && frame_num.is_multiple_of(every) && frame_num / every <= count
    }
}

/// The number of the picture that present number `frame_num` gives in a series with the schedule
/// `(every, count)`: 1 for the first picture. `None` when the present gives no picture or when there is no
/// series (`every` is 0).
pub fn series_index(every: u32, count: u32, frame_num: u32) -> Option<u32> {
    (every > 0 && is_trigger_frame(every, count, frame_num)).then(|| frame_num / every)
}
