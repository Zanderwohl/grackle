//! Reading and writing a map blueprint: pretty RON of the metadata, the next id, and every feature
//! in order, through the features' own serde (the same serde
//! [`map_sync`](crate::common::map_sync) sends).
//!
//! RON because it writes an `f32` as its shortest decimal and has `None`/`Some`. `typetag` names
//! each feature type, so a new one needs nothing here. No version and no migration chain.

use std::path::{Path, PathBuf};

use bevy::platform::collections::HashMap;
use serde::{Deserialize, Serialize};

use crate::common::mode::GameMode;
use crate::common::movement_rules::MovementRules;
use crate::common::sky::{Brightness, SkyTime, SunPosition};
use crate::common::palette::Palette;
use crate::constants::{BLUEPRINTS_DIR, MAP_BACKUP_EXTENSION, MAP_BLUEPRINT_EXTENSION};
use crate::editor::editable::{Feature, FeatureId, FeatureTimeline};
use crate::editor::map_metadata::{PostcardChoice, POSTCARD_SLOTS};
use crate::editor::map_metadata::MapMetadata;

pub struct LoadedBlueprint {
    pub timeline: FeatureTimeline,
    pub metadata: MapMetadata,
    /// What it was saved against; see [`Required`].
    pub requires: Vec<Required>,
}

/// A file a map needed when it was saved, by path and the hash of its bytes then: the map's lock.
/// A map in a kept pack, or sent by a server, resolves its files by it; a map in a pack somebody
/// authors resolves by name and is only told what changed. See documentation/resource-streaming.md.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Required {
    pub path: String,
    /// BLAKE3, hex.
    pub hash: String,
    pub size: u64,
}

impl Required {
    pub fn of(entry: &crate::common::resource::ManifestEntry) -> Self {
        Self { path: entry.key.path.to_string(), hash: entry.key.hash.to_string(), size: entry.size }
    }

    /// `None` for a path or hash that does not read, as from a hand-edited file.
    pub fn entry(&self) -> Option<crate::common::resource::ManifestEntry> {
        use crate::common::resource::{ContentHash, LogicalPath, ManifestEntry, ResourceKey};
        let path = LogicalPath::new(&self.path).ok()?;
        let mut hash = [0u8; 32];
        if self.hash.len() != 64 {
            return None;
        }
        for (at, byte) in hash.iter_mut().enumerate() {
            *byte = u8::from_str_radix(self.hash.get(at * 2..at * 2 + 2)?, 16).ok()?;
        }
        Some(ManifestEntry { key: ResourceKey { path, hash: ContentHash(hash) }, size: self.size, pack: String::new(), authors: Vec::new() })
    }
}

pub fn map_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{}.{}", name, MAP_BLUEPRINT_EXTENSION))
}

/// The metadata as written to a blueprint and sent to clients. Not `MapMetadata` itself, which
/// carries the panel's text buffers.
///
/// Fields added after the first are `default`, so a map saved before them still opens.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename = "Metadata")]
pub struct SavedMetadata {
    #[serde(default)]
    display_name: Option<String>,
    authors: Vec<String>,
    /// [`GameMode::prefix`], the same short name a map file is prefixed with.
    game_mode: String,
    #[serde(default)]
    movement: MovementRules,
    /// Always written: the settings cross the wire with postcard, which cannot read a field left
    /// out.
    #[serde(default)]
    palette: Palette,
    #[serde(default)]
    sky: SkyTime,
    #[serde(default)]
    fog_distance: u32,
    #[serde(default)]
    sun: SunPosition,
    #[serde(default)]
    brightness: Brightness,
    #[serde(default)]
    music: Vec<String>,
    #[serde(default)]
    postcards: [Option<PostcardChoice>; POSTCARD_SLOTS],
}

impl SavedMetadata {
    pub fn of(metadata: &MapMetadata) -> Self {
        Self {
            display_name: metadata.display_name.clone(),
            authors: metadata.authors.clone(),
            game_mode: metadata.game_mode.prefix().to_owned(),
            movement: metadata.movement,
            palette: metadata.palette.clone(),
            sky: metadata.sky,
            fog_distance: metadata.fog_distance,
            sun: metadata.sun,
            brightness: metadata.brightness,
            music: metadata.music.clone(),
            postcards: metadata.postcards,
        }
    }

    /// Only what can change a picture of the map: no name, authors, music or postcard choices,
    /// so choosing a postcard does not make every postcard stale.
    pub fn pictured(&self) -> Self {
        Self { display_name: None, authors: Vec::new(), music: Vec::new(), postcards: [None; POSTCARD_SLOTS], ..self.clone() }
    }

    /// `*self == SavedMetadata::of(metadata)`, without cloning the metadata.
    pub fn matches(&self, metadata: &MapMetadata) -> bool {
        // Destructured so a new field cannot be left out of the comparison.
        let SavedMetadata { display_name, authors, game_mode, movement, palette, sky, fog_distance, sun, brightness, music, postcards } = self;
        *display_name == metadata.display_name
            && *authors == metadata.authors
            && game_mode == metadata.game_mode.prefix()
            && *movement == metadata.movement
            && *palette == metadata.palette
            && *sky == metadata.sky
            && *fog_distance == metadata.fog_distance
            && *sun == metadata.sun
            && *brightness == metadata.brightness
            && *music == metadata.music
            && *postcards == metadata.postcards
    }

    pub fn into_metadata(self) -> MapMetadata {
        let mut metadata = MapMetadata::default();
        metadata.display_name = self.display_name.filter(|name| !name.trim().is_empty());
        if !self.authors.is_empty() {
            metadata.authors = self.authors;
        }
        metadata.game_mode = GameMode::try_from(self.game_mode.as_str()).unwrap_or(GameMode::Arena);
        metadata.movement = self.movement;
        metadata.palette = self.palette;
        metadata.sky = self.sky;
        metadata.fog_distance = self.fog_distance;
        metadata.sun = self.sun;
        metadata.brightness = self.brightness;
        metadata.music = self.music;
        metadata.postcards = self.postcards;
        metadata.normalize_authors_ui_text();
        metadata
    }
}

/// Named `Blueprint` in both directions, since RON writes struct names.
#[derive(Serialize)]
#[serde(rename = "Blueprint")]
struct BlueprintOut<'a> {
    metadata: SavedMetadata,
    next_id: u64,
    features: Vec<&'a Feature>,
    #[serde(skip_serializing_if = "<[Required]>::is_empty")]
    requires: &'a [Required],
}

#[derive(Deserialize)]
#[serde(rename = "Blueprint")]
struct BlueprintIn {
    metadata: SavedMetadata,
    next_id: u64,
    features: Vec<Feature>,
    #[serde(default)]
    requires: Vec<Required>,
}

/// With no lock: the live map and a round's map, which are not files a pack holds.
pub fn to_text(features: &FeatureTimeline, metadata: &MapMetadata) -> Result<String, String> {
    to_text_locked(features, metadata, &[])
}

pub fn to_text_locked(features: &FeatureTimeline, metadata: &MapMetadata, requires: &[Required]) -> Result<String, String> {
    let config = ron::ser::PrettyConfig::new().struct_names(true);
    ron::ser::to_string_pretty(&blueprint_out(features, metadata, requires), config).map_err(|e| e.to_string())
}

/// The same blueprint without indentation, newlines or struct names, about a third smaller, for
/// the wire; [`parse`] reads either.
pub fn to_wire_text(features: &FeatureTimeline, metadata: &MapMetadata) -> Result<String, String> {
    ron::ser::to_string(&blueprint_out(features, metadata, &[])).map_err(|e| e.to_string())
}

fn blueprint_out<'a>(features: &'a FeatureTimeline, metadata: &MapMetadata, requires: &'a [Required]) -> BlueprintOut<'a> {
    BlueprintOut {
        requires,
        metadata: SavedMetadata::of(metadata),
        next_id: features.id_counter(),
        features: features
            .feature_order()
            .iter()
            .filter_map(|id| features.get_feature(id))
            .collect(),
    }
}

pub fn parse(text: &str) -> Result<LoadedBlueprint, String> {
    let blueprint: BlueprintIn = ron::from_str(text).map_err(|e| e.to_string())?;

    let order: Vec<FeatureId> = blueprint.features.iter().map(Feature::id).collect();
    let features: HashMap<FeatureId, Feature> =
        blueprint.features.into_iter().map(|feature| (feature.id(), feature)).collect();
    let mut timeline = FeatureTimeline::from_parts(features, order, blueprint.next_id);

    // Resolved positions are not on disk.
    timeline.resolve_all();

    Ok(LoadedBlueprint { timeline, metadata: blueprint.metadata.into_metadata(), requires: blueprint.requires })
}

/// What a blueprint needs besides itself: what its features name, every material a role they name
/// paints with, the default material of each slot, and its music. For
/// [`crate::common::resource`].
pub fn resources_named_in(text: &str) -> Result<crate::common::resource::Described, String> {
    let loaded = parse(text)?;
    Ok(resources_named_by(&loaded.timeline, &loaded.metadata))
}

/// [`resources_named_in`] for a map in memory.
pub fn resources_named_by(timeline: &FeatureTimeline, metadata: &MapMetadata) -> crate::common::resource::Described {
    use crate::common::resource::Named;
    use crate::tool::room::RoomSlot;

    let palette = &metadata.palette;
    let mut named = Vec::new();
    let mut defined = std::collections::HashSet::new();
    for id in timeline.feature_order() {
        let Some(feature) = timeline.get_feature(id) else { continue };
        named.extend(feature.object().resources_named());
        if feature.object().defines_material().is_some() {
            defined.insert(feature.name());
        }
        // A Material feature lists its own.
        for paint in feature.object().painted().into_iter().filter(|paint| !defined.contains(paint.name.as_str())) {
            match palette.materials_of_role(&paint.name) {
                Some(materials) => named.extend(materials.into_iter().map(|material| Named::Material(material.to_owned()))),
                None => named.push(Named::Material(paint.name.clone())),
            }
        }
    }
    named.extend(RoomSlot::ALL.map(|slot| Named::Material(crate::material::library::default_material(slot).to_owned())));
    named.extend(metadata.music.iter().cloned().map(Named::Music));
    named.sort();
    named.dedup();
    crate::common::resource::Described { named, authors: metadata.authors.clone() }
}

/// The files `text`, a map about to be saved at `path`, needs as the local packs hold them now.
/// Saving is native and authoring-only, so the local packs are read directly rather than through
/// the `Assets` resource.
pub fn lock_for(path: &Path, text: &str) -> Vec<Required> {
    use crate::common::resource::{closure, LogicalPath, ResourceKind};
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("untitled");
    let map = LogicalPath::new(&format!("{BLUEPRINTS_DIR}/{stem}.{MAP_BLUEPRINT_EXTENSION}"))
        .or_else(|_| LogicalPath::new(&format!("{BLUEPRINTS_DIR}/untitled.{MAP_BLUEPRINT_EXTENSION}")))
        .expect("a valid path");
    let given = std::collections::BTreeMap::from([(map.clone(), (text.as_bytes().to_vec(), String::new()))]);
    let assets = crate::common::assets::Assets::default();
    let found = closure::closure(&assets, &crate::common::assets::default_packs(), &given, closure::match_roots(map));
    found
        .manifest
        .entries
        .iter()
        .filter(|entry| entry.key.kind() != ResourceKind::Blueprint && !entry.key.kind().is_generated())
        .map(Required::of)
        .collect()
}

/// Every error names `path`. Writes the map's lock ([`lock_for`]).
pub fn save(path: &Path, features: &FeatureTimeline, metadata: &MapMetadata) -> Result<(), String> {
    let unlocked = to_text(features, metadata).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = to_text_locked(features, metadata, &lock_for(path, &unlocked)).map_err(|e| format!("{}: {e}", path.display()))?;

    let backup_path =
        path.with_extension(format!("{}.{}", MAP_BLUEPRINT_EXTENSION, MAP_BACKUP_EXTENSION));
    let had_existing = path.exists();
    if had_existing {
        std::fs::copy(path, &backup_path).map_err(|e| format!("{}: could not make the backup {}: {e}", path.display(), backup_path.display()))?;
    }

    let mut result = std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()));

    if let Err(why) = &mut result
        && had_existing
    {
        match std::fs::copy(&backup_path, path) {
            Ok(_) => why.push_str("; the file as it was before is restored"),
            Err(e) => why.push_str(&format!("; restoring it from {} failed too: {e}", backup_path.display())),
        }
    }
    if had_existing && result.is_ok() {
        let _ = std::fs::remove_file(&backup_path);
    }
    result
}

pub fn load(path: &Path) -> Result<LoadedBlueprint, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::Vec3;

    use crate::common::movement_rules::SprintPolicy;
    use crate::common::skeleton::AnimationState;
    use crate::common::team::Team;
    use crate::editor::animation_display::AnimationDisplay;
    use crate::editor::animation_grid::{AnimationGrid, RosterTeam};
    use crate::editor::editable::PointRef;
    use crate::editor::editor_room::EditorRoom;
    use crate::editor::editable::FeatureTrait;
    use crate::editor::footprint_room::FootprintRoom;
    use crate::editor::global_point::GlobalPoint;
    use crate::editor::grackle_point_light::GracklePointLight;
    use crate::editor::mirror::{Mirror, Symmetry};
    use crate::editor::prop::Prop;
    use crate::editor::spawn_point::SpawnPoint;
    use crate::editor::weapon_pickup::WeaponPickup;
    use crate::editor::spectator_camera::{SpectatorCamera, Viewers};
    use crate::editor::decal::EditorDecal;
    use crate::editor::trigger::EditorTrigger;
    use crate::editor::block::EditorBlock;
    use crate::common::trigger::TriggerEffect;
    use crate::tool::room::Room;

    /// JSON only because `serde_json::Value` is a comparable tree. Compared as values so a field
    /// nobody thought to check still has to survive.
    fn as_values(timeline: &FeatureTimeline) -> Vec<serde_json::Value> {
        timeline
            .feature_order()
            .iter()
            .filter_map(|id| timeline.get_feature(id))
            .map(|feature| serde_json::to_value(feature).unwrap())
            .collect()
    }

    /// One of every feature type, each with a non-default field. A new feature type joins here.
    fn one_of_every_feature() -> FeatureTimeline {
        let mut timeline = FeatureTimeline::default();
        timeline.apply_feature(Box::new(
            crate::editor::variables::Variables::default().with_row("story", "4").with_row("corner", "(1, story, 2)"),
        ));
        timeline.apply_feature(Box::new(crate::editor::map_material::MapMaterial::of(
            crate::common::material_ref::MaterialRef::named("concrete").with("tint", crate::common::material_ref::ParamSetting::Number(0.5)),
        )));
        let min = timeline.apply_feature(Box::new(GlobalPoint::new(-2.0, 0.0, -2.0)));
        let max = timeline.apply_feature(Box::new(GlobalPoint::new(2.0, 3.0, 2.0)));
        let surfaces = crate::tool::room::RoomSurfaces {
            walls: Some("concrete".into()),
            ..Default::default()
        };
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(timeline.point(min, "", Vec3::ZERO), timeline.point(max, "", Vec3::ZERO)).with_surfaces(surfaces)));
        timeline.rename(room, "Main hall");
        timeline.apply_feature(Box::new(EditorRoom::from_min_and_size(
            timeline.point(max, "", Vec3::new(1.0, 0.0, 1.0)),
            Vec3::new(4.0, 3.0, 5.0),
        )));
        let mut light = GracklePointLight::from_point_ref(timeline.point(min, "", Vec3::new(0.5, 1.0, 0.5)));
        light.intensity = crate::common::field::Field::of(&1234.5);
        timeline.apply_feature(Box::new(light));
        timeline.apply_feature(Box::new(SpawnPoint::new(3.0, 0.0, -4.0).with_yaw(1.25)));
        timeline.apply_feature(Box::new(Prop::new(2.0, 3.0, -1.0).with_rotation(Vec3::new(0.25, -1.5, 0.75)).with_parameter("height", "1.5")));
        timeline.apply_feature(Box::new(WeaponPickup::new(1.0, 0.0, 5.0).with_weapon("rpg").with_yaw(0.5)));
        timeline.apply_feature(Box::new(
            SpectatorCamera::from_point_ref(timeline.point(max, "", Vec3::new(0.0, 1.0, 0.0)))
                .with_rotation(Vec3::new(-0.5, 2.0, 0.0))
                .with_fov(70.0)
                .with_order(3)
                .with_viewers(Viewers { blue: false, unassigned: false, local_team: false, ..Default::default() }),
        ));
        timeline.apply_feature(Box::new(EditorDecal::new(0.5, 0.0, 0.5).with_rotation(Vec3::new(0.0, 1.0, 0.0)).with_picture("blood_2.png")));
        timeline.apply_feature(Box::new(
            EditorTrigger::from_room(EditorRoom::from_min_and_size(
                timeline.point(min, "", Vec3::new(0.0, -1.0, 0.0)),
                Vec3::new(2.0, 0.5, 2.0),
            ))
            .with_effect(TriggerEffect::Hurt { per_second: 15 }),
        ));
        timeline.apply_feature(Box::new(
            EditorTrigger::from_room(EditorRoom::from_point_refs(PointRef::absolute(0.0, -9.0, 0.0), PointRef::absolute(9.0, -8.0, 9.0)))
                .with_effect(TriggerEffect::Kill),
        ));
        timeline.apply_feature(Box::new(
            EditorTrigger::from_room(EditorRoom::from_point_refs(PointRef::absolute(0.0, -7.0, 0.0), PointRef::absolute(2.0, -6.0, 2.0)))
                .with_effect(TriggerEffect::Ignite { seconds: 2.5 }),
        ));
        timeline.apply_feature(Box::new(EditorBlock::from_room(EditorRoom::from_min_and_size(
            timeline.point(min, "", Vec3::new(1.0, 0.0, 1.0)),
            Vec3::new(1.0, 0.5, 2.0),
        ))));
        timeline.apply_feature(Box::new(
            AnimationDisplay::new(4.0, 0.0, -2.0).with_state(AnimationState::PushingWall).with_yaw(1.25),
        ));
        timeline.apply_feature(Box::new(
            AnimationGrid::new(-3.0, 0.5, 7.0).with_yaw(-0.75).with_teams(RosterTeam::One(Team::Green)),
        ));
        timeline.apply_feature(Box::new(
            Mirror::new(timeline.point(room, "", Vec3::new(0.0, -1.5, 0.0)))
                .with_symmetry(Symmetry::Rotate180)
                .with_sources(vec![room, min])
                .with_teams(Team::Yellow, Team::Green),
        ));
        timeline.apply_feature(Box::new(
            Mirror::new(PointRef::absolute(1.0, 0.0, 1.0))
                .with_symmetry(Symmetry::Rotate90)
                .with_sources(vec![room])
                .with_four_teams([Team::Red, Team::Blue, Team::Blue, Team::Green]),
        ));

        let mut footprint = FootprintRoom::new(timeline.point(min, "", Vec3::new(0.0, 0.5, 0.0)), 2.75)
            .with_surfaces(crate::tool::room::RoomSurfaces { ceiling: Some(crate::common::sky::SKYBOX.into()), ..Default::default() });
        let a = footprint.add_corner(timeline.point(max, "", Vec3::new(1.0, 0.0, 0.0)));
        let b = footprint.add_corner(PointRef::absolute(6.0, 0.0, 2.0));
        let c = footprint.add_corner(PointRef::absolute(6.0, 0.0, 6.0));
        for (from, to) in [(a, b), (b, c), (c, a)] {
            footprint.add_line(from, to);
        }
        footprint.resolve_references(timeline.features_map());
        assert!(footprint.rebase_on_own(&format!("corner#{}", c.0), "origin"), "a corner could not be measured from the origin");
        footprint.resolve_references(timeline.features_map());
        assert!(footprint.name_region_at(bevy::math::Vec2::new(5.0, 3.0)), "the triangle encloses nothing there");
        timeline.apply_feature(Box::new(footprint));

        let mut column = FootprintRoom::new(PointRef::absolute(1.0, 0.0, 1.0), 2.0);
        let corners: Vec<_> = [(1.0, 1.0), (1.5, 1.0), (1.5, 1.5), (1.0, 1.5)]
            .into_iter()
            .map(|(x, z)| crate::editor::footprint_room::ChainCorner::New(PointRef::absolute(x, 0.0, z)))
            .collect();
        column.add_chain(&corners, true, timeline.features_map());
        timeline.apply_feature(Box::new(crate::editor::footprint_block::FootprintBlock::from_footprint(column)));
        timeline.apply_feature(Box::new(
            crate::editor::stairs::EditorStairs::from_start(timeline.point(min, "", Vec3::new(0.5, 0.0, 0.5)))
                .with_style(crate::common::stairs::StairsStyle { steps: false, rise: 0.2, thick: false, thickness: 0.15, grain: crate::common::stairs::StairsGrain::Across })
                .with_surfaces(crate::tool::room::RoomSurfaces { floor: Some("concrete".into()), ..Default::default() }),
        ));
        {
            use crate::editor::path::{EditorPath, SpanKind};
            let points = [
                (timeline.point(min, "", Vec3::new(0.5, 0.0, 0.5)), Vec3::new(-1.5, 0.0, -1.5)),
                (PointRef::absolute(2.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0)),
                (PointRef::absolute(4.0, 0.0, 3.0), Vec3::new(4.0, 0.0, 3.0)),
                (PointRef::absolute(6.0, 0.0, 1.0), Vec3::new(6.0, 0.0, 1.0)),
                (PointRef::absolute(8.0, 0.0, 2.0), Vec3::new(8.0, 0.0, 2.0)),
            ];
            let kinds = [SpanKind::Line, SpanKind::Arc, SpanKind::Bezier, SpanKind::BSpline];
            let path = timeline.apply_feature(Box::new(EditorPath::from_chain(&points, &kinds, false).unwrap()));
            timeline.apply_feature(Box::new(crate::editor::path_walkers::PathWalkers::new(path)));
            timeline.apply_feature(Box::new(crate::editor::path_texture::PathTexture::new(path).with_material("concrete")));
            timeline.apply_feature(Box::new(crate::editor::creeps::Creeps::new(path)));
        }
        timeline
    }

    /// A `PointRef` a feature does not list is one whose failure nobody sees.
    #[test]
    fn every_point_ref_is_listed() {
        fn count(value: &serde_json::Value) -> usize {
            let axis = |value: Option<&serde_json::Value>| value.and_then(|v| v.as_object()).is_some_and(|v| v.contains_key("Absolute") || v.contains_key("Relative"));
            match value {
                serde_json::Value::Object(map) => {
                    usize::from(axis(map.get("x")) && axis(map.get("y")) && axis(map.get("z"))) + map.values().map(count).sum::<usize>()
                }
                serde_json::Value::Array(items) => items.iter().map(count).sum(),
                _ => 0,
            }
        }
        let timeline = one_of_every_feature();
        for id in timeline.feature_order() {
            let feature = timeline.get_feature(id).unwrap();
            let value = serde_json::to_value(feature.object()).unwrap();
            assert_eq!(feature.object().point_refs().len(), count(&value), "{}: {value}", feature.type_name());
        }
    }

    #[test]
    fn every_field_is_listed() {
        use crate::common::field::{marking_fields, FIELD_MARK};
        let timeline = one_of_every_feature();
        for id in timeline.feature_order() {
            let feature = timeline.get_feature(id).unwrap();
            let text = marking_fields(|| serde_json::to_string(feature.object()).unwrap());
            let count = text.matches(&format!("\"{FIELD_MARK}\"")).count();
            assert_eq!(feature.object().fields().len(), count, "{}: {text}", feature.type_name());
        }
    }

    #[test]
    fn no_shipped_map_has_a_point_that_does_not_resolve() {
        for name in ["new", "range", "arena", "cloister", "waterworks", "showcase"] {
            let path = PathBuf::from(format!("assets/default/blueprints/{name}.{MAP_BLUEPRINT_EXTENSION}"));
            let mut timeline = load(&path).unwrap().timeline;
            timeline.resolve_all();
            for (_, feature) in timeline.active_features() {
                assert!(!feature.is_broken(), "{name}: {}", feature.label());
            }
        }
    }

    /// One without a tool draws the fallback hammer in the feature list.
    #[test]
    fn every_feature_type_names_the_tool_that_makes_it() {
        let timeline = one_of_every_feature();
        for id in timeline.feature_order() {
            let feature = timeline.get_feature(id).unwrap();
            assert!(feature.object().tool().is_some(), "{} names no tool", feature.object().type_key());
        }
    }

    /// A wrongly skipped field fails here.
    /// Fails if a point a picker offers has no expression to read it by, since a pick of it would
    /// be written with no base and land at the world origin.
    #[test]
    fn every_offered_point_can_be_read_by_name() {
        let mut timeline = one_of_every_feature();
        timeline.resolve_all();
        for (id, feature) in timeline.features_map() {
            for (key, _) in feature.object().available_point_keys() {
                if feature.object().get_point(&key).is_err() {
                    continue;
                }
                let point = PointRef::on(timeline.features_map(), *id, &key);
                assert!(point.base.is_some(), "{} offers {key:?} with no expression", feature.name());
                assert_eq!(point.reads_point(timeline.features_map(), &[*id]).map(|(read, _)| read), Some(*id), "{} {key:?}", feature.name());
            }
        }
    }

    #[test]
    fn every_feature_type_survives_a_save_and_load() {
        let timeline = one_of_every_feature();

        let mut metadata = MapMetadata::default();
        metadata.display_name = Some("2 Fort".into());
        metadata.authors = vec!["somebody".into(), "somebody, else".into()];
        metadata.game_mode = GameMode::CTF;
        metadata.movement = MovementRules { sprint: SprintPolicy::Enabled, gravity: 9.81 };
        metadata.sky = SkyTime::Evening;
        metadata.fog_distance = 137;
        metadata.sun = SunPosition { altitude: 12.5, azimuth: 270.0 };
        metadata.brightness = Brightness { ambient: 20.0, sun: 300.0, sky: 80.0 };
        metadata.music = vec!["music/Pump/Pump.mp3".into(), "music/mine.ogg".into()];
        metadata.postcards = [
            Some(PostcardChoice::SpectatorCamera { feature: FeatureId::from_raw(7), copy: Some(1) }),
            None,
            Some(PostcardChoice::BuiltIn(crate::editor::map_metadata::BuiltInPostcard::Top)),
        ];

        let text = to_text(&timeline, &metadata).unwrap();
        let loaded = parse(&text).unwrap();

        assert_eq!(as_values(&loaded.timeline), as_values(&timeline), "{text}");
        assert_eq!(loaded.timeline.id_counter(), timeline.id_counter());
        assert_eq!(SavedMetadata::of(&loaded.metadata), SavedMetadata::of(&metadata), "{text}");
        assert!(SavedMetadata::of(&metadata).matches(&metadata));
        assert!(!SavedMetadata::of(&MapMetadata::default()).matches(&metadata));

        let dir = std::env::temp_dir().join("grackle-save-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("round-trip.{MAP_BLUEPRINT_EXTENSION}"));
        save(&path, &timeline, &metadata).unwrap();
        assert_eq!(as_values(&load(&path).unwrap().timeline), as_values(&timeline));
    }

    #[test]
    fn a_map_saved_before_the_newer_settings_opens_with_their_defaults() {
        let text = r#"Blueprint(
            metadata: Metadata(authors: ["somebody"], game_mode: "koth"),
            next_id: 0,
            features: [],
        )"#;
        let metadata = parse(text).unwrap().metadata;
        assert_eq!(metadata.display_name, None);
        assert_eq!(metadata.game_mode, GameMode::KOTH);
        assert_eq!(metadata.movement, MovementRules::default());
        assert_eq!(metadata.sky, SkyTime::Day);
        assert_eq!(metadata.fog_distance, 0);
        assert_eq!(metadata.sun, SunPosition::default());
        assert_eq!(metadata.brightness, Brightness::default());
        assert!(metadata.music.is_empty());
        assert_eq!(metadata.postcards, [None; POSTCARD_SLOTS]);
    }

    #[test]
    fn numbers_are_written_the_way_they_were_typed() {
        let mut timeline = FeatureTimeline::default();
        timeline.apply_feature(Box::new(GlobalPoint::new(0.05, 1.1, -0.3)));
        let text = to_text(&timeline, &MapMetadata::default()).unwrap();
        assert!(text.contains("0.05") && !text.contains("0.0500000"), "{text}");
    }

    /// Checks only what a new map and the demo scene must provide: a room, a light, and a spawn with
    /// headroom. Do not pin coordinates here.
    #[test]
    fn a_new_map_can_be_stood_in_lit_and_spawned_into() {
        for name in ["new", "range", "arena", "cloister", "waterworks", "showcase"] {
            let path = PathBuf::from(format!("assets/default/blueprints/{name}.{MAP_BLUEPRINT_EXTENSION}"));
            can_be_stood_in_lit_and_spawned_into(&path);
        }
    }

    fn can_be_stood_in_lit_and_spawned_into(path: &Path) {
        use crate::common::class::{body_center_from_feet, CLASS_HALF_EXTENTS};
        use crate::game::collision::CollisionWorld;

        let loaded = load(path).unwrap_or_else(|e| panic!("{path:?} must load: {e}"));

        let rooms: Vec<Room> = loaded
            .timeline
            .active_features()
            .filter_map(|(_, f)| f.object().drag_handle_bounds())
            .map(|(min, max)| Room::new(min, max))
            .collect();
        assert!(!rooms.is_empty(), "{path:?} has no room to stand in");

        let lights = loaded
            .timeline
            .active_features()
            .filter(|(_, f)| f.object().type_key() == "grackle_point_light")
            .count();
        assert!(lights > 0, "{path:?} has no light to see by");

        let spawns: Vec<Vec3> = loaded
            .timeline
            .active_features()
            .filter(|(_, f)| f.object().type_key() == "spawn_point")
            .map(|(_, f)| f.object().get_point("").unwrap())
            .collect();
        assert!(!spawns.is_empty(), "{path:?} has no spawn point");

        let mut world = CollisionWorld::default();
        world.rebuild(&rooms);
        assert!(
            spawns
                .iter()
                .any(|feet| world.fits(body_center_from_feet(*feet), CLASS_HALF_EXTENTS)),
            "no spawn point in {path:?} has room to stand: {spawns:?}"
        );
    }

    /// Breaks if a shipped map has no spectator camera, or one stands in a wall or looks
    /// straight into one.
    #[test]
    fn every_shipped_camera_stands_in_the_air_and_looks_out() {
        use bevy::prelude::{Dir3, Ray3d};
        use crate::common::rotation::quat_from_euler;
        use crate::game::collision::CollisionWorld;

        for name in ["new", "range", "arena", "cloister", "waterworks", "showcase"] {
            let path = PathBuf::from(format!("assets/default/blueprints/{name}.{MAP_BLUEPRINT_EXTENSION}"));
            let mut timeline = load(&path).unwrap().timeline;
            timeline.resolve_all();
            let objects: Vec<_> = timeline
                .active_features()
                .flat_map(|(_, feature)| std::iter::once(feature.object()).chain(feature.object().standing_copies().into_iter().map(|copy| copy.object)))
                .collect();
            let volumes: Vec<_> = objects.iter().flat_map(|object| object.volumes()).collect();
            let mut world = CollisionWorld::default();
            world.rebuild_volumes(&volumes);
            let cameras: Vec<(Vec3, Vec3)> = objects
                .iter()
                .filter(|object| object.type_key() == "spectator_camera")
                .map(|object| (object.get_point("").unwrap(), object.euler_angles()))
                .collect();
            assert!(!cameras.is_empty(), "{name} has no spectator camera");
            for (at, angles) in cameras {
                assert!(world.fits(at, Vec3::splat(0.15)), "{name}'s camera at {at} is in a wall");
                let ahead = Ray3d::new(at, Dir3::new(quat_from_euler(angles) * Vec3::NEG_Z).unwrap());
                assert!(world.ray_distance(&ahead, 4.0).is_none(), "{name}'s camera at {at} looks into a wall");
            }
        }
    }

    /// Breaks if an arena spawn is wedged, or a body cannot walk from it to every other spawn and
    /// up onto the platform: the stairs, doorways and ledges are what the map is.
    #[test]
    fn every_arena_spawn_stands_clear_and_walks_everywhere() {
        stands_clear_and_walks_everywhere("arena", 8, &[Vec3::new(0.0, 2.4, 0.0)]);
    }

    /// Breaks if a Cloister spawn is wedged, or a body cannot walk from it to every other spawn, onto
    /// the bridge, into the basin and down the tunnel.
    #[test]
    fn every_cloister_spawn_stands_clear_and_walks_everywhere() {
        let places = [Vec3::new(0.0, 4.0, 0.0), Vec3::new(0.0, -1.2, 0.0), Vec3::new(0.0, -4.4, 0.0), Vec3::new(20.0, 4.0, 6.0), Vec3::new(-20.0, 4.0, -6.0)];
        stands_clear_and_walks_everywhere("cloister", 8, &places);
    }

    /// Breaks if a Waterworks spawn is wedged, or a body cannot walk from it to every other spawn,
    /// onto the mezzanine and the tower, and down into the cistern and the canal.
    #[test]
    fn every_waterworks_spawn_stands_clear_and_walks_everywhere() {
        let places = [
            Vec3::new(-30.0, 4.0, -30.0),
            Vec3::new(18.0, 4.8, 27.0),
            Vec3::new(-4.0, -4.5, -4.0),
            Vec3::new(36.0, -4.5, 27.0),
            Vec3::new(0.0, 0.8, -4.5),
        ];
        stands_clear_and_walks_everywhere("waterworks", 8, &places);
    }

    /// Breaks if a showcase spawn is wedged, or a body cannot walk from it into the first role's
    /// bay in every arm and to both ends of the gallery.
    #[test]
    fn every_showcase_spawn_stands_clear_and_walks_everywhere() {
        let places = [
            Vec3::new(6.0, 0.0, -17.0),
            Vec3::new(17.0, 0.0, 6.0),
            Vec3::new(-6.0, 0.0, 17.0),
            Vec3::new(-17.0, 0.0, -6.0),
            Vec3::new(16.5, 0.0, 24.0),
            Vec3::new(16.5, 0.0, 14.0),
            Vec3::new(40.5, 0.0, 24.0),
        ];
        stands_clear_and_walks_everywhere("showcase", 5, &places);
    }

    fn stands_clear_and_walks_everywhere(name: &str, spawn_count: usize, places: &[Vec3]) {
        use crate::common::class::{body_center_from_feet, CLASS_HALF_EXTENTS};
        use crate::common::movement_rules::MovementRules;
        use crate::game::collision::CollisionWorld;
        use crate::game::nav;

        let path = PathBuf::from(format!("assets/default/blueprints/{name}.{MAP_BLUEPRINT_EXTENSION}"));
        let mut timeline = load(&path).unwrap().timeline;
        timeline.resolve_all();
        // A Mirror's copies stand as features do.
        let objects: Vec<_> = timeline
            .active_features()
            .flat_map(|(_, feature)| std::iter::once(feature.object()).chain(feature.object().standing_copies().into_iter().map(|copy| copy.object)))
            .collect();
        let volumes: Vec<_> = objects.iter().flat_map(|object| object.volumes()).collect();
        let mut world = CollisionWorld::default();
        let faces = world.rebuild_volumes(&volumes);
        let spawns: Vec<Vec3> = objects
            .iter()
            .filter(|object| object.type_key() == "spawn_point")
            .map(|object| object.get_point("").unwrap())
            .collect();
        assert_eq!(spawns.len(), spawn_count);
        for feet in &spawns {
            assert!(world.fits(body_center_from_feet(*feet), CLASS_HALF_EXTENTS), "the spawn at {feet} is wedged");
        }

        // Walking alone, which is cheaper than the full bake and stricter: no drop or jump is
        // needed to get anywhere.
        let cells = nav::floor_cells(&world, &faces, &[]);
        let columns = nav::columns(&cells);
        let speed = crate::game::player::running_speed(&MovementRules::default());
        let links = (0..cells.len() as nav::CellId).map(|id| nav::walk_links(&world, &cells, &columns, id, speed)).collect();
        let graph = nav::NavGraph::reachable(cells, links, &spawns);
        let places: Vec<(Vec3, nav::CellId)> = spawns
            .iter()
            .chain(places)
            .map(|feet| (*feet, graph.cell_at(*feet).unwrap_or_else(|| panic!("nothing to stand on at {feet}"))))
            .collect();
        for (from, start) in &places {
            for (to, end) in &places {
                assert!(graph.path(*start, *end, |_, _| 0.0).is_some(), "no way from {from} to {to}");
            }
        }
    }
}
