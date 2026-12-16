fn main() {
    std::fs::write("/nonexistent-dir/out.txt", "data");
    let ok = std::path::Path::new("/nonexistent-dir/out.txt").exists();
    println!("{}", if ok { "ok" } else { "BUG" });
}
