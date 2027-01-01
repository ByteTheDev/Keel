//! Canvas 2D command streams and element shaders, checked on real pixels. The typed compute and
//! render API is tested where it lives, in `keel-frontend`. Tests that need a GPU skip when the
//! machine has no adapter.

mod common;

use common::*;
use rendrix_host::{Drawing, ShaderSpec, Uniform, VNode, Val};

const CSS: &str = "body{margin:0;background:#fff} canvas,div{display:block}";

/// A drawing written as the opcode stream `canvas_ops` replays, the way `Canvas2d` records it.
#[derive(Default)]
struct Ops(Drawing);

impl Ops {
    fn op(mut self, op: u32, args: &[f64]) -> Self {
        self.0.words.push(op as f64);
        self.0.words.extend(args);
        self
    }
    fn text(mut self, op: u32, value: &str) -> Self {
        let at = self.0.strings.len() as f64;
        self.0.strings.push(value.into());
        self.op(op, &[at])
    }
    fn fill(self, r: f64, g: f64, b: f64) -> Self {
        self.op(14, &[r, g, b, 1.0])
    }
    fn fill_rect(self, x: f64, y: f64, w: f64, h: f64) -> Self {
        self.op(32, &[x, y, w, h])
    }
}

fn canvas(id: &str, w: u32, h: u32, ops: Ops) -> VNode {
    let mut node = el(&format!("canvas#{id}"), []).a("width", &w.to_string()).a("height", &h.to_string());
    node.drawing = Some(ops.0);
    node
}

fn read(s: &mut rendrix_runtime::Session, selector: &str, x: u32, y: u32) -> [u8; 4] {
    let n = id(s, selector);
    let args = [n as f64, x as f64, y as f64, 1.0, 1.0].map(Val::Num);
    match s.app.host.borrow_mut().call("canvas_get_data", &args) {
        Ok(Val::Bytes(b)) => b[..4].try_into().unwrap(),
        other => panic!("canvas_get_data: {other:?}"),
    }
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];
const BLACK: [u8; 4] = [0, 0, 0, 255];

#[test]
fn committed_draws_are_visible_to_reads_and_export() {
    let ops = Ops::default()
        .fill(1.0, 0.0, 0.0)
        .fill_rect(0.0, 0.0, 8.0, 16.0)
        .op(1, &[])
        .op(12, &[1.0, 0.0, 0.0, 1.0, 8.0, 0.0])
        .fill(0.0, 0.0, 1.0)
        .op(3, &[])
        .op(7, &[0.0, 0.0, 8.0, 16.0])
        .op(29, &[0.0, 0.0])
        .op(2, &[]);
    let mut s = session(CSS, el("body", [canvas("c", 16, 16, ops)]));
    assert_eq!(read(&mut s, "#c", 1, 1), RED);
    assert_eq!(read(&mut s, "#c", 9, 1), BLUE);
    let n = id(&s, "#c") as f64;
    let Ok(Val::Str(url)) = s.app.host.borrow_mut().call("canvas_data_url", &[Val::Num(n)]) else { panic!("no data URL") };
    assert!(url.starts_with("data:image/png;base64,") && url.len() > 60);
}

#[test]
fn a_new_drawing_starts_empty_with_default_state_unless_it_is_kept() {
    let dirty = Ops::default().fill(1.0, 0.0, 0.0).op(18, &[5.0]).op(12, &[3.0, 0.0, 0.0, 3.0, 0.0, 0.0]).fill_rect(0.0, 0.0, 16.0, 16.0);
    let view = |ops: Ops| el("body", [canvas("c", 16, 16, ops)]);
    let mut s = session(CSS, view(dirty));
    assert_eq!(read(&mut s, "#c", 1, 1), RED);
    // A fresh drawing has no colour, transform or pixels left over from the last one.
    commit(&mut s, view(Ops::default().fill_rect(1.0, 1.0, 1.0, 1.0)));
    assert_eq!(read(&mut s, "#c", 1, 1), BLACK);
    assert_eq!(read(&mut s, "#c", 4, 4), CLEAR);
    let mut kept = Ops::default().fill(0.0, 0.0, 1.0).fill_rect(8.0, 8.0, 4.0, 4.0);
    kept.0.keep = true;
    commit(&mut s, view(kept));
    assert_eq!(read(&mut s, "#c", 1, 1), BLACK, "kept");
    assert_eq!(read(&mut s, "#c", 9, 9), BLUE, "and drawn over");
    // Resizing the canvas clears it.
    commit(&mut s, el("body", [canvas("c", 20, 16, { let mut o = Ops::default(); o.0.keep = true; o })]));
    assert_eq!(read(&mut s, "#c", 1, 1), CLEAR);
}

#[test]
fn non_finite_and_unknown_commands_are_skipped() {
    let ops = Ops::default()
        .fill(0.0, 1.0, 0.0)
        .fill_rect(f64::NAN, 0.0, 4.0, 4.0)
        .op(6, &[f64::INFINITY, 1.0])
        .text(16, "not a gradient")
        .op(77, &[])
        .fill_rect(8.0, 8.0, 4.0, 4.0);
    let mut s = session(CSS, el("body", [canvas("c", 16, 16, ops)]));
    assert_eq!(read(&mut s, "#c", 0, 0), CLEAR);
    assert_eq!(read(&mut s, "#c", 9, 9), GREEN, "what follows bad input still draws, in the colour set before it");
    // A truncated stream is not read past its end.
    commit(&mut s, el("body", [canvas("c", 16, 16, Ops::default().op(32, &[0.0, 0.0]))]));
    assert_eq!(read(&mut s, "#c", 0, 0), CLEAR);
}

#[test]
fn curves_svg_paths_and_fill_rules_share_one_path_language() {
    let alpha = |s: &mut rendrix_runtime::Session, x, y| read(s, "#c", x, y)[3];
    let ring = Ops::default().op(7, &[0.0, 0.0, 64.0, 64.0]).op(7, &[16.0, 16.0, 32.0, 32.0]).op(29, &[0.0, 1.0]);
    let mut s = session(CSS, el("body", [canvas("c", 64, 64, ring)]));
    assert_eq!((alpha(&mut s, 4, 4), alpha(&mut s, 32, 32)), (255, 0), "even-odd leaves the hole");
    let ellipse = Ops::default().op(9, &[32.0, 32.0, 32.0, 32.0, 0.0, 0.0, 6.2831853, 0.0]).op(29, &[0.0, 0.0]);
    commit(&mut s, el("body", [canvas("c", 64, 64, ellipse)]));
    assert_eq!((alpha(&mut s, 1, 1), alpha(&mut s, 32, 32), alpha(&mut s, 32, 1)), (0, 255, 255));
    let svg = Ops::default().text(42, "M4 4 Q32 60 60 4 Z").op(29, &[0.0, 0.0]);
    commit(&mut s, el("body", [canvas("c", 64, 64, svg)]));
    assert_eq!((alpha(&mut s, 32, 28), alpha(&mut s, 32, 36)), (255, 0));
}

#[test]
fn written_pixels_land_where_they_are_put() {
    let mut s = session(CSS, el("body", [canvas("c", 8, 8, Ops::default())]));
    let n = id(&s, "#c") as f64;
    let args = |data: Vec<u8>| vec![Val::Num(n), Val::Bytes(data), Val::Num(3.0), Val::Num(3.0), Val::Num(2.0), Val::Num(2.0)];
    s.app.host.borrow_mut().call("canvas_put_data", &args(vec![255; 36])).unwrap();
    assert_eq!([(1, 1), (2, 2), (4, 4), (5, 5)].map(|(x, y)| read(&mut s, "#c", x, y)[3]), [0, 255, 255, 0]);
    assert!(s.app.host.borrow_mut().call("canvas_put_data", &args(vec![255; 8])).is_err(), "too few bytes for the size");
}

fn gpu_stats(s: &rendrix_runtime::Session) -> serde_json::Value {
    let Ok(Val::Str(json)) = s.app.host.borrow_mut().call("gpu_stats", &[]) else { panic!("no stats") };
    serde_json::from_str(&json).unwrap()
}

#[test]
fn large_canvases_draw_on_the_gpu_and_small_ones_do_not() {
    let big = Ops::default().fill(1.0, 0.0, 0.0).fill_rect(0.0, 0.0, 500.0, 500.0);
    let small = Ops::default().fill(0.0, 0.0, 1.0).fill_rect(0.0, 0.0, 500.0, 500.0);
    let Some(mut h) = Screen::new(CSS, el("body", [canvas("a", 200, 200, big), canvas("b", 20, 20, small)]), (256, 256)) else { return };
    h.pixel(100, 100, RED);
    h.pixel(10, 210, BLUE);
    let backends: Vec<String> = gpu_stats(&h.s)["canvases"].as_array().unwrap().iter().map(|c| c["backend"].as_str().unwrap().to_string()).collect();
    assert_eq!(backends, ["gpu", "cpu"]);
}

#[test]
fn drawing_every_frame_reads_nothing_back() {
    let scene = |n: usize| {
        let mut ops = Ops::default();
        for i in 0..2000 {
            ops = ops.fill(0.0, if i % 2 == 1 { 0.6 } else { 0.0 }, 0.6).fill_rect((i % 200) as f64, ((i * 7 + n) % 200) as f64, 5.0, 5.0);
        }
        el("body", [canvas("a", 200, 200, ops)])
    };
    let Some(mut h) = Screen::new(CSS, scene(0), (256, 256)) else { return };
    for n in 0..5 {
        commit(&mut h.s, scene(n));
        h.pixels();
    }
    let stats = gpu_stats(&h.s)["canvas2d"].clone();
    assert!(stats["primitives"].as_u64().unwrap() >= 8000, "{stats}");
    assert_eq!(stats["readbacks"], 0, "{stats}");
    assert!(stats["passes"].as_u64().unwrap() <= 12, "{stats}");
}

#[test]
fn solid_and_radial_fills_share_a_draw() {
    // This pair in one draw call once hung the GPU.
    let radial = r##"{"type":"radial","x0":100,"y0":100,"r0":10,"x1":100,"y1":100,"r1":50,"stops":[[0,"#ff0000"],[1,"#00ff00"]]}"##;
    let ops = Ops::default().fill(0.0, 0.0, 1.0).fill_rect(0.0, 0.0, 40.0, 40.0).text(16, radial).fill_rect(50.0, 50.0, 150.0, 150.0);
    let Some(mut h) = Screen::new(CSS, el("body", [canvas("a", 200, 200, ops)]), (256, 256)) else { return };
    h.pixel(20, 20, BLUE);
    h.pixel(100, 100, RED);
    h.pixel(190, 190, GREEN);
}

fn boxes(shaders: Vec<ShaderSpec>) -> VNode {
    let mut first = el("div#box", []).a("style", "width:100px;height:100px;background:#ff0000");
    first.shaders = shaders;
    el("body", [first, el("div#other", []).a("style", "width:100px;height:100px;background:#0000ff")])
}

fn shader(code: &str, uniforms: &[(&str, Uniform)]) -> ShaderSpec {
    ShaderSpec { code: code.into(), uniforms: uniforms.iter().map(|(n, u)| (n.to_string(), u.clone())).collect(), ..Default::default() }
}

const SWAP: &str = "fn effect(in: EffectInput) -> vec4f { let c = sampleContent(in.uv); return vec4f(c.g, c.r * u.amount, u.tint.b, 1.0); }";

fn swap(amount: f32) -> ShaderSpec {
    shader(SWAP, &[("amount", Uniform::Nums(vec![amount])), ("tint", Uniform::Color("#000080".into()))])
}

#[test]
fn a_shader_draws_an_element_until_it_is_removed() {
    let Some(mut h) = Screen::new(CSS, boxes(vec![swap(1.0)]), (256, 256)) else { return };
    h.pixel(50, 50, [0, 255, 128, 255]);
    h.pixel(50, 150, BLUE);
    commit(&mut h.s, boxes(vec![swap(0.5)]));
    h.pixel(50, 50, [0, 128, 128, 255]);
    commit(&mut h.s, boxes(vec![]));
    h.pixel(50, 50, RED);
    let left: u64 = gpu_stats(&h.s)["resources"].as_object().unwrap().values().filter_map(|v| v.as_u64()).sum();
    assert_eq!(left, 0, "nothing stays allocated");
}

#[test]
fn shader_errors_name_the_application_s_line_and_leave_the_page_alone() {
    let code = ["fn effect(in: EffectInput) -> vec4f {", "  let a = 1.0;", "  return vec4f(nope, a, a, a);", "}"].join("\n");
    let Some(mut h) = Screen::new(CSS, boxes(vec![shader(&code, &[])]), (256, 256)) else { return };
    h.pixel(50, 50, RED);
    let errors = h.s.app.host.borrow().errors.join("\n");
    assert!(errors.contains("return vec4f(nope") && errors.contains(":3:16"), "{errors}");
    for (spec, what) in [
        (shader("fn main() {}", &[]), "fn effect"),
        (shader("fn effect(in: EffectInput) -> vec4f { return vec4f(1); }", &[("a", Uniform::Nums(vec![1.0; 5]))]), "has 5 numbers"),
        (ShaderSpec { preset: "no-such-preset".into(), ..Default::default() }, "no shader preset"),
    ] {
        h.s.app.host.borrow_mut().errors.clear();
        commit(&mut h.s, boxes(vec![spec]));
        let errors = h.s.app.host.borrow().errors.join("\n");
        assert!(errors.contains(what), "{what}: {errors}");
        h.pixel(50, 50, RED);
    }
}

#[test]
fn shaders_and_canvases_survive_a_lost_device() {
    let view = || {
        let mut v = boxes(vec![shader("fn effect(in: EffectInput) -> vec4f { return u.colour; }", &[("colour", Uniform::Color("#ff0".into()))])]);
        v.kids.push(canvas("c", 200, 20, Ops::default().fill(0.0, 1.0, 0.0).fill_rect(0.0, 0.0, 200.0, 20.0)));
        v
    };
    let Some(mut h) = Screen::new(CSS, view(), (256, 256)) else { return };
    h.pixel(50, 50, [255, 255, 0, 255]);
    h.pixel(50, 210, GREEN);
    let fresh = rendrix_gfx::GpuContext::headless().unwrap();
    h.replace_device(fresh);
    h.pixel(50, 50, [255, 255, 0, 255]);
    h.pixel(50, 210, GREEN);
    commit(&mut h.s, boxes(vec![]));
    h.pixel(50, 50, RED);
}

#[test]
fn an_animated_shader_keeps_frames_coming_only_while_it_is_shown() {
    let spec = shader("fn effect(in: EffectInput) -> vec4f { return vec4f(fract(in.time), 0.0, 0.0, 1.0); }", &[]);
    let Some(mut h) = Screen::new(CSS, boxes(vec![spec]), (256, 256)) else { return };
    h.pixels();
    assert!(h.s.frame().continuous);
    commit(&mut h.s, el("body", []));
    h.pixels();
    std::thread::sleep(std::time::Duration::from_millis(30));
    h.s.frame();
    assert!(!h.s.frame().continuous);
}
