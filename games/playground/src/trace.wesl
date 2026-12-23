// Draws the scene with ray queries: sun shadows, ambient occlusion, mirrors and water. The water
// follows the same optics as shots do in optics.rs.

import bevy_render::view::View;
import bevy_solari::scene::bindings::{trace_ray, resolve_ray_hit_full, ResolvedRayHitFull, RAY_T_MIN, RAY_T_MAX};

enable wgpu_ray_query;

struct Frame {
    sun: vec3<f32>,
    time: f32,
    water_y: f32,
    samples: u32,
    // Screen fraction left of which the frame is ray traced.
    wipe: f32,
    waves: f32,
    // xz: center, z: age in seconds, w: strength
    ripples: array<vec4<f32>, 16>,
}

@group(1) @binding(0) var view_output: texture_storage_2d<rgba16float, write>;
@group(1) @binding(1) var<uniform> view: View;
@group(1) @binding(2) var<uniform> frame: Frame;

const AIR_TO_WATER = 1.0 / 1.333;
const F0 = 0.02;
const SUN = vec3(3.3, 2.75, 2.05);
const ABSORB = vec3(0.62, 0.16, 0.11);
const SCATTER = vec3(0.02, 0.17, 0.20);

fn hash(p: vec3<u32>) -> vec2<f32> {
    var v = p * 1664525u + 1013904223u;
    v.x += v.y * v.z; v.y += v.z * v.x; v.z += v.x * v.y;
    v ^= v >> vec3(16u);
    v.x += v.y * v.z; v.y += v.z * v.x;
    return vec2f(v.xy) / 4294967296.0;
}

fn swell(p: vec2<f32>, dir: vec2<f32>, k: f32, steep: f32, speed: f32) -> vec2<f32> {
    return dir * steep * cos(dot(p, dir) * k + frame.time * speed);
}

// Slope of the water surface. Waves fade with distance, where a pixel covers several of them.
fn slope(p: vec2<f32>) -> vec2<f32> {
    let far = 1.0 / (1.0 + 0.02 * dot(p, p));
    var g = (swell(p, vec2(0.86, 0.51), 4.3, 0.020, 1.3)
        + swell(p, vec2(-0.37, 0.93), 7.9, 0.018, 1.9)
        + swell(p, vec2(0.61, -0.79), 15.1, 0.012, 2.9)
        + swell(p, vec2(-0.94, -0.33), 27.0, 0.008, 4.1)) * far * frame.waves;
    for (var i = 0u; i < 16u; i++) {
        let r = frame.ripples[i];
        if r.w <= 0.0 { continue; }
        let d = p - r.xy;
        let dist = max(length(d), 0.001);
        let front = dist - 0.8 * r.z;
        g += d / dist * r.w * exp(-22.0 * front * front - 1.3 * r.z) * cos(front * 38.0);
    }
    return g;
}

fn sky(d: vec3<f32>) -> vec3<f32> {
    let up = saturate(d.y);
    let toward = saturate(dot(d, frame.sun));
    let horizon = mix(vec3(1.10, 0.66, 0.46), vec3(1.30, 0.78, 0.40), pow(toward, 3.0));
    var c = mix(horizon, vec3(0.10, 0.30, 0.62), pow(smoothstep(0.0, 0.75, up), 0.6));
    // Long flat clouds.
    let q = d.xz / (up + 0.12);
    let band = sin(q.x * 0.9 + sin(q.y * 1.7) * 1.3) * sin(q.y * 2.3 + q.x * 0.35);
    c = mix(c, vec3(1.30, 0.92, 0.76), smoothstep(0.1, 0.8, band) * 0.6 * smoothstep(0.02, 0.2, up));
    return c + SUN * (pow(toward, 1800.0) * 14.0 + pow(toward, 60.0) * 0.25);
}

fn seen(origin: vec3<f32>, dir: vec3<f32>, far: f32) -> f32 {
    let hit = trace_ray(origin, dir, RAY_T_MIN, far, RAY_FLAG_TERMINATE_ON_FIRST_HIT);
    return select(0.0, 1.0, hit.kind == RAY_QUERY_INTERSECTION_NONE);
}

fn cosine(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let z = 1.0 - 2.0 * u.x;
    let r = sqrt(max(1.0 - z * z, 0.0));
    return normalize(n + 0.999 * vec3(r * cos(6.2832 * u.y), r * sin(6.2832 * u.y), z));
}

// Color variation that a flat material lacks: sand ripples, and courses and a wet band on stone.
fn surface(h: ResolvedRayHitFull) -> vec3<f32> {
    let p = h.world_position;
    let c = h.material.base_color;
    let fade = exp(-0.05 * dot(p.xz, p.xz));
    if h.material.perceptual_roughness > 0.9 {
        let wave = sin(p.z * 34.0 + 2.2 * sin(p.x * 3.1) + 0.9 * sin(p.x * 7.3 + p.z * 2.0));
        return c * (1.0 + 0.13 * wave * fade);
    }
    if h.material.perceptual_roughness > 0.75 {
        let course = p.y * 7.0;
        let tone = fract(sin(floor(course) * 12.9898) * 43758.5453);
        let joint = smoothstep(0.0, 0.05, abs(fract(course) - 0.5) * -1.0 + 0.5);
        let wet = smoothstep(0.09, 0.0, abs(p.y - frame.water_y - 0.03));
        return c * mix(1.0, (0.9 + 0.16 * tone) * mix(0.72, 1.0, joint), fade) * (1.0 - 0.4 * wet);
    }
    return c;
}

// Light from one direction of the surroundings: sky, or sunlit color off whatever is there.
fn bounce(origin: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    let hit = trace_ray(origin, dir, RAY_T_MIN, 6.0, RAY_FLAG_NONE);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        return mix(vec3(0.46, 0.33, 0.25), vec3(0.42, 0.52, 0.78), dir.y * 0.5 + 0.5);
    }
    let h = resolve_ray_hit_full(hit);
    let n = faceForward(h.world_normal, dir, h.world_normal);
    return h.material.base_color * (0.16 + 0.32 * SUN * saturate(dot(n, frame.sun)));
}

fn lit(h: ResolvedRayHitFull, dir: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let n = faceForward(h.world_normal, dir, h.world_normal);
    let at = h.world_position + n * 0.002;
    var sun = normalize(frame.sun + 0.03 * (vec3(u, fract(u.x + u.y)) - 0.5));
    var focus = 1.0;
    let depth = frame.water_y - h.world_position.y;
    if depth > 0.0 {
        // Sunlight bends at the surface. Where neighboring rays converge the seabed brightens.
        sun = -refract(-sun, vec3(0.0, 1.0, 0.0), AIR_TO_WATER);
        let entry = h.world_position.xz + sun.xz / sun.y * depth;
        let e = 0.03;
        let g = slope(entry);
        let bend = (slope(entry + vec2(e, 0.0)).x - g.x + slope(entry + vec2(0.0, e)).y - g.y) / e;
        focus = clamp(1.0 / max(1.0 + 0.9 * depth * bend, 0.3), 0.45, 3.0);
    }
    let direct = SUN * focus * saturate(dot(n, sun)) * seen(at, sun, RAY_T_MAX);
    let ambient = bounce(at, cosine(n, u.yx)) * 1.15;
    var c = surface(h) * (direct + ambient);
    if depth > 0.0 { c *= exp(-ABSORB * depth); }
    return c + h.material.emissive * view.exposure;
}

fn haze(c: vec3<f32>, dir: vec3<f32>, t: f32) -> vec3<f32> {
    return mix(sky(normalize(vec3(dir.x, 0.02, dir.z))), c, exp(-0.012 * t));
}

// Light arriving from open water, for rays that need no exact answer.
fn deep(dir: vec3<f32>) -> vec3<f32> {
    return SCATTER * (0.8 + 0.5 * saturate(-dir.y));
}

fn under(origin: vec3<f32>, dir: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let hit = trace_ray(origin, dir, RAY_T_MIN, RAY_T_MAX, RAY_FLAG_NONE);
    let t = select(hit.t, 60.0, hit.kind == RAY_QUERY_INTERSECTION_NONE);
    var ceiling = 1e9;
    if dir.y > 0.0 { ceiling = (frame.water_y - origin.y) / dir.y; }
    let through = exp(-ABSORB * min(t, ceiling));
    var c = deep(dir);
    if ceiling < t {
        c = sky(vec3(dir.x, abs(dir.y) + 0.2, dir.z)) * 0.5;
    } else if hit.kind != RAY_QUERY_INTERSECTION_NONE {
        c = lit(resolve_ray_hit_full(hit), dir, u);
    }
    return mix(deep(dir), c, through);
}

// Light seen in a mirror or in the water surface.
fn reflected(origin: vec3<f32>, dir: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let hit = trace_ray(origin, dir, RAY_T_MIN, RAY_T_MAX, RAY_FLAG_NONE);
    if dir.y < 0.0 && origin.y > frame.water_y {
        let t = (frame.water_y - origin.y) / dir.y;
        if hit.kind == RAY_QUERY_INTERSECTION_NONE || t < hit.t {
            return mix(deep(dir), sky(vec3(dir.x, -dir.y, dir.z)), 0.45);
        }
    }
    if hit.kind == RAY_QUERY_INTERSECTION_NONE { return sky(dir); }
    return haze(lit(resolve_ray_hit_full(hit), dir, u), dir, hit.t);
}

fn above(origin: vec3<f32>, dir: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let hit = trace_ray(origin, dir, RAY_T_MIN, RAY_T_MAX, RAY_FLAG_NONE);
    let t = select(hit.t, 1e9, hit.kind == RAY_QUERY_INTERSECTION_NONE);
    if dir.y < 0.0 {
        let reach = (frame.water_y - origin.y) / dir.y;
        if reach < t {
            let p = origin + dir * reach;
            let g = slope(p.xz);
            let n = normalize(vec3(-g.x, 1.0, -g.y));
            let fresnel = F0 + (1.0 - F0) * pow(1.0 - saturate(dot(n, -dir)), 5.0);
            var up = reflect(dir, n);
            up.y = max(abs(up.y), 0.002);
            let mirror = reflected(p + vec3(0.0, 0.002, 0.0), normalize(up), u);
            let below = under(p - vec3(0.0, 0.002, 0.0), refract(dir, n, AIR_TO_WATER), u);
            return haze(mix(below, mirror, fresnel), dir, reach);
        }
    }
    if hit.kind == RAY_QUERY_INTERSECTION_NONE { return sky(dir); }
    let h = resolve_ray_hit_full(hit);
    var c = lit(h, dir, u);
    if h.material.perceptual_roughness < 0.3 {
        let n = faceForward(h.world_normal, dir, h.world_normal);
        let f0 = mix(vec3(0.05), h.material.base_color, h.material.metallic);
        let f = f0 + (1.0 - f0) * pow(1.0 - saturate(dot(n, -dir)), 5.0);
        c = mix(c * (1.0 - h.material.metallic), reflected(h.world_position + n * 0.002, reflect(dir, n), u), f);
    }
    return haze(c, dir, t);
}

@compute @workgroup_size(8, 8, 1)
fn trace(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2u(view.viewport.zw)) { return; }
    if f32(id.x) >= view.viewport.z * frame.wipe { return; }
    let eye = view.world_position;
    var sum = vec3(0.0);
    for (var s = 0u; s < frame.samples; s++) {
        // The noise is fixed per pixel: with no history to average, changing it would flicker.
        let u = hash(vec3(id.xy, s));
        let offset = fract(vec2(0.5) + f32(s) * vec2(0.7549, 0.5698));
        let uv = (vec2f(id.xy) + offset) / view.viewport.zw;
        let near = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
        let dir = normalize(near.xyz / near.w - eye);
        let glass = eye - dir * (eye.z / dir.z);
        // The glass cuts through the water, as the wall of an aquarium does.
        let level = frame.water_y + 0.005 * frame.waves * sin(glass.x * 7.0 + frame.time * 1.6);
        var c: vec3<f32>;
        if glass.y < level {
            c = under(glass, dir, u);
            c += vec3(0.55, 0.65, 0.62) * smoothstep(0.006, 0.0, level - glass.y);
        } else {
            c = above(glass, dir, u);
        }
        // One bright sample must not outweigh the rest at an edge.
        sum += min(c, vec3(24.0));
    }
    textureStore(view_output, id.xy, vec4(sum / f32(frame.samples), 1.0));
}
