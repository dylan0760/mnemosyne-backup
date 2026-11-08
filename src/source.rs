//! Block sources: where the engine reads disk data from (live disks, shadow copies, files).

use crate::image::block_len;
use crate::jobs::Progress;
use crate::model::{DiskInfo, PartInfo, PartStyle, StreamRole};
use anyhow::{anyhow, bail, Context, Result};
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

pub const EDGE_LEN: u64 = 1 << 20;
pub const DEFAULT_BLOCK: u32 = 1 << 20;

#[derive(Clone, Debug)]
pub struct StreamDesc {
    pub role: StreamRole,
    pub offset: u64,
    pub length: u64,
    pub part: Option<PartInfo>,
}

pub trait BlockSource {
    fn streams(&self) -> &[StreamDesc];
    fn block_size(&self) -> u32;
    fn read_block(&mut self, stream: usize, idx: u64, buf: &mut Vec<u8>) -> Result<()>;
}

/// What to read from a disk.
#[derive(Clone, Debug)]
pub struct DiskSourceSpec {
    pub disk: DiskInfo,
    /// `\\.\PhysicalDriveN` or the path of a raw image file.
    pub device: String,
    pub partitions: Vec<PartInfo>,
    pub use_vss: bool,
    /// Include the disk head (partition table, boot code) and GPT tail.
    pub with_table: bool,
}

pub struct Shadow {
    pub id: String,
    pub device: String,
}

fn ps(script: &str) -> Result<String> {
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .context("starting powershell")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn create_shadow(letter: &str) -> Result<Shadow> {
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         $r = Invoke-CimMethod -ClassName Win32_ShadowCopy -MethodName Create -Arguments @{{Volume='{}\\'; Context='ClientAccessible'}}; \
         if ($r.ReturnValue -ne 0) {{ throw ('VSS error code ' + $r.ReturnValue) }}; \
         $s = Get-CimInstance Win32_ShadowCopy | Where-Object {{ $_.ID -eq $r.ShadowID }}; \
         Write-Output ($s.ID + '|' + $s.DeviceObject)",
        letter.trim_end_matches('\\')
    );
    let out = ps(&script)?;
    let line = out.lines().last().unwrap_or("").trim().to_string();
    let (id, dev) = line.split_once('|').ok_or_else(|| anyhow!("unexpected VSS output: {}", out))?;
    Ok(Shadow {
        id: id.to_string(),
        device: dev.replace("\\\\?\\GLOBALROOT", "").trim().to_string(),
    })
}

pub fn delete_shadow(id: &str) {
    let _ = ps(&format!(
        "Get-CimInstance Win32_ShadowCopy | Where-Object {{ $_.ID -eq '{}' }} | Remove-CimInstance",
        id
    ));
}

fn shadow_path(device: &str) -> String {
    if device.starts_with("\\\\?\\") {
        device.to_string()
    } else {
        format!("\\\\?\\GLOBALROOT{}", device)
    }
}

pub struct DiskProvider {
    streams: Vec<StreamDesc>,
    phys: File,
    shadows: Vec<Shadow>,
    /// Per stream: an open shadow-copy volume, if any.
    shadow_files: Vec<Option<File>>,
    block: u32,
    warned_short: bool,
    progress: Option<Arc<Progress>>,
}

impl DiskProvider {
    pub fn open(spec: &DiskSourceSpec, progress: Option<Arc<Progress>>) -> Result<Self> {
        let phys = crate::disk::open_read(&spec.device)
            .with_context(|| format!("opening {} (administrator rights are required for raw disk access)", spec.device))?;
        let mut streams = Vec::new();
        let size = spec.disk.size;
        let table = spec.with_table && size >= 4 * EDGE_LEN;
        if table {
            streams.push(StreamDesc {
                role: StreamRole::DiskHead,
                offset: 0,
                length: EDGE_LEN,
                part: None,
            });
        }
        let mut parts = spec.partitions.clone();
        parts.sort_by_key(|p| p.offset);
        for p in &parts {
            streams.push(StreamDesc {
                role: StreamRole::Partition,
                offset: p.offset,
                length: p.length,
                part: Some(p.clone()),
            });
        }
        if table && spec.disk.style == Some(PartStyle::Gpt) {
            streams.push(StreamDesc {
                role: StreamRole::DiskTail,
                offset: size - EDGE_LEN,
                length: EDGE_LEN,
                part: None,
            });
        }

        let mut shadows = Vec::new();
        let mut shadow_files: Vec<Option<File>> = Vec::new();
        for s in &streams {
            let mut f = None;
            if spec.use_vss && s.role == StreamRole::Partition {
                if let Some(letter) = s.part.as_ref().and_then(|p| p.letter.clone()) {
                    if let Some(p) = &progress {
                        p.info(format!("Creating shadow copy of {}", letter));
                    }
                    match create_shadow(&letter) {
                        Ok(sh) => match crate::disk::open_read(&shadow_path(&sh.device)) {
                            Ok(file) => {
                                f = Some(file);
                                shadows.push(sh);
                            }
                            Err(e) => {
                                if let Some(p) = &progress {
                                    p.warn(format!("Cannot open shadow copy of {}: {}. Reading the live volume.", letter, e));
                                }
                                delete_shadow(&sh.id);
                            }
                        },
                        Err(e) => {
                            if let Some(p) = &progress {
                                p.warn(format!(
                                    "Could not create a VSS shadow copy of {} ({}). The live volume will be read; files changing during the backup may be inconsistent.",
                                    letter, e
                                ));
                            }
                        }
                    }
                }
            }
            shadow_files.push(f);
        }

        Ok(DiskProvider {
            streams,
            phys,
            shadows,
            shadow_files,
            block: DEFAULT_BLOCK,
            warned_short: false,
            progress,
        })
    }
}

fn read_full(f: &File, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let n = f.seek_read(&mut buf[done..], pos + done as u64)?;
        if n == 0 {
            break;
        }
        done += n;
    }
    Ok(done)
}

impl BlockSource for DiskProvider {
    fn streams(&self) -> &[StreamDesc] {
        &self.streams
    }
    fn block_size(&self) -> u32 {
        self.block
    }
    fn read_block(&mut self, stream: usize, idx: u64, buf: &mut Vec<u8>) -> Result<()> {
        let s = &self.streams[stream];
        let len = block_len(s.length, self.block, idx);
        let pos = idx * self.block as u64;
        buf.clear();
        buf.resize(len, 0);
        let mut got;
        if let Some(sf) = &self.shadow_files[stream] {
            got = read_full(sf, pos, buf).unwrap_or(0);
            if got < len {
                // The tail of a shadow volume can be shorter than the partition (backup boot
                // sector); take the remainder from the physical disk.
                let more = read_full(&self.phys, s.offset + pos + got as u64, &mut buf[got..]).unwrap_or(0);
                got += more;
            }
        } else {
            got = read_full(&self.phys, s.offset + pos, buf)
                .with_context(|| format!("reading disk at offset {}", s.offset + pos))?;
        }
        if got < len {
            if !self.warned_short {
                if let Some(p) = &self.progress {
                    p.warn("Source returned fewer bytes than expected; remaining data is treated as zeros");
                }
                self.warned_short = true;
            }
            for b in &mut buf[got..] {
                *b = 0;
            }
        }
        Ok(())
    }
}

impl Drop for DiskProvider {
    fn drop(&mut self) {
        self.shadow_files.clear();
        for s in self.shadows.drain(..) {
            delete_shadow(&s.id);
        }
    }
}

/// Describe a raw image file (e.g. a `.img`) as a one-partition "disk".
pub fn file_source_spec(path: &std::path::Path, with_name: &str) -> Result<DiskSourceSpec> {
    let len = std::fs::metadata(path)?.len();
    let part = PartInfo {
        number: 1,
        offset: 0,
        length: len,
        label: with_name.to_string(),
        type_name: "Raw file".into(),
        ..Default::default()
    };
    Ok(DiskSourceSpec {
        disk: DiskInfo {
            number: 0,
            model: path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            size: len,
            sector_size: 512,
            style: Some(PartStyle::Raw),
            disk_id: crate::util::hex(&crate::image::sha256(path.to_string_lossy().as_bytes())[..8]),
        },
        device: path.to_string_lossy().to_string(),
        partitions: vec![part],
        use_vss: false,
        with_table: false,
    })
}
