use std::fs;

fn describe(path: &str) -> (String, bool) {
    match fs::read_to_string(path) {
        Ok(s) => {
            let lines = s.bytes().filter(|&b| b == b'\n').count();
            let words = s.split_whitespace().count();
            (format!("{}: {} lines, {} words, {} bytes", path, lines, words, s.len()), true)
        }
        Err(_) => (format!("{}: not found", path), false),
    }
}

fn main() -> std::io::Result<()> {
    let mut report = String::new();
    let mut missing = false;
    for p in std::env::args().skip(1) {
        let (d, ok) = describe(&p);
        missing |= !ok;
        report.push_str(&d);
        report.push('\n');
    }
    fs::write("report.tmp", &report)?;
    print!("{}", fs::read_to_string("report.tmp")?);
    fs::remove_file("report.tmp")?;
    if missing {
        std::process::exit(1);
    }
    Ok(())
}
