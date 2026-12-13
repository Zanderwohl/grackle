//! A path: a chain of spans from a start node to an end, each a line, an arc,
//! a Bézier or a B-spline. A floor path is drawn in plan and laid onto
//! whatever floor is under it; a floating path ([`PathLay::Floating`]) is
//! drawn through its nodes in space and laid on nothing. Both are one
//! feature, so everything that reads a path reads either. See
//! `documentation/paths.md`.
//!
//! Nodes are named by [`SketchId`], as a sketch's points are, so a span names
//! its ends and controls by id and a shared node is one point. On a floor
//! path a node's height picks the floor the path lands on near it, and
//! nothing else: between two
//! nodes the height is interpolated along the span, and [`drape`] drops each
//! sample onto the first floor under it, so a path follows slopes and steps
//! and runs over or under a bridge depending on which side of it its nodes are.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};
use strum_macros::EnumIter;

use crate::common::ray::{ray_intersects_aabb, PickBox};
use crate::common::world_surface::{self, Face};
use crate::common::PointResolutionError;
use crate::editor::editable::{insert_if_changed, Feature, FeatureId, FeatureTrait, PointRef, BROKEN};
use crate::editor::mirror::Mirroring;
use crate::get;
use crate::prop::curve::{clamped_knots, Curve2};
use crate::prop::sketch::SketchId;

/// Meters a path is drawn above the floor it lies on.
pub const LIFT: f32 = 0.02;

/// How far above a sample's interpolated height a floor still catches it, in
/// meters: a step up this high between two nodes is followed rather than
/// tunneled under.
pub const REACH_UP: f32 = 0.6;

/// Meters between samples laid onto the floor, at most, so a step or the edge
/// of a slope shows within this much of where it is.
pub const DRAPE_STEP: f32 = 0.25;

/// Cosine of the steepest floor a path lies on, as for a body.
const FLOOR: f32 = crate::game::player::WALKABLE;

/// Asked for through `retarget_request`: draws more spans on from the path's end.
pub const EXTEND: &str = "@extend";

pub const LINE_COLOR: Color = Color::srgb_u8(255, 170, 40);
pub const NODE_COLOR: Color = Color::srgb_u8(255, 200, 110);
pub const CONTROL_COLOR: Color = Color::srgb_u8(120, 200, 255);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, EnumIter)]
pub enum SpanKind {
    #[default]
    Line,
    Arc,
    Bezier,
    BSpline,
}

impl SpanKind {
    pub fn name(self) -> String {
        match self {
            SpanKind::Line => get!("editor.features.path.kind.line"),
            SpanKind::Arc => get!("editor.features.path.kind.arc"),
            SpanKind::Bezier => get!("editor.features.path.kind.bezier"),
            SpanKind::BSpline => get!("editor.features.path.kind.b_spline"),
        }
    }
}

/// Whether a path lies on the floor or floats where its nodes are. Which tool
/// draws it, and its kind's name, follow from it.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathLay {
    /// Drawn in plan, its height interpolated between nodes, then laid onto the floor.
    #[default]
    Floor,
    /// Drawn through its nodes and controls in space, and laid on nothing.
    Floating,
}

impl PathLay {
    fn is_floor(&self) -> bool {
        *self == PathLay::Floor
    }

    pub fn tool(self) -> crate::tool::Tools {
        match self {
            PathLay::Floor => crate::tool::Tools::Path,
            PathLay::Floating => crate::tool::Tools::FloatingPath,
        }
    }

    /// Whether `feature` is a floor path: what walkers, creeps and path
    /// textures follow. None reads a floating path yet.
    pub fn on_the_floor(feature: &dyn FeatureTrait) -> bool {
        feature.path().is_some_and(|path| path.lay == PathLay::Floor)
    }

    /// Whether a path's entity, by its lay, is followed on the floor. A path
    /// entity without one has not been dressed yet and counts as a floor path.
    pub fn followed(lay: Option<&PathLay>) -> bool {
        lay.is_none_or(|lay| *lay == PathLay::Floor)
    }

    pub fn of_tool(tool: &crate::tool::Tools) -> Option<Self> {
        match tool {
            crate::tool::Tools::Path => Some(PathLay::Floor),
            crate::tool::Tools::FloatingPath => Some(PathLay::Floating),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: SketchId,
    pub at: PointRef,
}

/// A span's shape and the nodes that shape it. Externally tagged: RON writes
/// an internally tagged enum with its struct name and cannot read it back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SpanShape {
    Line,
    /// From its start through `through` to its end.
    Arc { through: SketchId },
    /// Pulled toward `controls` in order: one is a quadratic, two a cubic.
    Bezier { controls: Vec<SketchId> },
    /// A clamped B-spline, of degree three at most, whose control polygon runs
    /// from its start through `controls` to its end. It passes through only
    /// its ends.
    BSpline { controls: Vec<SketchId> },
}

impl SpanShape {
    pub fn kind(&self) -> SpanKind {
        match self {
            SpanShape::Line => SpanKind::Line,
            SpanShape::Arc { .. } => SpanKind::Arc,
            SpanShape::Bezier { .. } => SpanKind::Bezier,
            SpanShape::BSpline { .. } => SpanKind::BSpline,
        }
    }

    pub fn controls(&self) -> Vec<SketchId> {
        match self {
            SpanShape::Line => vec![],
            SpanShape::Arc { through } => vec![*through],
            SpanShape::Bezier { controls } | SpanShape::BSpline { controls } => controls.clone(),
        }
    }
}

/// One span, from where the one before it ends (the path's start for the
/// first) to `to`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub id: SketchId,
    pub to: SketchId,
    pub shape: SpanShape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Problem {
    /// Not there, or does not resolve.
    MissingNode(SketchId),
    /// An arc through three points on one line, drawn straight.
    Straight(SketchId),
    /// A line or arc whose ends stand in one place.
    ZeroLength(SketchId),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct EditorPath {
    /// Left out of the file for a floor path, so older maps read unchanged.
    #[serde(default, skip_serializing_if = "PathLay::is_floor")]
    lay: PathLay,
    /// Shared by nodes and spans, never reused.
    next_id: u32,
    start: SketchId,
    nodes: Vec<Node>,
    spans: Vec<Span>,
    #[serde(skip)]
    resolved_nodes: Vec<(SketchId, Vec3)>,
    /// Each unbroken run of spans, before draping.
    #[serde(skip)]
    curve: Vec<Vec<Vec3>>,
    #[serde(skip)]
    problems: Vec<Problem>,
    #[serde(skip)]
    entity: Option<Entity>,
}

/// Each unbroken run of spans, before draping.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct PathCurve(pub Vec<Vec<Vec3>>);

/// The path laid onto the floor, [`LIFT`] above it: what a gamemode follows.
/// Written by `drape_paths` from the [`PathCurve`] and the baked rooms.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct PathLine(pub Vec<Vec<Vec3>>);

impl EditorPath {
    /// `kinds` draw the spans as in [`Self::extend`]. `None` with fewer than two points.
    pub fn from_chain(points: &[(PointRef, Vec3)], kinds: &[SpanKind], closed: bool) -> Option<Self> {
        Self::from_chain_laid(PathLay::Floor, points, kinds, closed)
    }

    /// As [`Self::from_chain`]; the lay is set first, so each curve's
    /// controls start where that lay would put them.
    pub fn from_chain_laid(lay: PathLay, points: &[(PointRef, Vec3)], kinds: &[SpanKind], closed: bool) -> Option<Self> {
        let ((first, position), rest) = points.split_first()?;
        if rest.is_empty() {
            return None;
        }
        let mut path = Self::empty();
        path.lay = lay;
        path.start = path.add_node(first.clone());
        path.resolved_nodes.push((path.start, *position));
        path.extend(rest, kinds, closed);
        Some(path)
    }

    pub fn is_closed(&self) -> bool {
        !self.spans.is_empty() && self.end() == self.start
    }

    /// Adds a span from the end to each of `points`, and one more back to the
    /// start when `closed`. `kinds[k]` draws the `k`th new span; a missing one
    /// is a line. Consecutive B-spline spans join into one, whose controls are
    /// the points between.
    pub fn extend(&mut self, points: &[(PointRef, Vec3)], kinds: &[SpanKind], closed: bool) {
        let ids: Vec<SketchId> = points
            .iter()
            .map(|(at, position)| {
                let id = self.add_node(at.clone());
                self.resolved_nodes.push((id, *position));
                id
            })
            .collect();
        let targets: Vec<SketchId> = ids.into_iter().chain(closed.then_some(self.start)).collect();
        let kind = |k: usize| kinds.get(k).copied().unwrap_or_default();
        // Every span stands before any is reshaped: reshaping drops the nodes no
        // span names, which would take the points still to come.
        let mut curved = Vec::new();
        let mut k = 0;
        // B-spline after a B-spline continues it, as drawing both in one go would.
        if kind(0) == SpanKind::BSpline
            && let Some(Span { to, shape: SpanShape::BSpline { controls }, .. }) = self.spans.last_mut()
        {
            let mut last = 0;
            while last + 1 < targets.len() && kind(last + 1) == SpanKind::BSpline {
                last += 1;
            }
            if let Some(end) = targets.get(last) {
                controls.push(*to);
                controls.extend(&targets[..last]);
                *to = *end;
                k = last + 1;
            }
        }
        while k < targets.len() {
            let id = self.take_id();
            if kind(k) == SpanKind::BSpline {
                let mut last = k;
                while last + 1 < targets.len() && kind(last + 1) == SpanKind::BSpline {
                    last += 1;
                }
                self.spans.push(Span { id, to: targets[last], shape: SpanShape::BSpline { controls: targets[k..last].to_vec() } });
                k = last + 1;
            } else {
                self.spans.push(Span { id, to: targets[k], shape: SpanShape::Line });
                if kind(k) != SpanKind::Line {
                    curved.push((self.spans.len() - 1, kind(k)));
                }
                k += 1;
            }
        }
        // In order, so each leaves the way the one before it arrives.
        for (index, kind) in curved {
            self.reshape(index, kind);
        }
        self.build_curve();
    }

    pub fn lay(&self) -> PathLay {
        self.lay
    }

    /// The curve is drawn again, since a floating span is not drawn in plan.
    pub fn set_lay(&mut self, lay: PathLay) {
        self.lay = lay;
        self.build_curve();
    }

    pub fn with_lay(mut self, lay: PathLay) -> Self {
        self.set_lay(lay);
        self
    }

    fn empty() -> Self {
        Self {
            lay: PathLay::Floor,
            next_id: 0,
            start: SketchId(0),
            nodes: Vec::new(),
            spans: Vec::new(),
            resolved_nodes: Vec::new(),
            curve: Vec::new(),
            problems: Vec::new(),
            entity: None,
        }
    }

    fn take_id(&mut self) -> SketchId {
        let id = SketchId(self.next_id);
        self.next_id += 1;
        id
    }

    fn add_node(&mut self, at: PointRef) -> SketchId {
        let id = self.take_id();
        self.nodes.push(Node { id, at });
        id
    }

    fn add_placed_node(&mut self, at: Vec3) -> SketchId {
        let id = self.add_node(PointRef::absolute(at.x, at.y, at.z));
        self.resolved_nodes.push((id, at));
        id
    }

    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn start(&self) -> SketchId {
        self.start
    }

    /// Where the path ends: the last span's end, or its start with no spans.
    pub fn end(&self) -> SketchId {
        self.spans.last().map_or(self.start, |span| span.to)
    }

    pub fn curve(&self) -> &[Vec<Vec3>] {
        &self.curve
    }

    /// Meters, every run together.
    pub fn length(&self) -> f32 {
        self.curve.iter().map(|run| run.windows(2).map(|pair| pair[0].distance(pair[1])).sum::<f32>()).sum()
    }

    pub fn node_at(&self, id: SketchId) -> Option<Vec3> {
        self.resolved_nodes.iter().find(|(node, _)| *node == id).map(|(_, at)| *at)
    }

    pub fn is_end(&self, id: SketchId) -> bool {
        id == self.start || self.spans.iter().any(|span| span.to == id)
    }

    /// `true` marks a control.
    pub fn handles(&self) -> Vec<(SketchId, Vec3, bool)> {
        self.resolved_nodes.iter().map(|(id, at)| (*id, *at, !self.is_end(*id))).collect()
    }

    fn span_from(&self, index: usize) -> SketchId {
        match index {
            0 => self.start,
            _ => self.spans[index - 1].to,
        }
    }

    /// In plan (world `x`, `z`), with the heights of its two ends.
    fn span_plan(&self, index: usize) -> Result<(Curve2, f32, f32, Option<Problem>), Problem> {
        let span = &self.spans[index];
        let from = self.span_from(index);
        let at = |id: SketchId| self.node_at(id).ok_or(Problem::MissingNode(id));
        let (a, b) = (at(from)?, at(span.to)?);
        let plan = |p: Vec3| Vec2::new(p.x, p.z);
        let controls = span.shape.controls().into_iter().map(at).collect::<Result<Vec<_>, _>>()?;
        // A double-click puts two nodes in one place.
        if matches!(span.shape, SpanShape::Line | SpanShape::Arc { .. }) && plan(a).distance(plan(b)) < 1e-4 {
            return Err(Problem::ZeroLength(span.id));
        }
        let mut note = None;
        let curve = match &span.shape {
            SpanShape::Line => Curve2::Line { a: plan(a), b: plan(b) },
            SpanShape::Arc { .. } => arc_through(plan(a), plan(controls[0]), plan(b)).unwrap_or_else(|| {
                note = Some(Problem::Straight(span.id));
                Curve2::Line { a: plan(a), b: plan(b) }
            }),
            SpanShape::Bezier { .. } => Curve2::Bezier { points: polygon(a, &controls, b) },
            SpanShape::BSpline { .. } => {
                let points = polygon(a, &controls, b);
                let degree = (points.len() - 1).min(3);
                Curve2::Nurbs { degree, weights: vec![1.0; points.len()], knots: clamped_knots(points.len(), degree), points }
            }
        };
        Ok((curve, a.y, b.y, note))
    }

    /// The span as points in the world: on a floor path its height
    /// interpolated by distance along it between its ends' heights, on a
    /// floating one drawn through its nodes in space.
    fn span_points(&self, index: usize) -> Result<(Vec<Vec3>, Option<Problem>), Problem> {
        if self.lay == PathLay::Floating {
            return self.span_in_space(index);
        }
        let (curve, from, to, note) = self.span_plan(index)?;
        let facets = curve.facets();
        let along: Vec<f32> = std::iter::once(0.0)
            .chain(facets.windows(2).scan(0.0, |total, pair| {
                *total += pair[0].distance(pair[1]);
                Some(*total)
            }))
            .collect();
        let length = along.last().copied().unwrap_or(0.0);
        let points = facets
            .iter()
            .zip(&along)
            .map(|(p, s)| {
                let t = if length > 0.0 { s / length } else { 0.0 };
                Vec3::new(p.x, from + (to - from) * t, p.y)
            })
            .collect();
        Ok((points, note))
    }

    /// A floating span. An arc lies in the plane of its three nodes; a Bézier
    /// or B-spline is evaluated on each axis, which is exact since neither is
    /// rational here.
    fn span_in_space(&self, index: usize) -> Result<(Vec<Vec3>, Option<Problem>), Problem> {
        let span = &self.spans[index];
        let at = |id: SketchId| self.node_at(id).ok_or(Problem::MissingNode(id));
        let (a, b) = (at(self.span_from(index))?, at(span.to)?);
        let controls = span.shape.controls().into_iter().map(at).collect::<Result<Vec<_>, _>>()?;
        if matches!(span.shape, SpanShape::Line | SpanShape::Arc { .. }) && a.distance(b) < 1e-4 {
            return Err(Problem::ZeroLength(span.id));
        }
        let points = match &span.shape {
            SpanShape::Line => vec![a, b],
            SpanShape::Arc { .. } => match arc_in_space(a, controls[0], b) {
                Some(points) => points,
                None => return Ok((vec![a, b], Some(Problem::Straight(span.id)))),
            },
            SpanShape::Bezier { .. } => {
                let points = polygon_in_space(a, &controls, b);
                along_axes(&points, |plan| Curve2::Bezier { points: plan })
            }
            SpanShape::BSpline { .. } => {
                let points = polygon_in_space(a, &controls, b);
                let degree = (points.len() - 1).min(3);
                let knots = clamped_knots(points.len(), degree);
                along_axes(&points, |plan| Curve2::Nurbs { degree, weights: vec![1.0; plan.len()], knots: knots.clone(), points: plan })
            }
        };
        Ok((points, None))
    }

    fn end_tangent(&self, index: usize) -> Option<Vec2> {
        let (points, _) = self.span_points(index).ok()?;
        let n = points.len();
        (n >= 2).then(|| (points[n - 1] - points[n - 2]).xz().try_normalize()).flatten()
    }

    fn end_tangent_in_space(&self, index: usize) -> Option<Vec3> {
        let (points, _) = self.span_points(index).ok()?;
        let n = points.len();
        (n >= 2).then(|| (points[n - 1] - points[n - 2]).try_normalize()).flatten()
    }

    fn build_curve(&mut self) {
        self.problems.clear();
        self.curve.clear();
        let mut run: Vec<Vec3> = Vec::new();
        for index in 0..self.spans.len() {
            match self.span_points(index) {
                Ok((points, note)) => {
                    self.problems.extend(note);
                    let joins = run.last().is_some_and(|last| points.first().is_some_and(|first| last.distance(*first) < 1e-4));
                    if !joins && !run.is_empty() {
                        self.curve.push(std::mem::take(&mut run));
                    }
                    let skip = usize::from(joins);
                    run.extend(points.into_iter().skip(skip));
                }
                Err(problem) => {
                    if !self.problems.contains(&problem) {
                        self.problems.push(problem);
                    }
                    if !run.is_empty() {
                        self.curve.push(std::mem::take(&mut run));
                    }
                }
            }
        }
        if run.len() >= 2 {
            self.curve.push(run);
        }
    }

    /// Replaces the span's controls. A B-spline starts with a cubic Bézier's
    /// controls, so it curves the same way.
    pub fn reshape(&mut self, index: usize, kind: SpanKind) {
        let Some(span) = self.spans.get(index) else { return };
        let (from, to) = (self.span_from(index), span.to);
        let (Some(a), Some(b)) = (self.node_at(from), self.node_at(to)) else { return };
        let floating = self.lay == PathLay::Floating;
        let incoming = index.checked_sub(1).and_then(|before| self.end_tangent(before));
        let incoming_in_space = index.checked_sub(1).and_then(|before| self.end_tangent_in_space(before));
        let shape = match kind {
            SpanKind::Line => SpanShape::Line,
            SpanKind::Arc => {
                let through = match floating {
                    true => arc_default_in_space(a, b, incoming_in_space),
                    false => arc_default(a, b, incoming),
                };
                SpanShape::Arc { through: self.add_placed_node(through) }
            }
            SpanKind::Bezier | SpanKind::BSpline => {
                let defaults = match floating {
                    true => bezier_defaults_in_space(a, b, incoming_in_space),
                    false => bezier_defaults(a, b, incoming),
                };
                let controls = defaults.map(|at| self.add_placed_node(at)).to_vec();
                match kind {
                    SpanKind::Bezier => SpanShape::Bezier { controls },
                    _ => SpanShape::BSpline { controls },
                }
            }
        };
        self.spans[index].shape = shape;
        self.drop_unused_nodes();
        self.build_curve();
    }

    /// Cuts span `index` halfway along its length; each half gets fresh controls.
    pub fn split(&mut self, index: usize) {
        let Ok((points, _)) = self.span_points(index) else { return };
        let Some(middle) = halfway(&points) else { return };
        let kind = self.spans[index].shape.kind();
        let node = self.add_placed_node(middle);
        let id = self.take_id();
        let end = self.spans[index].to;
        self.spans[index].to = node;
        self.spans.insert(index + 1, Span { id, to: end, shape: SpanShape::Line });
        self.reshape(index, kind);
        self.reshape(index + 1, kind);
    }

    /// The first or last end drops its span; any other, a loop's start
    /// included, joins its two spans into one line. A loop keeps two spans
    /// and an open path one.
    pub fn remove_end(&mut self, node: SketchId) -> bool {
        if self.spans.len() < 2 || !self.is_end(node) {
            return false;
        }
        if node == self.start && self.end() == self.start {
            if self.spans.len() < 3 {
                return false;
            }
            let first = self.spans.remove(0);
            self.start = first.to;
            if let Some(last) = self.spans.last_mut() {
                last.to = first.to;
                last.shape = SpanShape::Line;
            }
        } else if node == self.start {
            self.start = self.spans.remove(0).to;
        } else if node == self.end() {
            self.spans.pop();
        } else {
            let Some(index) = self.spans.iter().position(|span| span.to == node) else { return false };
            let next = self.spans.remove(index + 1);
            self.spans[index].to = next.to;
            self.spans[index].shape = SpanShape::Line;
        }
        self.drop_unused_nodes();
        self.build_curve();
        true
    }

    pub fn add_control(&mut self, index: usize) {
        let Some(span) = self.spans.get(index) else { return };
        let last = span.shape.controls().last().copied().unwrap_or(self.span_from(index));
        let (Some(a), Some(b)) = (self.node_at(last), self.node_at(span.to)) else { return };
        let node = self.add_placed_node((a + b) / 2.0);
        match &mut self.spans[index].shape {
            SpanShape::Bezier { controls } | SpanShape::BSpline { controls } => controls.push(node),
            _ => {}
        }
        self.drop_unused_nodes();
        self.build_curve();
    }

    pub fn remove_control(&mut self, index: usize) {
        if let Some(SpanShape::Bezier { controls } | SpanShape::BSpline { controls }) = self.spans.get_mut(index).map(|span| &mut span.shape) {
            controls.pop();
        }
        self.drop_unused_nodes();
        self.build_curve();
    }

    /// Controls are reversed too, so each span draws the same curve.
    pub fn reverse(&mut self) {
        let mut ends: Vec<SketchId> = std::iter::once(self.start).chain(self.spans.iter().map(|span| span.to)).collect();
        ends.reverse();
        let mut spans = std::mem::take(&mut self.spans);
        spans.reverse();
        self.start = ends[0];
        self.spans = spans
            .into_iter()
            .zip(&ends[1..])
            .map(|(span, to)| {
                let shape = match span.shape {
                    SpanShape::Bezier { mut controls } => {
                        controls.reverse();
                        SpanShape::Bezier { controls }
                    }
                    SpanShape::BSpline { mut controls } => {
                        controls.reverse();
                        SpanShape::BSpline { controls }
                    }
                    shape => shape,
                };
                Span { id: span.id, to: *to, shape }
            })
            .collect();
        self.build_curve();
    }

    /// Through the node's `PointRef`, so one measured from another feature
    /// stays measured from it.
    pub fn drag_node(&mut self, id: SketchId, at: Vec3) -> bool {
        let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) else { return false };
        let mut moved = false;
        for (axis, value) in [(0, at.x), (1, at.y), (2, at.z)] {
            moved |= node.at.drag_axis(axis, value);
        }
        moved
    }

    fn drop_unused_nodes(&mut self) {
        let used: Vec<SketchId> = std::iter::once(self.start)
            .chain(self.spans.iter().flat_map(|span| std::iter::once(span.to).chain(span.shape.controls())))
            .collect();
        self.nodes.retain(|node| used.contains(&node.id));
        self.resolved_nodes.retain(|(id, _)| used.contains(id));
    }

    fn node_by_key(&self, key: &str) -> Option<SketchId> {
        match key {
            "" | "start" => return Some(self.start),
            "end" => return Some(self.end()),
            _ => {}
        }
        self.nodes
            .iter()
            .find(|node| key == format!("node#{}", node.id.0))
            .map(|node| node.id)
    }

    fn node_label(&self, id: SketchId) -> String {
        match self.is_end(id) {
            true => get!("editor.features.path.node", "id", id),
            false => get!("editor.features.path.control", "id", id),
        }
    }

    /// How far above the curve the drawn line may be: nothing for a floating path.
    fn reach_up(&self) -> f32 {
        match self.lay {
            PathLay::Floor => REACH_UP,
            PathLay::Floating => 0.0,
        }
    }

    fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let points = self.curve.iter().flatten().copied().chain(self.resolved_nodes.iter().map(|(_, at)| *at));
        let (low, high) = points.fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| (lo.min(p), hi.max(p)));
        (low.x <= high.x).then_some((low, high))
    }

    fn problem_text(problem: &Problem) -> String {
        match problem {
            Problem::MissingNode(id) => get!("editor.features.path.missing_node", "node", id),
            Problem::Straight(id) => get!("editor.features.path.straight", "span", id),
            Problem::ZeroLength(id) => get!("editor.features.path.zero_length", "span", id),
        }
    }

    fn draw_nodes(&self, gizmos: &mut Gizmos, with_controls: bool) {
        for (id, at) in &self.resolved_nodes {
            if self.is_end(*id) {
                gizmos.sphere(Isometry3d::from_translation(*at), 0.08, NODE_COLOR);
            }
        }
        if let (Some(start), true) = (self.node_at(self.start), with_controls) {
            gizmos.circle(Isometry3d::new(start, Quat::from_rotation_arc(Vec3::Z, Vec3::Y)), 0.2, NODE_COLOR);
        }
        if !with_controls {
            return;
        }
        for index in 0..self.spans.len() {
            let span = &self.spans[index];
            let mut chain = vec![self.span_from(index)];
            chain.extend(span.shape.controls());
            chain.push(span.to);
            let points: Vec<Vec3> = chain.iter().filter_map(|id| self.node_at(*id)).collect();
            if points.len() != chain.len() || chain.len() < 3 {
                continue;
            }
            for pair in points.windows(2) {
                crate::tool::tool_helpers::dashed_line(gizmos, pair[0], pair[1], CONTROL_COLOR, 0.1, 0.08);
            }
        }
    }
}

fn halfway(points: &[Vec3]) -> Option<Vec3> {
    let length: f32 = points.windows(2).map(|pair| pair[0].distance(pair[1])).sum();
    let mut left = length / 2.0;
    for pair in points.windows(2) {
        let step = pair[0].distance(pair[1]);
        if step >= left && step > 0.0 {
            return Some(pair[0].lerp(pair[1], left / step));
        }
        left -= step;
    }
    points.last().copied()
}

fn polygon(a: Vec3, controls: &[Vec3], b: Vec3) -> Vec<Vec2> {
    std::iter::once(a).chain(controls.iter().copied()).chain(std::iter::once(b)).map(|p| Vec2::new(p.x, p.z)).collect()
}

/// The arc from `a` through `m` to `b`; `None` when the three lie on a line.
pub fn arc_through(a: Vec2, m: Vec2, b: Vec2) -> Option<Curve2> {
    // Measured from `a`, so the cancellation in the determinant is the size of
    // the arc rather than of its distance from the origin.
    let (m0, b0) = (m - a, b - a);
    let d = 2.0 * m0.perp_dot(b0);
    let scale = m0.length_squared().max(b0.length_squared());
    if scale <= 0.0 || d.abs() <= 1e-4 * scale {
        return None;
    }
    let center = a + Vec2::new(b0.y * m0.length_squared() - m0.y * b0.length_squared(), m0.x * b0.length_squared() - b0.x * m0.length_squared()) / d;
    let angle = |p: Vec2| (p - center).to_angle();
    let ccw = |from: f32, to: f32| (to - from).rem_euclid(std::f32::consts::TAU);
    let to_b = ccw(angle(a), angle(b));
    let to_m = ccw(angle(a), angle(m));
    let sweep = if to_m <= to_b { to_b } else { to_b - std::f32::consts::TAU };
    Some(Curve2::Arc { center, start: a, end: b, sweep })
}

/// Where a new arc from `a` to `b` passes through: halfway round the arc that
/// leaves `a` along `incoming`, or one bowed left by a quarter of its chord
/// when there is no way in or `b` lies straight ahead.
fn arc_default(a: Vec3, b: Vec3, incoming: Option<Vec2>) -> Vec3 {
    let (pa, pb) = (a.xz(), b.xz());
    let through = incoming
        .and_then(|tangent| tangent_arc_middle(pa, tangent, pb))
        .unwrap_or_else(|| (pa + pb) / 2.0 + (pb - pa).perp() * 0.25);
    Vec3::new(through.x, (a.y + b.y) / 2.0, through.y)
}

fn tangent_arc_middle(a: Vec2, tangent: Vec2, b: Vec2) -> Option<Vec2> {
    let chord = b - a;
    let tangent = tangent.try_normalize()?;
    let normal = tangent.perp();
    let across = chord.dot(normal);
    if across.abs() <= 1e-3 * chord.length() {
        return None;
    }
    // Signed: the center is `radius` along the normal.
    let radius = chord.length_squared() / (2.0 * across);
    let center = a + normal * radius;
    let out = ((a + b) / 2.0 - center).try_normalize().unwrap_or(tangent);
    // A way in that turns back past the chord goes the long way round.
    let toward = if chord.dot(tangent) >= 0.0 { out } else { -out };
    Some(center + toward * radius.abs())
}

/// A cubic's two controls from `a` to `b`, a third of the chord in: the first
/// along the way in, so the path turns smoothly there, and the second back
/// along the chord, so the next span starts the same way.
fn bezier_defaults(a: Vec3, b: Vec3, incoming: Option<Vec2>) -> [Vec3; 2] {
    let chord = (b - a).xz();
    let length = chord.length() / 3.0;
    let along = chord.try_normalize().unwrap_or(Vec2::X);
    let leave = incoming.and_then(Vec2::try_normalize).unwrap_or(along);
    let first = a.xz() + leave * length;
    let second = b.xz() - along * length;
    [
        Vec3::new(first.x, a.y + (b.y - a.y) / 3.0, first.y),
        Vec3::new(second.x, a.y + (b.y - a.y) * 2.0 / 3.0, second.y),
    ]
}

fn polygon_in_space(a: Vec3, controls: &[Vec3], b: Vec3) -> Vec<Vec3> {
    std::iter::once(a).chain(controls.iter().copied()).chain(std::iter::once(b)).collect()
}

/// Pieces a curve through `points` is cut into: about one a decimeter along
/// its control polygon.
fn pieces_along(points: &[Vec3]) -> usize {
    let length: f32 = points.windows(2).map(|pair| pair[0].distance(pair[1])).sum();
    ((length / 0.1).ceil() as usize).clamp(16, 256)
}

/// A curve that is linear in its control points, built by `curve`, evaluated
/// as `x`, `z` in one plan and `y` in another.
fn along_axes(points: &[Vec3], curve: impl Fn(Vec<Vec2>) -> Curve2) -> Vec<Vec3> {
    let plan = curve(points.iter().map(|p| Vec2::new(p.x, p.z)).collect());
    let height = curve(points.iter().map(|p| Vec2::new(p.y, 0.0)).collect());
    let pieces = pieces_along(points);
    (0..=pieces)
        .map(|i| {
            let t = i as f32 / pieces as f32;
            let (across, up) = (plan.point(t), height.point(t));
            Vec3::new(across.x, up.x, across.y)
        })
        .collect()
}

/// A basis for the plane through `a` containing `u` and `v`: `u` first, then
/// the direction in the plane square to it. `None` when the two are parallel.
fn plane_basis(u: Vec3, v: Vec3) -> Option<(Vec3, Vec3)> {
    let first = u.try_normalize()?;
    let second = v.reject_from_normalized(first).try_normalize()?;
    Some((first, second))
}

/// The arc from `a` through `m` to `b`, in the plane of the three; `None`
/// when they lie on a line.
pub fn arc_in_space(a: Vec3, m: Vec3, b: Vec3) -> Option<Vec<Vec3>> {
    let (e1, e2) = plane_basis(b - a, m - a)?;
    let flat = |p: Vec3| Vec2::new((p - a).dot(e1), (p - a).dot(e2));
    let arc = arc_through(Vec2::ZERO, flat(m), flat(b))?;
    let mut points: Vec<Vec3> = arc.facets().into_iter().map(|p| a + e1 * p.x + e2 * p.y).collect();
    // Exactly at the nodes, so spans meet without a gap.
    if let Some(first) = points.first_mut() {
        *first = a;
    }
    if let Some(last) = points.last_mut() {
        *last = b;
    }
    Some(points)
}

/// As [`arc_default`], in the plane of the way in and the chord, else bowed
/// sideways in plan (or along `x` for a chord straight up).
fn arc_default_in_space(a: Vec3, b: Vec3, incoming: Option<Vec3>) -> Vec3 {
    let chord = b - a;
    let tangent_arc = incoming.and_then(|tangent| {
        let (e1, e2) = plane_basis(tangent, chord)?;
        let flat = |p: Vec3| Vec2::new((p - a).dot(e1), (p - a).dot(e2));
        let middle = tangent_arc_middle(Vec2::ZERO, Vec2::X, flat(b))?;
        Some(a + e1 * middle.x + e2 * middle.y)
    });
    tangent_arc.unwrap_or_else(|| {
        let side = Vec3::new(-chord.z, 0.0, chord.x).try_normalize().unwrap_or(Vec3::X);
        (a + b) / 2.0 + side * chord.length() * 0.25
    })
}

/// As [`bezier_defaults`], in space.
fn bezier_defaults_in_space(a: Vec3, b: Vec3, incoming: Option<Vec3>) -> [Vec3; 2] {
    let chord = b - a;
    let length = chord.length() / 3.0;
    let along = chord.try_normalize().unwrap_or(Vec3::X);
    let leave = incoming.and_then(Vec3::try_normalize).unwrap_or(along);
    [a + leave * length, b - along * length]
}

/// Where `curve` is laid onto the floor: [`drape`] answers one point per sample, in order.
pub fn samples(curve: &[Vec3]) -> Vec<Vec3> {
    let mut dense: Vec<Vec3> = Vec::new();
    for pair in curve.windows(2) {
        let pieces = ((pair[1] - pair[0]).xz().length() / DRAPE_STEP).ceil().max(1.0) as usize;
        dense.extend((0..pieces).map(|i| pair[0].lerp(pair[1], i as f32 / pieces as f32)));
    }
    dense.extend(curve.last());
    dense
}

/// Each [`DRAPE_STEP`] sample is dropped from [`REACH_UP`] above it onto the
/// first walkable face under it, then lifted [`LIFT`]. A sample with no floor
/// under it keeps its height.
pub fn drape<'a>(curve: &[Vec3], faces: impl Iterator<Item = &'a Face>) -> Vec<Vec3> {
    let floors: Vec<&Face> = faces.filter(|face| face.plane.normal.y >= FLOOR).collect();
    let grid = FloorGrid::of(&floors);
    samples(curve)
        .into_iter()
        .map(|point| {
            let from = point + Vec3::Y * REACH_UP;
            let drop = grid.under(point).filter_map(|index| world_surface::meets(floors[index], from, Vec3::NEG_Y)).min_by(f32::total_cmp);
            match drop {
                Some(t) => Vec3::new(point.x, from.y - t + LIFT, point.z),
                None => point + Vec3::Y * LIFT,
            }
        })
        .collect()
}

/// Floors filed by the `x`, `z` grid cells their box covers, so a sample is
/// tested only against the floors near it.
struct FloorGrid {
    cells: HashMap<(i32, i32), Vec<usize>>,
    /// Floors covering more cells than is worth filing, tested everywhere.
    everywhere: Vec<usize>,
}

impl FloorGrid {
    /// Meters a cell is across.
    const CELL: f32 = 2.0;
    const MOST_CELLS: i64 = 4096;

    fn cell(at: f32) -> i32 {
        (at / Self::CELL).floor() as i32
    }

    fn of(floors: &[&Face]) -> Self {
        let mut grid = Self { cells: HashMap::default(), everywhere: Vec::new() };
        for (index, face) in floors.iter().enumerate() {
            let (low, high) = face.vertices.iter().fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(lo, hi), v| {
                let p = v.xz();
                (lo.min(p), hi.max(p))
            });
            if low.x > high.x {
                continue;
            }
            let (x0, x1, z0, z1) = (Self::cell(low.x), Self::cell(high.x), Self::cell(low.y), Self::cell(high.y));
            if (x1 - x0 + 1) as i64 * (z1 - z0 + 1) as i64 > Self::MOST_CELLS {
                grid.everywhere.push(index);
                continue;
            }
            for x in x0..=x1 {
                for z in z0..=z1 {
                    grid.cells.entry((x, z)).or_default().push(index);
                }
            }
        }
        grid
    }

    fn under(&self, point: Vec3) -> impl Iterator<Item = usize> + '_ {
        let near = self.cells.get(&(Self::cell(point.x), Self::cell(point.z))).into_iter().flatten();
        near.chain(&self.everywhere).copied()
    }
}

#[typetag::serde(name = "path")]
impl FeatureTrait for EditorPath {
    fn get_point(&self, key: &str) -> Result<Vec3, PointResolutionError> {
        let id = self.node_by_key(key).ok_or(PointResolutionError::NoSuchPoint)?;
        self.node_at(id).ok_or(PointResolutionError::NoSuchPoint)
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, features: &HashMap<FeatureId, Feature>, prior_feature_order: &[FeatureId], retarget_request: &mut Option<String>) -> bool {
        enum Edit {
            Reshape(usize, SpanKind),
            Split(usize),
            AddControl(usize),
            RemoveControl(usize),
            RemoveEnd(SketchId),
            Reverse,
        }
        let mut edit = None;
        for problem in &self.problems {
            ui.colored_label(BROKEN, Self::problem_text(problem));
        }
        ui.horizontal(|ui| {
            ui.label(get!("editor.features.path.length", "meters", format!("{:.2}", self.length())));
            if ui.button(get!("editor.features.path.reverse")).clicked() {
                edit = Some(Edit::Reverse);
            }
            if ui.add_enabled(!self.is_closed(), egui::Button::new(get!("editor.features.path.edit"))).clicked() {
                *retarget_request = Some(EXTEND.into());
            }
        });

        ui.separator();
        ui.label(egui::RichText::new(get!("editor.features.path.spans")).strong());
        for index in 0..self.spans.len() {
            let span = &self.spans[index];
            let kind = span.shape.kind();
            ui.horizontal(|ui| {
                ui.label(get!("editor.features.path.span", "id", span.id, "a", self.node_label(self.span_from(index)), "b", self.node_label(span.to)));
                egui::ComboBox::from_id_salt(("path_span", span.id)).selected_text(kind.name()).show_ui(ui, |ui| {
                    use strum::IntoEnumIterator;
                    for other in SpanKind::iter() {
                        if ui.selectable_label(other == kind, other.name()).clicked() && other != kind {
                            edit = Some(Edit::Reshape(index, other));
                        }
                    }
                });
                if ui.button(get!("editor.features.path.split")).clicked() {
                    edit = Some(Edit::Split(index));
                }
                if matches!(kind, SpanKind::Bezier | SpanKind::BSpline) {
                    if ui.small_button(get!("editor.features.path.add_control")).clicked() {
                        edit = Some(Edit::AddControl(index));
                    }
                    if !span.shape.controls().is_empty() && ui.small_button(get!("editor.features.path.remove_control")).clicked() {
                        edit = Some(Edit::RemoveControl(index));
                    }
                }
            });
        }

        ui.separator();
        let mut changed = false;
        let removable = self.spans.len() >= 2;
        let labels: Vec<(SketchId, String, bool)> = self.nodes.iter().map(|node| (node.id, self.node_label(node.id), self.is_end(node.id))).collect();
        for (node, (id, label, end)) in self.nodes.iter_mut().zip(labels) {
            ui.separator();
            if end && removable && ui.small_button(get!("editor.features.path.remove_node", "node", label.clone())).clicked() {
                edit = Some(Edit::RemoveEnd(id));
            }
            changed |= node.at.editor_ui(ui, &label, features, prior_feature_order, retarget_request);
        }
        if changed {
            self.resolve_references(features);
        }
        if let Some(edit) = edit {
            match edit {
                Edit::Reshape(index, kind) => self.reshape(index, kind),
                Edit::Split(index) => self.split(index),
                Edit::AddControl(index) => self.add_control(index),
                Edit::RemoveControl(index) => self.remove_control(index),
                Edit::RemoveEnd(node) => {
                    self.remove_end(node);
                }
                Edit::Reverse => self.reverse(),
            }
            self.resolve_references(features);
            changed = true;
        }
        changed
    }

    fn type_name(&self) -> String {
        match self.lay {
            PathLay::Floor => get!("editor.features.path.title"),
            PathLay::Floating => get!("editor.features.path.floating_title"),
        }
    }

    fn type_key(&self) -> &'static str {
        "path"
    }

    fn tool(&self) -> Option<crate::tool::Tools> {
        Some(self.lay.tool())
    }

    fn transmogrify(&self, into: &crate::tool::Tools) -> Option<Box<dyn FeatureTrait>> {
        let lay = PathLay::of_tool(into)?;
        Some(Box::new(self.clone().with_lay(lay)))
    }

    /// By the boxes along its curve. As a marker it would be taken for a
    /// point and given move arrows at its start.
    fn picked_by(&self) -> crate::editor::editable::PickedBy {
        crate::editor::editable::PickedBy::Outside
    }

    fn debug_gizmos(&self, gizmos: &mut Gizmos) {
        self.draw_nodes(gizmos, false);
    }

    fn selected_gizmos(&self, gizmos: &mut Gizmos) {
        self.draw_nodes(gizmos, true);
    }

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
    }

    fn apply_to_entity(&mut self, commands: &mut Commands, entity: Entity) {
        let mut entity = commands.entity(entity);
        entity.insert_if_new((Transform::IDENTITY, Visibility::Inherited));
        insert_if_changed(&mut entity, PathCurve(self.curve.clone()));
        insert_if_changed(&mut entity, self.lay);
    }

    fn resolve_references(&mut self, features: &HashMap<FeatureId, Feature>) {
        self.resolved_nodes = self.nodes.iter_mut().filter_map(|node| node.at.resolve(features).ok().map(|at| (node.id, at))).collect();
        self.build_curve();
    }

    fn available_point_keys(&self) -> Vec<(String, String)> {
        let mut keys = vec![
            ("start".to_string(), get!("editor.features.path.start")),
            ("end".to_string(), get!("editor.features.path.end")),
        ];
        keys.extend(self.nodes.iter().map(|node| (format!("node#{}", node.id.0), self.node_label(node.id))));
        keys
    }

    fn reference_points_for_ray(&self, ray: &Ray3d) -> Vec<(String, Vec3)> {
        let Some((min, max)) = self.bounds() else { return vec![] };
        let padding = Vec3::splat(0.25);
        if !ray_intersects_aabb(ray, min - padding, max + padding + Vec3::Y * self.reach_up()) {
            return vec![];
        }
        self.nodes.iter().filter_map(|node| Some((format!("node#{}", node.id.0), self.node_at(node.id)?))).collect()
    }

    /// On a floor path, reaching [`REACH_UP`] above the curve, since the line
    /// drawn is laid on whatever floor is up to that far above it.
    fn pick_boxes(&self) -> Vec<PickBox> {
        const HALF_WIDTH: f32 = 0.15;
        let reach = self.reach_up();
        self.curve
            .iter()
            .flat_map(|run| run.windows(2))
            .filter_map(|pair| {
                let (along, length) = Dir3::new_and_length(pair[1] - pair[0]).ok()?;
                let rotation = Quat::from_rotation_arc(Vec3::X, *along);
                Some(PickBox {
                    center: (pair[0] + pair[1]) / 2.0 + rotation * Vec3::Y * (reach / 2.0),
                    rotation,
                    half_extents: Vec3::new(length / 2.0, HALF_WIDTH + reach / 2.0, HALF_WIDTH),
                })
            })
            .collect()
    }

    fn point_refs(&self) -> Vec<&PointRef> {
        self.nodes.iter().map(|node| &node.at).collect()
    }

    fn point_refs_mut(&mut self) -> Vec<&mut PointRef> {
        self.nodes.iter_mut().map(|node| &mut node.at).collect()
    }

    fn get_point_ref(&self, key: &str) -> Option<&PointRef> {
        let id = self.node_by_key(key)?;
        self.nodes.iter().find(|node| node.id == id).map(|node| &node.at)
    }

    fn get_point_ref_mut(&mut self, key: &str) -> Option<&mut PointRef> {
        let id = self.node_by_key(key)?;
        self.nodes.iter_mut().find(|node| node.id == id).map(|node| &mut node.at)
    }

    fn path(&self) -> Option<&EditorPath> {
        Some(self)
    }

    fn path_mut(&mut self) -> Option<&mut EditorPath> {
        Some(self)
    }

    fn mirror(&mut self, mirroring: &Mirroring) -> bool {
        for (_, at) in &mut self.resolved_nodes {
            *at = mirroring.point(*at);
        }
        for point in self.curve.iter_mut().flatten() {
            *point = mirroring.point(*point);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::room::Room;

    fn at(x: f32, y: f32, z: f32) -> (PointRef, Vec3) {
        (PointRef::absolute(x, y, z), Vec3::new(x, y, z))
    }

    fn resolved(mut path: EditorPath) -> EditorPath {
        path.resolve_references(&HashMap::new());
        path
    }

    fn ends_of(path: &EditorPath) -> (Vec3, Vec3) {
        let run = &path.curve()[0];
        (run[0], *run.last().unwrap())
    }

    #[test]
    fn a_chain_of_lines_runs_through_every_point() {
        let path = EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(4.0, 0.0, 3.0)], &[], false).unwrap();
        let path = resolved(path);
        assert_eq!(path.spans().len(), 2);
        assert_eq!(path.curve().len(), 1, "one unbroken run");
        assert_eq!(path.curve()[0], vec![Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 3.0)]);
        assert!((path.length() - 7.0).abs() < 1e-5);
        assert!(path.problems().is_empty(), "{:?}", path.problems());
    }

    #[test]
    fn extending_a_path_runs_on_from_its_end_and_may_close_on_its_start() {
        let mut path = resolved(EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0)], &[], false).unwrap());
        path.extend(&[at(4.0, 0.0, 4.0)], &[SpanKind::Arc], false);
        let path = resolved(path);
        let kinds: Vec<SpanKind> = path.spans().iter().map(|span| span.shape.kind()).collect();
        assert_eq!(kinds, vec![SpanKind::Line, SpanKind::Arc]);
        assert_eq!(path.node_at(path.end()), Some(Vec3::new(4.0, 0.0, 4.0)));
        assert!(!path.is_closed());
        let mut path = path;
        path.extend(&[], &[SpanKind::Line], true);
        assert!(path.is_closed());
        assert_eq!(path.spans().len(), 3);
        assert_eq!(path.curve().len(), 1, "one unbroken run");
    }

    #[test]
    fn a_b_spline_extended_with_b_spline_stays_one_span() {
        let mut path = resolved(EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(8.0, 0.0, 4.0)], &[SpanKind::BSpline; 2], false).unwrap());
        path.extend(&[at(12.0, 0.0, 0.0), at(16.0, 0.0, 4.0)], &[SpanKind::BSpline; 2], false);
        assert_eq!(path.spans().len(), 1, "one spline, as if drawn in one go");
        assert_eq!(path.spans()[0].shape.controls().len(), 3);
        assert_eq!(path.node_at(path.end()), Some(Vec3::new(16.0, 0.0, 4.0)));
    }

    #[test]
    fn one_point_is_not_a_path() {
        assert!(EditorPath::from_chain(&[at(0.0, 0.0, 0.0)], &[], false).is_none());
    }

    #[test]
    fn a_closed_chain_ends_where_it_starts() {
        let path = EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(4.0, 0.0, 3.0)], &[], true).unwrap();
        let path = resolved(path);
        assert_eq!(path.end(), path.start());
        let (first, last) = ends_of(&path);
        assert!(first.distance(last) < 1e-5);
    }

    #[test]
    fn an_arc_through_three_points_passes_through_all_three() {
        let a = Vec2::new(10.0, 0.0);
        let m = Vec2::new(0.0, 10.0);
        let b = Vec2::new(-10.0, 0.0);
        let arc = arc_through(a, m, b).unwrap();
        assert!(arc.point(0.5).distance(m) < 1e-3, "{}", arc.point(0.5));
        let clockwise = arc_through(a, Vec2::new(0.0, -10.0), b).unwrap();
        assert!(clockwise.point(0.5).distance(Vec2::new(0.0, -10.0)) < 1e-3, "the other way round");
        assert!(arc_through(a, Vec2::ZERO, b).is_none(), "three in a line");
    }

    #[test]
    fn an_arc_after_a_line_leaves_the_way_the_line_went() {
        let path = EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(8.0, 0.0, 4.0)], &[SpanKind::Line, SpanKind::Arc], false).unwrap();
        let path = resolved(path);
        let run = &path.curve()[0];
        let corner = run.iter().position(|p| p.distance(Vec3::new(4.0, 0.0, 0.0)) < 1e-5).unwrap();
        let leaving = (run[corner + 1] - run[corner]).normalize();
        assert!(leaving.dot(Vec3::X) > 0.99, "turns a corner: {leaving}");
        assert!(run.last().unwrap().distance(Vec3::new(8.0, 0.0, 4.0)) < 1e-4);
    }

    #[test]
    fn beziers_in_a_row_meet_smoothly() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 2.0), at(8.0, 0.0, -1.0), at(12.0, 0.0, 3.0)];
        let path = resolved(EditorPath::from_chain(&points, &[SpanKind::Bezier; 3], false).unwrap());
        assert_eq!(path.nodes.len(), 4 + 3 * 2, "two controls a span");
        for index in 0..2 {
            let leaving = path.end_tangent(index).unwrap();
            let (next, ..) = path.span_points(index + 1).unwrap();
            let entering = (next[1] - next[0]).xz().normalize();
            assert!(leaving.dot(entering) > 0.999, "a corner between span {index} and the next");
        }
    }

    #[test]
    fn clicks_in_b_spline_are_one_span_with_a_control_polygon() {
        let points = [at(0.0, 0.0, 0.0), at(2.0, 0.0, 3.0), at(5.0, 0.0, -2.0), at(8.0, 0.0, 0.0)];
        let path = resolved(EditorPath::from_chain(&points, &[SpanKind::BSpline; 3], false).unwrap());
        assert_eq!(path.spans().len(), 1);
        assert_eq!(path.spans()[0].shape.controls().len(), 2);
        let (first, last) = ends_of(&path);
        assert!(first.distance(Vec3::ZERO) < 1e-5 && last.distance(Vec3::new(8.0, 0.0, 0.0)) < 1e-5, "it runs from end to end");
        assert!(path.curve()[0].iter().all(|p| p.distance(Vec3::new(2.0, 0.0, 3.0)) > 0.1), "it passes through only its ends");
    }

    #[test]
    fn height_runs_evenly_from_one_end_to_the_other() {
        let path = resolved(EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 2.0, 0.0)], &[], false).unwrap());
        let mut path = path;
        path.split(0);
        let path = resolved(path);
        let middle = path.node_at(path.spans()[0].to).unwrap();
        assert!((middle - Vec3::new(2.0, 1.0, 0.0)).length() < 1e-5, "{middle}");
    }

    #[test]
    fn reversing_draws_the_same_curve_the_other_way() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 2.0), at(8.0, 0.0, -1.0)];
        let mut path = resolved(EditorPath::from_chain(&points, &[SpanKind::Bezier, SpanKind::Arc], false).unwrap());
        let before = path.curve()[0].clone();
        path.reverse();
        let path = resolved(path);
        let after = &path.curve()[0];
        assert_eq!(after.len(), before.len());
        for (a, b) in after.iter().zip(before.iter().rev()) {
            assert!(a.distance(*b) < 1e-3, "{a} against {b}");
        }
    }

    #[test]
    fn removing_a_middle_node_joins_its_spans_and_drops_their_controls() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 2.0), at(8.0, 0.0, 0.0)];
        let mut path = resolved(EditorPath::from_chain(&points, &[SpanKind::Bezier, SpanKind::Bezier], false).unwrap());
        let middle = path.spans()[0].to;
        assert!(path.remove_end(middle));
        assert_eq!(path.spans().len(), 1);
        assert_eq!(path.nodes.len(), 2, "the controls went with it");
        assert!(!path.remove_end(path.start()), "a path keeps one span");
    }

    #[test]
    fn removing_a_loops_start_keeps_it_a_loop_without_that_node() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(4.0, 0.0, 4.0), at(0.0, 0.0, 4.0)];
        let mut path = resolved(EditorPath::from_chain(&points, &[], true).unwrap());
        let gone = path.start();
        assert!(path.remove_end(gone));
        assert_eq!(path.end(), path.start(), "still a loop");
        assert_eq!(path.spans().len(), 3);
        assert!(path.nodes.iter().all(|node| node.id != gone));
        assert!(path.remove_end(path.start()));
        assert!(!path.remove_end(path.start()), "a loop keeps two spans");
    }

    #[test]
    fn split_cuts_halfway_along_the_curve() {
        let points = [at(0.0, 0.0, 0.0), at(8.0, 0.0, 0.0)];
        let mut path = resolved(EditorPath::from_chain(&points, &[SpanKind::Bezier], false).unwrap());
        // Both controls near the start, so the parameter middle is well past halfway.
        let controls = path.spans()[0].shape.controls();
        for (id, x) in controls.into_iter().zip([0.5, 1.0]) {
            path.drag_node(id, Vec3::new(x, 0.0, 2.0));
        }
        let mut path = resolved(path);
        let (before, _) = path.span_points(0).unwrap();
        let expected = halfway(&before).unwrap();
        let parameter_middle = path.span_plan(0).unwrap().0.point(0.5);
        assert!(parameter_middle.distance(expected.xz()) > 0.5, "the case tells the two apart");
        path.split(0);
        let middle = path.node_at(path.spans()[0].to).unwrap();
        assert!(middle.distance(expected) < 1e-4, "{middle} against {expected}");
    }

    #[test]
    fn two_nodes_in_one_place_are_a_zero_length_span() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(4.0, 0.0, 0.0)];
        let path = resolved(EditorPath::from_chain(&points, &[], false).unwrap());
        assert!(path.problems().contains(&Problem::ZeroLength(path.spans()[1].id)), "{:?}", path.problems());
    }

    #[test]
    fn a_pick_box_reaches_a_line_laid_on_a_floor_above_the_curve() {
        let path = resolved(EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0)], &[], false).unwrap());
        let ray = Ray3d::new(Vec3::new(2.0, 0.52, 5.0), Dir3::NEG_Z);
        assert!(path.pick_boxes().iter().any(|pick| pick.ray_distance(&ray).is_some()));
    }

    #[test]
    fn a_node_measured_from_a_feature_follows_it() {
        use crate::editor::global_point::GlobalPoint;
        let mut timeline = crate::editor::editable::FeatureTimeline::default();
        let anchor = timeline.apply_feature(Box::new(GlobalPoint::new(5.0, 0.0, 1.0)));
        let mut path = EditorPath::from_chain(&[at(0.0, 0.0, 0.0), (timeline.point(anchor, "", Vec3::ZERO), Vec3::new(5.0, 0.0, 1.0))], &[], false).unwrap();
        path.resolve_references(timeline.features_map());
        assert!(path.point_refs().iter().any(|point| point.base.as_ref().is_some_and(|base| base.source() == "=point_0")));
        assert_eq!(path.get_point("end").unwrap(), Vec3::new(5.0, 0.0, 1.0));
    }

    #[test]
    fn a_missing_node_breaks_the_run_and_says_so() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0), at(8.0, 0.0, 0.0), at(12.0, 0.0, 0.0)];
        let mut path = resolved(EditorPath::from_chain(&points, &[], false).unwrap());
        let gone = path.spans()[1].to;
        path.nodes.retain(|node| node.id != gone);
        let path = resolved(path);
        assert!(path.problems().contains(&Problem::MissingNode(gone)));
        assert_eq!(path.curve().len(), 1, "only the first span still stands whole");
    }

    fn floor_faces(rooms: &[Room]) -> Vec<Face> {
        let volumes: Vec<_> = rooms.iter().cloned().map(world_surface::Volume::air).collect();
        world_surface::of_volumes(&volumes)
    }

    #[test]
    fn a_path_laid_on_a_step_follows_it_up() {
        // Two rooms side by side, the second's floor 0.3 m higher.
        let faces = floor_faces(&[Room::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(4.0, 3.0, 4.0)), Room::new(Vec3::new(4.0, 0.3, 0.0), Vec3::new(8.0, 3.0, 4.0))]);
        let line = drape(&[Vec3::new(1.0, 0.0, 2.0), Vec3::new(7.0, 0.0, 2.0)], faces.iter());
        assert!(line.len() > 20, "cut into short pieces");
        let before = line.iter().find(|p| p.x < 3.9).unwrap();
        let after = line.iter().rev().find(|p| p.x > 4.1).unwrap();
        assert!((before.y - LIFT).abs() < 1e-4, "{before}");
        assert!((after.y - (0.3 + LIFT)).abs() < 1e-4, "{after}");
    }

    #[test]
    fn a_path_under_a_bridge_stays_on_the_floor_and_one_over_it_stays_on_it() {
        use crate::common::world_surface::Volume;
        let volumes = vec![
            Volume::air(Room::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 6.0, 10.0))),
            Volume::solid(Room::new(Vec3::new(4.0, 2.5, 0.0), Vec3::new(6.0, 3.0, 10.0))),
        ];
        let faces = world_surface::of_volumes(&volumes);
        let under = drape(&[Vec3::new(1.0, 0.0, 5.0), Vec3::new(9.0, 0.0, 5.0)], faces.iter());
        assert!(under.iter().all(|p| (p.y - LIFT).abs() < 1e-4), "under the bridge");
        let over = drape(&[Vec3::new(5.0, 3.0, 1.0), Vec3::new(5.0, 3.0, 9.0)], faces.iter());
        assert!(over.iter().all(|p| (p.y - (3.0 + LIFT)).abs() < 1e-4), "along the bridge");
    }

    fn floating(points: &[(PointRef, Vec3)], kinds: &[SpanKind]) -> EditorPath {
        resolved(EditorPath::from_chain_laid(PathLay::Floating, points, kinds, false).unwrap())
    }

    #[test]
    fn a_floating_arc_passes_through_its_three_nodes_in_space() {
        let mut path = floating(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0)], &[SpanKind::Arc]);
        let through = path.spans()[0].shape.controls()[0];
        // An arc standing upright: in plan it is a line, so only a floating path can draw it.
        path.drag_node(through, Vec3::new(2.0, 2.0, 0.0));
        let path = resolved(path);
        assert!(path.problems().is_empty(), "{:?}", path.problems());
        let run = &path.curve()[0];
        assert!(run.iter().any(|p| p.distance(Vec3::new(2.0, 2.0, 0.0)) < 0.05), "over the top");
        assert!(run.iter().all(|p| p.z.abs() < 1e-4), "in the plane of its nodes");
        assert_eq!(run[0], Vec3::ZERO);
        assert_eq!(*run.last().unwrap(), Vec3::new(4.0, 0.0, 0.0));
    }

    #[test]
    fn a_floating_bezier_is_pulled_up_by_a_raised_control() {
        let mut path = floating(&[at(0.0, 1.0, 0.0), at(6.0, 1.0, 0.0)], &[SpanKind::Bezier]);
        for id in path.spans()[0].shape.controls() {
            let was = path.node_at(id).unwrap();
            path.drag_node(id, was + Vec3::Y * 3.0);
        }
        let path = resolved(path);
        let highest = path.curve()[0].iter().map(|p| p.y).fold(f32::MIN, f32::max);
        assert!((highest - 3.25).abs() < 0.05, "a cubic reaches three quarters of the way to its raised controls: {highest}");
        let floor = resolved(path.clone().with_lay(PathLay::Floor));
        assert!(floor.curve()[0].iter().all(|p| (p.y - 1.0).abs() < 1e-4), "a floor path takes its height from its ends alone");
    }

    #[test]
    fn a_floating_path_starts_its_curves_the_way_the_span_before_left_in_space() {
        let points = [at(0.0, 0.0, 0.0), at(0.0, 4.0, 0.0), at(4.0, 4.0, 0.0)];
        let path = floating(&points, &[SpanKind::Line, SpanKind::Bezier]);
        let first = path.spans()[1].shape.controls()[0];
        let leaving = (path.node_at(first).unwrap() - Vec3::new(0.0, 4.0, 0.0)).normalize();
        assert!(leaving.dot(Vec3::Y) > 0.999, "carries on upward: {leaving}");
    }

    #[test]
    fn two_floating_nodes_stacked_are_a_span_and_two_floor_nodes_stacked_are_not() {
        let points = [at(0.0, 0.0, 0.0), at(0.0, 3.0, 0.0)];
        let up = floating(&points, &[]);
        assert!(up.problems().is_empty(), "{:?}", up.problems());
        assert!((up.length() - 3.0).abs() < 1e-5);
        let flat = resolved(EditorPath::from_chain(&points, &[], false).unwrap());
        assert!(flat.problems().contains(&Problem::ZeroLength(flat.spans()[0].id)));
    }

    #[test]
    fn a_floating_paths_pick_box_does_not_reach_up_to_a_floor() {
        let path = floating(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0)], &[]);
        let ray = Ray3d::new(Vec3::new(2.0, 0.52, 5.0), Dir3::NEG_Z);
        assert!(path.pick_boxes().iter().all(|pick| pick.ray_distance(&ray).is_none()));
    }

    #[test]
    fn a_floating_path_says_so_in_its_file_and_a_floor_path_does_not() {
        let floor = EditorPath::from_chain(&[at(0.0, 0.0, 0.0), at(4.0, 0.0, 0.0)], &[], false).unwrap();
        assert!(!ron::to_string(&floor).unwrap().contains("lay"), "older maps and new floor paths write the same");
        let text = ron::to_string(&floor.with_lay(PathLay::Floating)).unwrap();
        let back: EditorPath = ron::from_str(&text).unwrap();
        assert_eq!(back.lay(), PathLay::Floating, "{text}");
    }

    #[test]
    fn a_path_survives_a_save_and_load() {
        let points = [at(0.0, 0.0, 0.0), at(4.0, 0.0, 2.0), at(8.0, 0.0, -1.0), at(9.0, 0.0, 3.0)];
        let path = EditorPath::from_chain(&points, &[SpanKind::Arc, SpanKind::Bezier, SpanKind::BSpline], false).unwrap();
        let text = ron::to_string(&path).unwrap();
        let back: EditorPath = ron::from_str(&text).unwrap();
        assert_eq!(back.spans(), path.spans(), "{text}");
        assert_eq!(back.nodes.len(), path.nodes.len());
    }
}
