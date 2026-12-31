//! Application shaders applied to elements (`rendrix.gfx.createShader`).
//!
//! An [`EffectProgram`] is one compiled WGSL fragment function; an [`Effect`] is a program with
//! its own uniforms and textures, attached to an element. The element's layer is drawn into a
//! texture as usual, the effect maps that texture to another of the same size, and the result is
//! composited in its place, so opacity, filters, masks and blending apply to what it returns.
//!
//! A program sees its layer's pixels, its uniforms and its textures, and nothing else: the
//! pipeline layout is fixed here, so a shader that uses any other binding does not compile.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Textures one effect may bind besides its content.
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
    pointerUv: vec2<f32>,
    pointerDown: f32,
    scroll: vec2<f32>,
    // 1 while the pointer is over the element's box.
    pointerInside: f32,
    // Corner radii in logical px (tl, tr, br, bl) and the superellipse parameter of `corner-shape`.
    radii: vec4<f32>,
    cornerShape: f32,
}
struct RxFrame {
    fwd: vec4<f32>,
    inv: vec4<f32>,
    origin: vec4<f32>,
    bounds: vec4<f32>,
    time: vec4<f32>,
    pointer: vec4<f32>,
    backdrop: vec4<f32>,
    radii: vec4<f32>,
}
@group(0) @binding(0) var<uniform> rx_frame: RxFrame;
@group(0) @binding(1) var rx_content: texture_2d<f32>;
@group(0) @binding(2) var linearSampler: sampler;
@group(0) @binding(3) var rx_backdrop: texture_2d<f32>;
@group(0) @binding(4) var rx_backdrop_blur: texture_2d<f32>;
// Signed distance to the element's border box; `p` is relative to its centre.
fn sdfBox(p: vec2<f32>, halfSize: vec2<f32>, radii: vec4<f32>, cornerShape: f32) -> f32 {
    let side = select(vec2<f32>(radii.x, radii.w), vec2<f32>(radii.y, radii.z), p.x >= 0.0);
    let r = min(select(side.x, side.y, p.y >= 0.0), min(halfSize.x, halfSize.y));
    return corner_distance(abs(p) - halfSize + vec2<f32>(r), r, cornerShape);
}
fn sampleContent(uv: vec2<f32>) -> vec4<f32> {
    let p = uv * rx_frame.bounds.xy;
    let at = vec2<f32>(dot(rx_frame.fwd.xz, p), dot(rx_frame.fwd.yw, p)) + rx_frame.origin.xy;
    return textureSampleLevel(rx_content, linearSampler, at / rx_frame.origin.zw, 0.0);
}
fn rx_backdrop_uv(uv: vec2<f32>) -> vec2<f32> {
    let p = uv * rx_frame.bounds.xy;
    let layer_px = vec2<f32>(dot(rx_frame.fwd.xz, p), dot(rx_frame.fwd.yw, p)) + rx_frame.origin.xy;
    return (layer_px + rx_frame.backdrop.xy) / max(rx_frame.backdrop.zw, vec2<f32>(1.0));
}
fn sampleBackdrop(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(rx_backdrop, linearSampler, rx_backdrop_uv(uv), 0.0);
}
// The backdrop under a wide blur (`backdropBlur` logical px).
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
    let extent = size * 0.5 + rx_frame.bounds.z;
    let edge = sdfBox(p - size * 0.5, extent, rx_frame.radii, rx_frame.bounds.w) * rx_frame.time.y;
    let rx_ptr = rx_frame.pointer.xy;
    let rx_ptr_uv = select(vec2<f32>(-1e6, -1e6), rx_ptr / max(size, vec2<f32>(1.0)), rx_ptr.x > -1e5);
    let rx_in = select(0.0, 1.0, all(rx_ptr >= vec2<f32>(0.0)) && all(rx_ptr <= size));
    let c = effect(EffectInput(p / size, p, size, rx_frame.time.x, rx_frame.time.y, rx_ptr, rx_ptr_uv, rx_frame.time.z, rx_frame.pointer.zw, rx_in, rx_frame.radii, rx_frame.bounds.w));
    return clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)) * clamp(0.5 - edge, 0.0, 1.0);
}
"#;

/// Uniforms of one effect pass, laid out as `RxFrame`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Frame {
    /// Box-local logical pixels to layer texels, and back.
    pub fwd: [f32; 4],
    pub inv: [f32; 4],
    /// Box origin in the layer texture, and the texture's size.
    pub origin: [f32; 4],
    /// Box size, margin, corner-shape.
    pub bounds: [f32; 4],
    /// Seconds since the effect was attached, device pixels per logical pixel, pointerDown (0/1), reserved.
    pub time: [f32; 4],
    /// Box-local pointer logical px (xy), viewport scroll logical px (zw).
    pub pointer: [f32; 4],
    /// Layer origin in the screen backdrop texture (xy), and the backdrop texture's size (zw).
    pub backdrop: [f32; 4],
    /// Corner radii in logical px: tl, tr, br, bl.
    pub radii: [f32; 4],
}

/// What an effect's code reads besides its element, found by the names it uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    pub backdrop: bool,
    pub backdrop_blur: bool,
    pub pointer: bool,
}

impl Reads {
    pub fn of(code: &str) -> Reads {
        let backdrop_blur = code.contains("sampleBackdropBlur");
        Reads { backdrop: code.contains("sampleBackdrop"), backdrop_blur, pointer: code.contains(".pointer") }
    }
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
    let mut out = format!("{code}\n{}{SUPPORT}", include_str!("corner.wgsl"));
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
    pub reads: Reads,
}

impl EffectProgram {
    /// `module` must have been compiled from [`source`] with the same uniforms and textures.
    /// Creates the first pipeline, so an error scope around the call sees every mistake.
    pub fn new(device: &wgpu::Device, module: wgpu::ShaderModule, uniform_bytes: u32, textures: usize) -> EffectProgram {
        Self::with_reads(device, module, uniform_bytes, textures, Reads::default())
    }

    pub fn with_reads(device: &wgpu::Device, module: wgpu::ShaderModule, uniform_bytes: u32, textures: usize, reads: Reads) -> EffectProgram {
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
        let program = EffectProgram { device: device.clone(), module, bind_layout, layout, pipelines: Mutex::default(), uniform_bytes, textures, reads };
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
    /// Blur of `sampleBackdropBlur`, in logical pixels.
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
        Self::with_backdrop_blur(program, queue, uniforms, textures, animate, margin, 14.0)
    }

    pub fn with_backdrop_blur(program: Arc<EffectProgram>, queue: &wgpu::Queue, uniforms: &[u8], textures: Vec<wgpu::TextureView>, animate: bool, margin: f32, backdrop_blur: f32) -> Result<Effect, String> {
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

    pub fn reads_backdrop(&self) -> bool {
        self.program.reads.backdrop
    }

    pub fn reads_pointer(&self) -> bool {
        self.program.reads.pointer
    }

    pub fn reads_backdrop_blur(&self) -> bool {
        self.program.reads.backdrop_blur
    }

    /// Record the pass that turns `content` into `target`, both of `format`.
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
    fn code_tells_what_it_reads() {
        assert_eq!(Reads::of("fn effect(in: EffectInput) -> vec4f { return sampleContent(in.uv); }"), Reads::default());
        let all = Reads::of("return sampleBackdropBlur(in.uv) + vec4f(in.pointerUv, 0.0, 0.0);");
        assert_eq!(all, Reads { backdrop: true, backdrop_blur: true, pointer: true });
    }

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
}
