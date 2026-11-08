//! Embeds the Windows manifest (administrator rights, DPI awareness), icon and version info.

use std::io::Write;
use std::path::Path;

fn draw(n: usize) -> Vec<u8> {
    // BGRA, top-down.
    let mut px = vec![0u8; n * n * 4];
    let c = (n as f32 - 1.0) / 2.0;
    let s = n as f32 / 64.0;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - c, y as f32 - c);
            let r = (dx * dx + dy * dy).sqrt();
            if r <= 30.5 * s {
                let ring = (r - 19.0 * s).abs() < 3.2 * s || r < 5.0 * s;
                let (b, g, rr) = if ring { (255, 255, 255) } else { (180, 102, 0) };
                let a = ((30.5 * s - r).clamp(0.0, 1.0) * 255.0) as u8;
                let i = (y * n + x) * 4;
                px[i..i + 4].copy_from_slice(&[b, g, rr, a]);
            }
        }
    }
    px
}

fn write_ico(path: &Path) {
    let sizes = [16usize, 32, 48, 64, 128, 256];
    let mut images = Vec::new();
    for &n in &sizes {
        let px = draw(n);
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&(n as i32).to_le_bytes());
        dib.extend_from_slice(&((n * 2) as i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&[0u8; 24]);
        for y in (0..n).rev() {
            dib.extend_from_slice(&px[y * n * 4..(y + 1) * n * 4]);
        }
        let mask_row = ((n + 31) / 32) * 4;
        dib.extend(std::iter::repeat(0u8).take(mask_row * n));
        images.push((n, dib));
    }
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&[0, 0, 1, 0]).unwrap();
    f.write_all(&(images.len() as u16).to_le_bytes()).unwrap();
    let mut offset = 6 + 16 * images.len() as u32;
    for (n, dib) in &images {
        let dim = if *n >= 256 { 0u8 } else { *n as u8 };
        f.write_all(&[dim, dim, 0, 0]).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&32u16.to_le_bytes()).unwrap();
        f.write_all(&(dib.len() as u32).to_le_bytes()).unwrap();
        f.write_all(&offset.to_le_bytes()).unwrap();
        offset += dib.len() as u32;
    }
    for (_, dib) in &images {
        f.write_all(dib).unwrap();
    }
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="Mnemosyne.Backup" version="1.0.0.0" processorArchitecture="amd64"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges>
      <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
    </requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <dependency><dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly></dependency>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("mnemosyne.ico");
    write_ico(&ico);
    let manifest = out.join("mnemosyne.manifest");
    std::fs::write(&manifest, MANIFEST).unwrap();

    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut parts: Vec<u16> = ver.split(|c| c == '.' || c == '-').filter_map(|p| p.parse().ok()).collect();
    parts.resize(4, 0);
    let commas = parts.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",");
    let esc = |p: &Path| p.display().to_string().replace('\\', "\\\\");
    let rc = format!(
        r#"#include <winver.h>
1 ICON "{ico}"
1 24 "{manifest}"
VS_VERSION_INFO VERSIONINFO
FILEVERSION {commas}
PRODUCTVERSION {commas}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Mnemosyne Backup contributors"
      VALUE "FileDescription", "Mnemosyne Backup"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "mnemosyne"
      VALUE "LegalCopyright", "Free and open source (MIT OR Apache-2.0)"
      VALUE "OriginalFilename", "mnemosyne.exe"
      VALUE "ProductName", "Mnemosyne Backup"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        ico = esc(&ico),
        manifest = esc(&manifest),
        commas = commas,
        ver = ver
    );
    let rc_path = out.join("mnemosyne.rc");
    std::fs::write(&rc_path, rc).unwrap();

    // MinGW's gcc driver always links `default-manifest.o` (an "asInvoker" manifest), which
    // would clash with ours. Shadow it with an empty COFF object found first via -B.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let shadow = out.join("nomanifest");
        std::fs::create_dir_all(&shadow).unwrap();
        let mut obj = Vec::new();
        obj.extend_from_slice(&0x8664u16.to_le_bytes());
        obj.extend_from_slice(&[0u8; 18]);
        std::fs::write(shadow.join("default-manifest.o"), obj).unwrap();
        println!("cargo:rustc-link-arg-bins=-B{}\\", shadow.display());
    }
    embed_resource::compile(&rc_path, embed_resource::NONE).manifest_required().unwrap();
}
