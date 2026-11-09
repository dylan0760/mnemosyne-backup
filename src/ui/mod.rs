//! Graphical user interface.

mod dialogs;
mod diskmap;
mod restore;
mod tabs;
mod wizard;

use crate::catalog::{self, BackupFile};
use crate::definition::{self, BackupDefinition};
use crate::disk::{self, Disk};
use crate::jobs::{self, Job, LogRecord, Status};
use crate::model::{BackupKind, JobKind};
use crate::settings::{Settings, Theme};
use crate::util;
use eframe::egui::{self, Color32, RichText, Ui};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tab {
    Create,
    Existing,
    Scheduled,
    Definitions,
    Logs,
}

impl Tab {
    const ALL: [Tab; 5] = [Tab::Create, Tab::Existing, Tab::Scheduled, Tab::Definitions, Tab::Logs];
    fn label(self) -> &'static str {
        match self {
            Tab::Create => "Create Backups",
            Tab::Existing => "Existing Backups",
            Tab::Scheduled => "Scheduled Backups",
            Tab::Definitions => "Definition Files",
            Tab::Logs => "Logs",
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Tab::Create => "💾",
            Tab::Existing => "🗄",
            Tab::Scheduled => "🕓",
            Tab::Definitions => "📄",
            Tab::Logs => "📋",
        }
    }
}

pub(crate) struct Confirm {
    pub title: String,
    pub text: String,
    pub require_check: Option<String>,
    pub checked: bool,
    pub yes_label: String,
    pub on_yes: Option<Box<Action>>,
}

pub(crate) enum Action {
    RefreshAll,
    RefreshDisks,
    RefreshBackups,
    NewImageWizard { only_disk: Option<u32>, windows_only: bool },
    NewFileWizard,
    EditDefinition(BackupDefinition),
    CloneDisk(u32),
    RestoreImage(PathBuf),
    RestoreFiles(PathBuf),
    BrowseImage(PathBuf),
    DetachImage(PathBuf),
    Verify(PathBuf),
    ExportVhd(PathBuf),
    DeleteBackups(Vec<PathBuf>),
    RunDefinition(BackupDefinition, Option<BackupKind>),
    SaveDefinition(BackupDefinition),
    DeleteDefinition(String),
    StartJob(Job),
    Message(String, String),
    Confirm(Confirm),
    BrowseForBackupFile,
    VerifyPick,
    EditLocations,
    Rescue,
    Settings,
    About,
    Tab(Tab),
    CheckUpdates { manual: bool },
    InstallUpdate(crate::update::Release),
    SkipUpdate(String),
}

pub(crate) type UpdateResult = Result<crate::update::Release, String>;

pub struct App {
    pub(crate) settings: Settings,
    pub(crate) disks: Vec<Disk>,
    pub(crate) checks: HashMap<(u32, u64), bool>,
    pub(crate) tab: Tab,
    pub(crate) existing_images: bool,
    pub(crate) backups: Vec<BackupFile>,
    pub(crate) selected_backup: Option<PathBuf>,
    pub(crate) defs: Vec<BackupDefinition>,
    pub(crate) selected_def: Option<String>,
    pub(crate) selected_sched: Option<(String, String)>,
    pub(crate) logs: Vec<LogRecord>,
    pub(crate) selected_log: Option<usize>,
    pub(crate) log_filter: Option<Status>,
    pub(crate) jobs: Vec<Job>,
    pub(crate) show_monitor: bool,
    pub(crate) wizard: Option<wizard::BackupWizard>,
    pub(crate) diskwiz: Option<restore::DiskWizard>,
    pub(crate) dlg: dialogs::Dialogs,
    pub(crate) mounted: Vec<PathBuf>,
    pub(crate) task_names: Vec<String>,
    pub(crate) actions: Vec<Action>,
    /// Pending update check and whether the user started it (shows a dialog).
    pub(crate) update_rx: Option<(std::sync::mpsc::Receiver<UpdateResult>, bool)>,
    /// A newer release found by the last check.
    pub(crate) update_available: Option<crate::update::Release>,
    pub(crate) update_banner_closed: bool,
    /// Set by the download job when a verified installer is ready.
    pub(crate) update_ready: Arc<std::sync::Mutex<Option<PathBuf>>>,
    elevated: bool,
    finished_seen: usize,
}

pub fn app_icon() -> egui::IconData {
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    let c = (n as f32 - 1.0) / 2.0;
    for y in 0..n {
        for x in 0..n {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let r = (dx * dx + dy * dy).sqrt();
            let i = (y * n + x) * 4;
            if r <= 30.5 {
                // Blue disc with a white "M"-like platter ring.
                let ring = (r - 19.0).abs() < 3.2 || r < 5.0;
                let (cr, cg, cb) = if ring { (255, 255, 255) } else { (0, 102, 180) };
                let a = ((30.5 - r).clamp(0.0, 1.0) * 255.0) as u8;
                rgba[i..i + 4].copy_from_slice(&[cr, cg, cb, a]);
            }
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("{} {}", util::APP_NAME, util::APP_VERSION))
            .with_inner_size([1240.0, 800.0])
            .with_min_inner_size([960.0, 620.0])
            .with_icon(Arc::new(app_icon())),
        ..Default::default()
    };
    eframe::run_native(util::APP_NAME, options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
        .map_err(|e| e.to_string())
}

/// Use the Windows UI font with Segoe symbol/emoji fonts as fallbacks for icons; keep the
/// built-in fonts as a last resort (e.g. in Windows PE, where these files may be missing).
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let mut front = Vec::new();
    let mut back = Vec::new();
    for (name, file, primary) in [("segoeui", "segoeui.ttf", true), ("seguisym", "seguisym.ttf", false), ("seguiemj", "seguiemj.ttf", false)] {
        if let Ok(bytes) = std::fs::read(format!("{}\\Fonts\\{}", dir, file)) {
            fonts.font_data.insert(name.to_string(), Arc::new(egui::FontData::from_owned(bytes)));
            if primary { front.push(name.to_string()) } else { back.push(name.to_string()) }
        }
    }
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        for (i, n) in front.iter().enumerate() {
            list.insert(i, n.clone());
        }
        list.extend(back.iter().cloned());
    }
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        list.extend(back.iter().cloned());
    }
    ctx.set_fonts(fonts);
}

pub(crate) fn apply_theme(ctx: &egui::Context, t: Theme) {
    ctx.set_theme(match t {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        install_fonts(ctx);
        let settings = Settings::load();
        apply_theme(ctx, settings.theme());
        ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 4.0);
            for (_, f) in s.text_styles.iter_mut() {
                f.size *= 1.06;
            }
        });
        let mut app = App {
            settings,
            disks: vec![],
            checks: HashMap::new(),
            tab: Tab::Create,
            existing_images: true,
            backups: vec![],
            selected_backup: None,
            defs: vec![],
            selected_def: None,
            selected_sched: None,
            logs: vec![],
            selected_log: None,
            log_filter: None,
            jobs: vec![],
            show_monitor: false,
            wizard: None,
            diskwiz: None,
            dlg: Default::default(),
            mounted: vec![],
            task_names: vec![],
            actions: vec![],
            update_rx: None,
            update_available: None,
            update_banner_closed: false,
            update_ready: Arc::new(std::sync::Mutex::new(None)),
            elevated: util::is_elevated(),
            finished_seen: 0,
        };
        app.refresh_all();
        let debug_view = cfg!(debug_assertions) && std::env::var_os("MNEMOSYNE_DEBUG_VIEW").is_some();
        if app.settings.check_updates && !debug_view && util::now_unix() - app.settings.last_update_check >= 86_400 {
            app.start_update_check(false);
        }
        #[cfg(debug_assertions)]
        {
            app.debug_start_view();
            apply_theme(ctx, app.settings.theme());
        }
        app
    }

    /// Debug builds only: open a screen directly (used for screenshots during development).
    #[cfg(debug_assertions)]
    fn debug_start_view(&mut self) {
        if let Ok(t) = std::env::var("MNEMOSYNE_DEBUG_THEME") {
            // Not saved: only affects this debug session.
            self.settings.theme = Some(if t == "dark" { Theme::Dark } else { Theme::Light });
        }
        let Ok(v) = std::env::var("MNEMOSYNE_DEBUG_VIEW") else { return };
        let mut page = 0;
        let view = match v.split_once(':') {
            Some((a, b)) => {
                page = b.parse().unwrap_or(0);
                a.to_string()
            }
            None => v,
        };
        match view.as_str() {
            "existing" => self.tab = Tab::Existing,
            "scheduled" => self.tab = Tab::Scheduled,
            "definitions" => self.tab = Tab::Definitions,
            "logs" => self.tab = Tab::Logs,
            "image" => self.apply(Action::NewImageWizard { only_disk: None, windows_only: false }),
            "files" => self.apply(Action::NewFileWizard),
            "clone" => {
                if let Some(n) = self.disks.first().map(|d| d.info.number) {
                    self.apply(Action::CloneDisk(n));
                }
            }
            "rescue" => self.apply(Action::Rescue),
            "update" | "update-dialog" => {
                let rel = crate::update::Release {
                    tag: "v9.9.9".into(),
                    version: crate::update::Version::parse("9.9.9").unwrap(),
                    title: "Mnemosyne Backup 9.9.9 (debug sample)".into(),
                    notes: "## What's new\n\n- Sample release used for development screenshots.\n- Second line of notes.".into(),
                    page_url: crate::update::releases_page(),
                    published: "2026-11-09T12:00:00Z".into(),
                    msi: Some(crate::update::Asset { name: "MnemosyneBackup-9.9.9-x64.msi".into(), url: String::new(), size: 6_000_000, sha256: None }),
                    checksum: None,
                };
                self.update_available = Some(rel.clone());
                if view == "update-dialog" {
                    self.dlg.update = Some(dialogs::UpdateDlg::Found(rel));
                }
            }
            "settings" => self.apply(Action::Settings),
            "monitor" => self.job("Demo backup", "Disk Image", |p| {
                p.set_total(100 << 30);
                p.set_phase("Imaging");
                while !p.is_cancelled() {
                    p.add(300 << 20);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                anyhow::bail!("Cancelled")
            }),
            _ => {}
        }
        if let Some(w) = &mut self.wizard {
            w.debug_page(page);
        }
    }

    pub(crate) fn refresh_disks(&mut self) {
        self.disks = disk::enumerate_disks();
        for d in &self.disks {
            for p in &d.partitions {
                self.checks.entry((d.info.number, p.offset)).or_insert(true);
            }
        }
    }

    pub(crate) fn refresh_backups(&mut self) {
        let mut locs = self.settings.locations.clone();
        for d in &self.defs {
            if !d.destination.is_empty() && !locs.iter().any(|l| l.eq_ignore_ascii_case(&d.destination)) {
                locs.push(d.destination.clone());
            }
        }
        self.backups = catalog::scan_locations(&locs);
        self.mounted = crate::browse::mounted();
    }

    pub(crate) fn refresh_defs(&mut self) {
        self.defs = definition::load_definitions();
        self.task_names = crate::taskscheduler::list_tasks();
    }

    pub(crate) fn refresh_logs(&mut self) {
        self.logs = jobs::load_logs();
        if self.selected_log.map(|i| i >= self.logs.len()).unwrap_or(false) {
            self.selected_log = None;
        }
    }

    fn refresh_all(&mut self) {
        self.refresh_disks();
        self.refresh_defs();
        self.refresh_backups();
        self.refresh_logs();
    }

    pub(crate) fn job(&mut self, title: &str, kind: &str, f: impl FnOnce(Arc<jobs::Progress>) -> anyhow::Result<String> + Send + 'static) {
        let j = jobs::spawn(title, kind, false, f);
        self.jobs.push(j);
        self.show_monitor = true;
    }

    pub(crate) fn running_jobs(&self) -> usize {
        self.jobs.iter().filter(|j| !j.is_finished()).count()
    }

    fn default_def(&self, kind: JobKind) -> BackupDefinition {
        let mut d = BackupDefinition::new(kind);
        d.destination = self.settings.default_destination.clone();
        d.options.compression = self.settings.compression;
        d.options.verify_after = self.settings.verify_after;
        d.options.use_vss = self.settings.use_vss;
        d
    }

    fn apply(&mut self, a: Action) {
        match a {
            Action::RefreshAll => self.refresh_all(),
            Action::RefreshDisks => self.refresh_disks(),
            Action::RefreshBackups => self.refresh_backups(),
            Action::Tab(t) => self.tab = t,
            Action::NewImageWizard { only_disk, windows_only } => {
                self.refresh_disks();
                let mut disks: Vec<Disk> = self.disks.clone();
                let mut checks = self.checks.clone();
                if let Some(n) = only_disk {
                    disks.retain(|d| d.info.number == n);
                } else if windows_only {
                    disks.retain(|d| d.is_system_disk);
                    checks.clear();
                    for d in &disks {
                        for p in &d.partitions {
                            checks.insert((d.info.number, p.offset), p.is_system);
                        }
                    }
                } else {
                    disks.retain(|d| d.partitions.iter().any(|p| *checks.get(&(d.info.number, p.offset)).unwrap_or(&false)));
                }
                if disks.is_empty() {
                    self.actions.push(Action::Message(
                        "Nothing selected".into(),
                        if windows_only { "The disk that holds Windows could not be identified.".into() } else { "Select at least one partition on the Local Disks view.".into() },
                    ));
                    return;
                }
                let def = self.default_def(JobKind::DiskImage);
                self.wizard = Some(wizard::BackupWizard::new_image(def, disks, checks, false));
            }
            Action::NewFileWizard => {
                let def = self.default_def(JobKind::FileBackup);
                self.wizard = Some(wizard::BackupWizard::new_files(def, false));
            }
            Action::EditDefinition(def) => match def.kind {
                JobKind::DiskImage => {
                    self.refresh_disks();
                    let mut checks = HashMap::new();
                    for d in &self.disks {
                        for p in &d.partitions {
                            checks.insert((d.info.number, p.offset), false);
                        }
                    }
                    let mut disks = vec![];
                    for sel in &def.disks {
                        if let Some(d) = crate::runner::find_disk(&self.disks, sel) {
                            for k in &sel.partitions {
                                checks.insert((d.info.number, k.offset), true);
                            }
                            disks.push(d.clone());
                        }
                    }
                    if disks.is_empty() {
                        disks = self.disks.clone();
                    }
                    self.wizard = Some(wizard::BackupWizard::new_image(def, disks, checks, true));
                }
                JobKind::FileBackup => self.wizard = Some(wizard::BackupWizard::new_files(def, true)),
                JobKind::Clone => {
                    self.refresh_disks();
                    match restore::DiskWizard::edit_clone(def, &self.disks) {
                        Ok(w) => self.diskwiz = Some(w),
                        Err(e) => self.actions.push(Action::Message("Cannot edit clone".into(), e)),
                    }
                }
            },
            Action::CloneDisk(n) => {
                self.refresh_disks();
                let def = self.default_def(JobKind::Clone);
                self.diskwiz = Some(restore::DiskWizard::new_clone(n, &self.disks, &self.checks, def));
            }
            Action::RestoreImage(p) => {
                self.refresh_disks();
                match restore::DiskWizard::new_restore(&p, &self.disks) {
                    Ok(w) => self.diskwiz = Some(w),
                    Err(e) => self.actions.push(Action::Message("Cannot restore".into(), e)),
                }
            }
            Action::RestoreFiles(p) => match dialogs::FileRestoreDlg::open(&p) {
                Ok(d) => self.dlg.file_restore = Some(d),
                Err(e) => self.actions.push(Action::Message("Cannot open backup".into(), e)),
            },
            Action::BrowseImage(p) => {
                let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                self.job(&format!("Browse {}", name), "Browse Image", move |pr| {
                    let (vhd, letters) = crate::browse::mount(&p, None, &pr)?;
                    for l in &letters {
                        crate::browse::open_in_explorer(&format!("{}\\", l));
                    }
                    Ok(format!(
                        "Image attached read-only as {} ({}). Use 'Detach' on the Existing Backups tab when finished.",
                        if letters.is_empty() { "a disk without letters".to_string() } else { letters.join(", ") },
                        vhd.file_name().unwrap_or_default().to_string_lossy()
                    ))
                });
            }
            Action::DetachImage(p) => {
                if let Err(e) = crate::browse::detach(&p) {
                    self.actions.push(Action::Message("Detach failed".into(), format!("{:#}", e)));
                }
                self.mounted = crate::browse::mounted();
            }
            Action::Verify(p) => {
                let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                self.job(&format!("Verify {}", name), "Verify", move |pr| {
                    if p.extension().map(|e| e == crate::filebackup::FILE_EXT).unwrap_or(false) {
                        crate::filebackup::verify_file_backup(&p, &pr)
                    } else {
                        crate::imaging::verify_image(&p, &pr)
                    }
                });
            }
            Action::ExportVhd(p) => {
                let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title("Export image to a virtual disk")
                    .add_filter("Virtual hard disk", &["vhd"])
                    .add_filter("Raw disk image", &["img"])
                    .set_file_name(format!("{}.vhd", stem))
                    .save_file()
                {
                    let vhd = dest.extension().map(|e| e.eq_ignore_ascii_case("vhd")).unwrap_or(false);
                    self.job(&format!("Export {}", stem), "Restore", move |pr| crate::imaging::restore_to_file(&p, &dest, vhd, None, &pr));
                }
            }
            Action::DeleteBackups(paths) => {
                let mut errs = vec![];
                for p in &paths {
                    if let Err(e) = std::fs::remove_file(p) {
                        errs.push(format!("{}: {}", p.display(), e));
                    }
                }
                if !errs.is_empty() {
                    self.actions.push(Action::Message("Some files could not be deleted".into(), errs.join("\n")));
                }
                self.selected_backup = None;
                self.refresh_backups();
            }
            Action::RunDefinition(def, kind) => {
                let title = def.display_name();
                let k = def.kind.label().to_string();
                self.job(&title, &k, move |pr| crate::runner::run_definition(&def, kind, &pr));
            }
            Action::SaveDefinition(def) => {
                if let Err(e) = definition::save_definition(&def) {
                    self.actions.push(Action::Message("Could not save definition".into(), e.to_string()));
                    return;
                }
                if let Err(e) = crate::taskscheduler::install(&def) {
                    self.actions.push(Action::Message(
                        "Schedule not registered".into(),
                        format!("The definition was saved, but Windows Task Scheduler reported an error:\n\n{:#}", e),
                    ));
                }
                if !self.settings.locations.iter().any(|l| l.eq_ignore_ascii_case(&def.destination)) && !def.destination.is_empty() {
                    self.settings.add_location(&def.destination);
                }
                self.selected_def = Some(def.id.clone());
                self.refresh_defs();
            }
            Action::DeleteDefinition(id) => {
                let _ = crate::taskscheduler::remove(&id);
                definition::delete_definition(&id);
                self.selected_def = None;
                self.refresh_defs();
            }
            Action::StartJob(j) => {
                self.jobs.push(j);
                self.show_monitor = true;
            }
            Action::Message(t, m) => self.dlg.messages.push((t, m)),
            Action::Confirm(c) => self.dlg.confirm = Some(c),
            Action::BrowseForBackupFile => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Browse for a backup file")
                    .add_filter("Mnemosyne backups", &[crate::imaging::IMAGE_EXT, crate::filebackup::FILE_EXT])
                    .pick_file()
                {
                    if let Some(dir) = p.parent() {
                        self.settings.add_location(&dir.to_string_lossy());
                    }
                    self.existing_images = p.extension().map(|e| e == crate::imaging::IMAGE_EXT).unwrap_or(true);
                    self.selected_backup = Some(p);
                    self.tab = Tab::Existing;
                    self.refresh_backups();
                }
            }
            Action::VerifyPick => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Select a backup file to verify")
                    .add_filter("Mnemosyne backups", &[crate::imaging::IMAGE_EXT, crate::filebackup::FILE_EXT])
                    .pick_file()
                {
                    self.actions.push(Action::Verify(p));
                }
            }
            Action::EditLocations => self.dlg.locations = Some(dialogs::LocationsDlg::new(&self.settings.locations)),
            Action::Rescue => self.dlg.rescue = Some(dialogs::RescueDlg::new()),
            Action::Settings => self.dlg.settings = Some(self.settings.clone()),
            Action::About => self.dlg.about = true,
            Action::CheckUpdates { manual } => self.start_update_check(manual),
            Action::SkipUpdate(tag) => {
                self.settings.skipped_version = Some(tag);
                self.settings.save();
            }
            Action::InstallUpdate(rel) => {
                if self.running_jobs() > 0 {
                    self.actions.push(Action::Message(
                        "Operation in progress".into(),
                        "Wait for the running backup, restore or other operation to finish before updating.".into(),
                    ));
                    return;
                }
                let ready = self.update_ready.clone();
                self.job(&format!("Download update {}", rel.version), "Update", move |p| {
                    let path = crate::update::download_update(&rel, &p)?;
                    *ready.lock().unwrap() = Some(path.clone());
                    Ok(format!("Downloaded and verified {}", path.file_name().unwrap_or_default().to_string_lossy()))
                });
            }
        }
    }

    pub(crate) fn start_update_check(&mut self, manual: bool) {
        if self.update_rx.is_some() {
            if manual {
                self.dlg.update = Some(dialogs::UpdateDlg::Checking);
            }
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::update::fetch_latest().map_err(|e| format!("{:#}", e)));
        });
        self.update_rx = Some((rx, manual));
        if manual {
            self.dlg.update = Some(dialogs::UpdateDlg::Checking);
        }
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        if let Some((rx, manual)) = &self.update_rx {
            let manual = *manual;
            match rx.try_recv() {
                Ok(r) => {
                    self.update_rx = None;
                    self.settings.last_update_check = util::now_unix();
                    self.settings.save();
                    match r {
                        Ok(rel) => {
                            let newer = rel.is_newer_than_current();
                            if newer {
                                self.update_banner_closed = false;
                                self.update_available = Some(rel.clone());
                            }
                            if manual || matches!(self.dlg.update, Some(dialogs::UpdateDlg::Checking)) {
                                self.dlg.update = Some(dialogs::UpdateDlg::Found(rel));
                            }
                        }
                        Err(e) => {
                            if manual || matches!(self.dlg.update, Some(dialogs::UpdateDlg::Checking)) {
                                self.dlg.update = Some(dialogs::UpdateDlg::Failed(e));
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.update_rx = None,
            }
        }
        if let Some(p) = self.update_ready.lock().unwrap().take() {
            self.dlg.install_ready = Some(p);
        }
    }

    fn update_banner(&mut self, ui: &mut Ui) {
        let Some(rel) = self.update_available.clone() else { return };
        if self.update_banner_closed || self.settings.skipped_version.as_deref() == Some(rel.tag.as_str()) {
            return;
        }
        egui::Panel::top("update_banner").show(ui, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("⬆").color(diskmap::accent()).size(16.0));
                ui.label(RichText::new(format!("Mnemosyne Backup {} is available", rel.version)).strong());
                ui.label(RichText::new(format!("(you have {})", util::APP_VERSION)).weak());
                if ui.button("What's new").clicked() {
                    self.dlg.update = Some(dialogs::UpdateDlg::Found(rel.clone()));
                }
                if ui.add_enabled(rel.msi.is_some(), egui::Button::new(RichText::new("Download and Install").strong())).clicked() {
                    self.actions.push(Action::InstallUpdate(rel.clone()));
                }
                if ui.button("Skip this version").clicked() {
                    self.actions.push(Action::SkipUpdate(rel.tag.clone()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✖").on_hover_text("Hide until next start").clicked() {
                        self.update_banner_closed = true;
                    }
                });
            });
            ui.add_space(3.0);
        });
    }

    pub(crate) fn set_theme(&mut self, ctx: &egui::Context, t: Theme) {
        self.settings.set_theme(t);
        self.settings.save();
        apply_theme(ctx, t);
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Browse for a backup file...").clicked() {
                    self.actions.push(Action::BrowseForBackupFile);
                }
                if ui.button("Defaults and Settings...").clicked() {
                    self.actions.push(Action::Settings);
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Backup", |ui| {
                if ui.button("Image selected disks on this computer...").clicked() {
                    self.actions.push(Action::NewImageWizard { only_disk: None, windows_only: false });
                }
                if ui.button("Create an image of the partition(s) required to backup and restore Windows...").clicked() {
                    self.actions.push(Action::NewImageWizard { only_disk: None, windows_only: true });
                }
                if ui.button("Create a File and Folder backup...").clicked() {
                    self.actions.push(Action::NewFileWizard);
                }
            });
            ui.menu_button("Restore", |ui| {
                if ui.button("Browse for an image or backup file to restore...").clicked() {
                    self.actions.push(Action::BrowseForBackupFile);
                }
                if ui.button("Existing Backups").clicked() {
                    self.actions.push(Action::Tab(Tab::Existing));
                }
            });
            ui.menu_button("Other Tasks", |ui| {
                if ui.button("Create Rescue Media...").clicked() {
                    self.actions.push(Action::Rescue);
                }
                if ui.button("Verify Image or Backup File...").clicked() {
                    self.actions.push(Action::VerifyPick);
                }
                if ui.button("Edit Backup Locations...").clicked() {
                    self.actions.push(Action::EditLocations);
                }
                if ui.button("Show Backup Monitor").clicked() {
                    self.show_monitor = true;
                }
                ui.separator();
                if ui.button("Defaults and Settings...").clicked() {
                    self.actions.push(Action::Settings);
                }
            });
            ui.menu_button("View", |ui| {
                for t in Tab::ALL {
                    if ui.button(t.label()).clicked() {
                        self.actions.push(Action::Tab(t));
                    }
                }
                ui.separator();
                ui.menu_button("Theme", |ui| {
                    let current = self.settings.theme();
                    for t in Theme::ALL {
                        if ui.radio(current == t, t.label()).clicked() {
                            let ctx = ui.ctx().clone();
                            self.set_theme(&ctx, t);
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui.button("Refresh").clicked() {
                    self.actions.push(Action::RefreshAll);
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Check for Updates...").clicked() {
                    self.actions.push(Action::CheckUpdates { manual: true });
                }
                if ui.button("Release Notes on GitHub").clicked() {
                    let _ = std::process::Command::new("explorer").arg(crate::update::releases_page()).spawn();
                }
                ui.separator();
                if ui.button("About Mnemosyne Backup").clicked() {
                    self.actions.push(Action::About);
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let big = |ui: &mut Ui, icon: &str, text: &str, tip: &str| -> bool {
                ui.add(egui::Button::new(RichText::new(format!("{}  {}", icon, text)).size(15.0)).min_size(egui::vec2(0.0, 34.0)))
                    .on_hover_text(tip)
                    .clicked()
            };
            if big(ui, "💾", "Image Disks", "Image the selected disks on this computer") {
                self.actions.push(Action::NewImageWizard { only_disk: None, windows_only: false });
            }
            if big(ui, "🖥", "Image Windows", "Create an image of the partitions required to back up and restore Windows") {
                self.actions.push(Action::NewImageWizard { only_disk: None, windows_only: true });
            }
            if big(ui, "📁", "Files and Folders", "Create a file and folder backup") {
                self.actions.push(Action::NewFileWizard);
            }
            ui.separator();
            if big(ui, "↺", "Restore", "Restore from an existing backup") {
                self.actions.push(Action::Tab(Tab::Existing));
            }
            if big(ui, "⛑", "Rescue", "Create rescue media") {
                self.actions.push(Action::Rescue);
            }
            if big(ui, "✔", "Verify", "Verify an image or backup file") {
                self.actions.push(Action::VerifyPick);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if big(ui, "⟳", "Refresh", "Refresh disks, backups, definitions and logs") {
                    self.actions.push(Action::RefreshAll);
                }
                let dark = ui.visuals().dark_mode;
                let (icon, tip) = if dark { ("☀", "Switch to light mode") } else { ("🌙", "Switch to dark mode") };
                if ui
                    .add(egui::Button::new(RichText::new(icon).size(17.0)).min_size(egui::vec2(38.0, 34.0)))
                    .on_hover_text(format!("{} (View > Theme for more options)", tip))
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.set_theme(&ctx, if dark { Theme::Light } else { Theme::Dark });
                }
                let n = self.running_jobs();
                if n > 0 && ui.button(RichText::new(format!("▶ {} running", n)).color(diskmap::accent())).clicked() {
                    self.show_monitor = true;
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if self.elevated {
                ui.label(RichText::new("● Administrator").color(Color32::from_rgb(40, 150, 60)));
            } else {
                ui.label(RichText::new("● Not running as administrator - imaging, cloning and restore are unavailable").color(Color32::from_rgb(200, 90, 20)));
                if ui.small_button("Restart as administrator").clicked() && util::relaunch_elevated("") {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ui.separator();
            ui.label(format!("{} disk(s)", self.disks.len()));
            ui.separator();
            ui.label(format!("{} definition(s)", self.defs.len()));
            if let Some(j) = self.jobs.iter().rev().find(|j| !j.is_finished()) {
                ui.separator();
                ui.add(egui::ProgressBar::new(j.progress.fraction()).desired_width(180.0).show_percentage());
                ui.label(format!("{} - {}", j.title, j.progress.phase()));
            } else {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} {} - free and open source", util::APP_NAME, util::APP_VERSION)).weak());
                });
            }
        });
    }

    fn nav(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        for t in Tab::ALL {
            let sel = self.tab == t;
            let text = RichText::new(format!("{}  {}", t.icon(), t.label())).size(15.0);
            let text = if sel { text.strong().color(Color32::WHITE) } else { text };
            let btn = egui::Button::new(text)
                .fill(if sel { diskmap::accent_fill() } else { Color32::TRANSPARENT })
                .min_size(egui::vec2(ui.available_width(), 38.0));
            if ui.add(btn).clicked() {
                self.tab = t;
                match t {
                    Tab::Existing => self.refresh_backups(),
                    Tab::Logs => self.refresh_logs(),
                    Tab::Scheduled | Tab::Definitions => self.refresh_defs(),
                    Tab::Create => {}
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        diskmap::set_dark(ui.visuals().dark_mode);
        self.poll_updates(&ctx);

        let finished = self.jobs.iter().filter(|j| j.is_finished()).count();
        if finished != self.finished_seen {
            self.finished_seen = finished;
            self.refresh_backups();
            self.refresh_defs();
            self.refresh_logs();
        }
        if self.running_jobs() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });
        self.update_banner(ui);
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("nav").resizable(false).exact_size(210.0).show(ui, |ui| self.nav(ui));
        egui::CentralPanel::default_margins().show(ui, |ui| match self.tab {
            Tab::Create => tabs::create_tab(self, ui),
            Tab::Existing => tabs::existing_tab(self, ui),
            Tab::Scheduled => tabs::scheduled_tab(self, ui),
            Tab::Definitions => tabs::definitions_tab(self, ui),
            Tab::Logs => tabs::logs_tab(self, ui),
        });

        if let Some(w) = &mut self.wizard {
            match w.show(&ctx) {
                wizard::WizardResult::None => {}
                wizard::WizardResult::Cancel => self.wizard = None,
                wizard::WizardResult::Finish { def, run_now, save } => {
                    self.wizard = None;
                    if save {
                        self.actions.push(Action::SaveDefinition(def.clone()));
                    }
                    if run_now {
                        self.actions.push(Action::RunDefinition(def, Some(BackupKind::Full)));
                    }
                }
            }
        }
        if let Some(w) = &mut self.diskwiz {
            let mut out = Vec::new();
            let close = w.show(&ctx, &mut out);
            self.actions.extend(out);
            if close {
                self.diskwiz = None;
            }
        }
        dialogs::show_all(self, &ctx);

        let pending: Vec<Action> = std::mem::take(&mut self.actions);
        for a in pending {
            self.apply(a);
        }
    }
}
