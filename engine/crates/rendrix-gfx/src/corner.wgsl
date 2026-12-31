// Distance to a corner of CSS `corner-shape: superellipse(k)`. `q` is the offset from the corner's
// centre, `r` its radius; k = 1 is round, 2 squircle, 0 bevel, -1 scoop, beyond +-50 square/notch.
fn corner_distance(q: vec2<f32>, r: f32, k: f32) -> f32 {
    if (r <= 1e-4 || abs(k - 1.0) < 1e-3) {
        return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - r;
    }
    if (q.x <= 0.0 || q.y <= 0.0 || k >= 50.0) {
        return max(q.x, q.y) - r;
    }
    if (k <= -50.0) {
        return min(q.x, q.y);
    }
    let e = pow(2.0, clamp(abs(k), 0.0, 6.0));
    let u = select(max(vec2<f32>(1.0) - q / r, vec2<f32>(0.0)), q / r, k >= 0.0);
    let lp = pow(pow(u.x, e) + pow(u.y, e), 1.0 / e);
    let slope = length(pow(max(u, vec2<f32>(1e-5)), vec2<f32>(e - 1.0))) * pow(max(lp, 1e-5), 1.0 - e);
    let d = (lp - 1.0) * r / max(slope, 0.5);
    return select(-d, d, k >= 0.0);
}
