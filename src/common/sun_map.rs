//! The sun map's geometry: which faces it draws, the frame it is drawn in, and the uniform a
//! shader reads it through. Drawing it is `game::sun_map`'s; lighting by it is `air_lit.wesl`'s.
//! See documentation/lighting.md.

use bevy::prelude::*;
use bevy::render::render_resource::ShaderType;

use crate::common::world_surface::Face;

/// Meters a texel covers, at the finest.
pub const FINEST_TEXEL: f32 = 0.01;

/// Texels along a side, at the most.
pub const MOST_TEXELS: u32 = 2048;

/// Meters round the sky faces' footprint, so a filter reaching past a skylight's edge reads the
/// occluders there rather than the edge of the map.
const MARGIN: f32 = 0.5;

/// Meters above and below the map's surface along the sun's direction, so nothing lies on the
/// near plane or past the far one.
const DEPTH_MARGIN: f32 = 1.0;

/// Meters round the view within which things that move cast shadows.
pub const FINE_REACH: f32 = 10.0;

/// Meters the view may move from the fine map's center before the map follows. Moving it changes
/// every lit material's uniform, so it moves in steps and reaches this much further each way.
pub const FINE_SLACK: f32 = 5.0;

/// Meters over which the fine map fades into the static one, ending at [`FINE_REACH`], so a shadow
/// does not appear or vanish at a line.
pub const FINE_FADE: f32 = 1.0;

/// Places the sun maps. Lit materials are updated after it, or the frame the fine map moves draws
/// its shadows in the wrong place.
#[derive(bevy::prelude::SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlaceSunMaps;

/// Texels along a side of the fine map: about 1.5 cm over its 30 m.
pub const FINE_TEXELS: u32 = 2048;

/// What [`occluder`](SunFrame) encodings mean by "nothing in this column": the clear value.
pub const NOTHING: f32 = 1.0;

/// How a shader projects a world point into the sun map. Every vector is in world space.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType, Reflect)]
pub struct SunMapUniform {
    /// The map's `x` axis in `xyz`; `w` is minus its left edge along it, so `dot(p, u) + w` is meters
    /// from the left edge.
    pub u: Vec4,
    /// The map's up axis in `xyz`; `w` is its top edge along it, so `w - dot(p, v)` is meters from
    /// the top edge.
    pub v: Vec4,
    /// Toward the sun in `xyz`; `w` is the near plane along it, so `w - dot(p, t)` is meters from
    /// the near plane.
    pub t: Vec4,
    /// `x`: meters a side; `y`: meters from the near plane to the far one; `z`: texels a side; `w`:
    /// the tangent of the sun's angular radius.
    pub extent: Vec4,
    /// `x`: 1 while a map is drawn and the sun is on. `y`: 1 on a material lit by the map whatever
    /// its `MeshTag`, as walls are. The rest is padding.
    pub flags: UVec4,
}

/// The drawn map and how to read it, which every [`LitMaterial`](crate::common::air_lit::LitMaterial)
/// is kept pointing at. `uniform.flags.x` is 0 with no map, or while the sun is off.
#[derive(Resource, Default, Clone, Debug)]
pub struct SunMap {
    pub image: Option<Handle<Image>>,
    pub uniform: SunMapUniform,
    pub frame: Option<SunFrame>,
    /// The fine map, drawn every frame round the view; `fine.flags.x` is 0 without one.
    pub fine_image: Option<Handle<Image>>,
    pub fine: SunMapUniform,
    pub fine_center: Option<Vec3>,
    /// The `FrameCount` it was last drawn again, or found not to be needed.
    pub drawn_at: u32,
}

impl SunMap {
    /// Frames after a redraw before the map counts as drawn: the camera draws later in the frame
    /// it is set up in.
    pub const SETTLE_FRAMES: u32 = 2;

    /// Whether the map in use is the one drawn for the faces as they stand, on frame `now`.
    pub fn drawn(&self, now: u32) -> bool {
        now.wrapping_sub(self.drawn_at) >= Self::SETTLE_FRAMES
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunFrame {
    pub u: Vec3,
    pub v: Vec3,
    pub toward: Vec3,
    /// Along `u`, the left edge.
    pub left: f32,
    /// Along `v`, the top edge.
    pub top: f32,
    /// Along `toward`, the near plane.
    pub near: f32,
    /// Meters a side; the map is square.
    pub side: f32,
    /// Meters from the near plane to the far one.
    pub range: f32,
    pub texels: u32,
}

impl SunFrame {
    /// The frame covering `sky` as the sun sees it, deep enough for every face in `all`. `None`
    /// when there is no sky, or the sun is at or below the horizon of the faces.
    pub fn of<'a>(toward: Vec3, sky: impl IntoIterator<Item = &'a Face>, all: impl IntoIterator<Item = &'a Face>) -> Option<SunFrame> {
        let toward = toward.try_normalize()?;
        // `u` is `v × toward`, which is what Bevy's `looking_to(-toward, v)` makes its right axis.
        let v = toward.any_orthonormal_vector();
        let u = v.cross(toward);
        let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
        for vertex in sky.into_iter().flat_map(|face| &face.vertices) {
            let at = Vec2::new(vertex.dot(u), vertex.dot(v));
            (lo, hi) = (lo.min(at), hi.max(at));
        }
        if !lo.is_finite() {
            return None;
        }
        let (mut deepest, mut nearest) = (f32::INFINITY, f32::NEG_INFINITY);
        for vertex in all.into_iter().flat_map(|face| &face.vertices) {
            let along = vertex.dot(toward);
            (deepest, nearest) = (deepest.min(along), nearest.max(along));
        }
        if !deepest.is_finite() {
            return None;
        }
        let (lo, hi) = (lo - MARGIN, hi + MARGIN);
        let wanted = (hi - lo).max_element();
        let texels = ((wanted / FINEST_TEXEL).ceil() as u32).clamp(1, MOST_TEXELS);
        let side = (wanted / texels as f32).max(FINEST_TEXEL) * texels as f32;
        let near = nearest + DEPTH_MARGIN;
        Some(SunFrame { u, v, toward, left: lo.x, top: hi.y, near, side, range: near - (deepest - DEPTH_MARGIN), texels })
    }

    /// A square [`FINE_REACH`] and [`FINE_SLACK`] each way round `center`, in this frame's direction
    /// and depth. Its corner is on a whole texel, so a shadow's edge stays put when it moves.
    pub fn fine(&self, center: Vec3) -> SunFrame {
        let reach = FINE_REACH + FINE_SLACK;
        let side = 2.0 * reach;
        let texel = side / FINE_TEXELS as f32;
        let left = ((center.dot(self.u) - reach) / texel).floor() * texel;
        let top = ((center.dot(self.v) + reach) / texel).ceil() * texel;
        SunFrame { left, top, side, texels: FINE_TEXELS, ..*self }
    }

    /// The same square at `texels` a side.
    pub fn at_resolution(mut self, texels: u32) -> SunFrame {
        self.texels = texels.max(1);
        self
    }

    pub fn texel(&self) -> f32 {
        self.side / self.texels as f32
    }

    /// Where `p` lands in the map, in texels from its top left corner, and how far it is from the
    /// near plane, in meters.
    pub fn project(&self, p: Vec3) -> (Vec2, f32) {
        let at = Vec2::new(p.dot(self.u) - self.left, self.top - p.dot(self.v));
        (at / self.texel(), self.near - p.dot(self.toward))
    }

    /// The camera that draws the map: over the middle of the square, on the near plane, looking
    /// along the sun's rays with `v` up.
    pub fn camera(&self) -> Transform {
        let middle = self.u * (self.left + self.side / 2.0) + self.v * (self.top - self.side / 2.0) + self.toward * self.near;
        Transform::from_translation(middle).looking_to(-self.toward, self.v)
    }

    pub fn uniform(&self, tan_radius: f32) -> SunMapUniform {
        SunMapUniform {
            u: self.u.extend(-self.left),
            v: self.v.extend(self.top),
            t: self.toward.extend(self.near),
            extent: Vec4::new(self.side, self.range, self.texels as f32, tan_radius),
            flags: UVec4::new(1, 0, 0, 0),
        }
    }
}

/// How much of the fine map's answer a point `distance` meters from the view (level) takes, the
/// rest being the static map's. `air_lit.wesl` does the same.
pub fn fine_weight(distance: f32) -> f32 {
    ((FINE_REACH - distance) / FINE_FADE).clamp(0.0, 1.0)
}

/// Whether `face` can be the first thing between a point and the sun: solid, and facing away from
/// it. A point's ray toward the sun meets the first face from its air side, which faces the point.
pub fn casts(face: &Face, is_sky: bool, toward: Vec3) -> bool {
    !is_sky && face.plane.normal.dot(toward) < -1e-4
}

/// The faces that [`casts`] as one triangle list. Drawn with culling off, so the winding does not
/// matter.
pub fn caster_triangles<'a>(faces: impl IntoIterator<Item = (&'a Face, bool)>, toward: Vec3) -> Vec<[f32; 3]> {
    let mut positions = Vec::new();
    for (face, is_sky) in faces {
        if !casts(face, is_sky, toward) {
            continue;
        }
        let first = face.vertices[0];
        for pair in face.vertices[1..].windows(2) {
            positions.extend([first, pair[0], pair[1]].map(|vertex| vertex.to_array()));
        }
    }
    positions
}

/// [`NOTHING`] stays "nothing"; anything else is meters from the near plane. A shader decodes the
/// same pair: `r` in 1024ths and `g` the remainder, so a half float keeps about a millimeter over
/// hundreds of meters.
pub fn encode(depth: f32, range: f32) -> [f32; 2] {
    let scaled = (depth / range).clamp(0.0, 0.999_999) * 1024.0;
    [scaled.floor() / 1024.0, scaled.fract()]
}

pub fn decode(encoded: [f32; 2], range: f32) -> Option<f32> {
    (encoded[0] < NOTHING).then(|| (encoded[0] + encoded[1] / 1024.0) * range)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::sunlight::LitSurface;
    use crate::tool::room::{Room, RoomSlot};

    fn sun(altitude: f32, azimuth: f32) -> Vec3 {
        crate::common::sky::SunPosition { altitude, azimuth }.toward()
    }

    /// A room with a sky ceiling, and a closed room beside it with a roof.
    fn courtyard() -> (Vec<Face>, Vec<bool>) {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(10.0, 6.0, 10.0)), Room::new(Vec3::new(10.0, 0.0, 0.0), Vec3::new(20.0, 3.0, 10.0))];
        let mut faces = Vec::new();
        let mut sky = Vec::new();
        for index in 0..rooms.len() {
            for face in crate::common::world_surface::room_share(&rooms, index) {
                sky.push(index == 0 && RoomSlot::of(face.plane.normal) == RoomSlot::Ceiling);
                faces.push(face);
            }
        }
        (faces, sky)
    }

    #[test]
    fn only_solid_faces_turned_away_from_the_sun_cast() {
        let (faces, sky) = courtyard();
        let toward = sun(60.0, 135.0);
        for (face, is_sky) in faces.iter().zip(&sky) {
            let expected = !is_sky && face.plane.normal.dot(toward) < 0.0;
            assert_eq!(casts(face, *is_sky, toward), expected);
        }
        let floor = faces.iter().position(|face| face.plane.normal.y > 0.9).unwrap();
        assert!(!casts(&faces[floor], false, toward), "a floor faces the sun");
    }

    #[test]
    fn the_frame_covers_the_sky_and_projects_onto_its_own_camera() {
        let (faces, sky) = courtyard();
        let toward = sun(60.0, 135.0);
        let skies: Vec<&Face> = faces.iter().zip(&sky).filter(|(_, sky)| **sky).map(|(face, _)| face).collect();
        let frame = SunFrame::of(toward, skies.iter().copied(), &faces).unwrap();
        for vertex in skies.iter().flat_map(|face| &face.vertices) {
            let (at, depth) = frame.project(*vertex);
            let n = frame.texels as f32;
            assert!(at.min_element() > 0.0 && at.max_element() < n, "{at} outside the map");
            assert!(depth > 0.0 && depth < frame.range);
        }
        // The camera's right and up are the map's `u` and `v`.
        let camera = frame.camera();
        assert!(camera.right().dot(frame.u) > 0.999);
        assert!(camera.up().dot(frame.v) > 0.999);
        assert!(camera.forward().dot(-toward) > 0.999);
        let (middle, depth) = frame.project(camera.translation);
        assert!((middle - Vec2::splat(frame.texels as f32 / 2.0)).length() < 1e-2);
        assert!(depth.abs() < 1e-3);
    }

    /// Whether the sun map's rule lights `p`: inside the map, and no caster toward the sun.
    fn lit_by_the_map(faces: &[Face], sky: &[bool], toward: Vec3, p: Vec3) -> bool {
        let skies = faces.iter().zip(sky).filter(|(_, sky)| **sky).map(|(face, _)| face);
        let Some(frame) = SunFrame::of(toward, skies, faces) else { return false };
        let (at, _) = frame.project(p);
        let inside = at.min_element() >= 0.0 && at.max_element() < frame.texels as f32;
        inside
            && !faces.iter().zip(sky).any(|(face, is_sky)| {
                casts(face, *is_sky, toward) && crate::common::world_surface::meets(face, p, toward).is_some()
            })
    }

    fn faces_of(rooms: &[Room], sky: impl Fn(usize, RoomSlot) -> bool) -> (Vec<Face>, Vec<bool>) {
        let (mut faces, mut skies) = (Vec::new(), Vec::new());
        for index in 0..rooms.len() {
            for face in crate::common::world_surface::room_share(rooms, index) {
                skies.push(sky(index, RoomSlot::of(face.plane.normal)));
                faces.push(face);
            }
        }
        (faces, skies)
    }

    /// A courtyard open to the sky with a low room off its east side, the sun low in the west:
    /// light comes through the opening onto the near part of the room's floor and not the far part.
    #[test]
    fn the_sun_comes_through_an_opening_and_stops_at_its_edge() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0)), Room::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(8.0, 2.0, 4.0))];
        let (faces, sky) = faces_of(&rooms, |index, slot| index == 0 && slot == RoomSlot::Ceiling);
        let toward = sun(45.0, 270.0);
        let floor = |x| lit_by_the_map(&faces, &sky, toward, Vec3::new(x, 0.01, 2.0));
        assert!(floor(5.0), "through the opening and out of the courtyard's sky");
        assert!(!floor(7.0), "under the low room's own ceiling");
    }

    /// Only the sky lets light in: the same opening into a courtyard with a solid roof has no map.
    #[test]
    fn an_opening_into_a_roofed_room_lets_nothing_in() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0)), Room::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(8.0, 2.0, 4.0))];
        let (faces, sky) = faces_of(&rooms, |_, _| false);
        assert!(!lit_by_the_map(&faces, &sky, sun(45.0, 270.0), Vec3::new(5.0, 0.01, 2.0)));
    }

    /// A room hanging in the void over a skylight shades it.
    #[test]
    fn a_room_above_a_skylight_shades_it() {
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0)), Room::new(Vec3::new(-2.0, 8.0, -2.0), Vec3::new(6.0, 10.0, 6.0))];
        let (faces, sky) = faces_of(&rooms, |index, slot| index == 0 && slot == RoomSlot::Ceiling);
        let p = Vec3::new(2.0, 0.01, 2.0);
        assert!(!lit_by_the_map(&faces, &sky, Vec3::Y, p));
        assert!(LitSurface::from_faces(faces, sky).sees_sun(p, Vec3::Y), "the old rule changed too");
    }

    #[test]
    fn no_sky_is_no_map() {
        let (faces, _) = courtyard();
        assert!(SunFrame::of(sun(60.0, 135.0), [], &faces).is_none());
    }

    #[test]
    fn depth_survives_its_encoding() {
        for depth in [0.0, 0.001, 3.25, 99.99, 250.0] {
            let range = 300.0;
            let [r, g] = encode(depth, range);
            let (r, g) = (half::f16::from_f32(r).to_f32(), half::f16::from_f32(g).to_f32());
            let back = decode([r, g], range).unwrap();
            assert!((back - depth).abs() < 0.002, "{depth} came back as {back}");
        }
        assert_eq!(decode([NOTHING, 0.0], 300.0), None);
    }

    /// The map's rule against the ray caster's: a point the ray caster calls sunlit has no caster
    /// between it and the sun.
    #[test]
    fn a_point_the_rays_find_sunlit_has_no_caster_toward_the_sun() {
        let (faces, sky) = courtyard();
        let toward = sun(60.0, 135.0);
        let surface = LitSurface::from_faces(faces.clone(), sky.clone());
        let casters: Vec<&Face> = faces.iter().zip(&sky).filter(|(face, is_sky)| casts(face, **is_sky, toward)).map(|(face, _)| face).collect();
        let mut checked = 0;
        for x in 0..40 {
            for z in 0..20 {
                let p = Vec3::new(0.25 + x as f32 * 0.5, 0.05, 0.25 + z as f32 * 0.5);
                let blocked = casters.iter().any(|face| crate::common::decal::hit_tagged([(*face, true)], p, toward, 1000.0).is_some());
                assert_eq!(surface.sees_sun(p, toward), !blocked, "{p}");
                checked += 1;
            }
        }
        assert_eq!(checked, 800);
    }

    #[test]
    fn the_fine_frame_follows_the_view_in_whole_texels() {
        let (faces, sky) = courtyard();
        let toward = sun(50.0, 30.0);
        let frame = SunFrame::of(toward, faces.iter().zip(&sky).filter(|(_, s)| **s).map(|(f, _)| f), &faces).expect("a map");
        let view = Vec3::new(4.3, 1.7, 6.1);
        let fine = frame.fine(view);
        assert_eq!((fine.toward, fine.near, fine.range), (frame.toward, frame.near, frame.range));
        let texel = fine.texel();
        assert!((texel - 0.0146).abs() < 0.001, "{texel}");
        let (at, _) = fine.project(view);
        let middle = FINE_TEXELS as f32 / 2.0;
        assert!((at - middle).abs().max_element() <= 1.0, "the view is at {at}, not near the middle");
        for step in [0.004, 0.013, 0.5] {
            let moved = frame.fine(view + Vec3::new(step, 0.0, step));
            let shift = Vec2::new(moved.left - fine.left, moved.top - fine.top) / texel;
            assert!((shift - shift.round()).abs().max_element() < 1e-3, "moved by {shift} texels");
        }
    }

    #[test]
    fn the_fine_map_fades_out_over_the_last_meter() {
        assert_eq!(fine_weight(0.0), 1.0);
        assert_eq!(fine_weight(FINE_REACH - FINE_FADE), 1.0);
        assert!((fine_weight(FINE_REACH - FINE_FADE / 2.0) - 0.5).abs() < 1e-5);
        assert_eq!(fine_weight(FINE_REACH), 0.0);
        assert_eq!(fine_weight(40.0), 0.0);
    }
}
