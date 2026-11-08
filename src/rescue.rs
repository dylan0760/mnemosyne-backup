//! Rescue media: a console restore mode for booting from WinPE, and a builder that
//! assembles a WinPE image with this program using the Windows ADK (if installed).

use crate::catalog;
use crate::imaging;
use crate::jobs::Progress;
use crate::model::StreamRole;
use crate::source::BlockSource;
use crate::util;
use anyhow::{bail, Context, Result};
use std::io::{BufRead, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn adk_root() -> Option<PathBuf> {
    for base in [
        "C:\\Program Files (x86)\\Windows Kits\\10\\Assessment and Deployment Kit",
        "C:\\Program Files\\Windows Kits\\10\\Assessment and Deployment Kit",
    ] {
        let p = PathBuf::from(base);
        if p.join("Deployment Tools").join("DandISetEnv.bat").exists() {
            return Some(p);
        }
    }
    None
}

pub fn winpe_addon_installed() -> bool {
    adk_root()
        .map(|r| r.join("Windows Preinstallation Environment").join("amd64").join("en-us").join("winpe.wim").exists())
        .unwrap_or(false)
}

#[derive(Clone, Debug)]
pub enum RescueTarget {
    Iso(PathBuf),
    /// Drive letter such as `E:`; the drive is formatted by MakeWinPEMedia.
    Usb(String),
}

/// The `cmd` script that builds the media.
pub fn build_script(adk: &Path, exe: &Path, work: &Path, target: &RescueTarget) -> String {
    let make = match target {
        RescueTarget::Iso(p) => format!("MakeWinPEMedia /ISO \"{}\" \"{}\"", work.display(), p.display()),
        RescueTarget::Usb(d) => format!("echo Y| MakeWinPEMedia /UFD \"{}\" {}", work.display(), d),
    };
    format!(
        r#"@echo off
call "{adk}\Deployment Tools\DandISetEnv.bat"
if exist "{work}" rmdir /s /q "{work}"
copype amd64 "{work}" || exit /b 1
Dism /Mount-Image /ImageFile:"{work}\media\sources\boot.wim" /Index:1 /MountDir:"{work}\mount" || exit /b 1
mkdir "{work}\mount\Mnemosyne"
copy /y "{exe}" "{work}\mount\Mnemosyne\mnemosyne.exe" || (Dism /Unmount-Image /MountDir:"{work}\mount" /Discard & exit /b 1)
(
echo wpeinit
echo cd /d X:\Mnemosyne
echo mnemosyne.exe rescue
echo wpeutil reboot
) > "{work}\mount\Windows\System32\startnet.cmd"
Dism /Unmount-Image /MountDir:"{work}\mount" /Commit || exit /b 1
{make} || exit /b 1
"#,
        adk = adk.display(),
        work = work.display(),
        exe = exe.display(),
        make = make
    )
}

pub fn build(target: &RescueTarget, progress: &Arc<Progress>) -> Result<String> {
    if !util::is_elevated() {
        bail!("Creating rescue media requires administrator rights");
    }
    let adk = adk_root().context("The Windows Assessment and Deployment Kit (ADK) is not installed. Install the ADK and the 'Windows PE add-on' from Microsoft, then try again.")?;
    if !winpe_addon_installed() {
        bail!("The Windows PE add-on for the ADK is not installed.");
    }
    let exe = std::env::current_exe()?;
    let work = std::env::temp_dir().join(format!("mnemosyne-winpe-{}", util::new_id()));
    let script = build_script(&adk, &exe, &work, target);
    let script_path = std::env::temp_dir().join(format!("mnemosyne-rescue-{}.cmd", util::new_id()));
    std::fs::write(&script_path, script)?;
    progress.set_phase("Building Windows PE rescue media (this can take several minutes)");
    let out = std::process::Command::new("cmd")
        .arg("/C")
        .arg(&script_path)
        .creation_flags(0x0800_0000)
        .output()?;
    for l in String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).take(200) {
        progress.info(l.trim());
    }
    let _ = std::fs::remove_file(&script_path);
    let _ = std::fs::remove_dir_all(&work);
    if !out.status.success() {
        bail!("Building the rescue media failed (exit code {:?}). See the log for details.", out.status.code());
    }
    Ok(match target {
        RescueTarget::Iso(p) => format!("Rescue ISO created: {}", p.display()),
        RescueTarget::Usb(d) => format!("Rescue USB created on {}", d),
    })
}

fn prompt(msg: &str) -> String {
    print!("{}", msg);
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    s.trim().to_string()
}

/// Text-mode restore wizard used inside the rescue environment.
pub fn console_restore() -> Result<()> {
    println!("{} {} - Rescue restore", util::APP_NAME, util::APP_VERSION);
    println!();
    loop {
        println!("Disks:");
        for d in crate::disk::enumerate_disks() {
            println!("  {}", d.title());
            for p in &d.partitions {
                println!(
                    "      #{} {:>10} {:<12} {} {}",
                    p.number,
                    util::human_size(p.length),
                    p.fs,
                    p.letter.clone().unwrap_or_default(),
                    p.label
                );
            }
        }
        println!();
        let mut folder = prompt("Folder or drive that holds the backups (e.g. D:\\Backups), or Q to quit: ");
        if folder.eq_ignore_ascii_case("q") {
            return Ok(());
        }
        if folder.len() == 2 && folder.ends_with(':') {
            folder.push('\\');
        }
        let images: Vec<_> = catalog::scan_dir(Path::new(&folder)).into_iter().filter(|b| b.is_image).collect();
        if images.is_empty() {
            println!("No disk images found in {}", folder);
            continue;
        }
        for (i, b) in images.iter().enumerate() {
            println!("  [{}] {}  {}  {}  {}", i + 1, util::fmt_time(b.created), b.kind.label(), b.file_name(), b.summary);
        }
        let Ok(n) = prompt("Image number to restore: ").parse::<usize>() else { continue };
        let Some(img) = images.get(n.wrapping_sub(1)) else { continue };
        let Ok(target) = prompt("Target disk number (ALL DATA ON IT WILL BE ERASED): ").parse::<u32>() else { continue };

        let src = imaging::ImageProvider::open(&img.path)?;
        let offsets: Vec<u64> = src
            .streams()
            .iter()
            .filter(|s| s.role == StreamRole::Partition)
            .map(|s| s.offset)
            .collect();
        let mut plan = imaging::exact_plan(&src, target, &offsets);
        plan.extend_filesystems = false;
        println!("This will erase Disk {} and restore {} partition(s) from {}.", target, plan.parts.len(), img.file_name());
        if prompt("Type YES to continue: ") != "YES" {
            println!("Cancelled.");
            continue;
        }
        let progress = Progress::new(true);
        let p2 = progress.clone();
        let printer = std::thread::spawn(move || {
            while !p2.finished.load(std::sync::atomic::Ordering::Relaxed) {
                print!("\r  {:5.1}%  {}/s   ", p2.fraction() * 100.0, util::human_size(p2.speed() as u64));
                let _ = std::io::stdout().flush();
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        });
        drop(src);
        let r = imaging::restore_to_disk(&img.path, &plan, &progress);
        progress.finished.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = printer.join();
        println!();
        match r {
            Ok(m) => println!("{}", m),
            Err(e) => println!("Restore failed: {:#}", e),
        }
        if prompt("Restore another image? (y/N): ").to_lowercase() != "y" {
            return Ok(());
        }
    }
}
