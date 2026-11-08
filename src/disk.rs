//! Disk and volume discovery (Windows).

use crate::model::{DiskInfo, PartInfo, PartStyle};
use crate::util::to_wide;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW,
    GetVolumeInformationW, GetVolumePathNamesForVolumeNameW,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

pub const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
pub const IOCTL_DISK_GET_DRIVE_LAYOUT_EX: u32 = 0x0007_0050;
pub const IOCTL_DISK_SET_DRIVE_LAYOUT_EX: u32 = 0x0007_C054;
pub const IOCTL_DISK_CREATE_DISK: u32 = 0x0007_C058;
pub const IOCTL_DISK_DELETE_DRIVE_LAYOUT: u32 = 0x0007_C100;
pub const IOCTL_DISK_UPDATE_PROPERTIES: u32 = 0x0007_0140;
pub const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
pub const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
pub const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
pub const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
pub const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;

const SHARE_RW: u32 = 3;

#[derive(Clone, Debug)]
pub struct Disk {
    pub info: DiskInfo,
    pub partitions: Vec<PartInfo>,
    pub is_system_disk: bool,
    pub removable: bool,
    pub bus: String,
    /// Usable range for partitions: (start, end).
    pub usable: (u64, u64),
}

impl Disk {
    pub fn title(&self) -> String {
        format!(
            "Disk {}  {}  [{}]  {}",
            self.info.number,
            self.info.style.map(|s| s.label()).unwrap_or("?"),
            self.info.model,
            crate::util::human_size(self.info.size)
        )
    }

    /// Unallocated regions larger than 1 MiB as (offset, length).
    pub fn gaps(&self) -> Vec<(u64, u64)> {
        let mut parts: Vec<(u64, u64)> = self.partitions.iter().map(|p| (p.offset, p.length)).collect();
        parts.sort();
        let mut out = Vec::new();
        let mut cur = self.usable.0;
        for (o, l) in parts {
            if o > cur && o - cur >= (1 << 20) {
                out.push((cur, o - cur));
            }
            cur = cur.max(o + l);
        }
        if self.usable.1 > cur && self.usable.1 - cur >= (1 << 20) {
            out.push((cur, self.usable.1 - cur));
        }
        out
    }
}

pub fn physical_path(n: u32) -> String {
    format!("\\\\.\\PhysicalDrive{}", n)
}

pub fn open_query(path: &str) -> Option<File> {
    OpenOptions::new()
        .access_mode(0)
        .share_mode(SHARE_RW)
        .open(path)
        .ok()
}

pub fn open_read(path: &str) -> std::io::Result<File> {
    OpenOptions::new().read(true).share_mode(SHARE_RW).open(path)
}

pub fn ioctl(h: &File, code: u32, input: Option<&[u8]>, out: &mut [u8]) -> Result<usize, u32> {
    let mut ret = 0u32;
    let (ip, il) = match input {
        Some(i) => (i.as_ptr() as *const c_void, i.len() as u32),
        None => (std::ptr::null(), 0),
    };
    let ok = unsafe {
        DeviceIoControl(
            h.as_raw_handle() as HANDLE,
            code,
            ip,
            il,
            if out.is_empty() { std::ptr::null_mut() } else { out.as_mut_ptr() as *mut c_void },
            out.len() as u32,
            &mut ret,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32)
    } else {
        Ok(ret as usize)
    }
}

fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub fn guid_to_string(b: &[u8]) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        u32::from_le_bytes(b[0..4].try_into().unwrap()),
        u16::from_le_bytes(b[4..6].try_into().unwrap()),
        u16::from_le_bytes(b[6..8].try_into().unwrap()),
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn guid_from_string(s: &str) -> Option<[u8; 16]> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 32 {
        return None;
    }
    let b: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
    let mut g = [0u8; 16];
    g[0..4].copy_from_slice(&u32::from_str_radix(&hex[0..8], 16).ok()?.to_le_bytes());
    g[4..6].copy_from_slice(&u16::from_str_radix(&hex[8..12], 16).ok()?.to_le_bytes());
    g[6..8].copy_from_slice(&u16::from_str_radix(&hex[12..16], 16).ok()?.to_le_bytes());
    g[8..16].copy_from_slice(&b[8..16]);
    Some(g)
}

const GUID_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const GUID_MSR: &str = "E3C9E316-0B5C-4DB8-817D-F92DF00215AE";
const GUID_BASIC: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
const GUID_RECOVERY: &str = "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC";
const GUID_LINUX: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";

fn gpt_type_name(g: &str) -> &'static str {
    match g {
        GUID_ESP => "EFI System",
        GUID_MSR => "Microsoft Reserved",
        GUID_BASIC => "Basic Data",
        GUID_RECOVERY => "Recovery",
        GUID_LINUX => "Linux Filesystem",
        _ => "Other",
    }
}

fn mbr_type_name(t: u8) -> &'static str {
    match t {
        0x07 => "NTFS/exFAT",
        0x0B | 0x0C => "FAT32",
        0x01 | 0x04 | 0x06 | 0x0E => "FAT",
        0x27 => "Recovery",
        0xEE => "GPT Protective",
        0x83 => "Linux",
        0x82 => "Linux swap",
        _ => "Other",
    }
}

struct VolumeInfo {
    disk: u32,
    offset: u64,
    letter: Option<String>,
    label: String,
    fs: String,
    total: u64,
    free: u64,
}

fn volumes() -> Vec<VolumeInfo> {
    let mut out = Vec::new();
    unsafe {
        let mut name = [0u16; 261];
        let h = FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32);
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        loop {
            let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            let vol_with_slash = String::from_utf16_lossy(&name[..len]);
            let vol = vol_with_slash.trim_end_matches('\\').to_string();

            let mut letter: Option<String> = None;
            let mut paths = [0u16; 1024];
            let mut rl = 0u32;
            let wvol = to_wide(&vol_with_slash);
            if GetVolumePathNamesForVolumeNameW(wvol.as_ptr(), paths.as_mut_ptr(), paths.len() as u32, &mut rl) != 0 {
                for part in paths.split(|&c| c == 0) {
                    if part.is_empty() {
                        continue;
                    }
                    let s = String::from_utf16_lossy(part);
                    if s.len() == 3 && s.ends_with(":\\") {
                        letter = Some(s[..2].to_string());
                        break;
                    }
                }
            }

            let mut label_buf = [0u16; 261];
            let mut fs_buf = [0u16; 64];
            let mut label = String::new();
            let mut fs = String::new();
            if GetVolumeInformationW(
                wvol.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            ) != 0
            {
                let l = label_buf.iter().position(|&c| c == 0).unwrap_or(0);
                label = String::from_utf16_lossy(&label_buf[..l]);
                let f = fs_buf.iter().position(|&c| c == 0).unwrap_or(0);
                fs = String::from_utf16_lossy(&fs_buf[..f]);
            }
            let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
            GetDiskFreeSpaceExW(wvol.as_ptr(), &mut avail, &mut total, &mut free);

            if let Some(f) = open_query(&vol) {
                let mut buf = [0u8; 512];
                if ioctl(&f, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, &mut buf).is_ok() {
                    let n = rd_u32(&buf, 0) as usize;
                    if n >= 1 {
                        out.push(VolumeInfo {
                            disk: rd_u32(&buf, 8),
                            offset: rd_u64(&buf, 16),
                            letter,
                            label,
                            fs,
                            total,
                            free,
                        });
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

fn cstr_at(buf: &[u8], off: u32) -> String {
    let off = off as usize;
    if off == 0 || off >= buf.len() {
        return String::new();
    }
    let end = buf[off..].iter().position(|&c| c == 0).map(|p| off + p).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[off..end]).trim().to_string()
}

fn bus_name(t: u32) -> &'static str {
    match t {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        11 => "SATA",
        12 => "SD",
        17 => "NVMe",
        _ => "",
    }
}

fn query_disk(n: u32, vols: &[VolumeInfo], system_letter: &str) -> Option<Disk> {
    let path = physical_path(n);
    let f = open_query(&path)?;

    let mut geo = [0u8; 256];
    ioctl(&f, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None, &mut geo).ok()?;
    let sector_size = rd_u32(&geo, 20).max(512);
    let size = rd_u64(&geo, 24);

    let mut model = String::new();
    let mut removable = false;
    let mut bus = String::new();
    {
        let mut q = [0u8; 12];
        q[0..4].copy_from_slice(&0u32.to_le_bytes());
        q[4..8].copy_from_slice(&0u32.to_le_bytes());
        let mut out = vec![0u8; 1024];
        if ioctl(&f, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut out).is_ok() {
            removable = out[10] != 0;
            let vendor = cstr_at(&out, rd_u32(&out, 12));
            let product = cstr_at(&out, rd_u32(&out, 16));
            model = format!("{} {}", vendor, product).trim().to_string();
            bus = bus_name(rd_u32(&out, 28)).to_string();
        }
    }
    if model.is_empty() {
        model = "Disk".into();
    }

    let mut layout = vec![0u8; 64 * 1024];
    let mut style = PartStyle::Raw;
    let mut disk_id = String::new();
    let mut partitions = Vec::new();
    let mut usable = (1 << 20, size);

    if let Ok(len) = ioctl(&f, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, None, &mut layout) {
        let l = &layout[..len];
        let st = rd_u32(l, 0);
        let count = rd_u32(l, 4) as usize;
        match st {
            0 => {
                style = PartStyle::Mbr;
                disk_id = format!("{:08X}", rd_u32(l, 8));
                usable = (0, size);
            }
            1 => {
                style = PartStyle::Gpt;
                disk_id = guid_to_string(&l[8..24]);
                usable = (rd_u64(l, 24), rd_u64(l, 24) + rd_u64(l, 32));
            }
            _ => {}
        }
        let mut number = 0;
        for i in 0..count {
            let o = 48 + i * 144;
            if o + 144 > l.len() {
                break;
            }
            let e = &l[o..o + 144];
            let offset = rd_u64(e, 8);
            let length = rd_u64(e, 16);
            if length == 0 {
                continue;
            }
            let mut p = PartInfo { offset, length, ..Default::default() };
            if rd_u32(e, 0) == 0 {
                let t = e[32];
                if matches!(t, 0x00 | 0x05 | 0x0F | 0x85) {
                    continue;
                }
                p.type_id = format!("{:02X}", t);
                p.type_name = mbr_type_name(t).into();
                p.boot_indicator = e[33] != 0;
                p.is_system = p.boot_indicator || t == 0x27;
            } else {
                let tg = guid_to_string(&e[32..48]);
                p.type_name = gpt_type_name(&tg).into();
                p.part_guid = guid_to_string(&e[48..64]);
                p.gpt_attributes = rd_u64(e, 64);
                let name_u16: Vec<u16> = e[72..144]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|&c| c != 0)
                    .collect();
                p.gpt_name = String::from_utf16_lossy(&name_u16);
                p.is_system = matches!(tg.as_str(), GUID_ESP | GUID_MSR | GUID_RECOVERY);
                p.type_id = tg;
            }
            number += 1;
            p.number = number;
            if let Some(v) = vols.iter().find(|v| v.disk == n && v.offset == offset) {
                p.letter = v.letter.clone();
                p.label = v.label.clone();
                p.fs = v.fs.clone();
                if v.total > 0 {
                    p.used = Some(v.total.saturating_sub(v.free));
                }
                if let Some(l) = &v.letter {
                    if l.eq_ignore_ascii_case(system_letter) {
                        p.is_system = true;
                    }
                }
            }
            partitions.push(p);
        }
    }

    let is_system_disk = partitions
        .iter()
        .any(|p| p.letter.as_deref().map(|l| l.eq_ignore_ascii_case(system_letter)).unwrap_or(false));

    Some(Disk {
        info: DiskInfo {
            number: n,
            model,
            size,
            sector_size,
            style: Some(style),
            disk_id,
        },
        partitions,
        is_system_disk,
        removable,
        bus,
        usable,
    })
}

pub fn enumerate_disks() -> Vec<Disk> {
    let system_letter = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let vols = volumes();
    let mut out = Vec::new();
    for n in 0..64 {
        if let Some(d) = query_disk(n, &vols, &system_letter) {
            out.push(d);
        }
    }
    out
}

/// Logical drives (letters) currently mounted, used by the rescue-media builder and the
/// destination pickers.
pub fn drive_letters() -> Vec<(String, String, bool)> {
    let mut v = Vec::new();
    for vol in volumes() {
        if let Some(l) = vol.letter {
            let removable = enumerate_disks_cached_removable(vol.disk);
            v.push((l, vol.label, removable));
        }
    }
    v.sort();
    v
}

fn enumerate_disks_cached_removable(disk: u32) -> bool {
    if let Some(f) = open_query(&physical_path(disk)) {
        let q = [0u8; 12];
        let mut out = vec![0u8; 512];
        if ioctl(&f, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), &mut out).is_ok() {
            return out[10] != 0 || rd_u32(&out, 28) == 7;
        }
    }
    false
}

pub fn free_space(path: &std::path::Path) -> Option<u64> {
    let p = path.to_string_lossy().to_string();
    let w = to_wide(&p);
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok != 0 {
        Some(avail)
    } else {
        None
    }
}

/// Find the disk number and offset that back a drive letter such as `C:`.
pub fn locate_letter(letter: &str) -> Option<(u32, u64, u64)> {
    let f = open_query(&format!("\\\\.\\{}", letter.trim_end_matches('\\')))?;
    let mut buf = [0u8; 512];
    ioctl(&f, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, &mut buf).ok()?;
    Some((rd_u32(&buf, 8), rd_u64(&buf, 16), rd_u64(&buf, 24)))
}

pub fn disk_length(f: &File) -> Option<u64> {
    let mut buf = [0u8; 8];
    ioctl(f, IOCTL_DISK_GET_LENGTH_INFO, None, &mut buf).ok()?;
    Some(u64::from_le_bytes(buf))
}
