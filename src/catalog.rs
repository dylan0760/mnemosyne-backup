//! Discovery of existing backups in folders.

use crate::filebackup::{self, FILE_EXT};
use crate::image;
use crate::imaging::IMAGE_EXT;
use crate::model::BackupKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct BackupFile {
    pub path: PathBuf,
    pub is_image: bool,
    pub kind: BackupKind,
    pub set_id: String,
    pub image_id: String,
    pub parent_id: Option<String>,
    pub created: i64,
    pub size: u64,
    pub definition_id: Option<String>,
    pub definition_name: Option<String>,
    pub comment: String,
    /// Image: disk id; file backup: sorted sources.
    pub signature: String,
    pub summary: String,
    pub partition_offsets: Vec<u64>,
}

impl BackupFile {
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    }
}

pub fn probe(path: &Path) -> Option<BackupFile> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    let size = std::fs::metadata(path).ok()?.len();
    if ext == IMAGE_EXT {
        let m = image::read_meta(path).ok()?;
        let mut offsets: Vec<u64> = m.partitions().map(|p| p.offset).collect();
        offsets.sort();
        let parts: Vec<String> = m
            .partitions()
            .map(|p| {
                let pi = p.part.as_ref();
                let name = pi
                    .and_then(|x| x.letter.clone())
                    .or_else(|| pi.map(|x| x.type_name.clone()))
                    .unwrap_or_default();
                format!("{} ({})", name, crate::util::human_size(p.length))
            })
            .collect();
        Some(BackupFile {
            path: path.to_path_buf(),
            is_image: true,
            kind: m.kind,
            set_id: m.set_id,
            image_id: m.image_id,
            parent_id: m.parent_id,
            created: m.created,
            size,
            definition_id: m.definition_id,
            definition_name: m.definition_name,
            comment: m.comment,
            signature: format!("{}|{:?}", m.disk.disk_id, offsets),
            summary: format!("Disk {} [{}]: {}", m.disk.number, m.disk.model, parts.join(", ")),
            partition_offsets: offsets,
        })
    } else if ext == FILE_EXT {
        let m = filebackup::read_meta(path).ok()?;
        let files = m.entries.iter().filter(|e| !e.is_dir).count();
        let bytes: u64 = m.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
        let mut srcs = m.sources.clone();
        srcs.sort();
        Some(BackupFile {
            path: path.to_path_buf(),
            is_image: false,
            kind: m.kind,
            set_id: m.set_id,
            image_id: m.image_id,
            parent_id: m.parent_id,
            created: m.created,
            size,
            definition_id: m.definition_id,
            definition_name: m.definition_name,
            comment: m.comment,
            signature: srcs.join("|").to_lowercase(),
            summary: format!("{} files, {} - {}", files, crate::util::human_size(bytes), m.sources.join("; ")),
            partition_offsets: vec![],
        })
    } else {
        None
    }
}

pub fn scan_dir(dir: &Path) -> Vec<BackupFile> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                if let Some(b) = probe(&p) {
                    out.push(b);
                }
            }
        }
    }
    out.sort_by_key(|b| b.created);
    out
}

pub fn scan_locations(dirs: &[String]) -> Vec<BackupFile> {
    let mut out = Vec::new();
    for d in dirs {
        out.extend(scan_dir(Path::new(d)));
    }
    out.sort_by(|a, b| b.created.cmp(&a.created));
    out
}

#[derive(Clone, Debug)]
pub struct BackupSet {
    pub set_id: String,
    /// Oldest first.
    pub files: Vec<BackupFile>,
}

impl BackupSet {
    pub fn newest(&self) -> i64 {
        self.files.iter().map(|f| f.created).max().unwrap_or(0)
    }
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

pub fn group_sets(files: &[BackupFile]) -> Vec<BackupSet> {
    let mut map: BTreeMap<String, Vec<BackupFile>> = BTreeMap::new();
    for f in files {
        map.entry(format!("{}:{}", f.is_image, f.set_id)).or_default().push(f.clone());
    }
    let mut sets: Vec<BackupSet> = map
        .into_iter()
        .map(|(_, mut v)| {
            v.sort_by_key(|f| f.created);
            BackupSet { set_id: v[0].set_id.clone(), files: v }
        })
        .collect();
    sets.sort_by(|a, b| b.newest().cmp(&a.newest()));
    sets
}
