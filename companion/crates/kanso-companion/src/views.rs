use std::path::PathBuf;

use kanso_sync::{
    diff_updates, KaiHenEntrypoint, PackageRegistry, PreflightStatus, TransferItem,
};
use rune::tok::{radius, type_};
use rune::{col, el, row, spacer, text, Color, Cursor, El, FileDialogOptions, ScrollSpec, Tx};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, CalloutVariant, Checkbox, ControlSize,
    Kit, PaletteFocus, PaletteSeed, Progress, SegmentedControl, Switch,
};

use crate::worker::{send_cmd, DeviceTarget, WorkerCmd};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum NavTab {
    #[default]
    Setup,
    Transfer,
    Updates,
}

impl NavTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Setup => "Setup & Emulators",
            Self::Transfer => "USB / SD Transfer",
            Self::Updates => "Updates",
        }
    }
}

pub struct CompanionState {
    pub tab: NavTab,
    pub registry: PackageRegistry,
    pub selected_ids: Vec<String>,
    pub set_default_launcher: bool,
    pub kaihen_entrypoint: KaiHenEntrypoint,
    pub sync_covers: bool,
    pub target: DeviceTarget,
    pub device_label: String,
    pub available_sds: Vec<PathBuf>,
    pub preflight: PreflightStatus,
    pub queue: Vec<TransferItem>,
    pub drop_hover: bool,
    pub busy: bool,
    pub progress_frac: f32,
    pub progress_label: String,
    pub status_banner: Option<(CalloutVariant, String, String)>,
    pub requires_reboot: bool,
    pub cmd_tx: Option<std::sync::mpsc::Sender<WorkerCmd>>,
}

pub fn kanso_kit() -> Kit {
    let seed = PaletteSeed {
        bg: rune::color::hex("#0F0F12").unwrap_or(Color::BLACK),
        fg: rune::color::hex("#F5F5F7").unwrap_or(Color::WHITE),
        accent: rune::color::hex("#F3E2C2").unwrap_or(Color::WHITE),
    };
    let mut k = Kit::from_palette_focus(seed, PaletteFocus::Accent);
    k.c.bg_base = rune::color::hex("#0F0F12").unwrap_or(k.c.bg_base);
    k.c.surface_raised = rune::color::hex("#18181D").unwrap_or(k.c.surface_raised);
    k.c.border_base = Color {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 0.10,
    };
    k.c.border_weak = Color {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 0.08,
    };
    k
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn build_view(s: &CompanionState, k: &Kit) -> El {
    let sidebar = build_sidebar(s, k);
    let content = match s.tab {
        NavTab::Setup => build_setup_view(s, k),
        NavTab::Transfer => build_transfer_view(s, k),
        NavTab::Updates => build_updates_view(s, k),
    };

    row()
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .child(sidebar)
        .child(el().w(1.0).h_full().fill(k.c.border_weak))
        .child(
            col()
                .grow(1.0)
                .h_full()
                .min_h(0.0)
                .padding(24.0)
                .gap(16.0)
                .child(content),
        )
}

fn build_sidebar(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let connected = s.target != DeviceTarget::None;

    let brand = col()
        .gap(4.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    el().size(28.0, 28.0)
                        .radius(7.0)
                        .center()
                        .fill(rune::color::hex("#F3E2C2").unwrap_or(c.border_active))
                        .child(
                            text("K")
                                .font(type_::TITLE)
                                .color(rune::color::hex("#0F0F12").unwrap_or(Color::BLACK)),
                        ),
                )
                .child(text("Kanso Studio").font(type_::TITLE).color(c.std_text)),
        )
        .child(
            text("Switch 2 Companion")
                .font(k.ty.text_small)
                .color(c.text_weak),
        );

    let nav_items = [
        (NavTab::Setup, "nav-setup"),
        (NavTab::Transfer, "nav-transfer"),
        (NavTab::Updates, "nav-updates"),
    ];
    let mut nav_col = col().gap(4.0).w_full();
    for (tab, key_name) in nav_items {
        let active = s.tab == tab;
        let fill = if active {
            c.surface_raised
        } else {
            Color::TRANSPARENT
        };
        let border = if active {
            c.border_base
        } else {
            Color::TRANSPARENT
        };
        let btn = el()
            .key(key_name)
            .role("tab")
            .label(tab.label())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .px(12.0)
            .py(9.0)
            .radius(radius::MD)
            .fill(fill)
            .border(1.0, border)
            .on_press(move |st: &mut CompanionState| st.tab = tab)
            .child(
                text(tab.label())
                    .font(k.ty.ui)
                    .color(if active { c.std_text } else { c.text_weak }),
            );
        nav_col = nav_col.child(btn);
    }

    let device_card = col()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(radius::LG)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    el().size(8.0, 8.0)
                        .radius(4.0)
                        .fill(if connected { c.success.fg } else { c.text_faint }),
                )
                .child(
                    text("Target Device")
                        .font(k.ty.text_small)
                        .color(c.text_weak),
                ),
        )
        .child(
            text(s.device_label.clone())
                .font(k.ty.ui)
                .color(c.std_text),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Scan")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut CompanionState| {
                            send_cmd(&st.cmd_tx, WorkerCmd::Scan(None));
                        })
                        .build(k)
                        .key("scan-device"),
                )
                .child(
                    Button::new("Pick SD...")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
                            let opts = FileDialogOptions {
                                title: String::from("Select Switch 2 microSD root folder"),
                                ..Default::default()
                            };
                            tx.open_folder(opts, |st: &mut CompanionState, res, _| {
                                if let Ok(Some(path)) = res {
                                    send_cmd(&st.cmd_tx, WorkerCmd::Scan(Some(path)));
                                }
                            });
                        })
                        .build(k)
                        .key("pick-sd"),
                ),
        );

    col()
        .w(244.0)
        .h_full()
        .padding(18.0)
        .gap(18.0)
        .fill(c.layer_01)
        .child(brand)
        .child(nav_col)
        .child(spacer())
        .child(device_card)
}

fn build_setup_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let header = row()
        .w_full()
        .center_y()
        .child(
            col()
                .gap(4.0)
                .grow(1.0)
                .child(
                    text("Multi-Platform Setup")
                        .font(type_::TITLE)
                        .color(c.std_text),
                )
                .child(
                    text("Bootstrap Kanso, optional kaiHEN SD files, and Switch 2 native emulators in one pass.")
                        .font(k.ty.text_small)
                        .color(c.text_weak),
                ),
        );

    let preflight_row = row()
        .gap(8.0)
        .child(status_badge("kaiHEN", s.preflight.has_kaihen, k))
        .child(status_badge("Kanso", s.preflight.has_kanso, k))
        .child(status_badge("prod.keys", s.preflight.has_prod_keys, k))
        .child(status_badge("Default /hbmenu", s.preflight.has_default_hbmenu, k));

    let mut list_col = col().w_full().gap(8.0);
    for spec in &s.registry.packages {
        let id = spec.id.clone();
        let checked = s.selected_ids.iter().any(|x| x == &id);
        let id_toggle = id.clone();

        let mut pkg_row = col()
            .w_full()
            .padding(12.0)
            .gap(6.0)
            .radius(radius::LG)
            .fill(if checked { c.surface_raised } else { c.layer_01 })
            .border(
                1.0,
                if checked { c.border_base } else { c.border_weak },
            )
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        Checkbox::new(checked)
                            .label(spec.name.clone())
                            .on_toggle(move |st: &mut CompanionState| {
                                if let Some(pos) = st.selected_ids.iter().position(|x| x == &id_toggle) {
                                    st.selected_ids.remove(pos);
                                } else {
                                    st.selected_ids.push(id_toggle.clone());
                                }
                            })
                            .build(k)
                            .key(format!("pkg-{}", spec.id)),
                    )
                    .child(spacer())
                    .child(Badge::new(format!("v{}", spec.version)).variant(BadgeVariant::Subtle).build(k)),
            )
            .child(
                text(spec.summary.clone())
                    .font(k.ty.text_small)
                    .color(c.text_weak)
                    .pl(28.0),
            );

        if spec.id == "kanso" && checked {
            pkg_row = pkg_row.child(
                row()
                    .pl(28.0)
                    .pt(4.0)
                    .child(
                        Switch::new(s.set_default_launcher)
                            .label("Set Kanso as default launcher (/hbmenu.nro)")
                            .on_toggle(|st: &mut CompanionState| {
                                st.set_default_launcher = !st.set_default_launcher;
                            })
                            .build(k)
                            .key("default-hbmenu-switch"),
                    ),
            );
        }

        if spec.id == "kaihen" && checked {
            let ep_idx = match s.kaihen_entrypoint {
                KaiHenEntrypoint::Civ7 => 0,
                KaiHenEntrypoint::SmileBasic => 1,
                KaiHenEntrypoint::SdUpdateOnly => 2,
            };
            pkg_row = pkg_row
                .child(
                    row()
                        .pl(28.0)
                        .pt(6.0)
                        .gap(10.0)
                        .center_y()
                        .child(text("Entrypoint:").font(k.ty.text_small).color(c.std_text))
                        .child(
                            SegmentedControl::new(
                                &["Civilization VII", "SmileBASIC", "SD Update Only"],
                                Some(ep_idx),
                            )
                            .fit()
                            .on_pick(|st: &mut CompanionState, idx, _| {
                                st.kaihen_entrypoint = match idx {
                                    0 => KaiHenEntrypoint::Civ7,
                                    1 => KaiHenEntrypoint::SmileBasic,
                                    _ => KaiHenEntrypoint::SdUpdateOnly,
                                };
                            })
                            .build(k)
                            .key("kaihen-entrypoint"),
                        ),
                )
                .child(
                    text(format!(
                        "{} Existing /kaihen/config/kaihen.ini is preserved.",
                        s.kaihen_entrypoint.description()
                    ))
                    .font(k.ty.text_small)
                    .color(c.text_weak)
                    .pl(28.0),
                );
        }

        list_col = list_col.child(pkg_row);
    }

    let scroll_area = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(list_col);

    let footer = build_action_footer(
        s,
        k,
        &format!("Install Selected ({})", s.selected_ids.len()),
        "install-btn",
        s.selected_ids.is_empty() || s.busy,
        |st: &mut CompanionState| {
            st.busy = true;
            st.progress_frac = 0.05;
            st.progress_label = String::from("Preparing installation...");
            st.status_banner = None;
            let local_nro = detect_local_kanso_nro();
            send_cmd(
                &st.cmd_tx,
                WorkerCmd::Install {
                    target: st.target.clone(),
                    selected_ids: st.selected_ids.clone(),
                    set_default_launcher: st.set_default_launcher,
                    kaihen_entrypoint: st.kaihen_entrypoint,
                    local_kanso_nro: local_nro,
                },
            );
        },
    );

    let mut out = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .child(header)
        .child(preflight_row)
        .child(scroll_area);
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out.child(footer)
}

fn build_transfer_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let header = row()
        .w_full()
        .gap(16.0)
        .center_y()
        .child(
            col()
                .gap(4.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text("USB 3.0 & SD Transfer")
                        .font(type_::TITLE)
                        .color(c.std_text),
                )
                .child(
                    text("Drop .nup, .nsp, .nsz, retro ROMs, or mod .zip archives to auto-route and sync HD covers.")
                        .font(k.ty.text_small)
                        .color(c.text_weak),
                ),
        )
        .child(
            Switch::new(s.sync_covers)
                .label("Sync HD Covers")
                .on_toggle(|st: &mut CompanionState| st.sync_covers = !st.sync_covers)
                .build(k)
                .key("sync-covers-switch"),
        );

    let accent = rune::color::hex("#F3E2C2").unwrap_or(c.border_active);
    let dropzone = col()
        .key("drop-zone")
        .w_full()
        .h(124.0)
        .radius(radius::LG)
        .center()
        .gap(8.0)
        .fill(if s.drop_hover {
            Color { a: 0.14, ..accent }
        } else {
            c.layer_01
        })
        .border(
            if s.drop_hover { 2.0 } else { 1.0 },
            if s.drop_hover { accent } else { c.border_base },
        )
        .on_drop_hover(|st: &mut CompanionState, over, _| st.drop_hover = over)
        .on_drop_files(|st: &mut CompanionState, files, _| {
            st.drop_hover = false;
            for p in files {
                let item = kanso_sync::classify_path(&p);
                if !st.queue.iter().any(|q| q.source_path == item.source_path) {
                    st.queue.push(item);
                }
            }
        })
        .child(
            text("Drop Switch games, ROMs, or mod archives here")
                .font(k.ty.ui)
                .color(c.std_text),
        )
        .child(
            Button::new("Choose Files...")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
                    let opts = FileDialogOptions {
                        title: String::from("Add games, ROMs, or mods"),
                        ..Default::default()
                    };
                    tx.open_files(opts, |st: &mut CompanionState, res, _| {
                        if let Ok(Some(files)) = res {
                            for p in files {
                                let item = kanso_sync::classify_path(&p);
                                if !st.queue.iter().any(|q| q.source_path == item.source_path) {
                                    st.queue.push(item);
                                }
                            }
                        }
                    });
                })
                .build(k)
                .key("choose-files-btn"),
        );

    let mut queue_col = col().w_full().gap(6.0);
    if s.queue.is_empty() {
        queue_col = queue_col.child(
            el().padding(18.0)
                .radius(radius::MD)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(
                    text("Queue is empty. Every dropped file is automatically matched to /games/switch2, /games/switch1, /roms/, or /nx2-flow/<title_id>/.")
                        .font(k.ty.text_small)
                        .color(c.text_weak),
                ),
        );
    } else {
        for (idx, item) in s.queue.iter().enumerate() {
            queue_col = queue_col.child(
                row()
                    .key(format!("queue-{idx}"))
                    .w_full()
                    .padding(10.0)
                    .radius(radius::MD)
                    .fill(c.layer_01)
                    .border(1.0, c.border_weak)
                    .center_y()
                    .gap(10.0)
                    .child(Badge::new(item.kind.badge()).variant(BadgeVariant::Accent).build(k))
                    .child(
                        col()
                            .grow(1.0)
                            .gap(2.0)
                            .child(text(item.display_name.clone()).font(k.ty.ui).color(c.std_text))
                            .child(text(item.target_sd_path.clone()).font(k.ty.text_small).color(c.text_weak)),
                    )
                    .child(
                        text(format_bytes(item.size_bytes))
                            .font(k.ty.text_small)
                            .color(c.text_weak),
                    )
                    .child(
                        Button::new("Remove")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut CompanionState| {
                                if idx < st.queue.len() {
                                    st.queue.remove(idx);
                                }
                            })
                            .build(k),
                    ),
            );
        }
    }

    let scroll_area = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(queue_col);

    let footer = build_action_footer(
        s,
        k,
        &format!("Transfer {} Item(s)", s.queue.len()),
        "start-transfer-btn",
        s.queue.is_empty() || s.busy,
        |st: &mut CompanionState| {
            st.busy = true;
            st.progress_frac = 0.04;
            st.progress_label = String::from("Starting USB/SD transfer...");
            st.status_banner = None;
            send_cmd(
                &st.cmd_tx,
                WorkerCmd::Transfer {
                    target: st.target.clone(),
                    items: st.queue.clone(),
                    sync_covers: st.sync_covers,
                },
            );
        },
    );

    let mut out = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .child(header)
        .child(dropzone)
        .child(scroll_area);
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out.child(footer)
}

fn build_updates_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let updates = diff_updates(&s.registry, &s.preflight.installed);
    let outdated_ids: Vec<String> = updates
        .iter()
        .filter(|u| u.needs_update)
        .map(|u| u.spec.id.clone())
        .collect();

    let header = row()
        .w_full()
        .center_y()
        .child(
            col()
                .gap(4.0)
                .grow(1.0)
                .child(
                    text("Installed Packages & Updates")
                        .font(type_::TITLE)
                        .color(c.std_text),
                )
                .child(
                    text("Compares /kanso/installed.json on your Switch 2 against registry/packages.json.")
                        .font(k.ty.text_small)
                        .color(c.text_weak),
                ),
        )
        .child(
            Button::new(format!("Update All ({})", outdated_ids.len()))
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .state(if outdated_ids.is_empty() || s.busy {
                    rune_kit::State::Disabled
                } else {
                    rune_kit::State::Rest
                })
                .on_press(move |st: &mut CompanionState| {
                    st.busy = true;
                    st.progress_frac = 0.05;
                    st.progress_label = String::from("Updating outdated packages...");
                    let ids = outdated_ids.clone();
                    let local_nro = detect_local_kanso_nro();
                    send_cmd(
                        &st.cmd_tx,
                        WorkerCmd::Install {
                            target: st.target.clone(),
                            selected_ids: ids,
                            set_default_launcher: st.preflight.has_default_hbmenu,
                            kaihen_entrypoint: st.kaihen_entrypoint,
                            local_kanso_nro: local_nro,
                        },
                    );
                })
                .build(k)
                .key("update-all-btn"),
        );

    let mut list_col = col().w_full().gap(8.0);
    for u in updates {
        let cur_badge = match &u.installed_version {
            Some(v) if u.needs_update => Badge::new(format!("v{v} -> v{}", u.spec.version))
                .variant(BadgeVariant::Warning)
                .build(k),
            Some(v) => Badge::new(format!("v{v} · Up to date"))
                .variant(BadgeVariant::Success)
                .build(k),
            None => Badge::new(format!("Available v{}", u.spec.version))
                .variant(BadgeVariant::Subtle)
                .build(k),
        };
        let pkg_id = u.spec.id.clone();
        let pkg_name = u.spec.name.clone();
        let btn_label = if u.installed_version.is_some() {
            "Reinstall / Update"
        } else {
            "Install"
        };

        list_col = list_col.child(
            row()
                .w_full()
                .padding(12.0)
                .radius(radius::LG)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .center_y()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(3.0)
                        .child(text(pkg_name).font(k.ty.ui).color(c.std_text))
                        .child(text(u.spec.repo.clone()).font(k.ty.text_small).color(c.text_weak)),
                )
                .child(cur_badge)
                .child(
                    Button::new(btn_label)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut CompanionState| {
                            st.busy = true;
                            st.progress_frac = 0.05;
                            st.progress_label = format!("Installing {}...", pkg_id);
                            let local_nro = detect_local_kanso_nro();
                            send_cmd(
                                &st.cmd_tx,
                                WorkerCmd::Install {
                                    target: st.target.clone(),
                                    selected_ids: vec![pkg_id.clone()],
                                    set_default_launcher: st.preflight.has_default_hbmenu,
                                    kaihen_entrypoint: st.kaihen_entrypoint,
                                    local_kanso_nro: local_nro,
                                },
                            );
                        })
                        .build(k),
                ),
        );
    }

    let scroll_area = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(list_col);

    let mut out = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .child(header)
        .child(scroll_area);
    if s.requires_reboot {
        out = out.child(
            Callout::warning()
                .title("Console Reboot Required")
                .description("kaiHEN LayeredFS installs once per boot. Fully reboot your Switch 2 and re-run your kaiHEN entrypoint before opening games.")
                .build(k),
        );
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

fn status_badge(label: &str, ok: bool, k: &Kit) -> El {
    Badge::new(if ok {
        format!("{label}: Ready")
    } else {
        format!("{label}: Missing")
    })
    .variant(if ok {
        BadgeVariant::Success
    } else {
        BadgeVariant::Subtle
    })
    .build(k)
}

fn build_status_banner(s: &CompanionState, k: &Kit) -> Option<El> {
    let (variant, title, desc) = s.status_banner.as_ref()?;
    Some(
        Callout::new()
            .variant(*variant)
            .title(title.clone())
            .description(desc.clone())
            .build(k),
    )
}

fn build_action_footer(
    s: &CompanionState,
    k: &Kit,
    btn_label: &str,
    btn_key: &str,
    disabled: bool,
    on_press: fn(&mut CompanionState),
) -> El {
    let c = &k.c;
    let progress_el = if s.busy {
        col()
            .grow(1.0)
            .gap(4.0)
            .child(
                Progress::new(Some(s.progress_frac))
                    .label(s.progress_label.clone())
                    .show_value()
                    .build(k),
            )
    } else {
        col().grow(1.0).child(
            text(if s.target == DeviceTarget::None {
                "Connect Switch 2 over USB (Kanso MTP) or pick your SD card folder."
            } else {
                &s.progress_label
            })
            .font(k.ty.text_small)
            .color(c.text_weak),
        )
    };

    row()
        .w_full()
        .padding(14.0)
        .radius(radius::LG)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .center_y()
        .gap(16.0)
        .child(progress_el)
        .child(
            Button::new(btn_label)
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Large)
                .state(if disabled {
                    rune_kit::State::Disabled
                } else {
                    rune_kit::State::Rest
                })
                .on_press(on_press)
                .build(k)
                .key(btn_key),
        )
}

fn detect_local_kanso_nro() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("build/kanso.nro"),
        PathBuf::from("../build/kanso.nro"),
        PathBuf::from("../../build/kanso.nro"),
        PathBuf::from("/Users/nzaljic/repos/me/kanso/build/kanso.nro"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}
