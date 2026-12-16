use std::io::{Read, Write};

const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn main() {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).unwrap();
    let mut out = Vec::with_capacity(data.len() * 4 / 3 + data.len() / 57 + 4);
    for (k, chunk) in data.chunks(3).enumerate() {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let v = (b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize;
        out.push(ABC[v >> 18 & 63]);
        out.push(ABC[v >> 12 & 63]);
        out.push(if chunk.len() > 1 { ABC[v >> 6 & 63] } else { b'=' });
        out.push(if chunk.len() > 2 { ABC[v & 63] } else { b'=' });
        if k % 19 == 18 {
            out.push(b'\n');
        }
    }
    if data.len() % 57 != 0 {
        out.push(b'\n');
    }
    std::io::stdout().write_all(&out).unwrap();
}
