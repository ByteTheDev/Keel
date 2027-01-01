//! Descriptions of a scene's effects: motion, camera controls, particles, volumetric light, lens
//! effects and the procedural surfaces. The GPU side is in `scene3d_fx.wgsl`.

use glam::{Mat4, Quat, Vec3};
use serde_json::{Map, Value};

// ---- Reading JSON -----------------------------------------------------------------------------

type Object = Map<String, Value>;

/// Check that an object has no misspelt keys: a silently ignored setting is hard to notice.
fn known(what: &str, o: &Object, keys: &[&str]) -> Result<(), String> {
    match o.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => Err(format!("{what}: unknown key \"{k}\" (expected {})", keys.join(", "))),
        None => Ok(()),
    }
}

fn num(what: &str, o: &Object, key: &str, default: f32, lo: f32, hi: f32) -> Result<f32, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_f64().filter(|v| v.is_finite()).map(|v| (v as f32).clamp(lo, hi)).ok_or_else(|| format!("{what}.{key} must be a number")),
    }
}

fn vec3(what: &str, o: &Object, key: &str, default: Vec3) -> Result<Vec3, String> {
    let bad = || format!("{what}.{key} must be three numbers");
    match o.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => Ok(Vec3::splat(n.as_f64().unwrap_or(0.0) as f32)),
        Some(Value::Array(a)) if a.len() == 3 => {
            let mut out = [0.0f32; 3];
            for (o, v) in out.iter_mut().zip(a) {
                *o = v.as_f64().filter(|v| v.is_finite()).ok_or_else(bad)? as f32;
            }
            Ok(Vec3::from(out))
        }
        Some(_) => Err(bad()),
    }
}

fn flag(what: &str, o: &Object, key: &str, default: bool) -> Result<bool, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| format!("{what}.{key} must be true or false")),
    }
}

// ---- Motion -----------------------------------------------------------------------------------

/// Movement the engine runs by itself. It is a function of the scene's time, added to the mesh's
/// own transform, so picking, culling and shadows follow it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Turn around each axis, in degrees per second.
    pub spin: Vec3,
    /// Height of the hover, and its cycles per second.
    pub float: f32,
    pub float_speed: f32,
    /// Largest lean while hovering, in degrees.
    pub sway: f32,
    /// Relative growth of the pulse, and its cycles per second.
    pub pulse: f32,
    pub pulse_speed: f32,
    /// Degrees per second around `orbit_center`'s vertical axis.
    pub orbit: f32,
    pub orbit_center: Vec3,
    /// Offset into every cycle, in turns. Instances add their own.
    pub phase: f32,
}

impl Motion {
    pub fn parse(tag: &str, v: &Value) -> Result<Option<Motion>, String> {
        let o = match v {
            Value::Null | Value::Bool(false) => return Ok(None),
            Value::Object(o) => o,
            _ => return Err(format!("{tag}.motion must be an object")),
        };
        let what = &format!("{tag}.motion");
        known(what, o, &["spin", "float", "floatSpeed", "sway", "pulse", "pulseSpeed", "orbit", "orbitCenter", "phase"])?;
        // A single number spins around the vertical axis.
        let spin = match o.get("spin") {
            Some(Value::Number(n)) => Vec3::new(0.0, n.as_f64().unwrap_or(0.0) as f32, 0.0),
            _ => vec3(what, o, "spin", Vec3::ZERO)?,
        };
        Ok(Some(Motion {
            spin,
            float: num(what, o, "float", 0.0, -1e4, 1e4)?,
            float_speed: num(what, o, "floatSpeed", 0.25, 0.0, 60.0)?,
            sway: num(what, o, "sway", 0.0, -180.0, 180.0)?,
            pulse: num(what, o, "pulse", 0.0, 0.0, 0.99)?,
            pulse_speed: num(what, o, "pulseSpeed", 0.5, 0.0, 60.0)?,
            orbit: num(what, o, "orbit", 0.0, -3600.0, 3600.0)?,
            orbit_center: vec3(what, o, "orbitCenter", Vec3::ZERO)?,
            phase: num(what, o, "phase", 0.0, -1e4, 1e4)?,
        }))
    }

    /// `base` as it stands at `time`. `index` is the instance: each one hovers out of step.
    pub fn apply(&self, base: Mat4, time: f32, index: usize) -> Mat4 {
        let turn = self.phase + index as f32 * 0.381_966;
        let wave = |speed: f32, shift: f32| ((time * speed + turn + shift) * std::f32::consts::TAU).sin();
        let (mut scale, mut rot, mut pos) = base.to_scale_rotation_translation();
        rot = Quat::from_scaled_axis(self.spin * (std::f32::consts::PI / 180.0 * time)) * rot;
        if self.sway != 0.0 {
            let lean = self.sway.to_radians();
            rot = Quat::from_rotation_x(lean * wave(self.float_speed * 0.73, 0.2)) * Quat::from_rotation_z(lean * wave(self.float_speed * 0.61, 0.55)) * rot;
        }
        scale *= 1.0 + self.pulse * wave(self.pulse_speed, 0.0);
        if self.orbit != 0.0 {
            let q = Quat::from_rotation_y((self.orbit * time).to_radians());
            pos = self.orbit_center + q * (pos - self.orbit_center);
            rot = q * rot;
        }
        pos.y += self.float * wave(self.float_speed, 0.0);
        Mat4::from_scale_rotation_translation(scale, rot, pos)
    }
}

// ---- Camera controls --------------------------------------------------------------------------

/// Orbit controls: drag to turn, scroll or pinch to zoom, with inertia, plus automatic movement.
/// Everything is an offset from the camera the application describes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controls {
    /// The user may turn the view.
    pub drag: bool,
    pub zoom: bool,
    /// Degrees per second the camera circles by itself.
    pub auto: f32,
    /// Slow handheld drift, in degrees.
    pub sway: f32,
    /// Seconds until a flick has lost about two thirds of its speed.
    pub inertia: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    /// Lowest and highest angle above the horizon, in degrees.
    pub min_pitch: f32,
    pub max_pitch: f32,
    state: OrbitState,
}

/// Where the user has taken the view. It survives a new description of the scene.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct OrbitState {
    yaw: f32,
    pitch: f32,
    /// Natural logarithm of the zoom factor, and the value it eases towards.
    zoom: f32,
    zoom_goal: f32,
    speed: [f32; 2],
    held: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Controls { drag: false, zoom: false, auto: 0.0, sway: 0.0, inertia: 0.35, min_distance: 0.05, max_distance: 1e5, min_pitch: -85.0, max_pitch: 85.0, state: OrbitState::default() }
    }
}

impl Controls {
    /// Read `controls`, `autoOrbit` and `sway` of a camera description.
    pub fn parse(camera: &Object, mut out: Controls) -> Result<Controls, String> {
        let what = "scene.camera.controls";
        match camera.get("controls") {
            None => {}
            Some(Value::Null | Value::Bool(false)) => (out.drag, out.zoom) = (false, false),
            Some(Value::Bool(true)) => (out.drag, out.zoom) = (true, true),
            Some(Value::String(s)) if s == "orbit" => (out.drag, out.zoom) = (true, true),
            Some(Value::String(s)) if s == "none" => (out.drag, out.zoom) = (false, false),
            Some(Value::Object(o)) => {
                known(what, o, &["kind", "drag", "zoom", "inertia", "minDistance", "maxDistance", "minPitch", "maxPitch"])?;
                out.drag = flag(what, o, "drag", true)?;
                out.zoom = flag(what, o, "zoom", true)?;
                out.inertia = num(what, o, "inertia", out.inertia, 0.0, 10.0)?;
                out.min_distance = num(what, o, "minDistance", out.min_distance, 1e-3, 1e6)?;
                out.max_distance = num(what, o, "maxDistance", out.max_distance, out.min_distance, 1e6)?;
                out.min_pitch = num(what, o, "minPitch", out.min_pitch, -89.0, 89.0)?;
                out.max_pitch = num(what, o, "maxPitch", out.max_pitch, out.min_pitch, 89.0)?;
            }
            Some(_) => return Err(format!("{what} must be \"orbit\", \"none\", true, false or an object")),
        }
        out.auto = num("scene.camera", camera, "autoOrbit", out.auto, -360.0, 360.0)?;
        out.sway = num("scene.camera", camera, "sway", out.sway, 0.0, 45.0)?;
        Ok(out)
    }

    /// Keep the view the user has chosen when the scene is described again.
    pub fn keep_view(&mut self, old: &Controls) {
        self.state = old.state;
    }

    /// Whether the camera moves without further input.
    pub fn moving(&self) -> bool {
        self.auto != 0.0 || self.sway != 0.0 || self.coasting()
    }

    /// Whether the user's last movement is still playing out.
    pub fn coasting(&self) -> bool {
        let s = &self.state;
        s.speed.iter().any(|v| v.abs() > 0.05) || (s.zoom - s.zoom_goal).abs() > 1e-3
    }

    pub fn grab(&mut self) {
        self.state.held = true;
        self.state.speed = [0.0; 2];
    }

    /// Turn by a pointer movement, given as a fraction of the element's height. `dt` is the time
    /// since the last movement.
    pub fn turn(&mut self, dx: f32, dy: f32, dt: f32) {
        let step = [-dx * 180.0, dy * 120.0];
        self.state.yaw += step[0];
        self.state.pitch += step[1];
        let dt = dt.max(0.004);
        for (speed, step) in self.state.speed.iter_mut().zip(step) {
            *speed = *speed * 0.5 + (step / dt).clamp(-900.0, 900.0) * 0.5;
        }
    }

    /// Let go. `still` is the time since the last movement: a pause before release means no flick.
    pub fn release(&mut self, still: f32) {
        self.state.held = false;
        if still > 0.08 || self.inertia <= 0.0 {
            self.state.speed = [0.0; 2];
        }
    }

    /// Zoom by a factor: below 1 moves closer.
    pub fn zoom_by(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.state.zoom_goal = (self.state.zoom_goal + factor.ln()).clamp(-8.0, 8.0);
        }
    }

    pub fn step(&mut self, dt: f32) {
        let s = &mut self.state;
        if !s.held {
            s.yaw += (self.auto + s.speed[0]) * dt;
            s.pitch += s.speed[1] * dt;
            let keep = if self.inertia > 0.0 { (-dt / self.inertia).exp() } else { 0.0 };
            for speed in &mut s.speed {
                *speed *= keep;
                if speed.abs() < 0.05 {
                    *speed = 0.0;
                }
            }
        }
        s.yaw = s.yaw.rem_euclid(360.0);
        s.zoom += (s.zoom_goal - s.zoom) * (1.0 - (-dt * 12.0).exp());
    }

    /// The camera position after the user's and the automatic movement. Also brings the stored
    /// angles back inside the limits, so that dragging back from a limit responds at once.
    pub fn place(&self, position: Vec3, target: Vec3, time: f32) -> Vec3 {
        let s = &self.state;
        let arm = position - target;
        let distance = arm.length();
        if distance < 1e-6 || (s.yaw == 0.0 && s.pitch == 0.0 && s.zoom == 0.0 && self.sway == 0.0) {
            return position;
        }
        let drift = |speed: f32, shift: f32| self.sway * ((time * speed + shift).sin() * 0.7 + (time * speed * 1.73 + shift * 2.0).sin() * 0.3);
        let base = (arm.y / distance).clamp(-1.0, 1.0).asin().to_degrees();
        // The described camera may itself be outside the limits; only the offset is limited.
        let pitch = (base + s.pitch).clamp(self.min_pitch.min(base), self.max_pitch.max(base)) + drift(0.31, 1.0) * 0.5;
        let yaw = arm.x.atan2(arm.z).to_degrees() + s.yaw + drift(0.23, 0.0);
        let length = (distance * s.zoom.exp()).clamp(self.min_distance.min(distance), self.max_distance.max(distance));
        let (sy, cy) = yaw.to_radians().sin_cos();
        let (sp, cp) = pitch.clamp(-89.5, 89.5).to_radians().sin_cos();
        target + Vec3::new(sy * cp, sp, cy * cp) * length
    }

    /// Bring the stored offsets back inside the limits of a camera `distance` away at `position`.
    pub fn settle(&mut self, position: Vec3, target: Vec3) {
        let arm = position - target;
        let distance = arm.length();
        if distance < 1e-6 {
            return;
        }
        let base = (arm.y / distance).clamp(-1.0, 1.0).asin().to_degrees();
        let pitch = self.state.pitch.clamp(self.min_pitch.min(base) - base, self.max_pitch.max(base) - base);
        if pitch != self.state.pitch {
            (self.state.pitch, self.state.speed[1]) = (pitch, 0.0);
        }
        let (lo, hi) = ((self.min_distance.min(distance) / distance).ln(), (self.max_distance.max(distance) / distance).ln());
        self.state.zoom_goal = self.state.zoom_goal.clamp(lo, hi);
    }
}

// ---- Volumetric light -------------------------------------------------------------------------

/// Haze that lights travel through, which makes their beams visible.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volumetrics {
    /// Extinction per world unit. 0 turns the pass off.
    pub density: f32,
    /// -0.95..0.95: how strongly light keeps its direction.
    pub anisotropy: f32,
    pub color: [f32; 3],
    /// Strength of the lights inside the haze.
    pub intensity: f32,
    /// Light from all around, as a share of the environment's.
    pub ambient: f32,
    /// How quickly the haze thins out above `base`.
    pub falloff: f32,
    pub base: f32,
    /// 0 = even haze, 1 = drifting wisps.
    pub noise: f32,
    pub reach: f32,
    pub steps: u32,
}

impl Default for Volumetrics {
    fn default() -> Self {
        Volumetrics { density: 0.0, anisotropy: 0.55, color: [1.0; 3], intensity: 1.0, ambient: 0.15, falloff: 0.0, base: 0.0, noise: 0.0, reach: 60.0, steps: 40 }
    }
}

impl Volumetrics {
    pub fn parse(v: Option<&Value>) -> Result<Volumetrics, String> {
        let def = Volumetrics::default();
        let what = "scene.volumetrics";
        let o = match v {
            None | Some(Value::Null | Value::Bool(false)) => return Ok(def),
            Some(Value::Bool(true)) => return Ok(Volumetrics { density: 0.04, ..def }),
            Some(Value::Object(o)) => o,
            Some(_) => return Err(format!("{what} must be true, false or an object")),
        };
        known(what, o, &["density", "anisotropy", "color", "intensity", "ambient", "falloff", "base", "noise", "reach", "steps"])?;
        Ok(Volumetrics {
            density: num(what, o, "density", 0.04, 0.0, 10.0)?,
            anisotropy: num(what, o, "anisotropy", def.anisotropy, -0.95, 0.95)?,
            color: crate::scene3d::parse_rgb_hdr(&format!("{what}.color"), o.get("color"), def.color)?,
            intensity: num(what, o, "intensity", def.intensity, 0.0, 1000.0)?,
            ambient: num(what, o, "ambient", def.ambient, 0.0, 100.0)?,
            falloff: num(what, o, "falloff", def.falloff, 0.0, 100.0)?,
            base: num(what, o, "base", def.base, -1e5, 1e5)?,
            noise: num(what, o, "noise", def.noise, 0.0, 1.0)?,
            reach: num(what, o, "reach", def.reach, 0.1, 1e5)?,
            steps: num(what, o, "steps", def.steps as f32, 8.0, 128.0)? as u32,
        })
    }

    pub fn active(&self) -> bool {
        self.density > 0.0
    }
}

// ---- Particles --------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitterShape {
    Box = 0,
    Sphere = 1,
    Disc = 2,
    Galaxy = 3,
}

/// Particles drawn in one call. The vertex shader derives each one from its number and the time,
/// so a million cost the CPU as much as one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Emitter {
    pub count: u32,
    pub shape: EmitterShape,
    pub position: Vec3,
    /// Half extents of the source.
    pub extent: Vec3,
    pub velocity: Vec3,
    /// Speed away from the centre, for balls and discs.
    pub burst: f32,
    pub gravity: Vec3,
    /// Relative spread of speed and size, 0..1.
    pub speed_variation: f32,
    pub size_variation: f32,
    pub size: f32,
    /// Average seconds a particle lives; 0 = for ever.
    pub lifetime: f32,
    pub turbulence: f32,
    pub turbulence_speed: f32,
    /// Degrees per second around the vertical axis through `position`.
    pub spin: f32,
    /// Stretch along the direction of travel.
    pub stretch: f32,
    pub color: [f32; 4],
    pub color2: [f32; 4],
    /// Glow: particles add light. Otherwise they cover what is behind.
    pub additive: bool,
    /// Share of the lifetime spent appearing and disappearing.
    pub fade: [f32; 2],
    pub twinkle: f32,
    /// 0 = crisp discs, 1 = soft glows.
    pub softness: f32,
    pub seed: f32,
}

pub const MAX_PARTICLES: u32 = 1_000_000;

impl Emitter {
    fn base() -> Emitter {
        Emitter {
            count: 1000,
            shape: EmitterShape::Box,
            position: Vec3::ZERO,
            extent: Vec3::splat(2.0),
            velocity: Vec3::ZERO,
            burst: 0.0,
            gravity: Vec3::ZERO,
            speed_variation: 0.4,
            size_variation: 0.5,
            size: 0.02,
            lifetime: 6.0,
            turbulence: 0.0,
            turbulence_speed: 0.3,
            spin: 0.0,
            stretch: 0.0,
            color: [1.0; 4],
            color2: [1.0; 4],
            additive: true,
            fade: [0.2, 0.3],
            twinkle: 0.0,
            softness: 1.0,
            seed: 0.0,
        }
    }

    /// Starting points for common effects, sized for a scene a few units across.
    pub fn preset(name: &str) -> Option<Emitter> {
        let b = Emitter::base();
        Some(match name.to_ascii_lowercase().as_str() {
            "dust" => Emitter { count: 900, extent: Vec3::new(5.0, 2.5, 5.0), turbulence: 0.35, turbulence_speed: 0.12, size: 0.011, lifetime: 14.0, color: [1.0, 0.92, 0.8, 0.45], color2: [0.8, 0.88, 1.0, 0.45], twinkle: 0.5, ..b },
            "embers" => Emitter { count: 1400, extent: Vec3::new(3.0, 0.2, 3.0), velocity: Vec3::new(0.15, 0.75, 0.0), turbulence: 0.28, turbulence_speed: 0.8, size: 0.016, lifetime: 5.0, color: [5.0, 1.5, 0.25, 1.0], color2: [6.0, 3.2, 0.9, 1.0], twinkle: 0.6, stretch: 0.5, fade: [0.05, 0.6], ..b },
            "fireflies" => Emitter { count: 160, extent: Vec3::new(4.0, 1.2, 4.0), turbulence: 0.6, turbulence_speed: 0.35, size: 0.035, lifetime: 9.0, color: [2.2, 3.4, 0.7, 1.0], color2: [3.6, 2.8, 0.6, 1.0], twinkle: 0.95, ..b },
            "snow" => Emitter { count: 14000, extent: Vec3::new(14.0, 7.0, 14.0), velocity: Vec3::new(0.25, -0.75, 0.1), turbulence: 0.3, turbulence_speed: 0.4, size: 0.022, lifetime: 9.0, color: [0.95, 0.97, 1.0, 0.9], color2: [0.85, 0.92, 1.0, 0.8], additive: false, softness: 0.5, fade: [0.1, 0.1], ..b },
            "rain" => Emitter { count: 14000, extent: Vec3::new(11.0, 6.0, 11.0), velocity: Vec3::new(0.6, -11.0, 0.0), speed_variation: 0.15, size: 0.006, size_variation: 0.3, lifetime: 0.9, color: [0.6, 0.72, 0.95, 0.32], color2: [0.75, 0.85, 1.0, 0.32], stretch: 1.6, fade: [0.05, 0.05], ..b },
            "sparks" => Emitter { count: 700, shape: EmitterShape::Sphere, extent: Vec3::splat(0.06), velocity: Vec3::new(0.0, 2.6, 0.0), burst: 2.2, gravity: Vec3::new(0.0, -5.5, 0.0), speed_variation: 0.7, size: 0.01, lifetime: 1.1, color: [8.0, 4.2, 1.2, 1.0], color2: [8.0, 2.2, 0.5, 1.0], stretch: 1.4, fade: [0.02, 0.6], ..b },
            "galaxy" => Emitter { count: 120_000, shape: EmitterShape::Galaxy, extent: Vec3::new(4.0, 0.9, 4.0), lifetime: 0.0, spin: 4.0, size: 0.0085, size_variation: 0.8, color: [1.9, 1.35, 0.8, 0.75], color2: [0.35, 0.62, 1.9, 0.75], twinkle: 0.45, ..b },
            "none" => b,
            _ => return None,
        })
    }

    pub fn parse(tag: &str, v: &Value) -> Result<Emitter, String> {
        let unknown = |name: &str| format!("{tag}: unknown preset \"{name}\" (expected dust, embers, fireflies, snow, rain, sparks or galaxy)");
        let o = match v {
            Value::String(name) => return Emitter::preset(name).ok_or_else(|| unknown(name)),
            Value::Object(o) => o,
            _ => return Err(format!("{tag} must be a preset name or an object")),
        };
        known(tag, o, &[
            "preset", "count", "shape", "pos", "extent", "velocity", "burst", "gravity", "speedVariation", "sizeVariation", "size", "lifetime", "turbulence", "turbulenceSpeed", "spin", "stretch", "color", "color2",
            "additive", "fadeIn", "fadeOut", "twinkle", "softness", "seed",
        ])?;
        let b = match o.get("preset").and_then(Value::as_str) {
            Some(name) => Emitter::preset(name).ok_or_else(|| unknown(name))?,
            None => Emitter::base(),
        };
        let shape = match o.get("shape").map(|s| s.as_str().unwrap_or("")) {
            None => b.shape,
            Some("box") => EmitterShape::Box,
            Some("sphere") => EmitterShape::Sphere,
            Some("disc") => EmitterShape::Disc,
            Some("galaxy") => EmitterShape::Galaxy,
            Some(_) => return Err(format!("{tag}.shape must be box, sphere, disc or galaxy")),
        };
        let color = crate::scene3d::parse_hdr_rgba(&format!("{tag}.color"), o.get("color"), b.color)?;
        // One colour given means one colour used.
        let second = if o.contains_key("color") { color } else { b.color2 };
        Ok(Emitter {
            count: num(tag, o, "count", b.count as f32, 0.0, MAX_PARTICLES as f32)? as u32,
            shape,
            position: vec3(tag, o, "pos", b.position)?,
            extent: vec3(tag, o, "extent", b.extent)?,
            velocity: vec3(tag, o, "velocity", b.velocity)?,
            burst: num(tag, o, "burst", b.burst, -1e4, 1e4)?,
            gravity: vec3(tag, o, "gravity", b.gravity)?,
            speed_variation: num(tag, o, "speedVariation", b.speed_variation, 0.0, 1.0)?,
            size_variation: num(tag, o, "sizeVariation", b.size_variation, 0.0, 0.95)?,
            size: num(tag, o, "size", b.size, 1e-5, 1e4)?,
            lifetime: num(tag, o, "lifetime", b.lifetime, 0.0, 1e5)?,
            turbulence: num(tag, o, "turbulence", b.turbulence, 0.0, 1e4)?,
            turbulence_speed: num(tag, o, "turbulenceSpeed", b.turbulence_speed, 0.0, 1e3)?,
            spin: num(tag, o, "spin", b.spin, -3600.0, 3600.0)?,
            stretch: num(tag, o, "stretch", b.stretch, 0.0, 100.0)?,
            color,
            color2: crate::scene3d::parse_hdr_rgba(&format!("{tag}.color2"), o.get("color2"), second)?,
            additive: flag(tag, o, "additive", b.additive)?,
            fade: [num(tag, o, "fadeIn", b.fade[0], 0.0, 1.0)?, num(tag, o, "fadeOut", b.fade[1], 0.0, 1.0)?],
            twinkle: num(tag, o, "twinkle", b.twinkle, 0.0, 1.0)?,
            softness: num(tag, o, "softness", b.softness, 0.0, 1.0)?,
            seed: num(tag, o, "seed", b.seed, 0.0, 1000.0)?,
        })
    }

    pub fn parse_list(v: Option<&Value>) -> Result<Vec<Emitter>, String> {
        match v {
            None | Some(Value::Null | Value::Bool(false)) => Ok(Vec::new()),
            Some(Value::Array(a)) => a.iter().enumerate().map(|(i, v)| Emitter::parse(&format!("scene.particles[{i}]"), v)).collect(),
            Some(v) => Ok(vec![Emitter::parse("scene.particles", v)?]),
        }
    }
}

// ---- Lens -------------------------------------------------------------------------------------

/// Camera imperfections applied after the scene is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    /// Largest blur as a share of the picture's height; 0 = everything is sharp.
    pub blur: f32,
    /// Focus distance; 0 = the point the camera looks at.
    pub focus: f32,
    /// How quickly things leave focus.
    pub aperture: f32,
    pub aberration: f32,
    pub grain: f32,
    pub flare: f32,
}

impl Default for Lens {
    fn default() -> Self {
        Lens { blur: 0.0, focus: 0.0, aperture: 1.0, aberration: 0.0, grain: 0.0, flare: 0.0 }
    }
}

impl Lens {
    /// Read `dof`, `chromaticAberration`, `grain` and `lensFlare` of a post description.
    pub fn parse(post: &Object) -> Result<Lens, String> {
        let what = "scene.post";
        let mut out = Lens {
            aberration: num(what, post, "chromaticAberration", 0.0, 0.0, 10.0)?,
            grain: num(what, post, "grain", 0.0, 0.0, 4.0)?,
            flare: num(what, post, "lensFlare", 0.0, 0.0, 10.0)?,
            ..Lens::default()
        };
        match post.get("dof") {
            None | Some(Value::Null | Value::Bool(false)) => {}
            Some(Value::Bool(true)) => out.blur = 0.014,
            Some(Value::Object(o)) => {
                let what = "scene.post.dof";
                known(what, o, &["blur", "focus", "aperture"])?;
                out.blur = num(what, o, "blur", 0.014, 0.0, 0.06)?;
                out.focus = num(what, o, "focus", 0.0, 0.0, 1e6)?;
                out.aperture = num(what, o, "aperture", 1.0, 0.01, 100.0)?;
            }
            Some(_) => return Err(format!("{what}.dof must be true, false or an object")),
        }
        Ok(out)
    }
}

// ---- Surfaces ---------------------------------------------------------------------------------

/// Procedural looks computed in the shader.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SurfaceKind {
    #[default]
    Plain,
    /// Moving waves that refract, reflect and break into foam.
    Water { amplitude: f32, wavelength: f32, speed: f32, choppiness: f32, foam: f32, wind_deg: f32, clarity: f32, ripples: f32 },
    /// Rain-soaked ground. `amount` is the share under puddles.
    Wet { scale: f32, amount: f32 },
    /// Rock with snow above `snow_line`.
    Terrain { snow_line: f32, blend: f32 },
}

impl SurfaceKind {
    pub fn parse(tag: &str, v: Option<&Value>) -> Result<SurfaceKind, String> {
        let empty = Object::new();
        let (name, o) = match v {
            None | Some(Value::Null) => return Ok(SurfaceKind::Plain),
            Some(Value::String(s)) => (s.as_str(), &empty),
            Some(Value::Object(o)) => (o.get("kind").and_then(Value::as_str).unwrap_or(""), o),
            Some(_) => return Err(format!("{tag} must be a name or an object")),
        };
        Ok(match name {
            "plain" | "none" => SurfaceKind::Plain,
            "water" => {
                known(tag, o, &["kind", "amplitude", "wavelength", "speed", "choppiness", "foam", "windDeg", "clarity", "ripples"])?;
                let wavelength = num(tag, o, "wavelength", 6.0, 0.05, 1e4)?;
                SurfaceKind::Water {
                    amplitude: num(tag, o, "amplitude", wavelength * 0.028, 0.0, 1e3)?,
                    wavelength,
                    speed: num(tag, o, "speed", 1.0, 0.0, 20.0)?,
                    choppiness: num(tag, o, "choppiness", 0.9, 0.0, 2.0)?,
                    foam: num(tag, o, "foam", 0.8, 0.0, 2.0)?,
                    wind_deg: num(tag, o, "windDeg", 25.0, -360.0, 360.0)?,
                    clarity: num(tag, o, "clarity", 3.0, 0.01, 1e4)?,
                    ripples: num(tag, o, "ripples", 1.0, 0.0, 4.0)?,
                }
            }
            "wet" => {
                known(tag, o, &["kind", "scale", "amount"])?;
                SurfaceKind::Wet { scale: num(tag, o, "scale", 0.6, 1e-3, 1e3)?, amount: num(tag, o, "amount", 0.5, 0.0, 1.0)? }
            }
            "terrain" => {
                known(tag, o, &["kind", "snowLine", "blend"])?;
                SurfaceKind::Terrain { snow_line: num(tag, o, "snowLine", 8.0, -1e5, 1e5)?, blend: num(tag, o, "blend", 2.0, 0.01, 1e4)? }
            }
            other => return Err(format!("{tag}: unknown surface \"{other}\" (expected water, wet, terrain or plain)")),
        })
    }

    pub fn is_water(&self) -> bool {
        matches!(self, SurfaceKind::Water { .. })
    }

    /// Shader kind and its two parameter vectors.
    pub fn pack(&self) -> (f32, [f32; 4], [f32; 4]) {
        match *self {
            SurfaceKind::Plain => (0.0, [0.0; 4], [0.0; 4]),
            SurfaceKind::Water { amplitude, wavelength, speed, choppiness, foam, wind_deg, clarity, ripples } => (1.0, [amplitude, wavelength, speed, choppiness], [foam, wind_deg.to_radians(), clarity, ripples]),
            SurfaceKind::Wet { scale, amount } => (2.0, [scale, amount, 0.0, 0.0], [0.0; 4]),
            SurfaceKind::Terrain { snow_line, blend } => (3.0, [snow_line, blend, 0.0, 0.0], [0.0; 4]),
        }
    }

    /// How far the surface moves a vertex at most.
    pub fn reach(&self) -> f32 {
        // The eight amplitudes form a geometric series with ratio 0.66.
        if let SurfaceKind::Water { amplitude, choppiness, .. } = self { amplitude * 2.95 * (1.0 + choppiness) } else { 0.0 }
    }
}

// ---- Sunlight ---------------------------------------------------------------------------------

/// Colour of sunlight at ground level for a sun direction: what is left after the air has
/// scattered its share. The constants match `rx_sunlight` in the shader.
pub fn sunlight(dir: Vec3) -> [f32; 3] {
    const GROUND: f32 = 6360.0;
    const TOP: f32 = 6420.0;
    let eye = Vec3::new(0.0, GROUND + 0.3, 0.0);
    let b = eye.dot(dir);
    let end = -b + (b * b - (eye.length_squared() - TOP * TOP)).max(0.0).sqrt();
    let steps = 24;
    let dt = end / steps as f32;
    let mut depth = Vec3::ZERO;
    for i in 0..steps {
        let h = ((eye + dir * dt * (i as f32 + 0.5)).length() - GROUND).max(0.0);
        depth += Vec3::new((-h / 8.0).exp(), (-h / 1.2).exp(), (1.0 - (h - 25.0).abs() / 15.0).max(0.0)) * dt;
    }
    let out = Vec3::new(5.802e-3, 13.558e-3, 33.1e-3) * depth.x + Vec3::splat(3.996e-3 * 1.11) * depth.y + Vec3::new(0.65e-3, 1.881e-3, 0.085e-3) * depth.z;
    let t = ((dir.y + 0.03) / 0.05).clamp(0.0, 1.0);
    (Vec3::new((-out.x).exp(), (-out.y).exp(), (-out.z).exp()) * (t * t * (3.0 - 2.0 * t))).to_array()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn motion_adds_to_the_transform() {
        let m = Motion::parse("m", &json!({ "spin": 90, "float": 0.5, "floatSpeed": 1 })).unwrap().unwrap();
        let base = Mat4::from_scale_rotation_translation(Vec3::new(2.0, 1.0, 1.0), Quat::IDENTITY, Vec3::new(1.0, 2.0, 3.0));
        assert!(m.apply(base, 0.0, 0).abs_diff_eq(base, 1e-5));
        let (s, r, p) = m.apply(base, 0.25, 0).to_scale_rotation_translation();
        assert!(s.abs_diff_eq(Vec3::new(2.0, 1.0, 1.0), 1e-4));
        assert!((r.to_axis_angle().1.to_degrees() - 22.5).abs() < 0.01);
        assert!(p.abs_diff_eq(Vec3::new(1.0, 2.5, 3.0), 1e-4));
        assert!(Motion::parse("m", &json!({ "spinn": 1 })).unwrap_err().contains("unknown key \"spinn\""));
    }

    #[test]
    fn orbit_controls_turn_coast_and_stop_at_their_limits() {
        let camera = json!({ "controls": { "minPitch": 0, "maxPitch": 60, "minDistance": 2, "maxDistance": 8 } });
        let mut c = Controls::parse(camera.as_object().unwrap(), Controls::default()).unwrap();
        let (pos, target) = (Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        assert_eq!(c.place(pos, target, 0.0), pos);
        c.grab();
        c.turn(0.1, 0.0, 0.016);
        let held = c.place(pos, target, 0.0);
        assert!(held.x < -1.0 && (held.length() - 5.0).abs() < 1e-3, "{held}");
        c.release(0.0);
        assert!(c.moving());
        for _ in 0..600 {
            c.step(1.0 / 60.0);
        }
        assert!(!c.moving() && c.place(pos, target, 0.0).distance(held) > 0.1);
        // Far past both limits, and straight back.
        c.grab();
        c.turn(0.0, 9.0, 0.016);
        c.settle(pos, target);
        assert!((c.place(pos, target, 0.0).y - 5.0 * 60f32.to_radians().sin()).abs() < 1e-3);
        c.turn(0.0, -0.1, 0.016);
        assert!(c.place(pos, target, 0.0).y < 4.2);
        c.zoom_by(0.01);
        c.settle(pos, target);
        for _ in 0..120 {
            c.step(1.0 / 60.0);
        }
        assert!((c.place(pos, target, 0.0).length() - 2.0).abs() < 0.02);
    }

    #[test]
    fn a_pause_before_letting_go_is_not_a_flick() {
        let mut c = Controls { drag: true, ..Default::default() };
        c.grab();
        c.turn(0.2, 0.1, 0.016);
        c.release(0.3);
        assert!(!c.moving());
    }

    #[test]
    fn emitters_start_from_presets_and_reject_mistakes() {
        let e = Emitter::parse("p", &json!({ "preset": "snow", "count": 50, "color": "#ff0000" })).unwrap();
        assert_eq!((e.count, e.additive, e.color, e.color2), (50, false, [1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]));
        for name in ["dust", "embers", "fireflies", "snow", "rain", "sparks", "galaxy"] {
            assert!(Emitter::parse("p", &json!(name)).unwrap().count > 0);
        }
        assert!(Emitter::parse("p", &json!("fog")).is_err());
        assert!(Emitter::parse("p", &json!({ "cuont": 5 })).is_err());
        assert_eq!(Emitter::parse("p", &json!({ "count": 1e12 })).unwrap().count, MAX_PARTICLES);
    }

    #[test]
    fn sunlight_reddens_towards_the_horizon() {
        let noon = sunlight(Vec3::Y);
        let dusk = sunlight(Vec3::new(1.0, 0.03, 0.0).normalize());
        let night = sunlight(Vec3::new(1.0, -0.3, 0.0).normalize());
        assert!(noon[2] > 0.6 && noon[0] > 0.9, "{noon:?}");
        assert!(dusk[0] > dusk[2] * 8.0, "{dusk:?}");
        assert_eq!(night, [0.0; 3]);
    }
}
