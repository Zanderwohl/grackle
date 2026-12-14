//! A prop as a document: the feature list, the selection, and undo.
//!
//! Undo is whole-document snapshots; a prop is a couple of kilobytes, so
//! cloning per edit is cheap. History does not survive closing the file.
//!
//! The game reads props, so reading goes through
//! [`AssetSource`](crate::common::assets::AssetSource) and never `std::fs`,
//! which a browser tab does not have.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::reorder;
use crate::common::skeleton::clip::ClipSet;
use crate::common::assets::{AssetError, Assets};
use crate::prop::feature::{evaluate, Axis, BodyRef, Evaluated, FeatureOp, PropFeature, PropFeatureId};
use crate::prop::refs::{AnyRef, CurveRef, DirectionRef, PointRef};
use crate::prop::seam::{JunctionRef, SeamRef};
use crate::prop::archetype::{Archetype, BreakableSpec, HatSpec, PickupSpec};
use crate::prop::hold::{HoldSpec, MuzzleSpec, ViewmodelSpec};
use crate::prop::reference::{Element, GeomRef};
use crate::prop::plane::PlaneRef;
use crate::prop::region::RegionRef;
use crate::prop::sketch::SketchId;

/// Grackle Prop: TOML, one prop per file.
pub const PROP_EXTENSION: &str = "gpp";

pub const PROPS_DIR: &str = "props";

/// What a click landed on. What it stands for as a reference is asked
/// through one conversion per kind: [`Pick::as_point`], [`Pick::as_curve`],
/// [`Pick::as_direction`], [`Pick::as_plane_source`] and [`Pick::body`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Pick {
    Body(BodyRef),
    Geom(GeomRef),
    Plane(PlaneRef),
    /// A closed region of a sketch, which is what a sweep takes.
    Region { sketch: PropFeatureId, region: RegionRef },
    /// A point of a sketch, picked from outside it.
    SketchPoint { sketch: PropFeatureId, point: SketchId },
    /// A line or curve of a sketch, picked from outside it.
    SketchCurve { sketch: PropFeatureId, entity: SketchId },
    /// An axis through the origin.
    Axis(Axis),
    DatumAxis(PropFeatureId),
    DatumPoint(PropFeatureId),
    /// Where two faces of a body meet.
    Seam(SeamRef),
    /// Where three or more faces of a body meet.
    Junction(JunctionRef),
}

impl Pick {
    /// The standing body this pick stands for. A face stands for the body it
    /// is on; a corner or an edge does not, since one on a seam belongs to two.
    pub fn body(&self, evaluated: &Evaluated) -> Option<BodyRef> {
        match self {
            Pick::Body(id) => evaluated.bodies.iter().any(|(body, _)| body == id).then_some(*id),
            Pick::Geom(reference @ GeomRef { element: Element::Face(_), .. }) => evaluated.body_of(reference),
            _ => None,
        }
    }

    pub fn as_point(&self) -> Option<PointRef> {
        match self {
            Pick::Geom(corner @ GeomRef { element: Element::Point(_), .. }) => {
                Some(PointRef::Corner { corner: corner.clone() })
            }
            Pick::SketchPoint { sketch, point } => Some(PointRef::Sketch { sketch: *sketch, point: *point }),
            Pick::DatumPoint(feature) => Some(PointRef::Datum { feature: *feature }),
            Pick::Junction(junction) => Some(PointRef::Junction { junction: junction.clone() }),
            _ => None,
        }
    }

    pub fn as_curve(&self) -> Option<CurveRef> {
        match self {
            Pick::Geom(edge @ GeomRef { element: Element::Edge(_), .. }) => Some(CurveRef::Edge { edge: edge.clone() }),
            Pick::SketchCurve { sketch, entity } => Some(CurveRef::Sketch { sketch: *sketch, entity: *entity }),
            Pick::Axis(axis) => Some(CurveRef::Axis { axis: *axis }),
            Pick::DatumAxis(feature) => Some(CurveRef::Datum { feature: *feature }),
            Pick::Seam(seam) => Some(CurveRef::Seam { seam: seam.clone() }),
            _ => None,
        }
    }

    /// Any face, flat or not; whether it is flat is a question for the build.
    pub fn as_face(&self) -> Option<GeomRef> {
        match self {
            Pick::Geom(face @ GeomRef { element: Element::Face(_), .. }) => Some(face.clone()),
            _ => None,
        }
    }

    /// A plane, or a face to stand for the plane through it.
    pub fn as_plane_source(&self) -> Option<PlaneSource> {
        match self {
            Pick::Plane(on) => Some(PlaneSource::Plane(*on)),
            _ => self.as_face().map(PlaneSource::Face),
        }
    }

    /// Along a curve, or a plane's or face's normal.
    pub fn as_direction(&self) -> Option<DirectionRef> {
        if let Some(curve) = self.as_curve() {
            return Some(DirectionRef::Along { curve });
        }
        match self.as_plane_source()? {
            PlaneSource::Plane(plane) => Some(DirectionRef::Normal { plane }),
            PlaneSource::Face(face) => Some(DirectionRef::Face { face }),
        }
    }

    /// What a plane through it would take: a point, a curve or a face.
    pub fn as_located(&self) -> Option<AnyRef> {
        if let Some(point) = self.as_point() {
            return Some(AnyRef::Point(point));
        }
        if let Some(curve) = self.as_curve() {
            return Some(AnyRef::Curve(curve));
        }
        self.as_face().map(|face| AnyRef::Face { face })
    }

    pub fn of_point(point: &PointRef) -> Option<Pick> {
        match point {
            PointRef::Origin | PointRef::Expression { .. } => None,
            PointRef::Corner { corner } => Some(Pick::Geom(corner.clone())),
            PointRef::Sketch { sketch, point } => Some(Pick::SketchPoint { sketch: *sketch, point: *point }),
            PointRef::Datum { feature } => Some(Pick::DatumPoint(*feature)),
            PointRef::Junction { junction } => Some(Pick::Junction(junction.clone())),
        }
    }

    pub fn of_curve(curve: &CurveRef) -> Pick {
        match curve {
            CurveRef::Axis { axis } => Pick::Axis(*axis),
            CurveRef::Edge { edge } => Pick::Geom(edge.clone()),
            CurveRef::Sketch { sketch, entity } => Pick::SketchCurve { sketch: *sketch, entity: *entity },
            CurveRef::Datum { feature } => Pick::DatumAxis(*feature),
            CurveRef::Seam { seam } => Pick::Seam(seam.clone()),
        }
    }

    pub fn of_direction(direction: &DirectionRef) -> Pick {
        match direction {
            DirectionRef::Along { curve } => Pick::of_curve(curve),
            DirectionRef::Normal { plane } => Pick::Plane(*plane),
            DirectionRef::Face { face } => Pick::Geom(face.clone()),
        }
    }

    pub fn of_any(reference: &AnyRef) -> Option<Pick> {
        match reference {
            AnyRef::Point(point) => Pick::of_point(point),
            AnyRef::Curve(curve) => Some(Pick::of_curve(curve)),
            AnyRef::Plane(plane) => Some(Pick::Plane(*plane)),
            AnyRef::Direction(direction) => Some(Pick::of_direction(direction)),
            AnyRef::Face { face } => Some(Pick::Geom(face.clone())),
            AnyRef::Body { body } => Some(Pick::Body(*body)),
            AnyRef::Path(_) | AnyRef::Regions { .. } => None,
        }
    }

    /// See [`PropEditor::primary_feature`].
    pub fn feature(&self, evaluated: &Evaluated) -> Option<PropFeatureId> {
        match self {
            Pick::Body(body) => Some(body.feature),
            Pick::Plane(PlaneRef::Feature(id)) | Pick::DatumAxis(id) | Pick::DatumPoint(id) => Some(*id),
            Pick::Region { sketch, .. } | Pick::SketchPoint { sketch, .. } | Pick::SketchCurve { sketch, .. } => {
                Some(*sketch)
            }
            Pick::Plane(PlaneRef::Origin(_)) | Pick::Axis(_) => None,
            Pick::Geom(_) => self.body(evaluated).map(|body| body.feature),
            Pick::Seam(name) => evaluated.seams().iter().find(|seam| seam.name == *name).map(|seam| seam.body),
            Pick::Junction(name) => evaluated.junctions().iter().find(|j| j.name == *name).map(|j| j.body),
        }
    }

    /// Every feature the pick names; if any goes, so does the pick.
    pub fn features(&self) -> Box<dyn Iterator<Item = PropFeatureId> + '_> {
        match self {
            Pick::Body(body) => Box::new(std::iter::once(body.feature)),
            Pick::Plane(PlaneRef::Feature(id)) | Pick::DatumAxis(id) | Pick::DatumPoint(id) => Box::new(std::iter::once(*id)),
            Pick::Plane(PlaneRef::Origin(_)) | Pick::Axis(_) => Box::new(std::iter::empty()),
            Pick::Region { sketch, .. } | Pick::SketchPoint { sketch, .. } | Pick::SketchCurve { sketch, .. } => {
                Box::new(std::iter::once(*sketch))
            }
            Pick::Geom(reference) => Box::new(reference.source.features()),
            Pick::Seam(name) => Box::new(name.features().into_iter()),
            Pick::Junction(name) => Box::new(name.features().into_iter()),
        }
    }
}

/// A plane, or a flat face standing in for the plane through it. Where a
/// feature needs a [`PlaneRef`], a face is given a plane feature first.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PlaneSource {
    Plane(PlaneRef),
    Face(GeomRef),
}

/// A product's name, given in the Features tab's product list or the
/// Inspector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProductName {
    pub name: String,
    pub body: BodyRef,
}

/// Bounded because each step is a whole document.
const UNDO_DEPTH: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PropDoc {
    /// A lang key, not display text.
    #[serde(default)]
    pub name_key: String,
    #[serde(default)]
    pub features: Vec<PropFeature>,
    #[serde(default)]
    pub hold: HoldSpec,
    /// First-person framing; not the same as [`HoldSpec`]'s carry.
    #[serde(default)]
    pub viewmodel: ViewmodelSpec,
    /// Absent: shots are drawn from where they really leave, the eye.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muzzle: Option<MuzzleSpec>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub archetype: Archetype,
    #[serde(default, skip_serializing_if = "is_default")]
    pub breakable: BreakableSpec,
    #[serde(default, skip_serializing_if = "is_default")]
    pub pickup: PickupSpec,
    #[serde(default, skip_serializing_if = "is_default")]
    pub hat: HatSpec,
    /// A key in `taunts.toml`: the taunt a weapon of this model offers first while held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taunt: Option<String>,
    /// A body for scale in the Model workspace; never part of the prop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand_in: Option<crate::prop::stand_in::StandIn>,
    /// Stored rather than derived from the highest id in use, so deleting the
    /// last feature cannot make the next one reuse its id.
    #[serde(default)]
    next_id: u32,
    /// Parents first. See [`crate::prop::rig`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bones: Vec<crate::prop::rig::PropBone>,
    /// Names given to products, the bodies left standing. A product with
    /// none takes the name given to the body it was made from, else its
    /// feature's; see [`PropDoc::product_name`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub products: Vec<ProductName>,
    /// Fire, reload, deploy. Here rather than in `weapons/{key}.toml` because a clip
    /// is stated relative to the hold.
    ///
    /// Must stay the last field: a TOML array-of-tables header captures every
    /// key after it, so a field serialized below `[[features]]` would be read
    /// back into the last feature.
    #[serde(default, skip_serializing_if = "ClipSet::is_empty")]
    pub animations: ClipSet,
}

impl PropDoc {
    pub fn new(name_key: impl Into<String>) -> PropDoc {
        PropDoc {
            name_key: name_key.into(),
            features: vec![],
            hold: HoldSpec::default(),
            viewmodel: ViewmodelSpec::default(),
            muzzle: None,
            archetype: Archetype::default(),
            breakable: BreakableSpec::default(),
            pickup: PickupSpec::default(),
            hat: HatSpec::default(),
            taunt: None,
            stand_in: None,
            next_id: 0,
            bones: vec![],
            products: vec![],
            animations: ClipSet::default(),
        }
    }

    fn take_id(&mut self) -> PropFeatureId {
        let id = PropFeatureId(self.next_id);
        self.next_id += 1;
        id
    }

    /// `at` is clamped to the end.
    pub fn insert_at(&mut self, at: usize, op: FeatureOp) -> PropFeatureId {
        let id = self.take_id();
        let at = at.min(self.features.len());
        self.features.insert(at, PropFeature::new(id, op));
        id
    }

    pub fn push(&mut self, op: FeatureOp) -> PropFeatureId {
        let id = self.take_id();
        self.features.push(PropFeature::new(id, op));
        id
    }

    /// Copy a feature in directly after itself. `None` for a feature that
    /// consumes anything: its copy would find its operands already eaten.
    pub fn duplicate(&mut self, id: PropFeatureId, name: String) -> Option<PropFeatureId> {
        let at = self.index_of(id)?;
        let original = &self.features[at];
        if !original.op.consumes().is_empty() {
            return None;
        }
        let mut copy = original.clone();
        let new = self.take_id();
        copy.id = new;
        copy.name = name;
        self.features.insert(at + 1, copy);
        Some(new)
    }

    /// The name given to `body`, else to the body it was made from (a cut
    /// barrel keeps the barrel's name), else its feature's, numbered when the
    /// feature made several.
    pub fn product_name(&self, body: BodyRef, evaluated: &Evaluated) -> String {
        let mut at = body;
        // Each step goes to an earlier feature, so a well-formed list ends;
        // the bound is for one that is not.
        for _ in 0..=self.features.len() {
            if let Some(named) = self.products.iter().find(|product| product.body == at) {
                return named.name.clone();
            }
            match evaluated.source_of(at) {
                Some(source) if source.feature != at.feature => at = source,
                _ => break,
            }
        }
        self.unnamed_product(body)
    }

    /// What [`Self::product_name`] falls back to.
    pub fn unnamed_product(&self, body: BodyRef) -> String {
        let name = self
            .feature(body.feature)
            .map(|feature| feature.name.clone())
            .unwrap_or_else(|| crate::get!("prop.inspector.missing", "id", body.feature));
        match body.of {
            1 => name,
            of => crate::get!("prop.inspector.body_of", "name", name, "index", body.index + 1, "of", of),
        }
    }

    /// A blank name, or the one it would have anyway, clears it.
    pub fn name_product(&mut self, body: BodyRef, name: &str, evaluated: &Evaluated) {
        self.products.retain(|product| product.body != body);
        let name = name.trim();
        if !name.is_empty() && name != self.product_name(body, evaluated) {
            self.products.push(ProductName { body, name: name.to_owned() });
        }
    }

    pub fn feature(&self, id: PropFeatureId) -> Option<&PropFeature> {
        self.features.iter().find(|feature| feature.id == id)
    }

    pub fn feature_mut(&mut self, id: PropFeatureId) -> Option<&mut PropFeature> {
        self.features.iter_mut().find(|feature| feature.id == id)
    }

    /// Renames feature `id`, rewriting every expression that reads it by its old name. Refuses a
    /// name another feature has, since a reader would then read whichever is listed nearer.
    pub fn rename(&mut self, id: PropFeatureId, name: &str) -> bool {
        let name = name.trim();
        let Some(old) = self.feature(id).map(|feature| feature.name.clone()) else { return false };
        if name.is_empty() || name == old || self.features.iter().any(|feature| feature.name == name) {
            return false;
        }
        self.rewrite_readers(id, &old, name);
        self.feature_mut(id).expect("looked up above").name = name.to_owned();
        true
    }

    /// Rewrites `old` to `new` in the features that read feature `id` by `old`: those after it, up
    /// to and including the next feature of the same name, whose own fields still read this one.
    fn rewrite_readers(&mut self, id: PropFeatureId, old: &str, new: &str) {
        let Some(at) = self.index_of(id) else { return };
        let end = self.features[at + 1..].iter().position(|feature| feature.name == old).map_or(self.features.len(), |next| at + 1 + next + 1);
        let rewrite = |source: &str| birdbrain::rename(source, old, new, &[]);
        for feature in &mut self.features[at + 1..end] {
            for field in feature.op.expression_fields_mut() {
                field.rewrite(&rewrite);
            }
            if let FeatureOp::Variables { rows, .. } = &mut feature.op {
                for row in rows {
                    if let Some(renamed) = rewrite(&row.expression) {
                        row.expression = renamed;
                    }
                }
            }
        }
    }

    /// The pick an expression point stands for, if it reads a sketch's point (`Sketch[4]`) or a
    /// datum point (`Point`) by the name it has above feature `before`, as tools write them.
    pub fn pick_of_expression(&self, before: PropFeatureId, expression: &str) -> Option<Pick> {
        let expression = expression.strip_prefix('=')?.trim();
        let at = self.index_of(before)?;
        self.features[..at].iter().rev().filter(|feature| feature.enabled).find_map(|feature| {
            let rest = expression.strip_prefix(birdbrain::written_name(&feature.name).as_str())?;
            match &feature.op {
                FeatureOp::Point { .. } if rest.is_empty() => Some(Pick::DatumPoint(feature.id)),
                FeatureOp::Sketch { .. } => {
                    let id = rest.strip_prefix('[')?.strip_suffix(']')?.trim().parse().ok()?;
                    Some(Pick::SketchPoint { sketch: feature.id, point: SketchId(id) })
                }
                _ => None,
            }
        })
    }

    /// Writes the sketch and datum points `op` holds as expressions reading those features by name,
    /// first giving each a name no other feature has. Call it on a copy taken after any renames,
    /// since a rename rewrites the features in the document.
    pub fn name_points(&mut self, op: &mut FeatureOp, scope: &crate::prop::refs::Scope) {
        for id in op.features_pointed_at() {
            self.name_uniquely(id);
        }
        op.name_points(&self.features, scope);
    }

    /// Gives feature `id` a name no other feature has, adding a number if needed, so an expression
    /// can read it.
    pub fn name_uniquely(&mut self, id: PropFeatureId) {
        let Some(name) = self.feature(id).map(|feature| feature.name.clone()) else { return };
        let taken = |doc: &PropDoc, candidate: &str| doc.features.iter().any(|feature| feature.id != id && feature.name == candidate);
        if !taken(self, &name) && !name.is_empty() {
            return;
        }
        let base = if name.is_empty() { self.feature(id).map(|feature| feature.op.type_name()).unwrap_or_default() } else { name.clone() };
        let unique = (2..).map(|n| format!("{base} {n}")).find(|candidate| !taken(self, candidate)).expect("some number is free");
        self.rewrite_readers(id, &name, &unique);
        self.feature_mut(id).expect("looked up above").name = unique;
    }

    pub fn index_of(&self, id: PropFeatureId) -> Option<usize> {
        self.features.iter().position(|feature| feature.id == id)
    }

    pub fn remove(&mut self, id: PropFeatureId) {
        self.features.retain(|feature| feature.id != id);
        self.prune_products();
        self.prune_sketch_regions();
    }

    /// Drops names of bodies whose feature is gone or makes none. A piece's
    /// name is kept while it is not standing, since a drag can bring it back.
    pub fn prune_products(&mut self) {
        let features = &self.features;
        self.products.retain(|product| {
            features.iter().find(|feature| feature.id == product.body.feature).is_some_and(|feature| feature.op.makes_body())
        });
    }

    /// Drops sketch region entries no sweep names, unless they were labeled.
    pub fn prune_sketch_regions(&mut self) {
        let used: Vec<(PropFeatureId, SketchId)> = self
            .features
            .iter()
            .flat_map(|feature| feature.op.sketch_regions())
            .flat_map(|(sketch, regions)| regions.into_iter().map(move |region| (sketch, region)))
            .collect();
        for feature in &mut self.features {
            let id = feature.id;
            if let FeatureOp::Sketch { sketch, .. } = &mut feature.op {
                let mine: Vec<SketchId> = used.iter().filter(|(on, _)| *on == id).map(|(_, region)| *region).collect();
                sketch.prune_regions(&mine);
            }
        }
    }

    /// The first row of each name marked a parameter, in enabled Variables features, in list order.
    pub fn parameters(&self) -> Vec<&crate::editor::variables::Row> {
        let mut seen = std::collections::BTreeSet::new();
        self.features
            .iter()
            .filter(|feature| feature.enabled)
            .flat_map(|feature| match &feature.op {
                FeatureOp::Variables { rows, .. } => rows.as_slice(),
                _ => &[],
            })
            .filter(|row| row.parameter && row.defines().is_some_and(|name| seen.insert(name)))
            .collect()
    }

    /// A node per feature, or per row of a Variables feature: a feature depends on what it names
    /// and on the rows defining what its fields read. A hand-edited file can repeat an id or name a
    /// feature as its own operand; `Plan` refuses a repeated key, and a self-reference underflows the
    /// drag bounds, so both are left out.
    pub fn plan(&self) -> birdbrain::Plan<PlanKey> {
        let mut seen = std::collections::HashSet::new();
        let mut nodes = Vec::new();
        for feature in self.features.iter().filter(|feature| seen.insert(feature.id)) {
            let id = feature.id;
            if let FeatureOp::Variables { rows, .. } = &feature.op {
                for row in rows {
                    let node = birdbrain::Node::new(PlanKey::Row(id, row.id)).reading(row.reads());
                    nodes.push(match row.defines() {
                        Some(name) => node.defining(name),
                        None => node,
                    });
                }
                continue;
            }
            let named = feature.op.depends_on().into_iter().filter(|named| *named != id).map(PlanKey::Feature);
            let reads = feature.op.expression_fields().into_iter().flat_map(|field| field.reads());
            let node = birdbrain::Node::new(PlanKey::Feature(id)).depending_on(named).reading(reads);
            // The features whose points an expression can read by name; see `members_of`.
            nodes.push(match &feature.op {
                FeatureOp::Sketch { .. } | FeatureOp::Point { .. } => node.defining(feature.name.clone()),
                _ => node,
            });
        }
        birdbrain::Plan::new(nodes).expect("repeated ids are left out")
    }

    /// For every feature, what its nodes depend on and what depends on them, each once in list
    /// order and without the feature itself. One plan for the whole list.
    pub fn relations(&self) -> std::collections::HashMap<PropFeatureId, (Vec<PropFeatureId>, Vec<PropFeatureId>)> {
        let mut found: std::collections::HashMap<PropFeatureId, (std::collections::BTreeSet<PropFeatureId>, std::collections::BTreeSet<PropFeatureId>)> = Default::default();
        for node in self.plan().nodes() {
            let owner = node.key.feature();
            for dep in node.deps.iter().map(|dep| dep.feature()).filter(|dep| *dep != owner) {
                found.entry(owner).or_default().0.insert(dep);
                found.entry(dep).or_default().1.insert(owner);
            }
        }
        let index: std::collections::HashMap<PropFeatureId, usize> = self.features.iter().enumerate().map(|(at, feature)| (feature.id, at)).collect();
        let in_order = |set: std::collections::BTreeSet<PropFeatureId>| {
            let mut list: Vec<PropFeatureId> = set.into_iter().collect();
            list.sort_by_key(|id| index.get(id).copied().unwrap_or(usize::MAX));
            list
        };
        found.into_iter().map(|(id, (depends_on, dependants))| (id, (in_order(depends_on), in_order(dependants)))).collect()
    }

    fn related(&self, id: PropFeatureId) -> (Vec<PropFeatureId>, Vec<PropFeatureId>) {
        self.relations().remove(&id).unwrap_or_default()
    }

    /// Everything that names `id`, as an operand or a reference, or reads one of its rows.
    pub fn dependants(&self, id: PropFeatureId) -> Vec<PropFeatureId> {
        self.related(id).1
    }

    /// Where a feature may be moved to; see [`reorder::legal_range`]. A Variables feature is bounded
    /// by all its rows together.
    pub fn legal_range(&self, id: PropFeatureId) -> Option<std::ops::RangeInclusive<usize>> {
        let at = self.index_of(id)?;
        let (depends_on, dependants) = self.related(id);
        let depends_on = depends_on.into_iter().filter_map(|operand| self.index_of(operand));
        let dependants = dependants.into_iter().filter_map(|dependant| self.index_of(dependant));
        Some(reorder::legal_range(self.features.len(), at, depends_on, dependants))
    }

    /// Clamped into [`Self::legal_range`] rather than refused, so a drag stops
    /// at the last legal place. Returns whether anything moved.
    pub fn move_to(&mut self, id: PropFeatureId, target: usize) -> bool {
        let Some(at) = self.index_of(id) else { return false };
        let Some(legal) = self.legal_range(id) else { return false };

        let target = target.clamp(*legal.start(), *legal.end());
        if target == at {
            return false;
        }

        let feature = self.features.remove(at);
        self.features.insert(target, feature);
        true
    }

    pub fn evaluate(&self) -> Evaluated {
        evaluate(&self.features)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PlanKey {
    Feature(PropFeatureId),
    Row(PropFeatureId, crate::editor::variables::RowId),
}

impl PlanKey {
    pub fn feature(self) -> PropFeatureId {
        match self {
            PlanKey::Feature(id) | PlanKey::Row(id, _) => id,
        }
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Resource, Debug)]
pub struct PropEditor {
    doc: PropDoc,
    undo: Vec<PropDoc>,
    redo: Vec<PropDoc>,
    /// The document as a gesture began. egui reports a drag as an edit per
    /// frame, so this makes one drag one undo step.
    pending: Option<PropDoc>,
    /// Oldest first; the last is the primary, which the inspector and the
    /// gizmos show. Ordered because a boolean's first pick is its target and
    /// a plane's points are taken in the order they were picked.
    picks: Vec<Pick>,
    /// The rollback bar: the last feature evaluated, `None` for all. An id
    /// rather than a count so edits above it cannot move it. View state: not
    /// saved, undone or dirtying.
    rollback: Option<PropFeatureId>,
    /// Where the view stops while a sketch is open, so what was built after
    /// it is not in the way. Not the rollback bar: nothing is inserted at it,
    /// and it is never drawn in the list.
    peek: Option<PropFeatureId>,
    /// Products hidden from the viewport while modeling, drawn as wireframe.
    /// View state, as the rollback bar is; the game never reads it.
    hidden: Vec<HiddenBody>,
    /// Sketches and planes left undrawn and unpicked in the viewport, by feature. View state, as
    /// `hidden` is.
    hidden_guides: Vec<PropFeatureId>,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    /// Bumped on every change, as a cue to look; the viewport compares the
    /// features it built from before re-running the kernel.
    generation: u64,
    /// Counts documents opened, so what is kept from one document's build is not used for another.
    opened: u64,
    /// Bumped on every save; `publish_the_saved_prop` watches it.
    saves: u64,
}

/// `center` is the body's box center, which [`PropEditor::settle_hidden`] matches by.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HiddenBody {
    body: BodyRef,
    center: Vec3,
}

fn center_of(evaluated: &Evaluated, body: BodyRef) -> Option<Vec3> {
    let (_, solid) = evaluated.bodies.iter().find(|(standing, _)| *standing == body)?;
    let (min, max) = solid.bounds()?;
    Some((min + max) / 2.0)
}

impl Default for PropEditor {
    fn default() -> Self {
        PropEditor {
            doc: PropDoc::new("prop.untitled"),
            undo: vec![],
            redo: vec![],
            pending: None,
            picks: vec![],
            rollback: None,
            peek: None,
            hidden: vec![],
            hidden_guides: vec![],
            path: None,
            dirty: false,
            generation: 0,
            opened: 0,
            saves: 0,
        }
    }
}

impl PropEditor {
    pub fn doc(&self) -> &PropDoc {
        &self.doc
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn saves(&self) -> u64 {
        self.saves
    }

    /// The file stem, which is the name [`load`] takes.
    pub fn saved_name(&self) -> Option<&str> {
        self.path.as_ref()?.file_stem()?.to_str()
    }

    /// Records an undo step if anything changed.
    pub fn edit<T>(&mut self, change: impl FnOnce(&mut PropDoc) -> T) -> T {
        let before = self.doc.clone();
        let result = change(&mut self.doc);
        if self.doc != before {
            self.push_undo(before);
        }
        result
    }

    /// Until [`PropEditor::end_gesture`], writes through [`Self::doc_mut`]
    /// make one undo step.
    pub fn begin_gesture(&mut self) {
        if self.pending.is_none() {
            self.pending = Some(self.doc.clone());
        }
    }

    /// Only inside a gesture. Marks the document changed even if nothing is.
    pub fn doc_mut(&mut self) -> &mut PropDoc {
        self.doc_changed();
        &mut self.doc
    }

    pub fn end_gesture(&mut self) {
        let Some(before) = self.pending.take() else { return };
        if before != self.doc {
            self.push_undo(before);
        }
    }

    fn push_undo(&mut self, before: PropDoc) {
        self.undo.push(before);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.doc_changed();
    }

    fn doc_changed(&mut self) {
        self.dirty = true;
        self.generation += 1;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        let Some(previous) = self.undo.pop() else { return };
        self.redo.push(std::mem::replace(&mut self.doc, previous));
        self.after_history_move();
    }

    pub fn redo(&mut self) {
        let Some(next) = self.redo.pop() else { return };
        self.undo.push(std::mem::replace(&mut self.doc, next));
        self.after_history_move();
    }

    fn after_history_move(&mut self) {
        self.forget_missing();
        self.doc_changed();
    }

    pub fn rollback(&self) -> Option<PropFeatureId> {
        self.rollback
    }

    /// A bar at the last feature is stored as `None`, so "everything" has one
    /// representation. Does not dirty the document.
    pub fn roll_back_to(&mut self, at: Option<PropFeatureId>) {
        let at = at.filter(|id| {
            self.doc.features.last().is_some_and(|last| last.id != *id) && self.doc.feature(*id).is_some()
        });
        if at != self.rollback {
            self.rollback = at;
            self.generation += 1;
        }
    }

    pub fn hidden(&self) -> Vec<BodyRef> {
        self.hidden.iter().map(|hidden| hidden.body).collect()
    }

    pub fn is_hidden(&self, body: BodyRef) -> bool {
        self.hidden.iter().any(|hidden| hidden.body == body)
    }

    pub fn hidden_guides(&self) -> Vec<PropFeatureId> {
        self.hidden_guides.clone()
    }

    pub fn is_guide_hidden(&self, guide: PropFeatureId) -> bool {
        self.hidden_guides.contains(&guide)
    }

    pub fn toggle_guide_hidden(&mut self, guide: PropFeatureId) {
        match self.hidden_guides.iter().position(|hidden| *hidden == guide) {
            Some(at) => {
                self.hidden_guides.remove(at);
            }
            None => self.hidden_guides.push(guide),
        }
    }

    /// Needs no rebuild: the stage hides the body's meshes each frame.
    pub fn toggle_hidden(&mut self, body: BodyRef, evaluated: &Evaluated) {
        match self.hidden.iter().position(|hidden| hidden.body == body) {
            Some(at) => {
                self.hidden.remove(at);
            }
            None => self.hidden.push(HiddenBody { body, center: center_of(evaluated, body).unwrap_or(Vec3::ZERO) }),
        }
    }

    /// A body's index and count change when its feature makes a different
    /// number of pieces, or the same number in another order, so each hidden
    /// body moves to the nearest standing piece of its feature.
    pub fn settle_hidden(&mut self, evaluated: &Evaluated) -> bool {
        let mut changed = false;
        let mut claimed: Vec<BodyRef> = vec![];
        for hidden in &mut self.hidden {
            let nearest = evaluated
                .bodies
                .iter()
                .filter(|(body, _)| body.feature == hidden.body.feature && !claimed.contains(body))
                .filter_map(|(body, solid)| {
                    let (min, max) = solid.bounds()?;
                    Some((*body, (min + max) / 2.0))
                })
                .min_by(|a, b| a.1.distance_squared(hidden.center).total_cmp(&b.1.distance_squared(hidden.center)));
            let Some((body, center)) = nearest else { continue };
            claimed.push(body);
            if body != hidden.body || center != hidden.center {
                *hidden = HiddenBody { body, center };
                changed = true;
            }
        }
        changed
    }

    pub fn peek(&self) -> Option<PropFeatureId> {
        self.peek
    }

    /// Shows the prop as it stood at `at` without rolling back to it.
    pub fn peek_at(&mut self, at: Option<PropFeatureId>) {
        if at != self.peek {
            self.peek = at;
            self.generation += 1;
        }
    }

    /// The features down to the rollback bar, or to the peek if that is
    /// earlier.
    pub fn shown(&self) -> &[PropFeature] {
        let stop = [self.rollback, self.peek].into_iter().flatten().filter_map(|id| self.doc.index_of(id)).min();
        match stop {
            Some(at) => &self.doc.features[..=at],
            None => &self.doc.features,
        }
    }

    /// Inserts at the rollback bar and moves the bar onto the new feature, or
    /// appends with no bar.
    pub fn add(&mut self, op: FeatureOp) -> PropFeatureId {
        self.add_built(|_| op)
    }

    /// [`Self::add`], with whatever the feature needs written into the
    /// document first, as one undo step.
    pub fn add_built(&mut self, build: impl FnOnce(&mut PropDoc) -> FeatureOp) -> PropFeatureId {
        let anchor = self.rollback;
        let id = self.edit(|doc| {
            let op = build(doc);
            match anchor.and_then(|anchor| doc.index_of(anchor)) {
                Some(at) => doc.insert_at(at + 1, op),
                None => doc.push(op),
            }
        });
        if anchor.is_some() {
            self.roll_back_to(Some(id));
        }
        id
    }

    /// `first`, then the feature `then` builds on it, at the bar as one undo
    /// step; returns the second.
    pub fn add_pair(&mut self, first: FeatureOp, then: impl FnOnce(PropFeatureId) -> FeatureOp) -> PropFeatureId {
        self.add_chain(vec![first], |_, ids| Some(then(ids[0]))).expect("always built")
    }

    /// Each of `first` in order, then the feature `then` builds on them (with
    /// the document, to adopt what it needs), at the bar as one undo step;
    /// returns the last. If `then` builds nothing, nothing is added.
    pub fn add_chain(
        &mut self,
        first: Vec<FeatureOp>,
        then: impl FnOnce(&mut PropDoc, &[PropFeatureId]) -> Option<FeatureOp>,
    ) -> Option<PropFeatureId> {
        self.add_chain_named(first, None, then)
    }

    /// [`Self::add_chain`], the last feature given `name` in the same step.
    pub fn add_chain_named(
        &mut self,
        first: Vec<FeatureOp>,
        name: Option<String>,
        then: impl FnOnce(&mut PropDoc, &[PropFeatureId]) -> Option<FeatureOp>,
    ) -> Option<PropFeatureId> {
        let anchor = self.rollback;
        let id = self.edit(|doc| {
            let original = doc.clone();
            let mut at = anchor.and_then(|anchor| doc.index_of(anchor)).map(|at| at + 1);
            let mut put = |doc: &mut PropDoc, op: FeatureOp| match at.as_mut() {
                Some(at) => {
                    let id = doc.insert_at(*at, op);
                    *at += 1;
                    id
                }
                None => doc.push(op),
            };
            let ids: Vec<PropFeatureId> = first.into_iter().map(|op| put(doc, op)).collect();
            match then(doc, &ids) {
                Some(last) => {
                    let id = put(doc, last);
                    if let (Some(name), Some(feature)) = (name, doc.feature_mut(id)) {
                        feature.name = name;
                    }
                    Some(id)
                }
                None => {
                    *doc = original;
                    None
                }
            }
        })?;
        if anchor.is_some() {
            self.roll_back_to(Some(id));
        }
        Some(id)
    }

    /// In pick order; the primary last.
    pub fn picks(&self) -> &[Pick] {
        &self.picks
    }

    pub fn primary(&self) -> Option<&Pick> {
        self.picks.last()
    }

    /// The feature the primary is about, for the inspector, the handles and
    /// the feature list: a body or plane itself, eaten or not, or the body a
    /// face is on.
    pub fn primary_feature(&self, evaluated: &Evaluated) -> Option<PropFeatureId> {
        self.primary().and_then(|pick| pick.feature(evaluated))
    }

    /// [`Self::primary_feature`] for every pick, in pick order.
    pub fn picked_features(&self, evaluated: &Evaluated) -> Vec<PropFeatureId> {
        self.picks.iter().filter_map(|pick| pick.feature(evaluated)).collect()
    }

    /// The body the primary stands for; see [`Pick::body`].
    pub fn primary_body(&self, evaluated: &Evaluated) -> Option<BodyRef> {
        self.primary()?.body(evaluated)
    }

    /// The bodies the picks stand for, in pick order, repeats kept.
    pub fn picked_bodies(&self, evaluated: &Evaluated) -> Vec<BodyRef> {
        self.picks.iter().filter_map(|pick| pick.body(evaluated)).collect()
    }

    /// A feature picked as a whole — from the feature list, or just made:
    /// every body it makes, the first last so it is the primary.
    pub fn select(&mut self, id: PropFeatureId) {
        self.picks = self.picks_for(id);
    }

    /// Every body feature `id` makes, its first last; a feature making none
    /// is [`Self::pick_for`].
    fn picks_for(&self, id: PropFeatureId) -> Vec<Pick> {
        match self.doc.feature(id).map(|feature| (feature.op.makes_body(), feature.op.bodies_made())) {
            Some((true, of)) if of > 1 => (0..of).rev().map(|index| Pick::Body(BodyRef { feature: id, index, of })).collect(),
            _ => vec![self.pick_for(id)],
        }
    }

    /// What picking feature `id` as a whole means: a plane feature is picked
    /// as a plane, so it offers what a plane picked in the viewport does.
    fn pick_for(&self, id: PropFeatureId) -> Pick {
        match self.doc.feature(id).map(|feature| &feature.op) {
            Some(FeatureOp::Plane { .. }) => Pick::Plane(PlaneRef::Feature(id)),
            Some(FeatureOp::Axis { .. }) => Pick::DatumAxis(id),
            Some(FeatureOp::Point { .. }) => Pick::DatumPoint(id),
            Some(op) => Pick::Body(BodyRef { feature: id, index: 0, of: op.bodies_made().max(1) }),
            None => Pick::Body(BodyRef::whole(id)),
        }
    }

    /// Replaces picks of one feature's bodies, none standing, with every body
    /// it made: [`Self::select`] can only guess how many pieces there are.
    /// Returns whether the picks changed.
    pub fn settle_picks(&mut self, evaluated: &Evaluated) -> bool {
        let Some(Pick::Body(first)) = self.picks.first() else { return false };
        let feature = first.feature;
        let stale = self.picks.iter().all(|pick| match pick {
            Pick::Body(body) => body.feature == feature && !evaluated.bodies.iter().any(|(standing, _)| standing == body),
            _ => false,
        });
        let made: Vec<BodyRef> = evaluated.bodies.iter().map(|(body, _)| *body).filter(|body| body.feature == feature).collect();
        if !stale || made.is_empty() {
            return false;
        }
        self.picks = made.into_iter().rev().map(Pick::Body).collect();
        true
    }

    pub fn set_picks(&mut self, picks: Vec<Pick>) {
        self.picks = picks;
    }

    pub fn select_pick(&mut self, pick: Pick) {
        self.picks = vec![pick];
    }

    pub fn clear_selection(&mut self) {
        self.picks.clear();
    }

    /// Picked again, it is unpicked; the pick before it becomes the primary.
    pub fn toggle(&mut self, pick: Pick) {
        match self.picks.iter().position(|picked| *picked == pick) {
            Some(at) => {
                self.picks.remove(at);
            }
            None => self.picks.push(pick),
        }
    }

    /// Every body of the feature in, or every one out if any was in.
    pub fn toggle_selected(&mut self, id: PropFeatureId) {
        let all = self.picks_for(id);
        match self.picks.iter().any(|pick| all.contains(pick)) {
            true => self.picks.retain(|pick| !all.contains(pick)),
            false => self.picks.extend(all),
        }
    }

    pub fn unpick(&mut self, pick: &Pick) {
        self.picks.retain(|picked| picked != pick);
    }

    /// Drop picks and the rollback bar that name features no longer here. A
    /// reference whose features are all here stays picked even if it does not
    /// resolve, since rolling forward again may bring it back.
    pub fn forget_missing(&mut self) {
        if self.rollback.is_some_and(|id| self.doc.feature(id).is_none()) {
            self.rollback = None;
            self.generation += 1;
        }
        let doc = &self.doc;
        self.picks.retain(|pick| pick.features().all(|id| doc.feature(id).is_some()));
        self.hidden.retain(|hidden| doc.feature(hidden.body.feature).is_some());
        self.hidden_guides.retain(|guide| doc.feature(*guide).is_some());
    }

    /// `(target, tool)` when exactly two picks stand for two different
    /// standing bodies; an eaten body would make a boolean broken on arrival.
    pub fn pair_to_combine(&self, evaluated: &Evaluated) -> Option<(BodyRef, BodyRef)> {
        match self.picks[..] {
            [ref target, ref tool] => {
                let (target, tool) = (target.body(evaluated)?, tool.body(evaluated)?);
                (target != tool).then_some((target, tool))
            }
            _ => None,
        }
    }

    /// Single-operand verbs take the body the primary stands for.
    pub fn body_to_act_on(&self, evaluated: &Evaluated) -> Option<BodyRef> {
        self.primary_body(evaluated)
    }

    /// Go back to `saved`, the file's contents, as one undo step. Unlike
    /// [`Self::open`], which clears history.
    pub fn revert_to(&mut self, saved: PropDoc) {
        // An open gesture would fold the revert into it.
        self.end_gesture();
        self.edit(|doc| *doc = saved);
        self.forget_missing();
        self.dirty = false;
    }

    /// Replace the document and clear the history.
    pub fn open(&mut self, doc: PropDoc, path: Option<PathBuf>) {
        self.doc = doc;
        self.undo.clear();
        self.redo.clear();
        self.pending = None;
        self.clear_selection();
        self.rollback = None;
        self.hidden.clear();
        self.hidden_guides.clear();
        self.path = path;
        self.generation += 1;
        self.opened += 1;
        self.dirty = false;
    }

    /// Not an edit: a field's value is not part of its equality, and nothing is undone or dirtied.
    pub fn remember_values(&mut self, resolved: &[PropFeature]) {
        crate::prop::feature::remember_values(&mut self.doc.features, resolved);
    }

    pub fn opened(&self) -> u64 {
        self.opened
    }

    pub fn mark_saved(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.dirty = false;
        self.saves += 1;
    }
}

#[derive(Debug)]
pub enum PropFileError {
    Asset(AssetError),
    Malformed(String),
    Unwritable(String),
}

impl std::fmt::Display for PropFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PropFileError::Asset(error) => write!(f, "{error}"),
            PropFileError::Malformed(why) => write!(f, "{why}"),
            PropFileError::Unwritable(why) => write!(f, "{why}"),
        }
    }
}

pub fn prop_path(pack: &Path, name: &str) -> PathBuf {
    pack.join(PROPS_DIR).join(format!("{name}.{PROP_EXTENSION}"))
}

/// The prop from the highest-priority pack that has it, read by `read`, and its file. A malformed
/// file is logged and passed over.
pub fn from_the_packs<T>(
    assets: &Assets,
    name: &str,
    read: impl Fn(&Assets, &Path, &str) -> Result<T, PropFileError>,
) -> Option<(T, PathBuf)> {
    // Highest priority last, so an overriding pack wins.
    let mut found = None;
    for pack in assets.packs().iter() {
        match read(assets, pack, name) {
            Ok(read) => found = Some((read, prop_path(pack, name))),
            Err(PropFileError::Asset(_)) => {}
            Err(e) => warn!("{}/{e}; skipping it", pack.display()),
        }
    }
    found
}

/// The `taunt` a prop names, without building the rest of the document.
pub fn taunt_named_by(assets: &Assets, name: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct OnlyTheTaunt {
        #[serde(default)]
        taunt: Option<String>,
    }
    let read = |assets: &Assets, pack: &Path, name: &str| {
        let text = read_text(assets, pack, name)?;
        toml::from_str::<OnlyTheTaunt>(&text).map_err(|e| PropFileError::Malformed(format!("props/{name}: {e}")))
    };
    from_the_packs(assets, name, read).and_then(|(read, _)| read.taunt)
}

fn read_text(assets: &Assets, pack: &Path, name: &str) -> Result<String, PropFileError> {
    let relative = format!("{PROPS_DIR}/{name}.{PROP_EXTENSION}");
    let bytes = assets.read(pack, &relative).map_err(PropFileError::Asset)?;
    String::from_utf8(bytes).map_err(|e| PropFileError::Malformed(format!("{relative}: {e}")))
}

/// The editor's file dialog goes through [`parse`] instead.
pub fn load(assets: &Assets, pack: &Path, name: &str) -> Result<PropDoc, PropFileError> {
    let text = read_text(assets, pack, name)?;
    parse(&text).map_err(|e| PropFileError::Malformed(format!("{PROPS_DIR}/{name}.{PROP_EXTENSION}: {e}")))
}

pub fn parse(text: &str) -> Result<PropDoc, toml::de::Error> {
    let mut table: toml::Table = toml::from_str(text)?;
    read_single_operands(&mut table);
    read_collider_section(&mut table);
    toml::Value::Table(table).try_into()
}

/// Files from before colliders were features list them in a `colliders` section, unturned,
/// each an origin and a shape. Each is read as a `collider` feature at the end of the list,
/// playing what its archetype made of it: a pickup's was taken through, an obstacle's or a
/// breakable's walked into and shot, and anything else's did nothing.
fn read_collider_section(table: &mut toml::Table) {
    let Some(toml::Value::Array(old)) = table.remove("colliders") else { return };
    let roles: Vec<toml::Value> = match table.get("archetype").and_then(toml::Value::as_str) {
        Some("pickup") => vec!["trigger".into()],
        Some("obstacle" | "breakable") => vec!["shots".into(), "solid".into()],
        _ => vec![],
    };
    let features = table.entry("features").or_insert_with(|| toml::Value::Array(vec![]));
    let toml::Value::Array(features) = features else { return };
    let mut next_id = features
        .iter()
        .filter_map(|feature| feature.get("id").and_then(toml::Value::as_integer))
        .map(|id| id + 1)
        .max()
        .unwrap_or(0);
    for collider in old {
        let toml::Value::Table(mut collider) = collider else { continue };
        let Some(shape) = collider.remove("shape") else { continue };
        let origin = collider.remove("origin").unwrap_or_else(|| toml::Value::Array(vec![0.0.into(); 3]));
        let name = match shape.get("kind").and_then(toml::Value::as_str) {
            Some("sphere") => crate::get!("prop.collider.sphere"),
            Some("capsule") => crate::get!("prop.collider.capsule"),
            _ => crate::get!("prop.collider.box"),
        };
        let mut placement = toml::Table::new();
        placement.insert("origin".into(), origin);
        let mut op = toml::Table::new();
        op.insert("feature".into(), "collider".into());
        op.insert("roles".into(), toml::Value::Array(roles.clone()));
        op.insert("shape".into(), shape);
        op.insert("placement".into(), toml::Value::Table(placement));
        let mut feature = toml::Table::new();
        feature.insert("id".into(), next_id.into());
        feature.insert("name".into(), name.into());
        feature.insert("op".into(), toml::Value::Table(op));
        features.push(toml::Value::Table(feature));
        next_id += 1;
    }
    let stored = table.get("next_id").and_then(toml::Value::as_integer).unwrap_or(0);
    table.insert("next_id".into(), stored.max(next_id).into());
}

/// Files from before features took lists of bodies name one: a `boolean`
/// with a `target` and a `tool`, and a `target` on a mirror, a paint, a
/// pattern or a sweep. Each is read as the list it now is.
fn read_single_operands(table: &mut toml::Table) {
    let Some(toml::Value::Array(features)) = table.get_mut("features") else { return };
    for feature in features {
        let Some(toml::Value::Table(op)) = feature.get_mut("op") else { continue };
        let kind = op.get("feature").and_then(toml::Value::as_str).unwrap_or_default().to_string();
        let mut one = |key: &str| op.remove(key).map(|value| toml::Value::Array(vec![value]));
        match kind.as_str() {
            "boolean" => {
                let (target, tool) = (op.remove("target"), op.remove("tool"));
                let operation = op.remove("op").and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
                let both = || toml::Value::Array(target.iter().chain(&tool).cloned().collect());
                match operation.as_str() {
                    "subtract" => {
                        op.insert("feature".into(), "subtract".into());
                        op.insert("targets".into(), toml::Value::Array(target.into_iter().collect()));
                        op.insert("tools".into(), toml::Value::Array(tool.into_iter().collect()));
                    }
                    "intersect" => {
                        op.insert("bodies".into(), both());
                        op.insert("feature".into(), "intersect".into());
                    }
                    _ => {
                        op.insert("bodies".into(), both());
                        op.insert("feature".into(), "union".into());
                    }
                }
            }
            "mirror" | "paint" | "pattern" | "extrude" | "revolve" | "sweep" | "loft" => {
                if let Some(targets) = one("target") {
                    op.insert("targets".into(), targets);
                }
            }
            _ => {}
        }
    }
}

/// Leaves out product names for bodies that no longer exist.
pub fn to_text(doc: &PropDoc) -> Result<String, toml::ser::Error> {
    let mut pruned = doc.clone();
    pruned.prune_products();
    toml::to_string_pretty(&pruned)
}

/// Authoring side only; the one `std::fs` in this file.
pub fn save(path: &Path, doc: &PropDoc) -> Result<(), PropFileError> {
    let text = to_text(doc).map_err(|e| PropFileError::Unwritable(e.to_string()))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PropFileError::Unwritable(format!("{}: {e}", parent.display())))?;
    }
    std::fs::write(path, text)
        .map_err(|e| PropFileError::Unwritable(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prop::feature::BodyRef;
    use crate::prop::feature::{Axis, PatternKind};
    use crate::prop::profile::Placement;
    use crate::prop::solid::Shape;
    use crate::prop::surface::{Style, Surface, Tint};

    /// Values given to a texture's parameters are saved with the prop, inside its `[[features]]`.
    #[test]
    fn a_textures_parameter_values_survive_a_save() {
        use crate::common::material_ref::{InternedParams, ParamSetting, ParamSettings};
        use crate::prop::surface::PropTexture;
        let mut doc = sample();
        let params = ParamSettings::from([
            ("brightness".to_owned(), ParamSetting::Number(0.8)),
            ("tint".to_owned(), ParamSetting::Color([0.9, 0.6, 0.5])),
        ]);
        let mut surface = Surface::new(Style::Plastic, Tint([1.0, 1.0, 1.0]));
        surface.texture = Some(PropTexture { params: InternedParams::new(&params), ..PropTexture::named("bright_angel_sandstone") });
        let id = doc.push(FeatureOp::Material { surface });
        let text = to_text(&doc).unwrap();
        let back = parse(&text).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
        let found = back.features.iter().find(|feature| feature.id == id).map(|feature| &feature.op);
        let Some(FeatureOp::Material { surface: read }) = found else { panic!("no material feature in\n{text}") };
        assert_eq!(*read, surface, "{text}");
        assert!(text.contains("0.8"), "the number is written as typed:\n{text}");
    }

    /// Written after the `[[features]]` tables, it would be read back into the last feature.
    #[test]
    fn a_named_taunt_survives_a_save() {
        let mut doc = sample();
        doc.taunt = Some("twirl".into());
        let text = to_text(&doc).unwrap();
        assert_eq!(parse(&text).unwrap().taunt.as_deref(), Some("twirl"), "{text}");
    }

    fn sample() -> PropDoc {
        let mut doc = PropDoc::new("weapon.names.rocket_launcher");
        let tube = doc.push(FeatureOp::Primitive {
            shape: Shape::prism(12, 0.05, 0.9),
            placement: Placement::new([0.0, 0.0, 0.0], [1.5708, 0.0, 0.0]),
            surface: Surface::new(Style::Metal, Tint([0.3, 0.32, 0.34])),
        });
        let bore = doc.push(FeatureOp::Primitive {
            shape: Shape::prism(12, 0.038, 1.0),
            placement: Placement::new([0.0, 0.0, 0.0], [1.5708, 0.0, 0.0]),
            surface: Surface::default(),
        });
        let drilled = doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(tube)], tools: vec![BodyRef::whole(bore)] });
        doc.push(FeatureOp::Mirror {
            targets: vec![BodyRef::whole(drilled)],
            about: crate::prop::plane::PlaneRef::Origin(crate::prop::plane::OriginPlane::Yz),
            offset: crate::common::field::Field::of(&0.0),
            keep_original: true,
        });
        doc
    }

    /// A field that silently defaults changes the prop's shape on load.
    #[test]
    fn a_document_round_trips_through_its_file_format() {
        let doc = sample();
        let text = to_text(&doc).expect("a prop serializes");
        let back = parse(&text).unwrap_or_else(|e| panic!("{e}\n---\n{text}"));
        assert_eq!(doc, back);
    }

    /// Written after the `[[features]]` tables, they would be read back into the last feature.
    #[test]
    fn product_names_and_a_transform_survive_a_save() {
        let mut doc = sample();
        let drilled = BodyRef::whole(PropFeatureId(2));
        let evaluated = doc.evaluate();
        doc.name_product(drilled, "Barrel", &evaluated);
        let mirrored = BodyRef::whole(PropFeatureId(3));
        doc.push(FeatureOp::Transform { keep_original: true, targets: vec![mirrored], by: Placement::at(0.0, 0.1, 0.0) });
        let text = to_text(&doc).unwrap();
        let back = parse(&text).unwrap_or_else(|e| panic!("{e}\n---\n{text}"));
        assert_eq!(doc, back, "{text}");
    }

    #[test]
    fn a_product_keeps_the_name_of_the_body_it_was_made_from() {
        let mut doc = sample();
        let tube = BodyRef::whole(PropFeatureId(0));
        let drilled = BodyRef::whole(PropFeatureId(2));
        let evaluated = doc.evaluate();
        assert_eq!(doc.product_name(drilled, &evaluated), doc.feature(PropFeatureId(2)).unwrap().name, "unnamed is the feature's name");
        doc.name_product(tube, "Barrel", &evaluated);
        assert_eq!(doc.product_name(drilled, &evaluated), "Barrel", "the cut forgot the barrel's name");
        doc.name_product(drilled, "Bored barrel", &evaluated);
        assert_eq!(doc.product_name(drilled, &evaluated), "Bored barrel");
        // Typing back what it would be called anyway leaves no entry behind.
        doc.name_product(drilled, "Barrel", &evaluated);
        assert_eq!(doc.products.len(), 1);
        doc.remove(PropFeatureId(0));
        assert!(doc.products.is_empty(), "a deleted feature's product name stayed");
    }

    #[test]
    fn selecting_a_feature_picks_every_body_it_makes() {
        let mut editor = PropEditor::default();
        let (a, b) = editor.edit(|doc| (doc.push(FeatureOp::default()), doc.push(FeatureOp::default())));
        let cut = editor.edit(|doc| {
            doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(a), BodyRef::whole(b)], tools: vec![] })
        });
        editor.select(cut);
        let body = |index| Pick::Body(BodyRef { feature: cut, index, of: 2 });
        assert_eq!(editor.picks(), &[body(1), body(0)], "the first body is the primary");
        editor.toggle_selected(cut);
        assert!(editor.picks().is_empty(), "toggling took out only some of them");
    }

    /// The nested tag is the kind of thing TOML gets wrong quietly.
    #[test]
    fn variables_round_trip() {
        let mut doc = PropDoc::new("x");
        let (mut rows, mut next_row) = (Vec::new(), 0);
        crate::editor::variables::add_row(&mut rows, &mut next_row, "length", "0.5");
        crate::editor::variables::add_row(&mut rows, &mut next_row, "half", "length / 2");
        doc.push(FeatureOp::Variables { next_row, rows });
        doc.push(FeatureOp::default());
        let text = to_text(&doc).unwrap();
        assert_eq!(parse(&text).unwrap(), doc, "{text}");
    }

    #[test]
    fn a_sketch_point_with_an_expression_round_trips() {
        let mut doc = PropDoc::new("x");
        let mut sketch = crate::prop::sketch::Sketch::default();
        sketch.add_point(Vec2::new(0.1, 0.2));
        sketch.points[0].at[0] = crate::common::field::Field::new("=w / 2");
        let circle_center = sketch.add_point(Vec2::ZERO);
        sketch.add_circle(circle_center, 0.05);
        doc.push(FeatureOp::Sketch { on: crate::prop::plane::PlaneRef::Origin(crate::prop::plane::OriginPlane::Xy), sketch });
        let text = to_text(&doc).unwrap();
        assert!(text.contains("\"=w / 2\","), "{text}");
        assert_eq!(parse(&text).unwrap(), doc, "{text}");
    }

    fn variables(doc: &mut PropDoc, rows: &[(&str, &str)]) -> PropFeatureId {
        let (mut table, mut next_row) = (Vec::new(), 0);
        for (name, expression) in rows {
            crate::editor::variables::add_row(&mut table, &mut next_row, name, expression);
        }
        doc.push(FeatureOp::Variables { next_row, rows: table })
    }

    fn sized_by(doc: &mut PropDoc, size: &str) -> PropFeatureId {
        let id = doc.push(FeatureOp::default());
        if let Some(FeatureOp::Primitive { shape: crate::prop::solid::Shape::Box { size: field }, .. }) = doc.feature_mut(id).map(|f| &mut f.op) {
            *field = crate::common::field::Field::new(size);
        }
        id
    }

    /// Fails if a parameter's mark is lost in the file, or a repeated name is listed twice.
    #[test]
    fn parameters_round_trip_and_are_listed_once_per_name() {
        let mut doc = PropDoc::new("x");
        let first = variables(&mut doc, &[("height", "1"), ("width", "0.5")]);
        variables(&mut doc, &[("height", "2")]);
        for feature in &mut doc.features {
            if let FeatureOp::Variables { rows, .. } = &mut feature.op {
                rows.iter_mut().filter(|row| row.name == "height").for_each(|row| row.parameter = true);
            }
        }
        let text = to_text(&doc).unwrap();
        assert!(text.contains("parameter = true"), "{text}");
        assert_eq!(parse(&text).unwrap(), doc, "{text}");
        let listed: Vec<(&str, &str)> = doc.parameters().iter().map(|row| (row.name.as_str(), row.expression.as_str())).collect();
        assert_eq!(listed, [("height", "1")]);
        doc.feature_mut(first).unwrap().enabled = false;
        assert_eq!(doc.parameters().iter().map(|row| row.expression.as_str()).collect::<Vec<_>>(), ["2"]);
    }

    /// Fails if a feature can be dragged above the row it reads, or the Variables feature below it.
    #[test]
    fn a_reader_stays_below_the_row_it_reads() {
        let mut doc = PropDoc::new("x");
        let unrelated = doc.push(FeatureOp::default());
        let rows = variables(&mut doc, &[("side", "0.3")]);
        let reader = sized_by(&mut doc, "=(side, side, side)");
        assert_eq!(doc.dependants(rows), vec![reader]);
        assert!(!doc.move_to(reader, 0), "a reader stays below its row");
        assert!(!doc.move_to(rows, 2), "a Variables feature stays above its reader");
        assert_eq!(doc.legal_range(rows), Some(0..=1));
        assert!(doc.move_to(unrelated, 2));
    }

    /// Fails if a name defined again below a reader moves the reader's bound to the later row.
    #[test]
    fn a_reader_is_bound_by_the_nearest_row_above_it() {
        let mut doc = PropDoc::new("x");
        let first = variables(&mut doc, &[("side", "0.3")]);
        let reader = sized_by(&mut doc, "=(side, side, side)");
        let later = variables(&mut doc, &[("side", "0.5")]);
        assert_eq!(doc.dependants(first), vec![reader]);
        assert!(doc.dependants(later).is_empty());
    }

    #[test]
    fn a_pattern_round_trips() {
        let mut doc = PropDoc::new("x");
        let a = doc.push(FeatureOp::default());
        let row = doc.push(FeatureOp::Pattern {
            targets: vec![BodyRef::whole(a)],
            count: crate::common::field::Field::of(&3),
            along: PatternKind::Linear { spacing: crate::common::field::Field::of(&0.05), direction: crate::prop::refs::DirectionRef::Along { curve: CurveRef::Axis { axis: Axis::Z } } },
        });
        let edge = GeomRef { element: Element::Edge(4), source: crate::prop::reference::Source { feature: a, copies: vec![] } };
        doc.push(FeatureOp::Pattern {
            targets: vec![BodyRef::whole(row)],
            count: crate::common::field::Field::of(&6),
            along: PatternKind::Radial { degrees: crate::common::field::Field::of(&360.0), axis: CurveRef::Edge { edge } },
        });
        let text = to_text(&doc).unwrap();
        assert_eq!(parse(&text).unwrap(), doc, "{text}");
    }

    #[test]
    fn the_geometry_survives_the_round_trip() {
        let doc = sample();
        let back = parse(&to_text(&doc).unwrap()).unwrap();
        let (before, after) = (doc.evaluate(), back.evaluate());
        assert_eq!(before.bodies.len(), after.bodies.len());
        assert!((before.triangle_count() as i64 - after.triangle_count() as i64).abs() == 0);
        for ((_, a), (_, b)) in before.bodies.iter().zip(&after.bodies) {
            assert!((a.volume() - b.volume()).abs() < 1e-6);
        }
    }

    /// Fails if the animations are serialized under `[[features]]` and
    /// swallowed by the last feature; the load still succeeds.
    #[test]
    fn animations_survive_the_round_trip_beside_the_features() {
        use crate::common::skeleton::clip::{
            Axis, Channel, Clip, Clock, Combine, Key, Space, Track, Unit,
        };
        use crate::common::skeleton::Interpolation;

        let mut doc = sample();
        assert!(!doc.features.is_empty(), "the point is a clip *after* features");

        doc.animations.clips.insert(
            "deploy".into(),
            Clip {
                name_key: "prop.animations.deploy".into(),
                length: 0.45,
                clock: Clock::Seconds,
                looping: false,
                blend_in: None,
                blend_out: None,
                note: "the launcher swings up as it comes out".into(),
                tracks: vec![Track {
                    combine: Combine::Compose,
                    space: Space::Carry,
                    unit: Unit::ArmLengths,
                    enabled: true,
                    timing: Default::default(),
                    channel: Channel::Weapon {
                        keys: vec![
                            Key {
                                at: 0.0,
                                to: [Axis::Free, Axis::Value(-0.8), Axis::Free],
                                ease: Interpolation::CubicOut,
                                space: None,
                            },
                            Key {
                                at: 0.45,
                                to: [Axis::Free, Axis::Value(0.0), Axis::Free],
                                ease: Interpolation::Linear,
                                space: None,
                            },
                        ],
                        turn: Default::default(),
                    },
                }],
            },
        );

        let text = to_text(&doc).expect("a prop with a clip should serialize");
        let back = parse(&text).expect("a prop with a clip should come back");

        assert_eq!(
            doc.animations, back.animations,
            "the clip did not survive the file:\n{text}"
        );
        assert_eq!(doc.features.len(), back.features.len(), "the features changed");
    }

    #[test]
    fn deleting_the_last_feature_does_not_free_its_id() {
        let mut doc = PropDoc::new("x");
        let first = doc.push(FeatureOp::default());
        doc.remove(first);
        let second = doc.push(FeatureOp::default());
        assert_ne!(first, second);
    }

    /// Counted by who names it, not by who comes after it.
    #[test]
    fn a_feature_knows_what_is_built_on_it() {
        let mut doc = PropDoc::new("x");
        let a = doc.push(FeatureOp::default());
        let b = doc.push(FeatureOp::default());
        let cut = doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(a)], tools: vec![BodyRef::whole(b)] });
        let mirrored = doc.push(FeatureOp::Mirror {
            targets: vec![BodyRef::whole(cut)],
            about: crate::prop::plane::PlaneRef::Origin(crate::prop::plane::OriginPlane::Yz),
            offset: crate::common::field::Field::of(&0.0),
            keep_original: true,
        });
        let unrelated = doc.push(FeatureOp::default());

        assert_eq!(doc.dependants(a), vec![cut]);
        assert_eq!(doc.dependants(b), vec![cut], "a tool is depended on like a target");
        assert_eq!(doc.dependants(cut), vec![mirrored]);
        assert!(doc.dependants(mirrored).is_empty(), "nothing is built on the last feature");
        assert!(
            doc.dependants(unrelated).is_empty(),
            "a feature later in the list is not a dependant of one earlier",
        );
    }

    #[test]
    fn what_a_feature_may_be_moved_to_is_one_unbroken_range() {
        let mut doc = PropDoc::new("x");
        let a = doc.push(FeatureOp::default());
        let b = doc.push(FeatureOp::default());
        let cut = doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(a)], tools: vec![BodyRef::whole(b)] });
        let spare = doc.push(FeatureOp::default());

        // Indices count the list with the moved feature lifted out.
        assert_eq!(doc.legal_range(cut), Some(2..=3));
        assert_eq!(doc.legal_range(a), Some(0..=1));
        assert_eq!(doc.legal_range(spare), Some(0..=3));
    }

    #[test]
    fn a_drag_past_a_dependency_stops_against_it() {
        let mut doc = PropDoc::new("x");
        let a = doc.push(FeatureOp::default());
        let b = doc.push(FeatureOp::default());
        let cut = doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(a)], tools: vec![BodyRef::whole(b)] });
        doc.push(FeatureOp::default());

        doc.move_to(cut, 0);
        assert_eq!(doc.index_of(cut), Some(2), "the boolean got above its operands");
        assert_eq!(doc.index_of(a), Some(0));
        assert_eq!(doc.index_of(b), Some(1));

        doc.move_to(b, 3);
        assert_eq!(doc.index_of(b), Some(1));
        assert_eq!(doc.index_of(cut), Some(2));
    }

    #[test]
    fn an_unconstrained_feature_goes_where_it_is_put() {
        let mut doc = PropDoc::new("x");
        let first = doc.push(FeatureOp::default());
        doc.push(FeatureOp::default());
        doc.push(FeatureOp::default());

        assert!(doc.move_to(first, 2));
        assert_eq!(doc.index_of(first), Some(2));
        assert_eq!(doc.features.len(), 3, "the move lost or duplicated a feature");

        assert!(!doc.move_to(first, 2), "moving to where it already is counted as a move");
    }

    /// "Legal" means the evaluator finds everything it needs, so re-evaluate.
    #[test]
    fn no_sequence_of_drags_can_break_a_prop() {
        // Offset, because subtracting identical boxes leaves nothing, which
        // is a problem this test is not looking for.
        let solid = |x: f32| FeatureOp::Primitive {
            shape: Shape::boxed([0.2, 0.2, 0.2]),
            placement: Placement::at(x, 0.0, 0.0),
            surface: Surface::default(),
        };

        let mut doc = PropDoc::new("x");
        let a = doc.push(solid(0.0));
        let b = doc.push(solid(0.1));
        let cut = doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(a)], tools: vec![BodyRef::whole(b)] });
        let c = doc.push(solid(0.05));
        let joined = doc.push(FeatureOp::Union { keep_tools: false, bodies: vec![BodyRef::whole(cut), BodyRef::whole(c)] });
        doc.push(FeatureOp::Mirror {
            targets: vec![BodyRef::whole(joined)],
            about: crate::prop::plane::PlaneRef::Origin(crate::prop::plane::OriginPlane::Yz),
            offset: crate::common::field::Field::of(&0.0),
            keep_original: true,
        });

        let ids: Vec<PropFeatureId> = doc.features.iter().map(|feature| feature.id).collect();
        for _ in 0..3 {
            for id in &ids {
                for target in 0..ids.len() {
                    doc.move_to(*id, target);
                    assert!(
                        doc.evaluate().problems.is_empty(),
                        "dragging {id} to {target} broke the prop: {:?}",
                        doc.evaluate().problems,
                    );
                }
            }
        }
    }

    #[test]
    fn a_gesture_is_one_undo_step_however_many_frames_it_took() {
        let mut editor = PropEditor::default();
        editor.edit(|doc| doc.push(FeatureOp::default()));
        let after_push = editor.doc().clone();

        editor.begin_gesture();
        for depth in 1..20 {
            let doc = editor.doc_mut();
            doc.features[0].name = format!("frame {depth}");
        }
        editor.end_gesture();

        assert!(editor.can_undo());
        editor.undo();
        assert_eq!(*editor.doc(), after_push, "one drag took more than one undo");
    }

    #[test]
    fn an_edit_that_changes_nothing_records_nothing() {
        let mut editor = PropEditor::default();
        editor.edit(|doc| doc.push(FeatureOp::default()));
        let before = editor.can_undo();
        editor.edit(|doc| {
            let _ = doc.features.len();
        });
        editor.undo();
        assert!(before);
        assert!(!editor.can_undo(), "a no-op edit left a step behind");
    }

    /// Fails if a placed or worn prop's sections stop reading back: the
    /// shipped examples are what the game is walked up to and checked with.
    #[test]
    fn the_shipped_examples_are_what_they_say_they_are() {
        use crate::prop::archetype::{Archetype, PickupKind};
        let read = |name: &str| {
            let path = std::path::Path::new("assets/default").join(PROPS_DIR).join(format!("{name}.{PROP_EXTENSION}"));
            std::fs::read_to_string(&path).ok().map(|text| parse(&text).unwrap())
        };
        // Not run from the repo root.
        let Some(hat) = read("top_hat") else { return };
        assert_eq!(hat.archetype, Archetype::Hat);
        assert!(hat.hat.offset[1] < 0.0, "the hat floats above the head");

        let crate_ = read("crate").unwrap();
        assert_eq!(crate_.archetype, Archetype::Breakable);
        assert_eq!(crate_.evaluate().colliders.len(), 1);
        assert_eq!(crate_.breakable.health, 75);

        for (name, kind) in [
            ("health_pack", PickupKind::Health),
            ("ammo_pack", PickupKind::Ammo),
            ("armor_pack", PickupKind::Armor),
        ] {
            let pack = read(name).unwrap();
            assert_eq!(pack.archetype, Archetype::Pickup, "{name}");
            assert_eq!(pack.pickup.kind, kind, "{name}");
            let colliders = pack.evaluate().colliders;
            assert!(
                colliders.iter().any(|(_, collider)| collider.has(crate::prop::collider::ColliderRole::Trigger)),
                "{name} has nothing to take it through"
            );
        }

        let rifle = read("sniper_rifle").unwrap();
        assert_eq!(rifle.archetype, Archetype::Held, "a weapon written before archetypes is not held");
    }

    /// Fails if an old collider is lost, gets the wrong roles, or takes an id in use.
    #[test]
    fn an_old_collider_section_is_read_as_features() {
        let text = r#"
name_key = "prop.untitled"
archetype = "pickup"
next_id = 1

[[features]]
id = 0
name = "Box"

[features.op]
feature = "primitive"

[features.op.shape]
kind = "box"
size = [0.2, 0.2, 0.2]

[features.op.placement]

[features.op.surface]
style = "wood"
tint = [0.55, 0.38, 0.2]

[[colliders]]
origin = [0.0, 0.2, 0.0]

[colliders.shape]
kind = "sphere"
radius = 0.3
"#;
        let doc = parse(text).unwrap();
        let colliders = doc.evaluate().colliders;
        assert_eq!(colliders.len(), 1);
        let (id, collider) = &colliders[0];
        assert_eq!(*id, PropFeatureId(1));
        assert_eq!(collider.roles, [crate::prop::collider::ColliderRole::Trigger].into());
        assert_eq!(collider.placement.origin(), Vec3::new(0.0, 0.2, 0.0));
        let mut doc = doc;
        assert_eq!(doc.push(FeatureOp::default()), PropFeatureId(2), "a new feature took a collider's id");
    }

    /// The new sections round-trip, and a held prop's file gains none of them.
    #[test]
    fn archetype_sections_round_trip_and_a_held_prop_writes_none() {
        use crate::prop::archetype::*;
        let held = PropDoc::new("prop.untitled");
        let text = to_text(&held).unwrap();
        for section in ["archetype", "collider", "breakable", "pickup", "hat"] {
            assert!(!text.contains(section), "a held prop wrote {section}:\n{text}");
        }

        let mut doc = PropDoc::new("prop.untitled");
        doc.push(FeatureOp::Primitive {
            shape: Shape::boxed([0.5; 3]),
            placement: Default::default(),
            surface: Default::default(),
        });
        doc.archetype = Archetype::Pickup;
        use crate::prop::collider::{ColliderRole, ColliderShape};
        doc.push(FeatureOp::Collider {
            roles: [ColliderRole::Trigger, ColliderRole::Kills].into(),
            hurt_per_second: crate::prop::collider::DEFAULT_HURT_PER_SECOND,
            shape: ColliderShape::capsule(0.2, 1.0),
            placement: crate::prop::profile::Placement::new([0.0, 0.1, 0.0], [0.3, 0.0, 0.0]),
        });
        doc.push(FeatureOp::Collider {
            roles: Default::default(),
            hurt_per_second: crate::prop::collider::DEFAULT_HURT_PER_SECOND,
            shape: ColliderShape::sphere(0.05),
            placement: Default::default(),
        });
        doc.breakable.health = 30;
        doc.pickup = PickupSpec { kind: PickupKind::Ammo, style: PickupStyle::Tf2, amount: 0.25, respawn: 15.0 };
        doc.hat.offset = [0.0, -0.05, 0.01];
        doc.hat.per_class.insert("heavy".into(), HatOverride { scale: Some(1.1), ..default() });

        let text = to_text(&doc).unwrap();
        assert_eq!(parse(&text).unwrap(), doc, "did not round-trip:\n{text}");
        assert!(text.contains("0.05"), "numbers were not written as typed:\n{text}");
    }

    /// There is no schema version, so a field renamed without updating the
    /// shipped files fails here instead of as an invisible weapon. `read_dir`
    /// is fine in a test; the no-enumeration rule is for the runtime.
    #[test]
    fn every_prop_the_default_pack_ships_loads_and_builds() {
        let directory = std::path::Path::new("assets/default").join(PROPS_DIR);
        let Ok(entries) = std::fs::read_dir(&directory) else {
            // Not run from the repo root.
            return;
        };

        let mut checked = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(PROP_EXTENSION) {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let doc = parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

            let built = doc.evaluate();
            assert!(
                built.problems.is_empty(),
                "{} does not build: {:?}",
                path.display(),
                built.problems,
            );
            assert!(
                !built.bodies.is_empty(),
                "{} builds nothing at all",
                path.display(),
            );
            for (id, solid) in &built.bodies {
                assert!(
                    solid.volume() > 0.0,
                    "{}: body {id} came out inside out, at {} cubic meters",
                    path.display(),
                    solid.volume(),
                );
            }
            checked += 1;
        }
        assert!(checked > 0, "{} has no props in it", directory.display());
    }

    /// Fails on a misspelled bone or a renamed unit in a shipped clip, neither
    /// of which errors at runtime. Sampled across the whole length, not just
    /// at the keys.
    #[test]
    fn every_clip_the_default_pack_ships_samples_on_every_class() {
        use crate::common::skeleton::play::{apply, Frames};
        use crate::common::skeleton::rig::humanoid;
        use crate::common::skeleton::Pose;

        // Past the end, because a one-shot holds there.
        const OVERSHOOT: f32 = 1.2;
        const STEPS: u32 = 120;

        let directory = std::path::Path::new("assets/default").join(PROPS_DIR);
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return;
        };

        let mut checked = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(PROP_EXTENSION) {
                continue;
            }
            let doc = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let named = path.display();

            for (name, clip) in &doc.animations.clips {
                for class in crate::common::class::ClassBuilds::shipped().humanoids() {
                    let rig = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
                    let problems = clip.problems(|bone| rig.index_of(bone).is_some());
                    assert!(
                        problems.is_empty(),
                        "{named}: clip '{name}' on {class:?}: {problems:?}",
                    );

                    let ground = |_: Vec3| 0.0;
                    let frames = Frames {
                        body: Transform::IDENTITY,
                        carry: Transform::IDENTITY,
                        weapon: Some(Transform::IDENTITY),
                        eye: None,
                        ground: &ground,
                        footfalls: None,
                    };

                    for step in 0..=STEPS {
                        let time = clip.length * OVERSHOOT * step as f32 / STEPS as f32;
                        let mut pose = Pose::rest();
                        let mut weapon = Transform::IDENTITY;
                        apply(clip, time, &rig, &mut pose, &frames, Some(&mut weapon));

                        for (bone, rotation) in pose.posed_joints() {
                            assert!(
                                rotation.is_finite() && rotation.is_normalized(),
                                "{named}: clip '{name}' on {class:?} at {time}s left \
                                 '{bone}' at {rotation:?}",
                            );
                        }
                        assert!(
                            weapon.translation.is_finite() && weapon.rotation.is_finite(),
                            "{named}: clip '{name}' on {class:?} at {time}s put the \
                             weapon at {weapon:?}",
                        );
                    }
                }
                checked += 1;
            }
        }

        // Zero is a pass: not every prop has clips.
        let _ = checked;
    }

    /// A read that bumps the generation re-runs the kernel every frame and
    /// marks the document unsaved.
    #[test]
    fn looking_at_the_document_does_not_change_it() {
        let mut editor = PropEditor::default();
        editor.edit(|doc| doc.push(FeatureOp::default()));
        editor.mark_saved(PathBuf::from("somewhere.gpp"));
        let generation = editor.generation();

        for _ in 0..10 {
            let _ = editor.doc().features.len();
            editor.edit(|doc| {
                let _ = doc.features.first().map(|feature| feature.id);
            });
        }

        assert_eq!(editor.generation(), generation, "reading rebuilt the prop");
        assert!(!editor.dirty, "reading marked the document unsaved");
    }

    #[test]
    fn undoing_past_the_selected_feature_clears_the_selection() {
        let mut editor = PropEditor::default();
        let id = editor.edit(|doc| doc.push(FeatureOp::default()));
        editor.select(id);
        editor.undo();
        assert_eq!(editor.primary(), None);
    }

    /// Pick order decides target and tool, not list order.
    #[test]
    fn a_pair_is_taken_in_the_order_it_was_picked() {
        let mut editor = PropEditor::default();
        let barrel = editor.edit(|doc| doc.push(FeatureOp::default()));
        let bore = editor.edit(|doc| doc.push(FeatureOp::default()));
        let evaluated = editor.doc().evaluate();

        editor.select(bore);
        editor.toggle_selected(barrel);
        assert_eq!(editor.pair_to_combine(&evaluated), Some((BodyRef::whole(bore), BodyRef::whole(barrel))));

        editor.select(barrel);
        editor.toggle_selected(bore);
        assert_eq!(editor.pair_to_combine(&evaluated), Some((BodyRef::whole(barrel), BodyRef::whole(bore))));
        assert_eq!(editor.primary_body(&evaluated), Some(BodyRef::whole(bore)), "the last pick is the one the inspector shows");
    }

    #[test]
    fn a_pair_needs_exactly_two_standing_bodies() {
        let mut editor = PropEditor::default();
        let a = editor.edit(|doc| doc.push(FeatureOp::default()));
        let b = editor.edit(|doc| doc.push(FeatureOp::default()));
        let c = editor.edit(|doc| doc.push(FeatureOp::default()));
        let standing = editor.doc().evaluate();
        let eats_b = editor.edit(|doc| doc.push(FeatureOp::Mirror {
            targets: vec![BodyRef::whole(b)],
            about: crate::prop::plane::PlaneRef::Origin(crate::prop::plane::OriginPlane::Yz),
            offset: crate::common::field::Field::of(&0.0),
            keep_original: false,
        }));
        let b_eaten = editor.doc().evaluate();
        assert!(standing.bodies.iter().any(|(id, _)| id.feature == b) && eats_b != b);

        editor.select(a);
        assert_eq!(editor.pair_to_combine(&standing), None);
        editor.toggle_selected(b);
        assert_eq!(editor.pair_to_combine(&b_eaten), None, "b has been eaten");
        assert!(editor.pair_to_combine(&standing).is_some());
        editor.toggle_selected(c);
        assert_eq!(editor.pair_to_combine(&standing), None);
    }

    /// A face stands for the body it is on; a pair of faces on one body is
    /// no pair.
    #[test]
    fn a_face_stands_for_its_body() {
        use crate::prop::reference::Source;
        let mut editor = PropEditor::default();
        let barrel = editor.edit(|doc| doc.push(FeatureOp::default()));
        let bore = editor.edit(|doc| doc.push(FeatureOp::default()));
        let evaluated = editor.doc().evaluate();
        let face = |feature, index| {
            Pick::Geom(GeomRef { element: Element::Face(index), source: Source { feature, copies: vec![] } })
        };

        editor.toggle(face(barrel, 0));
        editor.toggle(face(bore, 2));
        assert_eq!(editor.pair_to_combine(&evaluated), Some((BodyRef::whole(barrel), BodyRef::whole(bore))));

        editor.select_pick(face(barrel, 0));
        editor.toggle(face(barrel, 1));
        assert_eq!(editor.pair_to_combine(&evaluated), None);
        assert_eq!(editor.body_to_act_on(&evaluated), Some(BodyRef::whole(barrel)));
    }

    #[test]
    fn unpicking_the_primary_promotes_the_one_before() {
        let mut editor = PropEditor::default();
        let a = editor.edit(|doc| doc.push(FeatureOp::default()));
        let b = editor.edit(|doc| doc.push(FeatureOp::default()));

        editor.select(a);
        editor.toggle_selected(b);
        editor.toggle_selected(b);
        assert_eq!(editor.picks(), &[Pick::Body(BodyRef::whole(a))]);
    }

    #[test]
    fn duplicating_copies_in_place_and_refuses_what_consumes() {
        let mut doc = PropDoc::new("test");
        let a = doc.push(FeatureOp::default());
        let b = doc.push(FeatureOp::default());
        let cut = doc.push(FeatureOp::Subtract { keep_tools: false, targets: vec![BodyRef::whole(a)], tools: vec![BodyRef::whole(b)] });
        let problems_before = doc.evaluate().problems.len();

        let copy = doc.duplicate(a, "A copy".into()).expect("a primitive copies");
        assert_eq!(doc.index_of(copy), Some(1));
        assert_ne!(copy, a);
        assert_eq!(doc.feature(copy).unwrap().op, doc.feature(a).unwrap().op);
        assert_eq!(doc.duplicate(cut, "no".into()), None);
        assert_eq!(doc.evaluate().problems.len(), problems_before, "the copy broke nothing");
    }

    /// Fails if opening a sketch moves the rollback bar, dirties the prop, or
    /// leaves later features in the view.
    #[test]
    fn a_peek_shows_the_prop_at_a_feature_without_rolling_back() {
        let mut editor = PropEditor::default();
        let a = editor.add(FeatureOp::default());
        let b = editor.add(FeatureOp::default());
        editor.add(FeatureOp::default());
        editor.dirty = false;

        editor.peek_at(Some(a));
        assert_eq!(editor.shown().len(), 1);
        assert_eq!(editor.rollback(), None);
        assert!(!editor.dirty);

        // The earlier of the two wins.
        editor.roll_back_to(Some(b));
        assert_eq!(editor.shown().len(), 1);
        editor.peek_at(None);
        assert_eq!(editor.shown().len(), 2);
    }

    /// Fails if hiding a product dirties the prop, asks for a rebuild, or
    /// outlives the document it was hidden in or the feature that made it.
    #[test]
    fn hiding_a_product_is_view_state() {
        let mut editor = PropEditor::default();
        let a = editor.add(FeatureOp::default());
        let evaluated = editor.doc().evaluate();
        editor.dirty = false;
        let generation = editor.generation();
        let body = BodyRef::whole(a);

        editor.toggle_hidden(body, &evaluated);
        assert!(editor.is_hidden(body));
        assert!(!editor.dirty);
        assert_eq!(editor.generation(), generation);
        editor.toggle_hidden(body, &evaluated);
        assert!(!editor.is_hidden(body));

        editor.toggle_hidden(body, &evaluated);
        editor.open(PropDoc::new("prop.untitled"), None);
        assert!(editor.hidden().is_empty());

        let a = editor.add(FeatureOp::default());
        let evaluated = editor.doc().evaluate();
        editor.toggle_hidden(BodyRef::whole(a), &evaluated);
        editor.edit(|doc| doc.features.clear());
        editor.forget_missing();
        assert!(editor.hidden().is_empty(), "a deleted feature's product stayed hidden");
    }

    /// Fails if changing a pattern's count shows its hidden piece or hides another.
    #[test]
    fn a_hidden_piece_stays_hidden_when_its_feature_makes_more() {
        use crate::prop::feature::PatternKind;
        let mut editor = PropEditor::default();
        let cube = editor.add(FeatureOp::default());
        let along = DirectionRef::Along { curve: CurveRef::Axis { axis: Axis::Z } };
        let pattern = |count| FeatureOp::Pattern {
            count,
            targets: vec![BodyRef::whole(cube)],
            along: PatternKind::Linear { spacing: crate::common::field::Field::of(&1.0), direction: along.clone() },
        };
        let row = editor.add(pattern(crate::common::field::Field::of(&2)));
        let evaluated = editor.doc().evaluate();
        assert_eq!(evaluated.bodies.iter().filter(|(body, _)| body.feature == row).count(), 2, "the copies touch");
        let second = BodyRef { feature: row, index: 1, of: 2 };
        editor.toggle_hidden(second, &evaluated);

        editor.edit(|doc| doc.feature_mut(row).unwrap().op = pattern(crate::common::field::Field::of(&3)));
        let evaluated = editor.doc().evaluate();
        assert!(editor.settle_hidden(&evaluated));
        let hidden = editor.hidden();
        assert_eq!(hidden.len(), 1);
        let center = |body: BodyRef| {
            let (_, solid) = evaluated.bodies.iter().find(|(standing, _)| *standing == body).unwrap();
            let (min, max) = solid.bounds().unwrap();
            (min + max) / 2.0
        };
        assert_eq!(hidden[0].of, 3);
        assert!((center(hidden[0]).z.abs() - 1.0).abs() < 1e-4, "hid the piece at {}", center(hidden[0]));
        assert!(!editor.settle_hidden(&evaluated), "settling twice moved it");
    }

    #[test]
    fn adding_while_rolled_back_builds_at_the_bar() {
        let mut editor = PropEditor::default();
        let a = editor.add(FeatureOp::default());
        let b = editor.add(FeatureOp::default());
        editor.dirty = false;
        editor.roll_back_to(Some(a));
        assert_eq!(editor.shown().len(), 1);
        assert!(!editor.dirty, "rolling back is not an edit");

        let c = editor.add(FeatureOp::default());
        let order: Vec<_> = editor.doc().features.iter().map(|f| f.id).collect();
        assert_eq!(order, vec![a, c, b]);
        assert_eq!(editor.rollback(), Some(c));
        assert_eq!(editor.shown().len(), 2);
    }

    #[test]
    fn the_bar_never_points_at_nothing() {
        let mut editor = PropEditor::default();
        let a = editor.add(FeatureOp::default());
        let b = editor.add(FeatureOp::default());
        editor.roll_back_to(Some(b));
        assert_eq!(editor.rollback(), None);

        editor.roll_back_to(Some(a));
        editor.edit(|doc| doc.remove(a));
        editor.forget_missing();
        assert_eq!(editor.rollback(), None);
        assert_eq!(editor.shown().len(), 1);
    }

    #[test]
    fn reverting_is_one_undoable_step() {
        let mut editor = PropEditor::default();
        editor.edit(|doc| doc.push(FeatureOp::default()));
        let saved = editor.doc().clone();
        editor.dirty = false;

        editor.edit(|doc| doc.push(FeatureOp::default()));
        let edited = editor.doc().clone();
        assert!(editor.dirty);

        editor.revert_to(saved.clone());
        assert_eq!(editor.doc(), &saved);
        assert!(!editor.dirty, "reverted is the file");

        editor.undo();
        assert_eq!(editor.doc(), &edited, "the revert itself can be undone");
        assert!(editor.dirty);
    }

    #[test]
    fn undo_drops_every_pick_it_takes_away() {
        let mut editor = PropEditor::default();
        let a = editor.edit(|doc| doc.push(FeatureOp::default()));
        let b = editor.edit(|doc| doc.push(FeatureOp::default()));
        editor.select(b);
        editor.toggle_selected(a);
        editor.undo();
        assert_eq!(editor.picks(), &[Pick::Body(BodyRef::whole(a))]);
    }

    /// Fails if a reference outlives a feature it is named through.
    #[test]
    fn undo_drops_a_reference_through_a_feature_it_takes_away() {
        use crate::prop::reference::{CopyOf, Element, Source};
        let mut editor = PropEditor::default();
        let a = editor.edit(|doc| doc.push(FeatureOp::default()));
        let mirror = editor.edit(|doc| {
            doc.push(FeatureOp::Mirror { targets: vec![BodyRef::whole(a)], about: crate::prop::plane::PlaneRef::Origin(crate::prop::plane::OriginPlane::Yz), offset: crate::common::field::Field::of(&0.0), keep_original: true })
        });
        let corner = |copies| Pick::Geom(GeomRef { element: Element::Point(0), source: Source { feature: a, copies } });
        editor.toggle(corner(vec![]));
        editor.toggle(corner(vec![CopyOf { by: mirror, index: 1 }]));
        editor.undo();
        assert_eq!(editor.picks(), &[corner(vec![])]);
    }

    /// Fails if a plane picked in the feature list is a body pick, which
    /// offers nothing a plane does.
    #[test]
    fn a_plane_feature_is_picked_as_a_plane() {
        let mut editor = PropEditor::default();
        let plane = editor.edit(|doc| doc.push(FeatureOp::Plane { def: crate::prop::plane::PlaneDef::Through { through: vec![] } }));
        editor.select(plane);
        assert_eq!(editor.picks(), &[Pick::Plane(PlaneRef::Feature(plane))]);
    }

    #[test]
    fn picking_something_again_unpicks_it() {
        use crate::prop::reference::{Element, Source};
        let mut editor = PropEditor::default();
        let a = editor.edit(|doc| doc.push(FeatureOp::default()));
        let edge = Pick::Geom(GeomRef { element: Element::Edge(3), source: Source { feature: a, copies: vec![] } });
        editor.toggle(Pick::Body(BodyRef::whole(a)));
        editor.toggle(edge.clone());
        assert_eq!(editor.primary(), Some(&edge));
        assert_eq!(editor.primary_body(&editor.doc().evaluate()), None, "an edge does not stand for its body");
        editor.toggle(edge);
        assert_eq!(editor.primary(), Some(&Pick::Body(BodyRef::whole(a))));
    }
    #[test]
    fn a_file_naming_single_operands_reads_as_lists() {
        let text = r#"
name = "old"
next_id = 4

[[features]]
id = 0
name = "A"
enabled = true

[features.op]
feature = "primitive"

[features.op.shape]
kind = "box"
size = [0.1, 0.1, 0.1]

[features.op.placement]
origin = [0.0, 0.0, 0.0]
rotation = [0.0, 0.0, 0.0]

[features.op.surface]
style = "wood"
tint = [0.5, 0.5, 0.5]

[[features]]
id = 1
name = "Cut"
enabled = true

[features.op]
feature = "boolean"
op = "subtract"
target = 0
tool = 0

[[features]]
id = 2
name = "Joined"
enabled = true

[features.op]
feature = "boolean"
op = "union"
target = 1
tool = 0

[[features]]
id = 3
name = "Painted"
enabled = true

[features.op]
feature = "paint"
target = 2

[features.op.surface]
style = "wood"
tint = [0.5, 0.5, 0.5]
"#;
        let doc = parse(text).expect("the old form reads");
        let ops: Vec<&FeatureOp> = doc.features.iter().map(|f| &f.op).collect();
        let a = BodyRef::whole(PropFeatureId(0));
        assert_eq!(*ops[1], FeatureOp::Subtract { keep_tools: false, targets: vec![a], tools: vec![a] });
        assert_eq!(*ops[2], FeatureOp::Union { keep_tools: false, bodies: vec![BodyRef::whole(PropFeatureId(1)), a] });
        assert!(matches!(ops[3], FeatureOp::Paint { targets, .. } if *targets == vec![BodyRef::whole(PropFeatureId(2))]));
    }

    #[test]
    fn numbered_targets_survive_a_save() {
        let mut doc = PropDoc::new("numbered");
        let a = doc.push(FeatureOp::Primitive { shape: Shape::default(), placement: Placement::default(), surface: Surface::default() });
        doc.push(FeatureOp::Paint {
            targets: vec![BodyRef::whole(a), BodyRef { feature: a, index: 1, of: 2 }],
            surface: Surface::default(),
        });
        let text = to_text(&doc).unwrap();
        assert_eq!(parse(&text).unwrap(), doc, "{text}");
    }

    #[test]
    fn selecting_a_feature_that_makes_several_bodies_picks_the_first() {
        let mut doc = PropDoc::new("several");
        let a = doc.push(FeatureOp::Primitive { shape: Shape::default(), placement: Placement::default(), surface: Surface::default() });
        let b = doc.push(FeatureOp::Primitive { shape: Shape::default(), placement: Placement::at(1.0, 0.0, 0.0), surface: Surface::default() });
        let painted = doc.push(FeatureOp::Paint { targets: vec![BodyRef::whole(a), BodyRef::whole(b)], surface: Surface::default() });
        let mut editor = PropEditor::default();
        editor.open(doc, None);
        editor.select(painted);
        let evaluated = editor.doc().evaluate();
        assert_eq!(editor.primary_body(&evaluated), Some(BodyRef { feature: painted, index: 0, of: 2 }));
    }

    #[test]
    fn selecting_a_pattern_picks_each_copy_once_it_is_built() {
        let mut editor = PropEditor::default();
        let cube = editor.edit(|doc| doc.push(FeatureOp::default()));
        let pattern = editor.edit(|doc| {
            doc.push(FeatureOp::Pattern {
                targets: vec![BodyRef::whole(cube)],
                count: crate::common::field::Field::of(&3),
                along: crate::prop::feature::PatternKind::Linear {
                    spacing: crate::common::field::Field::of(&1.0),
                    direction: crate::prop::refs::DirectionRef::Along {
                        curve: crate::prop::refs::CurveRef::Axis { axis: crate::prop::feature::Axis::X },
                    },
                },
            })
        });
        editor.select(pattern);
        let evaluated = editor.doc().evaluate();
        assert!(editor.settle_picks(&evaluated));
        let body = |index| Pick::Body(BodyRef { feature: pattern, index, of: 3 });
        assert_eq!(editor.picks(), &[body(2), body(1), body(0)]);
        assert!(!editor.settle_picks(&evaluated), "settled picks stay as they are");
    }

    /// Fails if a corner region's cap stays apart from the cap beside it made
    /// by the same feature.
    #[test]
    fn the_flash_case_has_one_face_on_each_side() {
        let Ok(text) = std::fs::read_to_string("assets/default/props/flash.gpp") else { return };
        let built = parse(&text).unwrap().evaluate();
        let (_, case) = built.bodies.iter().find(|(body, _)| body.feature == PropFeatureId(33)).expect("the case");
        for side in [1.0, -1.0] {
            let mut tags: Vec<u32> =
                case.polygons().iter().filter(|p| p.plane.normal.z * side > 0.99).map(|p| p.surface.tag).collect();
            tags.sort_unstable();
            tags.dedup();
            assert_eq!(tags.len(), 1, "the side facing {side} z is {} faces", tags.len());
        }
    }
}
