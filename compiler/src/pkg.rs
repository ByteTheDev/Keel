//! Source packages, copied into the project's `vendor` directory from a local directory or a
//! git repository. Keel already discovers modules recursively, so builds never need the network.
use keel::driver;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What `add` wrote: where the package came from and a fingerprint of every file.
struct Manifest {
    source: String,
    commit: String,
    files: BTreeMap<String, String>,
}
const RECORD: &str = ".keel-package.json";

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn check_dir(dir: &Path) -> Result<()> {
    if !dir.symlink_metadata()?.is_dir() {
        return Err(format!(
            "expected a directory without a symlink at {}",
            dir.display()
        )
        .into());
    }
    Ok(())
}

// Change detection for local edits. This is not a signature or a trust decision.
fn fingerprint(bytes: &[u8]) -> String {
    format!(
        "{:016x}",
        bytes
            .iter()
            .fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64)
                .wrapping_mul(0x100000001b3))
    )
}

fn record(dir: &Path) -> Result<Manifest> {
    check_dir(dir)?;
    let v: serde_json::Value = serde_json::from_slice(&fs::read(dir.join(RECORD))?)?;
    let text = |key: &str| v[key].as_str().map(str::to_string);
    let files = v["files"].as_object().and_then(|m| {
        m.iter()
            .map(|(k, x)| Some((k.clone(), x.as_str()?.to_string())))
            .collect::<Option<BTreeMap<_, _>>>()
    });
    match (text("source"), text("commit"), files) {
        (Some(source), Some(commit), Some(files))
            if !files.is_empty()
                && files
                    .keys()
                    .all(|k| k.strip_suffix(".kl").is_some_and(safe_name)) =>
        {
            Ok(Manifest {
                source,
                commit,
                files,
            })
        }
        _ => Err(format!("invalid package record in {}", dir.display()).into()),
    }
}

/// `https://`, `ssh://`, `file://` or `git@host:path`, optionally followed by `#` and a tag or branch.
fn is_git(source: &str) -> bool {
    ["https://", "ssh://", "file://", "git@"]
        .iter()
        .any(|p| source.starts_with(p))
}

/// A temporary directory next to the vendored packages, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(vendor: &Path, what: &str) -> Result<Self> {
        fs::create_dir_all(vendor)?;
        let dir = vendor.join(format!(".{what}-{}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The modules of `source` and, for git, the commit they come from.
fn fetch(source: &str, vendor: &Path) -> Result<(BTreeMap<String, String>, String)> {
    let mut files = BTreeMap::new();
    if !is_git(source) {
        collect(&driver::source_root(source), &mut files)?;
        return Ok((files, String::new()));
    }
    let (url, rev) = source.split_once('#').unwrap_or((source, ""));
    let scratch = Scratch::new(vendor, "fetch")?;
    let git = |args: &[&str]| -> Result<String> {
        let out = Command::new("git")
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| format!("cannot run git: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("git could not fetch {source}\n{}", err.trim()).into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let dir = scratch.0.to_str().ok_or("invalid vendor path")?;
    let mut clone = vec!["clone", "--quiet", "--depth", "1"];
    let branch = format!("--branch={rev}");
    if !rev.is_empty() {
        clone.push(&branch);
    }
    clone.extend(["--", url, dir]);
    git(&clone)?;
    let commit = git(&["-C", dir, "rev-parse", "HEAD"])?;
    collect(&driver::source_root(dir), &mut files)?;
    Ok((files, commit))
}

/// Checks the project together with the new modules, then writes them in one rename.
/// Updates check the project without the version they replace.
fn install(name: &str, source: &str, vendor: &Path, update: bool) -> Result<()> {
    let dest = vendor.join(name);
    let (files, commit) = fetch(source, vendor)?;
    if files.is_empty() {
        return Err("no library modules found".into());
    }
    let mut inputs = driver::inputs_for(".", false)?;
    if update {
        let old = fs::canonicalize(&dest)?;
        inputs.retain(|i| !fs::canonicalize(&i.path).is_ok_and(|p| p.starts_with(&old)));
    }
    let prefix = format!("{name}/");
    for (module, src) in &files {
        inputs.push(driver::Input::new(
            &format!("{prefix}{module}.kl"),
            src,
            module,
            false,
        ));
    }
    let mut diags = keel::diag::Diags::default();
    let checked = driver::check(&inputs, &mut diags);
    if let Some(error) = diags.sorted().first() {
        return Err(error.render(&checked.program.sm).into());
    }
    let tmp = Scratch::new(vendor, "install")?;
    let mut prints = serde_json::Map::new();
    for (module, src) in &files {
        let file = format!("{module}.kl");
        fs::write(tmp.0.join(&file), src)?;
        prints.insert(file, fingerprint(src.as_bytes()).into());
    }
    let record = json!({"source":source,"commit":commit,"files":prints});
    fs::write(tmp.0.join(RECORD), serde_json::to_vec_pretty(&record)?)?;
    if update {
        // Keep the old version until the new one is in place.
        let old = Scratch(vendor.join(format!(".old-{}", std::process::id())));
        fs::rename(&dest, &old.0)?;
        if let Err(e) = fs::rename(&tmp.0, &dest) {
            fs::rename(&old.0, &dest)?;
            return Err(e.into());
        }
    } else {
        fs::rename(&tmp.0, &dest)?;
    }
    // Foreign and unsafe code deserves a look before it runs.
    for item in keel::audit::audit(&checked.program, &checked.info) {
        let line = item.render(&checked.program.sm);
        if line.contains(&format!(" {prefix}")) {
            println!("{line}");
        }
    }
    Ok(())
}

fn verify(dir: &Path) -> Result<()> {
    let entries = record(dir)?.files;
    for (file, expected) in &entries {
        let path = dir.join(file);
        if !path.symlink_metadata()?.is_file() || fingerprint(&fs::read(&path)?) != *expected {
            return Err(format!("modified package file {}", path.display()).into());
        }
    }
    for item in fs::read_dir(dir)? {
        let item = item?;
        let file = item
            .file_name()
            .into_string()
            .map_err(|_| "invalid filename")?;
        let generated = file
            .strip_suffix(".kli")
            .is_some_and(|stem| entries.contains_key(&format!("{stem}.kl")))
            && fs::read_to_string(item.path())?
                .starts_with(&format!("// {file}: generated by keel;"));
        if !item.file_type()?.is_file()
            || !(file == RECORD || entries.contains_key(&file) || generated)
        {
            return Err(format!("unexpected file {}", item.path().display()).into());
        }
    }
    Ok(())
}

fn collect(dir: &Path, files: &mut BTreeMap<String, String>) -> Result<()> {
    check_dir(dir)?;
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| "invalid filename")?;
        if name.starts_with('.') {
            continue;
        }
        let ty = item.file_type()?;
        if ty.is_symlink() {
            return Err("package contains a symlink".into());
        }
        if ty.is_dir() {
            collect(&item.path(), files)?;
        } else if name.ends_with(".c") {
            return Err("local packages must be pure Keel".into());
        } else if name.ends_with(".kl") && !name.ends_with(".test.kl") {
            let module = name.trim_end_matches(".kl");
            if !ty.is_file()
                || !safe_name(module)
                || name != format!("{module}.kl")
                || module == "main"
            {
                return Err(format!("invalid library module {name}").into());
            }
            if files
                .insert(module.into(), fs::read_to_string(item.path())?)
                .is_some()
            {
                return Err(format!("duplicate module {module}").into());
            }
        }
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let root = driver::source_root(".");
    check_dir(&root)?;
    let vendor = root.join("vendor");
    if vendor.try_exists()? {
        check_dir(&vendor)?;
    }
    let action = args.first().map(String::as_str);
    if matches!(action, Some("list" | "verify")) && args.len() == 1 {
        if !vendor.exists() {
            return Ok(());
        }
        let mut dirs = fs::read_dir(&vendor)?.collect::<std::io::Result<Vec<_>>>()?;
        dirs.sort_by_key(|d| d.file_name());
        for entry in dirs {
            let path = entry.path();
            if !entry.file_type()?.is_dir() || !path.join(RECORD).exists() {
                continue;
            }
            if action == Some("verify") {
                verify(&path)?;
            }
            let r = record(&path)?;
            let commit = r.commit.get(..12).unwrap_or_default();
            println!(
                "{}  {}  {}{}{commit}",
                entry.file_name().to_string_lossy(),
                r.files
                    .keys()
                    .map(|k| k.trim_end_matches(".kl"))
                    .collect::<Vec<_>>()
                    .join(" "),
                r.source,
                if commit.is_empty() { "" } else { " @ " },
            );
        }
        return Ok(());
    }
    let usage = "usage: keel pkg add NAME DIR|GIT_URL[#TAG] | update NAME | remove NAME | list | verify";
    let name = args.get(1).filter(|n| safe_name(n)).ok_or(usage)?;
    let dest = vendor.join(name);
    match (action, args.len()) {
        (Some("add"), 3) => {
            if dest.try_exists()? {
                return Err("package already exists".into());
            }
            install(name, &args[2], &vendor, false)
        }
        (Some("update"), 2) => {
            verify(&dest)?; // never discard local edits
            install(name, &record(&dest)?.source, &vendor, true)
        }
        (Some("remove"), 2) => {
            verify(&dest)?;
            fs::remove_dir_all(dest)?;
            Ok(())
        }
        _ => Err(usage.into()),
    }
}
