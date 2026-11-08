//! Disk image engine: create, verify, restore, clone and export.

use crate::diskio::{self, DiskTarget, FileTarget, TargetWriter, VolumeTarget};
use crate::image::*;
use crate::jobs::Progress;
use crate::model::*;
use crate::source::*;
use crate::util;
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const IMAGE_EXT: &str = "mnimg";

pub struct ImageRequest {
    pub source: DiskSourceSpec,
    pub dest_file: PathBuf,
    pub kind: BackupKind,
    pub parent: Option<PathBuf>,
    pub definition_id: Option<String>,
    pub definition_name: Option<String>,
    pub comment: String,
    pub compression: Compression,
    pub verify: bool,
}

type StreamKey = (StreamRole, u64, u64);

fn key_of(d: &StreamDesc) -> StreamKey {
    (d.role, d.offset, d.length)
}

fn encode_batch(bufs: &[Vec<u8>], parents: &[Option<Hash>], comp: Compression, threads: usize) -> Vec<EncodedBlock> {
    let n = bufs.len();
    let per = ((n + threads - 1) / threads).max(1);
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..n)
            .step_by(per)
            .map(|st| {
                let en = (st + per).min(n);
                let b = &bufs[st..en];
                let p = &parents[st..en];
                s.spawn(move || {
                    b.iter()
                        .zip(p)
                        .map(|(raw, par)| encode_block(raw, comp, par.as_ref()))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
    })
}

pub fn create_image(req: &ImageRequest, progress: &Arc<Progress>) -> Result<PathBuf> {
    let mut parent = match (req.kind, &req.parent) {
        (BackupKind::Full, _) => None,
        (_, Some(p)) => Some(ImageReader::open(p).with_context(|| format!("opening parent backup {}", p.display()))?),
        (_, None) => bail!("a {} backup needs a parent backup", req.kind.label()),
    };

    progress.set_phase(format!("Preparing {} image", req.kind.label().to_lowercase()));
    let mut source = DiskProvider::open(&req.source, Some(progress.clone()))?;
    let bs = source.block_size();

    if let Some(pr) = &parent {
        if pr.meta.block_size != bs {
            bail!("parent backup uses a different block size; create a full backup instead");
        }
        let ok = source.streams().len() == pr.meta.streams.len()
            && source.streams().iter().all(|d| {
                pr.meta
                    .streams
                    .iter()
                    .any(|s| (s.role, s.offset, s.length) == key_of(d))
            });
        if !ok {
            bail!("the disk layout has changed since the parent backup; create a new full backup");
        }
    }

    let streams: Vec<StreamDesc> = source.streams().to_vec();
    let total: u64 = streams.iter().map(|s| s.length).sum();
    progress.reset_counters();
    progress.set_total(total);

    let tmp = req.dest_file.with_extension(format!("{}.tmp", IMAGE_EXT));
    let mut writer = ImageWriter::create(&tmp)?;
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 8);
    let batch = threads * 2;

    let result = (|| -> Result<Vec<StreamMeta>> {
        let mut metas = Vec::new();
        let mut bufs: Vec<Vec<u8>> = Vec::new();
        progress.set_phase("Imaging");
        for (si, s) in streams.iter().enumerate() {
            let nblocks = block_count(s.length, bs);
            let first_entry = writer.entries.len() as u64;
            let parent_first = parent.as_ref().and_then(|p| {
                p.meta
                    .streams
                    .iter()
                    .find(|ps| (ps.role, ps.offset, ps.length) == key_of(s))
                    .map(|ps| ps.first_entry)
            });
            let mut idx = 0u64;
            while idx < nblocks {
                progress.check()?;
                let n = (batch as u64).min(nblocks - idx) as usize;
                if bufs.len() < n {
                    bufs.resize_with(n, Vec::new);
                }
                let mut bytes = 0u64;
                for j in 0..n {
                    source.read_block(si, idx + j as u64, &mut bufs[j])?;
                    bytes += bufs[j].len() as u64;
                }
                let parents: Vec<Option<Hash>> = (0..n)
                    .map(|j| match (&parent, parent_first) {
                        (Some(p), Some(pf)) => {
                            let e = &p.entries[(pf + idx + j as u64) as usize];
                            if e.flag == FLAG_ZERO {
                                None
                            } else {
                                Some(e.hash)
                            }
                        }
                        _ => None,
                    })
                    .collect();
                for e in encode_batch(&bufs[..n], &parents, req.compression, threads) {
                    writer.push_encoded(e)?;
                }
                progress.add(bytes);
                idx += n as u64;
            }
            metas.push(StreamMeta {
                role: s.role,
                offset: s.offset,
                length: s.length,
                block_count: nblocks,
                first_entry,
                part: s.part.clone(),
            });
        }
        Ok(metas)
    })();

    drop(source);
    let metas = match result {
        Ok(m) => m,
        Err(e) => {
            drop(writer);
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };

    let (set_id, parent_id, parent_file) = match parent.take() {
        Some(p) => (
            p.meta.set_id.clone(),
            Some(p.meta.image_id.clone()),
            p.path.file_name().map(|n| n.to_string_lossy().to_string()),
        ),
        None => (util::new_id(), None, None),
    };
    let meta = ImageMeta {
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
        block_size: bs,
        compression: req.compression,
        disk: req.source.disk.clone(),
        streams: metas,
    };
    progress.set_phase("Finalising image");
    let size = writer.finish(&meta).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e
    })?;
    if req.dest_file.exists() {
        let _ = std::fs::remove_file(&tmp);
        bail!("{} already exists", req.dest_file.display());
    }
    std::fs::rename(&tmp, &req.dest_file).with_context(|| format!("renaming to {}", req.dest_file.display()))?;
    progress.info(format!(
        "Image written: {} ({})",
        req.dest_file.display(),
        util::human_size(size)
    ));

    if req.verify {
        verify_image(&req.dest_file, progress)?;
    }
    Ok(req.dest_file.clone())
}

// ---------------------------------------------------------------------------------------
// Chains
// ---------------------------------------------------------------------------------------

pub struct ImageChain {
    /// Index 0 is the selected image, followed by its ancestors (newest first).
    pub images: Vec<ImageReader>,
}

pub fn find_parent(child_path: &Path, meta: &ImageMeta) -> Result<PathBuf> {
    let dir = child_path.parent().unwrap_or_else(|| Path::new("."));
    let want = meta.parent_id.clone().ok_or_else(|| anyhow!("image has no parent"))?;
    if let Some(name) = &meta.parent_file {
        let p = dir.join(name);
        if let Ok(m) = read_meta(&p) {
            if m.image_id == want {
                return Ok(p);
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == IMAGE_EXT).unwrap_or(false) {
                if let Ok(m) = read_meta(&p) {
                    if m.image_id == want {
                        return Ok(p);
                    }
                }
            }
        }
    }
    bail!(
        "A required earlier backup in this set is missing: {} (id {}). Incremental and differential images need every earlier image in their set.",
        meta.parent_file.clone().unwrap_or_default(),
        want
    )
}

pub fn open_chain(path: &Path) -> Result<ImageChain> {
    let mut images = vec![ImageReader::open(path)?];
    loop {
        let last = images.last().unwrap();
        if last.meta.kind == BackupKind::Full || last.meta.parent_id.is_none() {
            break;
        }
        let p = find_parent(&last.path, &last.meta)?;
        images.push(ImageReader::open(&p)?);
        if images.len() > 5000 {
            bail!("backup chain is unreasonably long");
        }
    }
    Ok(ImageChain { images })
}

impl ImageChain {
    pub fn meta(&self) -> &ImageMeta {
        &self.images[0].meta
    }

    fn read(&mut self, key: StreamKey, idx: u64, buf: &mut Vec<u8>) -> Result<()> {
        for img in self.images.iter_mut() {
            let bs = img.meta.block_size;
            let Some(s) = img
                .meta
                .streams
                .iter()
                .find(|s| (s.role, s.offset, s.length) == key)
            else {
                bail!("partition layout differs between images of the same set");
            };
            let entry = img.entries[(s.first_entry + idx) as usize];
            let len = block_len(s.length, bs, idx);
            match entry.flag {
                FLAG_INHERITED => continue,
                FLAG_ZERO => {
                    buf.clear();
                    buf.resize(len, 0);
                    return Ok(());
                }
                _ => {
                    img.read_stored(&entry, len, buf)?;
                    if sha256(buf) != entry.hash {
                        bail!(
                            "checksum mismatch in {} (block {}); the image is damaged",
                            img.path.display(),
                            idx
                        );
                    }
                    return Ok(());
                }
            }
        }
        bail!("block {} could not be found in the image chain", idx)
    }
}

pub struct ImageProvider {
    pub chain: ImageChain,
    descs: Vec<StreamDesc>,
}

impl ImageProvider {
    pub fn open(path: &Path) -> Result<Self> {
        let chain = open_chain(path)?;
        let descs = chain
            .meta()
            .streams
            .iter()
            .map(|s| StreamDesc {
                role: s.role,
                offset: s.offset,
                length: s.length,
                part: s.part.clone(),
            })
            .collect();
        Ok(ImageProvider { chain, descs })
    }
}

impl BlockSource for ImageProvider {
    fn streams(&self) -> &[StreamDesc] {
        &self.descs
    }
    fn block_size(&self) -> u32 {
        self.chain.meta().block_size
    }
    fn read_block(&mut self, stream: usize, idx: u64, buf: &mut Vec<u8>) -> Result<()> {
        let key = key_of(&self.descs[stream]);
        self.chain.read(key, idx, buf)
    }
}

// ---------------------------------------------------------------------------------------
// Verify
// ---------------------------------------------------------------------------------------

pub fn verify_image(path: &Path, progress: &Arc<Progress>) -> Result<String> {
    progress.set_phase(format!("Verifying {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
    let mut chain = open_chain(path)?;
    let total: u64 = chain
        .images
        .iter()
        .map(|i| i.entries.iter().map(|e| e.stored as u64).sum::<u64>())
        .sum();
    progress.reset_counters();
    progress.set_total(total.max(1));
    let mut buf = Vec::new();
    let mut blocks = 0u64;
    for img in chain.images.iter_mut() {
        let streams = img.meta.streams.clone();
        let bs = img.meta.block_size;
        for s in &streams {
            for i in 0..s.block_count {
                progress.check()?;
                let e = img.entries[(s.first_entry + i) as usize];
                if e.flag == FLAG_RAW || e.flag == FLAG_DEFLATE {
                    img.read_stored(&e, block_len(s.length, bs, i), &mut buf)?;
                    if sha256(&buf) != e.hash {
                        bail!("verification failed: block {} in {} is corrupt", i, img.path.display());
                    }
                    blocks += 1;
                    progress.add(e.stored as u64);
                }
            }
        }
    }
    let msg = format!("Verified {} blocks in {} image file(s): no errors", blocks, chain.images.len());
    progress.info(&msg);
    Ok(msg)
}

// ---------------------------------------------------------------------------------------
// Copy engine (restore and clone)
// ---------------------------------------------------------------------------------------

pub struct PlanItem {
    pub stream: usize,
    pub target_offset: u64,
}

pub fn copy_streams(
    src: &mut dyn BlockSource,
    items: &[PlanItem],
    w: &mut dyn TargetWriter,
    progress: &Progress,
) -> Result<()> {
    let bs = src.block_size();
    let mut buf = Vec::new();
    for it in items {
        let len = src.streams()[it.stream].length;
        let n = block_count(len, bs);
        for i in 0..n {
            progress.check()?;
            src.read_block(it.stream, i, &mut buf)?;
            if !(w.skip_zero() && is_zero(&buf)) {
                w.write_at(it.target_offset + i * bs as u64, &buf)
                    .with_context(|| format!("writing at offset {}", it.target_offset + i * bs as u64))?;
            }
            progress.add(buf.len() as u64);
        }
    }
    Ok(())
}

fn total_of(src: &dyn BlockSource, items: &[PlanItem]) -> u64 {
    items.iter().map(|i| src.streams()[i.stream].length).sum()
}

/// Geometry the partitions will have on the target disk.
pub struct DiskPlan {
    pub number: u32,
    /// (source stream index, partition geometry on the target)
    pub parts: Vec<(usize, PartInfo)>,
    /// Existing partitions on the target that are left untouched (kept in the new table).
    pub keep: Vec<PartInfo>,
    pub extend_filesystems: bool,
}

pub fn check_disk_plan(plan: &DiskPlan, src: &dyn BlockSource, image_path: Option<&Path>) -> Result<crate::disk::Disk> {
    let disks = crate::disk::enumerate_disks();
    let target = disks
        .into_iter()
        .find(|d| d.info.number == plan.number)
        .ok_or_else(|| anyhow!("Disk {} was not found", plan.number))?;
    if target.is_system_disk {
        bail!(
            "Disk {} contains the running Windows installation and cannot be overwritten while Windows is running.",
            plan.number
        );
    }
    if let Some(p) = image_path {
        if let Some(letter) = drive_letter_of(p) {
            if let Some((dn, _, _)) = crate::disk::locate_letter(&letter) {
                if dn == plan.number {
                    bail!("The backup file is stored on Disk {}, which is the restore target.", plan.number);
                }
            }
        }
    }
    let sector = target.info.sector_size as u64;
    let lo = 34 * sector;
    let hi = target.info.size.saturating_sub(34 * sector);
    let mut spans: Vec<(u64, u64)> = Vec::new();
    for (si, p) in &plan.parts {
        let sl = src.streams()[*si].length;
        if p.length < sl {
            bail!("A target partition is smaller than the data being restored. Shrinking file systems is not supported.");
        }
        if p.offset % sector != 0 || p.length % sector != 0 {
            bail!("Partition boundaries must be aligned to {} bytes", sector);
        }
        if p.offset < lo || p.offset + p.length > hi {
            bail!("A partition does not fit on Disk {} ({} available)", plan.number, util::human_size(target.info.size));
        }
        spans.push((p.offset, p.offset + p.length));
    }
    for k in &plan.keep {
        spans.push((k.offset, k.offset + k.length));
    }
    spans.sort();
    for w in spans.windows(2) {
        if w[0].1 > w[1].0 {
            bail!("Partitions overlap in the planned layout");
        }
    }
    Ok(target)
}

fn drive_letter_of(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        Some(s[..2].to_uppercase())
    } else {
        None
    }
}

/// Write `plan` to a physical disk from any block source (image restore and live clone).
pub fn write_to_disk(
    src: &mut dyn BlockSource,
    source_disk: &DiskInfo,
    plan: &DiskPlan,
    image_path: Option<&Path>,
    progress: &Arc<Progress>,
) -> Result<String> {
    let target = check_disk_plan(plan, src, image_path)?;

    let head_idx = src.streams().iter().position(|s| s.role == StreamRole::DiskHead);
    let mut head: Option<Vec<u8>> = None;
    if let Some(h) = head_idx {
        let mut b = Vec::new();
        src.read_block(h, 0, &mut b)?;
        head = Some(b);
    }

    let items: Vec<PlanItem> = plan
        .parts
        .iter()
        .map(|(si, p)| PlanItem {
            stream: *si,
            target_offset: p.offset,
        })
        .collect();
    progress.reset_counters();
    progress.set_total(total_of(src, &items).max(1));

    progress.set_phase(format!("Locking and clearing Disk {}", plan.number));
    let mut t = DiskTarget::open(plan.number)?;
    progress.set_phase(format!("Writing {} partition(s) to Disk {}", items.len(), plan.number));
    copy_streams(src, &items, &mut t, progress)?;

    progress.set_phase("Writing partition table");
    let style = source_disk.style.unwrap_or(PartStyle::Gpt);
    let style = if style == PartStyle::Raw { PartStyle::Gpt } else { style };
    // Enlarged partitions are first written at their original size; Windows then grows the
    // partition and its file system together (see below).
    let mut parts: Vec<PartInfo> = plan
        .parts
        .iter()
        .map(|(si, p)| {
            let mut q = p.clone();
            let sl = src.streams()[*si].length;
            if plan.extend_filesystems && q.length > sl {
                q.length = sl;
            }
            q
        })
        .collect();
    parts.extend(plan.keep.iter().cloned());
    parts.sort_by_key(|p| p.offset);
    if style == PartStyle::Mbr && parts.len() > 4 {
        bail!("MBR disks support at most four primary partitions");
    }
    t.apply_layout(
        style,
        &source_disk.disk_id,
        target.info.size,
        target.info.sector_size,
        &parts,
        head.as_deref(),
    )?;
    drop(t);

    if plan.extend_filesystems {
        for (si, p) in &plan.parts {
            if p.length > src.streams()[*si].length {
                progress.set_phase(format!("Extending partition at {} to {}", util::human_size(p.offset), util::human_size(p.length)));
                if let Err(e) = diskio::extend_filesystem(plan.number, p.offset, p.length) {
                    progress.warn(format!(
                        "Could not extend the file system automatically ({}). Extend the volume in Disk Management.",
                        e
                    ));
                }
            }
        }
    }
    Ok(format!("Restored {} partition(s) to Disk {}", plan.parts.len(), plan.number))
}

// ---------------------------------------------------------------------------------------
// High-level restore entry points
// ---------------------------------------------------------------------------------------

/// Restore selected streams (all by default) into a raw disk image file, optionally as a fixed VHD.
pub fn restore_to_file(
    image: &Path,
    dest: &Path,
    vhd: bool,
    only_partitions: Option<&[u64]>,
    progress: &Arc<Progress>,
) -> Result<String> {
    progress.set_phase("Reading image set");
    let mut src = ImageProvider::open(image)?;
    let disk_size = src.chain.meta().disk.size;
    let streams = src.streams().to_vec();
    let items: Vec<PlanItem> = streams
        .iter()
        .enumerate()
        .filter(|(_, s)| match (s.role, only_partitions) {
            (StreamRole::Partition, Some(sel)) => sel.contains(&s.offset),
            _ => true,
        })
        .map(|(i, s)| PlanItem {
            stream: i,
            target_offset: s.offset,
        })
        .collect();
    if items.is_empty() {
        bail!("nothing selected to restore");
    }
    let size = if disk_size > 0 {
        disk_size
    } else {
        streams.iter().map(|s| s.offset + s.length).max().unwrap_or(0)
    };
    progress.reset_counters();
    progress.set_total(total_of(&src, &items).max(1));
    progress.set_phase(format!("Writing {}", dest.display()));
    let r = if vhd {
        let mut t = crate::vhd::DynamicVhd::create(dest, size)?;
        copy_streams(&mut src, &items, &mut t, progress).and_then(|_| t.finish())
    } else {
        let mut t = FileTarget::create(dest, size)?;
        copy_streams(&mut src, &items, &mut t, progress)
    };
    if let Err(e) = r {
        let _ = std::fs::remove_file(dest);
        return Err(e);
    }
    Ok(format!("Wrote {} ({})", dest.display(), util::human_size(size)))
}

/// Restore one partition from an image over an existing volume (e.g. `\\.\E:`).
pub fn restore_to_volume(image: &Path, part_offset: u64, volume: &str, progress: &Arc<Progress>) -> Result<String> {
    let mut src = ImageProvider::open(image)?;
    let idx = src
        .streams()
        .iter()
        .position(|s| s.role == StreamRole::Partition && s.offset == part_offset)
        .ok_or_else(|| anyhow!("partition not found in image"))?;
    let len = src.streams()[idx].length;
    progress.set_phase(format!("Locking {}", volume));
    let mut t = VolumeTarget::open(volume)?;
    if let Some(l) = t.length() {
        if l < len {
            bail!("The target volume ({}) is smaller than the image partition ({}).", util::human_size(l), util::human_size(len));
        }
    }
    let items = vec![PlanItem { stream: idx, target_offset: 0 }];
    progress.reset_counters();
    progress.set_total(len.max(1));
    progress.set_phase(format!("Restoring partition to {}", volume));
    copy_streams(&mut src, &items, &mut t, progress)?;
    Ok(format!("Restored partition to {}", volume))
}

pub fn restore_to_disk(image: &Path, plan: &DiskPlan, progress: &Arc<Progress>) -> Result<String> {
    progress.set_phase("Reading image set");
    let mut src = ImageProvider::open(image)?;
    let disk = src.chain.meta().disk.clone();
    write_to_disk(&mut src, &disk, plan, Some(image), progress)
}

pub fn clone_disk(spec: &DiskSourceSpec, plan: &DiskPlan, progress: &Arc<Progress>) -> Result<String> {
    if spec.disk.number == plan.number {
        bail!("The source and target disk are the same");
    }
    progress.set_phase("Preparing clone");
    let mut src = DiskProvider::open(spec, Some(progress.clone()))?;
    write_to_disk(&mut src, &spec.disk, plan, None, progress)
}

/// Build the default "exact offsets" plan for restoring selected partitions of an image to a disk.
pub fn exact_plan(src: &dyn BlockSource, number: u32, selected_offsets: &[u64]) -> DiskPlan {
    let parts = src
        .streams()
        .iter()
        .enumerate()
        .filter(|(_, s)| s.role == StreamRole::Partition && selected_offsets.contains(&s.offset))
        .filter_map(|(i, s)| {
            s.part.as_ref().map(|p| {
                let mut q = p.clone();
                q.offset = s.offset;
                q.length = s.length;
                (i, q)
            })
        })
        .collect();
    DiskPlan {
        number,
        parts,
        keep: vec![],
        extend_filesystems: false,
    }
}
