//! Developer-tools overlay: a live panel over a running app, fed by the same snapshot the
//! debugging protocol serves.
//!
//! Nothing exists unless devtools were asked for ([`Session::devtools`] is `None`), and a closed
//! panel does no work. The panel is ordinary DOM in the app's own document, appended beside the
//! `body` the application's view owns, so it needs nothing from the renderer.
//!
//! F12 or Ctrl/Cmd+Shift+I opens and closes it. "Pick" then a click selects an element; Escape
//! stops picking, then closes.

use crate::inspector;
use crate::session::Session;
use rendrix_dom::NodeId;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// How often an open panel is refreshed.
pub const REFRESH: Duration = Duration::from_millis(100);
/// The overlay's root element id.
pub const ROOT_ID: &str = "__rendrix-devtools";

const ACCENT: &str = "rgb(56, 189, 248)";
const DIM: &str = "rgb(148, 163, 184)";
const BOX: &str = "display:block;box-sizing:border-box;margin:0;padding:0;border:0;width:auto;height:auto;min-width:0;min-height:0;";
const TYPE: &str = "font-family:monospace;font-size:12px;line-height:17px;font-weight:400;font-style:normal;letter-spacing:0;text-align:left;text-transform:none;white-space:pre-wrap;word-break:break-word;";

const STYLE_PROPS: &[&str] = &[
    "display", "position", "z-index", "opacity", "overflow", "width", "height", "margin-top", "margin-left", "padding-top",
    "padding-left", "border-radius", "color", "background-color", "font-family", "font-size", "text-align", "transform",
    "filter", "box-shadow", "gap", "flex-direction",
];

struct Nodes {
    root: NodeId,
    highlight: NodeId,
    panel: NodeId,
    pick: NodeId,
    close: NodeId,
    status: NodeId,
    sections: NodeId,
}

#[derive(Default)]
pub struct Devtools {
    nodes: Option<Nodes>,
    visible: bool,
    picking: bool,
    hovered: Option<NodeId>,
    selected: Option<NodeId>,
    fed: bool,
    next_refresh: Option<Instant>,
    /// A press the panel took, whose release must not reach the application.
    swallow_release: bool,
}

/// `tag#id.class`
pub fn describe(session: &Session, node: Option<NodeId>) -> String {
    let e = session.engine.borrow();
    let Some(n) = node.filter(|&n| e.doc.is_alive(n)) else { return "(none)".into() };
    let mut out = e.doc.tag(n).unwrap_or("#text").to_string();
    if let Some(id) = e.doc.get_attr(n, "id").filter(|s| !s.is_empty()) {
        out.push('#');
        out.push_str(id);
    }
    for class in e.doc.get_attr(n, "class").unwrap_or("").split_whitespace() {
        out.push('.');
        out.push_str(class);
    }
    out
}

fn path_of(session: &Session, node: NodeId) -> String {
    let mut parts = Vec::new();
    let mut at = Some(node);
    while let Some(n) = at {
        if session.engine.borrow().doc.element(n).is_none() || parts.len() == 8 {
            break;
        }
        parts.push(describe(session, Some(n)));
        at = session.engine.borrow().doc.parent(n);
    }
    parts.reverse();
    parts.join(" > ")
}

fn element(session: &Session, parent: NodeId, style: &str, text: &str) -> NodeId {
    let mut e = session.engine.borrow_mut();
    let n = e.doc.create_element("div");
    e.doc.set_attr(n, "style", style);
    if !text.is_empty() {
        e.doc.set_text_content(n, text);
    }
    let _ = e.doc.append_child(parent, n);
    n
}

fn set_style(session: &Session, node: NodeId, style: &str) {
    session.engine.borrow_mut().doc.set_attr(node, "style", style);
}

// The layout engine sizes `position: fixed` boxes against their parent, not the viewport, so the
// overlay gives its own sizes in pixels.
fn root_style(session: &Session, visible: bool) -> String {
    let display = if visible { "block" } else { "none" };
    let (w, h) = session.engine.borrow().viewport;
    format!("{BOX}position:fixed;left:0;top:0;width:{w}px;height:{h}px;z-index:2147483600;pointer-events:none;display:{display}")
}

fn panel_style(session: &Session) -> String {
    let (w, h) = session.engine.borrow().viewport;
    let width = (w - 16.0).clamp(0.0, 320.0);
    format!(
        "{BOX}{TYPE}position:fixed;left:{}px;top:8px;width:{width}px;max-height:{}px;overflow:auto;pointer-events:auto;padding:8px;border-radius:6px;border:1px solid rgb(71,85,105);background:rgba(17,24,39,0.96);color:rgb(226,232,240)",
        w - width - 8.0,
        (h - 16.0).max(0.0)
    )
}

fn button_style(on: bool) -> String {
    let colours = if on { format!("background:{ACCENT};color:rgb(2,6,23)") } else { "background:rgb(51,65,85);color:rgb(226,232,240)".into() };
    format!("{BOX}{TYPE}padding:0 8px;margin-left:4px;border-radius:4px;cursor:pointer;{colours}")
}

impl Devtools {
    pub fn new() -> Devtools {
        Devtools::default()
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn picking(&self) -> bool {
        self.picking
    }

    fn install(&mut self, session: &Session) {
        if self.nodes.as_ref().is_some_and(|n| session.engine.borrow().doc.is_connected(n.root)) {
            return;
        }
        let parent = {
            let e = session.engine.borrow();
            e.doc.document_element().unwrap_or_else(|| e.doc.root())
        };
        let root = element(session, parent, &root_style(session, false), "");
        {
            let mut e = session.engine.borrow_mut();
            e.doc.set_attr(root, "id", ROOT_ID);
            e.doc.set_attr(root, "aria-hidden", "true");
        }
        let highlight = element(session, root, "display:none", "");
        let panel = element(session, root, &panel_style(session), "");
        let bar = element(session, panel, &format!("{BOX}display:flex;justify-content:space-between;align-items:center"), "");
        element(session, bar, &format!("{BOX}{TYPE}color:{ACCENT};font-weight:700"), "keel devtools");
        let buttons = element(session, bar, &format!("{BOX}display:flex"), "");
        let pick = element(session, buttons, &button_style(false), "Pick");
        let close = element(session, buttons, &button_style(false), "Close");
        let status = element(session, panel, &format!("{BOX}{TYPE}color:{DIM}"), "");
        let sections = element(session, panel, BOX, "");
        self.nodes = Some(Nodes { root, highlight, panel, pick, close, status, sections });
    }

    fn inside(&self, session: &Session, node: Option<NodeId>, ancestor: impl Fn(&Nodes) -> NodeId) -> bool {
        let Some(nodes) = &self.nodes else { return false };
        let wanted = ancestor(nodes);
        let e = session.engine.borrow();
        let mut at = node;
        while let Some(n) = at {
            if n == wanted {
                return true;
            }
            at = e.doc.parent(n);
        }
        false
    }

    pub fn open(&mut self, session: &mut Session) {
        self.install(session);
        self.visible = true;
        session.measure_gpu = true;
        if let Some(n) = &self.nodes {
            set_style(session, n.root, &root_style(session, true));
        }
        if self.selected.is_none() {
            let e = session.engine.borrow();
            self.selected = e.doc.query_selector(e.doc.root(), "body").ok().flatten();
        }
        self.refresh(session);
    }

    pub fn close(&mut self, session: &mut Session) {
        self.visible = false;
        self.picking = false;
        self.hovered = None;
        session.measure_gpu = false;
        if let Some(n) = &self.nodes {
            set_style(session, n.root, &root_style(session, false));
            set_style(session, n.highlight, "display:none");
            set_style(session, n.pick, &button_style(false));
        }
    }

    pub fn toggle(&mut self, session: &mut Session) {
        if self.visible {
            self.close(session)
        } else {
            self.open(session)
        }
    }

    fn set_picking(&mut self, session: &mut Session, on: bool) {
        self.picking = on;
        if !on {
            self.hovered = None;
        }
        if let Some(n) = &self.nodes {
            set_style(session, n.pick, &button_style(on));
        }
        self.refresh(session);
    }

    pub fn select(&mut self, session: &mut Session, node: NodeId) {
        self.install(session);
        self.selected = Some(node);
        self.hovered = None;
        self.open(session);
    }

    pub fn state(&self, session: &Session) -> Value {
        json!({
            "installed": self.nodes.is_some(),
            "visible": self.visible,
            "picking": self.picking,
            "selected": describe(session, self.selected),
            "hovered": describe(session, self.hovered),
            "hasSnapshot": self.fed,
        })
    }

    /// Refresh an open panel when it is due. Returns whether it did.
    pub fn tick(&mut self, session: &mut Session) -> bool {
        if !self.visible || self.next_refresh.is_some_and(|at| Instant::now() < at) {
            return false;
        }
        self.refresh(session);
        true
    }

    fn highlight(&self, session: &Session, node: Option<NodeId>) {
        let Some(nodes) = &self.nodes else { return };
        let rect = node.filter(|&n| session.engine.borrow().doc.is_connected(n)).and_then(|n| session.engine.borrow().element_rect(n));
        let style = match rect {
            Some([x, y, w, h]) if w > 0.0 || h > 0.0 => format!(
                "{BOX}position:fixed;pointer-events:none;left:{x}px;top:{y}px;width:{w}px;height:{h}px;border:1px solid {ACCENT};background:rgba(56,189,248,0.12)"
            ),
            _ => "display:none".into(),
        };
        set_style(session, nodes.highlight, &style);
    }

    /// Rebuild the panel's contents from the engine as it is now.
    pub fn refresh(&mut self, session: &mut Session) {
        self.next_refresh = Some(Instant::now() + REFRESH);
        if !self.visible {
            return;
        }
        let Some(nodes) = &self.nodes else { return };
        let (sections, status) = (nodes.sections, nodes.status);
        // The window may have been resized.
        set_style(session, nodes.root, &root_style(session, true));
        set_style(session, nodes.panel, &panel_style(session));
        session.engine.borrow_mut().ensure_layout();
        {
            let mut e = session.engine.borrow_mut();
            let old: Vec<NodeId> = e.doc.children(sections).collect();
            for child in old {
                e.doc.remove(child);
            }
            let hint = if self.picking { "picking: click an element" } else { "F12 toggles. Pick, then click an element." };
            e.doc.set_text_content(status, hint);
        }
        let label = |s: &Session, text: &str| {
            element(s, sections, &format!("{BOX}{TYPE}color:{DIM};font-size:10px;margin-top:8px;text-transform:uppercase"), text);
        };
        let line = |s: &Session, text: &str| {
            element(s, sections, &format!("{BOX}{TYPE}"), text);
        };

        let target = self.hovered.or(self.selected).filter(|&n| session.engine.borrow().doc.is_connected(n));
        self.highlight(session, self.hovered.or_else(|| self.selected.filter(|&n| session.engine.borrow().doc.tag(n) != Some("body"))));
        label(session, "element");
        match target {
            None => line(session, "pick an element"),
            Some(n) => {
                line(session, &path_of(session, n));
                label(session, "box model");
                line(session, &box_model(session, n));
                let rows: Vec<String> = {
                    let e = session.engine.borrow();
                    STYLE_PROPS
                        .iter()
                        .filter_map(|p| Some((p, e.computed_value(n, p))).filter(|(_, v)| !v.is_empty()))
                        .map(|(p, v)| format!("{p}: {v}"))
                        .collect()
                };
                label(session, &format!("computed style ({})", rows.len()));
                line(session, &rows.join("\n"));
            }
        }

        let (stats, nodes_total, items, viewport, scale) = {
            let e = session.engine.borrow();
            (e.stats.clone(), e.doc.node_count(), e.display_list().items.len(), e.viewport, e.scale)
        };
        let errors = session.app.host.borrow().errors.len();
        label(session, "engine");
        let mut text = format!(
            "frames {}  restyle {}  layout {}\nstyle {}µs  layout {}µs  paint {}µs\nnodes {nodes_total}  display items {items}\nshape cache {}/{}\nviewport {} x {} @{scale}",
            stats.frames, stats.restyles, stats.layouts, stats.last_style_micros, stats.last_layout_micros, stats.last_paint_micros,
            stats.cache_hits, stats.cache_len, viewport.0, viewport.1,
        );
        if errors > 0 {
            text.push_str(&format!("\n{errors} error(s)"));
        }
        line(session, &text);
        self.graphics(session, sections, &label, &line);
        self.fed = true;
    }

    fn graphics(&self, session: &Session, sections: NodeId, label: &dyn Fn(&Session, &str), line: &dyn Fn(&Session, &str)) {
        let g = inspector::graphics(session);
        let mb = |v: &Value| format!("{:.1} MB", v.as_f64().unwrap_or(0.0) / 1_048_576.0);
        label(session, "graphics");
        let mut rows = vec![match g["adapter"]["description"].as_str() {
            Some(d) => format!("{d} ({})", g["adapter"]["backend"].as_str().unwrap_or("?")),
            None => "no GPU".into(),
        }];
        let f = &g["frame"];
        if !f.is_null() {
            let gpu = f["gpu_micros"].as_f64().map_or("not measured".into(), |v| format!("{}µs", v.round()));
            rows.push(format!("draws {}  passes {}  instances {}", f["draws"], f["passes"], f["instances"]));
            rows.push(format!("frame cpu {}µs  gpu {gpu}", f["cpu_micros"]));
            let pixels = f["pixels"].as_f64().unwrap_or(1.0).max(1.0);
            rows.push(format!(
                "layers {} ({} from cache)  redrawn {}%",
                f["layers"],
                f["layers_reused"],
                (100.0 * f["damaged_pixels"].as_f64().unwrap_or(0.0) / pixels).round()
            ));
        }
        rows.push(format!(
            "textures {}  canvas 2d {}  gpu {} of {}",
            mb(&f["texture_bytes"]),
            mb(&g["canvas2d"]["textureBytes"]),
            mb(&g["memory"]["bytes"]),
            mb(&g["memory"]["budget"])
        ));
        for error in g["device_errors"].as_array().into_iter().flatten().rev().take(3) {
            rows.push(format!("error: {}", error.as_str().unwrap_or_default()));
        }
        line(session, &rows.join("\n"));

        let timeline = &g["timeline"];
        let Some(frames) = timeline["frames"].as_array().filter(|f| !f.is_empty()) else { return };
        let summary = &timeline["summary"];
        let ms = |v: &Value| format!("{:.2}ms", v.as_f64().unwrap_or(0.0) / 1000.0);
        label(session, &format!("frame timeline ({}f)", summary["count"]));
        line(session, &format!("avg {}  p95 {}  max {}", ms(&summary["avg_total_micros"]), ms(&summary["p95_total_micros"]), ms(&summary["max_total_micros"])));
        let chart = element(session, sections, &format!("{BOX}display:flex;align-items:flex-end;gap:2px;height:42px;padding:4px 0"), "");
        let scale = summary["max_total_micros"].as_f64().unwrap_or(0.0).max(16_600.0);
        for frame in &frames[frames.len().saturating_sub(36)..] {
            let total = frame["total_micros"].as_f64().unwrap_or(1.0).max(1.0);
            let height = (total / scale * 38.0).round().max(2.0);
            let colour = if total > 16_600.0 { "#f87171" } else if total > 8_300.0 { "#fbbf24" } else { "#34d399" };
            element(session, chart, &format!("{BOX}flex:1;height:{height}px;background:{colour}"), "");
        }
    }

    // Input. Each returns whether the panel took it from the application.

    pub(crate) fn key(&mut self, session: &mut Session, key: &str, ctrl_or_meta: bool, shift: bool) -> bool {
        if key == "F12" || (key.eq_ignore_ascii_case("i") && ctrl_or_meta && shift) {
            self.toggle(session);
            return true;
        }
        if key == "Escape" && self.visible {
            if self.picking {
                self.set_picking(session, false);
            } else {
                self.close(session);
            }
            return true;
        }
        false
    }

    pub(crate) fn pointer_move(&mut self, session: &mut Session, x: f32, y: f32) -> bool {
        if !self.visible || !self.picking {
            return false;
        }
        let at = session.engine.borrow().hit_test(x, y);
        let at = at.filter(|&n| !self.inside(session, Some(n), |v| v.root));
        if at != self.hovered {
            self.hovered = at;
            self.refresh(session);
        }
        true
    }

    pub(crate) fn pointer_down(&mut self, session: &mut Session, x: f32, y: f32) -> bool {
        if !self.visible {
            return false;
        }
        let hit = session.engine.borrow().hit_test(x, y);
        if self.inside(session, hit, |v| v.panel) {
            if self.inside(session, hit, |v| v.pick) {
                let on = !self.picking;
                self.set_picking(session, on);
            } else if self.inside(session, hit, |v| v.close) {
                self.close(session);
            }
        } else if self.picking {
            if let Some(n) = hit {
                self.selected = Some(n);
                self.set_picking(session, false);
            }
        } else {
            return false;
        }
        self.swallow_release = true;
        true
    }

    pub(crate) fn pointer_up(&mut self) -> bool {
        std::mem::take(&mut self.swallow_release)
    }
}

/// Margin, border, padding and sizes as the panel prints them.
pub fn box_model(session: &Session, node: NodeId) -> String {
    let e = session.engine.borrow();
    let [x, y, w, h] = e.element_rect(node).unwrap_or([0.0; 4]);
    let (border, padding) = e.box_insets(node).unwrap_or(([0.0; 4], [0.0; 4]));
    let margin = ["margin-top", "margin-right", "margin-bottom", "margin-left"]
        .map(|p| e.computed_value(node, p).trim_end_matches("px").parse::<f32>().unwrap_or(0.0));
    let row = |name: &str, v: [f32; 4]| format!("{name:<7} {}", v.map(|n| format!("{:>4}", n.round())).join(" "));
    let content = (
        (w - padding[1] - padding[3] - border[1] - border[3]).max(0.0),
        (h - padding[0] - padding[2] - border[0] - border[2]).max(0.0),
    );
    [
        row("margin", margin),
        row("border", border),
        row("padding", padding),
        format!("content {} x {}", content.0.round(), content.1.round()),
        format!("border-box {},{} {} x {}", x.round(), y.round(), w.round(), h.round()),
    ]
    .join("\n")
}

/// Give a session devtools if `KEEL_DEVTOOLS` is set.
pub fn attach_from_env(session: &mut Session) {
    if std::env::var_os("KEEL_DEVTOOLS").is_some_and(|v| v != "0" && !v.is_empty()) {
        session.devtools = Some(Box::default());
    }
}
