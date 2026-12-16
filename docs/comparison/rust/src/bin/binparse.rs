// Binary buffer parsing with zero-copy slices.
// Format: "KPK1" | version u16le | count u16le | count x (kind u8 | len u16le | payload[len])
struct Rec {
    kind: u8,
    size: usize,
    sum: u32,
}

fn checksum(b: &[u8]) -> u32 {
    let mut s: u32 = 0;
    for &x in b {
        s = (s * 31 + x as u32) % 65521;
    }
    s
}

fn u16le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn parse(buf: &[u8]) -> Result<Vec<Rec>, String> {
    if buf.len() < 8 {
        return Err("short header".to_string());
    }
    let h = &buf[0..8];
    if u32::from_le_bytes([h[0], h[1], h[2], h[3]]) != 0x314b504b {
        return Err("bad magic".to_string());
    }
    if u16le(h, 4) != 1 {
        return Err(format!("unsupported version {}", u16le(h, 4)));
    }
    let count = u16le(h, 6) as usize;
    let mut out = Vec::new();
    let mut off = 8;
    for _ in 0..count {
        if off + 3 > buf.len() {
            return Err(format!("truncated record header at {}", off));
        }
        let kind = buf[off];
        let size = u16le(buf, off + 1) as usize;
        let start = off + 3;
        if start + size > buf.len() {
            return Err(format!("truncated payload at {}", off));
        }
        let p = &buf[start..start + size];
        out.push(Rec {
            kind,
            size,
            sum: checksum(p),
        });
        off = start + size;
    }
    if off != buf.len() {
        return Err(format!("{} trailing bytes", buf.len() - off));
    }
    Ok(out)
}

fn put_u16(b: &mut Vec<u8>, x: usize) {
    b.push((x & 0xff) as u8);
    b.push((x >> 8) as u8);
}

fn encode(recs: &[&str]) -> Vec<u8> {
    let mut b = b"KPK1".to_vec();
    put_u16(&mut b, 1);
    put_u16(&mut b, recs.len());
    for (i, r) in recs.iter().enumerate() {
        b.push((i % 3) as u8);
        put_u16(&mut b, r.len());
        b.extend_from_slice(r.as_bytes());
    }
    b
}

fn main() {
    let mut buf = encode(&["hello", "binary", "world!!"]);
    match parse(&buf) {
        Ok(recs) => {
            for r in &recs {
                println!("kind {} size {} sum {}", r.kind, r.size, r.sum);
            }
        }
        Err(e) => println!("error: {}", e),
    }
    buf.truncate(buf.len() - 2);
    match parse(&buf) {
        Ok(_) => println!("unexpected success"),
        Err(e) => println!("truncated buffer rejected: {}", e),
    }
}
