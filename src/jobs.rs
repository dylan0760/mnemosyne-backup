//! Background job plumbing: shared progress, cancellation and the persisted log.

use crate::util;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogLine {
    pub time: i64,
    pub level: Level,
    pub text: String,
}

pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
    pub finished: AtomicBool,
    phase: Mutex<String>,
    log: Mutex<Vec<LogLine>>,
    pub started: Instant,
    echo: bool,
}

impl Progress {
    pub fn new(echo: bool) -> Arc<Progress> {
        Arc::new(Progress {
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            phase: Mutex::new(String::new()),
            log: Mutex::new(Vec::new()),
            started: Instant::now(),
            echo,
        })
    }
    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }
    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }
    pub fn set_total(&self, n: u64) {
        self.total.store(n, Ordering::Relaxed);
    }
    pub fn add_total(&self, n: u64) {
        self.total.fetch_add(n, Ordering::Relaxed);
    }
    pub fn reset_counters(&self) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            bail!("Cancelled by user");
        }
        Ok(())
    }
    pub fn set_phase(&self, s: impl Into<String>) {
        let s = s.into();
        self.line(Level::Info, &s);
        *self.phase.lock().unwrap() = s;
    }
    pub fn phase(&self) -> String {
        self.phase.lock().unwrap().clone()
    }
    pub fn line(&self, level: Level, text: &str) {
        if self.echo {
            eprintln!("[{:?}] {}", level, text);
        }
        self.log.lock().unwrap().push(LogLine {
            time: util::now_unix(),
            level,
            text: text.to_string(),
        });
    }
    pub fn info(&self, t: impl AsRef<str>) {
        self.line(Level::Info, t.as_ref());
    }
    pub fn warn(&self, t: impl AsRef<str>) {
        self.line(Level::Warn, t.as_ref());
    }
    pub fn error(&self, t: impl AsRef<str>) {
        self.line(Level::Error, t.as_ref());
    }
    pub fn lines(&self) -> Vec<LogLine> {
        self.log.lock().unwrap().clone()
    }
    pub fn has_warnings(&self) -> bool {
        self.log.lock().unwrap().iter().any(|l| l.level == Level::Warn)
    }
    pub fn fraction(&self) -> f32 {
        let t = self.total();
        if t == 0 {
            0.0
        } else {
            (self.done() as f64 / t as f64).min(1.0) as f32
        }
    }
    pub fn speed(&self) -> f64 {
        let s = self.started.elapsed().as_secs_f64();
        if s < 0.5 {
            0.0
        } else {
            self.done() as f64 / s
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Success,
    Warning,
    Failed,
    Cancelled,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Success => "Success",
            Status::Warning => "Completed with warnings",
            Status::Failed => "Failed",
            Status::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogRecord {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub started: i64,
    pub ended: i64,
    pub status: Status,
    pub summary: String,
    pub lines: Vec<LogLine>,
}

fn log_dir() -> std::path::PathBuf {
    util::sub_dir("logs")
}

pub fn save_log(rec: &LogRecord) {
    let name = format!("{}-{}.json", rec.started, rec.id);
    if let Ok(json) = serde_json::to_vec_pretty(rec) {
        let _ = std::fs::write(log_dir().join(name), json);
    }
}

pub fn load_logs() -> Vec<LogRecord> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(log_dir()) {
        for e in rd.flatten() {
            if e.path().extension().map(|x| x == "json").unwrap_or(false) {
                if let Ok(b) = std::fs::read(e.path()) {
                    if let Ok(r) = serde_json::from_slice::<LogRecord>(&b) {
                        out.push(r);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.started.cmp(&a.started));
    out
}

pub fn delete_log(rec: &LogRecord) {
    let _ = std::fs::remove_file(log_dir().join(format!("{}-{}.json", rec.started, rec.id)));
}

/// A running (or finished) background job.
pub struct Job {
    pub title: String,
    pub kind: String,
    pub progress: Arc<Progress>,
    pub result: Arc<Mutex<Option<Result<String, String>>>>,
    pub started: i64,
}

impl Job {
    pub fn is_finished(&self) -> bool {
        self.progress.finished.load(Ordering::Relaxed)
    }
    pub fn outcome(&self) -> Option<Result<String, String>> {
        self.result.lock().unwrap().clone()
    }
}

/// Run `f` on a worker thread, persisting the log when it finishes.
pub fn spawn<F>(title: &str, kind: &str, echo: bool, f: F) -> Job
where
    F: FnOnce(Arc<Progress>) -> Result<String> + Send + 'static,
{
    let progress = Progress::new(echo);
    let result = Arc::new(Mutex::new(None));
    let job = Job {
        title: title.to_string(),
        kind: kind.to_string(),
        progress: progress.clone(),
        result: result.clone(),
        started: util::now_unix(),
    };
    let (title, kind, started) = (title.to_string(), kind.to_string(), job.started);
    std::thread::spawn(move || {
        let p = progress.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(p)))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("internal error (panic) in worker thread")));
        let (status, summary) = match &r {
            Ok(s) => {
                progress.info(format!("Finished: {}", s));
                (if progress.has_warnings() { Status::Warning } else { Status::Success }, s.clone())
            }
            Err(e) => {
                let msg = format!("{:#}", e);
                if progress.is_cancelled() {
                    progress.warn("Operation cancelled");
                    (Status::Cancelled, msg)
                } else {
                    progress.error(&msg);
                    (Status::Failed, msg)
                }
            }
        };
        save_log(&LogRecord {
            id: util::new_id(),
            title,
            kind,
            started,
            ended: util::now_unix(),
            status,
            summary,
            lines: progress.lines(),
        });
        *result.lock().unwrap() = Some(r.map_err(|e| format!("{:#}", e)));
        progress.finished.store(true, Ordering::Relaxed);
    });
    job
}
