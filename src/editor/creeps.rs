//! Armed bots sent along a path in groups; the round half is [`crate::game::creep`]. See
//! `documentation/paths.md`.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::picker::picker_button;
use crate::common::ray::PickBox;
use crate::common::team::Team;
use crate::common::weapon::WeaponId;
use crate::common::PointResolutionError;
use crate::editor::editable::{insert_if_changed, Feature, FeatureId, FeatureTrait, BROKEN};
use crate::editor::path_walkers::ClassOrder;
use crate::editor::weapon_pickup::WEAPONS;
use crate::get;

pub const MOST_CREEPS: u8 = 40;
pub const LARGEST_GROUP: u8 = 10;
/// Meters.
pub const FURTHEST_DETOUR: f32 = 50.0;

const NEUTRAL_COLOR: Color = Color::srgb_u8(230, 120, 90);

/// A creep's chance of `weapon` (a `weapons/{key}.toml` stem) is `weight` over the table's total.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreepWeapon {
    pub weight: f32,
    pub weapon: String,
}

/// What a round reads off the feature's entity.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct CreepDispatch {
    pub path: FeatureId,
    /// `None` is neutral: hostile to every team and to no other neutral creep.
    pub team: Option<Team>,
    /// Weighted, with no weight at or below zero.
    pub weapons: Vec<(f32, WeaponId)>,
    /// Seconds.
    pub interval: f32,
    /// Sent at once, 1 to [`LARGEST_GROUP`].
    pub group: u8,
    /// Alive at once, 1 to [`MOST_CREEPS`].
    pub most: u8,
    pub order: ClassOrder,
    /// Meters off the path a creep may go after an enemy.
    pub detour: f32,
}

impl CreepDispatch {
    /// A weapon by weight, given `roll` in `0..1`. `None` with no weight to choose by.
    pub fn weapon_for(&self, roll: f32) -> Option<WeaponId> {
        let total: f32 = self.weapons.iter().map(|(weight, _)| weight).sum();
        if total <= 0.0 {
            return None;
        }
        let mut left = roll * total;
        for (weight, weapon) in &self.weapons {
            if left < *weight {
                return Some(*weapon);
            }
            left -= weight;
        }
        self.weapons.last().map(|(_, weapon)| *weapon)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Creeps {
    path: FeatureId,
    team: Option<Team>,
    weapons: Vec<CreepWeapon>,
    spawn_interval: crate::common::field::Field<f32>,
    group_size: crate::common::field::Field<u8>,
    most: crate::common::field::Field<u8>,
    order: ClassOrder,
    detour_limit: crate::common::field::Field<f32>,
    #[serde(skip)]
    start: Option<Vec3>,
    #[serde(skip)]
    entity: Option<Entity>,
}

impl Creeps {
    pub fn new(path: FeatureId) -> Self {
        Self {
            path,
            team: None,
            weapons: Vec::new(),
            spawn_interval: crate::common::field::Field::of(&10.0),
            group_size: crate::common::field::Field::of(&3),
            most: crate::common::field::Field::of(&12),
            order: ClassOrder::All,
            detour_limit: crate::common::field::Field::of(&8.0),
            start: None,
            entity: None,
        }
    }

    pub fn dispatch(&self) -> CreepDispatch {
        CreepDispatch {
            path: self.path,
            team: self.team,
            weapons: self.weapons.iter().filter(|row| row.weight > 0.0 && !row.weapon.is_empty()).map(|row| (row.weight, WeaponId::of(&row.weapon))).collect(),
            interval: self.spawn_interval.get(),
            group: self.group_size.get(),
            most: self.most.get(),
            order: self.order,
            detour: self.detour_limit.get(),
        }
    }

    fn team_name(team: Option<Team>) -> String {
        team.map_or_else(|| get!("editor.features.creeps.neutral"), Team::name)
    }

    fn weapon_table(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let total: f32 = self.weapons.iter().map(|row| row.weight.max(0.0)).sum();
        let mut removed = None;
        egui::Grid::new("creep_weapons").num_columns(4).striped(true).show(ui, |ui| {
            ui.label(get!("editor.features.creeps.weight"));
            ui.label(get!("editor.features.creeps.chance"));
            ui.label(get!("editor.features.creeps.weapon"));
            ui.end_row();
            for (index, row) in self.weapons.iter_mut().enumerate() {
                ui.push_id(index, |ui| {
                    changed |= ui.add(egui::DragValue::new(&mut row.weight).range(0.0..=1000.0).speed(0.05)).changed();
                    let share = if total > 0.0 { row.weight.max(0.0) / total * 100.0 } else { 0.0 };
                    ui.label(format!("{share:.0}%"));
                    if let Some(Some(pick)) = picker_button(ui, WEAPONS, Some(&row.weapon), None) {
                        changed |= pick != row.weapon;
                        row.weapon = pick;
                    }
                    if ui.small_button("\u{2715}").clicked() {
                        removed = Some(index);
                    }
                });
                ui.end_row();
            }
        });
        if let Some(index) = removed {
            self.weapons.remove(index);
            changed = true;
        }
        if ui.button(get!("editor.features.creeps.add_weapon")).clicked() {
            self.weapons.push(CreepWeapon { weight: 1.0, weapon: String::new() });
            changed = true;
        }
        changed
    }
}

#[typetag::serde(name = "creeps")]
impl FeatureTrait for Creeps {
    fn weapons_named(&self) -> Vec<&str> {
        self.weapons.iter().map(|row| row.weapon.as_str()).filter(|weapon| !weapon.is_empty()).collect()
    }

    fn resources_named(&self) -> Vec<crate::common::resource::Named> {
        self.weapons_named().into_iter().map(|weapon| crate::common::resource::Named::Weapon(weapon.to_owned())).collect()
    }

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
        egui::ComboBox::from_label(get!("editor.features.path_walkers.path")).selected_text(current.unwrap_or_default()).show_ui(ui, |ui| {
            for (id, label) in &paths {
                if ui.selectable_label(*id == self.path, label).clicked() && *id != self.path {
                    self.path = *id;
                    changed = true;
                }
            }
        });
        egui::ComboBox::from_label(get!("editor.features.creeps.team")).selected_text(Self::team_name(self.team)).show_ui(ui, |ui| {
            for team in std::iter::once(None).chain(Team::ALL.into_iter().map(Some)) {
                if ui.selectable_label(self.team == team, Self::team_name(team)).clicked() && self.team != team {
                    self.team = team;
                    changed = true;
                }
            }
        });
        let label = get!("editor.features.creeps.spawn_interval");
        changed |= crate::common::field_edit::field_edit(ui, &mut self.spawn_interval, &label, |ui, value| {
            ui.add(egui::DragValue::new(value).range(0.1..=600.0).speed(0.1).prefix(format!("{label}: ")).suffix(" s")).changed()
        });
        let label = get!("editor.features.creeps.group_size");
        changed |= crate::common::field_edit::field_edit(ui, &mut self.group_size, &label, |ui, value| {
            ui.add(egui::DragValue::new(value).range(1..=LARGEST_GROUP).speed(0.1).prefix(format!("{label}: "))).changed()
        });
        let label = get!("editor.features.path_walkers.most");
        changed |= crate::common::field_edit::field_edit(ui, &mut self.most, &label, |ui, value| {
            ui.add(egui::DragValue::new(value).range(1..=MOST_CREEPS).speed(0.1).prefix(format!("{label}: "))).changed()
        });
        let label = get!("editor.features.creeps.detour_limit");
        changed |= crate::common::field_edit::field_edit(ui, &mut self.detour_limit, &label, |ui, value| {
            ui.add(egui::DragValue::new(value).range(0.0..=FURTHEST_DETOUR).speed(0.1).prefix(format!("{label}: ")).suffix(" m")).changed()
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
        ui.separator();
        ui.label(get!("editor.features.creeps.weapons"));
        changed |= self.weapon_table(ui);
        if changed {
            self.resolve_references(features);
        }
        changed
    }

    fn type_name(&self) -> String {
        get!("editor.features.creeps.title")
    }

    fn type_key(&self) -> &'static str {
        "creeps"
    }

    fn tool(&self) -> Option<crate::tool::Tools> {
        Some(crate::tool::Tools::Creeps)
    }

    /// As a marker it would offer move arrows at the path's start, which belongs to the path.
    fn picked_by(&self) -> crate::editor::editable::PickedBy {
        crate::editor::editable::PickedBy::Outside
    }

    fn debug_gizmos(&self, gizmos: &mut Gizmos) {
        let Some(start) = self.start else { return };
        let color = self.team.map_or(NEUTRAL_COLOR, Team::color);
        let ring = Isometry3d::new(start, Quat::from_rotation_arc(Vec3::Z, Vec3::Y));
        gizmos.circle(ring, 0.5, color);
        gizmos.circle(ring, 0.7, color);
        // A sword standing on its point.
        gizmos.line(start, start + Vec3::Y * 1.6, color);
        gizmos.line(start + Vec3::new(-0.3, 1.2, 0.0), start + Vec3::new(0.3, 1.2, 0.0), color);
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
        vec![&self.spawn_interval, &self.group_size, &self.most, &self.detour_limit]
    }

    fn own_fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> {
        vec![&mut self.spawn_interval, &mut self.group_size, &mut self.most, &mut self.detour_limit]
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

    fn rows(rows: &[(f32, &str)]) -> Vec<CreepWeapon> {
        rows.iter().map(|(weight, weapon)| CreepWeapon { weight: *weight, weapon: (*weapon).to_owned() }).collect()
    }

    /// Breaks if a row with no weight or no weapon reaches the dispatch, or a setting does not.
    #[test]
    fn the_dispatch_carries_the_settings_and_drops_empty_rows() {
        let mut creeps = Creeps::new(FeatureId::from_raw(7));
        creeps.team = Some(Team::Blue);
        creeps.group_size = crate::common::field::Field::of(&4);
        creeps.weapons = rows(&[(1.0, "pistol"), (0.0, "rocket_launcher"), (2.0, "")]);
        let dispatch = creeps.dispatch();
        assert_eq!((dispatch.path, dispatch.team, dispatch.group), (FeatureId::from_raw(7), Some(Team::Blue), 4));
        assert_eq!(dispatch.weapons, vec![(1.0, WeaponId::of("pistol"))]);
    }

    /// Breaks if a weapon is not chosen in proportion to its weight.
    #[test]
    fn a_weapon_is_chosen_by_its_share_of_the_total() {
        let mut creeps = Creeps::new(FeatureId::from_raw(1));
        creeps.weapons = rows(&[(1.0, "pistol"), (3.0, "shotgun")]);
        let dispatch = creeps.dispatch();
        assert_eq!(dispatch.weapon_for(0.0), Some(WeaponId::of("pistol")));
        assert_eq!(dispatch.weapon_for(0.24), Some(WeaponId::of("pistol")));
        assert_eq!(dispatch.weapon_for(0.26), Some(WeaponId::of("shotgun")));
        assert_eq!(dispatch.weapon_for(0.999), Some(WeaponId::of("shotgun")));
        assert_eq!(Creeps::new(FeatureId::from_raw(1)).dispatch().weapon_for(0.5), None);
    }

    /// Breaks if neutral or a team does not survive a save.
    #[test]
    fn the_team_survives_a_save() {
        for team in [None, Some(Team::Green)] {
            let mut creeps = Creeps::new(FeatureId::from_raw(3));
            creeps.team = team;
            let text = ron::to_string(&creeps).unwrap();
            let back: Creeps = ron::from_str(&text).unwrap();
            assert_eq!(back.team, team, "{text}");
        }
    }
}
