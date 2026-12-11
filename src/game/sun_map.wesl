// The sun map's one material: each fragment's distance from the near plane along the sun's
// rays, as `common::sun_map::encode` writes it. The depth test keeps the nearest.

import bevy_pbr::render::forward_io::VertexOutput;

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> toward: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> range: vec4<f32>;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let depth = toward.w - dot(in.world_position.xyz, toward.xyz);
    let scaled = clamp(depth / range.x, 0.0, 0.999999) * 1024.0;
    return vec4<f32>(floor(scaled) / 1024.0, fract(scaled), 0.0, 1.0);
}
