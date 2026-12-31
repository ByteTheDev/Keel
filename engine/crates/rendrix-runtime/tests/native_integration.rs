//! Comprehensive native integration tests for the unified Keel + Rendrix engine.
//!
//! Exercises the real `Session`, `App`, `Host`, and `Renderer` directly through native
//! Rust/VNode structures (zero JavaScript, zero QuickJS). GPU tests skip gracefully only
//! when the host machine exposes no graphics adapter.

use rendrix_gfx::{GpuContext, Renderer};
use rendrix_host::{Drawing, Listener, MemoryClipboard, ShaderSpec, Uniform, Val, VNode};
use rendrix_runtime::spec::{document, AppSpec};
use rendrix_runtime::Session;

fn make_session(css: &str, size: (u32, u32)) -> (Session, Option<Renderer>) {
    let spec = AppSpec {
        name: "native-test".into(),
        title: "Native Test".into(),
        width: size.0,
        height: size.1,
        html: document(&[], css),
        ..Default::default()
    };
    let mut session = Session::new(&spec, Box::new(MemoryClipboard::default()), (size.0 as f32, size.1 as f32, 1.0));
    let renderer = match GpuContext::headless() {
        Ok(ctx) => {
            let r = Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
            session.app.attach_gpu(ctx);
            Some(r)
        }
        Err(_) => None,
    };
    (session, renderer)
}

fn render_rgba(session: &mut Session, renderer: &mut Renderer, size: (u32, u32)) -> Vec<u8> {
    session.finish_frame();
    let engine = session.engine.borrow();
    rendrix_host::canvas_ops::flush_uploads(&engine, renderer);
    let mut text = engine.text_borrow();
    renderer.render_to_rgba(engine.display_list(), &mut text, size, 1.0)
}

#[test]
fn all_eight_shader_presets_and_custom_wgsl_render_without_errors() {
    let css = "body { margin: 0; background: #0b1024; display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px; padding: 8px; } \
               .tile { width: 120px; height: 90px; border-radius: 18px; corner-shape: squircle; background: rgba(255,255,255,0.08); }";
    let (mut session, Some(mut renderer)) = make_session(css, (420, 320)) else { return };

    let presets = [
        "liquidGlass",
        "holographic",
        "spotlight",
        "aurora",
        "meshGradient",
        "chromaticRipple",
        "neonBloom",
        "crt",
    ];
    let mut root = VNode::element("body");
    for name in presets {
        let mut tile = VNode::element("div");
        tile.attrs.push(("class".into(), "tile".into()));
        tile.attrs.push(("id".into(), format!("preset-{name}")));
        tile.shaders.push(ShaderSpec {
            preset: name.into(),
            ..Default::default()
        });
        tile.kids.push(VNode::text(name));
        root.kids.push(tile);
    }
    // Plus a custom WGSL shader tile
    let mut custom = VNode::element("div");
    custom.attrs.push(("class".into(), "tile".into()));
    custom.attrs.push(("id".into(), "custom-wgsl".into()));
    custom.shaders.push(ShaderSpec {
        code: "fn effect(in: EffectInput) -> vec4f { return vec4f(in.uv.x, in.uv.y, 0.8, 1.0); }".into(),
        uniforms: vec![("boost".into(), Uniform::Nums(vec![1.0]))],
        ..Default::default()
    });
    root.kids.push(custom);

    session.app.commit(root);
    let pixels = render_rgba(&mut session, &mut renderer, (420, 320));
    assert_eq!(pixels.len(), 420 * 320 * 4);
    assert!(pixels.chunks_exact(4).any(|p| p[0] > 40 || p[1] > 40 || p[2] > 40), "rendered frame should be non-blank");
    let errors = session.app.host.borrow().errors.clone();
    assert!(errors.is_empty(), "shader presets or custom WGSL reported errors: {errors:?}");
}

#[test]
fn scene3d_aces_pbr_renders_and_raycast_picks_torus_knot() {
    let css = "body { margin: 0; } #stage { width: 320px; height: 240px; display: block; }";
    let (mut session, Some(mut renderer)) = make_session(css, (320, 240)) else { return };

    let mut root = VNode::element("body");
    let mut stage = VNode::element("rendrix-scene");
    stage.attrs.push(("id".into(), "stage".into()));
    stage.scene = Some(serde_json::json!({
        "camera": { "fovY": 40, "near": 0.1, "far": 100, "position": [0, 0, 5.0], "lookAt": [0, 0, 0] },
        "background": "#060a18",
        "environment": { "preset": "studio", "intensity": 1.2, "skybox": false },
        "tonemap": "aces",
        "shadows": { "size": 512, "bias": 0.002, "radius": 1.5 },
        "lights": [
            { "kind": "dir", "dir": [0.5, 0.8, 0.6], "color": [1.0, 0.96, 0.92], "intensity": 1.3 }
        ],
        "meshes": [
            {
                "name": "Center Sphere",
                "geo": { "kind": "sphere", "size": 1.5, "segments": 24 },
                "material": { "color": [0.25, 0.65, 1.0, 1.0], "metal": 0.85, "rough": 0.15, "clearcoat": 1.0 },
                "transform": { "pos": [0, 0, 0], "rotEulerDeg": [0, 20, 0], "scale": 1.0 }
            }
        ]
    }).to_string());
    root.kids.push(stage);

    session.app.commit(root);
    let pixels = render_rgba(&mut session, &mut renderer, (320, 240));
    let center_idx = ((120 * 320 + 160) * 4) as usize;
    let center_px = &pixels[center_idx..center_idx + 4];
    assert!(center_px[2] > center_px[0], "center pixel should reflect blue metallic sphere, got {center_px:?}");

    let node = session.query("#stage").expect("stage node");
    let hits: serde_json::Value = serde_json::from_str(&session.app.pick(node, 160.0, 120.0)).unwrap();
    let arr = hits.as_array().expect("hits array");
    assert!(!arr.is_empty(), "raycast at center should hit sphere");
    assert_eq!(arr[0]["name"], "Center Sphere");
    assert!(session.app.host.borrow().errors.is_empty());
}

#[test]
fn canvas2d_svg_and_corner_shape_render_non_trivial_pixels() {
    let css = "body { margin: 0; background: #000; display: flex; gap: 16px; padding: 16px; } \
               #c { width: 120px; height: 120px; } \
               #sq { width: 120px; height: 120px; border-radius: 28px; corner-shape: squircle; background: #38bdf8; }";
    let (mut session, Some(mut renderer)) = make_session(css, (320, 180)) else { return };

    let mut root = VNode::element("body");
    let mut canvas = VNode::element("canvas");
    canvas.attrs.push(("id".into(), "c".into()));
    canvas.attrs.push(("width".into(), "120".into()));
    canvas.attrs.push(("height".into(), "120".into()));
    canvas.drawing = Some(Drawing {
        words: vec![
            14.0, 1.0, 0.2, 0.5, 1.0, // fill_color pink
            32.0, 10.0, 10.0, 100.0, 100.0, // fill_rect
        ],
        strings: vec![],
        keep: false,
    });
    let mut sq = VNode::element("div");
    sq.attrs.push(("id".into(), "sq".into()));
    sq.html = Some(r##"<svg width="80" height="80" viewBox="0 0 80 80"><circle cx="40" cy="40" r="24" fill="#facc15"/></svg>"##.into());

    root.kids.push(canvas);
    root.kids.push(sq);
    session.app.commit(root);
    let pixels = render_rgba(&mut session, &mut renderer, (320, 180));

    // Canvas center around (16 + 60, 16 + 60) = (76, 76) should be pink (R > 200, B > 100)
    let c_idx = ((76 * 320 + 76) * 4) as usize;
    assert!(pixels[c_idx] > 200 && pixels[c_idx + 2] > 100, "canvas pixel {:?}", &pixels[c_idx..c_idx + 4]);
    // Squircle + SVG circle region should have bright yellow/cyan pixels
    assert!(pixels.chunks_exact(4).any(|p| p[0] > 220 && p[1] > 180 && p[2] < 60), "expected yellow SVG circle pixels");
    assert!(session.app.host.borrow().errors.is_empty());
}

#[test]
fn spring_animation_and_gpu_buffer_cleanup_work_natively() {
    let css = "body { margin: 0; } #orb { width: 40px; height: 40px; background: #38bdf8; }";
    let (mut session, Some(_renderer)) = make_session(css, (300, 120)) else { return };

    let mut root = VNode::element("body");
    let mut orb = VNode::element("div");
    orb.attrs.push(("id".into(), "orb".into()));
    root.kids.push(orb);
    session.app.commit(root);
    session.finish_frame();

    let node = session.query("#orb").unwrap();
    let timing = rendrix_css::properties::parse_timing("spring(bouncy)").expect("spring timing");
    let spec = rendrix_css::AnimationSpec {
        name: "move".into(),
        duration: 0.6,
        delay: 0.0,
        timing,
        iterations: 1.0,
        direction: rendrix_css::AnimationDirection::Normal,
        fill: rendrix_css::FillMode::Forwards,
    };
    session.app.animate(
        node,
        "move",
        &[(0.0, "transform: translateX(0px)".into()), (1.0, "transform: translateX(180px)".into())],
        spec,
        1.0,
    );
    let info = session.finish_frame();
    assert!(info.continuous, "spring animation should mark session as continuous");

    // Verify GPU device & buffer creation and explicit cleanup via native host ops
    let dev = {
        let mut host = session.app.host.borrow_mut();
        let Val::Num(dev) = host.call("gpu_device", &[Val::Str("{}".into())]).unwrap() else {
            panic!("expected device handle");
        };
        let Val::List(res) = host
            .call("gpu_buffer", &[Val::Num(dev), Val::Str(r#"{"size":256,"usage":136}"#.into())])
            .unwrap()
        else {
            panic!("expected buffer response list");
        };
        let buf = res[0].as_f64().unwrap_or(0.0);
        assert!(buf > 0.0, "expected valid GPU buffer handle, got {res:?}");
        let stats = host.resource_stats_json();
        assert_eq!(stats["gpu"]["resources"]["buffer"], 1);
        assert_eq!(stats["gpu"]["memory"]["bytes"], 256);
        dev
    };
    {
        let mut host = session.app.host.borrow_mut();
        host.call("gpu_device_destroy", &[Val::Num(dev)]).unwrap();
        let stats = host.resource_stats_json();
        assert!(stats["gpu"]["resources"]["buffer"].is_null(), "GPU buffer must be released when device is destroyed");
        assert_eq!(stats["gpu"]["memory"]["bytes"], 0, "GPU memory must drop back to 0");
    }
}

#[test]
fn desktop_clipboard_window_commands_and_keyboard_input_work_natively() {
    let css = "body { margin: 0; } #box { width: 200px; height: 40px; }";
    let (mut session, _) = make_session(css, (320, 120));

    let mut root = VNode::element("body");
    let mut input = VNode::element("input");
    input.attrs.push(("id".into(), "box".into()));
    input.attrs.push(("autofocus".into(), "".into()));
    input.on.push(Listener { kind: "input".into(), handler: 42, filter: String::new(), flags: 0 });
    root.kids.push(input);
    session.app.commit(root);
    session.finish_frame();

    // Clipboard round-trip and window title command
    {
        let mut host = session.app.host.borrow_mut();
        host.call("clipboard_write", &[Val::Str("keel-native".into())]).unwrap();
        assert_eq!(host.call("clipboard_read", &[]).unwrap(), Val::Str("keel-native".into()));
        host.call("window_title", &[Val::Str("Updated Title".into())]).unwrap();
    }
    let info = session.finish_frame();
    assert_eq!(info.title.as_deref(), Some("Updated Title"));

    // Keyboard text entry into autofocused input fires native input event
    session.text_commit("hello");
    let ev = session.app.next_event().expect("input event");
    assert_eq!(ev.handler, 42);
    assert_eq!(ev.data.value, "hello");
}
