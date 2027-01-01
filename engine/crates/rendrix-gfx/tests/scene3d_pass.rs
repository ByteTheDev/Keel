//! GPU tests for the forward 3D pass: instancing draw counts, shadow maps and PBR response.
//! They skip when no adapter is available, like the other renderer tests.

use rendrix_css::Color;
use rendrix_gfx::{DisplayList, GpuContext, Item, Renderer, Scene3DItem, TextSystem};

const W: u32 = 256;
const H: u32 = 256;

fn render(desc: &str, w: u32, h: u32) -> Option<(Vec<u8>, usize, usize)> {
    let ctx = GpuContext::headless().ok()?;
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let id = 1;
    let mut list = DisplayList::new(w as f32, h as f32, Color::from_u8(18, 18, 22, 1.0));
    list.scenes_mut().upsert_json(id, desc).expect("scene desc");
    list.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, w as f32, h as f32] }));
    let mut text = TextSystem::new();
    let rgba = r.render_to_rgba(&list, &mut text, (w, h), 1.0);
    Some((rgba, r.last_3d_draws, r.last_3d_instances))
}

fn px(img: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2], img[i + 3]]
}

fn luma(p: [u8; 4]) -> f64 {
    0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64
}

fn region_mean(img: &[u8], w: u32, cx: u32, cy: u32, radius: u32) -> f64 {
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in cy.saturating_sub(radius)..=(cy + radius).min(H - 1) {
        for x in cx.saturating_sub(radius)..=(cx + radius).min(W - 1) {
            sum += luma(px(img, w, x, y));
            n += 1.0;
        }
    }
    sum / n
}

/// A floor plane and a floating box; the camera looks down at both from +Z.
fn floor_and_box(light: &str, shadows: bool) -> String {
    format!(
        r#"{{
        "camera": {{ "fovY": 45, "near": 0.1, "far": 60, "position": [0, 3.2, 6], "lookAt": [0, 0.6, 0] }},
        "shadows": {shadows},
        "meshes": [
            {{ "geo": {{ "kind": "plane" }}, "material": {{ "color": [0.62, 0.62, 0.66, 1], "rough": 0.9 }},
               "transform": {{ "rotEulerDeg": [-90, 0, 0], "scale": [7, 7, 1] }} }},
            {{ "geo": {{ "kind": "box" }}, "material": {{ "color": [0.85, 0.25, 0.2, 1], "rough": 0.6 }},
               "transform": {{ "pos": [0, 1.35, 0], "rotEulerDeg": [0, 25, 0] }} }}
        ],
        "lights": [ {light} ]
    }}"#
    )
}

#[test]
fn instancing_draws_many_copies_in_one_call() {
    let mut instances = Vec::new();
    for i in 0..200 {
        let angle = i as f32 * 0.31;
        instances.push(format!(r#"{{ "pos": [{}, {}, 0], "rotEulerDeg": [0, 0, {}], "scale": [0.12, 0.12, 0.12] }}"#, (i % 20) as f32 * 0.3 - 3.0, (i / 20) as f32 * 0.3 - 1.5, angle));
    }
    let instanced = format!(
        r#"{{ "camera": {{ "position": [0, 0, 7] }},
             "meshes": [ {{ "geo": {{ "kind": "box" }}, "material": {{ "color": [0.9, 0.7, 0.3, 1] }}, "instances": [{}] }} ],
             "lights": [ {{ "kind": "dir", "dir": [0.3, -0.5, -0.8], "intensity": 1.0 }}, {{ "kind": "ambient", "intensity": 0.4 }} ] }}"#,
        instances.join(",")
    );
    let Some((img, draws, count)) = render(&instanced, W, H) else { eprintln!("no GPU adapter, skipping"); return };
    assert_eq!(draws, 1, "one geometry with 200 instances must be one draw call");
    assert_eq!(count, 200);

    // The same 200 copies as separate meshes: the draw count scales with the mesh count.
    let mut meshes = Vec::new();
    for (i, _) in instances.iter().enumerate() {
        meshes.push(format!(
            r#"{{ "geo": {{ "kind": "box" }}, "material": {{ "color": [0.9, 0.7, 0.3, 1] }},
                 "transform": {{ "pos": [{}, {}, 0], "rotEulerDeg": [0, 0, {}], "scale": [0.12, 0.12, 0.12] }} }}"#,
            (i % 20) as f32 * 0.3 - 3.0,
            (i / 20) as f32 * 0.3 - 1.5,
            i as f32 * 0.31
        ));
    }
    let separate = format!(
        r#"{{ "camera": {{ "position": [0, 0, 7] }},
             "meshes": [{}],
             "lights": [ {{ "kind": "dir", "dir": [0.3, -0.5, -0.8], "intensity": 1.0 }}, {{ "kind": "ambient", "intensity": 0.4 }} ] }}"#,
        meshes.join(",")
    );
    let Some((img2, draws2, count2)) = render(&separate, W, H) else { return };
    assert_eq!(draws2, 200, "separate meshes are 200 draw calls");
    assert_eq!(count2, 200);
    // Same geometry, same transforms, same picture: instancing changed the cost, not the output.
    let diff: f64 = img.chunks_exact(4).zip(img2.chunks_exact(4)).map(|(a, b)| (a[0] as f64 - b[0] as f64).abs()).sum::<f64>() / img.chunks_exact(4).count() as f64;
    assert!(diff < 3.0, "instanced and separate copies should render the same picture (mean |Δr| {diff})");
}

#[test]
fn a_directional_shadow_exists_and_moves_with_the_light() {
    let overhead = r#"{ "kind": "dir", "dir": [0.15, -1, 0.1], "intensity": 1.0 }"#;
    let Some((lit_img, _, _)) = render(&floor_and_box(overhead, false), W, H) else {
        eprintln!("no GPU adapter, skipping");
        return;
    };
    let Some((shadow_img, _, _)) = render(&floor_and_box(overhead, true), W, H) else { return };

    // The box centre projects to (128, 94) and the floor beneath it to (128, 153); the
    // near-vertical light puts the shadow a few pixels right of that.
    let under_lit = region_mean(&lit_img, W, 134, 156, 5);
    let under_shadow = region_mean(&shadow_img, W, 134, 156, 5);
    let far_lit = region_mean(&lit_img, W, 40, 195, 6);
    let far_shadow = region_mean(&shadow_img, W, 40, 195, 6);
    assert!(under_shadow < under_lit * 0.82, "no shadow under the box: lit {under_lit:.1}, shadowed {under_shadow:.1}");
    assert!((far_shadow - far_lit).abs() < 6.0, "the floor away from the box must not darken: {far_lit:.1} → {far_shadow:.1}");

    // Swing the light to the side: the same floor point is no longer in shadow.
    let sideways = r#"{ "kind": "dir", "dir": [0.95, -0.35, 0.1], "intensity": 1.0 }"#;
    let Some((moved_img, _, _)) = render(&floor_and_box(sideways, true), W, H) else { return };
    let under_moved = region_mean(&moved_img, W, 134, 156, 5);
    assert!(
        under_moved > under_shadow + 8.0,
        "moving the light must move the shadow: under-box {under_shadow:.1} → {under_moved:.1}"
    );
}

#[test]
fn a_point_light_casts_a_cube_shadow() {
    let point = r#"{ "kind": "point", "pos": [0.1, 4.5, 0.2], "color": [1, 1, 1], "intensity": 1.4, "range": 30.0 },
                  { "kind": "dir", "dir": [0.2, -1, 0.1], "intensity": 0.0 },
                  { "kind": "ambient", "color": [0.5, 0.5, 0.55], "intensity": 0.2 }"#;
    let Some((lit_img, _, _)) = render(&floor_and_box(point, false), W, H) else {
        eprintln!("no GPU adapter, skipping");
        return;
    };
    let Some((shadow_img, _, _)) = render(&floor_and_box(point, true), W, H) else { return };
    let under_lit = region_mean(&lit_img, W, 133, 156, 5);
    let under_shadow = region_mean(&shadow_img, W, 133, 156, 5);
    assert!(under_shadow < under_lit * 0.9, "a point light must darken the floor under the box: {under_lit:.1} → {under_shadow:.1}");
}

#[test]
fn metal_is_shaded_by_the_environment_instead_of_reading_black() {
    let sphere = |metal: f32, rough: f32| {
        format!(
            r#"{{ "camera": {{ "position": [0, 0, 3] }},
                 "meshes": [ {{ "geo": {{ "kind": "sphere" }}, "material": {{ "color": [0.95, 0.72, 0.35, 1], "metal": {metal}, "rough": {rough} }} }} ],
                 "lights": [ {{ "kind": "dir", "dir": [0.4, -0.8, -0.45], "intensity": 1.6 }},
                             {{ "kind": "ambient", "color": [0.55, 0.55, 0.6], "intensity": 0.55 }} ] }}"#
        )
    };
    let Some((metal_img, _, _)) = render(&sphere(1.0, 0.2), W, H) else {
        eprintln!("no GPU adapter, skipping");
        return;
    };
    // The sphere fills the middle of the frame. A metal with an environment term is bright and
    // tinted; the old Lambert path left it near black. Judge the sphere as a whole: the specular
    // highlight itself is close to white by design.
    let (mut r, mut g, mut b, mut n) = (0f64, 0f64, 0f64, 0f64);
    for y in 100..158 {
        for x in 100..158 {
            let p = px(&metal_img, W, x, y);
            if luma(p) < 25.0 {
                continue;
            }
            r += p[0] as f64;
            g += p[1] as f64;
            b += p[2] as f64;
            n += 1.0;
        }
    }
    assert!(n > 200.0, "the metal sphere is barely visible");
    let (r, g, b) = (r / n, g / n, b / n);
    assert!((r + g + b) / 3.0 > 40.0, "metal reads black: mean {:?}", (r, g, b));
    assert!(r > b + 5.0 && g > b, "metal should be tinted by its base colour: mean {:?}", (r, g, b));

    // Rougher metal spreads the highlight: the peak is dimmer than a mirror-like surface's.
    let Some((smooth_img, _, _)) = render(&sphere(1.0, 0.06), W, H) else { return };
    let Some((rough_img, _, _)) = render(&sphere(1.0, 0.95), W, H) else { return };
    let peak = |img: &[u8]| {
        img.chunks_exact(4)
            .map(|p| luma([p[0], p[1], p[2], 255]))
            .fold(0.0f64, f64::max)
    };
    assert!(peak(&smooth_img) > peak(&rough_img) * 1.15, "a rough surface must have a wider dimmer highlight: smooth {:.1}, rough {:.1}", peak(&smooth_img), peak(&rough_img));
}

#[test]
fn hdr_bloom_adds_a_halo_around_bright_emissive_meshes() {
    let scene = |bloom: bool| {
        format!(
            r#"{{
            "camera": {{ "fovY": 45, "position": [0, 0, 5], "lookAt": [0, 0, 0] }},
            "background": [0.02, 0.02, 0.04, 1],
            "post": {{ "toneMapping": "aces", "exposure": 1.0, "bloom": {{ "enabled": {bloom}, "threshold": 0.9, "intensity": 0.9, "radius": 1.4 }} }},
            "meshes": [
                {{ "geo": {{ "kind": "icosphere" }},
                   "material": {{ "color": [0.1, 0.1, 0.1, 1], "emissive": [4.0, 2.0, 0.4], "emissiveIntensity": 1.5 }},
                   "transform": {{ "scale": [0.8, 0.8, 0.8] }} }}
            ]
        }}"#
        )
    };
    let Some((off_img, _, _)) = render(&scene(false), W, H) else { return };
    let Some((on_img, _, _)) = render(&scene(true), W, H) else { return };

    // Sample a ring just outside the sphere silhouette (center is 128,128; radius ~30px).
    let halo_off = region_mean(&off_img, W, 166, 128, 4);
    let halo_on = region_mean(&on_img, W, 166, 128, 4);
    assert!(halo_on > halo_off + 12.0, "bloom must brighten the halo outside the emissive mesh: off {halo_off:.1} -> on {halo_on:.1}");
}

#[test]
fn procedural_skybox_ibl_fog_spot_light_and_new_primitives_render() {
    let desc = r#"{
        "camera": { "fovY": 55, "position": [0, 1.8, 6.0], "lookAt": [0, 1.4, 0] },
        "environment": "sunset",
        "shadows": { "enabled": true, "mapSize": 1024, "radius": 1.8 },
        "fog": { "mode": "exp2", "color": [0.92, 0.5, 0.28], "density": 0.025 },
        "post": { "toneMapping": "agx", "exposure": 1.05, "msaa": 4, "bloom": { "enabled": true, "threshold": 1.0, "intensity": 0.4 }, "vignette": 0.2 },
        "lights": [
            { "kind": "dir", "dir": [-0.5, -0.7, -0.5], "color": [1.0, 0.8, 0.6], "intensity": 1.8 },
            { "kind": "spot", "pos": [0, 4, 2], "dir": [0, -1, -0.5], "color": [0.4, 0.8, 1.0], "intensity": 3.0, "range": 14, "innerConeDeg": 15, "outerConeDeg": 32 }
        ],
        "meshes": [
            { "geo": { "kind": "plane" }, "material": { "color": [0.5, 0.52, 0.56, 1], "rough": 0.7 },
              "transform": { "rotEulerDeg": [-90, 0, 0], "scale": [18, 18, 1] } },
            { "geo": { "kind": "torus" }, "material": { "color": [1.0, 0.82, 0.42, 1], "metal": 1.0, "rough": 0.14 },
              "transform": { "pos": [-1.4, 0.8, 0], "rotEulerDeg": [35, 20, 0] } },
            { "geo": { "kind": "capsule" }, "material": { "color": [0.85, 0.12, 0.15, 1], "clearcoat": 1.0, "clearcoatRoughness": 0.05, "rough": 0.25 },
              "transform": { "pos": [0, 0.8, 0] } },
            { "geo": { "kind": "cylinder" }, "material": { "color": [0.9, 0.92, 0.96, 1], "metal": 1.0, "rough": 0.08 },
              "transform": { "pos": [1.5, 0.5, 0] } },
            { "geo": { "kind": "cone" }, "material": { "color": [0.2, 0.75, 0.55, 1], "rough": 0.3 },
              "transform": { "pos": [0, 0.5, -2.0] } }
        ]
    }"#;
    let Some((img, draws, insts)) = render(desc, W, H) else { return };
    assert_eq!(draws, 5);
    assert_eq!(insts, 5);
    // Sunset sky transitions smoothly from cooler dusk upper sky to warm golden-orange horizon.
    let sky_top = px(&img, W, 128, 12);
    let horizon = px(&img, W, 20, 118);
    assert_eq!(sky_top[3], 255);
    assert!(horizon[0] > horizon[2] + 20, "sunset horizon should be warm orange: {horizon:?}");
    assert!(
        (horizon[0] as i32 - horizon[2] as i32) > (sky_top[0] as i32 - sky_top[2] as i32) + 15,
        "sunset sky must cool from horizon {horizon:?} toward zenith {sky_top:?}"
    );
}

#[test]
fn normal_map_perturbs_surface_shading() {
    let ctx = match GpuContext::headless() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut text = TextSystem::new();
    // Create a slanted normal map pointing right (+X -> R=245, G=128, B=180) vs flat (128,128,255).
    let tilted = vec![245u8, 128, 180, 255].repeat(16);
    let render_with = |r: &mut Renderer, text: &mut TextSystem, use_normal: bool| {
        let mut list = DisplayList::new(128.0, 128.0, Color::BLACK);
        list.scenes_mut().set_scene_texture(5, tilted.clone(), 4, 4).unwrap();
        let nm = if use_normal { r#","normalMap":5,"normalScale":1.5"# } else { "" };
        list.scenes_mut().upsert_json(
            1,
            &format!(
                r#"{{
                "camera": {{ "position": [0, 0, 2.5], "lookAt": [0, 0, 0] }},
                "lights": [
                    {{ "kind": "dir", "dir": [-1, 0, -0.2], "color": [1, 1, 1], "intensity": 1.2 }},
                    {{ "kind": "ambient", "color": [0.05, 0.05, 0.05], "intensity": 1.0 }}
                ],
                "meshes": [{{ "geo": {{ "kind": "plane" }},
                              "material": {{ "color": [0.8, 0.8, 0.8, 1], "rough": 0.9 {nm} }},
                              "transform": {{ "scale": [3, 3, 1] }} }}]
            }}"#
            ),
        ).unwrap();
        list.push(Item::Scene3D(Scene3DItem { scene_id: 1, rect: [0.0, 0.0, 128.0, 128.0] }));
        r.render_to_rgba(&list, text, (128, 128), 1.0)
    };
    let flat = render_with(&mut r, &mut text, false);
    let mapped = render_with(&mut r, &mut text, true);
    let l_flat = luma(px(&flat, 128, 64, 64));
    let l_map = luma(px(&mapped, 128, 64, 64));
    assert!(l_map > l_flat + 20.0, "tilted normal facing light must brighten plane: flat {l_flat:.1} -> mapped {l_map:.1}");
}

#[test]
fn csm_cascades_and_spot_light_cast_shadows() {
    // 3-cascade CSM directional shadow
    let csm_scene = |enabled: bool| {
        format!(
            r#"{{
            "camera": {{ "fovY": 45, "near": 0.1, "far": 60, "position": [0, 3.2, 6], "lookAt": [0, 0.6, 0] }},
            "shadows": {{ "enabled": {enabled}, "cascades": 3, "mapSize": 1024, "radius": 1.2 }},
            "meshes": [
                {{ "geo": {{ "kind": "plane" }}, "material": {{ "color": [0.65, 0.65, 0.68, 1], "rough": 0.9 }},
                   "transform": {{ "rotEulerDeg": [-90, 0, 0], "scale": [12, 12, 1] }} }},
                {{ "geo": {{ "kind": "box" }}, "material": {{ "color": [0.85, 0.25, 0.2, 1], "rough": 0.6 }},
                   "transform": {{ "pos": [0, 1.35, 0], "rotEulerDeg": [0, 25, 0] }} }}
            ],
            "lights": [ {{ "kind": "dir", "dir": [0.15, -1, 0.1], "intensity": 1.2 }}, {{ "kind": "ambient", "intensity": 0.15 }} ]
        }}"#
        )
    };
    let Some((lit_img, _, _)) = render(&csm_scene(false), W, H) else { return };
    let Some((csm_img, _, _)) = render(&csm_scene(true), W, H) else { return };
    let under_lit = region_mean(&lit_img, W, 134, 156, 5);
    let under_csm = region_mean(&csm_img, W, 134, 156, 5);
    assert!(under_csm < under_lit * 0.82, "3-cascade CSM must darken under the box: lit {under_lit:.1} -> csm {under_csm:.1}");

    // Spot-light perspective shadow
    let spot_scene = |spot_shadow: bool| {
        format!(
            r#"{{
            "camera": {{ "fovY": 45, "near": 0.1, "far": 60, "position": [0, 3.2, 6], "lookAt": [0, 0.6, 0] }},
            "shadows": {{ "enabled": {spot_shadow}, "spot": true, "mapSize": 1024, "radius": 1.0 }},
            "meshes": [
                {{ "geo": {{ "kind": "plane" }}, "material": {{ "color": [0.7, 0.7, 0.72, 1], "rough": 0.9 }},
                   "transform": {{ "rotEulerDeg": [-90, 0, 0], "scale": [10, 10, 1] }} }},
                {{ "geo": {{ "kind": "box" }}, "material": {{ "color": [0.85, 0.25, 0.2, 1], "rough": 0.6 }},
                   "transform": {{ "pos": [0, 1.35, 0] }} }}
            ],
            "lights": [
                {{ "kind": "spot", "pos": [0.2, 5.0, 0.3], "dir": [0, -1, 0], "color": [1, 1, 1], "intensity": 3.0, "range": 20, "innerConeDeg": 20, "outerConeDeg": 45 }},
                {{ "kind": "ambient", "intensity": 0.1 }}
            ]
        }}"#
        )
    };
    let Some((spot_lit, _, _)) = render(&spot_scene(false), W, H) else { return };
    let Some((spot_shd, _, _)) = render(&spot_scene(true), W, H) else { return };
    let s_lit = region_mean(&spot_lit, W, 130, 156, 5);
    let s_shd = region_mean(&spot_shd, W, 130, 156, 5);
    assert!(s_shd < s_lit * 0.85, "spot shadow must darken under the box: lit {s_lit:.1} -> shadow {s_shd:.1}");
}

#[test]
fn real_rgbe_hdri_cubemap_lights_metal_and_skybox() {
    let ctx = match GpuContext::headless() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut text = TextSystem::new();

    // Synthesize a valid Radiance RGBE .hdr panorama (bright orange-gold upper half, deep blue lower half).
    let (ew, eh) = (32u32, 16u32);
    let mut hdr = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {eh} +X {ew}\n").into_bytes();
    for y in 0..eh {
        for _x in 0..ew {
            if y < eh / 2 {
                // Bright warm HDR gold (exp=130 -> *4)
                hdr.extend_from_slice(&[240, 150, 40, 130]);
            } else {
                // Cool blue lower hemisphere
                hdr.extend_from_slice(&[30, 80, 220, 128]);
            }
        }
    }

    let mut list = DisplayList::new(128.0, 128.0, Color::BLACK);
    list.scenes_mut().set_hdri(7, &hdr).expect("HDRI upload");
    list.scenes_mut()
        .upsert_json(
            1,
            r#"{
                "camera": { "fovY": 50, "position": [0, 0.2, 3.2], "lookAt": [0, 0.2, 0] },
                "environment": { "hdriId": 7, "intensity": 1.4, "skybox": true },
                "lights": [ { "kind": "ambient", "intensity": 0.0 } ],
                "meshes": [
                    { "geo": { "kind": "sphere" }, "material": { "color": [1, 1, 1, 1], "metal": 1.0, "rough": 0.08 } }
                ]
            }"#,
        )
        .unwrap();
    list.push(Item::Scene3D(Scene3DItem { scene_id: 1, rect: [0.0, 0.0, 128.0, 128.0] }));
    let img = r.render_to_rgba(&list, &mut text, (128, 128), 1.0);

    // Top skybox pixel must be warm golden-orange from the real HDRI.
    let sky = px(&img, 128, 64, 8);
    assert!(sky[0] as i32 > sky[2] as i32 + 20 && sky[0] > 180, "HDRI skybox upper hemisphere must be warm gold: {sky:?}");
    // Reflective chrome sphere upper-center must reflect the warm HDRI radiance (not black!).
    let sphere_top = px(&img, 128, 64, 52);
    assert!(sphere_top[0] > 100 && sphere_top[0] as i32 > sphere_top[2] as i32 + 15, "chrome sphere must reflect HDRI gold: {sphere_top:?}");
}

#[test]
fn ssao_darkens_floor_box_crevice() {
    let make = |ssao: bool| {
        format!(
            r#"{{
            "camera": {{ "fovY": 45, "near": 0.1, "far": 40, "position": [0, 1.8, 4.2], "lookAt": [0, 0.4, 0] }},
            "shadows": false,
            "environment": "none",
            "post": {{ "toneMapping": "none", "srgb": false, "ssao": {{ "enabled": {ssao}, "radius": 0.75, "intensity": 2.2, "bias": 0.02 }} }},
            "lights": [ {{ "kind": "ambient", "color": [1, 1, 1], "intensity": 0.85 }} ],
            "meshes": [
                {{ "geo": {{ "kind": "plane" }}, "material": {{ "color": [0.9, 0.9, 0.9, 1], "rough": 1.0 }},
                   "transform": {{ "rotEulerDeg": [-90, 0, 0], "scale": [12, 12, 1] }} }},
                {{ "geo": {{ "kind": "box" }}, "material": {{ "color": [0.9, 0.9, 0.9, 1], "rough": 1.0 }},
                   "transform": {{ "pos": [0, 0.5, 0], "scale": [1.5, 1.0, 1.5] }} }}
            ]
        }}"#
        )
    };
    let Some((off_img, _, _)) = render(&make(false), W, H) else { return };
    let Some((on_img, _, _)) = render(&make(true), W, H) else { return };

    // Compare total luminance across the floor/box contact band: SSAO must darken crevices.
    let mut diff_sum = 0.0;
    let mut darkened = 0usize;
    for y in 120..190 {
        for x in 60..196 {
            let l0 = luma(px(&off_img, W, x, y));
            let l1 = luma(px(&on_img, W, x, y));
            if l0 - l1 > 6.0 {
                darkened += 1;
                diff_sum += l0 - l1;
            }
        }
    }
    assert!(darkened > 80 && diff_sum > 1000.0, "SSAO must darken contact crevices: darkened={darkened}, diff_sum={diff_sum:.1}");
}

#[test]
fn glass_transmission_refracts_background_through_sphere() {
    let make = |transmission: f32| {
        format!(
            r#"{{
            "camera": {{ "fovY": 45, "position": [0, 0, 4.2], "lookAt": [0, 0, 0] }},
            "environment": "none",
            "post": {{ "toneMapping": "aces", "exposure": 1.0 }},
            "lights": [ {{ "kind": "ambient", "intensity": 0.1 }} ],
            "meshes": [
                {{ "geo": {{ "kind": "plane" }}, "material": {{ "color": [0.1, 0.95, 0.3, 1], "emissive": [0.1, 1.8, 0.4], "unlit": true }},
                   "transform": {{ "pos": [0, 0, -2.0], "scale": [8, 8, 1] }} }},
                {{ "geo": {{ "kind": "sphere" }}, "material": {{ "color": [0.95, 0.98, 1.0, 1], "rough": 0.04, "metal": 0.0, "transmission": {transmission}, "ior": 1.5, "thickness": 1.2 }},
                   "transform": {{ "pos": [0, 0, 0.4], "scale": [1.2, 1.2, 1.2] }} }}
            ]
        }}"#
        )
    };
    let Some((opaque_img, _, _)) = render(&make(0.0), W, H) else { return };
    let Some((glass_img, _, _)) = render(&make(0.95), W, H) else { return };

    let center_opaque = px(&opaque_img, W, 128, 128);
    let center_glass = px(&glass_img, W, 128, 128);
    // Opaque white sphere is neutral gray; transmissive glass sphere transmits vivid green backdrop!
    let opaque_g_excess = center_opaque[1] as i32 - center_opaque[0] as i32;
    let glass_g_excess = center_glass[1] as i32 - center_glass[0] as i32;
    assert!(
        opaque_g_excess.abs() < 15 && glass_g_excess > 120,
        "transmissive glass sphere must transmit bright green backdrop: opaque={center_opaque:?}, glass={center_glass:?}"
    );
}

#[test]
fn custom_wgsl_material_shader_renders_with_uniforms_and_time() {
    let ctx = match GpuContext::headless() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut text = TextSystem::new();
    let mut list = DisplayList::new(128.0, 128.0, Color::BLACK);
    list.scenes_mut()
        .register_shader(
            42,
            r#"
            fn fs_custom(in: VSOut, front_facing: bool) -> vec4<f32> {
                _ = front_facing;
                let pulse = 0.5 + 0.5 * sin(frame.cam_pos.w);
                return vec4<f32>(mesh.user_u[0].r * pulse, mesh.user_u[0].g, mesh.user_u[0].b, 1.0);
            }
            "#
            .into(),
        )
        .unwrap();
    list.scenes_mut()
        .upsert_json(
            1,
            r#"{
                "camera": { "fovY": 45, "position": [0, 0, 3.0], "lookAt": [0, 0, 0] },
                "post": { "toneMapping": "none", "srgb": false },
                "meshes": [
                    { "geo": { "kind": "box" },
                      "material": { "color": [1, 1, 1, 1], "shaderId": 42, "shaderUniforms": [[1.0, 0.2, 0.9, 1.0]] },
                      "transform": { "scale": [1.5, 1.5, 1.5] } }
                ]
            }"#,
        )
        .unwrap();
    // Set time = PI/2 so sin(t) = 1.0 -> pulse = 1.0 -> RGB = (1.0, 0.2, 0.9).
    list.scenes_mut().set_time(1, std::f32::consts::FRAC_PI_2).unwrap();
    list.push(Item::Scene3D(Scene3DItem { scene_id: 1, rect: [0.0, 0.0, 128.0, 128.0] }));
    let img = r.render_to_rgba(&list, &mut text, (128, 128), 1.0);
    let c = px(&img, 128, 64, 64);
    assert!(c[0] > 230 && c[1] < 70 && c[2] > 200, "custom WGSL shader must output magenta-purple from user_u & time: {c:?}");
}

#[test]
fn hierarchy_skeletal_skinning_morph_targets_and_animations_deform_on_gpu() {
    let ctx = match GpuContext::headless() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut text = TextSystem::new();

    // 1. Parent/child hierarchy + animation clip translating the root bone + skinned quad + morph target!
    let desc = r#"{
        "camera": { "fovY": 45, "position": [0, 0, 5.0], "lookAt": [0, 0, 0] },
        "background": [0, 0, 0, 1],
        "post": { "toneMapping": "none", "srgb": false },
        "lights": [ { "kind": "ambient", "color": [1, 1, 1], "intensity": 1.0 } ],
        "meshes": [
            { "name": "root_bone", "geo": { "kind": "empty" }, "transform": { "pos": [-1.2, 0, 0] } },
            { "name": "skinned_quad", "skin": 0,
              "geo": {
                "kind": "tris",
                "verts": [-0.5, -0.5, 0.0,  0.5, -0.5, 0.0,  0.5, 0.5, 0.0,  -0.5, 0.5, 0.0],
                "normals": [0,0,1, 0,0,1, 0,0,1, 0,0,1],
                "uvs": [0,0, 1,0, 1,1, 0,1],
                "joints": [0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,0],
                "weights": [1,0,0,0, 1,0,0,0, 1,0,0,0, 1,0,0,0],
                "morphTargets": [ { "deltaPos": [0, 1.2, 0,  0, 1.2, 0,  0, 1.2, 0,  0, 1.2, 0] } ],
                "indices": [0, 1, 2, 0, 2, 3]
              },
              "material": { "color": [0.2, 0.9, 1.0, 1], "unlit": true, "cull": "none" }
            }
        ],
        "skins": [ { "joints": [0] } ],
        "animations": [
            { "name": "slide",
              "channels": [
                { "targetMesh": 0, "path": "translation", "times": [0.0, 1.0], "values": [-1.2, 0.0, 0.0,  1.2, 0.0, 0.0] }
              ]
            }
        ]
    }"#;

    let mut list = DisplayList::new(128.0, 128.0, Color::BLACK);
    list.scenes_mut().upsert_json(1, desc).unwrap();
    list.push(Item::Scene3D(Scene3DItem { scene_id: 1, rect: [0.0, 0.0, 128.0, 128.0] }));

    // At t = 0: bone is at x = -1.2 (left side of viewport).
    let img0 = r.render_to_rgba(&list, &mut text, (128, 128), 1.0);
    assert!(px(&img0, 128, 30, 64)[2] > 180, "at t=0 skinned quad should be on the left: {:?}", px(&img0, 128, 30, 64));
    assert!(px(&img0, 128, 98, 64)[2] < 30, "at t=0 right side should be empty");

    // Play animation & step dt = 1.0s -> bone moves to x = +1.2 (right side of viewport)!
    list.scenes_mut().play_animation(1, "slide", false, 1.0).unwrap();
    list.scenes_mut().step_animations(1, 1.0).unwrap();
    let img1 = r.render_to_rgba(&list, &mut text, (128, 128), 1.0);
    assert!(px(&img1, 128, 98, 64)[2] > 180, "after animation step skinned quad should move to right: {:?}", px(&img1, 128, 98, 64));
    assert!(px(&img1, 128, 30, 64)[2] < 30, "after animation step left side should be empty");

    // Apply morph target weight = 1.0 -> shifts quad UP (+1.2 in Y, upper right)!
    list.scenes_mut().set_morph_weights(1, 1, vec![1.0]).unwrap();
    let img2 = r.render_to_rgba(&list, &mut text, (128, 128), 1.0);
    assert!(px(&img2, 128, 98, 28)[2] > 180, "after morph weight=1 quad should shift upward: {:?}", px(&img2, 128, 98, 28));
    assert!(px(&img2, 128, 98, 64)[2] < 30, "after morph weight=1 middle-right should be empty");
}

#[test]
fn procedural_geometries_aces_studio_ibl_and_raycast_picking_work() {
    let desc = r#"{
        "camera": { "fovY": 40, "position": [0, 0, 5.2], "lookAt": [0, 0, 0] },
        "background": [0.02, 0.03, 0.06, 1],
        "environment": "studio",
        "envIntensity": 1.2,
        "tonemap": "aces",
        "meshes": [
            {
                "name": "hero-knot",
                "geo": { "kind": "torusKnot", "radius": 0.9, "tube": 0.25, "p": 2, "q": 3 },
                "material": { "color": [0.85, 0.9, 0.98, 1], "metal": 0.92, "rough": 0.14, "clearcoat": 1.0, "clearcoatRoughness": 0.05, "rimColor": [0.3, 0.8, 1.0], "rimPower": 2.5 },
                "transform": { "pos": [0, 0, 0], "rotEulerDeg": [20, 30, 0], "scale": 1 }
            }
        ],
        "lights": [ { "kind": "dir", "dir": [0.5, 0.8, 0.6], "intensity": 1.4 } ]
    }"#;
    let scene = rendrix_gfx::scene3d::Scene::from_json(desc).expect("parse torusKnot ACES scene");
    // Ray through the knot strand (the dead center is the torus knot's open hole).
    let hit = (0..11)
        .filter_map(|i| scene.raycast_screen(0.25 + i as f32 * 0.05, 0.5, W as f32, H as f32).into_iter().next())
        .next()
        .expect("scanline ray hits torusKnot");
    assert_eq!(hit.mesh_index, 0);
    assert_eq!(hit.name.as_deref(), Some("hero-knot"));
    assert!(scene.raycast_screen(0.02, 0.02, W as f32, H as f32).into_iter().next().is_none(), "corner ray misses");

    let Some((img, _, _)) = render(desc, W, H) else {
        eprintln!("no GPU adapter, skipping");
        return;
    };
    let lit_pixels = img.chunks_exact(4).filter(|p| luma([p[0], p[1], p[2], 255]) > 45.0).count();
    assert!(lit_pixels > 2500, "ACES studio IBL torusKnot should render prominently, got {lit_pixels} lit pixels");
}

// ---- Effects ------------------------------------------------------------------------------------

/// Render scenes in one renderer and fail on any GPU validation error.
fn render_all(descs: &[serde_json::Value]) -> Option<Vec<Vec<u8>>> {
    let ctx = GpuContext::headless().ok()?;
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut text = TextSystem::new();
    let mut out = Vec::new();
    for (i, desc) in descs.iter().enumerate() {
        let id = i as u64 + 1;
        let mut list = DisplayList::new(W as f32, H as f32, Color::from_u8(18, 18, 22, 1.0));
        list.scenes_mut().upsert_json(id, &desc.to_string()).expect("scene desc");
        list.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, W as f32, H as f32] }));
        r.device().push_error_scope(wgpu::ErrorFilter::Validation);
        out.push(r.render_to_rgba(&list, &mut text, (W, H), 1.0));
        if let Some(e) = pollster::block_on(r.device().pop_error_scope()) {
            panic!("scene {i}: {e}");
        }
    }
    Some(out)
}

/// Mean difference per channel, 0..255.
fn difference(a: &[u8], b: &[u8]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / a.len() as f64
}

/// A floor, a box and a sphere under a sun, with `change` applied to the description.
fn stage(change: impl FnOnce(&mut serde_json::Value)) -> serde_json::Value {
    let mut scene = serde_json::json!({
        "time": 2.0,
        "camera": { "position": [0, 2, 7], "lookAt": [0, 1, 0], "fovY": 45 },
        "environment": { "preset": "studio", "skybox": true },
        "lights": [{ "kind": "dir", "dir": [-0.5, -1, -0.3], "intensity": 1.5 }],
        "shadows": true,
        "meshes": [
            { "geo": { "kind": "plane" }, "material": { "color": "#777777", "rough": 0.2 }, "transform": { "rotEulerDeg": [-90, 0, 0], "scale": [30, 30, 1] } },
            { "geo": { "kind": "box" }, "material": { "color": "#cc3311", "rough": 0.5 }, "transform": { "pos": [-1.3, 0.8, 0], "scale": 1.5 } },
            { "geo": { "kind": "sphere" }, "material": { "color": "#dddddd", "metal": 0.4, "rough": 0.3 }, "transform": { "pos": [1.3, 1, 0], "scale": 1.8 } }
        ],
        "post": { "toneMapping": "agx" }
    });
    change(&mut scene);
    scene
}

#[test]
fn every_effect_is_valid_and_changes_the_picture() {
    use serde_json::json;
    let sphere = |key: &str, value: serde_json::Value| {
        let key = key.to_string();
        stage(move |s| s["meshes"][2]["material"][key.as_str()] = value)
    };
    let names = [
        "plain", "atmosphere", "cloudy", "aurora", "space", "volumetrics", "particles", "reflection", "wet", "water", "terrain", "iridescence", "sheen", "subsurface", "anisotropy", "dof", "flare", "aberration", "grain", "wide bloom", "resolution",
    ];
    let scenes = [
        stage(|_| {}),
        stage(|s| s["environment"] = json!("atmosphere")),
        stage(|s| s["environment"] = json!("cloudy")),
        stage(|s| s["environment"] = json!("aurora")),
        stage(|s| s["environment"] = json!("space")),
        stage(|s| s["volumetrics"] = json!({ "density": 0.08, "noise": 0.5 })),
        stage(|s| s["particles"] = json!([{ "preset": "snow", "size": 0.05 }, "embers"])),
        stage(|s| s["meshes"][0]["material"]["reflectivity"] = json!(1)),
        stage(|s| s["meshes"][0]["material"]["surface"] = json!("wet")),
        stage(|s| s["meshes"][0] = json!({ "geo": { "kind": "ocean", "size": 200 }, "material": { "color": "#1b6f86", "surface": "water" } })),
        stage(|s| s["meshes"][0] = json!({ "geo": { "kind": "terrain", "size": 60, "height": 6, "segments": 48 }, "material": { "surface": { "kind": "terrain", "snowLine": 2 } } })),
        sphere("iridescence", json!(1)),
        sphere("sheenColor", json!("#ff88aa")),
        sphere("subsurfaceColor", json!("#ff3311")),
        sphere("anisotropy", json!(0.9)),
        stage(|s| s["post"]["dof"] = json!({ "blur": 0.04, "focus": 3 })),
        stage(|s| (s["post"]["lensFlare"], s["post"]["bloom"]) = (json!(2), json!({ "enabled": true, "threshold": 0.2, "intensity": 0 }))),
        stage(|s| s["post"]["chromaticAberration"] = json!(4)),
        stage(|s| s["post"]["grain"] = json!(1)),
        stage(|s| s["post"]["bloom"] = json!({ "enabled": true, "threshold": 0.2, "intensity": 0.6, "levels": 7 })),
        stage(|s| s["post"]["resolution"] = json!(0.4)),
    ];
    let Some(shots) = render_all(&scenes) else { eprintln!("no GPU adapter, skipping"); return };
    for (name, shot) in names.iter().zip(&shots).skip(1) {
        let d = difference(&shots[0], shot);
        assert!(d > 0.02, "{name} changed nothing (difference {d:.4})");
        let mean = shot.iter().map(|v| *v as f64).sum::<f64>() / shot.len() as f64;
        assert!(mean > 66.0 && mean < 254.0, "{name} is black or blown out (mean {mean:.1})");
    }
}

#[test]
fn a_mirror_floor_shows_what_stands_on_it() {
    use serde_json::json;
    let scene = |reflectivity: f64| {
        stage(|s| {
            s["environment"] = json!("none");
            s["shadows"] = json!(false);
            s["meshes"][0]["material"] = json!({ "color": "#ffffff", "metal": 1, "rough": 0.02, "reflectivity": reflectivity });
            s["meshes"][1]["material"] = json!({ "color": "#000000", "emissive": [4, 0, 0] });
        })
    };
    let Some(shots) = render_all(&[scene(0.0), scene(1.0)]) else { eprintln!("no GPU adapter, skipping"); return };
    // Just below the glowing box: grey without reflections, as bright as the box with them.
    let glowing = |img: &[u8]| (182..205).flat_map(|y| (65..95).map(move |x| (x, y))).map(|(x, y)| px(img, W, x, y)).filter(|p| p[0] > 220).count();
    let (without, with) = (glowing(&shots[0]), glowing(&shots[1]));
    assert!(with > without + 100, "{without} bright pixels without reflections, {with} with them");
}

#[test]
fn time_moves_what_has_motion_and_nothing_else() {
    use serde_json::json;
    let at = |time: f64, motion: serde_json::Value| {
        stage(|s| {
            s["time"] = json!(time);
            s["meshes"][1]["motion"] = motion;
        })
    };
    let spin = json!({ "spin": 90, "float": 0.4 });
    let Some(shots) = render_all(&[at(0.0, json!(null)), at(0.6, json!(null)), at(0.0, spin.clone()), at(0.6, spin)]) else { eprintln!("no GPU adapter, skipping"); return };
    assert_eq!(difference(&shots[0], &shots[1]), 0.0);
    assert!(difference(&shots[2], &shots[3]) > 0.3);
}

/// Twenty figures of 16 joints need more than one palette. Each is a small quad at the origin that
/// its last joint moves to a column of its own.
#[test]
fn every_figure_follows_its_own_joints_however_many_there_are() {
    let (mut meshes, mut skins) = (Vec::new(), Vec::new());
    for f in 0..20 {
        let first = meshes.len();
        for j in 0..16 {
            let x = if j == 15 { f as f32 - 9.5 } else { 0.0 };
            meshes.push(serde_json::json!({ "geo": { "kind": "group" }, "transform": { "pos": [x, 0, 0] } }));
        }
        skins.push(serde_json::json!({ "joints": (first..first + 16).collect::<Vec<_>>() }));
        // In two parts, upper and lower, as a figure with two materials is.
        for (low, high) in [(0.0, 2.0), (-2.0, 0.0)] {
            meshes.push(serde_json::json!({
                "skin": f,
                "geo": { "kind": "tris", "verts": [-0.3, low, 0, 0.3, low, 0, 0.3, high, 0, -0.3, high, 0], "indices": [0, 1, 2, 0, 2, 3],
                         "normals": [0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1],
                         "joints": vec![15; 16], "weights": [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0] },
                "material": { "color": [0, 0, 0, 1], "emissive": [0, 0, 1], "unlit": true, "cull": "none" }
            }));
        }
    }
    let desc = serde_json::json!({
        "camera": { "fovY": 90, "near": 0.1, "far": 50, "position": [0, 0, 10], "lookAt": [0, 0, 0] },
        "meshes": meshes, "skins": skins, "lights": []
    });
    let Some((img, ..)) = render(&desc.to_string(), 400, 400) else { return };
    for f in 0..20 {
        let x = (200.0 + (f as f32 - 9.5) * 20.0) as u32;
        for y in [180, 220] {
            assert!(px(&img, 400, x, y)[2] > 120, "figure {f} at {x}, {y}: {:?}", px(&img, 400, x, y));
        }
    }
}
