//! Sky light on the surface, gathered on the GPU: for each of [`DIRECTIONS`] directions over the
//! sphere, a depth map is drawn from that direction as the sun map is from the sun
//! ([`crate::common::sun_map`]), and every baked lightmap texel adds that direction's sky color
//! where the map says nothing solid is between it and the sky. A texel's sky is then exact at
//! the lightmap's resolution, so corners and creases darken with no separate occlusion term.
//! The drawing is `game::sky_pass`'s; this is what the bake hands it and gets back. See
//! documentation/lighting.md.

use bevy::prelude::*;

use crate::common::lightmap::TexelSample;
use crate::common::sun_map::{casts, SunFrame};
use crate::common::sunlight::{sky_color, spiral, Daylight};
use crate::common::world_surface::Face;

/// Directions over the whole sphere. The sky term is the sum of one hard shadow per direction, so
/// fewer show as steps in a crease's shading.
pub const DIRECTIONS: usize = 128;

/// Texels a side of each direction's depth map. Sky light is soft, so coarser than the sun map.
pub const DIRECTION_TEXELS: u32 = 1024;

/// Texels a row of the image the samples are drawn into, one pixel each.
pub const GATHER_WIDTH: u32 = 1024;

pub fn direction(i: usize) -> Vec3 {
    spiral(i, DIRECTIONS)
}

/// The depth map's frame for direction `d`, or `None` when no sky is seen from it.
pub fn frame<'a>(d: Vec3, sky: impl IntoIterator<Item = &'a Face>, all: impl IntoIterator<Item = &'a Face>) -> Option<SunFrame> {
    SunFrame::of(d, sky, all).map(|frame| frame.at_resolution(DIRECTION_TEXELS))
}

/// The image the samples are drawn into: a pixel each, row by row.
pub fn gather_size(samples: usize) -> UVec2 {
    UVec2::new(GATHER_WIDTH, (samples as u32).div_ceil(GATHER_WIDTH).max(1))
}

/// A sample's sky from what its pixel summed: the colors' sum and, in `w`, how many directions
/// were drawn for it. `skipped` directions had no sky to draw and count as dark. Uniform over the
/// sphere, so irradiance over π is `4 / n × Σ color × max(0, N·d)`.
pub fn sky_from(sum: Vec4, skipped: u32) -> Vec3 {
    let drawn = sum.w + skipped as f32;
    if drawn <= 0.0 { Vec3::ZERO } else { sum.truncate() * 4.0 / drawn }
}

/// What the sun bake asks the pass for: the sky at every baked texel of every room, in order.
#[derive(Clone, Debug)]
pub struct SkyLightRequest {
    /// Which bake asked: a result carries it back.
    pub id: u64,
    pub samples: Vec<TexelSample>,
    /// The whole map's faces and whether each is sky.
    pub faces: Vec<Face>,
    pub sky: Vec<bool>,
    pub light: Daylight,
}

#[derive(Clone, Debug)]
pub struct SkyLightResult {
    pub id: u64,
    /// One per sample of the request.
    pub sky: Vec<Vec3>,
}

/// Present only where something draws the pass, so a bake with no renderer (the server, tests)
/// lands without sky light rather than waiting for it.
#[derive(Resource, Default)]
pub struct SkyLightQueue {
    pub request: Option<SkyLightRequest>,
    pub result: Option<SkyLightResult>,
    /// Directions drawn of all there are, for the request under way.
    pub progress: (usize, usize),
}

/// The pass's rule on the CPU, for tests: what one sample sums over every direction.
pub fn sky_by_the_rule(faces: &[Face], sky: &[bool], light: &Daylight, point: Vec3, normal: Vec3) -> Vec3 {
    let skies: Vec<&Face> = faces.iter().zip(sky).filter(|(_, sky)| **sky).map(|(face, _)| face).collect();
    let mut sum = Vec4::ZERO;
    let mut skipped = 0;
    for i in 0..DIRECTIONS {
        let d = direction(i);
        let Some(frame) = frame(d, skies.iter().copied(), faces) else {
            skipped += 1;
            continue;
        };
        let p = point + normal * (0.5 * frame.texel() + 0.005);
        let (at, _) = frame.project(p);
        let inside = at.min_element() >= 0.0 && at.max_element() < frame.texels as f32;
        let seen = inside
            && !faces.iter().zip(sky).any(|(face, is_sky)| casts(face, *is_sky, d) && crate::common::world_surface::meets(face, p, d).is_some());
        let lit = if seen { normal.dot(d).max(0.0) } else { 0.0 };
        sum += (sky_color(light, d) * lit).extend(1.0);
    }
    sky_from(sum, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::lightmap::daylight;
    use crate::common::sky::{Brightness, SkyTime, SunPosition};
    use crate::common::sunlight::LitSurface;
    use crate::common::world_surface::room_share;
    use crate::tool::room::{Room, RoomSlot};

    fn faces_of(rooms: &[Room], sky: impl Fn(usize, RoomSlot) -> bool) -> (Vec<Face>, Vec<bool>) {
        let (mut faces, mut skies) = (Vec::new(), Vec::new());
        for index in 0..rooms.len() {
            for face in room_share(rooms, index) {
                skies.push(sky(index, RoomSlot::of(face.plane.normal)));
                faces.push(face);
            }
        }
        (faces, skies)
    }

    fn light() -> Daylight {
        daylight(SunPosition { altitude: 45.0, azimuth: 270.0 }.toward(), SkyTime::Day, Brightness::default())
    }

    #[test]
    fn a_pixel_sum_is_irradiance_over_pi() {
        // Every direction drawn, each seeing a sky of 1 across the upper half: ∫cos over the
        // hemisphere is π, so the answer is 1.
        let n = DIRECTIONS;
        let sum: Vec4 = (0..n).map(|i| Vec3::splat(direction(i).y.max(0.0)).extend(1.0)).sum();
        let sky = sky_from(sum, 0);
        assert!((sky.x - 1.0).abs() < 0.02, "{sky}");
        // A direction that was skipped counts as dark, not as missing.
        assert!(sky_from(sum, n as u32).x < sky.x * 0.6);
        assert_eq!(sky_from(Vec4::ZERO, 0), Vec3::ZERO);
    }

    /// The direction maps' rule agrees with casting rays: the floor of a room open to the sky
    /// gets about what the rays give it, and a roofed room nothing.
    #[test]
    fn the_rule_agrees_with_the_rays() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0)), Room::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(8.0, 2.0, 4.0))];
        let (faces, sky) = faces_of(&rooms, |index, slot| index == 0 && slot == RoomSlot::Ceiling);
        let light = light();
        let surface = LitSurface::from_faces(faces.clone(), sky.clone());
        for point in [Vec3::new(2.0, 0.0, 2.0), Vec3::new(5.0, 0.0, 2.0), Vec3::new(7.5, 0.0, 2.0), Vec3::new(1.0, 1.5, 0.0)] {
            let normal = if point.z == 0.0 { Vec3::Z } else { Vec3::Y };
            let by_rule = sky_by_the_rule(&faces, &sky, &light, point, normal).x;
            let by_rays = (surface.ambient(point, normal, &light) - surface.bounce(point, normal, &light)).x;
            let tolerance = 0.15 * by_rays.max(by_rule) + 5.0;
            assert!((by_rule - by_rays).abs() < tolerance, "at {point}: {by_rule} by the rule, {by_rays} by rays");
        }
        let (roofed, none) = faces_of(&rooms, |_, _| false);
        assert_eq!(sky_by_the_rule(&roofed, &none, &light, Vec3::new(2.0, 0.0, 2.0), Vec3::Y), Vec3::ZERO);
    }

    /// A crease is darker than the middle of the floor: the sky term is occlusion too.
    #[test]
    fn a_corner_sees_less_sky_than_the_middle() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0))];
        let (faces, sky) = faces_of(&rooms, |_, slot| slot == RoomSlot::Ceiling);
        let light = light();
        let middle = sky_by_the_rule(&faces, &sky, &light, Vec3::new(2.0, 0.0, 2.0), Vec3::Y).x;
        let corner = sky_by_the_rule(&faces, &sky, &light, Vec3::new(0.1, 0.0, 0.1), Vec3::Y).x;
        assert!(corner < middle * 0.8, "{corner} in the corner, {middle} in the middle");
    }

    /// The far end of the low room sees out into the courtyard's sky: a little from the far end,
    /// where the doorway is a small part of the view, and more near it.
    #[test]
    fn a_room_off_a_courtyard_sees_its_sky() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0)), Room::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(8.0, 2.0, 4.0))];
        let (faces, sky) = faces_of(&rooms, |index, slot| index == 0 && slot == RoomSlot::Ceiling);
        let light = light();
        let at = |x: f32| sky_by_the_rule(&faces, &sky, &light, Vec3::new(x, 0.0, 2.0), Vec3::Y).x;
        assert!(at(7.5) > 1.0, "{}", at(7.5));
        assert!(at(6.5) > at(7.5), "{} nearer the doorway, {} further in", at(6.5), at(7.5));
    }

    #[test]
    fn a_night_sky_lights_less_than_a_day_one() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0))];
        let (faces, sky) = faces_of(&rooms, |_, slot| slot == RoomSlot::Ceiling);
        let toward = SunPosition { altitude: 45.0, azimuth: 270.0 }.toward();
        let at = |time| sky_by_the_rule(&faces, &sky, &daylight(toward, time, Brightness::default()), Vec3::new(2.0, 0.0, 2.0), Vec3::Y).x;
        assert!(at(SkyTime::Night) < at(SkyTime::Day), "{} {}", at(SkyTime::Night), at(SkyTime::Day));
    }

    #[test]
    fn the_gather_image_has_a_pixel_per_sample() {
        assert_eq!(gather_size(0), UVec2::new(GATHER_WIDTH, 1));
        assert_eq!(gather_size(GATHER_WIDTH as usize + 1), UVec2::new(GATHER_WIDTH, 2));
    }
}
