//! Rooms drawn as a floor plan: a sketch whose corners are `PointRef`s,
//! arranged into regions the way a prop's sketch is, each named region stood
//! up between two heights. See `documentation/footprint-rooms.md`.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::ray::ray_intersects_aabb;
use crate::common::PointResolutionError;
use crate::common::world_surface::Fill;
use crate::editor::editable::{insert_if_changed, AxisRef, Feature, FeatureId, FeatureTrait, OwnBase, PointRef, BROKEN};
use crate::editor::mirror::Mirroring;
use crate::get;
use crate::prop::region::{arrange, Arrangement, Note, Region};
use crate::prop::sketch::{region_label, Sketch, SketchEntity, SketchId, SketchPoint, SketchRegion};
use crate::material::picker::material_button;
use crate::tool::room::{Block, Room, RoomSlot, RoomSurfaces};

/// A height a new footprint stands to before anybody sets one.
pub const DEFAULT_HEIGHT: f32 = 3.0;

/// The lowest a ceiling may be dragged to over its floor.
pub const MIN_HEIGHT: f32 = 0.1;

pub const LINE_COLOR: Color = Color::srgb_u8(200, 200, 120);

/// How far above the origin its handle stands, in meters, so it is not on top
/// of the first corner's; never more than half the height, so it stays under
/// the ceiling's.
pub const ORIGIN_HANDLE_RISE: f32 = 0.5;

/// A corner naming no feature is measured from the footprint's origin, so
/// moving the origin moves it. An absolute axis on one is a place in the
/// world, turned into an offset from the origin when it is next resolved.
#[derive(Clone, Serialize, Deserialize)]
pub struct Corner {
    pub id: SketchId,
    /// Read for `x` and `z`; its `y` is the floor's business.
    pub at: PointRef,
}

impl Corner {
    /// Turns any absolute axis into the same place measured from `origin`.
    fn measure_from(&mut self, origin: Vec3) {
        if self.at.base.is_some() {
            return;
        }
        for (axis, from) in [(&mut self.at.x, origin.x), (&mut self.at.z, origin.z)] {
            if !axis.is_relative() {
                axis.into_relative(from);
            }
        }
        if !self.at.y.is_relative() {
            self.at.y = AxisRef::relative(0.0);
        }
    }
}

/// A sketch line, as the map writes it. Not [`SketchEntity`]: that is
/// internally tagged, which RON writes with its struct name and then cannot
/// read back.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub id: SketchId,
    pub a: SketchId,
    pub b: SketchId,
    /// Drawn and snapped to, never part of a region.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
}

/// A corner of a chain being added: a new one, or one already on the
/// footprint, which is how a chain joins what is there.
#[derive(Clone)]
pub enum ChainCorner {
    New(PointRef),
    Existing(SketchId),
}

/// A region of the footprint as it is arranged now, for the inspector.
#[derive(Clone, Debug)]
pub struct RegionNow {
    pub region: Region,
    /// World `x`/`z`.
    pub inside: Vec2,
    /// The entry standing it up, if one does.
    pub room: Option<SketchId>,
}

/// Why part of a footprint stands nothing up.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// A region entry it names that no longer resolves: a bounding line gone.
    Lost(SketchId),
    Note(Note),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(from = "FootprintFile")]
pub struct FootprintRoom {
    /// The footprint's own origin: its `y` is the floor, and every corner
    /// naming no feature is measured from it, so moving it moves the plan.
    origin: PointRef,
    /// Meters from the floor up to the ceiling, read through `height()`, which keeps it at least
    /// `MIN_HEIGHT`.
    height: crate::common::field::Field<f32>,
    /// Shared by corners, lines and region entries, and never reused, so a
    /// region naming a line cannot be handed another.
    next_id: u32,
    corners: Vec<Corner>,
    lines: Vec<Line>,
    /// Hints in world `x`/`z`.
    regions: Vec<SketchRegion>,
    /// Region entries stood up as rooms.
    rooms: Vec<SketchId>,
    /// Shared by every room it stands up.
    #[serde(default, skip_serializing_if = "RoomSurfaces::is_empty")]
    surfaces: RoomSurfaces,
    #[serde(skip)]
    resolved_origin: Vec3,
    #[serde(skip)]
    resolved_corners: Vec<(SketchId, Vec2)>,
    #[serde(skip)]
    resolved: Vec<Room>,
    #[serde(skip)]
    problems: Vec<Problem>,
    #[serde(skip)]
    entity: Option<Entity>,
    #[serde(skip)]
    room_entities: Vec<Entity>,
}

/// A footprint as a file has it. One written before the origin has a `floor`
/// instead, read for `y` only, and its corners in the world: its origin is the
/// global origin at that floor, from which those corners measure the same.
#[derive(Deserialize)]
#[serde(rename = "FootprintRoom")]
struct FootprintFile {
    #[serde(default, deserialize_with = "present")]
    origin: Option<PointRef>,
    #[serde(default, deserialize_with = "present")]
    floor: Option<PointRef>,
    height: crate::common::field::Field<f32>,
    next_id: u32,
    corners: Vec<Corner>,
    lines: Vec<Line>,
    regions: Vec<SketchRegion>,
    rooms: Vec<SketchId>,
    #[serde(default)]
    surfaces: RoomSurfaces,
}

/// A field written bare, as a struct field is, rather than as RON's `Some(..)`; absent is `None`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<PointRef>, D::Error> {
    PointRef::deserialize(deserializer).map(Some)
}

impl From<FootprintFile> for FootprintRoom {
    fn from(file: FootprintFile) -> Self {
        let mut corners = file.corners;
        let origin = match (file.origin, file.floor) {
            (Some(origin), _) => origin,
            (None, floor) => {
                let mut origin = floor.unwrap_or_else(|| PointRef::absolute(0.0, 0.0, 0.0));
                origin.x = AxisRef::absolute(0.0);
                origin.z = AxisRef::absolute(0.0);
                for corner in &mut corners {
                    corner.measure_from(Vec3::ZERO);
                }
                origin
            }
        };
        Self { next_id: file.next_id, corners, lines: file.lines, regions: file.regions, rooms: file.rooms, height: file.height, ..Self::new(origin, 0.0).with_surfaces(file.surfaces) }
    }
}

impl FootprintRoom {
    /// `origin`'s `y` is the floor.
    pub fn new(origin: PointRef, height: f32) -> Self {
        Self {
            origin,
            height: crate::common::field::Field::of(&height),
            next_id: 0,
            corners: Vec::new(),
            lines: Vec::new(),
            regions: Vec::new(),
            rooms: Vec::new(),
            surfaces: RoomSurfaces::default(),
            resolved_origin: Vec3::ZERO,
            resolved_corners: Vec::new(),
            resolved: Vec::new(),
            problems: Vec::new(),
            entity: None,
            room_entities: Vec::new(),
        }
    }

    pub fn with_surfaces(mut self, surfaces: RoomSurfaces) -> Self {
        self.surfaces = surfaces;
        self
    }

    fn take_id(&mut self) -> SketchId {
        let id = SketchId(self.next_id);
        self.next_id += 1;
        id
    }

    /// A corner at `at`: a place in the world, measured from the origin once
    /// resolved, or a point of another feature.
    pub fn add_corner(&mut self, at: PointRef) -> SketchId {
        let id = self.take_id();
        self.corners.push(Corner { id, at });
        id
    }

    /// A corner `offset` (`x`/`z`) from the origin, which moves with it.
    pub fn add_local_corner(&mut self, offset: Vec2) -> SketchId {
        let id = self.take_id();
        let at = PointRef {
            x: AxisRef::relative(offset.x),
            y: AxisRef::relative(0.0),
            z: AxisRef::relative(offset.y),
            // So a drag before the next resolve is measured from the origin.
            resolved_reference: Some(self.resolved_origin),
            ..PointRef::absolute(0.0, 0.0, 0.0)
        };
        self.corners.push(Corner { id, at });
        id
    }

    pub fn add_line(&mut self, a: SketchId, b: SketchId) -> SketchId {
        let id = self.take_id();
        self.lines.push(Line { id, a, b, construction: false });
        id
    }

    /// Stand up the region under `at` (world `x`/`z`) as a room. Needs the
    /// corners resolved; `false` when nothing is enclosed there.
    pub fn name_region_at(&mut self, at: Vec2) -> bool {
        let (mut sketch, origin) = self.local_sketch();
        let arrangement = arrange(&sketch);
        let Some(region) = arrangement.region_at(at - origin) else { return false };
        let id = sketch.adopt_region(region);
        self.absorb(sketch, origin);
        if !self.rooms.contains(&id) {
            self.rooms.push(id);
        }
        true
    }

    pub fn rooms(&self) -> &[Room] {
        &self.resolved
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn floor_height(&self) -> f32 {
        self.resolved_origin.y
    }

    /// The origin as last resolved, on the floor.
    pub fn origin_point(&self) -> Vec3 {
        self.resolved_origin
    }

    /// Where the origin's handle stands.
    pub fn origin_handle_point(&self) -> Vec3 {
        self.resolved_origin + Vec3::Y * ORIGIN_HANDLE_RISE.min(self.height() * 0.5)
    }

    pub fn height(&self) -> f32 {
        self.height.get().max(MIN_HEIGHT)
    }

    /// Every resolved corner, on the floor.
    pub fn corner_points(&self) -> impl Iterator<Item = (SketchId, Vec3)> + '_ {
        self.resolved_corners.iter().map(|(id, at)| (*id, Vec3::new(at.x, self.resolved_origin.y, at.y)))
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Lines through `chain` in order, corners added for the new ones, and
    /// closed back to its first if `closed`. Then every region a new line
    /// bounds that no room of this footprint already covers is stood up: a
    /// loop drawn outside is a new room, one drawn inside is a pillar, and a
    /// line drawn across a room divides nothing, since a named region cut in
    /// two is still found whole. Needs the corners resolved, and resolves
    /// them again after.
    pub fn add_chain(&mut self, chain: &[ChainCorner], closed: bool, features: &HashMap<FeatureId, Feature>) {
        let ids: Vec<SketchId> = chain
            .iter()
            .map(|corner| match corner {
                ChainCorner::New(at) => self.add_corner(at.clone()),
                ChainCorner::Existing(id) => *id,
            })
            .collect();
        let mut new_lines = Vec::new();
        let ends = if closed { ids.len() } else { ids.len().saturating_sub(1) };
        for i in 0..ends {
            let (a, b) = (ids[i], ids[(i + 1) % ids.len()]);
            if a != b {
                new_lines.push(self.add_line(a, b));
            }
        }
        let covered = self.resolved.clone();
        self.resolve_references(features);

        let (mut sketch, origin) = self.local_sketch();
        let arrangement = arrange(&sketch);
        for region in &arrangement.regions {
            let inside = region.inside_point() + origin;
            let bounded_by_new = region.name.bounds.iter().any(|bound| new_lines.contains(&bound.entity));
            let already = covered.iter().any(|room| room.contains(Vec3::new(inside.x, room.floor, inside.y)));
            if bounded_by_new && !already {
                let id = sketch.adopt_region(region);
                if !self.rooms.contains(&id) {
                    self.rooms.push(id);
                }
            }
        }
        self.absorb(sketch, origin);
        self.resolve_rooms();
    }

    /// The regions the lines make now, and which of them are rooms.
    pub fn regions_now(&self) -> Vec<RegionNow> {
        let (sketch, origin) = self.local_sketch();
        let arrangement = arrange(&sketch);
        let named: Vec<(SketchId, Region)> = self
            .rooms
            .iter()
            .filter_map(|id| {
                let entry = sketch.region(*id)?;
                Some((*id, arrangement.resolve(&entry.name(), Vec2::from_array(entry.hint))?))
            })
            .collect();
        arrangement
            .regions
            .iter()
            .map(|region| {
                let inside = region.inside_point();
                // A named region split by a line is both its pieces.
                let room = named.iter().find(|(_, whole)| whole.contains(inside)).map(|(id, _)| *id);
                RegionNow { region: region.clone(), inside: inside + origin, room }
            })
            .collect()
    }

    /// Stand the region at `inside` (world `x`/`z`) up as a room, or stop
    /// standing up whichever room covers it.
    pub fn set_room_at(&mut self, inside: Vec2, room: bool) {
        if room {
            self.name_region_at(inside);
        } else if let Some(id) = self.regions_now().into_iter().find(|r| r.region.contains(inside - self.sketch_origin())).and_then(|r| r.room) {
            self.forget_room(id);
        }
        self.resolve_rooms();
    }

    /// Stop standing up the entry `id`, and drop the entry if nothing else
    /// names it.
    pub fn forget_room(&mut self, id: SketchId) {
        self.rooms.retain(|room| *room != id);
        let rooms = self.rooms.clone();
        self.regions.retain(|region| !region.label.is_empty() || rooms.contains(&region.id));
        self.resolve_rooms();
    }

    /// Take a line away, and any corner no line uses any more. A room it
    /// bounded is lost, and says so, rather than being guessed at.
    pub fn remove_line(&mut self, id: SketchId) {
        self.lines.retain(|line| line.id != id);
        let used: Vec<SketchId> = self.lines.iter().flat_map(|line| [line.a, line.b]).collect();
        self.corners.retain(|corner| used.contains(&corner.id));
        self.resolved_corners.retain(|(corner, _)| used.contains(corner));
        self.resolve_rooms();
    }

    /// Put corner `id` at `at` (world `x`/`z`), through its `PointRef`, so one
    /// measured from another feature stays measured from it.
    pub fn drag_corner(&mut self, id: SketchId, at: Vec2) -> bool {
        let Some(corner) = self.corners.iter_mut().find(|corner| corner.id == id) else { return false };
        let moved_x = corner.at.drag_axis(0, at.x);
        let moved_z = corner.at.drag_axis(2, at.y);
        moved_x || moved_z
    }

    /// Put the origin at `at` (world `x`/`z`), carrying every corner measured
    /// from it.
    pub fn drag_origin(&mut self, at: Vec2) -> bool {
        let moved_x = self.origin.drag_axis(0, at.x);
        let moved_z = self.origin.drag_axis(2, at.y);
        moved_x || moved_z
    }

    /// Measure corner `id` from the origin, keeping where it resolves.
    fn measure_from_origin(&mut self, id: SketchId) -> bool {
        let Some(at) = self.corner_at(id) else { return false };
        let origin = self.resolved_origin;
        let Some(corner) = self.corners.iter_mut().find(|corner| corner.id == id) else { return false };
        corner.at.base = None;
        corner.at.x = AxisRef::relative(at.x - origin.x);
        corner.at.y = AxisRef::relative(0.0);
        corner.at.z = AxisRef::relative(at.y - origin.z);
        corner.at.resolved_reference = Some(origin);
        true
    }

    fn corner_by_key(&self, key: &str) -> Option<SketchId> {
        self.corners
            .iter()
            .find(|corner| key == format!("corner#{}", corner.id.0) || key == Self::corner_label(corner.id))
            .map(|corner| corner.id)
    }

    fn is_origin_key(key: &str) -> bool {
        matches!(key, "origin" | "floor") || key == get!("editor.features.footprint_room.origin")
    }

    fn resolve_origin(&mut self, features: &HashMap<FeatureId, Feature>) {
        if let Ok(origin) = self.origin.resolve(features) {
            self.resolved_origin = origin;
        }
    }

    /// Where the arrangement measures from: the first corner.
    fn sketch_origin(&self) -> Vec2 {
        self.resolved_corners.first().map_or(Vec2::ZERO, |(_, at)| *at)
    }

    /// The resolved corners as a prop sketch, relative to the first corner.
    /// The region code's tolerance is absolute and chosen for a prop; the
    /// tests far from the origin pass without this, but it costs nothing and
    /// keeps the numbers the arrangement sees the size of the plan.
    fn local_sketch(&self) -> (Sketch, Vec2) {
        let origin = self.sketch_origin();
        let sketch = Sketch {
            next_id: self.next_id,
            points: self
                .resolved_corners
                .iter()
                .map(|(id, at)| SketchPoint::new(*id, *at - origin))
                .collect(),
            entities: self
                .lines
                .iter()
                .map(|line| SketchEntity::Line { id: line.id, a: line.a, b: line.b, construction: line.construction })
                .collect(),
            regions: self
                .regions
                .iter()
                .map(|region| SketchRegion { hint: (Vec2::from_array(region.hint) - origin).to_array(), ..region.clone() })
                .collect(),
        };
        (sketch, origin)
    }

    /// Take back what a sketch edit changed: lines, region entries and the id
    /// counter. Points are not taken back; corners are `PointRef`s.
    fn absorb(&mut self, sketch: Sketch, origin: Vec2) {
        self.next_id = sketch.next_id;
        self.lines = sketch
            .entities
            .into_iter()
            // A footprint is lines; its tool draws nothing else.
            .filter_map(|entity| match entity {
                SketchEntity::Line { id, a, b, construction } => Some(Line { id, a, b, construction }),
                _ => None,
            })
            .collect();
        self.regions = sketch
            .regions
            .into_iter()
            .map(|region| SketchRegion { hint: (Vec2::from_array(region.hint) + origin).to_array(), ..region })
            .collect();
    }

    fn resolve_rooms(&mut self) {
        let (sketch, origin) = self.local_sketch();
        let arrangement: Arrangement = arrange(&sketch);
        self.problems = arrangement.notes.iter().cloned().map(Problem::Note).collect();
        let (floor, ceiling) = (self.resolved_origin.y, self.resolved_origin.y + self.height());
        let shifted = |points: &[Vec2]| points.iter().map(|p| *p + origin).collect::<Vec<_>>();
        self.resolved = self
            .rooms
            .iter()
            .filter_map(|id| {
                let found = sketch
                    .region(*id)
                    .and_then(|entry| arrangement.resolve(&entry.name(), Vec2::from_array(entry.hint)));
                if found.is_none() {
                    self.problems.push(Problem::Lost(*id));
                }
                let region = found?;
                Some(Room::with_holes(shifted(&region.outer), region.holes.iter().map(|h| shifted(h)).collect(), floor, ceiling))
            })
            .collect();
    }

    fn corner_at(&self, id: SketchId) -> Option<Vec2> {
        self.resolved_corners.iter().find(|(corner, _)| *corner == id).map(|(_, at)| *at)
    }

    fn corner_label(id: SketchId) -> String {
        get!("editor.features.footprint_room.corner", "id", id)
    }

    fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let (low, high) = self
            .resolved_corners
            .iter()
            .fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(lo, hi), (_, p)| (lo.min(*p), hi.max(*p)));
        (low.x <= high.x).then(|| {
            (
                Vec3::new(low.x, self.resolved_origin.y, low.y),
                Vec3::new(high.x, self.resolved_origin.y + self.height(), high.y),
            )
        })
    }

    /// `edges` colors the prisms; the drawn lines are always `LINE_COLOR`.
    pub fn draw(&self, gizmos: &mut Gizmos, edges: Color) {
        let at = |p: Vec2| Vec3::new(p.x, self.resolved_origin.y, p.y);
        for line in &self.lines {
            if let (Some(a), Some(b)) = (self.corner_at(line.a), self.corner_at(line.b)) {
                gizmos.line(at(a), at(b), LINE_COLOR);
            }
        }
        for room in &self.resolved {
            for (a, b) in room.edges() {
                gizmos.line(a, b, edges);
            }
        }
    }

    /// One child per prism, re-applied rather than respawned: a respawned room
    /// is rebaked every frame of a drag.
    pub fn stand_up(&mut self, commands: &mut Commands, entity: Entity, fill: Fill) {
        commands.entity(entity).insert_if_new((Transform::IDENTITY, Visibility::Inherited));
        for surplus in self.room_entities.drain(self.resolved.len().min(self.room_entities.len())..) {
            commands.entity(surplus).despawn();
        }
        for (index, room) in self.resolved.iter().enumerate() {
            let child = match self.room_entities.get(index) {
                Some(child) => *child,
                None => {
                    let child = commands.spawn(ChildOf(entity)).id();
                    self.room_entities.push(child);
                    child
                }
            };
            let mut child = commands.entity(child);
            match fill {
                Fill::Solid => insert_if_changed(&mut child, Block(room.clone())),
                Fill::Air => insert_if_changed(&mut child, room.clone()),
            };
            insert_if_changed(&mut child, self.surfaces.clone());
        }
    }

    fn problem_text(&self, problem: &Problem) -> String {
        let (sketch, _) = self.local_sketch();
        match problem {
            Problem::Lost(id) => get!("editor.features.footprint_room.lost", "region", region_label(&sketch, *id)),
            Problem::Note(Note::Open(line)) => get!("editor.features.footprint_room.open", "line", line),
            Problem::Note(Note::ZeroLength(line)) => get!("editor.features.footprint_room.zero_length", "line", line),
            Problem::Note(Note::Coincident(a, b)) => get!("editor.features.footprint_room.coincident", "a", a, "b", b),
            Problem::Note(Note::MissingPoint(line)) => get!("editor.features.footprint_room.missing_point", "line", line),
        }
    }
}

#[typetag::serde(name = "footprint_room")]
impl FeatureTrait for FootprintRoom {
    fn painted(&self) -> Vec<&crate::common::material_ref::MaterialRef> {
        self.surfaces.painted()
    }

    fn painted_mut(&mut self) -> Vec<&mut crate::common::material_ref::MaterialRef> {
        self.surfaces.painted_mut()
    }

    fn defined_above(&self) -> Option<&crate::common::map_materials::MapMaterials> {
        Some(&self.surfaces.defined)
    }

    fn defined_above_mut(&mut self) -> Option<&mut crate::common::map_materials::MapMaterials> {
        Some(&mut self.surfaces.defined)
    }

    fn get_point(&self, key: &str) -> Result<Vec3, PointResolutionError> {
        if key == "origin" {
            return Ok(self.resolved_origin);
        }
        if key.is_empty() || key == "floor" {
            return self
                .resolved
                .first()
                .map(Room::floor_point)
                .ok_or(PointResolutionError::NoSuchPoint);
        }
        let (corner, up) = match key.strip_suffix(".ceiling") {
            Some(corner) => (corner, self.height()),
            None => (key, 0.0),
        };
        let id = corner
            .strip_prefix("corner#")
            .and_then(|id| id.parse().ok())
            .ok_or(PointResolutionError::NoSuchPoint)?;
        let at = self.corner_at(SketchId(id)).ok_or(PointResolutionError::NoSuchPoint)?;
        Ok(Vec3::new(at.x, self.resolved_origin.y + up, at.y))
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, features: &HashMap<FeatureId, Feature>, prior_feature_order: &[FeatureId], retarget_request: &mut Option<String>) -> bool {
        let mut changed = false;
        for problem in &self.problems {
            ui.colored_label(BROKEN, self.problem_text(problem));
        }
        let label = get!("editor.features.footprint_room.height");
        changed |= crate::common::field_edit::number_edit(ui, &mut self.height, &label, crate::common::field_edit::Look::meters().within(MIN_HEIGHT..=f32::MAX));

        ui.label(get!("editor.features.room.materials"));
        let defined = crate::editor::map_material::defined_by(features, prior_feature_order);
        egui::Grid::new("footprint_materials").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
            for slot in RoomSlot::ALL {
                ui.label(get!(slot.name_key()));
                changed |= material_button(ui, self.surfaces.slot_mut(slot), true, &defined);
                ui.end_row();
            }
        });

        ui.separator();
        let origin_label = get!("editor.features.footprint_room.origin");
        if self.origin.editor_ui(ui, &origin_label, features, prior_feature_order, retarget_request) {
            // Before the corners' widgets, which offer the origin as a base.
            self.resolve_references(features);
            changed = true;
        }

        ui.separator();
        ui.label(egui::RichText::new(get!("editor.features.footprint_room.regions")).strong());
        let mut toggled = None;
        for (n, now) in self.regions_now().iter().enumerate() {
            let mut room = now.room.is_some();
            let label = get!("editor.features.footprint_room.region", "n", n + 1, "area", format!("{:.2}", now.region.area()));
            if ui.checkbox(&mut room, label).changed() {
                toggled = Some((now.inside, room));
            }
        }
        if let Some((inside, room)) = toggled {
            self.set_room_at(inside, room);
            changed = true;
        }

        ui.separator();
        ui.label(egui::RichText::new(get!("editor.features.footprint_room.lines")).strong());
        let mut removed = None;
        for line in &self.lines {
            ui.horizontal(|ui| {
                if ui.small_button("✕").clicked() {
                    removed = Some(line.id);
                }
                ui.label(get!("editor.features.footprint_room.line", "id", line.id, "a", Self::corner_label(line.a), "b", Self::corner_label(line.b)));
            });
        }
        if let Some(line) = removed {
            self.remove_line(line);
            changed = true;
        }

        let origin = self.resolved_origin;
        for corner in &mut self.corners {
            ui.separator();
            // "None" leaves the corner where it is in the world, which the next resolve measures from
            // the origin again.
            let mut from_origin = corner.at.base.is_none();
            changed |= corner.at.editor_ui_with_own(ui, &Self::corner_label(corner.id), features, prior_feature_order, retarget_request, Some(OwnBase {
                label: &origin_label,
                point: origin,
                active: &mut from_origin,
            }));
        }
        if changed {
            self.resolve_references(features);
        }
        changed
    }

    fn type_name(&self) -> String {
        get!("editor.features.footprint_room.title")
    }

    fn tool(&self) -> Option<crate::tool::Tools> { Some(crate::tool::Tools::Footprint) }
    fn transmogrify(&self, into: &crate::tool::Tools) -> Option<Box<dyn FeatureTrait>> {
        Some(crate::editor::transmogrify::footprint_as(into, self.clone()))
    }
    fn type_key(&self) -> &'static str {
        "footprint_room"
    }
    fn picked_by(&self) -> crate::editor::editable::PickedBy { crate::editor::editable::PickedBy::Walls }

    fn debug_gizmos(&self, gizmos: &mut Gizmos) {
        self.draw(gizmos, Color::srgb_u8(100, 100, 100));
    }

    fn selected_gizmos(&self, gizmos: &mut Gizmos) {
        gizmos.line(self.resolved_origin, self.origin_handle_point(), Color::srgb_u8(120, 220, 230));
    }

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
        self.room_entities.clear();
    }

    fn apply_to_entity(&mut self, commands: &mut Commands, entity: Entity) {
        self.stand_up(commands, entity, Fill::Air);
    }

    fn resolve_references(&mut self, features: &HashMap<FeatureId, Feature>) {
        self.resolve_origin(features);
        let origin = self.resolved_origin;
        // A corner that does not resolve is left out, and the lines naming it
        // say so as missing points.
        self.resolved_corners = self
            .corners
            .iter_mut()
            .filter_map(|corner| {
                let at = if corner.at.base.is_none() {
                    corner.measure_from(origin);
                    Some(corner.at.resolve_from(origin))
                } else {
                    corner.at.resolve(features).ok()
                };
                at.map(|at| (corner.id, Vec2::new(at.x, at.z)))
            })
            .collect();
        self.resolve_rooms();
    }

    fn available_point_keys(&self) -> Vec<(String, String)> {
        let mut keys = vec![
            ("origin".to_string(), get!("editor.features.footprint_room.origin")),
            ("floor".to_string(), get!("editor.features.footprint_room.floor")),
        ];
        for corner in &self.corners {
            let label = Self::corner_label(corner.id);
            keys.push((format!("corner#{}", corner.id.0), label.clone()));
            keys.push((format!("corner#{}.ceiling", corner.id.0), get!("editor.features.footprint_room.ceiling_of", "corner", label)));
        }
        keys
    }

    fn reference_points_for_ray(&self, ray: &Ray3d) -> Vec<(String, Vec3)> {
        let Some((min, max)) = self.bounds() else { return vec![] };
        let padding = Vec3::splat(0.25);
        if !ray_intersects_aabb(ray, min - padding, max + padding) {
            return vec![];
        }
        self.available_point_keys()
            .into_iter()
            .filter_map(|(key, _)| self.get_point(&key).ok().map(|v| (key, v)))
            .collect()
    }

    fn point_refs(&self) -> Vec<&PointRef> {
        std::iter::once(&self.origin).chain(self.corners.iter().map(|corner| &corner.at)).collect()
    }

    fn own_fields(&self) -> Vec<&dyn crate::common::field::AnyField> {
        vec![&self.height]
    }

    fn own_fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> {
        vec![&mut self.height]
    }

    fn point_refs_mut(&mut self) -> Vec<&mut PointRef> {
        std::iter::once(&mut self.origin).chain(self.corners.iter_mut().map(|corner| &mut corner.at)).collect()
    }

    fn get_point_ref(&self, key: &str) -> Option<&PointRef> {
        if Self::is_origin_key(key) {
            return Some(&self.origin);
        }
        let id = self.corner_by_key(key)?;
        self.corners.iter().find(|corner| corner.id == id).map(|corner| &corner.at)
    }

    fn get_point_ref_mut(&mut self, key: &str) -> Option<&mut PointRef> {
        if Self::is_origin_key(key) {
            return Some(&mut self.origin);
        }
        let id = self.corner_by_key(key)?;
        self.corners.iter_mut().find(|corner| corner.id == id).map(|corner| &mut corner.at)
    }

    fn own_bases(&self, point_ref_key: &str) -> Vec<(String, Vec3)> {
        match self.corner_by_key(point_ref_key) {
            Some(_) => vec![("origin".into(), self.resolved_origin)],
            None => Vec::new(),
        }
    }

    fn rebase_on_own(&mut self, point_ref_key: &str, base: &str) -> bool {
        match self.corner_by_key(point_ref_key) {
            Some(id) if base == "origin" => self.measure_from_origin(id),
            _ => false,
        }
    }

    fn rooms(&self) -> Vec<Room> {
        self.resolved.clone()
    }

    fn footprint(&self) -> Option<&FootprintRoom> {
        Some(self)
    }

    fn footprint_mut(&mut self) -> Option<&mut FootprintRoom> {
        Some(self)
    }

    /// The floor (`is_max` false) or the ceiling, on `y`; a footprint has no
    /// other face to drag. The ceiling is a height above the floor, so moving
    /// the floor carries it.
    fn drag_handle(&mut self, is_max: bool, axis: u8, new_world_value: f32) -> bool {
        if axis != 1 {
            return false;
        }
        if is_max {
            let height = (new_world_value - self.resolved_origin.y).max(MIN_HEIGHT);
            let changed = self.height.literal() != Some(height);
            self.height = crate::common::field::Field::of(&height);
            changed
        } else {
            self.origin.drag_axis(1, new_world_value)
        }
    }

    fn mirror(&mut self, mirroring: &Mirroring) -> bool {
        let floor = self.resolved_origin.y;
        self.resolved_origin = mirroring.point(self.resolved_origin);
        let across = |p: Vec2| {
            let moved = mirroring.point(Vec3::new(p.x, floor, p.y));
            Vec2::new(moved.x, moved.z)
        };
        let loop_across = |points: &[Vec2]| points.iter().map(|p| across(*p)).collect::<Vec<_>>();
        self.resolved = self
            .resolved
            .iter()
            .map(|room| Room::with_holes(loop_across(room.footprint()), room.holes().iter().map(|h| loop_across(h)).collect(), room.floor, room.ceiling))
            .collect();
        for (_, at) in &mut self.resolved_corners {
            *at = across(*at);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corner(x: f32, z: f32) -> PointRef {
        PointRef::absolute(x, 0.0, z)
    }

    /// A closed loop through `points`, each a new corner.
    fn draw_loop(room: &mut FootprintRoom, points: &[(f32, f32)]) -> Vec<SketchId> {
        let ids: Vec<SketchId> = points.iter().map(|(x, z)| room.add_corner(corner(*x, *z))).collect();
        for i in 0..ids.len() {
            room.add_line(ids[i], ids[(i + 1) % ids.len()]);
        }
        ids
    }

    fn resolved(mut room: FootprintRoom) -> FootprintRoom {
        room.resolve_references(&HashMap::new());
        room
    }

    #[test]
    fn an_l_drawn_and_named_is_one_room_of_its_area() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 1.0, 0.0), 2.5);
        draw_loop(&mut room, &[(0.0, 0.0), (3.0, 0.0), (3.0, 1.0), (1.0, 1.0), (1.0, 3.0), (0.0, 3.0)]);
        let mut room = resolved(room);
        assert!(room.name_region_at(Vec2::new(0.5, 0.5)));
        let room = resolved(room);
        assert_eq!(room.rooms().len(), 1);
        assert!((room.rooms()[0].volume() - 5.0 * 2.5).abs() < 1e-4);
        assert_eq!((room.rooms()[0].floor, room.rooms()[0].ceiling), (1.0, 3.5));
        assert!(room.problems().is_empty(), "{:?}", room.problems());
    }

    #[test]
    fn a_loop_drawn_inside_is_a_pillar() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        draw_loop(&mut room, &[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
        draw_loop(&mut room, &[(1.5, 1.5), (2.5, 1.5), (2.5, 2.5), (1.5, 2.5)]);
        let mut room = resolved(room);
        assert!(room.name_region_at(Vec2::new(0.5, 0.5)));
        let room = resolved(room);
        assert_eq!(room.rooms()[0].holes().len(), 1);
        assert!((room.rooms()[0].volume() - 45.0).abs() < 1e-3);
    }

    /// Two squares overlapping make three regions; naming all three makes
    /// three rooms that the union joins back into one space.
    #[test]
    fn crossing_loops_split_into_regions() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        draw_loop(&mut room, &[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
        draw_loop(&mut room, &[(2.0, 2.0), (6.0, 2.0), (6.0, 6.0), (2.0, 6.0)]);
        let mut room = resolved(room);
        for at in [Vec2::new(1.0, 1.0), Vec2::new(3.0, 3.0), Vec2::new(5.0, 5.0)] {
            assert!(room.name_region_at(at), "nothing enclosed at {at}");
        }
        let room = resolved(room);
        assert_eq!(room.rooms().len(), 3);
        let total: f32 = room.rooms().iter().map(Room::volume).sum();
        assert!((total - (16.0 + 16.0 - 4.0) * 3.0).abs() < 1e-3);
    }

    #[test]
    fn a_region_whose_line_is_deleted_is_a_problem_and_no_room() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        draw_loop(&mut room, &[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
        let mut room = resolved(room);
        room.name_region_at(Vec2::new(1.0, 1.0));
        room.lines.pop();
        let room = resolved(room);
        assert!(room.rooms().is_empty());
        assert!(room.problems().iter().any(|p| matches!(p, Problem::Lost(_))), "{:?}", room.problems());
    }

    #[test]
    fn a_footprint_far_from_the_origin_still_makes_its_room() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        let (x, z) = (143.37, 87.91);
        draw_loop(&mut room, &[(x, z), (x + 7.3, z), (x + 7.3, z + 2.1), (x + 1.9, z + 2.1), (x + 1.9, z + 5.7), (x, z + 5.7)]);
        let mut room = resolved(room);
        assert!(room.name_region_at(Vec2::new(x + 0.5, z + 0.5)));
        let room = resolved(room);
        let expected = (7.3 * 2.1 + 1.9 * (5.7 - 2.1)) * 3.0;
        assert!((room.rooms()[0].volume() - expected).abs() < 1e-2, "{} of {expected}", room.rooms()[0].volume());
    }

    #[test]
    fn crossing_slanted_loops_far_from_the_origin_still_split() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        let center = Vec2::new(143.37, 87.91);
        let square = |at: Vec2, turn: f32| -> Vec<(f32, f32)> {
            (0..4)
                .map(|i| {
                    let angle = turn + i as f32 * std::f32::consts::FRAC_PI_2;
                    let p = at + Vec2::new(angle.cos(), angle.sin()) * 2.83;
                    (p.x, p.y)
                })
                .collect()
        };
        draw_loop(&mut room, &square(center, 0.3));
        draw_loop(&mut room, &square(center + Vec2::new(1.7, 1.1), 0.9));
        let mut room = resolved(room);
        for at in [center - Vec2::new(1.0, 0.8), center + Vec2::new(0.9, 0.6), center + Vec2::new(2.9, 2.3)] {
            assert!(room.name_region_at(at), "nothing enclosed at {at}");
        }
        let room = resolved(room);
        assert_eq!(room.rooms().len(), 3, "{:?}", room.problems());
        let total: f32 = room.rooms().iter().map(Room::volume).sum();
        let one = 2.0 * 2.83f32 * 2.83 * 3.0;
        assert!(total > one && total < 2.0 * one, "{total}");
    }

    #[test]
    fn a_corners_points_are_published_on_the_floor_and_ceiling() {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 2.0, 0.0), 3.0);
        let ids = draw_loop(&mut room, &[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0)]);
        let room = resolved(room);
        let key = format!("corner#{}", ids[1].0);
        assert_eq!(room.get_point(&key).unwrap(), Vec3::new(4.0, 2.0, 0.0));
        assert_eq!(room.get_point(&format!("{key}.ceiling")).unwrap(), Vec3::new(4.0, 5.0, 0.0));
    }

    #[test]
    fn a_mirrored_footprint_is_the_same_room_reflected() {
        let triangle = || {
            let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
            draw_loop(&mut room, &[(1.0, 0.0), (4.0, 0.0), (1.0, 3.0)]);
            let mut room = resolved(room);
            room.name_region_at(Vec2::new(1.5, 0.5));
            resolved(room)
        };
        let mut room = triangle();
        let mirror = crate::editor::mirror::Mirror::new(PointRef::absolute(0.0, 0.0, 0.0));
        assert!(room.mirror(&mirror.mirrorings().next().unwrap()));
        let mirrored = &room.rooms()[0];
        assert!((mirrored.volume() - 4.5 * 3.0).abs() < 1e-4, "inside out after mirroring");
        assert!(mirrored.bounds().1.x <= 0.0 || mirrored.bounds().0.z < 0.0, "not reflected: {:?}", mirrored.bounds());

        let mut turned = triangle();
        let quarter = crate::editor::mirror::Mirroring { motion: crate::editor::mirror::Motion::Turn(1), center: Vec3::ZERO };
        assert!(turned.mirror(&quarter));
        let turned = &turned.rooms()[0];
        assert!((turned.volume() - 4.5 * 3.0).abs() < 1e-4, "inside out after turning");
        assert!(turned.bounds().1.z <= 0.0, "not turned: {:?}", turned.bounds());
    }

    /// The point a corner names, moved, moves the wall.
    #[test]
    fn a_corner_measured_from_another_feature_follows_it() {
        use crate::editor::editable::FeatureTimeline;
        use crate::editor::global_point::GlobalPoint;

        let mut timeline = FeatureTimeline::default();
        let anchor = timeline.apply_feature(Box::new(GlobalPoint::new(4.0, 0.0, 0.0)));
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        let a = room.add_corner(corner(0.0, 0.0));
        let b = room.add_corner(timeline.point(anchor, "", Vec3::ZERO));
        let c = room.add_corner(corner(0.0, 4.0));
        for (from, to) in [(a, b), (b, c), (c, a)] {
            room.add_line(from, to);
        }
        room.resolve_references(timeline.features_map());
        assert!(room.name_region_at(Vec2::new(0.5, 0.5)));
        let id = timeline.apply_feature(Box::new(room));
        timeline.resolve_all();
        let rooms = |timeline: &FeatureTimeline| timeline.get_feature(&id).unwrap().object().rooms();
        assert!((rooms(&timeline)[0].bounds().1.x - 4.0).abs() < 1e-5);
        assert_eq!(timeline.reorder_bounds(id).unwrap().1, vec![anchor]);

        timeline.features_mut().get_mut(&anchor).unwrap().object_mut().drag_handle(false, 0, 7.0);
        timeline.resolve_all();
        assert!((rooms(&timeline)[0].bounds().1.x - 7.0).abs() < 1e-5, "the wall stayed: {:?}", rooms(&timeline)[0].bounds());
        assert_eq!(rooms(&timeline).len(), 1, "the region was lost when its corner moved");
    }

    /// From the map's side: the rooms stand as entities the bake and
    /// collision read, and a pick lands on the notch's wall, not across it.
    #[test]
    fn a_footprint_in_a_map_is_rooms_collision_and_picking_agree_on() {
        use crate::editor::editable::FeatureTimeline;
        use crate::game::collision::CollisionWorld;
        use crate::tool::show::GizmoVisibility;
        use crate::tool::tool_helpers::find_nearest_feature_hit;

        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        draw_loop(&mut room, &[(0.0, 0.0), (6.0, 0.0), (6.0, 2.0), (2.0, 2.0), (2.0, 6.0), (0.0, 6.0)]);
        let mut room = resolved(room);
        room.name_region_at(Vec2::new(1.0, 1.0));
        let mut timeline = FeatureTimeline::default();
        let id = timeline.apply_feature(Box::new(room));

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(timeline);
        app.add_systems(Update, FeatureTimeline::sync_entities);
        app.update();
        app.update();

        let world = app.world_mut();
        let rooms: Vec<Room> = world.query::<&Room>().iter(world).cloned().collect();
        assert_eq!(rooms.len(), 1, "the footprint stood up no room entity");

        let mut collision = CollisionWorld::default();
        collision.rebuild(&rooms);
        // Across the notch, from one arm of the L to the other.
        let across = Ray3d::new(Vec3::new(4.0, 1.0, 1.0), Dir3::Z);
        let wall = collision.ray_distance(&across, 10.0).expect("no wall across the notch");
        assert!((wall - 1.0).abs() < 1e-3, "{wall}");

        let timeline = app.world().resource::<FeatureTimeline>();
        let (picked, hit) = find_nearest_feature_hit(&across, timeline, &GizmoVisibility::default()).expect("nothing picked");
        assert_eq!(picked, id);
        assert!((hit.z - 2.0).abs() < 1e-3, "picked through the notch at {hit}");
    }

    /// A 6 × 6 room, drawn and named, at floor height zero.
    fn a_square_room() -> (FootprintRoom, Vec<SketchId>) {
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        let ids = draw_loop(&mut room, &[(0.0, 0.0), (6.0, 0.0), (6.0, 6.0), (0.0, 6.0)]);
        let mut room = resolved(room);
        room.name_region_at(Vec2::new(1.0, 1.0));
        (resolved(room), ids)
    }

    fn new_corners(points: &[(f32, f32)]) -> Vec<ChainCorner> {
        points.iter().map(|(x, z)| ChainCorner::New(corner(*x, *z))).collect()
    }

    #[test]
    fn a_loop_drawn_inside_a_room_is_a_pillar() {
        let (mut room, _) = a_square_room();
        room.add_chain(&new_corners(&[(2.0, 2.0), (3.0, 2.0), (3.0, 3.0), (2.0, 3.0)]), true, &HashMap::new());
        assert_eq!(room.rooms().len(), 1, "the pillar was stood up as a room of its own");
        assert_eq!(room.rooms()[0].holes().len(), 1);
        assert!((room.rooms()[0].volume() - 35.0 * 3.0).abs() < 1e-3);
    }

    #[test]
    fn a_loop_drawn_outside_is_a_new_room() {
        let (mut room, _) = a_square_room();
        room.add_chain(&new_corners(&[(8.0, 0.0), (10.0, 0.0), (10.0, 2.0)]), true, &HashMap::new());
        assert_eq!(room.rooms().len(), 2);
    }

    /// The overlap is the first room's already; only the part outside it is
    /// new.
    #[test]
    fn a_loop_crossing_a_room_adds_only_what_is_outside_it() {
        let (mut room, _) = a_square_room();
        room.add_chain(&new_corners(&[(4.0, 4.0), (9.0, 4.0), (9.0, 9.0), (4.0, 9.0)]), true, &HashMap::new());
        let total: f32 = room.rooms().iter().map(Room::volume).sum();
        assert!((total - (36.0 + 25.0 - 4.0) * 3.0).abs() < 1e-3, "{total}");
        assert!(room.problems().is_empty(), "{:?}", room.problems());
    }

    /// A chain from one corner out and back to another encloses the ground
    /// between it and the room, which becomes a room too.
    #[test]
    fn a_chain_from_corner_to_corner_extends_the_room() {
        let (mut room, ids) = a_square_room();
        let chain = [ChainCorner::Existing(ids[1]), ChainCorner::New(corner(9.0, 3.0)), ChainCorner::Existing(ids[2])];
        room.add_chain(&chain, false, &HashMap::new());
        let total: f32 = room.rooms().iter().map(Room::volume).sum();
        assert!((total - (36.0 + 9.0) * 3.0).abs() < 1e-3, "{total}");
    }

    #[test]
    fn a_line_across_a_room_divides_nothing() {
        let (mut room, ids) = a_square_room();
        room.add_chain(&[ChainCorner::Existing(ids[0]), ChainCorner::Existing(ids[2])], false, &HashMap::new());
        assert_eq!(room.rooms().len(), 1);
        assert!((room.rooms()[0].volume() - 36.0 * 3.0).abs() < 1e-3);
        assert_eq!(room.regions_now().len(), 2, "the line did not cut the plan");
        assert!(room.regions_now().iter().all(|region| region.room.is_some()), "a half stopped being room");
    }

    #[test]
    fn a_region_can_be_stood_down_and_up_again() {
        let (mut room, _) = a_square_room();
        room.add_chain(&new_corners(&[(2.0, 2.0), (3.0, 2.0), (3.0, 3.0), (2.0, 3.0)]), true, &HashMap::new());
        room.set_room_at(Vec2::new(2.5, 2.5), true);
        assert_eq!(room.rooms().len(), 2, "the pillar could not be made a room");
        room.set_room_at(Vec2::new(2.5, 2.5), false);
        assert_eq!(room.rooms().len(), 1);
        room.set_room_at(Vec2::new(1.0, 1.0), false);
        assert!(room.rooms().is_empty());
        assert!(room.regions.is_empty(), "an entry nothing uses was kept");
    }

    #[test]
    fn removing_a_line_takes_its_lonely_corners_and_loses_its_room() {
        let (mut room, _) = a_square_room();
        room.add_chain(&new_corners(&[(8.0, 0.0), (10.0, 0.0)]), false, &HashMap::new());
        let spur = room.lines().last().unwrap().id;
        room.remove_line(spur);
        assert_eq!(room.corners.len(), 4, "the spur's corners stayed");

        let side = room.lines()[0].id;
        room.remove_line(side);
        assert!(room.rooms().is_empty());
        assert!(room.problems().iter().any(|p| matches!(p, Problem::Lost(_))));
    }

    #[test]
    fn a_dragged_corner_moves_its_wall() {
        let (mut room, ids) = a_square_room();
        assert!(room.drag_corner(ids[2], Vec2::new(8.0, 6.0)));
        let room = resolved(room);
        assert!((room.rooms()[0].volume() - (36.0 + 6.0) * 3.0).abs() < 1e-3);
    }

    #[test]
    fn the_ceiling_drags_as_a_height_and_the_floor_carries_it() {
        let (mut room, _) = a_square_room();
        assert!(room.drag_handle(true, 1, 4.5));
        assert!(room.drag_handle(false, 1, 1.0));
        let room = resolved(room);
        assert_eq!((room.rooms()[0].floor, room.rooms()[0].ceiling), (1.0, 5.5));
        let mut room = room;
        room.drag_handle(true, 1, -10.0);
        assert_eq!(room.height(), MIN_HEIGHT, "a ceiling went through its floor");
    }

    /// The square drawn with the tool, whose corners are measured from its
    /// origin at its first corner.
    fn a_drawn_square() -> FootprintRoom {
        let mut room = FootprintRoom::new(PointRef::absolute(10.0, 1.0, 20.0), 3.0);
        room.add_chain(&new_corners(&[(10.0, 20.0), (16.0, 20.0), (16.0, 26.0), (10.0, 26.0)]), true, &HashMap::new());
        room
    }

    #[test]
    fn a_drawn_footprint_moves_with_its_origin() {
        let mut room = a_drawn_square();
        assert_eq!(room.rooms().len(), 1);
        assert!(room.corners.iter().all(|corner| corner.at.base.is_none() && corner.at.x.is_relative() && corner.at.z.is_relative()), "a drawn corner was left in the world");
        assert_eq!(room.rooms()[0].bounds().0, Vec3::new(10.0, 1.0, 20.0));

        assert!(room.drag_origin(Vec2::new(-5.0, 3.0)));
        assert!(room.drag_handle(false, 1, 2.0));
        let room = resolved(room);
        assert_eq!(room.rooms()[0].bounds(), (Vec3::new(-5.0, 2.0, 3.0), Vec3::new(1.0, 5.0, 9.0)));
        assert!(room.problems().is_empty(), "the room was lost when its origin moved: {:?}", room.problems());
    }

    #[test]
    fn a_corner_dragged_after_the_origin_moved_lands_where_it_was_put() {
        let mut room = resolved(a_drawn_square());
        room.drag_origin(Vec2::new(0.0, 0.0));
        let mut room = resolved(room);
        let third = room.corners[2].id;
        assert!(room.drag_corner(third, Vec2::new(8.0, 6.0)));
        let room = resolved(room);
        assert_eq!(room.get_point(&format!("corner#{}", third.0)).unwrap(), Vec3::new(8.0, 1.0, 6.0));
    }

    /// A corner measured from another feature stays on that feature's point.
    #[test]
    fn a_corner_on_another_feature_stays_put_when_the_origin_moves() {
        use crate::editor::editable::FeatureTimeline;
        use crate::editor::global_point::GlobalPoint;

        let mut timeline = FeatureTimeline::default();
        let anchor = timeline.apply_feature(Box::new(GlobalPoint::new(4.0, 0.0, 0.0)));
        let mut room = FootprintRoom::new(PointRef::absolute(0.0, 0.0, 0.0), 3.0);
        let chain = [
            ChainCorner::New(corner(0.0, 0.0)),
            ChainCorner::New(timeline.point(anchor, "", Vec3::ZERO)),
            ChainCorner::New(corner(0.0, 4.0)),
        ];
        room.add_chain(&chain, true, timeline.features_map());
        assert!(room.corners[1].at.base.is_some());
        room.drag_origin(Vec2::new(-1.0, 0.0));
        room.resolve_references(timeline.features_map());
        assert_eq!(room.get_point(&format!("corner#{}", room.corners[1].id.0)).unwrap(), Vec3::new(4.0, 0.0, 0.0));
        assert_eq!(room.get_point(&format!("corner#{}", room.corners[0].id.0)).unwrap(), Vec3::new(-1.0, 0.0, 0.0));
    }

    /// A corner put in the world, by the inspector's "None" or a caller, is
    /// measured from the origin from then on, where it was.
    #[test]
    fn a_corner_put_in_the_world_is_measured_from_the_origin() {
        let (mut room, ids) = a_square_room();
        room.origin = PointRef::absolute(3.0, 0.0, 3.0);
        let mut room = resolved(room);
        let corner = room.corners.iter_mut().find(|corner| corner.id == ids[2]).unwrap();
        corner.at = PointRef::absolute(6.0, 0.0, 6.0);
        let mut room = resolved(room);
        let key = format!("corner#{}", ids[2].0);
        assert_eq!(room.get_point(&key).unwrap(), Vec3::new(6.0, 0.0, 6.0), "putting a corner in the world moved it");
        assert!(room.corners.iter().all(|corner| corner.at.x.is_relative()), "a corner stayed in the world");
        room.drag_origin(Vec2::new(4.0, 3.0));
        let room = resolved(room);
        assert_eq!(room.get_point(&key).unwrap(), Vec3::new(7.0, 0.0, 6.0), "the corner did not follow the origin");
    }

    /// A blueprint written before the origin has a `floor`, wherever its first
    /// click was, and corners in the world. Read back, its origin is the global
    /// origin at that floor and nothing moves.
    #[test]
    fn a_footprint_saved_with_a_floor_reads_the_global_origin_at_that_floor() {
        let (mut room, ids) = a_square_room();
        let before = room.rooms()[0].bounds();
        room.origin = PointRef::absolute(5.0, 0.0, 7.0);
        let corners = [(0.0, 0.0), (6.0, 0.0), (6.0, 6.0), (0.0, 6.0)];
        for (corner, (x, z)) in room.corners.iter_mut().zip(corners) {
            corner.at = PointRef::absolute(x, 0.0, z);
        }
        // With struct names, as a blueprint is written.
        let config = ron::ser::PrettyConfig::new().struct_names(true);
        let text = ron::ser::to_string_pretty(&room, config).unwrap().replacen("origin:", "floor:", 1);
        assert!(text.contains("floor:") && !text.contains("origin:") && text.starts_with("FootprintRoom("), "{text}");

        let read = resolved(ron::from_str::<FootprintRoom>(&text).unwrap());
        assert_eq!(read.origin_point(), Vec3::ZERO);
        assert_eq!(read.rooms()[0].bounds(), before, "an older footprint moved");
        assert_eq!(read.get_point(&format!("corner#{}", ids[1].0)).unwrap(), Vec3::new(6.0, 0.0, 0.0));
    }

    /// The map's undo is whole-map snapshots, so a footprint's edits are
    /// undone by its serde; this is what notices a field left out of it.
    #[test]
    fn a_drawn_on_and_dragged_footprint_undoes_one_edit_at_a_time() {
        use crate::editor::editable::FeatureTimeline;

        let (room, ids) = a_square_room();
        let mut timeline = FeatureTimeline::default();
        let id = timeline.apply_feature(Box::new(room));
        timeline.checkpoint(&crate::editor::map_metadata::MapMetadata::default());

        let edit = |timeline: &mut FeatureTimeline, change: &dyn Fn(&mut FootprintRoom)| {
            let mut feature = timeline.features_mut().remove(&id).unwrap();
            change(feature.object_mut().footprint_mut().unwrap());
            feature.object_mut().resolve_references(timeline.features_map());
            timeline.features_mut().insert(id, feature);
            timeline.checkpoint(&crate::editor::map_metadata::MapMetadata::default());
        };
        let x_of = |timeline: &FeatureTimeline| {
            timeline.get_feature(&id).unwrap().object().get_point_ref(&format!("corner#{}", ids[2].0)).unwrap().x.value()
        };
        let pillar = new_corners(&[(2.0, 2.0), (3.0, 2.0), (3.0, 3.0), (2.0, 3.0)]);

        edit(&mut timeline, &|room| room.add_chain(&pillar, true, &HashMap::new()));
        edit(&mut timeline, &|room| {
            room.drag_corner(ids[2], Vec2::new(9.0, 6.0));
        });
        assert_eq!(x_of(&timeline), 9.0);

        timeline.undo(&mut crate::editor::map_metadata::MapMetadata::default());
        assert_eq!(x_of(&timeline), 6.0, "the drag was not one step");
        let lines = timeline.get_feature(&id).unwrap().object().footprint().unwrap().lines().len();
        assert_eq!(lines, 8, "undoing the drag took the pillar too");
        timeline.undo(&mut crate::editor::map_metadata::MapMetadata::default());
        let lines = timeline.get_feature(&id).unwrap().object().footprint().unwrap().lines().len();
        assert_eq!(lines, 4, "the pillar was not one step");
    }
}
