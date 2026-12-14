//! Pure-Rust `#![no_std]` Switch `.nsp` / `.nsz` and BKTR update unpacker.
//!
//! Abstracted over [`UnpackFs`] and [`ZstdCodec`] so domain logic has zero
//! dependency on `std::fs` or C `libzstd`.

#![no_std]

extern crate alloc;

pub mod bktr;
pub mod compress;
pub mod crypto;
pub mod error;
mod extract;
pub mod keystore;
pub mod nca;
pub mod ncz;
mod ncz_solid;
pub mod nup;
mod nup_io;
mod nup_unpack;
pub mod pfs0;
pub mod romfs_build;
pub mod sha256;
pub mod traits;
pub mod unpack;

pub use crypto::{aes128_ctr_apply, aes128_ctr_apply_scalar, xts_decrypt_nintendo, zeroize_bytes, Aes128Ctx};
pub use error::{CancelToken, ProgressSink, UnpackError, UnpackProgress, UnpackState};
pub use keystore::{make_sd_path, KeyStore};
pub use nup_unpack::run_nup_unpack;
pub use traits::{DirEntry, OpenMode, UnpackFile, UnpackFs, ZstdCodec, ZstdDStream};
pub use unpack::run_unpack;
