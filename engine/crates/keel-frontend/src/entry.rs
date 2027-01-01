//! Where a phone starts a Keel application.

use std::os::raw::{c_char, c_int};

type Main = unsafe extern "C" fn(c_int, *const *const c_char) -> c_int;

/// The arguments a program started by the system sees.
fn run(main: Main) -> c_int {
    let argv = [c"app".as_ptr(), std::ptr::null()];
    unsafe { main(1, argv.as_ptr()) }
}

/// `NativeActivity` loads the application's library and ends up here, on a thread of its own.
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    extern "C" {
        fn keel_app_main(argc: c_int, argv: *const *const c_char) -> c_int;
    }
    // Files the application writes belong in its private directory.
    if let Some(dir) = app.internal_data_path() {
        std::env::set_var("HOME", &dir);
        std::env::set_var("XDG_DATA_HOME", &dir);
        let _ = std::env::set_current_dir(&dir);
    }
    rendrix_runtime::window::set_android_app(app);
    // One event loop per process, and Android reuses processes: end this one so the next launch
    // starts clean.
    std::process::exit(run(keel_app_main));
}

/// Called by the iOS executable's C `main`; `UIApplicationMain` does not return.
#[cfg(target_os = "ios")]
#[no_mangle]
pub extern "C" fn keel_ios_main(main: Main) -> c_int {
    match rendrix_runtime::ios::run(move || run(main)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
