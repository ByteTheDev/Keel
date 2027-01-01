//! Turning a view into a document.
//!
//! A view is a tree of [`VNode`]s, built anew after every update. [`App::commit`] compares it with
//! the previous one and changes only what differs, so elements keep their focus, scroll position,
//! selection and running transitions.

use crate::app::App;
use crate::events::{is_global, Bound, Listener};
use crate::host::Host;
use crate::shaders::ShaderSpec;
use crate::val::Val;
use rendrix_dom::NodeId;
use serde_json::Value;
use std::collections::HashMap;

/// Recorded 2D drawing: numbers and the strings they refer to, as `canvas_ops` replays them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawing {
    pub words: Vec<f64>,
    pub strings: Vec<String>,
    /// Draw over what the canvas already shows instead of starting empty.
    pub keep: bool,
}

/// One element or piece of text of a view.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VNode {
    /// Empty for text.
    pub tag: String,
    pub text: String,
    pub key: String,
    pub attrs: Vec<(String, String)>,
    pub on: Vec<Listener>,
    pub kids: Vec<VNode>,
    /// Markup instead of children.
    pub html: Option<String>,
    pub shaders: Vec<ShaderSpec>,
    pub drawing: Option<Drawing>,
    /// A 3D scene as JSON.
    pub scene: Option<String>,
    /// The element made for it, once committed.
    node: NodeId,
}

impl VNode {
    pub fn element(tag: &str) -> VNode {
        VNode { tag: tag.to_ascii_lowercase(), ..Default::default() }
    }

    pub fn text(text: &str) -> VNode {
        VNode { text: text.to_string(), ..Default::default() }
    }

    fn same(&self, other: &VNode) -> bool {
        self.tag == other.tag && self.key == other.key && self.html.is_some() == other.html.is_some()
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().rev().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
}

/// Attributes that describe the state a control should be in now. They are compared with the
/// element itself, because the user changes it too.
fn is_state(tag: &str, name: &str) -> bool {
    match name {
        "checked" => tag == "input",
        "value" => matches!(tag, "input" | "textarea" | "select"),
        "modal" => tag == "dialog",
        "shown" => true,
        "playing" | "volume" | "muted" | "loop" => matches!(tag, "audio" | "video"),
        _ => false,
    }
}

fn on(v: &str) -> bool {
    !matches!(v, "false" | "0")
}

/// Positions of a longest increasing run in `seq`, ignoring `None`.
fn longest_increasing(seq: &[Option<usize>]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut before = vec![usize::MAX; seq.len()];
    for (i, v) in seq.iter().enumerate() {
        let Some(v) = v else { continue };
        let at = tails.partition_point(|t| seq[*t].unwrap() < *v);
        if at > 0 {
            before[i] = tails[at - 1];
        }
        if at == tails.len() {
            tails.push(i);
        } else {
            tails[at] = i;
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied().unwrap_or(usize::MAX);
    while at != usize::MAX {
        out.push(at);
        at = before[at];
    }
    out.reverse();
    out
}

impl App {
    /// Show `view`. The first commit creates the document's content; later ones update it.
    pub fn commit(&mut self, mut view: VNode) {
        self.before_commit();
        self.forget_freed();
        let body = self.engine.borrow().doc.body();
        let Some(body) = body else { return };
        if view.tag == "body" {
            // A view may be the body itself.
            let old = self.root.take().unwrap_or_else(|| VNode { node: body, tag: "body".into(), key: view.key.clone(), ..Default::default() });
            self.patch(old, &mut view);
            view.node = body;
        } else {
            match self.root.take() {
                Some(old) if old.same(&view) => self.patch(old, &mut view),
                old => {
                    let node = self.create(&mut view);
                    let mut e = self.engine.borrow_mut();
                    let first = e.doc.first_child(body);
                    let _ = e.doc.insert_before(body, node, first);
                    if let Some(old) = old {
                        e.doc.remove(old.node);
                    }
                    drop(e);
                    self.finish(&view);
                }
            }
        }
        self.root_node = Some(view.node);
        let (mut listeners, mut globals) = (HashMap::new(), Vec::new());
        collect(&view, &mut listeners, &mut globals);
        self.set_listeners(listeners, globals);
        self.root = Some(view);
        self.after_commit();
    }

    fn create(&mut self, v: &mut VNode) -> NodeId {
        if v.tag.is_empty() {
            v.node = self.engine.borrow_mut().doc.create_text(&v.text);
            return v.node;
        }
        {
            let mut e = self.engine.borrow_mut();
            v.node = e.doc.create_element(&v.tag);
            for (name, value) in v.attrs.iter().filter(|a| !is_state(&v.tag, &a.0)) {
                e.doc.set_attr(v.node, name, value);
            }
            if let Some(html) = &v.html {
                e.doc.set_inner_html(v.node, html);
            }
        }
        for kid in &mut v.kids {
            let node = self.create(kid);
            let _ = self.engine.borrow_mut().doc.append_child(v.node, node);
        }
        v.node
    }

    /// What needs the element to be in the document: control state, focus, drawing, media.
    fn finish(&mut self, v: &VNode) {
        if v.tag.is_empty() {
            return;
        }
        for kid in &v.kids {
            self.finish(kid);
        }
        self.apply_state(v);
        if v.attr("autofocus").is_some() && !self.modals.iter().any(|m| !self.engine.borrow().doc.contains(*m, v.node)) {
            self.set_focus(Some(v.node));
        }
        self.apply_source(v);
        self.apply_drawing(None, v);
    }

    fn apply_source(&mut self, v: &VNode) {
        match v.tag.as_str() {
            "audio" | "video" => {
                self.host.borrow_mut().autoload_media(v.node);
                self.apply_state(v);
            }
            "img" if v.on.iter().any(|l| l.kind == "load" || l.kind == "error") => {
                let src = v.attr("src").unwrap_or("").to_string();
                self.images.retain(|i| i.0 != v.node);
                self.images.push((v.node, src));
            }
            _ => {}
        }
    }

    fn apply_state(&mut self, v: &VNode) {
        for (name, value) in v.attrs.iter().filter(|a| is_state(&v.tag, &a.0)) {
            let n = v.node;
            match name.as_str() {
                "checked" => {
                    let mut e = self.engine.borrow_mut();
                    if e.doc.is_checked(n) != on(value) {
                        e.doc.set_checked(n, on(value));
                    }
                }
                "value" if v.tag == "select" => {
                    let mut e = self.engine.borrow_mut();
                    if e.doc.value(n) != *value {
                        for o in e.doc.get_elements_by_tag_name(n, "option") {
                            let own = e.doc.get_attr(o, "value").map_or_else(|| e.doc.text_content(o).trim().to_string(), str::to_string);
                            if own == *value {
                                e.doc.set_attr(o, "selected", "");
                            } else {
                                e.doc.remove_attr(o, "selected");
                            }
                        }
                    }
                }
                "value" => {
                    let mut e = self.engine.borrow_mut();
                    if e.doc.value(n) != *value {
                        // The caret stays where the user has it.
                        let selection = e.doc.element(n).map(|el| (el.form.selection_start, el.form.selection_end));
                        let at_end = selection.is_some_and(|s| s.0 == e.doc.value(n).len());
                        e.doc.set_form_value(n, value);
                        if let Some((a, b)) = selection.filter(|_| !at_end) {
                            e.doc.set_selection(n, a, b);
                        }
                    }
                }
                "modal" => {
                    let open = self.engine.borrow().doc.is_modal(n);
                    if on(value) && !open {
                        self.show_modal(n);
                    } else if !on(value) && open {
                        self.close_dialog(n, "");
                    }
                }
                "shown" => drop(self.set_popover(n, on(value))),
                "playing" => {
                    let mut h = self.host.borrow_mut();
                    let state = h.media.state(n);
                    let (paused, ended) = (state[3] != 0.0, state[4] != 0.0);
                    if on(value) && paused && !ended {
                        if let Err((_, message)) = h.media.play(n) {
                            // A load failure arrives as the element's `error` event.
                            if h.media.src_of(n).is_none() {
                                h.error(format!("<{}> cannot play: {message}", v.tag));
                            }
                        }
                    } else if !on(value) && !paused {
                        h.media.pause(n);
                    }
                }
                "volume" => self.host.borrow_mut().media.set_property(n, name, value.parse().unwrap_or(1.0)),
                "muted" | "loop" => self.host.borrow_mut().media.set_property(n, name, on(value) as u8 as f64),
                _ => {}
            }
        }
    }

    fn patch(&mut self, old: VNode, new: &mut VNode) {
        let node = old.node;
        new.node = node;
        if new.tag.is_empty() {
            if old.text != new.text {
                self.engine.borrow_mut().doc.set_text(node, &new.text);
            }
            return;
        }
        let source = old.attr("src") != new.attr("src");
        if old.attrs != new.attrs {
            let mut e = self.engine.borrow_mut();
            for (name, _) in old.attrs.iter().filter(|a| !is_state(&old.tag, &a.0)) {
                if new.attr(name).is_none() {
                    e.doc.remove_attr(node, name);
                }
            }
            for (name, value) in new.attrs.iter().filter(|a| !is_state(&new.tag, &a.0)) {
                if old.attr(name) != Some(value) {
                    e.doc.set_attr(node, name, value);
                }
            }
        }
        if let Some(html) = new.html.as_ref().filter(|h| old.html.as_ref() != Some(h)) {
            self.engine.borrow_mut().doc.set_inner_html(node, html);
        }
        let old_drawing = VNode { shaders: old.shaders, drawing: old.drawing, scene: old.scene, ..Default::default() };
        self.patch_children(node, old.kids, &mut new.kids);
        // After the children: a select's value needs its options.
        self.apply_state(new);
        if source {
            self.apply_source(new);
        }
        self.apply_drawing(Some(&old_drawing), new);
    }

    fn patch_children(&mut self, parent: NodeId, old: Vec<VNode>, new: &mut [VNode]) {
        // The common case, same children in the same order, needs no map.
        if old.len() == new.len() && old.iter().zip(new.iter()).all(|(a, b)| a.same(b)) {
            for (a, b) in old.into_iter().zip(new.iter_mut()) {
                self.patch(a, b);
            }
            return;
        }
        let mut old: Vec<Option<VNode>> = old.into_iter().map(Some).collect();
        let mut keyed: HashMap<(String, String), usize> = HashMap::new();
        let mut plain: HashMap<String, std::collections::VecDeque<usize>> = HashMap::new();
        for (i, v) in old.iter().enumerate() {
            let v = v.as_ref().unwrap();
            if v.key.is_empty() {
                plain.entry(v.tag.clone()).or_default().push_back(i);
            } else {
                keyed.insert((v.tag.clone(), v.key.clone()), i);
            }
        }
        // Where each new child was before.
        let from: Vec<Option<usize>> = new
            .iter()
            .map(|v| {
                let i = if v.key.is_empty() { plain.get_mut(&v.tag).and_then(|q| q.pop_front()) } else { keyed.remove(&(v.tag.clone(), v.key.clone())) };
                i.filter(|i| old[*i].as_ref().is_some_and(|o| o.same(v)))
            })
            .collect();
        let mut created = vec![false; new.len()];
        for (i, v) in new.iter_mut().enumerate() {
            match from[i].and_then(|o| old[o].take()) {
                Some(o) => self.patch(o, v),
                None => {
                    self.create(v);
                    created[i] = true;
                }
            }
        }
        // Children that stay in relative order need not move.
        let stay = longest_increasing(&from);
        {
            let mut e = self.engine.borrow_mut();
            for gone in old.iter().flatten() {
                e.doc.remove(gone.node);
            }
            // Anything after the last child of the view (an open picker) stays last.
            let mut next = None;
            let mut stay = stay.into_iter().rev().peekable();
            for i in (0..new.len()).rev() {
                if stay.peek() == Some(&i) {
                    stay.next();
                } else if e.doc.next_sibling(new[i].node) != next || e.doc.parent(new[i].node) != Some(parent) || next.is_none() {
                    let _ = e.doc.insert_before(parent, new[i].node, next);
                }
                next = Some(new[i].node);
            }
        }
        for (i, v) in new.iter().enumerate() {
            if created[i] {
                self.finish(v);
            }
        }
    }

    // ----- shaders, canvases, scenes -----

    fn apply_drawing(&mut self, old: Option<&VNode>, new: &VNode) {
        if !new.shaders.is_empty() || old.is_some_and(|o| !o.shaders.is_empty()) {
            self.host.borrow_mut().set_shaders(new.node, &new.shaders);
        }
        if let Some(d) = &new.drawing {
            if old.is_none_or(|o| o.drawing.as_ref() != Some(d)) {
                draw(&mut self.host.borrow_mut(), new.node, d);
            }
        }
        match (old.and_then(|o| o.scene.as_deref()), new.scene.as_deref()) {
            (a, Some(b)) if a != Some(b) => {
                if let Err(e) = self.set_scene(new.node, a, b) {
                    self.host.borrow_mut().error(format!("scene: {e}"));
                }
            }
            (Some(_), None) => {
                self.engine.borrow_mut().remove_scene(new.node);
            }
            _ => {}
        }
    }

    /// Make effects and canvases again on a new device.
    pub(crate) fn restore_drawing(&mut self, canvases: bool) {
        let Some(root) = self.root.take() else { return };
        fn walk(app: &mut App, v: &VNode, canvases: bool) {
            if !v.shaders.is_empty() {
                app.host.borrow_mut().set_shaders(v.node, &v.shaders);
            }
            if let Some(d) = v.drawing.as_ref().filter(|_| canvases) {
                draw(&mut app.host.borrow_mut(), v.node, d);
            }
            for kid in &v.kids {
                walk(app, kid, canvases);
            }
        }
        walk(self, &root, canvases);
        self.root = Some(root);
    }

    fn scene_call(&mut self, op: &str, args: &[Val]) -> Result<Val, String> {
        self.host.borrow_mut().call(op, args)
    }

    fn set_scene(&mut self, node: NodeId, old: Option<&str>, new: &str) -> Result<(), String> {
        let id = Val::Num(node as f64);
        let desc: Value = serde_json::from_str(new).map_err(|e| e.to_string())?;
        self.load_scene_assets(node, &desc)?;
        let before: Option<Value> = old.and_then(|o| serde_json::from_str(o).ok());
        if let Some(before) = before.filter(|b| only_moved(b, &desc)) {
            // Nothing that owns GPU buffers changed.
            let list = |d: &Value, key: &str| d[key].as_array().cloned().unwrap_or_default();
            for (i, (a, b)) in list(&before, "meshes").iter().zip(list(&desc, "meshes")).enumerate() {
                for (key, op) in [("transform", "scene3d_set_transform"), ("material", "scene3d_set_material"), ("motion", "scene3d_set_motion"), ("instances", "scene3d_set_instances"), ("morphWeights", "scene3d_set_morph_weights")] {
                    if a[key] != b[key] {
                        let default = if matches!(key, "instances" | "morphWeights") { "[]".to_string() } else { "{}".to_string() };
                        let value = if b[key].is_null() { default } else { b[key].to_string() };
                        self.scene_call(op, &[id.clone(), Val::Num(i as f64), value.into()])?;
                    }
                }
                if a["parent"] != b["parent"] {
                    self.scene_call("scene3d_set_parent", &[id.clone(), Val::Num(i as f64), Val::Num(b["parent"].as_f64().unwrap_or(-1.0))])?;
                }
                if a["visible"] != b["visible"] {
                    self.scene_call("scene3d_set_visible", &[id.clone(), Val::Num(i as f64), Val::Bool(b["visible"].as_bool().unwrap_or(true))])?;
                }
            }
            for (i, (a, b)) in list(&before, "models").iter().zip(list(&desc, "models")).enumerate() {
                let index = Val::Num(i as f64);
                if a["transform"] != b["transform"] {
                    self.scene_call("scene3d_set_model", &[id.clone(), index.clone(), json_or_empty(&b["transform"])])?;
                }
                if a["visible"] != b["visible"] {
                    self.scene_call("scene3d_set_model", &[id.clone(), index.clone(), Val::Bool(b["visible"].as_bool().unwrap_or(true))])?;
                }
                if ["play", "loop", "speed"].iter().any(|k| a[k] != b[k]) {
                    self.play_model(&id, i, &b, b["fade"].as_f64().unwrap_or(0.2))?;
                }
            }
            for (i, (a, b)) in list(&before, "lights").iter().zip(list(&desc, "lights")).enumerate() {
                if *a != b {
                    self.scene_call("scene3d_set_light", &[id.clone(), Val::Num(i as f64), b.to_string().into()])?;
                }
            }
            for (key, op) in [("camera", "scene3d_set_camera"), ("environment", "scene3d_set_environment"), ("post", "scene3d_set_post"), ("fog", "scene3d_set_fog")] {
                if before[key] != desc[key] && !desc[key].is_null() {
                    self.scene_call(op, &[id.clone(), desc[key].to_string().into()])?;
                }
            }
            // These two may also be taken away again, which their default describes.
            for (key, op) in [("volumetrics", "scene3d_set_volumetrics"), ("particles", "scene3d_set_particles")] {
                if before[key] != desc[key] {
                    self.scene_call(op, &[id.clone(), desc[key].to_string().into()])?;
                }
            }
            if let Some(t) = desc["time"].as_f64().filter(|_| before["time"] != desc["time"]) {
                self.scene_call("scene3d_set_time", &[id, Val::Num(t)])?;
            }
            return Ok(());
        }
        self.scene_call("scene3d_upsert", &[id.clone(), new.into()])?;
        for (i, model) in desc["models"].as_array().into_iter().flatten().enumerate() {
            let text = |key: &str| Val::from(model[key].as_str().unwrap_or(""));
            self.scene_call("scene3d_add_model", &[id.clone(), text("src"), text("name"), json_or_empty(&model["transform"])])?;
            if model["visible"].as_bool() == Some(false) {
                self.scene_call("scene3d_set_model", &[id.clone(), Val::Num(i as f64), Val::Bool(false)])?;
            }
            if model["play"].as_str().is_some_and(|c| !c.is_empty()) {
                self.play_model(&id, i, model, 0.0)?;
            }
        }
        Ok(())
    }

    fn play_model(&mut self, scene: &Val, index: usize, model: &Value, fade: f64) -> Result<(), String> {
        let (looping, speed) = (model["loop"].as_bool().unwrap_or(true), model["speed"].as_f64().unwrap_or(1.0));
        self.scene_call("scene3d_play_model", &[scene.clone(), Val::Num(index as f64), model["play"].as_str().unwrap_or("").into(), Val::Bool(looping), Val::Num(speed), Val::Num(fade)])?;
        Ok(())
    }

    /// Textures, environment maps and material shaders a scene names, each loaded once.
    fn load_scene_assets(&mut self, node: NodeId, desc: &Value) -> Result<(), String> {
        for (key, field) in [("textures", "src"), ("hdris", "src"), ("shaders", "code")] {
            for item in desc[key].as_array().into_iter().flatten() {
                let id = item["id"].as_u64().unwrap_or(0);
                let value = item[field].as_str().unwrap_or("");
                let slot = (node, format!("{key}:{id}"));
                if self.scene_assets.get(&slot).is_some_and(|v| v == value) {
                    continue;
                }
                match key {
                    "textures" => {
                        let mut e = self.engine.borrow_mut();
                        let image = e.image_pixels(value).ok_or_else(|| format!("texture '{value}' is not a loaded image asset"))?;
                        e.scenes_mut().set_scene_texture(id as u32, image.rgba.to_vec(), image.width, image.height)?;
                        e.doc.dirty.paint = true;
                    }
                    "hdris" => drop(self.scene_call("scene3d_set_hdri", &[Val::Num(id as f64), value.into()])?),
                    _ => drop(self.scene_call("scene3d_register_shader", &[Val::Num(id as f64), value.into()])?),
                }
                self.scene_assets.insert(slot, value.to_string());
            }
        }
        Ok(())
    }

    /// The meshes under a point of a scene element, nearest first, as JSON.
    pub fn pick(&self, node: NodeId, x: f64, y: f64) -> String {
        let Some(r) = self.engine.borrow().element_rect(node).filter(|r| r[2] > 0.0 && r[3] > 0.0) else { return "[]".into() };
        let nx = (x - r[0] as f64) / r[2] as f64;
        let ny = (y - r[1] as f64) / r[3] as f64;
        let args = [node as f64, nx, ny, r[2] as f64, r[3] as f64].map(Val::Num);
        match self.host.borrow_mut().call("scene3d_raycast_screen", &args) {
            Ok(Val::Str(s)) => s,
            _ => "[]".into(),
        }
    }
}

fn json_or_empty(v: &Value) -> Val {
    if v.is_null() { "{}".into() } else { v.to_string().into() }
}

/// Whether two scenes differ only in what can change without new geometry.
fn only_moved(a: &Value, b: &Value) -> bool {
    let len = |v: &Value| v.as_array().map_or(0, Vec::len);
    let fixed = |m: &Value| (m["geo"].clone(), m["name"].clone(), m["parentName"].clone(), m["skin"].clone());
    let known = |v: &Value| v.as_object().map(|o| o.iter().filter(|(k, _)| !matches!(k.as_str(), "meshes" | "models" | "lights" | "camera" | "environment" | "post" | "fog" | "volumetrics" | "particles" | "time" | "textures" | "hdris" | "shaders")).map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>());
    len(&a["meshes"]) == len(&b["meshes"])
        && len(&a["lights"]) == len(&b["lights"])
        && len(&a["models"]) == len(&b["models"])
        && a["models"].as_array().into_iter().flatten().zip(b["models"].as_array().into_iter().flatten()).all(|(a, b)| a["src"] == b["src"] && a["name"] == b["name"])
        && ["camera", "environment", "post", "fog", "time"].iter().all(|k| a[k].is_null() == b[k].is_null())
        && known(a) == known(b)
        && a["meshes"].as_array().into_iter().flatten().zip(b["meshes"].as_array().into_iter().flatten()).all(|(a, b)| fixed(a) == fixed(b))
}

fn draw(host: &mut Host, node: NodeId, d: &Drawing) {
    let id = Val::Num(node as f64);
    if !d.keep {
        if let Err(e) = crate::canvas_ops::run(host, "canvas_resize", &[id]) {
            host.error(e);
            return;
        }
    }
    let strings: Vec<Val> = d.strings.iter().map(|s| Val::Str(s.clone())).collect();
    let mut words = Vec::with_capacity(d.words.len() + 2);
    words.extend([0.0, node as f64]);
    words.extend(&d.words);
    crate::canvas_ops::batch(host, &words, &strings);
}

fn collect(v: &VNode, listeners: &mut HashMap<NodeId, Vec<Listener>>, globals: &mut Vec<Bound>) {
    for l in &v.on {
        if is_global(&l.kind) {
            globals.push(Bound { node: v.node, listener: l.clone() });
        } else {
            listeners.entry(v.node).or_default().push(l.clone());
        }
    }
    for kid in &v.kids {
        collect(kid, listeners, globals);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_run() {
        assert_eq!(longest_increasing(&[Some(3), Some(0), None, Some(1), Some(2)]), [1, 3, 4]);
        assert_eq!(longest_increasing(&[None, None]), Vec::<usize>::new());
    }

    #[test]
    fn a_scene_that_only_moves_keeps_its_geometry() {
        let scene = |x: f64, kind: &str| serde_json::json!({ "meshes": [{ "geo": { "kind": kind }, "transform": { "pos": [x, 0, 0] } }], "lights": [] });
        assert!(only_moved(&scene(0.0, "box"), &scene(1.0, "box")));
        assert!(!only_moved(&scene(0.0, "box"), &scene(0.0, "sphere")));
        let mut more = scene(0.0, "box");
        more["background"] = "#fff".into();
        assert!(!only_moved(&scene(0.0, "box"), &more));
    }
}
