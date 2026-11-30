// `common::air_lit`'s material. Forward only, as every camera here is.

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_functions::get_tag,
    mesh_view_bindings::view,
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT,
};

const PI: f32 = 3.141592653589793;

struct Sun {
    // Unit, toward the sun; `w` is its illuminance.
    toward: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> sun: Sun;
// `x` is `common::camera_filter::CameraFilter::code`.
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var<uniform> view_filter: vec4<u32>;

const FILTER_LIGHT: u32 = 2u;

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
