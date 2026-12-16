struct SkyGradient {
    // Oklab in xyz; w is the stop's elevation, ascending from -1 to 1.
    stops: array<vec4<f32>, 5>,
}

// Björn Ottosson's, as bevy_color's `Oklaba` uses.
fn oklab_to_linear_srgb(c: vec3<f32>) -> vec3<f32> {
    let l_ = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
    let m_ = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
    let s_ = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    );
}

fn sky_rgb(sky: SkyGradient, elevation: f32) -> vec3<f32> {
    var color = sky.stops[0].xyz;
    for (var i = 1u; i < 5u; i++) {
        let lo = sky.stops[i - 1u];
        let hi = sky.stops[i];
        if elevation > lo.w {
            color = mix(lo.xyz, hi.xyz, saturate((elevation - lo.w) / max(hi.w - lo.w, 1e-5)));
        }
    }
    return max(oklab_to_linear_srgb(color), vec3<f32>(0.0));
}

struct MapFog {
    sky: SkyGradient,
    inverse_distance: vec4<f32>,
}

fn fogged(fog: MapFog, offset: vec3<f32>, color: vec4<f32>, fade: bool) -> vec4<f32> {
    if fog.inverse_distance.x <= 0.0 {
        return color;
    }
    let distance = length(offset);
    let amount = smoothstep(0.0, 1.0, distance * fog.inverse_distance.x);
    if fade {
        return vec4<f32>(color.rgb, color.a * (1.0 - amount));
    }
    let sky = sky_rgb(fog.sky, offset.y / max(distance, 1e-6));
    return vec4<f32>(mix(color.rgb, sky, amount), color.a);
}
