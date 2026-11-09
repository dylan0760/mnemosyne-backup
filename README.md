# Mnemosyne Backup

Free, open-source disk imaging, cloning and file backup for Windows, written in Rust.

No license keys, no registration, no activation, no telemetry. Dual-licensed under
MIT or Apache-2.0.

Mnemosyne is an independent, clean-room implementation. It was written from the publicly
documented *behaviour* of commercial imaging tools (their user guides), without using
or inspecting any of their code. Its file formats are its own.

## Features

| Area | What it does |
| --- | --- |
| **Create Backups → Local Disks** | Graphical map of every disk and partition with check boxes, *Image this disk...* and *Clone this disk...* per disk, and the *Create Backup Tasks* list: *Image selected disks on this computer*, *Create an image of the partition(s) required to backup and restore Windows*, *Create a File and Folder backup*. |
| **Disk images** (`.mnimg`) | Sector-level images of selected partitions plus the partition table and boot area. Full, Differential and Incremental images, SHA-256 checksum for every 1 MiB block, Deflate compression (None / Medium / High), multithreaded. Unused (zero) blocks are not stored. Volume Shadow Copy (VSS) for consistent images of a running system. |
| **File and folder backups** (`.mnbak`) | Full / Differential / Incremental backups of folders with include and exclude filters. Standard ZIP container plus a manifest. |
| **Backup wizard** | *Select Disks/Sources and Destination* → *Edit the Plan for this Backup* (templates such as Grandfather-Father-Son, *Add Schedule* / *Edit Schedule* / *Delete Schedule*, retention rules) → *Summary* → *Backup Save Options* (*Run this backup now*, *Save as a Backup Definition File*). *Alternative Locations* and *Advanced Options* (compression, verification, VSS, comment, commands to run before and after). |
| **Retention** | Keep N backups or N days per backup type, matching sets or all sets, optional purge before the backup, and delete the oldest sets when free space falls below a threshold. Dependent backups are never orphaned. |
| **Scheduling** | Daily, weekly, monthly, every N minutes or once, using the Windows Task Scheduler, with conditions: run missed tasks, AC power only, stop on battery, wake the computer. |
| **Existing Backups** | Lists images and file backups found in your backup locations, grouped by backup set. *Restore*, *Browse Image* (attach read-only as drive letters in Explorer), *Export to VHD*, *Verify*, *Delete* (with dependent backups), *Browse for an image file...*, *Edit* locations. |
| **Restore / Clone wizard** | Source and destination disk maps. Drag partitions onto unallocated space or *Copy Partitions* (*Exact partition offset and length* / *Shrink or extend to fill the target disk*), *Erase Disk*, *Delete Partition*, *Undo*, *Float Left*, *Float Right*, *Fill Space*, *Layout...*. Enlarged NTFS partitions are grown automatically. Clones can be saved and scheduled. |
| **File restore** | Pick files from a file backup, restore to the original or another folder, choose the overwrite policy. |
| **Definition Files / Scheduled Backups / Logs** | Run Now (Full / Differential / Incremental), Edit, Duplicate, Delete. Upcoming schedules with enable/disable. A persistent log of every operation. |
| **Rescue media** | *Create Rescue Media...* builds a Windows PE ISO or USB drive with Mnemosyne (needs the free Microsoft ADK and its Windows PE add-on). In the rescue environment Mnemosyne starts a text-mode restore. |
| **Light and dark mode** | Follows the Windows light/dark setting by default. Switch with the ☀ / 🌙 toolbar button, *View → Theme*, or *Defaults and Settings*. |
| **Updates** | Checks GitHub for a newer release once a day (can be turned off in *Defaults and Settings*) and on demand with *Help → Check for Updates...*. A banner offers *What's new*, *Download and Install* and *Skip this version*. Downloads are verified against the release's published SHA-256 checksum before Windows Installer is started. |
| **Command line** | `mnemosyne run --definition <name> --kind inc`, `image`, `verify`, `export`, `list-disks`, `rescue`. Run `mnemosyne --help`. |

## Install

Run `MnemosyneBackup-<version>-x64.msi`. The application needs administrator rights
(raw disk access), so Windows asks for permission when it starts. Settings, definitions and
logs are stored in `%ProgramData%\Mnemosyne`.

Uninstalling removes Mnemosyne's scheduled tasks. Your backup files and definitions are kept.

### Network use

The only network access is the update check: an HTTPS request to the GitHub API for the
latest release of `dylan0760/mnemosyne-backup`, and, if you choose to install an update,
the download of the installer and its checksum. No information about you, your computer or
your backups is sent. Turn automatic checks off in *Other Tasks → Defaults and Settings*.

Update checks only work while the GitHub repository is **public**; GitHub does not reveal
releases of private repositories without a login, and the app never stores one.

## Limitations

* Restoring over the disk that Windows is currently running from must be done from the
  rescue media. The wizard explains this when it applies.
* Partitions can be enlarged during restore or clone, but not shrunk below the size stored
  in the image.
* Images cannot be appended to after a disk's partition layout changes; Mnemosyne then
  starts a new Full image automatically.

## Building from source

```powershell
# Rust: https://rustup.rs  (GNU or MSVC toolchain)
cargo build --release
cargo test
cargo test --test update_net -- --ignored   # optional, needs internet

# MSI (WiX Toolset v6):
.\build-msi.ps1
```

With the `x86_64-pc-windows-gnu` toolchain you also need MinGW-w64 (for example WinLibs) on
`PATH`. `build.ps1` adds it automatically when `MNEMOSYNE_MINGW` points to its `bin` folder.

### Source layout

| Path | Purpose |
| --- | --- |
| `src/image.rs` | `.mnimg` container: blocks, index, metadata, trailer |
| `src/imaging.rs` | Create, verify, restore and clone engine; incremental chains |
| `src/source.rs` | Reading disks and VSS shadow copies |
| `src/diskio.rs` | Locking volumes, writing partition tables and disks |
| `src/filebackup.rs` | File and folder backups and restores |
| `src/vhd.rs`, `src/gpt.rs`, `src/browse.rs` | Dynamic VHD export and *Browse Image* |
| `src/definition.rs`, `src/runner.rs`, `src/retention.rs`, `src/taskscheduler.rs` | Definitions, schedules, retention and execution |
| `src/rescue.rs` | Rescue media builder and text-mode restore |
| `src/update.rs`, `src/http.rs` | Update checker (GitHub releases, WinHTTP, checksum verification) |
| `src/ui/` | The graphical interface (egui) |
| `installer/` | WiX installer source |

## Image format (`.mnimg`)

```
"MNEMOIMG" u32 version u32 reserved
block payloads (raw or Deflate)
index: per block {flag u8, offset u64, stored_len u32, sha256 [32]}
metadata (JSON)
trailer: meta_off u64, meta_len u64, index_off u64, index_len u64, "MNEMOEND"
```

Each image holds a complete block index for the disk state it captured. Blocks unchanged
since the parent image are marked *inherited* and are read from the parent chain.
