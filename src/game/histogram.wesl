// `game::histogram`'s count of the measured view. Each workgroup counts into its own bins, then
// adds them to the shared ones once.

// Match `game::histogram`.
const BINS: u32 = 256u;
const CHANNELS: u32 = 4u;
const GROUP: u32 = 16u;
// A thread counts BLOCK × BLOCK samples, GROUP samples apart, so neighboring threads read
// neighboring texels.
const BLOCK: u32 = 4u;
// Every STRIDE-th pixel each way is a sample.
const STRIDE: u32 = 2u;

@group(0) @binding(0) var screen: texture_2d<f32>;
// xy the viewport's corner and zw its size, in texels of `screen`.
@group(0) @binding(1) var<uniform> viewport: vec4<u32>;
// Luminance, red, green, blue, BINS each.
@group(0) @binding(2) var<storage, read_write> counts: array<atomic<u32>, 1024>;

var<workgroup> group_counts: array<atomic<u32>, 1024>;

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

fn bin(linear: f32) -> u32 {
    return u32(linear_to_srgb(clamp(linear, 0.0, 1.0)) * f32(BINS - 1u) + 0.5);
}

@compute @workgroup_size(16, 16, 1)
fn count(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_id) local: vec3<u32>,
    @builtin(local_invocation_index) index: u32,
) {
    for (var i = index; i < BINS * CHANNELS; i += GROUP * GROUP) {
        atomicStore(&group_counts[i], 0u);
    }
    workgroupBarrier();

    let corner = group.xy * (GROUP * BLOCK) + local.xy;
    for (var y = 0u; y < BLOCK; y++) {
        for (var x = 0u; x < BLOCK; x++) {
            let offset = (corner + vec2<u32>(x, y) * GROUP) * STRIDE;
            if any(offset >= viewport.zw) || any(viewport.xy + offset >= textureDimensions(screen)) {
                continue;
            }
            // The view's texture is linear: the swapchain encodes it on the way out.
            let rgb = clamp(textureLoad(screen, viewport.xy + offset, 0).rgb, vec3(0.0), vec3(1.0));
            let luminance = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            atomicAdd(&group_counts[bin(luminance)], 1u);
            atomicAdd(&group_counts[BINS + bin(rgb.r)], 1u);
            atomicAdd(&group_counts[2u * BINS + bin(rgb.g)], 1u);
            atomicAdd(&group_counts[3u * BINS + bin(rgb.b)], 1u);
        }
    }
    workgroupBarrier();

    for (var i = index; i < BINS * CHANNELS; i += GROUP * GROUP) {
        let n = atomicLoad(&group_counts[i]);
        if n != 0u {
            atomicAdd(&counts[i], n);
        }
    }
}
