//! Backup definitions: what to back up, where, when, and how long to keep it.

use crate::model::{BackupKind, Compression, JobKind};
use crate::util;
use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Frequency {
    Once,
    EveryMinutes,
    Daily,
    Weekly,
    Monthly,
}

impl Frequency {
    pub const ALL: [Frequency; 5] = [
        Frequency::Once,
        Frequency::EveryMinutes,
        Frequency::Daily,
        Frequency::Weekly,
        Frequency::Monthly,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Frequency::Once => "Once",
            Frequency::EveryMinutes => "Every N minutes",
            Frequency::Daily => "Daily",
            Frequency::Weekly => "Weekly",
            Frequency::Monthly => "Monthly",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub kind: BackupKind,
    pub frequency: Frequency,
    /// 24h start time.
    pub hour: u32,
    pub minute: u32,
    /// `YYYY-MM-DD`; empty means today.
    pub start_date: String,
    /// Every N days / weeks / minutes.
    pub interval: u32,
    /// Monday..Sunday.
    pub weekdays: [bool; 7],
    /// 1..=31, or 0 for "last day of the month".
    pub month_day: u32,
    pub run_missed: bool,
    pub ac_power_only: bool,
    pub stop_on_battery: bool,
    pub wake_computer: bool,
    pub enabled: bool,
}

impl Schedule {
    pub fn new(kind: BackupKind, frequency: Frequency) -> Self {
        Schedule {
            id: util::new_id()[..8].to_string(),
            kind,
            frequency,
            hour: 22,
            minute: 0,
            start_date: String::new(),
            interval: if frequency == Frequency::EveryMinutes { 60 } else { 1 },
            weekdays: [false, false, false, false, false, false, true],
            month_day: 1,
            run_missed: true,
            ac_power_only: false,
            stop_on_battery: false,
            wake_computer: false,
            enabled: true,
        }
    }

    pub fn describe(&self) -> String {
        let t = format!("{:02}:{:02}", self.hour, self.minute);
        match self.frequency {
            Frequency::Once => format!("Once at {} {}", self.start_date_or_today(), t),
            Frequency::EveryMinutes => format!("Every {} minutes from {}", self.interval.max(15), t),
            Frequency::Daily => {
                if self.interval <= 1 {
                    format!("Every day at {}", t)
                } else {
                    format!("Every {} days at {}", self.interval, t)
                }
            }
            Frequency::Weekly => {
                const N: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                let days: Vec<&str> = (0..7).filter(|&i| self.weekdays[i]).map(|i| N[i]).collect();
                let wk = if self.interval <= 1 { String::new() } else { format!(" every {} weeks", self.interval) };
                format!("{}{} at {}", days.join(", "), wk, t)
            }
            Frequency::Monthly => {
                if self.month_day == 0 {
                    format!("Last day of every month at {}", t)
                } else {
                    format!("Day {} of every month at {}", self.month_day, t)
                }
            }
        }
    }

    pub fn start_date_or_today(&self) -> String {
        if self.start_date.is_empty() {
            Local::now().format("%Y-%m-%d").to_string()
        } else {
            self.start_date.clone()
        }
    }

    fn start_dt(&self) -> NaiveDateTime {
        let d = NaiveDate::parse_from_str(&self.start_date_or_today(), "%Y-%m-%d")
            .unwrap_or_else(|_| Local::now().date_naive());
        d.and_time(NaiveTime::from_hms_opt(self.hour.min(23), self.minute.min(59), 0).unwrap())
    }

    /// The next time this schedule fires strictly after `after` (local time).
    pub fn next_run(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        if !self.enabled {
            return None;
        }
        let start = self.start_dt();
        let time = start.time();
        match self.frequency {
            Frequency::Once => (start > after).then_some(start),
            Frequency::EveryMinutes => {
                let step = Duration::minutes(self.interval.max(15) as i64);
                if start > after {
                    return Some(start);
                }
                let n = (after - start).num_minutes() / step.num_minutes() + 1;
                Some(start + step * n as i32)
            }
            Frequency::Daily => {
                let step = self.interval.max(1) as i64;
                let mut d = start.date();
                if d < after.date() {
                    let gap = (after.date() - d).num_days();
                    d += Duration::days(gap / step * step);
                }
                for _ in 0..4000 {
                    let dt = d.and_time(time);
                    if dt > after {
                        return Some(dt);
                    }
                    d += Duration::days(step);
                }
                None
            }
            Frequency::Weekly => {
                if !self.weekdays.iter().any(|&b| b) {
                    return None;
                }
                let step = self.interval.max(1) as i64;
                let week0 = start.date().week(Weekday::Mon).first_day();
                let mut d = start.date().max(after.date());
                for _ in 0..4000 {
                    let wd = d.weekday().num_days_from_monday() as usize;
                    let weeks = (d.week(Weekday::Mon).first_day() - week0).num_days() / 7;
                    if self.weekdays[wd] && weeks % step == 0 && d >= start.date() {
                        let dt = d.and_time(time);
                        if dt > after {
                            return Some(dt);
                        }
                    }
                    d += Duration::days(1);
                }
                None
            }
            Frequency::Monthly => {
                let mut d = start.date().max(after.date());
                for _ in 0..800 {
                    let dim = days_in_month(d.year(), d.month());
                    let target = if self.month_day == 0 { dim } else { self.month_day.min(dim) };
                    if d.day() == target {
                        let dt = d.and_time(time);
                        if dt > after && d >= start.date() {
                            return Some(dt);
                        }
                    }
                    d += Duration::days(1);
                }
                None
            }
        }
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (NaiveDate::from_ymd_opt(ny, nm, 1).unwrap() - NaiveDate::from_ymd_opt(y, m, 1).unwrap()).num_days() as u32
}

pub fn local_now() -> NaiveDateTime {
    Local::now().naive_local()
}

pub fn naive_to_unix(dt: NaiveDateTime) -> i64 {
    Local.from_local_datetime(&dt).earliest().map(|d| d.timestamp()).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RetentionScope {
    MatchingSets,
    AllSets,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleBy {
    Count,
    Days,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub enabled: bool,
    pub by: RuleBy,
    pub value: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Retention {
    pub scope: RetentionScope,
    pub full: Rule,
    pub diff: Rule,
    pub inc: Rule,
    pub purge_before: bool,
    pub min_free_gb: Option<u32>,
}

impl Default for Retention {
    fn default() -> Self {
        Retention {
            scope: RetentionScope::MatchingSets,
            full: Rule { enabled: true, by: RuleBy::Count, value: 4 },
            diff: Rule { enabled: true, by: RuleBy::Count, value: 14 },
            inc: Rule { enabled: false, by: RuleBy::Count, value: 30 },
            purge_before: false,
            min_free_gb: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdvancedOptions {
    pub compression: Compression,
    pub verify_after: bool,
    pub use_vss: bool,
    pub comment: String,
    pub run_before: String,
    pub run_after: String,
}

impl Default for AdvancedOptions {
    fn default() -> Self {
        AdvancedOptions {
            compression: Compression::Medium,
            verify_after: true,
            use_vss: true,
            comment: String::new(),
            run_before: String::new(),
            run_after: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PartKey {
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiskSelection {
    pub disk_id: String,
    pub disk_number: u32,
    pub model: String,
    pub partitions: Vec<PartKey>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClonePart {
    pub src_offset: u64,
    pub src_length: u64,
    pub dst_offset: u64,
    pub dst_length: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClonePlan {
    pub target_disk_number: u32,
    pub target_disk_size: u64,
    pub target_model: String,
    pub parts: Vec<ClonePart>,
    /// Existing target partitions that are left in place.
    #[serde(default)]
    pub keep: Vec<crate::model::PartInfo>,
    pub extend_filesystems: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupDefinition {
    pub id: String,
    pub name: String,
    pub kind: JobKind,
    pub disks: Vec<DiskSelection>,
    pub sources: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub clone: Option<ClonePlan>,
    pub destination: String,
    pub alt_destinations: Vec<String>,
    pub file_name: String,
    pub schedules: Vec<Schedule>,
    pub retention: Retention,
    pub options: AdvancedOptions,
    pub created: i64,
    pub last_run: Option<i64>,
    pub last_status: Option<String>,
}

impl BackupDefinition {
    pub fn new(kind: JobKind) -> Self {
        BackupDefinition {
            id: util::new_id(),
            name: String::new(),
            kind,
            disks: vec![],
            sources: vec![],
            include: vec![],
            exclude: vec![],
            clone: None,
            destination: String::new(),
            alt_destinations: vec![],
            file_name: "{DATE}_{TIME}_{TYPE}".into(),
            schedules: vec![],
            retention: Retention::default(),
            options: AdvancedOptions::default(),
            created: util::now_unix(),
            last_run: None,
            last_status: None,
        }
    }

    pub fn next_run(&self) -> Option<(NaiveDateTime, BackupKind)> {
        let now = local_now();
        self.schedules
            .iter()
            .filter_map(|s| s.next_run(now).map(|t| (t, s.kind)))
            .min_by_key(|(t, _)| *t)
    }

    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() {
            format!("{} {}", self.kind.label(), &self.id[..6])
        } else {
            self.name.clone()
        }
    }
}

/// Predefined plans offered on the "Plan" page.
pub struct PlanTemplate {
    pub name: &'static str,
    pub description: &'static str,
    pub schedules: Vec<Schedule>,
    pub retention: Retention,
}

fn weekly(kind: BackupKind, day: usize, hour: u32) -> Schedule {
    let mut s = Schedule::new(kind, Frequency::Weekly);
    s.weekdays = [false; 7];
    s.weekdays[day] = true;
    s.hour = hour;
    s
}

pub fn plan_templates() -> Vec<PlanTemplate> {
    let mut gfs_inc = Schedule::new(BackupKind::Incremental, Frequency::Weekly);
    gfs_inc.weekdays = [true, true, true, true, true, true, false];
    gfs_inc.hour = 22;
    let mut monthly_full = Schedule::new(BackupKind::Full, Frequency::Monthly);
    monthly_full.month_day = 1;
    let gfs = vec![monthly_full, weekly(BackupKind::Differential, 6, 22), gfs_inc.clone()];

    let mut r_gfs = Retention::default();
    r_gfs.full = Rule { enabled: true, by: RuleBy::Count, value: 3 };
    r_gfs.diff = Rule { enabled: true, by: RuleBy::Count, value: 5 };

    let mut daily_inc = Schedule::new(BackupKind::Incremental, Frequency::Daily);
    daily_inc.hour = 22;
    let mut r_fi = Retention::default();
    r_fi.full = Rule { enabled: true, by: RuleBy::Count, value: 4 };

    let mut r_fd = Retention::default();
    r_fd.full = Rule { enabled: true, by: RuleBy::Count, value: 3 };
    r_fd.diff = Rule { enabled: true, by: RuleBy::Count, value: 6 };

    let mut r_f = Retention::default();
    r_f.full = Rule { enabled: true, by: RuleBy::Count, value: 4 };

    vec![
        PlanTemplate {
            name: "Grandfather-Father-Son",
            description: "Monthly Full, weekly Differential, Incremental on weekdays.",
            schedules: gfs,
            retention: r_gfs,
        },
        PlanTemplate {
            name: "Weekly Full, daily Incremental",
            description: "Full image every Sunday, Incremental images on the other days.",
            schedules: vec![weekly(BackupKind::Full, 6, 21), {
                let mut s = daily_inc;
                s.interval = 1;
                s
            }],
            retention: r_fi,
        },
        PlanTemplate {
            name: "Full and Differential",
            description: "Monthly Full image and a weekly Differential.",
            schedules: vec![
                {
                    let mut s = Schedule::new(BackupKind::Full, Frequency::Monthly);
                    s.month_day = 1;
                    s
                },
                weekly(BackupKind::Differential, 6, 22),
            ],
            retention: r_fd,
        },
        PlanTemplate {
            name: "Weekly Full",
            description: "A Full image once a week.",
            schedules: vec![weekly(BackupKind::Full, 6, 22)],
            retention: r_f,
        },
        PlanTemplate {
            name: "No schedule (run manually)",
            description: "A single Full image; run it again from the Definition Files tab.",
            schedules: vec![],
            retention: Retention::default(),
        },
    ]
}

// ------------------------------------------------------------------ storage

pub fn definitions_dir() -> PathBuf {
    util::sub_dir("definitions")
}

pub fn save_definition(d: &BackupDefinition) -> anyhow::Result<PathBuf> {
    let p = definitions_dir().join(format!("{}.mdef", d.id));
    std::fs::write(&p, serde_json::to_vec_pretty(d)?)?;
    Ok(p)
}

pub fn load_definitions() -> Vec<BackupDefinition> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(definitions_dir()) {
        for e in rd.flatten() {
            if e.path().extension().map(|x| x == "mdef").unwrap_or(false) {
                if let Ok(b) = std::fs::read(e.path()) {
                    if let Ok(d) = serde_json::from_slice::<BackupDefinition>(&b) {
                        out.push(d);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()));
    out
}

pub fn delete_definition(id: &str) {
    let _ = std::fs::remove_file(definitions_dir().join(format!("{}.mdef", id)));
}

pub fn find_definition(key: &str) -> Option<BackupDefinition> {
    let p = std::path::Path::new(key);
    if p.is_file() {
        if let Ok(b) = std::fs::read(p) {
            if let Ok(d) = serde_json::from_slice::<BackupDefinition>(&b) {
                return Some(d);
            }
        }
    }
    load_definitions()
        .into_iter()
        .find(|d| d.id == key || d.name.eq_ignore_ascii_case(key))
}

/// Expand the file-name template into a base name (without extension).
pub fn expand_name(template: &str, kind: BackupKind, def_name: &str, disk: Option<u32>, multi_disk: bool) -> String {
    let now = Local::now();
    let t = if template.trim().is_empty() { "{DATE}_{TIME}_{TYPE}" } else { template };
    let mut s = t
        .replace("{ID}", &util::new_id())
        .replace("{DATE}", &now.format("%Y-%m-%d").to_string())
        .replace("{TIME}", &now.format("%H-%M-%S").to_string())
        .replace("{TYPE}", kind.short())
        .replace("{NAME}", def_name)
        .replace("{DISK}", &disk.map(|d| d.to_string()).unwrap_or_default());
    if multi_disk && !t.contains("{DISK}") {
        if let Some(d) = disk {
            s = format!("{}-disk{}", s, d);
        }
    }
    util::sanitize_file_name(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn daily_next() {
        let mut s = Schedule::new(BackupKind::Full, Frequency::Daily);
        s.start_date = "2026-01-01".into();
        s.hour = 22;
        s.minute = 0;
        assert_eq!(s.next_run(dt("2026-03-05 10:00")), Some(dt("2026-03-05 22:00")));
        assert_eq!(s.next_run(dt("2026-03-05 23:00")), Some(dt("2026-03-06 22:00")));
    }

    #[test]
    fn weekly_next() {
        let mut s = Schedule::new(BackupKind::Full, Frequency::Weekly);
        s.start_date = "2026-01-01".into();
        s.weekdays = [true, false, false, false, false, false, false]; // Monday
        // 2026-11-08 is a Sunday; next Monday is the 9th.
        assert_eq!(s.next_run(dt("2026-11-08 12:00")), Some(dt("2026-11-09 22:00")));
    }

    #[test]
    fn monthly_last_day() {
        let mut s = Schedule::new(BackupKind::Full, Frequency::Monthly);
        s.start_date = "2026-01-01".into();
        s.month_day = 0;
        assert_eq!(s.next_run(dt("2026-02-10 00:00")), Some(dt("2026-02-28 22:00")));
    }

    #[test]
    fn once_in_past_is_none() {
        let mut s = Schedule::new(BackupKind::Full, Frequency::Once);
        s.start_date = "2020-01-01".into();
        assert_eq!(s.next_run(dt("2026-01-01 00:00")), None);
    }

    #[test]
    fn minutes_repeat() {
        let mut s = Schedule::new(BackupKind::Incremental, Frequency::EveryMinutes);
        s.start_date = "2026-01-01".into();
        s.hour = 0;
        s.interval = 30;
        assert_eq!(s.next_run(dt("2026-01-01 00:10")), Some(dt("2026-01-01 00:30")));
    }

    #[test]
    fn name_template() {
        let n = expand_name("{NAME}-{TYPE}", BackupKind::Full, "My Job", Some(1), true);
        assert!(n.starts_with("My Job-Full-disk1"));
    }
}
