//! Running WebAssembly modules inside an application (interpreted by `wasmi`, so it works where
//! generating machine code is not allowed). Modules are sandboxed: they are given no imports, a
//! memory ceiling and a budget of instructions for each call.

use crate::*;
use wasmi::{Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, Val, ValType};

struct Instance {
    state: Mutex<State>,
}

struct State {
    store: Store<StoreLimits>,
    instance: wasmi::Instance,
    fuel: u64,
}

impl State {
    fn memory(&self) -> Result<Memory, String> {
        self.instance.get_memory(&self.store, "memory").ok_or_else(|| "the module exports no memory".into())
    }

    fn refuel(&mut self) -> Result<(), String> {
        self.store.set_fuel(self.fuel).map_err(|e| e.to_string())
    }
}

/// Compile and start a module, with its linear memory limited to `max_bytes` and each call to
/// `fuel` units of work (roughly one per instruction).
#[no_mangle]
pub unsafe extern "C" fn keel_wasm_load(data: *const u8, len: i64, max_bytes: i64, fuel: i64) -> i64 {
    number(|| {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, slice(data, len)).map_err(|e| format!("invalid module: {e}"))?;
        if let Some(import) = module.imports().next() {
            return Err(format!("the module needs the import {}.{}; modules are run without imports", import.module(), import.name()));
        }
        let limits = StoreLimitsBuilder::new().memory_size(max_bytes.max(0) as usize).trap_on_grow_failure(false).build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        let fuel = fuel.max(1) as u64;
        store.set_fuel(fuel).map_err(|e| e.to_string())?;
        let instance = Linker::new(&engine).instantiate_and_start(&mut store, &module).map_err(|e| e.to_string())?;
        Ok(insert(Instance { state: Mutex::new(State { store, instance, fuel }) }))
    })
}

/// Call an exported function, passing integers as `i64` or floating point values as the bits of
/// an `f64`. Returns how many results there are to take.
unsafe fn call(id: i64, name: *const c_char, args: &[i64], floats: i64) -> i64 {
    let found = bytes(|| {
        let name = text(name)?;
        let instance = get::<Instance>(id)?;
        let mut state = lock(&instance.state);
        let function = state.instance.get_func(&state.store, name).ok_or_else(|| format!("no exported function '{name}'"))?;
        let signature = function.ty(&state.store);
        if signature.params().len() != args.len() {
            return Err(format!("'{name}' takes {} arguments, not {}", signature.params().len(), args.len()));
        }
        let wrong = |t: &ValType| {
            format!("'{name}' uses {t:?}; call it with {}", if matches!(t, ValType::F32 | ValType::F64) { "call_float" } else { "call" })
        };
        let inputs = signature
            .params()
            .iter()
            .zip(args)
            .map(|(t, &bits)| match (t, floats != 0) {
                (ValType::I32, false) => i32::try_from(bits)
                    .or_else(|_| u32::try_from(bits).map(|v| v as i32))
                    .map(Val::I32)
                    .map_err(|_| format!("{bits} does not fit the i32 '{name}' takes")),
                (ValType::I64, false) => Ok(Val::I64(bits)),
                (ValType::F32, true) => Ok(Val::F32((f64::from_bits(bits as u64) as f32).into())),
                (ValType::F64, true) => Ok(Val::F64(f64::from_bits(bits as u64).into())),
                (t, _) => Err(wrong(t)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut outputs = signature.results().iter().map(|&t| Val::default_for_ty(t)).collect::<Vec<_>>();
        state.refuel()?;
        function.call(&mut state.store, &inputs, &mut outputs).map_err(|e| format!("'{name}' trapped: {e}"))?;
        let mut out = Vec::with_capacity(outputs.len() * 8);
        for value in outputs {
            let bits = match (value, floats != 0) {
                (Val::I32(v), false) => v as i64,
                (Val::I64(v), false) => v,
                (Val::F32(v), true) => (f32::from(v) as f64).to_bits() as i64,
                (Val::F64(v), true) => f64::from(v).to_bits() as i64,
                (other, _) => return Err(wrong(&other.ty())),
            };
            out.extend(bits.to_le_bytes());
        }
        Ok(out)
    });
    if found < 0 {
        found
    } else {
        found / 8
    }
}

unsafe fn values<'a, T>(data: *const T, count: i64) -> &'a [T] {
    if data.is_null() || count <= 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data, count as usize)
    }
}

#[no_mangle]
pub unsafe extern "C" fn keel_wasm_call(id: i64, name: *const c_char, args: *const i64, count: i64) -> i64 {
    call(id, name, values(args, count), 0)
}

#[no_mangle]
pub unsafe extern "C" fn keel_wasm_call_float(id: i64, name: *const c_char, args: *const f64, count: i64) -> i64 {
    let bits: Vec<i64> = values(args, count).iter().map(|v: &f64| v.to_bits() as i64).collect();
    call(id, name, &bits, 1)
}

#[no_mangle]
pub extern "C" fn keel_wasm_memory_size(id: i64) -> i64 {
    number(|| {
        let instance = get::<Instance>(id)?;
        let state = lock(&instance.state);
        Ok(state.memory()?.data(&state.store).len() as i64)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_wasm_read(id: i64, offset: i64, out: *mut u8, len: i64) -> i64 {
    unit(|| {
        let instance = get::<Instance>(id)?;
        let state = lock(&instance.state);
        let memory = state.memory()?;
        if len <= 0 {
            return Ok(());
        }
        let out = std::slice::from_raw_parts_mut(out, len as usize);
        let offset = usize::try_from(offset).map_err(|_| "negative offset".to_string())?;
        memory.read(&state.store, offset, out).map_err(|_| "outside the module's memory".to_string())
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_wasm_write(id: i64, offset: i64, data: *const u8, len: i64) -> i64 {
    unit(|| {
        let instance = get::<Instance>(id)?;
        let mut state = lock(&instance.state);
        let memory = state.memory()?;
        let offset = usize::try_from(offset).map_err(|_| "negative offset".to_string())?;
        memory.write(&mut state.store, offset, slice(data, len)).map_err(|_| "outside the module's memory".to_string())
    })
}

#[no_mangle]
pub extern "C" fn keel_native_adopt_wasm(id: i64) -> i64 {
    id
}
#[no_mangle]
pub extern "C" fn keel_native_id_wasm(handle: i64) -> i64 {
    handle
}
unsafe fn take_values<T>(out: *mut T, count: i64, convert: fn([u8; 8]) -> T) -> i64 {
    number(|| {
        BYTES.with(|b| {
            let b = std::mem::take(&mut *b.borrow_mut());
            if count < (b.len() / 8) as i64 {
                return Err("buffer too small".into());
            }
            for (i, chunk) in b.chunks_exact(8).enumerate() {
                *out.add(i) = convert(chunk.try_into().expect("eight bytes"));
            }
            Ok((b.len() / 8) as i64)
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_wasm_take(out: *mut i64, count: i64) -> i64 {
    take_values(out, count, i64::from_le_bytes)
}

#[no_mangle]
pub unsafe extern "C" fn keel_wasm_take_float(out: *mut f64, count: i64) -> i64 {
    take_values(out, count, |b| f64::from_bits(u64::from_le_bytes(b)))
}
