//! Imported models in a scene: many files side by side, each with an animation player of its own.
//!
//! A [`Model`] is a group node with the file's nodes below it, so placing it never disturbs what
//! its clips animate. Copies of one file share geometry, textures and clips through a
//! [`Template`]. A [`Player`] blends from whatever is on screen to the next clip, and can be
//! driven by a [`Machine`] of states and rules.

use crate::scene3d::{
    sample_quat_channel, sample_vec3_channel, sample_weights_channel, AnimPath, AnimationClip, Mesh, Scene, SceneId, SceneStore, Skin, TextureKey,
};
use glam::{Mat4, Quat, Vec3};
use serde::Deserialize;
use std::sync::Arc;

/// Clips fading out at once. Beyond it the faintest is dropped.
const MAX_TRACKS: usize = 6;
/// Most joints one mesh can be bound to: what fits the smallest uniform binding a GPU offers.
pub const MAX_SKIN_JOINTS: usize = 255;

/// An imported file, ready to be placed any number of times.
#[derive(Debug)]
pub struct Template {
    meshes: Vec<Mesh>,
    skins: Vec<Skin>,
    clips: Arc<Vec<Arc<AnimationClip>>>,
    rest: Arc<Vec<Rest>>,
}

/// How an animated node stands when no clip moves it. `node` counts within the model.
#[derive(Debug, Clone)]
struct Rest {
    node: usize,
    pose: Pose,
}

#[derive(Debug, Clone)]
struct Pose {
    pos: Vec3,
    rot: Quat,
    scale: Vec3,
    morph: Vec<f32>,
}

fn rest_poses(meshes: &[Mesh], clips: &[Arc<AnimationClip>]) -> Vec<Rest> {
    let mut nodes: Vec<usize> = clips.iter().flat_map(|c| c.channels.iter().map(|ch| ch.target_node)).filter(|n| *n < meshes.len()).collect();
    nodes.sort_unstable();
    nodes.dedup();
    let pose = |m: &Mesh| Pose { pos: m.local_pos, rot: m.local_rot, scale: m.local_scale, morph: m.morph_weights.clone() };
    nodes.into_iter().map(|node| Rest { node, pose: pose(&meshes[node]) }).collect()
}

#[derive(Debug, Clone)]
pub struct Model {
    pub id: u32,
    pub name: Option<String>,
    /// The group node everything else is below.
    pub root: usize,
    /// Places of the file's nodes in `Scene::meshes`.
    pub nodes: Arc<Vec<usize>>,
    pub clips: Arc<Vec<Arc<AnimationClip>>>,
    pub player: Player,
    rest: Arc<Vec<Rest>>,
    skins: Vec<usize>,
    /// Part of the scene's description, which alone can take it away.
    declared: bool,
    /// The file is the whole scene, whose own clips move the same nodes.
    whole: bool,
}

/// A clip that is playing or fading out. `clip` is `None` for the rest pose.
#[derive(Debug, Clone)]
struct Track {
    clip: Option<usize>,
    time: f32,
    speed: f32,
    looping: bool,
    /// Index into the machine's parameters and the value at which the clip plays at its own speed.
    gait: Option<(usize, f32)>,
    /// Share of the pose when the newest fade began.
    from: f32,
    ended: bool,
}

/// Plays one model's clips, always as a blend that adds up to one whole pose.
#[derive(Debug, Clone)]
pub struct Player {
    /// The newest is last, and fades in over the others.
    tracks: Vec<Track>,
    fade: f32,
    fade_seconds: f32,
    pub speed: f32,
    machine: Option<Arc<Machine>>,
    params: Vec<f32>,
    state: usize,
    /// Something changed that the next step has to show even if no time passes.
    dirty: bool,
}

impl Default for Player {
    fn default() -> Self {
        Player { tracks: Vec::new(), fade: 1.0, fade_seconds: 0.0, speed: 1.0, machine: None, params: Vec::new(), state: 0, dirty: false }
    }
}

/// What a model is playing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playing {
    pub clip: String,
    pub time: f32,
    pub duration: f32,
    /// How far the clip has faded in, 0 to 1.
    pub weight: f32,
    /// A clip that plays once has reached its end.
    pub ended: bool,
}

impl Player {
    /// The newest track's share.
    fn arrived(&self) -> f32 {
        let f = self.fade.clamp(0.0, 1.0);
        f * f * (3.0 - 2.0 * f)
    }

    fn weight(&self, i: usize) -> f32 {
        if i + 1 == self.tracks.len() { self.arrived() } else { self.tracks[i].from * (1.0 - self.arrived()) }
    }

    fn start(&mut self, mut track: Track, fade: f32) {
        if self.tracks.is_empty() {
            self.tracks.push(Track { clip: None, time: 0.0, speed: 1.0, looping: true, gait: None, from: 1.0, ended: true });
            self.fade = 1.0;
        }
        let weights: Vec<f32> = (0..self.tracks.len()).map(|i| self.weight(i)).collect();
        for (t, w) in self.tracks.iter_mut().zip(weights) {
            t.from = w;
        }
        while self.tracks.len() >= MAX_TRACKS {
            let faintest = (0..self.tracks.len()).min_by(|a, b| self.tracks[*a].from.total_cmp(&self.tracks[*b].from)).unwrap_or(0);
            self.tracks.remove(faintest);
            let sum: f32 = self.tracks.iter().map(|t| t.from).sum();
            self.tracks.iter_mut().for_each(|t| t.from /= sum.max(1e-6));
        }
        track.from = 0.0;
        self.tracks.push(track);
        self.fade = if fade > 0.0 { 0.0 } else { 1.0 };
        self.fade_seconds = fade;
        self.dirty = true;
    }

    /// Fade to a clip. A looping clip that is already playing goes on undisturbed.
    pub fn play(&mut self, clip: usize, looping: bool, speed: f32, fade: f32) {
        self.machine = None;
        self.params.clear();
        if let Some(t) = self.tracks.last_mut().filter(|t| looping && t.looping && t.clip == Some(clip)) {
            (t.speed, t.gait) = (speed, None);
            return;
        }
        self.start(Track { clip: Some(clip), time: if speed < 0.0 && !looping { f32::INFINITY } else { 0.0 }, speed, looping, gait: None, from: 0.0, ended: false }, fade);
    }

    /// Fade back to the pose the file was saved in.
    pub fn stop(&mut self, fade: f32) {
        self.machine = None;
        self.params.clear();
        if self.tracks.last().is_some_and(|t| t.clip.is_some()) {
            self.start(Track { clip: None, time: 0.0, speed: 1.0, looping: true, gait: None, from: 0.0, ended: true }, fade);
        }
    }

    /// Go to a moment of the current clip.
    pub fn seek(&mut self, time: f32) {
        if let Some(t) = self.tracks.last_mut().filter(|t| t.clip.is_some()) {
            (t.time, t.ended) = (time.max(0.0), false);
            self.dirty = true;
        }
    }

    pub fn run(&mut self, machine: Arc<Machine>, clips: &[Arc<AnimationClip>], fade: f32) {
        self.params = machine.params.iter().map(|_| 0.0).collect();
        self.machine = Some(machine);
        self.enter(0, clips, fade);
    }

    pub fn set_param(&mut self, name: &str, value: f32) -> Result<(), String> {
        let m = self.machine.as_ref().ok_or("the model has no animator")?;
        let i = m.params.iter().position(|p| p == name).ok_or_else(|| format!("no state or rule of the animator uses '{name}' (it has {})", m.params.join(", ")))?;
        self.params[i] = value;
        Ok(())
    }

    pub fn state(&self) -> Option<&str> {
        self.machine.as_ref().and_then(|m| m.states.get(self.state)).map(|s| s.name.as_str())
    }

    pub fn playing(&self, clips: &[Arc<AnimationClip>]) -> Playing {
        let Some((t, clip)) = self.tracks.last().and_then(|t| Some((t, clips.get(t.clip?)?))) else { return Playing::default() };
        Playing { clip: clip.name.clone(), time: t.time.min(clip.duration), duration: clip.duration, weight: self.arrived(), ended: t.ended }
    }

    fn rate(&self, t: &Track) -> f32 {
        t.speed * self.speed * t.gait.map_or(1.0, |(p, unit)| (self.params.get(p).copied().unwrap_or(0.0) / unit).max(0.0))
    }

    fn fading(&self) -> bool {
        self.fade < 1.0 && self.tracks.len() > 1
    }

    /// Whether the next step changes the pose.
    pub fn moving(&self, clips: &[Arc<AnimationClip>]) -> bool {
        self.dirty || self.fading() || self.tracks.iter().any(|t| !t.ended && self.rate(t) != 0.0 && t.clip.and_then(|c| clips.get(c)).is_some_and(|c| c.duration > 1e-5))
    }

    fn enter(&mut self, state: usize, clips: &[Arc<AnimationClip>], fade: f32) {
        let Some(machine) = self.machine.clone() else { return };
        let s = &machine.states[state];
        self.state = state;
        let clip = s.clip_index(clips);
        // A walk and a run keep step: the feet of both are at the same point of their stride.
        let stride = self.tracks.last().filter(|t| t.gait.is_some() && s.gait.is_some()).and_then(|t| Some(t.time / clips.get(t.clip?)?.duration.max(1e-5)));
        let time = stride.zip(clip.and_then(|c| clips.get(c))).map_or(0.0, |(at, c)| at.fract() * c.duration);
        self.start(Track { clip, time, speed: s.speed, looping: s.looping, gait: s.gait, from: 0.0, ended: false }, fade);
    }

    /// Follow the rules that hold now.
    fn decide(&mut self, clips: &[Arc<AnimationClip>]) {
        let Some(machine) = self.machine.clone() else { return };
        let (mut state, mut fade) = (self.state, None);
        for _ in 0..machine.states.len() {
            let remaining = match self.tracks.last() {
                // Only the state that is playing can end, not one passed through on the way.
                Some(t) if fade.is_none() && !t.looping => {
                    let left = clips.get(t.clip.unwrap_or(usize::MAX)).map_or(0.0, |c| c.duration - t.time);
                    if t.ended { 0.0 } else { left / self.rate(t).max(1e-5) }
                }
                _ => f32::INFINITY,
            };
            let holds = |r: &&Rule| {
                r.to != state && r.from.is_none_or(|f| f == state) && (!r.at_end || remaining <= r.fade.max(0.0)) && r.when.iter().all(|c| c.holds(&self.params))
            };
            let Some(rule) = machine.rules.iter().find(holds) else { break };
            state = rule.to;
            fade.get_or_insert(rule.fade);
        }
        if let Some(fade) = fade.filter(|_| state != self.state) {
            self.enter(state, clips, fade);
        }
    }

    fn advance(&mut self, clips: &[Arc<AnimationClip>], dt: f32) {
        // Blended gaits share one stride, as long as the blend of theirs.
        let strides = |p: &Player| {
            let (mut sum, mut weight) = (0.0, 0.0);
            for (i, t) in p.tracks.iter().enumerate().filter(|(_, t)| t.gait.is_some()) {
                let Some(clip) = t.clip.and_then(|c| clips.get(c)) else { continue };
                let w = p.weight(i).max(1e-4);
                sum += w * p.rate(t) / clip.duration.max(1e-5);
                weight += w;
            }
            (weight > 0.0).then(|| sum / weight)
        };
        let stride = strides(self);
        for i in 0..self.tracks.len() {
            let rate = self.rate(&self.tracks[i]);
            let t = &mut self.tracks[i];
            let Some(clip) = t.clip.and_then(|c| clips.get(c)) else { continue };
            let length = clip.duration;
            let rate = match stride {
                Some(stride) if t.gait.is_some() => stride * length,
                _ => rate,
            };
            t.time = if t.time.is_finite() { t.time + dt * rate } else { length };
            if length <= 1e-5 {
                t.time = 0.0;
                t.ended = !t.looping;
            } else if t.looping {
                t.time = t.time.rem_euclid(length);
            } else if (rate >= 0.0 && t.time >= length) || (rate < 0.0 && t.time <= 0.0) {
                t.time = t.time.clamp(0.0, length);
                t.ended = true;
            }
        }
        if self.fading() {
            self.fade = if self.fade_seconds > 0.0 { (self.fade + dt / self.fade_seconds).min(1.0) } else { 1.0 };
        }
    }
}

impl Model {
    /// Advance the clips and pose the nodes. Returns whether anything moved.
    pub(crate) fn step(&mut self, meshes: &mut [Mesh], dt: f32) -> bool {
        self.player.decide(&self.clips);
        if !self.player.moving(&self.clips) {
            return false;
        }
        self.player.advance(&self.clips, dt);
        self.pose(meshes);
        self.player.dirty = false;
        if !self.player.fading() {
            // What has faded out was posed once more, at no weight, to hand its nodes back.
            let last = self.player.tracks.len() - 1;
            self.player.tracks.drain(..last);
            if self.player.tracks[0].clip.is_none() {
                self.player.tracks.clear();
            }
        }
        true
    }

    fn pose(&self, meshes: &mut [Mesh]) {
        struct Sum {
            touched: bool,
            pos: Vec3,
            rot: glam::Vec4,
            scale: Vec3,
            morph: Vec<f32>,
        }
        let mut sums: Vec<Sum> = self.rest.iter().map(|r| Sum { touched: false, pos: Vec3::ZERO, rot: glam::Vec4::ZERO, scale: Vec3::ZERO, morph: vec![0.0; r.pose.morph.len()] }).collect();
        let slot = |node: usize| self.rest.binary_search_by_key(&node, |r| r.node).ok();
        for (i, track) in self.player.tracks.iter().enumerate() {
            let w = self.player.weight(i);
            let clip = track.clip.and_then(|c| self.clips.get(c));
            for s in clip.iter().flat_map(|c| &c.channels).filter_map(|ch| slot(ch.target_node)) {
                sums[s].touched = true;
            }
            if w <= 0.0 {
                continue;
            }
            let mut pose: Vec<Pose> = self.rest.iter().map(|r| r.pose.clone()).collect();
            for ch in clip.iter().flat_map(|c| &c.channels).filter(|ch| !ch.times.is_empty()) {
                let Some(p) = slot(ch.target_node).map(|s| &mut pose[s]) else { continue };
                let (times, values, t) = (&ch.times, &ch.values, track.time);
                match ch.path {
                    AnimPath::Translation => p.pos = sample_vec3_channel(times, values, ch.interp, t).unwrap_or(p.pos),
                    AnimPath::Scale => p.scale = sample_vec3_channel(times, values, ch.interp, t).unwrap_or(p.scale),
                    AnimPath::Rotation => p.rot = sample_quat_channel(times, values, ch.interp, t).unwrap_or(p.rot),
                    AnimPath::Weights => {
                        if let Some(m) = sample_weights_channel(times, values, ch.interp, t) {
                            p.morph = m;
                        }
                    }
                }
            }
            for (sum, p) in sums.iter_mut().zip(pose) {
                let rot = glam::Vec4::from(p.rot);
                sum.pos += p.pos * w;
                sum.scale += p.scale * w;
                // Both signs are the same rotation: take the one on the near side.
                sum.rot += if sum.rot.dot(rot) < 0.0 { -rot } else { rot } * w;
                if sum.morph.len() < p.morph.len() {
                    sum.morph.resize(p.morph.len(), 0.0);
                }
                sum.morph.iter_mut().zip(p.morph).for_each(|(a, b)| *a += b * w);
            }
        }
        for (rest, sum) in self.rest.iter().zip(sums).filter(|(_, s)| s.touched) {
            let Some(mesh) = self.nodes.get(rest.node).and_then(|n| meshes.get_mut(*n)) else { continue };
            mesh.local_pos = sum.pos;
            mesh.local_scale = sum.scale;
            mesh.local_rot = if sum.rot.length_squared() > 1e-8 { Quat::from_vec4(sum.rot).normalize() } else { rest.pose.rot };
            mesh.rebuild_transform();
            if !sum.morph.is_empty() {
                mesh.morph(&sum.morph);
            }
        }
    }

    pub fn clip(&self, name: &str) -> Result<usize, String> {
        self.clips.iter().position(|c| c.name == name).ok_or_else(|| {
            let names: Vec<&str> = self.clips.iter().map(|c| c.name.as_str()).collect();
            format!("the model has no clip '{name}' (it has {})", if names.is_empty() { "none".into() } else { names.join(", ") })
        })
    }
}

// -------------------------------------------------------------------------------------------
// State machine
// -------------------------------------------------------------------------------------------

/// States that each play a clip, and rules that say when to go from one to another.
#[derive(Debug, Clone)]
pub struct Machine {
    states: Vec<State>,
    rules: Vec<Rule>,
    params: Vec<String>,
}

#[derive(Debug, Clone)]
struct State {
    name: String,
    clip: String,
    looping: bool,
    speed: f32,
    gait: Option<(usize, f32)>,
}

impl State {
    fn clip_index(&self, clips: &[Arc<AnimationClip>]) -> Option<usize> {
        clips.iter().position(|c| c.name == self.clip)
    }
}

#[derive(Debug, Clone)]
struct Rule {
    from: Option<usize>,
    to: usize,
    fade: f32,
    at_end: bool,
    when: Vec<Condition>,
}

#[derive(Debug, Clone)]
struct Condition {
    param: usize,
    op: Op,
    value: f32,
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Less,
    AtMost,
    Equal,
    Not,
    AtLeast,
    More,
}

impl Condition {
    fn holds(&self, params: &[f32]) -> bool {
        let v = params[self.param];
        match self.op {
            Op::Less => v < self.value,
            Op::AtMost => v <= self.value,
            Op::Equal => v == self.value,
            Op::Not => v != self.value,
            Op::AtLeast => v >= self.value,
            Op::More => v > self.value,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MachineDesc {
    #[serde(default)]
    states: Vec<StateDesc>,
    #[serde(default)]
    rules: Vec<RuleDesc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StateDesc {
    name: String,
    clip: String,
    #[serde(rename = "loop")]
    looping: bool,
    #[serde(default = "one")]
    speed: f32,
    gait: Option<String>,
    #[serde(default = "one")]
    unit: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RuleDesc {
    from: String,
    to: String,
    #[serde(default)]
    fade: f32,
    #[serde(default)]
    at_end: bool,
    #[serde(default)]
    when: Vec<ConditionDesc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConditionDesc {
    param: String,
    op: String,
    value: f32,
}

fn one() -> f32 {
    1.0
}

impl Machine {
    /// Parse a description and check it against the clips it is going to play.
    pub fn parse(json: &str, clips: &[Arc<AnimationClip>]) -> Result<Machine, String> {
        let desc: MachineDesc = serde_json::from_str(json).map_err(|e| format!("animator: {e}"))?;
        if desc.states.is_empty() {
            return Err("animator: it needs at least one state".into());
        }
        let mut params: Vec<String> = Vec::new();
        let mut param = |name: String| {
            params.iter().position(|p| *p == name).unwrap_or_else(|| {
                params.push(name);
                params.len() - 1
            })
        };
        let mut states: Vec<State> = Vec::new();
        for s in desc.states {
            if s.name == "*" || states.iter().any(|o| o.name == s.name) {
                return Err(format!("animator: the state name '{}' is taken", s.name));
            }
            if !s.speed.is_finite() || !(s.unit.is_finite() && s.unit > 0.0) {
                return Err(format!("animator: state '{}' needs a finite speed, and a gait above 0", s.name));
            }
            let state = State { gait: s.gait.map(|p| (param(p), s.unit)), name: s.name, clip: s.clip, looping: s.looping, speed: s.speed };
            if state.clip_index(clips).is_none() {
                let names: Vec<&str> = clips.iter().map(|c| c.name.as_str()).collect();
                return Err(format!("animator: state '{}' plays '{}', which the model does not have (it has {})", state.name, state.clip, names.join(", ")));
            }
            states.push(state);
        }
        let find = |name: &str| states.iter().position(|s| s.name == name).ok_or_else(|| format!("animator: no state is called '{name}'"));
        let mut rules = Vec::new();
        for r in desc.rules {
            let mut when = Vec::new();
            for c in r.when {
                let op = match c.op.as_str() {
                    "<" => Op::Less,
                    "<=" => Op::AtMost,
                    "==" => Op::Equal,
                    "!=" => Op::Not,
                    ">=" => Op::AtLeast,
                    ">" => Op::More,
                    other => return Err(format!("animator: unknown comparison '{other}' (<, <=, ==, !=, >= or >)")),
                };
                when.push(Condition { param: param(c.param), op, value: c.value });
            }
            if !r.fade.is_finite() || r.fade < 0.0 {
                return Err("animator: a fade is 0 seconds or longer".into());
            }
            if when.is_empty() && !r.at_end {
                return Err(format!("animator: the rule from '{}' to '{}' has no condition", r.from, r.to));
            }
            let from = if r.from == "*" { None } else { Some(find(&r.from)?) };
            rules.push(Rule { from, to: find(&r.to)?, fade: r.fade, at_end: r.at_end, when });
        }
        Ok(Machine { states, rules, params })
    }
}

// -------------------------------------------------------------------------------------------
// Scene and store
// -------------------------------------------------------------------------------------------

impl Scene {
    pub(crate) fn mesh_mut(&mut self, index: usize) -> Result<&mut Mesh, String> {
        self.meshes.get_mut(index).filter(|m| !m.vacant).ok_or_else(|| format!("RangeError: mesh index {index} out of range"))
    }

    /// Put a mesh where a removed one was, or at the end.
    pub(crate) fn insert_mesh(&mut self, mesh: Mesh) -> usize {
        match self.free_meshes.pop() {
            Some(i) => {
                self.meshes[i] = mesh;
                i
            }
            None => {
                self.meshes.push(mesh);
                self.meshes.len() - 1
            }
        }
    }

    fn insert_skin(&mut self, skin: Skin) -> usize {
        match self.free_skins.pop() {
            Some(i) => {
                self.skins[i] = skin;
                i
            }
            None => {
                self.skins.push(skin);
                self.skins.len() - 1
            }
        }
    }

    pub fn model(&self, id: u32) -> Result<&Model, String> {
        self.models.iter().find(|m| m.id == id).ok_or_else(|| gone(id))
    }

    /// Make the whole scene, which came from one file, a model. Its nodes keep their places.
    pub(crate) fn adopt_as_model(&mut self) {
        let nodes: Vec<usize> = (0..self.meshes.len()).collect();
        let clips = Arc::new(self.animations.clone());
        let rest = Arc::new(rest_poses(&self.meshes, &clips));
        let root = self.meshes.len();
        for m in self.meshes.iter_mut().filter(|m| m.parent.is_none()) {
            m.parent = Some(root);
        }
        self.meshes.push(Mesh::group(None, Mat4::IDENTITY));
        self.declared = self.meshes.len();
        self.models = vec![Model { id: next_model(), name: None, root, nodes: Arc::new(nodes), clips, player: Player::default(), rest, skins: Vec::new(), declared: true, whole: true }];
    }

    /// Take away the given meshes and everything attached to them.
    fn vacate(&mut self, mut doomed: Vec<usize>) {
        let mut at = 0;
        while at < doomed.len() {
            let parent = doomed[at];
            at += 1;
            for i in 0..self.meshes.len() {
                if self.meshes[i].parent == Some(parent) && !doomed.contains(&i) {
                    if i < self.declared {
                        // The description still has it: it stays, where it was within its parent.
                        self.meshes[i].parent = None;
                    } else {
                        doomed.push(i);
                    }
                }
            }
        }
        let gone = |m: &Model| doomed.contains(&m.root);
        for skin in self.models.iter().filter(|m| gone(m)).flat_map(|m| m.skins.clone()).collect::<Vec<_>>() {
            self.skins[skin] = Skin { joints: Vec::new(), inverse_bind_matrices: Arc::default() };
            self.free_skins.push(skin);
        }
        self.models.retain(|m| !gone(m));
        for i in doomed {
            self.meshes[i] = Mesh { visible: false, vacant: true, ..Mesh::group(None, Mat4::IDENTITY) };
            self.free_meshes.push(i);
        }
    }
}

fn gone(id: u32) -> String {
    format!("model {id} is no longer in the scene")
}

fn next_model() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Seven numbers a pose: position, then rotation as a quaternion (x, y, z, w).
pub const POSE: usize = 7;

fn pose(p: &[f64]) -> Result<(Vec3, Quat), String> {
    let v: Vec<f32> = p.iter().map(|v| *v as f32).collect();
    let rot = Quat::from_xyzw(v[3], v[4], v[5], v[6]);
    if v.iter().any(|v| !v.is_finite()) || rot.length_squared() < 1e-12 {
        return Err("a pose is a finite position and a rotation".into());
    }
    Ok((Vec3::new(v[0], v[1], v[2]), rot.normalize()))
}

impl SceneStore {
    /// Whether a file has been imported into the scene, so that adding it again needs no loading.
    pub fn has_template(&self, scene: SceneId, source: &str) -> bool {
        self.templates.contains_key(&(scene, source.to_string()))
    }

    /// Import a file for [`SceneStore::add_model`].
    pub fn add_template(&mut self, scene: SceneId, source: &str, loaded: crate::gltf::Loaded) -> Result<(), String> {
        for tex in &loaded.textures {
            Self::validate_texture(&tex.rgba, tex.width, tex.height)?;
        }
        let parsed = Scene::from_json(&loaded.scene_json)?;
        if let Some(s) = parsed.skins.iter().find(|s| s.joints.len() > MAX_SKIN_JOINTS) {
            return Err(format!("glTF: a skin has {} joints, and at most {MAX_SKIN_JOINTS} are supported", s.joints.len()));
        }
        // Images are numbered from the same start in every file.
        let base = crate::gltf::TEXTURE_ID_BASE;
        let used = self.textures.keys().filter_map(|k| matches!(k, TextureKey::Embedded(owner, _) if *owner == scene).then_some(k));
        let offset = used.filter_map(|k| if let TextureKey::Embedded(_, id) = k { Some(id + 1 - base) } else { None }).max().unwrap_or(0);
        let mut meshes = parsed.meshes;
        for m in &mut meshes {
            let m = &mut m.material;
            for id in [&mut m.texture_id, &mut m.normal_texture_id, &mut m.metallic_roughness_texture_id, &mut m.ao_texture_id, &mut m.emissive_texture_id] {
                *id = id.map(|id| if id >= base { id + offset } else { id });
            }
        }
        for tex in loaded.textures {
            self.insert_texture(TextureKey::Embedded(scene, tex.id + offset), tex.rgba, tex.width, tex.height);
        }
        let clips = Arc::new(parsed.animations);
        let rest = Arc::new(rest_poses(&meshes, &clips));
        self.templates.insert((scene, source.to_string()), Arc::new(Template { meshes, skins: parsed.skins, clips, rest }));
        Ok(())
    }

    /// Add a copy of an imported file. Returns the model's id, which is never used again.
    pub fn add_model(&mut self, scene: SceneId, source: &str, name: Option<&str>, place: Mat4, declared: bool) -> Result<u32, String> {
        let t = self.templates.get(&(scene, source.to_string())).cloned().ok_or_else(|| format!("'{source}' has not been loaded"))?;
        let s = self.edit(scene)?;
        let root = s.insert_mesh(Mesh::group(name.map(str::to_string), place));
        // Parents may come after their children, so find every node's place first.
        let nodes: Vec<usize> = t
            .meshes
            .iter()
            .map(|m| {
                let mut m = m.clone();
                s.take_material(&mut m.material);
                s.insert_mesh(m)
            })
            .collect();
        let skins: Vec<usize> = t
            .skins
            .iter()
            .map(|k| s.insert_skin(Skin { joints: k.joints.iter().map(|j| nodes[*j]).collect(), inverse_bind_matrices: k.inverse_bind_matrices.clone() }))
            .collect();
        for (source, at) in t.meshes.iter().zip(&nodes) {
            let m = &mut s.meshes[*at];
            m.parent = Some(source.parent.map_or(root, |p| nodes[p]));
            m.skin_index = source.skin_index.and_then(|k| skins.get(k)).copied();
        }
        if declared {
            s.declared = s.meshes.len();
        }
        let id = next_model();
        s.models.push(Model { id, name: name.map(str::to_string), root, nodes: Arc::new(nodes), clips: t.clips.clone(), player: Player::default(), rest: t.rest.clone(), skins, declared, whole: false });
        Ok(id)
    }

    /// Take a model out of the scene, with what is attached to it.
    pub fn remove_model(&mut self, scene: SceneId, id: u32) -> Result<(), String> {
        let s = self.edit(scene)?;
        let m = s.model(id)?;
        if m.declared {
            return Err("the scene's description has this model: leave it out there, or hide it".into());
        }
        let doomed = std::iter::once(m.root).chain(m.nodes.iter().copied()).collect();
        s.vacate(doomed);
        Ok(())
    }

    pub fn remove_mesh(&mut self, scene: SceneId, index: usize) -> Result<(), String> {
        let s = self.edit(scene)?;
        s.mesh_mut(index)?;
        if index < s.declared {
            return Err("the scene's description has this mesh: leave it out there, or hide it".into());
        }
        if s.models.iter().any(|m| m.root == index || m.nodes.contains(&index)) {
            return Err("this mesh is part of a model: remove the model, or hide the mesh".into());
        }
        s.vacate(vec![index]);
        Ok(())
    }

    /// Change a model's player and show the result at once.
    pub fn with_player<T>(&mut self, scene: SceneId, id: u32, f: impl FnOnce(&mut Player, &[Arc<AnimationClip>]) -> Result<T, String>) -> Result<T, String> {
        let s = self.edit(scene)?;
        let m = s.models.iter_mut().find(|m| m.id == id).ok_or_else(|| gone(id))?;
        let out = f(&mut m.player, &m.clips)?;
        m.player.decide(&m.clips);
        if m.player.dirty {
            m.step(&mut s.meshes, 0.0);
            if m.whole {
                s.anim_states.clear();
            }
        }
        Ok(out)
    }

    /// Place several meshes at once: seven numbers each, see [`POSE`]. Scales stay.
    pub fn set_poses(&mut self, scene: SceneId, meshes: &[i64], poses: &[f64]) -> Result<(), String> {
        if poses.len() != meshes.len() * POSE {
            return Err(format!("{} meshes need {} numbers, not {}", meshes.len(), meshes.len() * POSE, poses.len()));
        }
        if meshes.is_empty() {
            return Ok(());
        }
        let s = self.edit(scene)?;
        for (i, p) in meshes.iter().zip(poses.chunks_exact(POSE)) {
            let mesh = s.mesh_mut(usize::try_from(*i).unwrap_or(usize::MAX))?;
            (mesh.local_pos, mesh.local_rot) = pose(p)?;
            mesh.rebuild_transform();
        }
        Ok(())
    }

    /// Place every copy of a mesh: seven numbers each, see [`POSE`]. Copies that were there keep
    /// their scale; there are as many afterwards as there are poses.
    pub fn set_instance_poses(&mut self, scene: SceneId, index: usize, poses: &[f64]) -> Result<(), String> {
        if poses.is_empty() || poses.len() % POSE != 0 {
            return Err("copies need seven numbers each, and at least one copy".into());
        }
        let mesh = self.edit(scene)?.mesh_mut(index)?;
        let first = mesh.instances.first().copied().unwrap_or(if mesh.parent.is_some() { Mat4::IDENTITY } else { mesh.transform });
        let (own, size) = (first.to_scale_rotation_translation().0, mesh.instances.len());
        let mut out = Vec::with_capacity(poses.len() / POSE);
        for (i, p) in poses.chunks_exact(POSE).enumerate() {
            let (pos, rot) = pose(p)?;
            let scale = if i < size { mesh.instances[i].to_scale_rotation_translation().0 } else { own };
            out.push(Mat4::from_scale_rotation_translation(scale, rot, pos));
        }
        mesh.instances = out;
        Ok(())
    }

    /// Draw one more copy of a mesh. The mesh's own place becomes copy 0. Returns the new one's number.
    pub fn add_instance(&mut self, scene: SceneId, index: usize, place: Mat4) -> Result<usize, String> {
        let mesh = self.edit(scene)?.mesh_mut(index)?;
        if mesh.instances.is_empty() {
            // Copies are placed within the parent, and the mesh's own placement no longer counts.
            mesh.instances.push(if mesh.parent.is_some() { Mat4::IDENTITY } else { mesh.transform });
        }
        let inside = if mesh.parent.is_some() { mesh.transform.inverse() } else { Mat4::IDENTITY };
        mesh.instances.push(inside * place * Mat4::from_scale(mesh.size));
        Ok(mesh.instances.len() - 1)
    }

    /// Take one copy away; those after it move down by one.
    pub fn remove_instance(&mut self, scene: SceneId, index: usize, copy: usize) -> Result<(), String> {
        let mesh = self.edit(scene)?.mesh_mut(index)?;
        if copy >= mesh.instances.len() {
            return Err(format!("the mesh has no copy {copy}"));
        }
        if mesh.instances.len() == 1 {
            return Err("this is the last copy: hide or remove the mesh instead".into());
        }
        mesh.instances.remove(copy);
        Ok(())
    }

    pub fn look(&mut self, scene: SceneId, position: [f64; 3], target: [f64; 3]) -> Result<(), String> {
        if position.iter().chain(&target).any(|v| !v.is_finite()) {
            return Err("the camera needs finite coordinates".into());
        }
        let s = self.edit(scene)?;
        s.camera.position = Vec3::from(position.map(|v| v as f32));
        s.camera.target = Vec3::from(target.map(|v| v as f32));
        Ok(())
    }

    /// Where a mesh is in the world: its position and rotation, as in [`POSE`], with parents,
    /// clips and motion applied.
    pub fn world_pose(&self, scene: SceneId, index: usize) -> Result<[f64; POSE], String> {
        let s = self.get(scene).ok_or("InvalidStateError: scene does not exist")?;
        if s.meshes.get(index).is_none_or(|m| m.vacant) {
            return Err(format!("RangeError: mesh index {index} out of range"));
        }
        let (_, r, p) = s.compute_world_transforms()[index].0.to_scale_rotation_translation();
        Ok([p.x, p.y, p.z, r.x, r.y, r.z, r.w].map(f64::from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::Loaded;

    /// One node, moved by: Rise (y 0 to 2 in 1 s), Side (x 4, 2 s), Walk (x 0 to 1, 1 s) and Run
    /// (x 0 to 1, 0.5 s).
    const FILE: &str = r#"{"meshes":[{"name":"body","geo":{"kind":"box"},"transform":{"pos":[0,0,7]}},{"name":"hand","geo":{"kind":"box"},"parent":0}],"animations":[
        {"name":"Rise","channels":[{"targetNode":0,"path":"translation","times":[0,1],"values":[0,0,7,0,2,7]}]},
        {"name":"Side","channels":[{"targetNode":0,"path":"translation","times":[0,2],"values":[4,0,7,4,0,7]}]},
        {"name":"Walk","channels":[{"targetNode":0,"path":"translation","times":[0,1],"values":[0,0,7,1,0,7]}]},
        {"name":"Run","channels":[{"targetNode":0,"path":"translation","times":[0,0.5],"values":[0,0,7,1,0,7]}]}]}"#;

    fn store() -> SceneStore {
        let mut s = SceneStore::default();
        s.upsert_json(1, r#"{"meshes":[{"name":"floor","geo":{"kind":"plane"}}]}"#).unwrap();
        s.add_template(1, "a.glb", Loaded { scene_json: FILE.into(), textures: Vec::new(), meshes: 2, triangles: 24 }).unwrap();
        s
    }
    fn add(s: &mut SceneStore, x: f32) -> u32 {
        s.add_model(1, "a.glb", None, Mat4::from_translation(Vec3::new(x, 0.0, 0.0)), false).unwrap()
    }
    fn play(s: &mut SceneStore, id: u32, clip: &str, looping: bool, fade: f32) {
        let clip = s.get(1).unwrap().model(id).unwrap().clip(clip).unwrap();
        s.with_player(1, id, |p, _| Ok(p.play(clip, looping, 1.0, fade))).unwrap();
    }
    fn at(s: &SceneStore, id: u32) -> [f64; 3] {
        let node = s.get(1).unwrap().model(id).unwrap().nodes[0];
        s.world_pose(1, node).unwrap()[..3].try_into().unwrap()
    }
    fn close(a: [f64; 3], b: [f64; 3]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3), "{a:?} is not {b:?}");
    }
    fn live(s: &SceneStore) -> bool {
        s.get(1).unwrap().is_live()
    }

    #[test]
    fn copies_play_on_their_own_and_stay_where_they_are_put() {
        let mut s = store();
        let (a, b) = (add(&mut s, 10.0), add(&mut s, 20.0));
        assert!(!live(&s));
        play(&mut s, a, "Rise", true, 0.0);
        play(&mut s, b, "Side", true, 0.0);
        assert!(live(&s));
        s.step_animations(1, 0.5).unwrap();
        close(at(&s, a), [10.0, 1.0, 7.0]);
        close(at(&s, b), [24.0, 0.0, 7.0]);
        s.with_player(1, a, |p, _| Ok(p.speed = 0.0)).unwrap();
        s.step_animations(1, 0.25).unwrap();
        close(at(&s, a), [10.0, 1.0, 7.0]);
        assert_eq!(s.get(1).unwrap().meshes[0].name.as_deref(), Some("floor"));
    }

    #[test]
    fn a_crossfade_never_jumps_even_when_interrupted() {
        let mut s = store();
        let id = add(&mut s, 0.0);
        play(&mut s, id, "Side", true, 0.0);
        let mut last = at(&s, id);
        for i in 0..120 {
            match i {
                5 => play(&mut s, id, "Rise", false, 0.5),
                15 => play(&mut s, id, "Side", true, 0.5),
                25 => s.with_player(1, id, |p, _| Ok(p.stop(0.5))).unwrap(),
                _ => {}
            }
            s.step_animations(1, 1.0 / 60.0).unwrap();
            let now = at(&s, id);
            let moved: f64 = now.iter().zip(last).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt();
            assert!(moved < 0.35, "step {i} moved {moved}");
            last = now;
        }
        close(last, [0.0, 0.0, 7.0]);
        assert!(!live(&s), "the rest pose costs nothing");
    }

    #[test]
    fn a_clip_that_plays_once_holds_its_end_and_stops_costing() {
        let mut s = store();
        let id = add(&mut s, 0.0);
        play(&mut s, id, "Rise", false, 0.0);
        s.step_animations(1, 0.9).unwrap();
        s.step_animations(1, 0.9).unwrap();
        close(at(&s, id), [0.0, 2.0, 7.0]);
        let m = s.get(1).unwrap().model(id).unwrap();
        assert!(m.player.playing(&m.clips).ended && !live(&s));
        assert!(m.clip("Fly").unwrap_err().contains("Rise, Side, Walk, Run"));
    }

    const MOVES: &str = r#"{"states":[{"name":"idle","clip":"Side","loop":true},{"name":"walk","clip":"Walk","loop":true,"gait":"speed","unit":2},
        {"name":"run","clip":"Run","loop":true,"gait":"speed","unit":4},{"name":"jump","clip":"Rise","loop":false}],
        "rules":[{"from":"*","to":"jump","fade":0.1,"when":[{"param":"air","op":"==","value":1}]},
        {"from":"jump","to":"idle","fade":0.2,"atEnd":true,"when":[{"param":"air","op":"==","value":0}]},
        {"from":"idle","to":"walk","fade":0.1,"when":[{"param":"speed","op":">","value":0.1}]},
        {"from":"walk","to":"run","fade":0.1,"when":[{"param":"speed","op":">","value":3}]},
        {"from":"run","to":"walk","fade":0.1,"when":[{"param":"speed","op":"<=","value":3}]},
        {"from":"walk","to":"idle","fade":0.1,"when":[{"param":"speed","op":"<=","value":0.1}]}]}"#;

    #[test]
    fn an_animator_follows_its_rules() {
        let mut s = store();
        let id = add(&mut s, 0.0);
        s.with_player(1, id, |p, clips| Ok(p.run(Machine::parse(MOVES, clips)?.into(), clips, 0.0))).unwrap();
        let state = |s: &SceneStore| s.get(1).unwrap().model(id).unwrap().player.state().unwrap().to_string();
        let set = |s: &mut SceneStore, k: &str, v: f32| s.with_player(1, id, |p, _| p.set_param(k, v)).unwrap();
        assert_eq!(state(&s), "idle");
        set(&mut s, "speed", 1.0);
        assert_eq!(state(&s), "walk");
        // At half the pace the clip runs at half its speed.
        s.step_animations(1, 0.1).unwrap();
        s.step_animations(1, 0.1).unwrap();
        let time = |s: &SceneStore| { let m = s.get(1).unwrap().model(id).unwrap(); m.player.playing(&m.clips).time };
        assert!((time(&s) - 0.1).abs() < 1e-3, "{}", time(&s));
        // A run picks up the stride where the walk was: a tenth of the way.
        set(&mut s, "speed", 4.0);
        assert_eq!(state(&s), "run");
        assert!((time(&s) - 0.05).abs() < 1e-3, "{}", time(&s));
        // One call passes through several states.
        set(&mut s, "speed", 0.0);
        assert_eq!(state(&s), "idle");
        set(&mut s, "air", 1.0);
        set(&mut s, "air", 0.0);
        assert_eq!(state(&s), "jump", "the clip has to end first");
        for _ in 0..50 { s.step_animations(1, 0.02).unwrap(); }
        assert_eq!(state(&s), "idle");
        assert!(s.with_player(1, id, |p, _| p.set_param("sped", 1.0)).unwrap_err().contains("speed"));
    }

    #[test]
    fn an_animator_is_checked_when_it_is_given() {
        let s = { let mut s = store(); add(&mut s, 0.0); s };
        let clips = s.get(1).unwrap().models[0].clips.clone();
        for (json, says) in [
            (r#"{}"#, "at least one state"),
            (r#"{"states":[{"name":"a","clip":"Nope","loop":true}]}"#, "does not have"),
            (r#"{"states":[{"name":"a","clip":"Rise","loop":true}],"rules":[{"from":"a","to":"b","atEnd":true}]}"#, "'b'"),
            (r#"{"states":[{"name":"a","clip":"Rise","loop":true}],"rules":[{"from":"*","to":"a"}]}"#, "no condition"),
            (r#"{"states":[{"name":"a","clip":"Rise","loop":true}],"rules":[{"from":"*","to":"a","when":[{"param":"x","op":"=","value":1}]}]}"#, "comparison"),
        ] {
            let e = Machine::parse(json, &clips).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    #[test]
    fn removed_models_free_their_place_and_take_what_hangs_on_them() {
        let mut s = store();
        let id = add(&mut s, 0.0);
        let size = s.get(1).unwrap().meshes.len();
        let hand = s.get(1).unwrap().model(id).unwrap().nodes[1];
        let sword = s.add_mesh_json(1, r#"{"geo":{"kind":"box"},"transform":{"pos":[1,0,0]}}"#).unwrap();
        s.set_mesh_parent(1, sword, Some(hand)).unwrap();
        assert!((s.world_pose(1, sword).unwrap()[2] - 7.0).abs() < 1e-4);
        assert!(s.set_mesh_parent(1, hand, Some(sword)).is_err(), "a loop");
        assert!(s.remove_mesh(1, hand).is_err() && s.remove_mesh(1, 0).is_err());
        s.remove_model(1, id).unwrap();
        assert!(s.remove_model(1, id).is_err() && s.world_pose(1, sword).is_err());
        let again = add(&mut s, 5.0);
        assert_ne!(again, id);
        assert_eq!(s.get(1).unwrap().meshes.len(), size + 1, "places are used again");
        close(at(&s, again), [5.0, 0.0, 7.0]);
        for _ in 0..50 {
            let id = add(&mut s, 0.0);
            s.remove_model(1, id).unwrap();
        }
        assert!(s.get(1).unwrap().meshes.len() <= size + 4);
    }

    #[test]
    fn linear_colours_of_a_file_survive_the_scenes_decoding() {
        let colour = |scene: &str| {
            let mut s = SceneStore::default();
            s.upsert_json(1, scene).unwrap();
            let file = r#"{"meshes":[{"geo":{"kind":"box"},"material":{"color":[0.214,0.5,1,0.5]}}]}"#;
            s.add_template(1, "a", Loaded { scene_json: file.into(), textures: Vec::new(), meshes: 1, triangles: 12 }).unwrap();
            let id = s.add_model(1, "a", None, Mat4::IDENTITY, false).unwrap();
            let scene = s.get(1).unwrap();
            scene.meshes[scene.model(id).unwrap().nodes[0]].material.base_color
        };
        let c = colour(r#"{"tonemap":"aces","meshes":[]}"#);
        assert!((c[0] - 0.5).abs() < 2e-3 && (c[2] - 1.0).abs() < 1e-5 && c[3] == 0.5, "{c:?}");
        assert_eq!(colour(r#"{"tonemap":"aces","post":{"srgb":false},"meshes":[]}"#), [0.214, 0.5, 1.0, 0.5]);
    }

    #[test]
    fn many_poses_and_copies_are_placed_at_once() {
        let mut s = store();
        let a = s.add_mesh_json(1, r#"{"geo":{"kind":"box","size":[2,2,2]}}"#).unwrap();
        s.set_poses(1, &[a as i64], &[1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 1.0]).unwrap();
        assert_eq!(s.world_pose(1, a).unwrap()[..3], [1.0, 2.0, 3.0]);
        let size = |m: Mat4| m.to_scale_rotation_translation().0;
        assert_eq!(size(s.get(1).unwrap().meshes[a].transform), Vec3::splat(2.0), "its size stays");
        assert!(s.set_poses(1, &[a as i64], &[0.0; 6]).is_err());
        assert!(s.set_poses(1, &[999], &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]).is_err());
        assert!(s.set_poses(1, &[a as i64], &[f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]).is_err());
        assert_eq!(s.add_instance(1, a, Mat4::from_translation(Vec3::X)).unwrap(), 1);
        let many: Vec<f64> = (0..5).flat_map(|i| [i as f64, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]).collect();
        s.set_instance_poses(1, a, &many).unwrap();
        let copies = &s.get(1).unwrap().meshes[a].instances;
        assert!(copies.len() == 5 && copies.iter().all(|m| size(*m) == Vec3::splat(2.0)));
        s.remove_instance(1, a, 0).unwrap();
        assert_eq!(s.get(1).unwrap().meshes[a].instances[0].w_axis.x, 1.0);
        assert!(s.remove_instance(1, a, 9).is_err());
    }
}
