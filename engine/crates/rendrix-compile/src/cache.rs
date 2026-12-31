//! Persistent, content-addressed compilation cache.
//!
//! Each cache entry is keyed by a SHA-256 digest of:
//! - the cache format + compiler version tag,
//! - the file extension / source kind,
//! - the effective JSX import source,
//! - the module mode (ESM vs CJS interop),
//! - and the exact input source bytes.
//!
//! Entries are written atomically via temporary file + rename so concurrent builds
//! cannot observe partially written cache entries.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Bump whenever transpilation output semantics change so stale cache entries
/// are automatically ignored without requiring manual cache clearing.
pub const CACHE_SCHEMA_VERSION: &str = "rendrix-compile/v1.2-oxc-0.165";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedTransform {
    pub js: String,
    pub source_map: Option<serde_json::Value>,
    pub is_commonjs: bool,
    pub specifiers: Vec<SpecifierRef>,
    #[serde(default)]
    pub cjs_named_exports: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecifierRef {
    pub spec: String,
    pub kind: SpecifierKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecifierKind {
    Import,
    Export,
    DynamicImport,
    Require,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CacheStats {
    pub memory_hits: usize,
    pub disk_hits: usize,
    pub misses: usize,
    pub writes: usize,
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct CompileCache {
    dir: Option<PathBuf>,
    mem: HashMap<String, CachedTransform>,
    pub stats: CacheStats,
}

impl CompileCache {
    /// Create a cache backed by `dir` on disk (created lazily on first write).
    pub fn with_dir(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            mem: HashMap::new(),
            stats: CacheStats::default(),
        }
    }

    /// Create an in-memory-only cache (no disk reads or writes).
    pub fn in_memory() -> Self {
        Self {
            dir: None,
            mem: HashMap::new(),
            stats: CacheStats::default(),
        }
    }

    /// Compute the deterministic content-addressed hex key for a source unit.
    pub fn compute_key(
        ext: &str,
        jsx_import_source: &str,
        rel_source_name: &str,
        treat_as_cjs_hint: bool,
        emit_source_maps: bool,
        source: &str,
    ) -> String {
        let mut h = Sha256::new();
        h.update(CACHE_SCHEMA_VERSION.as_bytes());
        h.update(b"\0");
        h.update(ext.as_bytes());
        h.update(b"\0");
        h.update(jsx_import_source.as_bytes());
        h.update(b"\0");
        h.update(rel_source_name.as_bytes());
        h.update(b"\0");
        h.update([u8::from(treat_as_cjs_hint), u8::from(emit_source_maps)]);
        h.update(b"\0");
        h.update(source.as_bytes());
        let digest = h.finalize();
        hex_encode(&digest)
    }

    pub fn get(&mut self, key: &str) -> Option<CachedTransform> {
        if let Some(entry) = self.mem.get(key) {
            self.stats.memory_hits += 1;
            return Some(entry.clone());
        }
        if let Some(dir) = &self.dir {
            let path = self.entry_path(dir, key);
            if let Ok(bytes) = fs::read(&path) {
                if let Ok(entry) = serde_json::from_slice::<CachedTransform>(&bytes) {
                    self.stats.disk_hits += 1;
                    self.mem.insert(key.to_string(), entry.clone());
                    return Some(entry);
                }
            }
        }
        self.stats.misses += 1;
        None
    }

    pub fn put(&mut self, key: String, entry: CachedTransform) {
        if let Some(dir) = &self.dir {
            let path = self.entry_path(dir, &key);
            if let Some(parent) = path.parent() {
                if fs::create_dir_all(parent).is_ok() {
                    if let Ok(bytes) = serde_json::to_vec(&entry) {
                        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
                        let tmp = parent.join(format!(".{key}.{}.{seq}.tmp", std::process::id()));
                        if fs::write(&tmp, &bytes).is_ok() {
                            if fs::rename(&tmp, &path).is_ok() {
                                self.stats.writes += 1;
                            } else {
                                let _ = fs::remove_file(&tmp);
                            }
                        }
                    }
                }
            }
        }
        self.mem.insert(key, entry);
    }

    /// Clear all on-disk and in-memory cache entries.
    pub fn clear(&mut self) -> std::io::Result<()> {
        self.mem.clear();
        if let Some(dir) = &self.dir {
            if dir.exists() {
                fs::remove_dir_all(dir)?;
            }
        }
        Ok(())
    }

    fn entry_path(&self, dir: &Path, key: &str) -> PathBuf {
        let shard = &key[..2.min(key.len())];
        dir.join(shard).join(format!("{key}.json"))
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex_encode(&h.finalize())
}
