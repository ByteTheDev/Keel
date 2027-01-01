//! The C interface behind Keel's `physics` module. The simulation itself is in [`world`].
//!
//! A call returns a number; `-1` means it failed and [`keel_physics_error`] says why.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

mod world;
#[cfg(test)]
mod tests;

use world::World;

thread_local! {
    static ERROR: RefCell<CString> = RefCell::default();
}

fn fail(e: &str) -> i64 {
    ERROR.with(|slot| *slot.borrow_mut() = CString::new(e.replace('\0', "")).expect("NUL removed"));
    -1
}

fn number(f: impl FnOnce() -> Result<i64, String>) -> i64 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => fail(&e),
        Err(_) => fail("the physics engine panicked"),
    }
}

/// # Safety
/// `data` must be valid for `len` values (it may be null when `len` is 0).
unsafe fn slice<'a, T>(data: *const T, len: i64) -> &'a [T] {
    if data.is_null() || len <= 0 { &[] } else { std::slice::from_raw_parts(data, len as usize) }
}

/// # Safety
/// `out` must be valid for `len` values.
unsafe fn fill<T: Copy>(out: *mut T, len: i64, values: &[T]) -> Result<(), String> {
    if len != values.len() as i64 || (out.is_null() && len > 0) {
        return Err(format!("expected room for {} values, not {len}", values.len()));
    }
    if len > 0 {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out, values.len());
    }
    Ok(())
}

static WORLDS: Mutex<Option<HashMap<i64, Arc<Mutex<World>>>>> = Mutex::new(None);
static NEXT: AtomicI64 = AtomicI64::new(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Run `f` on a world. Worlds do not wait for each other, so tasks may each step their own.
fn world(id: i64, f: impl FnOnce(&mut World) -> Result<i64, String>) -> i64 {
    number(|| {
        let world = lock(&WORLDS).as_ref().and_then(|all| all.get(&id).cloned()).ok_or("this physics world has been closed")?;
        let mut world = lock(&world);
        f(&mut world)
    })
}

#[no_mangle]
pub extern "C" fn keel_physics_error() -> *const c_char {
    ERROR.with(|e| e.borrow().as_ptr())
}

/// `gravity` pulls down, in units per second squared.
#[no_mangle]
pub extern "C" fn keel_physics_world(gravity: f64) -> i64 {
    number(|| {
        let world = World::new(gravity)?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        lock(&WORLDS).get_or_insert_with(HashMap::new).insert(id, Arc::new(Mutex::new(world)));
        Ok(id)
    })
}

#[no_mangle]
pub extern "C" fn keel_physics_drop(id: i64) {
    let world = lock(&WORLDS).as_mut().and_then(|all| all.remove(&id));
    drop(world);
}

#[no_mangle]
pub extern "C" fn keel_physics_adopt(id: i64) -> i64 {
    id
}

#[no_mangle]
pub extern "C" fn keel_physics_id(handle: i64) -> i64 {
    handle
}

/// Add a body (see [`World::add`]), or with `body` above 0 another shape to that body. Returns the body.
///
/// # Safety
/// `size` and `index` must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn keel_physics_add(id: i64, body: i64, kind: i64, shape: i64, size: *const f64, size_len: i64, index: *const i64, index_len: i64, x: f64, y: f64, z: f64) -> i64 {
    world(id, |w| {
        let shape = world::shape(shape, slice(size, size_len), slice(index, index_len))?;
        if body > 0 { w.attach(body, shape, [x, y, z]).map(|()| body) } else { w.add(kind, shape, [x, y, z]) }
    })
}

#[no_mangle]
pub extern "C" fn keel_physics_character(id: i64, radius: f64, height: f64, x: f64, y: f64, z: f64) -> i64 {
    world(id, |w| w.character(radius, height, [x, y, z]))
}

#[no_mangle]
pub extern "C" fn keel_physics_remove(id: i64, body: i64) -> i64 {
    world(id, |w| w.remove(body).map(|()| 0))
}

/// Change a body, see [`World::set`] for what `what` means.
#[no_mangle]
pub extern "C" fn keel_physics_set(id: i64, body: i64, what: i64, x: f64, y: f64, z: f64) -> i64 {
    world(id, |w| w.set(body, what, [x, y, z]).map(|()| 0))
}

/// Read a body, see [`World::get`].
///
/// # Safety
/// `out` must be valid for `len` values.
#[no_mangle]
pub unsafe extern "C" fn keel_physics_get(id: i64, body: i64, what: i64, out: *mut f64, len: i64) -> i64 {
    world(id, |w| fill(out, len, &w.get(body, what)?).map(|()| 0))
}

#[no_mangle]
pub extern "C" fn keel_physics_has(id: i64, body: i64) -> i64 {
    world(id, |w| Ok(w.has(body) as i64))
}

/// Let time pass. Returns how many fixed steps that took.
#[no_mangle]
pub extern "C" fn keel_physics_step(id: i64, dt: f64) -> i64 {
    world(id, |w| w.step(dt))
}

/// Have a mesh follow a body, `offset` away in the body's own directions. Below 0 stops it.
#[no_mangle]
pub extern "C" fn keel_physics_follow(id: i64, body: i64, node: i64, x: f64, y: f64, z: f64) -> i64 {
    world(id, |w| w.follow(body, node, [x, y, z]).map(|()| 0))
}

/// Collect what followed bodies have moved, for [`keel_physics_take`]. Returns how many.
#[no_mangle]
pub extern "C" fn keel_physics_moved(id: i64) -> i64 {
    world(id, |w| Ok(w.collect_moved() as i64))
}

/// # Safety
/// `nodes` must be valid for `count` values and `poses` for `len`.
#[no_mangle]
pub unsafe extern "C" fn keel_physics_take(id: i64, nodes: *mut i64, count: i64, poses: *mut f64, len: i64) -> i64 {
    world(id, |w| {
        fill(nodes, count, &w.moved.0)?;
        fill(poses, len, &w.moved.1).map(|()| 0)
    })
}

/// The next contact that began or ended: both bodies, 1 for began, 1 for a sensor. Returns 0 when
/// there is none.
///
/// # Safety
/// `out` must be valid for `len` values.
#[no_mangle]
pub unsafe extern "C" fn keel_physics_contact(id: i64, out: *mut i64, len: i64) -> i64 {
    world(id, |w| match w.next_contact() {
        Some(c) => fill(out, len, &[c.a, c.b, c.began as i64, c.sensor as i64]).map(|()| 1),
        None => Ok(0),
    })
}

/// Cast a ray, or a ball when `radius` is above 0. Returns the body it hits, or 0. `ray` is where
/// it starts, its direction and how far it goes; `out` gets the point, the normal and the distance.
///
/// # Safety
/// `ray` must be valid for `ray_len` values and `out` for `len`.
#[no_mangle]
pub unsafe extern "C" fn keel_physics_cast(id: i64, radius: f64, ray: *const f64, ray_len: i64, ignore: i64, out: *mut f64, len: i64) -> i64 {
    world(id, |w| {
        let ray: &[f64; 7] = slice(ray, ray_len).try_into().map_err(|_| "a ray is seven numbers".to_string())?;
        match w.cast(radius, ray, ignore)? {
            Some((body, hit)) => fill(out, len, &hit).map(|()| body),
            None => Ok(0),
        }
    })
}
