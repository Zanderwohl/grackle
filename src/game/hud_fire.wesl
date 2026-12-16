// All nodes in this material's pool are unclipped quads. Each contributes
// two triangles. The pool is drawn together, so node order doesn't matter.
struct Flame {
    // Center and size in fractions of the viewport.
    rect: vec4<f32>,
    // Unit direction, intensity, frame.
    look: vec4<f32>,
}

struct Fire {
    flames: array<Flame, 128>,
    grid: vec2<f32>,
}

@group(1) @binding(0) var<uniform> fire: Fire;
@group(1) @binding(1) var sheet: texture_2d<f32>;
@group(1) @binding(2) var sheet_sampler: sampler;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) intensity: f32,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32, @location(1) uv: vec2<f32>) -> Out {
    let flame = fire.flames[index / 6u];
    let axis = flame.look.xy;
    let rotation = mat2x2<f32>(axis, vec2<f32>(-axis.y, axis.x));
    let pos = flame.rect.xy + rotation * (uv - 0.5) * flame.rect.zw;
    let grid = fire.grid;
    let frame = u32(flame.look.w);
    let tile = vec2<f32>(f32(frame % u32(grid.x)), f32(frame / u32(grid.x)));
    var out: Out;
    out.position = vec4<f32>(pos * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = (tile + uv) / grid;
    out.intensity = flame.look.z;
    return out;
}

@fragment
fn fragment(in: Out) -> @location(0) vec4<f32> {
    let color = textureSample(sheet, sheet_sampler, in.uv);
    return vec4<f32>(color.rgb, color.a * in.intensity);
}
