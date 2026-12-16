// A wall drawn as the sky behind it: the color is a function of the direction from the eye
// alone, so it sits at infinite distance and turns with the view. See `common::sky`, whose
// `color_at` this mirrors.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
};

import grackle::common::atmosphere::{SkyGradient, sky_rgb};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> sky: SkyGradient;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    // An orthographic view looks one way everywhere; from the eye to the fragment would fan out.
    var direction = normalize(in.world_position.xyz - view.world_position);
    if view.clip_from_view[3].w == 1.0 {
        direction = normalize(-view.world_from_view[2].xyz);
    }
    return vec4<f32>(sky_rgb(sky, direction.y), 1.0);
}
