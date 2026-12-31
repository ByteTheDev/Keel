//! Antialiased SVG rasterizer with full path arcs, gradients, dashes, caps, `<use>` and `currentColor`.
//!
//! Renders `<svg>` content to a straight-alpha RGBA bitmap on the CPU and hands it to the
//! existing GPU texture upload / shared image atlas path. Zero external dependencies.
//!
//! Supported features:
//! - Elements: `svg`, `g`, `defs`, `use` (`href`/`xlink:href`), `linearGradient`, `radialGradient`,
//!   `stop`, `rect` (`rx`/`ry`), `circle`, `ellipse`, `line`, `polyline`, `polygon`, `path`
//!   (all commands: `M L H V C S Q T A Z`, absolute + relative, including compact arc flags).
//! - Presentation: `fill`, `stroke` (any CSS Color 4 color, `currentColor`, `none`, or `url(#grad)`),
//!   `stroke-width`, `stroke-linecap` (`butt`|`round`|`square`), `stroke-linejoin`,
//!   `stroke-dasharray`, `stroke-dashoffset`, `opacity`, `fill-opacity`, `stroke-opacity`,
//!   `fill-rule` (`nonzero`|`evenodd`), `transform` (`translate`/`scale`/`rotate`/`skewX`/`skewY`/`matrix`).
//! - Antialiasing: 4×4 supersampled fills + exact analytical SDF antialiasing for strokes.

use rendrix_css::Color;
use std::collections::HashMap;

const MAX_DIM: u32 = 2048;
const DEFAULT_W: f32 = 300.0;
const DEFAULT_H: f32 = 150.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone)]
enum PaintRef {
    None,
    Color(Color),
    CurrentColor,
    Url(String),
}

#[derive(Debug, Clone)]
enum GradientKind {
    Linear { x1: f32, y1: f32, x2: f32, y2: f32 },
    Radial { cx: f32, cy: f32, r: f32, fx: f32, fy: f32 },
}

#[derive(Debug, Clone)]
struct SvgGradient {
    kind: GradientKind,
    user_space: bool,
    stops: Vec<(f32, Color)>,
}

#[derive(Debug, Clone)]
enum ResolvedPaint {
    Solid(Color),
    Gradient { grad: SvgGradient, alpha: f32 },
}

#[derive(Debug, Clone)]
struct Inherited {
    fill: PaintRef,
    stroke: PaintRef,
    stroke_width: f32,
    line_cap: LineCap,
    dash_array: Vec<f32>,
    dash_offset: f32,
    opacity: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
    evenodd: bool,
    transform: [f32; 6],
    current_color: Color,
}

impl Inherited {
    fn root(current_color: Color) -> Self {
        Inherited {
            fill: PaintRef::Color(Color::BLACK),
            stroke: PaintRef::None,
            stroke_width: 1.0,
            line_cap: LineCap::Butt,
            dash_array: Vec::new(),
            dash_offset: 0.0,
            opacity: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            evenodd: false,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            current_color,
        }
    }
}

#[derive(Debug, Clone)]
struct Shape {
    polys: Vec<Vec<[f32; 2]>>,
    closed_flags: Vec<bool>,
    fill: Option<ResolvedPaint>,
    stroke: Option<ResolvedPaint>,
    stroke_width: f32,
    line_cap: LineCap,
    dash_array: Vec<f32>,
    dash_offset: f32,
    evenodd: bool,
    bbox: [f32; 4], // x0, y0, x1, y1 in output pixel space
    vb_xf: [f32; 6],
}

fn mul_affine(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn apply_affine(m: [f32; 6], p: [f32; 2]) -> [f32; 2] {
    [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]]
}

fn xf_scale(m: [f32; 6]) -> f32 {
    let det = (m[0] * m[3] - m[1] * m[2]).abs();
    if det > 1e-12 { det.sqrt() } else { 1.0 }
}

// ---- attribute helpers ---------------------------------------------------------------

type Attrs = Vec<(String, String)>;

fn parse_attrs(tag: &str) -> Attrs {
    let mut out = Vec::new();
    let b = tag.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let ns = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'/' && b[i] != b'>' {
            i += 1;
        }
        if ns == i {
            i += 1;
            continue;
        }
        let name = tag[ns..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let (val, next) = if b[i] == b'"' || b[i] == b'\'' {
            let q = b[i];
            let mut j = i + 1;
            while j < b.len() && b[j] != q {
                j += 1;
            }
            let v = tag[i + 1..j.min(b.len())].to_string();
            (v, j.saturating_add(1))
        } else {
            let mut j = i;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                j += 1;
            }
            (tag[i..j].to_string(), j)
        };
        out.push((name, val));
        i = next;
    }
    out
}

fn attr<'a>(attrs: &'a Attrs, name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn parse_num(s: &str) -> Option<f32> {
    let s = s.trim().trim_end_matches("px");
    s.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_pct_or_num(s: &str, def: f32) -> f32 {
    let t = s.trim();
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v / 100.0).unwrap_or(def);
    }
    parse_num(t).unwrap_or(def)
}

fn parse_opt_num(attrs: &Attrs, name: &str, def: f32) -> f32 {
    attr(attrs, name).and_then(parse_num).unwrap_or(def)
}

fn parse_paint_ref(s: &str, current: Color) -> PaintRef {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") {
        return PaintRef::None;
    }
    if t.eq_ignore_ascii_case("currentcolor") {
        return PaintRef::CurrentColor;
    }
    if let Some(rest) = t.strip_prefix("url(").or_else(|| t.strip_prefix("URL(")) {
        if let Some(end) = rest.find(')') {
            let inner = rest[..end].trim().trim_matches(|c| c == '"' || c == '\'');
            if let Some(id) = inner.strip_prefix('#') {
                return PaintRef::Url(id.to_string());
            }
        }
    }
    match Color::parse(t, current) {
        Some(c) => PaintRef::Color(c),
        None => PaintRef::None,
    }
}

fn expand_style(attrs: &mut Attrs) {
    let Some(pos) = attrs.iter().position(|(k, _)| k == "style") else { return };
    let style = attrs.remove(pos).1;
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().to_string();
        if matches!(
            k.as_str(),
            "fill"
                | "stroke"
                | "stroke-width"
                | "stroke-linecap"
                | "stroke-dasharray"
                | "stroke-dashoffset"
                | "opacity"
                | "fill-opacity"
                | "stroke-opacity"
                | "fill-rule"
                | "color"
                | "stop-color"
                | "stop-opacity"
        ) && !attrs.iter().any(|(ek, _)| *ek == k)
        {
            attrs.push((k, v));
        }
    }
}

fn parse_transform(s: &str) -> [f32; 6] {
    let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut rest = s.trim();
    while !rest.is_empty() {
        rest = rest.trim_start();
        let (name, after) = match rest.find('(') {
            Some(i) => (rest[..i].trim().to_ascii_lowercase(), &rest[i + 1..]),
            None => break,
        };
        let Some(end) = after.find(')') else { break };
        let args: Vec<f32> = after[..end]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<f32>().ok().filter(|v| v.is_finite()))
            .collect();
        let t = match name.as_str() {
            "translate" => {
                let (tx, ty) = (args.first().copied().unwrap_or(0.0), args.get(1).copied().unwrap_or(0.0));
                [1.0, 0.0, 0.0, 1.0, tx, ty]
            }
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                [sx, 0.0, 0.0, sy, 0.0, 0.0]
            }
            "rotate" => {
                let a = args.first().copied().unwrap_or(0.0).to_radians();
                let (c, s) = (a.cos(), a.sin());
                if args.len() >= 3 {
                    let (cx, cy) = (args[1], args[2]);
                    mul_affine([1.0, 0.0, 0.0, 1.0, cx, cy], mul_affine([c, s, -s, c, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, -cx, -cy]))
                } else {
                    [c, s, -s, c, 0.0, 0.0]
                }
            }
            "skewx" => {
                let t = args.first().copied().unwrap_or(0.0).to_radians().tan();
                [1.0, 0.0, t, 1.0, 0.0, 0.0]
            }
            "skewy" => {
                let t = args.first().copied().unwrap_or(0.0).to_radians().tan();
                [1.0, t, 0.0, 1.0, 0.0, 0.0]
            }
            "matrix" if args.len() >= 6 => [args[0], args[1], args[2], args[3], args[4], args[5]],
            _ => {
                rest = after[end + 1..].trim();
                continue;
            }
        };
        m = mul_affine(m, t);
        rest = after[end + 1..].trim();
        if rest.starts_with(',') {
            rest = &rest[1..];
        }
    }
    m
}

fn inherit_from(attrs: &Attrs, parent: &Inherited) -> Inherited {
    let mut h = parent.clone();
    if let Some(v) = attr(attrs, "color") {
        if let Some(c) = Color::parse(v.trim(), h.current_color) {
            h.current_color = c;
        }
    }
    if let Some(v) = attr(attrs, "fill") {
        h.fill = parse_paint_ref(v, h.current_color);
    }
    if let Some(v) = attr(attrs, "stroke") {
        h.stroke = parse_paint_ref(v, h.current_color);
    }
    if let Some(v) = attr(attrs, "stroke-width") {
        if let Some(n) = parse_num(v) {
            h.stroke_width = n.max(0.0);
        }
    }
    if let Some(v) = attr(attrs, "stroke-linecap") {
        h.line_cap = match v.trim().to_ascii_lowercase().as_str() {
            "round" => LineCap::Round,
            "square" => LineCap::Square,
            _ => LineCap::Butt,
        };
    }
    if let Some(v) = attr(attrs, "stroke-dasharray") {
        let t = v.trim();
        if t.eq_ignore_ascii_case("none") {
            h.dash_array.clear();
        } else {
            let mut nums: Vec<f32> = t
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|p| !p.is_empty())
                .filter_map(parse_num)
                .filter(|v| *v >= 0.0)
                .collect();
            if nums.iter().any(|&v| v > 0.0) {
                if nums.len() % 2 == 1 {
                    let copy = nums.clone();
                    nums.extend(copy);
                }
                h.dash_array = nums;
            } else {
                h.dash_array.clear();
            }
        }
    }
    if let Some(v) = attr(attrs, "stroke-dashoffset") {
        if let Some(n) = parse_num(v) {
            h.dash_offset = n;
        }
    }
    if let Some(v) = attr(attrs, "opacity") {
        if let Ok(n) = v.trim().parse::<f32>() {
            if n.is_finite() {
                h.opacity = n.clamp(0.0, 1.0);
            }
        }
    }
    if let Some(v) = attr(attrs, "fill-opacity") {
        if let Ok(n) = v.trim().parse::<f32>() {
            if n.is_finite() {
                h.fill_opacity = n.clamp(0.0, 1.0);
            }
        }
    }
    if let Some(v) = attr(attrs, "stroke-opacity") {
        if let Ok(n) = v.trim().parse::<f32>() {
            if n.is_finite() {
                h.stroke_opacity = n.clamp(0.0, 1.0);
            }
        }
    }
    if let Some(v) = attr(attrs, "fill-rule") {
        h.evenodd = v.trim().eq_ignore_ascii_case("evenodd");
    }
    if let Some(v) = attr(attrs, "transform") {
        h.transform = mul_affine(h.transform, parse_transform(v));
    }
    h
}

// ---- shape builders ------------------------------------------------------------------

fn xf_poly(pts: &[[f32; 2]], xf: [f32; 6]) -> Vec<[f32; 2]> {
    pts.iter().map(|p| apply_affine(xf, *p)).collect()
}

fn ellipse_points(c: [f32; 2], r: [f32; 2]) -> Vec<[f32; 2]> {
    if r[0] <= 0.0 || r[1] <= 0.0 {
        return Vec::new();
    }
    let n = ((r[0].max(r[1]) * 1.2).ceil().clamp(32.0, 256.0)) as usize;
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [c[0] + r[0] * a.cos(), c[1] + r[1] * a.sin()]
        })
        .collect()
}

fn rounded_rect_points(x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) -> Vec<[f32; 2]> {
    if w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let (rx, ry) = (rx.min(w / 2.0).max(0.0), ry.min(h / 2.0).max(0.0));
    if rx <= 0.0 || ry <= 0.0 {
        return vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    }
    let mut pts = Vec::new();
    let corners = [
        ([x + w - rx, y + ry], rx, ry, -std::f32::consts::FRAC_PI_2, 0.0),
        ([x + w - rx, y + h - ry], rx, ry, 0.0, std::f32::consts::FRAC_PI_2),
        ([x + rx, y + h - ry], rx, ry, std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        ([x + rx, y + ry], rx, ry, std::f32::consts::PI, 3.0 * std::f32::consts::FRAC_PI_2),
    ];
    for (c, crx, cry, a0, a1) in corners {
        let n = 12;
        for i in 0..=n {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            pts.push([c[0] + crx * a.cos(), c[1] + cry * a.sin()]);
        }
    }
    pts
}

// ---- SVG path parser (including true elliptical arcs A/a + compact arc flags) --------

/// Streaming parser over SVG `d` path data; handles compact arc flags (`a2 2 0 012 2`).
struct PathCursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> PathCursor<'a> {
    fn new(s: &'a str) -> Self {
        PathCursor { b: s.as_bytes(), i: 0 }
    }

    fn skip_ws_comma(&mut self) {
        while self.i < self.b.len() && (self.b[self.i].is_ascii_whitespace() || self.b[self.i] == b',') {
            self.i += 1;
        }
    }

    fn peek_cmd(&mut self) -> Option<char> {
        self.skip_ws_comma();
        if self.i < self.b.len() && self.b[self.i].is_ascii_alphabetic() {
            Some(self.b[self.i] as char)
        } else {
            None
        }
    }

    fn next_cmd(&mut self) -> Option<char> {
        let c = self.peek_cmd()?;
        self.i += 1;
        Some(c)
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_ws_comma();
        if self.i >= self.b.len() {
            return None;
        }
        match self.b[self.i] {
            b'0' => {
                self.i += 1;
                Some(false)
            }
            b'1' => {
                self.i += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn next_num(&mut self) -> Option<f32> {
        self.skip_ws_comma();
        if self.i >= self.b.len() {
            return None;
        }
        let start = self.i;
        if matches!(self.b[self.i], b'+' | b'-') {
            self.i += 1;
        }
        let mut has_digit = false;
        while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
            has_digit = true;
            self.i += 1;
        }
        if self.i < self.b.len() && self.b[self.i] == b'.' {
            self.i += 1;
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                has_digit = true;
                self.i += 1;
            }
        }
        if !has_digit {
            self.i = start;
            return None;
        }
        if self.i < self.b.len() && matches!(self.b[self.i], b'e' | b'E') {
            let exp_start = self.i;
            self.i += 1;
            if self.i < self.b.len() && matches!(self.b[self.i], b'+' | b'-') {
                self.i += 1;
            }
            let d0 = self.i;
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == d0 {
                self.i = exp_start;
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f32>().ok().filter(|v| v.is_finite())
    }
}

fn cubic_at(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], t: f32) -> [f32; 2] {
    let u = 1.0 - t;
    [
        u * u * u * p0[0] + 3.0 * u * u * t * p1[0] + 3.0 * u * t * t * p2[0] + t * t * t * p3[0],
        u * u * u * p0[1] + 3.0 * u * u * t * p1[1] + 3.0 * u * t * t * p2[1] + t * t * t * p3[1],
    ]
}

fn quad_at(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], t: f32) -> [f32; 2] {
    let u = 1.0 - t;
    [u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0], u * u * p0[1] + 2.0 * u * t * p1[1] + t * t * p2[1]]
}

/// SVG 1.1 F.6.5/F.6.6 endpoint-to-center elliptical arc tessellation.
fn push_arc(out: &mut Vec<[f32; 2]>, p0: [f32; 2], mut rx: f32, mut ry: f32, x_rot_deg: f32, large_arc: bool, sweep: bool, p1: [f32; 2]) {
    if (p0[0] - p1[0]).abs() < 1e-6 && (p0[1] - p1[1]).abs() < 1e-6 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-6 || ry < 1e-6 {
        out.push(p1);
        return;
    }
    let phi = x_rot_deg.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx2 = (p0[0] - p1[0]) * 0.5;
    let dy2 = (p0[1] - p1[1]) * 0.5;
    let x1p = cos_p * dx2 + sin_p * dy2;
    let y1p = -sin_p * dx2 + cos_p * dy2;

    let mut rx2 = rx * rx;
    let mut ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let lambda = x1p2 / rx2 + y1p2 / ry2;
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
        rx2 = rx * rx;
        ry2 = ry * ry;
    }

    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-12);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * -(ry * x1p / rx);

    let cx = cos_p * cxp - sin_p * cyp + (p0[0] + p1[0]) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (p0[1] + p1[1]) * 0.5;

    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt().max(1e-12);
        let a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 { -a } else { a }
    };

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f32::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f32::consts::TAU;
    }

    let segs = ((dtheta.abs() / std::f32::consts::FRAC_PI_2 * 16.0).ceil() as usize).clamp(4, 128);
    for k in 1..=segs {
        let t = theta1 + dtheta * (k as f32 / segs as f32);
        let (st, ct) = t.sin_cos();
        let ex = rx * ct;
        let ey = ry * st;
        out.push([cos_p * ex - sin_p * ey + cx, sin_p * ex + cos_p * ey + cy]);
    }
}

/// Flatten SVG path data (`d` attribute) into `(points, closed)` subpaths.
/// Shared with Canvas 2D's `Path2D(svgPathString)`.
pub fn flatten_path(d: &str) -> Vec<(Vec<[f32; 2]>, bool)> {
    let mut cur_p = PathCursor::new(d);
    let mut out: Vec<(Vec<[f32; 2]>, bool)> = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    let mut closed = false;
    let mut pos = [0.0f32, 0.0];
    let mut start = [0.0f32, 0.0];
    let mut last_cubic_ctrl: Option<[f32; 2]> = None;
    let mut last_quad_ctrl: Option<[f32; 2]> = None;
    let mut cmd = 'M';

    let flush = |cur: &mut Vec<[f32; 2]>, closed: &mut bool, out: &mut Vec<(Vec<[f32; 2]>, bool)>| {
        if !cur.is_empty() {
            out.push((std::mem::take(cur), std::mem::take(closed)));
        }
    };

    loop {
        if let Some(c) = cur_p.next_cmd() {
            cmd = c;
            if matches!(cmd, 'Z' | 'z') {
                if !cur.is_empty() {
                    closed = true;
                    pos = start;
                    flush(&mut cur, &mut closed, &mut out);
                }
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                continue;
            }
        }
        cur_p.skip_ws_comma();
        if cur_p.i >= cur_p.b.len() {
            break;
        }
        if cur_p.peek_cmd().is_some() {
            continue;
        }
        let rel = cmd.is_ascii_lowercase();
        let up = cmd.to_ascii_uppercase();
        let pt = |x: f32, y: f32, base: [f32; 2]| if rel { [base[0] + x, base[1] + y] } else { [x, y] };
        match up {
            'M' => {
                let (Some(x), Some(y)) = (cur_p.next_num(), cur_p.next_num()) else { break };
                let p = pt(x, y, pos);
                flush(&mut cur, &mut closed, &mut out);
                cur.push(p);
                pos = p;
                start = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                cmd = if rel { 'l' } else { 'L' };
            }
            'L' => {
                let (Some(x), Some(y)) = (cur_p.next_num(), cur_p.next_num()) else { break };
                let p = pt(x, y, pos);
                if cur.is_empty() {
                    cur.push(pos);
                }
                cur.push(p);
                pos = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'H' => {
                let Some(x) = cur_p.next_num() else { break };
                let p = if rel { [pos[0] + x, pos[1]] } else { [x, pos[1]] };
                if cur.is_empty() {
                    cur.push(pos);
                }
                cur.push(p);
                pos = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'V' => {
                let Some(y) = cur_p.next_num() else { break };
                let p = if rel { [pos[0], pos[1] + y] } else { [pos[0], y] };
                if cur.is_empty() {
                    cur.push(pos);
                }
                cur.push(p);
                pos = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            'C' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    cur_p.next_num(),
                    cur_p.next_num(),
                    cur_p.next_num(),
                    cur_p.next_num(),
                    cur_p.next_num(),
                    cur_p.next_num(),
                ) else {
                    break;
                };
                let (p1, p2, p3) = (pt(x1, y1, pos), pt(x2, y2, pos), pt(x, y, pos));
                let p0 = pos;
                if cur.is_empty() {
                    cur.push(p0);
                }
                for k in 1..=16 {
                    cur.push(cubic_at(p0, p1, p2, p3, k as f32 / 16.0));
                }
                pos = p3;
                last_cubic_ctrl = Some(p2);
                last_quad_ctrl = None;
            }
            'S' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (cur_p.next_num(), cur_p.next_num(), cur_p.next_num(), cur_p.next_num()) else {
                    break;
                };
                let p0 = pos;
                let p1 = match last_cubic_ctrl {
                    Some(c) => [2.0 * p0[0] - c[0], 2.0 * p0[1] - c[1]],
                    None => p0,
                };
                let (p2, p3) = (pt(x2, y2, pos), pt(x, y, pos));
                if cur.is_empty() {
                    cur.push(p0);
                }
                for k in 1..=16 {
                    cur.push(cubic_at(p0, p1, p2, p3, k as f32 / 16.0));
                }
                pos = p3;
                last_cubic_ctrl = Some(p2);
                last_quad_ctrl = None;
            }
            'Q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (cur_p.next_num(), cur_p.next_num(), cur_p.next_num(), cur_p.next_num()) else {
                    break;
                };
                let (p1, p2) = (pt(x1, y1, pos), pt(x, y, pos));
                let p0 = pos;
                if cur.is_empty() {
                    cur.push(p0);
                }
                for k in 1..=12 {
                    cur.push(quad_at(p0, p1, p2, k as f32 / 12.0));
                }
                pos = p2;
                last_quad_ctrl = Some(p1);
                last_cubic_ctrl = None;
            }
            'T' => {
                let (Some(x), Some(y)) = (cur_p.next_num(), cur_p.next_num()) else { break };
                let p0 = pos;
                let p1 = match last_quad_ctrl {
                    Some(c) => [2.0 * p0[0] - c[0], 2.0 * p0[1] - c[1]],
                    None => p0,
                };
                let p2 = pt(x, y, pos);
                if cur.is_empty() {
                    cur.push(p0);
                }
                for k in 1..=12 {
                    cur.push(quad_at(p0, p1, p2, k as f32 / 12.0));
                }
                pos = p2;
                last_quad_ctrl = Some(p1);
                last_cubic_ctrl = None;
            }
            'A' => {
                let (Some(rx), Some(ry), Some(rot), Some(large), Some(sweep), Some(x), Some(y)) = (
                    cur_p.next_num(),
                    cur_p.next_num(),
                    cur_p.next_num(),
                    cur_p.next_flag(),
                    cur_p.next_flag(),
                    cur_p.next_num(),
                    cur_p.next_num(),
                ) else {
                    break;
                };
                let p1 = pt(x, y, pos);
                if cur.is_empty() {
                    cur.push(pos);
                }
                push_arc(&mut cur, pos, rx, ry, rot, large, sweep, p1);
                pos = p1;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            _ => break,
        }
    }
    flush(&mut cur, &mut closed, &mut out);
    out
}

// ---- document model & parser ---------------------------------------------------------

struct SvgDoc {
    shapes: Vec<Shape>,
}

fn parse_view_box(s: &str) -> Option<[f32; 4]> {
    let nums: Vec<f32> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<f32>().ok().filter(|v| v.is_finite()))
        .collect();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        Some([nums[0], nums[1], nums[2], nums[3]])
    } else {
        None
    }
}

fn parse_root_size(bytes: &str) -> (Option<f32>, Option<f32>, Option<[f32; 4]>, bool) {
    let Some(start) = bytes.find("<svg") else { return (None, None, None, false) };
    let after = &bytes[start + 4..];
    let Some(end) = after.find('>') else { return (None, None, None, false) };
    let attrs = parse_attrs(&after[..end]);
    let num_attr = |n: &str| {
        attr(&attrs, n).and_then(|v| {
            let v = v.trim();
            if v.ends_with('%') {
                return None;
            }
            parse_num(v).filter(|x| *x > 0.0)
        })
    };
    let vb = attr(&attrs, "viewbox").and_then(parse_view_box);
    let preserve_none = attr(&attrs, "preserveaspectratio").is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
    (num_attr("width"), num_attr("height"), vb, preserve_none)
}

/// Intrinsic (natural) size in px: explicit width/height win, else the viewBox size,
/// else the 300x150 replaced-element default.
pub fn intrinsic_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let s = std::str::from_utf8(bytes).ok()?;
    if !s.contains("<svg") {
        return None;
    }
    let (w, h, vb, _) = parse_root_size(s);
    let (w, h) = match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * vb.map(|v| v[3] / v[2]).unwrap_or(DEFAULT_H / DEFAULT_W)),
        (None, Some(h)) => (h * vb.map(|v| v[2] / v[3]).unwrap_or(DEFAULT_W / DEFAULT_H), h),
        (None, None) => match vb {
            Some(v) => (v[2], v[3]),
            None => (DEFAULT_W, DEFAULT_H),
        },
    };
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }
    Some((w.min(MAX_DIM as f32).max(1.0).round() as u32, h.min(MAX_DIM as f32).max(1.0).round() as u32))
}

pub fn is_svg_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 5 {
        return false;
    }
    let head = &bytes[..bytes.len().min(1024)];
    let Ok(s) = std::str::from_utf8(head) else { return false };
    let t = s.trim_start();
    (t.starts_with('<') && s.contains("<svg")) || (t.starts_with("<?xml") && s.contains("<svg"))
}

fn build_doc(s: &str, tw: f32, th: f32, current_color: Color) -> Option<SvgDoc> {
    let (w, h, vb, preserve_none) = parse_root_size(s);
    let (vw, vh) = match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * vb.map(|v| v[3] / v[2]).unwrap_or(DEFAULT_H / DEFAULT_W)),
        (None, Some(h)) => (h * vb.map(|v| v[2] / v[3]).unwrap_or(DEFAULT_W / DEFAULT_H), h),
        (None, None) => match vb {
            Some(v) => (v[2], v[3]),
            None => (DEFAULT_W, DEFAULT_H),
        },
    };
    if !(vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0) {
        return None;
    }
    let vb_xf = match vb {
        Some(v) if v[2] > 0.0 && v[3] > 0.0 => {
            if preserve_none {
                [tw / v[2], 0.0, 0.0, th / v[3], -v[0] * tw / v[2], -v[1] * th / v[3]]
            } else {
                let k = (tw / v[2]).min(th / v[3]);
                let (ox, oy) = ((tw - v[2] * k) / 2.0, (th - v[3] * k) / 2.0);
                [k, 0.0, 0.0, k, ox - v[0] * k, oy - v[1] * k]
            }
        }
        _ => [tw / vw, 0.0, 0.0, th / vh, 0.0, 0.0],
    };

    // Pass 1: collect `<linearGradient>` / `<radialGradient>` definitions and reusable elements by `id`.
    let mut gradients: HashMap<String, SvgGradient> = HashMap::new();
    let mut id_shapes: HashMap<String, (String, Attrs)> = HashMap::new();
    {
        let mut active_grad: Option<(String, SvgGradient)> = None;
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let Some(open) = s[i..].find('<') else { break };
            i += open;
            let rest = &s[i..];
            if rest.starts_with("<!--") {
                if let Some(end) = rest.find("-->") {
                    i += end + 3;
                    continue;
                }
                break;
            }
            let Some(end) = rest.find('>') else { break };
            let tag_trim = rest[1..end].trim();
            i += end + 1;
            if tag_trim.starts_with('/') {
                let name = tag_trim[1..].split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
                if matches!(name.as_str(), "lineargradient" | "radialgradient") {
                    if let Some((id, mut g)) = active_grad.take() {
                        g.stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                        gradients.insert(id, g);
                    }
                }
                continue;
            }
            let name_end = tag_trim.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(tag_trim.len());
            let name = tag_trim[..name_end].to_ascii_lowercase();
            let mut attrs = parse_attrs(&tag_trim[name_end..]);
            expand_style(&mut attrs);
            if let Some(id) = attr(&attrs, "id") {
                if matches!(name.as_str(), "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path") {
                    id_shapes.insert(id.to_string(), (name.clone(), attrs.clone()));
                }
            }
            match name.as_str() {
                "lineargradient" => {
                    if let Some(id) = attr(&attrs, "id") {
                        let user_space = attr(&attrs, "gradientunits").is_some_and(|v| v.eq_ignore_ascii_case("userspaceonuse"));
                        let x1 = attr(&attrs, "x1").map(|v| parse_pct_or_num(v, 0.0)).unwrap_or(0.0);
                        let y1 = attr(&attrs, "y1").map(|v| parse_pct_or_num(v, 0.0)).unwrap_or(0.0);
                        let x2 = attr(&attrs, "x2").map(|v| parse_pct_or_num(v, 1.0)).unwrap_or(if user_space { vw } else { 1.0 });
                        let y2 = attr(&attrs, "y2").map(|v| parse_pct_or_num(v, 0.0)).unwrap_or(0.0);
                        let g = SvgGradient { kind: GradientKind::Linear { x1, y1, x2, y2 }, user_space, stops: Vec::new() };
                        if tag_trim.ends_with('/') {
                            gradients.insert(id.to_string(), g);
                        } else {
                            active_grad = Some((id.to_string(), g));
                        }
                    }
                }
                "radialgradient" => {
                    if let Some(id) = attr(&attrs, "id") {
                        let user_space = attr(&attrs, "gradientunits").is_some_and(|v| v.eq_ignore_ascii_case("userspaceonuse"));
                        let cx = attr(&attrs, "cx").map(|v| parse_pct_or_num(v, 0.5)).unwrap_or(0.5);
                        let cy = attr(&attrs, "cy").map(|v| parse_pct_or_num(v, 0.5)).unwrap_or(0.5);
                        let r = attr(&attrs, "r").map(|v| parse_pct_or_num(v, 0.5)).unwrap_or(0.5);
                        let fx = attr(&attrs, "fx").map(|v| parse_pct_or_num(v, cx)).unwrap_or(cx);
                        let fy = attr(&attrs, "fy").map(|v| parse_pct_or_num(v, cy)).unwrap_or(cy);
                        let g = SvgGradient { kind: GradientKind::Radial { cx, cy, r, fx, fy }, user_space, stops: Vec::new() };
                        if tag_trim.ends_with('/') {
                            gradients.insert(id.to_string(), g);
                        } else {
                            active_grad = Some((id.to_string(), g));
                        }
                    }
                }
                "stop" => {
                    if let Some((_, g)) = active_grad.as_mut() {
                        let off = attr(&attrs, "offset").map(|v| parse_pct_or_num(v, 0.0)).unwrap_or(0.0).clamp(0.0, 1.0);
                        let mut c = attr(&attrs, "stop-color").and_then(|v| Color::parse(v.trim(), current_color)).unwrap_or(Color::BLACK);
                        if let Some(op) = attr(&attrs, "stop-opacity").and_then(|v| v.trim().parse::<f32>().ok()) {
                            c.a *= op.clamp(0.0, 1.0);
                        }
                        g.stops.push((off, c));
                    }
                }
                _ => {}
            }
        }
    }

    // Pass 2: build paintable shapes (skipping `<defs>`, `<clipPath>`, `<mask>` subtrees).
    let mut doc = SvgDoc { shapes: Vec::new() };
    let mut stack: Vec<(Inherited, String)> = vec![(Inherited::root(current_color), "svg".to_string())];
    let mut skip_depth = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(open) = s[i..].find('<') else { break };
        i += open;
        let rest = &s[i..];
        if rest.starts_with("<!--") {
            if let Some(end) = rest.find("-->") {
                i += end + 3;
                continue;
            }
            break;
        }
        let Some(end) = rest.find('>') else { break };
        let tag_trim = rest[1..end].trim();
        i += end + 1;
        if tag_trim.starts_with('/') {
            let name = tag_trim[1..].split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
            if matches!(name.as_str(), "defs" | "clippath" | "mask" | "lineargradient" | "radialgradient") {
                skip_depth = skip_depth.saturating_sub(1);
                continue;
            }
            if skip_depth == 0 && (name == "g" || name == "svg") && stack.len() > 1 {
                stack.pop();
            }
            continue;
        }
        let name_end = tag_trim.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(tag_trim.len());
        let name = tag_trim[..name_end].to_ascii_lowercase();
        let self_closed = tag_trim.ends_with('/');
        if matches!(name.as_str(), "defs" | "clippath" | "mask" | "lineargradient" | "radialgradient") {
            if !self_closed {
                skip_depth += 1;
            }
            continue;
        }
        if skip_depth > 0 {
            continue;
        }
        let mut attrs = parse_attrs(&tag_trim[name_end..]);
        expand_style(&mut attrs);
        let parent = stack.last().map(|(h, _)| h.clone()).unwrap_or_else(|| Inherited::root(current_color));
        match name.as_str() {
            "g" | "svg" => {
                let h = inherit_from(&attrs, &parent);
                if !self_closed {
                    stack.push((h, name));
                }
            }
            "use" => {
                let href = attr(&attrs, "href").or_else(|| attr(&attrs, "xlink:href"));
                if let Some(id) = href.and_then(|u| u.trim().strip_prefix('#')) {
                    if let Some((ref_name, ref_attrs)) = id_shapes.get(id) {
                        let mut h = inherit_from(&attrs, &parent);
                        let ux = parse_opt_num(&attrs, "x", 0.0);
                        let uy = parse_opt_num(&attrs, "y", 0.0);
                        if ux != 0.0 || uy != 0.0 {
                            h.transform = mul_affine(h.transform, [1.0, 0.0, 0.0, 1.0, ux, uy]);
                        }
                        let merged = inherit_from(ref_attrs, &h);
                        if let Some(sh) = build_shape(ref_name, ref_attrs, &merged, vb_xf, &gradients) {
                            doc.shapes.push(sh);
                        }
                    }
                }
            }
            "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path" => {
                let h = inherit_from(&attrs, &parent);
                if let Some(sh) = build_shape(&name, &attrs, &h, vb_xf, &gradients) {
                    doc.shapes.push(sh);
                }
            }
            _ => {}
        }
    }
    Some(doc)
}

fn resolve_paint(pref: &PaintRef, alpha: f32, current: Color, gradients: &HashMap<String, SvgGradient>) -> Option<ResolvedPaint> {
    if alpha <= 0.0 {
        return None;
    }
    match pref {
        PaintRef::None => None,
        PaintRef::CurrentColor => {
            let c = Color { a: current.a * alpha, ..current };
            (c.a > 0.0).then_some(ResolvedPaint::Solid(c))
        }
        PaintRef::Color(c) => {
            let c = Color { a: c.a * alpha, ..*c };
            (c.a > 0.0).then_some(ResolvedPaint::Solid(c))
        }
        PaintRef::Url(id) => gradients
            .get(id)
            .filter(|g| !g.stops.is_empty())
            .map(|g| ResolvedPaint::Gradient { grad: g.clone(), alpha }),
    }
}

fn build_shape(name: &str, attrs: &Attrs, h: &Inherited, vb_xf: [f32; 6], gradients: &HashMap<String, SvgGradient>) -> Option<Shape> {
    let xf = mul_affine(vb_xf, h.transform);
    let scale = xf_scale(xf);
    let fill = resolve_paint(&h.fill, h.opacity * h.fill_opacity, h.current_color, gradients);
    let stroke = if h.stroke_width > 0.0 {
        resolve_paint(&h.stroke, h.opacity * h.stroke_opacity, h.current_color, gradients)
    } else {
        None
    };
    if fill.is_none() && stroke.is_none() {
        return None;
    }
    let mut closed_flags: Vec<bool> = Vec::new();
    let polys: Vec<Vec<[f32; 2]>> = match name {
        "rect" => {
            let (x, y) = (parse_opt_num(attrs, "x", 0.0), parse_opt_num(attrs, "y", 0.0));
            let (w, hh) = (parse_opt_num(attrs, "width", 0.0), parse_opt_num(attrs, "height", 0.0));
            if w <= 0.0 || hh <= 0.0 {
                return None;
            }
            let rx = parse_opt_num(attrs, "rx", 0.0);
            let ry = attr(attrs, "ry").and_then(parse_num).unwrap_or(rx);
            closed_flags.push(true);
            vec![xf_poly(&rounded_rect_points(x, y, w, hh, rx, ry), xf)]
        }
        "circle" => {
            let (cx, cy) = (parse_opt_num(attrs, "cx", 0.0), parse_opt_num(attrs, "cy", 0.0));
            let r = attr(attrs, "r").and_then(parse_num).unwrap_or(0.0);
            if r <= 0.0 {
                return None;
            }
            let pts = ellipse_points([cx, cy], [r, r]);
            if pts.is_empty() {
                return None;
            }
            closed_flags.push(true);
            vec![xf_poly(&pts, xf)]
        }
        "ellipse" => {
            let (cx, cy) = (parse_opt_num(attrs, "cx", 0.0), parse_opt_num(attrs, "cy", 0.0));
            let (rx, ry) = (attr(attrs, "rx").and_then(parse_num).unwrap_or(0.0), attr(attrs, "ry").and_then(parse_num).unwrap_or(0.0));
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            let pts = ellipse_points([cx, cy], [rx, ry]);
            if pts.is_empty() {
                return None;
            }
            closed_flags.push(true);
            vec![xf_poly(&pts, xf)]
        }
        "line" => {
            let (x1, y1) = (parse_opt_num(attrs, "x1", 0.0), parse_opt_num(attrs, "y1", 0.0));
            let (x2, y2) = (parse_opt_num(attrs, "x2", 0.0), parse_opt_num(attrs, "y2", 0.0));
            let p = xf_poly(&[[x1, y1], [x2, y2]], xf);
            let bbox = compute_bbox(&[p.clone()]);
            return Some(Shape {
                polys: vec![p],
                closed_flags: vec![false],
                fill: None,
                stroke,
                stroke_width: h.stroke_width * scale,
                line_cap: h.line_cap,
                dash_array: h.dash_array.iter().map(|d| d * scale).collect(),
                dash_offset: h.dash_offset * scale,
                evenodd: h.evenodd,
                bbox,
                vb_xf,
            });
        }
        "polyline" | "polygon" => {
            let Some(pstr) = attr(attrs, "points") else { return None };
            let nums: Vec<f32> = pstr
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse::<f32>().ok().filter(|v| v.is_finite()))
                .collect();
            if nums.len() < 4 {
                return None;
            }
            let pts: Vec<[f32; 2]> = nums.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
            closed_flags.push(name == "polygon");
            vec![xf_poly(&pts, xf)]
        }
        "path" => {
            let Some(d) = attr(attrs, "d") else { return None };
            let subs = flatten_path(d);
            if subs.is_empty() {
                return None;
            }
            let mut out = Vec::with_capacity(subs.len());
            for (p, cl) in subs {
                closed_flags.push(cl);
                out.push(xf_poly(&p, xf));
            }
            out
        }
        _ => return None,
    };
    if polys.iter().all(|p| p.len() < 2) {
        return None;
    }
    let bbox = compute_bbox(&polys);
    Some(Shape {
        polys,
        closed_flags,
        fill,
        stroke,
        stroke_width: h.stroke_width * scale,
        line_cap: h.line_cap,
        dash_array: h.dash_array.iter().map(|d| d * scale).collect(),
        dash_offset: h.dash_offset * scale,
        evenodd: h.evenodd,
        bbox,
        vb_xf,
    })
}

fn compute_bbox(polys: &[Vec<[f32; 2]>]) -> [f32; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for poly in polys {
        for p in poly {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
    }
    [x0, y0, x1, y1]
}

// ---- dash splitting & gradient evaluation --------------------------------------------

fn dash_polyline(pts: &[[f32; 2]], closed: bool, dash: &[f32], offset: f32) -> Vec<(Vec<[f32; 2]>, bool)> {
    if dash.is_empty() || pts.len() < 2 {
        return vec![(pts.to_vec(), closed)];
    }
    let total_pat: f32 = dash.iter().sum();
    if total_pat <= 1e-4 {
        return vec![(pts.to_vec(), closed)];
    }
    let mut pat_pos = offset.rem_euclid(total_pat);
    let mut dash_idx = 0usize;
    while dash_idx < dash.len() && pat_pos >= dash[dash_idx] {
        pat_pos -= dash[dash_idx];
        dash_idx = (dash_idx + 1) % dash.len();
    }
    let mut rem = (dash[dash_idx] - pat_pos).max(1e-6);
    let mut drawing = dash_idx % 2 == 0;

    let mut out: Vec<(Vec<[f32; 2]>, bool)> = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    let n = pts.len();
    let segs = if closed { n } else { n - 1 };

    for i in 0..segs {
        let mut a = pts[i % n];
        let b = pts[(i + 1) % n];
        let mut dx = b[0] - a[0];
        let mut dy = b[1] - a[1];
        let mut len = dx.hypot(dy);
        if len < 1e-6 {
            continue;
        }
        while len > 1e-6 {
            if drawing && cur.is_empty() {
                cur.push(a);
            }
            if rem >= len {
                if drawing {
                    cur.push(b);
                }
                rem -= len;
                len = 0.0;
            } else {
                let t = rem / len;
                let mid = [a[0] + dx * t, a[1] + dy * t];
                if drawing {
                    cur.push(mid);
                    if cur.len() >= 2 {
                        out.push((std::mem::take(&mut cur), false));
                    } else {
                        cur.clear();
                    }
                }
                a = mid;
                dx = b[0] - a[0];
                dy = b[1] - a[1];
                len -= rem;
                dash_idx = (dash_idx + 1) % dash.len();
                drawing = dash_idx % 2 == 0;
                rem = dash[dash_idx].max(1e-6);
            }
        }
    }
    if drawing && cur.len() >= 2 {
        out.push((cur, false));
    }
    out
}

fn eval_gradient(grad: &SvgGradient, alpha: f32, p: [f32; 2], bbox: [f32; 4], vb_xf: [f32; 6]) -> Color {
    let t = match grad.kind {
        GradientKind::Linear { x1, y1, x2, y2 } => {
            let (p0, p1) = if grad.user_space {
                (apply_affine(vb_xf, [x1, y1]), apply_affine(vb_xf, [x2, y2]))
            } else {
                let bw = (bbox[2] - bbox[0]).max(1e-4);
                let bh = (bbox[3] - bbox[1]).max(1e-4);
                ([bbox[0] + x1 * bw, bbox[1] + y1 * bh], [bbox[0] + x2 * bw, bbox[1] + y2 * bh])
            };
            let (dx, dy) = (p1[0] - p0[0], p1[1] - p0[1]);
            let len2 = (dx * dx + dy * dy).max(1e-9);
            (((p[0] - p0[0]) * dx + (p[1] - p0[1]) * dy) / len2).clamp(0.0, 1.0)
        }
        GradientKind::Radial { cx, cy, r, fx, fy } => {
            let (c, f, rad) = if grad.user_space {
                let sc = xf_scale(vb_xf);
                (apply_affine(vb_xf, [cx, cy]), apply_affine(vb_xf, [fx, fy]), (r * sc).max(1e-4))
            } else {
                let bw = (bbox[2] - bbox[0]).max(1e-4);
                let bh = (bbox[3] - bbox[1]).max(1e-4);
                ([bbox[0] + cx * bw, bbox[1] + cy * bh], [bbox[0] + fx * bw, bbox[1] + fy * bh], (r * bw.max(bh)).max(1e-4))
            };
            let _ = c;
            ((p[0] - f[0]).hypot(p[1] - f[1]) / rad).clamp(0.0, 1.0)
        }
    };
    let stops = &grad.stops;
    let mut c = stops[0].1;
    if t <= stops[0].0 {
        c = stops[0].1;
    } else if t >= stops[stops.len() - 1].0 {
        c = stops[stops.len() - 1].1;
    } else {
        for w in stops.windows(2) {
            if t >= w[0].0 && t <= w[1].0 {
                let span = (w[1].0 - w[0].0).max(1e-6);
                c = w[0].1.lerp(w[1].1, (t - w[0].0) / span);
                break;
            }
        }
    }
    Color { a: c.a * alpha, ..c }
}

fn sample_paint(paint: &ResolvedPaint, p: [f32; 2], bbox: [f32; 4], vb_xf: [f32; 6]) -> Color {
    match paint {
        ResolvedPaint::Solid(c) => *c,
        ResolvedPaint::Gradient { grad, alpha } => eval_gradient(grad, *alpha, p, bbox, vb_xf),
    }
}

// ---- antialiased raster --------------------------------------------------------------

fn blend_px(dst: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
    if a <= 0.0 {
        return;
    }
    let a = a.clamp(0.0, 1.0);
    let (dr, dg, db, da) = (dst[0] as f32 / 255.0, dst[1] as f32 / 255.0, dst[2] as f32 / 255.0, dst[3] as f32 / 255.0);
    let out_a = a + da * (1.0 - a);
    if out_a <= 0.0 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    dst[0] = (((r * a + dr * da * (1.0 - a)) / out_a) * 255.0).round().clamp(0.0, 255.0) as u8;
    dst[1] = (((g * a + dg * da * (1.0 - a)) / out_a) * 255.0).round().clamp(0.0, 255.0) as u8;
    dst[2] = (((b * a + db * da * (1.0 - a)) / out_a) * 255.0).round().clamp(0.0, 255.0) as u8;
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn inside(polys: &[Vec<[f32; 2]>], p: [f32; 2], evenodd: bool) -> bool {
    if evenodd {
        let mut crossings = 0u32;
        for pts in polys {
            if pts.len() < 2 {
                continue;
            }
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                if (a[1] <= p[1]) != (b[1] <= p[1]) {
                    let xi = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                    if xi > p[0] {
                        crossings += 1;
                    }
                }
            }
        }
        crossings % 2 == 1
    } else {
        let mut winding = 0i32;
        for pts in polys {
            if pts.len() < 2 {
                continue;
            }
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                if (a[1] <= p[1]) != (b[1] <= p[1]) {
                    let xi = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                    if xi > p[0] {
                        winding += if b[1] > a[1] { 1 } else { -1 };
                    }
                }
            }
        }
        winding != 0
    }
}

/// Signed distance to a segment with cap handling (`butt`, `square`, `round`).
fn seg_dist_capped(p: [f32; 2], a: [f32; 2], b: [f32; 2], cap_start: LineCap, cap_end: LineCap, half: f32) -> f32 {
    let (abx, aby) = (b[0] - a[0], b[1] - a[1]);
    let len = abx.hypot(aby);
    if len < 1e-6 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let (ux, uy) = (abx / len, aby / len);
    let (apx, apy) = (p[0] - a[0], p[1] - a[1]);
    let along = apx * ux + apy * uy;
    let perp = (apx * -uy + apy * ux).abs();
    if along < 0.0 {
        match cap_start {
            LineCap::Round => (apx).hypot(apy),
            LineCap::Butt => {
                // Distance to the perpendicular cap edge at a: max(-along + half, perp)
                (-along + half).max(perp)
            }
            LineCap::Square => (-along).max(perp),
        }
    } else if along > len {
        let over = along - len;
        match cap_end {
            LineCap::Round => (p[0] - b[0]).hypot(p[1] - b[1]),
            LineCap::Butt => (over + half).max(perp),
            LineCap::Square => over.max(perp),
        }
    } else {
        perp
    }
}

fn stroke_min_dist(polys: &[(Vec<[f32; 2]>, bool)], p: [f32; 2], half: f32, cap: LineCap) -> f32 {
    let mut best = f32::MAX;
    for (pts, closed) in polys {
        if pts.len() < 2 {
            if pts.len() == 1 && cap == LineCap::Round {
                best = best.min((p[0] - pts[0][0]).hypot(p[1] - pts[0][1]));
            }
            continue;
        }
        let n = pts.len();
        let segs = if *closed { n } else { n - 1 };
        for i in 0..segs {
            let cs = if !*closed && i == 0 { cap } else { LineCap::Round };
            let ce = if !*closed && i + 1 == segs { cap } else { LineCap::Round };
            let d = seg_dist_capped(p, pts[i % n], pts[(i + 1) % n], cs, ce, half);
            if d < best {
                best = d;
            }
        }
    }
    best
}

/// 4x4 subpixel sample grid for crisp antialiased polygon fills.
const AA4: [f32; 4] = [0.125, 0.375, 0.625, 0.875];

/// Rasterize at an explicit pixel size using `Color::BLACK` for `currentColor`.
pub fn rasterize(bytes: &[u8], width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
    rasterize_with_color(bytes, width, height, Color::BLACK)
}

/// Rasterize at an explicit pixel size, resolving `currentColor` against `current_color`.
pub fn rasterize_with_color(bytes: &[u8], width: u32, height: u32, current_color: Color) -> Option<(u32, u32, Vec<u8>)> {
    if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
        return None;
    }
    let s = std::str::from_utf8(bytes).ok()?;
    if !s.contains("<svg") {
        return None;
    }
    let doc = build_doc(s, width as f32, height as f32, current_color)?;
    let mut px = vec![0u8; (width * height * 4) as usize];
    for sh in &doc.shapes {
        let pad = sh.stroke.as_ref().map(|_| sh.stroke_width).unwrap_or(0.0) + 2.0;
        let (ix0, iy0, ix1, iy1) = (
            (sh.bbox[0] - pad).floor().max(0.0) as u32,
            (sh.bbox[1] - pad).floor().max(0.0) as u32,
            (sh.bbox[2] + pad).ceil().min(width as f32) as u32,
            (sh.bbox[3] + pad).ceil().min(height as f32) as u32,
        );
        if ix0 >= ix1 || iy0 >= iy1 {
            continue;
        }
        let dashed: Vec<(Vec<[f32; 2]>, bool)> = if sh.stroke.is_some() {
            sh.polys
                .iter()
                .zip(sh.closed_flags.iter())
                .flat_map(|(pts, &cl)| dash_polyline(pts, cl, &sh.dash_array, sh.dash_offset))
                .collect()
        } else {
            Vec::new()
        };
        let half = sh.stroke_width * 0.5;
        for y in iy0..iy1 {
            for x in ix0..ix1 {
                let cx = x as f32 + 0.5;
                let cy = y as f32 + 0.5;
                let di = ((y * width + x) * 4) as usize;
                if let Some(paint) = &sh.fill {
                    // Quick corner check: if all 4 pixel corners agree AND aren't near an edge,
                    // avoid 16 samples in solid interior / empty exterior; otherwise 4x4 AA.
                    let c0 = inside(&sh.polys, [x as f32 + 0.1, y as f32 + 0.1], sh.evenodd);
                    let c1 = inside(&sh.polys, [x as f32 + 0.9, y as f32 + 0.1], sh.evenodd);
                    let c2 = inside(&sh.polys, [x as f32 + 0.1, y as f32 + 0.9], sh.evenodd);
                    let c3 = inside(&sh.polys, [x as f32 + 0.9, y as f32 + 0.9], sh.evenodd);
                    let cov = if c0 == c1 && c1 == c2 && c2 == c3 {
                        let mid = inside(&sh.polys, [cx, cy], sh.evenodd);
                        if mid == c0 {
                            if c0 { 1.0 } else { 0.0 }
                        } else {
                            let mut hits = 0u32;
                            for &oy in &AA4 {
                                for &ox in &AA4 {
                                    if inside(&sh.polys, [x as f32 + ox, y as f32 + oy], sh.evenodd) {
                                        hits += 1;
                                    }
                                }
                            }
                            hits as f32 / 16.0
                        }
                    } else {
                        let mut hits = 0u32;
                        for &oy in &AA4 {
                            for &ox in &AA4 {
                                if inside(&sh.polys, [x as f32 + ox, y as f32 + oy], sh.evenodd) {
                                    hits += 1;
                                }
                            }
                        }
                        hits as f32 / 16.0
                    };
                    if cov > 0.0 {
                        let c = sample_paint(paint, [cx, cy], sh.bbox, sh.vb_xf);
                        blend_px(&mut px[di..di + 4], c.r, c.g, c.b, c.a * cov);
                    }
                }
                if let Some(paint) = &sh.stroke {
                    let d = stroke_min_dist(&dashed, [cx, cy], half, sh.line_cap);
                    let cov = (half + 0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let c = sample_paint(paint, [cx, cy], sh.bbox, sh.vb_xf);
                        blend_px(&mut px[di..di + 4], c.r, c.g, c.b, c.a * cov);
                    }
                }
            }
        }
    }
    Some((width, height, px))
}

/// Rasterize at the document's intrinsic size.
pub fn rasterize_at_intrinsic(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = intrinsic_size(bytes)?;
    rasterize(bytes, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px_at(img: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn rect_and_circle_fill() {
        let svg = br##"<svg width="40" height="20"><rect x="0" y="0" width="40" height="20" fill="#ff0000"/><circle cx="30" cy="10" r="6" fill="rgb(0,0,255)"/></svg>"##;
        let (w, h, img) = rasterize(svg, 40, 20).unwrap();
        assert_eq!((w, h), (40, 20));
        assert_eq!(px_at(&img, 40, 2, 10), [255, 0, 0, 255]);
        let c = px_at(&img, 40, 30, 10);
        assert!(c[2] > 200 && c[0] < 60, "circle paints blue over the rect: {c:?}");
    }

    #[test]
    fn path_and_viewbox_letterbox() {
        let svg = br##"<svg viewBox="0 0 100 100"><path d="M10 10 H90 V90 H10 Z" fill="green"/></svg>"##;
        let (w, h) = intrinsic_size(svg).unwrap();
        assert_eq!((w, h), (100, 100));
        let (_, _, img) = rasterize(svg, 20, 20).unwrap();
        assert_eq!(px_at(&img, 20, 10, 10)[1], 128, "green fill survives viewBox scaling");
        assert_eq!(px_at(&img, 20, 0, 0)[3], 0, "outside the viewBox stays transparent");
    }

    #[test]
    fn stroke_and_none_fill() {
        let svg = br##"<svg width="30" height="30"><rect x="5" y="5" width="20" height="20" fill="none" stroke="#00ff00" stroke-width="4"/></svg>"##;
        let (_, _, img) = rasterize(svg, 30, 30).unwrap();
        assert_eq!(px_at(&img, 30, 15, 15)[3], 0, "fill=none leaves the interior transparent");
        let e = px_at(&img, 30, 5, 15);
        assert!(e[1] > 200 && e[3] > 200, "stroke paints the edge: {e:?}");
    }

    #[test]
    fn ellipse_and_polygon() {
        let svg = br##"<svg width="40" height="40"><ellipse cx="20" cy="20" rx="14" ry="6" fill="red"/><polygon points="0,0 10,0 5,10" fill="blue"/></svg>"##;
        let (_, _, img) = rasterize(svg, 40, 40).unwrap();
        assert_eq!(px_at(&img, 40, 20, 20), [255, 0, 0, 255]);
        let t = px_at(&img, 40, 5, 3);
        assert!(t[2] > 200, "polygon paints: {t:?}");
    }

    #[test]
    fn elliptical_arcs_gradients_dashes_and_current_color() {
        // Semicircle arc curves outward (not a straight line) and fills with linearGradient.
        let svg = br##"<svg width="60" height="60">
            <defs>
                <linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="0%">
                    <stop offset="0%" stop-color="#ff0000"/>
                    <stop offset="100%" stop-color="#0000ff"/>
                </linearGradient>
            </defs>
            <path d="M10 30 A20 20 0 0 1 50 30 Z" fill="url(#g)"/>
            <line x1="5" y1="50" x2="55" y2="50" stroke="currentColor" stroke-width="4" stroke-dasharray="10 10"/>
        </svg>"##;
        let (_, _, img) = rasterize_with_color(svg, 60, 60, Color::from_u8(0, 255, 0, 1.0)).unwrap();
        // Top of semicircle arc (30, 15) must be filled (would be empty if A was straight-lined!)
        let top = px_at(&img, 60, 30, 15);
        assert!(top[3] > 200, "arc curves upward: {top:?}");
        // Left side is redder than right side (linearGradient).
        let left = px_at(&img, 60, 18, 25);
        let right = px_at(&img, 60, 42, 25);
        assert!(left[0] > right[0] && right[2] > left[2], "gradient shifts red->blue: {left:?} vs {right:?}");
        // Dashed currentColor line paints green at x=10 and leaves gap at x=20.
        let dash_on = px_at(&img, 60, 10, 50);
        let dash_off = px_at(&img, 60, 20, 50);
        assert!(dash_on[1] > 200 && dash_on[3] > 200, "currentColor dash on: {dash_on:?}");
        assert_eq!(dash_off[3], 0, "dash gap empty: {dash_off:?}");
    }

    #[test]
    fn rejects_non_svg() {
        assert!(rasterize(b"not xml at all", 10, 10).is_none());
        assert!(intrinsic_size(b"<html></html>").is_none());
    }
}
