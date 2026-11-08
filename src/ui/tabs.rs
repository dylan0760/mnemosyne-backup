//! The main tabs: Create Backups, Existing Backups, Scheduled Backups, Definition Files, Logs.

use super::diskmap;
use super::{Action, App, Confirm};
use crate::catalog::{group_sets, BackupFile};
use crate::definition::{local_now, BackupDefinition};
use crate::jobs::{Level, Status};
use crate::model::{BackupKind, JobKind};
use crate::util::{fmt_time, human_duration, human_size};
use eframe::egui::{self, Color32, RichText, Ui};

fn section_title(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).size(18.0).strong());
    ui.add_space(2.0);
}

fn task_link(ui: &mut Ui, text: &str) -> bool {
    ui.add(egui::Button::new(RichText::new(text).color(diskmap::accent())).frame(false).wrap()).clicked()
}

fn kind_color(k: BackupKind) -> Color32 {
    match k {
        BackupKind::Full => Color32::from_rgb(30, 115, 200),
        BackupKind::Differential => Color32::from_rgb(214, 132, 32),
        BackupKind::Incremental => Color32::from_rgb(76, 160, 70),
    }
}

// ------------------------------------------------------------------ Create Backups

pub fn create_tab(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        let _ = ui.selectable_label(true, RichText::new("Local Disks").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("⟳ Refresh").clicked() {
                app.actions.push(Action::RefreshDisks);
            }
        });
    });
    ui.separator();

    egui::Panel::left("create_tasks").resizable(false).exact_size(250.0).show(ui, |ui| {
        ui.add_space(4.0);
        ui.label(RichText::new("Create Backup Tasks").strong().size(15.0));
        ui.add_space(6.0);
        if task_link(ui, "💾  Image selected disks on this computer") {
            app.actions.push(Action::NewImageWizard { only_disk: None, windows_only: false });
        }
        ui.add_space(4.0);
        if task_link(ui, "🖥  Create an image of the partition(s) required to backup and restore Windows") {
            app.actions.push(Action::NewImageWizard { only_disk: None, windows_only: true });
        }
        ui.add_space(4.0);
        if task_link(ui, "📁  Create a File and Folder backup") {
            app.actions.push(Action::NewFileWizard);
        }
        ui.add_space(16.0);
        ui.label(RichText::new("Other Tasks").strong().size(15.0));
        ui.add_space(6.0);
        if task_link(ui, "⛑  Create Rescue Media...") {
            app.actions.push(Action::Rescue);
        }
        ui.add_space(4.0);
        if task_link(ui, "🔍  Browse for an image file...") {
            app.actions.push(Action::BrowseForBackupFile);
        }
        ui.add_space(4.0);
        if task_link(ui, "✔  Verify Image...") {
            app.actions.push(Action::VerifyPick);
        }
    });

    egui::CentralPanel::default_margins().show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if app.disks.is_empty() {
                ui.add_space(20.0);
                ui.label("No disks were found. Mnemosyne needs administrator rights to read disk information.");
                return;
            }
            let disks = app.disks.clone();
            for d in &disks {
                egui::Frame::group(ui.style()).inner_margin(10.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let n = d.info.number;
                    let mut checks: Vec<bool> = d.partitions.iter().map(|p| *app.checks.get(&(n, p.offset)).unwrap_or(&true)).collect();
                    ui.horizontal(|ui| {
                        let mut all = checks.iter().all(|&c| c) && !checks.is_empty();
                        if ui.checkbox(&mut all, "").changed() {
                            checks.iter_mut().for_each(|c| *c = all);
                        }
                        let mut sub = format!("{} {}", d.bus, if d.removable { "removable" } else { "" }).trim().to_string();
                        if d.is_system_disk {
                            sub.push_str("  • Windows disk");
                        }
                        diskmap::disk_header(ui, &d.title(), &sub);
                    });
                    diskmap::disk_row(ui, ("disk", n), &d.partitions, d.usable.0, d.usable.1, Some(&mut checks), None);
                    for (i, p) in d.partitions.iter().enumerate() {
                        app.checks.insert((n, p.offset), checks[i]);
                    }
                    ui.horizontal(|ui| {
                        if ui.link("Image this disk...").clicked() {
                            app.actions.push(Action::NewImageWizard { only_disk: Some(n), windows_only: false });
                        }
                        ui.label("  ");
                        if ui.link("Clone this disk...").clicked() {
                            app.actions.push(Action::CloneDisk(n));
                        }
                    });
                });
                ui.add_space(8.0);
            }
        });
    });
}

// ------------------------------------------------------------------ Existing Backups

fn dependents(all: &[BackupFile], root: &BackupFile) -> Vec<BackupFile> {
    let mut out = vec![root.clone()];
    loop {
        let before = out.len();
        for f in all {
            if let Some(p) = &f.parent_id {
                if out.iter().any(|o| &o.image_id == p) && !out.iter().any(|o| o.image_id == f.image_id) {
                    out.push(f.clone());
                }
            }
        }
        if out.len() == before {
            break;
        }
    }
    out
}

pub fn existing_tab(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        if ui.selectable_label(app.existing_images, RichText::new("Image").strong()).clicked() {
            app.existing_images = true;
        }
        if ui.selectable_label(!app.existing_images, RichText::new("File and Folder").strong()).clicked() {
            app.existing_images = false;
        }
        ui.separator();
        if ui.button("🔍 Browse for an image file...").clicked() {
            app.actions.push(Action::BrowseForBackupFile);
        }
        if ui.button("✏ Edit").on_hover_text("Edit the folders that are searched for backups").clicked() {
            app.actions.push(Action::EditLocations);
        }
        if ui.button("⟳ Refresh").clicked() {
            app.actions.push(Action::RefreshBackups);
        }
    });
    let mut locs = app.settings.locations.clone();
    for d in &app.defs {
        if !d.destination.is_empty() && !locs.iter().any(|l| l.eq_ignore_ascii_case(&d.destination)) {
            locs.push(d.destination.clone());
        }
    }
    ui.label(RichText::new(if locs.is_empty() { "No backup locations yet. Use 'Edit' or 'Browse for an image file...'.".to_string() } else { format!("Searching: {}", locs.join("; ")) }).weak());
    ui.separator();

    if !app.mounted.is_empty() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new("Attached images").strong());
            for m in app.mounted.clone() {
                ui.horizontal(|ui| {
                    ui.label(m.file_name().unwrap_or_default().to_string_lossy());
                    if ui.button("Detach").clicked() {
                        app.actions.push(Action::DetachImage(m.clone()));
                    }
                });
            }
        });
        ui.add_space(4.0);
    }

    let files: Vec<BackupFile> = app.backups.iter().filter(|b| b.is_image == app.existing_images).cloned().collect();
    let sets = group_sets(&files);
    let selected = app.selected_backup.clone();
    let sel_file = selected.as_ref().and_then(|s| files.iter().find(|f| &f.path == s)).cloned();

    egui::Panel::bottom("backup_details").resizable(true).default_size(250.0).min_size(150.0).show(ui, |ui| {
        ui.add_space(4.0);
        let Some(f) = &sel_file else {
            ui.label(RichText::new("Select a backup to see its details and restore options.").weak());
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(f.file_name()).strong().size(15.0));
            ui.label(RichText::new(f.kind.label()).color(kind_color(f.kind)));
        });
        ui.horizontal_wrapped(|ui| {
            if f.is_image {
                if ui.button("↺ Restore Image...").clicked() {
                    app.actions.push(Action::RestoreImage(f.path.clone()));
                }
                if ui.button("🔍 Browse Image...").on_hover_text("Attach the image as read-only drive letters in Explorer").clicked() {
                    app.actions.push(Action::BrowseImage(f.path.clone()));
                }
                if ui.button("💽 Export to VHD...").clicked() {
                    app.actions.push(Action::ExportVhd(f.path.clone()));
                }
            } else if ui.button("↺ Restore Files...").clicked() {
                app.actions.push(Action::RestoreFiles(f.path.clone()));
            }
            if ui.button("✔ Verify").clicked() {
                app.actions.push(Action::Verify(f.path.clone()));
            }
            if ui.button("📂 Open Folder").clicked() {
                let _ = std::process::Command::new("explorer").arg("/select,").arg(&f.path).spawn();
            }
            if ui.button("🗑 Delete...").clicked() {
                let deps = dependents(&files, f);
                let list: Vec<String> = deps.iter().map(|d| d.file_name()).collect();
                app.actions.push(Action::Confirm(Confirm {
                    title: "Delete backup".into(),
                    text: if deps.len() > 1 {
                        format!("The following {} files will be deleted, because the later backups depend on the selected one:\n\n{}", deps.len(), list.join("\n"))
                    } else {
                        format!("Delete {}?", list[0])
                    },
                    require_check: None,
                    checked: false,
                    yes_label: "Delete".into(),
                    on_yes: Some(Box::new(Action::DeleteBackups(deps.iter().map(|d| d.path.clone()).collect()))),
                }));
            }
        });
        egui::Grid::new("bk_details").num_columns(2).striped(true).show(ui, |ui| {
            ui.label("Created");
            ui.label(fmt_time(f.created));
            ui.end_row();
            ui.label("File");
            ui.label(f.path.display().to_string());
            ui.end_row();
            ui.label("Size");
            ui.label(human_size(f.size));
            ui.end_row();
            ui.label("Backup set");
            ui.label(&f.set_id);
            ui.end_row();
            ui.label("Contents");
            ui.label(&f.summary);
            ui.end_row();
            if let Some(n) = &f.definition_name {
                ui.label("Definition");
                ui.label(n);
                ui.end_row();
            }
            if !f.comment.is_empty() {
                ui.label("Comment");
                ui.label(&f.comment);
                ui.end_row();
            }
        });
        if f.is_image {
            if let Ok(meta) = crate::image::read_meta(&f.path) {
                let parts: Vec<_> = meta.partitions().filter_map(|s| s.part.clone()).collect();
                let end = meta.disk.size.max(parts.iter().map(|p| p.offset + p.length).max().unwrap_or(0));
                ui.add_space(4.0);
                diskmap::disk_header(ui, &format!("Disk {} [{}]", meta.disk.number, meta.disk.model), &human_size(meta.disk.size));
                diskmap::disk_row(ui, "img_detail", &parts, 0, end, None, None);
            }
        }
    });

    egui::CentralPanel::default_margins().show(ui, |ui| {
        if sets.is_empty() {
            ui.add_space(20.0);
            ui.label("No backups found in the backup locations.");
            return;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for s in &sets {
                let head = &s.files[0];
                let title = format!(
                    "{}   •   {} file(s)   •   {}   •   last {}",
                    head.definition_name.clone().unwrap_or_else(|| if head.is_image { "Disk image".into() } else { "File and folder backup".into() }),
                    s.files.len(),
                    human_size(s.total_size()),
                    fmt_time(s.newest())
                );
                egui::CollapsingHeader::new(RichText::new(title).strong())
                    .id_salt(("set", &s.set_id))
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new(&head.summary).weak());
                        egui::Grid::new(("set_grid", &s.set_id)).num_columns(5).striped(true).min_col_width(80.0).show(ui, |ui| {
                            ui.label(RichText::new("Type").strong());
                            ui.label(RichText::new("Created").strong());
                            ui.label(RichText::new("File").strong());
                            ui.label(RichText::new("Size").strong());
                            ui.label(RichText::new("Comment").strong());
                            ui.end_row();
                            for f in s.files.iter().rev() {
                                let is_sel = selected.as_ref() == Some(&f.path);
                                ui.label(RichText::new(f.kind.label()).color(kind_color(f.kind)));
                                ui.label(fmt_time(f.created));
                                let r = ui.selectable_label(is_sel, f.file_name());
                                if r.clicked() {
                                    app.selected_backup = Some(f.path.clone());
                                }
                                if r.double_clicked() {
                                    app.actions.push(if f.is_image { Action::RestoreImage(f.path.clone()) } else { Action::RestoreFiles(f.path.clone()) });
                                }
                                ui.label(human_size(f.size));
                                ui.label(&f.comment);
                                ui.end_row();
                            }
                        });
                    });
                ui.add_space(4.0);
            }
        });
    });
}

// ------------------------------------------------------------------ Scheduled Backups

pub fn scheduled_tab(app: &mut App, ui: &mut Ui) {
    section_title(ui, "Scheduled Backups");
    ui.horizontal(|ui| {
        let sel = app.selected_sched.clone();
        let def = sel.as_ref().and_then(|(d, _)| app.defs.iter().find(|x| &x.id == d)).cloned();
        let sched_kind = sel.as_ref().and_then(|(_, s)| def.as_ref().and_then(|d| d.schedules.iter().find(|x| &x.id == s)).map(|x| x.kind));
        ui.add_enabled_ui(def.is_some(), |ui| {
            if ui.button("▶ Run Now").clicked() {
                if let Some(d) = &def {
                    app.actions.push(Action::RunDefinition(d.clone(), sched_kind));
                }
            }
            if ui.button("✏ Edit Definition...").clicked() {
                if let Some(d) = &def {
                    app.actions.push(Action::EditDefinition(d.clone()));
                }
            }
            if ui.button("⏸ Enable / Disable").clicked() {
                if let (Some(mut d), Some((_, sid))) = (def.clone(), sel.clone()) {
                    if let Some(s) = d.schedules.iter_mut().find(|s| s.id == sid) {
                        s.enabled = !s.enabled;
                    }
                    app.actions.push(Action::SaveDefinition(d));
                }
            }
            if ui.button("🗑 Delete Schedule").clicked() {
                if let (Some(mut d), Some((_, sid))) = (def.clone(), sel.clone()) {
                    d.schedules.retain(|s| s.id != sid);
                    app.selected_sched = None;
                    app.actions.push(Action::SaveDefinition(d));
                }
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("⟳ Re-register all with Windows").on_hover_text("Recreate all tasks in Windows Task Scheduler").clicked() {
                for d in app.defs.clone() {
                    app.actions.push(Action::SaveDefinition(d));
                }
            }
            ui.label(RichText::new(format!("{} task(s) in Windows Task Scheduler", app.task_names.len())).weak());
        });
    });
    ui.separator();

    let now = local_now();
    let mut rows: Vec<(Option<chrono::NaiveDateTime>, BackupDefinition, crate::definition::Schedule)> = vec![];
    for d in &app.defs {
        for s in &d.schedules {
            rows.push((s.next_run(now), d.clone(), s.clone()));
        }
    }
    rows.sort_by_key(|r| (r.0.is_none(), r.0));
    if rows.is_empty() {
        ui.label("No scheduled backups. Add a schedule on the 'Plan' page of the backup wizard.");
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("sched_grid").num_columns(7).striped(true).min_col_width(70.0).show(ui, |ui| {
            for h in ["Next Run", "Definition", "Backup Type", "Schedule", "Enabled", "Last Run", "Last Result"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (next, d, s) in rows {
                let key = (d.id.clone(), s.id.clone());
                let sel = app.selected_sched.as_ref() == Some(&key);
                let r = ui.selectable_label(sel, next.map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "-".into()));
                if r.clicked() {
                    app.selected_sched = Some(key.clone());
                }
                ui.label(d.display_name());
                ui.label(RichText::new(s.kind.label()).color(kind_color(s.kind)));
                ui.label(s.describe());
                ui.label(if s.enabled { "Yes" } else { "No" });
                ui.label(d.last_run.map(fmt_time).unwrap_or_else(|| "Never".into()));
                ui.label(d.last_status.clone().unwrap_or_default());
                ui.end_row();
            }
        });
    });
}

// ------------------------------------------------------------------ Definition Files

pub fn definitions_tab(app: &mut App, ui: &mut Ui) {
    section_title(ui, "Backup Definition Files");
    let def = app.selected_def.as_ref().and_then(|id| app.defs.iter().find(|d| &d.id == id)).cloned();
    ui.horizontal(|ui| {
        ui.add_enabled_ui(def.is_some(), |ui| {
            let d = def.clone();
            if d.as_ref().map(|d| d.kind == JobKind::Clone).unwrap_or(false) {
                if ui.button("▶ Run Now").clicked() {
                    app.actions.push(Action::RunDefinition(d.clone().unwrap(), None));
                }
            } else {
                ui.menu_button("▶ Run Now ▾", |ui| {
                    for k in [BackupKind::Full, BackupKind::Differential, BackupKind::Incremental] {
                        if ui.button(k.label()).clicked() {
                            if let Some(d) = &d {
                                app.actions.push(Action::RunDefinition(d.clone(), Some(k)));
                            }
                        }
                    }
                });
            }
            if ui.button("✏ Edit...").clicked() {
                if let Some(d) = &d {
                    app.actions.push(Action::EditDefinition(d.clone()));
                }
            }
            if ui.button("⧉ Duplicate").clicked() {
                if let Some(d) = &d {
                    let mut n = d.clone();
                    n.id = crate::util::new_id();
                    n.name = format!("{} (copy)", d.display_name());
                    n.last_run = None;
                    n.last_status = None;
                    for s in &mut n.schedules {
                        s.id = crate::util::new_id()[..8].to_string();
                    }
                    app.actions.push(Action::SaveDefinition(n));
                }
            }
            if ui.button("🗑 Delete").clicked() {
                if let Some(d) = &d {
                    app.actions.push(Action::Confirm(Confirm {
                        title: "Delete definition".into(),
                        text: format!("Delete the backup definition '{}' and its schedules? Existing backup files are not deleted.", d.display_name()),
                        require_check: None,
                        checked: false,
                        yes_label: "Delete".into(),
                        on_yes: Some(Box::new(Action::DeleteDefinition(d.id.clone()))),
                    }));
                }
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("📂 Open Folder").clicked() {
                let _ = std::process::Command::new("explorer").arg(crate::definition::definitions_dir()).spawn();
            }
        });
    });
    ui.separator();
    if app.defs.is_empty() {
        ui.label("No backup definitions. Choose 'Save as a Backup Definition File' when you finish a backup wizard.");
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("defs_grid").num_columns(7).striped(true).min_col_width(70.0).show(ui, |ui| {
            for h in ["Name", "Type", "Source", "Destination", "Next Run", "Last Run", "Last Result"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for d in app.defs.clone() {
                let sel = app.selected_def.as_deref() == Some(d.id.as_str());
                let r = ui.selectable_label(sel, d.display_name());
                if r.clicked() {
                    app.selected_def = Some(d.id.clone());
                }
                if r.double_clicked() {
                    app.actions.push(Action::EditDefinition(d.clone()));
                }
                ui.label(d.kind.label());
                let src = match d.kind {
                    JobKind::FileBackup => d.sources.join("; "),
                    _ => d.disks.iter().map(|s| format!("Disk {} ({} partitions)", s.disk_number, s.partitions.len())).collect::<Vec<_>>().join(", "),
                };
                ui.label(src);
                ui.label(match &d.clone {
                    Some(c) => format!("Disk {} [{}]", c.target_disk_number, c.target_model),
                    None => d.destination.clone(),
                });
                ui.label(d.next_run().map(|(t, k)| format!("{} ({})", t.format("%Y-%m-%d %H:%M"), k.short())).unwrap_or_else(|| "-".into()));
                ui.label(d.last_run.map(fmt_time).unwrap_or_else(|| "Never".into()));
                ui.label(d.last_status.clone().unwrap_or_default());
                ui.end_row();
            }
        });
    });
}

// ------------------------------------------------------------------ Logs

fn status_color(s: Status) -> Color32 {
    match s {
        Status::Success => Color32::from_rgb(40, 150, 60),
        Status::Warning => Color32::from_rgb(214, 132, 32),
        Status::Failed => Color32::from_rgb(200, 40, 40),
        Status::Cancelled => Color32::GRAY,
    }
}

pub fn logs_tab(app: &mut App, ui: &mut Ui) {
    section_title(ui, "Logs");
    ui.horizontal(|ui| {
        ui.label("Show:");
        egui::ComboBox::from_id_salt("log_filter")
            .selected_text(app.log_filter.map(|s| s.label()).unwrap_or("All"))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut app.log_filter, None, "All");
                for s in [Status::Success, Status::Warning, Status::Failed, Status::Cancelled] {
                    ui.selectable_value(&mut app.log_filter, Some(s), s.label());
                }
            });
        if ui.button("⟳ Refresh").clicked() {
            app.refresh_logs();
        }
        let sel = app.selected_log.and_then(|i| app.logs.get(i)).cloned();
        ui.add_enabled_ui(sel.is_some(), |ui| {
            if ui.button("📋 Copy").clicked() {
                if let Some(r) = &sel {
                    let text: String = r.lines.iter().map(|l| format!("{} [{:?}] {}\n", fmt_time(l.time), l.level, l.text)).collect();
                    ui.ctx().copy_text(text);
                }
            }
            if ui.button("🗑 Delete").clicked() {
                if let Some(r) = &sel {
                    crate::jobs::delete_log(r);
                    app.selected_log = None;
                    app.refresh_logs();
                }
            }
        });
    });
    ui.separator();

    egui::Panel::bottom("log_lines").resizable(true).default_size(260.0).min_size(120.0).show(ui, |ui| {
        let Some(r) = app.selected_log.and_then(|i| app.logs.get(i)) else {
            ui.label(RichText::new("Select a log entry to see its details.").weak());
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(&r.title).strong());
            ui.label(RichText::new(r.status.label()).color(status_color(r.status)));
            ui.label(RichText::new(&r.summary).weak());
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            for l in &r.lines {
                let c = match l.level {
                    Level::Info => ui.visuals().text_color(),
                    Level::Warn => Color32::from_rgb(214, 132, 32),
                    Level::Error => Color32::from_rgb(200, 40, 40),
                };
                ui.label(RichText::new(format!("{}  {}", fmt_time(l.time), l.text)).monospace().color(c));
            }
        });
    });

    egui::CentralPanel::default_margins().show(ui, |ui| {
        let rows: Vec<usize> = (0..app.logs.len()).filter(|&i| app.log_filter.map(|f| app.logs[i].status == f).unwrap_or(true)).collect();
        if rows.is_empty() {
            ui.label("No log entries.");
            return;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("logs_grid").num_columns(6).striped(true).min_col_width(70.0).show(ui, |ui| {
                for h in ["Date", "Operation", "Type", "Result", "Duration", "Summary"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for i in rows {
                    let r = &app.logs[i];
                    if ui.selectable_label(app.selected_log == Some(i), fmt_time(r.started)).clicked() {
                        app.selected_log = Some(i);
                    }
                    ui.label(&r.title);
                    ui.label(&r.kind);
                    ui.label(RichText::new(r.status.label()).color(status_color(r.status)));
                    ui.label(human_duration((r.ended - r.started).max(0) as u64));
                    let s: String = r.summary.chars().take(90).collect();
                    ui.label(s);
                    ui.end_row();
                }
            });
        });
    });
}
