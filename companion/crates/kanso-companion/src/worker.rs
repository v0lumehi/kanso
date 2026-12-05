use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

use kanso_sync::{
    detect_sd_mounts, inspect_preflight, install_packages, is_usb_mtp_available,
    load_bundled_registry, transfer_items, InstallOptions, InstallReport, KaiHenEntrypoint,
    PreflightStatus, SdCardBackend, StorageBackend, TransferItem, UsbMtpBackend,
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
    Progress {
        label: String,
        frac: f32,
    },
    InstallFinished(Result<InstallReport, String>),
    TransferFinished(Result<usize, String>),
}

fn open_backend(target: &DeviceTarget) -> Result<Box<dyn StorageBackend>, String> {
    match target {
        DeviceTarget::UsbSwitch2 => Ok(Box::new(UsbMtpBackend::open()?)),
        DeviceTarget::SdFolder(p) => Ok(Box::new(SdCardBackend::open(p)?)),
        DeviceTarget::None => Err(String::from(
            "Connect your Switch 2 over USB or select an SD card folder first",
        )),
    }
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

    // Trigger initial scan automatically at startup
    let initial = detect_best_target(None);
    emit(initial);

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCmd::Scan(forced_sd) => {
                emit(detect_best_target(forced_sd));
            }
            WorkerCmd::Install {
                target,
                selected_ids,
                set_default_launcher,
                kaihen_entrypoint,
                local_kanso_nro,
            } => {
                let res = (|| -> Result<InstallReport, String> {
                    let mut backend = open_backend(&target)?;
                    let reg = load_bundled_registry()?;
                    install_packages(
                        backend.as_mut(),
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
                emit(WorkerMsg::InstallFinished(res));
                emit(detect_best_target(match target {
                    DeviceTarget::SdFolder(p) => Some(p),
                    _ => None,
                }));
            }
            WorkerCmd::Transfer {
                target,
                items,
                sync_covers,
            } => {
                let res = (|| -> Result<usize, String> {
                    let mut backend = open_backend(&target)?;
                    transfer_items(backend.as_mut(), &items, sync_covers, |ev| {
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
                emit(WorkerMsg::TransferFinished(res));
            }
        }
    }
}

fn detect_best_target(forced_sd: Option<PathBuf>) -> WorkerMsg {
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
    if is_usb_mtp_available() {
        if let Ok(mut b) = UsbMtpBackend::open() {
            let preflight = inspect_preflight(&mut b);
            let label = b.device_label();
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
