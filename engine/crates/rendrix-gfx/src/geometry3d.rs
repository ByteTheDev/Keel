//! Procedural meshes beyond the basic primitives: bevelled boxes, fractal terrain, ocean grids,
//! cut gems and extruded text. Every builder returns outward, counter-clockwise triangles.

use crate::scene3d::Vertex3;
use glam::{Vec2, Vec3};
use std::f32::consts::TAU;

type MeshData = (Vec<Vertex3>, Vec<u32>);

// ---- Rounded box ------------------------------------------------------------------------------

/// A box of `size` whose edges and corners are rounded by `radius`. `segs` is the number of
/// subdivisions of each rounded edge.
pub fn build_rounded_box(size: [f32; 3], radius: f32, segs: usize) -> MeshData {
    let segs = segs.clamp(1, 24);
    let half = Vec3::from(size).abs().max(Vec3::splat(1e-4)) * 0.5;
    let r = radius.clamp(0.0, half.min_element());
    let inner = half - Vec3::splat(r);
    // Grid lines sit only in the rounded bands: the flat middle of a face stays one quad.
    let line = |i: usize, axis: usize| -> f32 {
        let (side, k) = if i <= segs { (-1.0, i) } else { (1.0, 2 * segs + 1 - i) };
        let angle = k as f32 / segs as f32 * std::f32::consts::FRAC_PI_4;
        // The band runs to the 45 degree line the neighbouring face meets at.
        side * (inner[axis] + r * (1.0 - angle.tan()).max(0.0))
    };
    let n = 2 * segs + 2;
    let faces: [(usize, usize, usize, f32); 6] = [(0, 1, 2, 1.0), (0, 2, 1, -1.0), (1, 2, 0, 1.0), (1, 0, 2, -1.0), (2, 0, 1, 1.0), (2, 1, 0, -1.0)];
    let mut verts = Vec::with_capacity(6 * n * n);
    let mut idx = Vec::with_capacity(6 * (n - 1) * (n - 1) * 6);
    for (axis, ua, va, sign) in faces {
        let base = verts.len() as u32;
        for j in 0..n {
            for i in 0..n {
                let mut p = Vec3::ZERO;
                p[axis] = sign * half[axis];
                p[ua] = line(i, ua);
                p[va] = line(j, va);
                let core = p.clamp(-inner, inner);
                let mut normal = (p - core).normalize_or_zero();
                if normal == Vec3::ZERO {
                    normal[axis] = sign;
                }
                let pos = core + normal * r;
                let uv = [p[ua] / (2.0 * half[ua]) + 0.5, p[va] / (2.0 * half[va]) + 0.5];
                verts.push(Vertex3::basic(pos.to_array(), normal.to_array(), uv));
            }
        }
        for j in 0..(n - 1) as u32 {
            for i in 0..(n - 1) as u32 {
                let a = base + j * n as u32 + i;
                let (b, c, d) = (a + 1, a + n as u32 + 1, a + n as u32);
                idx.extend_from_slice(&[a, b, c, a, c, d]);
            }
        }
    }
    (verts, idx)
}

// ---- Terrain ----------------------------------------------------------------------------------

fn hash2(x: i32, z: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32
}

fn noise2(x: f32, z: f32, seed: u32) -> f32 {
    let (xi, zi) = (x.floor(), z.floor());
    let (fx, fz) = (x - xi, z - zi);
    // Quintic fade: its second derivative is continuous, so the normals show no grid.
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v) = (fade(fx), fade(fz));
    let (xi, zi) = (xi as i32, zi as i32);
    let a = hash2(xi, zi, seed);
    let b = hash2(xi + 1, zi, seed);
    let c = hash2(xi, zi + 1, seed);
    let d = hash2(xi + 1, zi + 1, seed);
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

/// A fractal landscape.
#[derive(Debug, Clone, Copy)]
pub struct Terrain {
    pub size: [f32; 2],
    pub height: f32,
    pub segments: usize,
    pub seed: u32,
    /// Features across the longer side.
    pub frequency: f32,
    /// 0 = rolling hills, 1 = sharp mountain ridges.
    pub ridge: f32,
    /// Radius of a flat valley around the centre, as a fraction of half the size.
    pub basin: f32,
}

impl Terrain {
    /// Ground height at a local position.
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        let scale = self.frequency / self.size[0].max(self.size[1]).max(1e-3);
        let (mut px, mut pz) = (x * scale + 17.3, z * scale - 9.1);
        let (mut sum, mut amp, mut total, mut weight) = (0.0f32, 1.0f32, 0.0f32, 1.0f32);
        // Detail finer than the grid would only alias into stripes.
        let finest = self.segments.clamp(8, 512) as f32 / (self.frequency.max(0.1) * 2.5);
        let octaves = (finest.max(1.0).log2() / 2.022f32.log2()) as u32 + 1;
        for octave in 0..octaves.min(8) {
            let n = noise2(px, pz, self.seed.wrapping_add(octave));
            let ridged = (1.0 - (n * 2.0 - 1.0).abs()).powi(2) * weight;
            weight = (ridged * 1.6).clamp(0.0, 1.0);
            sum += (n * (1.0 - self.ridge) + ridged * self.ridge) * amp;
            total += amp;
            amp *= 0.47;
            // Rotate between octaves so that the lattice directions never line up.
            (px, pz) = (px * 1.62 - pz * 1.21 + 3.7, px * 1.21 + pz * 1.62 - 5.3);
        }
        let h = sum / total;
        let d = (x / (self.size[0] * 0.5)).hypot(z / (self.size[1] * 0.5));
        let rise = if self.basin > 0.0 { ((d - self.basin * 0.55) / (self.basin * 0.9)).clamp(0.0, 1.0) } else { 1.0 };
        let rise = rise * rise * (3.0 - 2.0 * rise);
        // Slope down to zero at the border, so that the ground never ends in an open edge.
        let edge = (x.abs() / (self.size[0] * 0.5)).max(z.abs() / (self.size[1] * 0.5));
        let shore = ((1.0 - edge) / 0.24).clamp(0.0, 1.0);
        let shore = shore * shore * (3.0 - 2.0 * shore);
        // Deepen the valleys against the peaks.
        h.max(0.0).powf(1.5) * 1.55 * self.height * (0.04 + 0.96 * rise) * shore
    }
}

pub fn build_terrain(t: &Terrain) -> MeshData {
    let segs = t.segments.clamp(8, 512);
    let step = [t.size[0] / segs as f32, t.size[1] / segs as f32];
    let eps = step[0].min(step[1]);
    let mut verts = Vec::with_capacity((segs + 1) * (segs + 1));
    for j in 0..=segs {
        for i in 0..=segs {
            let x = i as f32 * step[0] - t.size[0] * 0.5;
            let z = j as f32 * step[1] - t.size[1] * 0.5;
            let dx = t.height_at(x + eps, z) - t.height_at(x - eps, z);
            let dz = t.height_at(x, z + eps) - t.height_at(x, z - eps);
            let normal = Vec3::new(-dx, 2.0 * eps, -dz).normalize();
            verts.push(Vertex3::basic([x, t.height_at(x, z), z], normal.to_array(), [i as f32 / segs as f32, j as f32 / segs as f32]));
        }
    }
    (verts, grid_indices(segs))
}

/// Indices of a `segs` by `segs` grid in XZ, facing +Y.
fn grid_indices(segs: usize) -> Vec<u32> {
    let row = segs as u32 + 1;
    let mut idx = Vec::with_capacity(segs * segs * 6);
    for j in 0..segs as u32 {
        for i in 0..segs as u32 {
            let a = j * row + i;
            idx.extend_from_slice(&[a, a + row, a + 1, a + 1, a + row, a + row + 1]);
        }
    }
    idx
}

/// A flat grid in XZ, much denser at its centre: near waves get the vertices, and the sheet still
/// reaches the horizon.
pub fn build_ocean(size: f32, segs: usize) -> MeshData {
    let segs = segs.clamp(16, 512);
    let coord = |i: usize| {
        let t = i as f32 / segs as f32 * 2.0 - 1.0;
        t.signum() * (0.12 * t.abs() + 0.88 * t.abs().powi(4)) * size * 0.5
    };
    let mut verts = Vec::with_capacity((segs + 1) * (segs + 1));
    for j in 0..=segs {
        for i in 0..=segs {
            verts.push(Vertex3::basic([coord(i), 0.0, coord(j)], [0.0, 1.0, 0.0], [i as f32 / segs as f32, j as f32 / segs as f32]));
        }
    }
    (verts, grid_indices(segs))
}

// ---- Gem --------------------------------------------------------------------------------------

/// A round brilliant cut, girdle radius 0.5, with flat facets.
pub fn build_gem() -> MeshData {
    let ring = |n: usize, r: f32, y: f32, turn: f32| -> Vec<Vec3> {
        (0..n)
            .map(|i| {
                let a = (i as f32 + turn) / n as f32 * TAU;
                Vec3::new(a.cos() * r, y, a.sin() * r)
            })
            .collect()
    };
    let table = ring(8, 0.28, 0.17, 0.0);
    let crown = ring(8, 0.405, 0.095, 0.5);
    let top = ring(16, 0.5, 0.008, 0.0);
    let low = ring(16, 0.5, -0.012, 0.0);
    let pavilion = ring(8, 0.21, -0.26, 0.5);
    let culet = Vec3::new(0.0, -0.43, 0.0);
    let mut tris: Vec<[Vec3; 3]> = Vec::new();
    for i in 0..8 {
        let next = (i + 1) % 8;
        let (g0, g1, g2) = (top[i * 2], top[i * 2 + 1], top[(i * 2 + 2) % 16]);
        tris.push([Vec3::new(0.0, 0.17, 0.0), table[i], table[next]]);
        tris.push([table[i], table[next], crown[i]]);
        tris.push([crown[i], crown[next], table[next]]);
        tris.push([crown[i], crown[next], g2]);
        tris.push([crown[i], g0, g1]);
        tris.push([crown[i], g1, g2]);
        let (b0, b1, b2) = (low[i * 2], low[i * 2 + 1], low[(i * 2 + 2) % 16]);
        tris.push([pavilion[i], b0, b1]);
        tris.push([pavilion[i], b1, b2]);
        tris.push([pavilion[i], pavilion[next], b2]);
        tris.push([pavilion[i], pavilion[next], culet]);
    }
    for i in 0..16 {
        let n = (i + 1) % 16;
        tris.push([top[i], top[n], low[i]]);
        tris.push([low[i], low[n], top[n]]);
    }
    let centre = Vec3::new(0.0, -0.05, 0.0);
    let (mut verts, mut idx) = (Vec::new(), Vec::new());
    for [a, mut b, mut c] in tris {
        let mut n = (b - a).cross(c - a);
        if n.dot((a + b + c) / 3.0 - centre) < 0.0 {
            std::mem::swap(&mut b, &mut c);
            n = -n;
        }
        let n = n.normalize_or_zero().to_array();
        for p in [a, b, c] {
            idx.push(verts.len() as u32);
            verts.push(Vertex3::basic(p.to_array(), n, [p.x + 0.5, p.z + 0.5]));
        }
    }
    (verts, idx)
}

// ---- Extruded text ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Text3d {
    pub text: String,
    /// Em size in world units.
    pub size: f32,
    pub depth: f32,
    pub bevel: f32,
    /// Extra space between letters, in ems.
    pub spacing: f32,
    pub bold: bool,
}

/// Flattens glyph outlines into closed polylines.
struct Outline {
    contours: Vec<Vec<Vec2>>,
    at: Vec2,
    origin: Vec2,
    scale: f32,
}

const CURVE_STEPS: usize = 7;

impl Outline {
    fn point(&self, x: f32, y: f32) -> Vec2 {
        self.origin + Vec2::new(x, y) * self.scale
    }

    fn push(&mut self, p: Vec2) {
        self.at = p;
        if let Some(c) = self.contours.last_mut() {
            c.push(p);
        }
    }
}

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.contours.push(Vec::new());
        let p = self.point(x, y);
        self.push(p);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.point(x, y);
        self.push(p);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, b, c) = (self.at, self.point(x1, y1), self.point(x, y));
        for i in 1..=CURVE_STEPS {
            let t = i as f32 / CURVE_STEPS as f32;
            self.push(a.lerp(b, t).lerp(b.lerp(c, t), t));
        }
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, c, d) = (self.at, self.point(x1, y1), self.point(x2, y2), self.point(x, y));
        for i in 1..=CURVE_STEPS {
            let t = i as f32 / CURVE_STEPS as f32;
            let (ab, bc, cd) = (a.lerp(b, t), b.lerp(c, t), c.lerp(d, t));
            self.push(ab.lerp(bc, t).lerp(bc.lerp(cd, t), t));
        }
    }

    fn close(&mut self) {}
}

fn area(c: &[Vec2]) -> f32 {
    (0..c.len()).map(|i| c[i].perp_dot(c[(i + 1) % c.len()])).sum::<f32>() * 0.5
}

fn contains(c: &[Vec2], p: Vec2) -> bool {
    let mut inside = false;
    for i in 0..c.len() {
        let (a, b) = (c[i], c[(i + 1) % c.len()]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

fn tidy(mut c: Vec<Vec2>, tolerance: f32) -> Vec<Vec2> {
    c.dedup_by(|a, b| a.distance(*b) < tolerance);
    while c.len() > 1 && c[0].distance(c[c.len() - 1]) < tolerance {
        c.pop();
    }
    c
}

/// Triangles of a polygon with holes, as indices into `points`. `rings[0]` is the outer ring,
/// counter-clockwise; the others are holes, clockwise.
fn triangulate(points: &[Vec2], rings: &[Vec<usize>]) -> Vec<[usize; 3]> {
    let mut poly = rings[0].clone();
    let mut holes: Vec<&Vec<usize>> = rings[1..].iter().collect();
    let right = |h: &Vec<usize>| h.iter().map(|&i| points[i].x).fold(f32::MIN, f32::max);
    holes.sort_by(|a, b| right(b).total_cmp(&right(a)));
    let crosses = |a: Vec2, b: Vec2, c: Vec2, d: Vec2| {
        let side = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
        side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
    };
    for hole in &holes {
        // Cut a bridge from the hole's rightmost vertex to the nearest vertex it can see.
        let start = (0..hole.len()).max_by(|&a, &b| points[hole[a]].x.total_cmp(&points[hole[b]].x)).unwrap();
        let from = points[hole[start]];
        let mut order: Vec<usize> = (0..poly.len()).collect();
        order.sort_by(|&a, &b| points[poly[a]].distance_squared(from).total_cmp(&points[poly[b]].distance_squared(from)));
        let visible = |&&k: &&usize| {
            let to = points[poly[k]];
            let clear = |ring: &[usize]| (0..ring.len()).all(|i| !crosses(from, to, points[ring[i]], points[ring[(i + 1) % ring.len()]]));
            clear(&poly) && holes.iter().all(|h| clear(h))
        };
        let bridge = order.iter().find(visible).copied().unwrap_or(order[0]);
        let mut cut: Vec<usize> = poly[..=bridge].to_vec();
        cut.extend((0..=hole.len()).map(|i| hole[(start + i) % hole.len()]));
        cut.extend_from_slice(&poly[bridge..]);
        poly = cut;
    }
    let mut out = Vec::with_capacity(poly.len());
    while poly.len() > 3 {
        let n = poly.len();
        let corner = |i: usize| (points[poly[(i + n - 1) % n]], points[poly[i]], points[poly[(i + 1) % n]]);
        let is_ear = |i: usize| {
            let (a, b, c) = corner(i);
            if (b - a).perp_dot(c - b) <= 1e-12 {
                return false;
            }
            poly.iter().all(|&k| {
                let p = points[k];
                p == a || p == b || p == c || (b - a).perp_dot(p - a) < 0.0 || (c - b).perp_dot(p - b) < 0.0 || (a - c).perp_dot(p - c) < 0.0
            })
        };
        let ear = (0..n).find(|&i| is_ear(i)).unwrap_or_else(|| {
            // Only slivers are left: drop the flattest corner.
            let flat = |i: usize| {
                let (a, b, c) = corner(i);
                (b - a).perp_dot(c - b).abs()
            };
            (0..n).min_by(|&a, &b| flat(a).total_cmp(&flat(b))).unwrap()
        });
        out.push([poly[(ear + n - 1) % n], poly[ear], poly[(ear + 1) % n]]);
        poly.remove(ear);
    }
    if poly.len() == 3 {
        out.push([poly[0], poly[1], poly[2]]);
    }
    out
}

/// Solid letters in the bundled Inter face, centred on the origin and facing +Z.
pub fn build_text(t: &Text3d) -> Result<MeshData, String> {
    let bytes: &[u8] = if t.bold { include_bytes!("../fonts/Inter_700Bold.ttf") } else { include_bytes!("../fonts/Inter_400Regular.ttf") };
    let face = ttf_parser::Face::parse(bytes, 0).map_err(|e| format!("the bundled font is unreadable: {e}"))?;
    let scale = t.size / face.units_per_em() as f32;
    let (mut verts, mut idx) = (Vec::new(), Vec::new());
    let mut pen = 0.0f32;
    for ch in t.text.chars() {
        let Some(glyph) = face.glyph_index(ch) else {
            return Err(format!("the 3D text font has no glyph for {ch:?}"));
        };
        let mut outline = Outline { contours: Vec::new(), at: Vec2::ZERO, origin: Vec2::new(pen, 0.0), scale };
        face.outline_glyph(glyph, &mut outline);
        extrude(outline.contours, t, &mut verts, &mut idx);
        pen += face.glyph_hor_advance(glyph).unwrap_or(0) as f32 * scale + t.spacing * t.size;
    }
    if verts.is_empty() {
        return Err("3D text needs at least one visible letter".into());
    }
    let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
    for v in &verts {
        lo = lo.min(Vec3::from(v.pos));
        hi = hi.max(Vec3::from(v.pos));
    }
    let centre = (lo + hi) * 0.5;
    for v in &mut verts {
        v.pos = (Vec3::from(v.pos) - centre).to_array();
    }
    Ok((verts, idx))
}

fn extrude(contours: Vec<Vec<Vec2>>, t: &Text3d, verts: &mut Vec<Vertex3>, idx: &mut Vec<u32>) {
    let contours: Vec<Vec<Vec2>> = contours.into_iter().map(|c| tidy(c, t.size * 1e-4)).filter(|c| c.len() >= 3).collect();
    let Some(widest) = contours.iter().map(|c| area(c)).max_by(|a, b| a.abs().total_cmp(&b.abs())) else { return };
    let is_outer = |c: &[Vec2]| area(c) * widest > 0.0;
    for outer in contours.iter().filter(|c| is_outer(c)) {
        let mut rings = vec![outer.clone()];
        rings.extend(contours.iter().filter(|c| !is_outer(c) && contains(outer, c[0])).cloned());
        for (i, ring) in rings.iter_mut().enumerate() {
            // The solid is on the left of every edge.
            if (area(ring) > 0.0) != (i == 0) {
                ring.reverse();
            }
        }
        solid(&rings, t, verts, idx);
    }
}

/// One closed solid from an outer ring and its holes: two caps, rounded bevels and side walls.
fn solid(rings: &[Vec<Vec2>], t: &Text3d, verts: &mut Vec<Vertex3>, idx: &mut Vec<u32>) {
    const BEVEL_STEPS: usize = 4;
    let half = t.depth.max(1e-4) * 0.5;
    let bevel = t.bevel.clamp(0.0, half * 0.95);
    let uv = |p: Vec2| [p.x / t.size, p.y / t.size];
    let mut inset = Vec::new();
    let mut ring_ids = Vec::new();
    for ring in rings {
        let n = ring.len();
        let edge = |i: usize| (ring[(i + 1) % n] - ring[i % n]).normalize_or_zero();
        let out_of = |d: Vec2| Vec2::new(d.y, -d.x);
        let miter: Vec<Vec2> = (0..n)
            .map(|i| {
                let (a, b) = (out_of(edge(i + n - 1)), out_of(edge(i)));
                let m = (a + b).normalize_or(b);
                m / m.dot(b).max(0.6)
            })
            .collect();
        ring_ids.push((inset.len()..inset.len() + n).collect::<Vec<_>>());
        inset.extend(ring.iter().zip(&miter).map(|(p, m)| *p - *m * bevel));

        // Profile from the front cap to the back cap: (inset, z, outward tilt, towards z).
        let mut profile: Vec<(f32, f32, f32, f32)> = Vec::new();
        for k in 0..=BEVEL_STEPS {
            let a = k as f32 / BEVEL_STEPS as f32 * std::f32::consts::FRAC_PI_2;
            profile.push((bevel * (1.0 - a.sin()), half - bevel * (1.0 - a.cos()), a.sin(), a.cos()));
        }
        for k in (0..=BEVEL_STEPS).rev() {
            let (i, z, o, f) = profile[k];
            profile.push((i, -z, o, -f));
        }
        for i in 0..n {
            let j = (i + 1) % n;
            let here = out_of(edge(i));
            // Curves stay smooth; corners sharper than about 35 degrees keep a crisp edge.
            let shade = |other: Vec2| if here.dot(other) > 0.82 { (here + other).normalize_or(here) } else { here };
            let (ni, nj) = (shade(out_of(edge(i + n - 1))), shade(out_of(edge(j))));
            let base = verts.len() as u32;
            for &(shrink, z, side, front) in &profile {
                for (k, normal) in [(i, ni), (j, nj)] {
                    let p = ring[k] - miter[k] * shrink;
                    let nn = Vec3::new(normal.x * side, normal.y * side, front).normalize_or(Vec3::Z);
                    verts.push(Vertex3::basic([p.x, p.y, z], nn.to_array(), uv(p)));
                }
            }
            for s in 0..(profile.len() - 1) as u32 {
                let a = base + s * 2;
                idx.extend_from_slice(&[a, a + 2, a + 1, a + 1, a + 2, a + 3]);
            }
        }
    }
    let caps = triangulate(&inset, &ring_ids);
    for (z, normal) in [(half, [0.0, 0.0, 1.0]), (-half, [0.0, 0.0, -1.0])] {
        let base = verts.len() as u32;
        verts.extend(inset.iter().map(|p| Vertex3::basic([p.x, p.y, z], normal, uv(*p))));
        for &[a, b, c] in &caps {
            let (b, c) = if z > 0.0 { (b, c) } else { (c, b) };
            idx.extend_from_slice(&[base + a as u32, base + b as u32, base + c as u32]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed volume: positive when the triangles are closed and face outward.
    fn volume((verts, idx): &MeshData) -> f32 {
        let p = |i: u32| Vec3::from(verts[i as usize].pos);
        idx.chunks_exact(3).map(|t| p(t[0]).dot(p(t[1]).cross(p(t[2])))).sum::<f32>() / 6.0
    }

    /// The share of the surface whose winding agrees with its vertex normals.
    fn agreeing((verts, idx): &MeshData) -> f32 {
        let v = |i: u32| &verts[i as usize];
        let (mut good, mut all) = (0.0, 0.0);
        for t in idx.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(v(i).pos));
            let face = (b - a).cross(c - a);
            all += face.length();
            if face.dot(t.iter().map(|&i| Vec3::from(v(i).normal)).sum()) > 0.0 {
                good += face.length();
            }
        }
        good / all
    }

    #[test]
    fn rounded_box_keeps_its_size_and_loses_only_its_corners() {
        let m = build_rounded_box([2.0, 1.0, 3.0], 0.2, 6);
        for axis in 0..3 {
            let reach = m.0.iter().map(|v| v.pos[axis].abs()).fold(0.0, f32::max);
            assert!((reach - [1.0, 0.5, 1.5][axis]).abs() < 1e-4, "axis {axis} reaches {reach}");
        }
        let v = volume(&m);
        assert!(v > 5.5 && v < 6.0, "volume {v}");
        assert!(agreeing(&m) > 0.9999);
    }

    #[test]
    fn gem_is_closed_and_faces_outward() {
        let m = build_gem();
        assert!(volume(&m) > 0.05, "volume {}", volume(&m));
        assert!(agreeing(&m) > 0.9999);
    }

    #[test]
    fn terrain_is_reproducible_and_its_basin_is_low() {
        let t = Terrain { size: [100.0, 100.0], height: 20.0, segments: 64, seed: 7, frequency: 5.0, ridge: 0.8, basin: 0.4 };
        let m = build_terrain(&t);
        assert_eq!(m.0.iter().map(|v| v.pos[1].to_bits()).collect::<Vec<_>>(), build_terrain(&t).0.iter().map(|v| v.pos[1].to_bits()).collect::<Vec<_>>());
        assert!(t.height_at(0.0, 0.0) < 1.0);
        assert!(m.0.iter().map(|v| v.pos[1]).fold(0.0, f32::max) > 8.0);
        // On a knife-edge crest the smoothed normals lean past the faces. Anything inside out would
        // bring this far lower.
        assert!(agreeing(&m) > 0.995, "{}", agreeing(&m));
    }

    #[test]
    fn ocean_grid_is_dense_in_the_middle() {
        let (v, _) = build_ocean(400.0, 64);
        let row: Vec<f32> = v[..65].iter().map(|v| v.pos[0]).collect();
        assert_eq!((row[0], row[64]), (-200.0, 200.0));
        assert!(row[33] - row[32] < (row[64] - row[63]) * 0.2);
    }

    #[test]
    fn letters_with_holes_become_closed_solids() {
        let text = |s: &str| build_text(&Text3d { text: s.into(), size: 1.0, depth: 0.25, bevel: 0.015, spacing: 0.0, bold: true });
        // B, O and 8 have holes, i has two parts, and S is all curves.
        for s in ["I", "O", "B8", "Keel", "RENDRIX", "iS&@%"] {
            let m = text(s).unwrap();
            assert!(volume(&m) > 0.01, "{s}: volume {}", volume(&m));
            assert!(agreeing(&m) > 0.995, "{s}: {} of the surface agrees", agreeing(&m));
        }
        // A hole is really open: an O holds much less than its filled outline would.
        let (o, _) = text("O").unwrap();
        assert!(!o.iter().any(|v| v.pos[0].abs() < 0.1 && v.pos[1].abs() < 0.1));
        assert!(text("  ").is_err());
        assert!(text("\u{10FFFF}").is_err());
    }
}
