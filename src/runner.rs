//! Executes a `BackupDefinition`: picks the destination and parent backup, runs the
//! engine, applies retention and records the result.

use crate::catalog::{self, BackupFile};
use crate::definition::*;
use crate::disk::{self, Disk};
use crate::filebackup::{self, FileRequest, FILE_EXT};
use crate::imaging::{self, DiskPlan, ImageRequest, IMAGE_EXT};
use crate::jobs::Progress;
use crate::model::*;
use crate::retention;
use crate::source::{DiskSourceSpec, DiskProvider};
use crate::util;
use anyhow::{anyhow, bail, Result};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Pick the first usable destination folder (primary, then alternatives in order).
pub fn resolve_destination(def: &BackupDefinition, progress: &Progress) -> Result<PathBuf> {
    let mut candidates = vec![def.destination.clone()];
    candidates.extend(def.alt_destinations.iter().cloned());
    for (i, c) in candidates.iter().enumerate() {
        let c = c.trim();
        if c.is_empty() {
            continue;
        }
        let p = PathBuf::from(c);
        if std::fs::create_dir_all(&p).is_ok() && is_writable(&p) {
            if i > 0 {
                progress.warn(format!("Primary destination unavailable; using alternative location {}", c));
            }
            return Ok(p);
        }
        progress.warn(format!("Destination not available: {}", c));
    }
    bail!("No backup destination is available")
}

fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".mnemosyne-write-test-{}", util::new_id()));
    match std::fs::write(&probe, b"x") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn unique_path(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{}.{}", base, ext));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{}-{}.{}", base, n, ext));
        n += 1;
    }
    p
}

/// Choose the parent for a differential/incremental backup, or `None` to fall back to a full backup.
pub fn choose_parent(existing: &[BackupFile], signature: &str, kind: BackupKind, is_image: bool) -> Option<BackupFile> {
    let mut mine: Vec<&BackupFile> = existing
        .iter()
        .filter(|f| f.is_image == is_image && f.signature == signature)
        .collect();
    mine.sort_by_key(|f| f.created);
    match kind {
        BackupKind::Full => None,
        BackupKind::Differential => mine.iter().rev().find(|f| f.kind == BackupKind::Full).map(|f| (*f).clone()),
        BackupKind::Incremental => {
            let latest = mine.last()?;
            // The chain must be complete to be usable.
            let ok = if is_image {
                imaging::open_chain(&latest.path).is_ok()
            } else {
                filebackup::open_chain(&latest.path).is_ok()
            };
            ok.then(|| (*latest).clone())
        }
    }
}

fn run_command(cmd: &str, progress: &Progress) -> Result<()> {
    if cmd.trim().is_empty() {
        return Ok(());
    }
    progress.info(format!("Running: {}", cmd));
    let st = std::process::Command::new("cmd")
        .args(["/C", cmd])
        .creation_flags(0x0800_0000)
        .status()?;
    if !st.success() {
        bail!("command exited with {}", st);
    }
    Ok(())
}

pub fn find_disk<'a>(disks: &'a [Disk], sel: &DiskSelection) -> Option<&'a Disk> {
    disks
        .iter()
        .find(|d| !sel.disk_id.is_empty() && d.info.disk_id == sel.disk_id)
        .or_else(|| disks.iter().find(|d| d.info.number == sel.disk_number && sel.disk_id.is_empty()))
}

pub fn source_spec(disk: &Disk, sel: &DiskSelection, use_vss: bool) -> Result<DiskSourceSpec> {
    let mut parts = Vec::new();
    for k in &sel.partitions {
        let p = disk
            .partitions
            .iter()
            .find(|p| p.offset == k.offset && p.length == k.length)
            .ok_or_else(|| anyhow!("A selected partition (offset {}) no longer exists on Disk {}", k.offset, disk.info.number))?;
        parts.push(p.clone());
    }
    if parts.is_empty() {
        bail!("No partitions selected on Disk {}", disk.info.number);
    }
    Ok(DiskSourceSpec {
        disk: disk.info.clone(),
        device: disk::physical_path(disk.info.number),
        partitions: parts,
        use_vss,
        with_table: true,
    })
}

pub fn signature_for_spec(spec: &DiskSourceSpec) -> String {
    let mut offs: Vec<u64> = spec.partitions.iter().map(|p| p.offset).collect();
    offs.sort();
    format!("{}|{:?}", spec.disk.disk_id, offs)
}

/// Run a definition. `kind_override` is the backup type requested by a schedule.
pub fn run_definition(def: &BackupDefinition, kind_override: Option<BackupKind>, progress: &Arc<Progress>) -> Result<String> {
    progress.info(format!("Starting '{}' ({})", def.display_name(), def.kind.label()));
    let result = run_inner(def, kind_override, progress);
    let mut d = def.clone();
    d.last_run = Some(util::now_unix());
    d.last_status = Some(match &result {
        Ok(_) => if progress.has_warnings() { "Completed with warnings".into() } else { "Success".into() },
        Err(e) => format!("Failed: {}", e),
    });
    // Do not clobber a definition that was edited meanwhile: only update the bookkeeping fields.
    if let Some(mut cur) = find_definition(&def.id) {
        cur.last_run = d.last_run;
        cur.last_status = d.last_status.clone();
        let _ = save_definition(&cur);
    }
    let post = run_command(&def.options.run_after, progress);
    if let Err(e) = post {
        progress.warn(format!("Post-backup command failed: {}", e));
    }
    result
}

fn run_inner(def: &BackupDefinition, kind_override: Option<BackupKind>, progress: &Arc<Progress>) -> Result<String> {
    run_command(&def.options.run_before, progress).map_err(|e| anyhow!("pre-backup command failed: {}", e))?;
    match def.kind {
        JobKind::DiskImage => run_images(def, kind_override.unwrap_or(BackupKind::Full), progress),
        JobKind::FileBackup => run_files(def, kind_override.unwrap_or(BackupKind::Full), progress),
        JobKind::Clone => run_clone(def, progress),
    }
}

fn run_images(def: &BackupDefinition, kind: BackupKind, progress: &Arc<Progress>) -> Result<String> {
    let dest = resolve_destination(def, progress)?;
    let disks = disk::enumerate_disks();
    if def.disks.is_empty() {
        bail!("The definition has no disks selected");
    }
    let multi = def.disks.len() > 1;
    let mut written = Vec::new();
    for sel in &def.disks {
        let d = find_disk(&disks, sel).ok_or_else(|| anyhow!("Disk '{}' ({}) was not found", sel.model, sel.disk_id))?;
        let spec = source_spec(d, sel, def.options.use_vss)?;
        let sig = signature_for_spec(&spec);
        let existing = catalog::scan_dir(&dest);

        if def.retention.purge_before {
            retention::apply(&dest, &def.retention, true, Some(&sig), None, progress);
        }

        let parent = choose_parent(&existing, &sig, kind, true);
        let (actual, parent_path) = match (&parent, kind) {
            (None, BackupKind::Full) => (BackupKind::Full, None),
            (None, k) => {
                progress.warn(format!(
                    "No usable previous backup found for a {} image of Disk {}; creating a Full image instead",
                    k.label().to_lowercase(),
                    d.info.number
                ));
                (BackupKind::Full, None)
            }
            (Some(p), k) => (k, Some(p.path.clone())),
        };
        let base = expand_name(&def.file_name, actual, &def.display_name(), Some(d.info.number), multi);
        let dest_file = unique_path(&dest, &base, IMAGE_EXT);
        let req = ImageRequest {
            source: spec,
            dest_file,
            kind: actual,
            parent: parent_path,
            definition_id: Some(def.id.clone()),
            definition_name: Some(def.display_name()),
            comment: def.options.comment.clone(),
            compression: def.options.compression,
            verify: def.options.verify_after,
        };
        let out = imaging::create_image(&req, progress)?;
        written.push(out.clone());
        if !def.retention.purge_before {
            let cur = catalog::probe(&out);
            retention::apply(&dest, &def.retention, true, Some(&sig), cur.as_ref(), progress);
        }
    }
    Ok(format!(
        "Created {} image file(s): {}",
        written.len(),
        written.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string()).collect::<Vec<_>>().join(", ")
    ))
}

fn run_files(def: &BackupDefinition, kind: BackupKind, progress: &Arc<Progress>) -> Result<String> {
    let dest = resolve_destination(def, progress)?;
    if def.sources.is_empty() {
        bail!("The definition has no source folders");
    }
    let mut srcs = def.sources.clone();
    srcs.sort();
    let sig = srcs.join("|").to_lowercase();
    let existing = catalog::scan_dir(&dest);
    if def.retention.purge_before {
        retention::apply(&dest, &def.retention, false, Some(&sig), None, progress);
    }
    let parent = choose_parent(&existing, &sig, kind, false);
    let (actual, parent_path) = match (&parent, kind) {
        (None, BackupKind::Full) => (BackupKind::Full, None),
        (None, k) => {
            progress.warn(format!("No usable previous backup found for a {} backup; creating a Full backup instead", k.label().to_lowercase()));
            (BackupKind::Full, None)
        }
        (Some(p), k) => (k, Some(p.path.clone())),
    };
    let base = expand_name(&def.file_name, actual, &def.display_name(), None, false);
    let dest_file = unique_path(&dest, &base, FILE_EXT);
    let req = FileRequest {
        sources: def.sources.clone(),
        include: def.include.clone(),
        exclude: def.exclude.clone(),
        dest_file,
        kind: actual,
        parent: parent_path,
        definition_id: Some(def.id.clone()),
        definition_name: Some(def.display_name()),
        comment: def.options.comment.clone(),
        compression: def.options.compression,
        verify: def.options.verify_after,
    };
    let out = filebackup::create_file_backup(&req, progress)?;
    if !def.retention.purge_before {
        let cur = catalog::probe(&out);
        retention::apply(&dest, &def.retention, false, Some(&sig), cur.as_ref(), progress);
    }
    Ok(format!("Created {}", out.file_name().unwrap_or_default().to_string_lossy()))
}

fn run_clone(def: &BackupDefinition, progress: &Arc<Progress>) -> Result<String> {
    let plan = def.clone.as_ref().ok_or_else(|| anyhow!("The clone definition has no target"))?;
    let sel = def.disks.first().ok_or_else(|| anyhow!("The clone definition has no source disk"))?;
    let disks = disk::enumerate_disks();
    let src = find_disk(&disks, sel).ok_or_else(|| anyhow!("Source disk '{}' was not found", sel.model))?;
    let tgt = disks
        .iter()
        .find(|d| d.info.number == plan.target_disk_number && d.info.size == plan.target_disk_size)
        .ok_or_else(|| anyhow!("The target disk ({}) was not found or has changed", plan.target_model))?;
    if tgt.info.disk_id == src.info.disk_id {
        bail!("Source and target disk have the same identity");
    }
    let mut spec = source_spec(src, sel, def.options.use_vss)?;
    spec.partitions.sort_by_key(|p| p.offset);
    let mut listing = spec.clone();
    listing.use_vss = false;
    let provider = DiskProvider::open(&listing, None)?;
    use crate::source::BlockSource;
    let streams = provider.streams().to_vec();
    drop(provider);
    let mut parts = Vec::new();
    for cp in &plan.parts {
        let idx = streams
            .iter()
            .position(|s| s.role == StreamRole::Partition && s.offset == cp.src_offset && s.length == cp.src_length)
            .ok_or_else(|| anyhow!("Partition at {} is missing from the source", cp.src_offset))?;
        let mut pi = streams[idx].part.clone().unwrap_or_default();
        pi.offset = cp.dst_offset;
        pi.length = cp.dst_length;
        parts.push((idx, pi));
    }
    let dp = DiskPlan { number: tgt.info.number, parts, keep: plan.keep.clone(), extend_filesystems: plan.extend_filesystems };
    imaging::clone_disk(&spec, &dp, progress)
}
