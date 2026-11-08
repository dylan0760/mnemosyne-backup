//! Integration with the Windows Task Scheduler (via `schtasks.exe`).
//!
//! Each enabled schedule of a definition becomes one task that runs
//! `mnemosyne.exe run --definition <id> --kind <full|diff|inc>`.

use crate::definition::{BackupDefinition, Frequency, Schedule};
use crate::model::BackupKind;
use anyhow::{bail, Context, Result};
use std::os::windows::process::CommandExt;
use std::process::Command;

const FOLDER: &str = "Mnemosyne";

fn kind_arg(k: BackupKind) -> &'static str {
    match k {
        BackupKind::Full => "full",
        BackupKind::Differential => "diff",
        BackupKind::Incremental => "inc",
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn task_name(def_id: &str, sched_id: &str) -> String {
    format!("\\{}\\{}_{}", FOLDER, def_id, sched_id)
}

pub fn build_xml(def: &BackupDefinition, s: &Schedule, exe: &str, user: &str) -> String {
    let start = format!("{}T{:02}:{:02}:00", s.start_date_or_today(), s.hour.min(23), s.minute.min(59));
    let trigger = match s.frequency {
        Frequency::Once => format!(
            "<TimeTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled></TimeTrigger>",
            start
        ),
        Frequency::EveryMinutes => format!(
            "<TimeTrigger><Repetition><Interval>PT{}M</Interval></Repetition><StartBoundary>{}</StartBoundary><Enabled>true</Enabled></TimeTrigger>",
            s.interval.max(15),
            start
        ),
        Frequency::Daily => format!(
            "<CalendarTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled><ScheduleByDay><DaysInterval>{}</DaysInterval></ScheduleByDay></CalendarTrigger>",
            start,
            s.interval.clamp(1, 365)
        ),
        Frequency::Weekly => {
            const N: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
            let days: String = (0..7).filter(|&i| s.weekdays[i]).map(|i| format!("<{}/>", N[i])).collect();
            format!(
                "<CalendarTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled><ScheduleByWeek><DaysOfWeek>{}</DaysOfWeek><WeeksInterval>{}</WeeksInterval></ScheduleByWeek></CalendarTrigger>",
                start,
                days,
                s.interval.clamp(1, 52)
            )
        }
        Frequency::Monthly => {
            let day = if s.month_day == 0 { "Last".to_string() } else { s.month_day.min(31).to_string() };
            let months: String = [
                "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
                "November", "December",
            ]
            .iter()
            .map(|m| format!("<{}/>", m))
            .collect();
            format!(
                "<CalendarTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled><ScheduleByMonth><DaysOfMonth><Day>{}</Day></DaysOfMonth><Months>{}</Months></ScheduleByMonth></CalendarTrigger>",
                start, day, months
            )
        }
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>{desc}</Description></RegistrationInfo>
  <Triggers>{trigger}</Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>{ac}</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>{stop}</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>{missed}</StartWhenAvailable>
    <WakeToRun>{wake}</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>run --definition {id} --kind {kind}</Arguments></Exec></Actions>
</Task>"#,
        desc = esc(&format!("Mnemosyne Backup: {} ({})", def.display_name(), s.kind.label())),
        trigger = trigger,
        user = esc(user),
        ac = s.ac_power_only,
        stop = s.stop_on_battery,
        missed = s.run_missed,
        wake = s.wake_computer,
        exe = esc(exe),
        id = def.id,
        kind = kind_arg(s.kind)
    )
}

fn schtasks() -> Command {
    let mut c = Command::new("schtasks");
    c.creation_flags(0x0800_0000);
    c
}

fn current_user() -> String {
    let dom = std::env::var("USERDOMAIN").unwrap_or_default();
    let usr = std::env::var("USERNAME").unwrap_or_default();
    if dom.is_empty() {
        usr
    } else {
        format!("{}\\{}", dom, usr)
    }
}

/// (Re)create the tasks for `def` and remove tasks of schedules that no longer exist.
pub fn install(def: &BackupDefinition) -> Result<usize> {
    remove(&def.id)?;
    let exe = std::env::current_exe()?.to_string_lossy().to_string();
    let mut n = 0;
    for s in def.schedules.iter().filter(|s| s.enabled) {
        if s.frequency == Frequency::Weekly && !s.weekdays.iter().any(|&b| b) {
            bail!("A weekly schedule needs at least one day selected");
        }
        let xml = build_xml(def, s, &exe, &current_user());
        let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
        for u in xml.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let tmp = std::env::temp_dir().join(format!("mnemosyne-task-{}.xml", s.id));
        std::fs::write(&tmp, bytes)?;
        let out = schtasks()
            .args(["/Create", "/TN", &task_name(&def.id, &s.id), "/XML"])
            .arg(&tmp)
            .arg("/F")
            .output()
            .context("running schtasks")?;
        let _ = std::fs::remove_file(&tmp);
        if !out.status.success() {
            bail!(
                "Windows Task Scheduler rejected the schedule: {}{}",
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        n += 1;
    }
    Ok(n)
}

/// Names of all Mnemosyne tasks currently registered.
pub fn list_tasks() -> Vec<String> {
    let out = match schtasks().args(["/Query", "/FO", "CSV", "/NH"]).output() {
        Ok(o) => o,
        Err(_) => return vec![],
    };
    let prefix = format!("\\{}\\", FOLDER).to_lowercase();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"').and_then(|r| r.split('"').next()).map(|s| s.to_string()))
        .filter(|n| n.to_lowercase().starts_with(&prefix))
        .collect()
}

pub fn remove(def_id: &str) -> Result<()> {
    let prefix = format!("\\{}\\{}_", FOLDER, def_id).to_lowercase();
    for t in list_tasks() {
        if t.to_lowercase().starts_with(&prefix) {
            let _ = schtasks().args(["/Delete", "/TN", &t, "/F"]).output();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::JobKind;

    #[test]
    fn xml_contains_trigger_and_command() {
        let mut d = BackupDefinition::new(JobKind::DiskImage);
        d.name = "A & B".into();
        let mut s = Schedule::new(BackupKind::Differential, Frequency::Weekly);
        s.start_date = "2026-01-01".into();
        s.weekdays = [true, false, false, false, false, false, false];
        let x = build_xml(&d, &s, "C:\\Program Files\\Mnemosyne\\mnemosyne.exe", "PC\\me");
        assert!(x.contains("<Monday/>"));
        assert!(x.contains("--kind diff"));
        assert!(x.contains("A &amp; B"));
        assert!(x.contains("2026-01-01T22:00:00"));
    }
}
