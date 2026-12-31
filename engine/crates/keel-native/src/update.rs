//! Updating the program: ask a manifest for the newest version, download it, check its SHA-256,
//! and put it in place of the running executable.

use crate::crypto::file_checksum;
use crate::*;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_MANIFEST: u64 = 1 << 20;
const MAX_ARTIFACT: u64 = 512 << 20;

/// What has been downloaded and checked, by path, with its digest. Only these can be installed.
static STAGED: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

/// HTTPS anywhere; plain HTTP only to this machine, where nothing on the way can change it.
fn allowed(url: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"].iter().any(|p| lower.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/'])));
    if lower.starts_with("https://") || local {
        Ok(())
    } else {
        Err("an update must come over https://".into())
    }
}

/// Dotted versions: `1.10.0` is newer than `1.9.0`.
fn newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| s.split('.').map(|p| p.parse::<u64>().unwrap_or(u64::MAX)).collect::<Vec<_>>();
    parse(a).cmp(&parse(b)).then_with(|| a.cmp(b)).is_gt()
}

fn fetch(url: &str, timeout: u64) -> Result<Box<dyn Read + Send + Sync>, String> {
    allowed(url)?;
    // No redirects: one could leave HTTPS.
    let agent = ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(timeout)).build();
    let response = agent.get(url).call().map_err(|e| e.to_string())?;
    if response.status() != 200 {
        return Err(format!("{url} answered {}", response.status()));
    }
    Ok(response.into_reader())
}

/// Leaves `newer (1 or 0)`, `version`, `url` and `sha256`, one per line.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_update_check(feed: *const c_char, current: *const c_char) -> i64 {
    bytes(|| {
        let (feed, current) = (text(feed)?, text(current)?);
        let mut body = String::new();
        fetch(feed, 30)?.take(MAX_MANIFEST).read_to_string(&mut body).map_err(|e| e.to_string())?;
        let manifest: serde_json::Value = serde_json::from_str(&body).map_err(|e| format!("invalid update manifest: {e}"))?;
        let field = |k: &str| manifest[k].as_str().unwrap_or("").to_string();
        let (version, url, sha256) = (field("version"), field("url"), field("sha256"));
        if version.is_empty() || url.is_empty() || [&version, &url, &sha256].iter().any(|s| s.contains(char::is_control)) {
            return Err("an update manifest needs 'version' and 'url'".into());
        }
        Ok(format!("{}\n{version}\n{url}\n{sha256}", newer(&version, current) as u8).into_bytes())
    })
}

fn download(url: &str, sha256: &str) -> Result<PathBuf, String> {
    let sha256 = sha256.trim().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("an update needs a 64-character SHA-256 digest".into());
    }
    let mut body = fetch(url, 300)?;
    let mut random = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random).map_err(|_| "no randomness")?;
    let name: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let path = std::env::temp_dir().join(format!("keel-update-{name}.bin"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path).map_err(|e| e.to_string())?;
    let written = (|| {
        let mut buf = vec![0; 64 * 1024];
        let mut total = 0;
        loop {
            let n = body.read(&mut buf).map_err(|e| format!("download failed: {e}"))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_ARTIFACT {
                return Err("the download exceeds 512 MiB".to_string());
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        file.sync_all().map_err(|e| e.to_string())?;
        let got = file_checksum(0, &path)?;
        if got != sha256 {
            return Err(format!("SHA-256 mismatch: the manifest says {sha256}, got {got}"));
        }
        fs::canonicalize(&path).map_err(|e| e.to_string())
    })();
    match written {
        Ok(canonical) => {
            lock(&STAGED).get_or_insert_with(HashMap::new).insert(canonical.clone(), sha256);
            Ok(canonical)
        }
        Err(e) => {
            let _ = fs::remove_file(&path);
            Err(e)
        }
    }
}

/// Leaves the staged file's path.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_update_download(url: *const c_char, sha256: *const c_char) -> i64 {
    bytes(|| Ok(download(text(url)?, text(sha256)?)?.to_string_lossy().into_owned().into_bytes()))
}

/// Put `staged` in place of `current`. It is copied next to it first: the temporary directory is
/// often another file system, where a rename fails.
fn replace_executable(staged: &Path, current: &Path) -> std::io::Result<()> {
    let name = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let sibling = current.with_file_name(format!(".{name}.keel-new"));
    fs::copy(staged, &sibling)?;
    let swapped = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(current).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o755) | 0o111;
            fs::set_permissions(&sibling, fs::Permissions::from_mode(mode))?;
        }
        // A running .exe cannot be overwritten, but it can be moved aside.
        #[cfg(windows)]
        {
            let backup = current.with_extension("old.exe");
            let _ = fs::remove_file(&backup);
            fs::rename(current, &backup)?;
            if let Err(e) = fs::rename(&sibling, current) {
                let _ = fs::rename(&backup, current);
                return Err(e);
            }
        }
        #[cfg(not(windows))]
        fs::rename(&sibling, current)?;
        Ok(())
    })();
    match swapped {
        Ok(()) => {
            let _ = fs::remove_file(staged);
        }
        Err(_) => {
            let _ = fs::remove_file(&sibling);
        }
    }
    swapped
}

fn install(staged: &Path, current: &Path) -> Result<(), String> {
    let canonical = fs::canonicalize(staged).map_err(|_| "no such staged update".to_string())?;
    let expected = lock(&STAGED).as_mut().and_then(|all| all.remove(&canonical)).ok_or("only a downloaded update can be installed")?;
    // Checked again: the file may have changed since it was downloaded.
    if file_checksum(0, &canonical)? != expected {
        return Err("the staged update changed after it was downloaded".into());
    }
    replace_executable(&canonical, current).map_err(|e| format!("cannot install the update: {e}"))
}

/// Replace the running executable. `system.relaunch` then starts the new one.
#[no_mangle]
pub unsafe extern "C" fn keel_sys_update_install(staged: *const c_char) -> i64 {
    unit(|| {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return Err("updates on a phone come through the app store".into());
        }
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        install(Path::new(text(staged)?), &current)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_origins() {
        assert!(newer("1.10.0", "1.9.0") && newer("2.0", "1.9.9") && !newer("1.0.0", "1.0.0"));
        assert!(allowed("https://example.com/x").is_ok() && allowed("http://127.0.0.1:80/x").is_ok());
        assert!(allowed("http://example.com/x").is_err() && allowed("http://localhost.example.com/").is_err() && allowed("file:///x").is_err());
    }

    #[test]
    fn only_a_checked_download_replaces_the_program() {
        let dir = std::env::temp_dir().join(format!("keel-update-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (current, artifact) = (dir.join("app"), dir.join("new"));
        fs::write(&current, "old").unwrap();
        fs::write(&artifact, "new").unwrap();
        assert!(install(&artifact, &current).unwrap_err().contains("only a downloaded"));

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/app", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in server.incoming().take(2) {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 2048]);
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nnew").unwrap();
            }
        });
        assert!(download(&url, &"0".repeat(64)).unwrap_err().contains("mismatch"));
        let digest = file_checksum(0, &artifact).unwrap();
        let staged = download(&url, &digest).unwrap();
        install(&staged, &current).unwrap();
        assert_eq!(fs::read_to_string(&current).unwrap(), "new");
        assert!(!staged.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
