//! How an application fits into the desktop: the trash, starting at login, handling a URL scheme
//! or file type, and messages between processes on this machine.

use crate::*;
#[cfg(any(unix, target_os = "linux"))]
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn sanitize_id(name: &str) -> String {
    let s: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if s.is_empty() { "app".into() } else { s }
}

// ----- trash -----

#[cfg(target_os = "linux")]
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(target_os = "linux")]
fn data_home() -> Result<PathBuf, String> {
    std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| home().map(|h| h.join(".local/share"))).ok_or_else(|| "no data directory".to_string())
}

/// A name in `dir` that nothing has yet.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn free_name(dir: &Path, leaf: &str, taken: impl Fn(&Path, &str) -> bool) -> String {
    let mut name = leaf.to_string();
    let mut n = 1u32;
    while taken(dir, &name) {
        name = format!("{leaf}.{n}");
        n += 1;
    }
    name
}

#[cfg(target_os = "linux")]
fn percent_encode_path(p: &Path) -> String {
    p.to_string_lossy().bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `YYYY-MM-DDThh:mm:ss`, UTC.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn iso_time(secs: u64) -> String {
    let (days, tod) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", tod / 3600, (tod % 3600) / 60, tod % 60)
}

#[cfg(target_os = "linux")]
fn move_to_trash(path: &Path) -> Result<PathBuf, String> {
    let fail = |e: std::io::Error| e.to_string();
    let path = fs::canonicalize(path).map_err(fail)?;
    let base = data_home()?.join("Trash");
    let (files, info) = (base.join("files"), base.join("info"));
    fs::create_dir_all(&files).map_err(fail)?;
    fs::create_dir_all(&info).map_err(fail)?;
    let leaf = path.file_name().ok_or("path has no file name")?.to_string_lossy();
    let name = free_name(&files, &leaf, |d, n| d.join(n).exists() || info.join(format!("{n}.trashinfo")).exists());
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let record = info.join(format!("{name}.trashinfo"));
    fs::write(&record, format!("[Trash Info]\nPath={}\nDeletionDate={}\n", percent_encode_path(&path), iso_time(secs))).map_err(fail)?;
    let destination = files.join(&name);
    if let Err(e) = fs::rename(&path, &destination) {
        // Another file system: the trash in the home directory cannot take it without a copy,
        // which is not worth the risk of losing part of it.
        let _ = fs::remove_file(&record);
        return Err(e.to_string());
    }
    Ok(destination)
}

#[cfg(target_os = "macos")]
fn move_to_trash(path: &Path) -> Result<PathBuf, String> {
    let trash = PathBuf::from(std::env::var_os("HOME").ok_or("no home directory")?).join(".Trash");
    fs::create_dir_all(&trash).map_err(|e| e.to_string())?;
    let leaf = path.file_name().ok_or("path has no file name")?.to_string_lossy();
    let destination = trash.join(free_name(&trash, &leaf, |d, n| d.join(n).exists()));
    fs::rename(path, &destination).map_err(|e| e.to_string())?;
    Ok(destination)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn move_to_trash(_path: &Path) -> Result<PathBuf, String> {
    Err("moving to the trash is not supported on this platform".into())
}

/// Leaves where the file ended up to be taken.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_trash(path: *const c_char) -> i64 {
    bytes(|| Ok(move_to_trash(Path::new(text(path)?))?.to_string_lossy().into_owned().into_bytes()))
}

// ----- registration with the desktop -----

#[cfg(target_os = "linux")]
fn desktop_entry(path: &Path, app: &str, extra: &str, argument: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, format!("[Desktop Entry]\nType=Application\nName={}\nExec=\"{}\"{argument}\n{extra}", sanitize_id(app), exe.display())).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
fn autostart_path(app: &str) -> Result<PathBuf, String> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".config"))).ok_or("no configuration directory")?;
    Ok(config.join("autostart").join(format!("{}.desktop", sanitize_id(app))))
}

#[cfg(not(target_os = "linux"))]
const LINUX_ONLY: &str = "registration with the desktop is implemented for Linux (XDG) only";

/// `what`: 0 stop starting at login, 1 start at login, 2 ask (returns 1 or 0).
#[no_mangle]
pub unsafe extern "C" fn keel_sys_startup(app: *const c_char, what: i64) -> i64 {
    number(|| {
        let app = text(app)?;
        #[cfg(target_os = "linux")]
        {
            let path = autostart_path(app)?;
            match what {
                0 if path.exists() => fs::remove_file(&path).map_err(|e| e.to_string())?,
                1 => desktop_entry(&path, app, "X-GNOME-Autostart-enabled=true\n", "")?,
                _ => {}
            }
            Ok(path.exists() as i64)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (app, sanitize_id);
            if what == 2 { Ok(0) } else { Err(LINUX_ONLY.into()) }
        }
    })
}

/// Open a URL scheme (`kind` 0) or a MIME type (`kind` 1) with this program.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_register(app: *const c_char, kind: i64, what: *const c_char) -> i64 {
    unit(|| {
        let (app, what) = (text(app)?, text(what)?);
        if what.is_empty() || !what.chars().all(|c| c.is_ascii_alphanumeric() || "+-./".contains(c)) {
            return Err(format!("not a URL scheme or MIME type: {what}"));
        }
        #[cfg(target_os = "linux")]
        {
            let mime = if kind == 0 { format!("x-scheme-handler/{what}") } else { what.to_string() };
            let path = data_home()?.join("applications").join(format!("{}-{}.desktop", sanitize_id(app), sanitize_id(&what.replace('/', "-"))));
            desktop_entry(&path, app, &format!("MimeType={mime};\nNoDisplay=true\n"), " %u")
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (app, kind);
            Err(LINUX_ONLY.into())
        }
    })
}

/// Start another copy of this program with the same arguments. The caller then exits.
#[no_mangle]
pub extern "C" fn keel_sys_relaunch() -> i64 {
    unit(|| {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = std::process::Command::new(exe).args(std::env::args_os().skip(1)).spawn().map_err(|e| e.to_string())?;
        std::thread::spawn(move || child.wait());
        Ok(())
    })
}

// ----- messages between processes -----

/// A message is one line, and no longer than this.
const MAX_MESSAGE: usize = 1 << 20;

#[cfg(unix)]
mod ipc {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Instant;

    pub struct Server {
        listener: UnixListener,
        path: PathBuf,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub struct Connection(Mutex<(UnixStream, Vec<u8>)>);

    fn socket_path(name: &str) -> PathBuf {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        dir.join(format!("keel-ipc-{}.sock", sanitize_id(name)))
    }

    pub fn listen(name: &str) -> Result<Server, String> {
        let path = socket_path(name);
        // A socket left by a process that ended is replaced; a live one is not taken over.
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("another process is already listening as {name}"));
        }
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Server { listener, path })
    }

    pub fn accept(server: &Server, timeout: Option<Duration>) -> Result<Option<Connection>, String> {
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            match server.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                    return Ok(Some(Connection(Mutex::new((stream, Vec::new())))));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    pub fn connect(name: &str) -> Result<Connection, String> {
        let stream = UnixStream::connect(socket_path(name)).map_err(|e| format!("nothing is listening as {name}: {e}"))?;
        Ok(Connection(Mutex::new((stream, Vec::new()))))
    }

    pub fn send(connection: &Connection, message: &str) -> Result<(), String> {
        if message.contains('\n') || message.len() > MAX_MESSAGE {
            return Err("a message is one line of at most 1 MiB".into());
        }
        let mut guard = lock(&connection.0);
        guard.0.write_all(format!("{message}\n").as_bytes()).map_err(|e| e.to_string())
    }

    /// The next message; `Ok(None)` when none came in time.
    pub fn receive(connection: &Connection, timeout: Option<Duration>) -> Result<Option<Vec<u8>>, String> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut guard = lock(&connection.0);
        let (stream, pending) = &mut *guard;
        loop {
            if let Some(end) = pending.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = pending.drain(..=end).collect();
                line.pop();
                return Ok(Some(line));
            }
            if pending.len() > MAX_MESSAGE {
                return Err("message too long".into());
            }
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)));
            stream.set_read_timeout(left).map_err(|e| e.to_string())?;
            let mut buf = [0u8; 4096];
            match stream.read(&mut buf) {
                Ok(0) => return Err("the other side closed the connection".into()),
                Ok(n) => pending.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

#[cfg(not(unix))]
mod ipc {
    use super::*;
    pub struct Server;
    pub struct Connection;
    const UNSUPPORTED: &str = "messages between processes are not supported on this platform";
    pub fn listen(_: &str) -> Result<Server, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn accept(_: &Server, _: Option<Duration>) -> Result<Option<Connection>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn connect(_: &str) -> Result<Connection, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn send(_: &Connection, _: &str) -> Result<(), String> {
        let _ = MAX_MESSAGE;
        Err(UNSUPPORTED.into())
    }
    pub fn receive(_: &Connection, _: Option<Duration>) -> Result<Option<Vec<u8>>, String> {
        Err(UNSUPPORTED.into())
    }
}

fn wait(ms: i64) -> Option<Duration> {
    (ms >= 0).then(|| Duration::from_millis(ms as u64))
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_ipc_listen(name: *const c_char) -> i64 {
    number(|| Ok(insert(ipc::listen(text(name)?)?)))
}

/// The new connection's handle, or 0 when none arrived in time.
#[no_mangle]
pub extern "C" fn keel_sys_ipc_accept(server: i64, timeout_ms: i64) -> i64 {
    number(|| Ok(ipc::accept(&*get::<ipc::Server>(server)?, wait(timeout_ms))?.map_or(0, insert)))
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_ipc_connect(name: *const c_char) -> i64 {
    number(|| Ok(insert(ipc::connect(text(name)?)?)))
}

#[no_mangle]
pub unsafe extern "C" fn keel_sys_ipc_send(connection: i64, message: *const c_char) -> i64 {
    unit(|| ipc::send(&*get::<ipc::Connection>(connection)?, text(message)?))
}

/// The length of the message to take, or -2 when none arrived in time.
#[no_mangle]
pub extern "C" fn keel_sys_ipc_receive(connection: i64, timeout_ms: i64) -> i64 {
    let mut quiet = false;
    let n = bytes(|| {
        Ok(ipc::receive(&*get::<ipc::Connection>(connection)?, wait(timeout_ms))?.unwrap_or_else(|| {
            quiet = true;
            Vec::new()
        }))
    });
    if quiet { -2 } else { n }
}
