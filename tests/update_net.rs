//! Network tests for the updater. Skipped by default; run with:
//!   cargo test --test update_net -- --ignored
//! They use a public project's release (ripgrep) because it publishes `.sha256` files.

use mnemosyne::http;
use mnemosyne::jobs::Progress;
use mnemosyne::update::{download_verified, Asset};
use serde_json::Value;

fn ripgrep_windows_assets() -> (Asset, Asset) {
    let (status, body) = http::get_bytes(
        "https://api.github.com/repos/BurntSushi/ripgrep/releases/latest",
        &[("Accept", "application/vnd.github+json")],
        4 << 20,
    )
    .unwrap();
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    let assets = v["assets"].as_array().unwrap();
    let pick = |pred: &dyn Fn(&str) -> bool| -> Asset {
        let a = assets.iter().find(|a| pred(a["name"].as_str().unwrap())).expect("asset");
        Asset {
            name: a["name"].as_str().unwrap().to_string(),
            url: a["browser_download_url"].as_str().unwrap().to_string(),
            size: a["size"].as_u64().unwrap(),
            sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|s| s.to_string()),
        }
    };
    let zip = pick(&|n| n.ends_with("x86_64-pc-windows-msvc.zip"));
    let sum = pick(&|n| n.ends_with("x86_64-pc-windows-msvc.zip.sha256"));
    (zip, sum)
}

#[test]
#[ignore]
fn downloads_and_verifies_real_release_asset() {
    let (zip, sum) = ripgrep_windows_assets();
    let dir = std::env::temp_dir().join(format!("mnemosyne-update-test-{}", mnemosyne::util::new_id()));
    let p = Progress::new(false);
    let path = download_verified(&zip, Some(&sum), &dir, &p).expect("verified download");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), zip.size);

    // A wrong expected hash must be rejected and the file must not be kept.
    let mut bad = zip.clone();
    bad.sha256 = Some("0".repeat(64));
    let dir2 = dir.join("bad");
    let err = download_verified(&bad, None, &dir2, &p).unwrap_err().to_string();
    assert!(err.contains("verification"), "{}", err);
    assert!(!dir2.join(&bad.name).exists());
    assert!(!dir2.join(format!("{}.part", bad.name)).exists());

    // Disagreeing checksum sources are refused before downloading.
    let err = download_verified(&bad, Some(&sum), &dir2, &p).unwrap_err().to_string();
    assert!(err.contains("disagree"), "{}", err);

    std::fs::remove_dir_all(&dir).ok();
}
