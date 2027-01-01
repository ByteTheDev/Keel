//! Render 3D scene descriptions to PNG files, without a window:
//!
//! ```sh
//! cargo run -p rendrix-gfx --example scene_shot -- OUT_DIR 1280x720 SCENE.json...
//! ```
//!
//! A scene with a `time` shows that moment. Prints how long a repeated frame takes.

use rendrix_css::Color;
use rendrix_gfx::{DisplayList, GpuContext, Item, Renderer, Scene3DItem, TextSystem};
use std::{path::Path, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, size, files @ ..] = args.as_slice() else { return Err("usage: scene_shot OUT_DIR WIDTHxHEIGHT SCENE.json...".into()) };
    let (w, h) = size.split_once('x').ok_or("the size must look like 1280x720")?;
    let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
    std::fs::create_dir_all(out)?;
    let ctx = GpuContext::headless()?;
    let mut renderer = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut text = TextSystem::new();
    for (i, file) in files.iter().enumerate() {
        let id = i as u64 + 1;
        let mut list = DisplayList::new(w as f32, h as f32, Color::from_u8(0, 0, 0, 1.0));
        list.scenes_mut().upsert_json(id, &std::fs::read_to_string(file)?).map_err(|e| format!("{file}: {e}"))?;
        list.push(Item::Scene3D(Scene3DItem { scene_id: id, rect: [0.0, 0.0, w as f32, h as f32] }));
        // The first frames compile pipelines and wake the GPU.
        let mut pixels = Vec::new();
        for _ in 0..15 {
            pixels = renderer.render_to_rgba(&list, &mut text, (w, h), 1.0);
        }
        let start = Instant::now();
        for _ in 0..20 {
            renderer.render_to_rgba(&list, &mut text, (w, h), 1.0);
        }
        let name = Path::new(file).file_stem().unwrap_or_default().to_string_lossy();
        let path = Path::new(out).join(format!("{name}.png"));
        image::save_buffer(&path, &pixels, w, h, image::ColorType::Rgba8)?;
        println!("{} ({} draws, {:.1} ms per frame with readback)", path.display(), renderer.last_3d_draws, start.elapsed().as_secs_f64() * 50.0);
    }
    Ok(())
}
