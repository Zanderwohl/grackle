//! A 2D drawing on a plane, which sweeps will turn into solids. See
//! `documentation/sketches.md`.
//!
//! A flat set, not a feature list. Lines name their ends by id, so whether a
//! loop is closed is about ids, not coordinates agreeing. Undo is the
//! document's.

use bevy::prelude::*;
use crate::common::field::{AnyField, Field};
use serde::{Deserialize, Serialize};

use crate::prop::curve::{clamped_knots, Curve2};
use crate::prop::plane::Plane;
use crate::prop::region::{arrange, crossing, interior_param, Arrangement, Bound, Region, RegionRef, Side, TOLERANCE};

/// Meters within which a copied curve's end reuses a point. Wider than the
/// arrangement's tolerance: one corner reached through a seam and through a
/// generator edge comes out of the kernel a few microns apart.
pub const JOIN: f32 = 1e-5;

/// Meters within which a new point reuses an existing one; a hundredth of the editor's grid.
pub const SAME_POINT: f32 = 5e-5;

/// Points and entities share one counter, and an id is never reused, so a
/// region or a later constraint naming one cannot be handed another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SketchId(pub u32);

impl std::fmt::Display for SketchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SketchPoint {
    pub id: SketchId,
    /// Meters along the plane's `x` and `y`, each a number or an expression.
    pub at: [Field<f32>; 2],
}

impl SketchPoint {
    pub fn new(id: SketchId, at: Vec2) -> SketchPoint {
        SketchPoint { id, at: [Field::of(&at.x), Field::of(&at.y)] }
    }

    /// As resolved; an axis whose expression never resolved reads 0.
    pub fn at(&self) -> [f32; 2] {
        [self.at[0].get(), self.at[1].get()]
    }

    pub fn pos(&self) -> Vec2 {
        Vec2::from_array(self.at())
    }

    /// Writes only the axes that hold numbers, so a move never replaces an expression.
    pub fn place(&mut self, at: Vec2) {
        for (axis, value) in self.at.iter_mut().zip(at.to_array()) {
            if axis.expression().is_none() {
                *axis = Field::of(&value);
            }
        }
    }

    pub fn reads_expressions(&self) -> bool {
        self.at.iter().any(|axis| axis.expression().is_some())
    }
}

/// Every field a scalar or a list of them, so an entity is one flat TOML
/// table. `construction` is drawn and snapped to, never part of a region: a
/// revolve's axis, a center line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SketchEntity {
    Line {
        id: SketchId,
        a: SketchId,
        b: SketchId,
        #[serde(default)]
        construction: bool,
    },
    /// Round `center` from `start` to `end`, counter-clockwise unless
    /// `clockwise`. Its radius is `start`'s distance; `end` is kept on it, unless an axis of
    /// `end` is an expression: then the arc follows the circle to `end`'s direction and its last
    /// facet joins `end`.
    Arc {
        id: SketchId,
        center: SketchId,
        start: SketchId,
        end: SketchId,
        #[serde(default)]
        clockwise: bool,
        #[serde(default)]
        construction: bool,
    },
    Circle {
        id: SketchId,
        center: SketchId,
        /// Meters.
        radius: Field<f32>,
        #[serde(default)]
        construction: bool,
    },
    /// Through its first and last points, pulled toward the rest; its degree
    /// is one less than its points.
    Bezier {
        id: SketchId,
        points: Vec<SketchId>,
        #[serde(default)]
        construction: bool,
    },
    /// `weights` one per point, `knots` `points + degree + 1` of them.
    Nurbs {
        id: SketchId,
        degree: u32,
        points: Vec<SketchId>,
        #[serde(with = "crate::prop::nice_f32::list")]
        weights: Vec<f32>,
        #[serde(with = "crate::prop::nice_f32::list")]
        knots: Vec<f32>,
        #[serde(default)]
        construction: bool,
    },
}

impl SketchEntity {
    pub fn id(&self) -> SketchId {
        match self {
            SketchEntity::Line { id, .. }
            | SketchEntity::Arc { id, .. }
            | SketchEntity::Circle { id, .. }
            | SketchEntity::Bezier { id, .. }
            | SketchEntity::Nurbs { id, .. } => *id,
        }
    }

    pub fn construction(&self) -> bool {
        match self {
            SketchEntity::Line { construction, .. }
            | SketchEntity::Arc { construction, .. }
            | SketchEntity::Circle { construction, .. }
            | SketchEntity::Bezier { construction, .. }
            | SketchEntity::Nurbs { construction, .. } => *construction,
        }
    }

    fn construction_mut(&mut self) -> &mut bool {
        match self {
            SketchEntity::Line { construction, .. }
            | SketchEntity::Arc { construction, .. }
            | SketchEntity::Circle { construction, .. }
            | SketchEntity::Bezier { construction, .. }
            | SketchEntity::Nurbs { construction, .. } => construction,
        }
    }

    pub fn points(&self) -> Vec<SketchId> {
        match self {
            SketchEntity::Line { a, b, .. } => vec![*a, *b],
            SketchEntity::Arc { center, start, end, .. } => vec![*center, *start, *end],
            SketchEntity::Circle { center, .. } => vec![*center],
            SketchEntity::Bezier { points, .. } | SketchEntity::Nurbs { points, .. } => points.clone(),
        }
    }
}

/// Sweeps name this rather than the lines round it, so one re-pick re-points
/// them all. See [`Arrangement::resolve`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SketchRegion {
    pub id: SketchId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Plane coordinates when picked. Only breaks ties between regions with
    /// the same name.
    #[serde(with = "crate::prop::nice_f32::array")]
    pub hint: [f32; 2],
    pub bounds: Vec<Bound>,
}

impl SketchRegion {
    pub fn name(&self) -> RegionRef {
        RegionRef { bounds: self.bounds.clone() }
    }
}

/// `next_id` first: TOML needs every scalar before any sub-table.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sketch {
    pub next_id: u32,
    #[serde(default)]
    pub points: Vec<SketchPoint>,
    #[serde(default)]
    pub entities: Vec<SketchEntity>,
    #[serde(default)]
    pub regions: Vec<SketchRegion>,
}

impl Sketch {
    /// Every point's position and circle's radius as resolved, which a sketch's equality leaves out.
    pub fn resolved_values(&self) -> Vec<f32> {
        let points = self.points.iter().flat_map(SketchPoint::at);
        let radii = self.entities.iter().filter_map(|entity| match entity {
            SketchEntity::Circle { radius, .. } => Some(radius.get()),
            _ => None,
        });
        points.chain(radii).collect()
    }

    /// Each point's axes, then each circle's radius, with the id and slot that find the same
    /// field in another copy of the sketch.
    pub fn fields(&self) -> Vec<((SketchId, u8), &dyn AnyField)> {
        let points = self.points.iter().flat_map(|point| [((point.id, 0), &point.at[0] as &dyn AnyField), ((point.id, 1), &point.at[1])]);
        let radii = self.entities.iter().filter_map(|entity| match entity {
            SketchEntity::Circle { id, radius, .. } => Some(((*id, 2), radius as &dyn AnyField)),
            _ => None,
        });
        points.chain(radii).collect()
    }

    pub fn fields_mut(&mut self) -> Vec<((SketchId, u8), &mut dyn AnyField)> {
        let points = self.points.iter_mut().flat_map(|point| {
            let id = point.id;
            let [x, y] = &mut point.at;
            [((id, 0), x as &mut dyn AnyField), ((id, 1), y as &mut dyn AnyField)]
        });
        let radii = self.entities.iter_mut().filter_map(|entity| match entity {
            SketchEntity::Circle { id, radius, .. } => Some(((*id, 2), radius as &mut dyn AnyField)),
            _ => None,
        });
        points.chain(radii).collect()
    }

    fn take_id(&mut self) -> SketchId {
        let id = SketchId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn add_point(&mut self, at: Vec2) -> SketchId {
        let id = self.take_id();
        self.points.push(SketchPoint::new(id, at));
        id
    }

    pub fn add_line(&mut self, a: SketchId, b: SketchId) -> SketchId {
        let id = self.take_id();
        self.entities.push(SketchEntity::Line { id, a, b, construction: false });
        id
    }

    /// `end` is put on the circle `start` makes round `center`.
    pub fn add_arc(&mut self, center: SketchId, start: SketchId, end: SketchId, clockwise: bool) -> SketchId {
        let id = self.take_id();
        self.entities.push(SketchEntity::Arc { id, center, start, end, clockwise, construction: false });
        self.true_arcs(&[end]);
        id
    }

    pub fn add_circle(&mut self, center: SketchId, radius: f32) -> SketchId {
        let id = self.take_id();
        self.entities.push(SketchEntity::Circle { id, center, radius: Field::of(&radius), construction: false });
        id
    }

    pub fn add_bezier(&mut self, points: Vec<SketchId>) -> SketchId {
        let id = self.take_id();
        self.entities.push(SketchEntity::Bezier { id, points, construction: false });
        id
    }

    /// Unit weights and clamped, evenly spaced knots: through its ends.
    pub fn add_nurbs(&mut self, points: Vec<SketchId>, degree: u32) -> SketchId {
        let id = self.take_id();
        let degree = degree.clamp(1, points.len().saturating_sub(1).max(1) as u32);
        let weights = vec![1.0; points.len()];
        let knots = clamped_knots(points.len(), degree as usize);
        self.entities.push(SketchEntity::Nurbs { id, degree, points, weights, knots, construction: false });
        id
    }

    /// An end within [`JOIN`] of a point reuses it; a Bézier's or NURBS's
    /// inner points are always new. A line along an existing one is skipped.
    pub fn add_curves(&mut self, curves: &[Curve2]) -> Vec<SketchId> {
        let mut made = vec![];
        for curve in curves {
            let id = match curve {
                Curve2::Line { a, b } => {
                    let covered = self.lines().filter_map(|(id, ..)| self.line(id)).any(|(p, q)| {
                        distance_to_segment(*a, p, q) <= JOIN && distance_to_segment(*b, p, q) <= JOIN
                    });
                    if covered {
                        continue;
                    }
                    let (a, b) = (self.point_near(*a, JOIN), self.point_near(*b, JOIN));
                    if a == b {
                        continue;
                    }
                    self.add_line(a, b)
                }
                // Not through `add_arc`: putting the end back on the circle
                // would move a point it joined, and the lines ending there.
                Curve2::Arc { center, start, end, sweep } => {
                    let (center, start, end) =
                        (self.point_near(*center, JOIN), self.point_near(*start, JOIN), self.point_near(*end, JOIN));
                    let id = self.take_id();
                    let clockwise = *sweep < 0.0;
                    self.entities.push(SketchEntity::Arc { id, center, start, end, clockwise, construction: false });
                    id
                }
                Curve2::Circle { center, radius } => {
                    let center = self.point_near(*center, JOIN);
                    self.add_circle(center, *radius)
                }
                Curve2::Bezier { points } => {
                    let points = self.control_points(points);
                    self.add_bezier(points)
                }
                Curve2::Nurbs { degree, points, weights, knots } => {
                    let points = self.control_points(points);
                    let id = self.take_id();
                    let (degree, weights, knots) = (*degree as u32, weights.clone(), knots.clone());
                    self.entities.push(SketchEntity::Nurbs { id, degree, points, weights, knots, construction: false });
                    id
                }
            };
            made.push(id);
        }
        made
    }

    fn control_points(&mut self, points: &[Vec2]) -> Vec<SketchId> {
        let last = points.len().saturating_sub(1);
        points
            .iter()
            .enumerate()
            .map(|(i, at)| match i == 0 || i == last {
                true => self.point_near(*at, JOIN),
                false => self.add_point(*at),
            })
            .collect()
    }

    pub fn point_near(&mut self, at: Vec2, within: f32) -> SketchId {
        let nearest = self
            .points
            .iter()
            .map(|point| (point.id, point.pos().distance(at)))
            .filter(|(_, distance)| *distance <= within)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        match nearest {
            Some((id, _)) => id,
            None => self.add_point(at),
        }
    }

    /// What entity `id` draws, where its points are now. `None` for a line or
    /// curve naming a missing point, or a NURBS whose lists do not fit.
    pub fn curve(&self, id: SketchId) -> Option<Curve2> {
        let entity = self.entities.iter().find(|entity| entity.id() == id)?;
        self.curve_of(entity)
    }

    fn curve_of(&self, entity: &SketchEntity) -> Option<Curve2> {
        let at = |id: &SketchId| self.point(*id);
        Some(match entity {
            SketchEntity::Line { a, b, .. } => Curve2::Line { a: at(a)?, b: at(b)? },
            SketchEntity::Arc { center, start, end, clockwise, .. } => {
                let (center, start, end) = (at(center)?, at(start)?, at(end)?);
                let (from, to) = (start - center, end - center);
                let mut sweep = from.angle_to(to);
                match clockwise {
                    false if sweep <= 1e-6 => sweep += std::f32::consts::TAU,
                    true if sweep >= -1e-6 => sweep -= std::f32::consts::TAU,
                    _ => {}
                }
                Curve2::Arc { center, start, end, sweep }
            }
            SketchEntity::Circle { center, radius, .. } => Curve2::Circle { center: at(center)?, radius: radius.get().max(crate::prop::solid::MIN_EXTENT) },
            SketchEntity::Bezier { points, .. } => Curve2::Bezier { points: points.iter().map(at).collect::<Option<_>>()? },
            SketchEntity::Nurbs { degree, points, weights, knots, .. } => {
                let points: Vec<Vec2> = points.iter().map(at).collect::<Option<_>>()?;
                let degree = *degree as usize;
                if degree == 0 || weights.len() != points.len() || knots.len() != points.len() + degree + 1 {
                    return None;
                }
                Curve2::Nurbs { degree, points, weights: weights.clone(), knots: knots.clone() }
            }
        })
    }

    /// Every entity's curve, with whether it is construction.
    pub fn curves(&self) -> impl Iterator<Item = (SketchId, Curve2, bool)> + '_ {
        self.entities.iter().filter_map(|entity| Some((entity.id(), self.curve_of(entity)?, entity.construction())))
    }

    /// Puts each arc's end back on the circle its start makes, for arcs
    /// naming any of `moved`.
    fn true_arcs(&mut self, moved: &[SketchId]) {
        let arcs: Vec<(SketchId, SketchId, SketchId)> = self
            .entities
            .iter()
            .filter_map(|entity| match *entity {
                SketchEntity::Arc { center, start, end, .. }
                    if moved.contains(&center) || moved.contains(&start) || moved.contains(&end) =>
                {
                    Some((center, start, end))
                }
                _ => None,
            })
            .collect();
        for (center, start, end) in arcs {
            let (Some(c), Some(s), Some(e)) = (self.point(center), self.point(start), self.point(end)) else { continue };
            let radius = s.distance(c);
            if let Some(direction) = (e - c).try_normalize() {
                self.move_point_only(end, c + direction * radius);
            }
        }
    }

    pub fn line(&self, id: SketchId) -> Option<(Vec2, Vec2)> {
        let (_, a, b, _) = self.lines().find(|(line, ..)| *line == id)?;
        Some((self.point(a)?, self.point(b)?))
    }

    /// By length. `None` for a circle.
    pub fn midpoint(&self, entity: SketchId) -> Option<Vec2> {
        let curve = self.curve(entity)?;
        match curve {
            Curve2::Circle { .. } => None,
            // Exact, so a line's midpoint lands on round numbers.
            Curve2::Line { .. } | Curve2::Arc { .. } => Some(curve.point(0.5)),
            _ => {
                let facets = curve.facets();
                let length: f32 = facets.windows(2).map(|f| f[0].distance(f[1])).sum();
                let mut left = length / 2.0;
                for f in facets.windows(2) {
                    let step = f[0].distance(f[1]);
                    if step >= left && step > 0.0 {
                        return Some(f[0].lerp(f[1], left / step));
                    }
                    left -= step;
                }
                facets.last().copied()
            }
        }
    }

    /// Reuses a point within [`SAME_POINT`].
    pub fn add_midpoint(&mut self, entity: SketchId) -> Option<SketchId> {
        let at = self.midpoint(entity)?;
        Some(self.point_near(at, SAME_POINT))
    }

    pub fn point(&self, id: SketchId) -> Option<Vec2> {
        self.points.iter().find(|point| point.id == id).map(SketchPoint::pos)
    }

    /// Replaces the point of the same id; arcs naming it keep their ends on their circles.
    pub fn set_point(&mut self, point: SketchPoint) {
        let id = point.id;
        if let Some(slot) = self.points.iter_mut().find(|slot| slot.id == id) {
            *slot = point;
            self.true_arcs(&[id]);
        }
    }

    /// Arcs naming the point keep their ends on their circles.
    pub fn move_point(&mut self, id: SketchId, at: Vec2) {
        self.move_point_only(id, at);
        self.true_arcs(&[id]);
    }

    fn move_point_only(&mut self, id: SketchId, at: Vec2) {
        if let Some(point) = self.points.iter_mut().find(|point| point.id == id) {
            point.place(at);
        }
    }

    pub fn set_construction(&mut self, entity: SketchId, to: bool) {
        if let Some(found) = self.entities.iter_mut().find(|found| found.id() == entity) {
            *found.construction_mut() = to;
        }
    }

    /// Also takes every entity that ends on a point taken.
    pub fn remove(&mut self, ids: &[SketchId]) {
        self.points.retain(|point| !ids.contains(&point.id));
        let points = &self.points;
        self.entities.retain(|entity| {
            !ids.contains(&entity.id()) && entity.points().iter().all(|end| points.iter().any(|p| p.id == *end))
        });
    }

    /// Where every other line (construction too) and every point cuts `line`,
    /// as sorted fractions from 0 at its first point to 1 at its second, ends
    /// included.
    pub fn cuts(&self, line: SketchId) -> Vec<f32> {
        let Some((a, b)) = self.line(line) else { return vec![] };
        let mut cuts = vec![0.0, 1.0];
        for (other, ..) in self.lines().filter(|(other, ..)| *other != line) {
            let Some((c, d)) = self.line(other) else { continue };
            cuts.extend(crossing(a, b, c, d).map(|(t, _, _)| t));
        }
        for point in &self.points {
            cuts.extend(interior_param(a, b, point.pos()));
        }
        cuts.sort_by(f32::total_cmp);
        let length = a.distance(b);
        cuts.dedup_by(|x, y| (*x - *y) * length < TOLERANCE);
        cuts
    }

    /// The cuts either side of `near`, as fractions along `line`.
    pub fn piece_of(&self, line: SketchId, near: Vec2) -> Option<(f32, f32)> {
        let (a, b) = self.line(line)?;
        let along = b - a;
        let t = ((near - a).dot(along) / along.length_squared()).clamp(0.0, 1.0);
        let cuts = self.cuts(line);
        cuts.windows(2).find(|pair| t <= pair[1]).or(cuts.windows(2).last()).map(|pair| (pair[0], pair[1]))
    }

    /// Erases the piece of `line` nearest `near`, leaving the rest where it
    /// was. A point left on no line goes too.
    pub fn erase_piece(&mut self, line: SketchId, near: Vec2) -> bool {
        // A curve goes whole: cutting one into pieces is not built yet.
        if let Some(entity) = self.entities.iter().find(|entity| entity.id() == line)
            && !matches!(entity, SketchEntity::Line { .. })
        {
            let ends = entity.points();
            self.entities.retain(|entity| entity.id() != line);
            self.drop_loose_points(&ends);
            return true;
        }
        let Some((t0, t1)) = self.piece_of(line, near) else { return false };
        let Some((a, b)) = self.line(line) else { return false };
        let Some(SketchEntity::Line { a: from, b: to, construction, .. }) =
            self.entities.iter().find(|entity| entity.id() == line).cloned()
        else {
            return false;
        };
        let at = |t: f32| a.lerp(b, t);
        let (start, end) = (t0 <= 0.0, t1 >= 1.0);
        match (start, end) {
            (true, true) => self.entities.retain(|entity| entity.id() != line),
            (true, false) => {
                let cut = self.point_at(at(t1));
                self.set_ends(line, cut, to);
            }
            (false, true) => {
                let cut = self.point_at(at(t0));
                self.set_ends(line, from, cut);
            }
            (false, false) => {
                // The far part gets a new id, so regions along it must be
                // re-pointed; which ones is asked while it is still one line.
                let arrangement = arrange(self);
                let along: Vec<(SketchId, bool, bool)> = self
                    .regions
                    .iter()
                    .filter(|entry| entry.bounds.iter().any(|bound| bound.entity == line))
                    .filter_map(|entry| {
                        let region = arrangement.resolve(&entry.name(), Vec2::from_array(entry.hint))?;
                        Some((entry.id, runs_along(&region, a, at(t0)), runs_along(&region, at(t1), b)))
                    })
                    .collect();

                let (near_cut, far_cut) = (self.point_at(at(t0)), self.point_at(at(t1)));
                self.set_ends(line, from, near_cut);
                let rest = self.add_line(far_cut, to);
                self.set_construction(rest, construction);

                for (id, on_near, on_far) in along {
                    let Some(entry) = self.regions.iter_mut().find(|entry| entry.id == id) else { continue };
                    let sides: Vec<Side> =
                        entry.bounds.iter().filter(|bound| bound.entity == line).map(|bound| bound.side).collect();
                    if on_far {
                        entry.bounds.extend(sides.iter().map(|&side| Bound { entity: rest, side }));
                    }
                    if !on_near {
                        entry.bounds.retain(|bound| bound.entity != line);
                    }
                    // Sorted as an arrangement sorts, or an exact match fails.
                    entry.bounds.sort();
                    entry.bounds.dedup();
                }
            }
        }
        self.drop_loose_points(&[from, to]);
        true
    }

    /// Pieces are found by where the path crossed them, so a line split by an
    /// earlier erase in the same stroke is still found.
    pub fn erase_along(&mut self, path: &[Vec2]) -> usize {
        let mut hits: Vec<Vec2> = Vec::new();
        for step in path.windows(2) {
            for (_, curve, _) in self.curves() {
                for facet in curve.facets().windows(2) {
                    hits.extend(crossing(facet[0], facet[1], step[0], step[1]).map(|(_, _, at)| at));
                }
            }
        }
        let mut erased = 0;
        for at in hits {
            let on = self.curves().map(|(id, curve, _)| (id, curve)).find_map(|(id, curve)| {
                let near = curve.facets().windows(2).any(|f| distance_to_segment(at, f[0], f[1]) < TOLERANCE * 10.0);
                near.then_some(id)
            });
            if let Some(line) = on
                && self.erase_piece(line, at)
            {
                erased += 1;
            }
        }
        erased
    }

    fn point_at(&mut self, at: Vec2) -> SketchId {
        match self.points.iter().find(|point| point.pos().distance(at) < TOLERANCE) {
            Some(point) => point.id,
            None => self.add_point(at),
        }
    }

    fn set_ends(&mut self, line: SketchId, to_a: SketchId, to_b: SketchId) {
        for entity in &mut self.entities {
            if let SketchEntity::Line { id, a, b, .. } = entity
                && *id == line
            {
                (*a, *b) = (to_a, to_b);
            }
        }
    }

    fn drop_loose_points(&mut self, candidates: &[SketchId]) {
        let used: Vec<SketchId> = self.entities.iter().flat_map(SketchEntity::points).collect();
        self.points.retain(|point| !candidates.contains(&point.id) || used.contains(&point.id));
    }

    pub fn region(&self, id: SketchId) -> Option<&SketchRegion> {
        self.regions.iter().find(|region| region.id == id)
    }

    /// Reuses an entry already naming `region`, so two sweeps of it share one.
    pub fn adopt_region(&mut self, region: &Region) -> SketchId {
        if let Some(existing) = self.regions.iter().find(|entry| entry.bounds == region.name.bounds) {
            return existing.id;
        }
        let id = self.take_id();
        self.regions.push(SketchRegion {
            id,
            label: String::new(),
            hint: region.inside_point().to_array(),
            bounds: region.name.bounds.clone(),
        });
        id
    }

    pub fn repoint_region(&mut self, id: SketchId, region: &Region) {
        if let Some(entry) = self.regions.iter_mut().find(|entry| entry.id == id) {
            entry.bounds = region.name.bounds.clone();
            entry.hint = region.inside_point().to_array();
        }
    }

    /// Drops entries nothing uses, unless somebody named them.
    pub fn prune_regions(&mut self, used: &[SketchId]) {
        self.regions.retain(|region| !region.label.is_empty() || used.contains(&region.id));
    }

    /// The straight lines only; every entity is [`Self::curves`].
    pub fn lines(&self) -> impl Iterator<Item = (SketchId, SketchId, SketchId, bool)> + '_ {
        self.entities.iter().filter_map(|entity| match *entity {
            SketchEntity::Line { id, a, b, construction } => Some((id, a, b, construction)),
            _ => None,
        })
    }
}

/// Where its plane was when it was evaluated.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedSketch {
    pub id: crate::prop::feature::PropFeatureId,
    pub plane: Plane,
    pub sketch: Sketch,
    pub arrangement: Arrangement,
}

impl PlacedSketch {
    pub fn world(&self, at: Vec2) -> Vec3 {
        self.plane.lift(at)
    }

    pub fn resolve(&self, id: SketchId) -> Option<Region> {
        let entry = self.sketch.region(id)?;
        self.arrangement.resolve(&entry.name(), Vec2::from_array(entry.hint))
    }

    pub fn region_label(&self, id: SketchId) -> String {
        region_label(&self.sketch, id)
    }

    /// Every piece of every line and curve, in the prop's space. One naming
    /// a missing point is left out.
    pub fn world_lines(&self) -> Vec<(Vec3, Vec3, bool)> {
        self.sketch
            .curves()
            .flat_map(|(_, curve, construction)| {
                curve.facets().windows(2).map(|f| (self.world(f[0]), self.world(f[1]), construction)).collect::<Vec<_>>()
            })
            .collect()
    }
}

fn runs_along(region: &Region, a: Vec2, b: Vec2) -> bool {
    let on = |p: Vec2| distance_to_segment(p, a, b) < TOLERANCE * 10.0;
    let outer = &region.outer;
    (0..outer.len()).any(|i| {
        let (p, q) = (outer[i], outer[(i + 1) % outer.len()]);
        p.distance(q) > TOLERANCE && on(p) && on(q)
    })
}

fn distance_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let along = b - a;
    let t = ((p - a).dot(along) / along.length_squared().max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
    a.lerp(b, t).distance(p)
}

pub fn region_label(sketch: &Sketch, id: SketchId) -> String {
    match sketch.region(id) {
        Some(region) if !region.label.is_empty() => region.label.clone(),
        _ => crate::get!("prop.sketch.region_label", "id", id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prop::document::{parse, to_text, PropDoc};
    use crate::prop::feature::{evaluate, FeatureOp, PropFeatureId};
    use crate::prop::plane::{OriginPlane, PlaneRef};
    use crate::prop::profile::Placement;
    use crate::prop::reference::{Element, GeomRef, Source};
    use crate::prop::solid::Shape;
    use crate::prop::surface::Surface;

    fn triangle() -> Sketch {
        let mut sketch = Sketch::default();
        let a = sketch.add_point(Vec2::new(0.0, 0.0));
        let b = sketch.add_point(Vec2::new(0.05, 0.0));
        let c = sketch.add_point(Vec2::new(0.0, 0.05));
        sketch.add_line(a, b);
        sketch.add_line(b, c);
        sketch.add_line(c, a);
        sketch
    }

    #[test]
    fn a_midpoint_is_halfway_along_by_length() {
        let mut sketch = Sketch::default();
        let a = sketch.add_point(Vec2::new(0.0, 0.0));
        let b = sketch.add_point(Vec2::new(0.1, 0.04));
        let line = sketch.add_line(a, b);
        assert_eq!(sketch.midpoint(line), Some(Vec2::new(0.05, 0.02)));

        let center = sketch.add_point(Vec2::ZERO);
        let start = sketch.add_point(Vec2::new(0.1, 0.0));
        let end = sketch.add_point(Vec2::new(0.0, 0.1));
        let arc = sketch.add_arc(center, start, end, false);
        let middle = sketch.midpoint(arc).expect("an arc has a middle");
        assert!(middle.distance(Vec2::splat(0.1 / 2f32.sqrt())) < 1e-6, "{middle}");

        // Symmetric about x = 0.05, so its middle by length is on that line.
        let p = [Vec2::ZERO, Vec2::new(0.0, 0.1), Vec2::new(0.1, 0.1), Vec2::new(0.1, 0.0)].map(|at| sketch.add_point(at));
        let bezier = sketch.add_bezier(p.to_vec());
        let middle = sketch.midpoint(bezier).expect("a Bézier has a middle");
        assert!((middle.x - 0.05).abs() < 1e-4 && (middle.y - 0.075).abs() < 1e-4, "{middle}");

        let circle = sketch.add_circle(center, 0.1);
        assert_eq!(sketch.midpoint(circle), None);
    }

    #[test]
    fn adding_a_midpoint_twice_makes_one_point() {
        let mut sketch = triangle();
        let line = sketch.lines().next().expect("a line").0;
        let before = sketch.points.len();
        let first = sketch.add_midpoint(line);
        assert_eq!(sketch.add_midpoint(line), first);
        assert_eq!(sketch.points.len(), before + 1);
    }

    fn doc() -> (PropDoc, PropFeatureId) {
        let mut doc = PropDoc::new("test");
        let cube = doc.push(FeatureOp::Primitive {
            shape: Shape::boxed([0.2; 3]),
            placement: Placement::default(),
            surface: Surface::default(),
        });
        // The far cap: the cube's +Z face.
        let face = GeomRef { element: Element::Face(1), source: Source { feature: cube, copies: vec![] } };
        let top = doc.push(crate::prop::slot::plane_through_face(face));
        doc.push(FeatureOp::Sketch { on: PlaneRef::Origin(OriginPlane::Xz), sketch: triangle() });
        doc.push(FeatureOp::Sketch { on: PlaneRef::Feature(top), sketch: triangle() });
        (doc, top)
    }

    #[test]
    fn ids_are_shared_and_never_reused() {
        let sketch = triangle();
        let mut ids: Vec<SketchId> =
            sketch.points.iter().map(|p| p.id).chain(sketch.entities.iter().map(SketchEntity::id)).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 6);
        assert_eq!(sketch.next_id, 6);
    }

    #[test]
    fn a_sketch_survives_the_file() {
        let (doc, _) = doc();
        let text = to_text(&doc).unwrap();
        assert_eq!(parse(&text).unwrap(), doc, "{text}");
    }

    #[test]
    fn a_sketch_is_drawn_on_its_plane_and_makes_no_body() {
        let (doc, _) = doc();
        let evaluated = evaluate(&doc.features);
        assert!(evaluated.problems.is_empty(), "{:?}", evaluated.problems);
        assert_eq!(evaluated.bodies.len(), 1, "only the cube");
        assert_eq!(evaluated.sketches.len(), 2);

        // On XZ the sketch's x is world X and its y is world -Z.
        let floor = &evaluated.sketches[0];
        assert!(floor.world(Vec2::new(0.05, 0.0)).distance(Vec3::new(0.05, 0.0, 0.0)) < 1e-6);
        assert!(floor.world(Vec2::new(0.0, 0.05)).distance(Vec3::new(0.0, 0.0, -0.05)) < 1e-6);

        let on_top = &evaluated.sketches[1];
        for (a, b, _) in on_top.world_lines() {
            assert!((a.z - 0.1).abs() < 1e-6 && (b.z - 0.1).abs() < 1e-6, "{a} {b} are off the top face");
        }
    }

    #[test]
    fn a_sketch_on_a_missing_plane_is_a_problem() {
        let mut doc = PropDoc::new("test");
        doc.push(FeatureOp::Sketch { on: PlaneRef::Feature(PropFeatureId(42)), sketch: triangle() });
        let evaluated = evaluate(&doc.features);
        assert!(evaluated.sketches.is_empty());
        assert_eq!(evaluated.problems.len(), 1);
    }

    #[test]
    fn a_sketch_is_pinned_below_its_plane() {
        let (mut doc, top) = doc();
        let on_top = doc.features.last().unwrap().id;
        assert!(doc.dependants(top).contains(&on_top));
        // Clamped rather than refused: it stops just below the plane.
        doc.move_to(on_top, 0);
        assert_eq!(doc.index_of(on_top), doc.index_of(top).map(|at| at + 1));
    }

    fn line_between(sketch: &mut Sketch, a: [f32; 2], b: [f32; 2]) -> SketchId {
        let (a, b) = (sketch.add_point(Vec2::from_array(a)), sketch.add_point(Vec2::from_array(b)));
        sketch.add_line(a, b)
    }

    fn ends(sketch: &Sketch, line: SketchId) -> (Vec2, Vec2) {
        sketch.line(line).expect("the line is still there")
    }

    /// Fails if erasing at a T-junction takes the whole line, or the wrong
    /// side of it.
    #[test]
    fn erasing_beside_a_t_junction_takes_only_that_side() {
        let mut sketch = Sketch::default();
        let bar = line_between(&mut sketch, [0.0, 0.0], [2.0, 0.0]);
        line_between(&mut sketch, [1.0, 0.0], [1.0, 1.0]);
        assert!(sketch.erase_piece(bar, Vec2::new(0.4, 0.0)));
        assert_eq!(ends(&sketch, bar), (Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0)));
        assert_eq!(sketch.points.len(), 3, "the junction's point was reused and the loose end dropped");
    }

    #[test]
    fn erasing_beside_a_crossing_takes_only_that_side() {
        let mut sketch = Sketch::default();
        let bar = line_between(&mut sketch, [0.0, 0.0], [2.0, 0.0]);
        let post = line_between(&mut sketch, [1.0, -1.0], [1.0, 1.0]);
        assert!(sketch.erase_piece(bar, Vec2::new(1.6, 0.0)));
        assert_eq!(ends(&sketch, bar), (Vec2::ZERO, Vec2::new(1.0, 0.0)));
        assert_eq!(ends(&sketch, post), (Vec2::new(1.0, -1.0), Vec2::new(1.0, 1.0)), "the other line moved");
    }

    #[test]
    fn erasing_between_two_cuts_leaves_both_ends() {
        let mut sketch = Sketch::default();
        let bar = line_between(&mut sketch, [0.0, 0.0], [3.0, 0.0]);
        line_between(&mut sketch, [1.0, -1.0], [1.0, 1.0]);
        line_between(&mut sketch, [2.0, -1.0], [2.0, 1.0]);
        assert!(sketch.erase_piece(bar, Vec2::new(1.5, 0.1)));
        assert_eq!(sketch.entities.len(), 4);
        let horizontal: Vec<(Vec2, Vec2)> =
            sketch.lines().filter_map(|(id, ..)| sketch.line(id)).filter(|(a, b)| a.y == 0.0 && b.y == 0.0).collect();
        assert_eq!(horizontal, vec![(Vec2::ZERO, Vec2::X), (Vec2::new(2.0, 0.0), Vec2::new(3.0, 0.0))]);
    }

    #[test]
    fn erasing_a_line_nothing_cuts_takes_it_and_its_points() {
        let mut sketch = Sketch::default();
        let alone = line_between(&mut sketch, [0.0, 0.0], [1.0, 0.0]);
        assert!(sketch.erase_piece(alone, Vec2::new(0.5, 0.0)));
        assert!(sketch.entities.is_empty() && sketch.points.is_empty());
    }

    /// Fails if a drag erases the pieces it did not pass through.
    #[test]
    fn dragging_through_erases_only_what_it_crossed() {
        let mut sketch = Sketch::default();
        let bar = line_between(&mut sketch, [0.0, 0.0], [2.0, 0.0]);
        let post = line_between(&mut sketch, [1.0, -1.0], [1.0, 1.0]);
        let erased = sketch.erase_along(&[Vec2::new(0.5, -0.5), Vec2::new(0.5, 0.5), Vec2::new(0.6, 2.0)]);
        assert_eq!(erased, 1);
        assert_eq!(ends(&sketch, bar), (Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0)));
        assert!(sketch.line(post).is_some());

        // Round the junction: both halves of the post and what is left of the
        // bar, in one stroke.
        let erased = sketch.erase_along(&[Vec2::new(0.5, 0.5), Vec2::new(1.5, 0.5), Vec2::new(1.5, -0.5), Vec2::new(0.5, -0.5)]);
        assert_eq!(erased, 3);
        assert!(sketch.entities.is_empty() && sketch.points.is_empty());
    }


    /// Fails if erasing a line's middle, which gives the far end a new id,
    /// loses the region along that end.
    #[test]
    fn erasing_a_middle_piece_keeps_the_regions_along_either_end() {
        let mut sketch = Sketch::default();
        let corners = [[0.0, 0.0], [3.0, 0.0], [3.0, 1.0], [0.0, 1.0]].map(|c| sketch.add_point(Vec2::from_array(c)));
        let bottom = sketch.add_line(corners[0], corners[1]);
        for i in 1..4 {
            sketch.add_line(corners[i], corners[(i + 1) % 4]);
        }
        line_between(&mut sketch, [1.0, 0.0], [1.0, 1.0]);
        line_between(&mut sketch, [2.0, 0.0], [2.0, 1.0]);
        let arrangement = arrange(&sketch);
        let (left, right) = (Vec2::new(0.5, 0.5), Vec2::new(2.5, 0.5));
        let ids = [left, right].map(|at| sketch.adopt_region(arrangement.region_at(at).unwrap()));

        assert!(sketch.erase_piece(bottom, Vec2::new(1.5, 0.0)));
        let after = arrange(&sketch);
        for (id, at) in ids.into_iter().zip([left, right]) {
            let entry = sketch.region(id).unwrap();
            let found = after.resolve(&entry.name(), Vec2::from_array(entry.hint)).expect("the region is still named");
            assert!(found.contains(at));
        }
    }

}
