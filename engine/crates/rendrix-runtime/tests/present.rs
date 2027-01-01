//! The render thread, against a screen that is a texture: what it shows, in which order, and that
//! it neither holds the application up nor outlives it. Tests skip when the machine has no GPU adapter.

mod common;

use common::*;
use rendrix_gfx::{GpuContext, Renderer};
use rendrix_host::{Drawing, VNode};
use rendrix_runtime::present::{Miss, Presenter, Screen};
use rendrix_runtime::Session;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SIZE: (u32, u32) = (200, 120);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// What the test sees of the screen, and how it makes it misbehave.
#[derive(Default)]
struct Control {
    texture: Mutex<Option<wgpu::Texture>>,
    /// Acquiring takes this long, like waiting for the display.
    delay: Mutex<Duration>,
    /// Answers for the next calls to `acquire`.
    misses: Mutex<Vec<Miss>>,
    panic: AtomicUsize,
    presented: AtomicUsize,
    configured: AtomicUsize,
    woken: AtomicUsize,
}

struct TestScreen(Arc<Control>);

impl Screen for TestScreen {
    fn configure(&mut self, device: &wgpu::Device, (width, height): (u32, u32)) {
        self.0.configured.fetch_add(1, SeqCst);
        *self.0.texture.lock().unwrap() = Some(device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }));
    }

    fn acquire(&mut self) -> Result<wgpu::TextureView, Miss> {
        std::thread::sleep(*self.0.delay.lock().unwrap());
        assert!(self.0.panic.load(SeqCst) == 0, "asked to panic");
        if let Some(m) = self.0.misses.lock().unwrap().pop() {
            return Err(m);
        }
        Ok(self.0.texture.lock().unwrap().as_ref().unwrap().create_view(&Default::default()))
    }

    fn present(&mut self) {
        self.0.presented.fetch_add(1, SeqCst);
    }
}

struct Page {
    session: Session,
    presenter: Presenter,
    screen: Arc<Control>,
    ctx: GpuContext,
}

/// The body of the page as markup.
fn markup(html: &str) -> VNode {
    let mut body = el("body", []);
    body.html = Some(html.into());
    body
}

fn page(css: &str, html: &str, threaded: bool) -> Option<Page> {
    let Ok(ctx) = GpuContext::headless() else {
        eprintln!("no GPU adapter, skipping");
        return None;
    };
    let css = format!("body{{margin:0;background:#fff;font:14px sans-serif}} {css}");
    let mut session = session_sized(&css, markup(html), SIZE);
    session.app.attach_gpu(ctx.clone());
    session.engine.borrow_mut().record_motion = threaded;
    let screen = Arc::new(Control::default());
    let woken = screen.clone();
    let renderer = Renderer::new(ctx.device.clone(), ctx.queue.clone(), FORMAT);
    let presenter = Presenter::new(renderer, Box::new(TestScreen(screen.clone())), (0, 0), threaded, Box::new(move || {
        woken.woken.fetch_add(1, SeqCst);
    }));
    assert_eq!(presenter.threaded(), threaded);
    Some(Page { session, presenter, screen, ctx })
}

impl Page {
    fn frame(&mut self) {
        self.session.frame();
        self.presenter.submit(&mut self.session, SIZE, 1.0);
    }

    /// Change the text or a style of one element, as an application's next view would.
    fn text(&mut self, selector: &str, text: &str) {
        let n = id(&self.session, selector);
        self.session.engine.borrow_mut().doc.set_text_content(n, text);
    }

    /// Paint the whole canvas one colour.
    fn paint(&mut self, r: u8, g: u8) {
        let mut canvas = el("canvas#c", []).a("width", "200").a("height", "120").a("style", "display:block");
        let words = vec![14.0, f64::from(r) / 255.0, f64::from(g) / 255.0, 0.0, 1.0, 32.0, 0.0, 0.0, 200.0, 120.0];
        canvas.drawing = Some(Drawing { words, ..Default::default() });
        self.session.app.commit(el("body", [canvas]));
    }

    /// The pixels on the screen.
    fn shown(&self) -> Vec<u8> {
        let t = self.screen.texture.lock().unwrap();
        let t = t.as_ref().unwrap();
        let (w, h) = (t.width(), t.height());
        let row = (w * 4).next_multiple_of(256);
        let buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = self.ctx.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(t.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } }, t.size());
        self.ctx.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.ctx.device.poll(wgpu::PollType::Wait).unwrap();
        let data = buf.slice(..).get_mapped_range();
        (0..h).flat_map(|y| data[(y * row) as usize..][..(w * 4) as usize].to_vec()).collect()
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(10), "waited too long until {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

const MIXED_CSS: &str = ".c{display:inline-block;width:60px;height:40px;margin:4px;border-radius:8px;background:linear-gradient(90deg,#e11d48,#0ea5e9);opacity:.8}";
const MIXED: &str = "<h3 id=t>Hello <b>wörld</b> <span id=n>0</span></h3><div class=c></div><div class=c style='transform:rotate(10deg)'>text</div><div class=c style='filter:blur(2px)'></div>";

fn mixed(threaded: bool) -> Option<Page> {
    page(MIXED_CSS, MIXED, threaded)
}

#[test]
fn both_ways_show_the_same_pixels() {
    let (Some(mut a), Some(mut b)) = (mixed(true), mixed(false)) else { return };
    for i in 0..12 {
        for p in [&mut a, &mut b] {
            p.text("#n", &format!(" {i} fi"));
            let boxes = {
                let e = p.session.engine.borrow();
                e.doc.query_selector_all(e.doc.root(), ".c").unwrap()
            };
            p.session.engine.borrow_mut().doc.set_attr(boxes[i % 3], "style", &format!("width:{}px", 40 + i * 3));
            p.frame();
            p.presenter.wait();
        }
        let want = a.presenter.capture(&a.session, SIZE, 1.0);
        assert!(a.shown() == want, "frame {i}: the render thread drew something else than the engine painted");
        assert!(a.shown() == b.shown(), "frame {i}: threaded and in-place frames differ");
    }
    assert_eq!(a.screen.presented.load(SeqCst), 12);
}

#[test]
fn a_slow_display_does_not_hold_the_page_up() {
    let Some(mut p) = mixed(true) else { return };
    p.frame();
    p.presenter.wait();
    *p.screen.delay.lock().unwrap() = Duration::from_millis(300);
    p.text("#t", "one");
    p.frame();
    assert_eq!(p.screen.presented.load(SeqCst), 1, "submitting returned before the display took the frame");
    assert!(!p.presenter.ready(), "a second frame has to wait");
    let screen = p.screen.clone();
    until("the page is told to go on", || screen.woken.load(SeqCst) == 1);
    assert_eq!(p.screen.presented.load(SeqCst), 2);
    assert!(p.presenter.ready());
}

#[test]
fn motion_goes_on_while_the_page_is_busy_and_never_backwards() {
    // Travel at 100px/s, then hold the end position beyond the wait timeout.
    // A slow display must not wrap the animation back to the start.
    let css = "@keyframes m{12.5%,to{transform:translateX(150px)}} div{width:10px;height:120px;background:#000;animation:m 12s linear forwards}";
    let Some(mut p) = page(css, "<div></div>", true) else { return };
    let left = |p: &Page| p.shown().chunks(4).take(SIZE.0 as usize).position(|c| c[0] < 40).unwrap() as i32;
    p.frame();
    p.presenter.wait();
    let first = left(&p);
    // Submit nothing, as during a long script. Check progress on new frames
    // without assuming how many refreshes fit into a fixed wall-clock window.
    let mut checked = 0;
    until("five autonomous frames and 20px of motion", || {
        let advanced = p.presenter.stats().advanced;
        if advanced < 5 || advanced == checked {
            return false;
        }
        checked = advanced;
        left(&p) >= first + 20
    });
    p.presenter.pause(true);
    std::thread::sleep(Duration::from_millis(50));
    let later = left(&p);
    assert!(later >= first + 20, "moved from {first} to {later}");
    // Once paused, the presenter must leave the screen alone.
    let count = p.screen.presented.load(SeqCst);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(p.screen.presented.load(SeqCst), count, "a paused presenter leaves the screen alone");
}

#[test]
fn a_page_at_rest_costs_no_frames() {
    let Some(mut p) = page("@keyframes o{to{opacity:.5}} div{width:9px;height:9px;background:red;animation:o .1s forwards}", "<div></div>", true) else { return };
    p.frame();
    std::thread::sleep(Duration::from_millis(250));
    let n = p.screen.presented.load(SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(p.screen.presented.load(SeqCst), n, "the motion ended");
}

#[test]
fn canvas_frames_are_drawn_before_the_application_runs_again() {
    let Some(mut p) = page("", "", true) else { return };
    *p.screen.delay.lock().unwrap() = Duration::from_millis(5);
    for i in 0..10u32 {
        p.paint((i * 20) as u8, 0);
        p.frame();
        // The next drawing must not show up in this frame.
        p.paint(0, 255);
        assert_eq!(p.shown()[..3], [(i * 20) as u8, 0, 0], "frame {i}");
    }
}

#[test]
fn a_missed_frame_is_reported_and_can_be_shown_later() {
    for threaded in [true, false] {
        let Some(mut p) = mixed(threaded) else { return };
        p.screen.misses.lock().unwrap().extend([Miss::Stale, Miss::Timeout]);
        p.frame();
        p.presenter.wait();
        assert_eq!(p.presenter.missed(), Some(Miss::Timeout));
        p.presenter.submit(&mut p.session, SIZE, 1.0);
        p.presenter.wait();
        assert_eq!(p.presenter.missed(), Some(Miss::Stale));
        let configured = p.screen.configured.load(SeqCst);
        p.presenter.submit(&mut p.session, SIZE, 1.0);
        p.presenter.wait();
        assert_eq!(p.presenter.missed(), None);
        assert_eq!(p.screen.configured.load(SeqCst), configured + 1, "a stale swapchain is made anew");
        let screen = p.screen.clone();
        until("both misses woke the page", || screen.woken.load(SeqCst) >= 2);
        assert!(p.shown() == p.presenter.capture(&p.session, SIZE, 1.0), "uploads of missed frames are not lost");
    }
}

#[test]
fn resizing_shows_the_new_size_at_once() {
    let Some(mut p) = mixed(true) else { return };
    p.frame();
    for w in [150, 240, 90, 200] {
        p.session.resize(w as f32, 100.0, 1.0);
        p.session.frame();
        p.presenter.submit(&mut p.session, (w, 100), 1.0);
        assert!(p.presenter.ready(), "a resized frame is on screen when the call returns");
        assert_eq!(p.shown().len(), (w * 100 * 4) as usize);
        assert!(p.shown() == p.presenter.capture(&p.session, (w, 100), 1.0));
    }
}

#[test]
fn another_device_takes_over() {
    let Some(mut p) = page("", "<div style='width:200px;height:120px;background:#123456'></div>", true) else { return };
    p.frame();
    p.ctx.health.mark_lost("test".into());
    let ctx = p.presenter.replace_renderer(|_| {
        let ctx = GpuContext::headless()?;
        Ok((Renderer::new(ctx.device.clone(), ctx.queue.clone(), FORMAT), ctx))
    });
    p.ctx = ctx.unwrap();
    p.session.replace_gpu(p.ctx.clone());
    p.frame();
    p.presenter.wait();
    assert_eq!(p.presenter.missed(), None);
    assert_eq!(p.shown()[..3], [0x12, 0x34, 0x56]);
}

#[test]
fn a_panic_is_reported_and_nothing_hangs() {
    let Some(mut p) = mixed(true) else { return };
    p.screen.panic.store(1, SeqCst);
    p.frame();
    p.presenter.wait();
    assert!(matches!(p.presenter.missed(), Some(Miss::Fatal(m)) if m.contains("asked to panic")));
    p.presenter.submit(&mut p.session, SIZE, 1.0);
    p.presenter.wait();
}

#[test]
fn windows_close_at_any_moment() {
    for i in 0..12u64 {
        let Some(mut p) = mixed(true) else { return };
        *p.screen.delay.lock().unwrap() = Duration::from_millis(20);
        p.frame();
        std::thread::sleep(Duration::from_millis(i * 3));
        let screen = p.screen.clone();
        let t = Instant::now();
        drop(p);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert_eq!(Arc::strong_count(&screen), 1, "the render thread is gone with its window");
    }
}

#[test]
fn one_window_does_not_wait_for_another() {
    let (Some(mut slow), Some(mut fast)) = (mixed(true), mixed(true)) else { return };
    for p in [&mut slow, &mut fast] {
        p.frame();
        p.presenter.wait();
    }
    *slow.screen.delay.lock().unwrap() = Duration::from_millis(1500);
    slow.text("#t", "slow");
    slow.frame();
    for i in 0..5 {
        fast.text("#t", &format!("fast {i}"));
        fast.frame();
        fast.presenter.wait();
    }
    assert_eq!(fast.screen.presented.load(SeqCst), 6);
    assert_eq!(slow.screen.presented.load(SeqCst), 1);
}
