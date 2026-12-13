//! A material with its parameters set once, which the features below it pick by this feature's name.
//! See "Materials as features" in documentation/surfaces.md.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::map_materials::MapMaterials;
use crate::common::material_ref::MaterialRef;
use crate::common::resource::Named;
use crate::common::PointResolutionError;
use crate::editor::editable::{Feature, FeatureId, FeatureTrait, PickedBy};
use crate::get;
use crate::material::picker::material_button;

/// `material` is always a pack's material, never another definition, so one that shadows a pack's
/// material can be based on it.
#[derive(Serialize, Deserialize, Default)]
pub struct MapMaterial {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    material: Option<MaterialRef>,
    #[serde(skip)]
    entity: Option<Entity>,
}

impl MapMaterial {
    pub fn of(material: impl Into<MaterialRef>) -> Self {
        Self { material: Some(material.into()), entity: None }
    }
}

/// What the Material features among `order` define.
pub fn defined_by(features: &HashMap<FeatureId, Feature>, order: &[FeatureId]) -> MapMaterials {
    let mut defined = MapMaterials::default();
    for feature in order.iter().filter_map(|id| features.get(id)) {
        if let Some(material) = feature.object().defines_material() {
            defined.define(feature.name(), material.clone());
        }
    }
    defined
}

#[typetag::serde(name = "material")]
impl FeatureTrait for MapMaterial {
    fn get_point(&self, _key: &str) -> Result<Vec3, PointResolutionError> {
        Err(PointResolutionError::NoSuchPoint)
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, _: &HashMap<FeatureId, Feature>, _: &[FeatureId], _: &mut Option<String>) -> bool {
        material_button(ui, &mut self.material, false, &MapMaterials::default())
    }

    fn type_name(&self) -> String {
        get!("editor.features.material.title")
    }

    fn type_key(&self) -> &'static str {
        "material"
    }

    fn tool(&self) -> Option<crate::tool::Tools> {
        Some(crate::tool::Tools::Material)
    }

    fn picked_by(&self) -> PickedBy {
        PickedBy::Nothing
    }

    fn debug_gizmos(&self, _: &mut Gizmos) {}

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
    }

    fn apply_to_entity(&mut self, _: &mut Commands, _: Entity) {}

    fn resolve_references(&mut self, _: &HashMap<FeatureId, Feature>) {}

    fn available_point_keys(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn reference_points_for_ray(&self, _: &Ray3d) -> Vec<(String, Vec3)> {
        Vec::new()
    }

    fn defines_material(&self) -> Option<&Option<MaterialRef>> {
        Some(&self.material)
    }

    fn resources_named(&self) -> Vec<Named> {
        self.material.iter().map(|material| Named::Material(material.name.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::material_ref::ParamSetting;
    use crate::common::palette::Palette;
    use crate::common::team::Side;
    use crate::editor::editable::{FeatureTimeline, PointRef};
    use crate::editor::editor_room::EditorRoom;
    use crate::editor::footprint_room::FootprintRoom;
    use crate::editor::map_metadata::MapMetadata;
    use crate::editor::mirror::{Mirror, MirrorCopy, Symmetry};
    use crate::tool::room::{Room, RoomSlot, RoomSurfaces};

    fn bright(name: &str, brightness: f32) -> MaterialRef {
        MaterialRef::named(name).with("brightness", ParamSetting::Number(brightness))
    }

    fn a_room(walls: impl Into<MaterialRef>) -> Box<EditorRoom> {
        let room = EditorRoom::from_min_and_size(PointRef::absolute(1.0, 0.0, 1.0), Vec3::splat(3.0));
        Box::new(room.with_surfaces(RoomSurfaces { walls: Some(walls.into()), ..default() }))
    }

    fn app(timeline: FeatureTimeline) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).insert_resource(timeline).add_systems(Update, FeatureTimeline::sync_entities);
        app.update();
        app
    }

    fn timeline(app: &mut App) -> Mut<'_, FeatureTimeline> {
        app.world_mut().resource_mut::<FeatureTimeline>()
    }

    fn walls_on(app: &App, entity: Entity) -> Option<MaterialRef> {
        let surfaces = app.world().get::<RoomSurfaces>(entity).unwrap();
        Palette::default().paint(surfaces, RoomSlot::Walls, app.world().get::<Side>(entity).copied()).cloned()
    }

    fn walls(app: &App, room: FeatureId) -> Option<MaterialRef> {
        walls_on(app, app.world().resource::<FeatureTimeline>().get_feature(&room).unwrap().object().entity().unwrap())
    }

    fn redefine(app: &mut App, id: FeatureId, material: MaterialRef) {
        let mut timeline = timeline(app);
        let feature = timeline.features_mut().get_mut(&id).unwrap();
        let entity = feature.object().entity();
        let mut value = serde_json::to_value(&*feature).unwrap();
        value["object"]["material"]["material"] = serde_json::to_value(material).unwrap();
        *feature = serde_json::from_value(value).unwrap();
        feature.object_mut().set_entity(entity);
    }

    #[test]
    fn a_definition_shadows_a_material_for_the_features_below_it_only() {
        let mut map = FeatureTimeline::default();
        let above = map.apply_feature(a_room("brick"));
        let definition = map.apply_feature(Box::new(MapMaterial::of(bright("brick", 0.5))));
        let below = map.apply_feature(a_room(bright("brick", 2.0)));
        assert!(map.rename(definition, "brick"));
        let mut app = app(map);
        assert_eq!(walls(&app, above), Some("brick".into()));
        assert_eq!(walls(&app, below), Some(bright("brick", 0.5)), "its own values do not count");

        assert!(timeline(&mut app).move_to(definition, 0));
        app.update();
        assert_eq!(walls(&app, above), Some(bright("brick", 0.5)));

        timeline(&mut app).delete_feature(definition);
        app.update();
        assert_eq!(walls(&app, above), Some("brick".into()));
    }

    /// Breaks if an edit does not reach a Mirror's copy, or rebuilds the room rather than repaints it.
    #[test]
    fn an_edit_repaints_every_consumer_and_copy_in_place() {
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of("brick")));
        let name = map.get_feature(&definition).unwrap().name().to_owned();
        let room = map.apply_feature(a_room(name));
        map.apply_feature(Box::new(
            Mirror::new(PointRef::absolute(0.0, 0.0, 0.0)).with_symmetry(Symmetry::MirrorX).with_sources(vec![room]),
        ));
        let mut app = app(map);
        let mut rooms = app.world_mut().query_filtered::<(Entity, Has<MirrorCopy>), With<Room>>();
        let before: Vec<_> = rooms.iter(app.world()).collect();
        assert_eq!(before.len(), 2);

        redefine(&mut app, definition, bright("brick", 0.5));
        app.update();
        assert_eq!(rooms.iter(app.world()).collect::<Vec<_>>(), before);
        for (entity, _) in before.iter().copied() {
            assert_eq!(walls_on(&app, entity), Some(bright("brick", 0.5)));
        }

        let mut metadata = MapMetadata::default();
        timeline(&mut app).checkpoint(&metadata);
        redefine(&mut app, definition, bright("brick", 1.5));
        app.update();
        timeline(&mut app).undo(&mut metadata);
        app.update();
        assert_eq!(rooms.iter(app.world()).collect::<Vec<_>>(), before, "an undo rebuilt the rooms");
        assert_eq!(walls(&app, room), Some(bright("brick", 0.5)));
    }

    #[test]
    fn a_rename_carries_into_what_is_painted_with_it() {
        let mut map = FeatureTimeline::default();
        let above = map.apply_feature(a_room("cliff"));
        let definition = map.apply_feature(Box::new(MapMaterial::of(bright("brick", 0.5))));
        assert!(map.rename(definition, "cliff"));
        let below = map.apply_feature(a_room("cliff"));
        assert!(map.rename(definition, "bluff"));
        let app = app(map);
        assert_eq!(walls(&app, above), Some("cliff".into()), "it never read the definition");
        assert_eq!(walls(&app, below), Some(bright("brick", 0.5)));
    }

    /// Breaks if a feature painted with a role is not tied to what defines the role's material.
    #[test]
    fn a_definition_stays_above_what_a_role_paints_with_it() {
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of("brick")));
        assert!(map.rename(definition, "painted_brick_orange"));
        let room = map.apply_feature(a_room(crate::common::palette::TEAM_BRICK));
        assert_eq!(map.dependants(definition), [room]);
        assert!(!map.move_to(definition, 1));
        assert_eq!(walls(&app(map), room), Some("brick".into()));
    }

    #[test]
    fn a_palette_edit_hands_out_again() {
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of(bright("brick", 0.5))));
        assert!(map.rename(definition, "cliff"));
        let room = map.apply_feature(a_room("trim"));
        let mut app = app(map);
        let mut palette = Palette::default();
        palette.roles.insert("trim".into(), crate::common::palette::RolePaint { unsided: Some("cliff".into()), ..default() });
        app.insert_resource(palette.clone());
        app.update();
        let entity = timeline(&mut app).get_feature(&room).unwrap().object().entity().unwrap();
        let surfaces = app.world().get::<RoomSurfaces>(entity).unwrap();
        assert_eq!(palette.paint(surfaces, RoomSlot::Walls, None), Some(&bright("brick", 0.5)));
    }

    #[test]
    fn a_rename_reaches_the_materials_a_trigger_keeps() {
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of("brick")));
        assert!(map.rename(definition, "cliff"));
        let room = map.apply_feature(a_room("cliff"));
        assert!(map.transmogrify(room, &crate::tool::Tools::Trigger));
        assert!(map.rename(definition, "bluff"));
        assert!(map.transmogrify(room, &crate::tool::Tools::Room));
        assert_eq!(walls(&app(map), room), Some("brick".into()));
    }

    /// Breaks if an edit marks a room that does not use the definition, or any volume, as changed.
    #[test]
    fn an_edit_touches_only_what_uses_it() {
        #[derive(Resource, Default)]
        struct Seen(usize, usize);
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of("brick")));
        assert!(map.rename(definition, "cliff"));
        map.apply_feature(a_room("cliff"));
        map.apply_feature(a_room("concrete"));
        let mut plan = FootprintRoom::new(PointRef::absolute(10.0, 0.0, 10.0), 3.0)
            .with_surfaces(RoomSurfaces { walls: Some("cliff".into()), ..default() });
        let corners = [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)].map(|(x, z)| plan.add_local_corner(Vec2::new(x, z)));
        for side in 0..4 {
            plan.add_line(corners[side], corners[(side + 1) % 4]);
        }
        plan.resolve_references(&HashMap::default());
        assert!(plan.name_region_at(Vec2::new(12.0, 12.0)));
        map.apply_feature(Box::new(plan));
        let mut app = app(map);
        assert_eq!(app.world_mut().query::<&Room>().iter(app.world()).count(), 3);
        app.init_resource::<Seen>().add_systems(
            PostUpdate,
            |rooms: Query<(), Changed<Room>>, surfaces: Query<(), Changed<RoomSurfaces>>, mut seen: ResMut<Seen>| {
                *seen = Seen(rooms.iter().count(), surfaces.iter().count());
            },
        );
        app.update();
        redefine(&mut app, definition, bright("brick", 0.5));
        app.update();
        let seen = app.world().resource::<Seen>();
        assert_eq!((seen.0, seen.1), (0, 2));
    }

    #[test]
    fn a_definition_stays_above_what_is_painted_with_it() {
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of("brick")));
        let name = map.get_feature(&definition).unwrap().name().to_owned();
        let room = map.apply_feature(a_room(name));
        assert_eq!(map.dependants(definition), [room]);
        assert!(!map.move_to(definition, 1));
        assert!(!map.move_to(room, 0));
    }

    /// Breaks if a client is asked to fetch a file named for a Material feature, or is not sent the
    /// material behind it.
    #[test]
    fn a_map_names_the_material_behind_a_definition() {
        let mut map = FeatureTimeline::default();
        let definition = map.apply_feature(Box::new(MapMaterial::of("brick")));
        let name = map.get_feature(&definition).unwrap().name().to_owned();
        map.apply_feature(a_room(name.as_str()));
        map.apply_feature(Box::new(crate::editor::block::EditorBlock::from_room(*a_room("concrete"))));
        let named = crate::editor::save::resources_named_by(&map, &MapMetadata::default()).named;
        assert!(named.contains(&Named::Material("brick".into())));
        assert!(named.contains(&Named::Material("concrete".into())), "a block's material");
        assert!(!named.contains(&Named::Material(name)));
    }

    #[test]
    fn what_is_handed_out_is_not_saved() {
        let mut map = FeatureTimeline::default();
        map.apply_feature(Box::new(MapMaterial::of(bright("brick", 0.5))));
        map.apply_feature(a_room("brick"));
        let before = map.content_hash();
        let app = app(map);
        assert_eq!(app.world().resource::<FeatureTimeline>().content_hash(), before);
    }
}
