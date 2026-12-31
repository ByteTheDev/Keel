//! Painting: layout boxes → display list, plus the hit-test list built in the same traversal.

use crate::boxtree::ANON;
use crate::Engine;
use rendrix_css::animation::{mat4_backfacing, mat4_flatten, mat4_homography, mat4_is_affine_2d, mat4_mul, mat4_perspective, mat4_translate, mat_apply, mat_invert, mat_mul, transform_matrix, transform_matrix4, Mat4, Matrix, IDENTITY, IDENTITY4};
use rendrix_css::{BackgroundClip, BackgroundImage, BackgroundRepeat, BackgroundSize, BorderStyle, RadialSize, ClipPath, Color, ComputedStyle, Dim, ObjectFit, Overflow, PointerEvents, Position, Visibility, WhiteSpace};
use rendrix_css::{BackgroundTiling, RepeatAxis};
use rendrix_dom::NodeId;
use rendrix_gfx::{canvas_image_id, Border, DisplayList, Fill, GlassShape, Gradient, GradientShape, ImageItem, Item, LayerInfo, MaskInfo, RectItem, Scene3DItem, ShadowItem, TextItem};
use rendrix_layout::{BoxLayout, InlineContent, InlineRun, LayoutKind, LayoutNode, LayoutResult};
use std::sync::Arc;

/// Place a replaced element's picture inside its content box, honouring `object-fit`.
/// `<img>` and `<video>` both paint through this, so they cannot drift apart.
fn replaced_quad(image: u32, iw: f32, ih: f32, content: [f32; 4], radii: [f32; 4], style: &ComputedStyle) -> Option<Item> {
    let [content_x, content_y, dw, dh] = content;
    if iw <= 0.0 || ih <= 0.0 || dw <= 0.0 || dh <= 0.0 {
        return None;
    }
    // The picture's drawn size, then `object-position` places it (percentages of the free
    // space, so 50% centres), and the part outside the content box is cut off through UVs.
    let (w, h) = match style.object_fit {
        ObjectFit::Fill => (dw, dh),
        ObjectFit::Contain | ObjectFit::ScaleDown => {
            let mut k = (dw / iw).min(dh / ih);
            if style.object_fit == ObjectFit::ScaleDown {
                k = k.min(1.0);
            }
            (iw * k, ih * k)
        }
        ObjectFit::None => (iw, ih),
        ObjectFit::Cover => {
            let k = (dw / iw).max(dh / ih);
            (iw * k, ih * k)
        }
    };
    let place = |d: Dim, free: f32| match d {
        Dim::Px(p) => p,
        Dim::Percent(p) => free * p / 100.0,
        Dim::Calc(p, px) => free * p / 100.0 + px,
        _ => free / 2.0,
    };
    let (x, y) = (content_x + place(style.object_position.0, dw - w), content_y + place(style.object_position.1, dh - h));
    let (x0, y0) = (x.max(content_x), y.max(content_y));
    let (x1, y1) = ((x + w).min(content_x + dw), (y + h).min(content_y + dh));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let r = [x0, y0, x1 - x0, y1 - y0];
    let uv = [(x0 - x) / w, (y0 - y) / h, (x1 - x0) / w, (y1 - y0) / h];
    Some(Item::Image(ImageItem { image, rect: r, radii, uv }))
}

#[derive(Debug, Clone)]
pub struct HitEntry {
    pub node: NodeId,
    /// Rectangle in the local (pre-transform) coordinate space of this entry.
    pub rect: [f32; 4],
    /// Inverse of the cumulative transform, `None` for identity.
    pub inv: Option<Matrix>,
    /// Axis-aligned clip in viewport space.
    pub clip: [f32; 4],
    pub pointer_events: bool,
}

/// Scroll geometry of one scroll container, used to clamp and to hit-test wheel events.
#[derive(Debug, Clone, Copy)]
pub struct ScrollInfo {
    pub node: NodeId,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub max_x: f32,
    pub max_y: f32,
    pub inv: Option<Matrix>,
}

pub(crate) struct Painter<'a> {
    pub engine: &'a Engine,
    pub res: &'a LayoutResult,
    pub list: DisplayList,
    pub hits: Vec<HitEntry>,
    pub scrolls: Vec<ScrollInfo>,
    xf: Vec<Matrix>,
    clips: Vec<[f32; 4]>,
    skip_body_bg: Option<NodeId>,
    root: NodeId,
    /// Painting the glyph mask for `background-clip: text`: text shadows are left out.
    text_mask: bool,
    /// The 3D context the next children paint in, in the coordinates they are emitted in:
    /// the parent's `perspective`, and the accumulated matrix of a `preserve-3d` parent.
    ctx3d: Vec<Option<Mat4>>,
    /// Painting the children of a `liquid-glass(merge …)` container.
    in_glass: bool,
    /// Elements with a `view-transition-name` and the display items each painted.
    pub vt_ranges: Vec<crate::viewtx::NamedRange>,
    /// Motion shown by the items painted so far.
    pub motions: Vec<crate::motion::Motion>,
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}

fn aabb(m: Matrix, r: [f32; 4]) -> [f32; 4] {
    let cs = [mat_apply(m, r[0], r[1]), mat_apply(m, r[0] + r[2], r[1]), mat_apply(m, r[0], r[1] + r[3]), mat_apply(m, r[0] + r[2], r[1] + r[3])];
    let x0 = cs.iter().map(|c| c.0).fold(f32::MAX, f32::min);
    let x1 = cs.iter().map(|c| c.0).fold(f32::MIN, f32::max);
    let y0 = cs.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    let y1 = cs.iter().map(|c| c.1).fold(f32::MIN, f32::max);
    [x0, y0, x1 - x0, y1 - y0]
}

fn resolve_radii(s: &ComputedStyle, w: f32, h: f32) -> [f32; 4] {
    let basis = w.min(h);
    let r = |d: Dim| match d {
        Dim::Px(v) => v,
        Dim::Percent(p) => p / 100.0 * basis,
        Dim::Calc(p, px) => p / 100.0 * basis + px,
        Dim::Clamp(..) | Dim::Blend(..) => d.resolve(basis).unwrap_or(0.0),
        // Paint has no resolved size for a content-based dimension; layout already turned it
        // into the box's geometry.
        Dim::Auto | Dim::FitContent => 0.0,
    };
    [r(s.border_radius[0]), r(s.border_radius[1]), r(s.border_radius[2]), r(s.border_radius[3])]
}

const ELLIPSIS: &str = "…";

/// Truncate single-line (`white-space: nowrap`) text with `text-overflow: ellipsis`
/// to `max_width`, appending `…`. Returns the original content when no truncation
/// is needed. Multi-run styling is preserved; only the first line (up to `<br>`) is kept.
fn ellipsize_content(content: &Arc<InlineContent>, max_width: f32, engine: &Engine) -> Arc<InlineContent> {
    if !content.container.text_overflow_ellipsis {
        return content.clone();
    }
    if !matches!(content.container.white_space, WhiteSpace::NoWrap) {
        return content.clone();
    }
    if !max_width.is_finite() || max_width <= 0.0 {
        let style = content.runs.first().map(|r| r.style.clone()).unwrap_or_else(|| content.container.clone());
        return Arc::new(InlineContent::new(
            vec![InlineRun { text: ELLIPSIS.to_string(), style, node: content.runs.first().map(|r| r.node).unwrap_or(0), is_break: false }],
            content.container.clone(),
        ));
    }
    // Only the first line participates (explicit breaks start new lines even with nowrap).
    let first_line: Vec<&InlineRun> = content.runs.iter().take_while(|r| !r.is_break).collect();
    if first_line.is_empty() {
        return content.clone();
    }
    let total_chars: usize = first_line.iter().map(|r| r.text.chars().count()).sum();
    if total_chars == 0 {
        return content.clone();
    }
    let natural = engine.text_borrow().paragraph(content, None).width;
    if natural <= max_width {
        return content.clone();
    }
    // Binary search the longest prefix whose width with `…` still fits.
    let mut lo = 0usize;
    let mut hi = total_chars;
    let mut best = 0usize;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let cand = truncate_runs(content, &first_line, mid);
        let w = engine.text_borrow().paragraph(&cand, None).width;
        if w <= max_width {
            best = mid;
            lo = mid + 1;
            if mid == total_chars {
                break;
            }
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    Arc::new(truncate_runs(content, &first_line, best))
}

/// Build truncated content keeping the first `keep` chars of `first_line` plus `…`.
fn truncate_runs(content: &Arc<InlineContent>, first_line: &[&InlineRun], keep: usize) -> InlineContent {
    if keep == 0 {
        let style = first_line.first().map(|r| r.style.clone()).unwrap_or_else(|| content.container.clone());
        let node = first_line.first().map(|r| r.node).unwrap_or(0);
        return InlineContent::new(
            vec![InlineRun { text: ELLIPSIS.to_string(), style, node, is_break: false }],
            content.container.clone(),
        );
    }
    let mut out: Vec<InlineRun> = Vec::new();
    let mut remaining = keep;
    for r in first_line {
        let n = r.text.chars().count();
        if remaining >= n {
            out.push((*r).clone());
            remaining -= n;
        } else {
            let prefix: String = r.text.chars().take(remaining).collect();
            out.push(InlineRun { text: format!("{prefix}{ELLIPSIS}"), style: r.style.clone(), node: r.node, is_break: false });
            return InlineContent::new(out, content.container.clone());
        }
    }
    // `keep` covered everything (only reachable when the full text + `…` still fits,
    // or as a rounding fallback): force the ellipsis so callers always see `…`.
    if let Some(last) = out.last_mut() {
        if !last.text.ends_with(ELLIPSIS) {
            last.text.push_str(ELLIPSIS);
        }
        InlineContent::new(out, content.container.clone())
    } else {
        InlineContent::new(out, content.container.clone())
    }
}

/// Apply `-webkit-line-clamp`: keep at most N shaped lines, appending `…` to the
/// last visible line. Content is rewritten (not filtered at draw time) so hit
/// regions and selection geometry stay consistent with what is painted.
fn clamp_content(content: &Arc<InlineContent>, max_width: f32, engine: &Engine) -> Arc<InlineContent> {
    let max_lines = match content.container.line_clamp {
        Some(n) if n > 0 => n as usize,
        _ => return content.clone(),
    };
    if !max_width.is_finite() || max_width <= 0.0 {
        return content.clone();
    }
    let total_chars: usize = content.runs.iter().map(|r| r.text.chars().count()).sum();
    if total_chars == 0 {
        return content.clone();
    }
    // Shaping at `max_width` gives one baseline y per visual line; counting distinct
    // baselines is a reliable proxy for the number of wrapped lines.
    fn lines(p: &rendrix_gfx::text::Paragraph) -> usize {
        p.glyphs.iter().map(|g| g.line_y.to_bits()).collect::<std::collections::HashSet<_>>().len()
    }
    let natural = engine.text_borrow().paragraph(content, Some(max_width));
    if lines(&natural) <= max_lines {
        return content.clone();
    }
    let all: Vec<&InlineRun> = content.runs.iter().collect();
    let mut lo = 0usize;
    let mut hi = total_chars;
    let mut best = 0usize;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let cand = truncate_runs(content, &all, mid);
        let n = lines(&engine.text_borrow().paragraph(&cand, Some(max_width)));
        if n <= max_lines {
            best = mid;
            lo = mid + 1;
            if mid == total_chars {
                break;
            }
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    Arc::new(truncate_runs(content, &all, best))
}

impl<'a> Painter<'a> {
    pub fn new(engine: &'a Engine, res: &'a LayoutResult, list: DisplayList, root: NodeId) -> Self {
        let (list_w, list_h) = (list.width, list.height);
        Painter { engine, res, list, hits: Vec::new(), scrolls: Vec::new(), xf: vec![IDENTITY], clips: vec![[0.0, 0.0, list_w, list_h]], skip_body_bg: None, root, text_mask: false, ctx3d: vec![None], in_glass: false, vt_ranges: Vec::new(), motions: Vec::new() }
    }

    /// Paint the constraint-validation bubble: a soft-shadowed rounded surface in the app's own
    /// palette, with the browser-ish message of the constraint that failed. It is drawn after the
    /// document so no app content can cover it, and never as an OS dialog.
    pub(crate) fn push_validation_bubble(&mut self, rect: [f32; 4], content: &rendrix_layout::InlineContent, colors: (Color, Color)) {
        let (surface, ink) = colors;
        let radii = [6.0; 4];
        self.list.push(Item::Shadow(ShadowItem {
            rect,
            radii,
            blur: 10.0,
            color: Color { a: 0.30, ..Color::BLACK },
            inset: false,
            hole: rect,
            hole_radii: radii,
        }));
        self.list.push(Item::Rect(RectItem { rect, radii, fill: Fill::Solid(surface), border: Some(Border::solid([1.0; 4], Color { a: 0.12, ..ink })) }));
        self.list.push(Item::Text(TextItem { content: std::sync::Arc::new(content.clone()), x: rect[0] + 12.0, y: rect[1] + 9.0, width: rect[2] - 24.0 }));
    }

    pub fn set_skip_body_background(&mut self, body: Option<NodeId>) {
        self.skip_body_bg = body;
    }

    fn cur_xf(&self) -> Matrix {
        *self.xf.last().unwrap()
    }

    fn cur_clip(&self) -> [f32; 4] {
        *self.clips.last().unwrap()
    }

    fn add_hit(&mut self, node: NodeId, rect: [f32; 4], style: &ComputedStyle) {
        let m = self.cur_xf();
        let inv = if m == IDENTITY { None } else { mat_invert(m) };
        self.hits.push(HitEntry { node, rect, inv, clip: self.cur_clip(), pointer_events: style.pointer_events != PointerEvents::None });
    }

    fn color_visible(c: Color) -> bool {
        c.a > 0.0
    }

    /// `position: sticky` as relative clamped inside the nearest scrollport.
    /// Falls back to the relative position when there is no scrollable ancestor
    /// (or the insets are all `auto`). Release within the containing block is not
    /// modelled: the box sticks to the scrollport while any of it would show.
    fn sticky_rect(&self, id: u64, style: &ComputedStyle, rect: [f32; 4]) -> [f32; 4] {
        if style.position != Position::Sticky {
            return rect;
        }
        let mut anc = self.engine.doc.parent(id as NodeId);
        let mut port: Option<ScrollInfo> = None;
        while let Some(a) = anc {
            if let Some(s) = self.scrolls.iter().find(|s| s.node == a) {
                port = Some(*s);
                break;
            }
            anc = self.engine.doc.parent(a);
        }
        let Some(p) = port else { return rect };
        if p.rect[2] <= 0.0 || p.rect[3] <= 0.0 {
            return rect;
        }
        let has = |d: Dim| !matches!(d, Dim::Auto);
        let res = |d: Dim, basis: f32| d.resolve(basis).unwrap_or(0.0);
        let (mut x, mut y) = (rect[0], rect[1]);
        let top = has(style.inset[0]).then(|| p.rect[1] + res(style.inset[0], p.rect[3]));
        let bottom = has(style.inset[2]).then(|| p.rect[1] + p.rect[3] - rect[3] - res(style.inset[2], p.rect[3]));
        match (top, bottom) {
            (Some(t), Some(b)) if b >= t => y = y.clamp(t, b),
            (Some(t), _) => y = y.max(t),
            (None, Some(b)) => y = y.min(b),
            (None, None) => {}
        }
        let left = has(style.inset[3]).then(|| p.rect[0] + res(style.inset[3], p.rect[2]));
        let right = has(style.inset[1]).then(|| p.rect[0] + p.rect[2] - rect[2] - res(style.inset[1], p.rect[2]));
        match (left, right) {
            (Some(l), Some(r)) if r >= l => x = x.clamp(l, r),
            (Some(l), _) => x = x.max(l),
            (None, Some(r)) => x = x.min(r),
            (None, None) => {}
        }
        [x, y, rect[2], rect[3]]
    }

    /// Emit `clip-path` for a visible box. Returns true when a GPU clip was pushed
    /// (the caller pops both the GPU item and the CPU cull/hit clip).
    fn push_clip_path(&mut self, style: &ComputedStyle, rect: [f32; 4]) -> bool {
        use rendrix_css::ClipPath as CP;
        let (w, h) = (rect[2], rect[3]);
        let res = |d: Dim, basis: f32| d.resolve(basis).unwrap_or(0.0);
        // (gpu clip rect, ellipse?).
        let (clip_rect, ellipse): ([f32; 4], bool) = match &style.clip_path {
            CP::None => return false,
            CP::Inset { top, right, bottom, left } => {
                let (t, r, b, l) = (res(*top, h), res(*right, w), res(*bottom, h), res(*left, w));
                ([rect[0] + l, rect[1] + t, (w - l - r).max(0.0), (h - t - b).max(0.0)], false)
            }
            CP::Circle { r, cx, cy } => {
                let diag = (w * w + h * h).sqrt() / std::f32::consts::SQRT_2;
                let (rr, ccx, ccy) = (res(*r, diag).max(0.0), res(*cx, w), res(*cy, h));
                ([rect[0] + ccx - rr, rect[1] + ccy - rr, 2.0 * rr, 2.0 * rr], true)
            }
            CP::Ellipse { rx, ry, cx, cy } => {
                let (rrx, rry) = (res(*rx, w).max(0.0), res(*ry, h).max(0.0));
                let (ccx, ccy) = (res(*cx, w), res(*cy, h));
                ([rect[0] + ccx - rrx, rect[1] + ccy - rry, 2.0 * rrx, 2.0 * rry], true)
            }
            CP::Polygon(pts) => {
                // Per-pixel polygon clipping needs an offscreen pass: cull to the
                // bounding box (documented gap).
                let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for (px, py) in pts {
                    x0 = x0.min(res(*px, w));
                    y0 = y0.min(res(*py, h));
                    x1 = x1.max(res(*px, w));
                    y1 = y1.max(res(*py, h));
                }
                ([rect[0] + x0, rect[1] + y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)], false)
            }
        };
        if ellipse {
            self.list.push(Item::PushEllipseClip { rect: clip_rect });
        } else {
            self.list.push(Item::PushClip { rect: clip_rect, radius: 0.0 });
        }
        let c = intersect(self.cur_clip(), aabb(self.cur_xf(), clip_rect));
        self.clips.push(c);
        true
    }

    pub fn paint_root(&mut self, node: &LayoutNode) {
        self.paint_node(node, (0.0, 0.0), (self.list.width, self.list.height));
    }

    fn paint_node(&mut self, node: &LayoutNode, origin: (f32, f32), containing: (f32, f32)) {
        let Some(b) = self.res.boxes.get(&node.id).copied() else { return };
        let mut style = node.style.clone();
        if let Some(path) = &style.offset_path {
            let (px, py, tangent) = path.sample_in(style.offset_distance, containing, (b.width, b.height));
            let (follow, angle) = style.offset_rotate;
            let ox = style.transform_origin.0.resolve(b.width).unwrap_or_default();
            let oy = style.transform_origin.1.resolve(b.height).unwrap_or_default();
            // Apply motion after individual transforms and before the transform list.
            let s = Arc::make_mut(&mut style);
            s.transform.splice(0..0, [
                rendrix_css::TransformOp::Translate(Dim::Px(px - b.x - ox), Dim::Px(py - b.y - oy)),
                rendrix_css::TransformOp::Rotate(angle + if follow { tangent } else { 0.0 }),
            ]);
        }
        let (x, y) = (origin.0 + b.x, origin.1 + b.y);
        // `position: sticky` behaves as relative clamped inside the nearest scrollport.
        let rect = self.sticky_rect(node.id, &style, [x, y, b.width, b.height]);
        let is_real = node.id & ANON == 0;
        let merges = rendrix_css::liquid_glass(&style.backdrop_filter).is_some_and(|g| g.merge.is_some());
        let ctx3d = self.ctx3d.last().copied().flatten();
        let three_d = ctx3d.is_some() || style.full_transform().iter().any(|o| o.is_3d());

        // Cull boxes whose whole footprint (including scrollable overflow, shadows and outlines) is
        // outside the current clip: nothing below them can be visible or hit.
        if node.id != self.root as u64 && !three_d {
            let effect_margin = self.engine.effects_of(node.id as NodeId).iter().map(|e| e.margin).fold(0.0f32, f32::max);
            let reach = style.box_shadow.iter().map(|s| s.blur + s.spread.abs() + s.dx.abs().max(s.dy.abs())).fold(0.0f32, f32::max) + style.outline_width + style.outline_offset.abs() + 2.0 + effect_margin;
            let (ew, eh) = (b.width.max(b.content_width + b.border[3]), b.height.max(b.content_height + b.border[0]));
            let ext = [rect[0] - reach, rect[1] - reach, ew + 2.0 * reach, eh + 2.0 * reach];
            let cur_xf = self.cur_xf();
            let screen = if !style.has_transform() && cur_xf == IDENTITY {
                ext
            } else {
                aabb(cur_xf, if style.has_transform() { transformed_bounds(&style, ext, rect) } else { ext })
            };
            let clip = self.cur_clip();
            if screen[0] >= clip[0] + clip[2] || screen[1] >= clip[1] + clip[3] || screen[0] + screen[2] <= clip[0] || screen[1] + screen[3] <= clip[1] {
                return;
            }
        }

        // Paint `::backdrop` for top-layer modal elements (`<dialog>` opened with `showModal()`)
        // behind the element itself and across the entire viewport.
        if is_real && self.engine.doc.is_modal(node.id as NodeId) && style.visibility == Visibility::Visible {
            if let Some(bd) = self.engine.backdrop_style_of(node.id as NodeId) {
                let vp = [0.0, 0.0, self.list.width, self.list.height];
                let has_bd_layer = bd.opacity < 1.0 || !bd.backdrop_filter.is_empty() || !bd.filter.is_empty();
                if has_bd_layer {
                    self.list.push(Item::PushLayer(LayerInfo {
                        rect: vp,
                        opacity: bd.opacity,
                        filter: bd.filter.clone(),
                        backdrop: bd.backdrop_filter.clone(),
                        ..Default::default()
                    }));
                }
                if Self::color_visible(bd.background_color) {
                    self.list.push(Item::Rect(RectItem {
                        rect: vp,
                        radii: [0.0; 4],
                        fill: Fill::Solid(bd.background_color),
                        border: None,
                    }));
                }
                for (li, img) in bd.background_images.iter().enumerate().rev() {
                    self.paint_background_layer(img, &bd, li, vp, vp, [0.0; 4], false);
                }
                if has_bd_layer {
                    self.list.push(Item::PopLayer);
                }
                // Hit-test shield: clicks outside the dialog target the dialog itself, blocking
                // background interaction and supporting click-backdrop-to-dismiss patterns.
                self.add_hit(node.id as NodeId, vp, &bd);
            }
        }

        let mut pops: Vec<Item> = Vec::new();
        let mut popped_xf = false;
        // View transitions: remember what this named element paints, and ease it from its old
        // box while a transition runs.
        let vt_name = style.view_transition_name.as_ref().filter(|_| is_real).map(|n| if n == "auto" { format!("auto-{}", node.id) } else { n.clone() });
        let vt_start = self.list.items.len();
        let mut vt_xf = false;
        if let Some(m) = vt_name.as_deref().and_then(|n| self.engine.view_transition_transform(n, rect)) {
            if m != IDENTITY {
                self.list.push(Item::PushTransform(m));
                let cum = mat_mul(self.cur_xf(), m);
                self.xf.push(cum);
                vt_xf = true;
            }
        }
        let mut popped_3d_clip = false;
        // Flattening properties turn a `preserve-3d` box back into a flat group.
        let preserve = style.transform_style == rendrix_css::TransformStyle::Preserve3d
            && style.opacity >= 1.0
            && style.filter.is_empty()
            && style.backdrop_filter.is_empty()
            && style.mask_image.is_none()
            && style.mask_gradient.is_none()
            && matches!(style.clip_path, ClipPath::None)
            && style.mix_blend_mode == rendrix_css::BlendMode::Normal
            && !style.isolation
            && !style.clips_overflow();
        // The full matrix of this box in the coordinates it is emitted in.
        let mut f3 = IDENTITY4;
        // Motion a presenter can continue needs its transform and its layer in the list even
        // while they do nothing.
        // The shapes of merged glass are its children's boxes as painted: a presenter that moved a
        // child on its own would leave the glass behind.
        let mut moving = if self.engine.record_motion && is_real && !three_d && style.offset_path.is_none() && !self.in_glass { self.engine.moving(node.id as NodeId) } else { None };
        if let Some(m) = &mut moving {
            m.motion.rect = rect;
        }
        if three_d {
            if style.has_transform() {
                let own = transform_matrix4(&style.full_transform(), style.transform_origin, b.width, b.height);
                f3 = mat4_mul(&mat4_mul(&mat4_translate(rect[0], rect[1], 0.0), &own), &mat4_translate(-rect[0], -rect[1], 0.0));
            }
            if let Some(c) = ctx3d {
                f3 = mat4_mul(&c, &f3);
            }
            if style.backface_visibility == rendrix_css::BackfaceVisibility::Hidden && mat4_backfacing(&f3) {
                if vt_xf {
                    self.list.push(Item::PopTransform);
                    self.xf.pop();
                }
                return;
            }
            let flat = mat4_flatten(&f3);
            if mat4_is_affine_2d(&f3) {
                if flat != IDENTITY {
                    self.list.push(Item::PushTransform(flat));
                    pops.push(Item::PopTransform);
                }
            } else {
                // A real perspective divide: draw the box flat into a layer covering what it
                // paints (overflow, shadows, outline included) and composite it projected.
                let reach = style.box_shadow.iter().map(|s| s.blur + s.spread.abs() + s.dx.abs().max(s.dy.abs())).fold(0.0f32, f32::max) + style.outline_width + style.outline_offset.abs() + 2.0;
                let (ew, eh) = (b.width.max(b.content_width + b.border[3]), b.height.max(b.content_height + b.border[0]));
                let ext = [rect[0] - reach, rect[1] - reach, ew + 2.0 * reach, eh + 2.0 * reach];
                self.list.push(Item::PushLayer(LayerInfo { rect: ext, opacity: 1.0, projection: Some(mat4_homography(&f3)), ..Default::default() }));
                pops.push(Item::PopLayer);
                // Nothing inside is culled against the flat approximation.
                self.clips.push([-1.0e7, -1.0e7, 2.0e7, 2.0e7]);
                popped_3d_clip = true;
            }
            // Hit testing uses the orthographic flattening.
            let cum = mat_mul(self.cur_xf(), flat);
            self.xf.push(cum);
            popped_xf = true;
        } else if style.has_transform() || moving.as_ref().is_some_and(|m| m.transform) {
            let full = crate::motion::box_transform(&style, rect);
            if let Some(m) = &mut moving {
                m.motion.transform = Some(self.list.items.len());
            }
            self.list.push(Item::PushTransform(full));
            let cum = mat_mul(self.cur_xf(), full);
            self.xf.push(cum);
            popped_xf = true;
            pops.push(Item::PopTransform);
        }
        // Effects that read pixels — or isolate a group — need a real offscreen layer.
        // Plain `opacity < 1` is one of them: children must blend with each other first,
        // then the whole group composites once at that opacity. A per-item `PushOpacity`
        // would instead blend every translucent sibling against the backdrop pairwise,
        // which is visibly wrong for overlapping content (see `LayerInfo::needs_pass`).
        let polygon: Option<Vec<[f32; 2]>> = match &style.clip_path {
            ClipPath::Polygon(pts) if !pts.is_empty() => {
                let res = |d: Dim, basis: f32| d.resolve(basis).unwrap_or(0.0);
                Some(pts.iter().map(|(px, py)| [res(*px, b.width), res(*py, b.height)]).collect())
            }
            _ => None,
        };
        // `mask-image`: the layer samples the image's alpha (or luminance) per pixel, with
        // `mask-size`, `mask-position`, `mask-repeat`, `mask-origin`, `mask-clip` and `mask-mode`.
        let mask_box_rect = |mb: rendrix_css::MaskBox| -> [f32; 4] {
            match mb {
                rendrix_css::MaskBox::BorderBox => [0.0, 0.0, b.width, b.height],
                rendrix_css::MaskBox::PaddingBox => [
                    b.border[3],
                    b.border[0],
                    (b.width - b.border[1] - b.border[3]).max(0.0),
                    (b.height - b.border[0] - b.border[2]).max(0.0),
                ],
                rendrix_css::MaskBox::ContentBox => [
                    b.border[3] + b.padding[3],
                    b.border[0] + b.padding[0],
                    (b.width - b.border[1] - b.border[3] - b.padding[1] - b.padding[3]).max(0.0),
                    (b.height - b.border[0] - b.border[2] - b.padding[0] - b.padding[2]).max(0.0),
                ],
            }
        };
        let mask_origin_local = mask_box_rect(style.mask_origin);
        let mask_clip_local = mask_box_rect(style.mask_clip);
        let mask = style.mask_image.as_deref().and_then(|url| self.engine.image_pixels(url)).map(|img| {
            let default_stretch = style.mask_size == BackgroundSize::Auto && style.mask_repeat == BackgroundRepeat::Repeat;
            let (tile_rect, repeat_x, repeat_y) = if default_stretch {
                (mask_origin_local, false, false)
            } else {
                let (tw, th) = bg_tile_size(style.mask_size, mask_origin_local, Some((img.width as f32, img.height as f32)));
                let rx = matches!(style.mask_repeat, BackgroundRepeat::Repeat | BackgroundRepeat::RepeatX);
                let ry = matches!(style.mask_repeat, BackgroundRepeat::Repeat | BackgroundRepeat::RepeatY);
                (
                    [
                        mask_origin_local[0] + style.mask_position.0.resolve(mask_origin_local[2] - tw).unwrap_or(0.0),
                        mask_origin_local[1] + style.mask_position.1.resolve(mask_origin_local[3] - th).unwrap_or(0.0),
                        tw,
                        th,
                    ],
                    rx,
                    ry,
                )
            };
            MaskInfo {
                image: u64::from(img.id),
                rect: tile_rect,
                clip: if style.mask_clip == rendrix_css::MaskBox::BorderBox && !repeat_x && !repeat_y { [0.0; 4] } else { mask_clip_local },
                repeat_x,
                repeat_y,
                luminance: style.mask_mode == rendrix_css::MaskMode::Luminance,
            }
        });
        // A gradient `mask-image` is drawn, alpha inverted, into a `destination-out` layer over
        // the box's isolated group, just before that group closes.
        let mask_gradient = style.mask_gradient.as_ref().map(|g| {
            let origin_area = [rect[0] + mask_origin_local[0], rect[1] + mask_origin_local[1], mask_origin_local[2], mask_origin_local[3]];
            let clip_area = [rect[0] + mask_clip_local[0], rect[1] + mask_clip_local[1], mask_clip_local[2], mask_clip_local[3]];
            self.mask_gradient_items(g, &style, rect, origin_area, clip_area)
        });
        let corner = (style.corner_shape != rendrix_css::CornerShape::ROUND).then_some(style.corner_shape.0);
        let effects: Vec<_> = if is_real { self.engine.effects_of(node.id as NodeId).to_vec() } else { Vec::new() };
        for e in &effects {
            e.tick(self.engine.now);
            if e.animate {
                self.engine.effect_running.set(true);
            }
        }
        let needs_layer = mask.is_some()
            || mask_gradient.is_some()
            || style.opacity < 1.0
            || !style.backdrop_filter.is_empty()
            || style.filter.iter().any(|o| !o.is_instance_foldable())
            || polygon.is_some()
            || style.mix_blend_mode != rendrix_css::BlendMode::Normal
            || style.isolation
            || !effects.is_empty()
            || moving.as_ref().is_some_and(|m| m.opacity);
        if needs_layer {
            if let Some(m) = &mut moving {
                m.motion.layer = Some(self.list.items.len());
            }
            self.list.push(Item::PushLayer(LayerInfo {
                blend: style.mix_blend_mode,
                isolate: style.isolation,
                rect,
                mask,
                radii: resolve_radii(&style, b.width, b.height),
                corner_shape: corner,
                glass: if merges { self.glass_shapes(node, &b, rect) } else { Vec::new() },
                opacity: style.opacity,
                filter: style.filter.clone(),
                backdrop: style.backdrop_filter.clone(),
                polygon: polygon.unwrap_or_default(),
                projection: None,
                effects,
            }));
            pops.push(Item::PopLayer);
            // Emitted (in reverse) just before the group's `PopLayer`.
            if let Some(items) = mask_gradient {
                pops.extend(items.into_iter().rev());
            }
        } else {
            // No group isolation needed: pointwise filter ops fold into each instance.
            // `opacity` is 1.0 here (anything lower took the layer branch) and
            // `backdrop-filter` is always handled by a layer, so neither needs a marker.
            if style.filter.iter().any(|o| !o.is_noop()) {
                self.list.push(Item::PushFilter(style.filter.clone()));
                pops.push(Item::PopFilter);
            }
        }
        self.motions.extend(moving.map(|m| m.motion));
        // `clip-path` clips the whole box (background included), so it wraps everything
        // below and pops before the markers above (pushed last, popped first).
        let mut pushed_clip_path = false;

        let visible = style.visibility == Visibility::Visible;
        if visible {
            pushed_clip_path = self.push_clip_path(&style, rect);
        }
        if visible {
            self.with_corner_shape(corner, |p| p.paint_self(node, &style, &b, rect));
            if style.background_clip.contains(&rendrix_css::BackgroundClip::Text) {
                self.paint_text_clipped_background(node, &style, &b, rect, origin);
            }
        }
        if is_real {
            self.add_hit(node.id as NodeId, rect, &style);
        }
        self.with_corner_shape(corner, |p| p.paint_content(node, &style, &b, rect, visible));
        // Children paint inside this box's perspective; a `preserve-3d` box also hands them
        // its own matrix and closes its flat drawing first, so each child projects itself.
        let persp = style.perspective.map(|d| {
            let po = (rect[0] + style.perspective_origin.0.resolve(b.width).unwrap_or(b.width / 2.0), rect[1] + style.perspective_origin.1.resolve(b.height).unwrap_or(b.height / 2.0));
            mat4_mul(&mat4_mul(&mat4_translate(po.0, po.1, 0.0), &mat4_perspective(d)), &mat4_translate(-po.0, -po.1, 0.0))
        });
        let child_ctx = if preserve {
            let base = if three_d { f3 } else if style.has_transform() {
                let own = transform_matrix4(&style.full_transform(), style.transform_origin, b.width, b.height);
                mat4_mul(&mat4_mul(&mat4_translate(rect[0], rect[1], 0.0), &own), &mat4_translate(-rect[0], -rect[1], 0.0))
            } else { IDENTITY4 };
            Some(persp.map_or(base, |p| mat4_mul(&base, &p)))
        } else {
            persp
        };
        if preserve && child_ctx.is_some_and(|m| m != IDENTITY4) {
            self.with_corner_shape(corner, |p| p.paint_decorations(node, &style, &b, rect, visible, is_real));
            if pushed_clip_path {
                self.list.push(Item::PopClip);
                self.clips.pop();
                pushed_clip_path = false;
            }
            for p in pops.drain(..).rev() {
                self.list.push(p);
            }
            if popped_3d_clip {
                self.clips.pop();
                popped_3d_clip = false;
            }
            if popped_xf {
                self.xf.pop();
                popped_xf = false;
            }
            self.ctx3d.push(child_ctx);
            self.paint_children(node, &style, &b, rect, origin);
            self.ctx3d.pop();
        } else {
            self.ctx3d.push(child_ctx);
            self.paint_children(node, &style, &b, rect, origin);
            self.ctx3d.pop();
            self.with_corner_shape(corner, |p| p.paint_decorations(node, &style, &b, rect, visible, is_real));
        }

        // `clip-path` was pushed inside any layer/transform, so it MUST pop before `pops`
        // (LIFO), otherwise `PopClip` leaks outside `PopLayer` and pops an ancestor's clip.
        if pushed_clip_path {
            self.list.push(Item::PopClip);
            self.clips.pop();
        }
        for p in pops.into_iter().rev() {
            self.list.push(p);
        }
        if popped_3d_clip {
            self.clips.pop();
        }
        if popped_xf {
            self.xf.pop();
        }
        if vt_xf {
            self.list.push(Item::PopTransform);
            self.xf.pop();
        }
        if let Some(name) = vt_name {
            self.vt_ranges.push(crate::viewtx::NamedRange { name, rect, start: vt_start, end: self.list.items.len() });
        }
    }

    /// Runs `f` with every box it draws using `corner-shape`: `k`.
    fn with_corner_shape(&mut self, k: Option<f32>, f: impl FnOnce(&mut Self)) {
        let Some(k) = k else { return f(self) };
        let start = self.list.items.len();
        self.list.push(Item::PushCornerShape(k));
        f(self);
        if self.list.items.len() == start + 1 {
            // Nothing was drawn: keep the list free of empty scopes.
            self.list.items.pop();
        } else {
            self.list.push(Item::PopCornerShape);
        }
    }

    /// The `resize` grip and the outline, painted over the box's content.
    #[allow(clippy::too_many_arguments)]
    fn paint_decorations(&mut self, node: &LayoutNode, style: &ComputedStyle, b: &BoxLayout, rect: [f32; 4], visible: bool, is_real: bool) {
        let style = style.clone();
        let b = *b;
        // `resize` grip: three short diagonal rows of dots in the bottom-right corner.
        if visible && is_real && style.resize != rendrix_css::Resize::None && self.engine.resizable(node.id as NodeId).is_some() {
            let dark = style.color_scheme.is_dark(self.engine.dark);
            let ink = if dark { Color::rgba(1.0, 1.0, 1.0, 0.45) } else { Color::rgba(0.0, 0.0, 0.0, 0.4) };
            let (ex, ey) = (rect[0] + rect[2] - b.border[1] - 3.0, rect[1] + rect[3] - b.border[2] - 3.0);
            // A 3x3 grid, keeping the six dots on or below the anti-diagonal.
            for gx in 0..3 {
                for gy in 0..3 {
                    if gx + gy >= 2 {
                        let r = [ex - (2 - gx) as f32 * 3.5 - 1.5, ey - (2 - gy) as f32 * 3.5 - 1.5, 1.5, 1.5];
                        self.list.push(Item::Rect(RectItem { rect: r, radii: [0.75; 4], fill: Fill::Solid(ink), border: None }));
                    }
                }
            }
        }

        if visible && style.outline_width > 0.0 && !style.outline_color.is_transparent() && !matches!(style.outline_style, BorderStyle::None | BorderStyle::Hidden) {
            let outset = style.outline_offset + style.outline_width;
            let r = [
                rect[0] - outset,
                rect[1] - outset,
                (b.width + 2.0 * outset).max(0.0),
                (b.height + 2.0 * outset).max(0.0),
            ];
            // CSS UI 4: sharp corners (border-radius: 0) stay sharp; non-zero corners expand
            // by outline-offset + outline-width and clamp to >= 0.0.
            let radii = resolve_radii(&style, b.width, b.height)
                .map(|v| if v > 0.0 { (v + outset).max(0.0) } else { 0.0 });
            let s = [style.outline_style; 4];
            let border = Border { widths: [style.outline_width; 4], colors: shaded_border_colors(s, [style.outline_color; 4]), styles: s.map(border_style_code) };
            self.list.push(Item::Rect(RectItem { rect: r, radii, fill: Fill::None, border: Some(border) }));
        }
    }

    /// Items that cut a gradient `mask-image` out of the group below: a `destination-out`
    /// layer holding the gradient with its alpha (or luminance) inverted, tiled by `mask-size`,
    /// `mask-position`, `mask-repeat`, `mask-origin`, and `mask-clip`. Area outside `clip_area`
    /// or not covered by a tile is masked away.
    fn mask_gradient_items(&self, g: &BackgroundImage, style: &ComputedStyle, border_area: [f32; 4], origin_area: [f32; 4], clip_area: [f32; 4]) -> Vec<Item> {
        let luma = style.mask_mode == rendrix_css::MaskMode::Luminance;
        let invert = |stops: &[rendrix_css::GradientStop]| -> Vec<rendrix_css::GradientStop> {
            stops
                .iter()
                .map(|s| {
                    let keep = if luma {
                        (0.2126 * s.color.r + 0.7152 * s.color.g + 0.0722 * s.color.b) * s.color.a
                    } else {
                        s.color.a
                    };
                    rendrix_css::GradientStop { color: Color::rgba(0.0, 0.0, 0.0, (1.0 - keep).clamp(0.0, 1.0)), ..s.clone() }
                })
                .collect()
        };
        let inv = match g {
            BackgroundImage::LinearGradient { angle, stops, repeating, corner } => BackgroundImage::LinearGradient { angle: *angle, stops: invert(stops), repeating: *repeating, corner: *corner },
            BackgroundImage::RadialGradient { stops, circle, size, center, repeating } => BackgroundImage::RadialGradient { stops: invert(stops), circle: *circle, size: *size, center: *center, repeating: *repeating },
            BackgroundImage::ConicGradient { stops, from, center, repeating } => BackgroundImage::ConicGradient { stops: invert(stops), from: *from, center: *center, repeating: *repeating },
            BackgroundImage::Url(_) => return Vec::new(),
        };
        let mut out = vec![Item::PushLayer(LayerInfo { rect: border_area, opacity: 1.0, blend: rendrix_css::BlendMode::DestinationOut, ..Default::default() })];
        let (tw, th) = bg_tile_size(style.mask_size, origin_area, None);
        let ox = origin_area[0] + style.mask_position.0.resolve(origin_area[2] - tw).unwrap_or(0.0);
        let oy = origin_area[1] + style.mask_position.1.resolve(origin_area[3] - th).unwrap_or(0.0);
        let (rx, ry) = match style.mask_repeat {
            BackgroundRepeat::Repeat => (true, true),
            BackgroundRepeat::RepeatX => (true, false),
            BackgroundRepeat::RepeatY => (false, true),
            _ => (false, false),
        };
        let starts = |o: f32, t: f32, a0: f32, alen: f32, rep: bool| -> Vec<f32> {
            if !rep || t < 0.5 {
                return vec![o];
            }
            let mut s = o - ((o - a0) / t).ceil() * t;
            let mut v = Vec::new();
            while s < a0 + alen && v.len() < 256 {
                v.push(s);
                s += t;
            }
            v
        };
        let (xs, ys) = (starts(ox, tw, clip_area[0], clip_area[2], rx), starts(oy, th, clip_area[1], clip_area[3], ry));
        let solid = |r: [f32; 4]| Item::Rect(RectItem { rect: r, radii: [0.0; 4], fill: Fill::Solid(Color::BLACK), border: None });
        // Erase anything outside `clip_area` within `border_area`.
        let (bx0, by0, bx1, by1) = (border_area[0], border_area[1], border_area[0] + border_area[2], border_area[1] + border_area[3]);
        let (cx0, cy0, cx1, cy1) = (clip_area[0], clip_area[1], clip_area[0] + clip_area[2], clip_area[1] + clip_area[3]);
        if cy0 > by0 { out.push(solid([bx0, by0, border_area[2], cy0 - by0])); }
        if cy1 < by1 { out.push(solid([bx0, cy1, border_area[2], by1 - cy1])); }
        if cx0 > bx0 && cy1 > cy0 { out.push(solid([bx0, cy0, cx0 - bx0, cy1 - cy0])); }
        if cx1 < bx1 && cy1 > cy0 { out.push(solid([cx1, cy0, bx1 - cx1, cy1 - cy0])); }

        out.push(Item::PushClip { rect: clip_area, radius: 0.0 });
        for &ty in &ys {
            for &tx in &xs {
                if let Some(gr) = resolve_gradient(&inv, [tx, ty, tw, th]) {
                    out.push(Item::Rect(RectItem { rect: [tx, ty, tw, th], radii: [0.0; 4], fill: Fill::Gradient(gr), border: None }));
                }
            }
        }
        // Outside a non-repeating axis within `clip_area`, nothing shows.
        let (x0, x1) = (xs.first().copied().unwrap_or(ox), xs.last().copied().unwrap_or(ox) + tw);
        let (y0, y1) = (ys.first().copied().unwrap_or(oy), ys.last().copied().unwrap_or(oy) + th);
        if !ry {
            if y0 > cy0 {
                out.push(solid([cx0, cy0, clip_area[2], y0 - cy0]));
            }
            if y1 < cy1 {
                out.push(solid([cx0, y1, clip_area[2], cy1 - y1]));
            }
        }
        if !rx {
            let (top, bot) = (y0.max(cy0), y1.min(cy1));
            if x0 > cx0 && bot > top {
                out.push(solid([cx0, top, x0 - cx0, bot - top]));
            }
            if x1 < cx1 && bot > top {
                out.push(solid([x1, top, cx1 - x1, bot - top]));
            }
        }
        out.push(Item::PopClip);
        out.push(Item::PopLayer);
        out
    }

    fn paint_self(&mut self, node: &LayoutNode, style: &ComputedStyle, b: &BoxLayout, rect: [f32; 4]) {
        let id = node.id;
        let radii = resolve_radii(style, b.width, b.height);
        // Outer shadows, painted back-to-front.
        for sh in style.box_shadow.iter().rev().filter(|s| !s.inset) {
            if Self::color_visible(sh.color) {
                self.list.push(Item::Shadow(ShadowItem {
                    rect: [rect[0] + sh.dx - sh.spread, rect[1] + sh.dy - sh.spread, rect[2] + 2.0 * sh.spread, rect[3] + 2.0 * sh.spread],
                    radii: radii.map(|r| (r + sh.spread).max(0.0)),
                    blur: sh.blur,
                    color: sh.color,
                    inset: false,
                    // CSS draws no outer shadow inside the border box, which shows when the box is
                    // translucent. Under an opaque one it is left whole: no seam at soft edges.
                    hole: if style.background_color.a >= 1.0 { [0.0; 4] } else { rect },
                    hole_radii: radii,
                }));
            }
        }
        // Canvas background propagation: the root/body background is painted by the viewport.
        let propagated = id == self.root as u64 || Some(id as NodeId) == self.skip_body_bg;
        let has_border = style.border_width.iter().any(|w| *w > 0.0) && style.border_style.iter().any(|s| !matches!(s, BorderStyle::None | BorderStyle::Hidden));
        // A ready `border-image` replaces the border's styles (a failed one falls back to them).
        let border_image = self.border_image_ready(style);
        let border = if has_border && !border_image {
            Some(Border {
                widths: style.border_width,
                colors: shaded_border_colors(style.border_style, style.border_color),
                styles: style.border_style.map(border_style_code),
            })
        } else {
            None
        };
        // CSS paints the first layer on top, so draw the list back to front.
        // `background-blend-mode` blends each layer with the ones beneath it (and the colour)
        // inside an isolated group, so the element's backdrop is left out.
        let blending = style.background_blend_mode.iter().any(|m| *m != rendrix_css::BlendMode::Normal) && !style.background_images.is_empty();
        if blending {
            self.list.push(Item::PushLayer(LayerInfo { rect, opacity: 1.0, isolate: true, ..Default::default() }));
        }
        // With image layers the border must paint last, above the background.
        let (border, overlay) = if style.background_images.is_empty() { (border, None) } else { (None, border) };
        let colour_clip = layer_of(&style.background_clip, style.background_layer_count().max(1) - 1, BackgroundClip::BorderBox);
        if !propagated {
            let fill = if Self::color_visible(style.background_color) && colour_clip != BackgroundClip::Text { Fill::Solid(style.background_color) } else { Fill::None };
            if colour_clip == BackgroundClip::BorderBox || matches!(fill, Fill::None) {
                if !matches!(fill, Fill::None) || border.is_some() {
                    self.list.push(Item::Rect(RectItem { rect, radii, fill, border }));
                }
            } else {
                let (inner, inner_radii) = clip_box(colour_clip, style, rect, radii);
                self.list.push(Item::Rect(RectItem { rect: inner, radii: inner_radii, fill, border: None }));
                if border.is_some() {
                    self.list.push(Item::Rect(RectItem { rect, radii, fill: Fill::None, border }));
                }
            }
        } else if border.is_some() {
            self.list.push(Item::Rect(RectItem { rect, radii, fill: Fill::None, border }));
        }
        let (px, py, pw, ph) = (rect[0] + style.border_width[3], rect[1] + style.border_width[0], rect[2] - style.border_width[1] - style.border_width[3], rect[3] - style.border_width[0] - style.border_width[2]);
        // The canvas owns the colour of a propagated root/body background, but its image
        // layers still paint: over the whole canvas, so a page texture fills the viewport.
        let (area, img_radii) = if propagated {
            let canvas = self.clips[0];
            let x0 = px.min(canvas[0]);
            let y0 = py.min(canvas[1]);
            let x1 = (px + pw).max(canvas[0] + canvas[2]);
            let y1 = (py + ph).max(canvas[1] + canvas[3]);
            ([x0, y0, x1 - x0, y1 - y0], [0.0; 4])
        } else {
            ([px, py, pw, ph], radii)
        };
        for li in (0..style.background_layer_count()).rev() {
            let Some(img) = style.background_layer(li) else { continue };
            let clip = layer_of(&style.background_clip, li, BackgroundClip::BorderBox);
            if clip == BackgroundClip::Text {
                continue;
            }
            let mode = layer_of(&style.background_blend_mode, li, rendrix_css::BlendMode::Normal);
            if blending && mode != rendrix_css::BlendMode::Normal {
                self.list.push(Item::PushLayer(LayerInfo { rect, opacity: 1.0, blend: mode, ..Default::default() }));
            }
            let (bounds, corners) = if propagated { (area, img_radii) } else { clip_box(clip, style, rect, radii) };
            self.paint_background_layer(img, style, li, if propagated { area } else { rect }, bounds, corners, propagated);
            if blending && mode != rendrix_css::BlendMode::Normal {
                self.list.push(Item::PopLayer);
            }
        }
        if blending {
            self.list.push(Item::PopLayer);
        }
        for sh in style.box_shadow.iter().filter(|s| s.inset) {
            if Self::color_visible(sh.color) {
                let inner = [rect[0] + style.border_width[3], rect[1] + style.border_width[0], rect[2] - style.border_width[1] - style.border_width[3], rect[3] - style.border_width[0] - style.border_width[2]];
                self.list.push(Item::Shadow(ShadowItem {
                    rect: inner,
                    radii,
                    blur: sh.blur.max(0.5),
                    color: sh.color,
                    inset: true,
                    hole: [inner[0] + sh.dx + sh.spread, inner[1] + sh.dy + sh.spread, inner[2] - 2.0 * sh.spread, inner[3] - 2.0 * sh.spread],
                    hole_radii: [0.0; 4],
                }));
            }
        }
        if let Some(border) = overlay {
            self.list.push(Item::Rect(RectItem { rect, radii, fill: Fill::None, border: Some(border) }));
        }
        if border_image {
            self.paint_border_image(style, rect);
        }
    }

    /// True when the box has a `border-image` source that can paint now.
    fn border_image_ready(&self, style: &ComputedStyle) -> bool {
        match &style.border_image.source {
            None => false,
            Some(BackgroundImage::Url(u)) => self.engine.image_entry(u).is_some_and(|i| i.width > 0 && i.height > 0),
            Some(_) => true,
        }
    }

    /// `border-image`: the source cut into nine slices by `border-image-slice`, drawn into the
    /// border area (grown by `border-image-outset`, sized by `border-image-width`). Edges and
    /// the middle stretch, repeat, round or space per `border-image-repeat`; the middle draws
    /// only with `fill`. Gradients paint across the whole area, masked to the same regions.
    fn paint_border_image(&mut self, style: &ComputedStyle, rect: [f32; 4]) {
        use rendrix_css::{BorderImageRepeat as R, BorderImageValue as V};
        let bi = &style.border_image;
        let Some(src) = &bi.source else { return };
        let bw = style.border_width;
        let outset: [f32; 4] = std::array::from_fn(|i| match bi.outset[i] {
            V::Number(n) => n * bw[i],
            V::Dim(d) => d.resolve(0.0).unwrap_or(0.0),
            V::Auto => 0.0,
        });
        let outer = [rect[0] - outset[3], rect[1] - outset[0], rect[2] + outset[1] + outset[3], rect[3] + outset[0] + outset[2]];
        if outer[2] <= 0.0 || outer[3] <= 0.0 {
            return;
        }
        let (image, iw, ih) = match src {
            BackgroundImage::Url(u) => match self.engine.image_entry(u) {
                Some(e) => (Some(e.id), e.width as f32, e.height as f32),
                None => return,
            },
            _ => (None, outer[2], outer[3]),
        };
        // Slices in source pixels: top/bottom against the height, left/right against the width.
        let along = |i: usize| if i % 2 == 0 { ih } else { iw };
        let slice: [f32; 4] = std::array::from_fn(|i| {
            let v = match bi.slice[i] {
                V::Number(n) => n,
                V::Dim(d) => d.resolve(along(i)).unwrap_or(0.0),
                V::Auto => 0.0,
            };
            v.clamp(0.0, along(i))
        });
        let mut width: [f32; 4] = std::array::from_fn(|i| match bi.width[i] {
            V::Number(n) => n * bw[i],
            V::Dim(d) => d.resolve(if i % 2 == 0 { outer[3] } else { outer[2] }).unwrap_or(0.0),
            V::Auto => slice[i],
        });
        // Opposite widths that overlap scale down together.
        let f = (outer[2] / (width[1] + width[3]).max(1e-3)).min(outer[3] / (width[0] + width[2]).max(1e-3)).min(1.0);
        width = width.map(|w| w * f);
        let sx = [0.0, slice[3], (iw - slice[1]).max(slice[3]), iw];
        let sy = [0.0, slice[0], (ih - slice[2]).max(slice[0]), ih];
        let dx = [outer[0], outer[0] + width[3], outer[0] + outer[2] - width[1], outer[0] + outer[2]];
        let dy = [outer[1], outer[1] + width[0], outer[1] + outer[3] - width[2], outer[1] + outer[3]];
        // Tile positions and size along one axis for a region of length `len` filled with a
        // tile of natural length `tile`.
        let tiles = |mode: R, start: f32, len: f32, tile: f32| -> Vec<(f32, f32)> {
            if len <= 0.0 {
                return vec![];
            }
            if tile <= 0.0 || mode == R::Stretch {
                return vec![(start, len)];
            }
            match mode {
                R::Round => {
                    let n = (len / tile).round().max(1.0);
                    (0..n as usize).map(|k| (start + k as f32 * len / n, len / n)).collect()
                }
                R::Space => {
                    let n = (len / tile).floor();
                    if n < 1.0 {
                        return vec![];
                    }
                    let gap = (len - n * tile) / (n + 1.0);
                    (0..n as usize).map(|k| (start + gap + k as f32 * (tile + gap), tile)).collect()
                }
                _ => {
                    // Repeat: centred, clipped at both ends.
                    let n = (len / tile).ceil() as i32 | 1;
                    let first = start + (len - n as f32 * tile) / 2.0;
                    (0..n).map(|k| (first + k as f32 * tile, tile)).collect()
                }
            }
        };
        for j in 0..3 {
            for i in 0..3 {
                if i == 1 && j == 1 && !bi.fill {
                    continue;
                }
                let d = [dx[i], dy[j], dx[i + 1] - dx[i], dy[j + 1] - dy[j]];
                let sr = [sx[i], sy[j], sx[i + 1] - sx[i], sy[j + 1] - sy[j]];
                if d[2] <= 0.0 || d[3] <= 0.0 || sr[2] <= 0.0 || sr[3] <= 0.0 {
                    continue;
                }
                self.list.push(Item::PushClip { rect: d, radius: 0.0 });
                match image {
                    Some(img) => {
                        // Edge tiles keep the source's aspect at the edge's thickness; the middle
                        // takes its scale from the top and left edges.
                        let scale_x = if j == 1 && i != 1 { d[2] / sr[2] } else if i == 1 && j != 1 { d[3] / sr[3] } else if width[0] > 0.0 && slice[0] > 0.0 { width[0] / slice[0] } else { d[3] / sr[3] };
                        let scale_y = if i == 1 && j != 1 { d[3] / sr[3] } else if j == 1 && i != 1 { d[2] / sr[2] } else if width[3] > 0.0 && slice[3] > 0.0 { width[3] / slice[3] } else { d[2] / sr[2] };
                        let xs = if i == 1 { tiles(bi.repeat[0], d[0], d[2], sr[2] * scale_x) } else { vec![(d[0], d[2])] };
                        let ys = if j == 1 { tiles(bi.repeat[1], d[1], d[3], sr[3] * scale_y) } else { vec![(d[1], d[3])] };
                        let uv = [sr[0] / iw, sr[1] / ih, sr[2] / iw, sr[3] / ih];
                        for &(y, h) in &ys {
                            for &(x, w) in &xs {
                                self.list.push(Item::Image(ImageItem { image: img, rect: [x, y, w, h], radii: [0.0; 4], uv }));
                            }
                        }
                    }
                    None => {
                        if let Some(g) = resolve_gradient(src, outer) {
                            self.list.push(Item::Rect(RectItem { rect: outer, radii: [0.0; 4], fill: Fill::Gradient(g), border: None }));
                        }
                    }
                }
                self.list.push(Item::PopClip);
            }
        }
    }

    /// `background-clip: text`: the background layers that clip to text, painted through a
    /// mask of the element's glyphs (its own text and its descendants'). The mask is the
    /// normal paint of the content with everything but text dropped and the text made opaque;
    /// the background composites onto it with `source-in`.
    fn paint_text_clipped_background(&mut self, node: &LayoutNode, style: &ComputedStyle, b: &BoxLayout, rect: [f32; 4], origin: (f32, f32)) {
        let radii = resolve_radii(style, b.width, b.height);
        let (hits, scrolls) = (self.hits.len(), self.scrolls.len());
        self.list.push(Item::PushLayer(LayerInfo { rect, opacity: 1.0, isolate: true, ..Default::default() }));
        let start = self.list.items.len();
        let was = std::mem::replace(&mut self.text_mask, true);
        self.paint_content(node, style, b, rect, true);
        self.paint_children(node, style, b, rect, origin);
        self.text_mask = was;
        self.hits.truncate(hits);
        self.scrolls.truncate(scrolls);
        let painted = self.list.items.split_off(start);
        for item in painted {
            match item {
                Item::Text(t) => self.list.push(Item::Text(TextItem { content: Arc::new(opaque_text(&t.content)), ..t })),
                Item::PushClip { .. } | Item::PushEllipseClip { .. } | Item::PopClip | Item::PushTransform(_) | Item::PopTransform => self.list.push(item),
                _ => {}
            }
        }
        self.list.push(Item::PushLayer(LayerInfo { rect, opacity: 1.0, blend: rendrix_css::BlendMode::SourceIn, ..Default::default() }));
        let n = style.background_layer_count();
        if layer_of(&style.background_clip, n.max(1) - 1, BackgroundClip::BorderBox) == BackgroundClip::Text && Self::color_visible(style.background_color) {
            self.list.push(Item::Rect(RectItem { rect, radii, fill: Fill::Solid(style.background_color), border: None }));
        }
        for li in (0..style.background_layer_count()).rev() {
            let Some(img) = style.background_layer(li) else { continue };
            if layer_of(&style.background_clip, li, BackgroundClip::BorderBox) != BackgroundClip::Text {
                continue;
            }
            self.paint_background_layer(img, style, li, rect, rect, radii, false);
        }
        self.list.push(Item::PopLayer);
        self.list.push(Item::PopLayer);
    }

    /// `-webkit-text-stroke`: copies of the glyphs in the stroke colour, offset around a
    /// circle of the stroke width, beneath the fill. With a transparent fill the glyph
    /// interiors are erased again (`destination-out`), leaving outlined text.
    fn paint_text_stroke(&mut self, style: &ComputedStyle, content: &Arc<InlineContent>, x: f32, y: f32, width: f32, rect: [f32; 4]) {
        let w = style.text_stroke_width;
        let stroke = style.text_stroke_color.unwrap_or(style.color);
        if stroke.a <= 0.0 {
            return;
        }
        let tinted = |c: Color| {
            let runs = content
                .runs
                .iter()
                .map(|r| {
                    let mut s = (*r.style).clone();
                    s.color = c;
                    s.text_fill_color = None;
                    s.text_decoration.underline = false;
                    s.text_decoration.overline = false;
                    s.text_decoration.line_through = false;
                    InlineRun { text: r.text.clone(), style: Arc::new(s), node: r.node, is_break: r.is_break }
                })
                .collect();
            let mut out = InlineContent::new(runs, content.container.clone());
            out.float_wrap = content.float_wrap.clone();
            Arc::new(out)
        };
        let fill = style.text_fill_color.unwrap_or(style.color);
        let hollow = fill.a < 1.0;
        let pad = w * 2.0 + style.font_size;
        let area = [rect[0] - pad, rect[1] - pad, rect[2] + 2.0 * pad, rect[3] + 2.0 * pad];
        if hollow {
            self.list.push(Item::PushLayer(LayerInfo { rect: area, opacity: 1.0, isolate: true, ..Default::default() }));
        }
        let ring = tinted(stroke);
        let steps = if w <= 1.5 { 8 } else { 16 };
        // A real stroke is centred on the outline. Over an opaque fill only the outer half
        // shows; hollow text loses the inner half to the erase, so reach the full width out.
        let r = if hollow { w } else { w * 0.5 };
        for k in 0..steps {
            let a = std::f32::consts::TAU * k as f32 / steps as f32;
            self.list.push(Item::Text(TextItem { content: ring.clone(), x: x + r * a.cos(), y: y + r * a.sin(), width }));
        }
        if hollow {
            self.list.push(Item::PushLayer(LayerInfo { rect: area, opacity: 1.0, blend: rendrix_css::BlendMode::DestinationOut, ..Default::default() }));
            self.list.push(Item::Text(TextItem { content: tinted(Color::WHITE), x, y, width }));
            self.list.push(Item::PopLayer);
            self.list.push(Item::PopLayer);
        }
    }

    fn paint_background_layer(&mut self, img: &BackgroundImage, style: &ComputedStyle, layer: usize,
                              rect: [f32; 4], clip: [f32; 4], radii: [f32; 4], propagated: bool) {
        use rendrix_css::BackgroundAttachment::{Fixed, Scroll};
        let origin = layer_of(&style.background_origin, layer, BackgroundClip::PaddingBox);
        let area = if layer_of(&style.background_attachment, layer, Scroll) == Fixed {
            [0.0, 0.0, self.list.width, self.list.height]
        } else if propagated {
            rect
        } else {
            clip_box(origin, style, rect, [0.0; 4]).0
        };
        let image = match img {
            BackgroundImage::Url(url) => {
                let Some(entry) = self.engine.image_entry(url) else { return };
                if entry.width == 0 || entry.height == 0 { return; }
                Some((entry.id, (entry.width as f32, entry.height as f32)))
            }
            _ => None,
        };
        let tiles = Tiles::new(area, clip,
            layer_of(&style.background_size, layer, BackgroundSize::Auto),
            layer_of(&style.background_position, layer, (Dim::Percent(0.0), Dim::Percent(0.0))),
            style.background_tiles(layer),
            image.map(|(_, size)| size));
        if tiles.xs.is_empty() || tiles.ys.is_empty() { return; }
        let exact = tiles.xs.len() == 1 && tiles.ys.len() == 1 && [tiles.xs[0], tiles.ys[0], tiles.w, tiles.h] == clip;
        if !exact {
            self.list.push(Item::PushClip { rect: clip, radius: radii[0] });
        }
        let corners = if exact { radii } else { [0.0; 4] };
        for rect in tiles.rects() {
            if let Some((id, _)) = image {
                self.list.push(Item::Image(ImageItem { image: id, rect, radii: corners, uv: [0.0, 0.0, 1.0, 1.0] }));
            } else if let Some(g) = resolve_gradient(img, rect) {
                self.list.push(Item::Rect(RectItem { rect, radii: corners, fill: Fill::Gradient(g), border: None }));
            }
        }
        if !exact { self.list.push(Item::PopClip); }
    }

    fn paint_content(&mut self, node: &LayoutNode, style: &ComputedStyle, b: &BoxLayout, rect: [f32; 4], visible: bool) {
        let engine = self.engine;
        let content_x = rect[0] + b.border[3] + b.padding[3];
        let content_y = rect[1] + b.border[0] + b.padding[0];
        let content_w = (b.width - b.border[1] - b.border[3] - b.padding[1] - b.padding[3]).max(0.0);
        let content_h = (b.height - b.border[0] - b.border[2] - b.padding[0] - b.padding[2]).max(0.0);
        // Single-line inputs centre their text vertically (the clip stays the content box).
        let text_dy = if node.id & ANON == 0 && engine.doc.tag(node.id as NodeId) == Some("input") && matches!(node.kind, LayoutKind::Text(_)) {
            crate::single_line_offset(style, content_h)
        } else {
            0.0
        };
        match &node.kind {
            LayoutKind::Text(content) => {
                let is_real = node.id & ANON == 0;
                let dom = if is_real { Some(node.id as NodeId) } else { None };
                let control = dom.filter(|d| engine.doc.is_text_control(*d) || engine.doc.tag(*d) == Some("textarea"));
                let is_input = control.is_some_and(|c| engine.doc.tag(c) == Some("input"));
                let is_textarea = control.is_some_and(|c| engine.doc.tag(c) == Some("textarea"));
                let is_password = is_input
                    && control.is_some_and(|c| engine.doc.get_attr(c, "type").is_some_and(|t| t.eq_ignore_ascii_case("password")));
                let mut tx = content_x;
                let mut ty_scroll = 0.0f32;
                let mut textarea_max_y = 0.0f32;
                let mut textarea_para_h = 0.0f32;
                let mut clipped = false;
                if let Some(c) = control {
                    self.list.push(Item::PushClip { rect: [content_x, content_y, content_w, content_h], radius: 0.0 });
                    clipped = true;
                    let focused = engine.doc.element(c).is_some_and(|e| e.flags.focus);
                    if focused && is_input {
                        // Keep the caret inside the visible field (mapping password char offsets to `•` bytes).
                        let raw_sel = engine.doc.element(c).unwrap().form.selection_end;
                        let val = engine.doc.value(c);
                        let disp_sel = crate::value_byte_to_display_byte(&val, raw_sel, is_password);
                        let (cx, _, _) = engine.caret_geometry(content, None, disp_sel);
                        tx -= engine.input_scroll(c, cx, content_w);
                    } else if is_textarea {
                        // Vertical scrolling for `<textarea>`: register as a scroll container and
                        // keep the caret inside the viewport when focused.
                        let (para_h, caret_y_h) = {
                            let mut ts = engine.text_borrow();
                            let para = ts.paragraph(content, Some(content_w));
                            let ch = if focused {
                                let sel = engine.doc.element(c).unwrap().form.selection_end;
                                let fallback_h = content.container.line_height.resolve(content.container.font_size);
                                let (_, cy, lh) = ts.caret_in(&para, sel, fallback_h);
                                Some((cy, lh))
                            } else {
                                None
                            };
                            (para.height, ch)
                        };
                        textarea_para_h = para_h;
                        textarea_max_y = (para_h - content_h).max(0.0);
                        let (_, mut sy) = engine.scroll_offset(c, 0.0, textarea_max_y);
                        if let Some((cy, lh)) = caret_y_h {
                            let orig_sy = sy;
                            if cy < sy {
                                sy = cy;
                            } else if cy + lh > sy + content_h {
                                sy = (cy + lh - content_h).min(textarea_max_y);
                            }
                            sy = sy.clamp(0.0, textarea_max_y);
                            if (sy - orig_sy).abs() > 0.01 {
                                engine.scroll.borrow_mut().insert(c, (0.0, sy));
                            }
                        }
                        ty_scroll = sy;
                        let cur_xf = self.cur_xf();
                        let inv = if cur_xf == IDENTITY { None } else { mat_invert(cur_xf) };
                        self.scrolls.push(ScrollInfo {
                            node: c,
                            rect: [content_x, content_y, content_w, content_h],
                            clip: self.cur_clip(),
                            max_x: 0.0,
                            max_y: textarea_max_y,
                            inv,
                        });
                    }
                }
                let content_y_base = content_y;
                let content_y = content_y + text_dy - ty_scroll;
                let vertical = style.writing_mode.is_vertical();
                let width = if is_input {
                    1.0e5
                } else if vertical {
                    content_h
                } else {
                    content_w
                };
                // `text-overflow: ellipsis` truncates single-line text with `…` when it
                // would overflow the content box (controls keep their own scrolling).
                let display_content: Arc<InlineContent> = if control.is_none() {
                    clamp_content(&ellipsize_content(content, width, engine), width, engine)
                } else {
                    content.clone()
                };
                // In `vertical-rl` / `sideways-rl`, block-start is the right edge of the box.
                if vertical && style.writing_mode.is_rl() {
                    let block_w = engine.text_borrow().paragraph(&display_content, Some(width)).height;
                    tx = content_x + (content_w - block_w).max(0.0);
                }
                // So do buttons, whatever makes them taller than their label.
                let button = dom.is_some_and(|d| engine.doc.tag(d) == Some("button")) && !matches!(style.display, rendrix_css::Display::Flex | rendrix_css::Display::InlineFlex | rendrix_css::Display::Grid | rendrix_css::Display::InlineGrid);
                let content_y = if button {
                    let h = engine.text_borrow().paragraph(&display_content, Some(width)).height;
                    content_y + ((content_h - h) * 0.5).max(0.0)
                } else {
                    content_y
                };
                if visible {
                    // `text-shadow` renders as shadow-tinted copies beneath the text
                    // Blur only the tinted glyph layer, keeping the foreground sharp.
                    for sh in style.text_shadow.iter().rev() {
                        if sh.color.a <= 0.0 || self.text_mask {
                            continue;
                        }
                        let col = sh.color;
                        if sh.blur > 0.0 {
                            let sigma = sh.blur * 0.5;
                            let pad = (3.0 * sigma).ceil();
                            self.list.push(Item::PushLayer(LayerInfo {
                                rect: [content_x + sh.dx - pad, content_y + sh.dy - pad,
                                       content_w + 2.0 * pad, content_h + 2.0 * pad],
                                opacity: 1.0,
                                filter: vec![rendrix_css::FilterOp::Blur(sigma)],
                                ..Default::default()
                            }));
                        }
                        let runs = display_content
                            .runs
                            .iter()
                            .map(|r| {
                                let mut s = (*r.style).clone();
                                s.color = col;
                                s.text_fill_color = None;
                                InlineRun { text: r.text.clone(), style: Arc::new(s), node: r.node, is_break: r.is_break }
                            })
                            .collect::<Vec<_>>();
                        let mut shadow = InlineContent::new(runs, display_content.container.clone());
                        shadow.float_wrap = display_content.float_wrap.clone();
                        self.list.push(Item::Text(TextItem { content: Arc::new(shadow), x: tx + sh.dx, y: content_y + sh.dy, width }));
                        if sh.blur > 0.0 {
                            self.list.push(Item::PopLayer);
                        }
                    }
                    if style.text_stroke_width > 0.0 && !self.text_mask {
                        self.paint_text_stroke(style, &display_content, tx, content_y, width, rect);
                    }
                    self.list.push(Item::Text(TextItem { content: display_content.clone(), x: tx, y: content_y, width }));
                }
                // Text selection + caret for focused text controls.
                if let (Some(c), true) = (control, visible) {
                    let el = engine.doc.element(c).unwrap();
                    if el.flags.focus {
                        let (raw_s, raw_e) = (el.form.selection_start, el.form.selection_end);
                        let val = engine.doc.value(c);
                        let s = crate::value_byte_to_display_byte(&val, raw_s, is_password);
                        let e = crate::value_byte_to_display_byte(&val, raw_e, is_password);
                        let w = if is_input { None } else { Some(content_w) };
                        let show_caret = engine.caret_visible() && s == e;
                        if s != e || show_caret {
                            // One paragraph lookup serves selection geometry and the caret
                            // (previously each query re-hashed the full text for its own lookup).
                            let mut ts = engine.text_borrow();
                            let para = ts.paragraph(content, w);
                            if s != e {
                                let sel_col = style.accent_color.unwrap_or(rendrix_css::DEFAULT_ACCENT).with_alpha_mul(0.32);
                                for r in ts.selection_rects_in(&para, s, e) {
                                    self.list.push(Item::Rect(RectItem { rect: [tx + r[0], content_y + r[1], r[2], r[3]], radii: [0.0; 4], fill: Fill::Solid(sel_col), border: None }));
                                }
                            }
                            if show_caret {
                                let fallback_h = content.container.line_height.resolve(content.container.font_size);
                                let (cx, cy, ch) = ts.caret_in(&para, e, fallback_h);
                                let col = style.caret_color.unwrap_or(style.color);
                                let cw = (style.font_size / 12.0).clamp(1.25, 2.0);
                                self.list.push(Item::Rect(RectItem { rect: [tx + cx, content_y + cy, cw, ch], radii: [cw * 0.5; 4], fill: Fill::Solid(col), border: None }));
                            }
                        }
                    }
                }
                if is_textarea && visible && textarea_max_y > 0.5 && style.scrollbar_width != rendrix_css::ScrollbarWidth::None {
                    let track = (content_h - 4.0).max(1.0);
                    let thumb = (content_h / textarea_para_h * track).clamp(20.0_f32.min(track), track);
                    let ty = content_y_base + 2.0 + (ty_scroll / textarea_max_y) * (track - thumb);
                    let sw = if style.scrollbar_width == rendrix_css::ScrollbarWidth::Thin { 4.0 } else { 6.0 };
                    let dark = style.color_scheme.is_dark(engine.dark);
                    let default_thumb = if dark { Color::rgba(1.0, 1.0, 1.0, 0.36) } else { Color::rgba(0.0, 0.0, 0.0, 0.34) };
                    let (thumb_c, track_c) = style.scrollbar_color.unwrap_or((default_thumb, Color::TRANSPARENT));
                    let sx = content_x + content_w - sw - 2.0;
                    if track_c.a > 0.0 {
                        self.list.push(Item::Rect(RectItem { rect: [sx, content_y_base + 2.0, sw, track], radii: [sw / 2.0; 4], fill: Fill::Solid(track_c), border: None }));
                    }
                    self.list.push(Item::Rect(RectItem { rect: [sx, ty, sw, thumb], radii: [sw / 2.0; 4], fill: Fill::Solid(thumb_c), border: None }));
                }
                if clipped {
                    self.list.push(Item::PopClip);
                }
                // Hit regions for inline elements nested in the paragraph.
                // Guarded by an O(runs) check so plain text blocks (~95%) and `<input>` controls
                // skip an unnecessary paragraph cache lookup (and `<input>` cache miss) every frame.
                if display_content.runs.iter().any(|r| r.node != node.id && r.node & ANON == 0) {
                    let para = engine.text_borrow().paragraph(&display_content, Some(width));
                    let inline_len = if width > 0.0 && width < 1.0e4 { width } else { para.width };
                    for seg in &para.segments {
                        let Some(run) = display_content.runs.get(seg.run) else { continue };
                        if run.node != node.id && run.node & ANON == 0 {
                            let r = match style.writing_mode {
                                rendrix_css::WritingMode::HorizontalTb => [tx + seg.x, content_y + seg.line_top, seg.w, seg.line_height],
                                rendrix_css::WritingMode::VerticalRl | rendrix_css::WritingMode::SidewaysRl => {
                                    [tx + para.height - (seg.line_top + seg.line_height), content_y + seg.x, seg.line_height, seg.w]
                                }
                                rendrix_css::WritingMode::VerticalLr => [tx + seg.line_top, content_y + seg.x, seg.line_height, seg.w],
                                rendrix_css::WritingMode::SidewaysLr => [tx + seg.line_top, content_y + inline_len - (seg.x + seg.w), seg.line_height, seg.w],
                            };
                            self.add_hit(run.node as NodeId, r, &run.style);
                        }
                    }
                }
            }
            LayoutKind::Replaced { .. } => {
                if !visible {
                    return;
                }
                let tag = node.id as NodeId;
                if engine.doc.tag(tag) == Some("img") {
                    if let Some(img) = engine.doc.get_attr(tag, "src").and_then(|s| engine.image_entry(s)) {
                        let radii = resolve_radii(style, b.width, b.height);
                        if let Some(item) = replaced_quad(img.id, img.width as f32, img.height as f32, [content_x, content_y, content_w, content_h], radii, style) {
                            self.list.push(item);
                        }
                    }
                }
                // A playing <video>: its current picture is a GPU texture keyed by the node, so it
                // paints exactly like <img> — intrinsic size from the frame (which layout already
                // used) and the same `object-fit` geometry.
                if engine.doc.tag(tag) == Some("video") {
                    if let Some((vw, vh)) = engine.video_size(tag) {
                        let radii = resolve_radii(style, b.width, b.height);
                        if let Some(item) = replaced_quad(rendrix_gfx::video_image_id(tag), vw as f32, vh as f32, [content_x, content_y, content_w, content_h], radii, style) {
                            self.list.push(item);
                        }
                    }
                }
                // Inline `<svg>`: rasterized on the CPU at the content-box size (viewBox
                // letterboxing happens inside the rasterizer) and composited as one
                // textured quad, so clips/transforms/opacity apply like any image.
                // The raster is cached by markup + size; DOM or layout changes re-rasterize.
                if engine.doc.tag(tag) == Some("svg") {
                    if content_w > 0.0 && content_h > 0.0 {
                        let mut html = engine.doc.outer_html(tag);
                        // The rasterizer has no cascade: hand it the element's own colour.
                        if html.contains("currentColor") {
                            let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                            let color = format!("#{:02x}{:02x}{:02x}{:02x}", c(style.color.r), c(style.color.g), c(style.color.b), c(style.color.a));
                            html = html.replace("currentColor", &color);
                        }
                        let px = |v: f32| (v * engine.scale).round().clamp(1.0, 2048.0) as u32;
                        let (tw, th) = (px(content_w), px(content_h));
                        if let Some(img) = engine.inline_svg_entry(tag, &html, tw, th, style.color) {
                            let radii = resolve_radii(style, b.width, b.height);
                            self.list.push(Item::Image(ImageItem { image: img.id, rect: [content_x, content_y, content_w, content_h], radii, uv: [0.0, 0.0, 1.0, 1.0] }));
                        }
                    }
                }
                // 3D scene viewport (R6.2 v1): `<rendrix-scene>` or `<canvas data-3d>`
                // hosts the GPU scene registered under this node's id. The scene takes
                // over the surface (no 2D bitmap composite for data-3d canvases) and
                // composites into the border-box rect.
                let is_scene = engine.doc.tag(tag) == Some("rendrix-scene")
                    || (engine.doc.tag(tag) == Some("canvas") && engine.doc.has_attr(tag, "data-3d"));
                if is_scene {
                    if rect[2] > 0.0 && rect[3] > 0.0 {
                        self.list.push(Item::Scene3D(Scene3DItem { scene_id: tag as u64, rect }));
                    }
                // Canvas 2D (A3): composite the GPU target as a plain textured quad. Clips,
                // transforms and opacity apply through the shared flatten path; the intrinsic
                // size comes from the width/height attributes (default 300x150). Zero-area
                // canvases emit nothing and own no texture.
                } else if engine.doc.tag(tag) == Some("canvas") {
                    let dim = |name: &str, def: f32| {
                        engine
                            .doc
                            .get_attr(tag, name)
                            .and_then(|v| v.trim().parse::<f32>().ok())
                            .map(|v| v.max(0.0))
                            .unwrap_or(def)
                    };
                    if dim("width", 300.0) > 0.0 && dim("height", 150.0) > 0.0 && content_w > 0.0 && content_h > 0.0 {
                        let radii = resolve_radii(style, b.width, b.height);
                        self.list.push(Item::Image(ImageItem {
                            image: canvas_image_id(tag),
                            rect: [content_x, content_y, content_w, content_h],
                            radii,
                            uv: [0.0, 0.0, 1.0, 1.0],
                        }));
                    }
                    // Drain this canvas from the pending set: its draws are now displayed.
                    engine.canvases.note_painted(tag);
                }
            }
            LayoutKind::Box => {
                if !visible || node.id & ANON != 0 {
                    return;
                }
                let id = node.id as NodeId;
                // Range track and thumb.
                if let Some(range) = engine.doc.range_state(id).filter(|_| node.style.appearance != rendrix_css::Appearance::None) {
                    let disabled = engine.doc.has_attr(id, "disabled");
                    let accent = if disabled { Color::rgba(0.68, 0.68, 0.68, 1.0) } else { node.style.accent_color.unwrap_or(rendrix_css::DEFAULT_ACCENT) };
                    let rest = if node.style.color_scheme.is_dark(engine.dark) { Color::rgba(0.33, 0.33, 0.35, 1.0) } else { Color::rgba(0.82, 0.82, 0.84, 1.0) };
                    let axis = RangeAxis::of(&node.style, [content_x, content_y, content_w, content_h]);
                    let (thumb, near) = axis.thumb(range.fraction() as f32);
                    let track = 4.0f32.min(axis.cross);
                    let mid = axis.cross_start + axis.cross / 2.0;
                    // A rectangle given along the track (position, length) and across it (thickness).
                    let rect = |at: f32, len: f32, thick: f32| if axis.vertical { [mid - thick / 2.0, at, thick, len] } else { [at, mid - thick / 2.0, len, thick] };
                    let bar = |at: f32, len: f32, fill: Color| Item::Rect(RectItem { rect: rect(at, len, track), radii: [track / 2.0; 4], fill: Fill::Solid(fill), border: None });
                    self.list.push(bar(axis.start, axis.length, rest));
                    let centre = near + thumb / 2.0;
                    // The filled part runs from the minimum end to the thumb.
                    let (from, len) = if axis.reversed { (centre, axis.start + axis.length - centre) } else { (axis.start, centre - axis.start) };
                    self.list.push(bar(from, len, accent));
                    self.list.push(Item::Rect(RectItem { rect: rect(near, thumb, thumb), radii: [thumb / 2.0; 4], fill: Fill::Solid(accent), border: None }));
                    return;
                }
                // Checkbox / radio marks.
                if engine.doc.tag(id) == Some("input") && engine.doc.is_checked(id) && node.style.appearance != rendrix_css::Appearance::None {
                    let ty = engine.doc.get_attr(id, "type").unwrap_or("").to_ascii_lowercase();
                    // AccentColorText: white on dark accents, black on light ones.
                    let accent = node.style.accent_color.unwrap_or(rendrix_css::DEFAULT_ACCENT);
                    let white = Fill::Solid(if accent.contrast(Color::WHITE) >= accent.contrast(Color::BLACK) { Color::WHITE } else { Color::BLACK });
                    if ty == "checkbox" {
                        // A centred checkmark built from two rotated bars meeting cleanly at one shared vertex.
                        let (cx, cy, s) = (content_x + content_w / 2.0, content_y + content_h / 2.0, content_w.min(content_h));
                        let thick = (s * 0.15).max(1.5);
                        let (vx, vy) = (cx - s * 0.08, cy + s * 0.18);
                        let short_len = s * 0.28 + thick * 0.5;
                        let long_len = s * 0.50 + thick * 0.5;
                        let bar = |angle: f32, x0: f32, y0: f32, len: f32| {
                            let m = mat_mul([1.0, 0.0, 0.0, 1.0, x0, y0], transform_matrix(&[rendrix_css::TransformOp::Rotate(angle)], (Dim::Px(0.0), Dim::Px(0.0)), 0.0, 0.0));
                            (m, len)
                        };
                        let d = std::f32::consts::FRAC_1_SQRT_2;
                        let short_start_x = vx - (s * 0.28) * d;
                        let short_start_y = vy - (s * 0.28) * d;
                        let long_start_x = vx - (thick * 0.25) * d;
                        let long_start_y = vy + (thick * 0.25) * d;
                        for (m, len) in [
                            bar(std::f32::consts::FRAC_PI_4, short_start_x, short_start_y, short_len),
                            bar(-std::f32::consts::FRAC_PI_4, long_start_x, long_start_y, long_len),
                        ] {
                            self.list.push(Item::PushTransform(m));
                            self.list.push(Item::Rect(RectItem { rect: [0.0, -thick / 2.0, len, thick], radii: [thick / 2.0; 4], fill: white.clone(), border: None }));
                            self.list.push(Item::PopTransform);
                        }
                    } else if ty == "radio" {
                        let d = content_w.min(content_h) * 0.4;
                        self.list.push(Item::Rect(RectItem { rect: [content_x + (content_w - d) / 2.0, content_y + (content_h - d) / 2.0, d, d], radii: [d / 2.0; 4], fill: white, border: None }));
                    }
                }
            }
        }
    }

    /// The boxes of the element children of a `liquid-glass(merge …)` container, relative to it.
    /// A rotated child counts with its bounding box.
    fn glass_shapes(&self, node: &LayoutNode, b: &BoxLayout, rect: [f32; 4]) -> Vec<GlassShape> {
        let (max_x, max_y) = ((b.content_width - b.width).max(0.0), (b.content_height - b.height).max(0.0));
        let (sx, sy) = if node.style.clips_overflow() { self.engine.scroll_offset(node.id as NodeId, max_x, max_y) } else { (0.0, 0.0) };
        node.children
            .iter()
            .filter(|c| c.id & ANON == 0 && c.style.visibility == Visibility::Visible)
            .filter_map(|c| {
                let k = self.res.boxes.get(&c.id)?;
                let placed = self.sticky_rect(c.id, &c.style, [rect[0] - sx + k.x, rect[1] - sy + k.y, k.width, k.height]);
                let (x, y) = (placed[0] - rect[0], placed[1] - rect[1]);
                let (mut shape, mut radii) = ([x, y, k.width, k.height], resolve_radii(&c.style, k.width, k.height));
                if c.style.has_transform() {
                    let m = crate::motion::box_transform(&c.style, shape);
                    shape = aabb(m, shape);
                    let scale = (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
                    radii = radii.map(|r| r * scale);
                }
                (shape[2] > 0.0 && shape[3] > 0.0).then_some(GlassShape { rect: shape, radii })
            })
            .collect()
    }

    fn paint_children(&mut self, node: &LayoutNode, style: &ComputedStyle, b: &BoxLayout, rect: [f32; 4], _origin: (f32, f32)) {
        if node.children.is_empty() {
            return;
        }
        let engine = self.engine;
        let clips = style.clips_overflow() && node.id & ANON == 0 || node.id == self.root as u64;
        let is_root = node.id == self.root as u64;
        let mut child_origin = (rect[0], rect[1]);
        let mut pushed_clip = false;
        let mut root_max_x = 0.0f32;
        let mut root_max_y = 0.0f32;
        if clips && !is_root {
            let inner = [rect[0] + b.border[3], rect[1] + b.border[0], (rect[2] - b.border[1] - b.border[3]).max(0.0), (rect[3] - b.border[0] - b.border[2]).max(0.0)];
            let r = resolve_radii(style, b.width, b.height);
            let inner_r = (r[0] - b.border[0].max(b.border[3])).max(0.0);
            self.list.push(Item::PushClip { rect: inner, radius: inner_r });
            let c = intersect(self.cur_clip(), aabb(self.cur_xf(), inner));
            self.clips.push(c);
            pushed_clip = true;
            let scrollable_x = matches!(style.overflow_x, Overflow::Scroll | Overflow::Auto);
            let scrollable_y = matches!(style.overflow_y, Overflow::Scroll | Overflow::Auto);
            if scrollable_x || scrollable_y {
                let max_x = if scrollable_x { (b.content_width - inner[2]).max(0.0) } else { 0.0 };
                let max_y = if scrollable_y { (b.content_height - inner[3]).max(0.0) } else { 0.0 };
                let (sx, sy) = engine.scroll_offset(node.id as NodeId, max_x, max_y);
                child_origin = (rect[0] - sx, rect[1] - sy);
                let cur_xf = self.cur_xf();
                let inv = if cur_xf == IDENTITY { None } else { mat_invert(cur_xf) };
                self.scrolls.push(ScrollInfo { node: node.id as NodeId, rect: inner, clip: self.cur_clip(), max_x, max_y, inv });
            }
        }
        if is_root {
            root_max_x = if matches!(style.overflow_x, Overflow::Hidden | Overflow::Clip) { 0.0 } else { (b.content_width.max(b.width) - self.list.width).max(0.0) };
            root_max_y = if matches!(style.overflow_y, Overflow::Hidden | Overflow::Clip) { 0.0 } else { (b.content_height.max(b.height) - self.list.height).max(0.0) };
            let (sx, sy) = engine.scroll_offset(node.id as NodeId, root_max_x, root_max_y);
            child_origin = (rect[0] - sx, rect[1] - sy);
            self.scrolls.push(ScrollInfo { node: node.id as NodeId, rect: [0.0, 0.0, self.list.width, self.list.height], clip: [0.0, 0.0, self.list.width, self.list.height], max_x: root_max_x, max_y: root_max_y, inv: None });
        }

        // Stacking: negative z, in-flow, positioned/z=0, positive z.
        // Out-of-flow boxes are appended to their containing block's `children` by the box builder,
        // so when any child is out of flow we break equal-(group, z) ties by DOM tree order
        // (CSS 2.1 Appendix E) instead of the box-tree child index.
        let mut order: Vec<(i32, i32, usize)> = Vec::with_capacity(node.children.len());
        let mut has_out_of_flow = false;
        for (i, c) in node.children.iter().enumerate() {
            let cs = &c.style;
            if cs.is_out_of_flow() {
                has_out_of_flow = true;
            }
            let positioned = cs.position != rendrix_css::Position::Static || cs.creates_stacking_context() || (c.id & ANON == 0 && engine.effect(c.id as NodeId).is_some());
            let z = if positioned { cs.z_index.unwrap_or(0) } else { 0 };
            let group = if !positioned { 1 } else if z < 0 { 0 } else if z == 0 { 2 } else { 3 };
            order.push((group, if group == 0 || group == 3 { z } else { 0 }, i));
        }
        if has_out_of_flow && order.len() > 1 {
            // Precompute DOM ancestor paths once (O(N * depth)) instead of allocating two Vecs
            // on every sort comparison (O(N log N * depth)).
            let mut sibling_pos: std::collections::HashMap<NodeId, u32> = std::collections::HashMap::new();
            let mut indexed_parents: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
            let doc = &engine.doc;
            let origins: Vec<(NodeId, u8, Vec<NodeId>)> = node
                .children
                .iter()
                .map(|c| {
                    let (nid, rank) = crate::boxtree::anon_origin(c.id);
                    let mut path = Vec::new();
                    if doc.is_alive(nid) {
                        let mut cur = Some(nid);
                        while let Some(id) = cur {
                            path.push(id);
                            cur = doc.parent(id);
                        }
                        path.reverse();
                    }
                    (nid, rank, path)
                })
                .collect();
            order.sort_by(|&(ga, za, ia), &(gb, zb, ib)| {
                ga.cmp(&gb).then_with(|| za.cmp(&zb)).then_with(|| {
                    let (na, ra, ref path_a) = origins[ia];
                    let (nb, rb, ref path_b) = origins[ib];
                    if na == nb {
                        return ra.cmp(&rb).then_with(|| ia.cmp(&ib));
                    }
                    if path_a.is_empty() || path_b.is_empty() {
                        return ia.cmp(&ib);
                    }
                    let mut common = 0;
                    let limit = path_a.len().min(path_b.len());
                    while common < limit && path_a[common] == path_b[common] {
                        common += 1;
                    }
                    if common == 0 {
                        return ia.cmp(&ib);
                    }
                    if common == path_a.len() {
                        return if ra == 2 { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less };
                    }
                    if common == path_b.len() {
                        return if rb == 2 { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
                    }
                    let lca = path_a[common - 1];
                    if indexed_parents.insert(lca) {
                        for (pos, ch) in doc.children(lca).enumerate() {
                            sibling_pos.insert(ch, pos as u32);
                        }
                    }
                    let pa = sibling_pos.get(&path_a[common]).copied().unwrap_or(u32::MAX);
                    let pb = sibling_pos.get(&path_b[common]).copied().unwrap_or(u32::MAX);
                    pa.cmp(&pb).then_with(|| ia.cmp(&ib))
                })
            });
        } else {
            order.sort();
        }
        let merges = rendrix_css::liquid_glass(&style.backdrop_filter).is_some_and(|g| g.merge.is_some());
        let outer = std::mem::replace(&mut self.in_glass, merges);
        for (_, _, i) in order {
            self.paint_node(&node.children[i], child_origin, (b.width, b.height));
        }
        self.in_glass = outer;

        if (pushed_clip || is_root) && style.scrollbar_width != rendrix_css::ScrollbarWidth::None {
            let (inner, scrollable_x, scrollable_y, content_w, content_h, max_x, max_y) = if is_root {
                (
                    [0.0, 0.0, self.list.width, self.list.height],
                    root_max_x > 0.5,
                    root_max_y > 0.5,
                    b.content_width.max(b.width),
                    b.content_height.max(b.height),
                    root_max_x,
                    root_max_y,
                )
            } else {
                let inner = [rect[0] + b.border[3], rect[1] + b.border[0], (rect[2] - b.border[1] - b.border[3]).max(0.0), (rect[3] - b.border[0] - b.border[2]).max(0.0)];
                let sx = matches!(style.overflow_x, Overflow::Scroll | Overflow::Auto);
                let sy = matches!(style.overflow_y, Overflow::Scroll | Overflow::Auto);
                (
                    inner,
                    sx,
                    sy,
                    b.content_width,
                    b.content_height,
                    if sx { (b.content_width - inner[2]).max(0.0) } else { 0.0 },
                    if sy { (b.content_height - inner[3]).max(0.0) } else { 0.0 },
                )
            };
            let w = if style.scrollbar_width == rendrix_css::ScrollbarWidth::Thin { 4.0 } else { 6.0 };
            let dark = style.color_scheme.is_dark(engine.dark);
            let default_thumb = if dark { Color::rgba(1.0, 1.0, 1.0, 0.36) } else { Color::rgba(0.0, 0.0, 0.0, 0.34) };
            let (thumb_c, track_c) = style.scrollbar_color.unwrap_or((default_thumb, Color::TRANSPARENT));
            let (sx, sy) = engine.scroll_offset(node.id as NodeId, max_x, max_y);
            if scrollable_y && max_y > 0.5 && inner[3] > 8.0 {
                let track = inner[3] - 4.0;
                let thumb = (inner[3] / content_h.max(1.0) * track).clamp(24.0_f32.min(track), track);
                let ty = inner[1] + 2.0 + (sy / max_y) * (track - thumb);
                let x = inner[0] + inner[2] - w - 2.0;
                if track_c.a > 0.0 {
                    self.list.push(Item::Rect(RectItem { rect: [x, inner[1] + 2.0, w, track], radii: [w / 2.0; 4], fill: Fill::Solid(track_c), border: None }));
                }
                self.list.push(Item::Rect(RectItem { rect: [x, ty, w, thumb], radii: [w / 2.0; 4], fill: Fill::Solid(thumb_c), border: None }));
            }
            if scrollable_x && max_x > 0.5 && inner[2] > 8.0 {
                let track = inner[2] - 4.0 - if scrollable_y && max_y > 0.5 { w + 4.0 } else { 0.0 };
                if track > 8.0 {
                    let thumb = (inner[2] / content_w.max(1.0) * track).clamp(24.0_f32.min(track), track);
                    let tx = inner[0] + 2.0 + (sx / max_x) * (track - thumb);
                    let y = inner[1] + inner[3] - w - 2.0;
                    if track_c.a > 0.0 {
                        self.list.push(Item::Rect(RectItem { rect: [inner[0] + 2.0, y, track, w], radii: [w / 2.0; 4], fill: Fill::Solid(track_c), border: None }));
                    }
                    self.list.push(Item::Rect(RectItem { rect: [tx, y, thumb, w], radii: [w / 2.0; 4], fill: Fill::Solid(thumb_c), border: None }));
                }
            }
        }
        if pushed_clip {
            self.list.push(Item::PopClip);
            self.clips.pop();
        }
    }
}

/// The track of a range input within its content box, along the axis its writing mode selects.
pub(crate) struct RangeAxis {
    pub vertical: bool,
    /// The minimum sits at the far (right or bottom) end.
    pub reversed: bool,
    pub start: f32,
    pub length: f32,
    pub cross_start: f32,
    pub cross: f32,
}

impl RangeAxis {
    pub fn of(style: &ComputedStyle, [x, y, w, h]: [f32; 4]) -> RangeAxis {
        let vertical = style.writing_mode.is_vertical();
        let reversed = style.direction == rendrix_css::Direction::Rtl;
        if vertical {
            RangeAxis { vertical, reversed, start: y, length: h, cross_start: x, cross: w }
        } else {
            RangeAxis { vertical, reversed, start: x, length: w, cross_start: y, cross: h }
        }
    }

    pub fn thumb_size(&self) -> f32 {
        self.cross.min(16.0).min(self.length).max(0.0)
    }

    /// Thumb diameter and its leading edge along the axis.
    pub fn thumb(&self, fraction: f32) -> (f32, f32) {
        let thumb = self.thumb_size();
        let fraction = if self.reversed { 1.0 - fraction } else { fraction };
        (thumb, self.start + (self.length - thumb) * fraction)
    }

    /// The fraction of the range under a pointer at `at` along the axis.
    pub fn fraction_at(&self, at: f32) -> Option<f32> {
        let thumb = self.thumb_size();
        let travel = self.length - thumb;
        if travel <= 0.0 {
            return None;
        }
        let f = ((at - self.start - thumb / 2.0) / travel).clamp(0.0, 1.0);
        Some(if self.reversed { 1.0 - f } else { f })
    }
}

/// Bounds of a box after its own transform, expressed in the parent's coordinate space.
fn transformed_bounds(style: &ComputedStyle, ext: [f32; 4], rect: [f32; 4]) -> [f32; 4] {
    let m = transform_matrix(&style.full_transform(), style.transform_origin, rect[2], rect[3]);
    let full = mat_mul(mat_mul([1.0, 0.0, 0.0, 1.0, rect[0], rect[1]], m), [1.0, 0.0, 0.0, 1.0, -rect[0], -rect[1]]);
    aabb(full, ext)
}

/// Layer `i`'s entry of a per-layer background list (CSS repeats the list as needed).
/// Renderer code for a border style: 1 dashed, 2 dotted, 3 double, 0 solid (everything else).
fn border_style_code(s: BorderStyle) -> u8 {
    match s {
        BorderStyle::Dashed => 1,
        BorderStyle::Dotted => 2,
        BorderStyle::Double => 3,
        _ => 0,
    }
}

/// `inset`/`outset`/`groove`/`ridge` as two-tone solid sides: the top and left darker for
/// `inset`/`groove`, the bottom and right darker for `outset`/`ridge`.
fn shaded_border_colors(styles: [BorderStyle; 4], colors: [Color; 4]) -> [Color; 4] {
    let shade = |c: Color, k: f32| Color { r: c.r * k, g: c.g * k, b: c.b * k, a: c.a };
    let mut out = colors;
    for side in 0..4 {
        let top_left = side == 0 || side == 3;
        let dark = match styles[side] {
            BorderStyle::Inset | BorderStyle::Groove => top_left,
            BorderStyle::Outset | BorderStyle::Ridge => !top_left,
            _ => continue,
        };
        out[side] = if dark { shade(colors[side], 0.55) } else { colors[side].lerp(Color { a: colors[side].a, ..Color::WHITE }, 0.25) };
    }
    out
}

/// The padding or content box of a border box (`background-clip`), with radii shrunk to match.
fn clip_box(clip: BackgroundClip, style: &ComputedStyle, rect: [f32; 4], radii: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    if clip == BackgroundClip::BorderBox { return (rect, radii); }
    let bw = style.border_width;
    let pad = |i: usize, basis: f32| if clip == BackgroundClip::ContentBox { style.padding[i].resolve(basis).unwrap_or(0.0) } else { 0.0 };
    let (t, r, bt, l) = (bw[0] + pad(0, rect[2]), bw[1] + pad(1, rect[2]), bw[2] + pad(2, rect[2]), bw[3] + pad(3, rect[2]));
    let inner = [rect[0] + l, rect[1] + t, (rect[2] - l - r).max(0.0), (rect[3] - t - bt).max(0.0)];
    let shrink = t.max(r).max(bt).max(l);
    (inner, radii.map(|v| (v - shrink).max(0.0)))
}

/// The same text with every glyph opaque white: a coverage mask.
fn opaque_text(content: &InlineContent) -> InlineContent {
    let runs = content
        .runs
        .iter()
        .map(|r| {
            let mut s = (*r.style).clone();
            s.color = Color::WHITE;
            s.text_fill_color = None;
            InlineRun { text: r.text.clone(), style: Arc::new(s), node: r.node, is_break: r.is_break }
        })
        .collect();
    let mut out = InlineContent::new(runs, content.container.clone());
    out.float_wrap = content.float_wrap.clone();
    out
}

fn layer_of<T: Copy>(list: &[T], i: usize, default: T) -> T {
    if list.is_empty() {
        default
    } else {
        list[i % list.len()]
    }
}

/// Tile size for a background layer. `natural` is the image's intrinsic size; gradients have
/// none and fill the area by default.
fn bg_tile_size(size: BackgroundSize, area: [f32; 4], natural: Option<(f32, f32)>) -> (f32, f32) {
    let (iw, ih) = natural.unwrap_or((area[2], area[3]));
    match size {
        BackgroundSize::Auto => (iw, ih),
        BackgroundSize::Cover => {
            let k = (area[2] / iw).max(area[3] / ih);
            (iw * k, ih * k)
        }
        BackgroundSize::Contain => {
            let k = (area[2] / iw).min(area[3] / ih);
            (iw * k, ih * k)
        }
        BackgroundSize::Explicit(w, h) => {
            let rw = w.resolve(area[2]);
            let rh = h.resolve(area[3]);
            match (rw, rh, natural) {
                (Some(w), Some(h), _) => (w, h),
                (Some(w), None, Some(_)) => (w, w * ih / iw),
                (None, Some(h), Some(_)) => (h * iw / ih, h),
                (Some(w), None, None) => (w, area[3]),
                (None, Some(h), None) => (area[2], h),
                (None, None, _) => (iw, ih),
            }
        }
    }
}

/// CSS sizes and positions against the origin box, then repeats out to the clip.
#[derive(Default)]
struct Tiles {
    xs: Vec<f32>,
    ys: Vec<f32>,
    w: f32,
    h: f32,
}

impl Tiles {
    fn new(area: [f32; 4], clip: [f32; 4], size: BackgroundSize, pos: (Dim, Dim),
           repeat: BackgroundTiling, natural: Option<(f32, f32)>) -> Self {
        const LIMIT: usize = 4096;
        let (mut w, mut h) = bg_tile_size(size, area, natural);
        if [w, h, area[2], area[3], clip[2], clip[3]].iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return Self::default();
        }
        let round_x = repeat.0 == RepeatAxis::Round;
        let round_y = repeat.1 == RepeatAxis::Round;
        if round_x { w = area[2] / (area[2] / w).round().max(1.0); }
        if round_y { h = area[3] / (area[3] / h).round().max(1.0); }
        if let Some((iw, ih)) = natural {
            if round_x && !round_y && matches!(size, BackgroundSize::Auto | BackgroundSize::Explicit(_, Dim::Auto)) {
                h = w * ih / iw;
            }
            if round_y && !round_x && matches!(size, BackgroundSize::Auto | BackgroundSize::Explicit(Dim::Auto, _)) {
                w = h * iw / ih;
            }
        }
        let span = |i: usize, t: f32, p: Dim, mode: RepeatAxis| {
            let len = area[i + 2];
            let offset = area[i] + p.resolve(len - t).unwrap_or(0.0);
            let count = (len / t).floor();
            let (origin, step) = match mode {
                RepeatAxis::NoRepeat => (offset, None),
                RepeatAxis::Space if count < 2.0 => (offset, None),
                RepeatAxis::Space => (area[i], Some((len - t) / (count - 1.0))),
                _ => (offset, Some(t)),
            };
            let start = clip[i];
            let end = start + clip[i + 2];
            let Some(step) = step else { return (origin, 0.0, 1usize) };
            let first = origin + ((start - origin) / step).floor() * step;
            let n = ((end - first) / step).ceil() as usize;
            (first, step, n)
        };
        let x = span(0, w, pos.0, repeat.0);
        let y = span(1, h, pos.1, repeat.1);
        // Bound allocations even for subpixel sizes or extreme CSS lengths.
        let single = x.2.saturating_mul(y.2) > LIMIT;
        let starts = |i: usize, t: f32, (first, step, n): (f32, f32, usize)| {
            (0..if single { 1 } else { n.min(LIMIT) })
                .map(|k| first + k as f32 * step)
                .filter(|&v| v < clip[i] + clip[i + 2] && v + t > clip[i])
                .collect()
        };
        Self { xs: starts(0, w, x), ys: starts(1, h, y), w, h }
    }

    fn rects(&self) -> impl Iterator<Item = [f32; 4]> + '_ {
        self.ys.iter().flat_map(move |&y| self.xs.iter().map(move |&x| [x, y, self.w, self.h]))
    }
}

/// Resolve a CSS gradient against its tile `rect`: geometry in rect coordinates and stop
/// positions fixed up per CSS Images 3 (missing ends → 0/1, monotonic clamp, even spacing).
fn resolve_gradient(img: &BackgroundImage, rect: [f32; 4]) -> Option<Gradient> {
    let (w, h) = (rect[2], rect[3]);
    let center_of = |c: (Dim, Dim)| [rect[0] + c.0.resolve(w).unwrap_or(w * 0.5), rect[1] + c.1.resolve(h).unwrap_or(h * 0.5)];
    match img {
        BackgroundImage::LinearGradient { angle, stops, repeating, corner } => {
            let angle = match corner {
                Some([sx, sy]) => (*sx as f32 * h).atan2(-(*sy as f32) * w),
                None => *angle,
            };
            let len = (w * angle.sin()).abs() + (h * angle.cos()).abs();
            Some(Gradient { shape: GradientShape::Linear { angle }, stops: fixup_stops(stops, len.max(1e-3), *repeating), repeating: *repeating })
        }
        BackgroundImage::RadialGradient { stops, circle, size, center, repeating } => {
            let c = center_of(*center);
            let (cx, cy) = (c[0] - rect[0], c[1] - rect[1]);
            let (sx0, sx1, sy0, sy1) = (cx.abs(), (w - cx).abs(), cy.abs(), (h - cy).abs());
            let (near_x, far_x, near_y, far_y) = (sx0.min(sx1), sx0.max(sx1), sy0.min(sy1), sy0.max(sy1));
            let radii = match size {
                RadialSize::Explicit(a, b) => {
                    let rx = a.resolve(w).unwrap_or(0.0);
                    let ry = if *circle { rx } else { b.resolve(h).unwrap_or(rx) };
                    [rx, ry]
                }
                RadialSize::ClosestSide => {
                    if *circle {
                        [near_x.min(near_y); 2]
                    } else {
                        [near_x, near_y]
                    }
                }
                RadialSize::FarthestSide => {
                    if *circle {
                        [far_x.max(far_y); 2]
                    } else {
                        [far_x, far_y]
                    }
                }
                RadialSize::ClosestCorner | RadialSize::FarthestCorner => {
                    let (dx, dy) = if matches!(size, RadialSize::ClosestCorner) { (near_x, near_y) } else { (far_x, far_y) };
                    if *circle {
                        [(dx * dx + dy * dy).sqrt(); 2]
                    } else {
                        // Same aspect ratio as the side-based ellipse, scaled to hit the corner.
                        let k = std::f32::consts::SQRT_2;
                        [dx * k, dy * k]
                    }
                }
            };
            if radii[0] <= 0.0 || radii[1] <= 0.0 {
                return None;
            }
            Some(Gradient { shape: GradientShape::Radial { center: c, radii }, stops: fixup_stops(stops, radii[0], *repeating), repeating: *repeating })
        }
        BackgroundImage::ConicGradient { stops, from, center, repeating } => {
            Some(Gradient { shape: GradientShape::Conic { center: center_of(*center), from: *from }, stops: fixup_stops(stops, 1.0, *repeating), repeating: *repeating })
        }
        BackgroundImage::Url(_) => None,
    }
}

/// CSS colour-stop fix-up: px positions become fractions of `len`, a missing first/last
/// position is 0/1 (non-repeating), each position is at least the largest before it, and runs
/// of unpositioned stops are spread evenly between their positioned neighbours.
fn fixup_stops(stops: &[rendrix_css::GradientStop], len: f32, repeating: bool) -> Vec<(Color, f32)> {
    let n = stops.len();
    let mut pos: Vec<Option<f32>> = stops.iter().map(|s| s.px.map(|px| px / len + s.pos.unwrap_or(0.0)).or(s.pos)).collect();
    if n == 0 {
        return Vec::new();
    }
    if pos[0].is_none() {
        pos[0] = Some(0.0);
    }
    if pos[n - 1].is_none() {
        pos[n - 1] = Some(if repeating { pos[0].unwrap_or(0.0).max(1.0) } else { 1.0 });
    }
    let mut maxp = f32::MIN;
    for p in pos.iter_mut().flatten() {
        if *p < maxp {
            *p = maxp;
        }
        maxp = *p;
    }
    let mut i = 0;
    while i < n {
        if pos[i].is_none() {
            let start = i - 1;
            let mut end = i;
            while pos[end].is_none() {
                end += 1;
            }
            let (a, b) = (pos[start].unwrap_or(0.0), pos[end].unwrap_or(1.0));
            for (k, slot) in pos.iter_mut().enumerate().take(end).skip(i) {
                *slot = Some(a + (b - a) * (k - start) as f32 / (end - start) as f32);
            }
            i = end;
        }
        i += 1;
    }
    // The GPU consumes piecewise sRGB ramps. Only expand segments with a
    // non-default interpolation method or a midpoint hint. Keep hard stops exact.
    let mut ramp = Vec::with_capacity(n);
    for (i, stop) in stops.iter().enumerate() {
        let start = pos[i].unwrap();
        ramp.push((stop.color, start));
        let Some(next) = stops.get(i + 1) else { break };
        let width = pos[i + 1].unwrap() - start;
        let space = stop.interpolation.filter(|space| !space.is_srgb());
        if width <= 0.0 || (space.is_none() && stop.hint.is_none()) { continue; }
        let midpoint = stop.hint.map_or(0.5, |h| ((h.resolve(len) / len - start) / width).clamp(0.0, 1.0));
        if midpoint == 0.0 {
            ramp.push((next.color, start));
            continue;
        }
        if midpoint == 1.0 {
            ramp.push((stop.color, pos[i + 1].unwrap()));
            continue;
        }
        // CSS Images uses weight = distance ^ log_midpoint(0.5). Sample
        // both halves separately so the exact halfway colour is always present.
        let power = 0.5_f32.ln() / midpoint.ln();
        for k in 1..16 {
            let f = k as f32 / 8.0;
            let x = if k <= 8 { midpoint * f } else { midpoint + (1.0 - midpoint) * (f - 1.0) };
            let t = x.powf(power);
            let color = match space {
                Some(method) => method.mix(stop.color, next.color, t),
                None => stop.color.lerp(next.color, t),
            };
            ramp.push((color, start + x * width));
        }
    }
    ramp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MapAssets;
    use rendrix_dom::Document;

    fn engine(html: &str, css: &str, w: f32, h: f32) -> Engine {
        let src = format!("<html><head><style>{css}</style></head><body>{html}</body></html>");
        let mut e = Engine::with_document(Document::parse(&src), Box::new(MapAssets::default()));
        e.set_viewport(w, h, 1.0);
        e.update(0.0);
        e
    }

    /// CSS `opacity` isolates a group: the box plus its children render into one offscreen
    /// layer carrying the group opacity, rather than a per-item alpha stack.
    #[test]
    fn opacity_uses_isolated_group_layer() {
        let e = engine(r#"<div id="a" style="opacity:0.5"></div>"#, "body{margin:0}", 200.0, 200.0);
        let layers: Vec<&LayerInfo> = e
            .display_list()
            .items
            .iter()
            .filter_map(|i| if let Item::PushLayer(info) = i { Some(info) } else { None })
            .collect();
        assert!(
            layers.iter().any(|info| (info.opacity - 0.5).abs() < 1e-3),
            "expected a PushLayer carrying group opacity 0.5, got {layers:?}"
        );
        // This document has no mask, so any PushOpacity would be the old opacity path.
        assert!(
            !e.display_list().items.iter().any(|i| matches!(i, Item::PushOpacity(_))),
            "plain opacity must not emit a per-item PushOpacity"
        );
    }

    #[test]
    fn opaque_box_emits_no_layer() {
        let e = engine(r#"<div id="a" style="opacity:1"></div>"#, "body{margin:0}", 200.0, 200.0);
        assert!(!e.display_list().has_layers, "an opaque box must not create a layer");
        assert!(
            !e.display_list().items.iter().any(|i| matches!(i, Item::PushLayer(_) | Item::PushOpacity(_))),
            "an opaque box must emit neither a layer nor a per-item opacity"
        );
    }
}
