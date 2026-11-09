#![windows_subsystem = "windows"]

use mnemosyne::definition::find_definition;
use mnemosyne::imaging::{self, ImageRequest, IMAGE_EXT};
use mnemosyne::jobs::{self, Progress};
use mnemosyne::model::{kind_from_str, BackupKind, Compression};
use mnemosyne::{disk, filebackup, rescue, runner, util};
use std::path::PathBuf;

const HELP: &str = "\
Mnemosyne Backup - free, open-source disk imaging and backup for Windows

Usage:
  mnemosyne                                   Start the graphical interface
  mnemosyne run --definition <id|name|file> [--kind full|diff|inc]
                                              Run a saved backup definition
  mnemosyne image --disk <n> --dest <folder> [--partitions all|1,2,...] [--no-vss]
                                              Create a full image of a disk
  mnemosyne verify <file>                     Verify an image or file backup
  mnemosyne export <image> --to <file> [--vhd]
                                              Write an image to a raw disk file or VHD
  mnemosyne list-disks                        Show disks and partitions
  mnemosyne check-update                      Check GitHub for a newer version
  mnemosyne rescue                            Text-mode restore (rescue media)
  mnemosyne --help | --version
";

fn attach_console() {
    use windows_sys::Win32::System::Console::{AllocConsole, AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            AllocConsole();
        }
    }
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn run_job(title: &str, kind: &str, f: impl FnOnce(std::sync::Arc<Progress>) -> anyhow::Result<String> + Send + 'static) -> i32 {
    let job = jobs::spawn(title, kind, true, f);
    while !job.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    match job.outcome() {
        Some(Ok(m)) => {
            println!("{}", m);
            0
        }
        Some(Err(e)) => {
            eprintln!("Error: {}", e);
            1
        }
        None => 1,
    }
}

fn cli(args: Vec<String>) -> i32 {
    let cmd = args[0].as_str();
    match cmd {
        "--help" | "-h" | "/?" | "help" => {
            print!("{}", HELP);
            0
        }
        "--version" | "-V" => {
            println!("{} {}", util::APP_NAME, util::APP_VERSION);
            0
        }
        "list-disks" => {
            for d in disk::enumerate_disks() {
                println!("{}", d.title());
                for p in &d.partitions {
                    println!(
                        "   #{}  {:>10}  {:<18} {:<6} {:<4} {}",
                        p.number,
                        util::human_size(p.length),
                        p.type_name,
                        p.fs,
                        p.letter.clone().unwrap_or_default(),
                        p.label
                    );
                }
            }
            0
        }
        "run" => {
            let Some(key) = opt(&args, "--definition") else {
                eprintln!("--definition is required");
                return 2;
            };
            let Some(def) = find_definition(&key) else {
                eprintln!("Backup definition '{}' not found", key);
                return 2;
            };
            let kind = opt(&args, "--kind").and_then(|k| kind_from_str(&k));
            let title = def.display_name();
            run_job(&title, def.kind.label(), move |p| runner::run_definition(&def, kind, &p))
        }
        "image" => {
            let (Some(n), Some(dest)) = (opt(&args, "--disk").and_then(|s| s.parse::<u32>().ok()), opt(&args, "--dest")) else {
                eprintln!("--disk and --dest are required");
                return 2;
            };
            let Some(d) = disk::enumerate_disks().into_iter().find(|d| d.info.number == n) else {
                eprintln!("Disk {} not found", n);
                return 2;
            };
            let sel = opt(&args, "--partitions").unwrap_or_else(|| "all".into());
            let parts: Vec<_> = d
                .partitions
                .iter()
                .filter(|p| sel == "all" || sel.split(',').any(|s| s.trim().parse::<u32>().ok() == Some(p.number)))
                .cloned()
                .collect();
            let spec = mnemosyne::source::DiskSourceSpec {
                disk: d.info.clone(),
                device: disk::physical_path(n),
                partitions: parts,
                use_vss: !flag(&args, "--no-vss"),
                with_table: true,
            };
            let name = mnemosyne::definition::expand_name("", BackupKind::Full, "", Some(n), true);
            let req = ImageRequest {
                source: spec,
                dest_file: PathBuf::from(dest).join(format!("{}.{}", name, IMAGE_EXT)),
                kind: BackupKind::Full,
                parent: None,
                definition_id: None,
                definition_name: None,
                comment: String::new(),
                compression: Compression::Medium,
                verify: !flag(&args, "--no-verify"),
            };
            run_job(&format!("Image Disk {}", n), "Disk Image", move |p| {
                imaging::create_image(&req, &p).map(|f| format!("Created {}", f.display()))
            })
        }
        "verify" => {
            let Some(f) = args.get(1).cloned() else {
                eprintln!("file is required");
                return 2;
            };
            let path = PathBuf::from(f);
            run_job("Verify", "Verify", move |p| {
                if path.extension().map(|e| e == filebackup::FILE_EXT).unwrap_or(false) {
                    filebackup::verify_file_backup(&path, &p)
                } else {
                    imaging::verify_image(&path, &p)
                }
            })
        }
        "export" => {
            let (Some(img), Some(to)) = (args.get(1).cloned(), opt(&args, "--to")) else {
                eprintln!("usage: export <image> --to <file> [--vhd]");
                return 2;
            };
            let vhd = flag(&args, "--vhd");
            run_job("Export image", "Restore", move |p| {
                imaging::restore_to_file(&PathBuf::from(img), &PathBuf::from(to), vhd, None, &p)
            })
        }
        "check-update" => match mnemosyne::update::fetch_latest() {
            Ok(r) if r.is_newer_than_current() => {
                println!("A newer version is available: {} (you have {})", r.version, util::APP_VERSION);
                println!("{}", r.page_url);
                0
            }
            Ok(r) => {
                println!("You have the latest version ({}; latest release is {}).", util::APP_VERSION, r.version);
                0
            }
            Err(e) => {
                eprintln!("Could not check for updates: {:#}", e);
                1
            }
        },
        "cleanup" => {
            // Used by the uninstaller: remove scheduled tasks and detach browsed images.
            for t in mnemosyne::taskscheduler::list_tasks() {
                let id = t.rsplit('\\').next().unwrap_or("").split('_').next().unwrap_or("").to_string();
                let _ = mnemosyne::taskscheduler::remove(&id);
            }
            for v in mnemosyne::browse::mounted() {
                let _ = mnemosyne::browse::detach(&v);
            }
            0
        }
        "rescue" => match rescue::console_restore() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{:#}", e);
                1
            }
        },
        other => {
            eprintln!("Unknown command '{}'\n\n{}", other, HELP);
            2
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        attach_console();
        std::process::exit(cli(args));
    }
    if let Err(e) = mnemosyne::ui::run() {
        let msg = format!("Mnemosyne Backup could not start:\n\n{}", e);
        let text = util::to_wide(&msg);
        let title = util::to_wide(util::APP_NAME);
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
    }
}
