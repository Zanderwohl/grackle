// The stack machine for `common::varied`'s expressions. A Bool is 1 or 0.

struct Varied {
    // `x`: how many parameters vary; `y`: levels baked of each.
    shape: vec4<u32>,
    // Per parameter: its range in `x` and `y`, its default in `z`.
    ranges: array<vec4<f32>, 2>,
    lengths: vec4<u32>,
    // An op and its operand in `xy`, the next in `zw`.
    code: array<vec4<u32>, 64>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var<uniform> varied: Varied;

// `common::varied`'s `MOST_OPS` and `STACK`.
const MOST_OPS: u32 = 64u;
const STACK: u32 = 16u;

// Stands for a result with no value. Not a NaN, which a shader compiler may assume never happens.
const NOTHING: f32 = 1.0e38;
// Past this a result is no value: an overflow, or arithmetic on NOTHING.
const LARGEST: f32 = 1.0e30;

const RADIANS: f32 = 0.017453292519943295;

fn divided(a: f32, b: f32) -> f32 {
    if b == 0.0 {
        return NOTHING;
    }
    return a / b;
}

// WGSL's own has no value for a negative base.
fn power(a: f32, b: f32) -> f32 {
    if b == 0.0 {
        return 1.0;
    }
    if a == 0.0 {
        return select(NOTHING, 0.0, b > 0.0);
    }
    let size = pow(abs(a), b);
    if a > 0.0 {
        return size;
    }
    if b != floor(b) {
        return NOTHING;
    }
    return select(size, -size, b - 2.0 * floor(b / 2.0) == 1.0);
}

// Within half a turn, where `sin` and `cos` are accurate.
fn turned_back(degrees: f32) -> f32 {
    return degrees - 360.0 * floor(degrees / 360.0 + 0.5);
}

fn logarithm(x: f32) -> f32 {
    if x <= 0.0 {
        return NOTHING;
    }
    return log(x);
}

fn one(op: u32, x: f32) -> f32 {
    switch op {
        case 2u: { return -x; }
        case 3u: { return 1.0 - x; }
        case 20u: { return abs(x); }
        case 21u: { return sign(x); }
        case 22u: { return floor(x); }
        case 23u: { return ceil(x); }
        case 24u: { return sign(x) * floor(abs(x) + 0.5); }
        case 25u: { return trunc(x); }
        case 26u: { return x - floor(x); }
        case 27u: {
            if x < 0.0 {
                return NOTHING;
            }
            return sqrt(x);
        }
        case 28u: { return sign(x) * power(abs(x), 1.0 / 3.0); }
        case 29u: { return exp(x); }
        case 30u: { return logarithm(x); }
        case 31u: { return logarithm(x) / 0.6931471805599453; }
        case 32u: { return logarithm(x) / 2.302585092994046; }
        case 33u: { return sin(x); }
        case 34u: { return cos(x); }
        case 35u: { return divided(sin(x), cos(x)); }
        case 36u: { return sin(turned_back(x) * RADIANS); }
        case 37u: { return cos(turned_back(x) * RADIANS); }
        case 38u: { return divided(sin(turned_back(x) * RADIANS), cos(turned_back(x) * RADIANS)); }
        case 39u: {
            if abs(x) > 1.0 {
                return NOTHING;
            }
            return asin(x);
        }
        case 40u: {
            if abs(x) > 1.0 {
                return NOTHING;
            }
            return acos(x);
        }
        case 41u: { return atan(x); }
        case 42u: { return x * RADIANS; }
        default: { return x / RADIANS; }
    }
}

fn two(op: u32, a: f32, b: f32) -> f32 {
    switch op {
        case 4u: { return a + b; }
        case 5u: { return a - b; }
        case 6u: { return a * b; }
        case 7u: { return divided(a, b); }
        case 8u: {
            if b == 0.0 {
                return NOTHING;
            }
            return a - b * trunc(a / b);
        }
        case 9u: { return power(a, b); }
        case 10u: { return select(0.0, 1.0, a == b); }
        case 11u: { return select(0.0, 1.0, a != b); }
        case 12u: { return select(0.0, 1.0, a < b); }
        case 13u: { return select(0.0, 1.0, a <= b); }
        case 14u: { return select(0.0, 1.0, a > b); }
        case 15u: { return select(0.0, 1.0, a >= b); }
        case 16u: { return min(a, b); }
        case 17u: { return max(a, b); }
        case 44u: {
            // Metal's is wrong for a `b` of negative zero.
            if b == 0.0 {
                return sign(a) * 90.0 * RADIANS;
            }
            return atan2(a, b);
        }
        case 45u: { return length(vec2(a, b)); }
        case 46u: { return select(0.0, 1.0, b >= a); }
        case 47u: { return min(a, b); }
        default: { return max(a, b); }
    }
}

fn three(op: u32, a: f32, b: f32, c: f32) -> f32 {
    switch op {
        case 18u: { return select(c, b, a != 0.0); }
        case 49u: { return max(b, min(a, c)); }
        case 50u: { return a + (b - a) * c; }
        case 51u: { return divided(c - a, b - a); }
        default: {
            let s = clamp(divided(c - a, b - a), 0.0, 1.0);
            return s * s * (3.0 - 2.0 * s);
        }
    }
}

// The parameter at `place`, at the world position `p`, clamped to its range.
fn value_at(place: u32, p: vec3<f32>) -> f32 {
    var stack: array<f32, STACK>;
    var depth = 0u;
    for (var i = 0u; i < varied.lengths[place]; i++) {
        let at = place * MOST_OPS + i;
        let pair = varied.code[at / 2u];
        let op = select(pair.xy, pair.zw, at % 2u == 1u);
        if op.x == 0u {
            stack[depth] = bitcast<f32>(op.y);
            depth += 1u;
        } else if op.x == 1u {
            stack[depth] = p[op.y];
            depth += 1u;
        } else if op.x == 47u || op.x == 48u {
            // `min` and `max` take one argument or more.
            for (var left = op.y; left > 1u; left--) {
                depth -= 1u;
                stack[depth - 1u] = two(op.x, stack[depth - 1u], stack[depth]);
            }
        } else if op.x == 18u || op.x >= 49u {
            depth -= 2u;
            stack[depth - 1u] = three(op.x, stack[depth - 1u], stack[depth], stack[depth + 1u]);
        } else if op.x < 4u || (op.x >= 20u && op.x <= 43u) {
            stack[depth - 1u] = one(op.x, stack[depth - 1u]);
        } else {
            depth -= 1u;
            stack[depth - 1u] = two(op.x, stack[depth - 1u], stack[depth]);
        }
    }
    let range = varied.ranges[place];
    let value = stack[0];
    if abs(value) < LARGEST {
        return clamp(value, range.x, range.y);
    }
    return range.z;
}

// Where the parameter's value falls among its levels: the lower one, and the share of the one above.
fn level_at(place: u32, p: vec3<f32>) -> vec2<f32> {
    let range = varied.ranges[place];
    let last = f32(varied.shape.y) - 1.0;
    let at = clamp((value_at(place, p) - range.x) / (range.y - range.x), 0.0, 1.0) * last;
    let below = min(floor(at), last - 1.0);
    return vec2(below, at - below);
}
