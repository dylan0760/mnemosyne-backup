//! Update checker: looks up the latest GitHub release, downloads the MSI and verifies its
//! SHA-256 checksum before it may be installed. Sends nothing except the HTTPS requests.

use crate::http;
use crate::jobs::Progress;
use crate::util;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// GitHub repository that publishes releases ("owner/name").
pub const DEFAULT_REPO: &str = "dylan0760/mnemosyne-backup";

pub fn repo() -> String {
    std::env::var("MNEMOSYNE_UPDATE_REPO").ok().filter(|s| s.contains('/')).unwrap_or_else(|| DEFAULT_REPO.to_string())
}

pub fn releases_page() -> String {
    format!("https://github.com/{}/releases", repo())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// Pre-release suffix such as "beta.1" (empty for a normal release).
    pub pre: String,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, p.to_string()),
            None => (s, String::new()),
        };
        let mut it = core.split('.');
        let major = it.next()?.parse().ok()?;
        let minor = it.next().unwrap_or("0").parse().ok()?;
        let patch = it.next().unwrap_or("0").parse().ok()?;
        if it.next().is_some() {
            return None;
        }
        Some(Version { major, minor, patch, pre })
    }

    pub fn current() -> Version {
        Version::parse(util::APP_VERSION).expect("valid package version")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre)?;
        }
        Ok(())
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(o.major, o.minor, o.patch))
            .then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&o.pre),
            })
    }
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// SHA-256 reported by GitHub for the asset, if any (lowercase hex).
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub title: String,
    pub notes: String,
    pub page_url: String,
    pub published: String,
    pub msi: Option<Asset>,
    pub checksum: Option<Asset>,
}

impl Release {
    pub fn is_newer_than_current(&self) -> bool {
        self.version > Version::current()
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

pub fn parse_release(json: &[u8]) -> Result<Release> {
    let v: Value = serde_json::from_slice(json).context("unexpected response from GitHub")?;
    let tag = s(&v, "tag_name");
    let version = Version::parse(&tag).ok_or_else(|| anyhow!("the latest release has an unrecognised version tag '{}'", tag))?;
    let mut assets = Vec::new();
    if let Some(list) = v.get("assets").and_then(|a| a.as_array()) {
        for a in list {
            let digest = s(a, "digest");
            assets.push(Asset {
                name: s(a, "name"),
                url: s(a, "browser_download_url"),
                size: a.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
                sha256: digest.strip_prefix("sha256:").map(|h| h.to_lowercase()).filter(|h| is_sha256_hex(h)),
            });
        }
    }
    let msi = assets.iter().find(|a| a.name.to_lowercase().ends_with(".msi")).cloned();
    let checksum = msi.as_ref().and_then(|m| {
        let want = format!("{}.sha256", m.name).to_lowercase();
        assets.iter().find(|a| a.name.to_lowercase() == want).cloned()
    });
    Ok(Release {
        title: { let t = s(&v, "name"); if t.is_empty() { tag.clone() } else { t } },
        tag,
        version,
        notes: s(&v, "body"),
        page_url: s(&v, "html_url"),
        published: s(&v, "published_at"),
        msi,
        checksum,
    })
}

const API_HEADERS: [(&str, &str); 2] = [("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")];

/// Ask GitHub for the latest published release.
pub fn fetch_latest() -> Result<Release> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", repo());
    let (status, body) = http::get_bytes(&url, &API_HEADERS, 4 << 20)?;
    match status {
        200 => parse_release(&body),
        404 => bail!(
            "No published release was found at github.com/{}. The repository may be private (updates can only be checked for public repositories) or have no releases yet.",
            repo()
        ),
        403 | 429 => bail!("GitHub is limiting requests from this network right now. Try again later."),
        s => bail!("GitHub returned an unexpected response (HTTP {}).", s),
    }
}

pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Read a `sha256sum`-style file ("<hex>  <name>") and return the hash for `file_name`
/// (or the only hash in the file).
pub fn parse_checksum(text: &str, file_name: &str) -> Option<String> {
    let mut only = None;
    let mut count = 0;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(h) = parts.next() else { continue };
        if !is_sha256_hex(h) {
            continue;
        }
        count += 1;
        let name = parts.next().unwrap_or("").trim_start_matches('*');
        if name.eq_ignore_ascii_case(file_name) {
            return Some(h.to_lowercase());
        }
        only = Some(h.to_lowercase());
    }
    if count == 1 { only } else { None }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(util::hex(&h.finalize()))
}

/// The SHA-256 the download must match: from the published `.sha256` file, cross-checked with
/// GitHub's own digest when both exist.
fn expected_hash(asset: &Asset, checksum: Option<&Asset>) -> Result<String> {
    let from_file = match checksum {
        Some(c) => {
            let (status, body) = http::get_bytes(&c.url, &[], 64 * 1024)?;
            if status != 200 {
                bail!("could not download the checksum file (HTTP {})", status);
            }
            Some(
                parse_checksum(&String::from_utf8_lossy(&body), &asset.name)
                    .ok_or_else(|| anyhow!("the checksum file for {} is not in the expected format", asset.name))?,
            )
        }
        None => None,
    };
    match (from_file, &asset.sha256) {
        (Some(a), Some(b)) if &a != b => bail!("the published checksums for {} disagree; the update was not installed", asset.name),
        (Some(a), _) => Ok(a),
        (None, Some(b)) => Ok(b.clone()),
        (None, None) => bail!("this release has no checksum for {}, so it cannot be verified and was not installed", asset.name),
    }
}

/// Download `asset` into `dir` and verify it. The file is only kept if the checksum matches.
pub fn download_verified(asset: &Asset, checksum: Option<&Asset>, dir: &Path, progress: &Arc<Progress>) -> Result<PathBuf> {
    if asset.name.contains(['/', '\\', ':']) || asset.name.starts_with('.') {
        bail!("unexpected file name '{}'", asset.name);
    }
    progress.set_phase("Getting checksum");
    let expected = expected_hash(asset, checksum)?;

    std::fs::create_dir_all(dir)?;
    let dest = dir.join(&asset.name);
    let part = dir.join(format!("{}.part", asset.name));
    progress.reset_counters();
    progress.set_total(asset.size.max(1));
    progress.set_phase(format!("Downloading {}", asset.name));
    let r = (|| -> Result<()> {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&part)?);
        let p = progress.clone();
        let status = http::get(&asset.url, &[("Accept", "application/octet-stream")], &mut f, &mut |done, total| {
            p.check()?;
            if let Some(t) = total {
                p.set_total(t);
            }
            let prev = p.done();
            p.add(done.saturating_sub(prev));
            Ok(())
        })?;
        f.flush()?;
        if status != 200 {
            bail!("download failed (HTTP {})", status);
        }
        Ok(())
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }

    progress.set_phase("Verifying download");
    let actual = sha256_file(&part)?;
    if actual != expected {
        let _ = std::fs::remove_file(&part);
        bail!("the downloaded file failed verification (SHA-256 mismatch) and was deleted. Try again later.");
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&part, &dest)?;
    progress.info(format!("Verified SHA-256 {}", actual));
    Ok(dest)
}

pub fn download_dir() -> PathBuf {
    std::env::temp_dir().join("MnemosyneUpdate")
}

/// Download and verify the installer of `rel`.
pub fn download_update(rel: &Release, progress: &Arc<Progress>) -> Result<PathBuf> {
    let msi = rel.msi.as_ref().ok_or_else(|| anyhow!("release {} has no Windows installer (.msi) attached", rel.tag))?;
    download_verified(msi, rel.checksum.as_ref(), &download_dir(), progress)
}

/// Start the Windows Installer for a verified MSI. The caller should exit afterwards so files
/// are not in use during the upgrade.
pub fn launch_installer(msi: &Path) -> Result<()> {
    std::process::Command::new("msiexec")
        .arg("/i")
        .arg(msi)
        .spawn()
        .context("starting Windows Installer")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_order() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("v0.3.0") > v("0.2.0"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("0.2.1") > v("0.2.0"));
        assert!(v("0.3.0") > v("0.3.0-beta.2"));
        assert!(v("0.3.0-beta.2") > v("0.3.0-beta.1"));
        assert_eq!(v("v1.2"), v("1.2.0"));
        assert!(Version::parse("latest").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
    }

    #[test]
    fn checksum_files() {
        let h = "f719431542b650f31771844396b6495b78522708191e63f20f4ed1287b1888b8";
        assert_eq!(parse_checksum(&format!("{}  Mnemosyne.msi\n", h), "Mnemosyne.msi").as_deref(), Some(h));
        assert_eq!(parse_checksum(&format!("{} *Mnemosyne.msi", h.to_uppercase()), "mnemosyne.msi").as_deref(), Some(h));
        assert_eq!(parse_checksum(h, "x.msi").as_deref(), Some(h));
        assert_eq!(parse_checksum("not a hash  x.msi", "x.msi"), None);
        let two = format!("{} a.msi\n{} b.msi\n", h, h.replace("f", "e"));
        assert_eq!(parse_checksum(&two, "c.msi"), None);
    }

    #[test]
    fn release_json() {
        let json = br#"{
            "tag_name": "v0.3.0", "name": "Mnemosyne Backup 0.3.0", "body": "Notes",
            "html_url": "https://github.com/o/r/releases/tag/v0.3.0", "published_at": "2026-11-10T00:00:00Z",
            "assets": [
              {"name": "MnemosyneBackup-0.3.0-x64.msi", "size": 100, "browser_download_url": "https://github.com/o/r/releases/download/v0.3.0/MnemosyneBackup-0.3.0-x64.msi",
               "digest": "sha256:F719431542B650F31771844396B6495B78522708191E63F20F4ED1287B1888B8"},
              {"name": "MnemosyneBackup-0.3.0-x64.msi.sha256", "size": 97, "browser_download_url": "https://github.com/o/r/releases/download/v0.3.0/MnemosyneBackup-0.3.0-x64.msi.sha256"}
            ]}"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.version, Version::parse("0.3.0").unwrap());
        assert_eq!(r.msi.as_ref().unwrap().sha256.as_deref(), Some("f719431542b650f31771844396b6495b78522708191e63f20f4ed1287b1888b8"));
        assert!(r.checksum.is_some());
        assert!(r.is_newer_than_current() == (Version::parse("0.3.0").unwrap() > Version::current()));
    }
}
