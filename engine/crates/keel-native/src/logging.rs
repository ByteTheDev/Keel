//! A log file that rotates by size, and crash reports.

use crate::*;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const LEVELS: [&str; 5] = ["trace", "debug", "info", "warn", "error"];

struct Logger {
    path: PathBuf,
    level: i64,
    json: bool,
    max_bytes: u64,
    keep: u32,
    writing: Mutex<()>,
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// `app.log` becomes `app.log.1`, that becomes `app.log.2`, and the oldest is dropped.
fn rotate(path: &Path, keep: u32) -> std::io::Result<()> {
    let numbered = |i: u32| {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{i}"));
        PathBuf::from(name)
    };
    for i in (1..keep).rev() {
        if numbered(i).exists() {
            fs::rename(numbered(i), numbered(i + 1))?;
        }
    }
    fs::rename(path, numbered(1))
}

impl Logger {
    fn write(&self, level: i64, component: &str, message: &str) -> Result<(), String> {
        if level < self.level {
            return Ok(());
        }
        let name = LEVELS[level.clamp(0, 4) as usize];
        let ms = now_ms();
        let line = if self.json {
            json!({ "ts": ms as f64 / 1000.0, "level": name, "component": component, "message": message }).to_string()
        } else {
            format!("[{}.{:03}] [{}] [{component}] {}", ms / 1000, ms % 1000, name.to_uppercase(), message.replace('\n', "\\n"))
        };
        let fail = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let _guard = lock(&self.writing);
        if fs::metadata(&self.path).is_ok_and(|m| m.len() >= self.max_bytes) {
            rotate(&self.path, self.keep).map_err(fail)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&self.path).map_err(fail)?;
        writeln!(file, "{line}").map_err(fail)
    }
}

/// `level` is the lowest written: 0 trace to 4 error.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_logger(path: *const c_char, level: i64, as_json: i64, max_bytes: i64, keep: i64) -> i64 {
    number(|| {
        let path = PathBuf::from(text(path)?);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let logger = Logger { path, level, json: as_json != 0, max_bytes: max_bytes.max(1024) as u64, keep: keep.clamp(1, 100) as u32, writing: Mutex::new(()) };
        Ok(insert(logger))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_log(id: i64, level: i64, component: *const c_char, message: *const c_char) -> i64 {
    unit(|| get::<Logger>(id)?.write(level, text(component)?, text(message)?))
}

fn crash_report(dir: &Path, app: &str, reason: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let secs = now_ms() / 1000;
    let path = dir.join(format!("crash-{}-{secs}.json", std::process::id()));
    let report = json!({
        "app": app,
        "timestamp": secs as u64,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "pid": std::process::id(),
        "reason": reason,
    });
    fs::write(&path, format!("{report:#}")).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Leaves the report's path to be taken.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_crash_report(dir: *const c_char, app: *const c_char, reason: *const c_char) -> i64 {
    bytes(|| Ok(crash_report(Path::new(text(dir)?), text(app)?, text(reason)?)?.to_string_lossy().into_owned().into_bytes()))
}
