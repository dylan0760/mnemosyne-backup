//! Secondary windows: backup monitor, confirmations, settings, rescue media, file restore.

use super::{diskmap, Action, App};
use crate::filebackup::{self, Overwrite};
use crate::model::{Compression, FileBackupMeta};
use crate::rescue::{self, RescueTarget};
use crate::settings::{Settings, Theme};
use crate::util::{self, fmt_time, human_duration, human_size};
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;

#[derive(Default)]
pub struct Dialogs {
    pub messages: Vec<(String, String)>,
    pub confirm: Option<super::Confirm>,
    pub locations: Option<LocationsDlg>,
    pub rescue: Option<RescueDlg>,
    pub settings: Option<Settings>,
    pub file_restore: Option<FileRestoreDlg>,
    pub about: bool,
    pub update: Option<UpdateDlg>,
    /// A downloaded, verified installer waiting for the user to start it.
    pub install_ready: Option<PathBuf>,
}

pub enum UpdateDlg {
    Checking,
    Found(crate::update::Release),
    Failed(String),
}

fn update_windows(app: &mut App, ctx: &egui::Context) {
    let mut close = false;
    if let Some(d) = &app.dlg.update {
        egui::Window::new("Check for Updates").collapsible(false).resizable(false).default_width(520.0).show(ctx, |ui| {
            ui.set_width(520.0);
            match d {
                UpdateDlg::Checking => {
                    ui.label("Checking GitHub for a newer version...");
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                }
                UpdateDlg::Failed(e) => {
                    ui.label(RichText::new("Could not check for updates").strong());
                    ui.label(e);
                    ui.add_space(4.0);
                    ui.hyperlink_to("Open the releases page", crate::update::releases_page());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Try again").clicked() {
                            app.actions.push(Action::CheckUpdates { manual: true });
                        }
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                }
                UpdateDlg::Found(rel) if !rel.is_newer_than_current() => {
                    ui.label(RichText::new("✔ You're up to date").strong().color(Color32::from_rgb(40, 150, 60)));
                    ui.label(format!("Mnemosyne Backup {} is the latest version.", util::APP_VERSION));
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                }
                UpdateDlg::Found(rel) => {
                    ui.label(RichText::new(format!("Mnemosyne Backup {} is available", rel.version)).size(16.0).strong());
                    ui.label(RichText::new(format!(
                        "You have {}.{}",
                        util::APP_VERSION,
                        rel.published.get(..10).map(|d| format!(" Released {}.", d)).unwrap_or_default()
                    )).weak());
                    ui.add_space(4.0);
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                            let notes = if rel.notes.trim().is_empty() { "No release notes." } else { rel.notes.as_str() };
                            for line in notes.lines() {
                                let t = line.trim_end();
                                if let Some(h) = t.strip_prefix("## ").or_else(|| t.strip_prefix("# ")) {
                                    ui.label(RichText::new(h).strong());
                                } else {
                                    ui.label(t.replace("**", ""));
                                }
                            }
                        });
                    });
                    match &rel.msi {
                        Some(m) => {
                            ui.label(RichText::new(format!(
                                "{} ({}). The download is checked against its published SHA-256 checksum before it is installed.",
                                m.name,
                                human_size(m.size)
                            )).weak());
                        }
                        None => {
                            ui.label(RichText::new("This release has no Windows installer attached. Download it from the releases page.").color(Color32::from_rgb(214, 132, 32)));
                        }
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(rel.msi.is_some(), egui::Button::new(RichText::new("Download and Install").strong())).clicked() {
                            app.actions.push(Action::InstallUpdate(rel.clone()));
                            close = true;
                        }
                        if ui.button("View on GitHub").clicked() {
                            let url = if rel.page_url.starts_with("https://github.com/") { rel.page_url.clone() } else { crate::update::releases_page() };
                            let _ = std::process::Command::new("explorer").arg(url).spawn();
                        }
                        if ui.button("Skip this version").clicked() {
                            app.actions.push(Action::SkipUpdate(rel.tag.clone()));
                            close = true;
                        }
                        if ui.button("Later").clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
    }
    if close {
        app.dlg.update = None;
    }

    if let Some(path) = app.dlg.install_ready.clone() {
        let mut done = None;
        let busy = app.running_jobs() > 0;
        egui::Modal::new(egui::Id::unique("install_ready")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Update ready to install").size(16.0).strong());
            ui.separator();
            ui.label("The update has been downloaded and its checksum verified.");
            ui.label("Mnemosyne Backup will close and Windows Installer will start. Scheduled backups are kept.");
            if busy {
                ui.label(RichText::new("Wait for the running operation to finish first.").color(Color32::from_rgb(214, 132, 32)));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new(RichText::new("Install now").strong())).clicked() {
                    done = Some(true);
                }
                if ui.button("Later").clicked() {
                    done = Some(false);
                }
            });
        });
        match done {
            Some(true) => {
                app.dlg.install_ready = None;
                match crate::update::launch_installer(&path) {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => app.actions.push(Action::Message("Could not start the installer".into(), format!("{:#}", e))),
                }
            }
            Some(false) => {
                app.dlg.install_ready = None;
                app.actions.push(Action::Message(
                    "Update saved".into(),
                    format!("The verified installer is saved at:\n{}\n\nRun it whenever you are ready.", path.display()),
                ));
            }
            None => {}
        }
    }
}

pub struct LocationsDlg {
    list: Vec<String>,
    sel: Option<usize>,
}

impl LocationsDlg {
    pub fn new(l: &[String]) -> Self {
        LocationsDlg { list: l.to_vec(), sel: None }
    }
}

pub struct RescueDlg {
    iso: bool,
    iso_path: String,
    usb: Option<String>,
    drives: Vec<(String, String, bool)>,
    adk: bool,
    winpe: bool,
}

impl RescueDlg {
    pub fn new() -> Self {
        let desktop = std::env::var("USERPROFILE").map(|p| format!("{}\\Desktop\\MnemosyneRescue.iso", p)).unwrap_or_default();
        RescueDlg {
            iso: true,
            iso_path: desktop,
            usb: None,
            drives: crate::disk::drive_letters().into_iter().filter(|d| d.2).collect(),
            adk: rescue::adk_root().is_some(),
            winpe: rescue::winpe_addon_installed(),
        }
    }
}

pub struct FileRestoreDlg {
    path: PathBuf,
    meta: FileBackupMeta,
    checks: Vec<bool>,
    filter: String,
    filtered: Vec<usize>,
    last_filter: Option<String>,
    original: bool,
    dest: String,
    overwrite: Overwrite,
}

impl FileRestoreDlg {
    pub fn open(p: &std::path::Path) -> Result<Self, String> {
        filebackup::open_chain(p).map_err(|e| format!("{:#}", e))?;
        let meta = filebackup::read_meta(p).map_err(|e| format!("{:#}", e))?;
        let n = meta.entries.len();
        Ok(FileRestoreDlg {
            path: p.to_path_buf(),
            meta,
            checks: vec![true; n],
            filter: String::new(),
            filtered: vec![],
            last_filter: None,
            original: false,
            dest: String::new(),
            overwrite: Overwrite::IfNewer,
        })
    }
}

fn monitor(app: &mut App, ctx: &egui::Context) {
    if !app.show_monitor || app.jobs.is_empty() {
        return;
    }
    let mut open = true;
    let mut clear = false;
    egui::Window::new("Backup Monitor").open(&mut open).default_size([640.0, 420.0]).resizable(true).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} running, {} finished", app.running_jobs(), app.jobs.len() - app.running_jobs())).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Clear finished").clicked() {
                    clear = true;
                }
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (k, j) in app.jobs.iter().enumerate().rev() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let p = &j.progress;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&j.title).strong());
                        ui.label(RichText::new(&j.kind).weak());
                    });
                    if !j.is_finished() {
                        ui.label(p.phase());
                        // The job poll already refreshes progress. Animating here repaints the
                        // entire window at the display refresh rate for the duration of a backup.
                        ui.add(egui::ProgressBar::new(p.fraction()).show_percentage());
                        let el = p.started.elapsed().as_secs();
                        let speed = p.speed();
                        let eta = if speed > 0.0 && p.total() > p.done() { Some(((p.total() - p.done()) as f64 / speed) as u64) } else { None };
                        ui.horizontal(|ui| {
                            ui.label(format!("{} of {}", human_size(p.done()), human_size(p.total())));
                            ui.separator();
                            ui.label(format!("{}/s", human_size(speed as u64)));
                            ui.separator();
                            ui.label(format!("Elapsed {}", human_duration(el)));
                            if let Some(e) = eta {
                                ui.separator();
                                ui.label(format!("Remaining {}", human_duration(e)));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if p.is_cancelled() {
                                    ui.label("Cancelling...");
                                } else if ui.button("Cancel").clicked() {
                                    p.cancel();
                                }
                            });
                        });
                    } else {
                        match j.outcome() {
                            Some(Ok(m)) => {
                                let warn = p.has_warnings();
                                ui.label(RichText::new(if warn { "✔ Completed with warnings" } else { "✔ Completed successfully" }).color(if warn { Color32::from_rgb(214, 132, 32) } else { Color32::from_rgb(40, 150, 60) }));
                                ui.label(m);
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(if p.is_cancelled() { "Cancelled" } else { "✖ Failed" }).color(Color32::from_rgb(200, 40, 40)));
                                ui.label(e);
                            }
                            None => {}
                        }
                    }
                    egui::CollapsingHeader::new("Log").id_salt(("joblog", k)).show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(160.0).id_salt(("joblog_s", k)).stick_to_bottom(true).show(ui, |ui| {
                            let lines = p.lines();
                            for l in lines.iter().rev().take(300).rev() {
                                ui.label(RichText::new(format!("{}  {}", fmt_time(l.time), l.text)).monospace().small());
                            }
                        });
                    });
                });
                ui.add_space(4.0);
            }
        });
    });
    if clear {
        app.jobs.retain(|j| !j.is_finished());
    }
    if !open {
        app.show_monitor = false;
    }
}

pub fn show_all(app: &mut App, ctx: &egui::Context) {
    monitor(app, ctx);
    update_windows(app, ctx);

    if let Some((t, m)) = app.dlg.messages.first().cloned() {
        let mut ok = false;
        egui::Modal::new(egui::Id::unique("message")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.label(RichText::new(t).size(16.0).strong());
            ui.separator();
            ui.label(m);
            ui.add_space(6.0);
            if ui.button("OK").clicked() {
                ok = true;
            }
        });
        if ok {
            app.dlg.messages.remove(0);
        }
    }

    if let Some(c) = &mut app.dlg.confirm {
        let mut done = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(500.0);
            ui.label(RichText::new(&c.title).size(16.0).strong());
            ui.separator();
            ui.label(&c.text);
            if let Some(t) = &c.require_check {
                ui.checkbox(&mut c.checked, t.as_str());
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ok = c.require_check.is_none() || c.checked;
                if ui.add_enabled(ok, egui::Button::new(RichText::new(&c.yes_label).strong())).clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
        });
        match done {
            Some(true) => {
                if let Some(a) = app.dlg.confirm.take().and_then(|c| c.on_yes) {
                    app.actions.push(*a);
                }
            }
            Some(false) => app.dlg.confirm = None,
            None => {}
        }
    }

    if let Some(d) = &mut app.dlg.locations {
        let mut done = None;
        egui::Window::new("Backup Locations").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label("Folders searched for backups on the Existing Backups tab:");
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_min_size(egui::vec2(420.0, 140.0));
                for (i, l) in d.list.iter().enumerate() {
                    if ui.selectable_label(d.sel == Some(i), l).clicked() {
                        d.sel = Some(i);
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Add Folder...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        let s = p.to_string_lossy().to_string();
                        if !d.list.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                            d.list.push(s);
                        }
                    }
                }
                if ui.add_enabled(d.sel.is_some(), egui::Button::new("Remove")).clicked() {
                    d.list.remove(d.sel.take().unwrap());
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
        match done {
            Some(true) => {
                app.settings.locations = d.list.clone();
                app.settings.save();
                app.dlg.locations = None;
                app.actions.push(Action::RefreshBackups);
            }
            Some(false) => app.dlg.locations = None,
            None => {}
        }
    }

    if let Some(d) = &mut app.dlg.rescue {
        let mut done = None;
        egui::Window::new("Create Rescue Media").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label("Rescue media boots a minimal Windows (Windows PE) with Mnemosyne, so you can restore a disk image when Windows does not start.");
            ui.add_space(4.0);
            let ok = |b: bool| if b { RichText::new("✔ installed").color(Color32::from_rgb(40, 150, 60)) } else { RichText::new("✖ not installed").color(Color32::from_rgb(200, 40, 40)) };
            ui.horizontal(|ui| {
                ui.label("Windows ADK:");
                ui.label(ok(d.adk));
            });
            ui.horizontal(|ui| {
                ui.label("Windows PE add-on:");
                ui.label(ok(d.winpe));
            });
            if !(d.adk && d.winpe) {
                ui.label("Both are free downloads from Microsoft:");
                ui.hyperlink_to("Download the Windows ADK and Windows PE add-on", "https://learn.microsoft.com/windows-hardware/get-started/adk-install");
            }
            ui.separator();
            ui.radio_value(&mut d.iso, true, "ISO image file (burn to DVD or use with Rufus / a virtual machine)");
            ui.add_enabled_ui(d.iso, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.iso_path).desired_width(400.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("ISO image", &["iso"]).set_file_name("MnemosyneRescue.iso").save_file() {
                            d.iso_path = p.to_string_lossy().to_string();
                        }
                    }
                });
            });
            ui.radio_value(&mut d.iso, false, "USB flash drive (the drive will be formatted)");
            ui.add_enabled_ui(!d.iso, |ui| {
                if d.drives.is_empty() {
                    ui.label(RichText::new("No removable drives found. Insert a USB drive and reopen this window.").weak());
                }
                for (l, label, _) in &d.drives {
                    ui.radio_value(&mut d.usb, Some(l.clone()), format!("{} {}", l, label));
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                let can = d.adk && d.winpe && (if d.iso { !d.iso_path.trim().is_empty() } else { d.usb.is_some() });
                if ui.add_enabled(can, egui::Button::new(RichText::new("Build").strong())).clicked() {
                    done = Some(true);
                }
                if ui.button("Close").clicked() {
                    done = Some(false);
                }
            });
            ui.label(RichText::new("When booted from the rescue media, Mnemosyne starts in text mode and guides you through restoring an image.").weak());
        });
        match done {
            Some(true) => {
                let target = if d.iso { RescueTarget::Iso(PathBuf::from(d.iso_path.trim())) } else { RescueTarget::Usb(d.usb.clone().unwrap()) };
                app.dlg.rescue = None;
                if let RescueTarget::Usb(l) = &target {
                    app.actions.push(Action::Confirm(super::Confirm {
                        title: "Format USB drive?".into(),
                        text: format!("All files on {} will be erased.", l),
                        require_check: None,
                        checked: false,
                        yes_label: "Format and build".into(),
                        on_yes: Some(Box::new(Action::StartJob(crate::jobs::spawn("Create Rescue Media", "Rescue Media", false, move |p| rescue::build(&target, &p))))),
                    }));
                } else {
                    app.job("Create Rescue Media", "Rescue Media", move |p| rescue::build(&target, &p));
                }
            }
            Some(false) => app.dlg.rescue = None,
            None => {}
        }
    }

    if let Some(s) = &mut app.dlg.settings {
        let mut done = None;
        egui::Window::new("Defaults and Settings").collapsible(false).resizable(false).show(ctx, |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Default backup folder");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.default_destination).desired_width(300.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            s.default_destination = p.to_string_lossy().to_string();
                        }
                    }
                });
                ui.end_row();
                ui.label("Compression");
                egui::ComboBox::from_id_salt("set_comp").selected_text(s.compression.label()).show_ui(ui, |ui| {
                    for c in [Compression::None, Compression::Medium, Compression::High] {
                        ui.selectable_value(&mut s.compression, c, c.label());
                    }
                });
                ui.end_row();
                ui.label("Verification");
                ui.checkbox(&mut s.verify_after, "Verify new backups after they are created");
                ui.end_row();
                ui.label("Volume Shadow Copy");
                ui.checkbox(&mut s.use_vss, "Use VSS when imaging disks");
                ui.end_row();
                ui.label("Theme");
                let mut t = s.theme();
                egui::ComboBox::from_id_salt("set_theme").selected_text(t.label()).show_ui(ui, |ui| {
                    for o in Theme::ALL {
                        ui.selectable_value(&mut t, o, o.label());
                    }
                });
                if t != s.theme() {
                    s.set_theme(t);
                }
                ui.end_row();
                ui.label("Updates");
                ui.checkbox(&mut s.check_updates, "Check GitHub for new versions once a day")
                    .on_hover_text("Only asks GitHub for the latest release number. No information about you or your backups is sent.");
                ui.end_row();
                ui.label("Data folder");
                ui.label(RichText::new(util::app_data_dir().display().to_string()).weak());
                ui.end_row();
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
        match done {
            Some(true) => {
                let s = app.dlg.settings.take().unwrap();
                super::apply_theme(ctx, s.theme());
                s.save();
                app.settings = s;
            }
            Some(false) => app.dlg.settings = None,
            None => {}
        }
    }

    if let Some(d) = &mut app.dlg.file_restore {
        let mut done = None;
        egui::Window::new(format!("Restore Files - {}", d.path.file_name().unwrap_or_default().to_string_lossy()))
            .collapsible(false)
            .resizable(true)
            .default_size([760.0, 560.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("{} backup from {}", d.meta.kind.label(), fmt_time(d.meta.created))).weak());
                ui.horizontal(|ui| {
                    ui.label("Filter:");
                    ui.add(egui::TextEdit::singleline(&mut d.filter).hint_text("part of a path, e.g. Documents").desired_width(260.0));
                    if ui.button("Select all").clicked() {
                        d.filtered.iter().for_each(|&i| d.checks[i] = true);
                    }
                    if ui.button("Select none").clicked() {
                        d.filtered.iter().for_each(|&i| d.checks[i] = false);
                    }
                });
                if d.last_filter.as_deref() != Some(d.filter.as_str()) {
                    let f = d.filter.to_lowercase();
                    d.filtered = d.meta.entries.iter().enumerate().filter(|(_, e)| !e.is_dir && (f.is_empty() || e.path.to_lowercase().contains(&f))).map(|(i, _)| i).collect();
                    d.last_filter = Some(d.filter.clone());
                }
                let n_sel = d.meta.entries.iter().enumerate().filter(|(i, e)| !e.is_dir && d.checks[*i]).count();
                let bytes: u64 = d.meta.entries.iter().enumerate().filter(|(i, e)| !e.is_dir && d.checks[*i]).map(|(_, e)| e.size).sum();
                ui.label(format!("{} file(s) selected, {}", n_sel, human_size(bytes)));
                let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, false]).show_rows(ui, row_h, d.filtered.len(), |ui, range| {
                        for k in range {
                            let i = d.filtered[k];
                            let e = &d.meta.entries[i];
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut d.checks[i], "");
                                ui.label(&e.path);
                                ui.label(RichText::new(format!("{}  {}", human_size(e.size), fmt_time(e.mtime))).weak());
                            });
                        }
                    });
                });
                ui.add_space(4.0);
                ui.radio_value(&mut d.original, true, "Restore to the original location");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut d.original, false, "Restore to:");
                    ui.add_enabled(!d.original, egui::TextEdit::singleline(&mut d.dest).desired_width(320.0));
                    if ui.add_enabled(!d.original, egui::Button::new("...")).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            d.dest = p.to_string_lossy().to_string();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("If a file already exists:");
                    ui.radio_value(&mut d.overwrite, Overwrite::IfNewer, "Overwrite if the backup is newer");
                    ui.radio_value(&mut d.overwrite, Overwrite::Always, "Always overwrite");
                    ui.radio_value(&mut d.overwrite, Overwrite::Never, "Never overwrite");
                });
                ui.separator();
                ui.horizontal(|ui| {
                    let ok = n_sel > 0 && (d.original || !d.dest.trim().is_empty());
                    if ui.add_enabled(ok, egui::Button::new(RichText::new("Restore").strong())).clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
        match done {
            Some(true) => {
                let d = app.dlg.file_restore.take().unwrap();
                let all = d.meta.entries.iter().enumerate().all(|(i, e)| e.is_dir || d.checks[i]);
                let sel: Option<Vec<String>> = (!all).then(|| d.meta.entries.iter().enumerate().filter(|(i, e)| !e.is_dir && d.checks[*i]).map(|(_, e)| e.path.clone()).collect());
                let dest = (!d.original).then(|| PathBuf::from(d.dest.trim()));
                let (path, ow) = (d.path.clone(), d.overwrite);
                app.job("Restore files", "File Restore", move |p| filebackup::restore_files(&path, sel.as_deref(), dest.as_deref(), ow, &p));
            }
            Some(false) => app.dlg.file_restore = None,
            None => {}
        }
    }

    if app.dlg.about {
        egui::Window::new("About").collapsible(false).resizable(false).open(&mut app.dlg.about).show(ctx, |ui| {
            ui.label(RichText::new(util::APP_NAME).size(20.0).strong().color(diskmap::accent()));
            ui.label(format!("Version {}", util::APP_VERSION));
            ui.add_space(6.0);
            ui.label("Disk imaging, cloning and file backup for Windows.");
            ui.label("Free and open source under the MIT or Apache-2.0 license.");
            ui.label("No license keys, no registration and no activation.");
            ui.add_space(6.0);
            if ui.button("Check for Updates...").clicked() {
                app.actions.push(Action::CheckUpdates { manual: true });
            }
        });
    }
}
