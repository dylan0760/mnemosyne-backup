//! Graphical disk/partition map.

use crate::model::PartInfo;
use crate::util::human_size;
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

pub const BOX_H: f32 = 78.0;
pub const MIN_W: f32 = 118.0;

static DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called once per frame so colour helpers match the active theme.
pub fn set_dark(dark: bool) {
    DARK.store(dark, std::sync::atomic::Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK.load(std::sync::atomic::Ordering::Relaxed)
}

/// Accent for text, links and outlines (lighter in dark mode so it stays readable).
pub fn accent() -> Color32 {
    if is_dark() {
        Color32::from_rgb(90, 170, 240)
    } else {
        Color32::from_rgb(0, 102, 180)
    }
}

/// Accent for filled areas that carry white text.
pub fn accent_fill() -> Color32 {
    if is_dark() {
        Color32::from_rgb(20, 105, 185)
    } else {
        Color32::from_rgb(0, 102, 180)
    }
}

pub fn fs_color(p: &PartInfo) -> Color32 {
    let fs = p.fs.to_uppercase();
    if p.type_name == "EFI System" || fs.starts_with("FAT") {
        Color32::from_rgb(76, 160, 70)
    } else if p.type_name == "Recovery" {
        Color32::from_rgb(214, 132, 32)
    } else if p.type_name == "Microsoft Reserved" {
        Color32::from_rgb(140, 140, 140)
    } else if fs == "NTFS" || fs == "REFS" {
        Color32::from_rgb(30, 115, 200)
    } else if fs == "EXFAT" {
        Color32::from_rgb(120, 90, 190)
    } else {
        Color32::from_rgb(110, 110, 125)
    }
}

pub fn part_title(p: &PartInfo) -> String {
    let mut t = String::new();
    if let Some(l) = &p.letter {
        t.push_str(l);
        t.push(' ');
    }
    if !p.label.is_empty() {
        t.push_str(&p.label);
    } else if p.letter.is_none() {
        t.push_str(if p.type_name.is_empty() { "Partition" } else { &p.type_name });
    }
    format!("{} {}", p.number, t.trim())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Part(usize),
    Gap(u64, u64),
}

/// Gaps up to this size (partition-table areas, alignment) are not shown.
const GAP_MIN: u64 = 2 << 20;

/// Partitions in disk order interleaved with unallocated gaps.
pub fn segments(parts: &[PartInfo], start: u64, end: u64) -> Vec<Segment> {
    let mut idx: Vec<usize> = (0..parts.len()).collect();
    idx.sort_by_key(|&i| parts[i].offset);
    let mut out = Vec::new();
    let mut cur = start;
    for i in idx {
        let p = &parts[i];
        if p.offset > cur && p.offset - cur > GAP_MIN {
            out.push(Segment::Gap(cur, p.offset - cur));
        }
        out.push(Segment::Part(i));
        cur = cur.max(p.offset + p.length);
    }
    if end > cur && end - cur > GAP_MIN {
        out.push(Segment::Gap(cur, end - cur));
    }
    out
}

pub fn widths(lengths: &[u64], total: u64, avail: f32) -> Vec<f32> {
    let total = total.max(1) as f32;
    let raw: Vec<f32> = lengths.iter().map(|&l| (l as f32 / total * avail).max(MIN_W)).collect();
    let sum: f32 = raw.iter().sum();
    if sum <= avail {
        return raw;
    }
    // Shrink the large boxes so everything fits when possible.
    let fixed: f32 = raw.iter().filter(|&&w| w <= MIN_W).sum();
    let flex: f32 = sum - fixed;
    let room = (avail - fixed).max(0.0);
    if flex <= 0.0 || room <= 0.0 {
        return raw;
    }
    raw.iter().map(|&w| if w <= MIN_W { w } else { (w / flex * room).max(MIN_W) }).collect()
}

/// Draw one partition box. Returns the click/drag response.
pub fn partition_box(ui: &mut Ui, p: &PartInfo, width: f32, selected: bool, dimmed: bool, sense: Sense) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, BOX_H), sense);
    let painter = ui.painter_at(rect.expand(2.0));
    let visuals = ui.visuals();
    let bg = if visuals.dark_mode { Color32::from_gray(40) } else { Color32::WHITE };
    let text = if dimmed { visuals.weak_text_color() } else { visuals.text_color() };
    let color = fs_color(p);
    painter.rect_filled(rect, CornerRadius::same(3), bg);
    let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 12.0));
    painter.rect_filled(bar, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, color.gamma_multiply(0.35));
    if let Some(used) = p.used {
        let f = (used as f32 / p.length.max(1) as f32).clamp(0.0, 1.0);
        let ub = Rect::from_min_size(rect.min, Vec2::new(rect.width() * f, 12.0));
        painter.rect_filled(ub, CornerRadius { nw: 3, ne: 0, sw: 0, se: 0 }, color);
    } else {
        painter.rect_filled(bar, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, color);
    }
    let stroke = if selected {
        Stroke::new(2.5, accent())
    } else if resp.hovered() {
        Stroke::new(1.5, accent().gamma_multiply(0.7))
    } else {
        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color)
    };
    painter.rect_stroke(rect, CornerRadius::same(3), stroke, StrokeKind::Inside);

    let mut y = rect.min.y + 16.0;
    let x = rect.min.x + 6.0;
    if p.is_system {
        let badge = Rect::from_min_size(egui::pos2(rect.max.x - 30.0, y), Vec2::new(26.0, 13.0));
        painter.rect_filled(badge, CornerRadius::same(2), accent_fill());
        painter.text(badge.center(), Align2::CENTER_CENTER, "SYS", FontId::proportional(9.0), Color32::WHITE);
    }
    let clip = |s: String, w: f32| -> String {
        let max = ((w - 14.0) / 6.2).max(4.0) as usize;
        if s.chars().count() > max {
            let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
            t.push('…');
            t
        } else {
            s
        }
    };
    painter.text(egui::pos2(x, y), Align2::LEFT_TOP, clip(part_title(p), width - 30.0), FontId::proportional(13.0), text);
    y += 17.0;
    let kind = if p.fs.is_empty() { p.type_name.clone() } else { format!("{} {}", p.fs, if p.type_name == "Basic Data" { "" } else { &p.type_name }) };
    painter.text(egui::pos2(x, y), Align2::LEFT_TOP, clip(kind.trim().to_string(), width), FontId::proportional(11.5), visuals.weak_text_color());
    y += 15.0;
    let size = match p.used {
        Some(u) => format!("{} / {}", human_size(u), human_size(p.length)),
        None => human_size(p.length),
    };
    painter.text(egui::pos2(x, y), Align2::LEFT_TOP, clip(size, width), FontId::proportional(11.5), text);
    resp.on_hover_text(format!(
        "{}\n{}\nOffset {}  Size {}\n{}",
        part_title(p),
        p.type_name,
        human_size(p.offset),
        human_size(p.length),
        if p.is_system { "Required to boot Windows" } else { "" }
    ))
}

pub fn gap_box(ui: &mut Ui, len: u64, width: f32, highlight: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, BOX_H), Sense::click());
    let painter = ui.painter_at(rect.expand(2.0));
    let v = ui.visuals();
    let fill = if highlight { accent().gamma_multiply(0.15) } else if v.dark_mode { Color32::from_gray(28) } else { Color32::from_gray(238) };
    painter.rect_filled(rect, CornerRadius::same(3), fill);
    let stroke = if highlight { Stroke::new(2.0, accent()) } else { Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color) };
    painter.rect_stroke(rect, CornerRadius::same(3), stroke, StrokeKind::Inside);
    painter.text(rect.center() - Vec2::new(0.0, 8.0), Align2::CENTER_CENTER, "Unallocated", FontId::proportional(12.0), v.weak_text_color());
    painter.text(rect.center() + Vec2::new(0.0, 9.0), Align2::CENTER_CENTER, human_size(len), FontId::proportional(11.5), v.weak_text_color());
    resp
}

/// A disk row with optional per-partition checkboxes. Returns the index of a clicked partition.
pub fn disk_row(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, parts: &[PartInfo], start: u64, end: u64, mut checks: Option<&mut Vec<bool>>, selected: Option<usize>) -> Option<usize> {
    let segs = segments(parts, start, end);
    let lens: Vec<u64> = segs
        .iter()
        .map(|s| match s {
            Segment::Part(i) => parts[*i].length,
            Segment::Gap(_, l) => *l,
        })
        .collect();
    let avail = ui.available_width() - 6.0 * segs.len() as f32 - 4.0;
    let ws = widths(&lens, end.saturating_sub(start).max(lens.iter().sum()), avail.max(200.0));
    let mut clicked = None;
    egui::ScrollArea::horizontal().id_salt(id).auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (k, s) in segs.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.set_width(ws[k]);
                    match s {
                        Segment::Part(i) => {
                            if let Some(c) = checks.as_deref_mut() {
                                if *i < c.len() {
                                    ui.checkbox(&mut c[*i], "");
                                }
                            } else {
                                ui.add_space(2.0);
                            }
                            if partition_box(ui, &parts[*i], ws[k], selected == Some(*i), false, Sense::click()).clicked() {
                                clicked = Some(*i);
                            }
                        }
                        Segment::Gap(_, l) => {
                            if checks.is_some() {
                                ui.add_space(ui.spacing().interact_size.y + 2.0);
                            } else {
                                ui.add_space(2.0);
                            }
                            gap_box(ui, *l, ws[k], false);
                        }
                    }
                });
            }
        });
    });
    clicked
}

pub fn disk_header(ui: &mut Ui, title: &str, sub: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).strong().size(14.5));
        if !sub.is_empty() {
            ui.label(egui::RichText::new(sub).weak());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_include_gaps() {
        let p = |o: u64, l: u64| PartInfo { offset: o, length: l, ..Default::default() };
        let parts = vec![p(10 << 20, 10 << 20), p(1 << 20, 4 << 20)];
        let s = segments(&parts, 1 << 20, 40 << 20);
        assert_eq!(s.len(), 4);
        assert_eq!(s[0], Segment::Part(1));
        assert!(matches!(s[1], Segment::Gap(_, _)));
        assert_eq!(s[2], Segment::Part(0));
        assert!(matches!(s[3], Segment::Gap(_, _)));
    }
}
