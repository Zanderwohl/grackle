//! A second material laid in a band around a path, fading out at its edges. The feature holds
//! the settings; its geometry is [`crate::common::path_texture`]. See
//! `documentation/path-textures.md`.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::path_texture::{Band, Grain};
use crate::common::ray::PickBox;
use crate::common::PointResolutionError;
use crate::editor::editable::{insert_if_changed, Feature, FeatureId, FeatureTrait, PickedBy, BROKEN};
use crate::common::map_materials::MapMaterials;
use crate::common::material_ref::MaterialRef;
use crate::material::picker::material_button;
use crate::tool::room::RoomSlot;
use crate::get;

const COLOR: Color = Color::srgb_u8(196, 160, 96);
/// The most meters the inspector lets a radius, feather or breakup be.
const LONGEST: f32 = 50.0;

/// What the drawing reads off the feature's entity.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct PathTextureSpec {
    pub path: FeatureId,
    pub band: Band,
    /// A material, a palette role or a Material feature's name; `None` stamps nothing.
    pub material: Option<MaterialRef>,
    /// What the Material features above define.
    pub defined: MapMaterials,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slots {
    pub floor: bool,
    pub walls: bool,
    pub ceiling: bool,
}

impl Default for Slots {
    fn default() -> Self {
        Self { floor: true, walls: false, ceiling: false }
    }
}

impl Slots {
    /// By [`RoomSlot::index`].
    pub fn array(self) -> [bool; 3] {
        [self.floor, self.walls, self.ceiling]
    }

    fn slot_mut(&mut self, slot: RoomSlot) -> &mut bool {
        match slot {
            RoomSlot::Floor => &mut self.floor,
            RoomSlot::Walls => &mut self.walls,
            RoomSlot::Ceiling => &mut self.ceiling,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct PathTexture {
    path: FeatureId,
    /// Meters from the path's line to where the fade starts.
    radius: crate::common::field::Field<f32>,
    /// Meters of fade.
    feather: crate::common::field::Field<f32>,
    /// 0 to 1.
    strength: crate::common::field::Field<f32>,
    /// Meters the edge wanders.
    breakup: crate::common::field::Field<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    material: Option<MaterialRef>,
    slots: Slots,
    grain: Grain,
    #[serde(skip)]
    defined: MapMaterials,
    /// The path's curve before draping, for the gizmo and pick boxes.
    #[serde(skip)]
    curve: Vec<Vec<Vec3>>,
    #[serde(skip)]
    entity: Option<Entity>,
}

impl PathTexture {
    pub fn new(path: FeatureId) -> Self {
        let band = Band::default();
        Self {
            path,
            radius: crate::common::field::Field::of(&band.radius),
            feather: crate::common::field::Field::of(&band.feather),
            strength: crate::common::field::Field::of(&band.strength),
            breakup: crate::common::field::Field::of(&band.breakup),
            material: None,
            slots: Slots::default(),
            grain: band.grain,
            defined: MapMaterials::default(),
            curve: Vec::new(),
            entity: None,
        }
    }

    pub fn with_material(mut self, material: impl Into<MaterialRef>) -> Self {
        self.material = Some(material.into());
        self
    }

    pub fn band(&self) -> Band {
        Band {
            radius: self.radius.get(),
            feather: self.feather.get(),
            strength: self.strength.get(),
            breakup: self.breakup.get(),
            slots: self.slots.array(),
            grain: self.grain,
        }
    }

    pub fn spec(&self) -> PathTextureSpec {
        PathTextureSpec { path: self.path, band: self.band(), material: self.material.clone(), defined: self.defined.clone() }
    }

    /// Each run of the curve offset `by` meters to its right in plan, at every point.
    fn offset(&self, by: f32) -> Vec<Vec<Vec3>> {
        self.curve
            .iter()
            .map(|run| {
                (0..run.len())
                    .map(|i| {
                        let before = run[i.saturating_sub(1)];
                        let after = run[(i + 1).min(run.len() - 1)];
                        let along = Vec3::new(after.x - before.x, 0.0, after.z - before.z).normalize_or_zero();
                        run[i] + Vec3::new(-along.z, 0.0, along.x) * by
                    })
                    .collect()
            })
            .collect()
    }
}

#[typetag::serde(name = "path_texture")]
impl FeatureTrait for PathTexture {
    fn get_point(&self, _key: &str) -> Result<Vec3, PointResolutionError> {
        Err(PointResolutionError::NoSuchPoint)
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, features: &HashMap<FeatureId, Feature>, prior_feature_order: &[FeatureId], _: &mut Option<String>) -> bool {
        let mut changed = false;
        let paths: Vec<(FeatureId, String)> = prior_feature_order
            .iter()
            .filter_map(|id| features.get(id).filter(|feature| crate::editor::path::PathLay::on_the_floor(feature.object())).map(|feature| (*id, feature.label())))
            .collect();
        let current = paths.iter().find(|(id, _)| *id == self.path).map(|(_, label)| label.clone());
        if current.is_none() {
            ui.colored_label(BROKEN, get!("editor.features.path_texture.no_path"));
        }
        egui::ComboBox::from_label(get!("editor.features.path_texture.path"))
            .selected_text(current.unwrap_or_default())
            .show_ui(ui, |ui| {
                for (id, label) in &paths {
                    if ui.selectable_label(*id == self.path, label).clicked() && *id != self.path {
                        self.path = *id;
                        changed = true;
                    }
                }
            });
        egui::Grid::new("path_texture").num_columns(2).show(ui, |ui| {
            ui.label(get!("editor.features.path_texture.material"));
            changed |= material_button(ui, &mut self.material, true, &crate::editor::map_material::defined_by(features, prior_feature_order));
            ui.end_row();
            let meters = |ui: &mut egui::Ui, key: &str, field: &mut crate::common::field::Field<f32>| {
                ui.label(get!(key));
                let changed = crate::common::field_edit::number_field(ui, field, &crate::common::field_edit::Look::meters().within(0.0..=LONGEST));
                ui.end_row();
                changed
            };
            changed |= meters(ui, "editor.features.path_texture.radius", &mut self.radius);
            changed |= meters(ui, "editor.features.path_texture.feather", &mut self.feather);
            changed |= meters(ui, "editor.features.path_texture.breakup", &mut self.breakup);
            ui.label(get!("editor.features.path_texture.strength"));
            changed |= crate::common::field_edit::number_field(ui, &mut self.strength, &crate::common::field_edit::Look::default().range(0.0..=1.0));
            ui.end_row();
            ui.label(get!("editor.features.path_texture.slots"));
            ui.horizontal(|ui| {
                for slot in RoomSlot::ALL {
                    changed |= ui.checkbox(self.slots.slot_mut(slot), get!(slot.name_key())).changed();
                }
            });
            ui.end_row();
            ui.label(get!("editor.features.path_texture.grain"));
            ui.horizontal(|ui| {
                for (grain, key) in [(Grain::World, "editor.features.path_texture.grain_world"), (Grain::AlongPath, "editor.features.path_texture.grain_along_path")] {
                    if ui.radio(self.grain == grain, get!(key)).clicked() && self.grain != grain {
                        self.grain = grain;
                        changed = true;
                    }
                }
            });
            ui.end_row();
        });
        if changed {
            self.resolve_references(features);
        }
        changed
    }

    fn type_name(&self) -> String {
        get!("editor.features.path_texture.title")
    }

    fn type_key(&self) -> &'static str {
        "path_texture"
    }

    fn tool(&self) -> Option<crate::tool::Tools> {
        Some(crate::tool::Tools::PathTexture)
    }

    /// It has no point of its own to put move arrows on.
    fn picked_by(&self) -> PickedBy {
        PickedBy::Outside
    }

    fn debug_gizmos(&self, gizmos: &mut Gizmos) {
        for (by, color) in [(self.radius.get(), COLOR), (self.radius.get() + self.feather.get(), COLOR.with_alpha(0.4))] {
            for side in [by, -by] {
                for run in self.offset(side) {
                    gizmos.linestrip(run, color);
                }
            }
        }
    }

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
    }

    fn apply_to_entity(&mut self, commands: &mut Commands, entity: Entity) {
        insert_if_changed(&mut commands.entity(entity), self.spec());
    }

    fn resolve_references(&mut self, features: &HashMap<FeatureId, Feature>) {
        self.curve = features
            .get(&self.path)
            .and_then(|feature| feature.object().path().map(|path| path.curve().to_vec()))
            .unwrap_or_default();
    }

    fn own_fields(&self) -> Vec<&dyn crate::common::field::AnyField> {
        vec![&self.radius, &self.feather, &self.strength, &self.breakup]
    }

    fn own_fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> {
        vec![&mut self.radius, &mut self.feather, &mut self.strength, &mut self.breakup]
    }

    fn parent_ids(&self) -> Vec<FeatureId> {
        vec![self.path]
    }

    fn available_point_keys(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn reference_points_for_ray(&self, _ray: &Ray3d) -> Vec<(String, Vec3)> {
        Vec::new()
    }

    fn painted(&self) -> Vec<&MaterialRef> {
        self.material.iter().collect()
    }

    fn painted_mut(&mut self) -> Vec<&mut MaterialRef> {
        self.material.iter_mut().collect()
    }

    fn defined_above(&self) -> Option<&MapMaterials> {
        Some(&self.defined)
    }

    fn defined_above_mut(&mut self) -> Option<&mut MapMaterials> {
        Some(&mut self.defined)
    }

    /// A slab as wide as the radius along each piece of the curve, level across it.
    fn pick_boxes(&self) -> Vec<PickBox> {
        const HALF_HEIGHT: f32 = 0.1;
        self.curve
            .iter()
            .flat_map(|run| run.windows(2))
            .filter_map(|pair| {
                let (along, length) = Dir3::new_and_length(pair[1] - pair[0]).ok()?;
                let across = Vec3::new(-along.z, 0.0, along.x).try_normalize()?;
                let rotation = Quat::from_mat3(&Mat3::from_cols(*along, across.cross(*along), across));
                Some(PickBox {
                    center: (pair[0] + pair[1]) / 2.0,
                    rotation,
                    half_extents: Vec3::new(length / 2.0, HALF_HEIGHT, self.radius.get().max(0.15)),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks if a setting does not reach what the drawing reads.
    #[test]
    fn the_spec_carries_the_settings() {
        let mut texture = PathTexture::new(FeatureId::from_raw(4)).with_material("dirt");
        texture.radius = crate::common::field::Field::of(&2.0);
        texture.feather = crate::common::field::Field::of(&0.25);
        texture.slots.walls = true;
        texture.grain = Grain::AlongPath;
        let spec = texture.spec();
        assert_eq!(spec.path, FeatureId::from_raw(4));
        assert_eq!(spec.material.map(|paint| paint.name).as_deref(), Some("dirt"));
        assert_eq!((spec.band.radius, spec.band.feather), (2.0, 0.25));
        assert_eq!(spec.band.slots, [true, true, false]);
        assert_eq!(spec.band.grain, Grain::AlongPath);
    }

    /// Breaks if the band's edge is not drawn the radius out on the right side.
    #[test]
    fn the_edges_stand_the_radius_out_on_either_side() {
        let mut texture = PathTexture::new(FeatureId::from_raw(1));
        texture.curve = vec![vec![Vec3::ZERO, Vec3::X, Vec3::X * 2.0]];
        let right = texture.offset(1.5);
        // Walking along +X, seen from above, +Z is to the right.
        assert!(right[0].iter().all(|p| (p.z - 1.5).abs() < 1e-6), "{right:?}");
        assert!(texture.offset(-1.5)[0].iter().all(|p| (p.z + 1.5).abs() < 1e-6));
    }

    /// Breaks if a slab is not level across the path or not as wide as the radius.
    #[test]
    fn a_pick_slab_is_level_and_the_radius_wide() {
        let mut texture = PathTexture::new(FeatureId::from_raw(1));
        texture.curve = vec![vec![Vec3::ZERO, Vec3::new(3.0, 1.0, 4.0)]];
        let boxes = texture.pick_boxes();
        let slab = &boxes[0];
        assert!((slab.rotation * Vec3::Z).y.abs() < 1e-6);
        assert_eq!(slab.half_extents.z, texture.radius.get());
    }
}
