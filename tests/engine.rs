use mnemosyne::filebackup::{self, FileRequest, Overwrite};
use mnemosyne::imaging::{self, ImageRequest};
use mnemosyne::jobs::Progress;
use mnemosyne::model::{BackupKind, Compression};
use mnemosyne::source::file_source_spec;
use mnemosyne::util::new_id;
use std::fs;
use std::path::PathBuf;

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("mnemosyne-test-{}", new_id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn fill(buf: &mut [u8], seed: u64) {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    for b in buf.iter_mut() {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *b = (x >> 56) as u8;
    }
}

const MIB: usize = 1 << 20;

fn make_disk(path: &PathBuf) -> Vec<u8> {
    let mut data = vec![0u8; 10 * MIB + 12345 * 512 / 512 * 0 + 4096];
    // Blocks: 0 random, 1 zero, 2 compressible, 3.. random, last partial random.
    fill(&mut data[0..MIB], 1);
    for (i, b) in data[2 * MIB..3 * MIB].iter_mut().enumerate() {
        *b = (i % 7) as u8;
    }
    let len = data.len();
    fill(&mut data[3 * MIB..6 * MIB], 3);
    fill(&mut data[9 * MIB..len], 9);
    fs::write(path, &data).unwrap();
    data
}

fn request(src: &PathBuf, dest: PathBuf, kind: BackupKind, parent: Option<PathBuf>) -> ImageRequest {
    ImageRequest {
        source: file_source_spec(src, "test").unwrap(),
        dest_file: dest,
        kind,
        parent,
        definition_id: None,
        definition_name: None,
        comment: String::new(),
        compression: Compression::Medium,
        verify: true,
    }
}

#[test]
fn image_full_incremental_differential_roundtrip() {
    let dir = temp_dir();
    let disk = dir.join("disk.raw");
    let mut state0 = make_disk(&disk);
    let p = Progress::new(false);

    let full = dir.join("full.mnimg");
    imaging::create_image(&request(&disk, full.clone(), BackupKind::Full, None), &p).unwrap();

    // Change block 1 and the partial last block.
    fill(&mut state0[MIB..2 * MIB], 100);
    let n = state0.len();
    fill(&mut state0[n - 100..n], 101);
    fs::write(&disk, &state0).unwrap();
    let inc1 = dir.join("inc1.mnimg");
    imaging::create_image(&request(&disk, inc1.clone(), BackupKind::Incremental, Some(full.clone())), &p).unwrap();
    let state1 = state0.clone();

    // Change block 4.
    fill(&mut state0[4 * MIB..5 * MIB], 200);
    fs::write(&disk, &state0).unwrap();
    let inc2 = dir.join("inc2.mnimg");
    imaging::create_image(&request(&disk, inc2.clone(), BackupKind::Incremental, Some(inc1.clone())), &p).unwrap();
    let state2 = state0.clone();

    let size_full = fs::metadata(&full).unwrap().len();
    let size_inc1 = fs::metadata(&inc1).unwrap().len();
    let size_inc2 = fs::metadata(&inc2).unwrap().len();
    assert!(size_inc1 < size_full, "incremental should be smaller than full");
    assert!(size_inc2 < size_inc1, "second incremental changes less data");

    // Differential from the full contains blocks changed in both steps.
    let diff = dir.join("diff.mnimg");
    imaging::create_image(&request(&disk, diff.clone(), BackupKind::Differential, Some(full.clone())), &p).unwrap();

    for (img, expect) in [(&full, make_disk_state0(&dir)), (&inc1, state1.clone()), (&inc2, state2.clone()), (&diff, state2.clone())] {
        let out = dir.join(format!("restore-{}.raw", new_id()));
        imaging::restore_to_file(img, &out, false, None, &p).unwrap();
        let got = fs::read(&out).unwrap();
        assert_eq!(got.len(), expect.len());
        assert!(got == expect, "restored data differs for {}", img.display());
    }

    // Dynamic VHD export reads back to the same disk contents.
    let vhd = dir.join("out.vhd");
    imaging::restore_to_file(&inc2, &vhd, true, None, &p).unwrap();
    let got = read_dynamic_vhd(&fs::read(&vhd).unwrap());
    assert!(got.len() >= state2.len());
    assert!(got[..state2.len()] == state2[..], "VHD contents differ");
    assert!(got[state2.len()..].iter().all(|&b| b == 0));

    fs::remove_dir_all(&dir).ok();
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
}

fn read_dynamic_vhd(v: &[u8]) -> Vec<u8> {
    assert_eq!(&v[0..8], b"conectix");
    assert_eq!(&v[v.len() - 512..v.len() - 504], b"conectix");
    assert_eq!(be32(v, 60), 3, "dynamic disk type");
    let size = u64::from_be_bytes(v[48..56].try_into().unwrap()) as usize;
    assert_eq!(&v[512..520], b"cxsparse");
    let entries = be32(v, 512 + 28) as usize;
    let block = be32(v, 512 + 32) as usize;
    let mut out = vec![0u8; size];
    for i in 0..entries {
        let e = be32(v, 1536 + i * 4);
        if e == u32::MAX {
            continue;
        }
        let data = e as usize * 512 + 512;
        let n = block.min(size - i * block);
        out[i * block..i * block + n].copy_from_slice(&v[data..data + n]);
    }
    out
}

fn make_disk_state0(dir: &PathBuf) -> Vec<u8> {
    let tmp = dir.join("state0.raw");
    make_disk(&tmp)
}

#[test]
fn missing_parent_is_reported() {
    let dir = temp_dir();
    let disk = dir.join("disk.raw");
    make_disk(&disk);
    let p = Progress::new(false);
    let full = dir.join("full.mnimg");
    imaging::create_image(&request(&disk, full.clone(), BackupKind::Full, None), &p).unwrap();
    let inc = dir.join("inc.mnimg");
    imaging::create_image(&request(&disk, inc.clone(), BackupKind::Incremental, Some(full.clone())), &p).unwrap();
    fs::remove_file(&full).unwrap();
    let err = imaging::open_chain(&inc).err().expect("chain must fail").to_string();
    assert!(err.contains("missing"), "{}", err);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn corruption_is_detected() {
    let dir = temp_dir();
    let disk = dir.join("disk.raw");
    make_disk(&disk);
    let p = Progress::new(false);
    let mut req = request(&disk, dir.join("a.mnimg"), BackupKind::Full, None);
    req.compression = Compression::None;
    imaging::create_image(&req, &p).unwrap();
    let mut bytes = fs::read(&req.dest_file).unwrap();
    bytes[20_000] ^= 0xFF;
    fs::write(&req.dest_file, &bytes).unwrap();
    assert!(imaging::verify_image(&req.dest_file, &p).is_err());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn cancel_leaves_no_partial_file() {
    let dir = temp_dir();
    let disk = dir.join("disk.raw");
    make_disk(&disk);
    let p = Progress::new(false);
    p.cancel();
    let req = request(&disk, dir.join("c.mnimg"), BackupKind::Full, None);
    assert!(imaging::create_image(&req, &p).is_err());
    let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert!(!leftovers.iter().any(|n| n.starts_with("c.")), "{:?}", leftovers);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn file_backup_full_incremental_restore() {
    let dir = temp_dir();
    let src = dir.join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("a.txt"), "alpha").unwrap();
    fs::write(src.join("skip.tmp"), "junk").unwrap();
    fs::write(src.join("sub").join("b.txt"), "bravo").unwrap();
    let p = Progress::new(false);
    let dest = dir.join("backups");
    let mk = |dest_file: PathBuf, kind, parent| FileRequest {
        sources: vec![src.to_string_lossy().to_string()],
        include: vec![],
        exclude: vec!["*.tmp".into()],
        dest_file,
        kind,
        parent,
        definition_id: None,
        definition_name: None,
        comment: String::new(),
        compression: Compression::Medium,
        verify: true,
    };
    let full = dest.join("f.mnbak");
    filebackup::create_file_backup(&mk(full.clone(), BackupKind::Full, None), &p).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(1100));
    fs::write(src.join("a.txt"), "alpha-changed").unwrap();
    fs::write(src.join("c.txt"), "charlie").unwrap();
    fs::remove_file(src.join("sub").join("b.txt")).unwrap();
    let inc = dest.join("i.mnbak");
    filebackup::create_file_backup(&mk(inc.clone(), BackupKind::Incremental, Some(full.clone())), &p).unwrap();

    let meta = filebackup::read_meta(&inc).unwrap();
    let stored: Vec<_> = meta.entries.iter().filter(|e| e.stored).collect();
    assert_eq!(stored.len(), 2, "only a.txt and c.txt changed");
    assert!(!meta.entries.iter().any(|e| e.path.ends_with("skip.tmp")));
    assert!(!meta.entries.iter().any(|e| e.path.ends_with("b.txt")));

    let out = dir.join("restored");
    filebackup::restore_files(&inc, None, Some(&out), Overwrite::Always, &p).unwrap();
    let find = |name: &str| -> Option<String> {
        walkdir::WalkDir::new(&out)
            .into_iter()
            .flatten()
            .find(|e| e.file_name().to_string_lossy() == name)
            .map(|e| fs::read_to_string(e.path()).unwrap())
    };
    assert_eq!(find("a.txt").as_deref(), Some("alpha-changed"));
    assert_eq!(find("c.txt").as_deref(), Some("charlie"));
    assert_eq!(find("b.txt"), None);

    // Restoring the full backup brings back the old content.
    let out2 = dir.join("restored-full");
    filebackup::restore_files(&full, None, Some(&out2), Overwrite::Always, &p).unwrap();
    let old = walkdir::WalkDir::new(&out2)
        .into_iter()
        .flatten()
        .find(|e| e.file_name().to_string_lossy() == "a.txt")
        .map(|e| fs::read_to_string(e.path()).unwrap());
    assert_eq!(old.as_deref(), Some("alpha"));
    fs::remove_dir_all(&dir).ok();
}
