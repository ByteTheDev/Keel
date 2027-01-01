//! ZIP and TAR archives. Extraction never leaves the destination directory, refuses links, and
//! stops at fixed limits on entries and bytes.

use crate::system::write_atomic;
use crate::*;
use flate2::{read::DeflateDecoder, read::GzDecoder, read::GzEncoder, write::DeflateEncoder, Compression};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 10_000;

struct Entry {
    name: String,
    size: u64,
    directory: bool,
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

/// Ensure an archive entry path is relative and cannot escape `dest`.
fn safe_archive_entry_path(dest: &Path, entry: &str) -> Result<PathBuf, String> {
    if entry.is_empty() || entry.contains(char::is_control) || entry.contains('\\') {
        return Err(format!("unsafe archive entry path '{entry}'"));
    }
    let p = Path::new(entry);
    if p.is_absolute() {
        return Err(format!("archive entry '{entry}' must be relative"));
    }
    let mut out = dest.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.len() >= 2 && s.as_bytes()[1] == b':' {
                    return Err(format!("archive entry '{entry}' contains a drive prefix"));
                }
                out.push(seg);
            }
            Component::CurDir => {}
            _ => return Err(format!("archive entry '{entry}' escapes destination directory")),
        }
    }
    Ok(out)
}

fn collect_archive_files(src: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_file() {
        let rel = src.strip_prefix(base).unwrap_or(src.file_name().map(Path::new).unwrap_or(src));
        let name = rel.to_string_lossy().replace('\\', "/");
        out.push((name, src.to_path_buf()));
    } else if meta.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(src).map_err(|e| e.to_string())?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            collect_archive_files(&e.path(), base, out)?;
            if out.len() > MAX_ARCHIVE_ENTRIES {
                return Err(format!("archive exceeds max entry count ({MAX_ARCHIVE_ENTRIES})"));
            }
        }
    }
    Ok(())
}

fn zip_create(src: &Path, out_path: &Path) -> Result<usize, String> {
    let base = if src.is_dir() { src } else { src.parent().unwrap_or(Path::new(".")) };
    let mut files = Vec::new();
    collect_archive_files(src, base, &mut files)?;
    let mut out = File::create(out_path).map_err(|e| e.to_string())?;
    let mut centrals: Vec<Vec<u8>> = Vec::with_capacity(files.len());
    let mut offset: u32 = 0;

    for (name, path) in &files {
        let data = fs::read(path).map_err(|e| e.to_string())?;
        let crc = crc32(&data);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&data).map_err(|e| e.to_string())?;
        let comp = enc.finish().map_err(|e| e.to_string())?;
        let (method, body) = if comp.len() < data.len() { (8u16, comp) } else { (0u16, data.clone()) };
        let name_b = name.as_bytes();

        let mut lh = Vec::with_capacity(30 + name_b.len());
        lh.extend_from_slice(&0x04034b50u32.to_le_bytes());
        lh.extend_from_slice(&20u16.to_le_bytes());
        lh.extend_from_slice(&0x0800u16.to_le_bytes());
        lh.extend_from_slice(&method.to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes());
        lh.extend_from_slice(&0x0021u16.to_le_bytes());
        lh.extend_from_slice(&crc.to_le_bytes());
        lh.extend_from_slice(&(body.len() as u32).to_le_bytes());
        lh.extend_from_slice(&(data.len() as u32).to_le_bytes());
        lh.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes());
        lh.extend_from_slice(name_b);
        out.write_all(&lh).map_err(|e| e.to_string())?;
        out.write_all(&body).map_err(|e| e.to_string())?;

        let mut ch = Vec::with_capacity(46 + name_b.len());
        ch.extend_from_slice(&0x02014b50u32.to_le_bytes());
        ch.extend_from_slice(&0x0314u16.to_le_bytes());
        ch.extend_from_slice(&20u16.to_le_bytes());
        ch.extend_from_slice(&0x0800u16.to_le_bytes());
        ch.extend_from_slice(&method.to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes());
        ch.extend_from_slice(&0x0021u16.to_le_bytes());
        ch.extend_from_slice(&crc.to_le_bytes());
        ch.extend_from_slice(&(body.len() as u32).to_le_bytes());
        ch.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ch.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes());
        ch.extend_from_slice(&(0o100644u32 << 16).to_le_bytes());
        ch.extend_from_slice(&offset.to_le_bytes());
        ch.extend_from_slice(name_b);
        centrals.push(ch);
        offset = offset.checked_add((lh.len() + body.len()) as u32).ok_or("ZIP exceeds 4 GiB")?;
    }

    let cd_start = offset;
    let mut cd_size: u32 = 0;
    for ch in &centrals {
        out.write_all(ch).map_err(|e| e.to_string())?;
        cd_size += ch.len() as u32;
    }
    out.write_all(&0x06054b50u32.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&0u16.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&0u16.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&(files.len() as u16).to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&(files.len() as u16).to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&cd_size.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&cd_start.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&0u16.to_le_bytes()).map_err(|e| e.to_string())?;
    Ok(files.len())
}

fn read_u16(b: &[u8], off: usize) -> Result<u16, String> {
    let s = b.get(off..off + 2).ok_or("truncated ZIP header")?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], off: usize) -> Result<u32, String> {
    let s = b.get(off..off + 4).ok_or("truncated ZIP header")?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn zip_list_or_extract(zip_path: &Path, dest: Option<&Path>) -> Result<Vec<Entry>, String> {
    let bytes = fs::read(zip_path).map_err(|e| e.to_string())?;
    if bytes.len() < 22 {
        return Err("invalid ZIP file (too short)".into());
    }
    let search_start = bytes.len().saturating_sub(65_557);
    let eocd = (search_start..=bytes.len() - 22)
        .rev()
        .find(|&i| bytes[i..i + 4] == 0x06054b50u32.to_le_bytes())
        .ok_or("invalid ZIP file: EOCD not found")?;
    let total_entries = read_u16(&bytes, eocd + 10)? as usize;
    if total_entries > MAX_ARCHIVE_ENTRIES {
        return Err(format!("ZIP exceeds max entry count ({MAX_ARCHIVE_ENTRIES})"));
    }
    let cd_offset = read_u32(&bytes, eocd + 16)? as usize;
    let mut pos = cd_offset;
    let mut entries = Vec::with_capacity(total_entries);
    let mut total_uncompressed = 0u64;

    if let Some(d) = dest {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }

    for _ in 0..total_entries {
        if read_u32(&bytes, pos)? != 0x02014b50 {
            return Err("corrupt ZIP central directory entry".into());
        }
        let method = read_u16(&bytes, pos + 10)?;
        let crc = read_u32(&bytes, pos + 16)?;
        let comp_size = read_u32(&bytes, pos + 20)? as usize;
        let uncomp_size = read_u32(&bytes, pos + 24)? as u64;
        let name_len = read_u16(&bytes, pos + 28)? as usize;
        let extra_len = read_u16(&bytes, pos + 30)? as usize;
        let comment_len = read_u16(&bytes, pos + 32)? as usize;
        let local_off = read_u32(&bytes, pos + 42)? as usize;
        let name_end = pos.checked_add(46).and_then(|v| v.checked_add(name_len)).ok_or("ZIP offset overflow")?;
        let name = String::from_utf8(bytes.get(pos + 46..name_end).ok_or("truncated ZIP name")?.to_vec())
            .map_err(|_| "ZIP entry name is not valid UTF-8")?;
        pos = name_end.checked_add(extra_len).and_then(|v| v.checked_add(comment_len)).ok_or("ZIP offset overflow")?;

        total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
        if total_uncompressed > MAX_ARCHIVE_BYTES {
            return Err(format!("ZIP exceeds max uncompressed limit ({MAX_ARCHIVE_BYTES} bytes)"));
        }

        if let Some(d) = dest {
            if name.ends_with('/') {
                let target = safe_archive_entry_path(d, name.trim_end_matches('/'))?;
                fs::create_dir_all(target).map_err(|e| e.to_string())?;
            } else {
                let target = safe_archive_entry_path(d, &name)?;
                if read_u32(&bytes, local_off)? != 0x04034b50 {
                    return Err("corrupt ZIP local file header".into());
                }
                let lh_name = read_u16(&bytes, local_off + 26)? as usize;
                let lh_extra = read_u16(&bytes, local_off + 28)? as usize;
                let data_start = local_off.checked_add(30).and_then(|v| v.checked_add(lh_name)).and_then(|v| v.checked_add(lh_extra)).ok_or("ZIP offset overflow")?;
                let data_end = data_start.checked_add(comp_size).ok_or("ZIP offset overflow")?;
                let raw = bytes.get(data_start..data_end).ok_or("truncated ZIP data")?;
                // Track actual inflated bytes cumulatively so forged `uncomp_size = 0` headers
                // cannot bypass MAX_ARCHIVE_BYTES across many entries.
                let remaining = MAX_ARCHIVE_BYTES.saturating_sub(total_uncompressed.saturating_sub(uncomp_size));
                let mut decoded = Vec::new();
                match method {
                    0 => {
                        if raw.len() as u64 > remaining {
                            return Err("ZIP exceeds max uncompressed limit".into());
                        }
                        decoded.extend_from_slice(raw);
                    }
                    8 => {
                        DeflateDecoder::new(raw)
                            .take(remaining.saturating_add(1))
                            .read_to_end(&mut decoded)
                            .map_err(|e| format!("ZIP inflate failed: {e}"))?;
                    }
                    other => return Err(format!("unsupported ZIP compression method {other}")),
                }
                if decoded.len() as u64 > remaining {
                    return Err("ZIP entry exceeds size limit".into());
                }
                total_uncompressed = total_uncompressed.saturating_sub(uncomp_size).saturating_add(decoded.len() as u64);
                if total_uncompressed > MAX_ARCHIVE_BYTES {
                    return Err(format!("ZIP exceeds max uncompressed limit ({MAX_ARCHIVE_BYTES} bytes)"));
                }
                if crc32(&decoded) != crc {
                    return Err(format!("ZIP CRC-32 mismatch for '{name}'"));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                write_atomic(&target, &decoded)?;
            }
        }
        if name.contains(char::is_control) {
            return Err("archive entry name has control characters".into());
        }
        entries.push(Entry { directory: name.ends_with('/'), name, size: uncomp_size });
    }
    Ok(entries)
}

// ---- TAR (ustar, optional gzip) -------------------------------------------------------------

fn write_tar_octal(buf: &mut [u8], value: u64) -> Result<(), String> {
    let width = buf.len().saturating_sub(1);
    let s = format!("{value:0width$o}\0");
    if s.len() != buf.len() {
        return Err(format!("TAR ustar field overflow: value {value} does not fit in {width} octal digits"));
    }
    buf.copy_from_slice(s.as_bytes());
    Ok(())
}

fn tar_header(name: &str, size: u64, mode: u32, kind: u8) -> Result<[u8; 512], String> {
    let mut h = [0u8; 512];
    let bytes = name.as_bytes();
    if bytes.len() <= 100 {
        h[..bytes.len()].copy_from_slice(bytes);
    } else {
        let split = name.rfind('/').ok_or_else(|| format!("TAR entry name too long: '{name}'"))?;
        let (prefix, leaf) = (&name[..split], &name[split + 1..]);
        if prefix.len() > 155 || leaf.len() > 100 {
            return Err(format!("TAR entry name exceeds ustar limits: '{name}'"));
        }
        h[..leaf.len()].copy_from_slice(leaf.as_bytes());
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    }
    write_tar_octal(&mut h[100..108], mode as u64)?;
    write_tar_octal(&mut h[108..116], 0)?;
    write_tar_octal(&mut h[116..124], 0)?;
    write_tar_octal(&mut h[124..136], size)?;
    write_tar_octal(&mut h[136..148], 0)?;
    h[148..156].fill(b' ');
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let chk = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(chk.as_bytes());
    Ok(h)
}

fn tar_create(src: &Path, out_path: &Path, gzip: bool) -> Result<usize, String> {
    let base = if src.is_dir() { src } else { src.parent().unwrap_or(Path::new(".")) };
    let mut files = Vec::new();
    collect_archive_files(src, base, &mut files)?;
    let mut raw = Vec::new();
    for (name, path) in &files {
        let data = fs::read(path).map_err(|e| e.to_string())?;
        let header = tar_header(name, data.len() as u64, 0o644, b'0')?;
        raw.extend_from_slice(&header);
        raw.extend_from_slice(&data);
        let pad = (512 - (data.len() % 512)) % 512;
        if pad > 0 {
            raw.resize(raw.len() + pad, 0);
        }
    }
    raw.resize(raw.len() + 1024, 0);
    let final_bytes = if gzip {
        let mut out = Vec::new();
        GzEncoder::new(raw.as_slice(), Compression::default()).read_to_end(&mut out).map_err(|e| e.to_string())?;
        out
    } else {
        raw
    };
    write_atomic(out_path, &final_bytes)?;
    Ok(files.len())
}

fn parse_tar_str(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).trim().to_string()
}

fn parse_tar_octal(field: &[u8]) -> Result<u64, String> {
    let s = parse_tar_str(field);
    if s.is_empty() { return Ok(0); }
    u64::from_str_radix(&s, 8).map_err(|_| format!("invalid TAR octal '{s}'"))
}

fn tar_list_or_extract(tar_path: &Path, dest: Option<&Path>, gzip: bool) -> Result<Vec<Entry>, String> {
    let file_bytes = fs::read(tar_path).map_err(|e| e.to_string())?;
    let bytes = if gzip {
        let mut dec = Vec::new();
        GzDecoder::new(file_bytes.as_slice()).take(MAX_ARCHIVE_BYTES + 1).read_to_end(&mut dec).map_err(|e| e.to_string())?;
        if dec.len() as u64 > MAX_ARCHIVE_BYTES {
            return Err("TAR.GZ exceeds maximum uncompressed size".into());
        }
        dec
    } else {
        file_bytes
    };
    if let Some(d) = dest {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let mut pos = 0usize;
    let mut total = 0u64;
    let mut entries = Vec::new();
    while pos + 512 <= bytes.len() {
        let h = &bytes[pos..pos + 512];
        pos += 512;
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let name_part = parse_tar_str(&h[0..100]);
        let prefix = parse_tar_str(&h[345..500]);
        let name = if prefix.is_empty() { name_part } else { format!("{prefix}/{name_part}") };
        let size = parse_tar_octal(&h[124..136])?;
        let kind = h[156];
        let padded = ((size + 511) / 512) * 512;
        let data_end = pos.checked_add(size as usize).ok_or("TAR overflow")?;
        if data_end > bytes.len() {
            return Err("truncated TAR entry".into());
        }
        total = total.saturating_add(size);
        if total > MAX_ARCHIVE_BYTES || entries.len() >= MAX_ARCHIVE_ENTRIES {
            return Err("TAR archive exceeds safety limits".into());
        }
        if kind == b'1' || kind == b'2' {
            return Err(format!("TAR archive contains disallowed link entry '{name}'"));
        }
        if let Some(d) = dest {
            if kind == b'5' {
                let target = safe_archive_entry_path(d, name.trim_end_matches('/'))?;
                fs::create_dir_all(target).map_err(|e| e.to_string())?;
            } else if kind == b'0' || kind == 0 {
                let target = safe_archive_entry_path(d, &name)?;
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                write_atomic(&target, &bytes[pos..data_end])?;
            }
        }
        if name.contains(char::is_control) {
            return Err("archive entry name has control characters".into());
        }
        entries.push(Entry { name, size, directory: kind == b'5' });
        pos = pos.saturating_add(padded as usize);
    }
    Ok(entries)
}


/// One line per entry: `d` or `f`, the size, then the name, separated by tabs.
fn listing(entries: Vec<Entry>) -> Vec<u8> {
    entries.iter().map(|e| format!("{}\t{}\t{}", if e.directory { "d" } else { "f" }, e.size, e.name)).collect::<Vec<_>>().join("\n").into_bytes()
}

/// `format`: 0 ZIP, 1 TAR, 2 TAR compressed with gzip. Returns how many files went in.
#[no_mangle]
pub unsafe extern "C" fn keel_zip_archive_create(format: i64, source: *const c_char, out: *const c_char) -> i64 {
    number(|| {
        let (source, out) = (Path::new(text(source)?), Path::new(text(out)?));
        let count = match format {
            0 => zip_create(source, out),
            _ => tar_create(source, out, format == 2),
        }?;
        Ok(count as i64)
    })
}

/// List the entries, extracting them into `into` unless it is empty. The listing is left to take.
#[no_mangle]
pub unsafe extern "C" fn keel_zip_archive_read(format: i64, archive: *const c_char, into: *const c_char) -> i64 {
    bytes(|| {
        let (archive, into) = (Path::new(text(archive)?), text(into)?);
        let into = (!into.is_empty()).then(|| Path::new(into));
        let entries = match format {
            0 => zip_list_or_extract(archive, into),
            _ => tar_list_or_extract(archive, into, format == 2),
        }?;
        Ok(listing(entries))
    })
}
