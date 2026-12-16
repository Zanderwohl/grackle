    let inverse_distance = textureLoad(FOG_TEXTURE, vec2<i32>(0, 0), 0);
    if inverse_distance.x > 0.0 && view.clip_from_view[3].w != 1.0 {
        let uv_screen = (in.position.xy - view.viewport.xy) / view.viewport.zw;
        let ndc = uv_screen * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
        let world = view.world_from_clip * vec4<f32>(ndc, in.position.z, 1.0);
        var gradient: SkyGradient;
        if !ADDITIVE {
            for (var i = 0; i < 5; i++) {
                gradient.stops[i] = textureLoad(FOG_TEXTURE, vec2<i32>(i + 1, 0), 0);
            }
        }
        color = fogged(MapFog(gradient, inverse_distance), world.xyz / world.w - view.world_position, color, ADDITIVE);
    }
