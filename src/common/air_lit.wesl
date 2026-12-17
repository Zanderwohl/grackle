import grackle::common::skin::{skin_light, skin_rim, skin_pigment};
// `common::air_lit`'s material. Forward only, as every camera here is.

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_functions::{get_tag, get_world_from_local, get_local_from_world, mesh_normal_local_to_world},
    mesh_view_bindings::{globals, view},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, calculate_diffuse_color, calculate_tbn_mikktspace, main_pass_post_lighting_processing},
    pbr_types::{PbrInput, STANDARD_MATERIAL_FLAGS_UNLIT_BIT},
};
import grackle::common::varied::{varied, level_at};

const PI: f32 = 3.141592653589793;

struct Sun {
    // Unit, toward the sun; `w` is its illuminance.
    toward: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> sun: Sun;
// `x` is `common::camera_filter::CameraFilter::code`.
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var<uniform> view_filter: vec4<u32>;

// `x` is repeats per meter of the mesh's own space, 0 being no triplanar texture; `y` is 1 with a
// normal map; `z` holds each plane's quarter turns, two bits a plane in `plane`'s axis order.
// For burning bodies `w` is the upward speed of the noise in meters per second.
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var<uniform> triplanar: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var triplanar_color: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var triplanar_color_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var triplanar_metallic_roughness: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var triplanar_metallic_roughness_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var triplanar_normal: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var triplanar_normal_sampler: sampler;

@group(constants::MATERIAL_BIND_GROUP) @binding(117) var varied_color: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(118) var varied_metallic_roughness: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(119) var varied_normal: texture_2d_array<f32>;

// `tool::sun_bake::LightSheet::uniform`: texels each way, and 1 in `z` while there is a sheet.
@group(constants::MATERIAL_BIND_GROUP) @binding(120) var<uniform> light_sheet: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(121) var light_sheet_image: texture_2d<f32>;

// `common::sun_map::SunMapUniform`.
struct SunMap {
    u: vec4<f32>,
    v: vec4<f32>,
    t: vec4<f32>,
    extent: vec4<f32>,
    flags: vec4<u32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(109) var<uniform> sun_map: SunMap;
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var sun_depth: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var<uniform> fine_map: SunMap;
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var fine_depth: texture_2d<f32>;

// `common::air_lit::AirMapUniform`.
struct AirMap {
    origin: vec4<f32>,
    size: vec4<f32>,
    flags: vec4<u32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var<uniform> air_map: AirMap;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var air_light: texture_3d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var air_sampler: sampler;

// `common::air_lit::LIT_WHERE_IT_STANDS`.
const LIT_WHERE_IT_STANDS: u32 = 0x80000000u;
// `common::lightmap::LIGHTMAPPED` and `SHEET_TAG_BITS`.
const LIGHTMAPPED: u32 = 0x40000000u;
const SHEET_TAG_BITS: u32 = 15u;

const FILTER_LIGHT: u32 = 2u;

// Points in the blocker search and in the filter, on a sunflower, the same every frame.
const SEARCH_POINTS: u32 = 12u;
const FILTER_POINTS: u32 = 16u;
// Meters: how far the blocker search reaches at the most, and how much nearer the sun than the
// receiver an occluder must be to count. Nothing a lit surface faces is in the map, so this only
// has to cover a texel's rounding.
const FARTHEST_SEARCH: f32 = 0.6;
// The fine map's: the penumbra of a body 10 m above what it shades. A wider search over its 1.5 cm
// texels scatters the reads and costs frame time.
const FINE_FARTHEST_SEARCH: f32 = 0.2;
const DEPTH_EPSILON: f32 = 0.01;

// Meters from the near plane to the first occluder in a column; the far plane where there is
// none, and `outside` past the map's edge.
fn occluder(m: SunMap, depths: texture_2d<f32>, texel: vec2<i32>, outside: f32) -> f32 {
    let n = i32(m.extent.z);
    if any(texel < vec2(0)) || any(texel >= vec2(n)) {
        return outside;
    }
    let encoded = textureLoad(depths, texel, 0);
    if encoded.r >= 1.0 {
        return 3.0e38;
    }
    return (encoded.r + encoded.g / 1024.0) * m.extent.y;
}

// How much of a point at `depth` is lit, comparing against the four texels round `at` and
// blending the four answers, so an edge moves smoothly rather than a texel at a time.
fn lit_at(m: SunMap, depths: texture_2d<f32>, at: vec2<f32>, depth: f32, outside: f32) -> f32 {
    let corner = at - 0.5;
    let base = vec2<i32>(floor(corner));
    let f = fract(corner);
    let lit = vec4<f32>(
        select(0.0, 1.0, depth <= occluder(m, depths, base, outside) + DEPTH_EPSILON),
        select(0.0, 1.0, depth <= occluder(m, depths, base + vec2(1, 0), outside) + DEPTH_EPSILON),
        select(0.0, 1.0, depth <= occluder(m, depths, base + vec2(0, 1), outside) + DEPTH_EPSILON),
        select(0.0, 1.0, depth <= occluder(m, depths, base + vec2(1, 1), outside) + DEPTH_EPSILON),
    );
    return mix(mix(lit.x, lit.y, f.x), mix(lit.z, lit.w, f.x), f.y);
}

// sunflower(i, n) from sunlight.rs, evaluated in f32 once for each tap count.
const SEARCH_OFFSETS = array<vec2<f32>, SEARCH_POINTS>(
    vec2<f32>(0.20412415, 0.0),
    vec2<f32>(-0.26069918, 0.23882197),
    vec2<f32>(0.039903905, -0.45468783),
    vec2<f32>(0.32859495, 0.42859304),
    vec2<f32>(-0.60301155, -0.106663436),
    vec2<f32>(0.57122463, -0.3633673),
    vec2<f32>(-0.1910622, 0.7107474),
    vec2<f32>(-0.36438096, -0.70158863),
    vec2<f32>(0.7905574, 0.28870794),
    vec2<f32>(-0.8224417, 0.33949435),
    vec2<f32>(0.39646965, -0.84723777),
    vec2<f32>(0.29298627, 0.93407303),
);
const FILTER_OFFSETS = array<vec2<f32>, FILTER_POINTS>(
    vec2<f32>(0.17677669, 0.0),
    vec2<f32>(-0.22577213, 0.20682591),
    vec2<f32>(0.034557797, -0.3937712),
    vec2<f32>(0.2845716, 0.3711725),
    vec2<f32>(-0.5222233, -0.09237324),
    vec2<f32>(0.49469504, -0.31468529),
    vec2<f32>(-0.16546471, 0.6155253),
    vec2<f32>(-0.31556317, -0.6075936),
    vec2<f32>(0.6846428, 0.25002843),
    vec2<f32>(-0.71225536, 0.2940107),
    vec2<f32>(0.3433528, -0.7337294),
    vec2<f32>(0.25373355, 0.80893093),
    vec2<f32>(-0.7647476, -0.44318286),
    vec2<f32>(0.89713323, -0.1972358),
    vec2<f32>(-0.54750264, 0.7787753),
    vec2<f32>(-0.12649202, -0.976089),
);

// Meters from the map's top left corner, along its axes.
fn on_map(m: SunMap, q: vec3<f32>) -> vec2<f32> {
    return vec2(dot(q, m.u.xyz) + m.u.w, m.v.w - dot(q, m.v.xyz));
}

// 0 to 1: how much of the sun's disc `p` sees in map `m`.
fn visibility_in(m: SunMap, depths: texture_2d<f32>, p: vec3<f32>, normal: vec3<f32>, outside: f32, farthest: f32) -> f32 {
    let texel = m.extent.x / m.extent.z;
    let q = p + normal * (0.5 * texel + 0.005);
    let at = on_map(m, q) / texel;
    let depth = m.t.w - dot(q, m.t.xyz);
    let tan_radius = m.extent.w;

    let search = clamp(depth * tan_radius, texel, farthest) / texel;
    var blockers = 0.0;
    var found = 0.0;
    // The last tap is the point's own texel, so a thin blocker that falls between the others still
    // shades it.
    for (var i = 0u; i <= SEARCH_POINTS; i++) {
        var offset = vec2(0.0);
        if i < SEARCH_POINTS {
            offset = SEARCH_OFFSETS[i] * search;
        }
        let d = occluder(m, depths, vec2<i32>(floor(at + offset)), outside);
        if d + DEPTH_EPSILON < depth {
            blockers += d;
            found += 1.0;
        }
    }
    if found == 0.0 {
        return 1.0;
    }
    let penumbra = max((depth - blockers / found) * tan_radius / texel, 0.75);
    var lit = 0.0;
    for (var i = 0u; i < FILTER_POINTS; i++) {
        lit += lit_at(m, depths, at + FILTER_OFFSETS[i] * penumbra, depth, outside);
    }
    return lit / f32(FILTER_POINTS);
}

// `common::sun_map::FINE_REACH` and `FINE_FADE`.
const FINE_REACH: f32 = 10.0;
const FINE_FADE: f32 = 1.0;

// `common::sun_map::fine_weight`, measured from the camera drawing, and none where the search
// would reach past the fine map's edge.
fn fine_weight(p: vec3<f32>) -> f32 {
    if fine_map.flags.x == 0u {
        return 0.0;
    }
    let level = length((p - view.world_position).xz);
    let at = on_map(fine_map, p);
    let edge = min(min(at.x, at.y), min(fine_map.extent.x - at.x, fine_map.extent.x - at.y));
    let near = clamp((FINE_REACH - level) / FINE_FADE, 0.0, 1.0);
    return min(near, clamp((edge - FINE_FARTHEST_SEARCH) / FINE_FADE, 0.0, 1.0));
}

// 0 to 1: how much of the sun's disc `p` sees. `normal` is the surface's own, unbumped, pointing
// into the air. The fine map holds only things that move, so most points stop at its search.
fn sun_visibility(p: vec3<f32>, normal: vec3<f32>) -> f32 {
    if sun_map.flags.x == 0u {
        return 0.0;
    }
    let lit = visibility_in(sun_map, sun_depth, p, normal, 0.0, FARTHEST_SEARCH);
    let fine = fine_weight(p);
    if fine <= 0.0 || lit <= 0.0 {
        return lit;
    }
    return lit * mix(1.0, visibility_in(fine_map, fine_depth, p, normal, 3.0e38, FINE_FARTHEST_SEARCH), fine);
}

// Higher is a narrower blend between planes; at 4 a 45° edge still blends but a face square to an
// axis shows one plane alone.
const TRIPLANAR_SHARPNESS: f32 = 4.0;

// Each plane's coordinates, with the axes its image's x and y run along in the mesh's space.
// Opposite faces show mirror images; the normal below follows the image as shown, so bumps still
// light the right way.
struct Plane {
    uv: vec2<f32>,
    along_x: vec3<f32>,
    along_y: vec3<f32>,
}

fn plane(p: vec3<f32>, axis: u32) -> Plane {
    switch axis {
        case 0u: { return Plane(p.zy, vec3(0.0, 0.0, 1.0), vec3(0.0, 1.0, 0.0)); }
        case 1u: { return Plane(p.xz, vec3(1.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0)); }
        default: { return Plane(p.xy, vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0)); }
    }
}

// Turns the image a quarter at a time; the directions turn with it, so the bumps follow.
fn turned(at: Plane, quarters: u32) -> Plane {
    var out = at;
    for (var i = 0u; i < quarters; i++) {
        out = Plane(vec2(-out.uv.y, out.uv.x), -out.along_y, out.along_x);
    }
    return out;
}

fn lay_on_triplanar(pbr_input: ptr<function, PbrInput>, in: VertexOutput) {
    let world_from_local = get_world_from_local(in.instance_index);
    let local = (get_local_from_world(in.instance_index) * in.world_position).xyz * triplanar.x;
    // A normal goes to local space by the transpose of world_from_local, not its inverse.
    let to_local = transpose(mat3x3<f32>(world_from_local[0].xyz, world_from_local[1].xyz, world_from_local[2].xyz));
    let n = normalize(to_local * (*pbr_input).world_normal);
    var weights = pow(abs(n), vec3(TRIPLANAR_SHARPNESS));
    weights /= weights.x + weights.y + weights.z;

    var color = vec4<f32>(0.0);
    var metallic_roughness = vec4<f32>(0.0);
    var bumped = vec3<f32>(0.0);
    for (var axis = 0u; axis < 3u; axis++) {
        let at = turned(plane(local, axis), (u32(triplanar.z) >> (2u * axis)) & 3u);
        let w = weights[axis];
        color += w * textureSampleBias(triplanar_color, triplanar_color_sampler, at.uv, view.mip_bias);
        metallic_roughness += w * textureSampleBias(
            triplanar_metallic_roughness, triplanar_metallic_roughness_sampler, at.uv, view.mip_bias);
        // Added to the surface normal (UDN), which keeps each plane's bump on the face it lands on.
        var tangent = textureSampleBias(triplanar_normal, triplanar_normal_sampler, at.uv, view.mip_bias).rgb * 2.0 - 1.0;
        tangent *= triplanar.y;
        bumped += w * normalize(n + tangent.x * at.along_x + tangent.y * at.along_y);
    }
    (*pbr_input).material.base_color *= color;
    // In place of the base's, which are the surface's own finish until the maps arrive.
    (*pbr_input).material.perceptual_roughness = metallic_roughness.g;
    (*pbr_input).material.metallic = metallic_roughness.b;
    (*pbr_input).N = normalize(mesh_normal_local_to_world(normalize(bumped), in.instance_index));
}

// Blends the bakes at the levels either side of each parameter's value: two for one parameter,
// four for two.
@if(VERTEX_UVS_A)
fn lay_on_varied(pbr_input: ptr<function, PbrInput>, in: VertexOutput) {
    let first = level_at(0u, in.world_position.xyz);
    var second = vec2<f32>(0.0);
    if varied.shape.x > 1u {
        second = level_at(1u, in.world_position.xyz);
    }
    var color = vec4<f32>(0.0);
    var metallic_roughness = vec4<f32>(0.0);
    var tangent = vec3<f32>(0.0);
    for (var corner = 0u; corner < 2u * varied.shape.x; corner++) {
        let up = vec2<f32>(f32(corner & 1u), f32(corner >> 1u));
        let layer = i32(first.x + up.x + (second.x + up.y) * f32(varied.shape.y));
        let shares = mix(1.0 - vec2(first.y, second.y), vec2(first.y, second.y), up);
        let w = shares.x * shares.y;
        color += w * textureSampleBias(varied_color, triplanar_color_sampler, in.uv, layer, view.mip_bias);
        metallic_roughness += w * textureSampleBias(
            varied_metallic_roughness, triplanar_color_sampler, in.uv, layer, view.mip_bias);
        tangent += w * (textureSampleBias(varied_normal, triplanar_color_sampler, in.uv, layer, view.mip_bias).rgb * 2.0 - 1.0);
    }
    (*pbr_input).material.base_color *= color;
    (*pbr_input).material.perceptual_roughness *= metallic_roughness.g;
    (*pbr_input).material.metallic *= metallic_roughness.b;
    @if(VERTEX_TANGENTS) {
        // `library::FLIP_NORMAL_MAP_Y`: texture-graph's green points down the image.
        let axes = calculate_tbn_mikktspace(in.world_normal, in.world_tangent);
        (*pbr_input).N = normalize(tangent.x * axes[0] - tangent.y * axes[1] + tangent.z * axes[2]);
    }
}

// The air's light at `p` as a multiple of the global ambient: trilinear over the grid, divided by
// the weight, so a sample inside a wall adds nothing. Untagged, or with no grid, the ambient is
// left alone.
fn ambient_scale(tag: u32, p: vec3<f32>) -> vec3<f32> {
    if (tag & LIT_WHERE_IT_STANDS) == 0u || air_map.flags.x == 0u {
        return vec3<f32>(1.0);
    }
    let uvw = (p / air_map.origin.w - air_map.origin.xyz) / air_map.size.xyz;
    let sampled = textureSampleLevel(air_light, air_sampler, uvw, 0.0);
    if sampled.w < 0.001 {
        return vec3<f32>(1.0);
    }
    return sampled.rgb / sampled.w / air_map.size.w;
}

// The light a lightmapped mesh's `UV_1` reads off the sheet: its atlas's corner is in the tag, and
// `UV_1` is in texels from that corner. Black where there is no sheet or no lightmap.
fn sheet_light(tag: u32, in: VertexOutput) -> vec3<f32> {
    var light = vec3<f32>(0.0);
    @if(VERTEX_UVS_B) {
        let mask = (1u << SHEET_TAG_BITS) - 1u;
        let corner = vec2<f32>(f32(tag & mask), f32((tag >> SHEET_TAG_BITS) & mask));
        light = textureSampleLevel(light_sheet_image, air_sampler, (corner + in.uv_b) / light_sheet.xy, 0.0).rgb;
    }
    return light;
}

// Both projections rise together. World coordinates keep the glow continuous
// across joints, including on models without UVs. The two slopes give depth
// to the pattern even when one plane is edge-on.
fn burning_intensity(p: vec3<f32>) -> f32 {
    let y = p.y - globals.time * triplanar.w;
    let across = p.x + p.z;
    let coarse = vec2<f32>(across * 0.93, y);
    let fine = vec2<f32>((p.z - p.x) * 1.2 + y * 0.5, y * 1.5 + across * 0.61 + 0.37);
    let a = textureSample(triplanar_color, triplanar_color_sampler, coarse).r;
    let b = textureSample(triplanar_color, triplanar_color_sampler, fine).r;
    return 0.08 + 1.84 * smoothstep(0.33, 0.67, (a + b) * 0.5);
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    if triplanar.x > 0.0 {
        lay_on_triplanar(&pbr_input, in);
    } else if triplanar.w > 0.0 {
        let glow = pbr_input.material.emissive;
        pbr_input.material.emissive = vec4<f32>(glow.rgb * burning_intensity(in.world_position.xyz), glow.a);
    }
    @if(VERTEX_UVS_A) {
        if varied.shape.x > 0u {
            lay_on_varied(&pbr_input, in);
        }
    }
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color,
    );
    if view_filter.x == FILTER_LIGHT {
        pbr_input.material.base_color = vec4<f32>(1.0, 1.0, 1.0, pbr_input.material.base_color.a);
    }
    let tag = get_tag(in.instance_index);
    // Bevy scales its ambient term by the diffuse occlusion, so this rescales it in place.
    pbr_input.diffuse_occlusion *= ambient_scale(tag, in.world_position.xyz);
    // A lightmap stands in for the ambient, as Bevy's own does with the ambient set not to reach
    // lightmapped meshes.
    let lightmapped = (tag & LIGHTMAPPED) != 0u && light_sheet.z > 0.0;
    if lightmapped {
        pbr_input.diffuse_occlusion = vec3<f32>(0.0);
    }

    let skin = view_filter.y != 0u && view_filter.x != FILTER_LIGHT;
    var skin_sun = vec3<f32>(0.0);
    if skin {
        // View-space rim follows the camera. Keep room lighting and emissive in PBR.
        let n = (view.view_from_world * vec4<f32>(pbr_input.N, 0.0)).xyz;
        let eye = (view.view_from_world * vec4<f32>(pbr_input.V, 0.0)).xyz;
        let rim = skin_rim(n, eye);
        let color = pbr_input.material.base_color;
        var pigment = skin_pigment(color.rgb);
        @if(VERTEX_UVS_A) {
            // Hand UVs follow the last finger bone. A softly rounded nail
            // bed takes some of its color from the surrounding skin.
            if in.uv.y < 0.0 {
                let q = abs(vec2<f32>(in.uv.x / 0.93, (in.uv.y + 0.55) / 0.33)) - vec2<f32>(0.45);
                let nail = 1.0 - smoothstep(0.45, 0.64, length(max(q, vec2<f32>(0.0))));
                let light_skin = smoothstep(0.24, 0.72, pigment.r);
                let bed = mix(vec3<f32>(0.90, 0.46, 0.42), vec3<f32>(0.68, 0.235, 0.265), light_skin);
                pigment = mix(pigment, bed, mix(0.37, 0.53, light_skin) * nail);
            }
        }
        if (tag & LIT_WHERE_IT_STANDS) != 0u && sun_map.flags.x != 0u && sun.toward.w > 0.0 {
            let key_dir = (view.view_from_world * vec4<f32>(sun.toward.xyz, 0.0)).xyz;
            let seen = sun_visibility(in.world_position.xyz, normalize(in.world_normal));
            let direct = skin_light(pigment, n, eye, key_dir, dot(n, key_dir), rim, seen,
                vec3<f32>(0.0), 1.0, 0.0);
            skin_sun = direct * (sun.toward.w * view.exposure / PI);
        } else {
            // Without a sun map, shape the diffuse color with the studio key.
            let studio = normalize(vec3<f32>(-0.55, 0.76, 0.48));
            pigment = skin_light(pigment, n, eye, studio, dot(n, studio), rim, 1.0,
                vec3<f32>(0.31, 0.225, 0.255), 1.0, 0.0);
        }
        pbr_input.material.base_color = vec4<f32>(pigment, color.a);
    }
    var out: FragmentOutput;
    if (pbr_input.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = apply_pbr_lighting(pbr_input);
        if lightmapped {
            let diffuse_color = calculate_diffuse_color(
                pbr_input.material.base_color.rgb,
                pbr_input.material.metallic,
                pbr_input.material.specular_transmission,
                pbr_input.material.diffuse_transmission,
            );
            out.color += vec4<f32>(sheet_light(tag, in) * diffuse_color * view.exposure, 0.0);
        }
        let n_dot_l = max(dot(pbr_input.N, sun.toward.xyz), 0.0);
        if skin {
            out.color += vec4<f32>(skin_sun, 0.0);
        } else if (sun_map.flags.y == 1u || (tag & LIT_WHERE_IT_STANDS) != 0u) && n_dot_l > 0.0 {
            // Lambertian, as Bevy's diffuse is. Not scaled by (1 - metallic): with no specular term
            // that would leave metal unlit in the sun.
            let diffuse = pbr_input.material.base_color.rgb;
            let seen = sun_visibility(in.world_position.xyz, normalize(in.world_normal));
            out.color += vec4<f32>(diffuse / PI * sun.toward.w * n_dot_l * seen * view.exposure, 0.0);
        }
    } else {
        out.color = pbr_input.material.base_color;
    }
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}
