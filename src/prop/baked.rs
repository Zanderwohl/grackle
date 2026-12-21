//! Props baked into mesh handles, by name. The only baker, shared by the prop
//! editor and the game so a weapon looks the same in both.
//!
//! Failures are cached too, or a missing prop is re-read every frame.

use bevy::mesh::{Indices, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::common::assets::Assets as PackAssets;
use crate::prop::document::{self, PropDoc};
use crate::prop::feature::Evaluated;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::common::skeleton::clip::{Clip, ClipSet};
use crate::prop::archetype::{Archetype, BreakableSpec, HatSpec, PickupSpec};
use crate::prop::collider::Collider;
use crate::prop::hold::{HoldSpec, MuzzleSpec, ViewmodelSpec};
use crate::common::air_lit::{lit, LitMaterial};
use crate::prop::rig::PropRig;
use crate::prop::surface::{Style, Surface};

/// Materials cached per surface while something draws with them, since a drag
/// rebuilds the prop every frame.
#[derive(Resource, Default)]
pub struct SurfaceMaterials {
    plain: Vec<(Surface, Handle<LitMaterial>)>,
    pub(super) ink: super::detail::InkMaterials,
}

impl SurfaceMaterials {
    pub fn get(
        &mut self,
        surface: Surface,
        materials: &mut Assets<LitMaterial>,
    ) -> Handle<LitMaterial> {
        match self.plain.iter().find(|(known, _)| *known == surface) {
            Some((_, handle)) => handle.clone(),
            None => {
                // Dragging a tint asks for a new surface every frame; a material
                // only this cache holds would otherwise live as long as the app.
                self.plain.retain(|(_, handle)| in_use(handle));
                let handle = materials.add(lit(surface.material()));
                self.plain.push((surface, handle.clone()));
                handle
            }
        }
    }

    /// Every material made for a surface with a texture, which [`crate::material`] lays on.
    pub fn textured(&self) -> impl Iterator<Item = (crate::prop::surface::PropTexture, &Handle<LitMaterial>)> {
        self.plain.iter().filter_map(|(surface, handle)| Some((surface.texture?, handle)))
    }

    pub fn surface_of(&self, material: AssetId<LitMaterial>) -> Option<Surface> {
        self.plain.iter().find(|(_, handle)| handle.id() == material).map(|(surface, _)| *surface)
    }
}

/// Whether anything besides the one handle asked about keeps its asset alive.
pub(super) fn in_use<A: Asset>(handle: &Handle<A>) -> bool {
    match handle {
        Handle::Strong(strong) => std::sync::Arc::strong_count(strong) > 1,
        Handle::Uuid(..) => true,
    }
}

/// One mesh per body per distinct surface. Not merged across bodies, because
/// the body is the unit the editor outlines and picks, and a bone carries bodies.
pub fn parts(evaluated: &Evaluated) -> Vec<(Surface, Mesh)> {
    parts_of_bodies(evaluated).into_iter().map(|(_, surface, mesh)| (surface, mesh)).collect()
}

/// [`parts`], each with the index into `evaluated.bodies` it came from.
pub fn parts_of_bodies(evaluated: &Evaluated) -> Vec<(usize, Surface, Mesh)> {
    evaluated
        .bodies
        .iter()
        .enumerate()
        .flat_map(|(index, (_, solid))| solid.meshes().into_iter().map(move |(surface, mesh)| (index, surface, mesh)))
        .collect()
}

/// Spreads the square view once across each lens as the viewmodel's eye sees
/// it, after `facing`: down `-Z`, `+X` right, `+Y` up. The kernel's UVs are in
/// meters, which would tile the view a few millimeters wide.
fn fit_the_view_to_the_lens(mesh: &mut Mesh, facing: Quat) {
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        return;
    };
    let Some(Indices::U32(indices)) = mesh.indices() else { return };
    let uvs = lens_uvs(positions, indices, facing);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
}

/// Each lens is a connected piece of the mesh, so two eyepieces on one body
/// each get the whole view.
fn lens_uvs(positions: &[[f32; 3]], indices: &[u32], facing: Quat) -> Vec<[f32; 2]> {
    // The kernel gives every polygon its own vertices, so pieces are found by
    // position. A tenth of a millimeter is well under any prop's detail.
    let weld = |p: &[f32; 3]| p.map(|c| (c * 1e4).round() as i64);
    let mut welded: HashMap<[i64; 3], usize> = HashMap::default();
    let ids: Vec<usize> = positions
        .iter()
        .map(|p| {
            let next = welded.len();
            *welded.entry(weld(p)).or_insert(next)
        })
        .collect();

    let mut parent: Vec<usize> = (0..welded.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for triangle in indices.chunks_exact(3) {
        let a = root(&mut parent, ids[triangle[0] as usize]);
        for &corner in &triangle[1..] {
            let b = root(&mut parent, ids[corner as usize]);
            parent[b] = a;
        }
    }

    let seen: Vec<Vec2> = positions.iter().map(|p| (facing * Vec3::from_array(*p)).truncate()).collect();
    let mut bounds: HashMap<usize, (Vec2, Vec2)> = HashMap::default();
    let pieces: Vec<usize> = ids.iter().map(|&id| root(&mut parent, id)).collect();
    for (piece, p) in pieces.iter().zip(&seen) {
        let (min, max) = bounds.entry(*piece).or_insert((Vec2::MAX, Vec2::MIN));
        *min = min.min(*p);
        *max = max.max(*p);
    }
    pieces
        .iter()
        .zip(&seen)
        .map(|(piece, p)| {
            let (min, max) = bounds[piece];
            let center = (min + max) / 2.0;
            // The larger side: a lens that is not round is cropped, not stretched.
            let side = (max - min).max_element().max(f32::EPSILON);
            [0.5 + (p.x - center.x) / side, 0.5 - (p.y - center.y) / side]
        })
        .collect()
}

#[derive(Clone)]
pub struct BakedPart {
    pub mesh: Handle<Mesh>,
    pub material: Handle<LitMaterial>,
    /// Into [`BakedProp::rig`]; `None` rides on the prop itself.
    pub bone: Option<usize>,
    /// The prop body it is part of, which a body file's parts name.
    pub body: crate::prop::feature::BodyRef,
}

/// A single rigid draw shared by all placements of the same bake.
pub(crate) struct PlacedPart {
    pub mesh: Handle<Mesh>,
    pub material: Handle<LitMaterial>,
    pub bone: Option<usize>,
}

impl BakedProp {
    /// Keep individual bodies for picking and character binding. For map placements Bevy
    /// can instance one mesh per material and bone across all copies of this model.
    pub(crate) fn placed_parts(&self, meshes: &mut Assets<Mesh>, materials: &Assets<LitMaterial>) -> &[PlacedPart] {
        self.placed.get_or_init(|| {
            let mut groups: Vec<Vec<&BakedPart>> = Vec::new();
            let mut by_key = HashMap::new();
            for part in &self.parts {
                // Blended pieces need their own depth sort.
                if materials.get(&part.material).is_some_and(|m| m.base.alpha_mode == AlphaMode::Opaque) {
                    let index = *by_key.entry((part.material.id(), part.bone)).or_insert(groups.len());
                    if let Some(group) = groups.get_mut(index) {
                        group.push(part);
                        continue;
                    }
                }
                groups.push(vec![part]);
            }
            groups.into_iter().map(|group| {
                let first = group[0];
                let mesh = if group.len() == 1 {
                    first.mesh.clone()
                } else {
                    // All bodies use Solid's indexed triangles with the same vertex layout.
                    let mut merged = meshes.get(&first.mesh).unwrap().clone();
                    for part in &group[1..] {
                        merged.merge(meshes.get(&part.mesh).unwrap()).expect("matching prop mesh layouts");
                    }
                    meshes.add(merged)
                };
                PlacedPart { mesh, material: first.material.clone(), bone: first.bone }
            }).collect()
        })
    }
}

pub struct BakedProp {
    placed: std::sync::OnceLock<Vec<PlacedPart>>,
    pub parts: Vec<BakedPart>,
    pub rig: PropRig,
    pub hold: HoldSpec,
    pub viewmodel: ViewmodelSpec,
    pub muzzle: Option<MuzzleSpec>,
    /// Handles, as `parts` are: a re-bake of the same name refills the same
    /// handle, so a body mid-deploy plays the saved clip on its next frame.
    pub clips: BTreeMap<String, Handle<Clip>>,
    pub archetype: Archetype,
    pub colliders: Vec<Collider>,
    pub breakable: BreakableSpec,
    pub pickup: PickupSpec,
    pub hat: HatSpec,
    /// A key in `taunts.toml`.
    pub taunt: Option<String>,
    /// [`PropCache::bakes`] as it stood after this bake, so a replaced entry
    /// can be told from the one it replaced.
    pub bake: u64,
    /// The file it was read from; `None` for a model handed over in memory,
    /// such as one the server sent.
    pub file: Option<PathBuf>,
}

/// Parameter values a placement gives its model, sorted by name, so equal values compare and key
/// equal. Sent with a placed prop, and every machine bakes its own copy from them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Given(Vec<(String, birdbrain::Value)>);

impl Given {
    pub fn new(values: BTreeMap<String, birdbrain::Value>) -> Given {
        Given(values.into_iter().collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn values(&self) -> BTreeMap<String, birdbrain::Value> {
        self.0.iter().cloned().collect()
    }

    /// Only the values a bake with these defaults uses: a name the model has, whose default failed
    /// or is of the value's type. So an ignored value does not split the cache.
    fn used(&self, defaults: &[(String, Option<birdbrain::Value>)]) -> Given {
        let uses = |name: &str, value: &birdbrain::Value| {
            defaults.iter().any(|(of, default)| of == name && default.as_ref().is_none_or(|default| default.ty() == value.ty()))
        };
        Given(self.0.iter().filter(|(name, value)| uses(name, value)).cloned().collect())
    }

    /// `Debug` writes an `f64` so that it reads back exactly, so equal values make equal keys.
    fn key(&self) -> String {
        format!("{:?}", self.0)
    }
}

#[derive(Resource, Default)]
pub struct PropCache {
    /// `None`: looked for and not there.
    baked: HashMap<String, Option<BakedProp>>,
    /// The document each name was baked from, which an instance is baked from again with its
    /// parameters given. Kept rather than read again because a server's model has no file.
    docs: HashMap<String, PropDoc>,
    /// Each kept document's parameters and their defaults, which decide what of a [`Given`] counts.
    defaults: HashMap<String, Vec<(String, Option<birdbrain::Value>)>>,
    /// Bakes with parameters given, by name and [`Given::key`]; two placements giving the same
    /// values share one.
    instances: HashMap<(String, String), BakedProp>,
    /// Bumped whenever an entry is replaced, so anything drawn from this
    /// looks again — including a client that cached a failure before the
    /// server's model arrived.
    generation: u64,
    /// Bumped on every bake, first or replacing, so something that wants to
    /// know a prop arrived need not walk the cache every frame.
    bakes: u64,
}

impl PropCache {
    /// `None` once it is known not to exist.
    pub fn ensure(
        &mut self,
        name: &str,
        packs: &PackAssets,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<LitMaterial>,
        surfaces: &mut SurfaceMaterials,
        clips: &mut Assets<Clip>,
    ) -> Option<&BakedProp> {
        if !self.baked.contains_key(name) {
            let baked = bake(name, packs, meshes, materials, surfaces, clips);
            self.bakes += 1;
            let baked = baked.map(|(mut baked, doc)| {
                baked.bake = self.bakes;
                self.keep(name, doc);
                baked
            });
            self.baked.insert(name.to_owned(), baked);
        }
        self.baked.get(name).and_then(Option::as_ref)
    }

    /// As [`Self::ensure`], baked with `given`'s parameter values; no values is the name's own bake.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_given(
        &mut self,
        name: &str,
        given: &Given,
        packs: &PackAssets,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<LitMaterial>,
        surfaces: &mut SurfaceMaterials,
        clips: &mut Assets<Clip>,
    ) -> Option<&BakedProp> {
        self.ensure(name, packs, meshes, materials, surfaces, clips)?;
        let given = given.used(self.defaults.get(name)?);
        if given.is_empty() {
            return self.get(name);
        }
        let key = (name.to_owned(), given.key());
        if !self.instances.contains_key(&key) {
            let base = self.get(name)?;
            let (shared, file) = (base.clips.clone(), base.file.clone());
            let doc = self.docs.get(name)?;
            let mut baked = bake_doc(name, doc, &given.values(), meshes, materials, surfaces, shared);
            self.bakes += 1;
            baked.bake = self.bakes;
            baked.file = file;
            self.instances.insert(key.clone(), baked);
        }
        self.instances.get(&key)
    }

    /// What is baked for this name with `given`'s values, without baking it if it is not.
    pub fn get_given(&self, name: &str, given: &Given) -> Option<&BakedProp> {
        if given.is_empty() {
            return self.get(name);
        }
        let given = given.used(self.defaults.get(name)?);
        match given.is_empty() {
            true => self.get(name),
            false => self.instances.get(&(name.to_owned(), given.key())),
        }
    }

    fn keep(&mut self, name: &str, doc: PropDoc) {
        let defaults = crate::prop::feature::resolve(&doc.features, &[]).parameters;
        self.defaults.insert(name.to_owned(), defaults);
        self.docs.insert(name.to_owned(), doc);
    }

    /// Drops one bake, so the prop is read from the packs again.
    pub fn forget(&mut self, name: &str) {
        self.docs.remove(name);
        self.defaults.remove(name);
        self.instances.retain(|(of, _), _| of != name);
        if self.baked.remove(name).is_some() {
            self.generation += 1;
        }
    }

    /// Drops every bake, so each prop is read from the packs again: their contents changed (a
    /// server's files were mounted or unmounted).
    pub fn forget_all(&mut self) {
        self.baked.clear();
        self.docs.clear();
        self.defaults.clear();
        self.instances.clear();
        self.generation += 1;
    }

    /// What is baked under this name, without baking it if it is not.
    pub fn get(&self, name: &str) -> Option<&BakedProp> {
        self.baked.get(name).and_then(Option::as_ref)
    }

    pub fn knows(&self, name: &str) -> bool {
        self.baked.contains_key(name)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn bakes(&self) -> u64 {
        self.bakes
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &BakedProp)> {
        self.baked.iter().filter_map(|(name, baked)| Some((name.as_str(), baked.as_ref()?)))
    }

    /// Replaces whatever was cached, which is often a failure from looking in
    /// the local pack before the server's document arrived. A clip the previous
    /// bake also had keeps its handle, so a mid-round save reaches its players.
    pub fn adopt(
        &mut self,
        name: &str,
        doc: &PropDoc,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<LitMaterial>,
        surfaces: &mut SurfaceMaterials,
        clips: &mut Assets<Clip>,
        file: Option<&Path>,
    ) {
        let previous = self.get(name).map(|baked| &baked.clips);
        let clips = publish_clips(&doc.animations, previous, clips);
        let mut baked = bake_doc(name, doc, &BTreeMap::new(), meshes, materials, surfaces, clips);
        self.generation += 1;
        self.bakes += 1;
        baked.bake = self.bakes;
        baked.file = file.map(Path::to_path_buf);
        self.baked.insert(name.to_owned(), Some(baked));
        self.keep(name, doc.clone());
        // Baked again from the new document as they are asked for.
        self.instances.retain(|(of, _), _| of != name);
    }
}

fn bake(
    name: &str,
    packs: &PackAssets,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<LitMaterial>,
    surfaces: &mut SurfaceMaterials,
    clips: &mut Assets<Clip>,
) -> Option<(BakedProp, PropDoc)> {
    let Some((doc, file)) = document::from_the_packs(packs, name, document::load) else {
        // Once per name: the cache remembers the failure.
        warn!("No pack has a readable props/{name}.gpp, so the prop {name} is not built");
        return None;
    };
    let clips = publish_clips(&doc.animations, None, clips);
    let mut baked = bake_doc(name, &doc, &BTreeMap::new(), meshes, materials, surfaces, clips);
    baked.file = Some(file);
    Some((baked, doc))
}

/// Reuses the handle of any clip the previous bake had under the same name,
/// and refills it only when the clip differs, so re-adopting an unchanged
/// model is not a `Modified` event for every clip in it.
fn publish_clips(
    set: &ClipSet,
    previous: Option<&BTreeMap<String, Handle<Clip>>>,
    clips: &mut Assets<Clip>,
) -> BTreeMap<String, Handle<Clip>> {
    set.clips
        .iter()
        .map(|(name, clip)| {
            let handle = match previous.and_then(|previous| previous.get(name)) {
                Some(handle) => {
                    crate::common::skeleton::play::refill(clips, handle, clip);
                    handle.clone()
                }
                None => clips.add(clip.clone()),
            };
            (name.clone(), handle)
        })
        .collect()
}

fn bake_doc(
    name: &str,
    doc: &PropDoc,
    given: &BTreeMap<String, birdbrain::Value>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<LitMaterial>,
    surfaces: &mut SurfaceMaterials,
    clips: BTreeMap<String, Handle<Clip>>,
) -> BakedProp {
    let built = crate::prop::feature::evaluate_with(&doc.features, &[], given);
    // The name's own bake has already warned about the document.
    if given.is_empty() {
        for problem in &built.problems {
            warn!("prop {name}: {}", problem.message);
        }
        for problem in crate::prop::rig::problems(&doc.bones) {
            warn!("prop {name}: {problem}");
        }
    }

    let facing = doc.viewmodel.rotation();
    let bones = crate::prop::rig::bone_of_each_body(&doc.features, &doc.bones, &built);
    let mut parts = parts_of_bodies(&built)
        .into_iter()
        .map(|(body, surface, mut mesh)| {
            if surface.style == Style::ForwardCamera {
                fit_the_view_to_the_lens(&mut mesh, facing);
            }
            BakedPart {
                mesh: meshes.add(mesh),
                material: surfaces.get(surface, materials),
                bone: bones[body],
                body: built.bodies[body].0,
            }
        })
        .collect::<Vec<_>>();
    for (body, ink, mesh) in super::detail::parts(&built) {
        parts.push(BakedPart { mesh: meshes.add(mesh), material: surfaces.ink.get(ink, materials),
            body: built.bodies[body].0, bone: bones[body] });
    }
    if parts.is_empty() && built.colliders.is_empty() {
        warn!("Baked prop {name}, but it has no bodies to draw");
    } else {
        info!("Baked prop {name}");
    }
    BakedProp {
        placed: default(),
        parts,
        rig: PropRig::of(&doc.bones),
        hold: doc.hold.clone(),
        viewmodel: doc.viewmodel,
        muzzle: doc.muzzle.clone(),
        clips,
        archetype: doc.archetype,
        colliders: built.colliders.iter().map(|(_, collider)| collider.clone()).collect(),
        breakable: doc.breakable,
        pickup: doc.pickup,
        hat: doc.hat.clone(),
        taunt: doc.taunt.clone(),
        bake: 0,
        file: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_material_nothing_holds_is_let_go() {
        let mut materials = Assets::<LitMaterial>::default();
        let mut surfaces = SurfaceMaterials::default();
        let gray = |shade| Surface::new(Style::Metal, crate::prop::surface::Tint([shade; 3]));
        let kept = surfaces.get(gray(0.1), &mut materials);
        for shade in 1..50 {
            drop(surfaces.get(gray(0.1 + shade as f32 * 0.01), &mut materials));
        }
        assert_eq!(surfaces.plain.len(), 2, "the one held and the latest");
        assert_eq!(surfaces.get(gray(0.1), &mut materials), kept);
        assert_eq!(surfaces.surface_of(kept.id()), Some(gray(0.1)));
    }


    fn assert_spans_the_view(uvs: &[[f32; 2]]) {
        let (min, max) = uvs.iter().fold((Vec2::MAX, Vec2::MIN), |(min, max), uv| {
            (min.min(Vec2::from_array(*uv)), max.max(Vec2::from_array(*uv)))
        });
        assert!(min.abs_diff_eq(Vec2::ZERO, 1e-5) && max.abs_diff_eq(Vec2::ONE, 1e-5), "{min} to {max}");
    }

    /// A square seen face on, centered at `at`, normal `+Z`.
    fn square(at: Vec3, positions: &mut Vec<[f32; 3]>, indices: &mut Vec<u32>) {
        let base = positions.len() as u32;
        for corner in [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
            positions.push((at + Vec3::new(corner[0], corner[1], 0.0) * 0.02).to_array());
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    #[test]
    fn the_shipped_scope_glass_shows_the_whole_view() {
        let doc = document::parse(include_str!("../../assets/default/props/sniper_rifle.gpp")).unwrap();
        let built = doc.evaluate();
        let mut lenses = parts(&built).into_iter().filter(|(surface, _)| surface.style == Style::ForwardCamera);
        let (_, mut mesh) = lenses.next().expect("the rifle has no scope glass");
        fit_the_view_to_the_lens(&mut mesh, doc.viewmodel.rotation());
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0) else {
            panic!("no UVs");
        };
        assert_spans_the_view(uvs);
    }

    #[test]
    fn two_eyepieces_each_get_the_whole_view() {
        let (mut positions, mut indices) = (Vec::new(), Vec::new());
        square(Vec3::new(-0.05, 0.0, 0.0), &mut positions, &mut indices);
        square(Vec3::new(0.05, 0.0, 0.0), &mut positions, &mut indices);
        let uvs = lens_uvs(&positions, &indices, Quat::IDENTITY);
        assert_spans_the_view(&uvs[..4]);
        assert_spans_the_view(&uvs[4..]);
    }

    #[test]
    fn the_view_is_upright_from_behind() {
        let (mut positions, mut indices) = (Vec::new(), Vec::new());
        square(Vec3::ZERO, &mut positions, &mut indices);
        let uvs = lens_uvs(&positions, &indices, Quat::IDENTITY);
        // The first corner is bottom left: image rows run downward.
        assert_eq!(uvs[0], [0.0, 1.0]);
    }

    #[test]
    fn a_lens_is_fitted_as_the_eye_sees_it() {
        // Facing +X in the prop, turned to face the eye.
        let (mut positions, mut indices) = (Vec::new(), Vec::new());
        square(Vec3::ZERO, &mut positions, &mut indices);
        let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        for p in &mut positions {
            *p = (turn * Vec3::from_array(*p)).to_array();
        }
        let uvs = lens_uvs(&positions, &indices, turn.inverse());
        assert_spans_the_view(&uvs);
    }
}
