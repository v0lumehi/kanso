//! SD card file browser state: listing, navigation, delete confirmation, and the
//! step-wise delete job. Drawing is in `views/files.rs`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::{DirEntry, DiskSpace, InputAction, PlatformFs};

#[cfg(test)]
mod tests;

/// The SD card root as the core sees it (`sdmc:/`).
pub const SD_ROOT: &str = "/";

/// File system operations per frame for a running delete job.
pub const DELETE_OPS_PER_FRAME: usize = 16;
/// Rows moved by L / R and Left / Right.
pub const PAGE_ROWS: usize = 8;

/// A path the file browser does not delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectedPath {
    pub path: &'static str,
    /// True: the folder and everything below it is protected.
    pub tree: bool,
}

const fn tree(path: &'static str) -> ProtectedPath {
    ProtectedPath { path, tree: true }
}

const fn file(path: &'static str) -> ProtectedPath {
    ProtectedPath { path, tree: false }
}

/// Everything the console and Kanso need to start homebrew. Add a path in one line.
pub const PROTECTED_PATHS: &[ProtectedPath] = &[
    // kaiHEN: the environment homebrew starts from, and its LayeredFS contents.
    tree("/kaihen"),
    // The menu and the loaders: kanso.nro, kanso-loader.nro, nx2-game.nro.
    tree("/switch/kanso"),
    // Backup of hbmenu, used to restore the default launcher (HBMENU_BACKUP_PATH in layeredfs.rs).
    tree("/switch/hbmenu"),
    // The program the console starts (hbmenu or Kanso as default launcher).
    file("/hbmenu.nro"),
    // The hbloader image that kanso-loader writes (bootwd.rs).
    file("/kanso/hbl.bin"),
    // Marks Kanso as the default launcher (DEFAULT_MARKER_PATH in layeredfs.rs).
    file("/kanso/.default_launcher"),
];

/// A copy of `PROTECTED_PATHS` for the browser state.
pub fn protected_paths() -> Vec<ProtectedPath> {
    PROTECTED_PATHS.to_vec()
}

/// Joins a folder path and an entry name.
pub fn join_path(dir: &str, name: &str) -> String {
    let base = dir.trim_end_matches('/');
    format!("{base}/{name}")
}

/// Returns the parent folder, or `None` for the SD root.
pub fn parent_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rsplit_once('/') {
        Some(("", _)) | None => Some(String::from(SD_ROOT)),
        Some((parent, _)) => Some(String::from(parent)),
    }
}

/// Returns the last path part.
pub fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit_once('/').map(|(_, n)| n).unwrap_or(trimmed)
}

/// True for the SD root in any spelling.
pub fn is_sd_root(path: &str) -> bool {
    let p = path.strip_prefix("sdmc:").unwrap_or(path);
    p.trim_matches('/').is_empty()
}

/// Shows a core path as `sdmc:/...`.
pub fn display_path(path: &str) -> String {
    if is_sd_root(path) {
        String::from("sdmc:/")
    } else {
        format!("sdmc:{}", path.trim_end_matches('/'))
    }
}

fn norm(path: &str) -> String {
    let p = path.strip_prefix("sdmc:").unwrap_or(path);
    p.trim_end_matches('/').to_ascii_lowercase()
}

/// True if `path` is a protected file, a protected tree, or inside a protected tree.
/// FAT names ignore case. Whole path components are compared (`/kaihen2` is not `/kaihen`).
pub fn is_protected(path: &str, protected: &[ProtectedPath]) -> bool {
    let p = norm(path);
    protected.iter().any(|q| norm(q.path) == p || (q.tree && is_inside(path, q.path)))
}

/// True if `path` is inside `dir` (not equal to it).
fn is_inside(path: &str, dir: &str) -> bool {
    let p = norm(path);
    let d = norm(dir);
    p.len() > d.len() + 1 && p.starts_with(d.as_str()) && p.as_bytes()[d.len()] == b'/'
}

/// Sorts folders first, then files, each by name (case is ignored first).
pub fn sort_entries(entries: &mut [DirEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Reads a folder with sizes and sorts it for display.
pub fn list_dir(fs: &dyn PlatformFs, dir: &str) -> Vec<DirEntry> {
    let mut entries = fs.read_dir_sized(dir);
    entries.retain(|e| !e.name.is_empty() && e.name != "." && e.name != "..");
    sort_entries(&mut entries);
    entries
}

/// Short size text for the list.
pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes >= GB {
        let tenths = bytes / (GB / 10);
        format!("{}.{} GB", tenths / 10, tenths % 10)
    } else if bytes >= MB {
        let tenths = bytes / (MB / 10);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Share of the SD card in use above which the space bar is drawn as a warning.
pub const SPACE_WARN_FRACTION: f32 = 0.9;

/// The two lines under "SD Card": used of total, and free.
pub fn space_text(space: &DiskSpace) -> (String, String) {
    (
        format!("{} of {} used", format_size(space.used()), format_size(space.total)),
        format!("{} free", format_size(space.free)),
    )
}

/// True if the SD card is almost full.
pub fn space_is_low(space: &DiskSpace) -> bool {
    space.total > 0 && space.used_fraction() >= SPACE_WARN_FRACTION
}

/// Checks if the browser may offer delete for `path`. The error is for the user.
pub fn check_delete(path: &str, protected: &[ProtectedPath]) -> Result<(), String> {
    if is_sd_root(path) {
        return Err(String::from("The SD card root cannot be deleted"));
    }
    if is_protected(path, protected) {
        return Err(format!(
            "\"{}\" is needed by the system to start homebrew and cannot be deleted here",
            file_name(path)
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteTarget {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Visit(String),
    RemoveFile(String),
    RemoveDir(String),
}

/// Result counts of a delete job.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub removed: usize,
    pub failed: usize,
    pub first_failure: Option<(String, String)>,
    pub kept_protected: usize,
    pub stopped: bool,
}

/// Deletes a file or a folder tree a few operations at a time.
/// The UI calls `step` once per frame so a large folder does not block it.
pub struct DeleteJob {
    pub target: DeleteTarget,
    stack: Vec<Step>,
    blocked: Vec<String>,
    pub report: DeleteReport,
}

impl DeleteJob {
    pub fn new(target: DeleteTarget) -> Self {
        let first =
            if target.is_dir { Step::Visit(target.path.clone()) } else { Step::RemoveFile(target.path.clone()) };
        Self { target, stack: alloc::vec![first], blocked: Vec::new(), report: DeleteReport::default() }
    }

    pub fn is_done(&self) -> bool {
        self.stack.is_empty()
    }

    /// Stops the job. Items already removed stay removed.
    pub fn stop(&mut self) {
        if !self.stack.is_empty() {
            self.stack.clear();
            self.report.stopped = true;
        }
    }

    fn fail(&mut self, path: String, reason: String) {
        self.report.failed += 1;
        if self.report.first_failure.is_none() {
            self.report.first_failure = Some((path.clone(), reason));
        }
        self.blocked.push(path);
    }

    fn keep(&mut self, path: String) {
        self.report.kept_protected += 1;
        self.blocked.push(path);
    }

    /// Runs up to `budget` operations. Returns true when the job is done.
    pub fn step(&mut self, fs: &dyn PlatformFs, protected: &[ProtectedPath], budget: usize) -> bool {
        let mut ops = 0;
        while ops < budget.max(1) {
            let Some(step) = self.stack.pop() else {
                break;
            };
            ops += 1;
            match step {
                Step::Visit(dir) => {
                    if is_protected(&dir, protected) {
                        self.keep(dir);
                        continue;
                    }
                    self.stack.push(Step::RemoveDir(dir.clone()));
                    for e in fs.read_dir(&dir) {
                        if e.name.is_empty() || e.name == "." || e.name == ".." {
                            continue;
                        }
                        let child = join_path(&dir, &e.name);
                        self.stack.push(if e.is_dir { Step::Visit(child) } else { Step::RemoveFile(child) });
                    }
                }
                Step::RemoveFile(path) => {
                    if is_protected(&path, protected) {
                        self.keep(path);
                        continue;
                    }
                    match fs.delete_file(&path) {
                        Ok(()) => self.report.removed += 1,
                        Err(reason) => self.fail(path, reason),
                    }
                }
                Step::RemoveDir(dir) => {
                    // A failed or kept item inside means the folder stays. Its reason is already known.
                    if self.blocked.iter().any(|b| is_inside(b, &dir)) {
                        self.blocked.push(dir);
                        continue;
                    }
                    match fs.delete_empty_dir(&dir) {
                        Ok(()) => self.report.removed += 1,
                        Err(reason) => self.fail(dir, reason),
                    }
                }
            }
        }
        self.stack.is_empty()
    }

    /// The text for the toast and the status line.
    pub fn message(&self) -> (String, bool) {
        let name = &self.target.name;
        let r = &self.report;
        if r.stopped {
            return (format!("Stopped: {} item(s) removed from \"{name}\"", r.removed), true);
        }
        if r.failed == 0 && r.kept_protected == 0 {
            let msg = if self.target.is_dir {
                format!("Deleted folder \"{name}\" ({} item(s))", r.removed)
            } else {
                format!("Deleted \"{name}\"")
            };
            return (msg, false);
        }
        if r.failed == 0 {
            return (
                format!("Deleted \"{name}\" except {} protected item(s) the system needs", r.kept_protected),
                false,
            );
        }
        let (fail_path, reason) =
            r.first_failure.clone().unwrap_or_else(|| (self.target.path.clone(), String::from("unknown error")));
        if !self.target.is_dir {
            return (format!("Could not delete \"{name}\": {reason}"), true);
        }
        if r.removed == 0 && fail_path == self.target.path {
            return (format!("Could not delete folder \"{name}\": {reason}"), true);
        }
        (
            format!(
                "Folder \"{name}\" only partly deleted: {} removed, {} failed. First: {}: {reason}",
                r.removed,
                r.failed,
                display_path(&fail_path)
            ),
            true,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesDialog {
    /// `focused`: 0 = Delete, 1 = Cancel. Cancel is the default.
    Confirm {
        target: DeleteTarget,
        focused: usize,
    },
    Deleting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesOutcome {
    Stay,
    /// Leave the browser (B at the SD root).
    Leave,
    Toast(String),
    /// In pick mode: the user chose the folder they are in.
    Picked(String),
}

/// One line the view shows under the path. `is_error` picks the color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesStatus {
    pub text: String,
    pub is_error: bool,
}

pub struct FileBrowser {
    pub dir: String,
    pub entries: Vec<DirEntry>,
    pub focused: usize,
    pub dialog: Option<FilesDialog>,
    pub status: Option<FilesStatus>,
    /// True after a delete removed something. The app rescans the library on leave.
    pub changed: bool,
    pub protected: Vec<ProtectedPath>,
    /// Set while the browser picks a folder for the game named here (the save import) instead of deleting.
    /// Y then picks the folder the user is in; nothing can be deleted.
    pub pick_for: Option<String>,
    /// Size and free space of the SD card. Read on open and after a delete, not on every folder change.
    pub space: Option<DiskSpace>,
    job: Option<DeleteJob>,
}

impl Default for FileBrowser {
    fn default() -> Self {
        Self::new()
    }
}

impl FileBrowser {
    pub fn new() -> Self {
        Self {
            dir: String::from(SD_ROOT),
            entries: Vec::new(),
            focused: 0,
            dialog: None,
            status: None,
            changed: false,
            protected: Vec::new(),
            pick_for: None,
            space: None,
            job: None,
        }
    }

    /// Opens the browser at the SD root.
    pub fn open(&mut self, fs: &dyn PlatformFs, protected: Vec<ProtectedPath>) {
        *self = Self::new();
        self.protected = protected;
        self.reload(fs);
        self.refresh_space(fs);
    }

    /// Opens the browser to pick a folder for `game` (a title for the page), at `start` if it is a folder, else at the
    /// SD root.
    pub fn open_pick(&mut self, fs: &dyn PlatformFs, start: &str, game: &str) {
        *self = Self::new();
        self.pick_for = Some(String::from(game));
        if fs.is_dir(start) {
            self.dir = String::from(start.trim_end_matches('/'));
            if self.dir.is_empty() {
                self.dir = String::from(SD_ROOT);
            }
        }
        self.status = Some(FilesStatus {
            text: String::from("Open the folder that holds the save files, then press Y."),
            is_error: false,
        });
        self.reload(fs);
        self.refresh_space(fs);
    }

    pub fn is_picking(&self) -> bool {
        self.pick_for.is_some()
    }

    /// Shows a line under the path, for example why a picked folder was refused.
    pub fn set_status(&mut self, text: String, is_error: bool) {
        self.status = Some(FilesStatus { text, is_error });
    }

    pub fn reload(&mut self, fs: &dyn PlatformFs) {
        self.entries = list_dir(fs, &self.dir);
        self.focused = self.focused.min(self.entries.len().saturating_sub(1));
    }

    /// Reads the SD card size and free space again. A card with size 0 counts as unknown.
    pub fn refresh_space(&mut self, fs: &dyn PlatformFs) {
        self.space = fs.disk_space(SD_ROOT).filter(|s| s.total > 0);
    }

    pub fn focused_entry(&self) -> Option<&DirEntry> {
        self.entries.get(self.focused)
    }

    pub fn job(&self) -> Option<&DeleteJob> {
        self.job.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn enter_focused(&mut self, fs: &dyn PlatformFs) {
        let Some(e) = self.focused_entry() else {
            return;
        };
        if !e.is_dir {
            return;
        }
        self.dir = join_path(&self.dir, &e.name);
        self.focused = 0;
        self.reload(fs);
    }

    /// Goes to the parent folder and focuses the folder we came from.
    /// Returns false at the SD root.
    pub fn go_up(&mut self, fs: &dyn PlatformFs) -> bool {
        let Some(parent) = parent_path(&self.dir) else {
            return false;
        };
        let child = String::from(file_name(&self.dir));
        self.dir = parent;
        self.focused = 0;
        self.reload(fs);
        if let Some(i) = self.entries.iter().position(|e| e.is_dir && e.name == child) {
            self.focused = i;
        }
        true
    }

    /// Opens the confirm dialog for the focused entry, or explains why not.
    pub fn request_delete(&mut self) -> FilesOutcome {
        let Some(e) = self.focused_entry() else {
            return FilesOutcome::Stay;
        };
        let target = DeleteTarget { path: join_path(&self.dir, &e.name), name: e.name.clone(), is_dir: e.is_dir };
        if let Err(msg) = check_delete(&target.path, &self.protected) {
            self.status = Some(FilesStatus { text: msg.clone(), is_error: true });
            return FilesOutcome::Toast(msg);
        }
        self.dialog = Some(FilesDialog::Confirm { target, focused: 1 });
        FilesOutcome::Stay
    }

    /// Button `idx` of the open dialog was chosen (A or a tap).
    pub fn activate_dialog_button(&mut self, idx: usize) {
        match self.dialog.take() {
            Some(FilesDialog::Confirm { target, .. }) => {
                if idx == 0 {
                    self.job = Some(DeleteJob::new(target));
                    self.dialog = Some(FilesDialog::Deleting);
                }
            }
            Some(FilesDialog::Deleting) => {
                if let Some(job) = &mut self.job {
                    job.stop();
                }
                self.dialog = Some(FilesDialog::Deleting);
            }
            None => {}
        }
    }

    fn handle_dialog_action(&mut self, action: InputAction) {
        match &mut self.dialog {
            Some(FilesDialog::Confirm { focused, .. }) => match action {
                InputAction::Left | InputAction::Up => *focused = 0,
                InputAction::Right | InputAction::Down => *focused = 1,
                InputAction::Back => self.dialog = None,
                InputAction::Activate => {
                    let idx = *focused;
                    self.activate_dialog_button(idx);
                }
                _ => {}
            },
            Some(FilesDialog::Deleting) => {
                if matches!(action, InputAction::Back | InputAction::Activate) {
                    self.activate_dialog_button(0);
                }
            }
            None => {}
        }
    }

    pub fn handle_action(&mut self, action: InputAction, fs: &dyn PlatformFs) -> FilesOutcome {
        if self.dialog.is_some() {
            self.handle_dialog_action(action);
            return FilesOutcome::Stay;
        }
        let last = self.entries.len().saturating_sub(1);
        match action {
            InputAction::Up => self.focused = self.focused.saturating_sub(1),
            InputAction::Down => self.focused = (self.focused + 1).min(last),
            InputAction::Left | InputAction::PrevTab => self.focused = self.focused.saturating_sub(PAGE_ROWS),
            InputAction::Right | InputAction::NextTab => self.focused = (self.focused + PAGE_ROWS).min(last),
            InputAction::Activate => self.enter_focused(fs),
            InputAction::Options if self.is_picking() => return FilesOutcome::Picked(self.dir.clone()),
            InputAction::Options => return self.request_delete(),
            InputAction::Back => {
                if !self.go_up(fs) {
                    return FilesOutcome::Leave;
                }
            }
            InputAction::Menu => return FilesOutcome::Leave,
            _ => {}
        }
        FilesOutcome::Stay
    }

    /// A tap on list row `idx`: the first tap focuses, a tap on the focused row opens it.
    pub fn tap_row(&mut self, idx: usize, fs: &dyn PlatformFs) {
        if idx >= self.entries.len() {
            return;
        }
        if idx == self.focused {
            self.enter_focused(fs);
        } else {
            self.focused = idx;
        }
    }

    /// Runs the delete job for one frame. Returns the result text when it ends.
    pub fn tick(&mut self, fs: &dyn PlatformFs) -> Option<String> {
        let job = self.job.as_mut()?;
        if !job.step(fs, &self.protected, DELETE_OPS_PER_FRAME) {
            return None;
        }
        let job = self.job.take()?;
        let (text, is_error) = job.message();
        if job.report.removed > 0 {
            self.changed = true;
        }
        self.dialog = None;
        self.reload(fs);
        if job.report.removed > 0 {
            self.refresh_space(fs);
        }
        self.status = Some(FilesStatus { text: text.clone(), is_error });
        Some(text)
    }
}
