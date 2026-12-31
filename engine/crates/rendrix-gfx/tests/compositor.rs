//! Frames that reuse earlier work (cached layers, partial redraws) must look exactly like frames
//! drawn from nothing, and application shaders must stay inside their element.

use rendrix_css::{Color, FilterOp};
use rendrix_gfx::effects::{source, Effect, EffectProgram, Reads};
use rendrix_gfx::*;
use std::sync::Arc;

const SIZE: (u32, u32) = (200, 160);

struct Pair {
    reusing: Renderer,
    fresh: Renderer,
    text: TextSystem,
    ctx: GpuContext,
}

fn pair() -> Option<Pair> {
    let Ok(ctx) = GpuContext::headless() else {
        eprintln!("no GPU adapter, skipping");
        return None;
    };
    let make = || Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
    let (reusing, mut fresh) = (make(), make());
    fresh.set_reuse(false);
    Some(Pair { reusing, fresh, text: TextSystem::new(), ctx })
}

impl Pair {
    /// Draw with both renderers, insist on equal pixels, and return them.
    #[track_caller]
    fn draw(&mut self, l: &DisplayList) -> Vec<u8> {
        let a = self.reusing.render_to_rgba(l, &mut self.text, SIZE, 1.0);
        let b = self.fresh.render_to_rgba(l, &mut self.text, SIZE, 1.0);
        if let Some(i) = a.iter().zip(&b).position(|(a, b)| a != b) {
            let p = i / 4;
            panic!("pixel {},{}: reused {:?}, fresh {:?}", p % SIZE.0 as usize, p / SIZE.0 as usize, &a[p * 4..p * 4 + 4], &b[p * 4..p * 4 + 4]);
        }
        a
    }
}

fn list() -> DisplayList {
    DisplayList::new(SIZE.0 as f32, SIZE.1 as f32, Color::WHITE)
}

fn rect(x: f32, y: f32, w: f32, h: f32, c: Color) -> Item {
    Item::Rect(RectItem { rect: [x, y, w, h], radii: [3.0; 4], fill: Fill::Solid(c), border: None })
}

fn px(img: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE.0 + x) * 4) as usize;
    img[i..i + 4].try_into().unwrap()
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
}

/// A small deterministic generator, so a failure repeats.
struct Rng(u32);
impl Rng {
    fn next(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 >> 8) % n
    }
}

#[test]
fn partial_redraws_match_full_ones_whatever_changes() {
    let Some(mut p) = pair() else { return };
    let mut rng = Rng(7);
    let mut items: Vec<Item> = (0..40).map(|i| rect((i % 8) as f32 * 25.0, (i / 8) as f32 * 30.0, 30.0, 34.0, Color::rgba(0.02 * i as f32, 0.5, 1.0 - 0.02 * i as f32, if i % 3 == 0 { 0.5 } else { 1.0 }))).collect();
    items.push(Item::Shadow(ShadowItem { rect: [60.0, 60.0, 40.0, 30.0], radii: [6.0; 4], blur: 12.0, color: Color::rgba(0.0, 0.0, 0.0, 0.6), inset: false, hole: [0.0; 4], hole_radii: [0.0; 4] }));
    let mut partial = 0;
    for frame in 0..80 {
        let i = rng.next(items.len() as u32) as usize;
        let at = (rng.next(180) as f32 + 0.5, rng.next(140) as f32);
        match rng.next(6) {
            0 => drop(items.remove(i)),
            1 => items.insert(i, rect(at.0, at.1, 12.0, 9.0, Color::rgba(1.0, 0.0, 0.0, 0.7))),
            2 => items.insert(i, Item::Shadow(ShadowItem { rect: [at.0, at.1, 14.0, 10.0], radii: [2.0; 4], blur: 8.0, color: Color::rgba(0.0, 0.0, 1.0, 0.5), inset: false, hole: [0.0; 4], hole_radii: [0.0; 4] })),
            3 => {} // the same frame again
            _ => {
                if let Item::Rect(r) = &mut items[i] {
                    r.fill = Fill::Solid(Color::rgba(frame as f32 / 80.0, 0.3, 0.6, 0.8));
                }
            }
        }
        let mut l = list();
        l.push(Item::PushClip { rect: [4.0, 4.0, 190.0, 150.0], radius: 9.0 });
        l.push(Item::PushTransform([0.98, 0.06, -0.06, 0.98, 3.0, 0.0]));
        items.iter().for_each(|i| l.push(i.clone()));
        l.push(Item::PopTransform);
        l.push(Item::PopClip);
        p.draw(&l);
        let s = p.reusing.frame_stats();
        partial += (s.damaged_pixels < s.pixels) as u32;
    }
    assert!(partial > 40, "only {partial} of 80 frames were partial");
}

#[test]
fn new_pixels_behind_the_same_image_are_damage() {
    let Some(mut p) = pair() else { return };
    let mut l = list();
    l.push(Item::Image(ImageItem { image: 3, rect: [20.0, 20.0, 16.0, 16.0], radii: [0.0; 4], uv: [0.0, 0.0, 1.0, 1.0] }));
    for i in 0..8u8 {
        let img = [i * 30, 0, 0, 255].repeat(16 * 16);
        p.reusing.upload_image_as(3, &img, 16, 16);
        p.fresh.upload_image_as(3, &img, 16, 16);
        assert!(near(px(&p.draw(&l), 28, 28), [i * 30, 0, 0, 255]));
    }
    assert!(p.reusing.frame_stats().damaged_pixels < 1000);
}

fn layered(opacity: f32, blur: f32, inner: Color, shift: f32) -> DisplayList {
    let mut l = list();
    l.push(rect(0.0, 0.0, 100.0, 160.0, Color::rgba(0.9, 0.9, 0.2, 1.0)));
    l.push(Item::PushTransform([1.0, 0.0, 0.0, 1.0, shift, 0.0]));
    let filter = if blur > 0.0 { vec![FilterOp::Blur(blur)] } else { vec![] };
    l.push(Item::PushLayer(LayerInfo { rect: [40.0, 40.0, 80.0, 60.0], opacity, filter, radii: [8.0; 4], ..Default::default() }));
    l.push(rect(40.0, 40.0, 80.0, 60.0, inner));
    l.push(Item::PushLayer(LayerInfo { rect: [50.0, 50.0, 20.0, 20.0], opacity: 0.5, ..Default::default() }));
    l.push(rect(50.0, 50.0, 20.0, 20.0, Color::BLACK));
    l.push(Item::PopLayer);
    l.push(Item::Image(ImageItem { image: 5, rect: [90.0, 60.0, 16.0, 16.0], radii: [0.0; 4], uv: [0.0, 0.0, 1.0, 1.0] }));
    l.push(Item::PopLayer);
    l.push(Item::PopTransform);
    l
}

#[test]
fn unchanged_layers_are_composited_from_the_cache() {
    let Some(mut p) = pair() else { return };
    let red = Color::rgba(1.0, 0.0, 0.0, 1.0);
    // Fading and moving by whole pixels only touches the composite.
    for i in 0..10 {
        p.draw(&layered(0.1 * i as f32, 0.0, red, i as f32));
        let s = p.reusing.frame_stats();
        assert_eq!(s.layers_reused, usize::from(i >= 2), "frame {i}: {s:?}");
    }
    assert!(p.reusing.frame_stats().passes < p.fresh.frame_stats().passes);
    assert!(p.reusing.frame_stats().layer_cache_bytes > 0);
    // Blurred content keeps its first blur pass too; a new radius does not reuse the old one.
    for (i, blur) in [2.0, 2.0, 2.0, 2.0, 5.0, 5.0, 5.0].into_iter().enumerate() {
        p.draw(&layered(0.8, blur, red, 0.0));
        assert_eq!(p.reusing.frame_stats().layers_reused, usize::from([2, 3, 6].contains(&i)), "frame {i}");
    }
    // Different content, then a new image inside the cached layer.
    p.draw(&layered(0.8, 0.0, Color::rgba(0.0, 0.0, 1.0, 1.0), 0.0));
    for i in 0..6u8 {
        if i == 4 {
            let img = [0u8, 255, 0, 255].repeat(256);
            p.reusing.upload_image_as(5, &img, 16, 16);
            p.fresh.upload_image_as(5, &img, 16, 16);
        }
        let img = p.draw(&layered(1.0, 0.0, red, 0.0));
        assert_eq!(near(px(&img, 98, 68), [0, 255, 0, 255]), i >= 4, "frame {i}: {:?}", px(&img, 98, 68));
    }
    // Without the layer its texture goes back to the pool.
    p.draw(&list());
    assert_eq!(p.reusing.frame_stats().layer_cache_bytes, 0);
}

#[test]
fn layers_that_change_every_frame_are_not_stored() {
    let Some(mut p) = pair() else { return };
    let mut most = 0;
    for i in 0..200 {
        let mut l = list();
        for k in 0..12 {
            l.push(Item::PushLayer(LayerInfo { rect: [k as f32 * 10.0, 10.0, 30.0, 30.0], opacity: 0.9, ..Default::default() }));
            l.push(rect(k as f32 * 10.0, 10.0, 30.0, 30.0, Color::rgba(i as f32 / 200.0, 0.0, 0.0, 1.0)));
            l.push(Item::PopLayer);
        }
        p.reusing.render_to_rgba(&l, &mut p.text, SIZE, 1.0);
        assert_eq!(p.reusing.frame_stats().layer_cache_bytes, 0);
        most = most.max(p.reusing.texture_bytes());
    }
    assert!(most < 40 << 20, "{most} bytes of textures");
}

fn effect(ctx: &GpuContext, code: &str, uniforms: &[f32], animate: bool, margin: f32) -> Arc<Effect> {
    let fields: Vec<_> = (0..uniforms.len()).map(|i| (format!("v{i}"), "f32".to_string())).collect();
    let src = source(code, &fields, &[]).unwrap();
    let module = ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(src.into()) });
    let bytes: Vec<u8> = uniforms.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let program = EffectProgram::new(&ctx.device, module, bytes.len() as u32, 0);
    Arc::new(Effect::new(Arc::new(program), &ctx.queue, &bytes, vec![], animate, margin).unwrap())
}

fn with_effect(e: &Arc<Effect>, xf: [f32; 6], radius: f32) -> DisplayList {
    let mut l = list();
    l.push(Item::PushTransform(xf));
    l.push(Item::PushLayer(LayerInfo { rect: [40.0, 40.0, 80.0, 60.0], opacity: 1.0, radii: [radius; 4], effects: vec![e.clone()], ..Default::default() }));
    l.push(rect(40.0, 40.0, 40.0, 60.0, Color::rgba(1.0, 0.0, 0.0, 1.0)));
    l.push(Item::PopLayer);
    l.push(Item::PopTransform);
    l
}

#[test]
fn effects_see_their_content_and_stay_in_their_box() {
    let Some(mut p) = pair() else { return };
    let flip = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return sampleContent(vec2f(1.0 - in.uv.x, in.uv.y)) + vec4f(0.0, 0.0, u.v0, u.v0) * step(0.5, in.uv.x) * 0.0; }", &[1.0], false, 0.0);
    let img = p.draw(&with_effect(&flip, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0.0));
    assert!(near(px(&img, 60, 70), [255, 255, 255, 255]), "{:?}", px(&img, 60, 70));
    assert!(near(px(&img, 100, 70), [255, 0, 0, 255]), "{:?}", px(&img, 100, 70));

    // Opaque everywhere, but painted only inside the box, its corners and its margin.
    let fill = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return vec4f(0.0, 0.0, 1.0, 1.0); }", &[], false, 0.0);
    let img = p.draw(&with_effect(&fill, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 20.0));
    let blue = [0, 0, 255, 255];
    assert!(near(px(&img, 80, 70), blue) && near(px(&img, 41, 70), blue));
    for (x, y) in [(38, 70), (121, 70), (80, 38), (80, 101), (41, 41), (118, 98)] {
        assert_eq!(px(&img, x, y), [255; 4], "{x},{y}");
    }
    let wide = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return vec4f(0.0, 0.0, 1.0, 1.0); }", &[], false, 10.0);
    let img = p.draw(&with_effect(&wide, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0.0));
    assert!(near(px(&img, 32, 70), blue) && near(px(&img, 80, 108), blue));
    assert_eq!(px(&img, 28, 70), [255; 4]);

    // Rotated a quarter turn about (80, 70): local coordinates turn with the element.
    let left = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { if (in.position.x < 40.0) { return vec4f(0.0, 0.0, 1.0, 1.0); } return vec4f(0.0); }", &[], false, 0.0);
    let img = p.draw(&with_effect(&left, [0.0, 1.0, -1.0, 0.0, 150.0, -10.0], 0.0));
    assert!(near(px(&img, 80, 50), blue), "{:?}", px(&img, 80, 50));
    assert_eq!(px(&img, 80, 90), [255; 4]);
}

#[test]
fn effects_can_sample_backdrop_and_chain_and_read_pointer() {
    let Some(mut p) = pair() else { return };
    // 1. Backdrop-reading shader: paints the backdrop's red channel into blue, green into red.
    let src = source("fn effect(in: EffectInput) -> vec4f { let bg = sampleBackdrop(in.uv); return vec4f(bg.g, 0.0, bg.r, 1.0); }", &[], &[]).unwrap();
    let module = p.ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(src.into()) });
    let prog = EffectProgram::with_reads(&p.ctx.device, module, 0, 0, Reads { backdrop: true, ..Default::default() });
    let bg_fx = Arc::new(Effect::new(Arc::new(prog), &p.ctx.queue, &[], vec![], false, 0.0).unwrap());
    let mut l = list();
    // Paint a pure green rect behind the layer.
    l.push(rect(20.0, 20.0, 140.0, 100.0, Color::rgba(0.0, 1.0, 0.0, 1.0)));
    l.push(Item::PushLayer(LayerInfo { rect: [40.0, 40.0, 80.0, 60.0], opacity: 1.0, effects: vec![bg_fx], ..Default::default() }));
    l.push(Item::PopLayer);
    let img = p.draw(&l);
    // Inside layer: green backdrop becomes pure red; outside layer: still green.
    assert!(near(px(&img, 80, 70), [255, 0, 0, 255]), "backdrop sample failed: {:?}", px(&img, 80, 70));
    assert!(near(px(&img, 25, 25), [0, 255, 0, 255]), "outside layer changed: {:?}", px(&img, 25, 25));

    // 2. Chained effects: first swaps red->green, second flips horizontally.
    let swap = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { let c = sampleContent(in.uv); return vec4f(0.0, c.r, 0.0, c.a); }", &[], false, 0.0);
    let flip = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return sampleContent(vec2f(1.0 - in.uv.x, in.uv.y)); }", &[], false, 0.0);
    let mut chain = list();
    chain.push(Item::PushLayer(LayerInfo { rect: [40.0, 40.0, 80.0, 60.0], opacity: 1.0, effects: vec![swap, flip], ..Default::default() }));
    chain.push(rect(40.0, 40.0, 40.0, 60.0, Color::rgba(1.0, 0.0, 0.0, 1.0)));
    chain.push(Item::PopLayer);
    let img = p.draw(&chain);
    // Left half is now transparent (white bg), right half is green!
    assert!(near(px(&img, 60, 70), [255, 255, 255, 255]), "chain left: {:?}", px(&img, 60, 70));
    assert!(near(px(&img, 100, 70), [0, 255, 0, 255]), "chain right: {:?}", px(&img, 100, 70));

    // 3. Pointer-reactive shader: glows blue near pointer, brightens red when pointerDown.
    let ptr_src = source(
        "fn effect(in: EffectInput) -> vec4f { let d = length(in.position - in.pointer); let glow = select(0.0, 1.0, d < 12.0); return vec4f(in.pointerDown, 0.0, glow, 1.0); }",
        &[],
        &[],
    ).unwrap();
    let ptr_mod = p.ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(ptr_src.into()) });
    let ptr_prog = EffectProgram::with_reads(&p.ctx.device, ptr_mod, 0, 0, Reads { pointer: true, ..Default::default() });
    let ptr_fx = Arc::new(Effect::new(Arc::new(ptr_prog), &p.ctx.queue, &[], vec![], false, 0.0).unwrap());
    let mut pl = with_effect(&ptr_fx, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0.0);
    pl.pointer = [60.0, 70.0]; // box-local (20, 30)
    pl.pointer_down = true;
    let img = p.draw(&pl);
    assert!(near(px(&img, 60, 70), [255, 0, 255, 255]), "at pointer: {:?}", px(&img, 60, 70));
    assert!(near(px(&img, 100, 70), [255, 0, 0, 255]), "away from pointer: {:?}", px(&img, 100, 70));
}

#[test]
fn effects_follow_uniforms_and_time() {
    let Some(mut p) = pair() else { return };
    let e = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return vec4f(u.v0, in.time, 0.0, 1.0); }", &[0.2], true, 0.0);
    let l = with_effect(&e, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0.0);
    e.tick(10.0);
    assert!(near(px(&p.draw(&l), 80, 70), [51, 0, 0, 255]));
    e.tick(10.5);
    assert!(near(px(&p.draw(&l), 80, 70), [51, 128, 0, 255]));
    e.set_uniforms(&p.ctx.queue, &1.0f32.to_ne_bytes()).unwrap();
    assert!(near(px(&p.draw(&l), 80, 70), [255, 128, 0, 255]));
    assert!(e.set_uniforms(&p.ctx.queue, &[0; 3]).is_err());
}

#[test]
fn a_static_effect_inside_a_cached_layer_invalidates_it() {
    let Some(mut p) = pair() else { return };
    let e = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return vec4f(u.v0, 0.0, 0.0, 1.0); }", &[0.0], false, 0.0);
    let mut l = list();
    l.push(Item::PushLayer(LayerInfo { rect: [0.0, 0.0, 200.0, 160.0], opacity: 1.0, isolate: true, ..Default::default() }));
    with_effect(&e, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0.0).items.into_iter().for_each(|i| l.push(i));
    l.push(Item::PopLayer);
    for i in 0..6 {
        if i == 4 {
            e.set_uniforms(&p.ctx.queue, &1.0f32.to_ne_bytes()).unwrap();
        }
        let img = p.draw(&l);
        assert!(near(px(&img, 80, 70), [if i >= 4 { 255 } else { 0 }, 0, 0, 255]), "frame {i}");
    }
}

#[test]
fn frames_can_be_timed_on_the_gpu() {
    let Some(mut p) = pair() else { return };
    if !p.reusing.set_timing(true) {
        return;
    }
    for i in 0..5 {
        p.draw(&layered(0.5, 0.0, Color::rgba(1.0, i as f32 / 5.0, 0.0, 1.0), 0.0));
    }
    assert!(p.reusing.frame_stats().gpu_micros.is_some_and(|t| t >= 0.0));
    p.reusing.set_timing(false);
    p.draw(&list());
    assert!(p.reusing.frame_stats().gpu_micros.is_none());
}

#[test]
fn layers_that_only_need_compositing_share_a_pass() {
    let Some(mut p) = pair() else { return };
    let mut l = list();
    for k in 0..20 {
        let x = (k % 10) as f32 * 18.0;
        l.push(rect(x, 100.0, 15.0, 15.0, Color::BLACK));
        l.push(Item::PushLayer(LayerInfo { rect: [x, 10.0, 30.0, 30.0], opacity: 0.7, ..Default::default() }));
        l.push(rect(x, 10.0, 30.0, 30.0, Color::rgba(0.05 * k as f32, 0.0, 0.0, 1.0)));
        l.push(Item::PopLayer);
    }
    (0..4).for_each(|_| drop(p.draw(&l)));
    let s = p.reusing.frame_stats();
    assert_eq!((s.layers_reused, s.passes), (20, 1), "{s:?}");
}

/// The renderer that reuses layers merges passes that the other one has to keep apart.
#[test]
fn merged_passes_keep_the_painting_order() {
    let Some(mut p) = pair() else { return };
    let mut rng = Rng(11);
    for scene in 0..25 {
        let mut l = list();
        for _ in 0..14 {
            let mut at = || [rng.next(150) as f32, rng.next(110) as f32, 20.0 + rng.next(50) as f32, 20.0 + rng.next(40) as f32];
            let (r, inner) = (at(), at());
            let c = Color::rgba(rng.next(10) as f32 / 10.0, rng.next(10) as f32 / 10.0, 0.4, 0.8);
            let mut info = LayerInfo { rect: r, opacity: 0.6, radii: [5.0; 4], ..Default::default() };
            match rng.next(7) {
                0 => {
                    l.push(rect(r[0], r[1], r[2], r[3], c));
                    continue;
                }
                1 => info.filter = vec![FilterOp::Blur(3.0)],
                2 => info.filter = vec![FilterOp::DropShadow { dx: 4.0, dy: 5.0, sigma: 2.0, color: Color::BLACK }],
                3 if scene % 2 == 0 => info.backdrop = vec![FilterOp::Blur(2.0)],
                _ => {}
            }
            l.push(Item::PushLayer(info));
            l.push(rect(r[0], r[1], r[2], r[3], c));
            if rng.next(3) == 0 {
                l.push(Item::PushLayer(LayerInfo { rect: inner, opacity: 0.5, ..Default::default() }));
                l.push(rect(inner[0], inner[1], inner[2], inner[3], Color::WHITE));
                l.push(Item::PopLayer);
            }
            l.push(Item::PopLayer);
        }
        (0..4).for_each(|_| drop(p.draw(&l)));
        assert!(p.reusing.frame_stats().passes < p.fresh.frame_stats().passes);
    }
}

/// Effects run ahead of the pass that shows them, and the pooled targets they draw into must not be
/// reused while that pass still needs them.
#[test]
fn effects_do_not_split_the_pass_that_shows_them() {
    let Some(mut p) = pair() else { return };
    let mut l = list();
    let shades: Vec<_> = (0..24).map(|k| effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return vec4f(u.v0, in.time * 0.0, 1.0, 1.0); }", &[k as f32 / 24.0], true, 0.0)).collect();
    for (k, e) in shades.iter().enumerate() {
        let (x, y) = ((k % 8) as f32 * 24.0, (k / 8) as f32 * 24.0);
        l.push(Item::PushLayer(LayerInfo { rect: [x, y, 20.0, 20.0], opacity: 1.0, effects: vec![e.clone()], ..Default::default() }));
        l.push(rect(x, y, 20.0, 20.0, Color::BLACK));
        l.push(Item::PopLayer);
    }
    for _ in 0..4 {
        let img = p.draw(&l);
        for k in 0..24 {
            let got = px(&img, (k % 8) * 24 + 10, (k / 8) * 24 + 10);
            assert!(near(got, [(k as f32 / 24.0 * 255.0) as u8, 0, 255, 255]), "effect {k}: {got:?}");
        }
    }
    let s = p.reusing.frame_stats();
    assert!(s.passes <= 24 + 3, "{s:?}");
}

/// The picture of `l` at `scale`, as a lookup by logical position.
fn at_scale(p: &mut Pair, l: &DisplayList, scale: f32) -> impl Fn(f32, f32) -> [u8; 4] {
    let (w, h) = ((SIZE.0 as f32 * scale) as u32, (SIZE.1 as f32 * scale) as u32);
    let img = p.fresh.render_to_rgba(l, &mut p.text, (w, h), scale);
    move |x, y| {
        let i = (((y * scale) as u32 * w + (x * scale) as u32) * 4) as usize;
        img[i..i + 4].try_into().unwrap()
    }
}

const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
const RED: Color = Color { r: 1.0, g: 0.0, b: 0.0, a: 1.0 };

/// Layers land where they belong on displays of every density.
#[test]
fn layers_stay_in_place_at_every_scale() {
    let Some(mut p) = pair() else { return };
    let base = LayerInfo { rect: [100.0, 80.0, 60.0, 40.0], opacity: 1.0, ..Default::default() };
    let e = effect(&p.ctx, "fn effect(in: EffectInput) -> vec4f { return sampleContent(in.uv); }", &[], false, 0.0);
    let kinds = [
        ("opacity", LayerInfo { opacity: 0.999, ..base.clone() }),
        ("blur", LayerInfo { filter: vec![FilterOp::Blur(1.0)], ..base.clone() }),
        ("shadow", LayerInfo { filter: vec![FilterOp::DropShadow { dx: 0.0, dy: 0.0, sigma: 1.0, color: Color::BLACK }], ..base.clone() }),
        ("polygon", LayerInfo { polygon: vec![[0.0, 0.0], [60.0, 0.0], [60.0, 40.0], [0.0, 40.0]], ..base.clone() }),
        ("blend", LayerInfo { blend: rendrix_css::BlendMode::Multiply, ..base.clone() }),
        ("backdrop", LayerInfo { backdrop: vec![FilterOp::Blur(1.0)], ..base.clone() }),
        ("effect", LayerInfo { effects: vec![e], ..base.clone() }),
    ];
    for scale in SCALES {
        for (name, info) in &kinds {
            for nested in [false, true] {
                let mut l = list();
                if nested {
                    l.push(Item::PushLayer(LayerInfo { rect: [90.0, 70.0, 80.0, 60.0], opacity: 1.0, isolate: true, ..Default::default() }));
                    l.push(rect(90.0, 70.0, 80.0, 60.0, Color::WHITE));
                }
                l.push(Item::PushLayer(info.clone()));
                l.push(rect(100.0, 80.0, 60.0, 40.0, RED));
                l.push(Item::PopLayer);
                if nested {
                    l.push(Item::PopLayer);
                }
                let px = at_scale(&mut p, &l, scale);
                for (x, y, want) in [(130.0, 100.0, [255, 0, 0, 255]), (107.0, 87.0, [255, 0, 0, 255]), (153.0, 113.0, [255, 0, 0, 255]), (92.0, 100.0, [255; 4]), (130.0, 127.5, [255; 4])] {
                    assert!(near(px(x, y), want), "{name} at scale {scale}, nested {nested}: {:?} at {x},{y}", px(x, y));
                }
            }
        }
    }
}

/// A group is as large as what it paints: only `overflow` and masks cut its children.
#[test]
fn what_reaches_out_of_a_layer_is_not_cut() {
    let Some(mut p) = pair() else { return };
    let kinds = [LayerInfo { opacity: 0.999, ..Default::default() }, LayerInfo { opacity: 1.0, isolate: true, ..Default::default() }, LayerInfo { opacity: 1.0, filter: vec![FilterOp::Blur(0.5)], ..Default::default() }];
    for scale in SCALES {
        for info in &kinds {
            for clipped in [false, true] {
                let mut l = list();
                l.push(Item::PushTransform([1.0, 0.0, 0.0, 1.0, 10.0, 0.0]));
                l.push(Item::PushLayer(LayerInfo { rect: [50.0, 50.0, 40.0, 40.0], radii: [20.0; 4], ..info.clone() }));
                if clipped {
                    l.push(Item::PushClip { rect: [50.0, 50.0, 40.0, 40.0], radius: 0.0 });
                }
                l.push(rect(20.0, 20.0, 140.0, 110.0, RED));
                if clipped {
                    l.push(Item::PopClip);
                }
                l.push(Item::PopLayer);
                l.push(Item::PopTransform);
                let px = at_scale(&mut p, &l, scale);
                assert!(near(px(80.0, 70.0), [255, 0, 0, 255]));
                for (x, y) in [(36.0, 26.0), (160.0, 26.0), (160.0, 124.0), (36.0, 124.0)] {
                    let want = if clipped { [255; 4] } else { [255, 0, 0, 255] };
                    assert!(near(px(x, y), want), "scale {scale}, clipped {clipped}: {:?} at {x},{y}", px(x, y));
                }
            }
        }
    }
}

/// A backdrop is cut by the clips around it, and what follows in the same pass is not.
#[test]
fn the_clip_of_a_backdrop_ends_with_it() {
    let Some(mut p) = pair() else { return };
    let mut l = list();
    l.push(Item::PushClip { rect: [20.0, 20.0, 30.0, 30.0], radius: 0.0 });
    l.push(Item::PushLayer(LayerInfo { rect: [20.0, 20.0, 80.0, 30.0], opacity: 1.0, backdrop: vec![FilterOp::Invert(1.0)], ..Default::default() }));
    l.push(Item::PopLayer);
    l.push(Item::PopClip);
    l.push(rect(120.0, 20.0, 30.0, 30.0, RED));
    for scale in SCALES {
        let px = at_scale(&mut p, &l, scale);
        for (x, want) in [(35.0, [0, 0, 0, 255]), (75.0, [255; 4]), (135.0, [255, 0, 0, 255])] {
            assert!(near(px(x, 35.0), want), "scale {scale}: {:?} at {x}", px(x, 35.0));
        }
    }
}

/// A page with a glass layer still does partial redraws for small edits in the flat background,
/// matching a fresh render pixel-for-pixel.
#[test]
fn partial_redraw_works_on_a_page_with_glass() {
    let Some(mut p) = pair() else { return };
    let mut partial = 0;
    for frame in 0..10 {
        let mut l = list();
        for i in 0..20 {
            l.push(rect((i % 5) as f32 * 40.0, (i / 5) as f32 * 40.0, 36.0, 36.0, Color::rgba(0.1, 0.2, 0.6, 1.0)));
        }
        // Small animated caret/badge in the bottom-right, away from the top-left glass pill.
        l.push(rect(160.0, 120.0, 12.0, 12.0, Color::rgba(frame as f32 / 10.0, 0.0, 0.0, 1.0)));
        l.push(Item::PushLayer(LayerInfo {
            rect: [8.0, 8.0, 60.0, 24.0],
            opacity: 1.0,
            radii: [8.0; 4],
            backdrop: vec![FilterOp::Blur(8.0)],
            ..Default::default()
        }));
        l.push(rect(8.0, 8.0, 60.0, 24.0, Color::rgba(1.0, 1.0, 1.0, 0.2)));
        l.push(Item::PopLayer);
        p.draw(&l);
        let s = p.reusing.frame_stats();
        if s.damaged_pixels < s.pixels / 2 {
            partial += 1;
        }
    }
    assert!(partial >= 5, "expected partial redraws on a page with glass, got only {partial}/10");
}

#[test]
fn corner_shape_squircle_bevel_and_notch_render_distinct_corners() {
    let Some(mut p) = pair() else { return };
    let draw_shape = |p: &mut Pair, k: f32| {
        let mut l = list();
        l.push(Item::PushCornerShape(k));
        l.push(Item::Rect(RectItem {
            rect: [40.0, 20.0, 120.0, 120.0],
            radii: [40.0; 4],
            fill: Fill::Solid(Color::from_u8(20, 120, 240, 1.0)),
            border: None,
        }));
        l.push(Item::PopCornerShape);
        p.draw(&l)
    };
    let round_img = draw_shape(&mut p, 1.0);
    let squircle_img = draw_shape(&mut p, 2.0);
    let bevel_img = draw_shape(&mut p, 0.0);
    let notch_img = draw_shape(&mut p, -100.0);
    // Point inside the corner quadrant at (50, 30): distance from corner center (80, 60) is (-30, -30).
    // For radius 40: u = (0.75, 0.75).
    // - squircle (p=4): 0.75^4 + 0.75^4 = 0.633 < 1 -> INSIDE (blue)!
    // - round (p=2):    0.75^2 + 0.75^2 = 1.125 > 1 -> OUTSIDE (white)!
    // - bevel (p=1):    0.75 + 0.75 = 1.50 > 1 -> OUTSIDE (white)!
    // Point (62, 42) has u = (0.45, 0.45):
    // - round:  0.45^2 + 0.45^2 = 0.405 < 1 -> INSIDE (blue)!
    // - bevel:  0.45 + 0.45 = 0.90 < 1 -> INSIDE (blue)!
    // - notch:  cut out square -> OUTSIDE (white)!
    assert!(px(&squircle_img, 50, 30)[2] > 200 && px(&squircle_img, 50, 30)[0] < 40, "squircle fills further into corner than circle");
    assert!(px(&round_img, 50, 30)[0] > 230, "circle is outside at (50,30)");
    assert!(px(&bevel_img, 62, 42)[2] > 200 && px(&bevel_img, 62, 42)[0] < 40, "bevel is inside at (62,42)");
    assert!(px(&notch_img, 62, 42)[0] > 230, "notch cuts out the corner square at (62,42)");
}

#[test]
fn backdrop_aware_and_pointer_tracked_effects_sample_live_scene() {
    let Some(mut p) = pair() else { return };
    // Effect that samples the live backdrop and mixes it with pointer position.
    let code = "fn effect(in: EffectInput) -> vec4f {
        let bg = sampleBackdrop(in.uv);
        let blur = sampleBackdropBlur(in.uv);
        let inside = in.pointerInside;
        return vec4f(mix(bg.rgb, blur.rgb, 0.5) * 0.5 + vec3f(0.0, 0.0, inside * 0.5), 1.0);
    }";
    let caps = Reads::of(code);
    assert!(caps.backdrop && caps.backdrop_blur && caps.pointer);
    let wgsl = source(code, &[], &[]).unwrap();
    let module = p.ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("backdrop_ptr_test"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let prog = Arc::new(EffectProgram::with_reads(&p.ctx.device, module, 0, 0, caps));
    let eff = Arc::new(Effect::with_backdrop_blur(prog, &p.ctx.queue, &[], vec![], false, 0.0, 8.0).unwrap());

    let mut l = list();
    // Paint bright red behind the effect layer.
    l.push(rect(0.0, 0.0, 200.0, 160.0, Color::from_u8(240, 20, 20, 1.0)));
    l.push(Item::PushLayer(LayerInfo {
        rect: [40.0, 30.0, 120.0, 100.0],
        opacity: 1.0,
        effects: vec![eff],
        ..Default::default()
    }));
    l.push(Item::PopLayer);

    // Pointer outside -> blue channel stays low, red channel reflects red backdrop.
    l.pointer = [5.0, 5.0];
    let out_img = p.draw(&l);
    let c_out = px(&out_img, 100, 80);
    assert!(c_out[0] > 90 && c_out[2] < 40, "expected red backdrop with pointer outside, got {c_out:?}");

    // Pointer inside -> blue channel jumps up by ~128!
    l.pointer = [100.0, 80.0];
    let in_img = p.draw(&l);
    let c_in = px(&in_img, 100, 80);
    assert!(c_in[0] > 90 && c_in[2] > 115, "expected red backdrop + blue pointer boost inside, got {c_in:?}");
}

#[test]
fn hidpi_scale_keeps_layer_children_aligned() {
    let Some(mut p) = pair() else { return };
    let mut l = DisplayList::new(200.0, 160.0, Color::WHITE);
    l.push(Item::PushLayer(LayerInfo { rect: [80.0, 60.0, 60.0, 40.0], opacity: 0.9, ..Default::default() }));
    l.push(rect(80.0, 60.0, 60.0, 40.0, Color::from_u8(20, 200, 60, 1.0)));
    l.push(Item::PopLayer);
    // Render at 2x Retina scale (400x320 device pixels): center of [80..140, 60..100] is (220, 160) in device px.
    let img = p.reusing.render_to_rgba(&l, &mut p.text, (400, 320), 2.0);
    let at = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * 400 + x) * 4) as usize;
        img[i..i + 4].try_into().unwrap()
    };
    let center = at(220, 160);
    assert!(center[1] > 180 && center[0] < 60, "HiDPI layer child must land at (220,160), got {center:?}");
    let outside = at(40, 40);
    assert!(outside[0] > 240 && outside[1] > 240 && outside[2] > 240, "outside layer stays white, got {outside:?}");
}
