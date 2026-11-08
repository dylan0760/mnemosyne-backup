//! Minimal GPT writer used when building virtual disks for browsing images.

use crate::disk::guid_from_string;

pub const BASIC_DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
const SECTOR: u64 = 512;
const ENTRIES: u64 = 128;
const ENTRY_SIZE: u64 = 128;
/// Sectors used by the entry array (128 * 128 / 512).
const ARRAY_SECTORS: u64 = 32;

pub struct GptPart {
    pub offset: u64,
    pub length: u64,
    pub type_guid: [u8; 16],
    pub name: String,
}

fn random_guid() -> [u8; 16] {
    let mut g = [0u8; 16];
    g.copy_from_slice(&crate::image::sha256(crate::util::new_id().as_bytes())[..16]);
    g[7] = (g[7] & 0x0F) | 0x40;
    g[8] = (g[8] & 0x3F) | 0x80;
    g
}

pub fn type_or_basic(s: &str) -> [u8; 16] {
    guid_from_string(s).unwrap_or_else(|| guid_from_string(BASIC_DATA).unwrap())
}

fn header(my: u64, alt: u64, first: u64, last: u64, disk: &[u8; 16], entries_lba: u64, entries_crc: u32) -> Vec<u8> {
    let mut h = vec![0u8; SECTOR as usize];
    h[0..8].copy_from_slice(b"EFI PART");
    h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    h[12..16].copy_from_slice(&92u32.to_le_bytes());
    h[24..32].copy_from_slice(&my.to_le_bytes());
    h[32..40].copy_from_slice(&alt.to_le_bytes());
    h[40..48].copy_from_slice(&first.to_le_bytes());
    h[48..56].copy_from_slice(&last.to_le_bytes());
    h[56..72].copy_from_slice(disk);
    h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    h[80..84].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
    h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
    h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let crc = crc32fast::hash(&h[..92]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    h
}

/// Returns (head bytes written at offset 0, tail bytes and their offset).
pub fn build(disk_size: u64, parts: &[GptPart]) -> (Vec<u8>, (u64, Vec<u8>)) {
    let total = disk_size / SECTOR;
    let last = total - 1;
    let first_usable = 2 + ARRAY_SECTORS;
    let last_usable = last - 1 - ARRAY_SECTORS;
    let disk_guid = random_guid();

    let mut arr = vec![0u8; (ENTRIES * ENTRY_SIZE) as usize];
    for (i, p) in parts.iter().take(ENTRIES as usize).enumerate() {
        let e = &mut arr[i * ENTRY_SIZE as usize..(i + 1) * ENTRY_SIZE as usize];
        e[0..16].copy_from_slice(&p.type_guid);
        e[16..32].copy_from_slice(&random_guid());
        e[32..40].copy_from_slice(&(p.offset / SECTOR).to_le_bytes());
        e[40..48].copy_from_slice(&((p.offset + p.length) / SECTOR - 1).to_le_bytes());
        for (j, c) in p.name.encode_utf16().take(36).enumerate() {
            e[56 + j * 2..58 + j * 2].copy_from_slice(&c.to_le_bytes());
        }
    }
    let arr_crc = crc32fast::hash(&arr);

    let mut head = vec![0u8; (first_usable * SECTOR) as usize];
    // Protective MBR.
    let m = &mut head[446..462];
    m[1] = 0x00;
    m[2] = 0x02;
    m[4] = 0xEE;
    m[5] = 0xFF;
    m[6] = 0xFF;
    m[7] = 0xFF;
    m[8..12].copy_from_slice(&1u32.to_le_bytes());
    m[12..16].copy_from_slice(&((total - 1).min(u32::MAX as u64) as u32).to_le_bytes());
    head[510] = 0x55;
    head[511] = 0xAA;
    let h1 = header(1, last, first_usable, last_usable, &disk_guid, 2, arr_crc);
    head[512..1024].copy_from_slice(&h1);
    head[1024..1024 + arr.len()].copy_from_slice(&arr);

    let tail_lba = last - ARRAY_SECTORS;
    let mut tail = arr.clone();
    tail.extend_from_slice(&header(last, 1, first_usable, last_usable, &disk_guid, tail_lba, arr_crc));
    (head, (tail_lba * SECTOR, tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_crc_is_consistent() {
        let parts = [GptPart { offset: 1 << 20, length: 8 << 20, type_guid: type_or_basic(""), name: "x".into() }];
        let (head, (toff, tail)) = build(16 << 20, &parts);
        let h = &head[512..1024];
        let mut z = h[..92].to_vec();
        let stored = u32::from_le_bytes(z[16..20].try_into().unwrap());
        z[16..20].fill(0);
        assert_eq!(crc32fast::hash(&z), stored);
        assert_eq!(toff + tail.len() as u64, 16 << 20);
        assert_eq!(&tail[tail.len() - 512..tail.len() - 504], b"EFI PART");
    }
}
