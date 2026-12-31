//! The built-in element shaders. Each is a WGSL file next to this one plus the uniforms an
//! application may set; `shaders.rs` compiles and attaches them.

use Default_::{Color, Num};

/// A uniform's default value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Default_ {
    Num(f32),
    /// Any CSS colour.
    Color(&'static str),
}

pub struct Preset {
    pub name: &'static str,
    pub code: &'static str,
    /// Repaint every frame (the shader reads `in.time`).
    pub animate: bool,
    /// Logical pixels the shader may draw outside the element's box.
    pub margin: f32,
    /// Blur radius behind `sampleBackdropBlur`.
    pub backdrop_blur: f32,
    pub uniforms: &'static [(&'static str, Default_)],
}

pub const PRESETS: &[Preset] = &[
    // Optical Apple-style Liquid Glass: superellipse bevel refraction, RGB chromatic dispersion, Dual-Kawase frosted interior, Fresnel edge specular, and live GPU pointer caustics.
    Preset { name: "liquidGlass", code: include_str!("presets/liquid_glass.wgsl"), animate: false, margin: 0.0, backdrop_blur: 18.0, uniforms: &[("tint", Color("rgba(255, 255, 255, 0.10)")), ("accent", Color("rgba(180, 225, 255, 1.0)")), ("refraction", Num(18.0)), ("dispersion", Num(4.5)), ("bevel", Num(26.0)), ("vibrancy", Num(1.35)), ("specular", Num(1.0)), ("pointerRadius", Num(150.0))] },
    // Iridescent prismatic titanium/foil sheen reactive to GPU-tracked pointer position.
    Preset { name: "holographic", code: include_str!("presets/holographic.wgsl"), animate: true, margin: 0.0, backdrop_blur: 14.0, uniforms: &[("intensity", Num(0.55)), ("speed", Num(0.45)), ("scale", Num(2.4)), ("sparkle", Num(0.22))] },
    // Cursor-tracked radial spotlight with illuminated superellipse glass border (Linear/Raycast style).
    Preset { name: "spotlight", code: include_str!("presets/spotlight.wgsl"), animate: false, margin: 0.0, backdrop_blur: 14.0, uniforms: &[("color", Color("rgba(110, 175, 255, 1.0)")), ("radius", Num(220.0)), ("intensity", Num(0.26)), ("borderBoost", Num(0.85))] },
    // Flowing animated domain-warped aurora borealis ribbons behind element content.
    Preset { name: "aurora", code: include_str!("presets/aurora.wgsl"), animate: true, margin: 0.0, backdrop_blur: 14.0, uniforms: &[("colorA", Color("#0b1026")), ("colorB", Color("#16d6a8")), ("colorC", Color("#6e56ff")), ("speed", Num(0.45)), ("intensity", Num(0.85))] },
    // Smooth animated 4-point organic mesh gradient with subtle film-grain anti-banding.
    Preset { name: "meshGradient", code: include_str!("presets/mesh_gradient.wgsl"), animate: true, margin: 0.0, backdrop_blur: 14.0, uniforms: &[("color1", Color("#1a1040")), ("color2", Color("#4f46e5")), ("color3", Color("#06b6d4")), ("color4", Color("#ec4899")), ("speed", Num(0.35)), ("grain", Num(0.025))] },
    // Interactive chromatic ripple distorting backdrop & content from the live pointer position.
    Preset { name: "chromaticRipple", code: include_str!("presets/chromatic_ripple.wgsl"), animate: true, margin: 0.0, backdrop_blur: 14.0, uniforms: &[("amplitude", Num(0.012)), ("frequency", Num(26.0)), ("speed", Num(4.5)), ("aberration", Num(0.004))] },
    // Multi-ring HDR emissive neon bloom that bleeds outside the element border box.
    Preset { name: "neonBloom", code: include_str!("presets/neon_bloom.wgsl"), animate: false, margin: 20.0, backdrop_blur: 14.0, uniforms: &[("color", Color("#38bdf8")), ("intensity", Num(1.15)), ("spread", Num(10.0))] },
    // Retro barrel-curved CRT display with phosphor scanlines, RGB aberration, and vignette.
    Preset { name: "crt", code: include_str!("presets/crt.wgsl"), animate: true, margin: 0.0, backdrop_blur: 14.0, uniforms: &[("curvature", Num(0.14)), ("scanline", Num(0.18)), ("aberration", Num(0.0025)), ("vignette", Num(0.28))] },
];

pub fn find(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}
