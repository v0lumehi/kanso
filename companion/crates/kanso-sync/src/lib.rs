pub mod classifier;
pub mod covers;
pub mod installer;
pub mod nro;
pub mod registry;
pub mod storage;

pub use classifier::{classify_path, TransferItem, TransferKind};
pub use covers::sync_cover_for_item;
pub use installer::{
    inspect_preflight, install_packages, transfer_items, InstallOptions, InstallReport,
    PreflightStatus, ProgressEvent,
};
pub use registry::{
    diff_updates, load_bundled_registry, normalize_version, refresh_registry_from_github,
    ArchiveKind, InstalledManifest, InstalledRecord, KaiHenEntrypoint, PackageCategory,
    PackageRegistry, PackageSpec, UpdateItem,
};
pub use storage::{
    detect_sd_mounts, is_usb_mtp_available, normalize_sd_path, DirEntryInfo, SdCardBackend,
    StorageBackend, UsbMtpBackend,
};
