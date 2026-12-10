pub mod classifier;
pub mod covers;
pub mod graphics;
pub mod installer;
pub mod nro;
pub mod nup;
pub mod nxb_release;
pub mod recomp;
pub mod registry;
pub mod report;
pub mod storage;
mod storage_wpd;
pub mod testrun;
pub mod updater;

pub use classifier::{TransferItem, TransferKind, classify_path};
pub use covers::{
    CoverQuery, CoverSyncOptions, CoverSyncReport, NroDeployReport, deploy_kanso_nro, run_cover_cli_pipeline,
    sync_all_library_covers, sync_all_library_covers_with_options, sync_cover_for_item,
};
pub use graphics::{
    GraphicsApi, InputGraphics, api_for_tid_hex, api_guidance, api_label, input_graphics, needs_shader_pack,
};
pub use installer::{
    InstallOptions, InstallReport, PreflightStatus, ProgressEvent, inspect_preflight, install_packages, transfer_items,
};
pub use nup::{NupMeta, read_local_nup_meta, read_sd_nup_meta};
pub use nxb_release::{
    InstalledNxb, NxbRelease, NxbReleaseStatus, check_latest_nxb_release, default_release_root, install_nxb_release,
    installed_release, platform_suffix, release_to_offer,
};
pub use recomp::{
    FpsPreset, NxbCandidates, NxbChoice, NxbSource, ResolutionPreset, Switch2BuildOptions, Switch2BuildReport,
    build_nxb_args, choose_nxb, collect_game_packages, default_output_dir, deploy_switch2_pack, detect_nxb,
    detect_nxb_binary, detect_prod_keys, nxb_version, parse_pack_meta_json, run_switch2_build,
};
pub use registry::{
    ArchiveKind, InstalledManifest, InstalledRecord, KaiHenEntrypoint, PackageCategory, PackageRegistry, PackageSpec,
    UpdateItem, diff_updates, fetch_newest_release, load_bundled_registry, normalize_version,
    refresh_registry_from_github,
};
pub use report::{
    IssueReportBundle, collect_and_export_issue_report, collect_and_export_issue_report_to_dir,
    extract_latest_title_id, open_issue, open_issue_and_reveal_bundle, percent_encode, reveal_bundle,
    sanitize_log_text,
};
pub use storage::{
    DirEntryInfo, SdCardBackend, StorageBackend, UsbMtpBackend, detect_sd_mounts, is_usb_mtp_available,
    normalize_sd_path,
};
pub use updater::{
    COMPANION_VERSION, CompanionUpdateInfo, check_companion_update, download_and_install_companion_update,
};
