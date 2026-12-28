// One pass from decoded planes to the finished picture. The preview and the export both run `shade`,
// so what you see is what you save.

struct Look {
    // Canvas pixel to texture position: across.xy * x + across.zw * y + origin.xy
    across: vec4f,
    origin: vec4f,
    // Where the picture sits on the canvas: left, top, right, bottom. Outside it is black.
    picture: vec4f,
    // Rows that turn (Y, Cb, Cr, 1) into RGB. They include the range and the bit depth.
    red: vec4f,
    green: vec4f,
    blue: vec4f,
    // Texture position to chroma position: scale.xy, shift.xy
    chroma: vec4f,
    // brightness, black and white, taps per side, chroma planes are separate
    effect: vec4f,
    // 0 SDR, 1 PQ, 2 HLG; then 1 for BT.2020 colours
    light: vec4f,
}

@group(0) @binding(0) var<uniform> look: Look;
@group(0) @binding(1) var smooth_sampler: sampler;
@group(0) @binding(2) var plane_y: texture_2d<f32>;
@group(0) @binding(3) var plane_u: texture_2d<f32>;
@group(0) @binding(4) var plane_v: texture_2d<f32>;

const LUMA = vec3f(0.2126, 0.7152, 0.0722);

@vertex
fn cover(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn pq_to_light(v: vec3f) -> vec3f {
    let p = pow(max(v, vec3f(0.0)), vec3f(1.0 / 78.84375));
    return pow(max(p - 0.8359375, vec3f(0.0)) / (18.8515625 - 18.6875 * p), vec3f(1.0 / 0.1593017578125)) * 10000.0;
}

fn light_to_pq(nits: f32) -> f32 {
    let p = pow(max(nits, 0.0) / 10000.0, 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}

fn hlg_to_light(v: vec3f) -> vec3f {
    let scene = select((exp((v - 0.55991073) / 0.17883277) + 0.28466892) / 12.0, v * v / 3.0, v <= vec3f(0.5));
    let y = max(dot(scene, vec3f(0.2627, 0.6780, 0.0593)), 0.000001);
    return scene * pow(y, 0.2) * 1000.0;
}

// The BT.2390 curve: leaves ordinary brightness alone and rolls highlights off smoothly.
fn roll_off(nits: f32) -> f32 {
    let top = light_to_pq(1000.0);
    let white = light_to_pq(203.0) / top;
    let knee = 1.5 * white - 0.5;
    let e = min(light_to_pq(nits) / top, 1.0);
    if e < knee { return nits; }
    let t = (e - knee) / (1.0 - knee);
    let t2 = t * t;
    let t3 = t2 * t;
    let mapped = (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (3.0 * t2 - 2.0 * t3) * white;
    return pq_to_light(vec3f(mapped * top)).x;
}

fn to_sdr(rgb: vec3f) -> vec3f {
    if look.light.x < 0.5 && look.light.y < 0.5 { return rgb; }
    var linear = pow(max(rgb, vec3f(0.0)), vec3f(2.2));
    if look.light.x > 0.5 {
        let nits = select(pq_to_light(rgb), hlg_to_light(rgb), look.light.x > 1.5);
        let peak = max(max(nits.r, nits.g), max(nits.b, 0.0001));
        linear = nits * (roll_off(peak) / peak) / 203.0;
    }
    if look.light.y > 0.5 {
        linear = vec3f(
            dot(linear, vec3f(1.660491, -0.587641, -0.072850)),
            dot(linear, vec3f(-0.124550, 1.132900, -0.008349)),
            dot(linear, vec3f(-0.018151, -0.100579, 1.118730)),
        );
    }
    return pow(clamp(linear, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / 2.2));
}

fn source(at: vec2f) -> vec3f {
    let chroma_at = at * look.chroma.xy + look.chroma.zw;
    let u = textureSampleLevel(plane_u, smooth_sampler, chroma_at, 0.0);
    let v = textureSampleLevel(plane_v, smooth_sampler, chroma_at, 0.0);
    let y = textureSampleLevel(plane_y, smooth_sampler, at, 0.0).r;
    let yuv = vec4f(y, u.r, select(u.g, v.r, look.effect.w > 0.5), 1.0);
    return vec3f(dot(look.red, yuv), dot(look.green, yuv), dot(look.blue, yuv));
}

// The colour at a canvas position. Averages enough samples that shrinking doesn't shimmer.
fn shade(at: vec2f, footprint: f32) -> vec3f {
    let taps = i32(look.effect.z);
    var sum = vec3f(0.0);
    for (var j = 0; j < taps; j++) {
        for (var i = 0; i < taps; i++) {
            let p = at + ((vec2f(f32(i), f32(j)) + 0.5) / look.effect.z - 0.5) * footprint;
            if all(p >= look.picture.xy) && all(p < look.picture.zw) {
                sum += source(look.across.xy * p.x + look.across.zw * p.y + look.origin.xy);
            }
        }
    }
    var rgb = clamp(to_sdr(sum / (look.effect.z * look.effect.z)), vec3f(0.0), vec3f(1.0));
    if look.effect.y > 0.5 { rgb = vec3f(dot(rgb, LUMA)); }
    return rgb * look.effect.x;
}

@fragment
fn to_rgb(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return vec4f(shade(at.xy, 1.0), 1.0);
}

// The encoder's planes: BT.709, limited range, chroma sited on the left as H.264 expects.
@fragment
fn to_y(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return vec4f((16.0 + 219.0 * dot(shade(at.xy, 1.0), LUMA)) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn to_uv(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let rgb = shade(at.xy * 2.0 - vec2f(0.5, 0.0), 2.0);
    let y = dot(rgb, LUMA);
    return vec4f((128.0 + 224.0 * vec2f((rgb.b - y) / 1.8556, (rgb.r - y) / 1.5748)) / 255.0, 0.0, 1.0);
}
