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

// Stand for a NaN and the infinities, which a shader compiler may assume never happen. birdbrain
// carries them through an expression, and only a final one leaves the parameter at its default.
const NOTHING: f32 = 1.0e38;
const ENDLESS: f32 = 1.0e30;
// Past this a number is ENDLESS. Its square still fits an f32.
const LARGEST: f32 = 1.0e18;
const LN_LARGEST: f32 = 41.4;

const RADIANS: f32 = 0.017453292519943295;

fn nothing(x: f32) -> bool {
    return x > 1.0e37;
}

fn endless(x: f32) -> bool {
    return abs(x) > LARGEST && !nothing(x);
}

fn settled(x: f32) -> f32 {
    return select(x, sign(x) * ENDLESS, endless(x));
}

// Every comparison with a NaN is false.
fn less(a: f32, b: f32) -> bool {
    return a < b && !nothing(a) && !nothing(b);
}

// In birdbrain's order of arguments, which decides what a NaN gives.
fn smaller(a: f32, b: f32) -> f32 {
    return select(a, b, less(b, a));
}

fn larger(a: f32, b: f32) -> f32 {
    return select(a, b, less(a, b));
}

fn sum(a: f32, b: f32) -> f32 {
    if nothing(a) || nothing(b) || (endless(a) && endless(b) && sign(a) != sign(b)) {
        return NOTHING;
    }
    return a + b;
}

fn less_by(a: f32, b: f32) -> f32 {
    return sum(a, select(-b, b, nothing(b)));
}

fn product(a: f32, b: f32) -> f32 {
    if nothing(a) || nothing(b) {
        return NOTHING;
    }
    if endless(a) || endless(b) {
        return select(sign(a) * sign(b) * ENDLESS, NOTHING, a == 0.0 || b == 0.0);
    }
    return a * b;
}

fn divided(a: f32, b: f32) -> f32 {
    if nothing(a) || nothing(b) || (a == 0.0 && b == 0.0) || (endless(a) && endless(b)) {
        return NOTHING;
    }
    if endless(b) {
        return 0.0;
    }
    if abs(a) > abs(b) * LARGEST {
        return sign(a) * select(1.0, -1.0, b < 0.0) * ENDLESS;
    }
    return a / b;
}

// WGSL's own has no value for a negative base.
fn power(a: f32, b: f32) -> f32 {
    if b == 0.0 || a == 1.0 {
        return 1.0;
    }
    if nothing(a) || nothing(b) {
        return NOTHING;
    }
    if endless(b) {
        if abs(a) == 1.0 {
            return 1.0;
        }
        return select(0.0, ENDLESS, (abs(a) > 1.0) == (b > 0.0));
    }
    if a == 0.0 {
        return select(ENDLESS, 0.0, b > 0.0);
    }
    if a < 0.0 && b != floor(b) && !endless(a) {
        return NOTHING;
    }
    var size = 0.0;
    if endless(a) {
        size = select(0.0, ENDLESS, b > 0.0);
    } else if b * log(abs(a)) > LN_LARGEST {
        size = ENDLESS;
    } else {
        size = pow(abs(a), b);
    }
    return select(size, -size, a < 0.0 && b - 2.0 * floor(b / 2.0) == 1.0);
}

// Within half a turn, where `sin` and `cos` are accurate.
fn turned_back(degrees: f32) -> f32 {
    return degrees - 360.0 * floor(degrees / 360.0 + 0.5);
}

fn logarithm(x: f32) -> f32 {
    if x < 0.0 {
        return NOTHING;
    }
    if x == 0.0 {
        return -ENDLESS;
    }
    if endless(x) {
        return x;
    }
    return log(x);
}

fn one(op: u32, x: f32) -> f32 {
    if nothing(x) {
        return NOTHING;
    }
    if endless(x) && ((op >= 33u && op <= 40u) || op == 26u) {
        return NOTHING;
    }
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
            return select(sqrt(x), x, endless(x));
        }
        case 28u: { return sign(x) * power(abs(x), 1.0 / 3.0); }
        case 29u: {
            if x > LN_LARGEST {
                return ENDLESS;
            }
            return exp(max(x, -80.0));
        }
        case 30u: { return logarithm(x); }
        case 31u: { return divided(logarithm(x), 0.6931471805599453); }
        case 32u: { return divided(logarithm(x), 2.302585092994046); }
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
        case 42u: { return product(x, RADIANS); }
        default: { return divided(x, RADIANS); }
    }
}

fn two(op: u32, a: f32, b: f32) -> f32 {
    switch op {
        case 4u: { return sum(a, b); }
        case 5u: { return less_by(a, b); }
        case 6u: { return product(a, b); }
        case 7u: { return divided(a, b); }
        case 8u: {
            if b == 0.0 || nothing(a) || nothing(b) || endless(a) {
                return NOTHING;
            }
            if endless(b) {
                return a;
            }
            return a - b * trunc(a / b);
        }
        case 9u: { return power(a, b); }
        case 10u: { return select(0.0, 1.0, a == b && !nothing(a)); }
        case 11u: { return select(1.0, 0.0, a == b && !nothing(a)); }
        case 12u: { return select(0.0, 1.0, less(a, b)); }
        case 13u: { return select(0.0, 1.0, less(a, b) || (a == b && !nothing(a))); }
        case 14u: { return select(0.0, 1.0, less(b, a)); }
        case 15u: { return select(0.0, 1.0, less(b, a) || (a == b && !nothing(a))); }
        case 16u: { return min(a, b); }
        case 17u: { return max(a, b); }
        case 44u: {
            if nothing(a) || nothing(b) {
                return NOTHING;
            }
            var y = a;
            var x = b;
            if endless(a) || endless(b) {
                y = sign(a) * select(1.0e-7, 1.0, endless(a));
                x = sign(b) * select(1.0e-7, 1.0, endless(b));
            }
            // Metal's is wrong for an `x` of negative zero.
            if x == 0.0 {
                return sign(y) * 90.0 * RADIANS;
            }
            return atan2(y, x);
        }
        case 45u: {
            if endless(a) || endless(b) {
                return ENDLESS;
            }
            if nothing(a) || nothing(b) {
                return NOTHING;
            }
            return length(vec2(a, b));
        }
        case 46u: { return select(1.0, 0.0, less(b, a)); }
        case 47u: { return smaller(a, b); }
        default: { return larger(a, b); }
    }
}

fn three(op: u32, a: f32, b: f32, c: f32) -> f32 {
    switch op {
        case 18u: { return select(c, b, a != 0.0); }
        case 49u: { return larger(b, smaller(a, c)); }
        case 50u: { return sum(a, product(settled(less_by(b, a)), c)); }
        case 51u: { return divided(settled(less_by(c, a)), settled(less_by(b, a))); }
        default: {
            let s = larger(0.0, smaller(divided(settled(less_by(c, a)), settled(less_by(b, a))), 1.0));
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
                stack[depth - 1u] = settled(two(op.x, stack[depth - 1u], stack[depth]));
            }
        } else if op.x == 18u || op.x >= 49u {
            depth -= 2u;
            stack[depth - 1u] = settled(three(op.x, stack[depth - 1u], stack[depth], stack[depth + 1u]));
        } else if op.x < 4u || (op.x >= 20u && op.x <= 43u) {
            stack[depth - 1u] = settled(one(op.x, stack[depth - 1u]));
        } else {
            depth -= 1u;
            stack[depth - 1u] = settled(two(op.x, stack[depth - 1u], stack[depth]));
        }
    }
    let range = varied.ranges[place];
    let value = stack[0];
    if nothing(value) || endless(value) {
        return range.z;
    }
    return clamp(value, range.x, range.y);
}

// Where the parameter's value falls among its levels: the lower one, and the share of the one above.
fn level_at(place: u32, p: vec3<f32>) -> vec2<f32> {
    let range = varied.ranges[place];
    let last = f32(varied.shape.y) - 1.0;
    let at = clamp((value_at(place, p) - range.x) / (range.y - range.x), 0.0, 1.0) * last;
    let below = min(floor(at), last - 1.0);
    return vec2(below, at - below);
}
