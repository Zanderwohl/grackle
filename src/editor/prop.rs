use bevy::prelude::*;
use bevy::platform::collections::HashMap;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::field::{AnyField, ValueField};
use crate::common::rotation::{euler_from_quat, quat_from_euler};
use crate::common::PointResolutionError;
use crate::editor::editable::{Feature, FeatureId, FeatureTrait, PointRef};
use crate::editor::mirror::Mirroring;
use crate::get;
use crate::prop::picker::prop_button;

/// Edge length of the stand-in box, in meters. Exactly half a meter so mappers can count them.
pub const PROP_SIZE: f32 = 0.5;

/// Marks the entity a [`Prop`] feature drives, so its mesh can be attached without the feature
/// reaching for `Assets`.
#[derive(Component, Debug)]
pub struct PropMarker;

/// The model a [`Prop`] names, empty for the stand-in cube. On the feature's
/// entity, where `crate::game::world_prop` reads it.
#[derive(Component, Debug, Clone, Default, PartialEq, Eq)]
pub struct PropModel(pub String);

/// The values a [`Prop`]'s parameters were given, as resolved in the map's scope. On the feature's
/// entity beside [`PropModel`].
#[derive(Component, Debug, Clone, Default, PartialEq)]
pub struct PropParameters(pub crate::prop::baked::Given);

/// A placed piece of map furniture. Its point is the center of the box, so rotating does not slide
/// it across the floor.
#[derive(Serialize, Deserialize)]
pub struct Prop {
    location: PointRef,
    /// Pitch, yaw and roll in radians, in axis order. See [`crate::common::rotation`].
    rotation: crate::common::field::Field<crate::common::field::RadiansXyz>,
    /// A prop under a pack's `props/`, by file stem. Empty draws the stand-in
    /// cube. Not checked here: a bad name draws nothing, as a weapon's does.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    model: String,
    /// Values for the model's parameters, by name, evaluated in the map's scope. A parameter with
    /// none plays its default.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    parameters: std::collections::BTreeMap<String, ValueField>,
    #[serde(skip)]
    resolved_location: Vec3,
    #[serde(skip)]
    entity: Option<Entity>,
}

#[typetag::serde(name = "prop")]
impl FeatureTrait for Prop {
    fn resources_named(&self) -> Vec<crate::common::resource::Named> {
        match self.model.is_empty() {
            true => Vec::new(),
            false => vec![crate::common::resource::Named::Prop(self.model.clone())],
        }
    }

    fn get_point(&self, _key: &str) -> Result<Vec3, PointResolutionError> {
        Ok(self.resolved_location)
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, features: &HashMap<FeatureId, Feature>, prior_feature_order: &[FeatureId], retarget_request: &mut Option<String>) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(get!("editor.features.prop.model"));
            let current = (!self.model.is_empty()).then_some(self.model.as_str());
            if let Some(pick) = prop_button(ui, current, &get!("editor.features.prop.stand_in")) {
                let pick = pick.unwrap_or_default();
                changed |= pick != self.model;
                self.model = pick;
            }
        });
        changed |= self.parameters_ui(ui);
        let label = get!("editor.features.prop.center");
        changed |= self.location.editor_ui(ui, &label, features, prior_feature_order, retarget_request);

        ui.separator();
        ui.label(get!("editor.features.prop.rotation"));
        changed |= crate::common::field_edit::rotation_edit(ui, &mut self.rotation);

        if changed {
            if let Ok(v) = self.location.resolve(features) {
                self.resolved_location = v;
            }
        }
        changed
    }

    fn type_name(&self) -> String {
        get!("editor.features.prop.title")
    }

    fn tool(&self) -> Option<crate::tool::Tools> { Some(crate::tool::Tools::Prop) }
    fn type_key(&self) -> &'static str { "prop" }

    /// The stub out of the front face tells a yaw of 0 from 180.
    fn debug_gizmos(&self, gizmos: &mut Gizmos) {
        let rotation = quat_from_euler(self.rotation.get().0);
        let teal = Color::srgb_u8(90, 220, 200);

        let center = self.box_center();
        gizmos.cube(
            Transform::from_translation(center)
                .with_rotation(rotation)
                .with_scale(Vec3::splat(PROP_SIZE)),
            teal,
        );

        let front = rotation * Vec3::NEG_Z;
        gizmos.arrow(center, center + front * PROP_SIZE, teal);

        self.location.debug_gizmos(self.resolved_location, gizmos);
    }

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
    }

    fn apply_to_entity(&mut self, commands: &mut Commands, entity: Entity) {
        commands.entity(entity).insert((
            Transform::from_translation(self.resolved_location)
                .with_rotation(quat_from_euler(self.rotation.get().0)),
            PropMarker,
            PropModel(self.model.clone()),
            PropParameters(crate::prop::baked::Given::new(self.given())),
        ));
    }

    fn resolve_references(&mut self, features: &HashMap<FeatureId, Feature>) {
        if let Ok(v) = self.location.resolve(features) {
            self.resolved_location = v;
        }
    }

    fn parent_ids(&self) -> Vec<FeatureId> {
        self.location.referenced_features()
    }

    fn available_point_keys(&self) -> Vec<(String, String)> {
        vec![("".into(), get!("editor.features.prop.center"))]
    }

    fn reference_points_for_ray(&self, _ray: &Ray3d) -> Vec<(String, Vec3)> {
        vec![("".into(), self.resolved_location)]
    }

    /// The placeholder cube [`crate::tool::prop`] puts on the entity, or one
    /// the same size standing where a model does.
    fn pick_boxes(&self) -> Vec<crate::common::ray::PickBox> {
        vec![crate::common::ray::PickBox {
            center: self.box_center(),
            rotation: quat_from_euler(self.rotation.get().0),
            half_extents: Vec3::splat(PROP_SIZE * 0.5),
        }]
    }

    fn rotation_axes(&self) -> Vec<u8> { vec![0, 1, 2] }

    fn euler_angles(&self) -> Vec3 { self.rotation.get().0 }

    fn set_euler_angle(&mut self, axis: u8, radians: f32) -> bool {
        if axis > 2 {
            return false;
        }
        let mut rotation = self.rotation.get().0;
        rotation[axis as usize] = radians;
        self.rotation = crate::common::field::Field::of(&crate::common::field::RadiansXyz(rotation));
        true
    }

    fn point_refs(&self) -> Vec<&PointRef> {
        vec![&self.location]
    }

    fn own_fields(&self) -> Vec<&dyn crate::common::field::AnyField> {
        let parameters = self.parameters.values().map(|field| field as &dyn AnyField);
        std::iter::once(&self.rotation as &dyn AnyField).chain(parameters).collect()
    }

    fn own_fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> {
        let parameters = self.parameters.values_mut().map(|field| field as &mut dyn AnyField);
        std::iter::once(&mut self.rotation as &mut dyn AnyField).chain(parameters).collect()
    }

    fn point_refs_mut(&mut self) -> Vec<&mut PointRef> {
        vec![&mut self.location]
    }

    fn get_point_ref(&self, _key: &str) -> Option<&PointRef> {
        Some(&self.location)
    }

    fn get_point_ref_mut(&mut self, _key: &str) -> Option<&mut PointRef> {
        Some(&mut self.location)
    }

    fn drag_handle(&mut self, _is_max: bool, axis: u8, new_world_value: f32) -> bool {
        let axis_ref = match axis {
            0 => &mut self.location.x,
            1 => &mut self.location.y,
            2 => &mut self.location.z,
            _ => return false,
        };
        let base = self.location.resolved_reference.map(|b| match axis {
            0 => b.x, 1 => b.y, _ => b.z,
        });
        axis_ref.set_world(new_world_value, base);
        match axis {
            0 => self.resolved_location.x = new_world_value,
            1 => self.resolved_location.y = new_world_value,
            _ => self.resolved_location.z = new_world_value,
        }
        true
    }

    /// Turned, never reflected: a mirrored rifle is the same rifle facing the other way.
    fn mirror(&mut self, mirroring: &Mirroring) -> bool {
        self.resolved_location = mirroring.point(self.resolved_location);
        self.rotation = crate::common::field::Field::of(&crate::common::field::RadiansXyz(euler_from_quat(mirroring.rotation(quat_from_euler(self.rotation.get().0)))));
        self.location.resolved_reference = None;
        true
    }
}

impl Prop {
    /// A row per parameter of the model: empty plays the default, which is shown as the hint. A
    /// value for a name the model no longer has is kept, so switching models back loses nothing.
    fn parameters_ui(&mut self, ui: &mut egui::Ui) -> bool {
        // Not read yet: every value would be marked as naming no parameter.
        let Some(infos) = crate::prop::picker::parameters_of(ui.ctx(), &self.model) else { return false };
        if infos.is_empty() && self.parameters.is_empty() {
            return false;
        }
        use crate::common::field_edit::{number_box, number_text, Edit, Look};
        let mut changed = false;
        ui.label(get!("editor.features.prop.parameters"));
        let ids = ui.id().with("prop_parameters");
        egui::Grid::new(ids).num_columns(3).show(ui, |ui| {
            for info in &infos {
                ui.label(egui::RichText::new(&info.name).monospace());
                // A plain number drags; a default is shown weak until the placement gives a value.
                let (text, number, weak, value) = match self.parameters.get(&info.name) {
                    Some(field) => (field.source().to_owned(), field.source().trim().parse::<f64>().ok(), false, field.value().cloned()),
                    None => {
                        let number = match info.value {
                            Some(birdbrain::Value::Number(number)) => Some(number),
                            _ => None,
                        };
                        let text = number.map_or_else(|| info.default.clone(), number_text);
                        (text, number, true, info.value.clone())
                    }
                };
                match number_box(ui, ids.with(&info.name), &text, number, false, &Look::default(), weak) {
                    None => {}
                    Some(Edit::Dragged(shown)) => {
                        self.parameters.entry(info.name.clone()).or_default().set_source(number_text(shown));
                        changed = true;
                    }
                    Some(Edit::Typed(typed)) => {
                        match typed.trim().is_empty() {
                            true => {
                                self.parameters.remove(&info.name);
                            }
                            false => self.parameters.entry(info.name.clone()).or_default().set_source(typed.trim()),
                        }
                        changed = true;
                    }
                }
                match value.filter(|_| number.is_none()) {
                    Some(value) => ui.label(egui::RichText::new(crate::common::expression::show(&value)).monospace().weak()),
                    None => ui.label(""),
                };
                ui.end_row();
                let given = self.parameters.get(&info.name).and_then(ValueField::value);
                if let (Some(given), Some(default)) = (given, &info.value)
                    && given.ty() != default.ty()
                {
                    let expected = crate::common::expression::type_name(default.ty());
                    ui.label("");
                    ui.colored_label(crate::editor::editable::BROKEN, get!("editor.features.prop.wrong_type", "expected", expected));
                    ui.end_row();
                }
            }
        });
        let unknown: Vec<String> = self.parameters.keys().filter(|name| !infos.iter().any(|info| &info.name == *name)).cloned().collect();
        for name in unknown {
            ui.horizontal(|ui| {
                let text = get!("editor.features.prop.not_a_parameter", "model", self.model.clone(), "name", name.clone());
                ui.colored_label(crate::editor::editable::BROKEN, text);
                if ui.small_button("−").clicked() {
                    self.parameters.remove(&name);
                    changed = true;
                }
            });
        }
        changed
    }

    pub fn new(x: f32, y: f32, z: f32) -> Self {
        Self {
            location: PointRef::absolute(x, y, z),
            rotation: crate::common::field::Field::of(&crate::common::field::RadiansXyz(Vec3::ZERO)),
            model: String::new(),
            parameters: Default::default(),
            resolved_location: Vec3::new(x, y, z),
            entity: None,
        }
    }

    pub fn from_point_ref(location: PointRef) -> Self {
        Self {
            location,
            rotation: crate::common::field::Field::of(&crate::common::field::RadiansXyz(Vec3::ZERO)),
            model: String::new(),
            parameters: Default::default(),
            resolved_location: Vec3::ZERO,
            entity: None,
        }
    }

    pub fn with_rotation(mut self, rotation: Vec3) -> Self {
        self.rotation = crate::common::field::Field::of(&crate::common::field::RadiansXyz(rotation));
        self
    }

    /// The stand-in cube is centered on the point; a model stands on it, so its
    /// box is lifted to sit on the floor the model does.
    fn box_center(&self) -> Vec3 {
        match self.model.is_empty() {
            true => self.resolved_location,
            false => {
                self.resolved_location
                    + quat_from_euler(self.rotation.get().0) * Vec3::Y * (PROP_SIZE * 0.5)
            }
        }
    }

    pub fn with_parameter(mut self, name: impl Into<String>, source: impl Into<String>) -> Self {
        self.parameters.insert(name.into(), ValueField::new(source));
        self
    }

    /// The values given, as resolved in the map's scope; a parameter given none is left out.
    pub fn given(&self) -> std::collections::BTreeMap<String, birdbrain::Value> {
        self.parameters.iter().filter_map(|(name, field)| Some((name.clone(), field.value()?.clone()))).collect()
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Pitch, yaw and roll in radians, in axis order.
    pub fn rotation(&self) -> Vec3 {
        self.rotation.get().0
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    /// Props are invisible without [`PropMarker`], which only this inserts.
    #[test]
    fn applying_a_prop_marks_and_turns_its_entity() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();

        world
            .run_system_once(move |mut commands: Commands| {
                Prop::new(1.0, 2.0, 3.0)
                    .with_rotation(Vec3::new(0.0, std::f32::consts::FRAC_PI_2, 0.0))
                    .apply_to_entity(&mut commands, entity);
            })
            .unwrap();

        assert!(world.get::<PropMarker>(entity).is_some(), "no mesh will ever be attached");
        let transform = world.get::<Transform>(entity).unwrap();
        assert_eq!(transform.translation, Vec3::new(1.0, 2.0, 3.0));
        assert!(
            transform
                .rotation
                .abs_diff_eq(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), 1e-5),
            "the prop's yaw never reached the entity"
        );
    }

}
