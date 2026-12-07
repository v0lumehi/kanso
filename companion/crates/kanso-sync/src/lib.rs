pub mod classifier;
pub mod covers;
pub mod graphics;
pub mod installer;
pub mod nro;
pub mod nup;
pub mod recomp;
pub mod registry;
pub mod report;
pub mod storage;
pub mod testrun;
pub mod updater;

pub use classifier::{classify_path, TransferItem, TransferKind};
pub use graphics::{
    api_for_tid_hex, api_guidance, api_label, input_graphics, needs_shader_pack, GraphicsApi,
    InputGraphics,
};
pub use covers::{
    deploy_kanso_nro, run_cover_cli_pipeline, sync_all_library_covers,
    sync_all_library_covers_with_options, sync_cover_for_item, CoverQuery, CoverSyncOptions,
    CoverSyncReport, NroDeployReport,
};
pub use installer::{
    inspect_preflight, install_packages, transfer_items, InstallOptions, InstallReport,
    PreflightStatus, ProgressEvent,
};
pub use nup::{read_local_nup_meta, read_sd_nup_meta, NupMeta};
pub use recomp::{
    build_nxb_args, collect_game_packages, default_output_dir, deploy_switch2_pack,
    detect_nxb_binary, detect_prod_keys, parse_pack_meta_json, run_switch2_build, FpsPreset,
    ResolutionPreset, Switch2BuildOptions, Switch2BuildReport,
};
pub use registry::{
    diff_updates, load_bundled_registry, normalize_version, refresh_registry_from_github,
    ArchiveKind, InstalledManifest, InstalledRecord, KaiHenEntrypoint, PackageCategory,
    PackageRegistry, PackageSpec, UpdateItem,
};
pub use report::{
    collect_and_export_issue_report, collect_and_export_issue_report_to_dir,
    extract_latest_title_id, open_issue, open_issue_and_reveal_bundle, percent_encode,
    reveal_bundle, sanitize_log_text,
    IssueReportBundle,
};
pub use storage::{
    detect_sd_mounts, is_usb_mtp_available, normalize_sd_path, DirEntryInfo, SdCardBackend,
    StorageBackend, UsbMtpBackend,
};
pub use updater::{
    check_companion_update, download_and_install_companion_update, CompanionUpdateInfo,
    COMPANION_VERSION,
};
