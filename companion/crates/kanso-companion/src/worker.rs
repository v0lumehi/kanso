use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use kanso_sync::{
    detect_sd_mounts, inspect_preflight, install_packages, is_usb_mtp_available,
    load_bundled_registry, refresh_registry_from_github, transfer_items, InstallOptions,
    InstallReport, KaiHenEntrypoint, PackageRegistry, PreflightStatus, SdCardBackend,
    StorageBackend, TransferItem, UsbMtpBackend,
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
}

#[derive(Clone, Debug)]
pub enum WorkerMsg {
    Scanned {
        target: DeviceTarget,
        device_label: String,
        preflight: PreflightStatus,
        available_sds: Vec<PathBuf>,
    },
    RegistryUpdated(PackageRegistry),
    Progress {
        label: String,
        frac: f32,
    },
    InstallFinished(Result<InstallReport, String>),
    TransferFinished(Result<usize, String>),
}

pub fn run_worker<S: 'static>(
    rx: Receiver<WorkerCmd>,
    handle: AppHandle<S>,
    apply: fn(&mut S, WorkerMsg),
) {
    let emit = |msg: WorkerMsg| {
        handle.update(move |s, _| {
            apply(s, msg);
        });
    };

    let mut live_usb: Option<UsbMtpBackend> = None;

    // Trigger initial scan automatically at startup
    let initial = detect_best_target(None, &mut live_usb);
    emit(initial);

    // Refresh package versions/release availability from GitHub in the background without blocking startup
    {
        let emit_reg = handle.clone();
        std::thread::spawn(move || {
            if let Ok(mut reg) = load_bundled_registry() {
                refresh_registry_from_github(&mut reg);
                emit_reg.update(move |s, _| {
                    apply(s, WorkerMsg::RegistryUpdated(reg));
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
                let mut usb_opt = if target == DeviceTarget::UsbSwitch2 {
                    match live_usb.take() {
                        Some(b) => Some(b),
                        None => match UsbMtpBackend::open() {
                            Ok(b) => Some(b),
                            Err(e) => {
                                emit(WorkerMsg::InstallFinished(Err(e)));
                                emit(detect_best_target(None, &mut live_usb));
                                continue;
                            }
                        },
                    }
                } else {
                    live_usb = None;
                    None
                };

                let res = (|| -> Result<InstallReport, String> {
                    let mut sd_opt = match &target {
                        DeviceTarget::SdFolder(p) => Some(SdCardBackend::open(p)?),
                        DeviceTarget::None => {
                            return Err(String::from(
                                "Connect your Switch 2 over USB or select an SD card folder first",
                            ));
                        }
                        DeviceTarget::UsbSwitch2 => None,
                    };
                    let backend: &mut dyn StorageBackend = match (&mut usb_opt, &mut sd_opt) {
                        (Some(b), _) => b,
                        (_, Some(b)) => b,
                        _ => unreachable!(),
                    };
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
                        |ev| {
                            let step = if ev.item_count > 0 {
                                ev.item_index as f32 / ev.item_count as f32
                            } else {
                                0.0
                            };
                            let inner = if ev.bytes_total > 0 {
                                ev.bytes_done as f32 / ev.bytes_total as f32
                            } else {
                                0.0
                            };
                            let frac = (step + inner / ev.item_count.max(1) as f32).clamp(0.02, 1.0);
                            emit(WorkerMsg::Progress {
                                label: ev.label,
                                frac,
                            });
                        },
                    )
                })();
                if res.is_ok() {
                    live_usb = usb_opt;
                }
                emit(WorkerMsg::InstallFinished(res));
                emit(detect_best_target(
                    match target {
                        DeviceTarget::SdFolder(p) => Some(p),
                        _ => None,
                    },
                    &mut live_usb,
                ));
            }
            Ok(WorkerCmd::Transfer {
                target,
                items,
                sync_covers,
            }) => {
                let mut usb_opt = if target == DeviceTarget::UsbSwitch2 {
                    match live_usb.take() {
                        Some(b) => Some(b),
                        None => match UsbMtpBackend::open() {
                            Ok(b) => Some(b),
                            Err(e) => {
                                emit(WorkerMsg::TransferFinished(Err(e)));
                                emit(detect_best_target(None, &mut live_usb));
                                continue;
                            }
                        },
                    }
                } else {
                    live_usb = None;
                    None
                };

                let res = (|| -> Result<usize, String> {
                    let mut sd_opt = match &target {
                        DeviceTarget::SdFolder(p) => Some(SdCardBackend::open(p)?),
                        DeviceTarget::None => {
                            return Err(String::from(
                                "Connect your Switch 2 over USB or select an SD card folder first",
                            ));
                        }
                        DeviceTarget::UsbSwitch2 => None,
                    };
                    let backend: &mut dyn StorageBackend = match (&mut usb_opt, &mut sd_opt) {
                        (Some(b), _) => b,
                        (_, Some(b)) => b,
                        _ => unreachable!(),
                    };
                    transfer_items(backend, &items, sync_covers, |ev| {
                        let step = if ev.item_count > 0 {
                            ev.item_index as f32 / ev.item_count as f32
                        } else {
                            0.0
                        };
                        let inner = if ev.bytes_total > 0 {
                            ev.bytes_done as f32 / ev.bytes_total as f32
                        } else {
                            0.0
                        };
                        let frac = (step + inner / ev.item_count.max(1) as f32).clamp(0.02, 1.0);
                        emit(WorkerMsg::Progress {
                            label: ev.label,
                            frac,
                        });
                    })
                })();
                if res.is_ok() {
                    live_usb = usb_opt;
                }
                emit(WorkerMsg::TransferFinished(res));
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
            };
        }
    }
    if is_usb_mtp_available() {
        if let Ok(mut b) = UsbMtpBackend::open() {
            let preflight = inspect_preflight(&mut b);
            let label = b.device_label();
            *live_usb = Some(b);
            return WorkerMsg::Scanned {
                target: DeviceTarget::UsbSwitch2,
                device_label: label,
                preflight,
                available_sds,
            };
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
            };
        }
    }
    WorkerMsg::Scanned {
        target: DeviceTarget::None,
        device_label: String::from("No Switch 2 or SD detected"),
        preflight: PreflightStatus::default(),
        available_sds,
    }
}

pub fn send_cmd(tx: &Option<Sender<WorkerCmd>>, cmd: WorkerCmd) {
    if let Some(ch) = tx {
        let _ = ch.send(cmd);
    }
}
