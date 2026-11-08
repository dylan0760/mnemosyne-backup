//! File and folder backups (`.mnbak`): a standard ZIP archive with a JSON manifest.
//!
//! The manifest lists the complete file state at backup time. Files unchanged since the
//! parent backup are flagged `stored: false` and are resolved through the parent chain.

use crate::jobs::Progress;
use crate::model::*;
use crate::util::{self, wildcard_match};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const FILE_EXT: &str = "mnbak";
const MANIFEST: &str = "mnemosyne-manifest.json";
const FORMAT_VERSION: u32 = 1;

pub struct FileRequest {
    pub sources: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub dest_file: PathBuf,
    pub kind: BackupKind,
    pub parent: Option<PathBuf>,
    pub definition_id: Option<String>,
    pub definition_name: Option<String>,
    pub comment: String,
    pub compression: Compression,
    pub verify: bool,
}

pub fn read_meta(path: &Path) -> Result<FileBackupMeta> {
    let f = File::open(path)?;
    let mut z = ZipArchive::new(f).context("not a valid backup archive")?;
    let mut e = z.by_name(MANIFEST).context("manifest missing")?;
    let mut buf = Vec::new();
    e.read_to_end(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}

fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn excluded(path: &Path, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let full = path.to_string_lossy();
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    patterns.iter().any(|p| {
        let p = p.trim();
        !p.is_empty() && (wildcard_match(p, &name) || wildcard_match(p, &full))
    })
}

fn included(path: &Path, patterns: &[String]) -> bool {
    let pats: Vec<&String> = patterns.iter().filter(|p| !p.trim().is_empty()).collect();
    if pats.is_empty() {
        return true;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    pats.iter().any(|p| wildcard_match(p, &name))
}

struct Found {
    path: String,
    size: u64,
    mtime: i64,
    is_dir: bool,
}

fn scan(req: &FileRequest, progress: &Progress) -> Result<Vec<Found>> {
    let mut out = Vec::new();
    for src in &req.sources {
        let root = Path::new(src);
        if !root.exists() {
            progress.warn(format!("Source not found, skipped: {}", src));
            continue;
        }
        let walker = walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !excluded(e.path(), &req.exclude));
        for ent in walker {
            progress.check()?;
            let ent = match ent {
                Ok(e) => e,
                Err(e) => {
                    progress.warn(format!("Cannot read {}: {}", e.path().map(|p| p.display().to_string()).unwrap_or_default(), e));
                    continue;
                }
            };
            let md = match ent.metadata() {
                Ok(m) => m,
                Err(e) => {
                    progress.warn(format!("Cannot read {}: {}", ent.path().display(), e));
                    continue;
                }
            };
            if md.is_dir() {
                out.push(Found {
                    path: ent.path().to_string_lossy().to_string(),
                    size: 0,
                    mtime: mtime_of(&md),
                    is_dir: true,
                });
            } else if md.is_file() && included(ent.path(), &req.include) {
                out.push(Found {
                    path: ent.path().to_string_lossy().to_string(),
                    size: md.len(),
                    mtime: mtime_of(&md),
                    is_dir: false,
                });
            }
        }
    }
    Ok(out)
}

pub fn create_file_backup(req: &FileRequest, progress: &Arc<Progress>) -> Result<PathBuf> {
    let parent_meta = match (req.kind, &req.parent) {
        (BackupKind::Full, _) => None,
        (_, Some(p)) => Some((p.clone(), read_meta(p)?)),
        (_, None) => bail!("a {} backup needs a parent backup", req.kind.label()),
    };
    let prev: HashMap<String, (u64, i64)> = parent_meta
        .as_ref()
        .map(|(_, m)| {
            m.entries
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| (e.path.to_lowercase(), (e.size, e.mtime)))
                .collect()
        })
        .unwrap_or_default();

    progress.set_phase("Scanning files");
    let found = scan(req, progress)?;
    let to_store: u64 = found
        .iter()
        .filter(|f| !f.is_dir)
        .filter(|f| prev.get(&f.path.to_lowercase()) != Some(&(f.size, f.mtime)))
        .map(|f| f.size)
        .sum();
    progress.reset_counters();
    progress.set_total(to_store.max(1));

    let tmp = req.dest_file.with_extension(format!("{}.tmp", FILE_EXT));
    if let Some(d) = tmp.parent() {
        std::fs::create_dir_all(d)?;
    }
    let out = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let mut zw = ZipWriter::new(std::io::BufWriter::with_capacity(1 << 20, out));
    let method = if req.compression == Compression::None {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    let opts = SimpleFileOptions::default()
        .compression_method(method)
        .compression_level(req.compression.level().map(|l| l as i64))
        .large_file(true);

    let result = (|| -> Result<Vec<FileEntry>> {
        progress.set_phase("Backing up files");
        let mut entries = Vec::with_capacity(found.len());
        let mut buf = vec![0u8; 1 << 20];
        let mut n = 0u64;
        for f in &found {
            progress.check()?;
            n += 1;
            let entry_name = format!("data/{:08}", n);
            if f.is_dir {
                entries.push(FileEntry { path: f.path.clone(), entry: String::new(), size: 0, mtime: f.mtime, stored: false, is_dir: true });
                continue;
            }
            if prev.get(&f.path.to_lowercase()) == Some(&(f.size, f.mtime)) {
                entries.push(FileEntry { path: f.path.clone(), entry: String::new(), size: f.size, mtime: f.mtime, stored: false, is_dir: false });
                continue;
            }
            let mut src = match File::open(&f.path) {
                Ok(s) => s,
                Err(e) => {
                    progress.warn(format!("Skipped (cannot open) {}: {}", f.path, e));
                    continue;
                }
            };
            zw.start_file(&entry_name, opts)?;
            let mut copied = 0u64;
            loop {
                progress.check()?;
                let r = match src.read(&mut buf) {
                    Ok(r) => r,
                    Err(e) => {
                        progress.warn(format!("Read error in {}: {}", f.path, e));
                        break;
                    }
                };
                if r == 0 {
                    break;
                }
                zw.write_all(&buf[..r])?;
                copied += r as u64;
                progress.add(r as u64);
            }
            entries.push(FileEntry { path: f.path.clone(), entry: entry_name, size: copied, mtime: f.mtime, stored: true, is_dir: false });
        }
        Ok(entries)
    })();

    let entries = match result {
        Ok(e) => e,
        Err(e) => {
            drop(zw);
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };

    let (set_id, parent_id, parent_file) = match &parent_meta {
        Some((p, m)) => (
            m.set_id.clone(),
            Some(m.image_id.clone()),
            p.file_name().map(|n| n.to_string_lossy().to_string()),
        ),
        None => (util::new_id(), None, None),
    };
    let meta = FileBackupMeta {
        format_version: FORMAT_VERSION,
        image_id: util::new_id(),
        set_id,
        kind: req.kind,
        parent_id,
        parent_file,
        created: util::now_unix(),
        program: format!("{} {}", util::APP_NAME, util::APP_VERSION),
        definition_id: req.definition_id.clone(),
        definition_name: req.definition_name.clone(),
        comment: req.comment.clone(),
        sources: req.sources.clone(),
        include: req.include.clone(),
        exclude: req.exclude.clone(),
        entries,
    };
    let json = serde_json::to_vec(&meta)?;
    zw.start_file(MANIFEST, SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))?;
    zw.write_all(&json)?;
    let mut inner = zw.finish()?;
    inner.flush()?;
    drop(inner);
    if req.dest_file.exists() {
        let _ = std::fs::remove_file(&tmp);
        bail!("{} already exists", req.dest_file.display());
    }
    std::fs::rename(&tmp, &req.dest_file)?;
    let stored = meta.entries.iter().filter(|e| e.stored).count();
    progress.info(format!(
        "Backup written: {} ({} of {} files stored)",
        req.dest_file.display(),
        stored,
        meta.entries.iter().filter(|e| !e.is_dir).count()
    ));
    if req.verify {
        verify_file_backup(&req.dest_file, progress)?;
    }
    Ok(req.dest_file.clone())
}

pub fn find_parent(child: &Path, meta: &FileBackupMeta) -> Result<PathBuf> {
    let dir = child.parent().unwrap_or_else(|| Path::new("."));
    let want = meta.parent_id.clone().ok_or_else(|| anyhow!("backup has no parent"))?;
    if let Some(n) = &meta.parent_file {
        let p = dir.join(n);
        if read_meta(&p).map(|m| m.image_id == want).unwrap_or(false) {
            return Ok(p);
        }
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == FILE_EXT).unwrap_or(false)
                && read_meta(&p).map(|m| m.image_id == want).unwrap_or(false)
            {
                return Ok(p);
            }
        }
    }
    bail!(
        "A required earlier backup is missing: {} (id {})",
        meta.parent_file.clone().unwrap_or_default(),
        want
    )
}

/// The selected backup followed by its ancestors, newest first.
pub fn open_chain(path: &Path) -> Result<Vec<(PathBuf, FileBackupMeta)>> {
    let mut chain = vec![(path.to_path_buf(), read_meta(path)?)];
    loop {
        let (p, m) = chain.last().unwrap();
        if m.kind == BackupKind::Full || m.parent_id.is_none() {
            break;
        }
        let pp = find_parent(p, m)?;
        let pm = read_meta(&pp)?;
        chain.push((pp, pm));
    }
    Ok(chain)
}

pub fn verify_file_backup(path: &Path, progress: &Arc<Progress>) -> Result<String> {
    progress.set_phase("Verifying backup");
    let chain = open_chain(path)?;
    let total: u64 = chain
        .iter()
        .map(|(_, m)| m.entries.iter().filter(|e| e.stored).map(|e| e.size).sum::<u64>())
        .sum();
    progress.reset_counters();
    progress.set_total(total.max(1));
    let mut buf = vec![0u8; 1 << 20];
    let mut files = 0u64;
    for (p, _) in &chain {
        let mut z = ZipArchive::new(File::open(p)?)?;
        for i in 0..z.len() {
            progress.check()?;
            let mut e = z.by_index(i)?;
            if e.name().map(|n| n == MANIFEST).unwrap_or(false) {
                continue;
            }
            loop {
                let n = e.read(&mut buf).with_context(|| format!("verification failed in {}", p.display()))?;
                if n == 0 {
                    break;
                }
                progress.add(n as u64);
            }
            files += 1;
        }
    }
    let msg = format!("Verified {} stored file(s) in {} archive(s): no errors", files, chain.len());
    progress.info(&msg);
    Ok(msg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overwrite {
    Always,
    Never,
    IfNewer,
}

/// Where `orig` ends up when restoring into an alternative folder.
pub fn relocate(root: &Path, orig: &str) -> PathBuf {
    let mut rel = orig.replace(':', "");
    while rel.starts_with('\\') || rel.starts_with('/') {
        rel.remove(0);
    }
    root.join(rel.replace('/', "\\"))
}

pub fn restore_files(
    path: &Path,
    selection: Option<&[String]>,
    dest_root: Option<&Path>,
    overwrite: Overwrite,
    progress: &Arc<Progress>,
) -> Result<String> {
    progress.set_phase("Reading backup set");
    let chain = open_chain(path)?;
    let top = &chain[0].1;
    let lookups: Vec<HashMap<String, &FileEntry>> = chain
        .iter()
        .map(|(_, m)| m.entries.iter().filter(|e| e.stored).map(|e| (e.path.to_lowercase(), e)).collect())
        .collect();
    let wanted = |p: &str| -> bool {
        match selection {
            None => true,
            Some(sel) => {
                let pl = p.to_lowercase();
                sel.iter().any(|s| {
                    let sl = s.to_lowercase();
                    pl == sl || pl.starts_with(&format!("{}\\", sl.trim_end_matches('\\')))
                })
            }
        }
    };
    let todo: Vec<&FileEntry> = top.entries.iter().filter(|e| wanted(&e.path)).collect();
    let total: u64 = todo.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
    progress.reset_counters();
    progress.set_total(total.max(1));
    progress.set_phase("Restoring files");

    let mut archives: Vec<Option<ZipArchive<File>>> = chain.iter().map(|_| None).collect();
    let (mut restored, mut skipped, mut failed) = (0u64, 0u64, 0u64);
    let mut buf = vec![0u8; 1 << 20];
    for e in todo {
        progress.check()?;
        let target = match dest_root {
            Some(r) => relocate(r, &e.path),
            None => PathBuf::from(&e.path),
        };
        if e.is_dir {
            let _ = std::fs::create_dir_all(&target);
            continue;
        }
        if target.exists() {
            let skip = match overwrite {
                Overwrite::Always => false,
                Overwrite::Never => true,
                Overwrite::IfNewer => std::fs::metadata(&target).map(|m| mtime_of(&m) >= e.mtime).unwrap_or(false),
            };
            if skip {
                skipped += 1;
                progress.add(e.size);
                continue;
            }
        }
        let key = e.path.to_lowercase();
        let Some((ci, se)) = lookups.iter().enumerate().find_map(|(i, m)| m.get(&key).map(|se| (i, *se))) else {
            progress.warn(format!("No stored data found for {}", e.path));
            failed += 1;
            continue;
        };
        if archives[ci].is_none() {
            archives[ci] = Some(ZipArchive::new(File::open(&chain[ci].0)?)?);
        }
        let z = archives[ci].as_mut().unwrap();
        let r = (|| -> Result<()> {
            let mut src = z.by_name(&se.entry)?;
            if let Some(d) = target.parent() {
                std::fs::create_dir_all(d)?;
            }
            let mut out = File::create(&target)?;
            loop {
                let n = src.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                progress.add(n as u64);
            }
            let _ = out.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(e.mtime.max(0) as u64));
            Ok(())
        })();
        match r {
            Ok(()) => restored += 1,
            Err(err) => {
                progress.warn(format!("Failed to restore {}: {}", target.display(), err));
                failed += 1;
            }
        }
    }
    Ok(format!("Restored {} file(s), skipped {}, failed {}", restored, skipped, failed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocate_paths() {
        let p = relocate(Path::new("D:\\out"), "C:\\Users\\a\\b.txt");
        assert_eq!(p, PathBuf::from("D:\\out\\C\\Users\\a\\b.txt"));
    }

    #[test]
    fn filters() {
        assert!(excluded(Path::new("C:\\x\\a.tmp"), &["*.tmp".into()]));
        assert!(!excluded(Path::new("C:\\x\\a.txt"), &["*.tmp".into()]));
        assert!(included(Path::new("a.doc"), &[]));
        assert!(!included(Path::new("a.txt"), &["*.doc".into()]));
    }
}
