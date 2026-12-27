export default /* wgsl */ `
struct Scene { angle: f32, aspect: f32 }
@group(0) @binding(0) var<uniform> scene: Scene;

struct Varying { @builtin(position) position: vec4f, @location(0) colour: vec3f }

@vertex fn vs(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Varying {
  let ring = f32(i) / 12.0;
  let turn = scene.angle * (1.0 - ring * 0.7) + f32(v) * 2.0944;
  let p = vec2f(cos(turn), sin(turn)) * (0.95 - ring * 0.85);
  // Sheets of paper: cream, orange and teal in turn, each a little darker further in.
  let sheets = array(vec3f(0.957, 0.918, 0.847), vec3f(0.878, 0.42, 0.2), vec3f(0.18, 0.47, 0.5));
  let colour = sheets[i % 3u] * (1.0 - ring * 0.25);
  return Varying(vec4f(p.x / scene.aspect, p.y, 0.0, 1.0), colour);
}

@fragment fn fs(in: Varying) -> @location(0) vec4f {
  return vec4f(in.colour, 1.0);
}
`;
