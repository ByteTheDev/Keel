// Scene effects, compiled after the shared part of `scene3d.wgsl`:
// - physical sky (Rayleigh, Mie, ozone) with ray-marched clouds, stars and aurora
// - the same sky baked into a blurred cube map, so that reflections show it
// - volumetric light through the cascaded, spot and point shadow maps
// - GPU particles: every position is a function of time, so nothing is simulated or uploaded

// ---- Atmosphere (kilometres) ---------------------------------------------------------------

const RX_GROUND: f32 = 6360.0;
const RX_TOP: f32 = 6420.0;
const RX_RAYLEIGH: vec3<f32> = vec3<f32>(5.802e-3, 13.558e-3, 33.1e-3);
const RX_MIE: f32 = 3.996e-3;
const RX_OZONE: vec3<f32> = vec3<f32>(0.65e-3, 1.881e-3, 0.085e-3);

/// Where a ray meets a sphere around the planet's centre: near and far distance, or -1.
fn rx_sphere(o: vec3<f32>, d: vec3<f32>, r: f32) -> vec2<f32> {
    let b = dot(o, d);
    let h = b * b - (dot(o, o) - r * r);
    if (h < 0.0) {
        return vec2<f32>(-1.0);
    }
    return vec2<f32>(-b - sqrt(h), -b + sqrt(h));
}

/// Air, haze and ozone at a height.
fn rx_air(height: f32) -> vec3<f32> {
    let h = max(height, 0.0);
    return vec3<f32>(exp(-h / 8.0), exp(-h / 1.2), max(1.0 - abs(h - 25.0) / 15.0, 0.0));
}

fn rx_extinction(depth: vec3<f32>) -> vec3<f32> {
    return exp(-(RX_RAYLEIGH * depth.x + vec3<f32>(RX_MIE * 1.11) * depth.y + RX_OZONE * depth.z));
}

/// Sunlight that reaches a point. It fades out as the planet rises in front of the sun.
fn rx_sunlight(p: vec3<f32>, sun: vec3<f32>) -> vec3<f32> {
    let end = rx_sphere(p, sun, RX_TOP).y;
    let dt = end / 5.0;
    var depth = vec3<f32>(0.0);
    for (var i = 0; i < 5; i = i + 1) {
        depth = depth + rx_air(length(p + sun * dt * (f32(i) + 0.5)) - RX_GROUND) * dt;
    }
    let up = length(p);
    let horizon = -sqrt(max(1.0 - (RX_GROUND / up) * (RX_GROUND / up), 0.0));
    return rx_extinction(depth) * smoothstep(horizon - 0.03, horizon + 0.02, dot(p / up, sun));
}

fn rx_hg(cos_a: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * PI * pow(max(1.0 + g2 - 2.0 * g * cos_a, 1e-4), 1.5));
}

/// Light scattered towards the eye by the air along `dir`.
fn rx_atmosphere(dir_in: vec3<f32>, sun: vec3<f32>) -> vec3<f32> {
    // The planet hides everything below the horizon: hold the ray just above it.
    let dir = normalize(vec3<f32>(dir_in.x, max(dir_in.y, 0.004), dir_in.z));
    let eye = vec3<f32>(0.0, RX_GROUND + 0.3, 0.0);
    let end = rx_sphere(eye, dir, RX_TOP).y;
    let mu = dot(dir, sun);
    let rayleigh = 3.0 / (16.0 * PI) * (1.0 + mu * mu);
    let mie = rx_hg(mu, 0.76);
    var depth = vec3<f32>(0.0);
    var sum = vec3<f32>(0.0);
    var t = 0.0;
    for (var i = 0; i < 14; i = i + 1) {
        // Samples crowd towards the eye, where the air is thickest.
        let next = end * pow(f32(i + 1) / 14.0, 2.2);
        let dt = next - t;
        let p = eye + dir * (t + dt * 0.5);
        t = next;
        let air = rx_air(length(p) - RX_GROUND) * dt;
        depth = depth + air;
        let lit = rx_sunlight(p, sun);
        let fade = rx_extinction(depth);
        // The last term stands in for light that bounced more than once.
        sum = sum + fade * lit * (RX_RAYLEIGH * air.x * (rayleigh + 0.035) + vec3<f32>(RX_MIE * air.y * (mie + 0.02)));
    }
    return sum * 20.0 * frame.env_sky.w;
}

/// Light that is the same for the whole sky, so the vertex stage works it out once per frame.
struct SkyGlow {
    /// The sky overhead.
    zenith: vec3<f32>,
    /// Sunlight on the clouds.
    sun_high: vec3<f32>,
    /// What the ground reflects.
    ground: vec3<f32>,
};

struct SkyPassOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
    @location(1) @interpolate(flat) zenith: vec3<f32>,
    @location(2) @interpolate(flat) sun_high: vec3<f32>,
    @location(3) @interpolate(flat) ground: vec3<f32>,
};

@vertex
fn vs_sky_pass(@builtin(vertex_index) vid: u32) -> SkyPassOut {
    let corner = vec2<f32>(select(-1.0, 3.0, vid == 1u), select(-1.0, 3.0, vid == 2u));
    let sun = normalize(frame.env_sun_dir.xyz);
    var out: SkyPassOut;
    out.clip = vec4<f32>(corner, 1.0, 1.0);
    out.ndc = corner;
    out.zenith = rx_atmosphere(vec3<f32>(0.1, 1.0, 0.07), sun);
    out.sun_high = rx_sunlight(vec3<f32>(0.0, RX_GROUND + 2.5, 0.0), sun) * 20.0 * frame.env_sky.w;
    out.ground = decode_color(frame.env_ground.rgb) * (out.zenith + rx_sunlight(vec3<f32>(0.0, RX_GROUND + 0.3, 0.0), sun) * max(sun.y, 0.0) * frame.env_sky.w * 3.0);
    return out;
}

// ---- Clouds -----------------------------------------------------------------------------------

const RX_CLOUD_LOW: f32 = 1.5;
const RX_CLOUD_HIGH: f32 = 3.4;

fn rx_cloud(p: vec3<f32>, octaves: i32) -> f32 {
    let h = (p.y - RX_CLOUD_LOW) / (RX_CLOUD_HIGH - RX_CLOUD_LOW);
    if (h <= 0.0 || h >= 1.0) {
        return 0.0;
    }
    let drift = frame.cam_pos.w * frame.sky1.x * 0.02;
    var q = p * vec3<f32>(0.42, 0.62, 0.42) + vec3<f32>(drift, 0.0, drift * 0.35);
    // Large weather cells decide where clouds can be; fine octaves only carve their edges.
    let cell = rx_noise3(vec3<f32>(q.x * 0.31, 3.7, q.z * 0.31));
    let need = 1.0 - frame.sky0.y * 0.76 - cell * 0.40;
    var sum = rx_noise3(q) * 0.5;
    var amp = 0.25;
    var norm = 0.5;
    // Most of the sky is clear: stop where even the finest detail could not make a cloud.
    if ((sum + 0.47) * 0.78 < need * 0.97) {
        return 0.0;
    }
    q = q * 2.17 + vec3<f32>(5.3, 1.7 - drift * 0.6, 2.9);
    for (var i = 1; i < octaves; i = i + 1) {
        sum = sum + rx_noise3(q) * amp;
        norm = norm + amp;
        amp = amp * 0.5;
        q = q * 2.17 + vec3<f32>(5.3, 1.7 - drift * 0.6, 2.9);
    }
    let billow = sum / norm;
    let profile = smoothstep(0.0, 0.14, h) * (1.0 - smoothstep(0.35, 1.0, h));
    return clamp((billow * 0.78 - need) * profile * 5.5 - h * 0.10, 0.0, 1.0);
}

/// Clouds along a ray: rgb = their light, a = what still shines through them.
fn rx_clouds(dir: vec3<f32>, sun: vec3<f32>, glow: SkyGlow, jitter: f32, steps: i32) -> vec4<f32> {
    if (frame.sky0.y <= 0.001 || dir.y < 0.015) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let near = RX_CLOUD_LOW / dir.y;
    let far = min(RX_CLOUD_HIGH / dir.y, near + 14.0);
    let dt = (far - near) / f32(steps);
    let sun_col = glow.sun_high;
    let mu = dot(dir, sun);
    let phase = mix(rx_hg(mu, 0.72), rx_hg(mu, -0.18), 0.42);
    let ambient = glow.zenith * 0.55 + decode_color(frame.env_sky.rgb) * 0.08;
    var clear = 1.0;
    var light = vec3<f32>(0.0);
    var t = near + dt * jitter;
    for (var i = 0; i < steps; i = i + 1) {
        let p = dir * t;
        t = t + dt;
        let dens = rx_cloud(p, 6);
        if (dens <= 0.002) { continue; }
        var shade = 0.0;
        for (var k = 1; k <= 4; k = k + 1) {
            shade = shade + rx_cloud(p + sun * (f32(k * k) * 0.075), 3) * f32(k) * 0.15;
        }
        // Three octaves of scattering: each one dimmer, wider and deeper than the last.
        var lit = 0.0;
        var reach = 1.0;
        for (var k = 0; k < 3; k = k + 1) {
            lit = lit + exp(-shade * 9.0 * reach) * mix(1.0 / (4.0 * PI), phase, reach) * (0.35 + 0.65 * reach);
            reach = reach * 0.42;
        }
        let powder = 1.0 - exp(-dens * 9.0) * 0.55;
        let height = clamp((p.y - RX_CLOUD_LOW) / (RX_CLOUD_HIGH - RX_CLOUD_LOW), 0.0, 1.0);
        let col = sun_col * lit * powder * 1.15 + ambient * (0.45 + 0.75 * height);
        let pass_through = exp(-dens * dt * 13.0);
        light = light + clear * (1.0 - pass_through) * col;
        clear = clear * pass_through;
        if (clear < 0.015) { break; }
    }
    // Distance dissolves clouds into the haze of the sky behind them.
    let haze = exp(-near * 0.055);
    let solid = (1.0 - clear) * haze;
    return vec4<f32>(light * haze, 1.0 - solid);
}

// ---- Night sky --------------------------------------------------------------------------------

/// Curtains of light: a ridged, folded noise field swept upwards.
fn rx_aurora(dir: vec3<f32>, jitter: f32) -> vec3<f32> {
    if (frame.sky0.w <= 0.001 || dir.y < 0.02) {
        return vec3<f32>(0.0);
    }
    let time = frame.cam_pos.w;
    var sum = vec3<f32>(0.0);
    var smooth_d = 0.0;
    for (var i = 0; i < 44; i = i + 1) {
        let fi = f32(i) + jitter;
        let level = 0.8 + pow(fi, 1.35) * 0.0042;
        let p = dir.xz * (level / (dir.y * 1.7 + 0.28));
        let fold = rx_noise2(p * 0.9 + vec2<f32>(time * 0.018, 4.0)).x * 2.6;
        let q = vec2<f32>(p.x * 1.15 + fold, p.y * 1.15 - fold * 0.7);
        let a = rx_noise2(q * 1.7 + vec2<f32>(0.0, time * 0.03)).x;
        let b = rx_noise2(q * vec2<f32>(5.2, 5.2) + vec2<f32>(time * 0.09, 9.0)).x;
        let ridge = 1.0 - abs(a * 2.0 - 1.0);
        let d = pow(ridge, 9.0) * (0.45 + 0.75 * b);
        smooth_d = mix(smooth_d, d, 0.5);
        let tint = 0.5 + 0.5 * sin(vec3<f32>(2.35, -0.42, 1.25) + fi * 0.047);
        let hue = mix(vec3<f32>(0.10, 1.0, 0.45), vec3<f32>(0.62, 0.18, 0.95), smoothstep(8.0, 40.0, fi)) * (0.6 + 0.4 * tint);
        sum = sum + hue * smooth_d * exp2(-fi * 0.062 - 1.6) * smoothstep(0.0, 4.0, fi);
    }
    return sum * smoothstep(0.02, 0.26, dir.y) * frame.sky0.w * 0.62;
}

/// In open space there is no ground, so stars and nebulae surround the camera.
fn rx_in_space() -> bool {
    return frame.sky0.x > 1.5;
}

/// Glowing gas: the sky colour and the horizon colour, folded into each other.
fn rx_nebula(dir: vec3<f32>) -> vec3<f32> {
    let p = dir * 1.7 + vec3<f32>(3.1, 7.7, 1.3);
    let warp = vec3<f32>(rx_noise3(p * 1.3), rx_noise3(p * 1.3 + 17.0), rx_noise3(p * 1.3 + 41.0)) * 1.6;
    let a = rx_noise3(p + warp) * 0.5 + rx_noise3(p * 2.3 + warp * 1.4) * 0.28 + rx_noise3(p * 5.1 + warp) * 0.14 + rx_noise3(p * 11.0 + warp) * 0.08;
    let b = rx_noise3(p * 0.9 - warp * 0.7 + 9.0);
    let wisps = smoothstep(0.38, 0.85, a);
    let gas = mix(decode_color(frame.env_sky.rgb), decode_color(frame.env_horizon.rgb), smoothstep(0.3, 0.7, b));
    return gas * (wisps * wisps * 1.9 + 0.05) + gas * smoothstep(0.6, 0.9, a) * smoothstep(0.45, 0.7, b) * 1.3;
}

fn rx_stars(dir: vec3<f32>) -> vec3<f32> {
    if (frame.sky0.z <= 0.001 || (dir.y < 0.0 && !rx_in_space())) {
        return vec3<f32>(0.0);
    }
    var sum = vec3<f32>(0.0);
    for (var layer = 0; layer < 3; layer = layer + 1) {
        let scale = 90.0 + 75.0 * f32(layer);
        let p = dir * scale;
        let cell = floor(p);
        let r = rx_hash3(cell + f32(layer) * 31.7);
        if (r > 0.9) {
            let at = vec3<f32>(rx_hash3(cell + 1.3), rx_hash3(cell + 7.1), rx_hash3(cell + 13.9)) * 0.6 + 0.2;
            // Width follows the pixel, so a star never shrinks below one and never shimmers.
            let width = max(0.055, 1.1 * scale * abs(frame.viewport.w) * 0.55);
            let d = length(fract(p) - at) / width;
            let power = pow(rx_hash3(cell + 3.3), 7.0) * 5.0 + 0.22;
            let twinkle = 0.75 + 0.25 * sin(frame.cam_pos.w * (1.5 + r * 4.0) + r * 400.0);
            let warm = rx_hash3(cell + 5.5);
            sum = sum + mix(vec3<f32>(0.65, 0.78, 1.0), vec3<f32>(1.0, 0.8, 0.6), warm * warm) * exp(-d * d) * power * twinkle;
        }
    }
    let band = exp(-pow(dot(dir, normalize(vec3<f32>(0.55, 0.42, -0.72))) * 3.4, 2.0));
    let dust = rx_noise3(dir * 5.0) * 0.55 + rx_noise3(dir * 13.0) * 0.45;
    sum = sum * (1.0 + band * 1.3) + vec3<f32>(0.30, 0.33, 0.46) * band * dust * dust * 0.085;
    return sum * frame.sky0.z * select(smoothstep(0.0, 0.16, dir.y), 1.0, rx_in_space());
}

// ---- Sky passes -------------------------------------------------------------------------------

/// Soft parts of the sky. rgb = light, a = how much of the stars and sun disc shows through.
fn rx_sky(dir: vec3<f32>, glow: SkyGlow, jitter: f32, steps: i32) -> vec4<f32> {
    if (rx_in_space()) {
        return vec4<f32>(rx_nebula(dir), 1.0);
    }
    if (dir.y < -0.12) {
        return vec4<f32>(glow.ground, 1.0);
    }
    let sun = normalize(frame.env_sun_dir.xyz);
    let air = rx_atmosphere(dir, sun) + decode_color(frame.env_horizon.rgb) * exp(-abs(dir.y) * 5.0) + decode_color(frame.env_sky.rgb);
    let clouds = rx_clouds(dir, sun, glow, jitter, steps);
    var col = (air + rx_aurora(dir, jitter)) * clouds.a + clouds.rgb;
    col = mix(col, glow.ground, smoothstep(0.0, -0.12, dir.y));
    return vec4<f32>(col, clouds.a);
}

fn rx_view_ray(ndc: vec2<f32>) -> vec3<f32> {
    let far_h = frame.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    let near_h = frame.inv_view_proj * vec4<f32>(ndc, 0.0, 1.0);
    return normalize(far_h.xyz / far_h.w - near_h.xyz / near_h.w);
}

/// Low-resolution pass: everything in the sky that has no sharp edges.
@fragment
fn fs_sky_soft(in: SkyPassOut) -> @location(0) vec4<f32> {
    // Nothing to do where solid things cover this texel and those around it.
    let uv = in.ndc * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let reach = (abs(dpdx(uv)) + abs(dpdy(uv))) * 1.6;
    let farthest = max(max(rx_scene_depth(uv - reach), rx_scene_depth(uv + reach)), max(rx_scene_depth(uv + vec2<f32>(reach.x, -reach.y)), rx_scene_depth(uv + vec2<f32>(-reach.x, reach.y))));
    if (max(farthest, rx_scene_depth(uv)) < 1.0) {
        return vec4<f32>(0.0);
    }
    return rx_sky(rx_view_ray(in.ndc), SkyGlow(in.zenith, in.sun_high, in.ground), interleaved_gradient_noise(in.clip.xy), 36);
}

/// Full-resolution pass: upsample the soft sky, then add stars and the sun's disc behind it.
@fragment
fn fs_sky_full(in: SkyOut) -> @location(0) vec4<f32> {
    let ray = rx_view_ray(in.ndc);
    let uv = in.clip.xy * frame.viewport.zw;
    let texel = 1.0 / vec2<f32>(textureDimensions(opaque_copy));
    // A tent filter removes the dither of the ray march.
    var soft = textureSampleLevel(opaque_copy, env_samp, uv, 0.0) * 0.25;
    for (var i = 0; i < 4; i = i + 1) {
        let side = vec2<f32>(f32(i & 1) * 2.0 - 1.0, f32(i >> 1u) * 2.0 - 1.0);
        soft = soft + textureSampleLevel(opaque_copy, env_samp, uv + side * texel, 0.0) * 0.125;
        soft = soft + textureSampleLevel(opaque_copy, env_samp, uv + vec2<f32>(side.x + side.y, side.y - side.x) * 0.5 * texel, 0.0) * 0.0625;
    }
    let sun = normalize(frame.env_sun_dir.xyz);
    let mu = dot(ray, sun);
    // The sun is half a degree wide; this one is a little larger and darker at its limb.
    let disc = smoothstep(0.99988, 0.99993, mu) * (0.6 + 0.4 * smoothstep(0.99988, 0.99999, mu));
    var sharp = rx_stars(ray);
    if (disc > 0.0 && !rx_in_space()) {
        sharp = sharp + rx_sunlight(vec3<f32>(0.0, RX_GROUND + 0.3, 0.0), sun) * disc * 30.0 * frame.env_sky.w * smoothstep(-0.005, 0.005, ray.y);
    }
    var col = soft.rgb + sharp * soft.a * soft.a;
    if (frame.fog_color.w > 0.5) {
        col = mix(col, decode_color(frame.fog_color.rgb), exp(-abs(ray.y) * 14.0) * 0.65);
    }
    return vec4<f32>(col * max(frame.hemi_sky.w, 0.01), 1.0);
}

/// Direction through a texel of a cube face.
fn rx_cube_dir(face: i32, ndc: vec2<f32>) -> vec3<f32> {
    let u = ndc.x;
    let v = -ndc.y;
    switch face {
        case 0: { return normalize(vec3<f32>(1.0, -v, -u)); }
        case 1: { return normalize(vec3<f32>(-1.0, -v, u)); }
        case 2: { return normalize(vec3<f32>(u, 1.0, v)); }
        case 3: { return normalize(vec3<f32>(u, -1.0, -v)); }
        case 4: { return normalize(vec3<f32>(u, -v, 1.0)); }
        default: { return normalize(vec3<f32>(-u, -v, -1.0)); }
    }
}

/// The sky into one cube face (`mesh.base.x`).
@fragment
fn fs_env_face(in: SkyPassOut) -> @location(0) vec4<f32> {
    let dir = rx_cube_dir(i32(mesh.base.x), in.ndc);
    return vec4<f32>(min(rx_sky(dir, SkyGlow(in.zenith, in.sun_high, in.ground), 0.5, 20).rgb, vec3<f32>(30.0)), 1.0);
}

/// A rougher mip from the sharper one above it, over a cone of `mesh.base.y` radians.
@fragment
fn fs_env_blur(in: SkyOut) -> @location(0) vec4<f32> {
    let dir = rx_cube_dir(i32(mesh.base.x), in.ndc);
    let side = normalize(cross(dir, select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(dir.y) > 0.9)));
    let up = cross(side, dir);
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 28; i = i + 1) {
        let r = sqrt((f32(i) + 0.5) / 28.0);
        let a = f32(i) * 2.399963;
        let w = exp(-r * r * 1.6);
        let d = dir + (side * cos(a) + up * sin(a)) * tan(r * mesh.base.y);
        sum = sum + vec4<f32>(textureSampleLevel(env_cube, env_samp, d, 0.0).rgb, 1.0) * w;
    }
    return vec4<f32>(sum.rgb / sum.a, 1.0);
}

// ---- Volumetric light -------------------------------------------------------------------------

fn rx_vol_density(p: vec3<f32>) -> f32 {
    var d = frame.vol0.x * exp(-max(p.y - frame.vol0.w, 0.0) * frame.vol0.z);
    if (frame.vol1.x > 0.0) {
        let t = frame.cam_pos.w;
        let n = rx_noise3(p * 0.55 + vec3<f32>(t * 0.11, -t * 0.03, t * 0.07)) * 0.65 + rx_noise3(p * 1.5 + vec3<f32>(-t * 0.16, t * 0.05, 0.0)) * 0.35;
        d = d * mix(1.0, smoothstep(0.22, 0.78, n) * 2.0, frame.vol1.x);
    }
    return d;
}

fn rx_vol_sun(p: vec3<f32>, view_z: f32) -> f32 {
    if (frame.shadow.x < 0.5) {
        return 1.0;
    }
    let count = i32(frame.env_sun_dir.w);
    var layer = 0;
    if (count > 1 && view_z > frame.csm_splits.x) { layer = 1; }
    if (count > 2 && view_z > frame.csm_splits.y) { layer = 2; }
    let lp = frame.light_vp[layer] * vec4<f32>(p, 1.0);
    let uv = lp.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || lp.z > 1.0 || lp.z < 0.0) {
        return 1.0;
    }
    return textureSampleCompareLevel(shadow_map, shadow_samp, uv, layer, lp.z - 0.0015);
}

fn rx_vol_spot(p: vec3<f32>) -> f32 {
    if (frame.env_sun_color.w < 0.5) {
        return 1.0;
    }
    let h = frame.spot_vp * vec4<f32>(p, 1.0);
    if (h.w <= 1e-4) {
        return 1.0;
    }
    let lp = h.xyz / h.w;
    let uv = lp.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || lp.z > 1.0 || lp.z < 0.0) {
        return 1.0;
    }
    return textureSampleCompareLevel(spot_shadow_map, shadow_samp, uv, lp.z - 0.0008);
}

fn rx_vol_point(p: vec3<f32>) -> f32 {
    let far = frame.point_shadow.w;
    if (far <= 0.0) {
        return 1.0;
    }
    let delta = p - frame.point_shadow.xyz;
    let a = abs(delta);
    let z = max(a.x, max(a.y, a.z));
    if (z >= far) {
        return 1.0;
    }
    let near = far * 0.01;
    let compare = far * (z - near) / (max(z, near) * (far - near)) - 0.004;
    return textureSampleCompareLevel(point_shadow_map, point_shadow_samp, delta, clamp(compare, 0.0, 1.0));
}

/// Half-resolution march from the eye to the first surface. rgb = light, a = transmittance.
@fragment
fn fs_volume(in: SkyOut) -> @location(0) vec4<f32> {
    let ray = rx_view_ray(in.ndc);
    let uv = in.ndc * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let forward = -vec3<f32>(frame.view_mat[0].z, frame.view_mat[1].z, frame.view_mat[2].z);
    let slant = max(dot(ray, forward), 0.05);
    let depth = rx_linear_depth(rx_scene_depth(uv));
    let end = min(depth / slant, frame.vol1.z);
    let steps = i32(frame.vol1.w);
    let g = frame.vol0.y;
    let tint = decode_color(frame.vol2.rgb);
    let fill = (decode_color(frame.ambient.rgb) + sample_environment(vec3<f32>(0.0, 1.0, 0.0), 1.0) * frame.hemi_sky.w) * frame.vol1.y;
    var light = vec3<f32>(0.0);
    var clear = 1.0;
    let jitter = interleaved_gradient_noise(in.clip.xy);
    var t = 0.0;
    for (var i = 0; i < steps; i = i + 1) {
        // Steps grow with distance: shafts near the camera need the detail.
        let next = end * pow(f32(i + 1) / f32(steps), 1.5);
        let dt = next - t;
        let at = t + dt * jitter;
        t = next;
        let p = frame.cam_pos.xyz + ray * at;
        let dens = rx_vol_density(p);
        if (dens <= 1e-6) { continue; }
        var li = fill;
        for (var k = 0u; k < MAX_DIR; k = k + 1u) {
            if (f32(k) >= frame.counts.x) { break; }
            var vis = 1.0;
            if (k == 0u) { vis = rx_vol_sun(p, at * slant); }
            li = li + decode_color(frame.dir_color[k].rgb) * frame.dir[k].w * PI * vis * rx_hg(dot(ray, normalize(-frame.dir[k].xyz)), g);
        }
        for (var k = 0u; k < MAX_POINT; k = k + 1u) {
            if (f32(k) >= frame.counts.y) { break; }
            let pl = frame.point[k];
            let delta = pl.xyz - p;
            let dist = length(delta);
            var atten = 1.0 / (1.0 + dist * dist * 0.35);
            if (pl.w > 0.0) {
                let ratio = clamp(1.0 - dist / pl.w, 0.0, 1.0);
                atten = ratio * ratio;
            }
            if (atten <= 0.0) { continue; }
            if (k == 0u) { atten = atten * rx_vol_point(p); }
            li = li + decode_color(frame.point_color[k].rgb) * frame.point_color[k].a * PI * atten * rx_hg(dot(ray, delta / max(dist, 1e-4)), g * 0.5);
        }
        for (var k = 0u; k < MAX_SPOT; k = k + 1u) {
            if (f32(k) >= frame.counts.z) { break; }
            let sp = frame.spot_pos[k];
            let sd = frame.spot_dir[k];
            let delta = sp.xyz - p;
            let dist = length(delta);
            let l = delta / max(dist, 1e-4);
            let cone = smoothstep(frame.spot_params[k].x, max(sd.w, frame.spot_params[k].x + 0.001), dot(-l, normalize(sd.xyz)));
            if (cone <= 0.0) { continue; }
            var atten = cone;
            if (sp.w > 0.0) {
                let ratio = clamp(1.0 - dist / sp.w, 0.0, 1.0);
                atten = atten * ratio * ratio;
            }
            if (k == 0u) { atten = atten * rx_vol_spot(p); }
            li = li + decode_color(frame.spot_color[k].rgb) * frame.spot_color[k].a * PI * atten * rx_hg(dot(ray, l), g * 0.6);
        }
        let pass_through = exp(-dens * dt);
        light = light + clear * (1.0 - pass_through) * li * tint * frame.vol2.w;
        clear = clear * pass_through;
        if (clear < 0.01) { break; }
    }
    return vec4<f32>(light, clear);
}

/// Bring the half-resolution volume up to full size without bleeding across edges.
@fragment
fn fs_volume_apply(in: SkyOut) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(opaque_copy));
    let uv = in.clip.xy * frame.viewport.zw;
    let here = rx_linear_depth(rx_scene_depth(uv));
    let base = vec2<i32>(floor(uv * vec2<f32>(dims) - vec2<f32>(0.5)));
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var y = -2; y <= 3; y = y + 1) {
        for (var x = -2; x <= 3; x = x + 1) {
            let at = clamp(base + vec2<i32>(x, y), vec2<i32>(0), dims - vec2<i32>(1));
            let suv = (vec2<f32>(at) + vec2<f32>(0.5)) / vec2<f32>(dims);
            let d = rx_linear_depth(rx_scene_depth(suv));
            let off = (suv - uv) * vec2<f32>(dims);
            let w = exp(-dot(off, off) * 0.28) / (0.004 + abs(d - here) / max(here, 0.1));
            sum = sum + textureLoad(opaque_copy, at, 0) * w;
            total = total + w;
        }
    }
    return sum / max(total, 1e-6);
}

// ---- Particles --------------------------------------------------------------------------------
//
// Emitter settings arrive in the mesh block:
//   base = colour, emissive = second colour, pbr = (size, size variation, lifetime, stretch)
//   extra = (shape, additive, turbulence, turbulence speed), uv_xf = centre + spin
//   maps = half extents + swirl, trans = velocity + speed variation, atten = gravity + seed
//   rim = (fade in, fade out, twinkle, softness)

struct SpriteOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) view_z: f32,
};

fn rx_particle(seed: vec4<f32>, age: f32, life: f32, cycle: f32) -> vec3<f32> {
    let centre = mesh.uv_xf.xyz;
    let extent = mesh.maps.xyz;
    let shape = i32(mesh.extra.x + 0.5);
    var p = (seed.xyz * 2.0 - 1.0) * extent;
    if (shape == 1) {
        let z = seed.x * 2.0 - 1.0;
        let a = seed.y * 2.0 * PI;
        p = vec3<f32>(sqrt(1.0 - z * z) * cos(a), z, sqrt(1.0 - z * z) * sin(a)) * pow(seed.z, 0.3333) * extent;
    } else if (shape == 2) {
        let a = seed.x * 2.0 * PI;
        p = vec3<f32>(cos(a), 0.0, sin(a)) * sqrt(seed.y) * extent + vec3<f32>(0.0, (seed.z * 2.0 - 1.0) * extent.y, 0.0);
    } else if (shape == 3) {
        // Spiral galaxy: two arms, loose at the rim, with a round bulge.
        let r = pow(seed.y, 0.62);
        let arm = floor(seed.x * 2.0) * PI;
        let scatter = (fract(seed.x * 2.0) - 0.5);
        // Most stars crowd along an arm; the rest fill the disc between them.
        let loose = step(0.62, seed.w);
        let a = arm + r * 5.4 + mix(scatter * abs(scatter) * 4.4, scatter * 2.0 * PI, loose) + (fract(seed.w * 37.0) - 0.5) * 0.35;
        let thick = (seed.z - 0.5) * (0.10 + 0.9 * exp(-r * r * 26.0));
        p = vec3<f32>(cos(a) * r * extent.x, thick * extent.y, sin(a) * r * extent.z);
    }
    let speed = 1.0 + (seed.w * 2.0 - 1.0) * mesh.trans.w;
    p = p + mesh.trans.xyz * speed * age;
    if (shape == 1 || shape == 2) {
        // Sources shaped like a ball or disc also push their particles outwards.
        p = p + normalize(p + vec3<f32>(0.0001)) * mesh.maps.w * age * speed;
    }
    p = p + 0.5 * mesh.atten.xyz * age * age;
    let t = cycle * mesh.extra.w;
    let wobble = vec3<f32>(
        sin(p.y * 1.3 + t * 1.1 + seed.x * 19.0) + 0.5 * sin(p.z * 2.9 - t * 1.7 + seed.y * 11.0),
        sin(p.z * 1.1 - t * 0.9 + seed.y * 23.0) + 0.5 * sin(p.x * 2.3 + t * 1.3 + seed.z * 17.0),
        sin(p.x * 1.7 + t * 1.3 + seed.z * 29.0) + 0.5 * sin(p.y * 3.1 + t * 0.8 + seed.x * 13.0),
    );
    p = p + wobble * mesh.extra.z;
    let spin = mesh.uv_xf.w * cycle * select(1.0, 1.0 / (0.25 + length(p.xz) / max(extent.x, 0.01)), shape == 3);
    return centre + rotate_y(p, spin);
}

@vertex
fn vs_sprite(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> SpriteOut {
    // Two triangles: corners 0 1 2, then 2 1 3.
    let k = select(vid, 6u - vid - 1u, vid >= 3u);
    let c = select(k, 3u, vid == 5u);
    let corner = vec2<f32>(f32(c & 1u), f32((c >> 1u) & 1u));
    let at = corner * 2.0 - 1.0;
    let id = vec3<f32>(f32(iid & 1023u), f32(iid >> 10u), mesh.atten.w);
    let first = vec4<f32>(rx_hash3(id + 0.17), rx_hash3(id + 11.31), rx_hash3(id + 23.57), rx_hash3(id + 37.91));
    let time = frame.cam_pos.w;
    let life = mesh.pbr.z * (0.7 + 0.6 * first.w);
    var age = time;
    var part = 0.5;
    var seed = first;
    if (mesh.pbr.z > 0.0) {
        let phase = time / life + first.x * 7.0 + first.y;
        part = fract(phase);
        age = part * life;
        // Every life starts somewhere new.
        let turn = f32(i32(floor(phase)) % 977) * 0.618034;
        seed = fract(first + vec4<f32>(turn, turn * 1.37, turn * 1.93, turn * 0.71));
    }
    let p = rx_particle(seed, age, life, time);
    let view = frame.view_mat * vec4<f32>(p, 1.0);
    var size = mesh.pbr.x * (1.0 + (first.z * 2.0 - 1.0) * mesh.pbr.y);
    var out: SpriteOut;
    out.view_z = -view.z;
    // Never smaller than a pixel: dim the sprite instead, or distant ones flicker.
    let pixel = 2.0 * out.view_z * frame.viewport.w / max(length(vec3<f32>(frame.view_proj[0].y, frame.view_proj[1].y, frame.view_proj[2].y)), 1e-4);
    let shown = max(size, pixel * 0.75);
    var dim = clamp(size / max(shown, 1e-6), 0.0, 1.0);
    dim = dim * dim;
    size = shown;
    var offset = at * size;
    if (mesh.pbr.w > 0.0) {
        let moved = frame.view_mat * vec4<f32>(rx_particle(seed, age + 0.016, life, time + 0.016), 1.0);
        let dir = moved.xy - view.xy;
        let len = length(dir);
        if (len > 1e-6) {
            let along = dir / len;
            let reach = size + len * 60.0 * mesh.pbr.w;
            offset = along * at.y * reach + vec2<f32>(along.y, -along.x) * at.x * size;
        }
    }
    var fade = 1.0;
    if (mesh.pbr.z > 0.0) {
        fade = smoothstep(0.0, max(mesh.rim.x, 1e-3), part) * (1.0 - smoothstep(1.0 - max(mesh.rim.y, 1e-3), 1.0, part));
    }
    let flicker = 1.0 - mesh.rim.z * (0.5 + 0.5 * sin(time * (2.0 + first.y * 5.0) + first.x * 90.0));
    var blend = first.y;
    if (i32(mesh.extra.x + 0.5) == 3) {
        blend = clamp(length((p - mesh.uv_xf.xyz).xz) / max(mesh.maps.x, 0.01) + (first.w - 0.5) * 0.3, 0.0, 1.0);
    }
    let col = mix(decode_color(mesh.base.rgb), decode_color(mesh.emissive.rgb), blend);
    // Fade sprites that would fill the lens.
    let close = smoothstep(frame.sky1.z, frame.sky1.z + size * 4.0 + 0.05, out.view_z);
    out.color = vec4<f32>(col, mesh.base.a * fade * flicker * dim * close);
    out.at = at;
    // Move the sprite in view space, then reuse the projection inside view_proj.
    let right = vec3<f32>(frame.view_mat[0].x, frame.view_mat[1].x, frame.view_mat[2].x);
    let up = vec3<f32>(frame.view_mat[0].y, frame.view_mat[1].y, frame.view_mat[2].y);
    out.clip = frame.view_proj * vec4<f32>(p + right * offset.x + up * offset.y, 1.0);
    return out;
}

@fragment
fn fs_sprite(in: SpriteOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.at, in.at);
    if (r2 > 1.0) {
        discard;
    }
    let hard = 1.0 - smoothstep(0.7, 1.0, sqrt(r2));
    let soft = exp(-r2 * 4.5) * (1.0 - r2);
    let scene = rx_linear_depth(rx_scene_depth(in.clip.xy * frame.viewport.zw));
    let contact = clamp((scene - in.view_z) / max(mesh.pbr.x * 2.0, 0.02), 0.0, 1.0);
    let a = mix(hard, soft, mesh.rim.w) * in.color.a * contact;
    let col = apply_fog(in.color.rgb, frame.cam_pos.xyz + vec3<f32>(0.0, 0.0, in.view_z));
    return vec4<f32>(col * a, a * (1.0 - mesh.extra.y));
}
