//! The text of a flag file that goes into an environment variable of the graphics driver.
//!
//! The driver (Mesa, NVK) reads debug options from the environment when the Vulkan instance is created, for
//! example `NVK_DEBUG=no_cbuf,push_sync`. The loader has a flag file for such a variable: the first line of
//! the file is the value. These options are for a measurement only: they change how the driver sends work
//! to the GPU, to show which path of the driver a fault is in.

/// The longest value that the loader passes on.
pub const MAX_VALUE_LEN: usize = 95;

/// The value for the environment variable from the bytes of the flag file: the first line, without spaces
/// at its start and end.
///
/// `None` for a file without a value, for a value that is too long and for a value with a character that
/// is not a small letter, a digit, `_` or `,` (the names of the driver's options have no other characters).
pub fn driver_env_value(file: &[u8]) -> Option<&str> {
    let line = file.split(|&b| b == b'\n' || b == b'\r' || b == 0).next()?;
    let value = core::str::from_utf8(line).ok()?.trim();
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == ',';
    if value.is_empty() || value.len() > MAX_VALUE_LEN || !value.chars().all(ok) {
        return None;
    }
    Some(value)
}
