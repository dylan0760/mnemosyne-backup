//! Container format for disk images (`.mnimg`).
//!
//! Layout (all integers little-endian):
//!
//! ```text
//! header   : "MNEMOIMG" u32 version, u32 reserved                (16 bytes)
//! blocks   : stored block payloads, back to back
//! index    : one 45-byte entry per block (flag u8, offset u64, stored_len u32, sha256 [32])
//! meta     : JSON-encoded `ImageMeta`
//! trailer  : meta_off u64, meta_len u64, index_off u64, index_len u64, "MNEMOEND"
//! ```
//!
//! Every image holds a complete index of the disk state at the time it was taken
//! (blocks that did not change in a differential/incremental image are flagged
//! `INHERITED` and are resolved through the parent chain), so a new incremental only
//! has to consult its immediate parent.

use crate::model::{Compression, ImageMeta};
use anyhow::{bail, Context, Result};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"MNEMOIMG";
pub const END_MAGIC: &[u8; 8] = b"MNEMOEND";
pub const FORMAT_VERSION: u32 = 1;
pub const HEADER_LEN: u64 = 16;
pub const TRAILER_LEN: u64 = 40;
pub const ENTRY_LEN: usize = 45;

pub const FLAG_INHERITED: u8 = 0;
pub const FLAG_ZERO: u8 = 1;
pub const FLAG_RAW: u8 = 2;
pub const FLAG_DEFLATE: u8 = 3;

pub type Hash = [u8; 32];

#[derive(Clone, Copy, Debug)]
pub struct BlockEntry {
    pub flag: u8,
    pub offset: u64,
    pub stored: u32,
    pub hash: Hash,
}

impl BlockEntry {
    pub fn inherited(hash: Hash) -> Self {
        BlockEntry {
            flag: FLAG_INHERITED,
            offset: 0,
            stored: 0,
            hash,
        }
    }
    pub fn zero() -> Self {
        BlockEntry {
            flag: FLAG_ZERO,
            offset: 0,
            stored: 0,
            hash: [0; 32],
        }
    }
    fn to_bytes(self) -> [u8; ENTRY_LEN] {
        let mut b = [0u8; ENTRY_LEN];
        b[0] = self.flag;
        b[1..9].copy_from_slice(&self.offset.to_le_bytes());
        b[9..13].copy_from_slice(&self.stored.to_le_bytes());
        b[13..45].copy_from_slice(&self.hash);
        b
    }
    fn from_bytes(b: &[u8]) -> Self {
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&b[13..45]);
        BlockEntry {
            flag: b[0],
            offset: u64::from_le_bytes(b[1..9].try_into().unwrap()),
            stored: u32::from_le_bytes(b[9..13].try_into().unwrap()),
            hash,
        }
    }
}

pub fn sha256(data: &[u8]) -> Hash {
    let d = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

pub fn is_zero(data: &[u8]) -> bool {
    // Compare in u64 words for speed.
    let (pre, mid, post) = unsafe { data.align_to::<u64>() };
    pre.iter().all(|&b| b == 0) && mid.iter().all(|&w| w == 0) && post.iter().all(|&b| b == 0)
}

/// A block that has been hashed and (optionally) compressed, ready to be written.
pub struct EncodedBlock {
    pub entry_flag: u8,
    pub hash: Hash,
    pub data: Vec<u8>,
}

/// Hash and compress a block. When `parent` is the hash of the same block in the parent
/// image and it matches, the block is flagged as inherited and nothing is stored.
pub fn encode_block(raw: &[u8], compression: Compression, parent: Option<&Hash>) -> EncodedBlock {
    if is_zero(raw) {
        return EncodedBlock {
            entry_flag: FLAG_ZERO,
            hash: [0; 32],
            data: Vec::new(),
        };
    }
    let hash = sha256(raw);
    if parent == Some(&hash) {
        return EncodedBlock {
            entry_flag: FLAG_INHERITED,
            hash,
            data: Vec::new(),
        };
    }
    if let Some(level) = compression.level() {
        let mut enc = DeflateEncoder::new(Vec::with_capacity(raw.len() / 2), flate2::Compression::new(level));
        if enc.write_all(raw).is_ok() {
            if let Ok(out) = enc.finish() {
                if out.len() < raw.len() {
                    return EncodedBlock {
                        entry_flag: FLAG_DEFLATE,
                        hash,
                        data: out,
                    };
                }
            }
        }
    }
    EncodedBlock {
        entry_flag: FLAG_RAW,
        hash,
        data: raw.to_vec(),
    }
}

pub struct ImageWriter {
    file: BufWriter<File>,
    pos: u64,
    pub entries: Vec<BlockEntry>,
    pub path: PathBuf,
}

impl ImageWriter {
    pub fn create(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let f = File::create(path).with_context(|| format!("creating {}", path.display()))?;
        let mut file = BufWriter::with_capacity(4 << 20, f);
        file.write_all(MAGIC)?;
        file.write_all(&FORMAT_VERSION.to_le_bytes())?;
        file.write_all(&0u32.to_le_bytes())?;
        Ok(ImageWriter {
            file,
            pos: HEADER_LEN,
            entries: Vec::new(),
            path: path.to_path_buf(),
        })
    }

    pub fn push_encoded(&mut self, b: EncodedBlock) -> Result<()> {
        match b.entry_flag {
            FLAG_ZERO => self.entries.push(BlockEntry::zero()),
            FLAG_INHERITED => self.entries.push(BlockEntry::inherited(b.hash)),
            _ => {
                self.file.write_all(&b.data)?;
                self.entries.push(BlockEntry {
                    flag: b.entry_flag,
                    offset: self.pos,
                    stored: b.data.len() as u32,
                    hash: b.hash,
                });
                self.pos += b.data.len() as u64;
            }
        }
        Ok(())
    }

    pub fn finish(mut self, meta: &ImageMeta) -> Result<u64> {
        let index_off = self.pos;
        let mut index = Vec::with_capacity(self.entries.len() * ENTRY_LEN);
        for e in &self.entries {
            index.extend_from_slice(&e.to_bytes());
        }
        self.file.write_all(&index)?;
        let meta_off = index_off + index.len() as u64;
        let meta_json = serde_json::to_vec(meta)?;
        self.file.write_all(&meta_json)?;
        self.file.write_all(&meta_off.to_le_bytes())?;
        self.file.write_all(&(meta_json.len() as u64).to_le_bytes())?;
        self.file.write_all(&index_off.to_le_bytes())?;
        self.file.write_all(&(index.len() as u64).to_le_bytes())?;
        self.file.write_all(END_MAGIC)?;
        self.file.flush()?;
        let total = meta_off + meta_json.len() as u64 + TRAILER_LEN;
        self.file.get_ref().sync_all().ok();
        Ok(total)
    }
}

pub struct ImageReader {
    pub path: PathBuf,
    pub meta: ImageMeta,
    pub entries: Vec<BlockEntry>,
    file: File,
}

/// Read only the metadata from an image (cheap; used for catalog scans).
pub fn read_meta(path: &Path) -> Result<ImageMeta> {
    let mut f = File::open(path)?;
    let (meta_off, meta_len, _, _) = read_trailer(&mut f)?;
    read_meta_at(&mut f, meta_off, meta_len)
}

fn read_trailer(f: &mut File) -> Result<(u64, u64, u64, u64)> {
    let len = f.metadata()?.len();
    if len < HEADER_LEN + TRAILER_LEN {
        bail!("file is too small to be a Mnemosyne image");
    }
    let mut head = [0u8; 8];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut head)?;
    if &head != MAGIC {
        bail!("not a Mnemosyne image (bad header)");
    }
    f.seek(SeekFrom::Start(len - TRAILER_LEN))?;
    let mut t = [0u8; TRAILER_LEN as usize];
    f.read_exact(&mut t)?;
    if &t[32..40] != END_MAGIC {
        bail!("image is incomplete or corrupt (missing trailer)");
    }
    let g = |i: usize| u64::from_le_bytes(t[i..i + 8].try_into().unwrap());
    let (meta_off, meta_len, index_off, index_len) = (g(0), g(8), g(16), g(24));
    if meta_off + meta_len > len || index_off + index_len > len {
        bail!("image trailer is corrupt");
    }
    Ok((meta_off, meta_len, index_off, index_len))
}

fn read_meta_at(f: &mut File, off: u64, len: u64) -> Result<ImageMeta> {
    f.seek(SeekFrom::Start(off))?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf).context("reading image metadata")?)
}

impl ImageReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let (meta_off, meta_len, index_off, index_len) = read_trailer(&mut file)?;
        let meta = read_meta_at(&mut file, meta_off, meta_len)?;
        file.seek(SeekFrom::Start(index_off))?;
        let mut raw = vec![0u8; index_len as usize];
        file.read_exact(&mut raw)?;
        let entries = raw.chunks_exact(ENTRY_LEN).map(BlockEntry::from_bytes).collect();
        Ok(ImageReader {
            path: path.to_path_buf(),
            meta,
            entries,
            file,
        })
    }

    /// Read and decode the payload of a locally stored block.
    pub fn read_stored(&mut self, entry: &BlockEntry, expected_len: usize, out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        match entry.flag {
            FLAG_ZERO => {
                out.resize(expected_len, 0);
            }
            FLAG_RAW => {
                out.resize(entry.stored as usize, 0);
                self.file.seek(SeekFrom::Start(entry.offset))?;
                self.file.read_exact(out)?;
            }
            FLAG_DEFLATE => {
                let mut comp = vec![0u8; entry.stored as usize];
                self.file.seek(SeekFrom::Start(entry.offset))?;
                self.file.read_exact(&mut comp)?;
                DeflateDecoder::new(&comp[..])
                    .read_to_end(out)
                    .context("decompressing block")?;
            }
            _ => bail!("block is not stored in this image"),
        }
        if out.len() != expected_len {
            bail!(
                "block length mismatch in {} (expected {}, got {})",
                self.path.display(),
                expected_len,
                out.len()
            );
        }
        Ok(())
    }
}

pub fn block_len(stream_len: u64, block_size: u32, idx: u64) -> usize {
    let start = idx * block_size as u64;
    (stream_len.saturating_sub(start)).min(block_size as u64) as usize
}

pub fn block_count(stream_len: u64, block_size: u32) -> u64 {
    (stream_len + block_size as u64 - 1) / block_size as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_detection() {
        assert!(is_zero(&[0u8; 1000]));
        let mut v = vec![0u8; 1000];
        v[999] = 1;
        assert!(!is_zero(&v));
        v[999] = 0;
        v[3] = 1;
        assert!(!is_zero(&v));
    }

    #[test]
    fn encode_roundtrip() {
        let data = vec![7u8; 100_000];
        let e = encode_block(&data, Compression::Medium, None);
        assert_eq!(e.entry_flag, FLAG_DEFLATE);
        let same = encode_block(&data, Compression::Medium, Some(&e.hash));
        assert_eq!(same.entry_flag, FLAG_INHERITED);
        let mut out = Vec::new();
        DeflateDecoder::new(&e.data[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn block_math() {
        assert_eq!(block_count(10, 4), 3);
        assert_eq!(block_len(10, 4, 2), 2);
        assert_eq!(block_len(10, 4, 0), 4);
    }
}
