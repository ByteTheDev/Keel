//! Shader effects on elements: built-in presets and an application's own WGSL.
//!
//! A shader defines `fn effect(in: EffectInput) -> vec4f`; the support code it can call is in
//! `rendrix-gfx`'s effects module. Uniforms are named numbers, colours and vectors, declared by
//! the values given to them.

use crate::host::Host;
use crate::webgpu::{compile, premultiply, scoped};
use rendrix_dom::NodeId;
use rendrix_gfx::effects::{self, Effect, EffectProgram};
use rendrix_gfx::GpuContext;
use std::collections::HashMap;
use std::sync::Arc;

/// Largest uniform block of a shader, in bytes.
const MAX_UNIFORM_BYTES: usize = 4096;

/// A uniform value: numbers (1, 2, 3, 4 or 16 of them) or a CSS colour.
#[derive(Debug, Clone, PartialEq)]
pub enum Uniform {
    Nums(Vec<f32>),
    Color(String),
}

/// One shader of an element. Several are applied in order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShaderSpec {
    /// A preset's name, or empty for `code`.
    pub preset: String,
    pub code: String,
    pub uniforms: Vec<(String, Uniform)>,
    /// (name in the code, asset path)
    pub textures: Vec<(String, String)>,
    pub animate: Option<bool>,
    pub margin: Option<f32>,
    pub backdrop_blur: Option<f32>,
}

/// A spec with the preset's defaults filled in.
struct Resolved {
    label: String,
    code: String,
    /// (name, WGSL type, byte offset)
    fields: Vec<(String, &'static str, usize)>,
    bytes: Vec<u8>,
    textures: Vec<(String, String)>,
    animate: bool,
    margin: f32,
    backdrop_blur: f32,
}

impl Uniform {
    fn numbers(&self, name: &str) -> Result<Vec<f32>, String> {
        match self {
            Uniform::Nums(n) if matches!(n.len(), 1..=4 | 16) => Ok(n.clone()),
            Uniform::Nums(n) => Err(format!("uniform '{name}' has {} numbers; use 1, 2, 3, 4 or 16", n.len())),
            Uniform::Color(c) => rendrix_gfx::canvas::parse_color(c).map(|c| vec![c.r, c.g, c.b, c.a]).ok_or_else(|| format!("uniform '{name}': '{c}' is not a colour")),
        }
    }
}

/// WGSL type, alignment and size of a uniform with `count` numbers.
fn wgsl(count: usize) -> (&'static str, usize, usize) {
    match count {
        1 => ("f32", 4, 4),
        2 => ("vec2f", 8, 8),
        3 => ("vec3f", 16, 12),
        4 => ("vec4f", 16, 16),
        _ => ("mat4x4f", 16, 64),
    }
}

fn resolve(spec: &ShaderSpec) -> Result<Resolved, String> {
    let preset = match spec.preset.as_str() {
        "" => None,
        name => Some(crate::presets::find(name).ok_or_else(|| format!("there is no shader preset '{name}'; the presets are {}", crate::presets::PRESETS.iter().map(|p| p.name).collect::<Vec<_>>().join(", ")))?),
    };
    let mut values: Vec<(String, Vec<f32>)> = Vec::new();
    if let Some(p) = preset {
        for (name, value) in p.uniforms {
            let value = match value {
                crate::presets::Default_::Num(n) => Uniform::Nums(vec![*n]),
                crate::presets::Default_::Color(c) => Uniform::Color(c.to_string()),
            };
            values.push((name.to_string(), value.numbers(name)?));
        }
    }
    for (name, value) in &spec.uniforms {
        let numbers = value.numbers(name)?;
        match values.iter_mut().find(|(n, _)| n == name) {
            Some((_, old)) if old.len() == numbers.len() => *old = numbers,
            Some((_, old)) => return Err(format!("uniform '{name}' is a {}", wgsl(old.len()).0)),
            None if preset.is_some() => return Err(format!("preset '{}' has no uniform '{name}'", spec.preset)),
            None => values.push((name.clone(), numbers)),
        }
    }
    let (mut fields, mut bytes) = (Vec::new(), Vec::new());
    for (name, numbers) in values {
        let (ty, align, _) = wgsl(numbers.len());
        bytes.resize(bytes.len().next_multiple_of(align), 0u8);
        fields.push((name, ty, bytes.len()));
        bytes.extend(numbers.iter().flat_map(|n| n.to_ne_bytes()));
    }
    bytes.resize(bytes.len().next_multiple_of(16), 0);
    if bytes.len() > MAX_UNIFORM_BYTES {
        return Err(format!("a shader's uniforms are limited to {MAX_UNIFORM_BYTES} bytes"));
    }
    let code = preset.map_or(spec.code.clone(), |p| p.code.to_string());
    if !code.contains("fn effect") {
        return Err("a shader must define fn effect(in: EffectInput) -> vec4f".to_string());
    }
    Ok(Resolved {
        label: if spec.preset.is_empty() { "shader".into() } else { spec.preset.clone() },
        animate: spec.animate.unwrap_or(preset.map_or_else(|| code.contains(".time"), |p| p.animate)),
        margin: spec.margin.unwrap_or(preset.map_or(0.0, |p| p.margin)),
        backdrop_blur: spec.backdrop_blur.unwrap_or(preset.map_or(14.0, |p| p.backdrop_blur)),
        textures: spec.textures.clone(),
        code,
        fields,
        bytes,
    })
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ProgramKey {
    code: String,
    fields: Vec<(String, &'static str)>,
    textures: Vec<String>,
}

struct Attached {
    spec: ShaderSpec,
    key: ProgramKey,
    effect: Arc<Effect>,
}

/// Compiled shaders, and which elements are drawn through them.
#[derive(Default)]
pub struct Shaders {
    /// `Err` remembers a shader that does not compile, so it is reported once.
    programs: HashMap<ProgramKey, Result<Arc<EffectProgram>, String>>,
    attached: HashMap<NodeId, Vec<Attached>>,
    textures: HashMap<String, wgpu::Texture>,
}

impl Shaders {
    /// How many elements have effects.
    pub fn len(&self) -> usize {
        self.attached.len()
    }

    pub fn is_empty(&self) -> bool {
        self.attached.is_empty()
    }

    pub fn programs(&self) -> usize {
        self.programs.values().filter(|p| p.is_ok()).count()
    }

    /// The device was replaced; everything made with the old one is gone.
    pub fn reset(&mut self) {
        *self = Shaders::default();
    }

    pub fn forget(&mut self, node: NodeId) {
        self.attached.remove(&node);
    }
}

/// The compiler's messages with the line of the application's code each one is about.
fn explain(label: &str, code: &str, messages: &serde_json::Value, fallback: &str) -> String {
    let lines: Vec<&str> = code.lines().collect();
    let mut out = format!("shader '{label}' does not compile");
    let mut any = false;
    for m in messages.as_array().into_iter().flatten().filter(|m| m["type"] == "error") {
        any = true;
        let (line, column) = (m["lineNum"].as_u64().unwrap_or(0) as usize, m["linePos"].as_u64().unwrap_or(0) as usize);
        let text = m["message"].as_str().unwrap_or("");
        match lines.get(line.wrapping_sub(1)) {
            Some(source) => out.push_str(&format!("\n  {line}:{column} {text}\n    | {source}\n    | {}^", " ".repeat(column.saturating_sub(1)))),
            None => out.push_str(&format!("\n  {text}")),
        }
    }
    if !any {
        out.push_str(&format!("\n  {fallback}"));
    }
    out
}

impl Host {
    fn program(&mut self, ctx: &GpuContext, r: &Resolved, key: &ProgramKey) -> Result<Arc<EffectProgram>, String> {
        if let Some(p) = self.shaders.programs.get(key) {
            // The failure was reported when it happened.
            return p.clone().map_err(|_| String::new());
        }
        let fields: Vec<(String, String)> = r.fields.iter().map(|(n, t, _)| (n.clone(), t.to_string())).collect();
        let built = effects::source(&r.code, &fields, &key.textures).and_then(|source| {
            let (module, fail, messages) = compile(ctx, Some(&r.label), &source);
            let (Some(module), None) = (module, &fail) else {
                return Err(explain(&r.label, &r.code, &messages, &fail.map_or("unknown error".into(), |f| f.1)));
            };
            let reads = effects::Reads::of(&r.code);
            let (program, fail) = scoped(ctx, || EffectProgram::with_reads(&ctx.device, module, r.bytes.len() as u32, key.textures.len(), reads));
            match (program, fail) {
                (Some(p), None) => Ok(Arc::new(p)),
                (_, fail) => Err(explain(&r.label, &r.code, &serde_json::Value::Null, &fail.map_or("unknown error".into(), |f| f.1))),
            }
        });
        self.shaders.programs.insert(key.clone(), built.clone());
        built
    }

    fn effect_texture(&mut self, ctx: &GpuContext, path: &str) -> Result<wgpu::TextureView, String> {
        if !self.shaders.textures.contains_key(path) {
            let image = self.engine.borrow().image_pixels(path).ok_or_else(|| format!("shader texture '{path}' is not a loaded image asset"))?;
            let mut pixels = image.rgba.to_vec();
            premultiply(&mut pixels);
            let size = wgpu::Extent3d { width: image.width, height: image.height, depth_or_array_layers: 1 };
            let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rendrix effect texture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            ctx.queue.write_texture(texture.as_image_copy(), &pixels, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(image.width * 4), rows_per_image: Some(image.height) }, size);
            self.shaders.textures.insert(path.to_string(), texture);
        }
        Ok(self.shaders.textures[path].create_view(&Default::default()))
    }

    /// Draw `node` through `specs`, in order. Uniforms of a shader that is already attached are
    /// updated in place, so changing them every frame costs one buffer write.
    pub fn set_shaders(&mut self, node: NodeId, specs: &[ShaderSpec]) {
        let current = self.shaders.attached.get(&node);
        if specs.is_empty() && current.is_none() || current.is_some_and(|c| c.iter().map(|a| &a.spec).eq(specs)) {
            return;
        }
        let Some(ctx) = self.engine.borrow().gpu.clone() else { return };
        let mut resolved = Vec::new();
        for spec in specs {
            match resolve(spec) {
                Ok(r) => {
                    let key = ProgramKey { code: r.code.clone(), fields: r.fields.iter().map(|(n, t, _)| (n.clone(), *t)).collect(), textures: r.textures.iter().map(|t| t.0.clone()).collect() };
                    resolved.push((spec, r, key));
                }
                Err(e) => self.error(e),
            }
        }
        let mut old = self.shaders.attached.remove(&node).unwrap_or_default();
        let same = old.len() == resolved.len()
            && old.iter().zip(&resolved).all(|(a, (_, r, key))| a.key == *key && a.spec.textures == r.textures && (a.effect.animate, a.effect.margin, a.effect.backdrop_blur) == (r.animate, r.margin.clamp(0.0, 512.0), r.backdrop_blur.clamp(0.0, 128.0)));
        if same {
            for (a, (spec, r, _)) in old.iter_mut().zip(resolved) {
                if let Err(e) = a.effect.set_uniforms(&ctx.queue, &r.bytes) {
                    self.error(e);
                }
                a.spec = spec.clone();
            }
            self.engine.borrow_mut().doc.dirty.paint = true;
            self.shaders.attached.insert(node, old);
            return;
        }
        self.engine.borrow_mut().set_effect(node, None);
        let mut attached = Vec::new();
        for (spec, r, key) in resolved {
            let made = self.program(&ctx, &r, &key).and_then(|program| {
                let views = r.textures.iter().map(|t| self.effect_texture(&ctx, &t.1)).collect::<Result<Vec<_>, _>>()?;
                Effect::with_backdrop_blur(program, &ctx.queue, &r.bytes, views, r.animate, r.margin, r.backdrop_blur)
            });
            match made {
                Ok(effect) => {
                    let effect = Arc::new(effect);
                    self.engine.borrow_mut().push_effect(node, effect.clone());
                    attached.push(Attached { spec: spec.clone(), key, effect });
                }
                Err(e) if e.is_empty() => {}
                Err(e) => self.error(e),
            }
        }
        if !attached.is_empty() {
            self.shaders.attached.insert(node, attached);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_follow_the_wgsl_layout() {
        let spec = ShaderSpec {
            code: "fn effect(in: EffectInput) -> vec4f { return sampleContent(in.uv); }".into(),
            uniforms: vec![("a".into(), Uniform::Nums(vec![1.0])), ("b".into(), Uniform::Nums(vec![2.0, 3.0, 4.0])), ("c".into(), Uniform::Nums(vec![5.0])), ("d".into(), Uniform::Nums(vec![6.0, 7.0])), ("e".into(), Uniform::Color("#ff0000".into()))],
            ..Default::default()
        };
        let r = resolve(&spec).unwrap();
        assert_eq!(r.fields.iter().map(|f| (f.1, f.2)).collect::<Vec<_>>(), [("f32", 0), ("vec3f", 16), ("f32", 28), ("vec2f", 32), ("vec4f", 48)]);
        assert_eq!(r.bytes.len(), 64);
        assert_eq!(f32::from_ne_bytes(r.bytes[48..52].try_into().unwrap()), 1.0);
    }

    #[test]
    fn presets_take_only_their_own_uniforms() {
        for p in crate::presets::PRESETS {
            assert!(resolve(&ShaderSpec { preset: p.name.into(), ..Default::default() }).is_ok(), "{}", p.name);
        }
        let bad = |name: &str, v: Uniform| resolve(&ShaderSpec { preset: "crt".into(), uniforms: vec![(name.into(), v)], ..Default::default() }).err().unwrap();
        assert!(bad("nope", Uniform::Nums(vec![1.0])).contains("no uniform 'nope'"));
        assert!(bad("vignette", Uniform::Nums(vec![1.0, 2.0])).contains("is a f32"));
        assert!(resolve(&ShaderSpec { preset: "plasma".into(), ..Default::default() }).err().unwrap().contains("liquidGlass"));
    }
}
