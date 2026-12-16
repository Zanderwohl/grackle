// Each invocation owns one cubemap texel. Only the face rendered this
// frame gets new endpoints. All six faces advance one step.
struct History {
    previous: vec4f,
    latest: vec4f,
}

@group(0) @binding(0) var capture: texture_2d<f32>;
@group(0) @binding(1) var result: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(2) var<storage, read_write> history: array<History>;
@group(0) @binding(3) var<uniform> face: u32;

@compute @workgroup_size(8, 8)
fn blend(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(result);
    let index = (id.z * size.y + id.y) * size.x + id.x;
    var pair = history[index];
    if id.z == face {
        let fresh = vec4f(textureLoad(capture, id.xy, 0).rgb, 1.0);
        // Cleared history has zero alpha. Seed both endpoints on first use.
        pair.previous = select(fresh, pair.latest, pair.latest.a > 0.0);
        pair.latest = fresh;
        history[index] = pair;
    }
    let step = (face + 6u - id.z) % 6u + 1u;
    textureStore(result, id.xy, id.z, mix(pair.previous, pair.latest, f32(step) / 6.0));
}
