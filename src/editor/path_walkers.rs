//! Bots sent along a path one after another, to watch every class run a route at full speed. The
//! authority stands them up in a round ([`crate::game::path_walker`]). See `documentation/paths.md`.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::class::Class;
use crate::common::ray::PickBox;
use crate::common::PointResolutionError;
use crate::editor::editable::{insert_if_changed, Feature, FeatureId, FeatureTrait, BROKEN};
use crate::get;

/// The most walkers one feature keeps on the path at once.
pub const MOST_WALKERS: u8 = 20;

const COLOR: Color = Color::srgb_u8(190, 140, 255);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClassOrder {
    /// Every class in turn, then again.
    #[default]
    All,
    /// Every class once in a shuffled order, shuffled again each time round.
    Shuffle,
    Only(Class),
}

impl ClassOrder {
    pub fn name(self) -> String {
        match self {
            ClassOrder::All => get!("editor.features.path_walkers.order.all"),
            ClassOrder::Shuffle => get!("editor.features.path_walkers.order.shuffle"),
            ClassOrder::Only(class) => class.name(),
        }
    }

    pub fn every() -> Vec<ClassOrder> {
        [ClassOrder::All, ClassOrder::Shuffle].into_iter().chain(Class::known().into_iter().map(ClassOrder::Only)).collect()
    }
}

/// What a round reads off the feature's entity.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WalkerDispatch {
    pub path: FeatureId,
    /// Seconds between walkers.
    pub every: f32,
    /// On the path at once, 1 to [`MOST_WALKERS`].
    pub most: u8,
    pub order: ClassOrder,
}

#[derive(Serialize, Deserialize)]
pub struct PathWalkers {
    path: FeatureId,
    every: crate::common::field::Field<f32>,
    most: crate::common::field::Field<u8>,
    order: ClassOrder,
    /// The path's start.
    #[serde(skip)]
    start: Option<Vec3>,
    #[serde(skip)]
    entity: Option<Entity>,
}

impl PathWalkers {
    pub fn new(path: FeatureId) -> Self {
        Self { path, every: crate::common::field::Field::of(&2.0), most: crate::common::field::Field::of(&8), order: ClassOrder::All, start: None, entity: None }
    }

    pub fn dispatch(&self) -> WalkerDispatch {
        WalkerDispatch { path: self.path, every: self.every.get(), most: self.most.get(), order: self.order }
    }
}

#[typetag::serde(name = "path_walkers")]
impl FeatureTrait for PathWalkers {
    fn get_point(&self, _key: &str) -> Result<Vec3, PointResolutionError> {
        self.start.ok_or(PointResolutionError::NoSuchPoint)
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, features: &HashMap<FeatureId, Feature>, prior_feature_order: &[FeatureId], _: &mut Option<String>) -> bool {
        let mut changed = false;
        let paths: Vec<(FeatureId, String)> = prior_feature_order
            .iter()
            .filter_map(|id| features.get(id).filter(|feature| feature.object().path().is_some()).map(|feature| (*id, feature.label())))
            .collect();
        let current = paths.iter().find(|(id, _)| *id == self.path).map(|(_, label)| label.clone());
        if current.is_none() {
            ui.colored_label(BROKEN, get!("editor.features.path_walkers.no_path"));
        }
        egui::ComboBox::from_label(get!("editor.features.path_walkers.path"))
            .selected_text(current.unwrap_or_default())
            .show_ui(ui, |ui| {
                for (id, label) in &paths {
                    if ui.selectable_label(*id == self.path, label).clicked() && *id != self.path {
                        self.path = *id;
                        changed = true;
                    }
                }
            });
        let label = get!("editor.features.path_walkers.every");
        changed |= crate::common::field_edit::field_edit(ui, &mut self.every, &label, |ui, value| {
            ui.add(egui::DragValue::new(value).range(0.1..=600.0).speed(0.1).prefix(format!("{label}: ")).suffix(" s")).changed()
        });
        let label = get!("editor.features.path_walkers.most");
        changed |= crate::common::field_edit::field_edit(ui, &mut self.most, &label, |ui, value| {
            ui.add(egui::DragValue::new(value).range(1..=MOST_WALKERS).speed(0.1).prefix(format!("{label}: "))).changed()
        });
        egui::ComboBox::from_label(get!("editor.features.path_walkers.classes")).selected_text(self.order.name()).show_ui(ui, |ui| {
            for (index, order) in ClassOrder::every().into_iter().enumerate() {
                if index == 2 {
                    ui.separator();
                }
                if ui.selectable_label(self.order == order, order.name()).clicked() && self.order != order {
                    self.order = order;
                    changed = true;
                }
            }
        });
        if changed {
            self.resolve_references(features);
        }
        changed
    }

    fn type_name(&self) -> String {
        get!("editor.features.path_walkers.title")
    }

    fn type_key(&self) -> &'static str {
        "path_walkers"
    }

    fn tool(&self) -> Option<crate::tool::Tools> {
        Some(crate::tool::Tools::PathWalkers)
    }

    /// As a marker it would offer move arrows at the path's start, which belongs to the path.
    fn picked_by(&self) -> crate::editor::editable::PickedBy {
        crate::editor::editable::PickedBy::Outside
    }

    fn debug_gizmos(&self, gizmos: &mut Gizmos) {
        let Some(start) = self.start else { return };
        let ring = Isometry3d::new(start, Quat::from_rotation_arc(Vec3::Z, Vec3::Y));
        gizmos.circle(ring, 0.5, COLOR);
        gizmos.line(start, start + Vec3::Y * 2.0, COLOR);
        gizmos.line(start + Vec3::Y * 2.0, start + Vec3::new(0.5, 1.8, 0.0), COLOR);
        gizmos.line(start + Vec3::new(0.5, 1.8, 0.0), start + Vec3::Y * 1.6, COLOR);
    }

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
    }

    fn apply_to_entity(&mut self, commands: &mut Commands, entity: Entity) {
        insert_if_changed(&mut commands.entity(entity), self.dispatch());
    }

    fn resolve_references(&mut self, features: &HashMap<FeatureId, Feature>) {
        self.start = features.get(&self.path).and_then(|feature| feature.object().get_point("start").ok());
    }

    fn own_fields(&self) -> Vec<&dyn crate::common::field::AnyField> {
        vec![&self.every, &self.most]
    }

    fn own_fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> {
        vec![&mut self.every, &mut self.most]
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

    fn pick_boxes(&self) -> Vec<PickBox> {
        self.start.map(|start| PickBox::standing_body(start, Quat::IDENTITY)).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks if a setting does not reach the dispatch.
    #[test]
    fn the_dispatch_carries_the_settings() {
        let mut walkers = PathWalkers::new(FeatureId::from_raw(7));
        walkers.most = crate::common::field::Field::of(&3);
        walkers.order = ClassOrder::Shuffle;
        let dispatch = walkers.dispatch();
        assert_eq!((dispatch.path, dispatch.most, dispatch.order), (FeatureId::from_raw(7), 3, ClassOrder::Shuffle));
    }

    /// Breaks if a single class is not offered after All and Shuffle, or does not survive a save.
    #[test]
    fn each_class_is_offered_after_all_and_shuffle_and_saves_by_its_key() {
        let every = ClassOrder::every();
        assert_eq!(every[..2], [ClassOrder::All, ClassOrder::Shuffle]);
        assert_eq!(every[2..].len(), Class::known().len());
        let only = ClassOrder::Only(Class::Scout);
        let text = ron::to_string(&only).unwrap();
        assert!(text.contains("scout"), "{text}");
        assert_eq!(ron::from_str::<ClassOrder>(&text).unwrap(), only);
    }
}
