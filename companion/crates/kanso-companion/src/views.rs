use std::path::PathBuf;

use kanso_sync::{
    CompanionUpdateInfo, FpsPreset, InstalledNxb, KaiHenEntrypoint, NxbChoice, NxbReleaseStatus, NxbSource,
    PackageCategory, PackageRegistry, PreflightStatus, ResolutionPreset, Switch2BuildOptions, Switch2BuildReport,
    TransferItem, diff_updates, normalize_version, release_to_offer,
};
use rune::{
    Color, Cursor, Cx, DragItem, DragOutcome, El, FileDialogError, FileDialogOptions, ScrollSpec, Tx, col, el, row,
    spacer, text,
};
use rune_kit::{
    Button, ButtonVariant, Callout, CalloutVariant, Checkbox, ControlSize, Kit, Progress, SegmentedControl, Switch,
};

use crate::chrome::{connection_bar, rule, top_bar};
use crate::theme::{BODY_STRONG, CAPTION, CARD_RADIUS, CONTENT_WIDTH, FOOTNOTE, HEADLINE, PAGE_TITLE, segment_kit};
use crate::worker::{DeviceTarget, WorkerCmd, send_cmd};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum NavTab {
    #[default]
    Transfer,
    Build,
    Apps,
}

impl NavTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Transfer => "Transfer",
            Self::Build => "Build",
            Self::Apps => "Apps",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Switch2BuildState {
    pub input_path: Option<PathBuf>,
    pub input_graphics: Option<kanso_sync::InputGraphics>,
    pub keys_path: Option<PathBuf>,
    pub nxb_path: Option<PathBuf>,
    /// Where `nxb_path` comes from and its version.
    pub nxb_choice: Option<NxbChoice>,
    /// True until the worker has looked for nxb.
    pub nxb_detecting: bool,
    /// The downloaded nxkit release, also when a developer build is used instead.
    pub nxb_installed: Option<InstalledNxb>,
    /// The newest nxkit release on GitHub, once checked.
    pub nxb_latest: Option<NxbReleaseStatus>,
    pub auto_deploy: bool,
    pub copy_game: bool,
    pub drop_hover: bool,
    pub last_report: Option<Switch2BuildReport>,
    pub log_lines: Vec<String>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SetupStep {
    #[default]
    Connect,
    System,
    Apps,
    Review,
}

impl SetupStep {
    fn index(self) -> usize {
        match self {
            Self::Connect => 0,
            Self::System => 1,
            Self::Apps => 2,
            Self::Review => 3,
        }
    }

    fn prev(self) -> Option<Self> {
        match self {
            Self::Connect => None,
            Self::System => Some(Self::Connect),
            Self::Apps => Some(Self::System),
            Self::Review => Some(Self::Apps),
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Connect => Some(Self::System),
            Self::System => Some(Self::Apps),
            Self::Apps => Some(Self::Review),
            Self::Review => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupWizardState {
    pub step: SetupStep,
    pub completed: bool,
}

/// The bug report zip of the last "Report Issue". The user drags its card into the GitHub issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportZip {
    pub path: PathBuf,
    /// A drop target took the file (the issue box in the browser).
    pub attached: bool,
}

pub struct CompanionState {
    pub tab: NavTab,
    pub setup_wizard: Option<SetupWizardState>,
    pub registry: PackageRegistry,
    pub selected_ids: Vec<String>,
    pub set_default_launcher: bool,
    pub kaihen_entrypoint: KaiHenEntrypoint,
    pub sync_covers: bool,
    pub target: DeviceTarget,
    pub device_label: String,
    pub usb_error: Option<String>,
    pub available_sds: Vec<PathBuf>,
    pub preflight: PreflightStatus,
    pub queue: Vec<TransferItem>,
    pub drop_hover: bool,
    pub build: Switch2BuildState,
    pub busy: bool,
    pub progress_frac: f32,
    pub progress_label: String,
    pub status_banner: Option<(CalloutVariant, String, String)>,
    /// Worker jobs that "Update all" queued after the running one. The window stays busy until they finish.
    pub jobs_left: u32,
    /// True while the jobs of one "Update all" run.
    pub in_batch: bool,
    pub report_zip: Option<ReportZip>,
    pub requires_reboot: bool,
    pub companion_update: Option<CompanionUpdateInfo>,
    pub cmd_tx: Option<std::sync::mpsc::Sender<WorkerCmd>>,
}

pub fn report_dialog_error(st: &mut CompanionState, err: FileDialogError) {
    st.status_banner = Some((CalloutVariant::Danger, String::from("File Dialog Failed"), err.to_string()));
}

pub fn open_setup_wizard(s: &mut CompanionState) {
    s.setup_wizard = Some(SetupWizardState::default());
    s.status_banner = None;
    let is_installed = |id: &str| s.preflight.installed.packages.iter().any(|r| r.id == id);
    let recommended: Vec<String> = s
        .registry
        .packages
        .iter()
        .filter(|p| (p.default_selected || p.id == "kaihen") && !is_installed(&p.id))
        .map(|p| p.id.clone())
        .collect();
    if !recommended.is_empty() {
        s.selected_ids = recommended;
    }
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
    let content = if let Some(wiz) = &s.setup_wizard {
        build_setup_wizard(s, wiz, k)
    } else {
        match s.tab {
            NavTab::Transfer => build_transfer_view(s, k),
            NavTab::Build => build_recomp_view(s, k),
            NavTab::Apps => build_apps_view(s, k),
        }
    };
    let mut page_inner = col().key("page-content").w_full().max_w(CONTENT_WIDTH).min_w(0.0).h_full().min_h(0.0);
    if s.setup_wizard.is_none() {
        if let Some(banner) = build_companion_update_banner(s, k) {
            page_inner = page_inner.gap(12.0).child(banner);
        }
    }
    page_inner = page_inner.child(content);

    col()
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .instant_changes()
        .motion(rune::Spring::NONE)
        .hover_motion_within(rune::Anim::INSTANT, rune::Anim::INSTANT)
        .child(top_bar(s, k, cx.chrome_insets(), cx.window_size().0))
        .child(row().grow(1.0).min_h(0.0).w_full().padding(24.0).center().child(page_inner))
        .child(connection_bar(s, k))
}

fn build_companion_update_banner(s: &CompanionState, k: &Kit) -> Option<El> {
    let up = s.companion_update.as_ref()?;
    let c = &k.c;
    let info_clone = up.clone();
    Some(
        row()
            .key("companion-update-banner")
            .w_full()
            .px(14.0)
            .py(10.0)
            .radius(CARD_RADIUS)
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .center_y()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(format!("Kanso Companion v{} is available", up.latest_version))
                            .font(BODY_STRONG)
                            .color(c.std_text)
                            .truncate(),
                    )
                    .child(
                        text("Includes USB MTP fixes, game detection & cover sync.")
                            .font(CAPTION)
                            .color(c.text_weak)
                            .truncate(),
                    ),
            )
            .child(
                Button::new("Later")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                    .on_press(|st: &mut CompanionState| {
                        st.companion_update = None;
                    })
                    .build(k)
                    .key("companion-update-dismiss"),
            )
            .child(
                Button::new("Update & Restart")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                    .on_press(move |st: &mut CompanionState| {
                        st.busy = true;
                        st.progress_frac = 0.05;
                        st.progress_label = format!("Downloading Companion v{}…", info_clone.latest_version);
                        st.status_banner = None;
                        send_cmd(&st.cmd_tx, WorkerCmd::SelfUpdate(info_clone.clone()));
                    })
                    .build(k)
                    .key("companion-update-btn"),
            ),
    )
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
                .gap(3.0)
                .child(text(title).font(PAGE_TITLE).color(k.c.std_text))
                .child(text(subtitle).font(CAPTION).color(k.c.text_weak).wrap()),
        )
        .child(action)
}

fn build_progress_strip(s: &CompanionState, key: Option<&str>, k: &Kit) -> Option<El> {
    if !s.busy {
        return None;
    }
    let bar = Progress::new(Some(s.progress_frac)).label(s.progress_label.clone()).show_value().build(k);
    Some(match key {
        Some(id) => bar.key(id),
        None => bar,
    })
}

fn group() -> El {
    col().w_full().radius(CARD_RADIUS)
}

fn build_package_checkbox_row(s: &CompanionState, spec: &kanso_sync::PackageSpec, k: &Kit) -> El {
    let c = &k.c;
    let id = spec.id.clone();
    let checked = s.selected_ids.iter().any(|x| x == &id);
    let id_toggle = id.clone();

    let mut pkg_row = col()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    Checkbox::new(checked)
                        .label(spec.name.clone())
                        .hide_label()
                        .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                        .on_toggle(move |st: &mut CompanionState| {
                            if let Some(pos) = st.selected_ids.iter().position(|x| x == &id_toggle) {
                                st.selected_ids.remove(pos);
                            } else {
                                st.selected_ids.push(id_toggle.clone());
                            }
                        })
                        .build(k)
                        .gap(8.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(spec.name.clone())
                                .font(BODY_STRONG)
                                .color(c.std_text)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .a11y_hidden(),
                        )
                        .help(spec.summary.clone())
                        .key(format!("pkg-{}", spec.id)),
                )
                .child(version_badge_for_setup(s, spec, k)),
        )
        .child(text(package_caption(&spec.id, &spec.summary)).font(CAPTION).color(c.text_weak).wrap().pl(28.0));

    if spec.id == "kanso" && checked {
        pkg_row = pkg_row.child(
            row().pl(28.0).pt(6.0).child(
                el().px(12.0).py(8.0).radius(k.radius.md).fill(c.layer_02).border(1.0, c.border_weak).child(
                    Switch::new(s.set_default_launcher)
                        .label("Use Kanso as default launcher (replaces /hbmenu.nro)")
                        .on_toggle(|st: &mut CompanionState| {
                            st.set_default_launcher = !st.set_default_launcher;
                        })
                        .build(k)
                        .key("default-hbmenu-switch"),
                ),
            ),
        );
    }

    if spec.id == "kaihen" && checked {
        let ep_idx = match s.kaihen_entrypoint {
            KaiHenEntrypoint::Civ7 => 0,
            KaiHenEntrypoint::SmileBasic => 1,
            KaiHenEntrypoint::SdUpdateOnly => 2,
        };
        pkg_row = pkg_row.child(
            col()
                .pl(28.0)
                .pt(6.0)
                .gap(6.0)
                .child(
                    row().center_y().child(
                        SegmentedControl::new(&["Civ VII", "SmileBASIC", "SD update"], Some(ep_idx))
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
                        KaiHenEntrypoint::Civ7 => "Copies bootstrap.bin to /kaihen/bin/ for Civilization VII.",
                        KaiHenEntrypoint::SmileBasic => "Exports kaihen-bootstrap.bin to Downloads for SmileBASIC.",
                        KaiHenEntrypoint::SdUpdateOnly => "Updates SD files and preserves /kaihen/config/kaihen.ini.",
                    })
                    .font(FOOTNOTE)
                    .color(c.text_weak)
                    .wrap(),
                ),
        );
    }

    pkg_row
}

fn build_setup_wizard(s: &CompanionState, wiz: &SetupWizardState, k: &Kit) -> El {
    let c = &k.c;
    let connected = s.target != DeviceTarget::None;

    let steps = [
        (SetupStep::Connect, "1. Connect"),
        (SetupStep::System, "2. System"),
        (SetupStep::Apps, "3. Emulators"),
        (SetupStep::Review, "4. Install"),
    ];
    let mut stepper = row().key("wizard-stepper").w_full().gap(8.0);
    for (idx, (step, label)) in steps.into_iter().enumerate() {
        let active = wiz.step == step;
        let done = wiz.completed || step.index() < wiz.step.index();
        let pill = el()
            .key(format!("wizard-step-{idx}"))
            .grow(1.0)
            .w(0.0)
            .h(32.0)
            .px(10.0)
            .center()
            .radius(k.radius.md)
            .cursor(if s.busy || wiz.completed { Cursor::Default } else { Cursor::Pointer })
            .fill(if active { c.layer_02 } else { c.layer_01.alpha(0.7) })
            .border(1.0, if active { c.border_focus } else { c.border_weak })
            .on_press(move |st: &mut CompanionState| {
                if !st.busy {
                    if let Some(w) = &mut st.setup_wizard {
                        if !w.completed {
                            w.step = step;
                        }
                    }
                }
            })
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(el().size(6.0, 6.0).radius(3.0).fill(if done {
                        c.success.fg
                    } else if active {
                        c.bg_accent
                    } else {
                        c.text_faint
                    }))
                    .child(text(label).font(CAPTION).color(if active || done { c.std_text } else { c.text_weak })),
            );
        stepper = stepper.child(pill);
    }

    let step_body = match wiz.step {
        SetupStep::Connect => {
            let mut body = col()
                .w_full()
                .gap(14.0)
                .child(
                    col().gap(4.0).child(text("Connect your Switch 2").font(PAGE_TITLE).color(c.std_text)).child(
                        text("Connect over USB-C while Kanso is open, or choose your microSD card root.")
                            .font(CAPTION)
                            .color(c.text_weak)
                            .wrap(),
                    ),
                )
                .child(
                    col()
                        .w_full()
                        .padding(18.0)
                        .gap(12.0)
                        .radius(CARD_RADIUS)
                        .fill(c.layer_01)
                        .border(1.0, c.border_weak)
                        .child(
                            row()
                                .w_full()
                                .gap(10.0)
                                .center_y()
                                .child(el().size(8.0, 8.0).radius(4.0).fill(if connected {
                                    c.success.fg
                                } else {
                                    c.text_faint
                                }))
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(2.0)
                                        .child(
                                            text(if connected {
                                                s.device_label.clone()
                                            } else {
                                                String::from("Waiting for Switch 2 or microSD card")
                                            })
                                            .font(HEADLINE)
                                            .color(c.std_text),
                                        )
                                        .child(
                                            text(if connected {
                                                String::from("Ready. Continue to choose your system and emulator packages.")
                                            } else if let Some(err) = &s.usb_error {
                                                format!("USB device found, but connection failed: {err}")
                                            } else {
                                                String::from("You can also plug in via USB at any point before installing.")
                                            })
                                            .font(CAPTION)
                                            .color(if !connected && s.usb_error.is_some() {
                                                c.danger.fg
                                            } else {
                                                c.text_weak
                                            })
                                            .wrap(),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .gap(8.0)
                                .child(
                                    Button::new("Scan USB")
                                        .variant(ButtonVariant::Outline)
                                        .control_size(ControlSize::Regular)
                                        .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                                        .on_press(|st: &mut CompanionState| {
                                            send_cmd(&st.cmd_tx, WorkerCmd::Scan(None));
                                        })
                                        .build(k)
                                        .key("wizard-scan-btn"),
                                )
                                .child(
                                    Button::new("Select microSD…")
                                        .variant(ButtonVariant::Neutral)
                                        .control_size(ControlSize::Regular)
                                        .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                                        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
                                            let opts = FileDialogOptions {
                                                title: String::from("Select Switch 2 microSD root folder"),
                                                ..Default::default()
                                            };
                                            tx.open_folder(opts, |st: &mut CompanionState, res, _| match res {
                                                Ok(Some(path)) => {
                                                    send_cmd(&st.cmd_tx, WorkerCmd::Scan(Some(path)));
                                                }
                                                Ok(None) => {}
                                                Err(err) => report_dialog_error(st, err),
                                            });
                                        })
                                        .build(k)
                                        .key("wizard-pick-sd-btn"),
                                ),
                        ),
                );
            if connected {
                body = body.child(build_preflight_badges(s, k));
            }
            body
        }
        SetupStep::System => {
            let mut card = group().fill(c.layer_01).border(1.0, c.border_weak);
            let specs: Vec<&kanso_sync::PackageSpec> = s
                .registry
                .packages
                .iter()
                .filter(|p| matches!(p.category, PackageCategory::System | PackageCategory::Launcher))
                .collect();
            for (idx, spec) in specs.into_iter().enumerate() {
                if idx > 0 {
                    card = card.child(el().px(14.0).w_full().child(rule(k)));
                }
                card = card.child(build_package_checkbox_row(s, spec, k));
            }
            col()
                .w_full()
                .gap(12.0)
                .child(
                    col().gap(4.0).child(text("System & launcher").font(PAGE_TITLE).color(c.std_text)).child(
                        text("Select kaiHEN, Kanso Launcher and optional Homebrew Menu.")
                            .font(CAPTION)
                            .color(c.text_weak)
                            .wrap(),
                    ),
                )
                .child(card)
        }
        SetupStep::Apps => {
            let mut card = group().fill(c.layer_01).border(1.0, c.border_weak);
            let specs: Vec<&kanso_sync::PackageSpec> = s
                .registry
                .packages
                .iter()
                .filter(|p| matches!(p.category, PackageCategory::Emulator | PackageCategory::Tool))
                .collect();
            for (idx, spec) in specs.into_iter().enumerate() {
                if idx > 0 {
                    card = card.child(el().px(14.0).w_full().child(rule(k)));
                }
                card = card.child(build_package_checkbox_row(s, spec, k));
            }
            col()
                .w_full()
                .gap(12.0)
                .child(
                    col().gap(4.0).child(text("Emulators & tools").font(PAGE_TITLE).color(c.std_text)).child(
                        text("Pick the emulators and tools to set up alongside Kanso.")
                            .font(CAPTION)
                            .color(c.text_weak)
                            .wrap(),
                    ),
                )
                .child(card)
        }
        SetupStep::Review => {
            if wiz.completed {
                let mut done_col = col().w_full().gap(14.0).child(
                    col().gap(4.0).child(text("Switch 2 setup complete").font(PAGE_TITLE).color(c.std_text)).child(
                        text("Your selected system files, launcher and emulators are installed.")
                            .font(CAPTION)
                            .color(c.text_weak)
                            .wrap(),
                    ),
                );
                if let Some(banner) = build_status_banner(s, k) {
                    done_col = done_col.child(banner);
                }
                done_col = done_col.child(
                    row().child(
                        Button::new("Done — Go to Transfer")
                            .variant(ButtonVariant::Contrast)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut CompanionState| {
                                st.setup_wizard = None;
                                st.status_banner = None;
                                st.tab = NavTab::Transfer;
                            })
                            .build(k)
                            .key("wizard-done-btn"),
                    ),
                );
                done_col
            } else {
                let selected_specs: Vec<&kanso_sync::PackageSpec> =
                    s.registry.packages.iter().filter(|p| s.selected_ids.iter().any(|id| id == &p.id)).collect();
                let mut summary_card = group().fill(c.layer_01).border(1.0, c.border_weak);
                summary_card = summary_card.child(
                    row()
                        .w_full()
                        .px(14.0)
                        .py(10.0)
                        .center_y()
                        .child(text("Target console").font(CAPTION).color(c.text_weak))
                        .child(spacer())
                        .child(
                            text(if connected { s.device_label.clone() } else { String::from("Not connected") })
                                .font(BODY_STRONG)
                                .color(if connected { c.std_text } else { c.warning.fg }),
                        ),
                );
                if selected_specs.is_empty() {
                    summary_card =
                        summary_card.child(el().px(14.0).w_full().child(rule(k))).child(el().px(14.0).py(12.0).child(
                            text("No packages selected. Go back to choose packages.").font(CAPTION).color(c.text_weak),
                        ));
                } else {
                    for spec in &selected_specs {
                        let ver_text = if spec.unreleased {
                            if detect_local_kanso_nro().is_some() {
                                format!("Local v{}", normalize_version(&spec.version))
                            } else {
                                String::from("Unreleased")
                            }
                        } else {
                            format!("v{}", normalize_version(&spec.version))
                        };
                        summary_card = summary_card.child(el().px(14.0).w_full().child(rule(k))).child(
                            row()
                                .w_full()
                                .px(14.0)
                                .py(8.0)
                                .center_y()
                                .child(text(spec.name.clone()).font(BODY_STRONG).color(c.std_text))
                                .child(spacer())
                                .child(tag(&ver_text, k)),
                        );
                    }
                }
                if s.selected_ids.iter().any(|id| id == "kaihen") {
                    summary_card = summary_card.child(el().px(14.0).w_full().child(rule(k))).child(
                        row()
                            .w_full()
                            .px(14.0)
                            .py(8.0)
                            .center_y()
                            .child(text("kaiHEN entrypoint").font(CAPTION).color(c.text_weak))
                            .child(spacer())
                            .child(text(s.kaihen_entrypoint.label()).font(CAPTION).color(c.std_text)),
                    );
                }

                let mut rev = col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        col().gap(4.0).child(text("Review & install").font(PAGE_TITLE).color(c.std_text)).child(
                            text("Confirm your target and packages. Existing kaihen.ini configs are preserved.")
                                .font(CAPTION)
                                .color(c.text_weak)
                                .wrap(),
                        ),
                    )
                    .child(summary_card);
                if let Some(prog) = build_progress_strip(s, None, k) {
                    rev = rev.child(prog);
                }
                if let Some(banner) = build_status_banner(s, k) {
                    rev = rev.child(banner);
                }
                rev
            }
        }
    };

    let mut sheet = col()
        .key("setup-wizard")
        .w_full()
        .max_w(640.0)
        .h_full()
        .min_h(0.0)
        .gap(14.0)
        .child(stepper)
        .child(col().grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(step_body));

    if !wiz.completed {
        let back_label = if wiz.step == SetupStep::Connect { "Cancel" } else { "Back" };
        let back_btn = Button::new(back_label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
            .on_press(|st: &mut CompanionState| {
                if let Some(w) = &mut st.setup_wizard {
                    if let Some(prev) = w.step.prev() {
                        w.step = prev;
                        st.status_banner = None;
                    } else {
                        st.setup_wizard = None;
                    }
                }
            })
            .build(k)
            .key("wizard-back-btn");

        let primary_btn = if let Some(next_step) = wiz.step.next() {
            Button::new("Continue")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                .on_press(move |st: &mut CompanionState| {
                    if let Some(w) = &mut st.setup_wizard {
                        w.step = next_step;
                    }
                })
                .build(k)
                .key("wizard-next-btn")
        } else {
            Button::new(format!("Install now ({})", s.selected_ids.len()))
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .state(if s.selected_ids.is_empty() || s.busy || !connected {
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
                            registry: Some(st.registry.clone()),
                            selected_ids: st.selected_ids.clone(),
                            set_default_launcher: st.set_default_launcher,
                            kaihen_entrypoint: st.kaihen_entrypoint,
                            local_kanso_nro: local_nro,
                        },
                    );
                })
                .build(k)
                .key("wizard-install-btn")
        };

        sheet =
            sheet.child(rule(k)).child(row().w_full().center_y().child(back_btn).child(spacer()).child(primary_btn));
    }

    row().w_full().h_full().min_h(0.0).center().child(sheet)
}

fn build_transfer_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let transfer_btn =
        Button::new(format!("Transfer {} {}", s.queue.len(), if s.queue.len() == 1 { "item" } else { "items" }))
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Regular)
            .state(if s.queue.is_empty() || s.busy || s.target == DeviceTarget::None {
                rune_kit::State::Disabled
            } else {
                rune_kit::State::Rest
            })
            .on_press(|st: &mut CompanionState| {
                st.busy = true;
                st.progress_frac = 0.05;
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
        "Transfer to Switch 2",
        "Add Switch games, retro ROMs, homebrew (.nro) apps or mod archives.",
        transfer_btn,
        k,
    );
    let accent = c.bg_accent;
    let choose_button = Button::new("Choose files…")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
            let opts =
                FileDialogOptions { title: String::from("Add games, ROMs, .nro apps, or mods"), ..Default::default() };
            tx.open_files(opts, |st: &mut CompanionState, res, _| match res {
                Ok(Some(files)) => {
                    for p in files {
                        let item = kanso_sync::classify_path(&p);
                        if !st.queue.iter().any(|q| q.source_path == item.source_path) {
                            st.queue.push(item);
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => report_dialog_error(st, err),
            });
        })
        .build(k)
        .key("choose-files-btn");
    let drop_copy = col()
        .min_w(0.0)
        .gap(2.0)
        .child(text("Drop games, ROMs, .nro apps or mods here").font(HEADLINE).color(c.std_text))
        .child(
            text("Switch games · Retro ROMs · Homebrew (.nro → Apps) · Mod archives").font(FOOTNOTE).color(c.text_weak),
        );
    let dropzone = col()
        .key("drop-zone")
        .w_full()
        .h(if s.queue.is_empty() { 118.0 } else { 64.0 })
        .radius(CARD_RADIUS)
        .center()
        .gap(8.0)
        .fill(if s.drop_hover { Color { a: 0.14, ..accent } } else { c.layer_01 })
        .border(if s.drop_hover { 2.0 } else { 1.0 }, if s.drop_hover { accent } else { c.border_base })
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
            col().center().gap(8.0).child(drop_copy).child(choose_button)
        } else {
            row().w_full().px(16.0).gap(12.0).center_y().child(drop_copy.grow(1.0)).child(choose_button)
        });

    let mut queue_header = row()
        .w_full()
        .center_y()
        .gap(12.0)
        .child(text(format!("Transfer queue ({})", s.queue.len())).font(HEADLINE).color(c.text_weak))
        .child(spacer());
    if !s.queue.is_empty() && !s.busy {
        queue_header = queue_header.child(
            Button::new("Clear")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut CompanionState| st.queue.clear())
                .build(k)
                .key("clear-queue-btn"),
        );
    }
    queue_header = queue_header
        .child(
            Switch::new(s.sync_covers)
                .label("Sync HD cover after copy")
                .on_toggle(|st: &mut CompanionState| st.sync_covers = !st.sync_covers)
                .build(k)
                .key("sync-covers-switch"),
        )
        .child(
            Button::new("Sync Library Covers")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .state(if s.busy || s.target == DeviceTarget::None {
                    rune_kit::State::Disabled
                } else {
                    rune_kit::State::Rest
                })
                .on_press(|st: &mut CompanionState| {
                    st.busy = true;
                    st.progress_frac = 0.05;
                    st.progress_label = String::from("Scanning library for missing HD covers…");
                    st.status_banner = None;
                    send_cmd(&st.cmd_tx, WorkerCmd::SyncCovers { target: st.target.clone() });
                })
                .build(k)
                .key("sync-covers-btn"),
        );

    let mut queue_col = group().fill(c.layer_01).border(1.0, c.border_weak);
    if s.queue.is_empty() {
        queue_col = queue_col.child(
            col()
                .w_full()
                .padding(20.0)
                .gap(4.0)
                .child(text("Queue is empty").font(BODY_STRONG).color(c.std_text))
                .child(
                    text("Add files above. Kanso routes games, ROMs, homebrew apps and mods automatically.")
                        .font(CAPTION)
                        .color(c.text_weak)
                        .wrap(),
                ),
        );
    } else {
        for (idx, item) in s.queue.iter().enumerate() {
            if idx > 0 {
                queue_col = queue_col.child(el().w_full().px(14.0).child(rule(k)));
            }
            queue_col = queue_col.child(
                row()
                    .key(format!("queue-{idx}"))
                    .w_full()
                    .px(14.0)
                    .py(10.0)
                    .center_y()
                    .gap(10.0)
                    .child(el().w(64.0).child(tag(item.kind.badge(), k)))
                    .child(queue_item_text(item, k))
                    .child(text(format_bytes(item.size_bytes)).font(CAPTION).color(c.text_weak))
                    .child(
                        Button::new("Remove")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Regular)
                            .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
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

    let scroll_area = col().grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(queue_col);

    let mut out = col().w_full().h_full().min_h(0.0).gap(14.0).child(header);
    if s.target != DeviceTarget::None && !s.preflight.has_kaihen && !s.preflight.has_kanso && s.queue.is_empty() {
        out = out.child(
            row()
                .w_full()
                .px(14.0)
                .py(10.0)
                .radius(CARD_RADIUS)
                .fill(c.layer_01)
                .border(1.0, c.border_base)
                .center_y()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text("New Switch 2 detected").font(BODY_STRONG).color(c.std_text))
                        .child(
                            text("kaiHEN and Kanso aren't installed on this SD card yet.")
                                .font(CAPTION)
                                .color(c.text_weak),
                        ),
                )
                .child(
                    Button::new("Start Setup")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut CompanionState| {
                            open_setup_wizard(st);
                        })
                        .build(k)
                        .key("empty-setup-cta"),
                ),
        );
    }
    out = out.child(dropzone).child(queue_header).child(scroll_area);
    if let Some(prog) = build_progress_strip(s, Some("transfer-progress"), k) {
        out = out.child(prog);
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

fn build_recomp_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let b = &s.build;
    let connected = s.target != DeviceTarget::None;
    let api_ok = b.input_graphics.as_ref().is_none_or(|g| kanso_sync::needs_shader_pack(g.api));
    let can_build = !s.busy && b.input_path.is_some() && b.nxb_path.is_some() && api_ok;

    let start_label = if b.auto_deploy && connected { "Build & Deploy" } else { "Build Pack" };
    let start_btn = Button::new(start_label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .state(if can_build { rune_kit::State::Rest } else { rune_kit::State::Disabled })
        .on_press(|st: &mut CompanionState| {
            let Some(input) = st.build.input_path.clone() else {
                return;
            };
            st.busy = true;
            st.progress_frac = 0.05;
            st.progress_label = String::from("Starting Switch 2 shader build…");
            st.status_banner = None;
            st.build.log_lines.clear();
            let opts = Switch2BuildOptions {
                input_path: input,
                keys_path: st.build.keys_path.clone(),
                output_dir: None,
                nxb_path: st.build.nxb_path.clone(),
                resolution: ResolutionPreset::Ultra2x,
                fps: FpsPreset::Fps60,
                auto_analyze: false,
            };
            let deploy_target =
                if st.build.auto_deploy && st.target != DeviceTarget::None { Some(st.target.clone()) } else { None };
            send_cmd(
                &st.cmd_tx,
                WorkerCmd::BuildSwitch2 {
                    opts,
                    deploy_target,
                    copy_game: st.build.copy_game,
                    sync_covers: st.sync_covers,
                },
            );
        })
        .build(k)
        .key("build-start-btn");

    let header = page_header_with_action(
        "Build for Switch 2",
        "Recompile Switch 1 shaders for Switch 2 (1080p handheld · 4K TV · 60 FPS default).",
        start_btn,
        k,
    );

    let choose_folder_btn = Button::new("Choose Folder…")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
            let opts = FileDialogOptions {
                title: String::from("Select Switch 1 game folder (base, update, DLC)"),
                ..Default::default()
            };
            tx.open_folder(opts, |st: &mut CompanionState, res, _| match res {
                Ok(Some(dir)) => set_build_input(st, dir),
                Ok(None) => {}
                Err(err) => report_dialog_error(st, err),
            });
        })
        .build(k)
        .key("build-choose-folder-btn");

    let (input_title, input_sub) = match &b.input_path {
        Some(p) => {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("Selected input").to_string();
            (name, p.to_string_lossy().into_owned())
        }
        None => (
            String::from("Drop game folder (base + update + DLC)"),
            String::from("Folder with .nsp, .nsz, .xci, .xcz or .nup → writes /kanso/<tid>/switch2/"),
        ),
    };

    let accent = c.bg_accent;
    let dropzone = row()
        .key("build-drop-zone")
        .w_full()
        .px(16.0)
        .py(14.0)
        .radius(CARD_RADIUS)
        .center_y()
        .gap(12.0)
        .fill(if b.drop_hover { Color { a: 0.14, ..accent } } else { c.layer_01 })
        .border(if b.drop_hover { 2.0 } else { 1.0 }, if b.drop_hover { accent } else { c.border_base })
        .on_drop_hover(|st: &mut CompanionState, over, _| st.build.drop_hover = over)
        .on_drop_files(|st: &mut CompanionState, files, _| {
            st.build.drop_hover = false;
            if let Some(first) = files.iter().next() {
                let folder =
                    if first.is_dir() { Some(first.clone()) } else { first.parent().map(std::path::Path::to_path_buf) };
                if let Some(dir) = folder {
                    set_build_input(st, dir);
                }
            }
        })
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(input_title).font(HEADLINE).color(c.std_text).truncate())
                .child(text(input_sub).font(FOOTNOTE).color(c.text_weak).truncate_middle()),
        )
        .child(choose_folder_btn);

    let options_card = group().fill(c.layer_01).border(1.0, c.border_weak).child(
        col()
            .w_full()
            .px(14.0)
            .py(10.0)
            .gap(8.0)
            .child(
                Switch::new(b.auto_deploy)
                    .label("Deploy SPIR-V pack to Switch 2 after build")
                    .on_toggle(|st: &mut CompanionState| {
                        st.build.auto_deploy = !st.build.auto_deploy;
                    })
                    .build(k)
                    .key("build-auto-deploy"),
            )
            .child(
                Switch::new(b.copy_game)
                    .label("Also copy packages in folder to Switch 2 on deploy")
                    .on_toggle(|st: &mut CompanionState| {
                        st.build.copy_game = !st.build.copy_game;
                    })
                    .build(k)
                    .key("build-copy-game"),
            ),
    );

    let nxb_status = match (&b.nxb_path, &b.nxb_choice) {
        (Some(p), Some(ch)) if ch.path == *p => {
            let ver = ch.version.as_deref().map(|v| format!(" {v}")).unwrap_or_default();
            package_status(&format!("nxb{ver} · {}", ch.source.label()), c.success.fg, k).help(p.display().to_string())
        }
        (Some(p), _) => package_status("nxb · Ready", c.success.fg, k).help(p.display().to_string()),
        (None, _) if b.nxb_detecting => package_status("Looking for nxb…", c.text_faint, k),
        (None, _) => package_status("nxb not found", c.warning.fg, k),
    };
    let keys_status = match &b.keys_path {
        Some(p) => package_status("prod.keys · Ready", c.success.fg, k).help(p.display().to_string()),
        None => tag("prod.keys optional for .nup", k),
    };
    let toolchain_card = group().fill(c.layer_01).border(1.0, c.border_weak).child(
        row()
            .w_full()
            .px(14.0)
            .py(10.0)
            .center_y()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(text("nxkit toolchain").font(BODY_STRONG).color(c.std_text))
                    .child(row().gap(8.0).child(nxb_status).child(keys_status))
                    .child(text(nxb_usage_line(b)).font(FOOTNOTE).color(c.text_weak).truncate_middle()),
            )
            .child(
                Button::new("Locate nxb…")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                    .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
                        let opts =
                            FileDialogOptions { title: String::from("Select nxkit nxb binary"), ..Default::default() };
                        tx.open_files(opts, |st: &mut CompanionState, res, _| match res {
                            Ok(Some(files)) => {
                                if let Some(p) = files.into_iter().next() {
                                    st.build.nxb_choice =
                                        Some(NxbChoice { path: p.clone(), source: NxbSource::Picked, version: None });
                                    st.build.nxb_path = Some(p);
                                }
                            }
                            Ok(None) => {}
                            Err(err) => report_dialog_error(st, err),
                        });
                    })
                    .build(k)
                    .key("build-pick-nxb"),
            )
            .child(
                Button::new("Select keys…")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                    .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
                        let opts =
                            FileDialogOptions { title: String::from("Select Switch prod.keys"), ..Default::default() };
                        tx.open_files(opts, |st: &mut CompanionState, res, _| match res {
                            Ok(Some(files)) => {
                                if let Some(p) = files.into_iter().next() {
                                    st.build.keys_path = Some(p);
                                }
                            }
                            Ok(None) => {}
                            Err(err) => report_dialog_error(st, err),
                        });
                    })
                    .build(k)
                    .key("build-pick-keys"),
            ),
    );

    let mut scroll_inner = col().key("build-scroll-content").w_full().gap(12.0).child(dropzone);
    if let Some(g) = &b.input_graphics {
        scroll_inner = scroll_inner.child(api_callout(g, k));
    }
    scroll_inner = scroll_inner.child(options_card).child(toolchain_card);
    if let Some(row) = nxb_release_row(s, k) {
        scroll_inner = scroll_inner.child(row);
    }

    if let Some(rep) = &b.last_report {
        let rep_clone = rep.clone();
        let fps_str = if rep.target_fps == 0 { String::from("Uncapped") } else { format!("{} FPS", rep.target_fps) };
        scroll_inner = scroll_inner.child(
            row()
                .key("build-result-card")
                .w_full()
                .px(14.0)
                .py(10.0)
                .radius(CARD_RADIUS)
                .fill(c.layer_01)
                .border(1.0, c.border_base)
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(format!(
                                "Pack ready · {} · {} shaders ({})",
                                rep.title_id,
                                rep.shader_count,
                                format_bytes(rep.pack_bytes)
                            ))
                            .font(BODY_STRONG)
                            .color(c.std_text)
                            .truncate(),
                        )
                        .child(
                            text(format!(
                                "{:.2}× scale · {} · {}",
                                rep.resolution_scale,
                                fps_str,
                                rep.output_dir.display()
                            ))
                            .font(CAPTION)
                            .color(c.text_weak)
                            .truncate_middle(),
                        ),
                )
                .child(
                    Button::new("Deploy to Switch 2")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .state(if s.busy || !connected { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                        .on_press(move |st: &mut CompanionState| {
                            st.busy = true;
                            st.progress_frac = 0.05;
                            st.progress_label = String::from("Deploying Switch 2 pack…");
                            st.status_banner = None;
                            let src = if st.build.copy_game { st.build.input_path.clone() } else { None };
                            send_cmd(
                                &st.cmd_tx,
                                WorkerCmd::DeploySwitch2Pack {
                                    target: st.target.clone(),
                                    report: rep_clone.clone(),
                                    source_game: src,
                                    sync_covers: st.sync_covers,
                                },
                            );
                        })
                        .build(k)
                        .key("build-deploy-btn"),
                ),
        );
    }

    if !b.log_lines.is_empty() {
        let mut log_card = col()
            .key("build-log-card")
            .w_full()
            .px(14.0)
            .py(10.0)
            .radius(CARD_RADIUS)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .gap(3.0)
            .child(text("Build output").font(FOOTNOTE).color(c.text_weak));
        for line in &b.log_lines {
            log_card = log_card.child(text(line.clone()).font(FOOTNOTE).color(c.text_weak).truncate());
        }
        scroll_inner = scroll_inner.child(log_card);
    }

    let scroll_area =
        col().key("build-viewport").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(scroll_inner);

    let mut out = col().w_full().h_full().min_h(0.0).gap(12.0).child(header).child(scroll_area);
    if let Some(prog) = build_progress_strip(s, Some("build-progress"), k) {
        out = out.child(prog);
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

/// Which nxb a build uses, in one line.
fn nxb_usage_line(b: &Switch2BuildState) -> String {
    let Some(p) = &b.nxb_path else {
        return if b.nxb_detecting {
            String::from("Looking for nxb on this computer…")
        } else {
            String::from("No nxb found. Download the nxkit release, build nxkit, or locate nxb.")
        };
    };
    let what = match b.nxb_choice.as_ref().filter(|ch| ch.path == *p).map(|ch| ch.source) {
        Some(NxbSource::EnvVar) => "Uses KANSO_NXB_BIN",
        Some(NxbSource::DeveloperBuild) => "Uses your nxkit build",
        Some(NxbSource::Release) => "Uses the downloaded nxkit release",
        Some(NxbSource::NextToApp) => "Uses the nxb next to the app",
        Some(NxbSource::Path) => "Uses nxb from PATH",
        Some(NxbSource::Picked) | None => "Uses the picked file",
    };
    format!("{what}: {}", p.display())
}

/// The nxkit release on GitHub: a download or update button, or why there is none for this computer.
fn nxb_release_row(s: &CompanionState, k: &Kit) -> Option<El> {
    let c = &k.c;
    let b = &s.build;
    let latest = b.nxb_latest.as_ref()?;
    let installed = b.nxb_installed.as_ref().map(|r| r.version.as_str());
    let in_use = b.nxb_choice.as_ref().map(|ch| ch.source);
    let (message, button) = match (latest, nxb_release_offer(b)) {
        (_, Some(rel)) => {
            let (msg, label) = match installed {
                None => (
                    format!("nxkit {} is available for this computer.", rel.version),
                    format!("Download nxb {}", rel.version),
                ),
                Some(cur) => (
                    format!("nxkit {} is available. The downloaded release is {cur}.", rel.version),
                    format!("Update nxb to {}", rel.version),
                ),
            };
            let rel = rel.clone();
            let btn = Button::new(label)
                .variant(if in_use == Some(NxbSource::DeveloperBuild) {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Contrast
                })
                .control_size(ControlSize::Small)
                .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
                .on_press(move |st: &mut CompanionState| {
                    st.busy = true;
                    st.progress_frac = 0.05;
                    st.progress_label = format!("Downloading nxb {}…", rel.version);
                    st.status_banner = None;
                    send_cmd(&st.cmd_tx, WorkerCmd::InstallNxb(rel.clone()));
                })
                .build(k)
                .key("build-nxb-download");
            (msg, Some(btn))
        }
        (NxbReleaseStatus::NoBuildForPlatform { version, platform }, None) => {
            (format!("nxkit {version} has no nxb for {platform} yet. Build nxkit or locate nxb."), None)
        }
        (NxbReleaseStatus::Unsigned { version }, None) => {
            (format!("nxkit {version} has no signed checksums, so the Companion does not download it."), None)
        }
        (NxbReleaseStatus::Available(_), None) => match installed {
            Some(cur) if in_use != Some(NxbSource::Release) => {
                (format!("The downloaded nxkit release {cur} is up to date and stays as a fallback."), None)
            }
            _ => return None,
        },
    };
    let mut row = row()
        .key("build-nxb-release")
        .w_full()
        .px(14.0)
        .py(10.0)
        .radius(CARD_RADIUS)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .center_y()
        .gap(10.0)
        .child(text(message).font(CAPTION).color(c.text_weak).wrap().grow(1.0).min_w(0.0));
    if let Some(btn) = button {
        row = row.child(btn);
    }
    Some(row)
}

/// Vertical padding of an Apps grid row. With six rows in a column the grid fits the smallest window (800 × 640)
/// next to the reboot callout without scrolling.
const APP_ROW_PY: f32 = 5.0;

fn build_apps_view(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let updates = diff_updates(&s.registry, &s.preflight.installed);
    let outdated_ids: Vec<String> = updates.iter().filter(|u| u.needs_update).map(|u| u.spec.id.clone()).collect();
    let nxb_offer = nxb_release_offer(&s.build).cloned();
    let connected = s.target != DeviceTarget::None;
    let update_count = outdated_ids.len() + usize::from(nxb_offer.is_some());
    let can_update_all = !s.busy && ((connected && !outdated_ids.is_empty()) || nxb_offer.is_some());

    let install_nro_btn = Button::new("Choose…")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .state(if s.busy { rune_kit::State::Disabled } else { rune_kit::State::Rest })
        .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
            let opts = FileDialogOptions { title: String::from("Select Homebrew .nro apps"), ..Default::default() };
            tx.open_files(opts, |st: &mut CompanionState, res, _| match res {
                Ok(Some(files)) => {
                    let mut added = false;
                    for p in files {
                        if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("nro")) {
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
                Ok(None) => {}
                Err(err) => report_dialog_error(st, err),
            });
        })
        .build(k)
        .key("install-nro-btn");

    let update_button = Button::new(format!("Update all ({update_count})"))
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .state(if can_update_all { rune_kit::State::Rest } else { rune_kit::State::Disabled })
        .on_press(move |st: &mut CompanionState| {
            // The Switch apps need the console; nxb is for this computer and updates without it.
            let mut jobs = Vec::new();
            if st.target != DeviceTarget::None && !outdated_ids.is_empty() {
                jobs.push(WorkerCmd::Install {
                    target: st.target.clone(),
                    registry: Some(st.registry.clone()),
                    selected_ids: outdated_ids.clone(),
                    set_default_launcher: st.preflight.has_default_hbmenu,
                    kaihen_entrypoint: st.kaihen_entrypoint,
                    local_kanso_nro: detect_local_kanso_nro(),
                });
            }
            if let Some(rel) = &nxb_offer {
                jobs.push(WorkerCmd::InstallNxb(rel.clone()));
            }
            if jobs.is_empty() {
                return;
            }
            st.busy = true;
            st.progress_frac = 0.05;
            st.progress_label = String::from("Updating outdated packages...");
            st.status_banner = None;
            st.jobs_left = jobs.len() as u32 - 1;
            st.in_batch = jobs.len() > 1;
            for job in jobs {
                send_cmd(&st.cmd_tx, job);
            }
        })
        .build(k)
        .key("update-all-btn");

    let header = page_header_with_action(
        "Apps & updates",
        "Manage installed homebrew, emulators and updates on your Switch 2.",
        update_button,
        k,
    );

    let preflight_row = build_preflight_badges(s, k);

    // One list in two columns, split by count and not by category, so at most one cell stays
    // empty: system and tools first, then emulators, then the row for any other .nro.
    // nxb runs on this computer, so it closes the tools, before the emulators.
    let mut tools = Vec::new();
    let mut emulators = Vec::new();
    for u in updates {
        if matches!(u.spec.category, PackageCategory::Emulator) {
            emulators.push(u);
        } else {
            tools.push(u);
        }
    }

    let has_local_kanso = detect_local_kanso_nro().is_some();
    let package_rows = |items: Vec<kanso_sync::UpdateItem>| {
        let mut rows = Vec::new();
        for u in items {
            let latest_clean = normalize_version(&u.spec.version);
            let is_local_unreleased = u.spec.unreleased;
            let (cur_badge, btn_label, btn_enabled) = if is_local_unreleased {
                let local_avail = u.spec.id == "kanso" && has_local_kanso;
                let badge = match u.installed_version.as_deref() {
                    Some("installed") => package_status("Installed · Local", c.success.fg, k),
                    Some(v) => {
                        let cur = normalize_version(v);
                        if local_avail && !cur.eq_ignore_ascii_case(latest_clean) {
                            package_status(&format!("v{cur} · Local v{latest_clean}"), c.info.fg, k)
                        } else {
                            package_status(&format!("v{cur} · Local build"), c.success.fg, k)
                        }
                    }
                    None if local_avail => tag(&format!("Local build v{latest_clean}"), k),
                    None => tag("Not released yet", k),
                };
                let label = if u.installed_version.is_some() {
                    if local_avail { "Reinstall" } else { "Local only" }
                } else if local_avail {
                    "Install local"
                } else {
                    "Unreleased"
                };
                (badge, label, local_avail)
            } else {
                let badge = match &u.installed_version {
                    Some(v) if v == "installed" => package_status("Installed", c.success.fg, k),
                    Some(v) if u.needs_update => {
                        package_status(&format!("v{} → v{latest_clean}", normalize_version(v)), c.warning.fg, k)
                    }
                    // The green dot says "up to date"; the words cost the name its room.
                    Some(v) => package_status(&format!("v{}", normalize_version(v)), c.success.fg, k),
                    None => tag(&format!("v{latest_clean}"), k),
                };
                let label = if u.needs_update && u.installed_version.is_some() {
                    "Update"
                } else if u.installed_version.is_some() {
                    "Reinstall"
                } else {
                    "Install"
                };
                (badge, label, true)
            };

            let pkg_id = u.spec.id.clone();
            let pkg_name = u.spec.name.clone();
            let package_row = row()
                .key(format!("update-row-{}", u.spec.id))
                .w_full()
                .px(14.0)
                .py(APP_ROW_PY)
                .center_y()
                .gap(10.0)
                .child(
                    // Name and version badge share one line, so a row is as high as its button.
                    row()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .center_y()
                        .gap(8.0)
                        .child(text(pkg_name).font(BODY_STRONG).color(c.std_text).shrink().min_w(0.0).truncate())
                        .child(cur_badge),
                )
                .child(
                    Button::new(btn_label)
                        .variant(if matches!(btn_label, "Reinstall" | "Local only") {
                            ButtonVariant::Ghost
                        } else {
                            ButtonVariant::Neutral
                        })
                        .control_size(ControlSize::Regular)
                        .state(if !btn_enabled || s.busy || s.target == DeviceTarget::None {
                            rune_kit::State::Disabled
                        } else {
                            rune_kit::State::Rest
                        })
                        .on_press(move |st: &mut CompanionState| {
                            st.busy = true;
                            st.progress_frac = 0.05;
                            st.progress_label = format!("Installing {pkg_id}...");
                            let local_nro = detect_local_kanso_nro();
                            send_cmd(
                                &st.cmd_tx,
                                WorkerCmd::Install {
                                    target: st.target.clone(),
                                    registry: Some(st.registry.clone()),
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
            rows.push(package_row);
        }
        rows
    };

    let install_nro_row = row()
        .key("install-nro-row")
        .w_full()
        .px(14.0)
        .py(APP_ROW_PY)
        .center_y()
        .gap(10.0)
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .center_y()
                .gap(8.0)
                .child(text("Other homebrew").font(BODY_STRONG).color(c.std_text).shrink().min_w(0.0).truncate())
                .child(tag("Any .nro", k)),
        )
        .child(install_nro_btn);

    let mut left_rows = package_rows(tools);
    left_rows.push(nxb_app_row(s, k));
    left_rows.extend(package_rows(emulators));
    left_rows.push(install_nro_row);
    let right_rows = left_rows.split_off(left_column_len(left_rows.len()));
    let column = |rows: Vec<El>| {
        let mut out = col().w(0.0).grow(1.0).min_w(0.0);
        for (index, package_row) in rows.into_iter().enumerate() {
            if index > 0 {
                out = out.child(el().w_full().px(14.0).child(rule(k)));
            }
            out = out.child(package_row);
        }
        out
    };

    let scroll_area = col().key("apps-viewport").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(
        row()
            .key("apps-packages")
            .w_full()
            .items_stretch()
            .radius(CARD_RADIUS)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(column(left_rows))
            .child(col().py(12.0).child(el().w(1.0).grow(1.0).fill(c.border_weak)))
            .child(column(right_rows)),
    );

    let mut out = col().w_full().h_full().min_h(0.0).gap(12.0).child(header).child(preflight_row).child(scroll_area);
    if let Some(prog) = build_progress_strip(s, Some("update-progress"), k) {
        out = out.child(prog);
    }
    if s.requires_reboot {
        out = out.child(
            Callout::new()
                .variant(CalloutVariant::Warning)
                .title("Console reboot required")
                .description("kaiHEN system files changed. Reboot your Switch 2 cleanly so they take effect.")
                .build(k)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .radius(CARD_RADIUS),
        );
    }
    if let Some(banner) = build_status_banner(s, k) {
        out = out.child(banner);
    }
    out
}

/// How many of `rows` grid rows go to the left column: the left one takes the odd row, so the columns differ by
/// one row at most. "Other homebrew" is the last row, so it ends the right column.
pub(crate) fn left_column_len(rows: usize) -> usize {
    rows.div_ceil(2)
}

/// The newest nxkit release when it is newer than the downloaded nxb, or nothing is downloaded yet.
fn nxb_release_offer(b: &Switch2BuildState) -> Option<&kanso_sync::NxbRelease> {
    release_to_offer(b.nxb_installed.as_ref().map(|r| r.version.as_str()), b.nxb_latest.as_ref()?)
}

/// The short source name for the nxb row in the Apps tab.
fn nxb_source_short(source: NxbSource) -> &'static str {
    match source {
        NxbSource::Release => "download",
        NxbSource::DeveloperBuild => "local build",
        NxbSource::EnvVar => "KANSO_NXB_BIN",
        NxbSource::Path => "PATH",
        NxbSource::NextToApp => "app folder",
        NxbSource::Picked => "picked file",
    }
}

/// The row for nxb in the Apps tab: the version and source in use, and Install, Update or Reinstall of the
/// nxkit release. It needs no console.
fn nxb_app_row(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let b = &s.build;
    let offer = nxb_release_offer(b);
    let in_use = b.nxb_choice.as_ref().filter(|ch| b.nxb_path.as_ref() == Some(&ch.path));
    let badge = match (in_use, offer) {
        (Some(ch), Some(rel)) if ch.source == NxbSource::Release => package_status(
            &format!("v{} → v{} · download", ch.version.as_deref().unwrap_or("?"), rel.version),
            c.warning.fg,
            k,
        ),
        (Some(ch), _) => {
            let ver = ch.version.as_deref().map(|v| format!("v{v} · ")).unwrap_or_default();
            package_status(&format!("{ver}{}", nxb_source_short(ch.source)), c.success.fg, k)
        }
        (None, _) if b.nxb_path.is_some() => package_status("picked file", c.success.fg, k),
        (None, Some(rel)) => tag(&format!("v{}", rel.version), k),
        (None, None) if b.nxb_detecting => tag("Looking…", k),
        (None, None) => tag("Not found", k),
    };
    let badge = match &b.nxb_path {
        Some(p) => badge.help(p.display().to_string()),
        None => badge,
    };
    let release = match b.nxb_latest.as_ref() {
        Some(NxbReleaseStatus::Available(rel)) => Some(rel.clone()),
        _ => None,
    };
    let label = match (offer, b.nxb_installed.is_some()) {
        (Some(_), true) => "Update",
        (Some(_), false) => "Install",
        (None, _) => "Reinstall",
    };
    let help = match b.nxb_latest.as_ref() {
        None => String::from("The nxkit release check has not answered yet."),
        Some(NxbReleaseStatus::NoBuildForPlatform { version, platform }) => {
            format!("nxkit {version} has no nxb for {platform}. Build nxkit or locate nxb in the Build tab.")
        }
        Some(NxbReleaseStatus::Unsigned { version }) => format!("nxkit {version} has no signed checksums."),
        Some(NxbReleaseStatus::Available(rel)) => {
            format!("Downloads nxkit {} and checks its signature and checksums.", rel.version)
        }
    };
    let enabled = release.is_some() && !s.busy;
    let button = Button::new(label)
        .variant(if label == "Reinstall" { ButtonVariant::Ghost } else { ButtonVariant::Neutral })
        .control_size(ControlSize::Regular)
        .state(if enabled { rune_kit::State::Rest } else { rune_kit::State::Disabled })
        .on_press(move |st: &mut CompanionState| {
            let Some(rel) = release.clone() else {
                return;
            };
            st.busy = true;
            st.progress_frac = 0.05;
            st.progress_label = format!("Downloading nxb {}…", rel.version);
            st.status_banner = None;
            send_cmd(&st.cmd_tx, WorkerCmd::InstallNxb(rel));
        })
        .build(k)
        .key("update-nxb")
        .help(help);
    row()
        .key("update-row-nxb")
        .w_full()
        .px(14.0)
        .py(APP_ROW_PY)
        .center_y()
        .gap(10.0)
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .center_y()
                .gap(8.0)
                .child(text("nxb").font(BODY_STRONG).color(c.std_text).shrink().min_w(0.0).truncate())
                .child(badge),
        )
        .child(button)
}

fn version_badge_for_setup(s: &CompanionState, spec: &kanso_sync::PackageSpec, k: &Kit) -> El {
    let c = &k.c;
    let installed_ver = s.preflight.installed.packages.iter().find(|r| r.id == spec.id).map(|r| r.version.as_str());
    let latest = normalize_version(&spec.version);
    let mut meta = row().gap(6.0).center_y();
    match installed_ver {
        Some("installed") => {
            meta = meta.child(package_status("Installed", c.success.fg, k));
        }
        Some(cur) => {
            let cur_clean = normalize_version(cur);
            meta = meta.child(package_status(&format!("v{cur_clean}"), c.success.fg, k));
        }
        None => {
            if spec.unreleased {
                meta = meta.child(tag(&format!("Local v{latest}"), k));
            } else {
                meta = meta.child(tag(&format!("v{latest}"), k));
            }
        }
    }
    meta
}

fn build_preflight_badges(s: &CompanionState, k: &Kit) -> El {
    let connected = s.target != DeviceTarget::None;
    row()
        .gap(8.0)
        .child(status_badge("kaiHEN", connected.then_some(s.preflight.has_kaihen), k))
        .child(status_badge("Kanso", connected.then_some(s.preflight.has_kanso), k))
        .child(status_badge("prod.keys", connected.then_some(s.preflight.has_prod_keys), k))
        .child(status_badge("Default /hbmenu", connected.then_some(s.preflight.has_default_hbmenu), k))
}

/// Name, SD path and, for a Switch game, its graphics API and what that means for the transfer.
fn queue_item_text(item: &TransferItem, k: &Kit) -> El {
    use kanso_sync::GraphicsApi;
    use kanso_sync::TransferKind;
    let c = &k.c;
    let is_game =
        matches!(item.kind, TransferKind::Switch1Package | TransferKind::UpdatePackage | TransferKind::DlcPackage);
    let api = item.title_id.as_deref().filter(|_| is_game).map(kanso_sync::api_for_tid_hex);
    let mut name_row = row().gap(6.0).center_y().min_w(0.0).child(
        text(item.display_name.clone()).font(BODY_STRONG).color(c.std_text).truncate().help(item.display_name.clone()),
    );
    if let Some(api) = api.filter(|a| *a != GraphicsApi::Unknown) {
        name_row = name_row.child(tag(kanso_sync::api_label(api), k));
    }
    let mut col_el = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(name_row).child(
        text(item.target_sd_path.clone())
            .font(CAPTION)
            .color(c.text_weak)
            .truncate_middle()
            .help(item.target_sd_path.clone()),
    );
    let note = match api {
        Some(GraphicsApi::Nvn) => {
            Some(("NVN game: it needs its Switch 2 shader pack, built in the Build tab.", c.text_weak))
        }
        Some(GraphicsApi::OpenGl) => Some(("OpenGL game: Kanso cannot run OpenGL games yet.", c.warning.fg)),
        _ => None,
    };
    if let Some((msg, color)) = note {
        col_el = col_el.child(text(msg).font(CAPTION).color(color).wrap());
    }
    col_el
}

fn tag(label: &str, k: &Kit) -> El {
    el().px(8.0)
        .py(2.0)
        .radius(k.radius.md)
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
        .radius(k.radius.md)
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
        .child(el().size(6.0, 6.0).radius(3.0).fill(if status == Some(true) { k.c.success.fg } else { k.c.text_faint }))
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

fn set_build_input(st: &mut CompanionState, dir: PathBuf) {
    st.build.input_graphics = kanso_sync::input_graphics(&dir);
    st.build.input_path = Some(dir);
    st.build.last_report = None;
}

/// What the selected game's graphics API means, stated before the build starts.
fn api_callout(g: &kanso_sync::InputGraphics, k: &Kit) -> El {
    use kanso_sync::GraphicsApi;
    let (variant, title) = match g.api {
        GraphicsApi::Nvn => (CalloutVariant::Success, "NVN · Shader pack needed"),
        GraphicsApi::Vulkan => (CalloutVariant::Info, "Vulkan · No shader pack needed"),
        GraphicsApi::Switch2Native => (CalloutVariant::Info, "Switch 2 game · Runs natively"),
        GraphicsApi::OpenGl => (CalloutVariant::Warning, "OpenGL · Not supported yet"),
        GraphicsApi::Unknown => (CalloutVariant::Info, "Graphics API not known yet"),
    };
    Callout::new()
        .variant(variant)
        .title(String::from(title))
        .description(kanso_sync::api_guidance(g.api, &g.name))
        .build(k)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .radius(CARD_RADIUS)
        .key("build-api-callout")
}

fn build_status_banner(s: &CompanionState, k: &Kit) -> Option<El> {
    let banner = s.status_banner.as_ref().map(|(variant, title, desc)| {
        Callout::new()
            .variant(*variant)
            .title(title.clone())
            .description(desc.clone())
            .build(k)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_weak)
            .radius(CARD_RADIUS)
    });
    match (banner, report_zip_card(s, k)) {
        (Some(banner), Some(card)) => Some(col().w_full().gap(8.0).child(banner).child(card)),
        (banner, card) => banner.or(card),
    }
}

/// The card of the bug report zip. The whole card is a drag source: the user drags it into the issue box in
/// the browser, so no file manager window is needed.
fn report_zip_card(s: &CompanionState, k: &Kit) -> Option<El> {
    let zip = s.report_zip.as_ref()?;
    let c = &k.c;
    let name = zip
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| zip.path.display().to_string());
    let hint = if zip.attached {
        "Attached. Submit the issue in your browser."
    } else {
        "Drag this file into the issue in your browser."
    };
    Some(
        row()
            .key("report-zip-card")
            .w_full()
            .px(14.0)
            .py(10.0)
            .radius(CARD_RADIUS)
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .center_y()
            .gap(10.0)
            .cursor(Cursor::Grab)
            .drag_out(|st: &CompanionState| {
                let zip = st.report_zip.as_ref()?;
                Some(DragItem::new().file(zip.path.clone()))
            })
            .on_drag_end(|st: &mut CompanionState, outcome, _| {
                let taken = matches!(outcome, DragOutcome::Copied | DragOutcome::Moved | DragOutcome::Linked);
                if let (true, Some(zip)) = (taken, st.report_zip.as_mut()) {
                    zip.attached = true;
                }
            })
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(name).font(BODY_STRONG).color(c.std_text).truncate())
                    .child(text(hint).font(CAPTION).color(c.text_weak).truncate()),
            )
            .child(
                Button::new("Dismiss")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut CompanionState| {
                        st.report_zip = None;
                    })
                    .build(k)
                    .key("report-zip-dismiss"),
            ),
    )
}

fn detect_local_kanso_nro() -> Option<PathBuf> {
    let candidates =
        [PathBuf::from("build/kanso.nro"), PathBuf::from("../build/kanso.nro"), PathBuf::from("../../build/kanso.nro")];
    candidates.into_iter().find(|p| p.is_file())
}

fn package_caption<'a>(id: &str, fallback: &'a str) -> &'a str {
    match id {
        "kaihen" => "Homebrew enabler and LayeredFS mod support",
        "kanso" => "Game library, covers and USB 3.0 transfer",
        "hbmenu" => "Original Switch 2 homebrew menu",
        "mgba" => "Game Boy Advance and Game Boy Color",
        "melonds" => "Nintendo DS with OpenGL renderer",
        "ppsspp" => "PlayStation Portable emulator with JIT",
        "dolphin" => "GameCube and Wii emulator with JIT",
        "retroarch" => "Multi-system retro cores",
        "ns2xusbdirect" => "Optional standalone USB MTP app",
        _ => fallback,
    }
}
