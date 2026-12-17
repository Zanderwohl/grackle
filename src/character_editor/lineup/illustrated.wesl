import bevy_pbr::render::{
    forward_io::{Vertex, decompress_vertex},
    mesh_functions,
    mesh_view_bindings::{view, lights},
    mesh_view_types,
    shadows::fetch_directional_shadow,
    view_transformations::position_world_to_clip,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> base: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> head: vec4<f32>;

struct PaintedVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) local: vec4<f32>,
    @location(2) eye: vec3<f32>,
    @location(3) world: vec4<f32>,
}

@vertex
fn vertex(input: Vertex) -> PaintedVertex {
    let index = input.instance_index;
    let v = decompress_vertex(input, index);
    let world = mesh_functions::mesh_position_local_to_world(
        mesh_functions::get_world_from_local(index), vec4<f32>(v.position, 1.0));
    let n = mesh_functions::mesh_normal_local_to_world(v.normal, index);
    var out: PaintedVertex;
    out.world = world;
    out.normal = (view.view_from_world * vec4<f32>(n, 0.0)).xyz;
    out.eye = (view.view_from_world * vec4<f32>(view.world_position - world.xyz, 0.0)).xyz;
    out.local = vec4<f32>(v.position, v.normal.y);
    out.clip = position_world_to_clip(world.xyz);
    if head.w > 0.5 {
        // Expand in pixels. Reverse Z puts the outline behind the entire cast.
        let width = clamp(view.viewport.w * 0.005, 1.6, 5.0);
        let shift = out.normal.xy * (2.0 * width * out.clip.w) / view.viewport.zw;
        out.clip = vec4<f32>(out.clip.xy + shift, 0.00001 * out.clip.w, out.clip.w);
    }
    return out;
}

// Approximate scattering with a broader diffuse lobe for red light.
// Work in linear RGB and tint the incoming light so the shadows keep
// the character's own skin tone.
fn skin_light(v: PaintedVertex, n: vec3<f32>, eye: vec3<f32>, sun: vec3<f32>, key: f32, rim: f32, visibility: f32) -> vec3<f32> {
    let wrap = vec3<f32>(0.51, 0.28, 0.22);
    let diffuse = max((vec3<f32>(key) + wrap) / (1.0 + wrap), vec3<f32>(0.0));
    let bounce = vec3<f32>(0.31, 0.225, 0.255);
    let direct = diffuse * vec3<f32>(0.98, 0.91, 0.85);
    var pigment = base.rgb * vec3<f32>(1.02, 0.95, 0.94);
    var exposure = 1.0;
    var ear = 0.0;
    if head.y > 0.0 {
        // Local +Z faces forward. The same mask follows the head through a turn.
        let p = v.local.xyz / head.xyz;
        let x = abs(p.x);
        let front = smoothstep(0.16, 0.36, p.z);
        let cheek = (vec2<f32>(x, p.y) - vec2<f32>(-head.w, 0.35)) / vec2<f32>(0.174, 0.125);
        let blush = exp(-1.5 * dot(cheek, cheek)) * front;
        let nose = smoothstep(0.45, 0.54, p.z) * (1.0 - smoothstep(0.03, 0.12, abs(p.y - 0.36)));
        // Only color the slopes of the lip rolls. A flat jaw with no
        // modeled mouth should not acquire a painted stripe.
        let roll = smoothstep(0.08, 0.42, abs(v.local.w));
        let lip = roll * (1.0 - smoothstep(0.006, 0.047, abs(p.y - 0.211))) *
            (1.0 - smoothstep(0.08, 0.18, x)) * smoothstep(0.42, 0.46, p.z);
        ear = smoothstep(-head.w * 1.32, -head.w * 1.54, x) *
            (1.0 - smoothstep(0.06, 0.16, abs(p.y - 0.46)));
        let flush = min(1.0, blush * 0.78 + nose * 0.46 + ear * 0.86 + lip);
        pigment *= mix(vec3<f32>(1.0), vec3<f32>(1.07, 0.63, 0.78), flush);
        // The jaw shades the upper throat. Leave the projecting chin alone.
        let throat = (1.0 - smoothstep(0.22, 0.38, p.z)) * smoothstep(-0.16, 0.18, p.z);
        exposure -= 0.42 * throat * (1.0 - smoothstep(0.02, 0.24, p.y));
    }
    let half_dir = normalize(eye + sun);
    let sheen = pow(max(0.0, dot(n, half_dir)), 12.0) * smoothstep(0.0, 0.55, key);
    // Broad sky reflection gives the lit planes a little separation
    // even where the skin reflects little diffuse light.
    let sky = smoothstep(0.05, 0.95, key);
    let reflected = vec3<f32>(0.041, 0.031, 0.025) * sheen +
        vec3<f32>(0.02, 0.016, 0.013) * sky;
    let back = rim * (vec3<f32>(0.32, 0.16, 0.095) + pigment * 0.29);
    let transmission = ear * (1.0 - diffuse.g) * vec3<f32>(0.064, 0.014, 0.008);
    // Preserve warm scattered light in the penumbra.
    let sunlit = mix(vec3<f32>(0.24, 0.12, 0.09), vec3<f32>(1.0), visibility);
    return exposure * (pigment * (bounce + direct * sunlit) + reflected * visibility) + back + transmission;
}

@fragment
fn fragment(v: PaintedVertex) -> @location(0) vec4<f32> {
    if head.w > 0.5 { return vec4<f32>(0.018, 0.009, 0.014, 1.0); }
    let n = normalize(v.normal);
    let eye = normalize(v.eye);
    var sun = normalize(vec3<f32>(-0.55, 0.76, 0.48));
    var visibility = 1.0;
    for (var i = 0u; i < lights.n_directional_lights; i++) {
        let light = &lights.directional_lights[i];
        if (((*light).flags & mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u) {
            sun = (view.view_from_world * vec4<f32>((*light).direction_to_light, 0.0)).xyz;
            let normal = (view.world_from_view * vec4<f32>(n, 0.0)).xyz;
            visibility = saturate(fetch_directional_shadow(i, v.world, normal, -v.eye.z, v.clip.xy));
            break;
        }
    }
    let key = dot(n, sun);
    let edge = 1.0 - smoothstep(0.20, 0.62, abs(dot(n, eye)));
    let rim = edge * smoothstep(-0.06, 0.83, dot(n, vec3<f32>(0.86, 0.50, 0.0)));
    if head.w < 0.0 {
        return vec4<f32>(skin_light(v, n, eye, sun, key, rim, visibility), 1.0);
    }
    let light = smoothstep(-0.13, 0.08, key);
    let high = smoothstep(0.68, 0.86, key);
    let shade = mix(vec3<f32>(0.50, 0.43, 0.50), vec3<f32>(0.97, 0.92, 0.88), light);
    // Occlude only the key. Multiplying the unlit side again crushes dark hair.
    let fill = mix(0.84, 0.54, smoothstep(0.04, 0.23, max(base.r, max(base.g, base.b))));
    let sunlit = mix(1.0, mix(fill, 1.0, visibility), light);
    let lit = (base.rgb * (shade + high * 0.21) + high * vec3<f32>(0.032, 0.016, 0.009)) * sunlit
        + vec3<f32>(1.0, 0.73, 0.41) * rim * 0.74;
    return vec4<f32>(max(lit, base.rgb * vec3<f32>(0.46, 0.4, 0.42)), 1.0);
}
