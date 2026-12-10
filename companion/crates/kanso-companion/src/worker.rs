use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use kanso_sync::{
    COMPANION_VERSION, CompanionUpdateInfo, CoverSyncReport, InstallOptions, InstallReport, InstalledNxb,
    IssueReportBundle, KaiHenEntrypoint, NxbChoice, NxbRelease, NxbReleaseStatus, PackageRegistry, PreflightStatus,
    ProgressEvent, SdCardBackend, StorageBackend, Switch2BuildOptions, Switch2BuildReport, TransferItem, UsbMtpBackend,
    check_companion_update, check_latest_nxb_release, collect_and_export_issue_report, default_release_root,
    deploy_switch2_pack, detect_nxb, detect_sd_mounts, download_and_install_companion_update, inspect_preflight,
    install_nxb_release, install_packages, installed_release, is_usb_mtp_available, load_bundled_registry, open_issue,
    refresh_registry_from_github, run_switch2_build, sync_all_library_covers, transfer_items,
};
use rune::AppHandle;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceTarget {
    None,
    UsbSwitch2,
    SdFolder(PathBuf),
}

pub enum WorkerCmd {
    Scan(Option<PathBuf>),
    Install {
        target: DeviceTarget,
        registry: Option<PackageRegistry>,
        selected_ids: Vec<String>,
        set_default_launcher: bool,
        kaihen_entrypoint: KaiHenEntrypoint,
        local_kanso_nro: Option<PathBuf>,
    },
    Transfer {
        target: DeviceTarget,
        items: Vec<TransferItem>,
        sync_covers: bool,
    },
    SyncCovers {
        target: DeviceTarget,
    },
    BuildSwitch2 {
        opts: Switch2BuildOptions,
        deploy_target: Option<DeviceTarget>,
        copy_game: bool,
        sync_covers: bool,
    },
    DeploySwitch2Pack {
        target: DeviceTarget,
        report: Switch2BuildReport,
        source_game: Option<PathBuf>,
        sync_covers: bool,
    },
    SelfUpdate(CompanionUpdateInfo),
    /// Downloads, checks and unpacks an nxkit release of nxb.
    InstallNxb(NxbRelease),
    ReportIssue {
        target: DeviceTarget,
    },
}

#[derive(Clone, Debug)]
pub enum WorkerMsg {
    Scanned {
        target: DeviceTarget,
        device_label: String,
        preflight: PreflightStatus,
        available_sds: Vec<PathBuf>,
        usb_error: Option<String>,
    },
    RegistryUpdated(PackageRegistry),
    CompanionUpdateAvailable(CompanionUpdateInfo),
    Progress {
        label: String,
        frac: f32,
    },
    BuildLogLine(String),
    InstallFinished(Result<InstallReport, String>),
    TransferFinished(Result<usize, String>),
    CoversSynced(Result<CoverSyncReport, String>),
    Switch2BuildFinished(Result<(Switch2BuildReport, Option<String>), String>),
    Switch2DeployFinished(Result<String, String>),
    SelfUpdateFinished(Result<String, String>),
    /// The nxb that builds use and the downloaded release (which can differ: a developer build wins).
    NxbDetected {
        choice: Option<NxbChoice>,
        installed: Option<InstalledNxb>,
    },
    NxbReleaseChecked(NxbReleaseStatus),
    NxbInstallFinished(Result<(InstalledNxb, Option<NxbChoice>), String>),
    ReportIssueFinished(Result<IssueReportBundle, String>),
}

fn with_target_backend<T>(
    target: &DeviceTarget,
    live_usb: &mut Option<UsbMtpBackend>,
    op: impl FnOnce(&mut dyn StorageBackend) -> Result<T, String>,
) -> Result<T, String> {
    let mut usb_opt = if *target == DeviceTarget::UsbSwitch2 {
        match live_usb.take() {
            Some(b) => Some(b),
            None => Some(UsbMtpBackend::open()?),
        }
    } else {
        *live_usb = None;
        None
    };

    let res = (|| -> Result<T, String> {
        let mut sd_opt = match target {
            DeviceTarget::SdFolder(p) => Some(SdCardBackend::open(p)?),
            DeviceTarget::None => {
                return Err(String::from("Connect your Switch 2 over USB or select an SD card folder first"));
            }
            DeviceTarget::UsbSwitch2 => None,
        };
        let backend: &mut dyn StorageBackend = match (&mut usb_opt, &mut sd_opt) {
            (Some(b), _) => b,
            (_, Some(b)) => b,
            _ => unreachable!(),
        };
        op(backend)
    })();

    if res.is_ok() {
        *live_usb = usb_opt;
    }
    res
}

fn emit_progress<S: 'static>(handle: &AppHandle<S>, apply: fn(&mut S, WorkerMsg), ev: ProgressEvent) {
    let step = if ev.item_count > 0 { ev.item_index as f32 / ev.item_count as f32 } else { 0.0 };
    let inner = if ev.bytes_total > 0 { ev.bytes_done as f32 / ev.bytes_total as f32 } else { 0.0 };
    let frac = (step + inner / ev.item_count.max(1) as f32).clamp(0.02, 1.0);
    handle.update(move |s, _| {
        apply(s, WorkerMsg::Progress { label: ev.label, frac });
    });
}

pub fn run_worker<S: 'static>(rx: Receiver<WorkerCmd>, handle: AppHandle<S>, apply: fn(&mut S, WorkerMsg)) {
    let emit = |msg: WorkerMsg| {
        handle.update(move |s, _| {
            apply(s, msg);
        });
    };

    let mut live_usb: Option<UsbMtpBackend> = None;

    let initial = detect_best_target(None, &mut live_usb);
    emit(initial);

    // Refresh package registry + Companion release check from GitHub in the background
    {
        let emit_net = handle.clone();
        std::thread::spawn(move || {
            // Finding nxb can run `nxb version`, so it stays off the window thread.
            let (choice, installed) = (detect_nxb(), installed_release(&default_release_root()));
            emit_net.update(move |s, _| {
                apply(s, WorkerMsg::NxbDetected { choice, installed });
            });
            if let Some(status) = check_latest_nxb_release() {
                emit_net.update(move |s, _| {
                    apply(s, WorkerMsg::NxbReleaseChecked(status));
                });
            }
            if let Ok(mut reg) = load_bundled_registry() {
                refresh_registry_from_github(&mut reg);
                emit_net.update(move |s, _| {
                    apply(s, WorkerMsg::RegistryUpdated(reg));
                });
            }
            if let Some(update) = check_companion_update(COMPANION_VERSION) {
                emit_net.update(move |s, _| {
                    apply(s, WorkerMsg::CompanionUpdateAvailable(update));
                });
            }
        });
    }

    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(WorkerCmd::Scan(forced_sd)) => {
                if forced_sd.is_some() {
                    live_usb = None;
                }
                emit(detect_best_target(forced_sd, &mut live_usb));
            }
            Ok(WorkerCmd::Install {
                target,
                registry,
                selected_ids,
                set_default_launcher,
                kaihen_entrypoint,
                local_kanso_nro,
            }) => {
                let res = with_target_backend(&target, &mut live_usb, |backend| {
                    let reg = match registry {
                        Some(r) => r,
                        None => load_bundled_registry()?,
                    };
                    install_packages(
                        backend,
                        &reg,
                        &InstallOptions {
                            selected_ids,
                            set_default_launcher,
                            kaihen_entrypoint,
                            local_kanso_nro,
                            export_dir: None,
                            local_overrides: Default::default(),
                        },
                        |ev| emit_progress(&handle, apply, ev),
                    )
                });
                emit(WorkerMsg::InstallFinished(res));
                emit(detect_best_target(
                    match target {
                        DeviceTarget::SdFolder(p) => Some(p),
                        _ => None,
                    },
                    &mut live_usb,
                ));
            }
            Ok(WorkerCmd::Transfer { target, items, sync_covers }) => {
                let res = with_target_backend(&target, &mut live_usb, |backend| {
                    transfer_items(backend, &items, sync_covers, |ev| emit_progress(&handle, apply, ev))
                });
                emit(WorkerMsg::TransferFinished(res));
            }
            Ok(WorkerCmd::SyncCovers { target }) => {
                let res = with_target_backend(&target, &mut live_usb, |backend| {
                    sync_all_library_covers(backend, |ev| emit_progress(&handle, apply, ev))
                });
                emit(WorkerMsg::CoversSynced(res));
            }
            Ok(WorkerCmd::BuildSwitch2 { opts, deploy_target, copy_game, sync_covers }) => {
                let res = run_switch2_build(&opts, |ev, log| {
                    emit_progress(&handle, apply, ev);
                    if let Some(line) = log {
                        handle.update(move |s, _| {
                            apply(s, WorkerMsg::BuildLogLine(line));
                        });
                    }
                })
                .and_then(|report| {
                    let deployed = match deploy_target.filter(|t| *t != DeviceTarget::None) {
                        Some(target) => {
                            let src = copy_game.then_some(opts.input_path.as_path());
                            let dest = with_target_backend(&target, &mut live_usb, |backend| {
                                deploy_switch2_pack(backend, &report, src, sync_covers, |ev| {
                                    emit_progress(&handle, apply, ev)
                                })
                            })?;
                            Some(dest)
                        }
                        None => None,
                    };
                    Ok((report, deployed))
                });
                emit(WorkerMsg::Switch2BuildFinished(res));
            }
            Ok(WorkerCmd::DeploySwitch2Pack { target, report, source_game, sync_covers }) => {
                let res = with_target_backend(&target, &mut live_usb, |backend| {
                    deploy_switch2_pack(backend, &report, source_game.as_deref(), sync_covers, |ev| {
                        emit_progress(&handle, apply, ev)
                    })
                });
                emit(WorkerMsg::Switch2DeployFinished(res));
            }
            Ok(WorkerCmd::SelfUpdate(info)) => {
                let ver = info.latest_version.clone();
                let res = download_and_install_companion_update(&info, |done, total| {
                    let frac = if total > 0 { (done as f32 / total as f32).clamp(0.05, 0.98) } else { 0.45 };
                    let ver_label = ver.clone();
                    handle.update(move |s, _| {
                        apply(s, WorkerMsg::Progress { label: format!("Downloading Companion v{ver_label}…"), frac });
                    });
                });
                emit(WorkerMsg::SelfUpdateFinished(res));
            }
            Ok(WorkerCmd::InstallNxb(rel)) => {
                let ver = rel.version.clone();
                let res = install_nxb_release(&rel, &default_release_root(), |done, total| {
                    let frac = if total > 0 { (done as f32 / total as f32).clamp(0.05, 0.98) } else { 0.45 };
                    let label = format!("Downloading nxb {ver}…");
                    handle.update(move |s, _| {
                        apply(s, WorkerMsg::Progress { label, frac });
                    });
                })
                .map(|rec| (rec, detect_nxb()));
                emit(WorkerMsg::NxbInstallFinished(res));
            }
            Ok(WorkerCmd::ReportIssue { target }) => {
                let res = with_target_backend(&target, &mut live_usb, |backend| {
                    collect_and_export_issue_report(backend, |ev| emit_progress(&handle, apply, ev))
                });
                if let Ok(ref bundle) = res {
                    // The window shows the zip as a card to drag into the issue, so no file manager opens.
                    let _ = open_issue(bundle);
                }
                emit(WorkerMsg::ReportIssueFinished(res));
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(ref mut b) = live_usb {
                    if !b.ping() {
                        live_usb = None;
                        emit(detect_best_target(None, &mut live_usb));
                    }
                } else if is_usb_mtp_available() {
                    let msg = detect_best_target(None, &mut live_usb);
                    if live_usb.is_some() {
                        emit(msg);
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn detect_best_target(forced_sd: Option<PathBuf>, live_usb: &mut Option<UsbMtpBackend>) -> WorkerMsg {
    let available_sds = detect_sd_mounts();
    if let Some(sd_path) = forced_sd {
        if let Ok(mut b) = SdCardBackend::open(&sd_path) {
            let preflight = inspect_preflight(&mut b);
            let label = b.device_label();
            return WorkerMsg::Scanned {
                target: DeviceTarget::SdFolder(sd_path),
                device_label: label,
                preflight,
                available_sds,
                usb_error: None,
            };
        }
    }
    if let Some(mut b) = live_usb.take() {
        if b.ping() {
            let preflight = inspect_preflight(&mut b);
            let label = b.device_label();
            *live_usb = Some(b);
            return WorkerMsg::Scanned {
                target: DeviceTarget::UsbSwitch2,
                device_label: label,
                preflight,
                available_sds,
                usb_error: None,
            };
        }
    }
    let mut usb_error = None;
    if is_usb_mtp_available() {
        match UsbMtpBackend::open() {
            Ok(mut b) => {
                let preflight = inspect_preflight(&mut b);
                let label = b.device_label();
                *live_usb = Some(b);
                return WorkerMsg::Scanned {
                    target: DeviceTarget::UsbSwitch2,
                    device_label: label,
                    preflight,
                    available_sds,
                    usb_error: None,
                };
            }
            Err(err) => {
                usb_error = Some(err);
            }
        }
    }
    if let Some(first_sd) = available_sds.first().cloned() {
        if let Ok(mut b) = SdCardBackend::open(&first_sd) {
            let preflight = inspect_preflight(&mut b);
            let label = b.device_label();
            return WorkerMsg::Scanned {
                target: DeviceTarget::SdFolder(first_sd),
                device_label: label,
                preflight,
                available_sds,
                usb_error: None,
            };
        }
    }
    WorkerMsg::Scanned {
        target: DeviceTarget::None,
        device_label: String::from("No Switch 2 or SD detected"),
        preflight: PreflightStatus::default(),
        available_sds,
        usb_error,
    }
}

pub fn send_cmd(tx: &Option<Sender<WorkerCmd>>, cmd: WorkerCmd) {
    if let Some(ch) = tx {
        let _ = ch.send(cmd);
    }
}
