//! Dynamic VHD writer. Only blocks that contain data are allocated, so exporting or
//! mounting an image costs roughly the space of the used data.
//!
//! Layout: footer copy | dynamic header | BAT | data blocks (bitmap + 2 MiB) ... | footer

use crate::diskio::TargetWriter;
use anyhow::{bail, Context, Result};
use std::fs::{File, OpenOptions};
use std::os::windows::fs::FileExt;
use std::path::Path;

const BLOCK: u64 = 2 << 20;
const BITMAP: u64 = 512;
pub const MAX_SIZE: u64 = 2040 * (1 << 30);

fn checksum(b: &[u8]) -> u32 {
    !b.iter().fold(0u32, |a, &x| a.wrapping_add(x as u32))
}

fn geometry(size: u64) -> (u16, u8, u8) {
    let mut ts = size / 512;
    if ts > 65535 * 16 * 255 {
        ts = 65535 * 16 * 255;
    }
    let (spt, heads, cth);
    if ts >= 65535 * 16 * 63 {
        spt = 255u64;
        heads = 16u64;
        cth = ts / spt;
    } else {
        let mut s = 17u64;
        let mut c = ts / s;
        let mut h = ((c + 1023) / 1024).max(4);
        if c >= h * 1024 || h > 16 {
            s = 31;
            h = 16;
            c = ts / s;
        }
        if c >= h * 1024 {
            s = 63;
            h = 16;
            c = ts / s;
        }
        spt = s;
        heads = h;
        cth = c;
    }
    ((cth / heads) as u16, heads as u8, spt as u8)
}

pub fn footer(size: u64, disk_type: u32, data_offset: u64, unique_id: [u8; 16]) -> [u8; 512] {
    let mut f = [0u8; 512];
    f[0..8].copy_from_slice(b"conectix");
    f[8..12].copy_from_slice(&2u32.to_be_bytes());
    f[12..16].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    f[16..24].copy_from_slice(&data_offset.to_be_bytes());
    let ts = (crate::util::now_unix() - 946_684_800).max(0) as u32;
    f[24..28].copy_from_slice(&ts.to_be_bytes());
    f[28..32].copy_from_slice(b"mnem");
    f[32..36].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    f[36..40].copy_from_slice(b"Wi2k");
    f[40..48].copy_from_slice(&size.to_be_bytes());
    f[48..56].copy_from_slice(&size.to_be_bytes());
    let (c, h, s) = geometry(size);
    f[56..58].copy_from_slice(&c.to_be_bytes());
    f[58] = h;
    f[59] = s;
    f[60..64].copy_from_slice(&disk_type.to_be_bytes());
    f[68..84].copy_from_slice(&unique_id);
    let sum = checksum(&f);
    f[64..68].copy_from_slice(&sum.to_be_bytes());
    f
}

pub struct DynamicVhd {
    file: File,
    size: u64,
    bat: Vec<u32>,
    next_free: u64,
    uid: [u8; 16],
    finished: bool,
}

impl DynamicVhd {
    pub fn create(path: &Path, size: u64) -> Result<Self> {
        if size > MAX_SIZE {
            bail!("VHD files are limited to 2040 GB");
        }
        let size = (size + 511) / 512 * 512;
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
        let entries = ((size + BLOCK - 1) / BLOCK) as usize;
        let bat_bytes = ((entries as u64 * 4) + 511) / 512 * 512;
        let mut uid = [0u8; 16];
        uid.copy_from_slice(&crate::image::sha256(crate::util::new_id().as_bytes())[..16]);
        Ok(DynamicVhd {
            file,
            size,
            bat: vec![u32::MAX; entries],
            next_free: 1536 + bat_bytes,
            uid,
            finished: false,
        })
    }

    fn block_pos(&mut self, idx: usize) -> Result<u64> {
        if self.bat[idx] == u32::MAX {
            let pos = self.next_free;
            self.file.seek_write(&[0xFFu8; BITMAP as usize], pos)?;
            // Extend the file so the new block reads as zeros.
            self.file.set_len(pos + BITMAP + BLOCK)?;
            self.bat[idx] = (pos / 512) as u32;
            self.next_free = pos + BITMAP + BLOCK;
        }
        Ok(self.bat[idx] as u64 * 512 + BITMAP)
    }

    pub fn finish(mut self) -> Result<()> {
        let ftr = footer(self.size, 3, 512, self.uid);
        let mut hdr = [0u8; 1024];
        hdr[0..8].copy_from_slice(b"cxsparse");
        hdr[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
        hdr[16..24].copy_from_slice(&1536u64.to_be_bytes());
        hdr[24..28].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hdr[28..32].copy_from_slice(&(self.bat.len() as u32).to_be_bytes());
        hdr[32..36].copy_from_slice(&(BLOCK as u32).to_be_bytes());
        let sum = checksum(&hdr);
        hdr[36..40].copy_from_slice(&sum.to_be_bytes());
        let mut bat = Vec::with_capacity(self.bat.len() * 4);
        for e in &self.bat {
            bat.extend_from_slice(&e.to_be_bytes());
        }
        while bat.len() % 512 != 0 {
            bat.push(0xFF);
        }
        self.file.seek_write(&ftr, 0)?;
        self.file.seek_write(&hdr, 512)?;
        self.file.seek_write(&bat, 1536)?;
        self.file.set_len(self.next_free + 512)?;
        self.file.seek_write(&ftr, self.next_free)?;
        self.file.sync_all()?;
        self.finished = true;
        Ok(())
    }
}

impl TargetWriter for DynamicVhd {
    fn write_at(&mut self, mut offset: u64, mut data: &[u8]) -> Result<()> {
        if offset + data.len() as u64 > self.size {
            bail!("write beyond the end of the virtual disk");
        }
        while !data.is_empty() {
            let idx = (offset / BLOCK) as usize;
            let within = offset % BLOCK;
            let n = ((BLOCK - within) as usize).min(data.len());
            let base = self.block_pos(idx)?;
            let mut done = 0;
            while done < n {
                done += self.file.seek_write(&data[done..n], base + within + done as u64)?;
            }
            offset += n as u64;
            data = &data[n..];
        }
        Ok(())
    }
    fn skip_zero(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footer_checksum_valid() {
        let f = footer(64 << 20, 3, 512, [1; 16]);
        assert_eq!(&f[0..8], b"conectix");
        let stored = u32::from_be_bytes(f[64..68].try_into().unwrap());
        let mut g = f;
        g[64..68].fill(0);
        assert_eq!(stored, checksum(&g));
    }
}
