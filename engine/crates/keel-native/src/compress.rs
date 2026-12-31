//! gzip, zlib and raw deflate.

use crate::*;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::Compression;
use std::io::{Read, Write};

/// `format`: 0 gzip, 1 zlib (what HTTP calls deflate), 2 raw deflate. `level`: 0 to 9.
#[no_mangle]
pub unsafe extern "C" fn keel_zip_compress(format: i64, level: i64, data: *const u8, len: i64) -> i64 {
    bytes(|| {
        let level = Compression::new(level.clamp(0, 9) as u32);
        let data = slice(data, len);
        let failed = |e: std::io::Error| e.to_string();
        match format {
            0 => {
                let mut e = GzEncoder::new(Vec::new(), level);
                e.write_all(data).and_then(|()| e.finish()).map_err(failed)
            }
            1 => {
                let mut e = ZlibEncoder::new(Vec::new(), level);
                e.write_all(data).and_then(|()| e.finish()).map_err(failed)
            }
            2 => {
                let mut e = DeflateEncoder::new(Vec::new(), level);
                e.write_all(data).and_then(|()| e.finish()).map_err(failed)
            }
            _ => Err("unknown compression format".into()),
        }
    })
}

/// Decompress, refusing to produce more than `limit` bytes (a small input can expand enormously).
#[no_mangle]
pub unsafe extern "C" fn keel_zip_decompress(format: i64, data: *const u8, len: i64, limit: i64) -> i64 {
    bytes(|| {
        let data = slice(data, len);
        let decoder: Box<dyn Read + '_> = match format {
            0 => Box::new(GzDecoder::new(data)),
            1 => Box::new(ZlibDecoder::new(data)),
            2 => Box::new(DeflateDecoder::new(data)),
            _ => return Err("unknown compression format".into()),
        };
        let limit = limit.max(0) as u64;
        let mut out = Vec::new();
        decoder.take(limit.saturating_add(1)).read_to_end(&mut out).map_err(|e| e.to_string())?;
        if out.len() as u64 > limit {
            return Err(format!("decompresses to more than {limit} bytes"));
        }
        Ok(out)
    })
}
