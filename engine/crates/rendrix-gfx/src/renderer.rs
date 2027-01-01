//! The wgpu renderer: flattens a [`DisplayList`] into GPU instances and draws them.

use crate::display::*;
use crate::scene3d::TextureKey;
use crate::scene3d::{
    build_box, build_capsule, build_cone, build_cylinder, build_icosphere, build_plane,
    build_sphere, build_torus, csm_shadow_vps, point_shadow_vps, scene_sphere_with_worlds,
    spot_shadow_vp, AlphaMode, FaceCull, Geometry, SceneDraw, Vertex3, MAX_DIR_LIGHTS,
    MAX_POINT_LIGHTS, MAX_SPOT_LIGHTS,
};
use crate::text::TextSystem;
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;
use rendrix_css::animation::{mat_apply, mat_mul, Matrix, IDENTITY};
use rendrix_css::{Color, FilterOp};
use std::collections::HashMap;
use std::num::NonZeroU64;

const ATLAS_SIZE: u32 = 2048;
/// Edge length of the shared image atlas. Small ordinary images are packed here so
/// consecutive `<img>`/background images share one bind group (and therefore one batch).
const IMAGE_ATLAS_SIZE: u32 = 2048;
/// Images with either edge above this stay on the dedicated per-image texture path.
const IMAGE_ATLAS_MAX: u32 = 512;
/// Canvas ids are `0x8000_0000 | node`; they own a dynamic texture and must never be atlased.
const CANVAS_ID_FLAG: ImageId = 0x8000_0000;
const NO_CLIP: [f32; 4] = [-1.0e6, -1.0e6, 2.0e6, 2.0e6];
/// Upper bound on idle offscreen targets retained between frames. Without a cap, a page
/// cycling through many distinct layer sizes grows GPU memory without limit.
const MAX_TARGETS: usize = 32;

/// GPU memory spent on keeping the content of unchanged layers between frames.
const LAYER_CACHE_BYTES: u64 = 64 << 20;
/// Frames with small changes in a row before the page is kept in a texture of its own.
const RETAIN_AFTER: u32 = 3;

/// The rasterized children of a layer, kept while they do not change.
struct CachedLayer {
    /// What the texture shows: the leading transforms as one matrix, then the other items.
    xf: Matrix,
    skip: usize,
    items: Vec<Item>,
    /// Revisions of the images and effects among the items.
    revs: Vec<u64>,
    size: (u32, u32),
    scale: f32,
    /// Filled the second time the same content shows up, so content that changes every frame
    /// is only compared, never stored.
    tex: Option<TargetTex>,
    /// Its cached blur at a given sigma (`(sigma, fully_blurred, tex)`).
    blur: Option<(f32, bool, TargetTex)>,
    used: u64,
}

/// What the last flat frame drew, to find out how much of the next one is different.
struct FlatFrame {
    insts: Vec<Inst>,
    textures: Vec<Tex>,
    size: (u32, u32),
    background: Color,
    atlas: u64,
}

/// Counters of the last frame, for DevTools and benchmarks.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub instances: usize,
    pub draws: usize,
    pub passes: usize,
    pub layers: usize,
    /// Layers whose content came from the cache.
    pub layers_reused: usize,
    pub layer_cache_bytes: u64,
    pub meshes_3d: usize,
    /// Pixels redrawn, out of `pixels`; fewer when only part of the page changed.
    pub damaged_pixels: u64,
    pub pixels: u64,
    /// Recording and submitting the frame.
    pub cpu_micros: u64,
    /// Execution on the GPU, a few frames ago; only measured while timing is on.
    pub gpu_micros: Option<f64>,
}

type Mapped = std::sync::Arc<std::sync::Mutex<Option<bool>>>;

/// Brackets a frame with two timestamps and reads them back without waiting.
struct Timing {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    /// The measurement under way; its slot fills when the mapping completes.
    pending: Option<Mapped>,
    period: f64,
}

impl Timing {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Timing> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let buffer = |usage| device.create_buffer(&wgpu::BufferDescriptor { label: Some("rendrix frame time"), size: 16, usage, mapped_at_creation: false });
        Some(Timing {
            set: device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("rendrix frame time"), ty: wgpu::QueryType::Timestamp, count: 2 }),
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
            pending: None,
            period: queue.get_timestamp_period() as f64,
        })
    }

    fn stamp(&self, enc: &mut wgpu::CommandEncoder, index: u32) {
        enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("rendrix timestamp"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites { query_set: &self.set, beginning_of_pass_write_index: Some(index), end_of_pass_write_index: None }),
        });
    }
}

/// Round `n` up to the next multiple of `align` (`align` is a power of two).
fn align_to(n: usize, align: usize) -> usize {
    (n + align - 1) / align * align
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct Inst {
    rect: [f32; 4],
    xf0: [f32; 4],
    xf1: [f32; 4],
    c: [[f32; 4]; 4],
    stops: [f32; 4],
    radii: [f32; 4],
    border: [f32; 4],
    bcolor: [f32; 4],
    /// Per-side border colours [top, right, bottom, left], premultiplied by alpha.
    bcolors: [[f32; 4]; 4],
    /// Per-side border style codes: 0 solid, 1 dashed, 2 dotted, 3 double.
    bstyle: [f32; 4],
    clip: [f32; 4],
    uv: [f32; 4],
    extra: [f32; 4],
    /// Filter/clip-shape factors, always present so filtered and unfiltered draws share
    /// one pipeline (zero batch impact when unused): `x` = clip kind (0 = rounded rect,
    /// 1 = ellipse inscribed in `clip`), `y` = grayscale 0..1, `z` = brightness factor.
    clip_info: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    viewport: [f32; 2],
    pad: [f32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tex {
    #[allow(dead_code)]
    White,
    Atlas,
    /// The shared image atlas (many small images in one texture, one bind group).
    ImageAtlas,
    Image(ImageId),
}

struct Batch {
    tex: Tex,
    start: u32,
    end: u32,
}

struct ImageTex {
    bind: wgpu::BindGroup,
    /// Needed by the composite pass, which binds the mask image directly instead of
    /// going through the 2D atlas.
    view: wgpu::TextureView,
    /// `None` when the pixels belong to someone else (accelerated and WebGPU canvases).
    texture: Option<wgpu::Texture>,
    width: u32,
    height: u32,
    /// Show the texture as opaque whatever its alpha says (WebGPU `alphaMode: "opaque"`).
    opaque: bool,
}

/// A shared RGBA8 texture packing many small images into one GPU texture. Consecutive
/// image draws can then share a bind group and merge into a single batch, instead of
/// paying one batch per visible image. Larger (or atlas-full) images keep the
/// dedicated per-image texture path; canvases always do (they have a dynamic upload).
struct ImageAtlas {
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    /// The whole atlas, bound directly by the composite pass when a mask image lives in it.
    view: wgpu::TextureView,
    size: u32,
    /// Allocated slot `(x, y, w, h)` per image id, where `w`/`h` are the interior
    /// image size in pixels. Each slot has a 1px gutter (see `alloc`) so LINEAR
    /// sampling at an edge never bleeds into a neighbour.
    slots: HashMap<ImageId, (u32, u32, u32, u32)>,
    cursor_x: u32,
    cursor_y: u32,
    row_h: u32,
}

impl ImageAtlas {
    /// Reserve a slot for `id`, reusing the existing slot when the size is unchanged
    /// (so a re-upload overwrites in place). Returns the slot's top-left atlas pixel.
    /// `None` means the image does not fit; the caller falls back to a dedicated
    /// texture. A different-size re-upload migrates to a fresh slot; the old pixels
    /// stay in the atlas but are no longer referenced by any instance.
    fn alloc(&mut self, id: ImageId, w: u32, h: u32) -> Option<(u32, u32)> {
        if let Some(&(x, y, sw, sh)) = self.slots.get(&id) {
            if sw == w && sh == h {
                return Some((x, y));
            }
        }
        let (need_w, need_h) = (w + 2, h + 2); // 1px gutter on all four sides
        if need_w > self.size || need_h > self.size {
            return None;
        }
        if self.cursor_x + need_w > self.size {
            self.cursor_x = 0;
            self.cursor_y += self.row_h;
            self.row_h = 0;
        }
        if self.cursor_y + need_h > self.size {
            return None;
        }
        let (x, y) = (self.cursor_x, self.cursor_y);
        self.cursor_x += need_w;
        self.row_h = self.row_h.max(need_h);
        self.slots.insert(id, (x, y, w, h));
        Some((x, y))
    }
}

#[derive(Clone, Copy)]
struct AtlasEntry {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    left: i32,
    top: i32,
    is_color: bool,
}

struct Atlas {
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    size: u32,
    map: HashMap<cosmic_text::CacheKey, Option<AtlasEntry>>,
    /// Last-use tick per resident glyph (blank markers excluded: they occupy no
    /// texture space). Drives LRU eviction in `begin_frame`.
    recency: HashMap<cosmic_text::CacheKey, u64>,
    /// Monotonic tick bumped on every atlas lookup.
    clock: u64,
    cursor_x: u32,
    cursor_y: u32,
    row_h: u32,
    pub evictions: u32,
    /// Bumped every time the atlas is recycled. Instances always reference the
    /// current generation's placements: the recycle is deferred to the next frame
    /// start, so no in-flight instance can ever point at a recycled slot.
    pub generation: u64,
    /// Set when a frame needed more space than the atlas holds; recycled (and
    /// counted) at the next frame start.
    overflowed: bool,
}

struct State {
    xf: Vec<Matrix>,
    clip: Vec<ClipEntry>,
    opacity: Vec<f32>,
    filter: Vec<Vec<FilterOp>>,
    /// Open `corner-shape`s, packed (see `pack_corner_shape`).
    corner_shape: Vec<f32>,
    /// `backdrop-filter` levels. Stored for push/pop balance only: sampling the backdrop
    /// needs an offscreen feedback pass, so the ops have no visual effect (documented approx).
    backdrop: Vec<Vec<FilterOp>>,
}

/// One clip-stack level: the intersected rectangle plus the newest level's shape.
/// Per-pixel testing follows the newest level only (outer shapes still cull through the
/// intersected rectangle) — the same approximation overflow clips already used.
#[derive(Clone, Copy)]
struct ClipEntry {
    rect: [f32; 4],
    radius: f32,
    ellipse: bool,
}

// ---- Offscreen compositing layers -----------------------------------------------------
//
// A layer is rendered into its own RGBA8 target and composited as a single quad. This is the
// only path that can read already-rasterised pixels, so `backdrop-filter`, true `filter:
// blur()`, per-pixel `clip-path: polygon()` and isolated opacity use it. Frames without a
// `PushLayer` never touch this machinery — the one-pipeline instanced path is unchanged.

/// An offscreen render target, reusable across frames of the same size.
struct TargetTex {
    #[allow(dead_code)] // kept alive with the view/bind group for the pool's lifetime
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    #[allow(dead_code)] // bind group for the image path if a layer is reused as a texture
    bind: wgpu::BindGroup,
    width: u32,
    height: u32,
    /// Stable identity, used to validate a cached composite bind group across frames.
    uid: u64,
    /// Last pool tick at which this target was acquired/returned (LRU eviction).
    last_use: u64,
    /// Cached composite texture bind group plus the uids of the three textures it binds.
    /// Reused whenever a later layer binds the same trio (typically the same backdrop
    /// accumulator across frames), avoiding a fresh descriptor allocation per layer.
    comp_bind: Option<([u64; 4], wgpu::BindGroup)>,
    /// Cached 1:1 blit bind group (this target as source, white placeholder for unused slots),
    /// reused across retained frames to avoid per-frame bind group allocations.
    blit_bind: Option<wgpu::BindGroup>,
}

/// Fixed-size uniform block for the composite shader (7 vec4s, 112 bytes).
/// Identity colour matrix for [`LayerU::cm`] / [`LayerU::bcm`].
const IDENTITY_CM: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 0.0]];

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LayerU {
    viewport: [f32; 4],       // xy = target size in device px
    layer_texel: [f32; 4],    // xy = 1 / layer texture size
    backdrop_texel: [f32; 4], // xy = 1 / backdrop texture size
    rect: [f32; 4],           // layer bounds in device px (x, y, w, h)
    params: [f32; 4],         // opacity, content sigma, backdrop sigma, radius (device px)
    filter: [f32; 4],         // grayscale, brightness, has-backdrop (0/1), polygon point count
    fx2: [f32; 4],            // xy = backdrop grayscale / brightness; z = blend; w = mask flags
    mask: [f32; 4],           // mask box in layer-local device px (zw <= 0 = no mask)
    mask_uv: [f32; 4],        // xy = mask texture origin, zw = mask texture extent
    mask_clip: [f32; 4],      // mask-clip box in layer-local device px (zw <= 0 = unclipped)
    /// Content colour matrix (`filter`), rows `[m0, m1, m2, offset]` for r/g/b, then `[alpha, ..]`.
    cm: [[f32; 4]; 4],
    /// Backdrop colour matrix (`backdrop-filter`), same layout.
    bcm: [[f32; 4]; 4],
    /// Projected quad corners (x·w, y·w, w) for perspective layers; `qw[0] <= 0` = unused.
    qx: [f32; 4],
    qy: [f32; 4],
    qw: [f32; 4],
    quv: [f32; 4],
    /// Backdrop area: the box origin in device px, its size in logical px.
    shape: [f32; 4],
    radii: [f32; 4],
    /// Linear parts of the box-to-device transform and its inverse, `[a, b, c, d]`.
    fwd: [f32; 4],
    inv: [f32; 4],
    /// `liquid-glass()`: bezel, refraction, dispersion, highlight (lengths in logical px).
    lens: [f32; 4],
    /// xy = direction towards the light, z = merge distance, w = number of merged shapes.
    light: [f32; 4],
    /// Straight colour over the refracted backdrop.
    tint: [f32; 4],
}

impl LayerU {
    /// A full-target pass with every effect off.
    fn plain(viewport: [f32; 4], layer: (u32, u32)) -> LayerU {
        LayerU {
            viewport,
            layer_texel: [1.0 / layer.0 as f32, 1.0 / layer.1 as f32, 0.0, 0.0],
            rect: [0.0, 0.0, viewport[0], viewport[1]],
            params: [1.0, 0.0, 0.0, 0.0],
            filter: [0.0, 1.0, 0.0, 0.0],
            cm: IDENTITY_CM,
            bcm: IDENTITY_CM,
            quv: [0.0, 0.0, 1.0, 1.0],
            ..Zeroable::zeroed()
        }
    }
}

/// Per-draw-chunk GPU state. Every pass of a top-level frame is recorded into a single
/// command encoder and submitted once, so all `queue.write_buffer` calls land before that
/// submit. Two flat runs sharing one instance buffer would therefore both draw the *last*
/// chunk's instances; each chunk owns its instance/3D-uniform buffers to avoid that.
struct DrawSlot {
    inst_buf: wgpu::Buffer,
    inst_cap: usize,
    /// Per-chunk globals: a nested layer render has a different viewport, so sharing
    /// this buffer would make the last chunk's viewport win for every pass.
    globals_buf: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    globals_size: Option<(u32, u32)>,
    td_frame_buf: wgpu::Buffer,
    td_mesh_buf: wgpu::Buffer,
    td_joint_buf: wgpu::Buffer,
    td_post_buf: wgpu::Buffer,
    td_inst_buf: wgpu::Buffer,
}

const MAX_POLY_POINTS: usize = 64;
/// The polygon uniform holds the clip points, then two vec4s (rect, radii) per glass shape.
const POLY_BYTES: u64 = ((MAX_POLY_POINTS + 2 * MAX_GLASS_SHAPES) * 16) as u64;

/// WebGL2 exposes no shader storage buffers and caps uniform bindings at 16 KiB.
/// An `Inst` is 320 bytes, so 48 per chunk = 15,360 bytes (60 × the 256-byte
/// dynamic-offset alignment). The native WebGPU path keeps its single storage
/// buffer and one draw per batch; only the GL fallback pays the extra draws.
const COMPAT_INST_CHUNK: u32 = 48;
const COMPAT_INST_CHUNK_BYTES: u64 = (COMPAT_INST_CHUNK as usize * std::mem::size_of::<Inst>()) as u64;

fn inst_buffer_size(cap: usize, webgl2: bool) -> u64 {
    if webgl2 {
        let chunks = cap.div_ceil(COMPAT_INST_CHUNK as usize) as u64;
        chunks * COMPAT_INST_CHUNK_BYTES
    } else {
        (cap * std::mem::size_of::<Inst>()) as u64
    }
}

fn inst_buffer_usage(webgl2: bool) -> wgpu::BufferUsages {
    if webgl2 { wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST } else { wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST }
}

struct Composite {
    pl: wgpu::PipelineLayout,
    module: Option<wgpu::ShaderModule>,
    pipeline: Option<wgpu::RenderPipeline>,
    /// REPLACE-blend variant used for backdrop-filter layers: the shader resolves the
    /// backdrop itself, so the old destination must not be blended in a second time.
    replace_pipeline: Option<wgpu::RenderPipeline>,
    src_in_pipeline: Option<wgpu::RenderPipeline>,
    dst_out_pipeline: Option<wgpu::RenderPipeline>,
    /// Horizontal Gaussian pass into a layer-sized intermediate target.
    blur_pipeline: Option<wgpu::RenderPipeline>,
    /// Exact 1:1 copy of the finished offscreen frame into the caller's target view.
    blit_pipeline: Option<wgpu::RenderPipeline>,
    #[allow(dead_code)] // owned so the uniform bind group keeps a valid layout
    u_layout: wgpu::BindGroupLayout,
    t_layout: wgpu::BindGroupLayout,
    u_buf: wgpu::Buffer,
    u_bind: wgpu::BindGroup,
    /// Last `(target_size, frame_size)` uploaded to `u_buf` for 1:1 blits; avoids
    /// redundant `queue.write_buffer` staging copies on steady-state frames.
    blit_u_key: Option<((u32, u32), (u32, u32))>,
    sampler: wgpu::Sampler,
    /// One uniform/polygon buffer pair per GPU pass in the current frame. Distinct slots
    /// let every layer's blur/composite passes share a single encoder and submit: all the
    /// `write_buffer` calls land before the submit, so each pass must own its bytes.
    slots: Vec<PassSlot>,
    slot_used: usize,
}

impl Composite {
    fn shader(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
        self.module.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rendrix composite shader"),
                source: wgpu::ShaderSource::Wgsl(concat!(include_str!("corner.wgsl"), include_str!("composite.wgsl")).into()),
            })
        })
    }

    fn build_pipeline(
        device: &wgpu::Device,
        pl: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        label: &'static str,
        vs: &'static str,
        fs: &'static str,
        blend: Option<wgpu::BlendState>,
        topology: wgpu::PrimitiveTopology,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pl),
            vertex: wgpu::VertexState { module, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        })
    }

    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.pipeline {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = Self::build_pipeline(device, &self.pl, self.module.as_ref().unwrap(), format, "rendrix composite pipeline", "vs_main", "fs_main", Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), wgpu::PrimitiveTopology::TriangleStrip);
        self.pipeline.insert(p).clone()
    }

    fn replace_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.replace_pipeline {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = Self::build_pipeline(device, &self.pl, self.module.as_ref().unwrap(), format, "rendrix composite replace", "vs_main", "fs_main", Some(wgpu::BlendState::REPLACE), wgpu::PrimitiveTopology::TriangleStrip);
        self.replace_pipeline.insert(p).clone()
    }

    fn src_in_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.src_in_pipeline {
            return p.clone();
        }
        let _ = self.shader(device);
        let src_in = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::DstAlpha, dst_factor: wgpu::BlendFactor::Zero, operation: wgpu::BlendOperation::Add };
        let p = Self::build_pipeline(device, &self.pl, self.module.as_ref().unwrap(), format, "rendrix composite source-in", "vs_main", "fs_main", Some(wgpu::BlendState { color: src_in, alpha: src_in }), wgpu::PrimitiveTopology::TriangleStrip);
        self.src_in_pipeline.insert(p).clone()
    }

    fn dst_out_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.dst_out_pipeline {
            return p.clone();
        }
        let _ = self.shader(device);
        let dst_out = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
        let p = Self::build_pipeline(device, &self.pl, self.module.as_ref().unwrap(), format, "rendrix composite destination-out", "vs_main", "fs_main", Some(wgpu::BlendState { color: dst_out, alpha: dst_out }), wgpu::PrimitiveTopology::TriangleStrip);
        self.dst_out_pipeline.insert(p).clone()
    }

    fn blur_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.blur_pipeline {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = Self::build_pipeline(device, &self.pl, self.module.as_ref().unwrap(), format, "rendrix composite blur-h", "vs_main", "fs_blur_h", Some(wgpu::BlendState::REPLACE), wgpu::PrimitiveTopology::TriangleStrip);
        self.blur_pipeline.insert(p).clone()
    }

    fn blit_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.blit_pipeline {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = Self::build_pipeline(device, &self.pl, self.module.as_ref().unwrap(), format, "rendrix composite blit", "vs_blit", "fs_blit", Some(wgpu::BlendState::REPLACE), wgpu::PrimitiveTopology::TriangleList);
        self.blit_pipeline.insert(p).clone()
    }
}

struct PassSlot {
    u_buf: wgpu::Buffer,
    poly_buf: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

/// A slice of the display list to draw into one target, with any ancestor transform/clip
/// markers that were open at that point replayed around it so flatten state is preserved.
struct FlatSegment {
    items: Vec<Item>,
}

/// A planned offscreen layer: the layer's own subtree plus the ancestor markers that were
/// open at its boundary. The painted prefix is captured by a single frame snapshot instead
/// of being copied into each layer plan.
enum Segment {
    Flat(FlatSegment),
    Layer {
        info: LayerInfo,
        open: Vec<Item>,
        children: Vec<Item>,
    },
}

fn make_composite(device: &wgpu::Device) -> Composite {
    let u_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("rendrix composite uniforms"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
        ],
    });
    let t_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("rendrix composite textures"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rendrix composite layout"),
        bind_group_layouts: &[&u_layout, &t_layout],
        push_constant_ranges: &[],
    });
    let u_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rendrix composite uniforms"),
        size: std::mem::size_of::<LayerU>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let poly_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rendrix composite polygon"),
        size: POLY_BYTES,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let u_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rendrix composite uniforms bind"),
        layout: &u_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: u_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: poly_buf.as_entire_binding() },
        ],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    });
    Composite {
        pl,
        module: None,
        pipeline: None,
        replace_pipeline: None,
        src_in_pipeline: None,
        dst_out_pipeline: None,
        blur_pipeline: None,
        blit_pipeline: None,
        u_layout,
        t_layout,
        u_buf,
        u_bind,
        blit_u_key: None,
        sampler,
        slots: Vec::new(),
        slot_used: 0,
    }
}

/// Order resident glyphs newest-first for LRU repack (pure helper, unit-tested).
fn lru_order(recency: &HashMap<cosmic_text::CacheKey, u64>) -> Vec<(cosmic_text::CacheKey, u64)> {
    let mut v: Vec<_> = recency.iter().map(|(k, t)| (*k, *t)).collect();
    v.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
    v
}

/// Conservative offscreen test for a whole text item in device space.
/// The paragraph height is unknown pre-shape, so only left/right/below are
/// culled; anything possibly visible returns true. Pure helper, unit-tested.
fn text_maybe_visible(x: f32, y: f32, w: f32, clip: [f32; 4]) -> bool {
    !(x > clip[0] + clip[2] || x + w < clip[0] || y > clip[1] + clip[3])
}

// ---- 3D HDR PBR forward + post-processing pass --------------------------------------

/// Joints one palette holds, the first of them the identity. A scene has as many palettes as its
/// characters need; 16 KiB is the largest uniform binding every GPU offers.
const MAX_JOINTS: usize = crate::models3d::MAX_SKIN_JOINTS + 1;
const JOINT_PALETTE_BYTES: u64 = (MAX_JOINTS * 64) as u64;

/// Interleaved 3D vertex: position + normal + UV + skeletal skinning joints & weights.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct V3 {
    pos: [f32; 3],
    nrm: [f32; 3],
    uv: [f32; 2],
    joints: [u32; 4],
    weights: [f32; 4],
}

impl From<Vertex3> for V3 {
    fn from(v: Vertex3) -> Self {
        V3 {
            pos: v.pos,
            nrm: v.normal,
            uv: v.uv,
            joints: [v.joints[0] as u32, v.joints[1] as u32, v.joints[2] as u32, v.joints[3] as u32],
            weights: v.weights,
        }
    }
}

/// Per-scene block of the 3D uniform buffer (matches `Frame` in `scene3d.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameU {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    view_mat: [[f32; 4]; 4],
    cam_pos: [f32; 4],
    dir: [[f32; 4]; MAX_DIR_LIGHTS],
    dir_color: [[f32; 4]; MAX_DIR_LIGHTS],
    point: [[f32; 4]; MAX_POINT_LIGHTS],
    point_color: [[f32; 4]; MAX_POINT_LIGHTS],
    spot_pos: [[f32; 4]; MAX_SPOT_LIGHTS],
    spot_dir: [[f32; 4]; MAX_SPOT_LIGHTS],
    spot_color: [[f32; 4]; MAX_SPOT_LIGHTS],
    spot_params: [[f32; 4]; MAX_SPOT_LIGHTS],
    counts: [f32; 4],
    ambient: [f32; 4],
    hemi_sky: [f32; 4],
    hemi_ground: [f32; 4],
    env_sky: [f32; 4],
    env_horizon: [f32; 4],
    env_ground: [f32; 4],
    env_sun_dir: [f32; 4],
    env_sun_color: [f32; 4],
    fog_color: [f32; 4],
    fog_params: [f32; 4],
    light_vp: [[[f32; 4]; 4]; 3],
    csm_splits: [f32; 4],
    spot_vp: [[f32; 4]; 4],
    shadow: [f32; 4],
    point_shadow: [f32; 4],
    viewport: [f32; 4],
    sky0: [f32; 4],
    sky1: [f32; 4],
    vol0: [f32; 4],
    vol1: [f32; 4],
    vol2: [f32; 4],
}

/// Per-mesh material block (matches `MeshU` in `scene3d.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MeshU {
    base: [f32; 4],
    emissive: [f32; 4],
    pbr: [f32; 4],
    extra: [f32; 4],
    uv_xf: [f32; 4],
    maps: [f32; 4],
    trans: [f32; 4],
    atten: [f32; 4],
    user_u: [[f32; 4]; 4],
    rim: [f32; 4],
    film: [f32; 4],
    sheen: [f32; 4],
    subsurface: [f32; 4],
    surf: [f32; 4],
    wave0: [f32; 4],
    wave1: [f32; 4],
}

/// Per-pass post-processing uniform block (matches `PostU` in `scene3d_post.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostU {
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    p3: [f32; 4],
    inv_proj: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    p4: [f32; 4],
    p5: [f32; 4],
}

/// One instance: world model matrix (4 rows) and its inverse-transpose (3 rows).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Inst3 {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 3],
}

const INST3_BYTES: usize = std::mem::size_of::<Inst3>();

struct GpuMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    count: u32,
}

/// How a mesh is drawn into the colour target.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TdLayer {
    Opaque,
    Blend,
    /// An opaque mesh drawn a second time, now with reflections of the finished picture.
    Again,
}

/// The part of the 3D shader that custom materials and effects build on.
fn td_shader_prefix() -> &'static str {
    include_str!("scene3d.wgsl").split("// --- DEFAULT_FRAGMENT_START ---").next().unwrap_or("")
}

/// Forward PBR pipelines (keyed by (format, samples, transparent, cull)), custom WGSL
/// material pipelines, skybox, shadow, SSAO, and HDR post-processing pipelines.
struct TdPipelines {
    pl: wgpu::PipelineLayout,
    shadow_pl: wgpu::PipelineLayout,
    post_pl: wgpu::PipelineLayout,
    module: Option<wgpu::ShaderModule>,
    fx_module: Option<wgpu::ShaderModule>,
    post_module: Option<wgpu::ShaderModule>,
    forward: HashMap<(wgpu::TextureFormat, u32, TdLayer, u8), wgpu::RenderPipeline>,
    custom: HashMap<(u32, u64, wgpu::TextureFormat, u32, TdLayer, u8), wgpu::RenderPipeline>,
    /// Sky, volume and particle pipelines by fragment entry point.
    fx: HashMap<(&'static str, wgpu::TextureFormat, u32), wgpu::RenderPipeline>,
    /// Later additions to the post chain, by fragment entry point.
    post: HashMap<&'static str, wgpu::RenderPipeline>,
    sky: HashMap<(wgpu::TextureFormat, u32), wgpu::RenderPipeline>,
    shadow: Option<wgpu::RenderPipeline>,
    ssao: Option<wgpu::RenderPipeline>,
    ssao_blur: Option<wgpu::RenderPipeline>,
    bloom_extract: Option<wgpu::RenderPipeline>,
    bloom_down: Option<wgpu::RenderPipeline>,
    bloom_up: Option<wgpu::RenderPipeline>,
    composite: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
}

impl TdPipelines {
    fn shader(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
        self.module.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rendrix 3d shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("scene3d.wgsl").into()),
            })
        })
    }

    fn post_shader(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
        self.post_module.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rendrix 3d post shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("scene3d_post.wgsl").into()),
            })
        })
    }

    fn build_forward_pipe(
        device: &wgpu::Device,
        pl: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        samples: u32,
        layer: TdLayer,
        cull: FaceCull,
        label: &str,
    ) -> wgpu::RenderPipeline {
        let cull_mode = match cull {
            FaceCull::None => None,
            FaceCull::Back => Some(wgpu::Face::Back),
            FaceCull::Front => Some(wgpu::Face::Front),
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pl),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &TD_VERTEX_LAYOUTS,
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(if layer == TdLayer::Blend { wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING } else { wgpu::BlendState::REPLACE }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode,
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: layer != TdLayer::Blend,
                depth_compare: if layer == TdLayer::Again { wgpu::CompareFunction::LessEqual } else { wgpu::CompareFunction::Less },
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
            multiview: None,
            cache: None,
        })
    }

    fn get(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32, layer: TdLayer, cull: FaceCull) -> wgpu::RenderPipeline {
        let cull_idx = match cull {
            FaceCull::None => 0u8,
            FaceCull::Back => 1u8,
            FaceCull::Front => 2u8,
        };
        let key = (format, samples, layer, cull_idx);
        if let Some(p) = self.forward.get(&key) {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = Self::build_forward_pipe(
            device,
            &self.pl,
            self.module.as_ref().unwrap(),
            format,
            samples,
            layer,
            cull,
            if layer == TdLayer::Blend { "rendrix 3d blend" } else { "rendrix 3d opaque" },
        );
        self.forward.entry(key).or_insert(p).clone()
    }

    fn get_custom(
        &mut self,
        device: &wgpu::Device,
        shader_id: u32,
        shader_rev: u64,
        module: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        samples: u32,
        layer: TdLayer,
        cull: FaceCull,
    ) -> wgpu::RenderPipeline {
        let cull_idx = match cull {
            FaceCull::None => 0u8,
            FaceCull::Back => 1u8,
            FaceCull::Front => 2u8,
        };
        let key = (shader_id, shader_rev, format, samples, layer, cull_idx);
        if let Some(p) = self.custom.get(&key) {
            return p.clone();
        }
        let p = Self::build_forward_pipe(
            device,
            &self.pl,
            module,
            format,
            samples,
            layer,
            cull,
            "rendrix 3d custom material",
        );
        self.custom.entry(key).or_insert(p).clone()
    }

    fn sky(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> wgpu::RenderPipeline {
        let key = (format, samples);
        if let Some(p) = self.sky.get(&key) {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rendrix 3d skybox"),
            layout: Some(&self.pl),
            vertex: wgpu::VertexState {
                module: self.module.as_ref().unwrap(),
                entry_point: Some("vs_sky"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: self.module.as_ref().unwrap(),
                entry_point: Some("fs_sky"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: false,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
            multiview: None,
            cache: None,
        });
        self.sky.entry(key).or_insert(p).clone()
    }

    /// A pipeline of `scene3d_fx.wgsl`: a full-screen pass, or the particle sprites.
    fn fx(&mut self, device: &wgpu::Device, entry: &'static str, format: wgpu::TextureFormat, samples: u32) -> wgpu::RenderPipeline {
        let key = (entry, format, samples);
        if let Some(p) = self.fx.get(&key) {
            return p.clone();
        }
        let module = self.fx_module.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rendrix 3d effects shader"),
                source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", td_shader_prefix(), include_str!("scene3d_fx.wgsl")).into()),
            })
        });
        let sprites = entry == "fs_sprite";
        let blend = match entry {
            "fs_sprite" => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            // Haze dims what is behind it and adds its own light. Coverage stays as it was.
            "fs_volume_apply" => wgpu::BlendState {
                color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::SrcAlpha, operation: wgpu::BlendOperation::Add },
                alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            },
            _ => wgpu::BlendState::REPLACE,
        };
        let depth_stencil = (sprites || entry == "fs_sky_full").then(|| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: Default::default(),
            bias: Default::default(),
        });
        let p = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: Some(&self.pl),
            vertex: wgpu::VertexState { module, entry_point: Some(match entry {
                    "fs_sprite" => "vs_sprite",
                    "fs_sky_soft" | "fs_env_face" => "vs_sky_pass",
                    _ => "vs_sky",
                }), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil,
            multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
            multiview: None,
            cache: None,
        });
        self.fx.entry(key).or_insert(p).clone()
    }

    fn post(&mut self, device: &wgpu::Device, entry: &'static str, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = self.post.get(entry) {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let blend = if entry == "fs_ssao_apply" {
            let times = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::Src, operation: wgpu::BlendOperation::Add };
            wgpu::BlendState { color: times, alpha: wgpu::BlendComponent { dst_factor: wgpu::BlendFactor::One, ..times } }
        } else {
            wgpu::BlendState::REPLACE
        };
        let p = Self::post_pipe(&self.post_pl, self.post_module.as_ref().unwrap(), entry, format, blend, entry, device);
        self.post.entry(entry).or_insert(p).clone()
    }

    fn shadow(&mut self, device: &wgpu::Device) -> wgpu::RenderPipeline {
        if let Some(p) = &self.shadow {
            return p.clone();
        }
        let _ = self.shader(device);
        let p = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rendrix 3d shadow"),
            layout: Some(&self.shadow_pl),
            vertex: wgpu::VertexState {
                module: self.module.as_ref().unwrap(),
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &TD_VERTEX_LAYOUTS,
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        self.shadow.insert(p).clone()
    }

    fn post_pipe(
        pl: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        entry: &str,
        format: wgpu::TextureFormat,
        blend: wgpu::BlendState,
        label: &str,
        device: &wgpu::Device,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pl),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        })
    }

    fn ssao(&mut self, device: &wgpu::Device, hdr_format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.ssao {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let p = Self::post_pipe(&self.post_pl, self.post_module.as_ref().unwrap(), "fs_ssao", hdr_format, wgpu::BlendState::REPLACE, "rendrix 3d ssao", device);
        self.ssao.insert(p).clone()
    }

    fn ssao_blur(&mut self, device: &wgpu::Device, hdr_format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.ssao_blur {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let p = Self::post_pipe(&self.post_pl, self.post_module.as_ref().unwrap(), "fs_ssao_blur", hdr_format, wgpu::BlendState::REPLACE, "rendrix 3d ssao blur", device);
        self.ssao_blur.insert(p).clone()
    }

    fn bloom_extract(&mut self, device: &wgpu::Device, hdr_format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.bloom_extract {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let p = Self::post_pipe(&self.post_pl, self.post_module.as_ref().unwrap(), "fs_bloom_extract", hdr_format, wgpu::BlendState::REPLACE, "rendrix 3d bloom extract", device);
        self.bloom_extract.insert(p).clone()
    }

    fn bloom_down(&mut self, device: &wgpu::Device, hdr_format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.bloom_down {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let p = Self::post_pipe(&self.post_pl, self.post_module.as_ref().unwrap(), "fs_bloom_down", hdr_format, wgpu::BlendState::REPLACE, "rendrix 3d bloom down", device);
        self.bloom_down.insert(p).clone()
    }

    fn bloom_up(&mut self, device: &wgpu::Device, hdr_format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = &self.bloom_up {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        let p = Self::post_pipe(&self.post_pl, self.post_module.as_ref().unwrap(), "fs_bloom_up", hdr_format, additive, "rendrix 3d bloom up", device);
        self.bloom_up.insert(p).clone()
    }

    fn composite(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        if let Some(p) = self.composite.get(&format) {
            return p.clone();
        }
        let _ = self.post_shader(device);
        let p = Self::post_pipe(
            &self.post_pl,
            self.post_module.as_ref().unwrap(),
            "fs_composite",
            format,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            "rendrix 3d composite",
            device,
        );
        self.composite.entry(format).or_insert(p).clone()
    }
}

/// Which geometry a prepared 3D draw uses.
#[derive(Clone, Copy)]
enum TdGeom {
    Box,
    Plane,
    Sphere,
    Cylinder,
    Cone,
    Torus,
    Capsule,
    Icosphere,
    Tris(u64),
}

/// A mesh ready to draw: pipeline, textures, geometry, mesh slot and instance range.
type TdItem = (wgpu::RenderPipeline, wgpu::BindGroup, TdGeom, usize, u32, u32, u32);

/// One mesh prepared for the 3D pass: material slot, textures and instance range.
struct TdMeshSlot {
    slot: usize,
    /// Byte offset of the palette with the mesh's joints.
    joints: u32,
    geom: TdGeom,
    transparent: bool,
    /// Drawn after the snapshot of the opaque meshes, which it samples.
    transmissive: bool,
    /// Opaque, and drawn again after the snapshot to add screen-space reflections.
    reflective: bool,
    water: bool,
    cast_shadow: bool,
    cull: FaceCull,
    shader_id: Option<u32>,
    tex_keys: [Option<TextureKey>; 5],
    /// Squared distance from the camera to the mesh centre, for back-to-front sorting.
    depth: f32,
    inst_first: u32,
    inst_count: u32,
}

/// The shadow targets for the current scene: 3-cascade directional array, spot map, and point cube.
struct TdShadow {
    size: u32,
    #[allow(dead_code)]
    dir: wgpu::Texture,
    #[allow(dead_code)]
    spot: wgpu::Texture,
    #[allow(dead_code)]
    cube: wgpu::Texture,
    dir_view: wgpu::TextureView,
    cascade_views: [wgpu::TextureView; 3],
    spot_view: wgpu::TextureView,
    cube_view: wgpu::TextureView,
    face_views: [wgpu::TextureView; 6],
}

/// Offscreen HDR + MSAA + Opaque Snapshot + SSAO + Bloom pyramid target for a 3D viewport.
struct TdHdrTarget {
    width: u32,
    height: u32,
    samples: u32,
    format: wgpu::TextureFormat,
    #[allow(dead_code)]
    msaa_tex: Option<wgpu::Texture>,
    msaa_view: Option<wgpu::TextureView>,
    resolve_tex: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    opaque_copy_tex: wgpu::Texture,
    opaque_copy_view: wgpu::TextureView,
    /// One view per mip, for filling the smaller ones.
    opaque_mips: Vec<wgpu::TextureView>,
    /// Targets only some scenes need: soft sky, volume, lens and the depth of everything.
    extra: HashMap<&'static str, (wgpu::TextureView, u32, u32)>,
    #[allow(dead_code)]
    depth_tex: wgpu::Texture,
    depth_view: wgpu::TextureView,
    #[allow(dead_code)]
    depth_1x_tex: wgpu::Texture,
    depth_1x_view: wgpu::TextureView,
    #[allow(dead_code)]
    ssao_raw: (wgpu::Texture, wgpu::TextureView, u32, u32),
    #[allow(dead_code)]
    ssao_blur: (wgpu::Texture, wgpu::TextureView, u32, u32),
    bloom_mips: [(wgpu::Texture, wgpu::TextureView, u32, u32); 7],
}

/// The atmospheric sky of one scene as a cube map, blurred further in every mip.
struct TdSky {
    key: [u32; 20],
    time: f32,
    view: wgpu::TextureView,
    /// `mips[mip] = (that mip as a cube, its six faces)`.
    mips: Vec<(wgpu::TextureView, [wgpu::TextureView; 6])>,
}

const SKY_CUBE_SIZE: u32 = 128;
const SKY_CUBE_MIPS: u32 = 6;
/// How much further each mip spreads the one above it, in radians. Together they follow the
/// width of a GGX lobe at roughness 0.2, 0.4, 0.6, 0.8 and 1.
const SKY_CUBE_CONES: [f32; SKY_CUBE_MIPS as usize] = [0.0, 0.07, 0.24, 0.5, 0.75, 1.0];

const TD_VERTEX_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Uint32x4, 4 => Float32x4
];
const TD_INSTANCE_ATTRS: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
    5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32x4
];
const TD_VERTEX_LAYOUTS: [wgpu::VertexBufferLayout<'static>; 2] = [
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<V3>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &TD_VERTEX_ATTRS },
    wgpu::VertexBufferLayout { array_stride: INST3_BYTES as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &TD_INSTANCE_ATTRS },
];

fn make_depth(device: &wgpu::Device, width: u32, height: u32, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

fn make_depth_array(device: &wgpu::Device, size: u32, layers: u32, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

fn make_depth_cube(device: &wgpu::Device, size: u32, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

/// One draw call waiting for its render pass.
struct QueuedDraw {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::BindGroup,
    /// Dynamic offset into `uniforms`, for layouts that have one.
    offset: Option<u32>,
    textures: wgpu::BindGroup,
    instances: std::ops::Range<u32>,
    /// `[x, y, w, h]` in the target's pixels, not empty; the whole target when nothing is cut.
    scissor: [u32; 4],
}

/// Consecutive draws into one target. They share a render pass: phones and Apple silicon load and
/// store the whole target around every pass, which cost more than the small quads drawn in it.
struct QueuedPass {
    target: wgpu::TextureView,
    clear: Option<wgpu::Color>,
    draws: Vec<QueuedDraw>,
    /// Offscreen targets returned to the pool that `draws` may still sample.
    in_use: Vec<u64>,
}

struct CaptureTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    buffer: wgpu::Buffer,
}

pub struct Renderer {
    capture: Option<CaptureTarget>,
    /// The pass being collected. Whatever else uses the frame's encoder has to call `flush_pass`
    /// first, so that commands keep their order and no queued draw samples a texture that has been
    /// drawn over since. `run_effect` is the exception, and says why.
    queued: Option<QueuedPass>,
    format: wgpu::TextureFormat,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    #[allow(dead_code)] // template buffer retained for renderer compatibility
    globals_buf: wgpu::Buffer,
    #[allow(dead_code)] // template bind group retained for renderer compatibility
    globals_bind: wgpu::BindGroup,
    g_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white_bind: wgpu::BindGroup,
    /// Textures still to be written: each is a square of the given side, in RGBA.
    seed: Vec<(wgpu::Texture, u32, [u8; 16])>,
    /// View of the 1x1 white texture, used as a neutral backdrop/mask in layer compositing.
    white_view: wgpu::TextureView,
    atlas: Atlas,
    /// Shared texture for small decoded images (one bind group, batched draws).
    image_atlas: ImageAtlas,
    images: HashMap<ImageId, ImageTex>,
    /// Last change of each image's pixels, on `image_clock`.
    image_revs: HashMap<ImageId, u64>,
    image_clock: u64,
    next_image: ImageId,
    #[allow(dead_code)] // template buffer retained for renderer compatibility
    inst_buf: wgpu::Buffer,
    inst_cap: usize,
    /// True when the device cannot use storage buffers (WebGL2). Instances are then
    /// read from a uniform array in 48-instance chunks with one draw per chunk.
    webgl2: bool,
    /// Number of instances drawn in the last frame (profiling).
    pub last_instances: usize,
    pub last_batches: usize,
    // ---- 3D HDR PBR forward + post-processing pass ---------------------------------
    td_pipelines: TdPipelines,
    td_layout: wgpu::BindGroupLayout,
    td_frame_buf: wgpu::Buffer,
    td_mesh_buf: wgpu::Buffer,
    td_joint_buf: wgpu::Buffer,
    td_align: usize,
    td_box: GpuMesh,
    td_plane: GpuMesh,
    td_sphere: GpuMesh,
    td_cylinder: GpuMesh,
    td_cone: GpuMesh,
    td_torus: GpuMesh,
    td_capsule: GpuMesh,
    td_icosphere: GpuMesh,
    /// Raw-triangle meshes keyed by stable `geo_id` (survives camera/transform updates).
    td_tris: HashMap<u64, GpuMesh>,
    td_inst_buf: wgpu::Buffer,
    td_inst_cap: usize,
    td_shadow_layout: wgpu::BindGroupLayout,
    td_shadow: Option<TdShadow>,
    pub last_3d_draws: usize,
    pub last_3d_instances: usize,
    /// Dedicated mipmapped 3D material textures keyed by `TextureKey`.
    td_textures: HashMap<TextureKey, ImageTex>,
    td_texture_revision: u64,
    td_versions: HashMap<TextureKey, u64>,
    /// Prefiltered PMREM HDRI cubemaps keyed by `hdri_id`: `(tex, view, max_mip, revision)`.
    td_hdris: HashMap<u32, (wgpu::Texture, wgpu::TextureView, u32, u64)>,
    td_skies: HashMap<crate::scene3d::SceneId, TdSky>,
    td_hdri_revision: u64,
    /// Compiled custom WGSL 3D material shaders keyed by `shader_id`: `(module, revision)`.
    td_custom_shaders: HashMap<u32, (wgpu::ShaderModule, u64)>,
    td_shader_revision: u64,
    td_mat_layout: wgpu::BindGroupLayout,
    td_mat_sampler: wgpu::Sampler,
    td_env_sampler: wgpu::Sampler,
    td_flat_normal_view: wgpu::TextureView,
    td_black_view: wgpu::TextureView,
    td_default_mat_bind: wgpu::BindGroup,
    td_mat_binds: HashMap<[Option<TextureKey>; 5], wgpu::BindGroup>,
    td_post_layout: wgpu::BindGroupLayout,
    td_post_buf: wgpu::Buffer,
    td_post_sampler: wgpu::Sampler,
    td_hdr_targets: Vec<TdHdrTarget>,
    depth: Option<(u32, u32, wgpu::Texture)>,
    last_size: (u32, u32),
    pub last_3d_meshes: usize,
    dummy_depth_array: wgpu::Texture,
    dummy_depth: wgpu::Texture,
    dummy_cube: wgpu::Texture,
    dummy_env_cube: wgpu::Texture,
    td_shadow_sampler: wgpu::Sampler,
    // ---- Offscreen compositing layers -------------------------------------------------
    comp: Composite,
    /// Idle per-chunk draw state, reused across frames.
    draw_slots: Vec<DrawSlot>,
    /// Slots used by the frame currently being recorded. They must not return to the
    /// idle pool until after the single submit, or a later chunk would overwrite the
    /// instance/3D uniforms referenced by an earlier pass in the same encoder.
    active_draw_slots: Vec<DrawSlot>,
    targets: Vec<TargetTex>,
    /// Monotonic tick for target-pool LRU bookkeeping.
    target_clock: u64,
    /// Monotonic id assigned to every offscreen target (bind-group cache signature).
    next_target_uid: u64,
    /// Number of offscreen layer passes in the last frame (profiling).
    pub last_layers: usize,
    /// True while rendering a layer's children/backdrop (nested renders must not reset counters).
    rendering_layer: bool,
    /// Top-level frames drawn, the clock of `layer_cache`.
    frame: u64,
    layer_cache: Vec<CachedLayer>,
    /// Redraw everything every frame (`set_reuse`).
    no_reuse: bool,
    stats: FrameStats,
    timing: Option<Timing>,
    last_flat: Option<FlatFrame>,
    /// The page as of `last_flat`, once small changes keep coming; updated in place then.
    retained: Option<TargetTex>,
    small_changes: u32,
}

impl Renderer {
    /// One pipeline draws everything; batches only split on texture switches.
    /// The premultiplied-alpha blend contract lives in the pipeline descriptor
    /// below and in the shader — never add a second pipeline or blend mode.
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat) -> Renderer {
        Self::with_atlas_size(device, queue, format, ATLAS_SIZE)
    }

    /// Same renderer with an explicit glyph-atlas edge length (default 2048).
    /// Exists for overflow-recovery tests; production keeps the default.
    pub fn with_atlas_size(device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat, atlas_size: u32) -> Renderer {
        let atlas_size = atlas_size.max(16);
        // WebGL2 has no SSBOs; detect it from device limits so the same check works
        // natively in tests (a downlevel-limits device reproduces the fallback path).
        let webgl2 = device.limits().max_storage_buffers_per_shader_stage == 0;
        let comp = make_composite(&device);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rendrix shader"),
            source: wgpu::ShaderSource::Wgsl(if webgl2 { concat!(include_str!("corner.wgsl"), include_str!("shader_compat.wgsl")) } else { concat!(include_str!("corner.wgsl"), include_str!("shader.wgsl")) }.into()),
        });
        let g_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rendrix globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: if webgl2 {
                        wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: NonZeroU64::new(COMPAT_INST_CHUNK_BYTES),
                        }
                    } else {
                        wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }
                    },
                    count: None,
                },
            ],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rendrix texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rendrix layout"), bind_group_layouts: &[&g_layout, &tex_layout], push_constant_ranges: &[] });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rendrix pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rendrix globals"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let make_tex = |w: u32, h: u32, label: &str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let bind_for = |tex: &wgpu::Texture| {
            let view = tex.create_view(&Default::default());
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rendrix tex bind"),
                layout: &tex_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) }],
            })
        };
        let white = make_tex(1, 1, "rendrix white");
        // First writes wait for `prime`, so a program that never draws pays for none of these.
        let mut seed = vec![(white.clone(), 1, [255u8; 16])];
        let white_bind = bind_for(&white);
        let white_view = white.create_view(&Default::default());
        let atlas_tex = make_tex(atlas_size, atlas_size, "rendrix glyph atlas");
        // A 2x2 opaque white block at the atlas origin: shapes sample it, so rects, shadows and glyphs
        // share one texture and consecutive draws merge into a single batch.
        seed.push((atlas_tex.clone(), 2, [255u8; 16]));
        let atlas_bind = bind_for(&atlas_tex);
        // Separate from the glyph atlas: glyphs are LRU-recycled on overflow, while
        // image slots stay put for the renderer's lifetime (re-uploads overwrite in place).
        let image_atlas_tex = make_tex(IMAGE_ATLAS_SIZE, IMAGE_ATLAS_SIZE, "rendrix image atlas");
        let image_atlas_bind = bind_for(&image_atlas_tex);
        let image_atlas_view = image_atlas_tex.create_view(&Default::default());
        let inst_cap = 1024;
        let inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix instances"),
            size: inst_buffer_size(inst_cap, webgl2),
            usage: inst_buffer_usage(webgl2),
            mapped_at_creation: false,
        });
        let globals_bind = Self::make_globals_bind(&device, &g_layout, &globals_buf, &inst_buf, webgl2);
        // ---- 3D forward pass (pipelines compiled lazily on first 3D draw) ------
        // One slot per scene and per mesh, addressed with dynamic offsets. All draws
        // share a single encoder/submit, so rewriting a single buffer slot per draw
        // would make the last scene/mesh win for *every* draw. Uniform offsets must
        // be aligned to the device limit (>= 256 bytes).
        let td_align = (device.limits().min_uniform_buffer_offset_alignment as usize).max(256);
        let td_frame_slot = align_to(std::mem::size_of::<FrameU>(), td_align) as u64;
        let td_mesh_slot = align_to(std::mem::size_of::<MeshU>(), td_align) as u64;
        let td_frame_slot_nz = NonZeroU64::new(td_frame_slot).unwrap();
        let td_mesh_slot_nz = NonZeroU64::new(td_mesh_slot).unwrap();
        let td_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rendrix 3d uniforms"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: Some(td_frame_slot_nz) },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: Some(td_mesh_slot_nz) },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::Cube, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::Cube, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 10,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: NonZeroU64::new(JOINT_PALETTE_BYTES) },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 11,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
            ],
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rendrix 3d shadow sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            // Nearest: the PCF taps in the shader do the smoothing, and a nearest comparison
            // sampler needs no float32-filterable feature for Depth32Float.
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let td_env_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rendrix 3d env sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy_depth_array = make_depth_array(&device, 1, 3, "rendrix 3d dummy csm shadow");
        let dummy_depth = make_depth(&device, 1, 1, "rendrix 3d dummy shadow");
        let dummy_cube = make_depth_cube(&device, 1, "rendrix 3d dummy point shadow");
        let dummy_env_cube = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix 3d dummy env cube"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let td_frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix 3d frame"),
            size: td_frame_slot,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_mesh_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix 3d mesh"),
            size: td_mesh_slot,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_joint_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix 3d joint palette"),
            size: JOINT_PALETTE_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix 3d instances"),
            size: (INST3_BYTES * 64) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_mat_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rendrix 3d material textures"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 4, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 5, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let td_mat_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rendrix 3d material sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mut make_1x1 = |rgba: [u8; 4], label: &str| {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let mut pixels = [0u8; 16];
            pixels[..4].copy_from_slice(&rgba);
            seed.push((t.clone(), 1, pixels));
            t.create_view(&Default::default())
        };
        let td_flat_normal_view = make_1x1([128, 128, 255, 255], "rendrix 3d flat normal");
        let td_black_view = make_1x1([0, 0, 0, 0], "rendrix 3d black");
        let td_default_mat_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix 3d default material bind"),
            layout: &td_mat_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&white_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&td_flat_normal_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&white_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&white_view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&white_view) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&td_mat_sampler) },
            ],
        });
        let td_post_slot = align_to(std::mem::size_of::<PostU>(), td_align) as u64;
        let td_post_slot_nz = NonZeroU64::new(td_post_slot).unwrap();
        let td_post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rendrix 3d post layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: Some(td_post_slot_nz) },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry { binding: 4, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 5, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
            ],
        });
        let td_post_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix 3d post uniform"),
            size: td_post_slot * 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rendrix 3d post sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let td_post_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rendrix 3d post pl"),
            bind_group_layouts: &[&td_post_layout],
            push_constant_ranges: &[],
        });
        let td_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rendrix 3d layout"), bind_group_layouts: &[&td_layout, &td_mat_layout], push_constant_ranges: &[] });
        let td_shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rendrix 3d shadow uniforms"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: Some(td_frame_slot_nz) },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: Some(td_mesh_slot_nz) },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 10,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: NonZeroU64::new(JOINT_PALETTE_BYTES) },
                    count: None,
                },
            ],
        });
        let td_shadow_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rendrix 3d shadow layout"),
            bind_group_layouts: &[&td_shadow_layout],
            push_constant_ranges: &[],
        });
        let td_pipelines = TdPipelines {
            pl: td_pl,
            shadow_pl: td_shadow_pl,
            post_pl: td_post_pl,
            module: None,
            fx_module: None,
            post_module: None,
            fx: HashMap::new(),
            post: HashMap::new(),
            forward: HashMap::new(),
            custom: HashMap::new(),
            sky: HashMap::new(),
            shadow: None,
            ssao: None,
            ssao_blur: None,
            bloom_extract: None,
            bloom_down: None,
            bloom_up: None,
            composite: HashMap::new(),
        };
        let gpu_mesh = |verts: &[Vertex3], idx: &[u32], label: &str| {
            let v: Vec<V3> = verts.iter().copied().map(V3::from).collect();
            let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(&v), usage: wgpu::BufferUsages::VERTEX });
            let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(idx), usage: wgpu::BufferUsages::INDEX });
            GpuMesh { vbuf, ibuf, count: idx.len() as u32 }
        };
        let (box_v, box_i) = build_box();
        let (plane_v, plane_i) = build_plane();
        let (sph_v, sph_i) = build_sphere();
        let (cyl_v, cyl_i) = build_cylinder(0.5, 0.5, 1.0, 32);
        let (cone_v, cone_i) = build_cone(0.5, 1.0, 32);
        let (tor_v, tor_i) = build_torus(0.5, 0.18, 24, 48);
        let (cap_v, cap_i) = build_capsule(0.3, 0.6, 12, 28);
        let (ico_v, ico_i) = build_icosphere(2);
        let td_box = gpu_mesh(&box_v, &box_i, "rendrix 3d box");
        let td_plane = gpu_mesh(&plane_v, &plane_i, "rendrix 3d plane");
        let td_sphere = gpu_mesh(&sph_v, &sph_i, "rendrix 3d sphere");
        let td_cylinder = gpu_mesh(&cyl_v, &cyl_i, "rendrix 3d cylinder");
        let td_cone = gpu_mesh(&cone_v, &cone_i, "rendrix 3d cone");
        let td_torus = gpu_mesh(&tor_v, &tor_i, "rendrix 3d torus");
        let td_capsule = gpu_mesh(&cap_v, &cap_i, "rendrix 3d capsule");
        let td_icosphere = gpu_mesh(&ico_v, &ico_i, "rendrix 3d icosphere");
        Renderer {
            format,
            device,
            queue,
            pipeline,
            globals_buf,
            globals_bind,
            g_layout,
            tex_layout,
            sampler,
            white_bind,
            white_view,
            seed,
            atlas: Atlas { texture: atlas_tex, bind: atlas_bind, size: atlas_size, map: HashMap::new(), recency: HashMap::new(), clock: 0, cursor_x: 3, cursor_y: 0, row_h: 3, evictions: 0, generation: 0, overflowed: false },
            image_atlas: ImageAtlas { texture: image_atlas_tex, bind: image_atlas_bind, view: image_atlas_view, size: IMAGE_ATLAS_SIZE, slots: HashMap::new(), cursor_x: 0, cursor_y: 0, row_h: 0 },
            images: HashMap::new(),
            image_revs: HashMap::new(),
            image_clock: 0,
            next_image: 1,
            inst_buf,
            inst_cap,
            webgl2,
            last_instances: 0,
            last_batches: 0,
            td_pipelines,
            td_layout,
            td_frame_buf,
            td_mesh_buf,
            td_joint_buf,
            td_align,
            td_box,
            td_plane,
            td_sphere,
            td_cylinder,
            td_cone,
            td_torus,
            td_capsule,
            td_icosphere,
            td_tris: HashMap::new(),
            td_inst_buf,
            td_inst_cap: 64,
            td_shadow_layout,
            td_shadow: None,
            last_3d_draws: 0,
            last_3d_instances: 0,
            td_textures: HashMap::new(),
            td_texture_revision: 0,
            td_versions: HashMap::new(),
            td_hdris: HashMap::new(),
            td_skies: HashMap::new(),
            td_hdri_revision: 0,
            td_custom_shaders: HashMap::new(),
            td_shader_revision: 0,
            td_mat_layout,
            td_mat_sampler,
            td_env_sampler,
            td_flat_normal_view,
            td_black_view,
            td_default_mat_bind,
            td_mat_binds: HashMap::new(),
            td_post_layout,
            td_post_buf,
            td_post_sampler,
            td_hdr_targets: Vec::new(),
            dummy_depth_array,
            dummy_depth,
            dummy_cube,
            dummy_env_cube,
            td_shadow_sampler: shadow_sampler,
            depth: None,
            last_size: (1, 1),
            last_3d_meshes: 0,
            comp,
            draw_slots: Vec::new(),
            active_draw_slots: Vec::new(),
            targets: Vec::new(),
            target_clock: 0,
            next_target_uid: 1,
            last_layers: 0,
            rendering_layer: false,
            frame: 0,
            capture: None,
            queued: None,
            layer_cache: Vec::new(),
            no_reuse: false,
            stats: FrameStats::default(),
            timing: None,
            last_flat: None,
            retained: None,
            small_changes: 0,
        }
    }

    fn make_globals_bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, globals_buf: &wgpu::Buffer, inst_buf: &wgpu::Buffer, webgl2: bool) -> wgpu::BindGroup {
        // A dynamic-offset binding must declare the exact chunk size: binding the
        // whole buffer would leave no room to offset without running past its end.
        let inst_res = if webgl2 {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: inst_buf, offset: 0, size: NonZeroU64::new(COMPAT_INST_CHUNK_BYTES) })
        } else {
            inst_buf.as_entire_binding()
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix globals bind"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: inst_res },
            ],
        })
    }

    #[inline]
    fn td_frame_slot(&self) -> u64 {
        align_to(std::mem::size_of::<FrameU>(), self.td_align) as u64
    }

    #[inline]
    fn td_mesh_slot(&self) -> u64 {
        align_to(std::mem::size_of::<MeshU>(), self.td_align) as u64
    }

    #[inline]
    fn td_post_slot(&self) -> u64 {
        align_to(std::mem::size_of::<PostU>(), self.td_align) as u64
    }

    fn ensure_td_post_capacity(&mut self, slots: usize) {
        let ps = self.td_post_slot();
        let need = (slots.max(1) as u64) * ps;
        if self.td_post_buf.size() >= need {
            return;
        }
        let mut cap = self.td_post_buf.size().max(ps);
        while cap < need {
            cap *= 2;
        }
        self.td_post_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix 3d post uniform"),
            size: cap,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
    }

    fn make_post_bind(
        &self,
        src: &wgpu::TextureView,
        bloom: &wgpu::TextureView,
        ssao: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let ps = NonZeroU64::new(self.td_post_slot()).unwrap();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix 3d post bind"),
            layout: &self.td_post_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.td_post_buf, offset: 0, size: Some(ps) }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(bloom) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.td_post_sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(ssao) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(depth) },
            ],
        })
    }

    fn ensure_hdr_target(&mut self, width: u32, height: u32, want_samples: u32) -> usize {
        let w = width.max(1);
        let h = height.max(1);
        let (format, samples) = if self.webgl2 {
            (self.format, 1)
        } else {
            (wgpu::TextureFormat::Rgba16Float, if want_samples >= 4 { 4 } else { 1 })
        };
        if let Some(pos) = self.td_hdr_targets.iter().position(|t| t.width == w && t.height == h && t.samples == samples && t.format == format) {
            return pos;
        }
        if self.td_hdr_targets.len() >= 4 {
            self.td_hdr_targets.remove(0);
        }
        let make_color = |tw: u32, th: u32, sc: u32, extra_usage: wgpu::TextureUsages, label: &str| {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: sc,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | extra_usage,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            (tex, view)
        };
        let (msaa_tex, msaa_view) = if samples > 1 {
            let (t, v) = make_color(w, h, samples, wgpu::TextureUsages::empty(), "rendrix 3d hdr msaa");
            (Some(t), Some(v))
        } else {
            (None, None)
        };
        let (resolve_tex, resolve_view) = make_color(w, h, 1, wgpu::TextureUsages::COPY_SRC, "rendrix 3d hdr resolve");
        // The smaller copies blur what rough glass and rough mirrors show.
        let snapshot_mips = if self.webgl2 { 1 } else { (w.min(h).ilog2() + 1).min(6) };
        let opaque_copy_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix 3d opaque copy"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: snapshot_mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let opaque_copy_view = opaque_copy_tex.create_view(&Default::default());
        let opaque_mips = (0..snapshot_mips).map(|m| opaque_copy_tex.create_view(&wgpu::TextureViewDescriptor { base_mip_level: m, mip_level_count: Some(1), ..Default::default() })).collect();
        let depth_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix 3d hdr depth"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24Plus,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());
        let depth_1x_tex = make_depth(&self.device, w, h, "rendrix 3d depth 1x");
        let depth_1x_view = depth_1x_tex.create_view(&Default::default());
        let sw = (w / 2).max(1);
        let sh = (h / 2).max(1);
        let (sr_t, sr_v) = make_color(sw, sh, 1, wgpu::TextureUsages::empty(), "rendrix 3d ssao raw");
        let (sb_t, sb_v) = make_color(sw, sh, 1, wgpu::TextureUsages::empty(), "rendrix 3d ssao blur");
        let bloom_mips = std::array::from_fn(|i| {
            let shift = (i + 1) as u32;
            let mw = (w >> shift).max(1);
            let mh = (h >> shift).max(1);
            let (t, v) = make_color(mw, mh, 1, wgpu::TextureUsages::empty(), "rendrix 3d bloom mip");
            (t, v, mw, mh)
        });
        self.td_hdr_targets.push(TdHdrTarget {
            width: w,
            height: h,
            samples,
            format,
            msaa_tex,
            msaa_view,
            resolve_tex,
            resolve_view,
            opaque_copy_tex,
            opaque_copy_view,
            opaque_mips,
            extra: HashMap::new(),
            depth_tex,
            depth_view,
            depth_1x_tex,
            depth_1x_view,
            ssao_raw: (sr_t, sr_v, sw, sh),
            ssao_blur: (sb_t, sb_v, sw, sh),
            bloom_mips,
        });
        self.td_hdr_targets.len() - 1
    }

    /// A target that belongs to an HDR target but is only made when a scene needs it.
    fn extra_target(&mut self, idx: usize, name: &'static str, w: u32, h: u32, depth: bool) -> wgpu::TextureView {
        let format = self.td_hdr_targets[idx].format;
        let device = &self.device;
        let make = || {
            let tex = if depth {
                make_depth(device, w, h, name)
            } else {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(name),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
            };
            (tex.create_view(&Default::default()), w, h)
        };
        self.td_hdr_targets[idx].extra.entry(name).or_insert_with(make).0.clone()
    }

    /// The sky cube of a scene, and whether it has to be drawn again.
    fn sky_cube(&mut self, id: crate::scene3d::SceneId, scene: &crate::scene3d::Scene) -> (wgpu::TextureView, bool) {
        let env = &scene.environment;
        let mut key = [0u32; 20];
        let fields = env.sky_color.iter().chain(&env.horizon_color).chain(&env.ground_color).chain(&env.sun_dir).chain(&env.sun_color);
        for (k, v) in key.iter_mut().zip(fields.copied().chain([env.sun_intensity, env.clouds, env.cloud_speed, env.aurora, scene.post.decodes_colors() as u8 as f32 + env.space as u8 as f32 * 2.0])) {
            *k = v.to_bits();
        }
        let drifts = (env.clouds > 0.0 && env.cloud_speed > 0.0) || env.aurora > 0.0;
        if let Some(sky) = self.td_skies.get_mut(&id) {
            // Reflections of a drifting sky follow it a few times a second.
            let stale = sky.key != key || (drifts && (scene.time - sky.time).abs() > 0.2);
            if stale {
                (sky.key, sky.time) = (key, scene.time);
            }
            return (sky.view.clone(), stale);
        }
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix 3d sky cube"),
            size: wgpu::Extent3d { width: SKY_CUBE_SIZE, height: SKY_CUBE_SIZE, depth_or_array_layers: 6 },
            mip_level_count: SKY_CUBE_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let cube = |base_mip_level: u32, mips: u32| tex.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), base_mip_level, mip_level_count: Some(mips), ..Default::default() });
        let mips = (0..SKY_CUBE_MIPS)
            .map(|mip| {
                let faces = std::array::from_fn(|face| {
                    tex.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_mip_level: mip,
                        mip_level_count: Some(1),
                        base_array_layer: face as u32,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                });
                (cube(mip, 1), faces)
            })
            .collect();
        let view = cube(0, SKY_CUBE_MIPS);
        self.td_skies.insert(id, TdSky { key, time: scene.time, view: view.clone(), mips });
        (view, true)
    }

    fn material_bind(&mut self, keys: [Option<TextureKey>; 5]) -> wgpu::BindGroup {
        if keys.iter().all(|k| k.is_none()) {
            return self.td_default_mat_bind.clone();
        }
        if let Some(bg) = self.td_mat_binds.get(&keys) {
            return bg.clone();
        }
        let v0 = keys[0].and_then(|k| self.td_textures.get(&k)).map(|t| &t.view).unwrap_or(&self.white_view);
        let v1 = keys[1].and_then(|k| self.td_textures.get(&k)).map(|t| &t.view).unwrap_or(&self.td_flat_normal_view);
        let v2 = keys[2].and_then(|k| self.td_textures.get(&k)).map(|t| &t.view).unwrap_or(&self.white_view);
        let v3 = keys[3].and_then(|k| self.td_textures.get(&k)).map(|t| &t.view).unwrap_or(&self.white_view);
        let v4 = keys[4].and_then(|k| self.td_textures.get(&k)).map(|t| &t.view).unwrap_or(&self.white_view);
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix 3d mat bind"),
            layout: &self.td_mat_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(v0) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(v1) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(v2) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(v3) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(v4) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&self.td_mat_sampler) },
            ],
        });
        self.td_mat_binds.entry(keys).or_insert(bg).clone()
    }

    fn resolve_gpu_mesh(&self, geom: TdGeom) -> Option<&GpuMesh> {
        Some(match geom {
            TdGeom::Box => &self.td_box,
            TdGeom::Plane => &self.td_plane,
            TdGeom::Sphere => &self.td_sphere,
            TdGeom::Cylinder => &self.td_cylinder,
            TdGeom::Cone => &self.td_cone,
            TdGeom::Torus => &self.td_torus,
            TdGeom::Capsule => &self.td_capsule,
            TdGeom::Icosphere => &self.td_icosphere,
            TdGeom::Tris(key) => self.td_tris.get(&key)?,
        })
    }

    fn make_td_shadow_bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        frame_buf: &wgpu::Buffer,
        mesh_buf: &wgpu::Buffer,
        joint_buf: &wgpu::Buffer,
        frame_slot: NonZeroU64,
        mesh_slot: NonZeroU64,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix 3d shadow bind"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: frame_buf, offset: 0, size: Some(frame_slot) }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: mesh_buf, offset: 0, size: Some(mesh_slot) }),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: joint_buf,
                        offset: 0,
                        size: NonZeroU64::new(JOINT_PALETTE_BYTES),
                    }),
                },
            ],
        })
    }

    fn make_td_bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        frame_buf: &wgpu::Buffer,
        mesh_buf: &wgpu::Buffer,
        joint_buf: &wgpu::Buffer,
        frame_slot: NonZeroU64,
        mesh_slot: NonZeroU64,
        dir_view: &wgpu::TextureView,
        cube_view: &wgpu::TextureView,
        spot_view: &wgpu::TextureView,
        env_cube_view: &wgpu::TextureView,
        opaque_copy_view: &wgpu::TextureView,
        scene_depth_view: &wgpu::TextureView,
        shadow_sampler: &wgpu::Sampler,
        env_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix 3d bind"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: frame_buf, offset: 0, size: Some(frame_slot) }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: mesh_buf, offset: 0, size: Some(mesh_slot) }),
                },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(dir_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(shadow_sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(cube_view) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(shadow_sampler) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(spot_view) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(env_cube_view) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(env_sampler) },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(opaque_copy_view) },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: joint_buf,
                        offset: 0,
                        size: NonZeroU64::new(JOINT_PALETTE_BYTES),
                    }),
                },
                wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(scene_depth_view) },
            ],
        })
    }

    /// Grow the 3D uniform and joint-palette buffers when capacity is exceeded.
    fn ensure_td_capacity(&mut self, frames: usize, meshes: usize, instances: usize, palettes: usize) {
        let (fs, ms) = (self.td_frame_slot(), self.td_mesh_slot());
        let need_f = (frames.max(1) as u64) * fs;
        let need_m = (meshes.max(1) as u64) * ms;
        let need_i = (instances.max(1) as u64) * INST3_BYTES as u64;
        let need_j = (palettes.max(1) as u64) * JOINT_PALETTE_BYTES;
        if self.td_inst_buf.size() < need_i {
            let mut cap = self.td_inst_cap.max(1);
            while (cap as u64) * (INST3_BYTES as u64) < need_i {
                cap *= 2;
            }
            self.td_inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix 3d instances"),
                size: (cap as u64) * INST3_BYTES as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.td_inst_cap = cap;
        }
        if self.td_frame_buf.size() < need_f {
            let mut cap = self.td_frame_buf.size().max(fs);
            while cap < need_f {
                cap *= 2;
            }
            self.td_frame_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix 3d frame"),
                size: cap,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if self.td_mesh_buf.size() < need_m {
            let mut cap = self.td_mesh_buf.size().max(ms);
            while cap < need_m {
                cap *= 2;
            }
            self.td_mesh_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix 3d mesh"),
                size: cap,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if self.td_joint_buf.size() < need_j {
            let mut cap = self.td_joint_buf.size().max(JOINT_PALETTE_BYTES);
            while cap < need_j {
                cap *= 2;
            }
            self.td_joint_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix 3d joint palette"),
                size: cap,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
    }

    /// The shadow-map views current for this renderer: `(dir_array, point_cube, spot_2d)`.
    fn shadow_views(&self) -> (wgpu::TextureView, wgpu::TextureView, wgpu::TextureView) {
        match &self.td_shadow {
            Some(shadow) => (shadow.dir_view.clone(), shadow.cube_view.clone(), shadow.spot_view.clone()),
            None => (
                self.dummy_depth_array.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() }),
                self.dummy_cube.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() }),
                self.dummy_depth.create_view(&Default::default()),
            ),
        }
    }

    /// Rebuild the shadow targets when a scene asks for a different edge length:
    /// 3-cascade directional array (`size`), spot map (`size / 2`), and point cube (`size / 2`).
    fn ensure_shadow_targets(&mut self, size: u32) {
        let size = size.clamp(16, 8192).next_power_of_two();
        if self.td_shadow.as_ref().is_some_and(|s| s.size == size) {
            return;
        }
        let face = (size / 2).max(64);
        let dir = make_depth_array(&self.device, size, 3, "rendrix csm shadow");
        let spot = make_depth(&self.device, face, face, "rendrix spot shadow");
        let cube = make_depth_cube(&self.device, face, "rendrix point shadow");
        let dir_view = dir.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let cascade_views = std::array::from_fn(|i| {
            dir.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i as u32,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        let spot_view = spot.create_view(&Default::default());
        let cube_view = cube.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });
        let face_views = std::array::from_fn(|i| {
            cube.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i as u32,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        self.td_shadow = Some(TdShadow { size, dir, spot, cube, dir_view, cascade_views, spot_view, cube_view, face_views });
    }

    /// One depth-only pass (shadow map or camera depth) supporting GPU skinning. `keep` adds to
    /// the depth that is already there.
    fn draw_depth_pass(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        shadow_bind: &wgpu::BindGroup,
        frame_off: u32,
        ms: u64,
        meshes: &[TdMeshSlot],
        only_shadow_casters: bool,
        keep: bool,
    ) {
        let shadow_pipe = self.td_pipelines.shadow(&self.device);
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(if only_shadow_casters { "rendrix 3d shadow pass" } else { "rendrix 3d depth prepass" }),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations { load: if keep { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(1.0) }, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&shadow_pipe);
        pass.set_vertex_buffer(1, self.td_inst_buf.slice(..));
        for m in meshes {
            if only_shadow_casters && !m.cast_shadow {
                continue;
            }
            let Some(gpu) = self.resolve_gpu_mesh(m.geom) else { continue };
            let mesh_off = (m.slot as u64 * ms) as u32;
            pass.set_bind_group(0, shadow_bind, &[frame_off, mesh_off, m.joints]);
            pass.set_vertex_buffer(0, gpu.vbuf.slice(..));
            pass.set_index_buffer(gpu.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..gpu.count, 0, m.inst_first..m.inst_first + m.inst_count);
        }
    }

    /// Glyph-atlas recycles so far (each one LRU-repacked the atlas and re-uploaded).
    pub fn atlas_evictions(&self) -> u32 {
        self.atlas.evictions
    }

    /// Atlas generation: bumped on every eviction; used to detect mid-frame clears.
    pub fn atlas_generation(&self) -> u64 {
        self.atlas.generation
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Upload straight-alpha RGBA8 pixels; returns a handle for [`ImageItem`].
    pub fn upload_image(&mut self, rgba: &[u8], width: u32, height: u32) -> ImageId {
        let id = self.next_image;
        self.next_image += 1;
        self.upload_image_as(id, rgba, width, height);
        id
    }

    /// Premultiply straight-alpha RGBA8 in place (shared by image and canvas uploads; the
    /// premultiplied-alpha blend contract lives in the pipeline descriptor, never per-texture).
    fn premultiply(rgba: &mut [u8]) {
        for px in rgba.chunks_exact_mut(4) {
            let a = px[3] as u32;
            px[0] = (px[0] as u32 * a / 255) as u8;
            px[1] = (px[1] as u32 * a / 255) as u8;
            px[2] = (px[2] as u32 * a / 255) as u8;
        }
    }

    /// Build a `(w+2)x(h+2)` premultiplied buffer with the edge pixels replicated
    /// into a 1px gutter. LINEAR sampling at an image's border then never mixes in
    /// transparent black or a neighbouring image's pixels.
    fn pad_edges(pm: &[u8], w: u32, h: u32) -> Vec<u8> {
        let (w, h) = (w as usize, h as usize);
        let mut out = vec![0u8; (w + 2) * (h + 2) * 4];
        for j in 0..h + 2 {
            let sj = j.saturating_sub(1).min(h - 1);
            for i in 0..w + 2 {
                let si = i.saturating_sub(1).min(w - 1);
                let src = (sj * w + si) * 4;
                let dst = (j * (w + 2) + i) * 4;
                out[dst..dst + 4].copy_from_slice(&pm[src..src + 4]);
            }
        }
        out
    }

    /// Upload under a caller-chosen id (the engine owns id allocation).
    pub fn upload_image_as(&mut self, id: ImageId, rgba: &[u8], width: u32, height: u32) {
        self.touch_image(id);
        let mut pm = rgba.to_vec();
        Self::premultiply(&mut pm);
        // Canvas ids (high bit set) own a dynamic texture that `upload_canvas` /
        // `update_canvas_region` write into directly, so they must keep the dedicated
        // texture path. Small ordinary images share the image atlas; oversized images
        // and images that no longer fit use the one-texture-per-image fallback.
        if id & CANVAS_ID_FLAG == 0 && width > 0 && height > 0
            && width <= IMAGE_ATLAS_MAX && height <= IMAGE_ATLAS_MAX
        {
            if let Some((x, y)) = self.image_atlas.alloc(id, width, height) {
                let padded = Self::pad_edges(&pm, width, height);
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &self.image_atlas.texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
                    &padded,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some((width + 2) * 4), rows_per_image: Some(height + 2) },
                    wgpu::Extent3d { width: width + 2, height: height + 2, depth_or_array_layers: 1 },
                );
                // Drop a stale dedicated texture from an earlier (e.g. larger) upload.
                self.images.remove(&id);
                return;
            }
        }
        // Fallback: canvases, images over IMAGE_ATLAS_MAX, or an atlas with no room
        // left. If this id previously lived in the atlas, invalidate that slot so
        // flattening cannot reference stale pixels.
        self.image_atlas.slots.remove(&id);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix image"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            &pm,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        let view = texture.create_view(&Default::default());
        self.insert_image(id, view, Some(texture), width, height, false);
    }

    fn insert_image(&mut self, id: ImageId, view: wgpu::TextureView, texture: Option<wgpu::Texture>, width: u32, height: u32, opaque: bool) {
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix image bind"),
            layout: &self.tex_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) }],
        });
        self.images.insert(id, ImageTex { bind, view, texture, width, height, opaque });
    }

    /// Pixels behind `id` changed; cached layers that show it are stale.
    fn touch_image(&mut self, id: ImageId) {
        self.image_clock += 1;
        self.image_revs.insert(id, self.image_clock);
    }

    /// The texture to overwrite in place when `id` has one of this size.
    fn own_texture(&self, id: ImageId, width: u32, height: u32) -> Option<&wgpu::Texture> {
        self.images.get(&id).filter(|t| t.width == width && t.height == height).and_then(|t| t.texture.as_ref())
    }

    /// Composite a canvas straight from a texture on this renderer's device: premultiplied, and
    /// drawn by the time this frame is submitted. Nothing is copied.
    pub fn bind_canvas(&mut self, node: u32, view: &wgpu::TextureView, width: u32, height: u32, opaque: bool) {
        let id = crate::display::canvas_image_id(node);
        self.touch_image(id);
        if !self.images.get(&id).is_some_and(|t| t.view == *view && t.opaque == opaque) {
            self.insert_image(id, view.clone(), None, width, height, opaque);
        }
    }

    // A renderer never consumes another renderer's uploads. Compare one stamp
    // on steady frames and upload only changed materials on a new generation.
    fn sync_materials(&mut self, store: Option<&crate::SceneStore>) {
        let revision = store.map_or(0, |s| s.texture_revision);
        if revision == self.td_texture_revision {
            return;
        }
        self.td_versions.retain(|id, _| {
            let keep = store.is_some_and(|s| s.textures.contains_key(id));
            if !keep {
                self.td_textures.remove(id);
            }
            keep
        });
        if let Some(store) = store {
            for (&id, tex) in &store.textures {
                if self.td_versions.get(&id) != Some(&tex.revision) {
                    self.upload_material(id, &tex.rgba, tex.width, tex.height);
                    self.td_versions.insert(id, tex.revision);
                }
            }
        }
        self.td_mat_binds.clear();
        self.td_texture_revision = revision;
    }

    /// Upload any new or updated PMREM HDRI cubemaps from the scene store.
    fn sync_hdris(&mut self, store: Option<&crate::SceneStore>) {
        let revision = store.map_or(0, |s| s.hdri_revision);
        if revision == self.td_hdri_revision {
            return;
        }
        self.td_hdris.retain(|id, _| store.is_some_and(|s| s.hdris.contains_key(id)));
        if let Some(store) = store {
            for (&id, hdri) in &store.hdris {
                if self.td_hdris.get(&id).is_some_and(|e| e.3 == hdri.revision) {
                    continue;
                }
                let size = hdri.size.max(1);
                let mip_count = if self.webgl2 { 1 } else { hdri.mip_levels.max(1) };
                let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("rendrix 3d hdri pmrem"),
                    size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
                    mip_level_count: mip_count,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                for mip in 0..mip_count as usize {
                    let mw = (size >> mip).max(1);
                    if let Some(faces) = hdri.mips.get(mip) {
                        for face in 0..6u32 {
                            self.queue.write_texture(
                                wgpu::TexelCopyTextureInfo {
                                    texture: &tex,
                                    mip_level: mip as u32,
                                    origin: wgpu::Origin3d { x: 0, y: 0, z: face },
                                    aspect: wgpu::TextureAspect::All,
                                },
                                &faces[face as usize],
                                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(mw * 8), rows_per_image: Some(mw) },
                                wgpu::Extent3d { width: mw, height: mw, depth_or_array_layers: 1 },
                            );
                        }
                    }
                }
                let view = tex.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::Cube),
                    ..Default::default()
                });
                let max_mip = mip_count.saturating_sub(1);
                self.td_hdris.insert(id, (tex, view, max_mip, hdri.revision));
            }
        }
        self.td_hdri_revision = revision;
    }

    /// Compile any new or updated custom WGSL 3D material shaders against the shared scene3d prefix.
    fn sync_custom_shaders(&mut self, store: Option<&crate::SceneStore>) {
        let revision = store.map_or(0, |s| s.shader_revision);
        if revision == self.td_shader_revision {
            return;
        }
        self.td_custom_shaders.retain(|id, _| store.is_some_and(|s| s.custom_shaders.contains_key(id)));
        self.td_pipelines.custom.clear();
        if let Some(store) = store {
            let prefix = td_shader_prefix();
            for (&id, (wgsl, rev)) in &store.custom_shaders {
                if self.td_custom_shaders.get(&id).is_some_and(|e| e.1 == *rev) {
                    continue;
                }
                let full_src = format!(
                    "{prefix}\n{wgsl}\n@fragment\nfn fs_main(in: VSOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {{\n    return fs_custom(in, front_facing);\n}}\n"
                );
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.device.push_error_scope(wgpu::ErrorFilter::Validation);
                    let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("rendrix 3d custom shader"),
                        source: wgpu::ShaderSource::Wgsl(full_src.into()),
                    });
                    if let Some(err) = pollster::block_on(self.device.pop_error_scope()) {
                        eprintln!("rendrix 3d custom shader {id} validation error: {err}");
                    } else {
                        self.td_custom_shaders.insert(id, (module, *rev));
                    }
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("rendrix 3d custom shader"),
                        source: wgpu::ShaderSource::Wgsl(full_src.into()),
                    });
                    self.td_custom_shaders.insert(id, (module, *rev));
                }
            }
        }
        self.td_shader_revision = revision;
    }

    /// Upload a material texture into a dedicated mipmapped GPU texture.
    pub fn upload_3d_texture(&mut self, id: u32, rgba: &[u8], width: u32, height: u32) {
        self.upload_material(TextureKey::Script(id), rgba, width, height);
    }

    fn upload_material(&mut self, id: TextureKey, rgba: &[u8], width: u32, height: u32) {
        let mip_count = if self.webgl2 {
            1
        } else {
            ((width.max(height) as f32).log2().floor() as u32 + 1).max(1)
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix 3d material texture"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut cur_w = width;
        let mut cur_h = height;
        let mut cur_data = rgba.to_vec();
        for level in 0..mip_count {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: level, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &cur_data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(cur_w * 4), rows_per_image: Some(cur_h) },
                wgpu::Extent3d { width: cur_w, height: cur_h, depth_or_array_layers: 1 },
            );
            if level + 1 < mip_count {
                let nw = (cur_w / 2).max(1);
                let nh = (cur_h / 2).max(1);
                let mut next = vec![0u8; (nw * nh * 4) as usize];
                for y in 0..nh {
                    let sy0 = (y * 2).min(cur_h - 1);
                    let sy1 = (y * 2 + 1).min(cur_h - 1);
                    for x in 0..nw {
                        let sx0 = (x * 2).min(cur_w - 1);
                        let sx1 = (x * 2 + 1).min(cur_w - 1);
                        let p00 = ((sy0 * cur_w + sx0) * 4) as usize;
                        let p10 = ((sy0 * cur_w + sx1) * 4) as usize;
                        let p01 = ((sy1 * cur_w + sx0) * 4) as usize;
                        let p11 = ((sy1 * cur_w + sx1) * 4) as usize;
                        let dst = ((y * nw + x) * 4) as usize;
                        for c in 0..4 {
                            next[dst + c] = ((cur_data[p00 + c] as u32
                                + cur_data[p10 + c] as u32
                                + cur_data[p01 + c] as u32
                                + cur_data[p11 + c] as u32
                                + 2)
                                >> 2) as u8;
                        }
                    }
                }
                cur_w = nw;
                cur_h = nh;
                cur_data = next;
            }
        }
        let view = texture.create_view(&Default::default());
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix 3d texture bind"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.td_textures.insert(id, ImageTex { bind, view, texture: Some(texture), width, height, opaque: false });
        self.td_mat_binds.clear();
    }

    pub fn image_size(&self, id: ImageId) -> Option<(u32, u32)> {
        self.images.get(&id).map(|i| (i.width, i.height))
            .or_else(|| self.image_atlas.slots.get(&id).map(|&(_, _, w, h)| (w, h)))
    }

    pub fn free_image(&mut self, id: ImageId) {
        self.images.remove(&id);
        self.image_atlas.slots.remove(&id);
        if self.image_atlas.slots.is_empty() {
            self.image_atlas.cursor_x = 0;
            self.image_atlas.cursor_y = 0;
            self.image_atlas.row_h = 0;
        }
        self.image_revs.remove(&id);
    }

    // ---- Canvas 2D targets (A3) ------------------------------------------------------------
    //
    // One GPU texture per `<canvas>`, keyed by `canvas_image_id(node)` so ids never collide
    // with decoded images (which count up from 1). Managed by the platform shell: create on
    // first draw, recreate when `width`/`height` attributes change, re-upload otherwise.
    // Dirty-region re-upload (`update_canvas_region`) is cheaper than a full re-upload when the
    // union of a frame's draws covers less than roughly half the bitmap; the shell picks via
    // `CanvasUpload::dirty`.

    /// Full upload (or recreate on size change) of a canvas bitmap. Zero-size is a no-op:
    /// zero-area canvases are never composited and own no texture.
    pub fn upload_canvas(&mut self, node: u32, rgba: &[u8], width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.replace_image(crate::display::canvas_image_id(node), rgba, width, height);
    }

    /// Overwrite the texture of `id`, recreating it when the size changed.
    fn replace_image(&mut self, id: ImageId, rgba: &[u8], width: u32, height: u32) {
        let Some(texture) = self.own_texture(id, width, height) else {
            self.upload_image_as(id, rgba, width, height);
            return;
        };
        let mut pm = rgba.to_vec();
        Self::premultiply(&mut pm);
        self.queue.write_texture(
            texture.as_image_copy(),
            &pm,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.touch_image(id);
    }

    /// Re-upload only `region` (`[x, y, w, h]` in pixels) of a same-size canvas bitmap.
    /// Falls back to a full upload when the texture is missing or the size changed.
    pub fn update_canvas_region(&mut self, node: u32, full: &[u8], full_w: u32, full_h: u32, region: [u32; 4]) {
        let id = crate::display::canvas_image_id(node);
        let Some(texture) = self.own_texture(id, full_w, full_h) else {
            self.upload_canvas(node, full, full_w, full_h);
            return;
        };
        let [x, y, w, h] = region;
        let (w, h) = (w.min(full_w.saturating_sub(x)), h.min(full_h.saturating_sub(y)));
        if w == 0 || h == 0 {
            return;
        }
        let mut pm = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let s = ((y + row) * full_w + x) as usize * 4;
            pm.extend_from_slice(&full[s..s + (w * 4) as usize]);
        }
        Self::premultiply(&mut pm);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            &pm,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.touch_image(id);
    }

    /// Drop a canvas texture (call when its element leaves the document).
    pub fn remove_canvas(&mut self, node: u32) {
        self.free_image(crate::display::canvas_image_id(node));
    }

    /// Upload a `<video>` frame, reusing (or recreating on size change) the texture that
    /// `video_image_id(node)` names: one texture per element, however many frames play.
    pub fn upload_video(&mut self, node: u32, rgba: &[u8], width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.replace_image(crate::display::video_image_id(node), rgba, width, height);
    }

    /// Drop a `<video>` element's texture (its element was released).
    pub fn clear_video(&mut self, node: u32) {
        self.free_image(crate::display::video_image_id(node));
    }

    /// Current GPU target size, if one exists.
    pub fn canvas_size(&self, node: u32) -> Option<(u32, u32)> {
        self.images.get(&crate::display::canvas_image_id(node)).map(|t| (t.width, t.height))
    }

    // ------------------------------------------------------------------------------------

    fn atlas_entry(&mut self, text: &mut TextSystem, key: cosmic_text::CacheKey) -> Option<AtlasEntry> {
        self.atlas.clock = self.atlas.clock.wrapping_add(1);
        let now = self.atlas.clock;
        if let Some(e) = self.atlas.map.get(&key) {
            if e.is_some() {
                self.atlas.recency.insert(key, now);
            }
            return *e;
        }
        let Some(r) = text.raster(key) else {
            self.atlas.map.insert(key, None);
            return None;
        };
        let (w, h) = (r.width + 1, r.height + 1);
        let size = self.atlas.size;
        if self.atlas.cursor_x + w > size {
            self.atlas.cursor_x = 0;
            self.atlas.cursor_y += self.atlas.row_h;
            self.atlas.row_h = 0;
        }
        if self.atlas.cursor_y + h > size {
            // Full: skip this glyph for the rest of the frame and recycle the
            // atlas at the next frame start. Deferring the clear (instead of
            // clearing here) guarantees no emitted instance references a stale
            // placement; the cost is a one-frame-missing glyph under extreme
            // text storms, never a wrong glyph.
            self.atlas.overflowed = true;
            return None;
        }
        let (x, y) = (self.atlas.cursor_x, self.atlas.cursor_y);
        self.atlas.cursor_x += w;
        self.atlas.row_h = self.atlas.row_h.max(h);
        // Zero-pad the 1px right/bottom gutter so linear filtering never bleeds stale pixels
        // left behind after a previous atlas overflow/eviction.
        let mut padded = vec![0u8; (w * h * 4) as usize];
        for row in 0..r.height as usize {
            let src = row * r.width as usize * 4;
            let dst = row * w as usize * 4;
            padded[dst..dst + r.width as usize * 4].copy_from_slice(&r.rgba[src..src + r.width as usize * 4]);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.atlas.texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            &padded,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let e = AtlasEntry { x, y, w: r.width, h: r.height, left: r.left, top: r.top, is_color: r.is_color };
        self.atlas.map.insert(key, Some(e));
        self.atlas.recency.insert(key, now);
        Some(e)
    }

    /// Recycle the glyph atlas if the previous frame overflowed it. Runs at frame
    /// start so in-flight instances never go stale.
    ///
    /// Per-glyph LRU: resident glyphs are re-uploaded newest-first into the fresh
    /// atlas until it is full; the coldest glyphs stay evicted and fault back in
    /// on demand. The 2x2 white block at the origin is never overwritten
    /// (allocation restarts at x=3), so shapes keep sampling it. Blank-glyph
    /// markers occupy no texture space and are always retained.
    fn begin_frame(&mut self, text: &mut TextSystem) {
        if !self.atlas.overflowed {
            return;
        }
        let live = lru_order(&self.atlas.recency);
        let blanks: Vec<cosmic_text::CacheKey> =
            self.atlas.map.iter().filter_map(|(k, v)| v.is_none().then_some(*k)).collect();
        self.atlas.map.clear();
        self.atlas.recency.clear();
        let (_nlive, _nblanks) = (live.len(), blanks.len());
        for k in blanks {
            self.atlas.map.insert(k, None);
        }
        self.atlas.cursor_x = 3;
        self.atlas.cursor_y = 0;
        self.atlas.row_h = 3;
        self.atlas.evictions += 1;
        self.atlas.generation += 1;
        self.atlas.overflowed = false;
        self.atlas.clock = self.atlas.clock.wrapping_add(1);
        for (key, used) in live {
            let Some(r) = text.raster(key) else {
                self.atlas.map.insert(key, None);
                continue;
            };
            let (w, h) = (r.width + 1, r.height + 1);
            let size = self.atlas.size;
            if self.atlas.cursor_x + w > size {
                self.atlas.cursor_x = 0;
                self.atlas.cursor_y += self.atlas.row_h;
                self.atlas.row_h = 0;
            }
            if self.atlas.cursor_y + h > size {
                // Still full: this and all colder glyphs stay evicted.
                continue;
            }
            let (x, y) = (self.atlas.cursor_x, self.atlas.cursor_y);
            self.atlas.cursor_x += w;
            self.atlas.row_h = self.atlas.row_h.max(h);
            let mut padded = vec![0u8; (w * h * 4) as usize];
            for row in 0..r.height as usize {
                let src = row * r.width as usize * 4;
                let dst = row * w as usize * 4;
                padded[dst..dst + r.width as usize * 4].copy_from_slice(&r.rgba[src..src + r.width as usize * 4]);
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.atlas.texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
                &padded,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            self.atlas.map.insert(key, Some(AtlasEntry { x, y, w: r.width, h: r.height, left: r.left, top: r.top, is_color: r.is_color }));
            self.atlas.recency.insert(key, used);
        }
    }

    /// Draw a display list into `target` (`size_px` physical pixels, `scale` device px per logical px).
    /// Every GPU pass of the frame is recorded into one encoder and submitted exactly once,
    /// in display-list order. Nested layer renders share this encoder via [`Self::render_inner`].
    /// Write what drawing samples and no upload provides. Every function that submits a frame
    /// starts here.
    fn prime(&mut self) {
        for (texture, side, pixels) in std::mem::take(&mut self.seed) {
            self.queue.write_texture(
                texture.as_image_copy(),
                &pixels[..(side * side * 4) as usize],
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(side * 4), rows_per_image: Some(side) },
                wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
            );
        }
    }

    pub fn render(&mut self, list: &DisplayList, text: &mut TextSystem, target: &wgpu::TextureView, size_px: (u32, u32), scale: f32) {
        if size_px.0 == 0 || size_px.1 == 0 {
            return;
        }
        self.prime();
        self.sync_materials(list.scenes.as_deref());
        self.sync_hdris(list.scenes.as_deref());
        self.sync_custom_shaders(list.scenes.as_deref());
        // Atlas recycling is only safe at the start of a TOP-LEVEL frame: nested
        // render() calls from render_layer share the outer frame's already-emitted
        // instances, and clearing/repacking the atlas mid-frame would leave those
        // instances pointing at stale glyph slots. Everything else (layer, instance
        // and batch counters) is per-frame bookkeeping that the top level owns too.
        if !self.rendering_layer {
            self.begin_frame(text);
            self.last_layers = 0;
            self.last_instances = 0;
            self.last_batches = 0;
            self.last_3d_meshes = 0;
            self.comp.slot_used = 0;
        }
        let started = web_time::Instant::now();
        self.frame += 1;
        let pixels = size_px.0 as u64 * size_px.1 as u64;
        self.stats = FrameStats { gpu_micros: self.read_timing(), pixels, damaged_pixels: pixels, ..Default::default() };
        if list.has_3d {
            self.last_flat = None;
            self.drop_retained();
        }
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rendrix frame") });
        let timed = self.timing.as_ref().is_some_and(|t| t.pending.is_none());
        if let Some(t) = self.timing.as_ref().filter(|_| timed) {
            t.stamp(&mut enc, 0);
        }
        self.render_inner(list, text, target, size_px, scale, &mut enc);
        self.flush_pass(&mut enc);
        if let Some(t) = self.timing.as_ref().filter(|_| timed) {
            t.stamp(&mut enc, 1);
            enc.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
            enc.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        self.queue.submit(Some(enc.finish()));
        if let Some(t) = self.timing.as_mut().filter(|_| timed) {
            let slot = Mapped::default();
            t.pending = Some(slot.clone());
            t.read.slice(..).map_async(wgpu::MapMode::Read, move |r| *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.is_ok()));
        }
        self.draw_slots.append(&mut self.active_draw_slots);
        self.last_size = size_px;
        // A layer that was not drawn this frame gives its textures back.
        for c in std::mem::take(&mut self.layer_cache) {
            if c.used == self.frame {
                self.layer_cache.push(c);
            } else {
                for t in c.tex.into_iter().chain(c.blur.map(|b| b.2)) {
                    self.release_target(t);
                }
            }
        }
        let cached = self.layer_cache.iter().map(CachedLayer::bytes).sum();
        let s = &mut self.stats;
        s.draws += self.last_batches + if self.last_3d_meshes > 0 { self.last_3d_draws } else { 0 };
        (s.instances, s.layers, s.meshes_3d, s.layer_cache_bytes) = (self.last_instances, self.last_layers, self.last_3d_meshes, cached);
        s.cpu_micros = started.elapsed().as_micros() as u64;
    }

    pub fn frame_stats(&self) -> FrameStats {
        self.stats
    }

    /// Bytes of the textures this renderer holds: glyphs, images, offscreen targets and cached layers.
    pub fn texture_bytes(&self) -> u64 {
        let atlases = 4 * (self.atlas.size as u64 * self.atlas.size as u64 + self.image_atlas.size as u64 * self.image_atlas.size as u64);
        let images: u64 = self.images.values().filter(|i| i.texture.is_some()).map(|i| 4 * i.width as u64 * i.height as u64).sum();
        let targets: u64 = self.targets.iter().chain(&self.retained).map(TargetTex::bytes).sum();
        atlases + images + targets + self.layer_cache.iter().map(CachedLayer::bytes).sum::<u64>()
    }

    /// Whether frames may reuse what earlier ones drew (cached layers, partial redraws). On by
    /// default; off, every frame is drawn from nothing, which benchmarks and tests compare against.
    pub fn set_reuse(&mut self, on: bool) {
        self.no_reuse = !on;
        self.last_flat = None;
        self.drop_retained();
    }

    /// Measure how long frames take on the GPU (`FrameStats::gpu_micros`). Returns whether the
    /// device can.
    pub fn set_timing(&mut self, on: bool) -> bool {
        if !on {
            self.timing = None;
        } else if self.timing.is_none() {
            self.timing = Timing::new(&self.device, &self.queue);
        }
        self.timing.is_some()
    }

    /// The last measurement that finished, without waiting for one.
    fn read_timing(&mut self) -> Option<f64> {
        let before = self.stats.gpu_micros;
        let t = self.timing.as_mut()?;
        let Some(slot) = &t.pending else { return before };
        let _ = self.device.poll(wgpu::PollType::Poll);
        let Some(ok) = *slot.lock().unwrap_or_else(|e| e.into_inner()) else { return before };
        t.pending = None;
        if !ok {
            return before;
        }
        let ticks: [u64; 2] = bytemuck::pod_read_unaligned(&t.read.slice(..).get_mapped_range());
        t.read.unmap();
        Some(ticks[1].saturating_sub(ticks[0]) as f64 * t.period / 1000.0)
    }

    fn drop_retained(&mut self) {
        self.small_changes = 0;
        if let Some(t) = self.retained.take() {
            self.release_target(t);
        }
    }

    /// Decide where a flat frame is drawn. `None`: straight to the caller's target. Otherwise into
    /// the retained page, the whole of it or only the returned area (which may be empty).
    ///
    /// The retained page is ours, so nothing here relies on what a swapchain image still holds.
    fn plan_flat(&mut self, insts: &[Inst], batches: &[Batch], size: (u32, u32), background: Color) -> Option<(TargetTex, Option<[u32; 4]>)> {
        let atlas = self.atlas.generation;
        let area = self
            .last_flat
            .as_ref()
            .filter(|f| f.size == size && f.background == background && f.atlas == atlas && f.textures.len() == batches.len() && f.textures.iter().zip(batches).all(|(t, b)| *t == b.tex))
            .map(|f| damage(&f.insts, insts, size));
        // When damage is empty the previous FlatFrame already holds the exact same
        // instances, textures, size, background and atlas generation; skip the copy.
        if area != Some([0, 0, 0, 0]) {
            let f = self.last_flat.get_or_insert_with(|| FlatFrame { insts: Vec::new(), textures: Vec::new(), size, background, atlas });
            f.insts.clear();
            f.insts.extend_from_slice(insts);
            f.textures.clear();
            f.textures.extend(batches.iter().map(|b| b.tex));
            (f.size, f.background, f.atlas) = (size, background, atlas);
        }
        let Some(area) = area.filter(|a| a[2] as u64 * a[3] as u64 * 5 < size.0 as u64 * size.1 as u64 * 2 && background.a >= 1.0) else {
            self.drop_retained();
            return None;
        };
        self.small_changes += 1;
        if let Some(t) = self.retained.take() {
            self.stats.damaged_pixels = area[2] as u64 * area[3] as u64;
            return Some((t, Some(area)));
        }
        (self.small_changes >= RETAIN_AFTER).then(|| (self.target(size.0, size.1), None))
    }

    /// Everything outside a layer's items that its pixels depend on, or `None` when they can
    /// change without any of it (3D scenes, animated effects).
    fn content_revisions(&self, items: &[Item]) -> Option<Vec<u64>> {
        if self.no_reuse {
            return None;
        }
        let mut out = Vec::new();
        let image = |id: ImageId| self.image_revs.get(&id).copied().unwrap_or(0);
        for i in items {
            match i {
                Item::Scene3D(_) => return None,
                Item::Image(i) => out.push(image(i.image)),
                Item::PushLayer(l) => {
                    out.extend(l.mask.as_ref().map(|m| image(m.image as ImageId)));
                    for e in &l.effects {
                        if e.animate || e.reads_pointer() || e.reads_backdrop() {
                            return None;
                        }
                        out.push(e.revision());
                    }
                }
                _ => {}
            }
        }
        Some(out)
    }

    /// The children of a layer in a texture of their own, from the cache when nothing about them
    /// changed. Hand both results to [`Self::finish_content`] once the layer is composited.
    fn layer_content(&mut self, list: DisplayList, text: &mut TextSystem, size: (u32, u32), scale: f32, enc: &mut wgpu::CommandEncoder) -> (TargetTex, Option<usize>) {
        let revs = self.content_revisions(&list.items);
        let (xf, skip) = leading_transform(&list.items);
        let found = revs.as_ref().and_then(|revs| {
            self.layer_cache.iter().position(|c| {
                c.size == size && c.scale == scale && c.revs == *revs && c.xf.iter().zip(&xf).all(|(a, b)| (a - b).abs() < 1.0 / 512.0) && c.items[c.skip..] == list.items[skip..]
            })
        });
        if let Some(i) = found {
            self.layer_cache[i].used = self.frame;
            if let Some(t) = self.layer_cache[i].tex.take() {
                self.stats.layers_reused += 1;
                return (t, Some(i));
            }
        }
        let t = self.target(size.0, size.1);
        let outer = std::mem::replace(&mut self.rendering_layer, true);
        self.render_inner(&list, text, &t.view, size, scale, enc);
        self.rendering_layer = outer;
        // Glyphs left out of a full atlas appear next frame.
        let whole = !self.atlas.overflowed;
        match (found, revs) {
            (Some(i), _) if whole && self.layer_cache.iter().map(CachedLayer::bytes).sum::<u64>() + t.bytes() <= LAYER_CACHE_BYTES => (t, Some(i)),
            (None, Some(revs)) if whole => {
                self.layer_cache.push(CachedLayer { xf, skip, items: list.items, revs, size, scale, tex: None, blur: None, used: self.frame });
                (t, None)
            }
            _ => (t, None),
        }
    }

    fn finish_content(&mut self, t: TargetTex, slot: Option<usize>) {
        match slot {
            Some(i) => self.layer_cache[i].tex = Some(t),
            None => self.release_target(t),
        }
    }

    /// Run `effect` over a layer's content. `to_layer` maps box-local logical pixels to texels.
    ///
    /// The effect only reads `content` (and optionally `backdrop`) and writes a target of its own,
    /// so it goes ahead of the pass being collected instead of splitting it, unless that pass is
    /// what draws `content`.
    #[allow(clippy::too_many_arguments)]
    fn run_effect(
        &mut self,
        effect: &crate::effects::Effect,
        content: &TargetTex,
        backdrop: Option<&TargetTex>,
        layer_origin: [f32; 2],
        to_layer: Matrix,
        info: &LayerInfo,
        list: &DisplayList,
        scale: f32,
        enc: &mut wgpu::CommandEncoder,
    ) -> TargetTex {
        if self.queued.as_ref().is_some_and(|q| q.target == content.view || q.in_use.len() >= MAX_TARGETS / 2) {
            self.flush_pass(enc);
        }
        let in_use = self.queued.as_ref().map(|q| q.in_use.clone()).unwrap_or_default();
        let out = self.target_except(content.width, content.height, &in_use);
        let [a, b, c, d, x, y] = to_layer;
        let det = if (a * d - b * c).abs() < 1e-9 { 1e-9 } else { a * d - b * c };
        let inv = [d / det, -b / det, -c / det, a / det];
        let ptr_local = if list.pointer[0] > -1e5 {
            let dx = list.pointer[0] * scale - layer_origin[0] - x;
            let dy = list.pointer[1] * scale - layer_origin[1] - y;
            [inv[0] * dx + inv[2] * dy, inv[1] * dx + inv[3] * dy]
        } else {
            [-1e6, -1e6]
        };
        let bg_size = match backdrop {
            Some(bg) => [bg.width as f32, bg.height as f32],
            None => [1.0, 1.0],
        };
        let frame = crate::effects::Frame {
            fwd: [a, b, c, d],
            inv,
            origin: [x, y, content.width as f32, content.height as f32],
            bounds: [info.rect[2], info.rect[3], effect.margin, info.corner_shape.unwrap_or(1.0)],
            time: [effect.time(), det.abs().sqrt(), if list.pointer_down { 1.0 } else { 0.0 }, 0.0],
            pointer: [ptr_local[0], ptr_local[1], list.scroll[0], list.scroll[1]],
            backdrop: [layer_origin[0], layer_origin[1], bg_size[0], bg_size[1]],
            radii: info.radii,
        };
        let blurred = match backdrop {
            Some(bg) if effect.reads_backdrop_blur() => Some(self.blur_kawase(enc, &bg.view, (bg.width, bg.height), effect.backdrop_blur * scale)),
            _ => None,
        };
        let slot = self.take_comp_slot();
        let bg_view = backdrop.map(|bg| &bg.view).unwrap_or(&self.white_view);
        let blur_view = blurred.as_ref().map_or(bg_view, |b| &b.view);
        self.queue.write_buffer(&self.comp.slots[slot].u_buf, 0, bytemuck::bytes_of(&frame));
        effect.draw(enc, self.format, &self.comp.slots[slot].u_buf, &content.view, bg_view, blur_view, &self.comp.sampler, &out.view);
        self.stats.passes += 1;
        self.stats.draws += 1;
        if let Some(b) = blurred {
            self.release_target(b);
        }
        out
    }

    /// Record a display list into `enc` without submitting. The ordinary no-layer path
    /// remains a single flat pass; layered frames interleave flat runs, snapshots, blurs
    /// and composites in the original paint order.
    fn render_inner(&mut self, list: &DisplayList, text: &mut TextSystem, target: &wgpu::TextureView, size_px: (u32, u32), scale: f32, enc: &mut wgpu::CommandEncoder) {
        self.render_inner_opt(list, text, target, size_px, scale, enc, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_inner_opt(
        &mut self,
        list: &DisplayList,
        text: &mut TextSystem,
        target: &wgpu::TextureView,
        size_px: (u32, u32),
        scale: f32,
        enc: &mut wgpu::CommandEncoder,
        seed_from: Option<(&TargetTex, u32, u32)>,
    ) {
        if !list.has_layers && seed_from.is_none() && !(list.has_3d && scene_is_covered(&list.items)) {
            let mut slot = self.take_draw_slot();
            self.render_chunk(list, text, enc, target, None, size_px, scale, true, true, &mut slot);
            self.active_draw_slots.push(slot);
            return;
        }
        // Frames with a layer that reads what is behind it paint into an offscreen target we own.
        // That lets the layer sample the already-painted prefix with a single GPU memcpy instead of
        // re-rasterising the whole prefix, so N backdrop layers cost O(N) work, not O(N^2).
        // The finished frame is published to the caller's view once, with a 1:1 blit. Other frames
        // paint into that view right away.
        let segments = plan_segments(&list.items);
        let need_acc = segments.iter().any(|s| matches!(s, Segment::Layer { info, children, .. } if layer_reads_backdrop(info, children)));
        let own = need_acc.then(|| (self.target(size_px.0, size_px.1), self.target(size_px.0, size_px.1)));
        let out = own.as_ref().map_or(target, |(frame, _)| &frame.view);
        let first_is_flat = matches!(segments.first(), Some(Segment::Flat(_)));
        let allow_retained_first = first_is_flat
            && seed_from.is_none()
            && (need_acc || matches!(segments.first(), Some(Segment::Flat(s)) if s.items.len() > 32));
        if !self.rendering_layer && !allow_retained_first {
            self.last_flat = None;
            self.drop_retained();
        }
        if let Some((src, sx, sy)) = seed_from {
            self.flush_pass(enc);
            if let Some((frame, _)) = &own {
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { texture: &src.texture, mip_level: 0, origin: wgpu::Origin3d { x: sx, y: sy, z: 0 }, aspect: wgpu::TextureAspect::All },
                    frame.texture.as_image_copy(),
                    wgpu::Extent3d { width: size_px.0.min(src.width.saturating_sub(sx)), height: size_px.1.min(src.height.saturating_sub(sy)), depth_or_array_layers: 1 },
                );
            }
        } else if !first_is_flat {
            // Fold the clear into the first flat pass when one exists; only a layers-only
            // frame (or a frame starting with a layer) needs a standalone clear pass.
            self.clear_target(enc, out, list.background);
        }
        let mut backdrop_valid = false;
        let mut backdrop_dirty: Vec<[f32; 4]> = Vec::new();
        let mut backdrop_blur: Option<(u32, bool, TargetTex)> = None;
        let pixels = size_px.0 as u64 * size_px.1 as u64;
        for (i, seg) in segments.into_iter().enumerate() {
            match seg {
                Segment::Flat(s) => {
                    if let Some((_, _, t)) = backdrop_blur.take() {
                        self.flush_pass(enc);
                        self.release_target(t);
                    }
                    backdrop_valid = false;
                    backdrop_dirty.clear();
                    let sub = DisplayList {
                        scenes: list.scenes.clone(),
                        has_3d: s.items.iter().any(|i| matches!(i, Item::Scene3D(_))),
                        has_layers: false,
                        width: list.width,
                        height: list.height,
                        background: list.background,
                        items: s.items,
                        pointer: list.pointer,
                        pointer_down: list.pointer_down,
                        scroll: list.scroll,
                    };
                    let mut slot = self.take_draw_slot();
                    let clear_chunk = i == 0 && first_is_flat && seed_from.is_none();
                    let out_tex = own.as_ref().map(|(frame, _)| &frame.texture);
                    self.render_chunk(&sub, text, enc, out, out_tex, size_px, scale, clear_chunk, i == 0 && allow_retained_first, &mut slot);
                    self.active_draw_slots.push(slot);
                    if !self.rendering_layer && i > 0 {
                        self.stats.damaged_pixels = pixels;
                    }
                }
                Segment::Layer { info, open, children } => {
                    let reads_bg = layer_reads_backdrop(&info, &children);
                    let backdrop = if reads_bg {
                        own.as_ref().map(|(frame, acc)| {
                            let sample_box = if !info.backdrop.is_empty() || info.blend.reads_backdrop() || info.effects.iter().any(|e| e.reads_backdrop()) {
                                backdrop_sample_bounds(&info, &open, scale, size_px)
                            } else {
                                [0.0, 0.0, size_px.0 as f32, size_px.1 as f32]
                            };
                            let overlaps = backdrop_dirty.iter().any(|d| rects_overlap(sample_box, *d));
                            if !backdrop_valid || overlaps {
                                if let Some((_, _, t)) = backdrop_blur.take() {
                                    self.flush_pass(enc);
                                    self.release_target(t);
                                }
                                self.snapshot_frame(enc, frame, acc);
                                backdrop_valid = true;
                                backdrop_dirty.clear();
                            }
                            acc
                        })
                    } else {
                        None
                    };
                    let painted = self.render_layer(&info, &open, &children, list, text, out, backdrop, &mut backdrop_blur, enc, size_px, scale);
                    if let Some(pb) = painted {
                        if backdrop_valid {
                            backdrop_dirty.push(pb);
                        }
                        if !self.rendering_layer && self.stats.damaged_pixels < pixels {
                            let area = ((pb[2] - pb[0]).max(0.0) as u64) * ((pb[3] - pb[1]).max(0.0) as u64);
                            self.stats.damaged_pixels = self.stats.damaged_pixels.saturating_add(area).min(pixels);
                        }
                    }
                }
            }
        }
        if let Some((_, _, t)) = backdrop_blur.take() {
            self.flush_pass(enc);
            self.release_target(t);
        }
        if let Some((mut frame, acc)) = own {
            self.blit_frame(enc, &mut frame, target, size_px);
            self.release_target(acc);
            self.release_target(frame);
        }
    }

    /// Draw into `target` after everything drawn before, in the same pass if possible.
    fn queue_draws(&mut self, enc: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, clear: Option<wgpu::Color>, draws: impl IntoIterator<Item = QueuedDraw>) {
        if clear.is_some() || self.queued.as_ref().is_some_and(|q| q.target != *target) {
            self.flush_pass(enc);
        }
        self.queued.get_or_insert_with(|| QueuedPass { target: target.clone(), clear, draws: Vec::new(), in_use: Vec::new() }).draws.extend(draws);
    }

    fn flush_pass(&mut self, enc: &mut wgpu::CommandEncoder) {
        let Some(q) = self.queued.take() else { return };
        self.stats.passes += 1;
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rendrix pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &q.target,
                resolve_target: None,
                ops: wgpu::Operations { load: q.clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        let mut last: Option<&QueuedDraw> = None;
        for d in &q.draws {
            if last.is_none_or(|l| l.pipeline != d.pipeline) {
                pass.set_pipeline(&d.pipeline);
            }
            if last.is_none_or(|l| l.uniforms != d.uniforms || l.offset != d.offset) {
                pass.set_bind_group(0, &d.uniforms, d.offset.as_slice());
            }
            if last.is_none_or(|l| l.textures != d.textures) {
                pass.set_bind_group(1, &d.textures, &[]);
            }
            if last.is_none_or(|l| l.scissor != d.scissor) {
                let [x, y, w, h] = d.scissor;
                pass.set_scissor_rect(x, y, w, h);
            }
            pass.draw(0..4, d.instances.clone());
            last = Some(d);
        }
    }

    /// Draw one flat slice of a display list into the frame's shared encoder. The
    /// per-chunk `slot` owns the instance and 3D uniform buffers so later chunks cannot
    /// overwrite data still referenced by earlier passes in the same encoder.
    #[allow(clippy::too_many_arguments)]
    fn render_chunk(
        &mut self,
        list: &DisplayList,
        text: &mut TextSystem,
        enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        target_tex: Option<&wgpu::Texture>,
        size_px: (u32, u32),
        scale: f32,
        clear: bool,
        allow_retained: bool,
        slot: &mut DrawSlot,
    ) {
        let mut insts: Vec<Inst> = Vec::with_capacity(512);
        let mut batches: Vec<Batch> = Vec::new();
        let mut scenes: Vec<SceneDraw> = Vec::new();
        self.flatten(list, text, scale, &mut insts, &mut batches, &mut scenes);
        // Accumulate across every chunk of the frame (flat runs, layer children and
        // backdrop re-renders). The top-level `render` resets these to zero.
        self.last_instances += insts.len();
        self.last_batches += batches.len();
        self.last_size = size_px;

        let flat = clear && allow_retained && !self.rendering_layer && !list.has_layers && !list.has_3d && !self.webgl2 && !self.no_reuse;
        let retained = if flat { self.plan_flat(&insts, &batches, size_px, list.background) } else { None };
        let area = retained.as_ref().and_then(|r| r.1);
        let needs_draw = area.is_none_or(|a| a[2] > 0 && a[3] > 0);
        let page = insts.len() as u32;
        if needs_draw {
            if area.is_some() {
                // The background of the area being redrawn, in place of a clear.
                insts.push(Inst {
                    rect: [0.0, 0.0, size_px.0 as f32, size_px.1 as f32],
                    xf0: [1.0, 0.0, 0.0, 1.0],
                    clip: NO_CLIP,
                    uv: [1.0 / ATLAS_SIZE as f32, 1.0 / ATLAS_SIZE as f32, 0.0, 0.0],
                    clip_info: [0.0, 0.0, 1.0, 0.0],
                    c: [mul_alpha(list.background, 1.0), [0.0; 4], [0.0; 4], [0.0; 4]],
                    ..Default::default()
                });
            }

            // WebGL2 dynamic uniform offsets advance in multiples of `COMPAT_INST_CHUNK` (48)
            // and always draw from instance 0 of the selected chunk. Align every batch to a
            // chunk boundary so multi-batch frames never read earlier batches' instances.
            if self.webgl2 && batches.len() > 1 {
                let chunk = COMPAT_INST_CHUNK as usize;
                let mut aligned: Vec<Inst> = Vec::with_capacity(insts.len() + batches.len() * chunk);
                for b in &mut batches {
                    let rem = aligned.len() % chunk;
                    if rem != 0 {
                        aligned.resize(aligned.len() + (chunk - rem), Inst::default());
                    }
                    let new_start = aligned.len() as u32;
                    aligned.extend_from_slice(&insts[b.start as usize..b.end as usize]);
                    b.start = new_start;
                    b.end = aligned.len() as u32;
                }
                insts = aligned;
            }
            if insts.len() > slot.inst_cap {
                // Headroom growth: 25% + 256 instances of slack, rounded up, so a
                // frame that jitters around a power of two does not reallocate
                // every time it crosses the boundary.
                let want = insts.len() + insts.len() / 4 + 256;
                let mut cap = slot.inst_cap.max(1024);
                while cap < want {
                    cap *= 2;
                }
                slot.inst_cap = cap;
                slot.inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("rendrix instances"),
                    size: inst_buffer_size(slot.inst_cap, self.webgl2),
                    usage: inst_buffer_usage(self.webgl2),
                    mapped_at_creation: false,
                });
                // The globals bind group references the instance buffer, so it must
                // be recreated — once per regrow, not once per frame.
                slot.globals_bind = Self::make_globals_bind(&self.device, &self.g_layout, &slot.globals_buf, &slot.inst_buf, self.webgl2);
            }
            if !insts.is_empty() {
                self.queue.write_buffer(&slot.inst_buf, 0, bytemuck::cast_slice(&insts));
            }
            if slot.globals_size != Some(size_px) {
                self.queue.write_buffer(&slot.globals_buf, 0, bytemuck::bytes_of(&Globals { viewport: [size_px.0 as f32, size_px.1 as f32], pad: [0.0; 2] }));
                slot.globals_size = Some(size_px);
            }
        }

        let out = retained.as_ref().map_or(target, |r| &r.0.view);
        if let Some([x, y, w, h]) = area {
            self.flush_pass(enc);
            if w > 0 && h > 0 {
                self.stats.passes += 1;
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rendrix partial pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: out,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &slot.globals_bind, &[]);
                pass.set_scissor_rect(x, y, w, h);
                pass.set_bind_group(1, &self.atlas.bind, &[]);
                pass.draw(0..4, page..page + 1);
                for b in &batches {
                    let Some(bind) = self.batch_texture(b.tex) else { continue };
                    pass.set_bind_group(1, bind, &[]);
                    pass.draw(0..4, b.start..b.end);
                }
            }
        } else {
            let mut draws = Vec::with_capacity(batches.len());
            for b in &batches {
                let Some(textures) = self.batch_texture(b.tex) else { continue };
                let mut draw = |offset, instances| draws.push(QueuedDraw { pipeline: self.pipeline.clone(), uniforms: slot.globals_bind.clone(), offset, textures: textures.clone(), instances, scissor: [0, 0, size_px.0, size_px.1] });
                if !self.webgl2 {
                    draw(None, b.start..b.end);
                    continue;
                }
                // The shader reads a fixed 48-instance uniform array selected by a
                // dynamic offset. WebGL2 has no base-instance, so each chunk draws
                // from instance 0 and the offset selects the slice instead.
                let first = b.start / COMPAT_INST_CHUNK;
                let last = b.end.saturating_sub(1) / COMPAT_INST_CHUNK;
                for c in first..=last {
                    let start = b.start.max(c * COMPAT_INST_CHUNK);
                    let end = b.end.min((c + 1) * COMPAT_INST_CHUNK);
                    if start < end {
                        draw(Some((c as u64 * COMPAT_INST_CHUNK_BYTES) as u32), 0..(end - start));
                    }
                }
            }
            let bg = list.background;
            let clear = clear.then_some(wgpu::Color { r: bg.r as f64, g: bg.g as f64, b: bg.b as f64, a: bg.a as f64 });
            self.queue_draws(enc, out, clear, draws);
        }
        if let Some((mut t, _)) = retained {
            if let Some(dst_tex) = target_tex {
                self.flush_pass(enc);
                enc.copy_texture_to_texture(
                    t.texture.as_image_copy(),
                    dst_tex.as_image_copy(),
                    wgpu::Extent3d { width: size_px.0.min(t.width), height: size_px.1.min(t.height), depth_or_array_layers: 1 },
                );
            } else {
                self.blit_frame(enc, &mut t, target, size_px);
            }
            self.retained = Some(t);
        }
        // 3D viewports composite on top of the 2D frame in the same encoder, so
        // `render_to_rgba` captures them too. Pure-2D frames skip everything: no
        // store lock (flag check), no depth texture, no extra submit.
        if list.has_3d && !scenes.is_empty() {
            let dv = self.depth_view(size_px.0.max(1), size_px.1.max(1));
            std::mem::swap(&mut self.td_frame_buf, &mut slot.td_frame_buf);
            std::mem::swap(&mut self.td_mesh_buf, &mut slot.td_mesh_buf);
            std::mem::swap(&mut self.td_joint_buf, &mut slot.td_joint_buf);
            std::mem::swap(&mut self.td_post_buf, &mut slot.td_post_buf);
            std::mem::swap(&mut self.td_inst_buf, &mut slot.td_inst_buf);
            self.stats.passes += 1;
            self.flush_pass(enc);
            self.last_3d_meshes += self.composite_3d(enc, target, &dv, &scenes, size_px, list.scenes.as_deref());
            std::mem::swap(&mut self.td_frame_buf, &mut slot.td_frame_buf);
            std::mem::swap(&mut self.td_mesh_buf, &mut slot.td_mesh_buf);
            std::mem::swap(&mut self.td_joint_buf, &mut slot.td_joint_buf);
            std::mem::swap(&mut self.td_post_buf, &mut slot.td_post_buf);
            std::mem::swap(&mut self.td_inst_buf, &mut slot.td_inst_buf);
        } else {
            if !list.has_3d && !self.td_tris.is_empty() {
                self.td_tris.clear();
            }
        }
    }

    fn batch_texture(&self, t: Tex) -> Option<&wgpu::BindGroup> {
        Some(match t {
            Tex::White => &self.white_bind,
            Tex::Atlas => &self.atlas.bind,
            Tex::ImageAtlas => &self.image_atlas.bind,
            Tex::Image(id) => &self.images.get(&id)?.bind,
        })
    }

    // ---- Offscreen layer implementation ---------------------------------------------

    /// Reuse an offscreen target of the requested size, creating one on demand.
    /// The idle pool is capped and evicts the least recently used target, so cycling
    /// through many distinct layer sizes cannot grow GPU memory without limit.
    fn target(&mut self, w: u32, h: u32) -> TargetTex {
        self.target_except(w, h, &[])
    }

    fn target_except(&mut self, w: u32, h: u32, in_use: &[u64]) -> TargetTex {
        let (w, h) = (w.max(1), h.max(1));
        self.target_clock = self.target_clock.wrapping_add(1);
        let now = self.target_clock;
        if let Some(pos) = self.targets.iter().position(|t| t.width == w && t.height == h && !in_use.contains(&(t.uid as u64))) {
            let mut t = self.targets.remove(pos);
            t.last_use = now;
            return t;
        }
        if self.targets.len() >= MAX_TARGETS {
            let lru = self.targets.iter().enumerate().min_by_key(|(_, t)| t.last_use).map(|(i, _)| i);
            if let Some(i) = lru {
                self.targets.remove(i);
            }
        }
        let uid = self.next_target_uid;
        self.next_target_uid = self.next_target_uid.wrapping_add(1);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rendrix layer target"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix layer target bind"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        TargetTex { texture, view, bind, width: w, height: h, uid, last_use: now, comp_bind: None, blit_bind: None }
    }

    /// Return a target to the bounded LRU pool.
    fn release_target(&mut self, mut t: TargetTex) {
        t.last_use = self.target_clock;
        if let Some(q) = &mut self.queued {
            q.in_use.push(t.uid as u64);
        }
        if self.targets.len() >= MAX_TARGETS {
            if let Some(i) = self.targets.iter().enumerate().min_by_key(|(_, t)| t.last_use).map(|(i, _)| i) {
                self.targets.remove(i);
            }
        }
        self.targets.push(t);
    }

    /// Number of idle offscreen targets currently retained (test-only accessor).
    #[cfg(test)]
    pub(crate) fn target_pool_len(&self) -> usize {
        self.targets.len()
    }

    /// Reserve a distinct uniform slot for one layer GPU pass. Slots are reused across
    /// frames; the cursor is reset only at the top-level frame so nested renders cannot
    /// overwrite a slot still referenced by the parent's unsubmitted encoder.
    fn take_comp_slot(&mut self) -> usize {
        let i = self.comp.slot_used;
        self.comp.slot_used += 1;
        if i == self.comp.slots.len() {
            let u_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix composite slot uniforms"),
                size: std::mem::size_of::<LayerU>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let poly_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix composite slot polygon"),
                size: POLY_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rendrix composite slot bind"),
                layout: &self.comp.u_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: u_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: poly_buf.as_entire_binding() },
                ],
            });
            self.comp.slots.push(PassSlot { u_buf, poly_buf, bind });
        }
        i
    }

    /// Take an idle per-chunk draw slot (creating one on demand). Slots stay out of the
    /// pool for the whole frame so nested renders cannot reuse a buffer referenced by an
    /// unsubmitted pass.
    fn take_draw_slot(&mut self) -> DrawSlot {
        if let Some(slot) = self.draw_slots.pop() {
            return slot;
        }
        // Every slot needs its own allocation: `wgpu::Buffer::clone` shares the same GPU
        // memory, and two chunks writing into one buffer before the single submit would
        // make the last chunk's instances win for both passes.
        let inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot instances"),
            size: inst_buffer_size(self.inst_cap, self.webgl2),
            usage: inst_buffer_usage(self.webgl2),
            mapped_at_creation: false,
        });
        let globals_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind = Self::make_globals_bind(&self.device, &self.g_layout, &globals_buf, &inst_buf, self.webgl2);
        let fs = self.td_frame_slot();
        let ms = self.td_mesh_slot();
        let ps = self.td_post_slot();
        let td_frame_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot 3d frame"),
            size: fs,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_mesh_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot 3d mesh"),
            size: ms,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_joint_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot 3d joint palette"),
            size: JOINT_PALETTE_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_post_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot 3d post"),
            size: ps * 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let td_inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rendrix draw slot 3d inst"),
            size: (INST3_BYTES * 64) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        DrawSlot { inst_buf, inst_cap: self.inst_cap, globals_buf, globals_bind, globals_size: None, td_frame_buf, td_mesh_buf, td_joint_buf, td_post_buf, td_inst_buf }
    }

    /// Copy the finished offscreen frame into the sampleable backdrop accumulator.
    /// This replaces the old "re-render the entire prefix per backdrop layer" path:
    /// one GPU memcpy per backdrop layer instead of a full viewport rasterisation.
    fn snapshot_frame(&mut self, enc: &mut wgpu::CommandEncoder, frame: &TargetTex, acc: &TargetTex) {
        self.flush_pass(enc);
        enc.copy_texture_to_texture(
            frame.texture.as_image_copy(),
            acc.texture.as_image_copy(),
            wgpu::Extent3d { width: frame.width.min(acc.width), height: frame.height.min(acc.height), depth_or_array_layers: 1 },
        );
    }

    /// Exact 1:1 blit of the finished offscreen frame into the caller's target view.
    /// The caller's view is write-only from this renderer's perspective, so a REPLACE
    /// textured triangle is the only safe way to publish the frame without needing the
    /// underlying `wgpu::Texture` handle for a texture-to-texture copy.
    fn blit_frame(&mut self, enc: &mut wgpu::CommandEncoder, frame: &mut TargetTex, target: &wgpu::TextureView, size_px: (u32, u32)) {
        self.flush_pass(enc);
        let key = (size_px, (frame.width, frame.height));
        if self.comp.blit_u_key != Some(key) {
            let u = LayerU::plain([size_px.0 as f32, size_px.1 as f32, 0.0, 2.0], (frame.width, frame.height)); // plain REPLACE
            self.queue.write_buffer(&self.comp.u_buf, 0, bytemuck::bytes_of(&u));
            self.comp.blit_u_key = Some(key);
        }
        let blit_pipe = self.comp.blit_pipeline(&self.device, self.format);
        self.stats.passes += 1;
        let device = &self.device;
        let t_layout = &self.comp.t_layout;
        let white_view = &self.white_view;
        let sampler = &self.comp.sampler;
        let tb = frame.blit_bind.get_or_insert_with(|| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rendrix blit bind"),
                layout: t_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&frame.view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(white_view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(white_view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(white_view) },
                ],
            })
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rendrix blit pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    // Full-screen REPLACE overwrites every pixel; Clear avoids an unnecessary
                    // tile load from memory on TBDR GPUs (Apple Silicon / mobile).
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&blit_pipe);
            pass.set_bind_group(0, &self.comp.u_bind, &[]);
            pass.set_bind_group(1, &*tb, &[]);
            pass.draw(0..3, 0..1);
            self.stats.draws += 1;
        }
    }

    /// Clear one target to `bg`, together with the draws that follow.
    fn clear_target(&mut self, enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, bg: Color) {
        self.queue_draws(enc, view, Some(wgpu::Color { r: bg.r as f64, g: bg.g as f64, b: bg.b as f64, a: bg.a as f64 }), []);
    }

    /// Run one pass of the blur/downsample shader (`mode`: 0=blur-h layer, 1=blur-h backdrop,
    /// 2=blur-v layer, 3=2x downsample layer, 4=2x downsample backdrop).
    #[allow(clippy::too_many_arguments)]
    fn blur_pass(&mut self, enc: &mut wgpu::CommandEncoder, dst: &TargetTex, src_size: (u32, u32), sigma: f32, mode: f32, layer_tex: &wgpu::TextureView, backdrop_tex: &wgpu::TextureView) {
        self.flush_pass(enc);
        let mut u = LayerU::plain([dst.width as f32, dst.height as f32, sigma, mode], (dst.width, dst.height));
        u.backdrop_texel = [1.0 / src_size.0.max(1) as f32, 1.0 / src_size.1.max(1) as f32, 0.0, 0.0];
        let blur_pipe = self.comp.blur_pipeline(&self.device, self.format);
        let slot = self.take_comp_slot();
        self.queue.write_buffer(&self.comp.slots[slot].u_buf, 0, bytemuck::bytes_of(&u));
        let ub = self.comp.slots[slot].bind.clone();
        self.stats.passes += 1;
        let tb = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix blur pass bind"),
            layout: &self.comp.t_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(layer_tex) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(backdrop_tex) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(backdrop_tex) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.comp.sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&self.white_view) },
            ],
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rendrix blur pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst.view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&blur_pipe);
            pass.set_bind_group(0, &ub, &[]);
            pass.set_bind_group(1, &tb, &[]);
            pass.draw(0..4, 0..1);
            self.stats.draws += 1;
        }
    }

    /// A wide, cheap blur of `src`: a Dual-Kawase pyramid, half the size at each step down and back.
    fn blur_kawase(&mut self, enc: &mut wgpu::CommandEncoder, src: &wgpu::TextureView, size: (u32, u32), sigma: f32) -> TargetTex {
        let white = self.white_view.clone();
        let sigma = sigma.max(1.0);
        let levels = (sigma.log2().floor() as usize).clamp(1, 5);
        let spread = (sigma / (1u32 << levels) as f32).clamp(0.75, 2.25);
        let mut mips: Vec<TargetTex> = Vec::with_capacity(levels);
        for _ in 0..levels {
            let from = mips.last().map_or(size, |m| (m.width, m.height));
            if from.0 <= 2 && from.1 <= 2 {
                break;
            }
            let dst = self.target((from.0 / 2).max(1), (from.1 / 2).max(1));
            let view = mips.last().map_or(src, |m| &m.view);
            self.blur_pass(enc, &dst, from, spread, 5.0, view, &white);
            mips.push(dst);
        }
        while mips.len() > 1 {
            let small = mips.pop().expect("more than one level");
            let into = mips.last().expect("a level above");
            self.blur_pass(enc, into, (small.width, small.height), spread, 6.0, &small.view, &white);
            self.release_target(small);
        }
        let out = self.target(size.0, size.1);
        match mips.pop() {
            Some(half) => {
                self.blur_pass(enc, &out, (half.width, half.height), spread, 6.0, &half.view, &white);
                self.release_target(half);
            }
            None => self.blur_pass(enc, &out, size, 0.0, 0.0, src, &white),
        }
        out
    }

    /// Blur `source` by `sigma` device pixels. For small radii (`sigma <= 7`), runs a single
    /// full-resolution horizontal pass and returns `(tex, false)` so `fs_main` finishes the
    /// vertical half. For wider radii (`sigma > 7`), progressively 2x-downsamples until the
    /// effective sigma fits cleanly inside the 12-tap-per-side kernel (tap spacing <= 2 texels,
    /// eliminating text-stripe ripples), runs both H and V Gaussian passes at that scale, and
    /// returns `(tex, true)` so `fs_main` samples the finished blurred image with one fetch.
    fn blur_source(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        src_size: (u32, u32),
        sigma: f32,
        source_is_backdrop: bool,
        layer_tex: &wgpu::TextureView,
        backdrop_tex: &wgpu::TextureView,
    ) -> (TargetTex, bool) {
        const FULL_RES_MAX_SIGMA: f32 = 7.0;
        if sigma <= FULL_RES_MAX_SIGMA || (src_size.0 <= 8 && src_size.1 <= 8) {
            let h = self.target(src_size.0, src_size.1);
            self.blur_pass(enc, &h, src_size, sigma, if source_is_backdrop { 1.0 } else { 0.0 }, layer_tex, backdrop_tex);
            return (h, false);
        }
        let mut cur_w = src_size.0;
        let mut cur_h = src_size.1;
        let mut eff_sigma = sigma;
        let mut current: Option<TargetTex> = None;
        while eff_sigma > FULL_RES_MAX_SIGMA && (cur_w > 4 || cur_h > 4) {
            let next_w = cur_w.div_ceil(2).max(1);
            let next_h = cur_h.div_ceil(2).max(1);
            let dst = self.target(next_w, next_h);
            match &current {
                None => self.blur_pass(enc, &dst, (cur_w, cur_h), 0.0, if source_is_backdrop { 4.0 } else { 3.0 }, layer_tex, backdrop_tex),
                Some(prev) => self.blur_pass(enc, &dst, (cur_w, cur_h), 0.0, 3.0, &prev.view, backdrop_tex),
            }
            if let Some(old) = current.replace(dst) {
                self.release_target(old);
            }
            cur_w = next_w;
            cur_h = next_h;
            eff_sigma = sigma * (cur_w as f32 / src_size.0.max(1) as f32).max(cur_h as f32 / src_size.1.max(1) as f32);
        }
        let down = current.expect("at least one downsample step");
        let sig_x = sigma * (cur_w as f32 / src_size.0.max(1) as f32);
        let sig_y = sigma * (cur_h as f32 / src_size.1.max(1) as f32);
        let tmp_h = self.target(cur_w, cur_h);
        self.blur_pass(enc, &tmp_h, (cur_w, cur_h), sig_x, 0.0, &down.view, backdrop_tex);
        self.release_target(down);
        let out_hv = self.target(cur_w, cur_h);
        self.blur_pass(enc, &out_hv, (cur_w, cur_h), sig_y, 2.0, &tmp_h.view, backdrop_tex);
        self.release_target(tmp_h);
        (out_hv, true)
    }

    /// A layer under a 3D transform with perspective: its children render flat, in the
    /// coordinates of `info.rect`, into a padded target; the target then composites as a
    /// quad whose corners go through the homography and the ancestors' 2D transforms, with
    /// the homogeneous `w` handed to the rasterizer for perspective-correct sampling.
    #[allow(clippy::too_many_arguments)]
    fn render_projected_layer(
        &mut self,
        info: &LayerInfo,
        h: [f32; 9],
        open: &[Item],
        children: &[Item],
        list: &DisplayList,
        text: &mut TextSystem,
        target: &wgpu::TextureView,
        enc: &mut wgpu::CommandEncoder,
        size_px: (u32, u32),
        scale: f32,
    ) {
        let mut xf = [scale, 0.0, 0.0, scale, 0.0, 0.0];
        for item in open {
            if let Item::PushTransform(m) = item {
                xf = mat_mul(xf, *m);
            }
        }
        let r = info.rect;
        if r[2] <= 0.0 || r[3] <= 0.0 {
            return;
        }
        // Plane point -> homogeneous device point; ancestors' 2D transforms act on (px, py, pw).
        let corner = |x: f32, y: f32| {
            let (px, py, pw) = (h[0] * x + h[1] * y + h[2], h[3] * x + h[4] * y + h[5], h[6] * x + h[7] * y + h[8]);
            (xf[0] * px + xf[2] * py + xf[4] * pw, xf[1] * px + xf[3] * py + xf[5] * pw, pw)
        };
        let cs = [corner(r[0], r[1]), corner(r[0] + r[2], r[1]), corner(r[0], r[1] + r[3]), corner(r[0] + r[2], r[1] + r[3])];
        // A corner at or behind the eye cannot be drawn as one quad.
        if cs.iter().any(|c| c.2 <= 1e-4) {
            return;
        }
        let dev: Vec<(f32, f32)> = cs.iter().map(|c| (c.0 / c.2, c.1 / c.2)).collect();
        let span = |a: (f32, f32), b: (f32, f32)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
        // Texture resolution follows how large the plane gets on screen (capped).
        let k = (span(dev[0], dev[1]).max(span(dev[2], dev[3])) / r[2]).max(span(dev[0], dev[2]).max(span(dev[1], dev[3])) / r[3]).clamp(scale, scale * 3.0);
        let pad = 2u32;
        let lw = ((r[2] * k).ceil() as u32 + 2 * pad).min(4096);
        let lh = ((r[3] * k).ceil() as u32 + 2 * pad).min(4096);
        let k = ((lw - 2 * pad) as f32 / r[2]).min((lh - 2 * pad) as f32 / r[3]);
        self.last_layers += 1;
        let ex = pad as f32 / k;
        let mut child_items = vec![Item::PushTransform([1.0, 0.0, 0.0, 1.0, -r[0] + ex, -r[1] + ex])];
        child_items.extend_from_slice(children);
        child_items.push(Item::PopTransform);
        let child_list = DisplayList {
            scenes: list.scenes.clone(),
            width: list.width,
            height: list.height,
            background: Color::from_u8(0, 0, 0, 0.0),
            items: child_items,
            has_3d: children.iter().any(|i| matches!(i, Item::Scene3D(_))),
            has_layers: children.iter().any(|i| matches!(i, Item::PushLayer(_))),
            pointer: list.pointer,
            pointer_down: list.pointer_down,
            scroll: list.scroll,
        };
        let (layer_tex, slot) = self.layer_content(child_list, text, (lw, lh), k, enc);
        // The quad covers the whole padded texture (the plane grown by the pad), so the
        // transparent ring fades the edges under bilinear sampling.
        let (tw, th) = (lw as f32 / k, lh as f32 / k);
        let cs = [corner(r[0] - ex, r[1] - ex), corner(r[0] - ex + tw, r[1] - ex), corner(r[0] - ex, r[1] - ex + th), corner(r[0] - ex + tw, r[1] - ex + th)];
        if cs.iter().any(|c| c.2 <= 1e-4) {
            self.finish_content(layer_tex, slot);
            return;
        }
        let (bx0, by0, bx1, by1) = cs.iter().fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |a, c| (a.0.min(c.0 / c.2), a.1.min(c.1 / c.2), a.2.max(c.0 / c.2), a.3.max(c.1 / c.2)));
        let u = LayerU {
            // The quad's device bounds: inside them the rounded-corner coverage is 1.
            rect: [bx0 - 1.0, by0 - 1.0, bx1 - bx0 + 2.0, by1 - by0 + 2.0],
            params: [info.opacity, 0.0, 0.0, 0.0],
            filter: [0.0, 1.0, 0.0, 0.0],
            fx2: [0.0, 1.0, 0.0, 0.0],
            mask_uv: [0.0, 0.0, 1.0, 1.0],
            qx: [cs[0].0, cs[1].0, cs[2].0, cs[3].0],
            qy: [cs[0].1, cs[1].1, cs[2].1, cs[3].1],
            qw: [cs[0].2, cs[1].2, cs[2].2, cs[3].2],
            ..LayerU::plain([size_px.0 as f32, size_px.1 as f32, 0.0, 0.0], (lw, lh))
        };
        let comp_pipe = self.comp.pipeline(&self.device, self.format);
        let us = self.take_comp_slot();
        self.queue.write_buffer(&self.comp.slots[us].u_buf, 0, bytemuck::bytes_of(&u));
        let ub = self.comp.slots[us].bind.clone();
        self.flush_pass(enc);
        self.stats.passes += 1;
        let tbind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rendrix projected layer bind"),
            layout: &self.comp.t_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&layer_tex.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.white_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.white_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.comp.sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&self.white_view) },
            ],
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rendrix projected layer pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            // Ancestor clips (overflow) still cut the projected quad: their device AABB scissors it.
            let scissor = open_clip_px(open, scale, size_px);
            if let Some([sx, sy, sw, sh]) = scissor.filter(|s| s[2] > 0 && s[3] > 0) {
                pass.set_scissor_rect(sx, sy, sw, sh);
            }
            if scissor.is_none_or(|s| s[2] > 0 && s[3] > 0) {
                pass.set_pipeline(&comp_pipe);
                pass.set_bind_group(0, &ub, &[]);
                pass.set_bind_group(1, &tbind, &[]);
                pass.draw(0..4, 0..1);
                self.stats.draws += 1;
            }
        }
        self.finish_content(layer_tex, slot);
    }

    /// Render one isolated layer: children into a transparent target, then composite it
    /// (optionally over the already-captured `backdrop`) into the offscreen frame.
    /// Returns the painted device-space bounds `[x0, y0, x1, y1]` when anything was drawn.
    #[allow(clippy::too_many_arguments)]
    fn render_layer(
        &mut self,
        info: &LayerInfo,
        open: &[Item],
        children: &[Item],
        list: &DisplayList,
        text: &mut TextSystem,
        target: &wgpu::TextureView,
        backdrop: Option<&TargetTex>,
        backdrop_blur: &mut Option<(u32, bool, TargetTex)>,
        enc: &mut wgpu::CommandEncoder,
        size_px: (u32, u32),
        scale: f32,
    ) -> Option<[f32; 4]> {
        if let Some(h) = info.projection {
            self.render_projected_layer(info, h, open, children, list, text, target, enc, size_px, scale);
            return Some([0.0, 0.0, size_px.0 as f32, size_px.1 as f32]);
        }
        let full = [0, 0, size_px.0, size_px.1];
        // Ancestor transforms replayed around the layer give its device-space rect.
        let mut xf = [scale, 0.0, 0.0, scale, 0.0, 0.0];
        for item in open {
            if let Item::PushTransform(m) = item {
                xf = mat_mul(xf, *m);
            }
        }
        let r = info.rect;
        let corners = [
            mat_apply(xf, r[0], r[1]),
            mat_apply(xf, r[0] + r[2], r[1]),
            mat_apply(xf, r[0], r[1] + r[3]),
            mat_apply(xf, r[0] + r[2], r[1] + r[3]),
        ];
        let (mut x0f, mut x1f) = corners.iter().fold((f32::MAX, f32::MIN), |a, c| (a.0.min(c.0), a.1.max(c.0)));
        let (mut y0f, mut y1f) = corners.iter().fold((f32::MAX, f32::MIN), |a, c| (a.0.min(c.1), a.1.max(c.1)));
        let backdrop_needed = !info.backdrop.is_empty() && backdrop.is_some();
        let glass = rendrix_css::liquid_glass(&info.backdrop).filter(|_| backdrop_needed);
        if backdrop_needed {
            // Merged shapes are glass wherever they are, and so are the necks between them.
            let mut grow = |[ax, ay, bx, by]: [f32; 4]| (x0f, y0f, x1f, y1f) = (x0f.min(ax), y0f.min(ay), x1f.max(bx), y1f.max(by));
            let neck = glass.and_then(|g| g.merge).unwrap_or(0.0);
            for s in &info.glass {
                let [x, y, w, h] = s.rect;
                grow(device_bounds(xf, [r[0] + x - neck, r[1] + y - neck, w + 2.0 * neck, h + 2.0 * neck]));
            }
        }
        let blur = |ops: &[FilterOp]| ops.iter().find_map(|op| if let FilterOp::Blur(r) = op { Some(*r) } else { None }).unwrap_or(0.0);
        let (cb, bb) = (blur(&info.filter), blur(&info.backdrop));
        // The separable kernel reaches +/-3.5 sigma in each direction; pad enough that
        // the blurred halo is not clipped by the offscreen target bounds.
        // `drop-shadow()` paints the content again, offset and blurred: pad for that too.
        let shadows: Vec<(f32, f32, f32, Color)> = info
            .filter
            .iter()
            .filter_map(|op| if let FilterOp::DropShadow { dx, dy, sigma, color } = *op { (color.a > 0.0).then_some((dx, dy, sigma, color)) } else { None })
            .collect();
        let shadow_reach = shadows.iter().map(|(dx, dy, s, _)| dx.abs().max(dy.abs()) + s * 3.5).fold(0.0f32, f32::max);
        let margin = info.effects.iter().map(|e| e.margin).fold(0.0f32, f32::max) * (xf[0].abs() + xf[2].abs()).max(xf[1].abs() + xf[3].abs());
        let reach = (cb * 3.5 + shadow_reach) * scale + margin + 2.0;
        // Shadows, positioned children and long text reach out of the border box. A layer that is
        // cut to its box by a mask, or that is such a mask, keeps to it.
        // A backdrop does not follow: the shader confines it to its own shape.
        let boxed = !info.effects.is_empty() || is_mask(info.blend) || masked_by_child(children);
        let painted = if boxed { None } else { painted_bounds(open, children, text, scale, size_px) };
        let b = painted.map_or([x0f, y0f, x1f, y1f], |p| [x0f.min(p[0]), y0f.min(p[1]), x1f.max(p[2]), y1f.max(p[3])]);
        let x0 = (b[0] - reach).floor().max(0.0);
        let y0 = (b[1] - reach).floor().max(0.0);
        let x1 = (b[2] + reach).ceil().min(size_px.0 as f32);
        let y1 = (b[3] + reach).ceil().min(size_px.1 as f32);
        let (lw, lh) = ((x1 - x0) as u32, (y1 - y0) as u32);
        if lw == 0 || lh == 0 {
            return None;
        }
        self.last_layers += 1;

        // Children, shifted so the layer's device-space origin lands at the target origin. The
        // display scale applies to this transform as well, so the offset is in logical pixels.
        let mut child_items = vec![Item::PushTransform([1.0, 0.0, 0.0, 1.0, -x0 / scale, -y0 / scale])];
        child_items.extend_from_slice(open);
        child_items.extend_from_slice(children);
        for item in open.iter().rev() {
            if let Some(c) = closing(item) {
                child_items.push(c);
            }
        }
        child_items.push(Item::PopTransform);
        let child_list = DisplayList {
            scenes: list.scenes.clone(),
            width: list.width,
            height: list.height,
            background: Color::from_u8(0, 0, 0, 0.0),
            items: child_items,
            has_3d: children.iter().any(|i| matches!(i, Item::Scene3D(_))),
            has_layers: children.iter().any(|i| matches!(i, Item::PushLayer(_))),
            pointer: list.pointer,
            pointer_down: list.pointer_down,
            scroll: list.scroll,
        };
        let seed_backdrop = !backdrop_needed
            && backdrop.is_some()
            && !info.isolate
            && info.filter.is_empty()
            && info.effects.is_empty()
            && info.blend == rendrix_css::BlendMode::Normal
            && children_read_backdrop(children);
        let (content, slot) = if seed_backdrop {
            let t = self.target(lw, lh);
            let outer = std::mem::replace(&mut self.rendering_layer, true);
            self.render_inner_opt(&child_list, text, &t.view, (lw, lh), scale, enc, backdrop.map(|b| (b, x0 as u32, y0 as u32)));
            self.rendering_layer = outer;
            (t, None)
        } else {
            self.layer_content(child_list, text, (lw, lh), scale, enc)
        };
        let (mut layer_tex, content) = if info.effects.is_empty() {
            (content, None)
        } else {
            let to_layer = mat_mul([1.0, 0.0, 0.0, 1.0, -x0, -y0], mat_mul(xf, [1.0, 0.0, 0.0, 1.0, r[0], r[1]]));
            let mut cur = self.run_effect(&info.effects[0], &content, backdrop, [x0, y0], to_layer, info, list, scale, enc);
            for e in &info.effects[1..] {
                let next = self.run_effect(e, &cur, backdrop, [x0, y0], to_layer, info, list, scale, enc);
                self.release_target(cur);
                cur = next;
            }
            (cur, Some(content))
        };

        // The raw backdrop is the accumulated prefix snapshot (never the texture being
        // written to), so the REPLACE composite can cross-fade antialiased edges with it.
        let raw_view = backdrop.map(|b| b.view.clone()).unwrap_or_else(|| self.white_view.clone());
        // `mix-blend-mode`: the shader blends with the raw backdrop snapshot and replaces.
        let blend_code = if backdrop.is_some() { info.blend.code() } else { 0 };
        let (csig, bsig) = (cb * scale, bb * scale);
        // Separable blur: small radii run horizontal-only here and finish vertically in `fs_main`;
        // wide radii (`> 7` device px) downsample into a pyramid and run full H+V blur so wide
        // blurs never ripple over thin text strokes.
        let blur_slot = slot.filter(|_| content.is_none());
        let mut content_h: Option<(bool, TargetTex)> = None;
        if let Some((s, full, t)) = blur_slot.and_then(|i| self.layer_cache[i].blur.take()) {
            if s == csig {
                content_h = Some((full, t));
            } else {
                self.release_target(t);
            }
        }
        if content_h.is_none() && csig > 0.05 {
            let (t, full) = self.blur_source(enc, (lw, lh), csig, false, &layer_tex.view, &raw_view);
            content_h = Some((full, t));
        }
        let (backdrop_h_ref, backdrop_fully_blurred): (Option<&TargetTex>, bool) = if backdrop_needed && bsig > 0.05 {
            let bits = bsig.to_bits();
            if backdrop_blur.as_ref().is_none_or(|(b, _, _)| *b != bits) {
                if let Some((_, _, old)) = backdrop_blur.take() {
                    self.flush_pass(enc);
                    self.release_target(old);
                }
                let (h, full) = self.blur_source(enc, size_px, bsig, true, &layer_tex.view, &raw_view);
                *backdrop_blur = Some((bits, full, h));
            }
            match backdrop_blur.as_ref() {
                Some((_, full, t)) => (Some(t), *full),
                None => (None, false),
            }
        } else {
            (None, false)
        };
        let layer_view = content_h.as_ref().map(|(_, t)| t.view.clone()).unwrap_or_else(|| layer_tex.view.clone());
        let filtered_view = backdrop_h_ref.map(|t| t.view.clone()).unwrap_or_else(|| raw_view.clone());
        let csig_shader = if content_h.as_ref().is_some_and(|(full, _)| *full) { 0.0 } else { csig };
        let bsig_shader = if backdrop_fully_blurred { 0.0 } else { bsig };
        // `mask-image`: the mask box is layer-local logical px, so it scales to device px
        // exactly like the layer rect. An image that was never uploaded masks everything
        // out (`mask-image` of a missing resource hides the box), and the white 1x1 keeps
        // the bind group valid either way.
        // Mask box in target-local device px: the shader subtracts the padded target origin, so
        // the box origin goes through the same transform as the clip polygon.
        let mask_box_to_dev = |mr: [f32; 4]| {
            if mr[2] <= 0.0 || mr[3] <= 0.0 {
                return [0.0; 4];
            }
            let (mx, my) = mat_apply(xf, r[0] + mr[0], r[1] + mr[1]);
            let sx = xf[0].hypot(xf[1]);
            let sy = xf[2].hypot(xf[3]);
            [mx - x0, my - y0, mr[2] * sx, mr[3] * sy]
        };
        let mask_flags = info.mask.as_ref().map_or(0.0, |m| {
            let bits = (m.repeat_x as u32) | ((m.repeat_y as u32) << 1) | ((m.luminance as u32) << 2);
            bits as f32
        });
        let mask_clip = info.mask.as_ref().map_or([0.0; 4], |m| mask_box_to_dev(m.clip));
        let (mask_view, mask_key, mask_rect, mask_uv) = match info.mask.as_ref() {
            Some(m) => match self.images.get(&(m.image as ImageId)) {
                Some(tex) => (tex.view.clone(), m.image, mask_box_to_dev(m.rect), [0.0, 0.0, 1.0, 1.0]),
                // Small images upload into the shared atlas; sample its slot's interior and
                // leave the 1px gutter out.
                None => match self.image_atlas.slots.get(&(m.image as ImageId)).copied() {
                    Some((x, y, w, h)) => {
                        let s = self.image_atlas.size as f32;
                        let uv = [(x as f32 + 1.0) / s, (y as f32 + 1.0) / s, w as f32 / s, h as f32 / s];
                        (self.image_atlas.view.clone(), m.image, mask_box_to_dev(m.rect), uv)
                    }
                    // `mask-image` of a resource that was never uploaded hides the box.
                    None => (self.white_view.clone(), u64::MAX, [-1e9, -1e9, 1.0, 1.0], [0.0; 4]),
                },
            },
            None => (self.white_view.clone(), 0, [0.0; 4], [0.0, 0.0, 1.0, 1.0]),
        };
        let sig = [
            content_h.as_ref().map(|(_, t)| t.uid).unwrap_or(layer_tex.uid),
            backdrop_h_ref.map(|t| t.uid).unwrap_or_else(|| backdrop.map(|b| b.uid).unwrap_or(0)),
            backdrop.map(|b| b.uid).unwrap_or(0),
            mask_key,
        ];

        // Filter factors fold exactly for grayscale/brightness; blur is split between
        // the horizontal pass above and the vertical taps in the composite shader.
        let (gray, bright, _) = filter_fold(std::slice::from_ref(&info.filter));
        // `backdrop-filter` grayscale/brightness are separate from the layer's own filter.
        let (bg_gray, bg_bright, _) = filter_fold(std::slice::from_ref(&info.backdrop));
        let mut poly_px = Vec::with_capacity(info.polygon.len());
        for p in &info.polygon {
            let (px, py) = mat_apply(xf, r[0] + p[0], r[1] + p[1]);
            poly_px.push([px - x0, py - y0]);
        }
        let u = LayerU {
            // viewport.w = 1 selects REPLACE blending with the backdrop already resolved.
            viewport: [size_px.0 as f32, size_px.1 as f32, info.corner_shape.unwrap_or(1.0) - 1.0, if backdrop_needed || seed_backdrop { 1.0 } else { 0.0 }],
            layer_texel: [1.0 / lw as f32, 1.0 / lh as f32, 0.0, 0.0],
            backdrop_texel: [1.0 / size_px.0 as f32, 1.0 / size_px.1 as f32, 0.0, 0.0],
            rect: [x0, y0, lw as f32, lh as f32],
            // Content rounds itself and may reach out of the box; a backdrop is cut by `shape`.
            params: [info.opacity, csig_shader, bsig_shader, 0.0],
            filter: [gray, bright, if seed_backdrop { 2.0 } else if backdrop_needed { 1.0 } else { 0.0 }, poly_px.len().min(MAX_POLY_POINTS) as f32],
            fx2: [bg_gray, bg_bright, blend_code as f32, mask_flags],
            mask: mask_rect,
            mask_uv,
            mask_clip,
            cm: rendrix_css::filter_color_matrix(&info.filter),
            bcm: rendrix_css::filter_color_matrix(&info.backdrop),
            shape: [corners[0].0, corners[0].1, r[2], r[3]],
            radii: info.radii,
            fwd: [xf[0], xf[1], xf[2], xf[3]],
            inv: {
                let det = xf[0] * xf[3] - xf[1] * xf[2];
                let det = if det.abs() < 1e-9 { 1e-9 } else { det };
                [xf[3] / det, -xf[1] / det, -xf[2] / det, xf[0] / det]
            },
            lens: glass.map_or([0.0; 4], |g| {
                // A bezel cannot be wider than half the glass.
                let half = |w: f32, h: f32| w.min(h) * 0.5;
                let widest = if g.merge.is_some() { info.glass.iter().map(|s| half(s.rect[2], s.rect[3])).fold(0.0, f32::max) } else { half(r[2], r[3]) };
                [g.bezel.min(widest), g.refraction, g.dispersion, g.highlight]
            }),
            light: glass.map_or([0.0, 0.0, 0.0, -1.0], |g| {
                let count = if g.merge.is_some() { info.glass.len().min(MAX_GLASS_SHAPES) as f32 } else { -1.0 };
                [g.light.sin(), -g.light.cos(), g.merge.unwrap_or(0.0), count]
            }),
            tint: glass.map_or([0.0; 4], |g| [g.tint.r, g.tint.g, g.tint.b, g.tint.a]),
            ..LayerU::plain([0.0; 4], (lw, lh))
        };
        let us = self.take_comp_slot();
        self.queue.write_buffer(&self.comp.slots[us].u_buf, 0, bytemuck::bytes_of(&u));
        if u.light[3] > 0.0 {
            let shapes: Vec<[[f32; 4]; 2]> = info.glass.iter().take(MAX_GLASS_SHAPES).map(|s| [s.rect, s.radii]).collect();
            self.queue.write_buffer(&self.comp.slots[us].poly_buf, (MAX_POLY_POINTS * 16) as u64, bytemuck::cast_slice(&shapes));
        }
        if !poly_px.is_empty() {
            let mut data = vec![[0.0f32, 0.0f32, 0.0f32, 0.0f32]; MAX_POLY_POINTS];
            for (d, p) in data.iter_mut().zip(poly_px.iter().take(MAX_POLY_POINTS)) {
                *d = [p[0], p[1], 0.0, 0.0];
            }
            self.queue.write_buffer(&self.comp.slots[us].poly_buf, 0, bytemuck::cast_slice(&data));
        }
        let ub = self.comp.slots[us].bind.clone();
        if layer_tex.comp_bind.as_ref().is_none_or(|(s, _)| *s != sig) {
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rendrix composite textures bind"),
                layout: &self.comp.t_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&layer_view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&filtered_view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&raw_view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.comp.sampler) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&mask_view) },
                ],
            });
            layer_tex.comp_bind = Some((sig, bind));
        }
        let tbind = layer_tex.comp_bind.as_ref().unwrap().1.clone();
        // Drop shadows first, beneath the content: the raw layer's alpha, blurred, recoloured
        // by a colour matrix (no colour rows, the shadow colour as offset, alpha scaled) and
        // drawn shifted by the offset. The first shadow in the list ends up on top.
        for &(dx, dy, sigma, color) in shadows.iter().rev() {
            let ssig = sigma * scale;
            let blurred = (ssig > 0.05).then(|| self.blur_source(enc, (lw, lh), ssig, false, &layer_tex.view, &raw_view));
            let src = blurred.as_ref().map(|(t, _)| t.view.clone()).unwrap_or_else(|| layer_tex.view.clone());
            let mut su = u;
            su.viewport[3] = 0.0;
            su.rect = [x0 + dx * scale, y0 + dy * scale, lw as f32, lh as f32];
            su.params[1] = match &blurred {
                Some((_, false)) => ssig,
                _ => 0.0,
            };
            su.filter = [0.0, 1.0, 0.0, u.filter[3]];
            su.cm = [[0.0, 0.0, 0.0, color.r], [0.0, 0.0, 0.0, color.g], [0.0, 0.0, 0.0, color.b], [color.a, 0.0, 0.0, 0.0]];
            let sslot = self.take_comp_slot();
            self.queue.write_buffer(&self.comp.slots[sslot].u_buf, 0, bytemuck::bytes_of(&su));
            if !poly_px.is_empty() {
                let mut data = vec![[0.0f32, 0.0f32, 0.0f32, 0.0f32]; MAX_POLY_POINTS];
                for (d, p) in data.iter_mut().zip(poly_px.iter().take(MAX_POLY_POINTS)) {
                    *d = [p[0], p[1], 0.0, 0.0];
                }
                self.queue.write_buffer(&self.comp.slots[sslot].poly_buf, 0, bytemuck::cast_slice(&data));
            }
            let sbind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rendrix drop-shadow textures bind"),
                layout: &self.comp.t_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.white_view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.white_view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.comp.sampler) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&mask_view) },
                ],
            });
            let shadow_pipe = self.comp.pipeline(&self.device, self.format);
            let draw = QueuedDraw { pipeline: shadow_pipe, uniforms: self.comp.slots[sslot].bind.clone(), offset: None, textures: sbind, instances: 0..1, scissor: full };
            self.queue_draws(enc, target, None, [draw]);
            self.stats.draws += 1;
            if let Some((h, _)) = blurred {
                self.release_target(h);
            }
        }
        let pipeline = if backdrop_needed || seed_backdrop || blend_code != 0 {
            self.comp.replace_pipeline(&self.device, self.format)
        } else {
            match info.blend {
                rendrix_css::BlendMode::SourceIn => self.comp.src_in_pipeline(&self.device, self.format),
                rendrix_css::BlendMode::DestinationOut => self.comp.dst_out_pipeline(&self.device, self.format),
                _ => self.comp.pipeline(&self.device, self.format),
            }
        };
        // Children are clipped by the ancestors' clips replayed around them. The backdrop is
        // drawn by the quad itself, so its device bounds are cut here.
        let scissor = if backdrop_needed || seed_backdrop { open_clip_px(open, scale, size_px) } else { None }.unwrap_or(full);
        if scissor[2] > 0 && scissor[3] > 0 {
            let draw = QueuedDraw { pipeline, uniforms: ub, offset: None, textures: tbind, instances: 0..1, scissor };
            self.queue_draws(enc, target, None, [draw]);
            self.stats.draws += 1;
        }
        match (content_h, blur_slot) {
            (Some((full, h)), Some(i)) => self.layer_cache[i].blur = Some((csig, full, h)),
            (Some((_, h)), None) => self.release_target(h),
            _ => {}
        }
        match content {
            Some(c) => {
                self.release_target(layer_tex);
                self.finish_content(c, slot);
            }
            None => self.finish_content(layer_tex, slot),
        }
        Some([x0, y0, x1, y1])
    }

    /// Render to an offscreen RGBA8 image and read it back (used for screenshots and tests).
    pub fn render_to_rgba(&mut self, list: &DisplayList, text: &mut TextSystem, size_px: (u32, u32), scale: f32) -> Vec<u8> {
        let (w, h) = size_px;
        // A zero extent is not a valid texture, and the shader divides by the
        // viewport width/height — short-circuit before any GPU work.
        if w == 0 || h == 0 {
            return Vec::new();
        }
        self.prime();
        let padded = (w * 4).div_ceil(256) * 256;
        let bytes = u64::from(padded) * u64::from(h);
        let target = self.capture.take().filter(|t| {
            t.texture.width() == w && t.texture.height() == h
        }).unwrap_or_else(|| {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rendrix capture"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rendrix readback"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            CaptureTarget { texture: tex, view, buffer }
        });
        self.render(list, text, &target.view, size_px, scale);
        let buf = &target.buffer;
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rendrix readback") });
        enc.copy_texture_to_buffer(
            target.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let mut mapped = None;
        crate::context::wait_for_gpu(&self.device, || {
            mapped = mapped.take().or_else(|| rx.try_recv().ok());
            mapped.is_some()
        });
        // A device lost meanwhile has no pixels to give.
        if !matches!(mapped.or_else(|| rx.try_recv().ok()), Some(Ok(()))) {
            return vec![0; (w * h * 4) as usize];
        }
        let data = slice.get_mapped_range();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let s = (row * padded) as usize;
            out.extend_from_slice(&data[s..s + (w * 4) as usize]);
        }
        drop(data);
        buf.unmap();
        // Keep one successfully unmapped target. Bound retained GPU memory
        // (texture + staging buffer) to roughly 32 MiB even after a huge export.
        if bytes <= 16 * 1024 * 1024 {
            self.capture = Some(target);
        }
        if matches!(self.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb) {
            for px in out.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        out
    }

    // ------------------------------------------------------------------------------------

    fn flatten(&mut self, list: &DisplayList, text: &mut TextSystem, scale: f32, insts: &mut Vec<Inst>, batches: &mut Vec<Batch>, scenes: &mut Vec<SceneDraw>) {
        let mut st = State {
            xf: vec![[scale, 0.0, 0.0, scale, 0.0, 0.0]],
            clip: vec![ClipEntry { rect: NO_CLIP, radius: 0.0, ellipse: false }],
            opacity: vec![1.0],
            filter: Vec::new(),
            backdrop: Vec::new(),
            corner_shape: vec![0.0],
        };

        for item in &list.items {
            let xf = *st.xf.last().unwrap();
            let top = *st.clip.last().unwrap();
            let (clip, clip_r, clip_e) = (top.rect, top.radius, top.ellipse);
            let op = *st.opacity.last().unwrap();
            // Fold the filter stack to per-instance factors (pointwise ops are exact;
            // blur is expanded into offset copies at emit time).
            let (f_gray, f_bright, f_blur) = filter_fold(&st.filter);
            let det_sc = (xf[0] * xf[3] - xf[1] * xf[2]).abs().sqrt().max(1e-3);
            let blur_local = if f_blur > 0.0 { f_blur * 0.5 / det_sc } else { 0.0 };
            let clip_kind = if clip_e { 1.0 } else { 0.0 };
            let shape_code = st.corner_shape.last().copied().unwrap_or(0.0);
            let base = |rect: [f32; 4], kind: f32| Inst {
                rect,
                xf0: [xf[0], xf[1], xf[2], xf[3]],
                xf1: [xf[4], xf[5], kind, 0.0],
                clip,
                // Shapes sample the atlas's white block (see `Renderer::new`).
                uv: [1.0 / ATLAS_SIZE as f32, 1.0 / ATLAS_SIZE as f32, 0.0, 0.0],
                extra: [0.0, 0.0, clip_r, 0.0],
                clip_info: [clip_kind + shape_code, f_gray, f_bright, 0.0],
                ..Default::default()
            };
            match item {
                // Layers are split out before flattening; if one slips through (e.g. from a
                // caller-built list) treat the markers as transparent to draw state.
                Item::PushLayer(_) | Item::PopLayer => {}
                Item::Rect(r) => {
                    let mut i = base(r.rect, 0.0);
                    i.radii = clamp_radii(r.radii, r.rect[2], r.rect[3]);
                    match &r.fill {
                        Fill::None => {}
                        Fill::Solid(c) => i.c[0] = mul_alpha(*c, op),
                        Fill::Linear { angle, stops } => set_gradient(&mut i, 1.0, *angle, stops, op),
                        Fill::Radial { stops } => set_gradient(&mut i, 2.0, 0.0, stops, op),
                        Fill::Gradient(_) => {}
                    }
                    if let Fill::Gradient(g) = &r.fill {
                        // Draw gradient fill first, then border on top so borders are never
                        // painted over by full-box multi-stop/radial/conic gradients.
                        for gi in gradient_insts(&i, &r.rect, g, op) {
                            push_inst(insts, batches, Tex::Atlas, gi, blur_local);
                        }
                        if let Some(b) = &r.border {
                            let mut bi = i;
                            bi.c[0] = [0.0; 4];
                            bi.border = b.widths;
                            bi.bcolor = premul_alpha(b.colors[0], op);
                            for k in 0..4 {
                                bi.bcolors[k] = premul_alpha(b.colors[k], op);
                                bi.bstyle[k] = b.styles[k] as f32;
                            }
                            push_inst(insts, batches, Tex::Atlas, bi, blur_local);
                        }
                        continue;
                    }
                    if let Some(b) = &r.border {
                        i.border = b.widths;
                        // Keep the legacy single-colour field in sync for inset-shadow reuse
                        // and for the unlayered fallback path.
                        i.bcolor = premul_alpha(b.colors[0], op);
                        for k in 0..4 {
                            i.bcolors[k] = premul_alpha(b.colors[k], op);
                            i.bstyle[k] = b.styles[k] as f32;
                        }
                    }
                    if matches!(r.fill, Fill::None) && r.border.is_none() {
                        continue;
                    }
                    push_inst(insts, batches, Tex::Atlas, i, blur_local);
                }
                Item::Shadow(s) => {
                    let mut i = base(s.rect, if s.inset { 2.0 } else { 1.0 });
                    i.radii = clamp_radii(s.radii, s.rect[2], s.rect[3]);
                    i.c[0] = mul_alpha(s.color, op);
                    i.extra[0] = s.blur;
                    i.extra[3] = if s.inset { 0.0 } else { s.blur * 1.5 };
                    i.border = s.hole;
                    i.bcolor = clamp_radii(if s.inset { s.radii } else { s.hole_radii }, s.hole[2], s.hole[3]);
                    push_inst(insts, batches, Tex::Atlas, i, blur_local);
                }
                Item::Image(im) => {
                    let mut i = base(im.rect, 4.0);
                    i.radii = clamp_radii(im.radii, im.rect[2], im.rect[3]);
                    i.c[0] = [1.0, 1.0, 1.0, op];
                    // The shader ignores this for images; `damage` sees new pixels by it.
                    i.clip_info[3] = self.image_revs.get(&im.image).copied().unwrap_or(0) as f32;
                    // Small images live in the shared atlas: remap their normalised
                    // sub-rect into the slot's patch of that texture so consecutive
                    // images share one bind group and merge into one batch. Canvas
                    // ids and large/atlas-full images keep the dedicated texture and
                    // the original UVs — shapes, text and canvases are untouched.
                    if let Some(&(sx, sy, sw, sh)) = self.image_atlas.slots.get(&im.image) {
                        let a = self.image_atlas.size as f32;
                        i.uv = [
                            (sx as f32 + 1.0 + im.uv[0] * sw as f32) / a,
                            (sy as f32 + 1.0 + im.uv[1] * sh as f32) / a,
                            im.uv[2] * sw as f32 / a,
                            im.uv[3] * sh as f32 / a,
                        ];
                        push_inst(insts, batches, Tex::ImageAtlas, i, blur_local);
                    } else {
                        i.uv = im.uv;
                        i.extra[1] = self.images.get(&im.image).is_some_and(|t| t.opaque) as u8 as f32;
                        push_inst(insts, batches, Tex::Image(im.image), i, blur_local);
                    }
                }
                Item::Text(t) => {
                    let wm = t.content.container.writing_mode;
                    let vertical = wm.is_vertical();
                    // Pixel-snap fast path only applies to positive uniform scale (no reflection,
                    // no non-uniform stretch, no rotation/skew).
                    let simple = xf[1].abs() < 1e-6
                        && xf[2].abs() < 1e-6
                        && xf[0] > 0.0
                        && xf[3] > 0.0
                        && (xf[0] - xf[3]).abs() < 1e-4;
                    if simple && !vertical {
                        // Lazy-shape offscreen paragraphs: skip shaping, atlas
                        // uploads and instances for text fully outside the clip.
                        let (dx0, dy0) = mat_apply(xf, t.x, t.y);
                        if !text_maybe_visible(dx0, dy0, t.width * xf[0].abs(), clip) {
                            continue;
                        }
                    }
                    let para = text.paragraph(&t.content, Some(t.width));
                    let sc = (xf[0] * xf[3] - xf[1] * xf[2]).abs().sqrt().max(1e-3);
                    let inline_len = if t.width > 0.0 && t.width < 1.0e4 { t.width } else { para.width };
                    let inst_with_xf = |rect: [f32; 4], kind: f32, m: [f32; 6]| Inst {
                        rect,
                        xf0: [m[0], m[1], m[2], m[3]],
                        xf1: [m[4], m[5], kind, 0.0],
                        clip,
                        uv: [1.0 / ATLAS_SIZE as f32, 1.0 / ATLAS_SIZE as f32, 0.0, 0.0],
                        extra: [0.0, 0.0, clip_r, 0.0],
                        clip_info: [clip_kind, f_gray, f_bright, 0.0],
                        ..Default::default()
                    };
                    for g in &para.glyphs {
                        let run = &t.content.runs[g.run.min(t.content.runs.len() - 1)];
                        let color = mul_alpha(run.style.text_fill_color.unwrap_or(run.style.color), op);
                        if color[3] <= 0.0 {
                            continue;
                        }
                        let phys = g.glyph.physical((0.0, 0.0), sc);
                        let Some(e) = self.atlas_entry(text, phys.cache_key) else { continue };
                        // UVs are fractions of the actual atlas edge (the test
                        // renderer uses a tiny atlas; production uses 2048).
                        let s = self.atlas.size as f32;
                        let uv = [e.x as f32 / s, e.y as f32 / s, e.w as f32 / s, e.h as f32 / s];
                        let kind = if e.is_color { 4.0 } else { 3.0 };
                        let mut i;
                        if vertical {
                            let upright = !wm.is_sideways()
                                && match run.style.text_orientation {
                                    rendrix_css::TextOrientation::Upright => true,
                                    rendrix_css::TextOrientation::Mixed => para
                                        .text
                                        .get(g.glyph.start..g.glyph.end)
                                        .and_then(|s| s.chars().next())
                                        .is_some_and(is_upright_vertical_char),
                                    rendrix_css::TextOrientation::Sideways => false,
                                };
                            if upright {
                                let col_left = if wm.is_rl() { t.x + para.height - (g.line_top + g.line_height) } else { t.x + g.line_top };
                                let gw = e.w as f32 / sc;
                                let gh = e.h as f32 / sc;
                                let lx = col_left + (g.line_height - gw) * 0.5;
                                let ly = t.y + g.glyph.x + (g.glyph.w - gh) * 0.5;
                                i = base([lx, ly, gw, gh], kind);
                            } else {
                                let lxf = vertical_line_xf(wm, t.x, t.y, para.height, inline_len, g.line_top, g.line_height);
                                let m = mat_mul(xf, lxf);
                                let lx = (phys.x + e.left) as f32 / sc;
                                let ly = g.line_y + (phys.y - e.top) as f32 / sc;
                                i = inst_with_xf([lx, ly, e.w as f32 / sc, e.h as f32 / sc], kind, m);
                            }
                        } else if simple {
                            // Pixel-snapped placement in device space.
                            // `phys` already carries the glyph's own x/y offset within the line.
                            let (ox, oy) = (t.x, t.y + g.line_y);
                            let (dx, dy) = mat_apply(xf, ox, oy);
                            let px = (dx.round() as i32 + phys.x + e.left) as f32;
                            let py = (dy.round() as i32 + phys.y - e.top) as f32;
                            // Fully-clipped glyphs need no atlas slot and no instance.
                            if px + e.w as f32 <= clip[0]
                                || px >= clip[0] + clip[2]
                                || py + e.h as f32 <= clip[1]
                                || py >= clip[1] + clip[3]
                            {
                                continue;
                            }
                            i = Inst { rect: [px, py, e.w as f32, e.h as f32], xf0: [1.0, 0.0, 0.0, 1.0], xf1: [0.0, 0.0, kind, 0.0], clip, extra: [0.0, 0.0, clip_r, 0.0], clip_info: [clip_kind, f_gray, f_bright, 0.0], ..Default::default() };
                        } else {
                            // Rotated/skewed text: place the glyph quad in local space and let the matrix transform it.
                            let (ox, oy) = (t.x, t.y + g.line_y);
                            let lx = ox + (phys.x + e.left) as f32 / sc;
                            let ly = oy + (phys.y - e.top) as f32 / sc;
                            i = base([lx, ly, e.w as f32 / sc, e.h as f32 / sc], kind);
                        }
                        i.c[0] = color;
                        i.uv = uv;
                        push_inst(insts, batches, Tex::Atlas, i, blur_local);
                    }
                    // Underline / line-through spans.
                    for seg in &para.segments {
                        let run = &t.content.runs[seg.run.min(t.content.runs.len() - 1)];
                        let deco = run.style.text_decoration;
                        if !(deco.underline || deco.line_through || deco.overline) {
                            continue;
                        }
                        let fs = run.style.font_size;
                        let thick = deco.thickness.and_then(|d| d.resolve(fs)).unwrap_or((fs / 14.0).max(1.0)).max(0.5);
                        let under = run.style.text_underline_offset.and_then(|d| d.resolve(fs)).unwrap_or(fs * 0.12);
                        let mut lines = Vec::new();
                        if deco.underline {
                            lines.push(seg.line_y + under);
                        }
                        if deco.line_through {
                            lines.push(seg.line_y - fs * 0.3);
                        }
                        if deco.overline {
                            lines.push(seg.line_y - fs * 0.85);
                        }
                        let color = mul_alpha(deco.color.unwrap_or(run.style.color), op);
                        let seg_m = vertical.then(|| mat_mul(xf, vertical_line_xf(wm, t.x, t.y, para.height, inline_len, seg.line_top, seg.line_height)));
                        let (x0, w) = if vertical { (seg.x, seg.w) } else { (t.x + seg.x, seg.w) };
                        for y in lines {
                            let y = if vertical { y } else { t.y + y };
                            let mut put = |r: [f32; 4]| {
                                let mut i = match seg_m {
                                    Some(m) => inst_with_xf(r, 0.0, m),
                                    None => base(r, 0.0),
                                };
                                i.c[0] = color;
                                push_inst(insts, batches, Tex::Atlas, i, blur_local);
                            };
                            match deco.style {
                                rendrix_css::DecorationStyle::Solid => put([x0, y, w, thick]),
                                rendrix_css::DecorationStyle::Double => {
                                    put([x0, y, w, thick]);
                                    put([x0, y + thick * 2.0, w, thick]);
                                }
                                rendrix_css::DecorationStyle::Dotted | rendrix_css::DecorationStyle::Dashed => {
                                    let (on, off) = if deco.style == rendrix_css::DecorationStyle::Dotted { (thick, thick) } else { (thick * 3.0, thick * 2.0) };
                                    let mut x = x0;
                                    while x < x0 + w {
                                        put([x, y, on.min(x0 + w - x), thick]);
                                        x += on + off;
                                    }
                                }
                                rendrix_css::DecorationStyle::Wavy => {
                                    // A sine drawn as short columns: amplitude and period grow with thickness.
                                    let (amp, period, step) = (thick * 1.5, thick * 6.0 + 4.0, 1.0f32);
                                    let mut x = x0;
                                    while x < x0 + w {
                                        let dy = amp * (std::f32::consts::TAU * (x - x0) / period).sin();
                                        put([x, y + amp + dy, step.min(x0 + w - x) + 0.5, thick]);
                                        x += step;
                                    }
                                }
                            }
                        }
                    }
                }
                Item::PushClip { rect, radius } => {
                    let r = intersect_rect(xf, rect, clip);
                    let sc = (xf[0] * xf[3] - xf[1] * xf[2]).abs().sqrt();
                    // CSS clamps corner radii to the box (a 999px "pill" radius on a 6px-tall
                    // bar is 3px); an unclamped radius would clip the whole box away.
                    let radius = radius.min(rect[2].min(rect[3]) * 0.5).max(0.0);
                    st.clip.push(ClipEntry { rect: r, radius: radius * sc, ellipse: false });
                }
                Item::PushEllipseClip { rect } => {
                    let r = intersect_rect(xf, rect, clip);
                    st.clip.push(ClipEntry { rect: r, radius: 0.0, ellipse: true });
                }
                Item::PopClip => {
                    if st.clip.len() > 1 {
                        st.clip.pop();
                    }
                }
                Item::PushTransform(m) => st.xf.push(mat_mul(xf, *m)),
                Item::PopTransform => {
                    if st.xf.len() > 1 {
                        st.xf.pop();
                    }
                }
                Item::PushOpacity(o) => st.opacity.push(op * o),
                Item::PopOpacity => {
                    if st.opacity.len() > 1 {
                        st.opacity.pop();
                    }
                }
                Item::PushCornerShape(k) => st.corner_shape.push(pack_corner_shape(*k)),
                Item::PopCornerShape => {
                    if st.corner_shape.len() > 1 {
                        st.corner_shape.pop();
                    }
                }
                Item::PushFilter(ops) => st.filter.push(ops.clone()),
                Item::PopFilter => {
                    st.filter.pop();
                }
                Item::PushBackdrop(ops) => st.backdrop.push(ops.clone()),
                Item::PopBackdrop => {
                    st.backdrop.pop();
                }
                // 3D viewports ignore opacity (opaque forward pass in v1) but honour
                // the transform + clip stacks: the rect is resolved to device pixels
                // here and the GPU pass re-applies it as viewport + scissor.
                Item::Scene3D(s) => {
                    if s.rect[2] <= 0.0 || s.rect[3] <= 0.0 {
                        continue;
                    }
                    let corners = [mat_apply(xf, s.rect[0], s.rect[1]), mat_apply(xf, s.rect[0] + s.rect[2], s.rect[1]), mat_apply(xf, s.rect[0], s.rect[1] + s.rect[3]), mat_apply(xf, s.rect[0] + s.rect[2], s.rect[1] + s.rect[3])];
                    let (x0, x1) = corners.iter().fold((f32::MAX, f32::MIN), |a, c| (a.0.min(c.0), a.1.max(c.0)));
                    let (y0, y1) = corners.iter().fold((f32::MAX, f32::MIN), |a, c| (a.0.min(c.1), a.1.max(c.1)));
                    let (ix0, iy0) = (x0.max(clip[0]), y0.max(clip[1]));
                    let (ix1, iy1) = (x1.min(clip[0] + clip[2]), y1.min(clip[1] + clip[3]));
                    if ix1 - ix0 >= 0.5 && iy1 - iy0 >= 0.5 {
                        scenes.push(SceneDraw { scene_id: s.scene_id, rect_px: [ix0, iy0, ix1 - ix0, iy1 - iy0] });
                    }
                }
            }
        }
        let _ = IDENTITY;
    }
}

/// Uniform blocks one after the other, each at the offset its dynamic binding needs.
fn in_slots<T: Pod>(items: &[T], slot: u64) -> Vec<u8> {
    let mut out = vec![0; items.len() * slot as usize];
    for (to, item) in out.chunks_exact_mut(slot as usize).zip(items) {
        to[..std::mem::size_of::<T>()].copy_from_slice(bytemuck::bytes_of(item));
    }
    out
}

impl Renderer {
    /// Composite 3D scene viewports over an already-rendered 2D frame.
    ///
    /// `draws` carry physical-pixel rects (see [`SceneDraw`]); each resolves its scene from the
    /// [`crate::scene3d`] store, sets viewport + scissor to the CSS layout rect, and draws
    /// depth-tested. Every mesh is drawn from the per-instance buffer: N copies of one geometry
    /// are one draw call. A scene that enables shadows first fills its directional depth map
    /// (and, when it has a point light, the cube map) in the same encoder. Returns the number of
    /// draw calls recorded.
    fn composite_3d(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        _depth_view: &wgpu::TextureView,
        draws: &[SceneDraw],
        size_px: (u32, u32),
        store: Option<&crate::SceneStore>,
    ) -> usize {
        let Some(store) = store else { return 0 };
        // Phase 1: upload any uncached raw-triangle meshes keyed by stable `geo_id`.
        for d in draws {
            let Some(scene) = store.get(d.scene_id) else { continue };
            for mesh in &scene.meshes {
                let Geometry::Tris { geo_id, verts, indices, .. } = &mesh.geometry else { continue };
                if self.td_tris.contains_key(geo_id) {
                    continue;
                }
                let v: Vec<V3> = verts.iter().copied().map(V3::from).collect();
                let vbuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("rendrix 3d tris"),
                    contents: bytemuck::cast_slice(&v),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let ibuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("rendrix 3d tris idx"),
                    contents: bytemuck::cast_slice(indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                self.td_tris.insert(*geo_id, GpuMesh { vbuf, ibuf, count: indices.len() as u32 });
            }
        }

        struct TdPreparedDraw {
            frame_slot: usize,
            vp: [f32; 4],
            scissor: [u32; 4],
            proj: [[f32; 4]; 4],
            inv_proj: [[f32; 4]; 4],
            cam_near: f32,
            cam_far: f32,
            opaque: Vec<TdMeshSlot>,
            transmissive: Vec<TdMeshSlot>,
            transparent: Vec<TdMeshSlot>,
            all_shadow_meshes: Vec<usize>,
            shadow_cascades: Vec<usize>,
            shadow_spot: Option<usize>,
            shadow_faces: Option<[usize; 6]>,
            shadow_map: u32,
            hdri_id: Option<u32>,
            background: [f32; 4],
            skybox: bool,
            post: crate::scene3d::PostProcess,
            /// Pixels the scene is drawn with.
            inner: [u32; 2],
            /// Distance that is in focus.
            focus: f32,
            time: f32,
            /// The frame block for meshes drawn before the snapshot exists.
            first_frame_slot: usize,
            volume: bool,
            /// The computed sky's cube map and its scene, when it must be drawn again.
            sky_cube: Option<wgpu::TextureView>,
            sky_refresh: Option<crate::scene3d::SceneId>,
            /// Mesh slots that hold emitters, with their particle counts.
            emitters: Vec<(usize, u32)>,
        }
        // Mesh slots with the settings of each sky cube pass, shared by every scene.
        let mut sky_slots: Option<usize> = None;

        let mut frames: Vec<FrameU> = Vec::new();
        let mut meshes: Vec<MeshU> = Vec::new();
        let mut instances: Vec<Inst3> = Vec::new();
        let mut joints: Vec<[[f32; 4]; 4]> = Vec::new();
        let mut prepared: Vec<TdPreparedDraw> = Vec::new();

        for d in draws {
            let (rx, ry, rw, rh) = (d.rect_px[0], d.rect_px[1], d.rect_px[2], d.rect_px[3]);
            if rw < 1.0 || rh < 1.0 {
                continue;
            }
            let Some(scene) = store.get(d.scene_id) else { continue };
            let fills = scene.environment.skybox || scene.background[3] > 0.0 || scene.particles.iter().any(|e| e.count > 0);
            if scene.meshes.is_empty() && !fills {
                continue;
            }
            let (tx, ty) = (size_px.0 as f32, size_px.1 as f32);
            let (cx0, cy0) = (rx.max(0.0), ry.max(0.0));
            let (cx1, cy1) = ((rx + rw).min(tx), (ry + rh).min(ty));
            let (vw, vh) = (cx1 - cx0, cy1 - cy0);
            if vw < 1.0 || vh < 1.0 {
                continue;
            }
            let camera = scene.view_camera();
            let eye = [camera.position.x, camera.position.y, camera.position.z, scene.time];
            let view_mat = camera.view();
            let proj_mat = camera.proj(vw, vh);
            let vp = proj_mat * view_mat;
            let inv_vp = vp.inverse();
            let inv_proj = proj_mat.inverse();

            let worlds = scene.compute_world_transforms();
            let (palette_vec, joint_offsets) = scene.compute_skin_matrices(&worlds);
            let visible = scene.visible_meshes_with_worlds(&vp, &worlds);
            if visible.is_empty() && !fills {
                continue;
            }

            // Each scene begins with a palette of its own.
            joints.resize(joints.len().next_multiple_of(MAX_JOINTS), [[0.0; 4]; 4]);
            let first_joint = joints.len();
            joints.extend(palette_vec);

            let lighting = scene.lighting();
            let mut shadow_cascades: Vec<usize> = Vec::new();
            let mut shadow_spot = None;
            let mut shadow_faces = None;
            let mut csm_vps = [glam::Mat4::IDENTITY; 3];
            let mut csm_splits = [camera.far; 3];
            let mut csm_count = 1u32;
            let mut spot_vp = glam::Mat4::IDENTITY;
            let mut point_shadow = [0.0f32; 4];

            if scene.shadows.enabled && !scene.meshes.is_empty() {
                let (centre, radius) = scene_sphere_with_worlds(&scene.meshes, &worlds, scene.time);
                let (travel, _) = scene.key_light();
                csm_count = scene.shadows.cascades.clamp(1, 3);
                let (vps, splits) = csm_shadow_vps(
                    &camera,
                    vw,
                    vh,
                    travel,
                    csm_count,
                    scene.shadows.map_size,
                    centre,
                    radius,
                );
                csm_vps = vps;
                csm_splits = splits;
                for c in 0..csm_count as usize {
                    shadow_cascades.push(frames.len());
                    frames.push(FrameU { view_proj: csm_vps[c].to_cols_array_2d(), cam_pos: eye, ..FrameU::zeroed() });
                }
                if scene.shadows.spot {
                    let spot = scene.lights.iter().find_map(|l| match l {
                        crate::scene3d::Light::Spot { pos, dir, outer_cone_deg, range, .. } => {
                            Some((*pos, *dir, *outer_cone_deg, *range))
                        }
                        _ => None,
                    });
                    if let Some((pos, dir, outer, range)) = spot {
                        spot_vp = spot_shadow_vp(pos, dir, outer, range);
                        shadow_spot = Some(frames.len());
                        frames.push(FrameU { view_proj: spot_vp.to_cols_array_2d(), cam_pos: eye, ..FrameU::zeroed() });
                    }
                }
                if scene.shadows.point {
                    let point = scene.lights.iter().find_map(|l| match l {
                        crate::scene3d::Light::Point { pos, range, .. } => {
                            Some((*pos, if *range > 0.0 { *range } else { (radius * 4.0).max(1.0) }))
                        }
                        _ => None,
                    });
                    if let Some((pos, far)) = point {
                        point_shadow = [pos.x, pos.y, pos.z, far];
                        let mut slots = [0usize; 6];
                        for (i, face_vp) in point_shadow_vps(pos, far).into_iter().enumerate() {
                            slots[i] = frames.len();
                            frames.push(FrameU { view_proj: face_vp.to_cols_array_2d(), cam_pos: eye, ..FrameU::zeroed() });
                        }
                        shadow_faces = Some(slots);
                    }
                }
            }
            let map = scene.shadows.map_size;
            let mut env = scene.environment;
            let effects = !self.webgl2;
            let computed_sky = env.atmosphere && effects;
            if env.atmosphere && !effects {
                // Without the effect passes, blend two colours that suit the height of the sun.
                let day = (env.sun_dir[1] * 4.0 + 0.4).clamp(0.02, 1.0);
                let low = (1.0 - env.sun_dir[1].abs() * 3.0).clamp(0.0, 1.0);
                env.sky_color = [0.28 * day, 0.47 * day, 0.82 * day];
                env.horizon_color = [(0.62 + 0.35 * low) * day, 0.68 * day, (0.8 - 0.45 * low) * day];
            }
            let (sky_cube, sky_refresh) = if computed_sky {
                let (view, stale) = self.sky_cube(d.scene_id, scene);
                (Some(view), stale.then_some(d.scene_id))
            } else {
                (None, None)
            };
            let vol = &scene.volumetrics;
            let volume = vol.active() && effects;
            // Costly effects keep to a pixel budget; the composite pass enlarges the result.
            let costly = effects && (computed_sky || volume || scene.post.lens.blur > 0.0 || scene.meshes.iter().any(|m| m.material.reflectivity > 0.0));
            let full = [(vw as u32).max(1), (vh as u32).max(1)];
            let scale = match scene.post.resolution {
                s if s > 0.0 => s,
                _ if costly => (2_100_000.0 / (full[0] as f32 * full[1] as f32)).sqrt().min(1.0),
                _ => 1.0,
            };
            let [inner_w, inner_h] = full.map(|v| ((v as f32 * scale).round() as u32).max(1));
            let fog = scene.fog;
            let hdri_info = env.hdri_id.and_then(|id| self.td_hdris.get(&id).map(|e| (id, e.2)));
            let hdri_max_mip = if computed_sky { (SKY_CUBE_MIPS - 1) as f32 } else { hdri_info.map_or(0.0, |(_, max_mip)| (max_mip as f32).max(1.0)) };
            let frame = FrameU {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: inv_vp.to_cols_array_2d(),
                view_mat: view_mat.to_cols_array_2d(),
                cam_pos: eye,
                dir: lighting.dir,
                dir_color: lighting.dir_color,
                point: lighting.point,
                point_color: lighting.point_color,
                spot_pos: lighting.spot_pos,
                spot_dir: lighting.spot_dir,
                spot_color: lighting.spot_color,
                spot_params: lighting.spot_params,
                counts: [lighting.dir_count as f32, lighting.point_count as f32, lighting.spot_count as f32, if lighting.has_hemi { 1.0 } else { 0.0 }],
                ambient: [lighting.ambient[0], lighting.ambient[1], lighting.ambient[2], if scene.post.decodes_colors() { 1.0 } else { 0.0 }],
                hemi_sky: [lighting.hemi_sky[0], lighting.hemi_sky[1], lighting.hemi_sky[2], env.intensity],
                hemi_ground: [lighting.hemi_ground[0], lighting.hemi_ground[1], lighting.hemi_ground[2], if env.skybox { 1.0 } else { 0.0 }],
                env_sky: [env.sky_color[0], env.sky_color[1], env.sky_color[2], env.sun_intensity],
                env_horizon: [env.horizon_color[0], env.horizon_color[1], env.horizon_color[2], hdri_max_mip],
                env_ground: [env.ground_color[0], env.ground_color[1], env.ground_color[2], if computed_sky { 0.0 } else { env.rotation_deg.to_radians() }],
                env_sun_dir: [env.sun_dir[0], env.sun_dir[1], env.sun_dir[2], csm_count as f32],
                env_sun_color: [env.sun_color[0], env.sun_color[1], env.sun_color[2], if shadow_spot.is_some() { 1.0 } else { 0.0 }],
                fog_color: [fog.color[0], fog.color[1], fog.color[2], fog.mode as u8 as f32],
                fog_params: [fog.near, fog.far, fog.density, scene.shadows.radius],
                light_vp: [
                    csm_vps[0].to_cols_array_2d(),
                    csm_vps[1].to_cols_array_2d(),
                    csm_vps[2].to_cols_array_2d(),
                ],
                csm_splits: [csm_splits[0], csm_splits[1], csm_splits[2], 0.0],
                spot_vp: spot_vp.to_cols_array_2d(),
                shadow: [scene.shadows.enabled as u8 as f32, map as f32, 1.0 / map as f32, scene.shadows.bias],
                point_shadow,
                viewport: [inner_w as f32, inner_h as f32, 1.0 / inner_w as f32, 1.0 / inner_h as f32],
                sky0: [if env.space { 2.0 } else { computed_sky as u8 as f32 }, env.clouds, env.stars, env.aurora],
                sky1: [env.cloud_speed, if effects { inner_w.min(inner_h).ilog2().min(5) as f32 } else { 0.0 }, camera.near, camera.far],
                vol0: [vol.density, vol.anisotropy, vol.falloff, vol.base],
                vol1: [vol.noise, vol.ambient, vol.reach.min(camera.far), if volume { vol.steps as f32 } else { 0.0 }],
                vol2: [vol.color[0], vol.color[1], vol.color[2], vol.intensity],
            };

            let mut mesh_slots = Vec::with_capacity(visible.len());
            for mi in visible {
                let mesh = &scene.meshes[mi];
                let geom = match &mesh.geometry {
                    Geometry::Empty => continue,
                    Geometry::Box => TdGeom::Box,
                    Geometry::Plane => TdGeom::Plane,
                    Geometry::Sphere => TdGeom::Sphere,
                    Geometry::Cylinder => TdGeom::Cylinder,
                    Geometry::Cone => TdGeom::Cone,
                    Geometry::Torus => TdGeom::Torus,
                    Geometry::Capsule => TdGeom::Capsule,
                    Geometry::Icosphere => TdGeom::Icosphere,
                    Geometry::Tris { geo_id, .. } => TdGeom::Tris(*geo_id),
                };
                let world_mat = worlds[mi].0;
                let (centre, radius) = mesh.world_sphere_with(world_mat, scene.time);
                if radius < 1e-9 {
                    continue;
                }
                let mat = &mesh.material;
                let tex_opt = |opt: Option<u32>| opt.filter(|&id| id != 0).map(|id| store.texture_key(d.scene_id, id));
                let tex_keys = [
                    tex_opt(mat.texture_id),
                    tex_opt(mat.normal_texture_id),
                    tex_opt(mat.metallic_roughness_texture_id),
                    tex_opt(mat.ao_texture_id),
                    tex_opt(mat.emissive_texture_id),
                ];
                let ao_em_flag = (if tex_keys[3].is_some() { 1.0 } else { 0.0 })
                    + (if tex_keys[4].is_some() { 2.0 } else { 0.0 });
                let joint = joint_offsets.get(mi).map_or(0, |&o| if o == 0 { 0 } else { first_joint + o as usize });
                let (surface, wave0, wave1) = mat.surface.pack();
                let uni = MeshU {
                    base: mat.base_color,
                    emissive: [
                        mat.emissive[0] * mat.emissive_intensity,
                        mat.emissive[1] * mat.emissive_intensity,
                        mat.emissive[2] * mat.emissive_intensity,
                        if mat.alpha_mode == AlphaMode::Mask { mat.alpha_cutoff } else { 0.0 },
                    ],
                    pbr: [mat.metallic, mat.roughness, mat.normal_scale, mat.ao_intensity],
                    extra: [
                        mat.clearcoat,
                        mat.clearcoat_roughness,
                        if mat.receive_shadow { 1.0 } else { 0.0 },
                        if mat.unlit { 1.0 } else { 0.0 },
                    ],
                    uv_xf: [mat.uv_scale[0], mat.uv_scale[1], mat.uv_offset[0], mat.uv_offset[1]],
                    maps: [
                        if tex_keys[0].is_some() { 1.0 } else { 0.0 },
                        if tex_keys[1].is_some() { 1.0 } else { 0.0 },
                        if tex_keys[2].is_some() { 1.0 } else { 0.0 },
                        ao_em_flag,
                    ],
                    trans: [mat.transmission, mat.ior, mat.thickness, (joint % MAX_JOINTS) as f32],
                    atten: [mat.attenuation_color[0], mat.attenuation_color[1], mat.attenuation_color[2], 0.0],
                    user_u: mat.shader_uniforms,
                    rim: [mat.rim_color[0], mat.rim_color[1], mat.rim_color[2], mat.rim_power],
                    film: [mat.iridescence, mat.film_ior, mat.film_nm, mat.dispersion],
                    sheen: [mat.sheen_color[0], mat.sheen_color[1], mat.sheen_color[2], mat.sheen_roughness],
                    subsurface: [mat.subsurface_color[0], mat.subsurface_color[1], mat.subsurface_color[2], mat.subsurface_focus],
                    surf: [mat.anisotropy, if effects { mat.reflectivity } else { 0.0 }, surface, 0.0],
                    wave0,
                    wave1,
                };
                let slot = meshes.len();
                meshes.push(uni);
                let inst_first = instances.len() as u32;
                for world in mesh.world_matrices_with(world_mat, scene.time).iter() {
                    let normal = world.inverse().transpose();
                    let n = normal.to_cols_array_2d();
                    instances.push(Inst3 {
                        model: world.to_cols_array_2d(),
                        normal: [
                            [n[0][0], n[0][1], n[0][2], 0.0],
                            [n[1][0], n[1][1], n[1][2], 0.0],
                            [n[2][0], n[2][1], n[2][2], 0.0],
                        ],
                    });
                }
                let inst_count = instances.len() as u32 - inst_first;
                if inst_count == 0 {
                    meshes.pop();
                    continue;
                }
                let cam = camera.position;
                let dc = [centre[0] - cam.x, centre[1] - cam.y, centre[2] - cam.z];
                let water = mat.surface.is_water();
                let is_transmissive = mat.transmission > 0.001 || water;
                mesh_slots.push(TdMeshSlot {
                    slot,
                    joints: (joint / MAX_JOINTS) as u32 * JOINT_PALETTE_BYTES as u32,
                    geom,
                    transparent: mat.alpha_mode == AlphaMode::Blend && !is_transmissive,
                    transmissive: is_transmissive,
                    reflective: !is_transmissive && mat.alpha_mode != AlphaMode::Blend && mat.reflectivity > 0.0 && effects,
                    water,
                    cast_shadow: mat.cast_shadow,
                    cull: mat.cull,
                    shader_id: mat.shader_id,
                    tex_keys,
                    depth: dc[0] * dc[0] + dc[1] * dc[1] + dc[2] * dc[2],
                    inst_first,
                    inst_count,
                });
            }
            if mesh_slots.is_empty() && !fills {
                continue;
            }
            let mut opaque = Vec::new();
            let mut transmissive = Vec::new();
            let mut transparent = Vec::new();
            for m in mesh_slots {
                if m.transmissive {
                    transmissive.push(m);
                } else if m.transparent {
                    transparent.push(m);
                } else {
                    opaque.push(m);
                }
            }
            // Water lies below the glass that floats on it, and its centre says nothing about that.
            transmissive.sort_by(|a, b| b.water.cmp(&a.water).then(b.depth.partial_cmp(&a.depth).unwrap_or(std::cmp::Ordering::Equal)));
            transparent.sort_by(|a, b| b.depth.partial_cmp(&a.depth).unwrap_or(std::cmp::Ordering::Equal));

            let frame_slot = frames.len();
            frames.push(frame);
            let first_frame_slot = frames.len();
            frames.push(FrameU { sky1: [frame.sky1[0], -1.0, frame.sky1[2], frame.sky1[3]], ..frame });
            if sky_refresh.is_some() && sky_slots.is_none() {
                sky_slots = Some(meshes.len());
                for cone in SKY_CUBE_CONES {
                    meshes.extend((0..6).map(|face| MeshU { base: [face as f32, cone, 0.0, 0.0], ..MeshU::zeroed() }));
                }
            }
            let mut emitters = Vec::new();
            for e in scene.particles.iter().filter(|e| e.count > 0) {
                emitters.push((meshes.len(), e.count));
                let (pos, v, g) = (e.position, e.velocity, e.gravity);
                meshes.push(MeshU {
                    base: e.color,
                    emissive: e.color2,
                    pbr: [e.size, e.size_variation, e.lifetime, e.stretch],
                    extra: [e.shape as u8 as f32, e.additive as u8 as f32, e.turbulence, e.turbulence_speed],
                    uv_xf: [pos.x, pos.y, pos.z, e.spin.to_radians()],
                    maps: [e.extent.x, e.extent.y, e.extent.z, e.burst],
                    trans: [v.x, v.y, v.z, e.speed_variation],
                    atten: [g.x, g.y, g.z, e.seed],
                    rim: [e.fade[0], e.fade[1], e.twinkle, e.softness],
                    ..MeshU::zeroed()
                });
            }
            prepared.push(TdPreparedDraw {
                frame_slot,
                vp: [cx0, cy0, vw, vh],
                scissor: [cx0 as u32, cy0 as u32, vw as u32, vh as u32],
                proj: proj_mat.to_cols_array_2d(),
                inv_proj: inv_proj.to_cols_array_2d(),
                cam_near: camera.near,
                cam_far: camera.far,
                opaque,
                transmissive,
                transparent,
                all_shadow_meshes: Vec::new(),
                shadow_cascades,
                shadow_spot,
                shadow_faces,
                shadow_map: map,
                hdri_id: hdri_info.map(|(id, _)| id),
                background: scene.background,
                skybox: scene.environment.skybox,
                post: scene.post,
                inner: [inner_w, inner_h],
                focus: if scene.post.lens.focus > 0.0 { scene.post.lens.focus } else { camera.position.distance(camera.target).max(camera.near) },
                time: scene.time,
                first_frame_slot,
                volume,
                sky_cube,
                sky_refresh,
                emitters,
            });
        }

        self.td_skies.retain(|id, _| store.get(*id).is_some());
        if !self.td_tris.is_empty() {
            // Keep geometry buffers referenced by any live scene in the store.
            let live: std::collections::HashSet<u64> = store
                .ids()
                .into_iter()
                .filter_map(|id| store.get(id))
                .flat_map(|s| &s.meshes)
                .filter_map(|m| if let Geometry::Tris { geo_id, .. } = m.geometry { Some(geo_id) } else { None })
                .collect();
            self.td_tris.retain(|id, _| live.contains(id));
        }
        if prepared.is_empty() {
            self.last_3d_draws = 0;
            self.last_3d_instances = 0;
            return 0;
        }

        // Write all frame, mesh, instance, joint palette, and post uniforms up front.
        self.ensure_td_capacity(frames.len(), meshes.len().max(1), instances.len().max(1), joints.len().div_ceil(MAX_JOINTS).max(1));
        self.ensure_td_post_capacity(prepared.len() * 32);
        let (fs, ms, ps) = (self.td_frame_slot(), self.td_mesh_slot(), self.td_post_slot());
        let fs_nz = NonZeroU64::new(fs).unwrap();
        let ms_nz = NonZeroU64::new(ms).unwrap();
        self.queue.write_buffer(&self.td_frame_buf, 0, &in_slots(&frames, fs));
        self.queue.write_buffer(&self.td_mesh_buf, 0, &in_slots(&meshes, ms));
        self.queue.write_buffer(&self.td_joint_buf, 0, bytemuck::cast_slice(&joints));
        if !instances.is_empty() {
            self.queue.write_buffer(&self.td_inst_buf, 0, bytemuck::cast_slice(&instances));
        }

        let mut drawn = 0usize;
        let mut inst_total = 0usize;
        let mut post_cursor = 0usize;
        let dummy_depth_view = self.dummy_depth.create_view(&Default::default());
        let dummy_env_view = self.dummy_env_cube.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        });

        for p in prepared {
            let _ = &p.all_shadow_meshes;
            let shadow_bind = Self::make_td_shadow_bind(
                &self.device,
                &self.td_shadow_layout,
                &self.td_frame_buf,
                &self.td_mesh_buf,
                &self.td_joint_buf,
                fs_nz,
                ms_nz,
            );

            // 1. Shadow passes (3-cascade CSM directional + spot perspective + 6-face point cube)
            if !p.shadow_cascades.is_empty() {
                self.ensure_shadow_targets(p.shadow_map);
                let (cascade_views, spot_view, faces) = match &self.td_shadow {
                    Some(shadow) => (shadow.cascade_views.clone(), shadow.spot_view.clone(), shadow.face_views.clone()),
                    None => continue,
                };
                for (ci, &slot) in p.shadow_cascades.iter().enumerate() {
                    self.draw_depth_pass(enc, &cascade_views[ci], &shadow_bind, (slot as u64 * fs) as u32, ms, &p.opaque, true, false);
                }
                if let Some(spot_slot) = p.shadow_spot {
                    self.draw_depth_pass(enc, &spot_view, &shadow_bind, (spot_slot as u64 * fs) as u32, ms, &p.opaque, true, false);
                }
                if let Some(slots) = p.shadow_faces {
                    for (i, face) in faces.iter().enumerate() {
                        self.draw_depth_pass(enc, face, &shadow_bind, (slots[i] as u64 * fs) as u32, ms, &p.opaque, true, false);
                    }
                }
            }

            // 2. Ensure offscreen HDR (+ 4x MSAA + Opaque Snapshot + SSAO + Bloom) target
            let [vp_w, vp_h] = p.inner;
            let hdr_idx = self.ensure_hdr_target(vp_w, vp_h, p.post.msaa);
            let hdr_format = self.td_hdr_targets[hdr_idx].format;
            let hdr_samples = self.td_hdr_targets[hdr_idx].samples;
            let color_view = self.td_hdr_targets[hdr_idx]
                .msaa_view
                .clone()
                .unwrap_or_else(|| self.td_hdr_targets[hdr_idx].resolve_view.clone());
            let resolve_view = if hdr_samples > 1 {
                Some(self.td_hdr_targets[hdr_idx].resolve_view.clone())
            } else {
                None
            };
            let hdr_depth_view = self.td_hdr_targets[hdr_idx].depth_view.clone();
            let opaque_copy_view = self.td_hdr_targets[hdr_idx].opaque_copy_view.clone();
            let depth_1x_view = self.td_hdr_targets[hdr_idx].depth_1x_view.clone();
            let ssao_raw_view = self.td_hdr_targets[hdr_idx].ssao_raw.1.clone();
            let ssao_raw_w = self.td_hdr_targets[hdr_idx].ssao_raw.2;
            let ssao_raw_h = self.td_hdr_targets[hdr_idx].ssao_raw.3;
            let ssao_blur_view = self.td_hdr_targets[hdr_idx].ssao_blur.1.clone();

            let (dir_view, cube_view, spot_view) = self.shadow_views();
            let env_cube_view = p
                .sky_cube
                .clone()
                .or_else(|| p.hdri_id.and_then(|id| self.td_hdris.get(&id).map(|e| e.1.clone())))
                .unwrap_or_else(|| dummy_env_view.clone());
            // The same bindings with another environment, picture or depth to read.
            let bind = |this: &Self, env: &wgpu::TextureView, picture: &wgpu::TextureView, depth: &wgpu::TextureView| {
                Self::make_td_bind(
                    &this.device,
                    &this.td_layout,
                    &this.td_frame_buf,
                    &this.td_mesh_buf,
                    &this.td_joint_buf,
                    fs_nz,
                    ms_nz,
                    &dir_view,
                    &cube_view,
                    &spot_view,
                    env,
                    picture,
                    depth,
                    &this.td_shadow_sampler,
                    &this.td_env_sampler,
                )
            };
            let frame_off = (p.frame_slot as u64 * fs) as u32;

            // 2b. The computed sky: its cube map for reflections when it changed, and the soft
            // parts of what the camera sees at a resolution that stays affordable on any screen.
            if let (Some(id), Some(first)) = (p.sky_refresh, sky_slots) {
                let cube_format = wgpu::TextureFormat::Rgba16Float;
                let draw_pipe = self.td_pipelines.fx(&self.device, "fs_env_face", cube_format, 1);
                let blur_pipe = self.td_pipelines.fx(&self.device, "fs_env_blur", cube_format, 1);
                if let Some(sky) = self.td_skies.get(&id) {
                    for (mip, (_, faces)) in sky.mips.iter().enumerate() {
                        let source = if mip == 0 { &dummy_env_view } else { &sky.mips[mip - 1].0 };
                        let bg = bind(self, source, &self.td_black_view, &dummy_depth_view);
                        for (face, view) in faces.iter().enumerate() {
                            let slot = (first + mip * 6 + face) as u64;
                            self.full_screen(enc, if mip == 0 { &draw_pipe } else { &blur_pipe }, view, wgpu::LoadOp::Clear(wgpu::Color::BLACK), |pass| {
                                pass.set_bind_group(0, &bg, &[frame_off, (slot * ms) as u32, 0]);
                                pass.set_bind_group(1, &self.td_default_mat_bind, &[]);
                            });
                        }
                    }
                }
            }
            let soft_sky = (p.skybox && p.sky_cube.is_some()).then(|| {
                let scale = (440_000.0 / (vp_w as f32 * vp_h as f32)).sqrt().min(1.0);
                let (w, h) = (((vp_w as f32 * scale) as u32).max(1), ((vp_h as f32 * scale) as u32).max(1));
                self.extra_target(hdr_idx, "rendrix 3d soft sky", w, h, false)
            });
            let first_bind = bind(self, &env_cube_view, soft_sky.as_ref().unwrap_or(&opaque_copy_view), &depth_1x_view);
            let td_bind = bind(self, &env_cube_view, &opaque_copy_view, &depth_1x_view);

            // Helper to resolve default or custom WGSL pipeline for a mesh.
            let mut build_draw_list = |slots: &mut dyn Iterator<Item = &TdMeshSlot>, layer: TdLayer| -> Vec<TdItem> {
                let mut items = Vec::new();
                for pm in slots {
                    let pipe = if let Some(sid) = pm.shader_id {
                        if let Some((module, rev)) = self.td_custom_shaders.get(&sid) {
                            self.td_pipelines.get_custom(&self.device, sid, *rev, module, hdr_format, hdr_samples, layer, pm.cull)
                        } else {
                            self.td_pipelines.get(&self.device, hdr_format, hdr_samples, layer, pm.cull)
                        }
                    } else {
                        self.td_pipelines.get(&self.device, hdr_format, hdr_samples, layer, pm.cull)
                    };
                    let mat_bg = self.material_bind(pm.tex_keys);
                    items.push((pipe, mat_bg, pm.geom, pm.slot, pm.joints, pm.inst_first, pm.inst_count));
                }
                items
            };

            let opaque_draws = build_draw_list(&mut p.opaque.iter(), TdLayer::Opaque);
            let transmissive_draws = build_draw_list(&mut p.transmissive.iter(), TdLayer::Opaque);
            let reflective_draws = build_draw_list(&mut p.opaque.iter().filter(|m| m.reflective), TdLayer::Again);
            let transparent_draws = build_draw_list(&mut p.transparent.iter(), TdLayer::Blend);
            let sky_pipe = if p.skybox {
                Some(if soft_sky.is_some() { self.td_pipelines.fx(&self.device, "fs_sky_full", hdr_format, hdr_samples) } else { self.td_pipelines.sky(&self.device, hdr_format, hdr_samples) })
            } else {
                None
            };

            let sprite_pipe = (!p.emitters.is_empty()).then(|| self.td_pipelines.fx(&self.device, "fs_sprite", hdr_format, hdr_samples));
            let first_off = (p.first_frame_slot as u64 * fs) as u32;
            let blurs = p.post.lens.blur > 0.0 && !self.webgl2;
            let needs_depth = blurs || p.volume || sprite_pipe.is_some() || !reflective_draws.is_empty() || p.transmissive.iter().any(|m| m.water);

            // 3. Optional SSAO (1x depth prepass + 16-tap hemisphere SSAO + depth-aware bilateral blur)
            let ssao_active = p.post.ssao_enabled && p.post.ssao_intensity > 1e-3 && !self.webgl2 && !p.opaque.is_empty();
            if ssao_active || needs_depth || soft_sky.is_some() {
                self.draw_depth_pass(enc, &depth_1x_view, &shadow_bind, frame_off, ms, &p.opaque, false, false);
            }
            if let Some(view) = &soft_sky {
                let pipe = self.td_pipelines.fx(&self.device, "fs_sky_soft", hdr_format, 1);
                let bg = bind(self, &env_cube_view, &self.td_black_view, &depth_1x_view);
                self.full_screen(enc, &pipe, view, wgpu::LoadOp::Clear(wgpu::Color::BLACK), |pass| {
                    pass.set_bind_group(0, &bg, &[frame_off, 0, 0]);
                    pass.set_bind_group(1, &self.td_default_mat_bind, &[]);
                });
            }
            let ssao_view = if ssao_active {

                let ssao_pipe = self.td_pipelines.ssao(&self.device, hdr_format);
                let ssao_blur_pipe = self.td_pipelines.ssao_blur(&self.device, hdr_format);

                let ssao_off = (post_cursor as u64 * ps) as u32;
                post_cursor += 1;
                let ssao_u = PostU {
                    p0: [1.0, 0.0, 0.0, 0.0],
                    p1: [0.0, 0.0, 0.0, 1.0],
                    p2: [1.0, 1.0 / vp_w as f32, 1.0 / vp_h as f32, p.post.ssao_intensity],
                    p3: [p.post.ssao_radius, p.post.ssao_bias, p.cam_near, p.cam_far],
                    inv_proj: p.inv_proj,
                    proj: p.proj,
                    ..PostU::zeroed()
                };
                self.queue.write_buffer(&self.td_post_buf, ssao_off as u64, bytemuck::bytes_of(&ssao_u));
                let ssao_bg = self.make_post_bind(&self.white_view, &self.td_black_view, &self.white_view, &depth_1x_view);
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rendrix 3d ssao"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &ssao_raw_view,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&ssao_pipe);
                    pass.set_bind_group(0, &ssao_bg, &[ssao_off]);
                    pass.draw(0..3, 0..1);
                }

                let blur_off = (post_cursor as u64 * ps) as u32;
                post_cursor += 1;
                let blur_u = PostU {
                    p0: [1.0, 0.0, 0.0, 0.0],
                    p1: [0.0, 0.0, 0.0, 1.0],
                    p2: [1.0, 1.0 / ssao_raw_w as f32, 1.0 / ssao_raw_h as f32, 0.0],
                    p3: [0.0; 4],
                    inv_proj: p.inv_proj,
                    proj: p.proj,
                    ..PostU::zeroed()
                };
                self.queue.write_buffer(&self.td_post_buf, blur_off as u64, bytemuck::bytes_of(&blur_u));
                let blur_bg = self.make_post_bind(&ssao_raw_view, &self.td_black_view, &self.white_view, &dummy_depth_view);
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rendrix 3d ssao blur"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &ssao_blur_view,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&ssao_blur_pipe);
                    pass.set_bind_group(0, &blur_bg, &[blur_off]);
                    pass.draw(0..3, 0..1);
                }
                ssao_blur_view
            } else {
                self.white_view.clone()
            };

            // 4. HDR (+ 4x MSAA) Forward Scene Pass 1 (opaque + skybox; plus transparent if no transmissive meshes)
            let has_transmissive = !transmissive_draws.is_empty() || !reflective_draws.is_empty();
            let srgb_dec = |c: f32| if p.post.decodes_colors() { if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) } } else { c };
            let bg = p.background;
            let clear_col = wgpu::Color {
                r: (srgb_dec(bg[0]) * bg[3]) as f64,
                g: (srgb_dec(bg[1]) * bg[3]) as f64,
                b: (srgb_dec(bg[2]) * bg[3]) as f64,
                a: bg[3] as f64,
            };

            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rendrix 3d hdr pass 1"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: resolve_view.as_ref(),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear_col),
                            store: if has_transmissive || hdr_samples == 1 { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &hdr_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: if has_transmissive { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_vertex_buffer(1, self.td_inst_buf.slice(..));
                let mut count = |(d, n): (usize, usize)| {
                    drawn += d;
                    inst_total += n;
                };
                count(self.draw_td_items(&mut pass, &opaque_draws, &first_bind, first_off, ms));
                if let Some(sp) = &sky_pipe {
                    pass.set_pipeline(sp);
                    pass.set_bind_group(0, &first_bind, &[first_off, 0, 0]);
                    pass.set_bind_group(1, &self.td_default_mat_bind, &[]);
                    pass.draw(0..3, 0..1);
                }
                if !has_transmissive {
                    count(self.draw_td_items(&mut pass, &transparent_draws, &first_bind, first_off, ms));
                    if let Some(pipe) = &sprite_pipe {
                        count(self.draw_sprites(&mut pass, pipe, &p.emitters, &first_bind, first_off, ms));
                    }
                }
            }

            // 4b. Physical glass refraction Pass 2: snapshot resolved opaque HDR, then draw transmissive + transparent
            if has_transmissive {
                enc.copy_texture_to_texture(
                    self.td_hdr_targets[hdr_idx].resolve_tex.as_image_copy(),
                    self.td_hdr_targets[hdr_idx].opaque_copy_tex.as_image_copy(),
                    wgpu::Extent3d { width: vp_w, height: vp_h, depth_or_array_layers: 1 },
                );
                let mips = self.td_hdr_targets[hdr_idx].opaque_mips.clone();
                if mips.len() > 1 {
                    let pipe = self.td_pipelines.post(&self.device, "fs_halve", hdr_format);
                    for m in 1..mips.len() {
                        let (w, h) = ((vp_w >> (m - 1)).max(1), (vp_h >> (m - 1)).max(1));
                        let off = (post_cursor as u64 * ps) as u32;
                        post_cursor += 1;
                        let u = PostU { p2: [1.0, 1.0 / w as f32, 1.0 / h as f32, 0.0], ..PostU::zeroed() };
                        self.queue.write_buffer(&self.td_post_buf, off as u64, bytemuck::bytes_of(&u));
                        let bg = self.make_post_bind(&mips[m - 1], &self.td_black_view, &self.white_view, &dummy_depth_view);
                        self.full_screen(enc, &pipe, &mips[m], wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), |pass| pass.set_bind_group(0, &bg, &[off]));
                    }
                }
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rendrix 3d hdr pass 2 transmissive"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: resolve_view.as_ref(),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: if hdr_samples > 1 { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &hdr_depth_view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_vertex_buffer(1, self.td_inst_buf.slice(..));
                for items in [&reflective_draws, &transmissive_draws, &transparent_draws] {
                    let (d, n) = self.draw_td_items(&mut pass, items, &td_bind, frame_off, ms);
                    drawn += d;
                    inst_total += n;
                }
                if let Some(pipe) = &sprite_pipe {
                    let (d, n) = self.draw_sprites(&mut pass, pipe, &p.emitters, &td_bind, frame_off, ms);
                    drawn += d;
                    inst_total += n;
                }
            }

            // 4c. Volumetric light and depth of field. Both need the depth of everything solid.
            let mut scene_resolve = self.td_hdr_targets[hdr_idx].resolve_view.clone();
            let covers = p.volume || blurs;
            let mut all_depth_view = depth_1x_view.clone();
            if covers && !p.transmissive.is_empty() {
                all_depth_view = self.extra_target(hdr_idx, "rendrix 3d depth of all", vp_w, vp_h, true);
                self.draw_depth_pass(enc, &all_depth_view, &shadow_bind, frame_off, ms, &p.opaque, false, false);
                self.draw_depth_pass(enc, &all_depth_view, &shadow_bind, frame_off, ms, &p.transmissive, false, true);
            }
            if covers && ssao_active {
                // Shade the corners now: haze and blur must not be darkened afterwards.
                let off = (post_cursor as u64 * ps) as u32;
                post_cursor += 1;
                let u = PostU { p2: [1.0, 1.0 / vp_w as f32, 1.0 / vp_h as f32, p.post.ssao_intensity], ..PostU::zeroed() };
                self.queue.write_buffer(&self.td_post_buf, off as u64, bytemuck::bytes_of(&u));
                let pipe = self.td_pipelines.post(&self.device, "fs_ssao_apply", hdr_format);
                let bg = self.make_post_bind(&self.white_view, &self.td_black_view, &ssao_view, &dummy_depth_view);
                self.full_screen(enc, &pipe, &scene_resolve, wgpu::LoadOp::Load, |pass| pass.set_bind_group(0, &bg, &[off]));
            }
            if p.volume {
                let scale = (440_000.0 / (vp_w as f32 * vp_h as f32)).sqrt().min(0.5);
                let (w, h) = (((vp_w as f32 * scale) as u32).max(1), ((vp_h as f32 * scale) as u32).max(1));
                let volume_view = self.extra_target(hdr_idx, "rendrix 3d volume", w, h, false);
                let march = self.td_pipelines.fx(&self.device, "fs_volume", hdr_format, 1);
                let apply = self.td_pipelines.fx(&self.device, "fs_volume_apply", hdr_format, 1);
                let march_bind = bind(self, &env_cube_view, &self.td_black_view, &all_depth_view);
                let apply_bind = bind(self, &env_cube_view, &volume_view, &all_depth_view);
                self.full_screen(enc, &march, &volume_view, wgpu::LoadOp::Clear(wgpu::Color::BLACK), |pass| {
                    pass.set_bind_group(0, &march_bind, &[frame_off, 0, 0]);
                    pass.set_bind_group(1, &self.td_default_mat_bind, &[]);
                });
                self.full_screen(enc, &apply, &scene_resolve, wgpu::LoadOp::Load, |pass| {
                    pass.set_bind_group(0, &apply_bind, &[frame_off, 0, 0]);
                    pass.set_bind_group(1, &self.td_default_mat_bind, &[]);
                });
            }
            if blurs {
                let lens_view = self.extra_target(hdr_idx, "rendrix 3d lens", vp_w, vp_h, false);
                let off = (post_cursor as u64 * ps) as u32;
                post_cursor += 1;
                let u = PostU {
                    p2: [1.0, 1.0 / vp_w as f32, 1.0 / vp_h as f32, 0.0],
                    p3: [0.0, 0.0, p.cam_near, p.cam_far],
                    p5: [p.focus, p.post.lens.aperture, p.post.lens.blur * vp_h as f32, 0.0],
                    ..PostU::zeroed()
                };
                self.queue.write_buffer(&self.td_post_buf, off as u64, bytemuck::bytes_of(&u));
                let pipe = self.td_pipelines.post(&self.device, "fs_dof", hdr_format);
                let bg = self.make_post_bind(&scene_resolve, &self.td_black_view, &self.white_view, &all_depth_view);
                self.full_screen(enc, &pipe, &lens_view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), |pass| pass.set_bind_group(0, &bg, &[off]));
                scene_resolve = lens_view;
            }

            // 5. Optional Kawase bloom pyramid, which lens flares are made from as well
            let flare = if self.webgl2 { 0.0 } else { p.post.lens.flare };
            let blooms = p.post.bloom_enabled && p.post.bloom_intensity > 1e-4 && !self.webgl2;
            let bloom_view = if blooms || flare > 0.0 {
                let levels = (p.post.bloom_levels as usize).clamp(2, 7);
                let mips: Vec<(wgpu::TextureView, u32, u32)> = self.td_hdr_targets[hdr_idx].bloom_mips[..levels].iter().map(|m| (m.1.clone(), m.2, m.3)).collect();
                let extract_pipe = self.td_pipelines.bloom_extract(&self.device, hdr_format);
                let down_pipe = self.td_pipelines.bloom_down(&self.device, hdr_format);
                let up_pipe = self.td_pipelines.bloom_up(&self.device, hdr_format);

                let mut push_post = |u: PostU| -> u32 {
                    let off = post_cursor as u64 * ps;
                    self.queue.write_buffer(&self.td_post_buf, off, bytemuck::bytes_of(&u));
                    post_cursor += 1;
                    off as u32
                };

                let off0 = push_post(PostU {
                    p0: [p.post.exposure, 0.0, 0.0, 0.0],
                    p1: [p.post.bloom_threshold, p.post.bloom_radius, 0.0, 1.0],
                    p2: [1.0, 1.0 / vp_w as f32, 1.0 / vp_h as f32, 0.0],
                    p3: [0.0; 4],
                    inv_proj: p.inv_proj,
                    proj: p.proj,
                    ..PostU::zeroed()
                });
                let bg0 = self.make_post_bind(&scene_resolve, &self.td_black_view, &self.white_view, &dummy_depth_view);
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rendrix 3d bloom extract"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &mips[0].0,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&extract_pipe);
                    pass.set_bind_group(0, &bg0, &[off0]);
                    pass.draw(0..3, 0..1);
                }

                for i in 0..levels - 1 {
                    let off = push_post(PostU {
                        p0: [1.0, 0.0, 0.0, 0.0],
                        p1: [0.0, p.post.bloom_radius, 0.0, 1.0],
                        p2: [1.0, 1.0 / mips[i].1 as f32, 1.0 / mips[i].2 as f32, 0.0],
                        p3: [0.0; 4],
                        inv_proj: p.inv_proj,
                        proj: p.proj,
                        ..PostU::zeroed()
                    });
                    let bg = self.make_post_bind(&mips[i].0, &self.td_black_view, &self.white_view, &dummy_depth_view);
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rendrix 3d bloom down"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &mips[i + 1].0,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&down_pipe);
                    pass.set_bind_group(0, &bg, &[off]);
                    pass.draw(0..3, 0..1);
                }

                for i in (0..levels - 1).rev() {
                    let off = push_post(PostU {
                        p0: [1.0, 0.0, 0.0, 0.0],
                        p1: [0.0, p.post.bloom_radius, 0.0, 1.0],
                        p2: [1.0, 1.0 / mips[i + 1].1 as f32, 1.0 / mips[i + 1].2 as f32, 0.0],
                        p3: [0.0; 4],
                        inv_proj: p.inv_proj,
                        proj: p.proj,
                        ..PostU::zeroed()
                    });
                    let bg = self.make_post_bind(&mips[i + 1].0, &self.td_black_view, &self.white_view, &dummy_depth_view);
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rendrix 3d bloom up"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &mips[i].0,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&up_pipe);
                    pass.set_bind_group(0, &bg, &[off]);
                    pass.draw(0..3, 0..1);
                }
                mips[0].0.clone()
            } else {
                self.td_black_view.clone()
            };

            // 6. Tone mapping + SSAO modulation + color grading + premultiplied alpha composite
            let comp_off = (post_cursor as u64 * ps) as u32;
            post_cursor += 1;
            let comp_u = PostU {
                p0: [
                    p.post.exposure,
                    p.post.tone_mapping as u8 as f32,
                    if p.post.srgb { 1.0 } else { 0.0 },
                    // Every level adds its share, so a wider bloom is not a brighter one.
                    if blooms { p.post.bloom_intensity * 4.0 / p.post.bloom_levels.clamp(2, 7) as f32 } else { 0.0 },
                ],
                p1: [p.post.bloom_threshold, p.post.bloom_radius, p.post.vignette, p.post.saturation],
                p2: [
                    p.post.contrast,
                    1.0 / vp_w as f32,
                    1.0 / vp_h as f32,
                    if ssao_active && !covers { p.post.ssao_intensity } else { 0.0 },
                ],
                p3: [p.post.ssao_radius, p.post.ssao_bias, p.cam_near, p.cam_far],
                inv_proj: p.inv_proj,
                proj: p.proj,
                p4: [p.post.lens.aberration, p.post.lens.grain, p.time, flare],
                p5: [0.0, 0.0, 0.0, (p.sky_cube.is_some() || p.volume) as u8 as f32],
            };
            self.queue.write_buffer(&self.td_post_buf, comp_off as u64, bytemuck::bytes_of(&comp_u));
            let comp_pipe = self.td_pipelines.composite(&self.device, self.format);
            let comp_bg = self.make_post_bind(&scene_resolve, &bloom_view, &ssao_view, &dummy_depth_view);
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rendrix 3d composite"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_viewport(p.vp[0], p.vp[1], p.vp[2], p.vp[3], 0.0, 1.0);
                pass.set_scissor_rect(p.scissor[0], p.scissor[1], p.scissor[2], p.scissor[3]);
                pass.set_pipeline(&comp_pipe);
                pass.set_bind_group(0, &comp_bg, &[comp_off]);
                pass.draw(0..3, 0..1);
            }
        }
        self.last_3d_draws = drawn;
        self.last_3d_instances = inst_total;
        drawn
    }

    /// One triangle over the whole of `target`; `bind` sets the bind groups.
    fn full_screen(&self, enc: &mut wgpu::CommandEncoder, pipe: &wgpu::RenderPipeline, target: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>, bind: impl FnOnce(&mut wgpu::RenderPass<'_>)) {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rendrix 3d full-screen pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(pipe);
        bind(&mut pass);
        pass.draw(0..3, 0..1);
    }

    /// Draw prepared meshes; returns the numbers of draw calls and instances.
    fn draw_td_items(&self, pass: &mut wgpu::RenderPass<'_>, items: &[TdItem], bind: &wgpu::BindGroup, frame_off: u32, ms: u64) -> (usize, usize) {
        let mut total = (0, 0);
        for (pipe, mat_bg, geom, slot, joints, inst_first, inst_count) in items {
            let Some(gpu) = self.resolve_gpu_mesh(*geom) else { continue };
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bind, &[frame_off, (*slot as u64 * ms) as u32, *joints]);
            pass.set_bind_group(1, mat_bg, &[]);
            pass.set_vertex_buffer(0, gpu.vbuf.slice(..));
            pass.set_index_buffer(gpu.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..gpu.count, 0, *inst_first..(*inst_first + *inst_count));
            total = (total.0 + 1, total.1 + *inst_count as usize);
        }
        total
    }

    /// Draw emitters: `(mesh slot, particles)` each.
    fn draw_sprites(&self, pass: &mut wgpu::RenderPass<'_>, pipe: &wgpu::RenderPipeline, emitters: &[(usize, u32)], bind: &wgpu::BindGroup, frame_off: u32, ms: u64) -> (usize, usize) {
        pass.set_pipeline(pipe);
        pass.set_bind_group(1, &self.td_default_mat_bind, &[]);
        let mut total = (0, 0);
        for (slot, count) in emitters {
            pass.set_bind_group(0, bind, &[frame_off, (*slot as u64 * ms) as u32, 0]);
            pass.draw(0..6, 0..*count);
            total = (total.0 + 1, total.1 + *count as usize);
        }
        total
    }

    /// Depth texture for the 3D pass, recreated only when the viewport size changes.
    fn depth_view(&mut self, w: u32, h: u32) -> wgpu::TextureView {
        let rebuild = self.depth.as_ref().is_none_or(|(dw, dh, _)| *dw != w || *dh != h);
        if rebuild {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rendrix 3d depth"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth24Plus,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.depth = Some((w, h, tex));
        }
        self.depth.as_ref().unwrap().2.create_view(&Default::default())
    }

    /// Composite caller-supplied 3D viewports over `output_view` (standalone entry
    /// point; `render` calls the same path internally for display-list scenes).
    /// `depth_view` must match `output_view`'s size. Zero draws = zero GPU work.
    pub fn render_3d_scenes(&mut self, store: &crate::SceneStore, draws: &[SceneDraw], output_view: &wgpu::TextureView, depth_view: &wgpu::TextureView) -> usize {
        if draws.is_empty() {
            return 0;
        }
        self.prime();
        let size = self.last_size;
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rendrix 3d frame") });
        self.sync_materials(Some(store));
        self.sync_hdris(Some(store));
        self.sync_custom_shaders(Some(store));
        let n = self.composite_3d(&mut enc, output_view, depth_view, draws, size, Some(store));
        if n > 0 {
            self.queue.submit(Some(enc.finish()));
        }
        self.last_3d_meshes = n;
        n
    }
}

/// The device pixels an instance can touch, as the vertex shader places it.
fn footprint(i: &Inst) -> [f32; 4] {
    let pad = i.extra[3] + 1.5;
    let (x0, y0, x1, y1) = (i.rect[0] - pad, i.rect[1] - pad, i.rect[0] + i.rect[2] + pad, i.rect[1] + i.rect[3] + pad);
    let m = [i.xf0[0], i.xf0[1], i.xf0[2], i.xf0[3], i.xf1[0], i.xf1[1]];
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
        let (x, y) = mat_apply(m, x, y);
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    let c = i.clip;
    [b[0].max(c[0] - 1.0), b[1].max(c[1] - 1.0), b[2].min(c[0] + c[2] + 1.0), b[3].min(c[1] + c[3] + 1.0)]
}

/// Bounds of every pixel that can differ between two frames, given everything they draw in
/// order: what lies between their common beginning and their common end.
fn damage(old: &[Inst], new: &[Inst], size: (u32, u32)) -> [u32; 4] {
    if old.len() == new.len() && bytemuck::cast_slice::<Inst, u8>(old) == bytemuck::cast_slice::<Inst, u8>(new) {
        return [0, 0, 0, 0];
    }
    let same = |a: &Inst, b: &Inst| bytemuck::bytes_of(a) == bytemuck::bytes_of(b);
    let head = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
    let (old, new) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut add = |i: &Inst| {
        let f = footprint(i);
        if f[2] > f[0] && f[3] > f[1] {
            b = [b[0].min(f[0]), b[1].min(f[1]), b[2].max(f[2]), b[3].max(f[3])];
        }
    };
    if old.len() == new.len() {
        // Same shape: only the pairs that differ count.
        for (a, b) in old.iter().zip(new).filter(|(a, b)| !same(a, b)) {
            add(a);
            add(b);
        }
    } else {
        old.iter().chain(new).for_each(add);
    }
    let x = |v: f32| v.clamp(0.0, size.0 as f32) as u32;
    let y = |v: f32| v.clamp(0.0, size.1 as f32) as u32;
    let (x0, y0, x1, y1) = (x(b[0].floor()), y(b[1].floor()), x(b[2].ceil()), y(b[3].ceil()));
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

/// The transforms a display list opens with, multiplied together, and how many there are.
fn leading_transform(items: &[Item]) -> (Matrix, usize) {
    let mut m = IDENTITY;
    let mut n = 0;
    while let Some(Item::PushTransform(t)) = items.get(n) {
        m = mat_mul(m, *t);
        n += 1;
    }
    (m, n)
}

impl CachedLayer {
    fn bytes(&self) -> u64 {
        self.tex.iter().chain(self.blur.iter().map(|b| &b.2)).map(TargetTex::bytes).sum()
    }
}

impl TargetTex {
    fn bytes(&self) -> u64 {
        4 * self.width as u64 * self.height as u64
    }
}

fn is_open(item: &Item) -> bool {
    matches!(item, Item::PushTransform(_) | Item::PushClip { .. } | Item::PushEllipseClip { .. } | Item::PushOpacity(_) | Item::PushFilter(_) | Item::PushBackdrop(_) | Item::PushCornerShape(_))
}

fn is_close(item: &Item) -> bool {
    matches!(item, Item::PopTransform | Item::PopClip | Item::PopOpacity | Item::PopFilter | Item::PopBackdrop | Item::PopCornerShape)
}

/// `corner-shape` as shaders unpack it from above the clip kind in `Inst::clip_info`: twice a code
/// that is 0 for round and otherwise places -6..6 in 512..=3584, with square and notch outside.
fn pack_corner_shape(k: f32) -> f32 {
    if (k - 1.0).abs() < 1e-3 {
        return 0.0;
    }
    let code = if k >= 50.0 {
        4000.0
    } else if k <= -50.0 {
        100.0
    } else {
        ((k.clamp(-6.0, 6.0) + 8.0) * 256.0).round()
    };
    code * 2.0
}

/// The device-space bounds `[x0, y0, x1, y1]` of a rectangle.
fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

/// Conservative device-space bounding box of pixels a backdrop-reading layer may sample
/// (including Gaussian blur halo and liquid-glass refraction reach).
/// Whether a layer or any non-isolated descendant layer reads the backdrop behind it.
fn layer_reads_backdrop(info: &LayerInfo, children: &[Item]) -> bool {
    if !info.backdrop.is_empty() || info.blend.reads_backdrop() || info.effects.iter().any(|e| e.reads_backdrop()) {
        return true;
    }
    !info.isolate && info.filter.is_empty() && info.effects.is_empty() && info.blend == rendrix_css::BlendMode::Normal && children_read_backdrop(children)
}

fn children_read_backdrop(items: &[Item]) -> bool {
    let mut skip_depth = 0usize;
    for item in items {
        match item {
            Item::PushLayer(l) => {
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                if !l.backdrop.is_empty() || l.blend.reads_backdrop() || l.effects.iter().any(|e| e.reads_backdrop()) {
                    return true;
                }
                if l.isolate || !l.filter.is_empty() || !l.effects.is_empty() || l.blend != rendrix_css::BlendMode::Normal {
                    skip_depth = 1;
                }
            }
            Item::PopLayer => {
                skip_depth = skip_depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    false
}

fn backdrop_sample_bounds(info: &LayerInfo, open: &[Item], scale: f32, size_px: (u32, u32)) -> [f32; 4] {
    if info.projection.is_some() {
        return [0.0, 0.0, size_px.0 as f32, size_px.1 as f32];
    }
    let mut xf = [scale, 0.0, 0.0, scale, 0.0, 0.0];
    for item in open {
        if let Item::PushTransform(m) = item {
            xf = mat_mul(xf, *m);
        }
    }
    let r = info.rect;
    let mut b = device_bounds(xf, r);
    let glass = rendrix_css::liquid_glass(&info.backdrop);
    let neck = glass.and_then(|g| g.merge).unwrap_or(0.0);
    for s in &info.glass {
        let [x, y, w, h] = s.rect;
        let sb = device_bounds(xf, [r[0] + x - neck, r[1] + y - neck, w + 2.0 * neck, h + 2.0 * neck]);
        b = [b[0].min(sb[0]), b[1].min(sb[1]), b[2].max(sb[2]), b[3].max(sb[3])];
    }
    let bb = info.backdrop.iter().find_map(|op| if let FilterOp::Blur(rad) = op { Some(*rad) } else { None }).unwrap_or(0.0);
    // Positive liquid-glass refraction shifts samples inward (-normal), never outside the box;
    // only negative refraction can reach outside.
    let glass_pad = glass.map_or(0.0, |g| if g.refraction < 0.0 { ((-g.refraction) * (1.0 + g.dispersion.max(0.0)) * scale).ceil() } else { 0.0 });
    let pad = (bb * scale * 3.5).ceil() + glass_pad + 2.0;
    [(b[0] - pad).max(0.0), (b[1] - pad).max(0.0), (b[2] + pad).min(size_px.0 as f32), (b[3] + pad).min(size_px.1 as f32)]
}

fn device_bounds(xf: Matrix, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
    [(x, y), (x + w, y), (x, y + h), (x + w, y + h)]
        .map(|(x, y)| mat_apply(xf, x, y))
        .iter()
        .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)])
}

/// The device-px AABB of the clips open around a layer (`None` when nothing clips), for
/// scissoring a projected layer's quad.
fn open_clip_px(open: &[Item], scale: f32, size_px: (u32, u32)) -> Option<[u32; 4]> {
    let mut xf_stack = vec![[scale, 0.0, 0.0, scale, 0.0, 0.0]];
    let mut clip: Option<[f32; 4]> = None;
    for item in open {
        let xf = *xf_stack.last().unwrap();
        match item {
            Item::PushTransform(m) => xf_stack.push(mat_mul(xf, *m)),
            Item::PushClip { rect, .. } | Item::PushEllipseClip { rect } => {
                let pts = [mat_apply(xf, rect[0], rect[1]), mat_apply(xf, rect[0] + rect[2], rect[1]), mat_apply(xf, rect[0], rect[1] + rect[3]), mat_apply(xf, rect[0] + rect[2], rect[1] + rect[3])];
                let (x0, y0, x1, y1) = pts.iter().fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |a, p| (a.0.min(p.0), a.1.min(p.1), a.2.max(p.0), a.3.max(p.1)));
                clip = Some(match clip {
                    None => [x0, y0, x1, y1],
                    Some(c) => [c[0].max(x0), c[1].max(y0), c[2].min(x1), c[3].min(y1)],
                });
            }
            _ => {}
        }
    }
    let c = clip?;
    // Empty (zero-sized) when the clips leave nothing: callers skip the draw then.
    let x0 = c[0].floor().clamp(0.0, size_px.0 as f32) as u32;
    let y0 = c[1].floor().clamp(0.0, size_px.1 as f32) as u32;
    let x1 = c[2].ceil().clamp(0.0, size_px.0 as f32) as u32;
    let y1 = c[3].ceil().clamp(0.0, size_px.1 as f32) as u32;
    Some([x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)])
}

fn closing(item: &Item) -> Option<Item> {
    match item {
        Item::PushTransform(_) => Some(Item::PopTransform),
        Item::PushClip { .. } | Item::PushEllipseClip { .. } => Some(Item::PopClip),
        Item::PushOpacity(_) => Some(Item::PopOpacity),
        Item::PushFilter(_) => Some(Item::PopFilter),
        Item::PushCornerShape(_) => Some(Item::PopCornerShape),
        Item::PushBackdrop(_) => Some(Item::PopBackdrop),
        _ => None,
    }
}

/// Blend modes that cut the layer beneath to a shape instead of painting onto it.
fn is_mask(b: rendrix_css::BlendMode) -> bool {
    matches!(b, rendrix_css::BlendMode::SourceIn | rendrix_css::BlendMode::DestinationOut)
}

/// True when one of the layers directly inside `children` masks the rest of them.
fn masked_by_child(children: &[Item]) -> bool {
    let mut depth = 0;
    children.iter().any(|i| match i {
        Item::PushLayer(l) => {
            depth += 1;
            depth == 1 && is_mask(l.blend)
        }
        Item::PopLayer => {
            depth -= 1;
            false
        }
        _ => false,
    })
}

/// How far, in logical pixels, `ops` spread what they are applied to.
fn filter_reach(ops: &[FilterOp]) -> f32 {
    ops.iter()
        .map(|op| match *op {
            FilterOp::Blur(s) => s * 3.5,
            FilterOp::DropShadow { dx, dy, sigma, .. } => dx.abs().max(dy.abs()) + sigma * 3.5,
            _ => 0.0,
        })
        .sum()
}

/// Device-space bounds `[x0, y0, x1, y1]` of everything `children` paint under the markers in
/// `open`, inside a target of `size_px`. `None` when they paint nothing.
fn painted_bounds(open: &[Item], children: &[Item], text: &mut TextSystem, scale: f32, size_px: (u32, u32)) -> Option<[f32; 4]> {
    let screen = [0.0, 0.0, size_px.0 as f32, size_px.1 as f32];
    let (mut xfs, mut clips, mut pads) = (vec![[scale, 0.0, 0.0, scale, 0.0, 0.0]], vec![NO_CLIP], vec![0.0f32]);
    let mut out: Option<[f32; 4]> = None;
    let mut skip = 0;
    for item in open.iter().chain(children) {
        if skip > 0 {
            match item {
                Item::PushLayer(_) => skip += 1,
                Item::PopLayer => skip -= 1,
                _ => {}
            }
            continue;
        }
        let (xf, clip, pad) = (*xfs.last().unwrap(), *clips.last().unwrap(), *pads.last().unwrap());
        // `r` in logical pixels, grown by `grow` logical pixels.
        let mut add = |r: [f32; 4], grow: f32| {
            let d = intersect_rect(xf, &[r[0] - grow, r[1] - grow, r[2] + 2.0 * grow, r[3] + 2.0 * grow], clip);
            if d[2] > 0.0 && d[3] > 0.0 {
                let d = [d[0] - pad, d[1] - pad, d[0] + d[2] + pad, d[1] + d[3] + pad];
                out = Some(out.map_or(d, |o| [o[0].min(d[0]), o[1].min(d[1]), o[2].max(d[2]), o[3].max(d[3])]));
            }
        };
        match item {
            Item::Rect(r) => add(r.rect, 0.0),
            Item::Shadow(s) => add(s.rect, if s.inset { 0.0 } else { s.blur * 1.5 }),
            Item::Image(i) => add(i.rect, 0.0),
            Item::Scene3D(s) => add(s.rect, 0.0),
            Item::Text(t) => {
                let (x, y) = mat_apply(xf, t.x, t.y);
                if xf[1].abs() < 1e-6 && xf[2].abs() < 1e-6 && !text_maybe_visible(x, y, t.width * xf[0].abs(), screen) {
                    continue;
                }
                let p = text.paragraph(&t.content, Some(t.width));
                let (mut a, mut b, mut h) = (0.0f32, p.width, p.height);
                for s in &p.segments {
                    (a, b) = (a.min(s.x), b.max(s.x + s.w));
                }
                if t.content.container.writing_mode.is_vertical() {
                    (b, h) = (b.max(h), h.max(b));
                }
                // Glyphs and decorations hang out of their line by less than an em.
                let em = t.content.runs.iter().map(|r| r.style.font_size).fold(0.0f32, f32::max);
                add([t.x + a, t.y, b - a, h], em);
            }
            Item::PushTransform(m) => xfs.push(mat_mul(xf, *m)),
            Item::PopTransform if xfs.len() > 1 => drop(xfs.pop()),
            Item::PushClip { rect, .. } | Item::PushEllipseClip { rect } => clips.push(intersect_rect(xf, rect, clip)),
            Item::PopClip if clips.len() > 1 => drop(clips.pop()),
            Item::PushLayer(l) => match l.projection {
                // Where a projected plane ends up can be anywhere.
                Some(_) => {
                    out = Some(screen);
                    skip = 1;
                }
                None => {
                    let k = (xf[0].abs() + xf[2].abs()).max(xf[1].abs() + xf[3].abs());
                    let margin = l.effects.iter().map(|e| e.margin).fold(0.0f32, f32::max) * k;
                    pads.push(pad + filter_reach(&l.filter) * scale + margin);
                    if !l.effects.is_empty() || !l.backdrop.is_empty() {
                        add(l.rect, margin);
                    }
                }
            },
            Item::PopLayer if pads.len() > 1 => drop(pads.pop()),
            _ => {}
        }
    }
    out
}

/// 2D affine matrix mapping horizontal paragraph coordinates of one line into physical
/// vertical-writing-mode coordinates.
fn vertical_line_xf(
    wm: rendrix_css::WritingMode,
    tx: f32,
    ty: f32,
    para_height: f32,
    inline_len: f32,
    line_top: f32,
    line_height: f32,
) -> [f32; 6] {
    match wm {
        rendrix_css::WritingMode::VerticalRl | rendrix_css::WritingMode::SidewaysRl => {
            [0.0, 1.0, -1.0, 0.0, tx + para_height, ty]
        }
        rendrix_css::WritingMode::VerticalLr => {
            [0.0, 1.0, -1.0, 0.0, tx + 2.0 * line_top + line_height, ty]
        }
        rendrix_css::WritingMode::SidewaysLr => [0.0, -1.0, 1.0, 0.0, tx, ty + inline_len],
        rendrix_css::WritingMode::HorizontalTb => [1.0, 0.0, 0.0, 1.0, tx, ty],
    }
}

/// Characters that stand upright in `text-orientation: mixed` vertical text (UAX #50 common CJK
/// and wide ranges: CJK Unified Ideographs, Hiragana, Katakana, Hangul, CJK symbols/fullwidth).
fn is_upright_vertical_char(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x2E80..=0x303F
            | 0x3040..=0x30FF
            | 0x3100..=0x31FF
            | 0x3200..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FA1F
    )
}

/// Index of the `PopLayer` matching the `PushLayer` at `start`.
fn matching_pop(items: &[Item], start: usize) -> usize {
    let mut depth = 1usize;
    for (i, item) in items.iter().enumerate().skip(start) {
        match item {
            Item::PushLayer(_) => depth += 1,
            Item::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    items.len().saturating_sub(1)
}

/// Whether an item puts 2D pixels on the page.
fn paints(item: &Item) -> bool {
    matches!(item, Item::Rect(_) | Item::Shadow(_) | Item::Text(_) | Item::Image(_))
}

/// Whether anything is painted after a 3D viewport, and so may lie on top of it.
fn scene_is_covered(items: &[Item]) -> bool {
    items.iter().skip_while(|i| !matches!(i, Item::Scene3D(_))).any(paints)
}

/// Split a display list into flat runs and isolated layers. A run draws its 3D viewports last, so
/// what is painted after a viewport starts a new run on top of it. Ancestor transform/clip
/// markers open at a boundary are replayed around each run and each layer's children so
/// flatten state (and hit-test geometry) stays identical to the un-split frame.
fn plan_segments(items: &[Item]) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut open: Vec<Item> = Vec::new();
    let mut chunk: Vec<Item> = Vec::new();
    // What was open where the current run starts. The run may close some of it, but everything
    // before that point is still drawn inside it.
    let mut prefix: Vec<Item> = Vec::new();
    let mut has_scene = false;
    let flush = |chunk: &mut Vec<Item>, prefix: &[Item], open: &[Item], out: &mut Vec<Segment>| {
        if !chunk.is_empty() {
            let mut flat = prefix.to_vec();
            flat.append(chunk);
            flat.extend(open.iter().rev().filter_map(closing));
            out.push(Segment::Flat(FlatSegment { items: flat }));
        }
    };
    let mut i = 0usize;
    while i < items.len() {
        match &items[i] {
            Item::PushLayer(info) => {
                flush(&mut chunk, &prefix, &open, &mut out);
                let end = matching_pop(items, i + 1);
                out.push(Segment::Layer {
                    info: info.clone(),
                    open: open.clone(),
                    children: if end > i + 1 { items[i + 1..end].to_vec() } else { Vec::new() },
                });
                i = (end + 1).min(items.len());
                prefix = open.clone();
                has_scene = false;
                continue;
            }
            Item::PopLayer => {}
            item => {
                if has_scene && paints(item) {
                    flush(&mut chunk, &prefix, &open, &mut out);
                    prefix = open.clone();
                    has_scene = false;
                }
                has_scene |= matches!(item, Item::Scene3D(_));
                if is_open(item) {
                    open.push(item.clone());
                } else if is_close(item) {
                    open.pop();
                }
                chunk.push(item.clone());
            }
        }
        i += 1;
    }
    flush(&mut chunk, &prefix, &open, &mut out);
    out
}

fn mul_alpha(c: Color, k: f32) -> [f32; 4] {
    [c.r, c.g, c.b, c.a * k]
}

/// The shader mixes and blends border colours premultiplied (see `Inst::bcolors`).
fn premul_alpha(c: Color, k: f32) -> [f32; 4] {
    let a = c.a * k;
    [c.r * a, c.g * a, c.b * a, a]
}

fn clamp_radii(r: [f32; 4], w: f32, h: f32) -> [f32; 4] {
    // CSS: scale all radii down uniformly if adjacent radii exceed a side.
    let f = [
        if r[0] + r[1] > 0.0 { w / (r[0] + r[1]) } else { f32::MAX },
        if r[1] + r[2] > 0.0 { h / (r[1] + r[2]) } else { f32::MAX },
        if r[2] + r[3] > 0.0 { w / (r[2] + r[3]) } else { f32::MAX },
        if r[3] + r[0] > 0.0 { h / (r[3] + r[0]) } else { f32::MAX },
    ]
    .into_iter()
    .fold(1.0f32, f32::min);
    [r[0] * f, r[1] * f, r[2] * f, r[3] * f]
}

fn set_gradient(i: &mut Inst, kind: f32, angle: f32, stops: &[(Color, f32)], op: f32) {
    let n = stops.len().min(4);
    i.xf1[3] = kind;
    i.extra[0] = angle;
    i.extra[1] = n as f32;
    for (k, (c, p)) in stops.iter().take(4).enumerate() {
        i.c[k] = mul_alpha(*c, op);
        i.stops[k] = *p;
    }
    // Stops beyond the 4th are dropped; make the last kept stop the end of the ramp.
    if stops.len() > 4 {
        i.stops[3] = 1.0;
    }
}

/// Expand a [`Gradient`] into GPU instances. The shader evaluates up to four stops per
/// instance, so longer ramps are split into chunks that share their boundary stop; each chunk
/// is transparent outside its own range (flags 1/2), so together they paint the full ramp
/// without overlap. Geometry (radial centre/radii, conic centre) travels in `bcolors[3]` and
/// the repeat window in `bcolors[2]`; these are free because gradient chunks carry no border.
fn gradient_insts(base: &Inst, rect: &[f32; 4], g: &Gradient, op: f32) -> Vec<Inst> {
    let stops = &g.stops;
    let n = stops.len();
    if n == 0 {
        return Vec::new();
    }
    let mut proto = *base;
    proto.border = [0.0; 4];
    proto.bcolors = [[0.0; 4]; 4];
    proto.bstyle = [0.0; 4];
    if n == 1 {
        proto.c[0] = mul_alpha(stops[0].0, op);
        return vec![proto];
    }
    let (kind, angle, geo) = match g.shape {
        GradientShape::Linear { angle } => (1.0, angle, [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5, 0.0, 0.0]),
        GradientShape::Radial { center, radii } => (2.0, 0.0, [center[0], center[1], radii[0].max(1e-3), radii[1].max(1e-3)]),
        GradientShape::Conic { center, from } => (3.0, from, [center[0], center[1], 0.0, 0.0]),
    };
    proto.xf1[3] = kind;
    proto.extra[0] = angle;
    proto.bcolors[3] = geo;
    let mut flags = 8u32;
    if g.repeating {
        let (first, last) = (stops[0].1, stops[n - 1].1);
        let period = last - first;
        if period <= 1e-6 {
            // A zero-length repeating ramp renders as its last colour (CSS: the average,
            // which for a hard ramp is visually the same for the common single-colour case).
            proto.xf1[3] = 0.0;
            proto.c[0] = mul_alpha(stops[n - 1].0, op);
            return vec![proto];
        }
        flags |= 4;
        proto.bcolors[2] = [first, period, 0.0, 0.0];
    }
    let mut out = Vec::with_capacity((n + 1) / 3);
    let mut start = 0;
    loop {
        let end = (start + 3).min(n - 1);
        let mut i = proto;
        let mut f = flags;
        if start > 0 {
            f |= 1;
        }
        if end < n - 1 {
            f |= 2;
        }
        i.clip_info[3] = f as f32;
        i.extra[1] = (end - start + 1) as f32;
        for (k, (c, p)) in stops[start..=end].iter().enumerate() {
            i.c[k] = mul_alpha(*c, op);
            i.stops[k] = *p;
        }
        out.push(i);
        if end == n - 1 {
            break;
        }
        start = end;
    }
    out
}

/// Fold a filter stack to per-instance factors: `(grayscale 0..1, brightness, blur radius px)`.
/// Sequential grayscale ops compose as `1 - Π(1 - g)`; brightness multiplies; blur radii add
/// (capped — the offset-copy expansion below is O(blur) work per instance).
fn filter_fold(stack: &[Vec<FilterOp>]) -> (f32, f32, f32) {
    let (mut g, mut b, mut r) = (0.0f32, 1.0f32, 0.0f32);
    for ops in stack {
        for op in ops {
            match op {
                FilterOp::Grayscale(x) => g += (1.0 - g) * x,
                FilterOp::Brightness(x) => b *= x,
                FilterOp::Blur(x) => r += x,
                // Colour-matrix ops always travel through an offscreen layer (see
                // `FilterOp::is_instance_foldable`); the layer composite applies them.
                _ => {}
            }
        }
    }
    (g.clamp(0.0, 1.0), b.max(0.0), r.clamp(0.0, 24.0))
}

/// Intersect a clip rect (local space) with the current clip, both in device space.
fn intersect_rect(xf: Matrix, rect: &[f32; 4], clip: [f32; 4]) -> [f32; 4] {
    let corners = [mat_apply(xf, rect[0], rect[1]), mat_apply(xf, rect[0] + rect[2], rect[1]), mat_apply(xf, rect[0], rect[1] + rect[3]), mat_apply(xf, rect[0] + rect[2], rect[1] + rect[3])];
    let (x0, x1) = corners.iter().fold((f32::MAX, f32::MIN), |a, c| (a.0.min(c.0), a.1.max(c.0)));
    let (y0, y1) = corners.iter().fold((f32::MAX, f32::MIN), |a, c| (a.0.min(c.1), a.1.max(c.1)));
    let (nx0, ny0, nx1, ny1) = (x0.max(clip[0]), y0.max(clip[1]), x1.min(clip[0] + clip[2]), y1.min(clip[1] + clip[3]));
    [nx0, ny0, (nx1 - nx0).max(0.0), (ny1 - ny0).max(0.0)]
}

/// Emit one instance, merging into the current batch when the texture matches.
/// `blur` is the local-space offset step for `filter: blur()` (0 = one copy): the content is
/// expanded into a centre + 4 axis copies whose weights sum to 1, a box-blur approximation
/// that keeps batching identical (same texture, consecutive instances).
fn push_inst(insts: &mut Vec<Inst>, batches: &mut Vec<Batch>, tex: Tex, inst: Inst, blur: f32) {
    let emit = |insts: &mut Vec<Inst>, batches: &mut Vec<Batch>, inst: Inst| {
        let idx = insts.len() as u32;
        insts.push(inst);
        match batches.last_mut() {
            Some(b) if b.tex == tex && b.end == idx => b.end += 1,
            _ => batches.push(Batch { tex, start: idx, end: idx + 1 }),
        }
    };
    if blur <= 0.0 {
        emit(insts, batches, inst);
        return;
    }
    // Copies: the centre paints at full strength (opaque interiors stay exact) and the
    // four axis offsets add a soft halo. Instance colors are non-premultiplied, so only
    // the alpha is scaled — scaling rgb too would double-premultiply in the shader.
    const COPIES: [(f32, f32, f32); 5] = [(0.0, 0.0, 1.0), (1.0, 0.0, 0.25), (-1.0, 0.0, 0.25), (0.0, 1.0, 0.25), (0.0, -1.0, 0.25)];
    for (dx, dy, w) in COPIES {
        let mut c = inst.clone();
        c.rect[0] += dx * blur;
        c.rect[1] += dy * blur;
        for k in 0..4 {
            c.c[k][3] *= w;
        }
        emit(insts, batches, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::GpuContext;
    use crate::display::Border;
    use rendrix_css::Color;

    fn gfx_border_solid(widths: [f32; 4], color: Color) -> Border {
        Border::solid(widths, color)
    }

    fn render(list: &DisplayList, w: u32, h: u32) -> Option<Vec<u8>> {
        let ctx = GpuContext::headless().ok()?;
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        Some(r.render_to_rgba(list, &mut t, (w, h), 1.0))
    }

    /// Same render on a device restricted to WebGL2 limits (no storage buffers).
    /// This is the exact condition the browser fallback hits, reproducible natively.
    fn render_webgl2(list: &DisplayList, w: u32, h: u32) -> Option<Vec<u8>> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::PRIMARY, flags: wgpu::InstanceFlags::from_build_config().with_env(), ..Default::default() });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })).ok()?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("rendrix webgl2-limits device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .ok()?;
        let mut r = Renderer::new(device, queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        Some(r.render_to_rgba(list, &mut t, (w, h), 1.0))
    }

    fn px(img: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    fn rect(x: f32, y: f32, w: f32, h: f32, c: Color) -> Item {
        Item::Rect(RectItem { rect: [x, y, w, h], radii: [0.0; 4], fill: Fill::Solid(c), border: None })
    }

    #[test]
    fn webgl2_limits_match_native_pixels() {
        // 120 rects = three 48-instance chunks, so the fallback's chunk splitting
        // and dynamic offsets are exercised, not just its shader compilation.
        let mut l = DisplayList::new(128.0, 128.0, Color::WHITE);
        for i in 0..120u32 {
            let x = (i % 12) * 10;
            let y = (i / 12) * 12;
            let c = Color::from_u8((i * 2) as u8, 255 - (i * 2) as u8, (i * 3) as u8, 1.0);
            l.push(rect(x as f32, y as f32, 8.0, 10.0, c));
        }
        let Some(native) = render(&l, 128, 128) else { eprintln!("no GPU adapter, skipping"); return };
        let Some(compat) = render_webgl2(&l, 128, 128) else { eprintln!("no downlevel device, skipping"); return };
        assert_eq!(native, compat, "chunked uniform instances must be pixel-identical to storage-buffer instances");
    }

    #[test]
    fn draws_filled_rects_in_order() {
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(8.0, 8.0, 32.0, 32.0, Color::from_u8(255, 0, 0, 1.0)));
        l.push(rect(24.0, 24.0, 32.0, 32.0, Color::from_u8(0, 0, 255, 1.0)));
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping");  return };
        assert_eq!(px(&img, 64, 2, 2), [255, 255, 255, 255]);
        assert_eq!(px(&img, 64, 12, 12), [255, 0, 0, 255]);
        assert_eq!(px(&img, 64, 30, 30), [0, 0, 255, 255], "later item paints over earlier");
        assert_eq!(px(&img, 64, 50, 50), [0, 0, 255, 255]);
    }

    #[test]
    fn per_side_border_colors_and_dashes() {
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        let sides = Border {
            widths: [6.0; 4],
            colors: [
                Color::from_u8(255, 0, 0, 1.0),   // top
                Color::from_u8(0, 255, 0, 1.0),   // right
                Color::from_u8(0, 0, 255, 1.0),   // bottom
                Color::from_u8(255, 255, 0, 1.0), // left
            ],
            styles: [0; 4],
        };
        l.push(Item::Rect(RectItem {
            rect: [8.0, 8.0, 48.0, 48.0],
            radii: [0.0; 4],
            fill: Fill::Solid(Color::BLACK),
            border: Some(sides),
        }));
        let Some(img) = render(&l, 64, 64) else { return };
        assert_eq!(px(&img, 64, 32, 10), [255, 0, 0, 255], "top border is red");
        assert_eq!(px(&img, 64, 54, 32), [0, 255, 0, 255], "right border is green");
        assert_eq!(px(&img, 64, 32, 54), [0, 0, 255, 255], "bottom border is blue");
        assert_eq!(px(&img, 64, 10, 32), [255, 255, 0, 255], "left border is yellow");

        // Dashed border alternates colour and fill along the edge.
        let mut d = DisplayList::new(64.0, 64.0, Color::WHITE);
        d.push(Item::Rect(RectItem {
            rect: [8.0, 8.0, 48.0, 48.0],
            radii: [0.0; 4],
            fill: Fill::Solid(Color::WHITE),
            border: Some(Border {
                widths: [6.0; 4],
                colors: [Color::from_u8(255, 0, 0, 1.0); 4],
                styles: [1; 4],
            }),
        }));
        let Some(img) = render(&d, 64, 64) else { return };
        assert_eq!(px(&img, 64, 10, 10), [255, 0, 0, 255], "dash is painted");
        assert_eq!(px(&img, 64, 28, 10), [255, 255, 255, 255], "gap shows the fill");
    }

    #[test]
    fn translucent_borders_blend_with_what_is_behind_them() {
        let mut l = DisplayList::new(64.0, 64.0, Color::BLACK);
        l.push(Item::Rect(RectItem { rect: [4.0, 4.0, 56.0, 56.0], radii: [0.0; 4], fill: Fill::None, border: Some(gfx_border_solid([8.0; 4], Color { a: 0.2, ..Color::WHITE })) }));
        let Some(img) = render(&l, 64, 64) else { return };
        let got = px(&img, 64, 32, 7);
        assert!(got[0].abs_diff(51) <= 1, "20% white over black, got {got:?}");
    }

    #[test]
    fn rounded_corners_borders_and_clip() {
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(Item::Rect(RectItem { rect: [4.0, 4.0, 56.0, 56.0], radii: [20.0; 4], fill: Fill::Solid(Color::BLACK), border: Some(gfx_border_solid([4.0; 4], Color::from_u8(0, 255, 0, 1.0))) }));
        l.push(Item::PushClip { rect: [0.0, 0.0, 64.0, 10.0], radius: 0.0 });
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color::from_u8(255, 0, 255, 0.5)));
        l.push(Item::PopClip);
        let Some(img) = render(&l, 64, 64) else { return };
        assert_eq!(px(&img, 64, 1, 30), [255, 255, 255, 255], "outside the box");
        let corner = px(&img, 64, 5, 33);
        assert!(corner[1] > 200 && corner[0] < 60, "left border is green: {corner:?}");
        assert_eq!(px(&img, 64, 1, 11), [255, 255, 255, 255], "rounded corner shows background");
        let center = px(&img, 64, 32, 32);
        assert_eq!(center, [0, 0, 0, 255], "fill inside the border; clip excluded the magenta wash");
        let clipped = px(&img, 64, 1, 5);
        assert!(clipped[0] > 240 && clipped[2] > 240 && (clipped[1] as i32 - 128).abs() < 4, "inside clip: translucent magenta over white: {clipped:?}");
        assert_eq!(px(&img, 64, 1, 20), [255, 255, 255, 255], "below the clip nothing is washed");
    }

    #[test]
    fn linear_gradient_runs_left_to_right() {
        let mut l = DisplayList::new(64.0, 8.0, Color::WHITE);
        l.push(Item::Rect(RectItem {
            rect: [0.0, 0.0, 64.0, 8.0],
            radii: [0.0; 4],
            fill: Fill::Linear { angle: std::f32::consts::FRAC_PI_2, stops: vec![(Color::BLACK, 0.0), (Color::WHITE, 1.0)] },
            border: None,
        }));
        let Some(img) = render(&l, 64, 8) else { return };
        let (a, b, c) = (px(&img, 64, 2, 4)[0], px(&img, 64, 32, 4)[0], px(&img, 64, 61, 4)[0]);
        assert!(a < 30 && (b as i32 - 128).abs() < 12 && c > 225, "{a} {b} {c}");
    }

    #[test]
    fn transform_rotates_geometry() {
        let mut l = DisplayList::new(100.0, 100.0, Color::WHITE);
        l.push(Item::PushTransform([0.0, 1.0, -1.0, 0.0, 100.0, 0.0])); // rotate 90° about origin, shifted right
        l.push(rect(0.0, 0.0, 40.0, 10.0, Color::BLACK)); // becomes a 10-wide, 40-tall column at x=90..100
        l.push(Item::PopTransform);
        let Some(img) = render(&l, 100, 100) else { return };
        assert_eq!(px(&img, 100, 95, 30), [0, 0, 0, 255]);
        assert_eq!(px(&img, 100, 30, 5), [255, 255, 255, 255]);
    }

    #[test]
    fn text_ink_matches_the_measured_extent() {
        use rendrix_css::ComputedStyle;
        use rendrix_layout::{InlineContent, InlineRun, TextMeasurer};
        use std::sync::Arc;
        let mut s = ComputedStyle::default();
        s.font_size = 32.0;
        s.color = Color::BLACK;
        let s = Arc::new(s);
        let content = Arc::new(InlineContent::new(vec![InlineRun { text: "Hello, Rendrix".into(), style: s.clone(), node: 1, is_break: false }], s));
        let mut ts = TextSystem::new();
        let (mw, mh) = ts.measure(&content, None);
        let (x0, y0) = (10.0f32, 8.0f32);
        let (w, h) = ((mw + 40.0) as u32, (mh + 24.0) as u32);
        let mut l = DisplayList::new(w as f32, h as f32, Color::WHITE);
        l.push(Item::Text(TextItem { content, x: x0, y: y0, width: mw }));
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let img = r.render_to_rgba(&l, &mut ts, (w, h), 1.0);
        let mut ink: Vec<(u32, u32)> = Vec::new();
        for y in 0..h {
            for x in 0..w {
                if px(&img, w, x, y)[0] < 128 {
                    ink.push((x, y));
                }
            }
        }
        assert!(ink.len() > 80, "text produced ink: {}", ink.len());
        let (minx, maxx) = (ink.iter().map(|p| p.0).min().unwrap() as f32, ink.iter().map(|p| p.0).max().unwrap() as f32);
        let (miny, maxy) = (ink.iter().map(|p| p.1).min().unwrap() as f32, ink.iter().map(|p| p.1).max().unwrap() as f32);
        assert!(minx >= x0 - 1.0 && minx <= x0 + 6.0, "ink starts at the text origin: {minx}");
        assert!(maxx <= x0 + mw + 1.0 && maxx >= x0 + mw * 0.85, "ink ends at the measured width ({maxx} vs {}), i.e. glyphs are not double-spaced", x0 + mw);
        assert!(miny >= y0 - 1.0 && maxy <= y0 + mh + 1.0, "ink stays inside the measured line box: {miny}..{maxy} vs {y0}..{}", y0 + mh);
    }

    #[test]
    fn rects_batch_into_one_draw() {
        let mut l = DisplayList::new(200.0, 200.0, Color::WHITE);
        for i in 0..50 {
            l.push(rect(i as f32 * 3.0, 10.0, 2.0, 2.0, Color::BLACK));
        }
        // Plus a translucent rect: the premultiplied-alpha contract must hold.
        l.push(Item::Rect(RectItem { rect: [10.0, 100.0, 40.0, 40.0], radii: [0.0; 4], fill: Fill::Solid(Color::from_u8(255, 0, 0, 0.5)), border: None }));
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (200, 200), 1.0);
        assert_eq!(r.last_instances, 51, "one instance per rect");
        assert_eq!(r.last_batches, 1, "atlas-sampled rects merge into a single batch, one pipeline");
        let c = px(&img, 200, 30, 120);
        assert!(c[0] > 240 && (c[1] as i32 - 127).abs() < 16 && (c[2] as i32 - 127).abs() < 16 && c[3] == 255, "50% red over white is pink-opaque: {c:?}");
    }

    #[test]
    fn instance_buffer_regrow_keeps_viewport() {
        // More instances than the initial capacity force a regrow mid-frame; the rebuilt
        // bind group must still read this slot's viewport uniform, or the whole frame
        // collapses to the clear colour.
        let mut l = DisplayList::new(200.0, 200.0, Color::WHITE);
        for i in 0..3000 {
            let (x, y) = ((i % 100) as f32 * 2.0, (i / 100) as f32 * 2.0);
            l.push(rect(x, y, 2.0, 2.0, Color::BLACK));
        }
        l.push(rect(100.0, 150.0, 40.0, 40.0, Color::from_u8(255, 0, 0, 1.0)));
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (200, 200), 1.0);
        assert!(r.last_instances > 1024);
        assert_eq!(px(&img, 200, 10, 10)[0], 0, "grid painted");
        let c = px(&img, 200, 120, 170);
        assert!(c[0] > 240 && c[1] < 16, "last rect painted after the regrow: {c:?}");
    }

    #[test]
    fn atlas_overflow_recovers_without_stale_frames() {
        use read_fonts::{FontRef, TableProvider};
        use rendrix_css::ComputedStyle;
        use rendrix_layout::{InlineContent, InlineRun};
        use std::sync::Arc;
        /// Distinct codepoints covered by the bundled Inter Regular, in cmap order.
        /// The old version used CJK codepoints resolved through per-OS fallback
        /// fonts; advances/rasters differ per platform, so atlas packing (and the
        /// exact post-recycle instance count) differed on macOS vs Windows.
        /// Inter ships in-repo, so metrics — and packing — are identical everywhere.
        fn inter_codepoints(n: usize) -> Vec<char> {
            let bytes = include_bytes!("../fonts/Inter_400Regular.ttf");
            let font = FontRef::new(&bytes[..]).expect("bundled Inter parses");
            let cmap = font.cmap().expect("bundled Inter has a cmap");
            let (_, _, sub) = cmap.best_subtable().expect("Inter has a Unicode subtable");
            let cps: Vec<char> = sub.iter().filter_map(|(cp, _)| char::from_u32(cp)).take(n).collect();
            assert_eq!(cps.len(), n, "bundled Inter covers {n} distinct codepoints");
            cps
        }
        let Some(ctx) = GpuContext::headless().ok() else { return };
        // A tiny atlas forces evictions with a modest glyph set. Every glyph
        // comes from Inter, so each needs its own atlas slot on every OS.
        let cps = inter_codepoints(500);
        let text: String = cps.iter().collect();
        let mut r = Renderer::with_atlas_size(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm, 256);
        let mut t = TextSystem::new();
        t.load_font(include_bytes!("../fonts/Inter_400Regular.ttf").to_vec());
        let mut s = ComputedStyle::default();
        s.font_size = 32.0;
        s.font_family = Arc::from(vec!["Inter".to_string()]);
        s.color = Color::BLACK;
        let s = Arc::new(s);
        let content = Arc::new(InlineContent::new(vec![InlineRun { text, style: s.clone(), node: 1, is_break: false }], s));
        let mut l = DisplayList::new(2000.0, 2000.0, Color::WHITE);
        l.push(Item::Text(TextItem { content, x: 8.0, y: 8.0, width: 1984.0 }));
        let img1 = r.render_to_rgba(&l, &mut t, (320, 200), 1.0);
        assert_eq!(r.atlas_generation(), 0, "overflow never clears mid-frame");
        let (inst1, batch1) = (r.last_instances, r.last_batches);
        assert!(inst1 > 30, "head glyphs still drawn: {inst1}");
        // The next frame recycles the atlas at frame start, then uploads the
        // same glyphs in the same order into the same slots: pixel-identical,
        // with no stale placements anywhere.
        let img2 = r.render_to_rgba(&l, &mut t, (320, 200), 1.0);
        assert!(r.atlas_evictions() >= 1, "the overflowed atlas was recycled");
        assert_eq!((r.last_instances, r.last_batches), (inst1, batch1));
        assert_eq!(img1, img2, "deferred clear is pixel-stable across frames");
        let img3 = r.render_to_rgba(&l, &mut t, (320, 200), 1.0);
        assert_eq!(img2, img3, "steady state stays stable");
        // … and real ink landed in the top-left where the text starts.
        assert!(img1.chunks_exact(4).any(|p| p[0] < 128), "text produced ink");
        // LRU retention: the hot head glyphs survived the recycle, so drawing
        // only them faults nothing new in.
        assert!(r.atlas_generation() >= 1, "recycle bumped the generation");
        let head: String = cps[..20].iter().collect();
        let mut hs = ComputedStyle::default();
        hs.font_size = 32.0;
        hs.font_family = Arc::from(vec!["Inter".to_string()]);
        hs.color = Color::BLACK;
        let hs = Arc::new(hs);
        let head_content =
            Arc::new(InlineContent::new(vec![InlineRun { text: head, style: hs.clone(), node: 1, is_break: false }], hs));
        let mut hl = DisplayList::new(2000.0, 2000.0, Color::WHITE);
        hl.push(Item::Text(TextItem { content: head_content, x: 8.0, y: 8.0, width: 1984.0 }));
        // First head-only frame recycles the previous frame's leftover overflow
        // flag; every glyph is already resident so nothing faults in.
        r.render_to_rgba(&hl, &mut t, (320, 200), 1.0);
        let ev = r.atlas_evictions();
        // Second head-only frame: steady hot state, no overflow, no recycle.
        r.render_to_rgba(&hl, &mut t, (320, 200), 1.0);
        assert_eq!(r.atlas_evictions(), ev, "hot glyphs retained, no new recycle");
    }

    #[test]
    fn box_shadow_is_soft_and_outside() {
        let mut l = DisplayList::new(80.0, 80.0, Color::WHITE);
        l.push(Item::Shadow(ShadowItem { rect: [20.0, 20.0, 40.0, 40.0], radii: [4.0; 4], blur: 16.0, color: Color::BLACK, inset: false, hole: [0.0; 4], hole_radii: [0.0; 4] }));
        let Some(img) = render(&l, 80, 80) else { return };
        let inside = px(&img, 80, 40, 40)[0];
        let near = px(&img, 80, 62, 40)[0];
        let far = px(&img, 80, 78, 40)[0];
        assert!(inside < 40, "dense under the box: {inside}");
        assert!(near > inside && near < 255 && far > near, "falls off with distance: {inside} {near} {far}");
    }

    // ---- Shared image atlas ----------------------------------------------------------------

    #[test]
    fn small_images_share_one_atlas_batch() {
        let Some(ctx) = GpuContext::headless().ok() else { eprintln!("no GPU adapter, skipping"); return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut red = Vec::new();
        let mut blue = Vec::new();
        for _ in 0..16 {
            red.extend_from_slice(&[255, 0, 0, 255]);
            blue.extend_from_slice(&[0, 0, 255, 255]);
        }
        let red_id = r.upload_image(&red, 4, 4);
        let blue_id = r.upload_image(&blue, 4, 4);
        assert!(r.image_atlas.slots.contains_key(&red_id), "small images go to the shared atlas");
        assert!(r.image_atlas.slots.contains_key(&blue_id));
        assert!(r.images.is_empty(), "no per-image textures are created for small images");
        let mut l = DisplayList::new(64.0, 32.0, Color::WHITE);
        l.push(Item::Image(ImageItem { image: red_id, rect: [0.0, 0.0, 32.0, 32.0], radii: [0.0; 4], uv: [0.0, 0.0, 1.0, 1.0] }));
        l.push(Item::Image(ImageItem { image: blue_id, rect: [32.0, 0.0, 32.0, 32.0], radii: [0.0; 4], uv: [0.0, 0.0, 1.0, 1.0] }));
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (64, 32), 1.0);
        assert_eq!(r.last_batches, 1, "two adjacent atlas images merge into one batch (old code: 2)");
        assert_eq!(r.last_instances, 2);
        assert_eq!(px(&img, 64, 16, 16), [255, 0, 0, 255]);
        assert_eq!(px(&img, 64, 48, 16), [0, 0, 255, 255]);
    }

    #[test]
    fn image_reupload_overwrites_and_large_images_fall_back() {
        let Some(ctx) = GpuContext::headless().ok() else { eprintln!("no GPU adapter, skipping"); return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let solid = |rgba: [u8; 4]| {
            let mut v = Vec::with_capacity(16 * 4);
            for _ in 0..16 { v.extend_from_slice(&rgba); }
            v
        };
        let id = r.upload_image(&solid([255, 0, 0, 255]), 4, 4);
        let slot = *r.image_atlas.slots.get(&id).unwrap();
        r.upload_image_as(id, &solid([0, 0, 255, 255]), 4, 4);
        assert_eq!(*r.image_atlas.slots.get(&id).unwrap(), slot, "same-size re-upload reuses the slot");
        let mut l = DisplayList::new(16.0, 16.0, Color::WHITE);
        l.push(Item::Image(ImageItem { image: id, rect: [0.0, 0.0, 16.0, 16.0], radii: [0.0; 4], uv: [0.0, 0.0, 1.0, 1.0] }));
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (16, 16), 1.0);
        assert_eq!(px(&img, 16, 8, 8), [0, 0, 255, 255], "re-upload overwrote stale pixels");
        // Oversized images keep the dedicated per-image texture path.
        let big = r.upload_image(&vec![255u8; 513 * 4], 513, 1);
        assert!(!r.image_atlas.slots.contains_key(&big));
        assert!(r.images.contains_key(&big));
        assert_eq!(r.image_size(big), Some((513, 1)));
    }

    // ---- Canvas 2D targets (A3) ------------------------------------------------------------

    fn solid_canvas(w: u32, h: u32, c: Color) -> Vec<u8> {
        let (r, g, b, a) = ((c.r * 255.0) as u8, (c.g * 255.0) as u8, (c.b * 255.0) as u8, (c.a * 255.0) as u8);
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            v.extend_from_slice(&[r, g, b, a]);
        }
        v
    }

    #[test]
    fn canvas_composites_over_dom_background() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        // DOM background: solid green rect covering the canvas area.
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(4.0, 4.0, 24.0, 24.0, Color::from_u8(0, 255, 0, 1.0)));
        // Canvas bitmap: opaque red 24x24, composited on top like paint.rs emits it.
        let node = 41u32;
        r.upload_canvas(node, &solid_canvas(24, 24, Color::from_u8(255, 0, 0, 1.0)), 24, 24);
        l.push(Item::Image(ImageItem { image: crate::display::canvas_image_id(node), rect: [4.0, 4.0, 24.0, 24.0], radii: [0.0; 4], uv: [0.0, 0.0, 1.0, 1.0] }));
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        assert_eq!(px(&img, 64, 16, 16), [255, 0, 0, 255], "canvas paints over the DOM background");
        assert_eq!(px(&img, 64, 2, 2), [255, 255, 255, 255]);
        assert_eq!(px(&img, 64, 40, 40), [255, 255, 255, 255]);
        assert_eq!(r.last_batches, 2, "one batch for DOM quads, one for the canvas texture");
    }

    #[test]
    fn canvas_resize_recreates_the_target() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let node = 7u32;
        r.upload_canvas(node, &solid_canvas(4, 4, Color::BLACK), 4, 4);
        assert_eq!(r.canvas_size(node), Some((4, 4)));
        // Same size: texture reused, contents refreshed.
        r.upload_canvas(node, &solid_canvas(4, 4, Color::WHITE), 4, 4);
        assert_eq!(r.canvas_size(node), Some((4, 4)));
        // New size: target recreated.
        r.upload_canvas(node, &solid_canvas(8, 2, Color::WHITE), 8, 2);
        assert_eq!(r.canvas_size(node), Some((8, 2)));
        // Dirty-region upload keeps the size and refreshes pixels.
        r.update_canvas_region(node, &solid_canvas(8, 2, Color::BLACK), 8, 2, [0, 0, 8, 2]);
        assert_eq!(r.canvas_size(node), Some((8, 2)));
        // A canvas id never collides with decoded-image ids (which count up from 1).
        assert!(crate::display::canvas_image_id(node) >= 0x8000_0000);
        r.remove_canvas(node);
        assert_eq!(r.canvas_size(node), None);
    }

    #[test]
    fn canvas_zero_size_owns_no_texture() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        r.upload_canvas(9, &[], 0, 0);
        assert_eq!(r.canvas_size(9), None);
    }

    // ---- 3D scene compositing (R6.2 v1) ------------------------------------------------

    #[test]
    fn scene3d_box_composites_over_the_2d_frame() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let id = 0x3D00_0001u64;
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.scenes_mut().upsert_json(
            id,
            r#"{"camera": {"position": [0, 0.6, 4.2], "lookAt": [0, 0, 0]},
                "meshes": [{"geo": {"kind": "box"},
                            "material": {"color": [1, 0, 0, 1]},
                            "transform": {"scale": [2, 2, 2]}}]}"#,
        )
        .unwrap();
        // Pure-2D control frame first: no scenes anywhere, zero 3D cost.
        let mut plain = DisplayList::new(64.0, 64.0, Color::WHITE);
        plain.push(rect(0.0, 0.0, 64.0, 64.0, Color::WHITE));
        let img0 = r.render_to_rgba(&plain, &mut t, (64, 64), 1.0);
        assert_eq!(r.last_3d_meshes, 0, "no Scene3D items: nothing drawn");
        assert!(img0.chunks_exact(4).all(|p| p == [255, 255, 255, 255]));
        // Same frame with a scene viewport: the red box must land on top.
        l.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [4.0, 4.0, 56.0, 56.0] }));
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        l.scenes_mut().remove(id);
        assert_eq!(r.last_3d_meshes, 1, "one visible box mesh drawn");
        let red = img.chunks_exact(4).filter(|p| p[0] > 150 && p[1] < 120 && p[2] < 120).count();
        assert!(red > 100, "box painted {red} reddish pixels");
        assert_eq!(px(&img, 64, 1, 1), [255, 255, 255, 255], "outside the viewport stays background");
        // A missing scene paints nothing (transparent, never wrong).
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(Item::Scene3D(Scene3DItem { scene_id: 0x3D00_9999, rect: [4.0, 4.0, 56.0, 56.0] }));
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        assert_eq!(r.last_3d_meshes, 0);
        assert!(img.chunks_exact(4).all(|p| p == [255, 255, 255, 255]));
    }

    /// Paint order holds between 2D content and 3D viewports, inside clips and next to layers too.
    #[test]
    fn what_is_painted_after_a_scene_covers_it() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let id = 0x3D00_0002u64;
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.scenes_mut().upsert_json(id, r#"{"background":[1,0,0,1],"meshes":[]}"#).unwrap();
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color { r: 0.0, g: 1.0, b: 0.0, a: 1.0 }));
        l.push(Item::PushClip { rect: [0.0, 0.0, 64.0, 32.0], radius: 0.0 });
        l.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, 64.0, 64.0] }));
        l.push(rect(0.0, 0.0, 16.0, 64.0, Color { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }));
        l.push(Item::PopClip);
        l.push(rect(32.0, 0.0, 16.0, 64.0, Color { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }));
        let (red, green, blue) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]);
        for layered in [false, true] {
            if layered {
                l.push(Item::PushLayer(LayerInfo { opacity: 0.5, ..Default::default() }));
                l.push(Item::PopLayer);
            }
            let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
            assert_eq!(px(&img, 64, 8, 8), blue, "over the scene, inside its clip");
            assert_eq!(px(&img, 64, 40, 8), blue, "over the scene, after its clip");
            assert_eq!(px(&img, 64, 24, 8), red, "the scene itself");
            assert_eq!(px(&img, 64, 8, 48), green, "the clip still ends the scene and what covers it");
            assert_eq!(px(&img, 64, 40, 48), blue, "the clip is closed again");
        }
        l.scenes_mut().remove(id);
    }

    /// Regression: all draws share one encoder/submit, so uniform writes must use
    /// distinct dynamic-offset slots. With a single slot, both boxes below render
    /// with the *last* mesh's transform+material (two overlapping blue boxes).
    #[test]
    fn scene3d_two_meshes_keep_their_own_transform_and_color() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let id = 0x3D00_0002u64;
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.scenes_mut().upsert_json(
            id,
            r#"{"camera": {"position": [0, 0, 5], "lookAt": [0, 0, 0]},
                "meshes": [
                  {"geo": {"kind": "box"},
                   "material": {"color": [1, 0, 0, 1]},
                   "transform": {"pos": [-1.8, 0, 0], "scale": [1.6, 1.6, 1.6]}},
                  {"geo": {"kind": "box"},
                   "material": {"color": [0, 0, 1, 1]},
                   "transform": {"pos": [1.8, 0, 0], "scale": [1.6, 1.6, 1.6]}}
                ]}"#,
        )
        .unwrap();
        l.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, 64.0, 64.0] }));
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        l.scenes_mut().remove(id);
        assert_eq!(r.last_3d_meshes, 2, "both box meshes drawn");

        let is_red = |p: &[u8]| p[0] > 150 && p[1] < 120 && p[2] < 120;
        let is_blue = |p: &[u8]| p[2] > 150 && p[0] < 120 && p[1] < 120;
        let (mut red_count, mut blue_count) = (0u32, 0u32);
        let (mut red_max_x, mut blue_min_x) = (0u32, 64u32);
        for y in 0..64u32 {
            for x in 0..64u32 {
                let p = px(&img, 64, x, y);
                if is_red(&p) {
                    red_count += 1;
                    red_max_x = red_max_x.max(x);
                }
                if is_blue(&p) {
                    blue_count += 1;
                    blue_min_x = blue_min_x.min(x);
                }
            }
        }
        assert!(red_count > 100, "red mesh painted {red_count} pixels");
        assert!(blue_count > 100, "blue mesh painted {blue_count} pixels");
        assert!(red_max_x < blue_min_x, "distinct spots: red ends at x={red_max_x}, blue starts at x={blue_min_x}");
    }

    /// A material alpha < 1 must select the alpha-blended pipeline and let the 2D
    /// frame show through, rather than being written as opaque (the old shader
    /// hardcoded `1.0` and the old pipeline used `BlendState::REPLACE`).
    #[test]
    fn scene3d_translucent_mesh_blends_over_the_2d_frame() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let id = 0x3D00_0003u64;
        let desc = |alpha: f32| {
            format!(
                r#"{{"camera": {{"position": [0, 0, 5], "lookAt": [0, 0, 0]}},
                    "meshes": [{{"geo": {{"kind": "box"}},
                                "material": {{"color": [1, 0, 0, {alpha}]}},
                                "transform": {{"scale": [2, 2, 2]}}}}]}}"#
            )
        };
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, 64.0, 64.0] }));

        l.scenes_mut().upsert_json(id, &desc(1.0)).unwrap();
        let opaque = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        l.scenes_mut().upsert_json(id, &desc(0.35)).unwrap();
        let translucent = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        l.scenes_mut().remove(id);
        assert_eq!(r.last_3d_meshes, 1);

        let solid = px(&opaque, 64, 32, 32);
        let blended = px(&translucent, 64, 32, 32);
        assert!(solid[0] > solid[1] + 40, "opaque box is clearly red: {solid:?}");
        assert!(blended[1] > solid[1] + 20, "white 2D frame shows through: {solid:?} -> {blended:?}");
        assert!(blended[2] > solid[2] + 20, "white 2D frame shows through: {solid:?} -> {blended:?}");
    }

    /// A material `textureId` must bind a dedicated GPU texture and sample it with the
    /// primitive's UVs. The 2x2 checker gives one red and one blue quadrant on the plane.
    #[test]
    fn scene3d_material_texture_samples_with_uvs() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let tex_id = 77u32;
        let checker = vec![
            255, 0, 0, 255, 0, 0, 255, 255, // row 0
            0, 0, 255, 255, 255, 0, 0, 255, // row 1
        ];
        let id = 0x3D00_0004u64;
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.scenes_mut().set_scene_texture(tex_id, checker, 2, 2).unwrap();
        l.scenes_mut().upsert_json(
            id,
            r#"{"camera": {"position": [0, 0, 2], "lookAt": [0, 0, 0]},
                "lights": [{"kind": "ambient", "color": [1,1,1], "intensity": 1}],
                "meshes": [{"geo": {"kind": "plane"},
                            "material": {"color": [1,1,1,1], "textureId": 77},
                            "transform": {"scale": [3, 3, 1]}}]}"#,
        )
        .unwrap();
        l.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, 64.0, 64.0] }));
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        l.scenes_mut().remove(id);
        assert!(r.td_textures.contains_key(&TextureKey::Script(tex_id)));
        l.scenes_mut().remove_scene_texture(tex_id);
        assert_eq!(r.last_3d_meshes, 1);
        r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        assert!(!r.td_textures.contains_key(&TextureKey::Script(tex_id)));
        let (mut reddish, mut bluish) = (0u32, 0u32);
        for y in 16..48u32 {
            for x in 16..48u32 {
                let p = px(&img, 64, x, y);
                if p[0] as i32 > p[2] as i32 + 40 { reddish += 1; }
                if p[2] as i32 > p[0] as i32 + 40 { bluish += 1; }
            }
        }
        // Bilinear sampling between the red/blue texels yields magenta at the centre;
        // both channels must be boosted well above the untextured white frame.
        assert!(reddish > 50, "red checker quadrant visible: {reddish}");
        assert!(bluish > 50, "blue checker quadrant visible: {bluish}");
    }

    #[test]
    fn render_to_rgba_zero_size_returns_empty_without_panicking() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let l = DisplayList::new(8.0, 8.0, Color::WHITE);
        assert!(r.render_to_rgba(&l, &mut t, (0, 0), 1.0).is_empty());
        assert!(r.render_to_rgba(&l, &mut t, (0, 8), 1.0).is_empty());
        assert!(r.render_to_rgba(&l, &mut t, (8, 0), 1.0).is_empty());
        // A valid capture still works afterwards (the renderer stays usable).
        assert_eq!(r.render_to_rgba(&l, &mut t, (8, 8), 1.0), vec![255; 8 * 8 * 4]);
        let black = DisplayList::new(8.0, 8.0, Color::from_u8(0, 0, 0, 1.0));
        assert_eq!(r.render_to_rgba(&black, &mut t, (8, 8), 1.0), [0, 0, 0, 255].repeat(64));
        assert_eq!(r.render_to_rgba(&l, &mut t, (7, 5), 1.0), vec![255; 7 * 5 * 4]);
    }

    // ---- Offscreen compositing layers --------------------------------------------------

    fn layer(rect: [f32; 4]) -> LayerInfo {
        LayerInfo { rect, opacity: 1.0, ..Default::default() }
    }

    /// A `mask-image` slot multiplies the composited layer: transparent mask texels hide the
    /// layer, opaque ones keep it, and anything outside the mask box is transparent.
    #[test]
    fn layer_mask_multiplies_the_composited_layer() {
        // 8x1 mask: left half fully transparent, right half opaque white. Probes stay a
        // texel or more inside each half so linear filtering cannot blur the answer.
        let mask = [0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255];
        let run = |mask_rect: [f32; 4], missing: bool| {
            let Some(ctx) = GpuContext::headless().ok() else { return None };
            let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
            let mut t = TextSystem::new();
            if !missing {
                r.upload_image_as(7, &mask, 8, 1);
            }
            let mut l = DisplayList::new(64.0, 64.0, Color::from_u8(0, 255, 0, 1.0));
            l.push(Item::PushLayer(LayerInfo {
                rect: [16.0, 16.0, 32.0, 32.0],
                mask: Some(MaskInfo { image: 7, rect: mask_rect, clip: [0.0; 4], repeat_x: false, repeat_y: false, luminance: false }),
                radii: [0.0; 4],
                opacity: 1.0,
                filter: Vec::new(),
                backdrop: Vec::new(),
                polygon: Vec::new(),
                ..Default::default()
            }));
            l.push(rect(16.0, 16.0, 32.0, 32.0, Color::from_u8(255, 0, 0, 1.0)));
            l.push(Item::PopLayer);
            Some(r.render_to_rgba(&l, &mut t, (64, 64), 1.0))
        };
        let Some(img) = run([0.0, 0.0, 32.0, 32.0], false) else { eprintln!("no GPU adapter, skipping"); return };
        assert_eq!(px(&img, 64, 22, 32), [0, 255, 0, 255], "transparent mask texel hides the layer");
        assert_eq!(px(&img, 64, 42, 32), [255, 0, 0, 255], "opaque mask texel keeps the layer");
        // Outside the mask box (right half of the layer) nothing is painted.
        let Some(img) = run([0.0, 0.0, 16.0, 32.0], false) else { return };
        assert_eq!(px(&img, 64, 20, 32), [0, 255, 0, 255], "left half still masked out");
        assert_eq!(px(&img, 64, 40, 32), [0, 255, 0, 255], "beyond the mask box is transparent");
        // A mask whose image was never uploaded behaves like a missing mask resource.
        let Some(img) = run([0.0, 0.0, 32.0, 32.0], true) else { return };
        assert_eq!(px(&img, 64, 40, 32), [0, 255, 0, 255], "no mask image means nothing painted");
        // The layer is still drawn where the mask allows it (no regression to the fast path).
        assert_eq!(px(&img, 64, 4, 4), [0, 255, 0, 255], "background outside the layer stays");
    }

    #[test]
    fn layer_composites_children_over_the_background() {
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color::from_u8(0, 255, 0, 1.0)));
        l.push(Item::PushLayer(layer([16.0, 16.0, 32.0, 32.0])));
        l.push(rect(16.0, 16.0, 32.0, 32.0, Color::from_u8(255, 0, 0, 1.0)));
        l.push(Item::PopLayer);
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping"); return };
        assert_eq!(px(&img, 64, 32, 32), [255, 0, 0, 255], "layer child paints inside");
        assert_eq!(px(&img, 64, 4, 4), [0, 255, 0, 255], "background outside the layer stays");
        assert_eq!(px(&img, 64, 60, 60), [0, 255, 0, 255]);
    }

    #[test]
    fn layer_inside_a_transform_keeps_geometry() {
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(Item::PushTransform([1.0, 0.0, 0.0, 1.0, 10.0, 0.0]));
        l.push(Item::PushLayer(layer([8.0, 8.0, 16.0, 16.0])));
        l.push(rect(8.0, 8.0, 16.0, 16.0, Color::BLACK));
        l.push(Item::PopLayer);
        l.push(Item::PopTransform);
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping"); return };
        assert_eq!(px(&img, 64, 22, 16), [0, 0, 0, 255], "layer child follows its ancestor transform");
        assert_eq!(px(&img, 64, 10, 16), [255, 255, 255, 255], "no paint left at the untransformed spot");
    }

    #[test]
    fn later_flat_run_paints_over_layer_in_display_order() {
        // [Flat A, Layer, Flat B]: B must land on top of the layer, and the layer's
        // backdrop must be snapshotted before B is painted. With deferred composites
        // submitted after all flat runs this painted B underneath the layer instead.
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color::from_u8(0, 255, 0, 1.0)));
        l.push(Item::PushLayer(layer([16.0, 16.0, 32.0, 32.0])));
        l.push(rect(16.0, 16.0, 32.0, 32.0, Color::from_u8(0, 0, 255, 1.0)));
        l.push(Item::PopLayer);
        l.push(rect(24.0, 24.0, 16.0, 16.0, Color::from_u8(255, 0, 0, 1.0)));
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping"); return };
        assert_eq!(px(&img, 64, 32, 32), [255, 0, 0, 255], "later flat run is on top of the layer");
        assert_eq!(px(&img, 64, 20, 20), [0, 0, 255, 255], "layer child still shows outside the overlap");
        assert_eq!(px(&img, 64, 4, 4), [0, 255, 0, 255], "earlier flat run stays beneath");
    }

    #[test]
    fn backdrop_snapshot_excludes_later_flat_runs() {
        // A translucent layer child lets the backdrop through. The later green run is
        // opaque: if it leaked into the backdrop snapshot it would be mixed with the
        // translucent child instead of appearing at full strength on top.
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(0.0, 0.0, 32.0, 64.0, Color::BLACK));
        l.push(rect(32.0, 0.0, 32.0, 64.0, Color::WHITE));
        let mut info = layer([0.0, 0.0, 64.0, 64.0]);
        info.backdrop = vec![FilterOp::Blur(0.0)];
        l.push(Item::PushLayer(info));
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color::from_u8(0, 0, 255, 0.5)));
        l.push(Item::PopLayer);
        l.push(rect(0.0, 0.0, 16.0, 64.0, Color::from_u8(0, 255, 0, 1.0)));
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping"); return };
        assert_eq!(px(&img, 64, 8, 32), [0, 255, 0, 255], "later run painted after the layer, undiluted");
        let right = px(&img, 64, 48, 32);
        assert!(right[2] > right[0] && right[2] > right[1], "backdrop is the prefix, not the later run: {right:?}");
    }

    #[test]
    fn pooled_layer_target_starts_transparent_each_frame() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        // Frame 1 fills the whole (padded) layer target with red.
        let mut a = DisplayList::new(64.0, 64.0, Color::WHITE);
        a.push(Item::PushLayer(layer([8.0, 8.0, 32.0, 32.0])));
        a.push(rect(8.0, 8.0, 32.0, 32.0, Color::from_u8(255, 0, 0, 1.0)));
        a.push(Item::PopLayer);
        let first = r.render_to_rgba(&a, &mut t, (64, 64), 1.0);
        assert_eq!(px(&first, 64, 12, 12), [255, 0, 0, 255]);
        // Frame 2 reuses the same target but only covers a small corner: everything
        // else must be transparent so the page background shows through.
        let mut b = DisplayList::new(64.0, 64.0, Color::WHITE);
        b.push(Item::PushLayer(layer([8.0, 8.0, 32.0, 32.0])));
        b.push(rect(32.0, 32.0, 8.0, 8.0, Color::from_u8(0, 0, 255, 1.0)));
        b.push(Item::PopLayer);
        let second = r.render_to_rgba(&b, &mut t, (64, 64), 1.0);
        assert_eq!(px(&second, 64, 12, 12), [255, 255, 255, 255], "no stale pixels in the reused layer target");
        assert_eq!(px(&second, 64, 36, 36), [0, 0, 255, 255], "new child still paints");
    }

    #[test]
    fn backdrop_filter_grayscale_desaturates_the_backdrop() {
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color::from_u8(255, 0, 0, 1.0)));
        let mut info = layer([0.0, 0.0, 64.0, 64.0]);
        info.backdrop = vec![FilterOp::Grayscale(1.0)];
        l.push(Item::PushLayer(info));
        // Translucent content lets the filtered backdrop show through the layer.
        l.push(rect(0.0, 0.0, 64.0, 64.0, Color::from_u8(255, 255, 255, 0.5)));
        l.push(Item::PopLayer);
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping"); return };
        let p = px(&img, 64, 32, 32);
        assert!((p[0] as i32 - p[1] as i32).abs() <= 4 && (p[1] as i32 - p[2] as i32).abs() <= 4,
            "backdrop-filter:grayscale must make the backdrop neutral: {p:?}");
        assert!(p[0] < 210, "backdrop is grey, not red: {p:?}");
    }

    #[test]
    fn polygon_clip_cuts_per_pixel() {
        // A triangle covering the top-left half of the layer box.
        let mut info = layer([8.0, 8.0, 48.0, 48.0]);
        info.polygon = vec![[0.0, 0.0], [48.0, 0.0], [0.0, 48.0]];
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(Item::PushLayer(info));
        l.push(rect(8.0, 8.0, 48.0, 48.0, Color::BLACK));
        l.push(Item::PopLayer);
        let Some(img) = render(&l, 64, 64) else { eprintln!("no GPU adapter, skipping"); return };
        assert_eq!(px(&img, 64, 18, 14), [0, 0, 0, 255], "inside the triangle");
        assert_eq!(px(&img, 64, 50, 50), [255, 255, 255, 255], "outside the triangle");
    }

    #[test]
    fn backdrop_filter_blurs_what_is_behind() {
        // Sharp black/white vertical stripes behind a translucent layer. Without a real
        // backdrop pass the stripes stay razor sharp; with blur the boundary is smoothed.
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        for i in 0..8 {
            let c = if i % 2 == 0 { Color::BLACK } else { Color::WHITE };
            l.push(rect(i as f32 * 8.0, 0.0, 8.0, 64.0, c));
        }
        let mut info = layer([0.0, 0.0, 64.0, 64.0]);
        info.backdrop = vec![FilterOp::Blur(6.0)];
        l.push(Item::PushLayer(info));
        // Empty layer: nothing of its own, so only the filtered backdrop should show.
        l.push(Item::PopLayer);
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        assert_eq!(r.last_layers, 1, "one offscreen pass");
        // At x=8 (a stripe edge) the blurred result is grey, not pure black or white.
        let edge = px(&img, 64, 8, 32)[0];
        assert!(edge > 40 && edge < 215, "backdrop edge was blurred: {edge}");
        // Away from the edge the original colours still dominate.
        assert!(px(&img, 64, 2, 32)[0] < 90, "dark stripe stays dark: {:?}", px(&img, 64, 2, 32));
        assert!(px(&img, 64, 62, 32)[0] > 165, "light stripe stays light: {:?}", px(&img, 64, 62, 32));
    }

    #[test]
    fn translucent_backdrop_is_not_composited_twice() {
        // A translucent page background under a backdrop-filter layer used to be painted
        // twice: once inside `out = layer + backdrop*(1-out.a)` and again by the pipeline's
        // premultiplied blend over a framebuffer that already held the same backdrop.
        let mut l = DisplayList::new(64.0, 64.0, Color::from_u8(128, 0, 0, 0.5));
        let mut info = layer([0.0, 0.0, 64.0, 64.0]);
        info.backdrop = vec![FilterOp::Blur(0.0)]; // requests the backdrop pass, no blur
        l.push(Item::PushLayer(info));
        l.push(Item::PopLayer); // empty layer: the result is just the backdrop
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        // Exactly one copy of the translucent background: no brighter RGB (double blend)
        // and no higher alpha (0.5 + 0.5*0.5 = 0.75 under the old double-composite).
        for &(x, y) in &[(32, 32), (2, 2)] {
            let p = px(&img, 64, x, y);
            assert!((p[0] as i32 - 128).abs() <= 2 && p[1] == 0 && p[2] == 0 && (p[3] as i32 - 128).abs() <= 2,
                "backdrop applied once at ({x},{y}): {p:?}");
        }
    }

    #[test]
    fn multiple_backdrop_layers_sample_the_accumulated_prefix() {
        // The second layer's backdrop must include the first layer's result. The old code
        // re-rendered the whole prefix per layer; the new path snapshots the painted frame.
        let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
        l.push(rect(0.0, 0.0, 32.0, 64.0, Color::BLACK));
        // Layer 1: an opaque blue child, no backdrop filter.
        l.push(Item::PushLayer(layer([0.0, 0.0, 32.0, 64.0])));
        l.push(rect(0.0, 0.0, 32.0, 64.0, Color::from_u8(0, 0, 255, 1.0)));
        l.push(Item::PopLayer);
        // Layer 2: empty, but with a backdrop filter over the whole frame.
        let mut info = layer([0.0, 0.0, 64.0, 64.0]);
        info.backdrop = vec![FilterOp::Blur(0.0)];
        l.push(Item::PushLayer(info));
        l.push(Item::PopLayer);
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        let img = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
        assert_eq!(r.last_layers, 2, "two offscreen layers in one frame");
        assert_eq!(px(&img, 64, 16, 32), [0, 0, 255, 255], "layer 1's blue survives into layer 2's backdrop");
        assert_eq!(px(&img, 64, 48, 32), [255, 255, 255, 255], "unpainted half keeps the background");
    }

    #[test]
    fn target_pool_is_bounded_across_changing_layer_sizes() {
        let Some(ctx) = GpuContext::headless().ok() else { return };
        let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut t = TextSystem::new();
        for i in 0..(MAX_TARGETS * 2) as u32 {
            let w = 8.0 + (i % 17) as f32 * 3.0;
            let mut l = DisplayList::new(64.0, 64.0, Color::WHITE);
            l.push(Item::PushLayer(layer([0.0, 0.0, w, 16.0])));
            l.push(rect(0.0, 0.0, w, 16.0, Color::from_u8(255, 0, 0, 1.0)));
            l.push(Item::PopLayer);
            let _ = r.render_to_rgba(&l, &mut t, (64, 64), 1.0);
            assert!(r.target_pool_len() <= MAX_TARGETS, "idle target pool exceeded cap on frame {i}: {}", r.target_pool_len());
        }
    }

    #[test]
    fn lru_order_is_newest_first() {
        use cosmic_text::{CacheKey, CacheKeyFlags};
        let key = |glyph: u16| CacheKey::new(cosmic_text::fontdb::ID::dummy(), glyph, 16.0, (0.0, 0.0), CacheKeyFlags::empty()).0;
        let mut recency = HashMap::new();
        recency.insert(key(1), 10u64);
        recency.insert(key(2), 30u64);
        recency.insert(key(3), 20u64);
        let order = lru_order(&recency);
        assert_eq!(order.iter().map(|(k, _)| k.glyph_id).collect::<Vec<_>>(), vec![2, 3, 1]);
        assert!(order.windows(2).all(|w| w[0].1 >= w[1].1), "monotonic recency");
        assert!(lru_order(&HashMap::new()).is_empty());
    }

    #[test]
    fn text_culling_keeps_anything_possibly_visible() {
        let clip = [0.0, 0.0, 100.0, 50.0];
        assert!(text_maybe_visible(10.0, 10.0, 20.0, clip));
        // Edge-touching counts as visible (conservative).
        assert!(text_maybe_visible(-20.0, 10.0, 20.0, clip));
        assert!(text_maybe_visible(100.0, 10.0, 20.0, clip));
        // Fully outside left / right / below is skipped.
        assert!(!text_maybe_visible(-30.0, 10.0, 20.0, clip));
        assert!(!text_maybe_visible(110.0, 10.0, 20.0, clip));
        assert!(!text_maybe_visible(10.0, 60.0, 20.0, clip));
        // Above is never culled: the height is unknown pre-shape.
        assert!(text_maybe_visible(10.0, -100.0, 20.0, clip));
    }
}
