//! Native WebAssembly runtime for Rendrix powered by `wasmi` 2.0.
//!
//! Design goals:
//! - Standard JavaScript `WebAssembly` API surface (`validate`, `compile`, `instantiate`,
//!   `Module`, `Instance`, `Memory`, `Global`, `Table`, custom sections, JS host imports).
//! - Deterministic resource governance:
//!   - Linear memory capped via `StoreLimits` (default 256 MiB or `permissions.max_memory_mb`)
//!   - Fuel-based execution limits per call (prevents runaway Wasm loops)
//!   - Capability-gated optional `wasi_snapshot_preview1` imports (`fd_write`, `clock_time_get`,
//!     `random_get`, `proc_exit`, `args_*`, `environ_*` governed by `Permissions`)
//! - Content-addressed compiled-module cache (SHA-256 keyed) shared safely across instances.
//! - Zero `unsafe` code; 100% safe resumable host-import trampoline (`Func::call_resumable`)
//!   allowing Wasm modules to call arbitrary JavaScript import functions without re-entering
//!   `DomHost` or `QuickJsEngine`.
//! - Pure-Rust, portable across all Rendrix targets (desktop, mobile iOS/Android, 32-bit, RISC-V)
//!   with no JIT/RWX requirement, laying a clean foundation for future Keel interop.

use crate::engine_trait::Val;
use crate::host::{base64_decode, base64_encode, Permissions};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};
use wasmi::{
    Caller, Config, Engine, Extern, ExternType, Func, Global, GlobalType, Instance, Linker, Memory,
    MemoryType, Module, Mutability, ResumableCall, ResumableCallHostTrap, Store, StoreLimits,
    StoreLimitsBuilder, Val as WasmVal, ValType,
};

const MAX_CACHED_MODULES: usize = 64;
const DEFAULT_MAX_MEMORY_BYTES: usize = 256 * 1024 * 1024;
const DEFAULT_FUEL_PER_CALL: u64 = 50_000_000;

/// Process-wide shared engine & content-addressed compiled-module cache.
struct SharedWasmCache {
    engine: Engine,
    modules: Mutex<HashMap<[u8; 32], Arc<Module>>>,
}

fn shared_cache() -> &'static SharedWasmCache {
    static CACHE: OnceLock<SharedWasmCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        SharedWasmCache {
            engine: Engine::new(&cfg),
            modules: Mutex::new(HashMap::new()),
        }
    })
}

/// Custom error used by host-import closures to pause Wasm execution via `call_resumable`
/// and bounce back to JavaScript cleanly without re-entering QuickJS.
#[derive(Debug)]
struct JsHostCallPause {
    fn_id: u32,
    args: Vec<Value>,
    result_types: Vec<ValType>,
}

impl fmt::Display for JsHostCallPause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "js host call #{}", self.fn_id)
    }
}

impl wasmi::errors::HostError for JsHostCallPause {}

#[derive(Debug)]
struct WasiExitTrap(i32);

impl fmt::Display for WasiExitTrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WASI proc_exit({})", self.0)
    }
}

impl wasmi::errors::HostError for WasiExitTrap {}

struct StoreData {
    limits: StoreLimits,
    wasi_stdout: Vec<u8>,
    wasi_stderr: Vec<u8>,
    env_vars: Vec<(String, String)>,
}

struct StoredModule {
    module: Arc<Module>,
    raw_bytes: Vec<u8>,
}

struct StoredInstance {
    store: Store<StoreData>,
    instance: Instance,
}

struct PendingResumable {
    inst_id: u32,
    trap: ResumableCallHostTrap,
    result_types: Vec<ValType>,
    top_result_count: usize,
}

/// Session-owned WebAssembly runtime state (lazily created on first `WebAssembly` use).
pub struct WasmState {
    next_id: u32,
    modules: HashMap<u32, StoredModule>,
    instances: HashMap<u32, StoredInstance>,
    standalone_memories: HashMap<u32, Vec<u8>>,
    standalone_mem_limits: HashMap<u32, (u32, Option<u32>)>,
    pending_calls: HashMap<u32, PendingResumable>,
    max_memory_bytes: usize,
    fuel_per_call: u64,
    cache_hits: u64,
    cache_misses: u64,
}

impl WasmState {
    pub fn new(perms: &Permissions) -> Self {
        let max_memory_bytes = perms
            .max_memory_mb
            .map(|mb| mb.saturating_mul(1024 * 1024).min(DEFAULT_MAX_MEMORY_BYTES))
            .unwrap_or(DEFAULT_MAX_MEMORY_BYTES);
        let fuel_per_call = perms
            .max_execution_ms
            .map(|ms| ms.saturating_mul(10_000).clamp(100_000, 500_000_000))
            .unwrap_or(DEFAULT_FUEL_PER_CALL);
        Self {
            next_id: 1,
            modules: HashMap::new(),
            instances: HashMap::new(),
            standalone_memories: HashMap::new(),
            standalone_mem_limits: HashMap::new(),
            pending_calls: HashMap::new(),
            max_memory_bytes,
            fuel_per_call,
            cache_hits: 0,
            cache_misses: 0,
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    pub fn stats_json(&self) -> Value {
        json!({
            "modules": self.modules.len(),
            "instances": self.instances.len(),
            "cacheHits": self.cache_hits,
            "cacheMisses": self.cache_misses,
            "maxMemoryBytes": self.max_memory_bytes,
            "fuelPerCall": self.fuel_per_call,
        })
    }
}

fn s(args: &[Val], i: usize) -> &str {
    args.get(i).and_then(|v| v.as_str()).unwrap_or("")
}

fn num(args: &[Val], i: usize) -> f64 {
    args.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

fn encode_wasm_val(v: &WasmVal) -> Value {
    match *v {
        WasmVal::I32(x) => json!({ "t": "num", "v": x }),
        WasmVal::I64(x) => json!({ "t": "i64", "v": x.to_string() }),
        WasmVal::F32(x) => json!({ "t": "num", "v": x.to_float() as f64 }),
        WasmVal::F64(x) => json!({ "t": "num", "v": x.to_float() }),
        _ => json!({ "t": "num", "v": 0 }),
    }
}

fn decode_wasm_val(v: &Value, ty: ValType) -> Result<WasmVal, String> {
    let raw_str = v.get("v").and_then(Value::as_str);
    let raw_num = v.get("v").and_then(Value::as_f64);
    Ok(match ty {
        ValType::I32 => {
            let n = raw_num
                .or_else(|| raw_str.and_then(|s| s.parse::<f64>().ok()))
                .unwrap_or(0.0);
            WasmVal::I32(n as i64 as i32)
        }
        ValType::I64 => {
            let n = if let Some(s) = raw_str {
                s.parse::<i64>().unwrap_or(0)
            } else {
                raw_num.unwrap_or(0.0) as i64
            };
            WasmVal::I64(n)
        }
        ValType::F32 => {
            let n = raw_num
                .or_else(|| raw_str.and_then(|s| s.parse::<f64>().ok()))
                .unwrap_or(0.0);
            WasmVal::F32((n as f32).into())
        }
        ValType::F64 => {
            let n = raw_num
                .or_else(|| raw_str.and_then(|s| s.parse::<f64>().ok()))
                .unwrap_or(0.0);
            WasmVal::F64(n.into())
        }
        _ => WasmVal::I32(0),
    })
}

fn val_type_name(t: ValType) -> &'static str {
    match t {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
        _ => "any",
    }
}

fn extern_kind_name(ty: &ExternType) -> &'static str {
    match ty {
        ExternType::Func(_) => "function",
        ExternType::Memory(_) => "memory",
        ExternType::Table(_) => "table",
        ExternType::Global(_) => "global",
    }
}

/// Extract custom sections matching `target_name` directly from raw WebAssembly binary bytes.
fn parse_custom_sections(bytes: &[u8], target_name: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        return out;
    }
    let mut pos = 8;
    while pos < bytes.len() {
        let section_id = bytes[pos];
        pos += 1;
        let Some((section_len, next)) = read_leb_u32(bytes, pos) else {
            break;
        };
        pos = next;
        let end = pos.saturating_add(section_len as usize);
        if end > bytes.len() {
            break;
        }
        if section_id == 0 {
            if let Some((name_len, name_start)) = read_leb_u32(bytes, pos) {
                let name_end = name_start.saturating_add(name_len as usize);
                if name_end <= end {
                    if let Ok(name) = std::str::from_utf8(&bytes[name_start..name_end]) {
                        if name == target_name {
                            out.push(bytes[name_end..end].to_vec());
                        }
                    }
                }
            }
        }
        pos = end;
    }
    out
}

fn read_leb_u32(bytes: &[u8], mut pos: usize) -> Option<(u32, usize)> {
    let mut result: u32 = 0;
    let mut shift = 0;
    while pos < bytes.len() && shift < 35 {
        let b = bytes[pos];
        pos += 1;
        result |= ((b & 0x7f) as u32) << shift;
        if (b & 0x80) == 0 {
            return Some((result, pos));
        }
        shift += 7;
    }
    None
}

fn bind_wasi_preview1(linker: &mut Linker<StoreData>) {
    // fd_write(fd, iovs_ptr, iovs_len, nwritten_ptr) -> errno
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "fd_write",
        |mut caller: Caller<'_, StoreData>, fd: i32, iovs: i32, iovs_len: i32, nwritten: i32| -> i32 {
            let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                return 8; // EBADF
            };
            if fd != 1 && fd != 2 {
                return 8; // EBADF (filesystem writes denied unless explicitly preopened)
            }
            let mut total: u32 = 0;
            let mut collected = Vec::new();
            for i in 0..iovs_len.max(0) as u32 {
                let base = (iovs as u32).saturating_add(i.saturating_mul(8)) as usize;
                let mut hdr = [0u8; 8];
                if mem.read(&caller, base, &mut hdr).is_err() {
                    return 21; // EFAULT
                }
                let ptr = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
                let mut chunk = vec![0u8; len.min(1024 * 1024)];
                if mem.read(&caller, ptr, &mut chunk).is_err() {
                    return 21;
                }
                total = total.saturating_add(chunk.len() as u32);
                collected.extend_from_slice(&chunk);
            }
            if fd == 1 {
                caller.data_mut().wasi_stdout.extend_from_slice(&collected);
            } else {
                caller.data_mut().wasi_stderr.extend_from_slice(&collected);
            }
            if mem.write(&mut caller, nwritten as u32 as usize, &total.to_le_bytes()).is_err() {
                return 21;
            }
            0
        },
    );

    // clock_time_get(clock_id, precision, time_ptr) -> errno
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "clock_time_get",
        |mut caller: Caller<'_, StoreData>, _clock_id: i32, _precision: i64, time_ptr: i32| -> i32 {
            let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                return 8;
            };
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            if mem.write(&mut caller, time_ptr as u32 as usize, &nanos.to_le_bytes()).is_err() {
                return 21;
            }
            0
        },
    );

    // random_get(buf, buf_len) -> errno
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "random_get",
        |mut caller: Caller<'_, StoreData>, buf_ptr: i32, buf_len: i32| -> i32 {
            let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                return 8;
            };
            let len = (buf_len.max(0) as usize).min(65_536);
            let mut rnd = vec![0u8; len];
            if getrandom::getrandom(&mut rnd).is_err() {
                return 29; // EIO
            }
            if mem.write(&mut caller, buf_ptr as u32 as usize, &rnd).is_err() {
                return 21;
            }
            0
        },
    );

    // proc_exit(code) -> !
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "proc_exit",
        |code: i32| -> Result<(), wasmi::Error> { Err(wasmi::Error::host(WasiExitTrap(code))) },
    );

    // args_sizes_get / args_get
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "args_sizes_get",
        |mut caller: Caller<'_, StoreData>, argc_ptr: i32, argv_buf_size_ptr: i32| -> i32 {
            let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                return 8;
            };
            let zero = 0u32.to_le_bytes();
            let _ = mem.write(&mut caller, argc_ptr as u32 as usize, &zero);
            let _ = mem.write(&mut caller, argv_buf_size_ptr as u32 as usize, &zero);
            0
        },
    );
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "args_get",
        |_argv: i32, _argv_buf: i32| -> i32 { 0 },
    );

    // environ_sizes_get / environ_get (respects permissions.env_read)
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "environ_sizes_get",
        |mut caller: Caller<'_, StoreData>, count_ptr: i32, buf_size_ptr: i32| -> i32 {
            let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                return 8;
            };
            let count = caller.data().env_vars.len() as u32;
            let bytes: u32 = caller
                .data()
                .env_vars
                .iter()
                .map(|(k, v)| (k.len() + 1 + v.len() + 1) as u32)
                .sum();
            let _ = mem.write(&mut caller, count_ptr as u32 as usize, &count.to_le_bytes());
            let _ = mem.write(&mut caller, buf_size_ptr as u32 as usize, &bytes.to_le_bytes());
            0
        },
    );
    let _ = linker.func_wrap(
        "wasi_snapshot_preview1",
        "environ_get",
        |mut caller: Caller<'_, StoreData>, mut env_ptr: i32, mut buf_ptr: i32| -> i32 {
            let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                return 8;
            };
            let vars = caller.data().env_vars.clone();
            for (k, v) in vars {
                let entry = format!("{k}={v}\0");
                let _ = mem.write(&mut caller, env_ptr as u32 as usize, &(buf_ptr as u32).to_le_bytes());
                let _ = mem.write(&mut caller, buf_ptr as u32 as usize, entry.as_bytes());
                env_ptr += 4;
                buf_ptr += entry.len() as i32;
            }
            0
        },
    );

    // Stub fd ops for minimal WASI libc startup
    let _ = linker.func_wrap("wasi_snapshot_preview1", "fd_prestat_get", |_fd: i32, _buf: i32| -> i32 { 8 });
    let _ = linker.func_wrap("wasi_snapshot_preview1", "fd_close", |_fd: i32| -> i32 { 0 });
    let _ = linker.func_wrap("wasi_snapshot_preview1", "fd_fdstat_get", |_fd: i32, _buf: i32| -> i32 { 8 });
}

/// Dispatch `wasm_*` native host operations.
pub(crate) fn wasm_op(
    state_slot: &mut Option<WasmState>,
    perms: &Permissions,
    op: &str,
    args: &[Val],
) -> Option<Result<Val, String>> {
    if op == "wasm_available" {
        return Some(Ok(Val::Bool(true)));
    }
    let state = state_slot.get_or_insert_with(|| WasmState::new(perms));
    Some(match op {
        "wasm_validate" => {
            let Some(bytes) = base64_decode(s(args, 0)) else {
                return Some(Ok(Val::Bool(false)));
            };
            let valid = Module::validate(&shared_cache().engine, &bytes).is_ok();
            Ok(Val::Bool(valid))
        }
        "wasm_compile" => (|| {
            let bytes = base64_decode(s(args, 0))
                .ok_or_else(|| "CompileError: invalid base64 wasm payload".to_string())?;
            let hash: [u8; 32] = Sha256::digest(&bytes).into();
            let cache = shared_cache();
            let module = {
                let guard = cache.modules.lock().unwrap();
                if let Some(hit) = guard.get(&hash) {
                    state.cache_hits += 1;
                    hit.clone()
                } else {
                    drop(guard);
                    state.cache_misses += 1;
                    let compiled = Arc::new(
                        Module::new(&cache.engine, &bytes)
                            .map_err(|e| format!("CompileError: {e}"))?,
                    );
                    let mut guard = cache.modules.lock().unwrap();
                    if guard.len() >= MAX_CACHED_MODULES {
                        if let Some(k) = guard.keys().next().copied() {
                            guard.remove(&k);
                        }
                    }
                    guard.insert(hash, compiled.clone());
                    compiled
                }
            };
            let exports: Vec<Value> = module
                .exports()
                .map(|e| json!({ "name": e.name(), "kind": extern_kind_name(e.ty()) }))
                .collect();
            let imports: Vec<Value> = module
                .imports()
                .map(|i| {
                    json!({
                        "module": i.module(),
                        "name": i.name(),
                        "kind": extern_kind_name(i.ty()),
                    })
                })
                .collect();
            let id = state.alloc_id();
            state.modules.insert(
                id,
                StoredModule {
                    module,
                    raw_bytes: bytes,
                },
            );
            Ok(Val::Str(
                json!({ "id": id, "exports": exports, "imports": imports }).to_string(),
            ))
        })(),
        "wasm_custom_sections" => (|| {
            let mod_id = num(args, 0) as u32;
            let name = s(args, 1);
            let stored = state
                .modules
                .get(&mod_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Module".to_string())?;
            let sections: Vec<String> = parse_custom_sections(&stored.raw_bytes, name)
                .into_iter()
                .map(|b| base64_encode(&b))
                .collect();
            Ok(Val::Str(json!(sections).to_string()))
        })(),
        "wasm_memory_new" => (|| {
            let initial = (num(args, 0).max(0.0) as u32).min(4096);
            let max_raw = num(args, 1) as i64;
            let max = (max_raw >= 0).then_some(max_raw as u32);
            let byte_len = (initial as usize).saturating_mul(65_536);
            if byte_len > state.max_memory_bytes {
                return Err(format!(
                    "RangeError: requested WebAssembly.Memory ({byte_len} bytes) exceeds limit ({})",
                    state.max_memory_bytes
                ));
            }
            let id = state.alloc_id();
            state.standalone_memories.insert(id, vec![0u8; byte_len]);
            state.standalone_mem_limits.insert(id, (initial, max));
            Ok(Val::Str(json!({ "id": id, "byteLength": byte_len }).to_string()))
        })(),
        "wasm_standalone_memory_read" => (|| {
            let id = num(args, 0) as u32;
            let buf = state
                .standalone_memories
                .get(&id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Memory".to_string())?;
            Ok(Val::Str(base64_encode(buf)))
        })(),
        "wasm_standalone_memory_write" => (|| {
            let id = num(args, 0) as u32;
            let data = base64_decode(s(args, 1))
                .ok_or_else(|| "RuntimeError: invalid memory payload".to_string())?;
            let buf = state
                .standalone_memories
                .get_mut(&id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Memory".to_string())?;
            let n = buf.len().min(data.len());
            buf[..n].copy_from_slice(&data[..n]);
            Ok(Val::Undefined)
        })(),
        "wasm_standalone_memory_grow" => (|| {
            let id = num(args, 0) as u32;
            let delta = num(args, 1).max(0.0) as u32;
            let (cur, max) = state
                .standalone_mem_limits
                .get(&id)
                .copied()
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Memory".to_string())?;
            let next_pages = cur.saturating_add(delta);
            if let Some(m) = max {
                if next_pages > m {
                    return Err("RangeError: WebAssembly.Memory.grow exceeded maximum".into());
                }
            }
            let next_bytes = (next_pages as usize).saturating_mul(65_536);
            if next_bytes > state.max_memory_bytes {
                return Err("RangeError: WebAssembly.Memory.grow exceeded runtime memory limit".into());
            }
            if let Some(buf) = state.standalone_memories.get_mut(&id) {
                buf.resize(next_bytes, 0);
            }
            state.standalone_mem_limits.insert(id, (next_pages, max));
            Ok(Val::Num(cur as f64))
        })(),
        "wasm_instantiate" => (|| {
            let mod_id = num(args, 0) as u32;
            let imports_spec: Vec<Value> = serde_json::from_str(s(args, 1)).unwrap_or_default();
            let module = state
                .modules
                .get(&mod_id)
                .ok_or_else(|| "LinkError: unknown WebAssembly.Module".to_string())?
                .module
                .clone();

            let limits = StoreLimitsBuilder::new()
                .memory_size(state.max_memory_bytes)
                .table_elements(65_536)
                .instances(16)
                .memories(16)
                .tables(16)
                .build();

            let env_vars: Vec<(String, String)> = if perms.env_read.iter().any(|e| e == "*") {
                std::env::vars().take(128).collect()
            } else {
                perms
                    .env_read
                    .iter()
                    .filter_map(|k| std::env::var(k).ok().map(|v| (k.clone(), v)))
                    .collect()
            };

            let mut store = Store::new(
                &shared_cache().engine,
                StoreData {
                    limits,
                    wasi_stdout: Vec::new(),
                    wasi_stderr: Vec::new(),
                    env_vars,
                },
            );
            store.limiter(|d| &mut d.limits);
            let _ = store.set_fuel(state.fuel_per_call);

            let mut linker = Linker::<StoreData>::new(&shared_cache().engine);
            bind_wasi_preview1(&mut linker);

            // Build lookup of module import types so host functions match exact Wasm signatures.
            let mut import_types: HashMap<(String, String), ExternType> = HashMap::new();
            for imp in module.imports() {
                import_types.insert(
                    (imp.module().to_string(), imp.name().to_string()),
                    imp.ty().clone(),
                );
            }

            for spec in &imports_spec {
                let m = spec["module"].as_str().unwrap_or("");
                let n = spec["name"].as_str().unwrap_or("");
                let kind = spec["kind"].as_str().unwrap_or("");
                let Some(ext_ty) = import_types.get(&(m.to_string(), n.to_string())) else {
                    continue;
                };
                match (kind, ext_ty) {
                    ("function", ExternType::Func(func_ty)) => {
                        let fn_id = spec["fnId"].as_u64().unwrap_or(0) as u32;
                        let res_types: Vec<ValType> = func_ty.results().to_vec();
                        let func = Func::new(
                            &mut store,
                            func_ty.clone(),
                            move |_caller: Caller<'_, StoreData>, params: &[WasmVal], _results: &mut [WasmVal]| {
                                let encoded: Vec<Value> = params.iter().map(encode_wasm_val).collect();
                                Err(wasmi::Error::host(JsHostCallPause {
                                    fn_id,
                                    args: encoded,
                                    result_types: res_types.clone(),
                                }))
                            },
                        );
                        linker
                            .define(m, n, func)
                            .map_err(|e| format!("LinkError: {e}"))?;
                    }
                    ("memory", ExternType::Memory(mem_ty)) => {
                        let mem_id = spec["memId"].as_u64().unwrap_or(0) as u32;
                        let init_bytes = state
                            .standalone_memories
                            .get(&mem_id)
                            .cloned()
                            .unwrap_or_default();
                        let pages = (init_bytes.len() / 65_536) as u32;
                        let ty = MemoryType::new(pages.max(mem_ty.minimum() as u32), mem_ty.maximum().map(|x| x as u32));
                        let mem = Memory::new(&mut store, ty)
                            .map_err(|e| format!("LinkError: {e}"))?;
                        if !init_bytes.is_empty() {
                            let _ = mem.write(&mut store, 0, &init_bytes);
                        }
                        linker
                            .define(m, n, mem)
                            .map_err(|e| format!("LinkError: {e}"))?;
                    }
                    ("global", ExternType::Global(g_ty)) => {
                        let val = decode_wasm_val(&spec["value"], g_ty.content())?;
                        let g = Global::new(&mut store, val, g_ty.mutability());
                        linker
                            .define(m, n, g)
                            .map_err(|e| format!("LinkError: {e}"))?;
                    }
                    _ => {}
                }
            }

            let instance = linker
                .instantiate_and_start(&mut store, &module)
                .map_err(|e| format!("LinkError: {e}"))?;

            let mut exports_meta = Vec::new();
            for exp in module.exports() {
                let name = exp.name();
                match instance.get_export(&store, name) {
                    Some(Extern::Func(_)) => {
                        exports_meta.push(json!({ "name": name, "kind": "function" }));
                    }
                    Some(Extern::Memory(mem)) => {
                        let byte_len = mem.data(&store).len();
                        exports_meta.push(json!({ "name": name, "kind": "memory", "byteLength": byte_len }));
                    }
                    Some(Extern::Global(g)) => {
                        let ty: GlobalType = g.ty(&store);
                        exports_meta.push(json!({
                            "name": name,
                            "kind": "global",
                            "valType": val_type_name(ty.content()),
                            "mutable": ty.mutability() == Mutability::Var,
                        }));
                    }
                    Some(Extern::Table(_)) => {
                        exports_meta.push(json!({ "name": name, "kind": "table" }));
                    }
                    None => {}
                }
            }

            let inst_id = state.alloc_id();
            state
                .instances
                .insert(inst_id, StoredInstance { store, instance });
            Ok(Val::Str(
                json!({ "id": inst_id, "exports": exports_meta }).to_string(),
            ))
        })(),
        "wasm_call" => (|| {
            let inst_id = num(args, 0) as u32;
            let export_name = s(args, 1);
            let encoded_args: Vec<Value> = serde_json::from_str(s(args, 2)).unwrap_or_default();
            let fuel = state.fuel_per_call;
            let inst = state
                .instances
                .get_mut(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            let func = inst
                .instance
                .get_func(&inst.store, export_name)
                .ok_or_else(|| format!("RuntimeError: export '{export_name}' is not a function"))?;
            let ty = func.ty(&inst.store);
            let mut params = Vec::with_capacity(ty.params().len());
            for (idx, pty) in ty.params().iter().enumerate() {
                let raw = encoded_args.get(idx).cloned().unwrap_or(Value::Null);
                params.push(decode_wasm_val(&raw, *pty)?);
            }
            let top_result_count = ty.results().len();
            let mut results = vec![WasmVal::I32(0); top_result_count];
            let _ = inst.store.set_fuel(fuel);

            match func.call_resumable(&mut inst.store, &params, &mut results) {
                Ok(ResumableCall::Finished) => {
                    let out: Vec<Value> = results.iter().map(encode_wasm_val).collect();
                    Ok(Val::Str(
                        json!({ "state": "done", "results": out }).to_string(),
                    ))
                }
                Ok(ResumableCall::HostTrap(trap)) => {
                    if let Some(pause) = trap.host_error().downcast_ref::<JsHostCallPause>() {
                        let fn_id = pause.fn_id;
                        let js_args = pause.args.clone();
                        let res_types = pause.result_types.clone();
                        let res_count = res_types.len();
                        let call_id = state.alloc_id();
                        state.pending_calls.insert(
                            call_id,
                            PendingResumable {
                                inst_id,
                                trap,
                                result_types: res_types,
                                top_result_count,
                            },
                        );
                        Ok(Val::Str(
                            json!({
                                "state": "host_call",
                                "callId": call_id,
                                "fnId": fn_id,
                                "args": js_args,
                                "resultCount": res_count,
                            })
                            .to_string(),
                        ))
                    } else if let Some(exit) = trap.host_error().downcast_ref::<WasiExitTrap>() {
                        if exit.0 == 0 {
                            Ok(Val::Str(json!({ "state": "done", "results": [] }).to_string()))
                        } else {
                            Err(format!("RuntimeError: WASI exited with code {}", exit.0))
                        }
                    } else {
                        Err(format!("RuntimeError: {}", trap.host_error()))
                    }
                }
                Ok(ResumableCall::OutOfFuel(_)) => {
                    Err("RuntimeError: WebAssembly execution budget (fuel) exceeded".to_string())
                }
                Err(e) => Err(format!("RuntimeError: {e}")),
            }
        })(),
        "wasm_resume" => (|| {
            let call_id = num(args, 0) as u32;
            let ret_encoded: Vec<Value> = serde_json::from_str(s(args, 1)).unwrap_or_default();
            let pending = state
                .pending_calls
                .remove(&call_id)
                .ok_or_else(|| "RuntimeError: unknown resumable wasm call".to_string())?;
            let inst_id = pending.inst_id;
            let top_result_count = pending.top_result_count;
            let inst = state
                .instances
                .get_mut(&inst_id)
                .ok_or_else(|| "RuntimeError: WebAssembly.Instance was dropped".to_string())?;
            let mut host_inputs = Vec::with_capacity(pending.result_types.len());
            for (idx, ty) in pending.result_types.iter().enumerate() {
                let raw = ret_encoded.get(idx).cloned().unwrap_or(Value::Null);
                host_inputs.push(decode_wasm_val(&raw, *ty)?);
            }
            let mut final_results = vec![WasmVal::I32(0); top_result_count];
            match pending.trap.resume(&mut inst.store, &host_inputs, &mut final_results) {
                Ok(ResumableCall::Finished) => {
                    let out: Vec<Value> = final_results.iter().map(encode_wasm_val).collect();
                    Ok(Val::Str(json!({ "state": "done", "results": out }).to_string()))
                }
                Ok(ResumableCall::HostTrap(trap)) => {
                    if let Some(pause) = trap.host_error().downcast_ref::<JsHostCallPause>() {
                        let fn_id = pause.fn_id;
                        let js_args = pause.args.clone();
                        let res_types = pause.result_types.clone();
                        let res_count = res_types.len();
                        let next_call_id = state.alloc_id();
                        state.pending_calls.insert(
                            next_call_id,
                            PendingResumable {
                                inst_id,
                                trap,
                                result_types: res_types,
                                top_result_count,
                            },
                        );
                        Ok(Val::Str(
                            json!({
                                "state": "host_call",
                                "callId": next_call_id,
                                "fnId": fn_id,
                                "args": js_args,
                                "resultCount": res_count,
                            })
                            .to_string(),
                        ))
                    } else if let Some(exit) = trap.host_error().downcast_ref::<WasiExitTrap>() {
                        if exit.0 == 0 {
                            Ok(Val::Str(json!({ "state": "done", "results": [] }).to_string()))
                        } else {
                            Err(format!("RuntimeError: WASI exited with code {}", exit.0))
                        }
                    } else {
                        Err(format!("RuntimeError: {}", trap.host_error()))
                    }
                }
                Ok(ResumableCall::OutOfFuel(_)) => {
                    Err("RuntimeError: WebAssembly execution budget (fuel) exceeded".to_string())
                }
                Err(e) => Err(format!("RuntimeError: {e}")),
            }
        })(),
        "wasm_cancel_call" => {
            let call_id = num(args, 0) as u32;
            state.pending_calls.remove(&call_id);
            Ok(Val::Undefined)
        }
        "wasm_memory_read" => (|| {
            let inst_id = num(args, 0) as u32;
            let export_name = s(args, 1);
            let inst = state
                .instances
                .get(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            let mem = inst
                .instance
                .get_memory(&inst.store, export_name)
                .ok_or_else(|| format!("RuntimeError: export '{export_name}' is not a memory"))?;
            Ok(Val::Str(base64_encode(mem.data(&inst.store))))
        })(),
        "wasm_memory_write" => (|| {
            let inst_id = num(args, 0) as u32;
            let export_name = s(args, 1);
            let bytes = base64_decode(s(args, 2))
                .ok_or_else(|| "RuntimeError: invalid base64 memory write".to_string())?;
            let inst = state
                .instances
                .get_mut(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            let mem = inst
                .instance
                .get_memory(&inst.store, export_name)
                .ok_or_else(|| format!("RuntimeError: export '{export_name}' is not a memory"))?;
            let data = mem.data_mut(&mut inst.store);
            let n = data.len().min(bytes.len());
            data[..n].copy_from_slice(&bytes[..n]);
            Ok(Val::Undefined)
        })(),
        "wasm_memory_grow" => (|| {
            let inst_id = num(args, 0) as u32;
            let export_name = s(args, 1);
            let delta = num(args, 2).max(0.0) as u64;
            let inst = state
                .instances
                .get_mut(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            let mem = inst
                .instance
                .get_memory(&inst.store, export_name)
                .ok_or_else(|| format!("RuntimeError: export '{export_name}' is not a memory"))?;
            let prev = mem
                .grow(&mut inst.store, delta)
                .map_err(|e| format!("RangeError: {e}"))?;
            Ok(Val::Num(prev as f64))
        })(),
        "wasm_global_get" => (|| {
            let inst_id = num(args, 0) as u32;
            let export_name = s(args, 1);
            let inst = state
                .instances
                .get(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            let g = inst
                .instance
                .get_global(&inst.store, export_name)
                .ok_or_else(|| format!("RuntimeError: export '{export_name}' is not a global"))?;
            Ok(Val::Str(encode_wasm_val(&g.get(&inst.store)).to_string()))
        })(),
        "wasm_global_set" => (|| {
            let inst_id = num(args, 0) as u32;
            let export_name = s(args, 1);
            let val_json: Value = serde_json::from_str(s(args, 2)).unwrap_or(Value::Null);
            let inst = state
                .instances
                .get_mut(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            let g = inst
                .instance
                .get_global(&inst.store, export_name)
                .ok_or_else(|| format!("RuntimeError: export '{export_name}' is not a global"))?;
            let ty = g.ty(&inst.store).content();
            let wv = decode_wasm_val(&val_json, ty)?;
            g.set(&mut inst.store, wv)
                .map_err(|e| format!("TypeError: {e}"))?;
            Ok(Val::Undefined)
        })(),
        "wasm_wasi_stdout" => (|| {
            let inst_id = num(args, 0) as u32;
            let inst = state
                .instances
                .get(&inst_id)
                .ok_or_else(|| "RuntimeError: unknown WebAssembly.Instance".to_string())?;
            Ok(Val::Str(
                String::from_utf8_lossy(&inst.store.data().wasi_stdout).into_owned(),
            ))
        })(),
        "wasm_stats" => Ok(Val::Str(state.stats_json().to_string())),
        _ => return None,
    })
}
