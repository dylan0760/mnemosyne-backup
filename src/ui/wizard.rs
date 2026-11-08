//! Disk Image and File and Folder backup wizards.

use super::diskmap;
use crate::definition::*;
use crate::disk::Disk;
use crate::model::{BackupKind, Compression, JobKind};
use crate::util::human_size;
use eframe::egui::{self, Color32, RichText, Ui};
use std::collections::HashMap;

pub enum WizardResult {
    None,
    Cancel,
    Finish { def: BackupDefinition, run_now: bool, save: bool },
}

pub struct SaveOptions {
    pub run_now: bool,
    pub save: bool,
    pub name: String,
}

/// Editing state for the schedule list (shared with the clone wizard).
#[derive(Default)]
pub struct ScheduleState {
    pub selected: Option<usize>,
    pub editing: Option<(Option<usize>, Schedule)>,
}

pub struct BackupWizard {
    pub def: BackupDefinition,
    editing: bool,
    page: usize,
    disks: Vec<Disk>,
    checks: HashMap<(u32, u64), bool>,
    template: Option<usize>,
    sched: ScheduleState,
    show_advanced: bool,
    alt: Option<AltDlg>,
    filters: Option<(String, String)>,
    sel_source: Option<usize>,
    save_opts: Option<SaveOptions>,
    error: Option<String>,
}

pub struct AltDlg {
    list: Vec<String>,
    input: String,
    sel: Option<usize>,
}

fn pages(kind: JobKind) -> [&'static str; 3] {
    match kind {
        JobKind::FileBackup => ["Backup Sources and Destination", "Edit the Plan for this Backup", "Summary"],
        _ => ["Select Disks and Destination", "Edit the Plan for this Backup", "Summary"],
    }
}

impl BackupWizard {
    pub fn new_image(def: BackupDefinition, disks: Vec<Disk>, checks: HashMap<(u32, u64), bool>, editing: bool) -> Self {
        Self::make(def, disks, checks, editing)
    }

    pub fn new_files(def: BackupDefinition, editing: bool) -> Self {
        Self::make(def, vec![], HashMap::new(), editing)
    }

    fn make(def: BackupDefinition, disks: Vec<Disk>, checks: HashMap<(u32, u64), bool>, editing: bool) -> Self {
        BackupWizard {
            def,
            editing,
            page: 0,
            disks,
            checks,
            template: None,
            sched: ScheduleState::default(),
            show_advanced: false,
            alt: None,
            filters: None,
            sel_source: None,
            save_opts: None,
            error: None,
        }
    }

    #[cfg(debug_assertions)]
    pub fn debug_page(&mut self, page: usize) {
        if page > 0 {
            if self.def.destination.is_empty() {
                self.def.destination = "D:\\Backups".into();
            }
            if self.def.kind == JobKind::FileBackup && self.def.sources.is_empty() {
                self.def.sources.push("C:\\Users\\Public\\Documents".into());
            }
            self.sync_disks();
            if page == 1 {
                let t = &plan_templates()[0];
                self.template = Some(0);
                self.def.schedules = t.schedules.clone();
                self.def.retention = t.retention.clone();
            }
            self.page = page.min(2);
        }
    }

    fn sync_disks(&mut self) {
        self.def.disks = self
            .disks
            .iter()
            .filter_map(|d| {
                let parts: Vec<PartKey> = d
                    .partitions
                    .iter()
                    .filter(|p| *self.checks.get(&(d.info.number, p.offset)).unwrap_or(&false))
                    .map(|p| PartKey { offset: p.offset, length: p.length })
                    .collect();
                (!parts.is_empty()).then(|| DiskSelection {
                    disk_id: d.info.disk_id.clone(),
                    disk_number: d.info.number,
                    model: d.info.model.clone(),
                    partitions: parts,
                })
            })
            .collect();
    }

    fn validate(&mut self) -> Result<(), String> {
        if self.page == 0 {
            match self.def.kind {
                JobKind::DiskImage => {
                    self.sync_disks();
                    if self.def.disks.is_empty() {
                        return Err("Select at least one partition to image.".into());
                    }
                }
                JobKind::FileBackup => {
                    if self.def.sources.is_empty() {
                        return Err("Add at least one source folder.".into());
                    }
                }
                JobKind::Clone => {}
            }
            if self.def.destination.trim().is_empty() {
                return Err("Choose a destination folder.".into());
            }
            if self.def.kind == JobKind::DiskImage {
                let dest = self.def.destination.to_uppercase();
                for sel in &self.def.disks {
                    if let Some(d) = self.disks.iter().find(|d| d.info.number == sel.disk_number) {
                        for k in &sel.partitions {
                            if let Some(p) = d.partitions.iter().find(|p| p.offset == k.offset) {
                                if let Some(l) = &p.letter {
                                    if dest.starts_with(&l.to_uppercase()) {
                                        return Err(format!("The destination is on {}, which is being imaged. Choose a different drive.", l));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if self.page == 1 {
            for s in &self.def.schedules {
                if s.frequency == Frequency::Weekly && !s.weekdays.iter().any(|&b| b) {
                    return Err("A weekly schedule needs at least one day.".into());
                }
            }
        }
        Ok(())
    }

    pub fn show(&mut self, ctx: &egui::Context) -> WizardResult {
        let mut result = WizardResult::None;
        let mut open = true;
        let title = match (self.def.kind, self.editing) {
            (JobKind::FileBackup, false) => "File and Folder Backup".to_string(),
            (JobKind::FileBackup, true) => format!("Edit File and Folder Backup - {}", self.def.display_name()),
            (_, false) => "Disk Image".to_string(),
            (_, true) => format!("Edit Disk Image - {}", self.def.display_name()),
        };
        let names = pages(self.def.kind);
        egui::Window::new(title)
            .id(egui::Id::unique("backup_wizard"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([900.0, 640.0])
            .show(ctx, |ui| {
                egui::Panel::left("wiz_steps").resizable(false).exact_size(190.0).show(ui, |ui| {
                    ui.add_space(6.0);
                    for (i, n) in names.iter().enumerate() {
                        let t = RichText::new(format!("{}. {}", i + 1, n));
                        ui.label(if i == self.page { t.strong().color(diskmap::accent()) } else { t.weak() });
                        ui.add_space(4.0);
                    }
                });
                egui::Panel::bottom("wiz_buttons").show(ui, |ui| {
                    ui.add_space(6.0);
                    if let Some(e) = &self.error {
                        ui.label(RichText::new(e).color(Color32::from_rgb(200, 40, 40)));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Advanced Options").clicked() {
                            self.show_advanced = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Cancel").clicked() {
                                result = WizardResult::Cancel;
                            }
                            if self.page == 2 {
                                if ui.button(RichText::new("Finish").strong()).clicked() {
                                    self.save_opts = Some(SaveOptions {
                                        run_now: !self.editing,
                                        save: true,
                                        name: self.def.name.clone(),
                                    });
                                }
                            } else if ui.button("Next >").clicked() {
                                match self.validate() {
                                    Ok(()) => {
                                        self.error = None;
                                        self.page += 1;
                                    }
                                    Err(e) => self.error = Some(e),
                                }
                            }
                            if ui.add_enabled(self.page > 0, egui::Button::new("< Back")).clicked() {
                                self.error = None;
                                self.page -= 1;
                            }
                        });
                    });
                    ui.add_space(4.0);
                });
                egui::CentralPanel::default_margins().show(ui, |ui| {
                    ui.label(RichText::new(names[self.page]).size(17.0).strong());
                    ui.separator();
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.page {
                        0 => match self.def.kind {
                            JobKind::FileBackup => self.page_sources(ui),
                            _ => self.page_disks(ui),
                        },
                        1 => self.page_plan(ui),
                        _ => self.page_summary(ui),
                    });
                });
            });
        if !open {
            result = WizardResult::Cancel;
        }

        if self.show_advanced {
            advanced_window(ctx, &mut self.def.options, &mut self.show_advanced, self.def.kind);
        }
        if let Some(dlg) = &mut self.alt {
            match alt_window(ctx, dlg) {
                Some(true) => {
                    self.def.alt_destinations = dlg.list.clone();
                    self.alt = None;
                }
                Some(false) => self.alt = None,
                None => {}
            }
        }
        if let Some((inc, exc)) = &mut self.filters {
            let mut done = None;
            egui::Window::new("Edit Source Folder Filters").collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label("Include files matching (one pattern per line, e.g. *.docx). Leave empty to include all files:");
                ui.add(egui::TextEdit::multiline(inc).desired_rows(4).desired_width(420.0));
                ui.label("Exclude files and folders matching (e.g. *.tmp, Temp, node_modules):");
                ui.add(egui::TextEdit::multiline(exc).desired_rows(4).desired_width(420.0));
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            match done {
                Some(true) => {
                    let split = |s: &str| s.lines().flat_map(|l| l.split(';')).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                    self.def.include = split(inc);
                    self.def.exclude = split(exc);
                    self.filters = None;
                }
                Some(false) => self.filters = None,
                None => {}
            }
        }
        schedule_editor(ctx, &mut self.def.schedules, &mut self.sched);

        if let Some(so) = &mut self.save_opts {
            let mut done = None;
            let has_sched = self.def.schedules.iter().any(|s| s.enabled);
            if has_sched {
                so.save = true;
            }
            egui::Modal::new(egui::Id::unique("save_opts")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new("Backup Save Options").size(16.0).strong());
                ui.separator();
                ui.checkbox(&mut so.run_now, "Run this backup now");
                ui.add_enabled(!has_sched, egui::Checkbox::new(&mut so.save, "Save as a Backup Definition File"));
                if has_sched {
                    ui.label(RichText::new("Required because a schedule has been defined.").weak());
                }
                ui.add_space(4.0);
                ui.label("Name:");
                ui.add(egui::TextEdit::singleline(&mut so.name).hint_text("e.g. Weekly system image").desired_width(340.0));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("OK").strong()).clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            match done {
                Some(true) => {
                    let (name, run_now, save) = (so.name.trim().to_string(), so.run_now, so.save);
                    self.def.name = name;
                    if self.def.kind == JobKind::DiskImage {
                        self.sync_disks();
                    }
                    result = WizardResult::Finish { def: self.def.clone(), run_now, save };
                    self.save_opts = None;
                }
                Some(false) => self.save_opts = None,
                None => {}
            }
        }
        result
    }

    fn destination_ui(&mut self, ui: &mut Ui, ext_note: &str) {
        ui.add_space(8.0);
        ui.label(RichText::new("Destination").strong());
        ui.horizontal(|ui| {
            ui.label("Folder:");
            ui.add(egui::TextEdit::singleline(&mut self.def.destination).hint_text("D:\\Backups or \\\\Server\\Share").desired_width(420.0));
            if ui.button("...").on_hover_text("Browse for a folder").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_title("Select a backup destination").pick_folder() {
                    self.def.destination = p.to_string_lossy().to_string();
                }
            }
            if ui.button("Alternative Locations...").clicked() {
                self.alt = Some(AltDlg { list: self.def.alt_destinations.clone(), input: String::new(), sel: None });
            }
        });
        if let Some(free) = crate::disk::free_space(std::path::Path::new(&self.def.destination)) {
            ui.label(RichText::new(format!("Free space: {}", human_size(free))).weak());
        }
        if !self.def.alt_destinations.is_empty() {
            ui.label(RichText::new(format!("Alternative locations: {}", self.def.alt_destinations.join("; "))).weak());
        }
        ui.horizontal(|ui| {
            ui.label("File name:");
            ui.add(egui::TextEdit::singleline(&mut self.def.file_name).desired_width(300.0));
            ui.label(RichText::new(format!("{{DATE}} {{TIME}} {{TYPE}} {{NAME}} {{DISK}} {{ID}}  →  .{}", ext_note)).weak());
        });
    }

    fn page_disks(&mut self, ui: &mut Ui) {
        ui.label("Select the partitions to include in the image. Partitions marked SYS are needed to start Windows.");
        ui.add_space(4.0);
        for d in self.disks.clone() {
            let n = d.info.number;
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut checks: Vec<bool> = d.partitions.iter().map(|p| *self.checks.get(&(n, p.offset)).unwrap_or(&false)).collect();
                ui.horizontal(|ui| {
                    let mut all = !checks.is_empty() && checks.iter().all(|&c| c);
                    if ui.checkbox(&mut all, "").changed() {
                        checks.iter_mut().for_each(|c| *c = all);
                    }
                    diskmap::disk_header(ui, &d.title(), if d.is_system_disk { "Windows disk" } else { "" });
                });
                diskmap::disk_row(ui, ("wiz_disk", n), &d.partitions, d.usable.0, d.usable.1, Some(&mut checks), None);
                for (i, p) in d.partitions.iter().enumerate() {
                    self.checks.insert((n, p.offset), checks[i]);
                }
            });
            ui.add_space(4.0);
        }
        let total: u64 = self
            .disks
            .iter()
            .flat_map(|d| d.partitions.iter().filter(|p| *self.checks.get(&(d.info.number, p.offset)).unwrap_or(&false)).map(|p| p.used.unwrap_or(p.length)))
            .sum();
        ui.label(RichText::new(format!("Approximate data to back up: {} (before compression)", human_size(total))).weak());
        self.destination_ui(ui, crate::imaging::IMAGE_EXT);
    }

    fn page_sources(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Backup Sources").strong());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(140.0);
            if self.def.sources.is_empty() {
                ui.label(RichText::new("No folders selected. Click 'Add Source Folders'.").weak());
            }
            for (i, s) in self.def.sources.iter().enumerate() {
                if ui.selectable_label(self.sel_source == Some(i), format!("📁 {}", s)).clicked() {
                    self.sel_source = Some(i);
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Add Source Folders...").clicked() {
                if let Some(ps) = rfd::FileDialog::new().set_title("Select folders to back up").pick_folders() {
                    for p in ps {
                        let s = p.to_string_lossy().to_string();
                        if !self.def.sources.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                            self.def.sources.push(s);
                        }
                    }
                }
            }
            if ui.button("Edit Source Folder Filters...").clicked() {
                self.filters = Some((self.def.include.join("\n"), self.def.exclude.join("\n")));
            }
            if ui.add_enabled(self.sel_source.is_some(), egui::Button::new("Remove Source Folders")).clicked() {
                if let Some(i) = self.sel_source.take() {
                    if i < self.def.sources.len() {
                        self.def.sources.remove(i);
                    }
                }
            }
        });
        if !self.def.include.is_empty() || !self.def.exclude.is_empty() {
            ui.label(RichText::new(format!("Include: {}   Exclude: {}", if self.def.include.is_empty() { "all files".into() } else { self.def.include.join(", ") }, self.def.exclude.join(", "))).weak());
        }
        self.destination_ui(ui, crate::filebackup::FILE_EXT);
    }

    fn page_plan(&mut self, ui: &mut Ui) {
        let templates = plan_templates();
        ui.horizontal(|ui| {
            ui.label("Select a template for your backup plan:");
            egui::ComboBox::from_id_salt("tmpl")
                .width(300.0)
                .selected_text(self.template.map(|i| templates[i].name).unwrap_or("Custom"))
                .show_ui(ui, |ui| {
                    for (i, t) in templates.iter().enumerate() {
                        if ui.selectable_label(self.template == Some(i), t.name).on_hover_text(t.description).clicked() {
                            self.template = Some(i);
                            self.def.schedules = t.schedules.iter().map(|s| { let mut s = s.clone(); s.id = crate::util::new_id()[..8].to_string(); s }).collect();
                            self.def.retention = t.retention.clone();
                            self.sched.selected = None;
                        }
                    }
                });
        });
        if let Some(i) = self.template {
            ui.label(RichText::new(templates[i].description).weak());
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Schedule").strong());
        schedules_ui(ui, &mut self.def.schedules, &mut self.sched, true);
        ui.add_space(10.0);
        ui.label(RichText::new("Define Retention Rules").strong());
        retention_ui(ui, &mut self.def.retention);
    }

    fn page_summary(&mut self, ui: &mut Ui) {
        let d = &self.def;
        egui::Grid::new("summary").num_columns(2).striped(true).spacing([20.0, 6.0]).show(ui, |ui| {
            let mut row = |k: &str, v: String| {
                ui.label(RichText::new(k).strong());
                ui.label(v);
                ui.end_row();
            };
            row("Operation", d.kind.label().into());
            match d.kind {
                JobKind::FileBackup => {
                    row("Source folders", d.sources.join("\n"));
                    if !d.include.is_empty() {
                        row("Include", d.include.join(", "));
                    }
                    if !d.exclude.is_empty() {
                        row("Exclude", d.exclude.join(", "));
                    }
                }
                _ => {
                    for s in &d.disks {
                        let parts: Vec<String> = self
                            .disks
                            .iter()
                            .find(|x| x.info.number == s.disk_number)
                            .map(|disk| {
                                s.partitions
                                    .iter()
                                    .filter_map(|k| disk.partitions.iter().find(|p| p.offset == k.offset))
                                    .map(|p| format!("{} ({})", diskmap::part_title(p), human_size(p.length)))
                                    .collect()
                            })
                            .unwrap_or_default();
                        row(&format!("Disk {}", s.disk_number), format!("{}\n{}", s.model, parts.join("\n")));
                    }
                }
            }
            row("Destination", d.destination.clone());
            if !d.alt_destinations.is_empty() {
                row("Alternative locations", d.alt_destinations.join("\n"));
            }
            row("File name", d.file_name.clone());
            row(
                "Schedule",
                if d.schedules.is_empty() { "None (run manually)".into() } else { d.schedules.iter().map(|s| format!("{}: {}", s.kind.label(), s.describe())).collect::<Vec<_>>().join("\n") },
            );
            let rr = |r: &Rule, n: &str| if r.enabled { format!("Retain {} {} {}", r.value, n, if r.by == RuleBy::Count { "backups" } else { "days" }) } else { format!("Keep all {} backups", n) };
            row("Retention", format!("{}\n{}\n{}", rr(&d.retention.full, "Full"), rr(&d.retention.diff, "Differential"), rr(&d.retention.inc, "Incremental")));
            row("Compression", d.options.compression.label().into());
            row("Verify after backup", if d.options.verify_after { "Yes" } else { "No" }.into());
            if d.kind == JobKind::DiskImage {
                row("Volume Shadow Copy", if d.options.use_vss { "Yes" } else { "No" }.into());
            }
        });
    }
}

pub fn schedules_ui(ui: &mut Ui, schedules: &mut Vec<Schedule>, st: &mut ScheduleState, allow_types: bool) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(90.0);
        if schedules.is_empty() {
            ui.label(RichText::new("No schedule. The backup runs only when started manually.").weak());
        } else {
            egui::Grid::new("sched_list").num_columns(3).striped(true).show(ui, |ui| {
                ui.label(RichText::new("Type").strong());
                ui.label(RichText::new("Schedule").strong());
                ui.label(RichText::new("Enabled").strong());
                ui.end_row();
                for (i, s) in schedules.iter_mut().enumerate() {
                    let r = ui.selectable_label(st.selected == Some(i), s.kind.label());
                    if r.clicked() {
                        st.selected = Some(i);
                    }
                    if r.double_clicked() {
                        st.editing = Some((Some(i), s.clone()));
                    }
                    ui.label(s.describe());
                    ui.checkbox(&mut s.enabled, "");
                    ui.end_row();
                }
            });
        }
    });
    ui.horizontal(|ui| {
        if allow_types {
            ui.menu_button("Add Schedule ▾", |ui| {
                for k in [BackupKind::Full, BackupKind::Differential, BackupKind::Incremental] {
                    if ui.button(k.label()).clicked() {
                        st.editing = Some((None, Schedule::new(k, Frequency::Weekly)));
                    }
                }
            });
        } else if ui.button("Add Schedule").clicked() {
            st.editing = Some((None, Schedule::new(BackupKind::Full, Frequency::Weekly)));
        }
        if ui.add_enabled(st.selected.is_some(), egui::Button::new("Edit Schedule")).clicked() {
            if let Some(i) = st.selected {
                if let Some(s) = schedules.get(i) {
                    st.editing = Some((Some(i), s.clone()));
                }
            }
        }
        if ui.add_enabled(st.selected.is_some(), egui::Button::new("Delete Schedule")).clicked() {
            if let Some(i) = st.selected.take() {
                if i < schedules.len() {
                    schedules.remove(i);
                }
            }
        }
    });
}

pub fn schedule_editor(ctx: &egui::Context, schedules: &mut Vec<Schedule>, st: &mut ScheduleState) {
    let Some((idx, s)) = &mut st.editing else { return };
    let mut done = None;
    egui::Window::new(format!("Schedule - {}", s.kind.label())).id(egui::Id::unique("sched_edit")).collapsible(false).resizable(false).show(ctx, |ui| {
        egui::Grid::new("sched_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Frequency");
            egui::ComboBox::from_id_salt("freq").selected_text(s.frequency.label()).show_ui(ui, |ui| {
                for f in Frequency::ALL {
                    if ui.selectable_value(&mut s.frequency, f, f.label()).clicked() && f == Frequency::EveryMinutes && s.interval < 15 {
                        s.interval = 60;
                    }
                }
            });
            ui.end_row();
            ui.label("Start date");
            ui.add(egui::TextEdit::singleline(&mut s.start_date).hint_text("YYYY-MM-DD (empty = today)").desired_width(160.0));
            ui.end_row();
            ui.label("Start time");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut s.hour).range(0..=23));
                ui.label(":");
                ui.add(egui::DragValue::new(&mut s.minute).range(0..=59).custom_formatter(|v, _| format!("{:02}", v as u32)));
            });
            ui.end_row();
            match s.frequency {
                Frequency::EveryMinutes => {
                    ui.label("Repeat every");
                    ui.add(egui::DragValue::new(&mut s.interval).range(15..=1440).suffix(" minutes"));
                    ui.end_row();
                }
                Frequency::Daily => {
                    ui.label("Recur every");
                    ui.add(egui::DragValue::new(&mut s.interval).range(1..=365).suffix(" day(s)"));
                    ui.end_row();
                }
                Frequency::Weekly => {
                    ui.label("Recur every");
                    ui.add(egui::DragValue::new(&mut s.interval).range(1..=52).suffix(" week(s) on"));
                    ui.end_row();
                    ui.label("");
                    ui.horizontal(|ui| {
                        for (i, n) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].iter().enumerate() {
                            ui.checkbox(&mut s.weekdays[i], *n);
                        }
                    });
                    ui.end_row();
                }
                Frequency::Monthly => {
                    ui.label("Day of month");
                    ui.horizontal(|ui| {
                        let mut last = s.month_day == 0;
                        if ui.checkbox(&mut last, "Last day").changed() {
                            s.month_day = if last { 0 } else { 1 };
                        }
                        if !last {
                            ui.add(egui::DragValue::new(&mut s.month_day).range(1..=31));
                        }
                    });
                    ui.end_row();
                }
                Frequency::Once => {}
            }
        });
        egui::CollapsingHeader::new("Conditions").default_open(false).show(ui, |ui| {
            ui.checkbox(&mut s.run_missed, "Run task as soon as possible after a scheduled start is missed");
            ui.checkbox(&mut s.ac_power_only, "Start the task only if the computer is on AC power");
            ui.checkbox(&mut s.stop_on_battery, "Stop if the computer switches to battery power");
            ui.checkbox(&mut s.wake_computer, "Wake the computer to run this task");
        });
        ui.label(RichText::new(s.describe()).weak());
        if let Some(n) = s.next_run(local_now()) {
            ui.label(RichText::new(format!("Next run: {}", n.format("%A %Y-%m-%d %H:%M"))).weak());
        }
        ui.horizontal(|ui| {
            if ui.button("OK").clicked() {
                done = Some(true);
            }
            if ui.button("Cancel").clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            let (idx, s) = st.editing.take().unwrap();
            match idx {
                Some(i) if i < schedules.len() => schedules[i] = s,
                _ => {
                    schedules.push(s);
                    st.selected = Some(schedules.len() - 1);
                }
            }
        }
        Some(false) => st.editing = None,
        None => {
            let _ = idx;
        }
    }
}

fn rule_row(ui: &mut Ui, label: &str, r: &mut Rule) {
    ui.checkbox(&mut r.enabled, label);
    ui.add_enabled_ui(r.enabled, |ui| {
        ui.add(egui::DragValue::new(&mut r.value).range(1..=9999));
        egui::ComboBox::from_id_salt(("rule", label)).width(90.0).selected_text(if r.by == RuleBy::Count { "Backups" } else { "Days" }).show_ui(ui, |ui| {
            ui.selectable_value(&mut r.by, RuleBy::Count, "Backups");
            ui.selectable_value(&mut r.by, RuleBy::Days, "Days");
        });
    });
    ui.end_row();
}

pub fn retention_ui(ui: &mut Ui, r: &mut Retention) {
    ui.horizontal(|ui| {
        ui.label("Apply retention rules to:");
        ui.radio_value(&mut r.scope, RetentionScope::MatchingSets, "Matching backup sets in the target folder");
        ui.radio_value(&mut r.scope, RetentionScope::AllSets, "All backup sets in the target folder");
    });
    egui::Grid::new("retention").num_columns(3).spacing([10.0, 6.0]).show(ui, |ui| {
        rule_row(ui, "Retain Full backups for", &mut r.full);
        rule_row(ui, "Retain Differential backups for", &mut r.diff);
        rule_row(ui, "Retain Incremental backups for", &mut r.inc);
    });
    ui.label(RichText::new("Deleting a Full backup also deletes the Differential and Incremental backups that depend on it.").weak());
    ui.checkbox(&mut r.purge_before, "Run the purge before the backup");
    ui.horizontal(|ui| {
        let mut on = r.min_free_gb.is_some();
        if ui.checkbox(&mut on, "Delete the oldest backup set(s) if less than").changed() {
            r.min_free_gb = if on { Some(20) } else { None };
        }
        if let Some(g) = &mut r.min_free_gb {
            ui.add(egui::DragValue::new(g).range(1..=100000).suffix(" GB"));
        }
        ui.label("free on the target volume");
    });
}

pub fn advanced_window(ctx: &egui::Context, o: &mut AdvancedOptions, open: &mut bool, kind: JobKind) {
    egui::Window::new("Advanced Options").open(open).collapsible(false).resizable(false).show(ctx, |ui| {
        egui::Grid::new("adv").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            if kind != JobKind::Clone {
                ui.label("Compression level");
                egui::ComboBox::from_id_salt("comp").selected_text(o.compression.label()).show_ui(ui, |ui| {
                    for c in [Compression::None, Compression::Medium, Compression::High] {
                        ui.selectable_value(&mut o.compression, c, c.label());
                    }
                });
                ui.end_row();
                ui.label("Verification");
                ui.checkbox(&mut o.verify_after, "Verify the backup file after it has been created");
                ui.end_row();
            }
            if kind != JobKind::FileBackup {
                ui.label("Volume Shadow Copy");
                ui.checkbox(&mut o.use_vss, "Use VSS to back up open files consistently");
                ui.end_row();
            }
            if kind != JobKind::Clone {
                ui.label("Comment");
                ui.add(egui::TextEdit::singleline(&mut o.comment).desired_width(320.0));
                ui.end_row();
            }
            ui.label("Run before");
            ui.add(egui::TextEdit::singleline(&mut o.run_before).hint_text("Command to run before the backup").desired_width(320.0));
            ui.end_row();
            ui.label("Run after");
            ui.add(egui::TextEdit::singleline(&mut o.run_after).hint_text("Command to run after the backup").desired_width(320.0));
            ui.end_row();
        });
    });
}

fn alt_window(ctx: &egui::Context, d: &mut AltDlg) -> Option<bool> {
    let mut done = None;
    egui::Window::new("Alternative Locations").collapsible(false).resizable(false).show(ctx, |ui| {
        ui.label("If the primary destination is unavailable, these locations are tried in order:");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut d.input).desired_width(300.0).hint_text("E:\\Backups"));
            if ui.button("...").clicked() {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    d.input = p.to_string_lossy().to_string();
                }
            }
            if ui.button("Add to list").clicked() && !d.input.trim().is_empty() {
                d.list.push(d.input.trim().to_string());
                d.input.clear();
            }
        });
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_size(egui::vec2(400.0, 110.0));
            for (i, l) in d.list.iter().enumerate() {
                if ui.selectable_label(d.sel == Some(i), l).clicked() {
                    d.sel = Some(i);
                }
            }
        });
        ui.horizontal(|ui| {
            let s = d.sel;
            if ui.add_enabled(s.map(|i| i > 0).unwrap_or(false), egui::Button::new("Up")).clicked() {
                let i = s.unwrap();
                d.list.swap(i, i - 1);
                d.sel = Some(i - 1);
            }
            if ui.add_enabled(s.map(|i| i + 1 < d.list.len()).unwrap_or(false), egui::Button::new("Down")).clicked() {
                let i = s.unwrap();
                d.list.swap(i, i + 1);
                d.sel = Some(i + 1);
            }
            if ui.add_enabled(s.is_some(), egui::Button::new("Remove")).clicked() {
                d.list.remove(s.unwrap());
                d.sel = None;
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("OK").clicked() {
                done = Some(true);
            }
            if ui.button("Cancel").clicked() {
                done = Some(false);
            }
        });
    });
    done
}
