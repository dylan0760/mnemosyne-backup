//! Shared data types used by the engine, the definition store and the UI.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum BackupKind {
    Full,
    Differential,
    Incremental,
}

impl BackupKind {
    pub fn label(self) -> &'static str {
        match self {
            BackupKind::Full => "Full",
            BackupKind::Differential => "Differential",
            BackupKind::Incremental => "Incremental",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            BackupKind::Full => "Full",
            BackupKind::Differential => "Diff",
            BackupKind::Incremental => "Inc",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compression {
    None,
    Medium,
    High,
}

impl Compression {
    pub fn label(self) -> &'static str {
        match self {
            Compression::None => "None",
            Compression::Medium => "Medium (recommended)",
            Compression::High => "High (slower)",
        }
    }
    pub fn level(self) -> Option<u32> {
        match self {
            Compression::None => None,
            Compression::Medium => Some(3),
            Compression::High => Some(9),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    DiskImage,
    FileBackup,
    Clone,
}

impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            JobKind::DiskImage => "Disk Image",
            JobKind::FileBackup => "File and Folder",
            JobKind::Clone => "Disk Clone",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartStyle {
    Mbr,
    Gpt,
    Raw,
}

impl PartStyle {
    pub fn label(self) -> &'static str {
        match self {
            PartStyle::Mbr => "MBR",
            PartStyle::Gpt => "GPT",
            PartStyle::Raw => "RAW",
        }
    }
}

/// Description of a physical (or file-backed) disk as stored in an image.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DiskInfo {
    pub number: u32,
    pub model: String,
    pub size: u64,
    pub sector_size: u32,
    pub style: Option<PartStyle>,
    /// MBR signature (hex) or GPT disk GUID.
    pub disk_id: String,
}

/// Description of one partition (stored in images and used by the layout editor).
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct PartInfo {
    /// 1-based order within the disk's partition table.
    pub number: u32,
    pub offset: u64,
    pub length: u64,
    pub fs: String,
    pub label: String,
    pub letter: Option<String>,
    pub type_name: String,
    /// GPT type GUID or MBR type byte as hex.
    pub type_id: String,
    /// GPT partition GUID (empty for MBR).
    pub part_guid: String,
    pub gpt_attributes: u64,
    pub gpt_name: String,
    pub boot_indicator: bool,
    pub is_system: bool,
    pub used: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamRole {
    DiskHead,
    Partition,
    DiskTail,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamMeta {
    pub role: StreamRole,
    pub offset: u64,
    pub length: u64,
    pub block_count: u64,
    /// Index of the first block entry of this stream in the image's block index.
    pub first_entry: u64,
    pub part: Option<PartInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageMeta {
    pub format_version: u32,
    pub image_id: String,
    pub set_id: String,
    pub kind: BackupKind,
    pub parent_id: Option<String>,
    pub parent_file: Option<String>,
    pub created: i64,
    pub program: String,
    pub definition_id: Option<String>,
    pub definition_name: Option<String>,
    pub comment: String,
    pub block_size: u32,
    pub compression: Compression,
    pub disk: DiskInfo,
    pub streams: Vec<StreamMeta>,
}

impl ImageMeta {
    pub fn partitions(&self) -> impl Iterator<Item = &StreamMeta> {
        self.streams
            .iter()
            .filter(|s| s.role == StreamRole::Partition)
    }
    pub fn data_bytes(&self) -> u64 {
        self.partitions().map(|p| p.length).sum()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileEntry {
    /// Original absolute path (Windows style).
    pub path: String,
    /// Entry name inside the archive.
    pub entry: String,
    pub size: u64,
    pub mtime: i64,
    /// `false` when the content lives in an ancestor backup.
    pub stored: bool,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileBackupMeta {
    pub format_version: u32,
    pub image_id: String,
    pub set_id: String,
    pub kind: BackupKind,
    pub parent_id: Option<String>,
    pub parent_file: Option<String>,
    pub created: i64,
    pub program: String,
    pub definition_id: Option<String>,
    pub definition_name: Option<String>,
    pub comment: String,
    pub sources: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub entries: Vec<FileEntry>,
}

/// Live progress for a running job, shared between worker and UI.
pub fn kind_from_str(s: &str) -> Option<BackupKind> {
    match s.to_lowercase().as_str() {
        "full" => Some(BackupKind::Full),
        "diff" | "differential" => Some(BackupKind::Differential),
        "inc" | "incremental" => Some(BackupKind::Incremental),
        _ => None,
    }
}
