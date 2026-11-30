// `game::camera_filter`'s pass over the play camera's picture, after its tonemapping.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

// Match `common::camera_filter::CameraFilter::code`.
const FILTER_MONOCHROME: u32 = 1u;
const FILTER_NORMAL: u32 = 3u;
const FILTER_LIGHTNESS: u32 = 4u;

@group(0) @binding(0) var screen: texture_2d<f32>;
@group(0) @binding(1) var screen_sampler: sampler;
@group(0) @binding(2) var<uniform> view_filter: vec4<u32>;
// Bevy's normal prepass: world normals as `n * 0.5 + 0.5`, alpha 0 where nothing was drawn.
@if(MULTISAMPLED) @group(0) @binding(3) var normals: texture_multisampled_2d<f32>;
@if(!MULTISAMPLED) @group(0) @binding(3) var normals: texture_2d<f32>;

// The swapchain is sRGB, so a linear value written here is encoded on the way out.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// Björn Ottosson's OKLab lightness of a linear sRGB color.
fn oklab_lightness(c: vec3<f32>) -> f32 {
    let lms = vec3<f32>(
        dot(c, vec3<f32>(0.4122214708, 0.5363325363, 0.0514459929)),
        dot(c, vec3<f32>(0.2119034982, 0.6806995451, 0.1073969566)),
        dot(c, vec3<f32>(0.0883024619, 0.2817188376, 0.6299787005)),
    );
    // Negative LMS has no real cube root; it comes only from colors outside sRGB.
    let root = pow(max(lms, vec3<f32>(0.0)), vec3<f32>(1.0 / 3.0));
    return dot(root, vec3<f32>(0.2104542553, 0.7936177850, -0.0040720468));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureSample(screen, screen_sampler, in.uv);
    if view_filter.x == FILTER_NORMAL {
        let encoded = textureLoad(normals, vec2<i32>(in.position.xy), 0);
        if encoded.a == 0.0 {
            return vec4<f32>(0.0, 0.0, 0.0, 1.0);
        }
        let n = normalize(encoded.xyz * 2.0 - 1.0);
        let shown = round(abs(n) * 255.0) / 255.0;
        return vec4<f32>(srgb_to_linear(shown), 1.0);
    }
    if view_filter.x == FILTER_MONOCHROME {
        let luminance = dot(color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        return vec4<f32>(vec3<f32>(luminance), color.a);
    }
    if view_filter.x == FILTER_LIGHTNESS {
        // A gray's LMS are all its linear value, and the lightness row sums to one, so the gray
        // whose lightness is L has linear value L³.
        let lightness = oklab_lightness(color.rgb);
        return vec4<f32>(vec3<f32>(lightness * lightness * lightness), color.a);
    }
    return color;
}
