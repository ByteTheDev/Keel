//! `backdrop-filter: liquid-glass()` and the backdrop layers it is built on, from CSS to pixels.
//! GPU tests skip themselves without an adapter.

use rendrix_core::{Engine, MapAssets};
use rendrix_dom::Document;
use rendrix_gfx::{GpuContext, Item, LayerInfo, Renderer, TextSystem};

const W: u32 = 200;
const H: u32 = 100;

fn engine(css: &str, html: &str, scale: f32) -> Engine {
    let src = format!("<html><head><style>html,body{{margin:0;height:100px;background:#fff}} div{{position:absolute}} {css}</style></head><body>{html}</body></html>");
    let mut e = Engine::with_document(Document::parse(&src), Box::new(MapAssets::default()));
    e.set_viewport(W as f32, H as f32, scale);
    e.update(0.0);
    e
}

/// A rendered page, read in CSS pixels.
struct Shot(Vec<u8>, f32);

impl Shot {
    fn at(&self, x: f32, y: f32) -> [i32; 3] {
        let (x, y) = ((x * self.1) as u32, (y * self.1) as u32);
        let i = ((y * (W as f32 * self.1) as u32 + x) * 4) as usize;
        [self.0[i] as i32, self.0[i + 1] as i32, self.0[i + 2] as i32]
    }
}

fn shoot(e: &Engine, scale: f32) -> Option<Shot> {
    let Ok(ctx) = GpuContext::headless() else {
        eprintln!("no GPU adapter, skipping");
        return None;
    };
    let mut r = Renderer::new(ctx.device, ctx.queue, wgpu::TextureFormat::Rgba8Unorm);
    let size = ((W as f32 * scale) as u32, (H as f32 * scale) as u32);
    Some(Shot(r.render_to_rgba(e.display_list(), &mut TextSystem::new(), size, scale), scale))
}

fn page(css: &str, html: &str) -> Option<Shot> {
    shoot(&engine(css, html, 1.0), 1.0)
}

#[track_caller]
fn near(a: [i32; 3], b: [i32; 3], by: i32) {
    assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by), "{a:?} is not {b:?} (±{by})");
}

const WHITE: [i32; 3] = [255; 3];
const BLACK: [i32; 3] = [0; 3];
/// Left half black, right half white, meeting at x = 100.
const HALVES: &str = "#half{left:0;top:0;width:100px;height:100px;background:#000}";

fn layers(e: &Engine) -> Vec<LayerInfo> {
    e.display_list().items.iter().filter_map(|i| if let Item::PushLayer(l) = i { Some(l.clone()) } else { None }).collect()
}

#[test]
fn the_backdrop_stays_inside_the_rounded_box() {
    let css = format!("{HALVES} #g{{left:80px;top:20px;width:40px;height:60px;border-radius:20px;backdrop-filter:invert(1) blur(1px)}}");
    let Some(s) = page(&css, "<div id=half></div><div id=g></div>") else { return };
    near(s.at(88.0, 50.0), WHITE, 3);
    near(s.at(112.0, 50.0), BLACK, 3);
    // Beside the box, above it, and in the corner its radius cuts off.
    for (x, y, c) in [(76.0, 50.0, BLACK), (124.0, 50.0, WHITE), (90.0, 16.0, BLACK), (82.0, 22.0, BLACK), (118.0, 78.0, WHITE)] {
        near(s.at(x, y), c, 1);
    }
}

#[test]
fn opacity_fades_to_what_is_behind() {
    // Inverted white is black: at half opacity over white that is grey, and still opaque.
    let Some(s) = page("#g{left:50px;top:20px;width:60px;height:60px;backdrop-filter:invert(1);opacity:.25}", "<div id=g></div>") else { return };
    near(s.at(80.0, 50.0), [191; 3], 2);
    let Some(s) = page("#g{left:50px;top:20px;width:60px;height:60px;backdrop-filter:invert(0);opacity:.25}", "<div id=g></div>") else { return };
    near(s.at(80.0, 50.0), WHITE, 1);
}

#[test]
fn a_shadow_falls_beside_a_translucent_box_not_under_it() {
    for filter in ["none", "blur(1px)"] {
        let css = format!("#g{{left:60px;top:20px;width:60px;height:40px;box-shadow:0 0 20px #000;backdrop-filter:{filter}}} #k{{left:50px;top:30px;width:20px;height:20px;background:#f00}}");
        let Some(s) = page(&css, "<div id=g><div id=k></div></div>") else { return };
        near(s.at(80.0, 28.0), WHITE, 2);
        assert!(s.at(56.0, 40.0)[0] < 200, "{filter}: the shadow reaches out of the box: {:?}", s.at(56.0, 40.0));
        // A child that sticks out is drawn whole.
        near(s.at(115.0, 60.0), [255, 0, 0], 2);
        near(s.at(128.0, 68.0), [255, 0, 0], 2);
    }
}

#[test]
fn layers_land_in_the_same_place_at_every_scale() {
    let css = "#o{left:120px;top:40px;width:40px;height:30px;background:#000;opacity:.999} #g{left:20px;top:40px;width:40px;height:30px;backdrop-filter:blur(1px)} #k{left:10px;top:10px;width:10px;height:10px;background:#f00}";
    for scale in [1.0, 1.25, 2.0] {
        let Some(s) = shoot(&engine(css, "<div id=o></div><div id=g><div id=k></div></div>", scale), scale) else { return };
        near(s.at(140.0, 55.0), BLACK, 2);
        near(s.at(124.0, 44.0), BLACK, 2);
        near(s.at(116.0, 55.0), WHITE, 1);
        near(s.at(35.0, 55.0), [255, 0, 0], 2);
    }
}

#[test]
fn the_edge_bends_and_the_middle_does_not() {
    // The glass starts 10px left of the edge between black and white.
    let glass = |args: &str| format!("{HALVES} #g{{left:90px;top:0;width:80px;height:100px;backdrop-filter:liquid-glass(bezel 20px, highlight 0, dispersion 0, {args})}}");
    let html = "<div id=half></div><div id=g></div>";
    let Some(convex) = page(&glass("refraction 30px"), html) else { return };
    // At its left edge the glass shows what lies further right.
    near(convex.at(91.0, 50.0), WHITE, 2);
    near(convex.at(87.0, 50.0), BLACK, 1);
    near(convex.at(130.0, 50.0), WHITE, 1);
    let flat = page(&glass("refraction 0px"), html).unwrap();
    near(flat.at(91.0, 50.0), BLACK, 2);
    // Concave glass looks outward: the black half reaches past x = 100.
    let concave = page(&glass("refraction -60px").replace("left:90px", "left:101px"), html).unwrap();
    near(concave.at(102.0, 50.0), BLACK, 2);
    near(concave.at(140.0, 50.0), WHITE, 1);
}

#[test]
fn the_lens_turns_with_the_element() {
    // A quarter turn: the element's own top edge now faces right.
    let css = format!("{HALVES} #g{{left:80px;top:10px;width:60px;height:80px;transform:rotate(90deg);border-radius:30px 30px 0 0;backdrop-filter:invert(1) liquid-glass(refraction 0, highlight 0)}}");
    let Some(s) = page(&css, "<div id=half></div><div id=g></div>") else { return };
    // The box covers x 70..150, y 20..80. Its round corners are the right-hand ones.
    near(s.at(73.0, 23.0), WHITE, 2);
    near(s.at(73.0, 77.0), WHITE, 2);
    near(s.at(147.0, 23.0), WHITE, 1);
    near(s.at(147.0, 50.0), BLACK, 2);
}

#[test]
fn light_dispersion_and_tint() {
    let body = "html,body{background:#808080}";
    let css = |args: &str| format!("{body} #g{{left:50px;top:20px;width:100px;height:60px;border-radius:30px;backdrop-filter:liquid-glass(refraction 0, {args})}}");
    let Some(s) = page(&css("highlight 1, light 0deg"), "<div id=g></div>") else { return };
    let (top, bottom, side, middle) = (s.at(100.0, 20.0)[0], s.at(100.0, 79.0)[0], s.at(50.0, 50.0)[0], s.at(100.0, 50.0)[0]);
    assert!(top > bottom && bottom > side && side >= middle, "lit from above: {top} {bottom} {side} {middle}");
    assert_eq!(middle, 128);
    let s = page(&css("highlight 0, tint rgb(255 0 0 / 0.5)"), "<div id=g></div>").unwrap();
    near(s.at(100.0, 50.0), [192, 64, 64], 2);
    near(s.at(45.0, 50.0), [128; 3], 0);

    let css = format!("{HALVES} #g{{left:90px;top:0;width:80px;height:100px;backdrop-filter:liquid-glass(refraction 30px, highlight 0, dispersion .5)}}");
    let s = page(&css, "<div id=half></div><div id=g></div>").unwrap();
    let fringe = (91..105).map(|x| s.at(x as f32, 50.0)).any(|[r, _, b]| b - r > 100);
    assert!(fringe, "blue bends more than red");
}

#[test]
fn close_shapes_flow_together() {
    let css = |merge: &str| format!("#m{{left:0;top:20px;width:200px;height:60px;backdrop-filter:invert(1) liquid-glass(refraction 0, highlight 0{merge})}} #m div{{top:0;width:60px;height:60px;border-radius:30px}} #a{{left:20px}} #b{{left:84px}}");
    let html = "<div id=m><div id=a></div><div id=b></div></div>";
    // The circles span x 20..80 and 84..144, so the gap's middle is (82, 50).
    let Some(apart) = page(&css(", merge 0px"), html) else { return };
    near(apart.at(50.0, 50.0), BLACK, 2);
    near(apart.at(114.0, 50.0), BLACK, 2);
    near(apart.at(82.0, 50.0), WHITE, 1);
    // Glass is the children, not the container.
    near(apart.at(180.0, 50.0), WHITE, 1);
    let merged = page(&css(", merge 30px"), html).unwrap();
    near(merged.at(82.0, 50.0), BLACK, 2);
    near(merged.at(180.0, 50.0), WHITE, 1);
    near(merged.at(82.0, 17.0), WHITE, 1);
    // They meet when the gap is smaller than the distance, and stacked shapes do not swell.
    near(page(&css(", merge 2px"), html).unwrap().at(82.0, 50.0), WHITE, 2);
    let stacked = page(&css(", merge 40px").replace("left:84px", "left:21px"), html).unwrap();
    near(stacked.at(50.0, 18.0), WHITE, 1);
    near(stacked.at(18.0, 50.0), WHITE, 1);
    near(stacked.at(83.0, 50.0), WHITE, 1);
    near(stacked.at(50.0, 22.0), BLACK, 2);
    let whole = page(&css(""), html).unwrap();
    near(whole.at(180.0, 50.0), BLACK, 2);
}

#[test]
fn merged_shapes_follow_their_children() {
    let css = "#m{left:10px;top:10px;width:150px;height:50px;backdrop-filter:liquid-glass(merge 20px)} #m div{top:0;width:40px;height:40px;border-radius:8px 4px} #b{left:60px;transform:translate(10px,5px) scale(.5)} #c{left:100px;visibility:hidden} #d{display:none}";
    let e = engine(css, "<div id=m><div id=a></div><div id=b></div><div id=c></div><div id=d></div></div>", 1.0);
    let l = layers(&e);
    let g = &l[0].glass;
    assert_eq!(g.len(), 2, "hidden children are not glass: {g:?}");
    assert_eq!((g[0].rect, g[0].radii), ([0.0, 0.0, 40.0, 40.0], [8.0, 4.0, 8.0, 4.0]));
    assert_eq!((g[1].rect, g[1].radii), ([80.0, 15.0, 20.0, 20.0], [4.0, 2.0, 4.0, 2.0]));
    let e = engine(&css.replace("merge 20px", ""), "<div id=m><div id=a></div></div>", 1.0);
    assert!(layers(&e)[0].glass.is_empty());
}

#[test]
fn more_shapes_than_fit_are_left_out() {
    let html = format!("<div id=m>{}</div>", (0..40).map(|i| format!("<div style='left:{}px'></div>", i * 5)).collect::<String>());
    let Some(s) = page("#m{left:0;top:0;width:200px;height:100px;backdrop-filter:invert(1) liquid-glass(merge 0, refraction 0, highlight 0)} #m div{top:40px;width:4px;height:20px}", &html) else { return };
    near(s.at(31.0 * 5.0 + 2.0, 50.0), BLACK, 2);
    near(s.at(32.0 * 5.0 + 2.0, 50.0), WHITE, 1);
}

#[test]
fn a_scroll_container_clips_the_backdrop() {
    let css = "#s{left:20px;top:20px;width:100px;height:40px;overflow:hidden} #g{left:0;top:20px;width:160px;height:60px;backdrop-filter:invert(1)}";
    let Some(s) = page(css, "<div id=s><div id=g></div></div>") else { return };
    near(s.at(60.0, 50.0), BLACK, 1);
    near(s.at(60.0, 70.0), WHITE, 0);
    near(s.at(130.0, 50.0), WHITE, 0);
}

#[test]
fn computed_value_round_trips_and_transitions() {
    let e = engine("#g{width:10px;height:10px;backdrop-filter:blur(2px) liquid-glass(tint rgb(0 0 0 / .5), merge 8px, light 90deg)}", "<div id=g></div>", 1.0);
    let g = e.doc.get_element_by_id("g").unwrap();
    let v = e.computed_value(g, "backdrop-filter");
    assert_eq!(v, "blur(2px) liquid-glass(bezel 20px, refraction 28px, dispersion 0.15, highlight 0.6, light 90deg, tint rgba(0, 0, 0, 0.5), merge 8px)");
    let again = engine(&format!("#g{{width:10px;height:10px;backdrop-filter:{v}}}"), "<div id=g></div>", 1.0);
    assert_eq!(again.computed_value(again.doc.get_element_by_id("g").unwrap(), "backdrop-filter"), v);

    let mut e = engine("#g{width:10px;height:10px;transition:backdrop-filter 1s linear;backdrop-filter:liquid-glass(refraction 10px, highlight 0)} #g.on{backdrop-filter:liquid-glass(refraction 30px, highlight 1)}", "<div id=g></div>", 1.0);
    let g = e.doc.get_element_by_id("g").unwrap();
    e.doc.set_attr(g, "class", "on");
    e.update(1.0);
    e.update(1.5);
    let v = e.computed_value(g, "backdrop-filter");
    let mid = layers(&e).iter().find_map(|l| rendrix_css::liquid_glass(&l.backdrop)).unwrap_or_else(|| panic!("no glass painted ({v})"));
    assert!((mid.refraction - 20.0).abs() < 0.5 && (mid.highlight - 0.5).abs() < 0.05, "{mid:?}");
}

#[test]
fn a_presenter_does_not_move_a_shape_without_its_glass() {
    let css = "@keyframes m{to{transform:translateX(50px)}} #m{width:100px;height:40px;backdrop-filter:FILTER} #m div{width:20px;height:20px;animation:m 1s infinite}";
    for (filter, motions) in [("liquid-glass()", 1), ("liquid-glass(merge 10px)", 0)] {
        let mut e = engine(&css.replace("FILTER", filter), "<div id=m><div></div></div>", 1.0);
        e.record_motion = true;
        let root = e.doc.get_element_by_id("m").unwrap();
        e.doc.set_attr(root, "style", "left:1px");
        e.update(0.2);
        assert_eq!(e.take_motions().len(), motions, "{filter}");
    }
}

#[test]
fn fading_ancestor_preserves_glass_backdrop() {
    let css = format!("{HALVES} #wrap{{left:0;top:0;width:200px;height:100px;opacity:.5}} #g{{left:50px;top:20px;width:100px;height:60px;backdrop-filter:invert(1)}}");
    let Some(s) = page(&css, "<div id=half></div><div id=wrap><div id=g></div></div>") else { return };
    // Left half is black behind (0), inverted is white (255), at 50% opacity -> ~128.
    near(s.at(75.0, 50.0), [128; 3], 3);
    // Right half is white behind (255), inverted is black (0), at 50% opacity -> ~128.
    near(s.at(125.0, 50.0), [128; 3], 3);
    // Outside #g (still inside #wrap), the raw halves stay untouched.
    near(s.at(20.0, 50.0), BLACK, 1);
    near(s.at(180.0, 50.0), WHITE, 1);
}

#[test]
fn wide_backdrop_blur_has_no_ripples_over_thin_stripes() {
    // 1px black horizontal stripes every 8px (like thin text lines) behind a 20px backdrop blur.
    // Without progressive downsampling, a 12-tap kernel steps >5px per tap and produces strong
    // periodic ghost ripples across the blurred pane.
    let stripes: String = (0..12).map(|i| format!("<div class=s style='top:{}px'></div>", i * 8)).collect();
    let css = ".s{left:0;width:200px;height:1px;background:#000} #g{left:20px;top:10px;width:160px;height:80px;backdrop-filter:blur(20px)}";
    let Some(s) = page(css, &format!("{stripes}<div id=g></div>")) else { return };
    let vals: Vec<i32> = (25..75).map(|y| s.at(100.0, y as f32)[0]).collect();
    let max_jump = vals.windows(2).map(|w| (w[1] - w[0]).abs()).max().unwrap_or(0);
    // Stripes stop at y=88 while y=0 is dark, so the blurred mean rises monotonically with y;
    // any periodic aliasing ripple would reverse direction (negative steps) or jump > 1 per row.
    let reversals = vals.windows(2).filter(|w| w[1] < w[0]).count();
    assert!(max_jump <= 1 && reversals == 0, "wide blur should be smooth without periodic ripples: max_jump={max_jump}, reversals={reversals}, vals={vals:?}");
}
