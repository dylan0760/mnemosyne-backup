//! Restore and Clone wizards with the destination layout editor.

use super::diskmap::{self, Segment};
use super::wizard::{advanced_window, schedule_editor, schedules_ui, SaveOptions, ScheduleState};
use super::{Action, Confirm};
use crate::definition::*;
use crate::disk::Disk;
use crate::imaging::{self, DiskPlan};
use crate::model::{ImageMeta, JobKind, PartInfo, StreamRole};
use crate::util::human_size;
use eframe::egui::{self, Color32, RichText, Sense, Ui};
use std::path::PathBuf;

const MIB: u64 = 1 << 20;

fn align_up(x: u64) -> u64 {
    (x + MIB - 1) / MIB * MIB
}
fn align_down(x: u64) -> u64 {
    x / MIB * MIB
}

#[derive(Clone, Debug)]
struct Slot {
    /// Index into `src_parts`, or `None` for an existing partition kept on the target.
    src: Option<usize>,
    part: PartInfo,
}

enum Mode {
    Restore { image: PathBuf, meta: ImageMeta, verify_first: bool },
    Clone { def: BackupDefinition },
}

pub struct DiskWizard {
    mode: Mode,
    page: usize,
    disks: Vec<Disk>,
    src_title: String,
    src_parts: Vec<PartInfo>,
    src_streams: Vec<usize>,
    src_size: u64,
    src_disk: Option<u32>,
    src_checks: Vec<bool>,
    target: Option<u32>,
    layout: Vec<Slot>,
    undo: Vec<Vec<Slot>>,
    sel: Option<usize>,
    extend_fs: bool,
    sched: ScheduleState,
    show_advanced: bool,
    props: Option<(usize, u64, u64)>,
    confirm: Option<bool>,
    save_opts: Option<SaveOptions>,
    error: Option<String>,
}

fn extendable(p: &PartInfo) -> bool {
    let fs = p.fs.to_uppercase();
    (fs == "NTFS" || fs == "REFS") && !matches!(p.type_name.as_str(), "Recovery" | "EFI System" | "Microsoft Reserved")
}

impl DiskWizard {
    fn blank(mode: Mode, disks: &[Disk]) -> Self {
        DiskWizard {
            mode,
            page: 0,
            disks: disks.to_vec(),
            src_title: String::new(),
            src_parts: vec![],
            src_streams: vec![],
            src_size: 0,
            src_disk: None,
            src_checks: vec![],
            target: None,
            layout: vec![],
            undo: vec![],
            sel: None,
            extend_fs: false,
            sched: ScheduleState::default(),
            show_advanced: false,
            props: None,
            confirm: None,
            save_opts: None,
            error: None,
        }
    }

    pub fn new_restore(image: &std::path::Path, disks: &[Disk]) -> Result<Self, String> {
        let chain = imaging::open_chain(image).map_err(|e| format!("{:#}", e))?;
        let meta = chain.meta().clone();
        drop(chain);
        let mut w = Self::blank(Mode::Restore { image: image.to_path_buf(), meta: meta.clone(), verify_first: false }, disks);
        for (i, s) in meta.streams.iter().enumerate() {
            if s.role == StreamRole::Partition {
                let mut p = s.part.clone().unwrap_or_default();
                p.offset = s.offset;
                p.length = s.length;
                w.src_parts.push(p);
                w.src_streams.push(i);
            }
        }
        w.src_checks = vec![true; w.src_parts.len()];
        w.src_size = meta.disk.size.max(w.src_parts.iter().map(|p| p.offset + p.length).max().unwrap_or(0));
        w.src_title = format!(
            "Image: {}  -  Disk {} [{}]  {}",
            image.file_name().unwrap_or_default().to_string_lossy(),
            meta.disk.number,
            meta.disk.model,
            human_size(meta.disk.size)
        );
        Ok(w)
    }

    pub fn new_clone(n: u32, disks: &[Disk], checks: &std::collections::HashMap<(u32, u64), bool>, def: BackupDefinition) -> Self {
        let mut w = Self::blank(Mode::Clone { def }, disks);
        w.set_source_disk(n);
        if let Some(d) = disks.iter().find(|d| d.info.number == n) {
            w.src_checks = d.partitions.iter().map(|p| *checks.get(&(n, p.offset)).unwrap_or(&true)).collect();
        }
        w
    }

    pub fn edit_clone(def: BackupDefinition, disks: &[Disk]) -> Result<Self, String> {
        let sel = def.disks.first().cloned().ok_or("The clone has no source disk")?;
        let plan = def.clone.clone().ok_or("The clone has no target")?;
        let src = crate::runner::find_disk(disks, &sel).ok_or("The source disk of this clone was not found")?.clone();
        let mut w = Self::blank(Mode::Clone { def: def.clone() }, disks);
        w.set_source_disk(src.info.number);
        w.src_checks = src.partitions.iter().map(|p| plan.parts.iter().any(|c| c.src_offset == p.offset)).collect();
        if disks.iter().any(|d| d.info.number == plan.target_disk_number) {
            w.target = Some(plan.target_disk_number);
            for c in &plan.parts {
                if let Some(i) = w.src_parts.iter().position(|p| p.offset == c.src_offset && p.length == c.src_length) {
                    let mut p = w.src_parts[i].clone();
                    p.offset = c.dst_offset;
                    p.length = c.dst_length;
                    w.layout.push(Slot { src: Some(i), part: p });
                }
            }
            for k in &plan.keep {
                w.layout.push(Slot { src: None, part: k.clone() });
            }
        }
        w.extend_fs = plan.extend_filesystems;
        Ok(w)
    }

    fn is_clone(&self) -> bool {
        matches!(self.mode, Mode::Clone { .. })
    }

    fn set_source_disk(&mut self, n: u32) {
        if let Some(d) = self.disks.iter().find(|d| d.info.number == n).cloned() {
            self.src_disk = Some(n);
            self.src_parts = d.partitions.clone();
            self.src_streams = (0..d.partitions.len()).collect();
            self.src_checks = vec![true; d.partitions.len()];
            self.src_size = d.info.size;
            self.src_title = d.title();
            if self.target == Some(n) {
                self.target = None;
                self.layout.clear();
            }
            self.layout.retain(|s| s.src.is_none());
        }
    }

    fn target_disk(&self) -> Option<&Disk> {
        self.target.and_then(|n| self.disks.iter().find(|d| d.info.number == n))
    }

    fn bounds(&self) -> (u64, u64) {
        match self.target_disk() {
            Some(d) => (MIB, d.info.size.saturating_sub(34 * d.info.sector_size as u64)),
            None => (0, 0),
        }
    }

    fn set_target(&mut self, n: u32) {
        self.target = Some(n);
        self.undo.clear();
        self.sel = None;
        self.layout = self
            .disks
            .iter()
            .find(|d| d.info.number == n)
            .map(|d| d.partitions.iter().map(|p| Slot { src: None, part: p.clone() }).collect())
            .unwrap_or_default();
    }

    fn push_undo(&mut self) {
        self.undo.push(self.layout.clone());
        if self.undo.len() > 50 {
            self.undo.remove(0);
        }
    }

    fn overlaps(&self, off: u64, len: u64, skip: Option<usize>) -> bool {
        self.layout.iter().enumerate().any(|(i, s)| Some(i) != skip && off < s.part.offset + s.part.length && s.part.offset < off + len)
    }

    fn copy_exact(&mut self) -> Result<(), String> {
        let (lo, hi) = self.bounds();
        let new: Vec<Slot> = self
            .src_parts
            .iter()
            .enumerate()
            .filter(|(i, _)| self.src_checks[*i])
            .map(|(i, p)| Slot { src: Some(i), part: p.clone() })
            .collect();
        if new.is_empty() {
            return Err("Select at least one source partition.".into());
        }
        for s in &new {
            if s.part.offset < lo || s.part.offset + s.part.length > hi {
                return Err("The partitions do not fit at their original positions on the target. Use 'Shrink or extend to fill the target disk' instead.".into());
            }
        }
        self.push_undo();
        self.layout.retain(|k| k.src.is_none() && !new.iter().any(|n| k.part.offset < n.part.offset + n.part.length && n.part.offset < k.part.offset + k.part.length));
        self.layout.extend(new);
        self.extend_fs = false;
        Ok(())
    }

    fn copy_fit(&mut self) -> Result<(), String> {
        let (lo, hi) = self.bounds();
        let mut idx: Vec<usize> = (0..self.src_parts.len()).filter(|&i| self.src_checks[i]).collect();
        if idx.is_empty() {
            return Err("Select at least one source partition.".into());
        }
        idx.sort_by_key(|&i| self.src_parts[i].offset);
        let need: u64 = idx.iter().map(|&i| align_up(self.src_parts[i].length)).sum();
        let avail = hi.saturating_sub(lo);
        if need > avail {
            return Err(format!(
                "The selected partitions need {} but the target disk only has {}. Shrinking file systems is not supported; deselect partitions or choose a larger disk.",
                human_size(need),
                human_size(avail)
            ));
        }
        let extra = avail - need;
        let ext_total: u64 = idx.iter().filter(|&&i| extendable(&self.src_parts[i])).map(|&i| self.src_parts[i].length).sum();
        self.push_undo();
        self.layout.clear();
        let mut cur = lo;
        for &i in &idx {
            let p = &self.src_parts[i];
            let mut len = p.length;
            if ext_total > 0 && extendable(p) {
                let share = (extra as u128 * p.length as u128 / ext_total as u128) as u64;
                len = align_down(len + share).max(p.length);
            }
            let off = align_up(cur);
            let len = len.min(hi.saturating_sub(off));
            if len < p.length {
                self.layout = self.undo.pop().unwrap_or_default();
                return Err("The selected partitions do not fit on the target disk.".into());
            }
            let mut q = p.clone();
            q.offset = off;
            q.length = len;
            self.layout.push(Slot { src: Some(i), part: q });
            cur = off + len;
        }
        self.extend_fs = ext_total > 0 && extra > 0;
        Ok(())
    }

    fn neighbours(&self, i: usize) -> (u64, u64) {
        let (lo, hi) = self.bounds();
        let me = &self.layout[i].part;
        let prev = self.layout.iter().enumerate().filter(|(j, s)| *j != i && s.part.offset + s.part.length <= me.offset).map(|(_, s)| s.part.offset + s.part.length).max().unwrap_or(lo);
        let next = self.layout.iter().enumerate().filter(|(j, s)| *j != i && s.part.offset >= me.offset + me.length).map(|(_, s)| s.part.offset).min().unwrap_or(hi);
        (prev, next)
    }

    fn drop_at(&mut self, src: usize, gap_off: u64, gap_len: u64) -> Result<(), String> {
        if self.layout.iter().any(|s| s.src == Some(src)) {
            return Err("That partition is already on the target.".into());
        }
        let p = self.src_parts[src].clone();
        let off = align_up(gap_off);
        if off + p.length > gap_off + gap_len {
            return Err(format!("Not enough unallocated space: {} needed.", human_size(p.length)));
        }
        self.push_undo();
        let mut q = p;
        q.offset = off;
        self.layout.push(Slot { src: Some(src), part: q });
        self.src_checks[src] = true;
        Ok(())
    }

    /// The partition list used for the target view, in layout order.
    fn layout_parts(&self) -> Vec<PartInfo> {
        self.layout.iter().map(|s| s.part.clone()).collect()
    }

    fn validate_layout(&self) -> Result<(), String> {
        let t = self.target_disk().ok_or("Select a target disk.")?;
        if !self.layout.iter().any(|s| s.src.is_some()) {
            return Err("Drag partitions to the target disk or click 'Copy Partitions'.".into());
        }
        if let (true, Some(sd)) = (self.is_clone(), self.src_disk) {
            if sd == t.info.number {
                return Err("The source and target disks must be different.".into());
            }
        }
        if t.is_system_disk {
            return Err(format!(
                "Disk {} holds the running Windows installation, so it cannot be overwritten from within Windows. Create rescue media (Other Tasks > Create Rescue Media), boot from it and restore from there.",
                t.info.number
            ));
        }
        if let Mode::Restore { image, .. } = &self.mode {
            let s = image.to_string_lossy().to_uppercase();
            for p in &t.partitions {
                if let Some(l) = &p.letter {
                    if s.starts_with(&l.to_uppercase()) {
                        return Err(format!("The image file is on {}, which is on the target disk.", l));
                    }
                }
            }
        }
        if let Mode::Restore { meta, .. } = &self.mode {
            if meta.disk.style == Some(crate::model::PartStyle::Mbr) && self.layout.len() > 4 {
                return Err("An MBR disk can hold at most four partitions.".into());
            }
        }
        Ok(())
    }

    fn partition_letters_on_target(&self) -> Vec<String> {
        self.target_disk()
            .map(|d| d.partitions.iter().filter_map(|p| p.letter.clone()).collect())
            .unwrap_or_default()
    }

    fn plan(&self) -> DiskPlan {
        DiskPlan {
            number: self.target.unwrap_or(u32::MAX),
            parts: self
                .layout
                .iter()
                .filter_map(|s| s.src.map(|i| (self.src_streams[i], s.part.clone())))
                .collect(),
            keep: self.layout.iter().filter(|s| s.src.is_none()).map(|s| s.part.clone()).collect(),
            extend_filesystems: self.extend_fs,
        }
    }

    fn clone_def(&self) -> Option<BackupDefinition> {
        let Mode::Clone { def } = &self.mode else { return None };
        let mut d = def.clone();
        let src = self.disks.iter().find(|x| Some(x.info.number) == self.src_disk)?;
        let tgt = self.target_disk()?;
        let placed: Vec<&Slot> = self.layout.iter().filter(|s| s.src.is_some()).collect();
        d.kind = JobKind::Clone;
        d.disks = vec![DiskSelection {
            disk_id: src.info.disk_id.clone(),
            disk_number: src.info.number,
            model: src.info.model.clone(),
            partitions: placed.iter().map(|s| { let p = &self.src_parts[s.src.unwrap()]; PartKey { offset: p.offset, length: p.length } }).collect(),
        }];
        d.clone = Some(ClonePlan {
            target_disk_number: tgt.info.number,
            target_disk_size: tgt.info.size,
            target_model: tgt.info.model.clone(),
            parts: placed
                .iter()
                .map(|s| {
                    let p = &self.src_parts[s.src.unwrap()];
                    ClonePart { src_offset: p.offset, src_length: p.length, dst_offset: s.part.offset, dst_length: s.part.length }
                })
                .collect(),
            keep: self.layout.iter().filter(|s| s.src.is_none()).map(|s| s.part.clone()).collect(),
            extend_filesystems: self.extend_fs,
        });
        Some(d)
    }

    fn page_names(&self) -> Vec<&'static str> {
        if self.is_clone() {
            vec!["Select Source and Target", "Schedule this Clone", "Summary"]
        } else {
            vec!["Select Source and Target", "Summary"]
        }
    }

    /// Returns `true` when the wizard should close.
    pub fn show(&mut self, ctx: &egui::Context, out: &mut Vec<Action>) -> bool {
        let mut close = false;
        let mut open = true;
        let names = self.page_names();
        let last = names.len() - 1;
        let title = if self.is_clone() { "Clone" } else { "Restore Image" };
        egui::Window::new(title)
            .id(egui::Id::unique("disk_wizard"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([1000.0, 680.0])
            .show(ctx, |ui| {
                egui::Panel::left("dw_steps").resizable(false).exact_size(180.0).show(ui, |ui| {
                    ui.add_space(6.0);
                    for (i, n) in names.iter().enumerate() {
                        let t = RichText::new(format!("{}. {}", i + 1, n));
                        ui.label(if i == self.page { t.strong().color(diskmap::accent()) } else { t.weak() });
                        ui.add_space(4.0);
                    }
                });
                egui::Panel::bottom("dw_buttons").show(ui, |ui| {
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
                                close = true;
                            }
                            if self.page == last {
                                if ui.button(RichText::new("Finish").strong()).clicked() {
                                    match self.validate_layout() {
                                        Err(e) => self.error = Some(e),
                                        Ok(()) => {
                                            if self.is_clone() {
                                                let name = match &self.mode { Mode::Clone { def } => def.name.clone(), _ => String::new() };
                                                self.save_opts = Some(SaveOptions { run_now: true, save: false, name });
                                            } else {
                                                self.confirm = Some(false);
                                            }
                                        }
                                    }
                                }
                            } else if ui.button("Next >").clicked() {
                                match self.validate_layout() {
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
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        if self.page == 0 {
                            self.page_layout(ui);
                        } else if self.page == last {
                            self.page_summary(ui);
                        } else if let Mode::Clone { def } = &mut self.mode {
                            ui.label("Schedule the clone to keep a spare disk up to date.");
                            schedules_ui(ui, &mut def.schedules, &mut self.sched, false);
                        }
                    });
                });
            });
        if !open {
            close = true;
        }

        if self.show_advanced {
            match &mut self.mode {
                Mode::Clone { def } => advanced_window(ctx, &mut def.options, &mut self.show_advanced, JobKind::Clone),
                Mode::Restore { verify_first, .. } => {
                    egui::Window::new("Advanced Options").open(&mut self.show_advanced).collapsible(false).resizable(false).show(ctx, |ui| {
                        ui.checkbox(verify_first, "Verify the image before restoring");
                        ui.checkbox(&mut self.extend_fs, "Extend file systems to fill enlarged partitions");
                    });
                }
            }
        }
        if let Mode::Clone { def } = &mut self.mode {
            schedule_editor(ctx, &mut def.schedules, &mut self.sched);
        }
        self.props_window(ctx);

        let letters = self.partition_letters_on_target();
        if let Some(checked) = &mut self.confirm {
            let mut done = None;
            let n = self.target.unwrap_or(0);
            egui::Modal::new(egui::Id::unique("restore_confirm")).show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(RichText::new("Overwrite the target disk?").size(16.0).strong());
                ui.separator();
                ui.label(format!(
                    "The partition table of Disk {} will be replaced. Partitions that are not shown in the new layout will be lost.",
                    n
                ));
                if !letters.is_empty() {
                    ui.label(format!("Drives on this disk: {}", letters.join(", ")));
                }
                ui.checkbox(checked, format!("I understand that data on Disk {} will be overwritten", n));
                ui.horizontal(|ui| {
                    if ui.add_enabled(*checked, egui::Button::new(RichText::new("Restore").strong())).clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            match done {
                Some(true) => {
                    self.confirm = None;
                    if let Mode::Restore { image, verify_first, .. } = &self.mode {
                        let (image, verify, plan) = (image.clone(), *verify_first, self.plan());
                        let name = image.file_name().unwrap_or_default().to_string_lossy().to_string();
                        out.push(Action::StartJob(crate::jobs::spawn(&format!("Restore {}", name), "Restore", false, move |p| {
                            if verify {
                                imaging::verify_image(&image, &p)?;
                            }
                            imaging::restore_to_disk(&image, &plan, &p)
                        })));
                        close = true;
                    }
                }
                Some(false) => self.confirm = None,
                None => {}
            }
        }

        if let Some(so) = &mut self.save_opts {
            let mut done = None;
            let has_sched = matches!(&self.mode, Mode::Clone { def } if def.schedules.iter().any(|s| s.enabled));
            if has_sched {
                so.save = true;
            }
            egui::Modal::new(egui::Id::unique("clone_save")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new("Backup Save Options").size(16.0).strong());
                ui.separator();
                ui.checkbox(&mut so.run_now, "Run this clone now");
                ui.add_enabled(!has_sched, egui::Checkbox::new(&mut so.save, "Save as a Backup Definition File"));
                ui.label("Name:");
                ui.add(egui::TextEdit::singleline(&mut so.name).desired_width(340.0));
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
                    let (run, save, name) = (so.run_now, so.save, so.name.clone());
                    self.save_opts = None;
                    if let Some(mut d) = self.clone_def() {
                        d.name = name.trim().to_string();
                        if save {
                            out.push(Action::SaveDefinition(d.clone()));
                        }
                        if run {
                            let letters = self.partition_letters_on_target();
                            out.push(Action::Confirm(Confirm {
                                title: "Overwrite the target disk?".into(),
                                text: format!(
                                    "Cloning replaces the partition table of Disk {} [{}].{}",
                                    self.target.unwrap_or(0),
                                    self.target_disk().map(|d| d.info.model.clone()).unwrap_or_default(),
                                    if letters.is_empty() { String::new() } else { format!("\nDrives on this disk: {}", letters.join(", ")) }
                                ),
                                require_check: Some("I understand that data on the target disk will be overwritten".into()),
                                checked: false,
                                yes_label: "Clone".into(),
                                on_yes: Some(Box::new(Action::RunDefinition(d, None))),
                            }));
                        }
                    }
                    close = true;
                }
                Some(false) => self.save_opts = None,
                None => {}
            }
        }
        close
    }

    fn page_layout(&mut self, ui: &mut Ui) {
        // ---- Source
        ui.horizontal(|ui| {
            ui.label(RichText::new("Source").strong());
            ui.label(&self.src_title);
        });
        if self.is_clone() {
            let disks = self.disks.clone();
            egui::ComboBox::from_id_salt("src_disk")
                .selected_text("Select a different source disk...")
                .width(320.0)
                .show_ui(ui, |ui| {
                    for d in &disks {
                        if ui.selectable_label(Some(d.info.number) == self.src_disk, d.title()).clicked() {
                            self.set_source_disk(d.info.number);
                        }
                    }
                });
        } else {
            ui.add_enabled(false, egui::Button::new("Select a different source disk...")).on_disabled_hover_text("This image contains a single disk");
        }
        self.source_row(ui);

        ui.add_space(10.0);
        // ---- Target
        ui.horizontal(|ui| {
            ui.label(RichText::new("Destination").strong());
            if let Some(d) = self.target_disk() {
                ui.label(d.title());
            }
        });
        let disks = self.disks.clone();
        let label = if self.target.is_none() { if self.is_clone() { "Select a disk to clone to..." } else { "Select a disk to restore to..." } } else { "Select a different target disk..." };
        egui::ComboBox::from_id_salt("tgt_disk").selected_text(label).width(320.0).show_ui(ui, |ui| {
            for d in &disks {
                if self.is_clone() && Some(d.info.number) == self.src_disk {
                    continue;
                }
                let mut t = d.title();
                if d.is_system_disk {
                    t.push_str("  (Windows disk)");
                }
                if ui.selectable_label(Some(d.info.number) == self.target, t).clicked() {
                    self.set_target(d.info.number);
                }
            }
        });
        if self.target.is_none() {
            ui.label(RichText::new("Choose the disk that will receive the partitions.").weak());
            return;
        }

        ui.horizontal_wrapped(|ui| {
            let size_differs = self.target_disk().map(|d| d.info.size != self.src_size).unwrap_or(false);
            ui.menu_button("Copy Partitions ▾", |ui| {
                if ui.button("Exact partition offset and length").clicked() {
                    if let Err(e) = self.copy_exact() {
                        self.error = Some(e);
                    } else {
                        self.error = None;
                    }
                }
                if ui.add_enabled(size_differs || true, egui::Button::new("Shrink or extend to fill the target disk")).clicked() {
                    if let Err(e) = self.copy_fit() {
                        self.error = Some(e);
                    } else {
                        self.error = None;
                    }
                }
            });
            if ui.button("Erase Disk").clicked() {
                self.push_undo();
                self.layout.clear();
                self.sel = None;
            }
            let sel = self.sel.filter(|&i| i < self.layout.len());
            if ui.add_enabled(sel.is_some(), egui::Button::new("Delete Partition")).clicked() {
                self.push_undo();
                self.layout.remove(sel.unwrap());
                self.sel = None;
            }
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).clicked() {
                self.layout = self.undo.pop().unwrap();
                self.sel = None;
            }
            let movable = sel.map(|i| self.layout[i].src.is_some()).unwrap_or(false);
            if ui.add_enabled(movable, egui::Button::new("Float Left")).clicked() {
                let i = sel.unwrap();
                let (prev, _) = self.neighbours(i);
                self.push_undo();
                self.layout[i].part.offset = align_up(prev);
            }
            if ui.add_enabled(movable, egui::Button::new("Float Right")).clicked() {
                let i = sel.unwrap();
                let (_, next) = self.neighbours(i);
                let len = self.layout[i].part.length;
                let off = align_down(next.saturating_sub(len));
                if off >= self.layout[i].part.offset {
                    self.push_undo();
                    self.layout[i].part.offset = off;
                }
            }
            let can_fill = sel.map(|i| self.layout[i].src.map(|s| extendable(&self.src_parts[s])).unwrap_or(false)).unwrap_or(false);
            if ui.add_enabled(can_fill, egui::Button::new("Fill Space")).clicked() {
                let i = sel.unwrap();
                let (_, next) = self.neighbours(i);
                self.push_undo();
                let p = &mut self.layout[i].part;
                p.length = (next - p.offset) / 4096 * 4096;
                self.extend_fs = true;
            }
            if ui.add_enabled(movable, egui::Button::new("Layout...")).clicked() {
                let i = sel.unwrap();
                let (prev, _) = self.neighbours(i);
                let p = &self.layout[i].part;
                self.props = Some((i, (p.offset - prev) / MIB, p.length / MIB));
            }
        });
        self.target_row(ui);
        ui.label(RichText::new("Drag partitions from the source onto unallocated space, or use 'Copy Partitions'. Existing partitions that remain on the target are kept. Nothing is changed until the operation runs.").weak());
        if self.extend_fs {
            ui.checkbox(&mut self.extend_fs, "Extend file systems to fill enlarged partitions");
        }
    }

    fn source_row(&mut self, ui: &mut Ui) {
        let parts = self.src_parts.clone();
        let (start, end) = self
            .src_disk
            .and_then(|n| self.disks.iter().find(|d| d.info.number == n))
            .map(|d| d.usable)
            .unwrap_or((0, self.src_size));
        let segs = diskmap::segments(&parts, start, end);
        let lens: Vec<u64> = segs.iter().map(|s| match s { Segment::Part(i) => parts[*i].length, Segment::Gap(_, l) => *l }).collect();
        let ws = diskmap::widths(&lens, self.src_size, (ui.available_width() - 8.0 * segs.len() as f32).max(200.0));
        egui::ScrollArea::horizontal().id_salt("src_row").show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (k, s) in segs.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(ws[k]);
                        match s {
                            Segment::Part(i) => {
                                ui.checkbox(&mut self.src_checks[*i], "");
                                let placed = self.layout.iter().any(|x| x.src == Some(*i));
                                ui.dnd_drag_source(egui::Id::unique(("src_part", *i)), *i, |ui| {
                                    diskmap::partition_box(ui, &parts[*i], ws[k], false, placed, Sense::hover());
                                });
                            }
                            Segment::Gap(_, l) => {
                                ui.add_space(ui.spacing().interact_size.y + 2.0);
                                diskmap::gap_box(ui, *l, ws[k], false);
                            }
                        }
                    });
                }
            });
        });
    }

    fn target_row(&mut self, ui: &mut Ui) {
        let Some(t) = self.target_disk().cloned() else { return };
        let parts = self.layout_parts();
        let (lo, hi) = self.bounds();
        let segs = diskmap::segments(&parts, lo, hi);
        let lens: Vec<u64> = segs.iter().map(|s| match s { Segment::Part(i) => parts[*i].length, Segment::Gap(_, l) => *l }).collect();
        let ws = diskmap::widths(&lens, t.info.size, (ui.available_width() - 8.0 * segs.len() as f32).max(200.0));
        let dragging = egui::DragAndDrop::has_payload_of_type::<usize>(ui.ctx());
        let mut dropped: Option<(usize, u64, u64)> = None;
        let mut clicked = None;
        egui::ScrollArea::horizontal().id_salt("tgt_row").show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (k, s) in segs.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(ws[k]);
                        match s {
                            Segment::Part(i) => {
                                let kept = self.layout[*i].src.is_none();
                                ui.label(RichText::new(if kept { "existing" } else { "new" }).small().color(if kept { Color32::GRAY } else { diskmap::accent() }));
                                if diskmap::partition_box(ui, &parts[*i], ws[k], self.sel == Some(*i), kept, Sense::click()).clicked() {
                                    clicked = Some(*i);
                                }
                            }
                            Segment::Gap(off, l) => {
                                ui.label(RichText::new(" ").small());
                                let r = diskmap::gap_box(ui, *l, ws[k], dragging);
                                if let Some(p) = r.dnd_release_payload::<usize>() {
                                    dropped = Some((*p, *off, *l));
                                }
                            }
                        }
                    });
                }
            });
        });
        if let Some(i) = clicked {
            self.sel = Some(i);
        }
        if let Some((src, off, len)) = dropped {
            match self.drop_at(src, off, len) {
                Ok(()) => self.error = None,
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let Some((i, _, _)) = self.props else { return };
        if i >= self.layout.len() {
            self.props = None;
            return;
        }
        let (prev, next) = self.neighbours(i);
        let Some((_, before, size)) = &mut self.props else { return };
        let min_len = self.layout[i].src.map(|s| self.src_parts[s].length).unwrap_or(0);
        let min_mb = (min_len + MIB - 1) / MIB;
        let space_mb = next.saturating_sub(align_up(prev)) / MIB;
        let mut done = None;
        egui::Window::new("Partition Properties").collapsible(false).resizable(false).show(ctx, |ui| {
            egui::Grid::new("props").num_columns(2).show(ui, |ui| {
                ui.label("Free space preceding");
                ui.add(egui::DragValue::new(before).range(0..=space_mb.saturating_sub(min_mb)).suffix(" MB"));
                ui.end_row();
                ui.label("Partition size");
                ui.add(egui::DragValue::new(size).range(min_mb..=space_mb.saturating_sub(*before).max(min_mb)).suffix(" MB"));
                ui.end_row();
                ui.label("Free space following");
                ui.label(format!("{} MB", space_mb.saturating_sub(*before + *size)));
                ui.end_row();
            });
            ui.label(RichText::new(format!("Minimum size: {} (the size of the source partition)", human_size(min_len))).weak());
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
                let off = align_up(prev) + *before * MIB;
                let len = (*size * MIB).max(min_len);
                if off + len <= next && !self.overlaps(off, len, Some(i)) {
                    self.push_undo();
                    let p = &mut self.layout[i].part;
                    if len > p.length {
                        self.extend_fs = true;
                    }
                    p.offset = off;
                    p.length = len;
                    self.error = None;
                } else {
                    self.error = Some("The new size does not fit in the available space.".into());
                }
                self.props = None;
            }
            Some(false) => self.props = None,
            None => {}
        }
    }

    fn page_summary(&mut self, ui: &mut Ui) {
        let t = self.target_disk().cloned();
        egui::Grid::new("dw_summary").num_columns(2).striped(true).spacing([20.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("Operation").strong());
            ui.label(if self.is_clone() { "Clone disk" } else { "Restore image" });
            ui.end_row();
            ui.label(RichText::new("Source").strong());
            ui.label(&self.src_title);
            ui.end_row();
            if let Some(t) = &t {
                ui.label(RichText::new("Target").strong());
                ui.label(t.title());
                ui.end_row();
            }
            let mut slots = self.layout.clone();
            slots.sort_by_key(|s| s.part.offset);
            for s in &slots {
                ui.label(RichText::new(if s.src.is_some() { "Copy" } else { "Keep" }).strong());
                match s.src {
                    Some(i) => {
                        let sp = &self.src_parts[i];
                        ui.label(format!(
                            "{}  ({})  →  offset {}, size {}{}",
                            diskmap::part_title(sp),
                            human_size(sp.length),
                            human_size(s.part.offset),
                            human_size(s.part.length),
                            if s.part.length > sp.length { "  (extended)" } else { "" }
                        ));
                    }
                    None => {
                        ui.label(format!("{}  ({})", diskmap::part_title(&s.part), human_size(s.part.length)));
                    }
                }
                ui.end_row();
            }
            if let Mode::Clone { def } = &self.mode {
                ui.label(RichText::new("Schedule").strong());
                ui.label(if def.schedules.is_empty() { "None".into() } else { def.schedules.iter().map(|s| s.describe()).collect::<Vec<_>>().join("\n") });
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("All data in partitions that are replaced on the target disk will be lost.").color(Color32::from_rgb(200, 90, 20)));
    }
}
