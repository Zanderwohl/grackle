// `common::air_lit`'s material. Forward only, as every camera here is.

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_functions::{get_tag, get_world_from_local, get_local_from_world, mesh_normal_local_to_world},
    mesh_view_bindings::view,
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::{PbrInput, STANDARD_MATERIAL_FLAGS_UNLIT_BIT},
};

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
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var<uniform> triplanar: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var triplanar_color: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var triplanar_color_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var triplanar_metallic_roughness: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var triplanar_metallic_roughness_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var triplanar_normal: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var triplanar_normal_sampler: sampler;

const FILTER_LIGHT: u32 = 2u;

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

// Decodes `common::air_light::pack`: the exponent is biased by 64, plus 8 for the mantissa's bits.
// No tag reads 0, which leaves the ambient alone.
fn ambient_scale(tag: u32) -> vec3<f32> {
    if tag == 0u {
        return vec3<f32>(1.0);
    }
    let exponent = f32((tag >> 24u) & 0x7fu) - 72.0;
    let mantissa = vec3<f32>(f32(tag & 0xffu), f32((tag >> 8u) & 0xffu), f32((tag >> 16u) & 0xffu));
    return mantissa * exp2(exponent);
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    if triplanar.x > 0.0 {
        lay_on_triplanar(&pbr_input, in);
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
    pbr_input.diffuse_occlusion *= ambient_scale(tag);

    var out: FragmentOutput;
    if (pbr_input.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = apply_pbr_lighting(pbr_input);
        if (tag >> 31u) == 1u {
            // Lambertian, as Bevy's diffuse is. Not scaled by (1 - metallic): with no specular term
            // that would leave metal unlit in the sun.
            let diffuse = pbr_input.material.base_color.rgb;
            let n_dot_l = max(dot(pbr_input.N, sun.toward.xyz), 0.0);
            out.color += vec4<f32>(diffuse / PI * sun.toward.w * n_dot_l * view.exposure, 0.0);
        }
    } else {
        out.color = pbr_input.material.base_color;
    }
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}
