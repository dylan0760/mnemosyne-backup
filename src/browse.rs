//! "Browse image": present the partitions of an image as read-only drives in Explorer by
//! writing them to a dynamic VHD with a fresh GPT and attaching it with Windows.

use crate::gpt;
use crate::imaging::{copy_streams, ImageProvider, PlanItem};
use crate::jobs::Progress;
use crate::model::StreamRole;
use crate::source::BlockSource;
use crate::util;
use crate::vhd::DynamicVhd;
use crate::diskio::TargetWriter;
use anyhow::{bail, Context, Result};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn mount_dir() -> PathBuf {
    util::sub_dir("mounted")
}

fn ps(script: &str) -> Result<String> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .context("starting powershell")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn ps_quote(p: &Path) -> String {
    p.to_string_lossy().replace('\'', "''")
}

/// Build a VHD with the selected partitions (all by default) and attach it read-only.
/// Returns the VHD path and the drive letters Windows assigned.
pub fn mount(image: &Path, only: Option<&[u64]>, progress: &Arc<Progress>) -> Result<(PathBuf, Vec<String>)> {
    progress.set_phase("Reading image set");
    let mut src = ImageProvider::open(image)?;
    let streams = src.streams().to_vec();
    let chosen: Vec<usize> = streams
        .iter()
        .enumerate()
        .filter(|(_, s)| s.role == StreamRole::Partition && only.map(|o| o.contains(&s.offset)).unwrap_or(true))
        .map(|(i, _)| i)
        .collect();
    if chosen.is_empty() {
        bail!("No partitions selected");
    }
    let first_ok = 34 * 512;
    let end = chosen.iter().map(|&i| streams[i].offset + streams[i].length).max().unwrap();
    let size = ((end + (2 << 20)) + (1 << 20) - 1) / (1 << 20) * (1 << 20);
    let mut items = Vec::new();
    let mut parts = Vec::new();
    for &i in &chosen {
        let s = &streams[i];
        if s.offset < first_ok {
            bail!("A partition starts too close to the beginning of the disk to be mounted");
        }
        items.push(PlanItem { stream: i, target_offset: s.offset });
        let p = s.part.clone().unwrap_or_default();
        parts.push(gpt::GptPart {
            offset: s.offset,
            length: s.length,
            type_guid: gpt::type_or_basic(gpt::BASIC_DATA),
            name: if p.label.is_empty() { format!("Partition {}", p.number) } else { p.label.clone() },
        });
    }
    let vhd_path = mount_dir().join(format!(
        "{}-{}.vhd",
        image.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        &util::new_id()[..6]
    ));
    let total: u64 = items.iter().map(|it| streams[it.stream].length).sum();
    progress.reset_counters();
    progress.set_total(total.max(1));
    progress.set_phase("Preparing virtual disk");
    let r = (|| -> Result<()> {
        let mut vhd = DynamicVhd::create(&vhd_path, size)?;
        copy_streams(&mut src, &items, &mut vhd, progress)?;
        let (head, (toff, tail)) = gpt::build(size, &parts);
        vhd.write_at(0, &head)?;
        vhd.write_at(toff, &tail)?;
        vhd.finish()
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&vhd_path);
        return Err(e);
    }
    progress.set_phase("Attaching virtual disk");
    let script = format!(
        "$ErrorActionPreference='Stop'; $i = Mount-DiskImage -ImagePath '{p}' -Access ReadOnly -PassThru; \
         Start-Sleep -Seconds 2; $n = ($i | Get-Disk).Number; \
         Get-Partition -DiskNumber $n | Where-Object {{ $_.DriveLetter }} | ForEach-Object {{ [string]$_.DriveLetter + ':' }}",
        p = ps_quote(&vhd_path)
    );
    let out = match ps(&script) {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_file(&vhd_path);
            return Err(e.context("Windows could not attach the virtual disk"));
        }
    };
    let letters: Vec<String> = out.lines().map(|l| l.trim().to_string()).filter(|l| l.len() == 2).collect();
    if letters.is_empty() {
        progress.warn("The image was attached but Windows did not assign drive letters. Use Disk Management to assign one.");
    }
    Ok((vhd_path, letters))
}

pub fn detach(vhd: &Path) -> Result<()> {
    let _ = ps(&format!("Dismount-DiskImage -ImagePath '{}' | Out-Null", ps_quote(vhd)));
    std::fs::remove_file(vhd).with_context(|| format!("removing {}", vhd.display()))?;
    Ok(())
}

pub fn mounted() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(mount_dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("vhd")).unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn open_in_explorer(path: &str) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}
