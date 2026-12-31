//! Application shaders applied to elements (`rendrix.gfx.createShader`).
//!
//! An [`EffectProgram`] is one compiled WGSL fragment function; an [`Effect`] is a program with
//! its own uniforms and textures, attached to an element. The element's layer is drawn into a
//! texture as usual, the effect maps that texture to another of the same size, and the result is
//! composited in its place, so opacity, filters, masks and blending apply to what it returns.
//!
//! Shaders can sample their own DOM content (`sampleContent(uv)`), the live framebuffer behind
//! the element (`sampleBackdrop(uv)`), a pre-blurred Dual-Kawase frosted backdrop
//! (`sampleBackdropBlur(uv)`), and read GPU-tracked pointer state (`in.pointer`,
//! `in.pointerPressed`, `in.pointerInside`), per-corner border radii (`in.radii`), and CSS
//! `corner-shape` (`in.cornerShape`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Textures one effect may bind besides its content and backdrop textures.
pub const MAX_TEXTURES: usize = 8;

/// Appended to the application's code, so line numbers in its errors are its own.
const SUPPORT: &str = r#"
struct EffectInput {
    uv: vec2<f32>,
    position: vec2<f32>,
    size: vec2<f32>,
    time: f32,
    scale: f32,
    pointer: vec2<f32>,
    pointerPressed: f32,
    pointerInside: f32,
    radii: vec4<f32>,
    cornerShape: f32,
}
struct RxFrame {
    fwd: vec4<f32>,
    inv: vec4<f32>,
    origin: vec4<f32>,
    bounds: vec4<f32>,   // xy = size (logical px), z = margin, w = corner_shape - 1.0
    time: vec4<f32>,     // x = time, y = scale, z = pointer_pressed, w = pointer_inside
    radii: vec4<f32>,    // TL, TR, BR, BL in logical px
    pointer: vec4<f32>,  // xy = normalized box uv, zw = logical px
    backdrop: vec4<f32>, // xy = layer origin in screen device px, zw = backdrop size in device px
}
@group(0) @binding(0) var<uniform> rx_frame: RxFrame;
@group(0) @binding(1) var rx_content: texture_2d<f32>;
@group(0) @binding(2) var linearSampler: sampler;
@group(0) @binding(3) var rx_backdrop: texture_2d<f32>;
@group(0) @binding(4) var rx_backdrop_blur: texture_2d<f32>;

fn sdfBox(p: vec2<f32>, halfSize: vec2<f32>, radii: vec4<f32>, cornerShape: f32) -> f32 {
    var rr: f32;
    if (p.x < 0.0) {
        if (p.y < 0.0) { rr = radii.x; } else { rr = radii.w; }
    } else {
        if (p.y < 0.0) { rr = radii.y; } else { rr = radii.z; }
    }
    rr = min(rr, min(halfSize.x, halfSize.y));
    let q = abs(p) - halfSize + vec2<f32>(rr);
    let k_off = cornerShape - 1.0;
    if (rr <= 1e-4 || abs(k_off) < 1e-3) {
        return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rr;
    }
    if (q.x <= 0.0 || q.y <= 0.0) {
        return max(q.x, q.y) - rr;
    }
    if (cornerShape >= 50.0) {
        return max(q.x, q.y) - rr;
    }
    if (cornerShape <= -50.0) {
        return min(q.x, q.y);
    }
    let u = q / rr;
    if (cornerShape >= 0.0) {
        let exp_p = pow(2.0, clamp(cornerShape, 0.0, 6.0));
        let lp = pow(pow(u.x, exp_p) + pow(u.y, exp_p), 1.0 / exp_p);
        let gx = pow(max(u.x, 1e-5), exp_p - 1.0);
        let gy = pow(max(u.y, 1e-5), exp_p - 1.0);
        let grad = max(length(vec2<f32>(gx, gy)) * pow(max(lp, 1e-5), 1.0 - exp_p), 0.5);
        return (lp - 1.0) * rr / grad;
    } else {
        let exp_p = pow(2.0, clamp(-cornerShape, 0.0, 6.0));
        let v = max(vec2<f32>(1.0) - u, vec2<f32>(0.0));
        let lp = pow(pow(v.x, exp_p) + pow(v.y, exp_p), 1.0 / exp_p);
        let gx = pow(max(v.x, 1e-5), exp_p - 1.0);
        let gy = pow(max(v.y, 1e-5), exp_p - 1.0);
        let grad = max(length(vec2<f32>(gx, gy)) * pow(max(lp, 1e-5), 1.0 - exp_p), 0.5);
        return (1.0 - lp) * rr / grad;
    }
}

fn sampleContent(uv: vec2<f32>) -> vec4<f32> {
    let p = uv * rx_frame.bounds.xy;
    let at = vec2<f32>(dot(rx_frame.fwd.xz, p), dot(rx_frame.fwd.yw, p)) + rx_frame.origin.xy;
    return textureSampleLevel(rx_content, linearSampler, at / rx_frame.origin.zw, 0.0);
}

fn rx_backdrop_uv(uv: vec2<f32>) -> vec2<f32> {
    let p = uv * rx_frame.bounds.xy;
    let at_layer = vec2<f32>(dot(rx_frame.fwd.xz, p), dot(rx_frame.fwd.yw, p)) + rx_frame.origin.xy;
    let at_screen = at_layer + rx_frame.backdrop.xy;
    return clamp(at_screen / max(rx_frame.backdrop.zw, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
}

fn sampleBackdrop(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(rx_backdrop, linearSampler, rx_backdrop_uv(uv), 0.0);
}

fn sampleBackdropBlur(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(rx_backdrop_blur, linearSampler, rx_backdrop_uv(uv), 0.0);
}

@vertex
fn rx_vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(i & 2u) * 2.0, 0.0, 1.0);
}
@fragment
fn rx_fragment(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let d = at.xy - rx_frame.origin.xy;
    let p = vec2<f32>(dot(rx_frame.inv.xz, d), dot(rx_frame.inv.yw, d));
    let size = rx_frame.bounds.xy;
    let margin = rx_frame.bounds.z;
    let k = 1.0 + rx_frame.bounds.w;
    let extent = size * 0.5 + vec2<f32>(margin);
    let radii = rx_frame.radii + vec4<f32>(margin);
    let edge = sdfBox(p - size * 0.5, extent, radii, k) * rx_frame.time.y;
    let c = effect(EffectInput(
        p / max(size, vec2<f32>(1e-4)),
        p,
        size,
        rx_frame.time.x,
        rx_frame.time.y,
        rx_frame.pointer.xy,
        rx_frame.time.z,
        rx_frame.time.w,
        rx_frame.radii,
        k,
    ));
    return clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)) * clamp(0.5 - edge, 0.0, 1.0);
}
"#;

/// Uniforms of one effect pass, laid out as `RxFrame` (128 bytes).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Frame {
    /// Box-local logical pixels to layer texels, and back.
    pub fwd: [f32; 4],
    pub inv: [f32; 4],
    /// Box origin in the layer texture, and the texture's size.
    pub origin: [f32; 4],
    /// Box size (xy), margin (z), corner_shape - 1.0 (w).
    pub bounds: [f32; 4],
    /// Seconds since the effect was attached, device pixels per logical pixel, pointer pressed, pointer inside.
    pub time: [f32; 4],
    /// Per-corner border radii [TL, TR, BR, BL] in logical px.
    pub radii: [f32; 4],
    /// Pointer in normalized box UV (xy), and box-local logical px (zw).
    pub pointer: [f32; 4],
    /// Layer origin in screen device px (xy), backdrop texture size in device px (zw).
    pub backdrop: [f32; 4],
}

/// Capabilities automatically detected from an effect's WGSL source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectCaps {
    pub reads_backdrop: bool,
    pub reads_backdrop_blur: bool,
    pub reads_pointer: bool,
}

/// Detect which optional host inputs (live backdrop, blurred backdrop, pointer) a WGSL effect uses.
pub fn detect_caps(code: &str) -> EffectCaps {
    let reads_backdrop_blur = code.contains("sampleBackdropBlur");
    let reads_backdrop = reads_backdrop_blur || code.contains("sampleBackdrop");
    let reads_pointer = code.contains(".pointer");
    EffectCaps { reads_backdrop, reads_backdrop_blur, reads_pointer }
}

/// The module to compile for `code`: the application's source followed by the support code and
/// the declarations of its uniforms (`fields`, WGSL struct members) and textures.
pub fn source(code: &str, fields: &[(String, String)], textures: &[String]) -> Result<String, String> {
    let name = |s: &str| !s.is_empty() && !s.starts_with("rx_") && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit());
    let ty = |s: &str| matches!(s, "f32" | "vec2f" | "vec3f" | "vec4f" | "mat4x4f");
    if let Some(bad) = fields.iter().map(|f| &f.0).chain(textures).find(|n| !name(n)) {
        return Err(format!("'{bad}' is not usable as a WGSL name"));
    }
    if textures.len() > MAX_TEXTURES {
        return Err(format!("an effect can use at most {MAX_TEXTURES} textures"));
    }
    let mut out = format!("{code}\n{SUPPORT}");
    if !fields.is_empty() {
        out.push_str("struct Uniforms {\n");
        for (n, t) in fields {
            if !ty(t) {
                return Err(format!("'{t}' is not a uniform type"));
            }
            out.push_str(&format!("    {n}: {t},\n"));
        }
        out.push_str("}\n@group(0) @binding(5) var<uniform> u: Uniforms;\n");
    }
    for (i, n) in textures.iter().enumerate() {
        out.push_str(&format!("@group(0) @binding({}) var {n}: texture_2d<f32>;\n", 6 + i));
    }
    Ok(out)
}

pub struct EffectProgram {
    device: wgpu::Device,
    module: wgpu::ShaderModule,
    bind_layout: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    pipelines: Mutex<HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>>,
    pub uniform_bytes: u32,
    pub textures: usize,
    pub caps: EffectCaps,
}

impl EffectProgram {
    /// `module` must have been compiled from [`source`] with the same uniforms and textures.
    /// Creates the first pipeline, so an error scope around the call sees every mistake.
    pub fn new(device: &wgpu::Device, module: wgpu::ShaderModule, uniform_bytes: u32, textures: usize) -> EffectProgram {
        Self::with_caps(device, module, uniform_bytes, textures, EffectCaps::default())
    }

    /// Like [`EffectProgram::new`], recording the detected backdrop/pointer capabilities.
    pub fn with_caps(device: &wgpu::Device, module: wgpu::ShaderModule, uniform_bytes: u32, textures: usize, caps: EffectCaps) -> EffectProgram {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None };
        let uniform = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
        let texture = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let mut entries = vec![
            entry(0, uniform),
            entry(1, texture),
            entry(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            entry(3, texture),
            entry(4, texture),
        ];
        if uniform_bytes > 0 {
            entries.push(entry(5, uniform));
        }
        entries.extend((0..textures as u32).map(|i| entry(6 + i, texture)));
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rendrix effect"), entries: &entries });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rendrix effect"), bind_group_layouts: &[&bind_layout], push_constant_ranges: &[] });
        let program = EffectProgram { device: device.clone(), module, bind_layout, layout, pipelines: Mutex::default(), uniform_bytes, textures, caps };
        program.pipeline(wgpu::TextureFormat::Rgba8Unorm);
        program
    }

    fn pipeline(&self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        lock(&self.pipelines)
            .entry(format)
            .or_insert_with(|| {
                self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rendrix effect"),
                    layout: Some(&self.layout),
                    vertex: wgpu::VertexState { module: &self.module, entry_point: Some("rx_vertex"), compilation_options: Default::default(), buffers: &[] },
                    fragment: Some(wgpu::FragmentState {
                        module: &self.module,
                        entry_point: Some("rx_fragment"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview: None,
                    cache: None,
                })
            })
            .clone()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A program attached to an element.
pub struct Effect {
    program: Arc<EffectProgram>,
    uniforms: Option<wgpu::Buffer>,
    textures: Mutex<Vec<wgpu::TextureView>>,
    /// Bumped when uniforms or textures change.
    revision: AtomicU64,
    started: Mutex<Option<f64>>,
    time: AtomicU32,
    /// Redraw every frame while the element is on screen.
    pub animate: bool,
    /// Logical pixels around the element's box that the effect may also draw on.
    pub margin: f32,
    /// Blur radius (CSS px) used to pre-filter `rx_backdrop_blur` for `sampleBackdropBlur(uv)`.
    pub backdrop_blur: f32,
}

impl std::fmt::Debug for Effect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Effect(revision {})", self.revision())
    }
}

/// Effects are the same when they are one object.
impl PartialEq for Effect {
    fn eq(&self, other: &Effect) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Effect {
    pub fn new(program: Arc<EffectProgram>, queue: &wgpu::Queue, uniforms: &[u8], textures: Vec<wgpu::TextureView>, animate: bool, margin: f32) -> Result<Effect, String> {
        let default_blur = if program.caps.reads_backdrop_blur { 14.0 } else { 0.0 };
        Self::new_with_blur(program, queue, uniforms, textures, animate, margin, default_blur)
    }

    pub fn new_with_blur(program: Arc<EffectProgram>, queue: &wgpu::Queue, uniforms: &[u8], textures: Vec<wgpu::TextureView>, animate: bool, margin: f32, backdrop_blur: f32) -> Result<Effect, String> {
        let buffer = (program.uniform_bytes > 0).then(|| {
            program.device.create_buffer(&wgpu::BufferDescriptor { label: Some("rendrix effect uniforms"), size: program.uniform_bytes as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
        });
        let margin = if margin.is_finite() { margin.clamp(0.0, 512.0) } else { 0.0 };
        let backdrop_blur = if backdrop_blur.is_finite() { backdrop_blur.clamp(0.0, 128.0) } else { 0.0 };
        let e = Effect { program, uniforms: buffer, textures: Mutex::default(), revision: AtomicU64::new(0), started: Mutex::new(None), time: AtomicU32::new(0), animate, margin, backdrop_blur };
        e.set_uniforms(queue, uniforms)?;
        e.set_textures(textures)?;
        Ok(e)
    }

    pub fn reads_backdrop(&self) -> bool {
        self.program.caps.reads_backdrop || self.backdrop_blur > 0.0
    }

    pub fn reads_backdrop_blur(&self) -> bool {
        self.program.caps.reads_backdrop_blur || self.backdrop_blur > 0.0
    }

    pub fn reads_pointer(&self) -> bool {
        self.program.caps.reads_pointer
    }

    pub fn set_uniforms(&self, queue: &wgpu::Queue, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != self.program.uniform_bytes as usize {
            return Err(format!("expected {} bytes of uniforms, got {}", self.program.uniform_bytes, bytes.len()));
        }
        if let Some(b) = &self.uniforms {
            queue.write_buffer(b, 0, bytes);
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn set_textures(&self, views: Vec<wgpu::TextureView>) -> Result<(), String> {
        if views.len() != self.program.textures {
            return Err(format!("expected {} textures, got {}", self.program.textures, views.len()));
        }
        *lock(&self.textures) = views;
        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// The element is being painted at `now` seconds; `time` counts from the first call.
    pub fn tick(&self, now: f64) {
        let start = *lock(&self.started).get_or_insert(now);
        self.time.store(((now - start) as f32).to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn time(&self) -> f32 {
        f32::from_bits(self.time.load(Ordering::Relaxed))
    }

    /// Record the pass that turns `content` (+ optional live & frosted backdrop) into `target`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &self,
        enc: &mut wgpu::CommandEncoder,
        format: wgpu::TextureFormat,
        frame: &wgpu::Buffer,
        content: &wgpu::TextureView,
        backdrop: &wgpu::TextureView,
        backdrop_blur: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        target: &wgpu::TextureView,
    ) {
        let p = &self.program;
        let pipeline = p.pipeline(format);
        let textures = lock(&self.textures);
        let mut entries = vec![
            wgpu::BindGroupEntry { binding: 0, resource: frame.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(content) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(backdrop) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(backdrop_blur) },
        ];
        if let Some(b) = &self.uniforms {
            entries.push(wgpu::BindGroupEntry { binding: 5, resource: b.as_entire_binding() });
        }
        entries.extend(textures.iter().enumerate().map(|(i, v)| wgpu::BindGroupEntry { binding: 6 + i as u32, resource: wgpu::BindingResource::TextureView(v) }));
        let bind = p.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rendrix effect"), layout: &p.bind_layout, entries: &entries });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rendrix effect pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_smuggle_code_into_the_module() {
        let f = |n: &str, t: &str| source("", &[(n.into(), t.into())], &[]);
        assert!(f("speed", "f32").unwrap().contains("speed: f32"));
        assert!(f("a: f32 }", "f32").is_err());
        assert!(f("rx_frame", "f32").is_err());
        assert!(f("a", "array<f32, 9>").is_err());
        assert!(source("", &[], &["1st".into()]).is_err());
        assert!(source("", &[], &vec!["t".into(); 9]).is_err());
    }

    #[test]
    fn detects_backdrop_and_pointer_capabilities() {
        let c1 = detect_caps("fn effect(in: EffectInput) -> vec4f { return sampleContent(in.uv); }");
        assert!(!c1.reads_backdrop && !c1.reads_backdrop_blur && !c1.reads_pointer);
        let c2 = detect_caps("fn effect(in: EffectInput) -> vec4f { return sampleBackdropBlur(in.uv) + vec4f(in.pointer, 0.0, 0.0); }");
        assert!(c2.reads_backdrop && c2.reads_backdrop_blur && c2.reads_pointer);
    }
}
