import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::view};

// Meters from the eye to the middle color.
const HALFWAY: f32 = 15.0;

const STOPS: u32 = 5u;

// Offsets the play camera's tonemapping, which makes thin lines too dark to read.
const BRIGHTNESS: f32 = 3.0;

// Linear, near to far: #fff6c8, #ffb52e, #f0426b, #7a3fe0, #23307a.
fn stop(i: u32) -> vec3<f32> {
    switch i {
        case 0u: { return vec3<f32>(1.0000, 0.9216, 0.5776); }
        case 1u: { return vec3<f32>(1.0000, 0.4621, 0.0273); }
        case 2u: { return vec3<f32>(0.8714, 0.0545, 0.1470); }
        case 3u: { return vec3<f32>(0.1946, 0.0497, 0.7454); }
        default: { return vec3<f32>(0.0168, 0.0296, 0.1946); }
    }
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let distance = length(in.world_position.xyz - view.world_position);
    let along = distance / (distance + HALFWAY) * f32(STOPS - 1u);
    let i = min(u32(along), STOPS - 2u);
    return vec4<f32>(mix(stop(i), stop(i + 1u), along - f32(i)) * BRIGHTNESS, 1.0);
}
