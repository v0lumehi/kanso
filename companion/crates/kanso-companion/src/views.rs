use std::path::PathBuf;

use kanso_sync::{
    KaiHenEntrypoint, PackageCategory, PackageRegistry, PreflightStatus, TransferItem, diff_updates,
    normalize_version,
};
use rune::{Color, Cx, El, FileDialogOptions, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, CalloutVariant, Checkbox, ControlSize, Kit, Progress,
    SegmentedControl, Switch,
};

use crate::chrome::{connection_bar, rule, top_bar};
use crate::theme::{
    CAPTION, CARD_RADIUS, CONTENT_WIDTH, FOOTNOTE, HEADLINE, PAGE_TITLE, segment_kit,
};
use crate::worker::{DeviceTarget, WorkerCmd, send_cmd};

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
            Self::Setup => "Setup",
            Self::Transfer => "Transfer",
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

pub fn build_view(s: &CompanionState, k: &Kit, cx: &mut Cx<CompanionState>) -> El {
    let content = match s.tab {
        NavTab::Setup => build_setup_view(s, k),
        NavTab::Transfer => build_transfer_view(s, k),
        NavTab::Updates => build_updates_view(s, k),
    };
    col()
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .instant_changes()
        .motion(rune::Spring::NONE)
        .hover_motion_within(rune::Anim::INSTANT, rune::Anim::INSTANT)
        .child(top_bar(s, k, cx.chrome_insets(), cx.window_size().0))
        .child(
            row()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .padding(24.0)
                .center()
                .child(
                    col()
                        .key("page-content")
                        .w_full()
                        .max_w(CONTENT_WIDTH)
                        .min_w(0.0)
                        .h_full()
                        .min_h(0.0)
                        .child(content),
                ),
        )
        .child(connection_bar(s, k))
}

fn page_header_with_action(title: &str, subtitle: &str, action: El, k: &Kit) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text(title).font(PAGE_TITLE).color(k.c.std_text))
                .child(text(subtitle).font(CAPTION).color(k.c.text_weak).wrap()),
        )
        .child(action)
}

fn build_progress_strip(s: &CompanionState, key: Option<&str>, k: &Kit) -> Option<El> {
    if !s.busy {
        return None;
    }
    let bar = Progress::new(Some(s.progress_frac))
        .label(s.progress_label.clone())
        .show_value()
        .build(k);
    Some(match key {
        Some(id) => bar.key(id),
        None => bar,
    })
}

fn group() -> El {
    col().w_full().radius(CARD_RADIUS)
}

fn build_setup_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let install_btn = Button::new(format!("Install selected ({})", s.selected_ids.len()))
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .state(if s.selected_ids.is_empty() || s.busy || s.target == DeviceTarget::None {
            rune_kit::State::Disabled
        } else {
            rune_kit::State::Rest
        })
        .on_press(|st: &mut CompanionState| {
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
        })
        .build(k)
        .key("install-btn");

    let install_nro_btn = Button::new("Install .nro…")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .state(if s.busy {
            rune_kit::State::Disabled
        } else {
            rune_kit::State::Rest
        })
        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
            let opts = FileDialogOptions {
                title: String::from("Select Homebrew .nro apps"),
                ..Default::default()
            };
            tx.open_files(opts, |st: &mut CompanionState, res, _| {
                if let Ok(Some(files)) = res {
                    let mut added = false;
                    for p in files {
                        if p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("nro"))
                        {
                            let item = kanso_sync::classify_path(&p);
                            if !st.queue.iter().any(|q| q.source_path == item.source_path) {
                                st.queue.push(item);
                                added = true;
                            }
                        }
                    }
                    if added {
                        st.tab = NavTab::Transfer;
                    }
                }
            });
        })
        .build(k)
        .key("install-nro-btn");

    let header = page_header_with_action(
        "Set up your console",
        "Select homebrew, emulators, and tools to install on your Switch 2.",
        row()
            .gap(8.0)
            .center_y()
            .child(install_nro_btn)
            .child(install_btn),
        k,
    );

    let connected = s.target != DeviceTarget::None;
    let preflight_row = row()
        .gap(8.0)
        .child(status_badge(
            "kaiHEN",
            connected.then_some(s.preflight.has_kaihen),
            k,
        ))
        .child(status_badge(
            "Kanso",
            connected.then_some(s.preflight.has_kanso),
            k,
        ))
        .child(status_badge(
            "prod.keys",
            connected.then_some(s.preflight.has_prod_keys),
            k,
        ))
        .child(status_badge(
            "Default /hbmenu",
            connected.then_some(s.preflight.has_default_hbmenu),
            k,
        ));

    let mut console = col().w(0.0).grow(1.0).min_w(0.0).gap(10.0);
    let mut apps = col().w(0.0).grow(1.0).min_w(0.0).gap(10.0);
    for (heading, categories) in [
        (
            "Console setup",
            &[PackageCategory::System, PackageCategory::Launcher][..],
        ),
        ("Emulators", &[PackageCategory::Emulator][..]),
        ("Tools", &[PackageCategory::Tool][..]),
    ] {
        let mut package_group = group()
            .fill(c.layer_01.alpha(0.75))
            .border(1.0, c.border_weak);
        for (index, spec) in s
            .registry
            .packages
            .iter()
            .filter(|spec| categories.contains(&spec.category))
            .enumerate()
        {
            if index > 0 {
                package_group = package_group.child(el().px(16.0).w_full().child(rule(k)));
            }
            let id = spec.id.clone();
            let checked = s.selected_ids.iter().any(|x| x == &id);
            let id_toggle = id.clone();

            let mut pkg_row = col()
                .w_full()
                .px(12.0)
                .py(5.0)
                .gap(0.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(10.0)
                        .child(
                            Checkbox::new(checked)
                                .label(spec.name.clone())
                                .hide_label()
                                .state(if s.busy {
                                    rune_kit::State::Disabled
                                } else {
                                    rune_kit::State::Rest
                                })
                                .on_toggle(move |st: &mut CompanionState| {
                                    if let Some(pos) =
                                        st.selected_ids.iter().position(|x| x == &id_toggle)
                                    {
                                        st.selected_ids.remove(pos);
                                    } else {
                                        st.selected_ids.push(id_toggle.clone());
                                    }
                                })
                                .build(k)
                                .gap(6.0)
                                .grow(1.0)
                                .min_w(0.0)
                                .child(
                                    text(spec.name.clone())
                                        .font(k.ty.ui_medium)
                                        .color(c.std_text)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .truncate()
                                        .a11y_hidden(),
                                )
                                .help(spec.summary.clone())
                                .key(format!("pkg-{}", spec.id)),
                        )
                        .child({
                            let installed_ver = s
                                .preflight
                                .installed
                                .packages
                                .iter()
                                .find(|r| r.id == spec.id)
                                .map(|r| r.version.as_str());
                            let latest = normalize_version(&spec.version);
                            let mut meta = row().gap(6.0).center_y();
                            match installed_ver {
                                Some("installed") => {
                                    meta = meta
                                        .child(package_status("Installed", c.success.fg, k))
                                        .child(tag(&format!("v{latest}"), k));
                                }
                                Some(cur) => {
                                    let cur_clean = normalize_version(cur);
                                    if cur_clean != latest {
                                        meta = meta.child(package_status(
                                            &format!("v{cur_clean} → v{latest}"),
                                            c.warning.fg,
                                            k,
                                        ));
                                    } else {
                                        meta = meta.child(package_status(
                                            &format!("v{cur_clean}"),
                                            c.success.fg,
                                            k,
                                        ));
                                    }
                                }
                                None => {
                                    meta = meta.child(tag(&format!("v{latest}"), k));
                                }
                            }
                            meta
                        }),
                )
                .child(
                    text(package_caption(&spec.id, &spec.summary))
                        .font(FOOTNOTE)
                        .color(c.text_weak)
                        .truncate()
                        .help(spec.summary.clone())
                        .pl(28.0),
                );

            if spec.id == "kanso" && checked {
                pkg_row = pkg_row.child(
                    row().pl(28.0).pt(3.0).child(
                        Switch::new(s.set_default_launcher)
                            .label("Use Kanso by default")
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
                        row().pl(28.0).pt(4.0).center_y().child(
                            SegmentedControl::new(
                                &["Civ VII", "SmileBASIC", "SD update"],
                                Some(ep_idx),
                            )
                            .fit()
                            .label("kaiHEN entrypoint")
                            .help(0, "Civilization VII (CivSwitch)")
                            .help(1, "Export the SmileBASIC bootstrap")
                            .help(2, "Update SD files only")
                            .on_pick(|st: &mut CompanionState, idx, _| {
                                st.kaihen_entrypoint = match idx {
                                    0 => KaiHenEntrypoint::Civ7,
                                    1 => KaiHenEntrypoint::SmileBasic,
                                    _ => KaiHenEntrypoint::SdUpdateOnly,
                                };
                            })
                            .build(&segment_kit(k))
                            .key("kaihen-entrypoint"),
                        ),
                    )
                    .child(
                        text(match s.kaihen_entrypoint {
                            KaiHenEntrypoint::Civ7 => {
                                "Start from Civilization VII. Config is kept."
                            }
                            KaiHenEntrypoint::SmileBasic => {
                                "Export a bootstrap for SmileBASIC. Config is kept."
                            }
                            KaiHenEntrypoint::SdUpdateOnly => {
                                "Update SD files. Existing config is kept."
                            }
                        })
                        .font(FOOTNOTE)
                        .color(c.text_weak)
                        .wrap()
                        .pl(28.0),
                    );
            }

            package_group = package_group.child(pkg_row);
        }
        let section = col()
            .w_full()
            .gap(5.0)
            .child(text(heading).font(HEADLINE).color(c.text_weak).pl(4.0))
            .child(package_group);
        if heading == "Emulators" {
            apps = apps.child(section);
        } else {
            console = console.child(section);
        }
    }

    let scroll_area = col()
        .key("setup-viewport")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(
            row()
                .key("setup-packages")
                .w_full()
                .gap(20.0)
                .child(console)
                .child(apps),
        );

    let mut out = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .child(header)
        .child(preflight_row)
        .child(scroll_area);
    if let Some(prog) = build_progress_strip(s, None, k) {
        out = out.child(prog);
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

fn build_transfer_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let transfer_btn = Button::new(format!(
        "Transfer {} {}",
        s.queue.len(),
        if s.queue.len() == 1 { "item" } else { "items" }
    ))
    .variant(ButtonVariant::Contrast)
    .control_size(ControlSize::Regular)
    .state(if s.queue.is_empty() || s.busy || s.target == DeviceTarget::None {
        rune_kit::State::Disabled
    } else {
        rune_kit::State::Rest
    })
    .on_press(|st: &mut CompanionState| {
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
    })
    .build(k)
    .key("start-transfer-btn");

    let header = page_header_with_action(
        "Transfer your library",
        "Add games, ROMs, homebrew (.nro) and mods. Kanso puts each file in the right place.",
        transfer_btn,
        k,
    );
    let accent = c.bg_accent;
    let choose_button = Button::new("Choose files…")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
            let opts = FileDialogOptions {
                title: String::from("Add games, ROMs, .nro apps, or mods"),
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
        .key("choose-files-btn");
    let drop_copy = col()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text("Drop games, ROMs, .nro apps or mods here")
                .font(HEADLINE)
                .color(c.std_text),
        )
        .child(
            text("Switch games · Retro ROMs · Homebrew (.nro → Apps) · Mod archives")
                .font(FOOTNOTE)
                .color(c.text_weak),
        );
    let dropzone = col()
        .key("drop-zone")
        .w_full()
        .h(if s.queue.is_empty() { 124.0 } else { 64.0 })
        .radius(CARD_RADIUS)
        .center()
        .gap(8.0)
        .fill(if s.drop_hover {
            Color { a: 0.14, ..accent }
        } else {
            c.layer_01.alpha(0.75)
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
        .child(if s.queue.is_empty() {
            col()
                .center()
                .gap(8.0)
                .child(drop_copy)
                .child(choose_button)
        } else {
            row()
                .w_full()
                .px(16.0)
                .gap(12.0)
                .center_y()
                .child(drop_copy.grow(1.0))
                .child(choose_button)
        });

    let queue_header = row()
        .w_full()
        .center_y()
        .gap(16.0)
        .child(
            text(format!("Transfer queue ({})", s.queue.len()))
                .font(HEADLINE)
                .color(c.text_weak),
        )
        .child(spacer())
        .child(
            Switch::new(s.sync_covers)
                .label("Sync HD covers")
                .on_toggle(|st: &mut CompanionState| st.sync_covers = !st.sync_covers)
                .build(k)
                .key("sync-covers-switch"),
        );
    let mut queue_col = group()
        .fill(c.layer_01.alpha(0.75))
        .border(1.0, c.border_weak);
    if s.queue.is_empty() {
        queue_col = queue_col.child(
            col()
                .w_full()
                .padding(24.0)
                .gap(4.0)
                .child(
                    text("Your queue is empty")
                        .font(k.ty.ui_medium)
                        .color(c.std_text),
                )
                .child(
                    text("Add files above. Each item goes to the right folder on your console.")
                        .font(CAPTION)
                        .color(c.text_weak)
                        .wrap(),
                ),
        );
    } else {
        for (idx, item) in s.queue.iter().enumerate() {
            if idx > 0 {
                queue_col = queue_col.child(el().w_full().px(16.0).child(rule(k)));
            }
            queue_col = queue_col.child(
                row()
                    .key(format!("queue-{idx}"))
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .center_y()
                    .gap(10.0)
                    .child(el().w(64.0).child(tag(item.kind.badge(), k)))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(item.display_name.clone())
                                    .font(k.ty.ui_medium)
                                    .color(c.std_text)
                                    .truncate()
                                    .help(item.display_name.clone()),
                            )
                            .child(
                                text(item.target_sd_path.clone())
                                    .font(CAPTION)
                                    .color(c.text_weak)
                                    .truncate_middle()
                                    .help(item.target_sd_path.clone()),
                            ),
                    )
                    .child(
                        text(format_bytes(item.size_bytes))
                            .font(CAPTION)
                            .color(c.text_weak),
                    )
                    .child(
                        Button::new("Remove")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Regular)
                            .state(if s.busy {
                                rune_kit::State::Disabled
                            } else {
                                rune_kit::State::Rest
                            })
                            .on_press(move |st: &mut CompanionState| {
                                if idx < st.queue.len() {
                                    st.queue.remove(idx);
                                }
                            })
                            .build(k)
                            .key(format!("remove-queue-{idx}")),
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

    let mut out = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .child(header)
        .child(dropzone)
        .child(queue_header)
        .child(scroll_area);
    if let Some(prog) = build_progress_strip(s, None, k) {
        out = out.child(prog);
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

fn build_updates_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let updates = diff_updates(&s.registry, &s.preflight.installed);
    let outdated_ids: Vec<String> = updates
        .iter()
        .filter(|u| u.needs_update)
        .map(|u| u.spec.id.clone())
        .collect();

    let update_button = Button::new(format!("Update all ({})", outdated_ids.len()))
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .state(
            if outdated_ids.is_empty() || s.busy || s.target == DeviceTarget::None {
                rune_kit::State::Disabled
            } else {
                rune_kit::State::Rest
            },
        )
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
        .key("update-all-btn");

    let header = page_header_with_action(
        "Manage updates",
        "The latest for your launcher, emulators and console tools.",
        update_button,
        k,
    );

    let mut left = group()
        .fill(c.layer_01.alpha(0.75))
        .border(1.0, c.border_weak);
    let mut right = group()
        .fill(c.layer_01.alpha(0.75))
        .border(1.0, c.border_weak);
    let split = updates.len().div_ceil(2);
    for (index, u) in updates.into_iter().enumerate() {
        let latest_clean = normalize_version(&u.spec.version);
        let cur_badge = match &u.installed_version {
            Some(v) if v == "installed" => package_status("Installed", c.success.fg, k),
            Some(v) if u.needs_update => package_status(
                &format!("v{} → v{latest_clean}", normalize_version(v)),
                c.warning.fg,
                k,
            ),
            Some(v) => package_status(
                &format!("v{} · Up to date", normalize_version(v)),
                c.success.fg,
                k,
            ),
            None => tag(&format!("Available v{latest_clean}"), k),
        };
        let pkg_id = u.spec.id.clone();
        let pkg_name = u.spec.name.clone();
        let btn_label = if u.needs_update && u.installed_version.is_some() {
            "Update"
        } else if u.installed_version.is_some() {
            "Reinstall"
        } else {
            "Install"
        };

        let package_row = row()
            .key(format!("update-row-{}", u.spec.id))
            .w_full()
            .px(12.0)
            .py(8.0)
            .center_y()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(pkg_name)
                            .font(k.ty.ui_medium)
                            .color(c.std_text)
                            .truncate(),
                    )
                    .child(row().child(cur_badge)),
            )
            .child(
                Button::new(btn_label)
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Regular)
                    .state(if s.busy || s.target == DeviceTarget::None {
                        rune_kit::State::Disabled
                    } else {
                        rune_kit::State::Rest
                    })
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
                    .build(k)
                    .key(format!("update-{}", u.spec.id)),
            );
        let destination = if index < split { &mut left } else { &mut right };
        let mut column = std::mem::replace(destination, col());
        if index != 0 && index != split {
            column = column.child(el().w_full().px(12.0).child(rule(k)));
        }
        *destination = column.child(package_row);
    }

    let scroll_area = col()
        .key("updates-viewport")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(
            row()
                .key("updates-packages")
                .w_full()
                .gap(20.0)
                .child(left.w(0.0).grow(1.0).min_w(0.0))
                .child(right.w(0.0).grow(1.0).min_w(0.0)),
        );

    let mut out = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .child(header)
        .child(text("Your packages").font(HEADLINE).color(c.text_weak).pl(4.0))
        .child(scroll_area);
    if let Some(prog) = build_progress_strip(s, Some("update-progress"), k) {
        out = out.child(prog);
    }
    if s.requires_reboot {
        out = out.child(
            Callout::warning()
                .title("Console Reboot Required")
                .description("kaiHEN LayeredFS installs once per boot. Fully reboot your Switch 2 and re-run your kaiHEN entrypoint before opening games.")
                .build(k).fill(c.layer_01).border(1.0, c.border_weak).radius(CARD_RADIUS),
        );
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

fn tag(label: &str, k: &Kit) -> El {
    el().px(8.0)
        .py(2.0)
        .radius(10.0)
        .fill(k.c.surface_raised)
        .border(1.0, k.c.border_weak)
        .child(text(label).font(FOOTNOTE).color(k.c.text_weak))
}

fn package_status(label: &str, dot: Color, k: &Kit) -> El {
    row()
        .gap(6.0)
        .center_y()
        .px(8.0)
        .py(2.0)
        .radius(10.0)
        .fill(k.c.surface_raised)
        .border(1.0, k.c.border_weak)
        .child(el().size(6.0, 6.0).radius(3.0).fill(dot))
        .child(text(label).font(FOOTNOTE).color(k.c.text_weak))
}

fn status_badge(label: &str, status: Option<bool>, k: &Kit) -> El {
    row()
        .gap(6.0)
        .center_y()
        .px(10.0)
        .py(4.0)
        .radius(14.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(if status == Some(true) {
                    k.c.success.fg
                } else {
                    k.c.text_faint
                }),
        )
        .child(
            text(format!(
                "{label} · {}",
                match status {
                    Some(true) => "Ready",
                    Some(false) => "Missing",
                    None => "Not checked",
                }
            ))
            .font(FOOTNOTE)
            .color(k.c.text_weak),
        )
}

fn build_status_banner(s: &CompanionState, k: &Kit) -> Option<El> {
    let (variant, title, desc) = s.status_banner.as_ref()?;
    Some(
        Callout::new()
            .variant(*variant)
            .title(title.clone())
            .description(desc.clone())
            .build(k)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_weak)
            .radius(CARD_RADIUS),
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

fn package_caption<'a>(id: &str, fallback: &'a str) -> &'a str {
    match id {
        "kaihen" => "Homebrew support and game mods",
        "kanso" => "Game library, covers and USB transfer",
        "hbmenu" => "The original homebrew launcher",
        "mgba" => "Game Boy Advance and Game Boy Color",
        "melonds" => "Nintendo DS",
        "ppsspp" => "PlayStation Portable",
        "retroarch" => "Retro consoles and arcade cores",
        "ns2xusbdirect" => "Optional standalone USB transfer",
        _ => fallback,
    }
}
