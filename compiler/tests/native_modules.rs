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
    for app in ["native_plugin", "frontend_showcase", "fullstack_notes", "worlds"] {
        let dir = format!("{}/../examples/{app}", env!("CARGO_MANIFEST_DIR"));
        let out = Command::new(env!("CARGO_BIN_EXE_keel")).args(["check", &dir]).output().unwrap();
        assert!(out.status.success(), "{app}: {}", String::from_utf8_lossy(&out.stderr));
    }
}
