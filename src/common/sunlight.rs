//! Which of the map's surface the sun reaches: a point is sunlit when the first face toward the
//! sun is sky. The rooms' union is closed, so sky is the only way out, and rays are cast against
//! the whole map so light crosses thresholds with nothing to stitch. See documentation/sun.md.

use bevy::prelude::*;

use crate::common::grid::{Grid, CELL};
use crate::common::sky::SkyTime;
use crate::common::world_surface::{self, Face};
use crate::tool::room::{Room, RoomSlot};

/// Off the surface before casting, so a ray does not meet the face it started on. Well above the
/// kernel's tolerance and well below anything a mapper builds.
const LIFT: f32 = 0.01;

/// The sun's angular radius, in radians: how fast a shadow's edge widens with distance from what
/// casts it. Wider than the real sun's quarter degree, which reads as too hard an edge.
pub const SUN_RADIUS: f32 = 0.02;

/// Rays per point across the hemisphere, for the bounce on the surface.
pub const GATHER_RAYS: usize = 32;

/// Rays per point in the air, over the whole sphere.
pub const AIR_RAYS: usize = 64;

/// Every constant a texel's light depends on, for keying the lightmap cache.
pub fn tuning() -> [u32; 4] {
    [LIFT.to_bits(), SUN_RADIUS.to_bits(), GATHER_RAYS as u32, AIR_RAYS as u32]
}

/// What lights the map from outside, in lightmap units: a lightmap texel is the irradiance over π,
/// so that a value is what `GlobalAmbientLight::brightness` would be for the same look.
#[derive(Clone, Copy, Debug)]
pub struct Daylight {
    /// Unit, toward the sun.
    pub toward: Vec3,
    pub base: f32,
    /// On a surface square on to the sun.
    pub sun: f32,
    pub sky: SkyTime,
    /// What a sky color of 1 is worth.
    pub sky_brightness: f32,
    /// Of every surface, for the one bounce: nothing reads a material's own color.
    pub albedo: f32,
}

/// The map's surface as faces that know whether they are sky, indexed for rays.
pub struct LitSurface {
    faces: Vec<Face>,
    sky: Vec<bool>,
    grid: Grid,
    /// Longer than any ray inside the map can travel.
    reach: f32,
}

impl LitSurface {
    /// `is_sky` answers for a room's slot, by index into `rooms`.
    pub fn build(rooms: &[Room], is_sky: impl Fn(usize, RoomSlot) -> bool) -> Self {
        let mut faces = Vec::new();
        let mut sky = Vec::new();
        for index in 0..rooms.len() {
            for face in world_surface::room_share(rooms, index) {
                sky.push(is_sky(index, RoomSlot::of(face.plane.normal)));
                faces.push(face);
            }
        }
        Self::from_faces(faces, sky)
    }

    /// Faces already cut, as the room bake leaves them, and whether each is sky.
    pub fn from_faces(faces: Vec<Face>, sky: Vec<bool>) -> Self {
        let bounds: Vec<(Vec3, Vec3)> = faces.iter().map(face_bounds).collect();
        let (min, max) = bounds.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), (a, b)| (lo.min(*a), hi.max(*b)));
        let reach = if faces.is_empty() { 0.0 } else { (max - min).length() + 1.0 };
        Self { grid: Grid::build(bounds.into_iter()), faces, sky, reach }
    }

    /// The first face along the ray, and how far.
    ///
    /// Walked a cell at a time, so a ray across a big map tests the faces near it rather than all
    /// of them. A hit inside a step's length is inside that step's box, so the first step to find
    /// one has found the nearest.
    pub fn first_hit(&self, origin: Vec3, direction: Vec3) -> Option<(usize, f32)> {
        let mut start = 0.0;
        while start < self.reach {
            let end = (start + CELL).min(self.reach);
            let (a, b) = (origin + direction * start, origin + direction * end);
            // Ties go to the lowest index.
            let mut hit: Option<(usize, f32)> = None;
            self.grid.for_each_near(a.min(b), a.max(b), |index| {
                let index = index as usize;
                let Some(t) = world_surface::meets(&self.faces[index], origin, direction) else { return };
                if (start..=end).contains(&t) && hit.is_none_or(|(at, best)| t.total_cmp(&best).then(index.cmp(&at)).is_lt()) {
                    hit = Some((index, t));
                }
            });
            if hit.is_some() {
                return hit;
            }
            start = end;
        }
        None
    }

    /// One ray at the sun's center, cheap enough for every body every frame.
    pub fn sees_sun(&self, point: Vec3, toward: Vec3) -> bool {
        self.first_hit(point, toward).is_some_and(|(face, _)| self.sky[face])
    }

    /// One bounce of sunlight onto a point on the surface: the average, over cosine-weighted rays
    /// across its hemisphere, of the sunlit surface each ray meets. The surface a ray hits is lit
    /// by the sun alone, through one ray at the sun's center: that is the one bounce, and it stops
    /// there. Sky light on the surface is gathered on the GPU (`common::sky_light`).
    pub fn bounce(&self, point: Vec3, normal: Vec3, light: &Daylight) -> Vec3 {
        self.hemisphere(point, normal, light, false)
    }

    /// Sky light and one bounce together, as [`Self::bounce`] with the sky's color where a ray
    /// escapes. What the GPU's sky term is checked against.
    pub fn ambient(&self, point: Vec3, normal: Vec3, light: &Daylight) -> Vec3 {
        self.hemisphere(point, normal, light, true)
    }

    fn hemisphere(&self, point: Vec3, normal: Vec3, light: &Daylight, with_sky: bool) -> Vec3 {
        let origin = point + normal * LIFT;
        let (u, v) = normal.any_orthonormal_pair();
        let total: Vec3 = (0..GATHER_RAYS)
            .map(|i| {
                // A disc lifted onto the hemisphere is cosine-weighted, so the plain average is
                // irradiance over π.
                let (x, y) = sunflower(i, GATHER_RAYS);
                let direction = (u * x + v * y + normal * (1.0 - x * x - y * y).max(0.0).sqrt()).normalize();
                self.incoming(origin, direction, light, with_sky)
            })
            .sum();
        total / GATHER_RAYS as f32
    }

    /// [`Self::ambient`] averaged over the whole sphere: what a surface facing any way there gets on
    /// average.
    pub fn ambient_in_air(&self, point: Vec3, light: &Daylight) -> Vec3 {
        let total: Vec3 = (0..AIR_RAYS).map(|i| self.incoming(point, spiral(i, AIR_RAYS), light, true)).sum();
        total / AIR_RAYS as f32
    }

    fn incoming(&self, origin: Vec3, direction: Vec3, light: &Daylight, with_sky: bool) -> Vec3 {
        let Some((face, t)) = self.first_hit(origin, direction) else { return Vec3::ZERO };
        if self.sky[face] {
            return if with_sky { sky_color(light, direction) } else { Vec3::ZERO };
        }
        let bounced = &self.faces[face];
        let facing = bounced.plane.normal.dot(light.toward);
        if facing <= 0.0 {
            return Vec3::ZERO;
        }
        let at = origin + direction * t + bounced.plane.normal * LIFT;
        let sunlit = self.first_hit(at, light.toward).is_some_and(|(face, _)| self.sky[face]);
        if sunlit { Vec3::splat(light.sun * facing * light.albedo) } else { Vec3::ZERO }
    }

    /// A ray up and a ray down both meet a face from its air side. A point in the slab between two
    /// stacked rooms passes too, which costs a sample no body reads.
    pub fn encloses(&self, point: Vec3) -> bool {
        self.first_hit(point, Vec3::Y).is_some() && self.first_hit(point, Vec3::NEG_Y).is_some()
    }
}

/// What a ray that escapes in `direction` brings in, in lightmap units.
pub fn sky_color(light: &Daylight, direction: Vec3) -> Vec3 {
    light.sky.color_at(direction.y).to_vec3() * light.sky_brightness
}

/// The `i`th of `n` directions spread evenly over the unit sphere.
pub fn spiral(i: usize, n: usize) -> Vec3 {
    const GOLDEN_ANGLE: f32 = 2.399_963;
    let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
    let radius = (1.0 - y * y).max(0.0).sqrt();
    let angle = i as f32 * GOLDEN_ANGLE;
    Vec3::new(radius * angle.cos(), y, radius * angle.sin())
}

/// The `i`th of `n` points spread evenly over the unit disc, the same every time so a bake is
/// repeatable.
fn sunflower(i: usize, n: usize) -> (f32, f32) {
    const GOLDEN_ANGLE: f32 = 2.399_963;
    let radius = ((i as f32 + 0.5) / n as f32).sqrt();
    let angle = i as f32 * GOLDEN_ANGLE;
    (radius * angle.cos(), radius * angle.sin())
}

fn face_bounds(face: &Face) -> (Vec3, Vec3) {
    face.vertices.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), v| (lo.min(*v), hi.max(*v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walking a ray a cell at a time finds what testing every face finds.
    #[test]
    fn a_ray_across_a_long_map_meets_the_far_wall() {
        let surface = LitSurface::build(&[Room::new(Vec3::ZERO, Vec3::new(60.0, 3.0, 4.0))], |_, _| false);
        let (face, t) = surface.first_hit(Vec3::new(1.0, 1.5, 2.0), Vec3::X).expect("the room is closed");
        assert!((t - 59.0).abs() < 1e-4, "{t}");
        assert!(surface.faces[face].plane.normal.abs_diff_eq(Vec3::NEG_X, 1e-5));
    }
}
