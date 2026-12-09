//! `cargo run -p kanso-cap -- <folder> [options]`: reads a batch capture of the loader on the developer's
//! machine (see [`cap`]). A tool of its own, so that `xtask` (the repository checks) depends on no crate of
//! the workspace and runs even when `kanso-vk` does not build.

mod cap;
mod cap_layers;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cap::run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kanso-cap failed: {e}");
            ExitCode::FAILURE
        }
    }
}
