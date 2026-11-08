//! Writing to restore/clone targets: raw files (optionally VHD), whole disks and volumes.

use crate::disk::{self, ioctl, open_query};
use crate::model::{PartInfo, PartStyle};
use crate::util::to_wide;
use anyhow::{anyhow, bail, Context, Result};
use std::fs::{File, OpenOptions};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::process::CommandExt;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{FindFirstVolumeW, FindNextVolumeW, FindVolumeClose};

pub trait TargetWriter {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<()>;
    /// Zero blocks may be skipped when the target is known to be zero already.
    fn skip_zero(&self) -> bool;
}

const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

pub struct FileTarget {
    file: File,
}

impl FileTarget {
    pub fn create(path: &std::path::Path, size: u64) -> Result<Self> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        let _ = ioctl(&file, FSCTL_SET_SPARSE, None, &mut []);
        file.set_len(size)?;
        Ok(FileTarget { file })
    }
    pub fn into_file(self) -> File {
        self.file
    }
}

impl TargetWriter for FileTarget {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        write_all_at(&self.file, offset, data)
    }
    fn skip_zero(&self) -> bool {
        true
    }
}

fn write_all_at(f: &File, mut offset: u64, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let n = f.seek_write(data, offset)?;
        if n == 0 {
            bail!("write returned zero bytes");
        }
        offset += n as u64;
        data = &data[n..];
    }
    Ok(())
}

/// Device paths (`\\?\Volume{GUID}`) of all volumes with an extent on `disk_number`.
pub fn volumes_on_disk(disk_number: u32) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut name = [0u16; 261];
        let h = FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32);
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        loop {
            let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            let v = String::from_utf16_lossy(&name[..len]).trim_end_matches('\\').to_string();
            if let Some(f) = open_query(&v) {
                let mut buf = [0u8; 512];
                if ioctl(&f, disk::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, &mut buf).is_ok() {
                    let n = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
                    for i in 0..n.min(10) {
                        let o = 8 + i * 24;
                        if u32::from_le_bytes(buf[o..o + 4].try_into().unwrap()) == disk_number {
                            out.push(v.clone());
                            break;
                        }
                    }
                }
            }
            if FindNextVolumeW(h, name.as_mut_ptr(), name.len() as u32) == 0 {
                break;
            }
        }
        FindVolumeClose(h);
    }
    out
}

fn lock_volume(path: &str) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(3)
        .open(path)
        .with_context(|| format!("opening volume {}", path))?;
    ioctl(&f, disk::FSCTL_LOCK_VOLUME, None, &mut [])
        .map_err(|e| anyhow!("could not lock volume {} (error {}). Close programs that are using it and try again.", path, e))?;
    ioctl(&f, disk::FSCTL_DISMOUNT_VOLUME, None, &mut [])
        .map_err(|e| anyhow!("could not dismount volume {} (error {})", path, e))?;
    Ok(f)
}

pub struct VolumeTarget {
    _lock: File,
    file: File,
}

impl VolumeTarget {
    pub fn open(path: &str) -> Result<Self> {
        let lock = lock_volume(path)?;
        let file = OpenOptions::new().read(true).write(true).share_mode(3).open(path)?;
        Ok(VolumeTarget { _lock: lock, file })
    }
    pub fn length(&self) -> Option<u64> {
        disk::disk_length(&self.file)
    }
}

impl TargetWriter for VolumeTarget {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        write_all_at(&self.file, offset, data)
    }
    fn skip_zero(&self) -> bool {
        false
    }
}

pub struct DiskTarget {
    pub number: u32,
    file: File,
    _locks: Vec<File>,
}

impl DiskTarget {
    /// Lock and dismount all volumes of the disk, wipe its partition table and open it for writing.
    pub fn open(number: u32) -> Result<Self> {
        let mut locks = Vec::new();
        for v in volumes_on_disk(number) {
            locks.push(lock_volume(&v)?);
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(3)
            .open(disk::physical_path(number))
            .with_context(|| format!("opening Disk {} for writing", number))?;
        ioctl(&file, disk::IOCTL_DISK_DELETE_DRIVE_LAYOUT, None, &mut [])
            .map_err(|e| anyhow!("could not clear the partition table of Disk {} (error {})", number, e))?;
        let _ = ioctl(&file, disk::IOCTL_DISK_UPDATE_PROPERTIES, None, &mut []);
        Ok(DiskTarget { number, file, _locks: locks })
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.file.seek_read(&mut buf[done..], offset + done as u64)?;
            if n == 0 {
                bail!("short read");
            }
            done += n;
        }
        Ok(())
    }

    /// Write the partition table for `parts`, then restore boot code from `head` (MBR only).
    pub fn apply_layout(
        &mut self,
        style: PartStyle,
        disk_id: &str,
        disk_size: u64,
        sector: u32,
        parts: &[PartInfo],
        head: Option<&[u8]>,
    ) -> Result<()> {
        let create = build_create_disk(style, disk_id);
        ioctl(&self.file, disk::IOCTL_DISK_CREATE_DISK, Some(&create), &mut [])
            .map_err(|e| anyhow!("initialising the disk failed (error {})", e))?;
        let layout = build_layout(style, disk_id, disk_size, sector, parts);
        ioctl(&self.file, disk::IOCTL_DISK_SET_DRIVE_LAYOUT_EX, Some(&layout), &mut [])
            .map_err(|e| anyhow!("writing the partition table failed (error {})", e))?;
        let _ = ioctl(&self.file, disk::IOCTL_DISK_UPDATE_PROPERTIES, None, &mut []);

        if style == PartStyle::Mbr {
            if let Some(h) = head {
                let first = parts.iter().map(|p| p.offset).min().unwrap_or(1 << 20);
                // Boot code (first 440 bytes) and any bootloader gap before the first partition.
                let mut s0 = vec![0u8; sector as usize];
                self.read_at(0, &mut s0)?;
                s0[..440].copy_from_slice(&h[..440]);
                write_all_at(&self.file, 0, &s0)?;
                let gap_end = (first as usize).min(h.len()) / sector as usize * sector as usize;
                if gap_end > sector as usize {
                    write_all_at(&self.file, sector as u64, &h[sector as usize..gap_end])?;
                }
            }
        }
        Ok(())
    }
}

impl TargetWriter for DiskTarget {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        write_all_at(&self.file, offset, data)
    }
    fn skip_zero(&self) -> bool {
        false
    }
}

fn build_create_disk(style: PartStyle, disk_id: &str) -> Vec<u8> {
    let mut b = vec![0u8; 24];
    match style {
        PartStyle::Gpt => {
            b[0..4].copy_from_slice(&1u32.to_le_bytes());
            let g = disk::guid_from_string(disk_id).unwrap_or([7u8; 16]);
            b[4..20].copy_from_slice(&g);
            b[20..24].copy_from_slice(&128u32.to_le_bytes());
        }
        _ => {
            b[0..4].copy_from_slice(&0u32.to_le_bytes());
            let sig = u32::from_str_radix(disk_id.trim(), 16).unwrap_or(0x4D4E_454D);
            b[4..8].copy_from_slice(&sig.to_le_bytes());
        }
    }
    b
}

fn build_layout(style: PartStyle, disk_id: &str, disk_size: u64, sector: u32, parts: &[PartInfo]) -> Vec<u8> {
    let count = if style == PartStyle::Gpt { parts.len() } else { 4 };
    let mut b = vec![0u8; 48 + 144 * count];
    b[4..8].copy_from_slice(&(count as u32).to_le_bytes());
    if style == PartStyle::Gpt {
        b[0..4].copy_from_slice(&1u32.to_le_bytes());
        let g = disk::guid_from_string(disk_id).unwrap_or([7u8; 16]);
        b[8..24].copy_from_slice(&g);
        let start = 34 * sector as u64;
        let usable = disk_size.saturating_sub((34 + 33) * sector as u64);
        b[24..32].copy_from_slice(&start.to_le_bytes());
        b[32..40].copy_from_slice(&usable.to_le_bytes());
        b[40..44].copy_from_slice(&128u32.to_le_bytes());
    } else {
        let sig = u32::from_str_radix(disk_id.trim(), 16).unwrap_or(0x4D4E_454D);
        b[8..12].copy_from_slice(&sig.to_le_bytes());
    }
    for i in 0..count {
        let o = 48 + i * 144;
        let e = &mut b[o..o + 144];
        match parts.get(i) {
            Some(p) => {
                e[8..16].copy_from_slice(&p.offset.to_le_bytes());
                e[16..24].copy_from_slice(&p.length.to_le_bytes());
                e[28] = 1;
                if style == PartStyle::Gpt {
                    e[0..4].copy_from_slice(&1u32.to_le_bytes());
                    e[32..48].copy_from_slice(&disk::guid_from_string(&p.type_id).unwrap_or([0; 16]));
                    e[48..64].copy_from_slice(&disk::guid_from_string(&p.part_guid).unwrap_or([9; 16]));
                    e[64..72].copy_from_slice(&p.gpt_attributes.to_le_bytes());
                    for (j, c) in p.gpt_name.encode_utf16().take(35).enumerate() {
                        e[72 + j * 2..74 + j * 2].copy_from_slice(&c.to_le_bytes());
                    }
                } else {
                    e[32] = u8::from_str_radix(&p.type_id, 16).unwrap_or(0x07);
                    e[33] = p.boot_indicator as u8;
                    e[34] = 1;
                    let hidden = (p.offset / sector as u64) as u32;
                    e[36..40].copy_from_slice(&hidden.to_le_bytes());
                }
            }
            None => {
                e[28] = 1;
            }
        }
    }
    b
}

/// Grow the partition at `offset` (and its file system) to `size` bytes.
pub fn extend_filesystem(disk_number: u32, offset: u64, size: u64) -> Result<()> {
    let script = format!(
        "$ErrorActionPreference='Stop'; Update-Disk -Number {d}; \
         $p = Get-Partition -DiskNumber {d} | Where-Object {{ $_.Offset -eq {o} }}; \
         if (-not $p) {{ throw 'partition not found' }}; \
         $max = (Get-PartitionSupportedSize -DiskNumber {d} -PartitionNumber $p.PartitionNumber).SizeMax; \
         $want = [Math]::Min([UInt64]{s}, [UInt64]$max); \
         if ($want -gt $p.Size) {{ Resize-Partition -DiskNumber {d} -PartitionNumber $p.PartitionNumber -Size $want }}",
        d = disk_number,
        o = offset,
        s = size
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[allow(dead_code)]
pub fn path_exists_device(p: &str) -> bool {
    let w = to_wide(p);
    !w.is_empty() && open_query(p).is_some()
}
