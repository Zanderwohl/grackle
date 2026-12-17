// Linear RGB. Red light scatters farther into the shadow than blue.
fn skin_pigment(color: vec3<f32>) -> vec3<f32> {
    return color * vec3<f32>(1.02, 0.95, 0.94);
}

fn skin_rim(n: vec3<f32>, eye: vec3<f32>) -> f32 {
    let edge = 1.0 - smoothstep(0.20, 0.62, abs(dot(n, eye)));
    return edge * smoothstep(-0.06, 0.83, dot(n, vec3<f32>(0.86, 0.50, 0.0)));
}

fn skin_light(pigment: vec3<f32>, n: vec3<f32>, eye: vec3<f32>, sun: vec3<f32>,
              key: f32, rim: f32, visibility: f32, bounce: vec3<f32>, exposure: f32, ear: f32) -> vec3<f32> {
    let wrap = vec3<f32>(0.51, 0.28, 0.22);
    let diffuse = max((vec3<f32>(key) + wrap) / (1.0 + wrap), vec3<f32>(0.0));
    let direct = diffuse * vec3<f32>(0.98, 0.91, 0.85);
    let half_dir = normalize(eye + sun);
    let sheen = pow(max(0.0, dot(n, half_dir)), 12.0) * smoothstep(0.0, 0.55, key);
    // Broad sky reflection gives the lit planes a little separation
    // even where the skin reflects little diffuse light.
    let sky = smoothstep(0.05, 0.95, key);
    let reflected = vec3<f32>(0.041, 0.031, 0.025) * sheen +
        vec3<f32>(0.02, 0.016, 0.013) * sky;
    let back = rim * (vec3<f32>(0.32, 0.16, 0.095) + pigment * 0.29);
    let transmission = ear * (1.0 - diffuse.g) * vec3<f32>(0.064, 0.014, 0.008);
    // Preserve warm scattered light in the penumbra.
    let sunlit = mix(vec3<f32>(0.24, 0.12, 0.09), vec3<f32>(1.0), visibility);
    return exposure * (pigment * (bounce + direct * sunlit) + reflected * visibility) + back + transmission;
}
