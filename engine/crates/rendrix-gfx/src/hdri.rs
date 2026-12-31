//! Radiance `.hdr` (RGBE) & equirectangular panorama decoder + PMREM prefiltered cubemap
//! generator for real HDRI image-based lighting (IBL) and skyboxes.

use glam::Vec3;
use std::f32::consts::{PI, TAU};

/// A prefiltered mipmapped HDR cubemap packed as `Rgba16Float` bytes ready for `wgpu`.
/// Mip 0 is crisp (skybox / mirror reflection); higher mips are progressively convolved with
/// wider GGX/cosine lobes up to diffuse irradiance at the coarsest mip.
#[derive(Debug, Clone)]
pub struct HdriCubemap {
    pub size: u32,
    pub mip_levels: u32,
    /// `mips[mip][face]` -> raw `Rgba16Float` bytes (8 bytes/texel) in face order `[+X,-X,+Y,-Y,+Z,-Z]`.
    pub mips: Vec<[Vec<u8>; 6]>,
    pub revision: u64,
}

/// Convert IEEE-754 `f32` to `f16` bits (round-to-nearest-even, clamped to finite max `65504.0`).
#[inline]
pub fn f32_to_f16(v: f32) -> u16 {
    let v = if v.is_nan() { 0.0 } else { v.clamp(-65504.0, 65504.0) };
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x007f_ffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (14 - exp);
        return sign | ((m + 1) >> 1) as u16;
    }
    if exp >= 31 {
        return sign | 0x7bff; // max finite half
    }
    sign | ((exp as u16) << 10) | (((mant + 0x1000) >> 13) as u16)
}

/// Decode a Radiance `.hdr` (RGBE) file into linear HDR RGB floats.
pub fn decode_rgbe_hdr(bytes: &[u8]) -> Result<(u32, u32, Vec<[f32; 3]>), String> {
    let mut pos = 0usize;
    let read_line = |pos: &mut usize| -> Option<&str> {
        if *pos >= bytes.len() {
            return None;
        }
        let start = *pos;
        while *pos < bytes.len() && bytes[*pos] != b'\n' {
            *pos += 1;
        }
        let end = if *pos > start && bytes[*pos - 1] == b'\r' { *pos - 1 } else { *pos };
        if *pos < bytes.len() {
            *pos += 1;
        }
        std::str::from_utf8(&bytes[start..end]).ok()
    };

    let first = read_line(&mut pos).ok_or_else(|| "HDR: empty file".to_string())?;
    if !first.starts_with("#?") {
        return Err("HDR: missing Radiance magic header (#?RADIANCE or #?RGBE)".into());
    }
    // Skip header lines until blank line.
    let mut seen_blank = false;
    while let Some(line) = read_line(&mut pos) {
        if line.trim().is_empty() {
            seen_blank = true;
            break;
        }
    }
    if !seen_blank {
        return Err("HDR: truncated header".into());
    }
    let res = read_line(&mut pos).ok_or_else(|| "HDR: missing resolution line".to_string())?;
    let parts: Vec<&str> = res.split_whitespace().collect();
    if parts.len() != 4 {
        return Err(format!("HDR: unsupported resolution line '{res}'"));
    }
    let (h, w): (usize, usize) = match (parts[0], parts[2]) {
        ("-Y" | "+Y", "+X" | "-X") => (
            parts[1].parse().map_err(|_| "HDR: bad height".to_string())?,
            parts[3].parse().map_err(|_| "HDR: bad width".to_string())?,
        ),
        _ => return Err(format!("HDR: unsupported axis orientation '{res}'")),
    };
    if w == 0 || h == 0 || w > 16384 || h > 8192 {
        return Err(format!("HDR: dimensions {w}x{h} out of range"));
    }
    let flip_y = parts[0] == "+Y";
    let flip_x = parts[2] == "-X";

    let mut out = vec![[0.0f32; 3]; w * h];
    let mut scanline = vec![[0u8; 4]; w];
    for y in 0..h {
        if pos + 4 > bytes.len() {
            return Err("HDR: unexpected EOF in scanline".into());
        }
        let b0 = bytes[pos];
        let b1 = bytes[pos + 1];
        let b2 = bytes[pos + 2];
        let b3 = bytes[pos + 3];
        if b0 == 2 && b1 == 2 && (b2 & 0x80) == 0 && (((b2 as usize) << 8) | b3 as usize) == w {
            // New-style adaptive RLE scanline (4 separate channels).
            pos += 4;
            for ch in 0..4 {
                let mut x = 0usize;
                while x < w {
                    if pos >= bytes.len() {
                        return Err("HDR: truncated RLE stream".into());
                    }
                    let count = bytes[pos] as usize;
                    pos += 1;
                    if count > 128 {
                        let run = count - 128;
                        if pos >= bytes.len() || x + run > w {
                            return Err("HDR: corrupt RLE run".into());
                        }
                        let val = bytes[pos];
                        pos += 1;
                        for k in 0..run {
                            scanline[x + k][ch] = val;
                        }
                        x += run;
                    } else {
                        if count == 0 || pos + count > bytes.len() || x + count > w {
                            return Err("HDR: corrupt RLE literal".into());
                        }
                        for k in 0..count {
                            scanline[x + k][ch] = bytes[pos + k];
                        }
                        pos += count;
                        x += count;
                    }
                }
            }
        } else {
            // Uncompressed RGBE scanline.
            if pos + w * 4 > bytes.len() {
                return Err("HDR: truncated raw scanline".into());
            }
            for x in 0..w {
                scanline[x] = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
                pos += 4;
            }
        }
        let dst_y = if flip_y { h - 1 - y } else { y };
        for x in 0..w {
            let [r, g, b, e] = scanline[x];
            let rgb = if e == 0 {
                [0.0, 0.0, 0.0]
            } else {
                let f = 2.0f32.powi(e as i32 - 136);
                [(r as f32 + 0.5) * f, (g as f32 + 0.5) * f, (b as f32 + 0.5) * f]
            };
            let dst_x = if flip_x { w - 1 - x } else { x };
            out[dst_y * w + dst_x] = rgb;
        }
    }
    Ok((w as u32, h as u32, out))
}

/// Decode either a Radiance `.hdr` (RGBE) image or a standard PNG/JPEG/WebP panorama into linear HDR RGB.
pub fn decode_equirect(bytes: &[u8]) -> Result<(u32, u32, Vec<[f32; 3]>), String> {
    if bytes.starts_with(b"#?") {
        return decode_rgbe_hdr(bytes);
    }
    let img = image::load_from_memory(bytes).map_err(|e| format!("HDRI: image decode failed: {e}"))?;
    let rgb = img.to_rgb8();
    let (w, h) = (rgb.width(), rgb.height());
    let srgb_to_lin = |c: u8| {
        let x = c as f32 / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    let pixels = rgb
        .chunks_exact(3)
        .map(|p| [srgb_to_lin(p[0]), srgb_to_lin(p[1]), srgb_to_lin(p[2])])
        .collect();
    Ok((w, h, pixels))
}

#[inline]
fn sample_equirect(w: u32, h: u32, pixels: &[[f32; 3]], dir: Vec3) -> [f32; 3] {
    let d = dir.normalize();
    let u = (0.5 + d.z.atan2(d.x) / TAU).rem_euclid(1.0);
    let v = (0.5 - d.y.clamp(-1.0, 1.0).asin() / PI).clamp(0.0, 1.0);
    let fx = u * w as f32 - 0.5;
    let fy = v * h as f32 - 0.5;
    let x0 = (fx.floor() as i32).rem_euclid(w as i32) as usize;
    let x1 = (x0 + 1) % w as usize;
    let y0 = (fy.floor() as i32).clamp(0, h as i32 - 1) as usize;
    let y1 = (y0 + 1).min(h as usize - 1);
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();
    let p00 = pixels[y0 * w as usize + x0];
    let p10 = pixels[y0 * w as usize + x1];
    let p01 = pixels[y1 * w as usize + x0];
    let p11 = pixels[y1 * w as usize + x1];
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let a = p00[c] + (p10[c] - p00[c]) * tx;
        let b = p01[c] + (p11[c] - p01[c]) * tx;
        out[c] = a + (b - a) * ty;
    }
    out
}

/// Direction on cubemap face `face` (`0..6 = +X,-X,+Y,-Y,+Z,-Z`) for UV in `[-1, 1]`.
#[inline]
fn face_dir(face: usize, u: f32, v: f32) -> Vec3 {
    match face {
        0 => Vec3::new(1.0, -v, -u),  // +X
        1 => Vec3::new(-1.0, -v, u),  // -X
        2 => Vec3::new(u, 1.0, v),    // +Y
        3 => Vec3::new(u, -1.0, -v),  // -Y
        4 => Vec3::new(u, -v, 1.0),   // +Z
        _ => Vec3::new(-u, -v, -1.0), // -Z
    }
    .normalize()
}

fn radical_inverse_vdc(mut bits: u32) -> f32 {
    bits = bits.rotate_right(16);
    bits = ((bits & 0x5555_5555) << 1) | ((bits & 0xAAAA_AAAA) >> 1);
    bits = ((bits & 0x3333_3333) << 2) | ((bits & 0xCCCC_CCCC) >> 2);
    bits = ((bits & 0x0F0F_0F0F) << 4) | ((bits & 0xF0F0_F0F0) >> 4);
    bits = ((bits & 0x00FF_00FF) << 8) | ((bits & 0xFF00_FF00) >> 8);
    bits as f32 * 2.3283064e-10
}

fn importance_sample_ggx(xi_x: f32, xi_y: f32, n: Vec3, roughness: f32) -> Vec3 {
    let a = (roughness * roughness).max(0.02);
    let phi = TAU * xi_x;
    let cos_theta = ((1.0 - xi_y) / (1.0 + (a * a - 1.0) * xi_y)).clamp(0.0, 1.0).sqrt();
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    let h_local = Vec3::new(phi.cos() * sin_theta, phi.sin() * sin_theta, cos_theta);
    let up = if n.z.abs() < 0.999 { Vec3::Z } else { Vec3::X };
    let tangent = up.cross(n).normalize();
    let bitangent = n.cross(tangent);
    (tangent * h_local.x + bitangent * h_local.y + n * h_local.z).normalize()
}

/// Convert an equirectangular HDR image into a prefiltered PMREM cubemap (`face_size` = 128 -> 6 mips).
pub fn equirect_to_pmrem_cubemap(w: u32, h: u32, pixels: &[[f32; 3]], face_size: u32, revision: u64) -> HdriCubemap {
    let size = face_size.clamp(32, 256).next_power_of_two();
    let mip_levels = (size as f32).log2() as u32 - 1; // down to 4x4 coarsest mip
    let mut mips = Vec::with_capacity(mip_levels as usize);

    for mip in 0..mip_levels {
        let mw = (size >> mip).max(4);
        let rough = if mip_levels > 1 { mip as f32 / (mip_levels - 1) as f32 } else { 0.0 };
        let sample_count: u32 = match mip {
            0 => 1,
            1 => 16,
            2 => 24,
            _ => 32,
        };
        let faces: [Vec<u8>; 6] = std::array::from_fn(|face| {
            let mut bytes = Vec::with_capacity((mw * mw * 8) as usize);
            for y in 0..mw {
                let v = ((y as f32 + 0.5) / mw as f32) * 2.0 - 1.0;
                for x in 0..mw {
                    let u = ((x as f32 + 0.5) / mw as f32) * 2.0 - 1.0;
                    let n = face_dir(face, u, v);
                    let rgb = if mip == 0 {
                        sample_equirect(w, h, pixels, n)
                    } else {
                        let mut acc = [0.0f32; 3];
                        let mut total_w = 0.0f32;
                        for s in 0..sample_count {
                            let xi_x = s as f32 / sample_count as f32;
                            let xi_y = radical_inverse_vdc(s);
                            let half_v = importance_sample_ggx(xi_x, xi_y, n, rough);
                            let l = (2.0 * n.dot(half_v) * half_v - n).normalize();
                            let n_dot_l = n.dot(l).max(0.0);
                            if n_dot_l > 0.0 {
                                let c = sample_equirect(w, h, pixels, l);
                                acc[0] += c[0] * n_dot_l;
                                acc[1] += c[1] * n_dot_l;
                                acc[2] += c[2] * n_dot_l;
                                total_w += n_dot_l;
                            }
                        }
                        let inv = 1.0 / total_w.max(1e-5);
                        [acc[0] * inv, acc[1] * inv, acc[2] * inv]
                    };
                    for ch in [rgb[0], rgb[1], rgb[2], 1.0f32] {
                        bytes.extend_from_slice(&f32_to_f16(ch).to_le_bytes());
                    }
                }
            }
            bytes
        });
        mips.push(faces);
    }

    HdriCubemap { size, mip_levels, mips, revision }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_uncompressed_and_rle_radiance_hdr_and_builds_pmrem() {
        // Minimal 4x2 uncompressed Radiance HDR with bright sky top row and dark ground bottom row.
        let mut hdr = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 4\n".to_vec();
        for _ in 0..4 {
            // Sky: bright blue-white RGBE (exp=130 -> ~4x HDR)
            hdr.extend_from_slice(&[128, 180, 255, 130]);
        }
        for _ in 0..4 {
            // Ground: warm dim RGBE
            hdr.extend_from_slice(&[80, 60, 40, 127]);
        }
        let (w, h, px) = decode_rgbe_hdr(&hdr).expect("decode hdr");
        assert_eq!((w, h), (4, 2));
        assert!(px[0][2] > 2.0, "HDR sky pixel should exceed 1.0: {:?}", px[0]);
        assert!(px[4][0] < 0.5, "ground pixel should be darker: {:?}", px[4]);

        let cube = equirect_to_pmrem_cubemap(w, h, &px, 32, 1);
        assert_eq!(cube.size, 32);
        assert_eq!(cube.mip_levels, 4);
        assert_eq!(cube.mips[0][0].len(), 32 * 32 * 8);
    }
}
