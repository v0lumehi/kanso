//! The surface a game of the pass-through Vulkan path is told about.

use crate::pass::{Extent2D, SurfaceCaps};

/// The window a Switch 1 game draws to: 1280x720 in handheld mode and 1920x1080 docked. The console's own
/// screen and its window have 1920x1080 in both modes. A game that is told the real size makes a swapchain
/// of that size and still draws its handheld picture of 1280x720 into the top left corner of it (measured
/// on Super Mario Galaxy). The game is thus told the size that goes with its operation mode; the loader
/// scales the game's picture to the real swapchain.
pub fn report_switch1_surface_extent(caps: &mut SurfaceCaps, docked: bool) {
    let extent = if docked {
        Extent2D { width: 1920, height: 1080 }
    } else {
        Extent2D { width: 1280, height: 720 }
    };
    caps.current_extent = extent;
    caps.min_image_extent = extent;
    caps.max_image_extent = extent;
}
