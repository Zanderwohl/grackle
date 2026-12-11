// The sky pass's gather: one point per baked lightmap texel, at its own pixel of the gather image,
// adding one direction's sky color where its direction map shows nothing solid between the texel
// and the sky. Alpha counts the directions drawn. See `common::sky_light`.

// `common::sun_map::SunMapUniform`, for this direction's map.
struct Frame {
    u: vec4<f32>,
    v: vec4<f32>,
    t: vec4<f32>,
    extent: vec4<f32>,
    flags: vec4<u32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> frame: Frame;
// `xyz`: toward the sky.
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> direction: vec4<f32>;
// `rgb`: what the sky brings in from that direction.
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var<uniform> color: vec4<f32>;
// `xy`: the gather image's size in pixels.
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<uniform> size: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var depth_map: texture_2d<f32>;

// As the sun map's lookup in `air_lit.wesl`; change one, change both.
const DEPTH_EPSILON: f32 = 0.01;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // The sample's pixel, column and row.
    @location(2) pixel: vec2<f32>,
}

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

@vertex
fn vertex(v: Vertex) -> Out {
    let ndc = (v.pixel + 0.5) / size.xy * 2.0 - 1.0;
    var out: Out;
    out.clip = vec4<f32>(ndc.x, -ndc.y, 0.5, 1.0);
    out.world = v.position;
    out.normal = v.normal;
    return out;
}

fn occluder(texel: vec2<i32>) -> f32 {
    let n = i32(frame.extent.z);
    if any(texel < vec2(0)) || any(texel >= vec2(n)) {
        return 0.0;
    }
    let encoded = textureLoad(depth_map, texel, 0);
    if encoded.r >= 1.0 {
        return 3.0e38;
    }
    return (encoded.r + encoded.g / 1024.0) * frame.extent.y;
}

@fragment
fn fragment(in: Out) -> @location(0) vec4<f32> {
    let facing = dot(in.normal, direction.xyz);
    if facing <= 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let texel = frame.extent.x / frame.extent.z;
    let q = in.world + in.normal * (0.5 * texel + 0.005);
    let at = vec2(dot(q, frame.u.xyz) + frame.u.w, frame.v.w - dot(q, frame.v.xyz)) / texel;
    let depth = frame.t.w - dot(q, frame.t.xyz);
    // Four texels blended, so a shadow's edge is not a step a texel wide.
    let corner = at - 0.5;
    let base = vec2<i32>(floor(corner));
    let f = fract(corner);
    let seen = vec4<f32>(
        select(0.0, 1.0, depth <= occluder(base) + DEPTH_EPSILON),
        select(0.0, 1.0, depth <= occluder(base + vec2(1, 0)) + DEPTH_EPSILON),
        select(0.0, 1.0, depth <= occluder(base + vec2(0, 1)) + DEPTH_EPSILON),
        select(0.0, 1.0, depth <= occluder(base + vec2(1, 1)) + DEPTH_EPSILON),
    );
    let visible = mix(mix(seen.x, seen.y, f.x), mix(seen.z, seen.w, f.x), f.y);
    return vec4<f32>(color.rgb * facing * visible, 1.0);
}
