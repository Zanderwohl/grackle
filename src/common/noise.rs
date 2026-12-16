//! Deterministic value noise for generated textures and a shared repeating tile.

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// Sample the red channel in linear space. One handle per world, shared by effects.
#[derive(Resource)]
pub struct NoiseTile(pub Handle<Image>);

impl FromWorld for NoiseTile {
    fn from_world(world: &mut World) -> Self {
        Self(world.resource_mut::<Assets<Image>>().add(tile()))
    }
}

/// 0 to 1, the same on every machine.
pub(crate) fn noise(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

/// Smooth value noise on a lattice of `cells` per unit, 0 to 1.
pub(crate) fn value_noise(p: Vec2, cells: f32, seed: u32) -> f32 {
    sample(p * cells, seed, None)
}

fn sample(q: Vec2, seed: u32, period: Option<i32>) -> f32 {
    let cell = q.floor();
    let f = q - cell;
    let corner = |dx: i32, dy: i32| {
        let wrap = |n: i32| period.map_or(n, |size| n.rem_euclid(size));
        let (x, y) = (wrap(cell.x as i32 + dx), wrap(cell.y as i32 + dy));
        noise((x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663) ^ seed)
    };
    let s = f * f * (Vec2::splat(3.0) - 2.0 * f);
    let bottom = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * s.x;
    let top = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * s.x;
    bottom + (top - bottom) * s.y
}

// Wrap each octave's lattice independently so the gradients also meet at the seam.
fn tile_value(uv: Vec2) -> f32 {
    let octave = |cells: i32| sample(uv * cells as f32, cells as u32, Some(cells));
    0.55 * octave(8) + 0.30 * octave(16) + 0.15 * octave(32)
}

fn tile() -> Image {
    const SIDE: usize = 128;
    let mut data = Vec::with_capacity(SIDE * SIDE * 4 / 3);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let uv = (Vec2::new(x as f32, y as f32) + 0.5) / SIDE as f32;
            data.push((tile_value(uv) * 255.0).round() as u8);
        }
    }

    // Box-filter once at startup. Distant bodies converge to a steady glow.
    let mut side = SIDE;
    while side > 1 {
        let start = data.len() - side * side;
        for y in (0..side).step_by(2) {
            for x in (0..side).step_by(2) {
                let i = start + y * side + x;
                let sum: u16 = [i, i + 1, i + side, i + side + 1].map(|j| data[j] as u16).into_iter().sum();
                data.push(((sum + 2) / 4) as u8);
            }
        }
        side /= 2;
    }
    let mut image = Image::new_uninit(
        Extent3d { width: SIDE as u32, height: SIDE as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = SIDE.ilog2() + 1;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    });
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_repeats_in_both_directions_and_filters_to_the_mean() {
        for i in 0..128 {
            let uv = Vec2::new(i as f32, 127.0 - i as f32) / 128.0;
            assert_eq!(tile_value(uv), tile_value(uv + Vec2::X));
            assert_eq!(tile_value(uv), tile_value(uv - Vec2::Y));
        }
        let image = tile();
        assert_eq!(image.texture_descriptor.mip_level_count, 8);
        let bytes = image.data.unwrap();
        assert_eq!(bytes.len(), 21845);
        let mean = bytes[..128 * 128].iter().map(|&b| b as f32).sum::<f32>() / 16384.0;
        assert!((mean - *bytes.last().unwrap() as f32).abs() < 2.0);
    }
}
