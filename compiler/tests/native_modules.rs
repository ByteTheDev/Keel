//! `net`, `crypto`, `compress` and `wasm` end to end: Keel source, generated C, and the engine's
//! `keel-native` library, which this builds on demand.

use std::process::Command;

#[test]
fn http_websocket_crypto_and_compression_from_keel() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/native/net.kl");
    let out = Command::new(env!("CARGO_BIN_EXE_keel")).args(["run", program]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0 from a process\n3 true\ndgram\n42\necho hi\nsecret\ntrue\n186\nkeel keel keel keel\n");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn archives_messages_logs_and_the_machine_from_keel() {
    let dir = std::env::temp_dir().join(format!("keel-desktop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/native/desktop.kl");
    let binary = dir.join("program");
    let built = Command::new(env!("CARGO_BIN_EXE_keel")).args(["build", program, "-o"]).arg(&binary).output().unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    // A home of its own, so the trash and anything registered stay in the test's directory.
    let out = Command::new(&binary).env("HOME", dir.join("home")).env_remove("XDG_DATA_HOME").env("KEEL_TEST_DIR", &dir).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "false\nnot here\nno feed\nrefused\n1 a.txt 3\na.txt false\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n352441c2\nhello\ntrue\ntrue true\ntrue\nrefused\ntrue true\ndone\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn application_examples_type_check() {
    for app in ["native_plugin", "frontend_showcase", "fullstack_notes", "worlds", "outpost"] {
        let dir = format!("{}/../examples/{app}", env!("CARGO_MANIFEST_DIR"));
        let out = Command::new(env!("CARGO_BIN_EXE_keel")).args(["check", &dir]).output().unwrap();
        assert!(out.status.success(), "{app}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

/// Whether a built program names the library it is linked with.
fn links(program: &std::path::Path, library: &str) -> bool {
    std::fs::read(program).unwrap().windows(library.len()).any(|w| w == library.as_bytes())
}

#[test]
fn physics_from_keel_is_linked_only_where_it_is_used() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/native/physics.kl");
    let dir = std::env::temp_dir().join(format!("keel-physics-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let build = |source: &str, out: &str| {
        let binary = dir.join(format!("{out}{}", std::env::consts::EXE_SUFFIX));
        let built = Command::new(env!("CARGO_BIN_EXE_keel")).args(["build", source, "-o"]).arg(&binary).output().unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        binary
    };
    let binary = build(program, "physics");
    let out = Command::new(&binary).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let expected = "lands 0.50\ncontact true ball true\nmoved 1 7\nray 8.00 ball\nsweep 7.75 ball\nno hit\nwalks 3.0 true\njumps true false\ngate true\nlayers true\nasleep true\ngone refused\nshape refused\n";
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    assert!(links(&binary, "keel_physics") && !links(&binary, "keel_frontend"), "physics alone needs no window");
    // The word alone, in a program without physics, costs nothing.
    let plain = dir.join("plain.kl");
    std::fs::write(&plain, "fn main() {\n  physics := 3\n  print(physics)\n}\n").unwrap();
    assert!(!links(&build(plain.to_str().unwrap(), "plain"), "keel_physics"));
    let counter = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/native_counter.kl");
    let counter = build(counter, "counter");
    assert!(links(&counter, "keel_frontend") && !links(&counter, "keel_physics"), "a user interface needs no physics");
    let _ = std::fs::remove_dir_all(dir);
}

/// Run with a window that draws offscreen; `None` on a machine without a GPU.
fn offscreen(args: &[&str], script: &str) -> Option<String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!("keel-script-{}-{}.json", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&path, script).unwrap();
    let dir = env!("CARGO_MANIFEST_DIR");
    let out = Command::new(env!("CARGO_BIN_EXE_keel")).current_dir(dir).args(args).env("KEEL_UI_SCRIPT", &path).output().unwrap();
    let _ = std::fs::remove_file(path);
    let errors = String::from_utf8_lossy(&out.stderr);
    if errors.contains("adapter") {
        eprintln!("skipped, no GPU: {errors}");
        return None;
    }
    assert!(out.status.success(), "{}{errors}", String::from_utf8_lossy(&out.stdout));
    Some(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"))
}

#[test]
fn several_animated_models_share_a_scene_from_keel() {
    let Some(out) = offscreen(&["run", "tests/native/models.kl"], r#"[{"type":"wait","ms":120000}]"#) else { return };
    let expected = "3 Mill 0\nIdle 3.20\nWalk 1.00\nRun 0.62\nJump 0.80\nCheer 1.80\nWalk Run true true\nsteps true\nheld true\nfade true true\nIdle 1.0\nended true\n\
idle\nwalk\njump\nidle\nhand true\n2 refused refused\n2\n1\nrefused\nrefused\nrefused\nrefused\nrefused\n1 1\nturning true\n";
    assert_eq!(out, expected);
}

#[test]
fn the_outpost_game_plays_by_its_rules_and_in_its_window() {
    let app = "../examples/outpost";
    let out = Command::new(env!("CARGO_BIN_EXE_keel")).current_dir(env!("CARGO_MANIFEST_DIR")).args(["test", app]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    // Run forward over the first coin. The screenshots of the example's own script are left out.
    let script = r##"[{"type":"wait","ms":300},{"type":"expect_no_errors"},{"type":"expect_text","selector":"#coins","contains":"0 / 10"},
        {"type":"key_down","key":"w","code":"KeyW"},{"type":"key_down","key":"Shift","code":"ShiftLeft"},{"type":"wait","ms":6000},
        {"type":"expect_text","selector":"#coins","contains":"1 / 10"},{"type":"expect_no_errors"}]"##;
    let path = std::env::temp_dir().join(format!("keel-outpost-{}.json", std::process::id()));
    std::fs::write(&path, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_keel")).current_dir(env!("CARGO_MANIFEST_DIR")).args(["app", "render", app, "--script"]).arg(&path).output().unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() || errors.contains("adapter"), "{errors}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_draw_reads_its_uniforms_from_keel() {
    let Some(out) = offscreen(&["run", "tests/native/render_uniform.kl"], "[]") else { return };
    assert_eq!(out, "0 255 0 255 0 255 0 255\n0 0 255 255 0 0 255 255\n");
}
