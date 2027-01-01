//! Golden images of examples/frontend_showcase: the four states of its e2e script, rendered
//! offscreen and compared with `examples/frontend_showcase/golden/`.
//!
//! The images depend on the system fonts and the GPU, and were made on macOS (Apple silicon,
//! Metal), so the test only runs when asked for:
//!
//!     KEEL_SHOWCASE_GOLDEN=1 cargo test --release --test showcase_golden
//!
//! `KEEL_BLESS=1` (with the variable above) rewrites the images after an intended change.

use std::path::{Path, PathBuf};
use std::process::Command;

const SHOTS: [&str; 4] = ["showcase-hero", "showcase-cyber", "showcase-popover", "showcase-modal"];
/// A pixel differs when any channel is further off than this.
const CHANNEL_TOLERANCE: u8 = 16;
/// Share of differing pixels allowed. Repeated runs on one machine stay near 0.001%.
const MAX_DIFFERING: f64 = 0.0002;

fn pixels(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let file = std::io::BufReader::new(file);
    let mut reader = png::Decoder::new(file).read_info().unwrap();
    let mut data = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut data).unwrap();
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight),
        "{}",
        path.display()
    );
    data.truncate(info.buffer_size());
    (info.width, info.height, data)
}

fn differing(a: &[u8], b: &[u8]) -> f64 {
    let count = a
        .chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(x, y)| x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > CHANNEL_TOLERANCE))
        .count();
    count as f64 / (a.len() / 4) as f64
}

#[test]
fn showcase_matches_its_golden_images() {
    if std::env::var_os("KEEL_SHOWCASE_GOLDEN").is_none() {
        eprintln!("skipped: set KEEL_SHOWCASE_GOLDEN=1 to compare the showcase with its golden images");
        return;
    }
    let showcase = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../examples/frontend_showcase")
        .canonicalize()
        .unwrap();
    // Screenshot paths in the script are relative, so the render runs in a scratch directory.
    let out: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("showcase_golden");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();

    let run = Command::new(env!("CARGO_BIN_EXE_keel"))
        .args(["app", "render"])
        .arg(&showcase)
        .arg("--script")
        .arg(showcase.join("e2e.json"))
        .current_dir(&out)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "render failed:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let golden = showcase.join("golden");
    if std::env::var_os("KEEL_BLESS").is_some() {
        std::fs::create_dir_all(&golden).unwrap();
        for name in SHOTS {
            std::fs::copy(out.join(format!("{name}.png")), golden.join(format!("{name}.png"))).unwrap();
        }
        return;
    }

    let mut failures = vec![];
    for name in SHOTS {
        let got_path = out.join(format!("{name}.png"));
        let (width, height, got) = pixels(&got_path);
        let (w, h, want) = pixels(&golden.join(format!("{name}.png")));
        if (width, height) != (w, h) {
            failures.push(format!("{name}: {width}x{height}, golden is {w}x{h}"));
            continue;
        }
        let share = differing(&got, &want);
        if share > MAX_DIFFERING {
            failures.push(format!("{name}: {:.3}% of pixels differ, see {}", share * 100.0, got_path.display()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
