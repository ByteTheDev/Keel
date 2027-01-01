//! Processes, directories and files beyond reading and writing them, watching for changes, what
//! the machine is, and running only one copy of an application.

use crate::*;
use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ----- processes -----

struct Spec {
    command: Mutex<(String, Vec<String>, Option<String>, Vec<(String, String)>)>,
}

/// Which stream a piece of output came from, and the bytes.
type Chunk = (i64, Vec<u8>);

struct Process {
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    output: Mutex<(Receiver<Chunk>, VecDeque<Chunk>)>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_command(program: *const c_char) -> i64 {
    number(|| Ok(insert(Spec { command: Mutex::new((text(program)?.to_string(), Vec::new(), None, Vec::new())) })))
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_command_arg(id: i64, arg: *const c_char) -> i64 {
    unit(|| {
        let arg = text(arg)?.to_string();
        lock(&get::<Spec>(id)?.command).1.push(arg);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_command_dir(id: i64, dir: *const c_char) -> i64 {
    unit(|| {
        let dir = text(dir)?.to_string();
        lock(&get::<Spec>(id)?.command).2 = Some(dir);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_command_env(id: i64, name: *const c_char, value: *const c_char) -> i64 {
    unit(|| {
        let pair = (text(name)?.to_string(), text(value)?.to_string());
        if pair.0.is_empty() || pair.0.contains('=') {
            return Err("not a variable name".into());
        }
        lock(&get::<Spec>(id)?.command).3.push(pair);
        Ok(())
    })
}

/// Start it. Nothing is interpreted by a shell: each argument arrives as written.
#[no_mangle]
pub extern "C" fn keel_sys_spawn(id: i64) -> i64 {
    number(|| {
        let spec = get::<Spec>(id)?;
        let (program, args, dir, env) = lock(&spec.command).clone();
        let mut command = Command::new(&program);
        command.args(args).envs(env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        let mut child = command.spawn().map_err(|e| format!("{program}: {e}"))?;
        // Bounded: a program that prints faster than it is read waits, rather than filling memory.
        let (tx, rx) = sync_channel(64);
        let streams: [(i64, Option<Box<dyn Read + Send>>); 2] =
            [(1, child.stdout.take().map(|s| Box::new(s) as _)), (2, child.stderr.take().map(|s| Box::new(s) as _))];
        for (which, stream) in streams {
            let (Some(mut stream), tx) = (stream, tx.clone()) else { continue };
            std::thread::spawn(move || {
                let mut buf = vec![0; 16 * 1024];
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    if tx.send((which, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            });
        }
        let stdin = child.stdin.take();
        Ok(insert(Process { child: Mutex::new(child), stdin: Mutex::new(stdin), output: Mutex::new((rx, VecDeque::new())) }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_write(id: i64, data: *const u8, len: i64) -> i64 {
    unit(|| {
        let process = get::<Process>(id)?;
        let mut stdin = lock(&process.stdin);
        let pipe = stdin.as_mut().ok_or("standard input is closed")?;
        pipe.write_all(slice(data, len)).and_then(|()| pipe.flush()).map_err(|e| e.to_string())
    })
}

#[no_mangle]
pub extern "C" fn keel_sys_close_input(id: i64) -> i64 {
    unit(|| {
        *lock(&get::<Process>(id)?.stdin) = None;
        Ok(())
    })
}

/// The next piece of output: 0 none within `timeout_ms` (negative waits), 1 from standard
/// output, 2 from standard error, 3 both are finished. The bytes are then there to take.
#[no_mangle]
pub extern "C" fn keel_sys_read(id: i64, timeout_ms: i64) -> i64 {
    number(|| {
        let process = get::<Process>(id)?;
        let mut output = lock(&process.output);
        let next = match output.1.pop_front() {
            Some(chunk) => Ok(chunk),
            None if timeout_ms < 0 => output.0.recv().map_err(|_| RecvTimeoutError::Disconnected),
            None => output.0.recv_timeout(Duration::from_millis(timeout_ms as u64)),
        };
        let (kind, data) = match next {
            Ok(chunk) => chunk,
            Err(RecvTimeoutError::Timeout) => (0, Vec::new()),
            Err(RecvTimeoutError::Disconnected) => (3, Vec::new()),
        };
        BYTES.with(|b| *b.borrow_mut() = data);
        Ok(kind)
    })
}

/// How long the output `keel_sys_read` left is.
#[no_mangle]
pub extern "C" fn keel_sys_length() -> i64 {
    BYTES.with(|b| b.borrow().len() as i64)
}

/// The exit status, or -2 if it is still running after `timeout_ms` (negative waits). A program
/// ended by a signal reports 128 plus the signal. Output is kept for reading afterwards.
#[no_mangle]
pub extern "C" fn keel_sys_wait(id: i64, timeout_ms: i64) -> i64 {
    number(|| {
        let process = get::<Process>(id)?;
        let started = Instant::now();
        loop {
            // Drain, so that a full pipe cannot keep the program from finishing.
            {
                let mut output = lock(&process.output);
                while let Ok(chunk) = output.0.try_recv() {
                    output.1.push_back(chunk);
                    if output.1.iter().map(|c| c.1.len()).sum::<usize>() > 64 << 20 {
                        return Err("the program printed more than 64 MiB that was not read".into());
                    }
                }
            }
            if let Some(status) = lock(&process.child).try_wait().map_err(|e| e.to_string())? {
                #[cfg(unix)]
                let signal = std::os::unix::process::ExitStatusExt::signal(&status).map(|s| 128 + s);
                #[cfg(not(unix))]
                let signal = None::<i32>;
                return Ok(status.code().or(signal).unwrap_or(1) as i64);
            }
            if timeout_ms >= 0 && started.elapsed() >= Duration::from_millis(timeout_ms as u64) {
                return Ok(-2);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

#[no_mangle]
pub extern "C" fn keel_sys_kill(id: i64) -> i64 {
    unit(|| {
        let process = get::<Process>(id)?;
        let mut child = lock(&process.child);
        match child.try_wait() {
            Ok(None) => child.kill().map_err(|e| e.to_string()),
            _ => Ok(()),
        }
    })
}

/// Open a file or URL with whatever the user has chosen for it.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_open(target: *const c_char) -> i64 {
    unit(|| {
        let target = text(target)?;
        // Without this a name such as `--help` would be taken as an option.
        if target.is_empty() || target.starts_with('-') {
            return Err("nothing to open".into());
        }
        let program = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        let mut child = Command::new(program).arg(target).stdin(Stdio::null()).spawn().map_err(|e| format!("{program}: {e}"))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    })
}

// ----- files -----

#[no_mangle]
pub unsafe extern "C" fn keel_sys_make_dir(path: *const c_char) -> i64 {
    unit(|| {
        let path = text(path)?;
        std::fs::create_dir_all(path).map_err(|e| format!("{path}: {e}"))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_rename(from: *const c_char, to: *const c_char) -> i64 {
    unit(|| {
        let (from, to) = (text(from)?, text(to)?);
        std::fs::rename(from, to).map_err(|e| format!("{from} to {to}: {e}"))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_copy(from: *const c_char, to: *const c_char) -> i64 {
    number(|| {
        let (from, to) = (text(from)?, text(to)?);
        std::fs::copy(from, to).map(|n| n as i64).map_err(|e| format!("{from} to {to}: {e}"))
    })
}

/// Remove a file, or a directory and everything in it. Links are removed, not followed.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_remove_all(path: *const c_char) -> i64 {
    unit(|| {
        let path = text(path)?;
        let kind = std::fs::symlink_metadata(path).map_err(|e| format!("{path}: {e}"))?;
        let removed = if kind.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        removed.map_err(|e| format!("{path}: {e}"))
    })
}

/// Replace a file's contents so that readers see the old or the new, never part of one.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    static COUNT: AtomicI64 = AtomicI64::new(0);
    let name = path.file_name().ok_or("not a file path")?.to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let written = std::fs::File::create(&temp)
        .and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.map_err(|e| format!("{}: {e}", path.display()))
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_write_atomic(path: *const c_char, data: *const u8, len: i64) -> i64 {
    unit(|| write_atomic(Path::new(text(path)?), slice(data, len)))
}

fn millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// `field`: 0 kind (1 file, 2 directory, 3 other, 0 nothing there), 1 size, 2 modification time
/// in milliseconds since 1970.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_stat(path: *const c_char, field: i64) -> i64 {
    number(|| {
        let path = text(path)?;
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(format!("{path}: {e}")),
        };
        Ok(match field {
            0 if meta.is_file() => 1,
            0 if meta.is_dir() => 2,
            0 => 3,
            1 => meta.len() as i64,
            _ => meta.modified().map_or(0, millis),
        })
    })
}

/// 0 home, 1 temporary files, 2 where this user's applications keep data.
#[no_mangle]
pub extern "C" fn keel_sys_dir(which: i64) -> i64 {
    bytes(|| {
        let home = || std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).ok_or_else(|| "no home directory".to_string());
        let dir = match which {
            0 => home()?,
            1 => std::env::temp_dir(),
            _ if cfg!(windows) => std::env::var_os("APPDATA").map(PathBuf::from).ok_or("APPDATA is not set")?,
            _ if cfg!(any(target_os = "macos", target_os = "ios")) => home()?.join("Library/Application Support"),
            _ => match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
                Some(d) => d.into(),
                None => home()?.join(".local/share"),
            },
        };
        Ok(dir.to_string_lossy().into_owned().into_bytes())
    })
}

// ----- watching -----

struct Watcher {
    root: PathBuf,
    seen: Mutex<BTreeMap<PathBuf, (u64, i64)>>,
}

const WATCH_LIMIT: usize = 100_000;

fn scan(path: &Path, out: &mut BTreeMap<PathBuf, (u64, i64)>) -> Result<(), String> {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Ok(()) };
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            scan(&entry.path(), out)?;
        }
    } else {
        if out.len() >= WATCH_LIMIT {
            return Err("too many files to watch".into());
        }
        out.insert(path.to_path_buf(), (meta.len(), meta.modified().map_or(0, millis)));
    }
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_watch(path: *const c_char) -> i64 {
    number(|| {
        let root = PathBuf::from(text(path)?);
        let mut seen = BTreeMap::new();
        scan(&root, &mut seen)?;
        Ok(insert(Watcher { root, seen: Mutex::new(seen) }))
    })
}

/// Wait up to `timeout_ms` for files to be added, changed or removed. Their paths, one to a
/// line, are then there to take. It looks every 200 ms, so it works on every file system.
#[no_mangle]
pub extern "C" fn keel_sys_changes(id: i64, timeout_ms: i64) -> i64 {
    bytes(|| {
        let watcher = get::<Watcher>(id)?;
        let started = Instant::now();
        loop {
            let mut now = BTreeMap::new();
            scan(&watcher.root, &mut now)?;
            let mut seen = lock(&watcher.seen);
            let mut changed: Vec<&PathBuf> = now.iter().filter(|(path, stamp)| seen.get(*path) != Some(stamp)).map(|(path, _)| path).collect();
            changed.extend(seen.keys().filter(|path| !now.contains_key(*path)));
            if !changed.is_empty() || (timeout_ms >= 0 && started.elapsed() >= Duration::from_millis(timeout_ms as u64)) {
                changed.sort();
                let lines = changed.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
                *seen = now;
                return Ok(lines.into_bytes());
            }
            drop(seen);
            let left = if timeout_ms < 0 { 200 } else { (timeout_ms as u128).saturating_sub(started.elapsed().as_millis()).min(200) as u64 };
            std::thread::sleep(Duration::from_millis(left.max(1)));
        }
    })
}

// ----- one copy -----

struct Instance {
    _file: std::fs::File,
}

/// A lock held while this application runs: its handle, or 0 if another copy holds it.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_single_instance(name: *const c_char) -> i64 {
    number(|| {
        let name = text(name)?;
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
            return Err("an instance name is letters, digits, '-', '_' and '.'".into());
        }
        let path = std::env::temp_dir().join(format!("keel-{name}.lock"));
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(insert(Instance { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(0),
            Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
        }
    })
}

#[no_mangle]
pub extern "C" fn keel_sys_cpus() -> i64 {
    number(|| Ok(std::thread::available_parallelism().map_or(1, |n| n.get()) as i64))
}

/// 0 the operating system, 1 the processor architecture.
#[no_mangle]
pub extern "C" fn keel_sys_platform(which: i64) -> i64 {
    bytes(|| Ok(if which == 0 { std::env::consts::OS } else { std::env::consts::ARCH }.into()))
}

macro_rules! handle {
    ($($adopt:ident $id:ident),*) => {$(
        #[no_mangle]
        pub extern "C" fn $adopt(id: i64) -> i64 {
            id
        }
        #[no_mangle]
        pub extern "C" fn $id(handle: i64) -> i64 {
            handle
        }
    )*};
}
handle!(
    keel_native_adopt_command keel_native_id_command,
    keel_native_adopt_process keel_native_id_process,
    keel_native_adopt_watcher keel_native_id_watcher,
    keel_native_adopt_lock keel_native_id_lock
);

/// # Safety
/// See [`take`].
#[no_mangle]
pub unsafe extern "C" fn keel_sys_take(out: *mut u8, len: i64) -> i64 {
    take(out, len)
}
