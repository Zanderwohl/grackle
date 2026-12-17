use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy_egui::egui;
use lazy_static::lazy_static;
use serde::{Serialize, Deserialize};
use crate::common::app_mode::AppMode;
use crate::common::icons;
use crate::common::reorder;
use crate::common::shortcuts::chords;
use crate::common::PointResolutionError;
use crate::constants::MAP_BLUEPRINT_EXTENSION;
use crate::common::movement_rules::MovementRules;
use crate::common::map_materials::MapMaterials;
use crate::common::material_ref::MaterialRef;
use crate::common::palette::{publish_palette, Palette};
use crate::common::sky::{publish_sky, Brightness, SkyTime, SunPosition};
use crate::editor::map_metadata::{publish_game_rules, publish_movement_rules, MapMetadata};
use crate::editor::mirror::{assign_sides, Mirroring};
use crate::editor::save;
use crate::editor::save::SavedMetadata;
use crate::get;

lazy_static! {
    static ref MAP_EXT: String = "gmp".to_owned(); // Grackle MaP
    static ref MAP_ART: String = "gma".to_owned(); // Grackle Map Artifact
}

pub struct EditorStepsPlugin;
impl Plugin for EditorStepsPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::file_problem::ensure(app);
        crate::common::keybind::ensure(app);
        app
            .init_resource::<FeatureTimeline>()
            .init_resource::<MapMetadata>()
            .init_resource::<MovementRules>()
            .init_resource::<crate::common::game_rules::Modes>()
            .init_resource::<crate::common::game_rules::GameRules>()
            .add_message::<EditEvent>()
            .add_systems(Startup, load_startup_blueprint)
            .init_resource::<Palette>()
            .init_resource::<SkyTime>()
            .init_resource::<SunPosition>()
            .init_resource::<Brightness>()
            .add_systems(Update, (publish_movement_rules, publish_game_rules, publish_palette, publish_sky))
            // A round is played on the whole map. On the transition rather than `OnEnter(Play)`, so the
            // features past the bar have entities before the bake and collision rebuild run there.
            .add_systems(
                OnTransition { exited: AppMode::Editor, entered: AppMode::Play },
                (
                    |mut features: ResMut<FeatureTimeline>| features.roll_back_to(None),
                    FeatureTimeline::sync_entities,
                )
                    .chain(),
            )
            // `sync_entities`, `handle_edits` and `assign_sides` are deliberately ungated so an edit lands
            // mid-match.
            .add_systems(Update, (
                FeatureTimeline::undo_redo_shortcuts.run_if(in_state(AppMode::Editor)).run_if(crate::common::net::edits_the_map),
                FeatureTimeline::sync_entities,
                FeatureTimeline::handle_edits,
                assign_sides,
                crate::editor::volume_order::place_volumes,
                FeatureTimeline::draw_affected_gizmos.run_if(in_state(AppMode::Editor)),
                checkpoint_when_idle.run_if(in_state(AppMode::Editor))
                    .run_if(crate::common::net::edits_the_map)
                    .run_if(resource_exists::<bevy_egui::input::EguiWantsInput>),
            ).chain())
        ;
    }
}

/// Idle is no mouse button held and no text field holding the keyboard, so a drag or a typed name is
/// one step. Through `bypass_change_detection`, or this system's own write would read as a change
/// next frame and it would checkpoint forever.
///
/// The settings are compared rather than change-detected: the panels hold `MapMetadata` mutably every
/// frame, so it always reads as changed.
fn checkpoint_when_idle(
    mut features: ResMut<FeatureTimeline>,
    metadata: Res<MapMetadata>,
    mouse: Res<ButtonInput<MouseButton>>,
    egui: Res<bevy_egui::input::EguiWantsInput>,
    mut pending: Local<bool>,
) {
    *pending |= features.is_changed() || features.settings_changed(&metadata);
    let idle = mouse.get_pressed().next().is_none() && !egui.wants_keyboard_input();
    if *pending && idle {
        *pending = false;
        features.bypass_change_detection().checkpoint(&metadata);
    }
}

/// Inserts `value` unless the entity already holds an equal one. `apply_to_entity` runs on every edit
/// of anything a feature is built on, and an unchanged component written anyway reads as changed to
/// every bake.
pub fn insert_if_changed<C: Component + PartialEq>(commands: &mut EntityCommands, value: C) {
    commands.queue(move |mut entity: EntityWorldMut| {
        if entity.get::<C>() != Some(&value) {
            entity.insert(value);
        }
    });
}

/// `--map`: the blueprint to open in place of the new-map template.
#[derive(Resource, Clone, Debug, Default)]
pub struct StartupMap(pub Option<PathBuf>);

/// A `--map` is opened as its file, so a save writes back to it; the template opens untitled.
fn load_startup_blueprint(
    mut features: ResMut<FeatureTimeline>,
    mut map_metadata: ResMut<MapMetadata>,
    startup: Option<Res<StartupMap>>,
    current: Option<ResMut<crate::editor::panels::CurrentFilePath>>,
    mut problems: ResMut<crate::common::file_problem::FileProblems>,
) {
    let asked = startup.and_then(|startup| startup.0.clone());
    let path = asked.clone().unwrap_or_else(|| PathBuf::from(format!(
        "assets/default/blueprints/new.{}",
        MAP_BLUEPRINT_EXTENSION
    )));
    match save::load(&path) {
        Ok(loaded) => {
            *features = loaded.timeline;
            *map_metadata = loaded.metadata;
            info!("Opened the map {}", path.display());
            if let (Some(_), Some(mut current)) = (&asked, current) {
                current.path = Some(path);
            }
        }
        Err(e) => problems.could_not_open(&path, e),
    }
}

#[derive(Component, Debug)]
pub struct FeatureTag {
    pub feature_id: u64,
}

#[typetag::serde]
pub trait FeatureTrait: Send + Sync {
    fn get_point(&self, key: &str) -> Result<Vec3, PointResolutionError>;
    /// Returns true if the object was modified this frame.
    fn editor_ui(&mut self, ui: &mut egui::Ui, features: &HashMap<FeatureId, Feature>, prior_feature_order: &[FeatureId], retarget_request: &mut Option<String>) -> bool;
    fn type_name(&self) -> String;
    fn type_key(&self) -> &'static str;
    /// How a click in the viewport reaches it.
    fn picked_by(&self) -> PickedBy { PickedBy::Marker }
    /// The tool that makes this kind of feature, whose icon its row shows.
    fn tool(&self) -> Option<crate::tool::Tools> { None }
    /// `None` for a kind outside this feature's family (`transmogrify::targets`).
    fn transmogrify(&self, _into: &crate::tool::Tools) -> Option<Box<dyn FeatureTrait>> { None }
    fn debug_gizmos(&self, gizmos: &mut Gizmos);
    /// Drawn on top of `debug_gizmos` while this feature is selected.
    fn selected_gizmos(&self, _gizmos: &mut Gizmos) {}
    /// Points of this feature's own that the point ref under `point_ref_key`
    /// may be measured from, by key — which no other feature can name.
    fn own_bases(&self, _point_ref_key: &str) -> Vec<(String, Vec3)> { Vec::new() }
    /// Measure `point_ref_key` from its own `base`, keeping where it resolves.
    fn rebase_on_own(&mut self, _point_ref_key: &str, _base: &str) -> bool { false }
    fn entity(&self) -> Option<Entity>;
    fn set_entity(&mut self, entity: Option<Entity>);
    fn apply_to_entity(&mut self, commands: &mut Commands, entity: Entity);
    fn resolve_references(&mut self, features: &HashMap<FeatureId, Feature>);
    /// Features it names by id, such as a Mirror's sources. A point's base is found from its reads.
    fn parent_ids(&self) -> Vec<FeatureId> { Vec::new() }
    fn available_point_keys(&self) -> Vec<(String, String)>;

    /// Without building the whole list, which the inspector would otherwise do every frame.
    fn point_label(&self, key: &str) -> Option<String> {
        self.available_point_keys().into_iter().find(|(k, _)| k == key).map(|(_, label)| label)
    }

    fn point_count(&self) -> usize {
        self.available_point_keys().len()
    }

    /// How an expression reads the point `key` from this feature: `min`, `bottom_center`, `[3]`.
    /// `None` for a key no expression can write.
    fn member_chain(&self, key: &str) -> Option<Vec<birdbrain::Member>> {
        key_chain(key)
    }

    /// Every point an expression can read from this feature, bound under its name.
    fn members(&self) -> std::collections::BTreeMap<Vec<birdbrain::Member>, birdbrain::Value> {
        self.available_point_keys()
            .into_iter()
            .filter_map(|(key, _)| Some((self.member_chain(&key)?, crate::common::field::vec3_value(self.get_point(&key).ok()?))))
            .collect()
    }
    /// Point-like objects always return their location; volumetric ones test the ray against their AABB
    /// first.
    fn reference_points_for_ray(&self, ray: &Ray3d) -> Vec<(String, Vec3)>;

    /// For drag handles. `axis`: 0=X, 1=Y, 2=Z. `new_world_value` is in world space. Returns true if
    /// modified.
    fn drag_handle(&mut self, _is_max: bool, _axis: u8, _new_world_value: f32) -> bool { false }

    /// Boxes this feature can be clicked by, beside its point. Computed from the feature alone, never
    /// its entities, so it agrees on every machine.
    fn pick_boxes(&self) -> Vec<crate::common::ray::PickBox> { Vec::new() }

    /// Resolved bounds of a room-like object, for placing drag handles.
    fn drag_handle_bounds(&self) -> Option<(Vec3, Vec3)> { None }

    /// So one that stops resolving is reported. `every_point_ref_is_listed` checks it.
    fn point_refs(&self) -> Vec<&PointRef> { Vec::new() }

    /// The points `point_refs` lists, in the same order.
    fn point_refs_mut(&mut self) -> Vec<&mut PointRef> { Vec::new() }

    fn get_point_ref(&self, _key: &str) -> Option<&PointRef> { None }

    /// So the plan orders the feature below every variable its fields read. `every_field_is_listed`
    /// checks it.
    fn fields(&self) -> Vec<&dyn crate::common::field::AnyField> {
        let mut fields: Vec<&dyn crate::common::field::AnyField> = self.point_refs().into_iter().flat_map(PointRef::fields).collect();
        fields.extend(self.own_fields());
        fields
    }

    /// Its fields besides its points' axes, in the same order as `own_fields_mut`.
    fn own_fields(&self) -> Vec<&dyn crate::common::field::AnyField> { Vec::new() }

    fn own_fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> { Vec::new() }

    /// The rows it defines, each a node of its own in the plan.
    fn variables(&self) -> Option<&crate::editor::variables::Variables> { None }

    fn variables_mut(&mut self) -> Option<&mut crate::editor::variables::Variables> { None }

    /// Resolves every field against the variables in `scope`, keeping the values for
    /// `resolve_references` to use. On an error the feature keeps what it last resolved.
    fn resolve_fields(&mut self, scope: &birdbrain::Scope) -> Result<(), crate::common::field::FieldError> {
        let mut result = Ok(());
        for field in self.point_refs_mut().into_iter().flat_map(PointRef::fields_mut) {
            result = result.and(field.update_in(scope));
        }
        for field in self.own_fields_mut() {
            result = result.and(field.update_in(scope));
        }
        result
    }

    /// Keys: GlobalPoint/GracklePointLight use "location" (or ""), EditorRoom uses "min" / "max".
    fn get_point_ref_mut(&mut self, _key: &str) -> Option<&mut PointRef> { None }

    /// Which Euler components (0=X pitch, 1=Y yaw, 2=Z roll) the user may turn. Empty means no facing
    /// and no rotation rings.
    fn rotation_axes(&self) -> Vec<u8> { vec![] }

    /// Radians, in axis order; see [`crate::common::rotation`].
    fn euler_angles(&self) -> Vec3 { Vec3::ZERO }

    /// Radians. Returns false for an axis the feature does not expose.
    fn set_euler_angle(&mut self, _axis: u8, _radians: f32) -> bool { false }

    /// Carry the resolved geometry across `mirroring`, on a copy a [`Mirror`] has just resolved. False
    /// for a type with no mirror image yet, which the Mirror leaves out.
    ///
    /// [`Mirror`]: crate::editor::mirror::Mirror
    fn mirror(&mut self, _mirroring: &Mirroring) -> bool { false }

    /// Weapon keys this feature references, so renaming or deleting one can say what it breaks.
    fn weapons_named(&self) -> Vec<&str> { Vec::new() }

    /// The pack files this feature names, for what a map needs sent with it
    /// ([`crate::common::resource`]). A painted material is listed by `painted` instead.
    fn resources_named(&self) -> Vec<crate::common::resource::Named> { Vec::new() }

    /// The materials it draws with, each a pack's material, a palette role or a Material feature by
    /// name.
    fn painted(&self) -> Vec<&MaterialRef> { Vec::new() }

    fn painted_mut(&mut self) -> Vec<&mut MaterialRef> { Vec::new() }

    /// Materials it does not draw and keeps for what it may transmogrify into, so a rename reaches them.
    fn kept_materials_mut(&mut self) -> Vec<&mut MaterialRef> { Vec::new() }

    /// Where a painted feature keeps what the Material features above it define, of the names it can
    /// draw.
    fn defined_above(&self) -> Option<&MapMaterials> { None }

    /// Written only by [`FeatureTimeline::hand_out_materials`] and a Mirror for its copies.
    fn defined_above_mut(&mut self) -> Option<&mut MapMaterials> { None }

    /// `Some` for a Material feature, which defines its material under the feature's name.
    fn defines_material(&self) -> Option<&Option<MaterialRef>> { None }

    /// The volumes of air this feature stands up, as its entities carry them.
    /// Asked by picking, which works from features rather than entities.
    fn rooms(&self) -> Vec<crate::tool::room::Room> { Vec::new() }

    /// Its rooms and blocks, for the same picking.
    fn volumes(&self) -> Vec<crate::common::world_surface::Volume> {
        self.rooms().into_iter().map(crate::common::world_surface::Volume::air).collect()
    }

    /// The footprint this feature is, for the tools that edit a footprint's
    /// own drawing. Two methods rather than a downcast because a typetag
    /// trait object has no `Any`.
    fn footprint(&self) -> Option<&crate::editor::footprint_room::FootprintRoom> { None }

    /// The flight of stairs this feature is, for what builds collision from features rather than
    /// entities (a headless nav bake).
    fn stairs(&self) -> Option<crate::common::stairs::StairsShape> { None }
    fn footprint_mut(&mut self) -> Option<&mut crate::editor::footprint_room::FootprintRoom> { None }

    /// The path this feature is, for the handles that drag its nodes.
    fn path(&self) -> Option<&crate::editor::path::EditorPath> { None }
    fn path_mut(&mut self) -> Option<&mut crate::editor::path::EditorPath> { None }

    /// What this feature stands in the world beyond itself, as features: a Mirror's copies, and
    /// theirs where a copy is itself a Mirror.
    fn standing_copies(&self) -> Vec<crate::editor::mirror::StandingCopy<'_>> { Vec::new() }

    /// So a rebuilt copy of a Mirror can take over its predecessor's entities. A typetag trait
    /// object has no `Any` to downcast through.
    fn mirror_mut(&mut self) -> Option<&mut crate::editor::mirror::Mirror> { None }
    fn as_mirror(&self) -> Option<&crate::editor::mirror::Mirror> { None }
}

enum RowAction {
    Rename(FeatureId),
    Delete(FeatureId),
    DeleteSelection,
    RollBackTo(Option<FeatureId>),
    Move(FeatureId, usize),
}

#[derive(Message)]
pub struct EditEvent {
    pub editor_id: u64,
    pub feature_id: FeatureId,
    pub entity: Entity,
}

#[derive(Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd, Debug, Clone, Copy)]
#[derive(Hash)]
pub struct FeatureId {
    _id: u64,
}

/// Why a node did not evaluate. A row keeps its source, to place the error in it.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    Row(String, birdbrain::Error),
    Field(crate::common::field::FieldError),
}

/// What a Variables row shows beside its expression.
#[derive(Clone, Debug, PartialEq)]
pub enum RowShown {
    Value(String),
    Problem(String),
}

/// For an unknown name, names the row it points to: a failed row above, or a row below.
fn field_problem_text(plan: &birdbrain::Plan<PlanKey>, key: &PlanKey, error: &crate::common::field::FieldError) -> String {
    use crate::common::field::FieldError;
    let unknown = match error {
        FieldError::Expression { error, .. } => match &error.kind {
            birdbrain::ErrorKind::UnknownName(name) => Some(name),
            _ => None,
        },
        _ => None,
    };
    let (Some(name), Some(at)) = (unknown, plan.index_of(key)) else {
        return crate::common::expression::field_message(error);
    };
    let defines = |node: &&birdbrain::Planned<PlanKey>| node.defines.as_deref() == Some(name.as_str());
    let nodes = plan.nodes();
    if nodes[..at].iter().rev().any(|node| defines(&node)) {
        get!("editor.features.variables.blocked", "name", name.clone())
    } else if nodes[at + 1..].iter().any(|node| defines(&node)) {
        get!("editor.features.variables.reads_later", "name", name.clone())
    } else {
        crate::common::expression::field_message(error)
    }
}

fn row_problem(problem: &birdbrain::Problem<PlanKey, Failure>, features: &HashMap<FeatureId, Feature>) -> String {
    let row_name = |key: &PlanKey| match *key {
        PlanKey::Row(id, row) => features
            .get(&id)
            .and_then(|feature| feature.object.variables())
            .and_then(|variables| variables.row(row))
            .map(|row| row.name.clone())
            .unwrap_or_default(),
        PlanKey::Feature(id) => features.get(&id).map(Feature::label).unwrap_or_default(),
    };
    match problem {
        birdbrain::Problem::Failed(Failure::Row(source, error)) => crate::common::expression::message_in(source, error, 1),
        birdbrain::Problem::Failed(Failure::Field(error)) => crate::common::expression::field_message(error),
        birdbrain::Problem::Blocked(by) => get!("editor.features.variables.blocked", "name", row_name(by)),
        birdbrain::Problem::Order(birdbrain::OrderProblem::ReadsLater { name, .. }) => {
            get!("editor.features.variables.reads_later", "name", name.clone())
        }
        birdbrain::Problem::Order(birdbrain::OrderProblem::NotAbove(by) | birdbrain::OrderProblem::Missing(by)) => {
            get!("editor.features.variables.blocked", "name", row_name(by))
        }
    }
}

/// A node of the timeline's plan: a feature, or a row of a Variables feature.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum PlanKey {
    Feature(FeatureId),
    Row(FeatureId, crate::editor::variables::RowId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlanFor {
    /// Everything that keeps a feature below another, its materials included.
    Order,
    /// What a feature's entity is rebuilt for. Not a material: that repaints
    /// ([`FeatureTimeline::hand_out_materials`]), and a rebuilt room would be baked and lit again.
    Rebuild,
    /// No dependencies, so a feature is always evaluated, in list order: a parent that is missing or
    /// below it, or a variable that failed, then leaves it resolved against what stands, as an
    /// unresolved point always has.
    Evaluation,
}

impl PlanKey {
    pub fn feature(self) -> FeatureId {
        match self {
            PlanKey::Feature(id) | PlanKey::Row(id, _) => id,
        }
    }
}

#[derive(Resource)]
pub struct FeatureTimeline {
    features: HashMap<FeatureId, Feature>,
    feature_order: Vec<FeatureId>,
    id_counter: u64,
    /// The primary: what the inspector edits and the tools act on.
    selected_feature: Option<FeatureId>,
    /// Everything selected, the primary included, in pick order.
    selection: Vec<FeatureId>,
    /// Where a Shift-click range is measured from.
    selection_anchor: Option<FeatureId>,
    /// The selection and all its descendants, parents before dependants.
    selection_affected: Option<Vec<FeatureId>>,
    /// The rollback bar: the last feature shown, `None` for the whole map. An id rather than a count, so
    /// an edit above it cannot move it. View state: not saved, not sent, not in undo snapshots.
    rollback: Option<FeatureId>,
    /// The map's, as `sync_entities` last saw it, for which definitions a role paints with.
    palette: Palette,
    pending_despawns: Vec<Entity>,
    field_problems: HashMap<FeatureId, String>,
    /// Bumped whenever `sync_entities` resolves, spawns or despawns a feature, which it does with
    /// change detection bypassed, so a cache of resolved geometry can tell.
    entity_generation: u64,
    /// Bumped by every [`FeatureTimeline::adopt`], so whatever is kept for one map can tell when another
    /// has replaced it.
    adoptions: u64,
    /// The row being renamed in the Features panel. View state, like the bar.
    renaming: Option<Renaming>,
    /// Whole-map snapshots, oldest first. In memory only.
    undo: Vec<MapState>,
    redo: Vec<MapState>,
    /// The map as of the last checkpoint: what undo goes back from and the next checkpoint compares
    /// against.
    checkpoint: Option<MapState>,
    saved: Option<MapState>,
    /// Kept rather than computed, because computing it means serializing the map.
    dirty: bool,
}

struct Renaming {
    id: FeatureId,
    typed: String,
    /// Once focused, any frame without focus ends the rename, which catches focus lost while the panel was
    /// hidden.
    had_focus: bool,
}

/// JSON because it is the fastest encoding `typetag` gives; these never reach a file.
fn serialize_feature(feature: &Feature) -> String {
    serde_json::to_string(feature).unwrap_or_default()
}

const UNDO_DEPTH: usize = 200;

/// Every feature's serialized form, in order, and the map's settings. Serialized because a feature is
/// a trait object, and so a restore can compare strings and rebuild only what differs. Stable because
/// everything cached from the world is `#[serde(skip)]`.
#[derive(Clone, PartialEq, Debug)]
struct MapState {
    features: Vec<(FeatureId, String)>,
    id_counter: u64,
    /// `None` in a snapshot taken without the settings in reach — adopting a map — until the next
    /// checkpoint fills it in.
    settings: Option<SavedMetadata>,
}

/// Written only when it differs, so an undo that left the settings alone does not rebuild the panel's
/// text buffers.
fn restore_settings(target: &MapState, metadata: &mut MapMetadata) {
    if let Some(settings) = &target.settings
        && *settings != SavedMetadata::of(metadata)
    {
        *metadata = settings.clone().into_metadata();
    }
}

impl Default for FeatureTimeline {
    fn default() -> Self {
        Self {
            features: HashMap::new(),
            feature_order: vec![],
            id_counter: 0,
            selected_feature: None,
            selection: vec![],
            selection_anchor: None,
            selection_affected: None,
            rollback: None,
            palette: Palette::default(),
            pending_despawns: vec![],
            field_problems: HashMap::new(),
            entity_generation: 0,
            adoptions: 0,
            renaming: None,
            undo: vec![],
            redo: vec![],
            checkpoint: None,
            saved: None,
            dirty: false,
        }
    }
}

impl FeatureTimeline {
    /// No rollback and no history: what loading a file and adopting a server's map both mean.
    pub fn from_parts(
        mut features: HashMap<FeatureId, Feature>,
        feature_order: Vec<FeatureId>,
        id_counter: u64,
    ) -> Self {
        for feature in features.values_mut().filter(|feature| feature.name.trim().is_empty()) {
            feature.name = default_name(feature.object.type_key(), feature.id);
        }
        let mut timeline = Self {
            features,
            feature_order,
            id_counter,
            ..Default::default()
        };
        timeline.reset_history();
        timeline
    }

    /// Replace the open map. The old entities' despawns are queued for `sync_entities` to perform with
    /// the incoming spawns; dropping them strands the old rooms in the world.
    ///
    /// The caller must re-bake room geometry a frame later: entities do not exist until
    /// `sync_entities` has run.
    pub fn adopt(&mut self, incoming: FeatureTimeline) {
        let old: Vec<Entity> = self
            .active_features()
            .filter_map(|(_, feature)| feature.object().entity())
            .collect();
        let adoptions = self.adoptions + 1;
        *self = incoming;
        self.adoptions = adoptions;
        for entity in old {
            self.queue_despawn(entity);
        }
        self.select(None);
        // History too: undoing through an adoption would edit a different map.
        self.reset_history();
    }

    /// The server's newer copy, rebuilding only what differs so one edit does
    /// not rebuild every room. Returns whether any rooms changed.
    pub fn adopt_changes(&mut self, incoming: FeatureTimeline) -> bool {
        let rooms = self.restore(&incoming.state(None));
        self.reset_history();
        rooms
    }

    /// Undoable through the next checkpoint.
    pub fn delete_feature(&mut self, feature_id: FeatureId) {
        self.remove_feature_internal(feature_id);
    }

    /// A blank or unchanged name changes nothing and returns false.
    /// Refuses a name another feature or a variable already defines. Every expression reading the
    /// old name is rewritten to read the new one.
    pub fn rename(&mut self, id: FeatureId, name: &str) -> bool {
        let name = name.trim();
        let Some(old) = self.features.get(&id).map(|feature| feature.name.clone()) else { return false };
        if name.is_empty() || old == name || self.name_taken(name) {
            return false;
        }
        // A Mirror reads its copies of this feature under the old name, as `mirror.old[1]`.
        let mirrors: Vec<String> = self
            .features
            .values()
            .filter(|feature| feature.object.as_mirror().is_some_and(|mirror| mirror.sources().contains(&id)))
            .map(|feature| feature.name.clone())
            .collect();
        let rewrite = |source: &str| {
            let renamed = birdbrain::rename(source, &old, name, &[]);
            mirrors.iter().fold(renamed, |text, mirror| {
                let current = text.as_deref().unwrap_or(source);
                birdbrain::rename_member(current, mirror, &old, name).or(text)
            })
        };
        if self.features[&id].object.defines_material().is_some() {
            for below in self.feature_order.iter().skip_while(|below| **below != id).skip(1) {
                let Some(feature) = self.features.get_mut(below) else { continue };
                // A file edited by hand can define one name twice.
                if feature.object.defines_material().is_some() && feature.name == old {
                    break;
                }
                for paint in feature.object.painted_mut().into_iter().filter(|paint| paint.name == old) {
                    paint.name = name.to_owned();
                }
                for paint in feature.object.kept_materials_mut().into_iter().filter(|paint| paint.name == old) {
                    paint.name = name.to_owned();
                }
            }
        }
        for feature in self.features.values_mut() {
            for field in feature.object.point_refs_mut().into_iter().flat_map(PointRef::fields_mut) {
                field.rewrite(&rewrite);
            }
            for field in feature.object.own_fields_mut() {
                field.rewrite(&rewrite);
            }
            if let Some(variables) = feature.object.variables_mut() {
                variables.rewrite(&rewrite);
            }
        }
        self.features.get_mut(&id).expect("looked up above").name = name.to_owned();
        true
    }

    /// `id`'s point `key`, read by name, moved by `offset`.
    pub fn point(&self, id: FeatureId, key: &str, offset: Vec3) -> PointRef {
        let mut point = PointRef::on(&self.features, id, key);
        point.x = AxisRef::relative(offset.x);
        point.y = AxisRef::relative(offset.y);
        point.z = AxisRef::relative(offset.z);
        point
    }

    /// Whether a feature is called `name`, or a variable row defines it.
    pub fn name_taken(&self, name: &str) -> bool {
        self.features.values().any(|feature| {
            feature.name == name || feature.object.variables().is_some_and(|variables| variables.rows().iter().any(|row| row.defines() == Some(name)))
        })
    }

    /// Names more than one feature has, which an expression cannot tell apart.
    pub fn repeated_names(&self) -> HashSet<&str> {
        let mut seen = HashSet::new();
        self.features.values().map(|feature| feature.name.as_str()).filter(|name| !seen.insert(*name)).collect()
    }

    /// One undo step, as long as it lands between two checkpoints.
    pub fn delete_features(&mut self, feature_ids: &[FeatureId]) {
        for id in feature_ids {
            self.unlink_feature(*id);
        }
        self.forget_a_missing_bar();
    }

    /// A node per feature, or per row of a Variables feature. A hand-edited file can repeat an id or
    /// list a feature as its own parent. `Plan` refuses a repeated key, and a self-parent underflows
    /// the drag bounds, so both are left out.
    pub fn plan(&self) -> birdbrain::Plan<PlanKey> {
        self.plan_of(PlanFor::Order)
    }

    /// For each feature painted with something a Material feature above it defines, itself or through
    /// a role, the features that define it.
    fn material_links(&self) -> HashMap<FeatureId, Vec<FeatureId>> {
        let mut defined: HashMap<&str, FeatureId> = HashMap::new();
        let mut links = HashMap::new();
        for (&id, feature) in self.feature_order.iter().filter_map(|id| Some((id, self.features.get(id)?))) {
            let by: Vec<FeatureId> = feature
                .object
                .painted()
                .into_iter()
                .flat_map(|paint| self.palette.defined_names(&paint.name, |name| defined.contains_key(name)))
                .map(|name| defined[name])
                .collect();
            if !by.is_empty() {
                links.insert(id, by);
            }
            if feature.object.defines_material().is_some() {
                defined.insert(feature.name(), id);
            }
        }
        links
    }

    /// Gives each painted feature what is defined above it, and returns those where that changed. Only
    /// what it can draw, so editing a definition leaves the features that do not use it alone.
    fn hand_out_materials(&mut self) -> Vec<FeatureId> {
        let mut defined = MapMaterials::default();
        let mut changed = Vec::new();
        for id in &self.feature_order {
            let Some(feature) = self.features.get_mut(id) else { continue };
            if let Some(material) = feature.object.defines_material() {
                defined.define(&feature.name, material.clone());
                continue;
            }
            let mut wanted = MapMaterials::default();
            for paint in feature.object.painted() {
                for name in self.palette.defined_names(&paint.name, |name| defined.defines(name)) {
                    wanted.define(name, defined.get(name).cloned().flatten());
                }
            }
            let Some(given) = feature.object.defined_above_mut() else { continue };
            if *given != wanted {
                *given = wanted;
                changed.push(*id);
            }
        }
        changed
    }

    fn plan_of(&self, purpose: PlanFor) -> birdbrain::Plan<PlanKey> {
        let painted_by = if purpose == PlanFor::Order { self.material_links() } else { HashMap::new() };
        let mut seen = HashSet::new();
        let mut nodes = Vec::new();
        for &id in self.feature_order.iter().filter(|&&id| seen.insert(id)) {
            let Some(feature) = self.features.get(&id) else {
                nodes.push(birdbrain::Node::new(PlanKey::Feature(id)));
                continue;
            };
            if let Some(variables) = feature.object.variables() {
                for row in variables.rows() {
                    let node = birdbrain::Node::new(PlanKey::Row(id, row.id)).reading(row.reads());
                    nodes.push(match row.defines() {
                        Some(name) => node.defining(name),
                        None => node,
                    });
                }
                continue;
            }
            let node = birdbrain::Node::new(PlanKey::Feature(id)).defining(feature.name());
            nodes.push(match purpose {
                PlanFor::Order | PlanFor::Rebuild => {
                    let definers = painted_by.get(&id).cloned().unwrap_or_default();
                    let parents = feature.parents().into_iter().chain(definers).filter(|parent| *parent != id).map(PlanKey::Feature);
                    let reads = feature.object.fields().into_iter().flat_map(|field| field.reads());
                    node.depending_on(parents).reading(reads)
                }
                PlanFor::Evaluation => node,
            });
        }
        birdbrain::Plan::new(nodes).expect("repeated ids are left out")
    }

    /// The features `id`'s nodes depend on, and the features whose nodes depend on them, each once
    /// in list order and without `id`.
    fn related(&self, plan: &birdbrain::Plan<PlanKey>, id: FeatureId) -> (Vec<FeatureId>, Vec<FeatureId>) {
        let mut depends_on = Vec::new();
        let mut dependants = Vec::new();
        for node in plan.nodes() {
            let owner = node.key.feature();
            if owner == id {
                depends_on.extend(node.deps.iter().map(|dep| dep.feature()).filter(|dep| *dep != id));
            } else if node.deps.iter().any(|dep| dep.feature() == id) {
                dependants.push(owner);
            }
        }
        let in_order = |found: Vec<FeatureId>| -> Vec<FeatureId> {
            self.feature_order.iter().copied().filter(|candidate| found.contains(candidate)).fold(Vec::new(), |mut once, id| {
                if !once.contains(&id) {
                    once.push(id);
                }
                once
            })
        };
        (in_order(depends_on), in_order(dependants))
    }

    pub fn dependants(&self, id: FeatureId) -> Vec<FeatureId> {
        self.related(&self.plan(), id).1
    }

    /// The legal range for a move, and the features that bound it. A Variables feature is bounded
    /// by all its rows together.
    pub fn reorder_bounds(&self, id: FeatureId) -> Option<(std::ops::RangeInclusive<usize>, Vec<FeatureId>)> {
        let position = |target: FeatureId| self.feature_order.iter().position(|candidate| *candidate == target);
        let at = position(id)?;
        let (depends_on, dependants) = self.related(&self.plan(), id);
        let legal = reorder::legal_range(
            self.feature_order.len(),
            at,
            depends_on.iter().copied().filter_map(position),
            dependants.iter().copied().filter_map(position),
        );
        Some((legal, depends_on.into_iter().chain(dependants).collect()))
    }

    /// Clamped rather than refused, so a drag stops at the last legal place. The bar stays between the
    /// same two rows, so moving the feature under it does not show or hide everything it passes.
    pub fn move_to(&mut self, id: FeatureId, target: usize) -> bool {
        let Some(at) = self.feature_order.iter().position(|candidate| *candidate == id) else { return false };
        let Some((legal, _)) = self.reorder_bounds(id) else { return false };
        let target = target.clamp(*legal.start(), *legal.end());
        if target == at {
            return false;
        }
        if self.rollback == Some(id) {
            // Never above the first row; with nothing above, the one below takes it.
            let neighbor = if at > 0 { at - 1 } else { at + 1 };
            self.rollback = self.feature_order.get(neighbor).copied();
        }
        self.feature_order.remove(at);
        self.feature_order.insert(target, id);
        // `roll_back_to` turns a bar under the last row into `None`.
        let bar = self.rollback.take();
        self.roll_back_to(bar);
        self.refresh_selection();
        true
    }

    pub fn id_counter(&self) -> u64 {
        self.id_counter
    }

    pub fn rollback(&self) -> Option<FeatureId> {
        self.rollback
    }

    /// How many features, from the top, are in force.
    pub fn shown_len(&self) -> usize {
        self.rollback
            .and_then(|id| self.feature_order.iter().position(|candidate| *candidate == id))
            .map_or(self.feature_order.len(), |at| at + 1)
    }

    /// A bar after the last feature is stored as `None`, so "everything" has one form.
    pub fn roll_back_to(&mut self, at: Option<FeatureId>) {
        let at = at.filter(|id| {
            self.features.contains_key(id) && self.feature_order.last() != Some(id)
        });
        if at == self.rollback {
            return;
        }
        self.rollback = at;
        self.refresh_selection();
    }

    fn is_shown(&self, id: FeatureId) -> bool {
        self.feature_order.iter().position(|candidate| *candidate == id).is_some_and(|at| at < self.shown_len())
    }

    pub fn next_id(&mut self) -> FeatureId {
        let id = FeatureId { _id: self.id_counter };
        self.id_counter += 1;
        id
    }
    
    /// Select exactly this one, or nothing.
    pub fn select(&mut self, selection: Option<FeatureId>) {
        self.selection = selection.into_iter().collect();
        self.selected_feature = selection;
        self.selection_anchor = selection;
        self.refresh_selection();
    }

    pub fn toggle_selected(&mut self, id: FeatureId) {
        if let Some(at) = self.selection.iter().position(|candidate| *candidate == id) {
            self.selection.remove(at);
            if self.selected_feature == Some(id) {
                self.selected_feature = self.selection.last().copied();
            }
        } else {
            self.selection.push(id);
            self.selected_feature = Some(id);
        }
        self.selection_anchor = Some(id);
        self.refresh_selection();
    }

    /// The anchor stays, so successive Shift-clicks measure from the same row.
    pub fn select_range_to(&mut self, id: FeatureId) {
        let Some(anchor) = self.selection_anchor.or(self.selected_feature).filter(|a| self.is_shown(*a)) else {
            self.select(Some(id));
            return;
        };
        let position = |target: FeatureId| self.feature_order.iter().position(|candidate| *candidate == target);
        let (Some(from), Some(to)) = (position(anchor), position(id)) else { return };
        let mut range: Vec<FeatureId> = self.feature_order[from.min(to)..=from.max(to)].to_vec();
        if to < from {
            range.reverse();
        }
        self.selection = range;
        self.selected_feature = Some(id);
        self.selection_anchor = Some(anchor);
        self.refresh_selection();
    }

    fn click_row(&mut self, id: FeatureId, modifiers: egui::Modifiers) {
        if modifiers.shift {
            self.select_range_to(id);
        } else if modifiers.command || modifiers.ctrl || modifiers.mac_cmd {
            self.toggle_selected(id);
        } else if self.selection == [id] {
            self.select(None);
        } else {
            self.select(Some(id));
        }
    }

    pub fn selection(&self) -> &[FeatureId] {
        &self.selection
    }

    fn refresh_selection(&mut self) {
        let shown: HashSet<FeatureId> = self.feature_order[..self.shown_len()].iter().copied().collect();
        self.selection.retain(|id| shown.contains(id));
        if self.selected_feature.is_none_or(|id| !self.selection.contains(&id)) {
            self.selected_feature = self.selection.last().copied();
        }
        if self.selection_anchor.is_some_and(|id| !self.features.contains_key(&id)) {
            self.selection_anchor = self.selected_feature;
        }
        self.selection_affected = (!self.selection.is_empty()).then(|| {
            let mut affected = self.with_descendants(self.selection.iter().copied());
            affected.retain(|id| shown.contains(id));
            affected
        });
    }

    fn with_descendants(&self, roots: impl IntoIterator<Item = FeatureId>) -> Vec<FeatureId> {
        let roots: HashSet<FeatureId> = roots.into_iter().collect();
        let plan = self.plan();
        let keys = plan.nodes().iter().map(|node| node.key).filter(|key| roots.contains(&key.feature()));
        let reached: HashSet<FeatureId> = plan.downstream(keys).into_iter().map(|key| key.feature()).collect();
        self.feature_order.iter().copied().filter(|id| roots.contains(id) || reached.contains(id)).collect()
    }

    pub fn selection_affected(&self) -> Option<&[FeatureId]> {
        self.selection_affected.as_deref()
    }

    /// Features before the rollback bar.
    pub fn active_features(&self) -> impl Iterator<Item = (FeatureId, &Feature)> {
        let shown = self.shown_len();
        self.feature_order[..shown].iter().filter_map(move |id| {
            self.features.get(id).map(|a| (*id, a))
        })
    }

    pub fn selected_feature(&self) -> Option<FeatureId> {
        self.selected_feature
    }

    pub fn features_map(&self) -> &HashMap<FeatureId, Feature> {
        &self.features
    }

    pub fn adoptions(&self) -> u64 {
        self.adoptions
    }

    pub fn entity_generation(&self) -> u64 {
        self.entity_generation
    }

    pub fn feature_order(&self) -> &[FeatureId] {
        &self.feature_order
    }

    pub fn features_mut(&mut self) -> &mut HashMap<FeatureId, Feature> {
        &mut self.features
    }

    pub fn queue_despawn(&mut self, entity: Entity) {
        self.pending_despawns.push(entity);
    }

    /// Add at the rollback bar and move the bar past it, or at the end with no bar.
    pub fn apply_feature(&mut self, feature_object: Box<dyn FeatureTrait>) -> FeatureId {
        let new_id = self.next_id();
        let name = default_name(feature_object.type_key(), new_id);
        let new_feature = Feature { id: new_id, name, object: feature_object };
        self.features.insert(new_feature.id, new_feature);
        let at = self.shown_len();
        self.feature_order.insert(at, new_id);
        if self.rollback.is_some() {
            self.rollback = Some(new_id);
        }

        new_id
    }
    
    /// Keeps the id, so whatever names the feature's points still resolves.
    pub fn transmogrify(&mut self, id: FeatureId, into: &crate::tool::Tools) -> bool {
        let Some(object) = self.features.get(&id).and_then(|feature| feature.object.transmogrify(into)) else {
            return false;
        };
        // Still naming the old kind's entity, which the refresh despawns.
        if let Some(feature) = self.features.get_mut(&id) {
            feature.object = object;
        }
        self.queue_refresh_for([id]);
        true
    }

    pub fn get_feature(&self, id: &FeatureId) -> Option<&Feature> {
        self.features.get(id)
    }

    fn state(&self, metadata: Option<&MapMetadata>) -> MapState {
        MapState {
            features: self
                .feature_order
                .iter()
                .filter_map(|id| self.features.get(id))
                .map(|feature| (feature.id, serialize_feature(feature)))
                .collect(),
            id_counter: self.id_counter,
            settings: metadata.map(SavedMetadata::of),
        }
    }

    /// Every feature as it would be saved, in order, hashed with [`Fnv`](crate::common::stable_hash::Fnv)
    /// so it is the same on every run. Selection, rollback and history do not count.
    pub fn content_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = crate::common::stable_hash::Fnv::default();
        for (id, text) in self.state(None).features {
            (id._id(), text).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Record one undo step if the map changed since the last checkpoint. Called when idle, not by each
    /// edit, so no tool can forget to record itself.
    pub fn checkpoint(&mut self, metadata: &MapMetadata) {
        let now = self.state(Some(metadata));
        for snapshot in [&mut self.checkpoint, &mut self.saved].into_iter().flatten() {
            if snapshot.settings.is_none() {
                snapshot.settings.clone_from(&now.settings);
            }
        }
        match self.checkpoint.take() {
            Some(before) if before != now => self.push_undo(before),
            _ => {}
        }
        self.dirty = self.saved.as_ref() != Some(&now);
        self.checkpoint = Some(now);
    }

    /// Whether the settings differ from the last checkpoint's, which is what makes an edit to them one.
    pub fn settings_changed(&self, metadata: &MapMetadata) -> bool {
        self.checkpoint
            .as_ref()
            .and_then(|checkpoint| checkpoint.settings.as_ref())
            .is_some_and(|settings| !settings.matches(metadata))
    }

    /// The one place history grows, so the one place it is capped at [`UNDO_DEPTH`].
    fn push_undo(&mut self, before: MapState) {
        self.undo.push(before);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// For a map opened from a file or handed over by a server; on a client, undo would edit a map it
    /// does not own.
    pub fn reset_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        let now = self.state(None);
        self.checkpoint = Some(now.clone());
        self.saved = Some(now);
        self.dirty = false;
    }

    pub fn mark_saved(&mut self, metadata: &MapMetadata) {
        let now = self.state(Some(metadata));
        self.checkpoint = Some(now.clone());
        self.saved = Some(now);
        self.dirty = false;
    }

    /// As of the last checkpoint.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, metadata: &mut MapMetadata) {
        // An edit not yet checkpointed is the one this undo takes back.
        self.checkpoint(metadata);
        let Some(previous) = self.undo.pop() else { return };
        if let Some(current) = self.checkpoint.take() {
            self.redo.push(current);
        }
        self.restore(&previous);
        restore_settings(&previous, metadata);
    }

    pub fn redo(&mut self, metadata: &mut MapMetadata) {
        self.checkpoint(metadata);
        let Some(next) = self.redo.pop() else { return };
        if let Some(current) = self.checkpoint.take() {
            self.undo.push(current);
        }
        self.restore(&next);
        restore_settings(&next, metadata);
    }

    /// One undo step, as reverting to the file is. Leaves the map clean.
    pub fn replace_as_edit(&mut self, incoming: FeatureTimeline, settings: &MapMetadata, metadata: &mut MapMetadata) {
        self.checkpoint(metadata);
        let target = incoming.state(Some(settings));
        if let Some(current) = self.checkpoint.take()
            && current != target
        {
            self.push_undo(current);
        }
        self.restore(&target);
        restore_settings(&target, metadata);
        self.mark_saved(metadata);
    }

    /// Rebuilds only the features whose serialized form differs, and what is
    /// built on them. Returns whether any rooms changed.
    fn restore(&mut self, target: &MapState) -> bool {
        let has_rooms = |feature: &Feature| !feature.object.rooms().is_empty();
        let mut rooms_touched = false;
        let mut changed: Vec<FeatureId> = Vec::new();
        let mut next: HashMap<FeatureId, Feature> = HashMap::new();
        let mut order = Vec::with_capacity(target.features.len());

        for (id, text) in &target.features {
            order.push(*id);
            let unchanged = self
                .features
                .get(id)
                .is_some_and(|feature| serialize_feature(feature) == *text);
            if unchanged {
                if let Some(feature) = self.features.remove(id) {
                    next.insert(*id, feature);
                }
                continue;
            }
            match serde_json::from_str::<Feature>(text) {
                Ok(feature) => {
                    rooms_touched |= has_rooms(&feature);
                    if let Some(old) = self.features.remove(id) {
                        rooms_touched |= has_rooms(&old);
                        if let Some(entity) = old.object.entity() {
                            self.pending_despawns.push(entity);
                        }
                    }
                    next.insert(*id, feature);
                    changed.push(*id);
                }
                // A string this process wrote always decodes; a server's may name a type this build lacks.
                // Losing one feature beats losing the rest.
                Err(error) => warn!("Could not rebuild feature {id:?}, so it is left out: {error}"),
            }
        }

        for (_, feature) in self.features.drain() {
            rooms_touched |= !feature.object.rooms().is_empty();
            if let Some(entity) = feature.object.entity() {
                self.pending_despawns.push(entity);
            }
        }

        self.features = next;
        self.feature_order = order;
        self.id_counter = target.id_counter;
        self.queue_refresh_for(changed);
        // Resolved now rather than by `sync_entities`, or a gizmo or the panel would read the origin for a
        // frame.
        self.resolve_all();

        self.forget_a_missing_bar();

        self.dirty = self.saved.as_ref() != Some(target);
        self.checkpoint = Some(target.clone());
        rooms_touched
    }

    /// In order, so each feature resolves against parents already resolved and the variables above
    /// it.
    pub fn resolve_all(&mut self) {
        self.evaluate(None);
    }

    /// Every row, and the features in `only` (all of them for `None`). A field that fails leaves its
    /// feature as it last resolved.
    fn evaluate(&mut self, only: Option<&HashSet<FeatureId>>) {
        let plan = self.plan_of(PlanFor::Evaluation);
        let inputs = birdbrain::Inputs::default().with_angles(birdbrain::Angles::Degrees);
        let features = &mut self.features;
        let mut host = |ctx: &birdbrain::Ctx<PlanKey, ()>| -> Result<birdbrain::Done<()>, Failure> {
            match *ctx.key() {
                PlanKey::Row(id, row) => {
                    let source = features
                        .get(&id)
                        .and_then(|feature| feature.object.variables())
                        .and_then(|variables| variables.row(row))
                        .map(|row| row.expression.clone())
                        .unwrap_or_default();
                    let value = ctx.value(&source).map_err(|error| Failure::Row(source, error))?;
                    Ok(birdbrain::Done::new(()).value(value))
                }
                PlanKey::Feature(id) => {
                    let members = |feature: &Feature| birdbrain::Done::new(()).binding(feature.binding());
                    // Bound though not evaluated again, so what reads it after still finds it.
                    if only.is_some_and(|only| !only.contains(&id)) {
                        return Ok(features.get(&id).map_or_else(|| birdbrain::Done::new(()), members));
                    }
                    let Some(mut feature) = features.remove(&id) else { return Ok(birdbrain::Done::new(())) };
                    let fields = feature.object.resolve_fields(&ctx.scope());
                    if fields.is_ok() {
                        feature.object.resolve_references(features);
                    }
                    let done = members(&feature);
                    features.insert(id, feature);
                    fields.map(|()| done).map_err(Failure::Field)
                }
            }
        };
        let mut store = birdbrain::Store::new(birdbrain::Mode::BestEffort);
        let results = store.evaluate(&plan, &inputs, &mut host);

        let mut shown: HashMap<FeatureId, Vec<(crate::editor::variables::RowId, RowShown)>> = HashMap::new();
        for node in plan.nodes() {
            let PlanKey::Row(id, row) = node.key else { continue };
            let state = match (results.bound.get(&node.key), results.problems.get(&node.key)) {
                (Some(bound), _) => RowShown::Value(bound.value().map(crate::common::expression::show).unwrap_or_default()),
                (None, Some(problem)) => RowShown::Problem(row_problem(problem, &self.features)),
                (None, None) => RowShown::Value(String::new()),
            };
            shown.entry(id).or_default().push((row, state));
        }
        if let Some(only) = only {
            self.field_problems.retain(|id, _| !only.contains(id));
        } else {
            self.field_problems.clear();
        }
        self.field_problems.extend(results.problems.iter().filter_map(|(key, problem)| match (key, problem) {
            (PlanKey::Feature(id), birdbrain::Problem::Failed(Failure::Field(error))) => {
                Some((*id, field_problem_text(&plan, key, error)))
            }
            _ => None,
        }));
        for feature in self.features.values_mut() {
            if let Some(variables) = feature.object.variables_mut() {
                variables.show(shown.remove(&feature.id).unwrap_or_default());
            }
        }
    }

    /// Why a feature's field did not resolve at the last evaluation.
    pub fn field_problem(&self, id: FeatureId) -> Option<&str> {
        self.field_problems.get(&id).map(String::as_str)
    }

    fn forget_a_missing_bar(&mut self) {
        if self.rollback.is_some_and(|id| !self.features.contains_key(&id)) {
            self.rollback = None;
        }
        // A selection past the bar has no entity to edit against.
        self.refresh_selection();
    }

    /// Follows readers, not list order, so a feature listed above its parent is still refreshed.
    fn queue_refresh_for(&mut self, roots: impl IntoIterator<Item = FeatureId>) {
        let mut readers: HashMap<FeatureId, Vec<FeatureId>> = HashMap::new();
        for (dep, by) in self.plan_of(PlanFor::Rebuild).readers() {
            readers.entry(dep.feature()).or_default().extend(by.into_iter().map(|key| key.feature()));
        }
        let mut stack: Vec<FeatureId> = roots.into_iter().collect();
        let mut visited: HashSet<FeatureId> = HashSet::new();

        while let Some(current) = stack.pop() {
            if !visited.insert(current) {
                continue;
            }

            if let Some(mut feature) = self.features.remove(&current) {
                if let Some(entity) = feature.object().entity() {
                    self.pending_despawns.push(entity);
                    feature.object_mut().set_entity(None);
                }
                self.features.insert(current, feature);
            }

            stack.extend(readers.get(&current).into_iter().flatten().copied());
        }
    }

    fn remove_feature_internal(&mut self, feature_id: FeatureId) {
        self.unlink_feature(feature_id);
        self.forget_a_missing_bar();
    }

    /// The caller must call `forget_a_missing_bar` after.
    fn unlink_feature(&mut self, feature_id: FeatureId) {
        // Rebuilt rather than left standing on a parent that is gone: a Mirror would keep the copy.
        self.queue_refresh_for([feature_id]);
        if let Some(order_index) = self.feature_order.iter().position(|id| *id == feature_id) {
            self.feature_order.remove(order_index);
        }

        if let Some(feature) = self.features.remove(&feature_id) {
            if let Some(entity) = feature.object.entity() {
                self.pending_despawns.push(entity);
            }
            // Its readers lose the names it defined.
            if feature.object.variables().is_some() {
                self.resolve_all();
            }
        }
    }
    
    /// The Features panel. Says whether it edited the timeline, because the
    /// caller hands it one with change detection bypassed — see
    /// `EditorPanels::ui`.
    pub fn ui(
        ui: &mut egui::Ui,
        features: &mut Self,
        edit_events: &mut Vec<EditEvent>,
        retarget_out: &mut Option<(FeatureId, String)>,
    ) -> bool {
        // In a bottom panel so it pins to the bottom; the list scrolls in what is left.
        let mut was_edited = false;
        let mut edited_id = None;
        let mut entity_for_event: Option<Entity> = None;

        if let Some(selected_id) = features.selected_feature {
            let selected_idx = features.feature_order.iter()
                .position(|id| *id == selected_id);
            let is_active = selected_idx.is_some_and(|idx| idx < features.shown_len());

            if is_active {
                let selected_idx = selected_idx.unwrap();
                let field_problem = features.field_problem(selected_id).map(str::to_owned);
                let repeated_name = features.features.get(&selected_id).is_some_and(|feature| features.repeated_names().contains(feature.name()));
                let prior_order = &features.feature_order[..selected_idx];

                // Resizable, opening at half the tab; bounds are relative to the tab so neither half can vanish.
                let available = ui.available_height();
                let mut transmogrify_into = None;
                egui::Panel::bottom("editor_feature_panel")
                    .resizable(true)
                    .default_size(feature_editor_default_height(available))
                    .size_range(feature_editor_height_range(available))
                    .show(ui, |ui| {
                        ui.separator();
                        if let Some(mut feature) = features.features.remove(&selected_id) {
                            let mut retarget_request: Option<String> = None;
                            // Padded here rather than in each `editor_ui`, so every feature type's panel looks the same.
                            let (edited, into) = feature_editor_frame(ui, |ui| {
                                ui.heading(feature.label());
                                if let Some(problem) = &field_problem {
                                    ui.colored_label(BROKEN, problem);
                                }
                                if repeated_name {
                                    ui.colored_label(BROKEN, get!("editor.features.repeated_name", "name", feature.name().to_owned()));
                                }
                                ui.add_space(FEATURE_EDITOR_PADDING * 0.5);
                                let edited = feature.object_mut().editor_ui(ui, &features.features, prior_order, &mut retarget_request);
                                (edited, crate::editor::transmogrify::section(ui, feature.object()))
                            });
                            if let Some(label) = retarget_request {
                                *retarget_out = Some((selected_id, label));
                            }
                            transmogrify_into = into;
                            if edited {
                                entity_for_event = feature.object().entity();
                                was_edited = true;
                                edited_id = Some(selected_id);
                            }
                            features.features.insert(selected_id, feature);
                        }
                    });
                // No `EditEvent`: the refresh despawns the entity it would name.
                if transmogrify_into.is_some_and(|into| features.transmogrify(selected_id, &into)) {
                    entity_for_event = None;
                    was_edited = true;
                    edited_id = Some(selected_id);
                }
            }
        }

        if was_edited {
            if let Some(id) = edited_id {
                features.select(Some(id));
                if let Some(entity) = entity_for_event {
                    edit_events.push(EditEvent {
                        editor_id: id._id(),
                        feature_id: id,
                        entity,
                    });
                }
            }
        }

        let mut clicked: Option<(FeatureId, egui::Modifiers)> = None;
        let mut cleared = false;
        // Taken out so a row can edit it while the loop borrows the timeline.
        let mut renaming = features.renaming.take().filter(|rename| features.features.contains_key(&rename.id));
        let mut renamed: Option<(FeatureId, Option<String>)> = None;
        let pending: Rc<RefCell<Option<RowAction>>> = Rc::new(RefCell::new(None));
        let selected: HashSet<FeatureId> = features.selection.iter().copied().collect();
        let shown = features.shown_len();
        let rolled_back = features.rollback.is_some();
        let repeated: HashSet<String> = features.repeated_names().into_iter().map(str::to_owned).collect();
        let mut rows: Vec<(FeatureId, egui::Rect)> = Vec::new();
        let mut bar = reorder::BarDrag::default();
        // Rebuilt every frame, so no drag state can go stale.
        let mut dragging: Option<FeatureId> = None;
        let mut dropped = false;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, id) in features.feature_order.iter().enumerate() {
                let feature = features.get_feature(id).unwrap();
                let is_selected = selected.contains(id);
                let is_active = i < shown;

                let at_the_bar = i + 1 == shown;
                if let Some(rename) = renaming.as_mut().filter(|rename| rename.id == *id) {
                    // Indented past the icon slot, so the name does not jump when editing starts.
                    let output = ui
                        .horizontal(|ui| {
                            ui.add_space(icons::ICON_SIZE + ui.spacing().icon_spacing);
                            egui::TextEdit::singleline(&mut rename.typed).desired_width(ui.available_width()).show(ui)
                        })
                        .inner;
                    let response = output.response;
                    if response.has_focus() {
                        rename.had_focus = true;
                    } else if rename.had_focus {
                        // egui drops focus on Escape itself, so a loss with Escape down is a cancel.
                        let cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
                        renamed = Some((rename.id, (!cancelled).then(|| rename.typed.clone())));
                    } else {
                        response.request_focus();
                        let mut state = output.state;
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all(&output.galley)));
                        state.store(ui.ctx(), response.id);
                    }
                    rows.push((*id, response.rect));
                } else {
                    // The trailing `Atom::grow` left-justifies the title; egui centers a stretched button's contents.
                    let mut label_text = egui::RichText::new(feature.label());
                    if feature.is_broken() || repeated.contains(feature.name()) {
                        label_text = label_text.color(BROKEN);
                    }
                    // Past the bar: faded rather than struck through, which reads as deleted.
                    let response = ui
                        .scope(|ui| {
                            if !is_active {
                                ui.multiply_opacity(0.4);
                            }
                            let label = egui::Button::selectable(
                                is_selected && is_active,
                                (icons::atom(ui.ctx(), feature.icon()), label_text, egui::Atom::grow()),
                            )
                            .image_tint_follows_text_color(true)
                            .truncate();
                            ui.add_sized([ui.available_width(), 0.0], label)
                        })
                        .inner;
                    let together = is_selected && selected.len() > 1;
                    let response = match together {
                        true => response,
                        false => response.interact(egui::Sense::click_and_drag()),
                    };
                    rows.push((*id, response.rect));
                    if response.clicked() && is_active {
                        clicked = Some((*id, ui.input(|input| input.modifiers)));
                    }
                    // `dragged` stays true for the row the drag began on after the pointer leaves it.
                    if response.dragged() {
                        dragging = Some(*id);
                    }
                    if response.drag_stopped() {
                        dragging = Some(*id);
                        dropped = true;
                    }

                    let fid = *id;
                    let menu = pending.clone();
                    let count = selected.len();
                    response.context_menu(move |menu_ui| {
                        if together {
                            if menu_ui.button(get!("editor.timeline.delete_selected", "count", count)).clicked() {
                                *menu.borrow_mut() = Some(RowAction::DeleteSelection);
                                menu_ui.close();
                            }
                            return;
                        }
                        let roll_here = match is_active {
                            true => get!("editor.timeline.roll_back_here"),
                            false => get!("editor.timeline.roll_forward_here"),
                        };
                        if !at_the_bar && menu_ui.button(roll_here).clicked() {
                            *menu.borrow_mut() = Some(RowAction::RollBackTo(Some(fid)));
                            menu_ui.close();
                        }
                        if rolled_back && menu_ui.button(get!("editor.timeline.roll_to_end")).clicked() {
                            *menu.borrow_mut() = Some(RowAction::RollBackTo(None));
                            menu_ui.close();
                        }
                        if menu_ui.button(get!("editor.timeline.rename")).clicked() {
                            *menu.borrow_mut() = Some(RowAction::Rename(fid));
                            menu_ui.close();
                        }
                        menu_ui.separator();
                        if menu_ui.button(get!("editor.timeline.delete")).clicked() {
                            *menu.borrow_mut() = Some(RowAction::Delete(fid));
                            menu_ui.close();
                        }
                    });
                }

                if at_the_bar {
                    bar = reorder::rollback_bar(ui, ui.id(), rolled_back);
                }
            }

            if let Some(anchor) = reorder::drop_the_bar(ui, ui.id(), &rows, bar) {
                *pending.borrow_mut() = Some(RowAction::RollBackTo(Some(anchor)));
            }

            // After every row has reported its rect.
            let cancelled = reorder::cancelled(ui, ui.id(), dragging.is_some());
            if let Some(id) = dragging
                && !cancelled
                && let Some((legal, pins)) = features.reorder_bounds(id)
            {
                let target = reorder::show_the_drop(ui, &rows, &id, &pins, &legal);
                if dropped {
                    *pending.borrow_mut() = Some(RowAction::Move(id, target));
                }
            }

            let remaining = ui.available_size();
            if remaining.y > 0.0 {
                let response = ui.allocate_response(remaining, egui::Sense::click());
                if response.clicked() {
                    cleared = true;
                }
            }
        });

        features.renaming = renaming;
        let mut acted = false;
        if let Some((id, typed)) = renamed {
            features.renaming = None;
            if let Some(typed) = typed {
                acted = features.rename(id, &typed);
            }
        }

        if let Some((id, modifiers)) = clicked {
            features.click_row(id, modifiers);
        } else if cleared {
            features.select(None);
        }

        let row_action = pending.borrow_mut().take();
        acted |= row_action.is_some();
        match row_action {
            Some(RowAction::Rename(id)) => {
                let typed = features.features.get(&id).map(Feature::label).unwrap_or_default();
                features.renaming = Some(Renaming { id, typed, had_focus: false });
            }
            Some(RowAction::Delete(id)) => features.delete_feature(id),
            Some(RowAction::DeleteSelection) => {
                let ids = features.selection.clone();
                features.delete_features(&ids);
            }
            Some(RowAction::RollBackTo(at)) => features.roll_back_to(at),
            Some(RowAction::Move(id, target)) => {
                features.move_to(id, target);
            }
            None => {}
        }

        // A selection alone is not an edit: it would make the undo checkpoint and `map_sync`
        // serialize the whole map for nothing.
        was_edited || acted
    }

    fn undo_redo_shortcuts(
        actions: Res<crate::common::keybind::Actions>,
        mut features: ResMut<FeatureTimeline>,
        mut metadata: ResMut<MapMetadata>,
    ) {
        let chords = chords(&actions);
        if chords.redo {
            features.redo(&mut metadata);
        } else if chords.undo {
            features.undo(&mut metadata);
        }
    }

    // `pub(crate)` so tests elsewhere can drive it.
    pub(crate) fn sync_entities(mut features: ResMut<Self>, palette: Option<Res<Palette>>, mut commands: Commands) {
        // Entity bookkeeping is not an edit. Marked as a change, the timeline would read as edited every
        // frame, to the undo checkpoint and `map_sync`'s pre-filter alike.
        let edited = features.is_changed();
        let repainted_roles = palette.as_ref().is_some_and(|palette| palette.is_changed());
        let features = features.bypass_change_detection();
        // Adopting a map replaces the timeline, its palette included.
        if let Some(palette) = palette.filter(|palette| (edited || repainted_roles) && features.palette != **palette) {
            features.palette = palette.clone();
        }
        for entity in features.pending_despawns.drain(..) {
            commands.entity(entity).despawn();
        }
        // Here rather than per edit, since renaming, moving, deleting and undoing all change it.
        let repainted = if edited || repainted_roles { features.hand_out_materials() } else { Vec::new() };
        if !repainted.is_empty() {
            // A Mirror's copies are painted as their sources are.
            let mut affected = features.with_descendants(repainted.iter().copied());
            affected.retain(|id| repainted.contains(id) || features.features[id].object.as_mirror().is_some());
            features.evaluate(Some(&affected.iter().copied().collect()));
            features.apply_standing(&affected, &mut commands);
        }

        let shown = features.shown_len();
        for i in 0..features.feature_order.len() {
            let id = features.feature_order[i];
            let should_exist = i < shown;
            // A field that has never resolved would stand the feature at 0, so it waits until one has.
            let needs_spawn = should_exist
                && features.features.get(&id).is_some_and(|a| {
                    a.object.entity().is_none() && a.object.fields().iter().all(|field| field.has_value())
                });

            if needs_spawn {
                features.entity_generation += 1;
                let mut feature = features.features.remove(&id).unwrap();
                feature.object.resolve_references(&features.features);
                let entity = commands.spawn(FeatureTag { feature_id: id._id }).id();
                feature.object.set_entity(Some(entity));
                feature.object.apply_to_entity(&mut commands, entity);
                features.features.insert(id, feature);
            } else if !should_exist {
                if let Some(mut feature) = features.features.remove(&id) {
                    if let Some(entity) = feature.object.entity() {
                        commands.entity(entity).despawn();
                        feature.object.set_entity(None);
                        features.entity_generation += 1;
                    }
                    features.features.insert(id, feature);
                }
            }
        }
    }

    fn handle_edits(
        mut features: ResMut<FeatureTimeline>,
        mut edit_events: MessageReader<EditEvent>,
        mut commands: Commands,
    ) {
        // Not the whole selection: the rest of it was not edited.
        let edited: Vec<FeatureId> = edit_events.read().map(|event| event.feature_id).collect();
        if edited.is_empty() { return; }
        let affected = features.refresh_edited(edited);
        features.apply_standing(&affected, &mut commands);
    }

    fn apply_standing(&mut self, ids: &[FeatureId], commands: &mut Commands) {
        for id in ids {
            let Some(feature) = self.features.get_mut(id) else { continue };
            if let Some(entity) = feature.object.entity() {
                feature.object.apply_to_entity(commands, entity);
            }
        }
    }

    /// Evaluates `edited` and what is built on them, and returns those in list order. An edited row
    /// may have been renamed or removed, and the plan after the edit no longer links the features
    /// that read its old name, so every feature whose fields read a name is evaluated too.
    fn refresh_edited(&mut self, edited: Vec<FeatureId>) -> Vec<FeatureId> {
        let rows_edited = edited.iter().any(|id| self.features.get(id).is_some_and(|feature| feature.object.variables().is_some()));
        let readers = self
            .features
            .iter()
            .filter(|(_, feature)| rows_edited && feature.object.fields().iter().any(|field| !field.reads().is_empty()))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        let affected = self.with_descendants(edited.into_iter().chain(readers));
        self.evaluate(Some(&affected.iter().copied().collect()));
        affected
    }

    fn draw_affected_gizmos(features: Res<FeatureTimeline>, mut gizmos: Gizmos) {
        let Some(affected) = &features.selection_affected else { return; };
        for id in affected {
            if let Some(feature) = features.features.get(id) {
                feature.object.debug_gizmos(&mut gizmos);
                for copy in feature.object.standing_copies() {
                    copy.object.debug_gizmos(&mut gizmos);
                }
            }
        }
        for selected in features.selection.iter().filter_map(|id| features.features.get(id)) {
            selected.object.selected_gizmos(&mut gizmos);
        }
    }
}

impl FeatureId {
    pub fn new() -> Self {
        FeatureId { _id: 0 }
    }

    pub fn from_raw(id: u64) -> Self {
        FeatureId { _id: id }
    }

    pub fn _id(&self) -> u64 {
        self._id
    }
}

impl std::fmt::Display for FeatureId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self._id)
    }
}

// A node in a DAG: a feature may depend on earlier features. Disjoint graphs are fine.
#[derive(Serialize, Deserialize)]
pub struct Feature {
    id: FeatureId,
    /// What expressions read it by. Never empty: a feature made or read without one is given
    /// [`default_name`].
    #[serde(default)]
    name: String,
    object: Box<dyn FeatureTrait>,
}

/// A point key as a member chain. The cuboid keys lose their suffixes (`bottom_plane_center` is
/// `bottom_center`, `front_bottom_left_corner` is `front_bottom_left`), and a numbered point
/// (`node#3`, `corner#3`) is an index.
pub fn key_chain(key: &str) -> Option<Vec<birdbrain::Member>> {
    use birdbrain::Member;
    let named = |name: &str| Member::Name(name.to_string());
    // A box's centroid is its center, which its empty key also gives.
    if key.is_empty() || key == "centroid" {
        return Some(vec![named("center")]);
    }
    if let Some((_, rest)) = key.split_once('#') {
        let (number, after) = rest.split_once('.').map_or((rest, None), |(number, after)| (number, Some(after)));
        let mut chain = vec![Member::Index(number.parse().ok()?)];
        chain.extend(after.map(named));
        return Some(chain);
    }
    let name = key
        .strip_suffix("_plane_center")
        .map(|side| format!("{side}_center"))
        .or_else(|| key.strip_suffix("_edge_center").map(|edge| format!("{edge}_edge")))
        .or_else(|| key.strip_suffix("_corner").map(str::to_string))
        .unwrap_or_else(|| key.to_string());
    Some(vec![Member::Name(name)])
}

/// A feature's kind and id, as an expression can write it plainly: `room_12`, `point_light_3`.
pub fn default_name(type_key: &str, id: FeatureId) -> String {
    let kind = match type_key {
        "global_point" => "point",
        key => key.strip_prefix("editor_").or_else(|| key.strip_prefix("grackle_")).unwrap_or(key),
    };
    format!("{kind}_{id}")
}

impl Feature {

    pub fn label(&self) -> String {
        self.name.clone()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// How an expression reads its point `key`: `hall.min`, `` `Main Hall`.max ``, `route[3]`.
    pub fn member_expression(&self, key: &str) -> Option<String> {
        let chain = self.object.member_chain(key)?;
        let name = birdbrain::written_name(&self.name);
        Some(match self.is_one_point() {
            true => name,
            false => format!("{name}{}", birdbrain::chain_text(&chain)),
        })
    }

    /// Its points under its name; a feature whose one point is its center is that point.
    pub fn binding(&self) -> birdbrain::Bound {
        let mut members = self.object.members();
        match self.is_one_point() {
            true => birdbrain::Bound::Value(members.pop_first().expect("one point").1),
            false => birdbrain::Bound::Object(members),
        }
    }

    fn is_one_point(&self) -> bool {
        let keys = self.object.available_point_keys();
        matches!(keys.as_slice(), [(key, _)] if key.is_empty())
    }

    /// It stands where it last resolved.
    pub fn icon(&self) -> &'static str {
        self.object().tool().map_or(icons::FALLBACK, |tool| tool.icon())
    }

    pub fn is_broken(&self) -> bool {
        self.object.point_refs().iter().any(|point| point.unresolved.is_some())
    }

    pub fn id(&self) -> FeatureId {
        self.id
    }

    pub fn object(&self) -> &dyn FeatureTrait {
        &*self.object
    }

    pub fn object_mut(&mut self) -> &mut dyn FeatureTrait {
        &mut *self.object
    }

    pub fn get_point(&self, key: &str) -> Result<Vec3, PointResolutionError> {
        self.object.get_point(key)
    }
    
    pub fn type_name(&self) -> String {
        self.object.type_name()
    }
    
    pub fn type_name_with_id(&self) -> String {
        format!("{} {}", self.object.type_name(), self.id)
    }

    /// Asked of the feature every time rather than cached, so no edit can leave it stale.
    pub fn parents(&self) -> Vec<FeatureId> {
        self.object.parent_ids()
    }
}

/// One axis of a point: a coordinate, or an offset from the referenced point, in meters. Either may
/// be an expression; a literal is written to the file as a number.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub enum AxisRef {
    Absolute(crate::common::field::Field<f32>),
    Relative(crate::common::field::Field<f32>),
}

impl AxisRef {
    pub fn absolute(value: f32) -> Self {
        AxisRef::Absolute(crate::common::field::Field::of(&value))
    }

    pub fn relative(value: f32) -> Self {
        AxisRef::Relative(crate::common::field::Field::of(&value))
    }

    pub fn resolve_with_base(&self, base: Option<f32>) -> Result<f32, PointResolutionError> {
        match self {
            AxisRef::Absolute(_) => Ok(self.value()),
            AxisRef::Relative(_) => Ok(base.ok_or(PointResolutionError::NoSuchReferent)? + self.value()),
        }
    }

    pub fn field(&self) -> &crate::common::field::Field<f32> {
        match self {
            AxisRef::Absolute(field) | AxisRef::Relative(field) => field,
        }
    }

    pub fn field_mut(&mut self) -> &mut crate::common::field::Field<f32> {
        match self {
            AxisRef::Absolute(field) | AxisRef::Relative(field) => field,
        }
    }

    /// An expression that has never resolved counts as 0.
    pub fn value(&self) -> f32 {
        self.field().value().unwrap_or(0.0)
    }

    /// Replaces an expression with the number, as a drag does.
    pub fn set_value(&mut self, value: f32) {
        *self.field_mut() = crate::common::field::Field::of(&value);
    }

    /// Adds `by` to a number, or to an expression by wrapping it, so a rebase keeps what it reads.
    pub fn shift(&mut self, by: f32) {
        if self.field().literal().is_some() {
            self.set_value(self.value() + by);
            return;
        }
        if by == 0.0 {
            return;
        }
        let inner = self.field().expression().unwrap_or(self.field().source()).to_owned();
        let (sign, amount) = if by < 0.0 { ('-', -by) } else { ('+', by) };
        self.field_mut().set_source(format!("=({inner}) {sign} {amount}"));
    }

    pub fn into_absolute(&mut self, base: f32) {
        *self = AxisRef::Absolute(self.field().clone());
        self.shift(base);
    }

    pub fn into_relative(&mut self, base: f32) {
        *self = AxisRef::Relative(self.field().clone());
        self.shift(-base);
    }

    /// Writes `world` as a coordinate, or as an offset from `base`.
    pub fn set_world(&mut self, world: f32, base: Option<f32>) {
        let value = match self {
            AxisRef::Absolute(_) => world,
            AxisRef::Relative(_) => world - base.unwrap_or(0.0),
        };
        self.set_value(value);
    }

    pub fn is_relative(&self) -> bool {
        matches!(self, AxisRef::Relative(_))
    }
}

/// A point of a point ref's own feature, offered as its base by
/// [`PointRef::editor_ui_with_own`]. `active` is whether it is the base now.
pub struct OwnBase<'a> {
    pub label: &'a str,
    pub point: Vec3,
    pub active: &'a mut bool,
}

/// How a click in the viewport reaches a feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickedBy {
    /// Its walls, seen from the air inside its volumes, so it never hides what stands in it.
    Walls,
    /// Its pick boxes from outside only: a camera inside one would pick it with every click.
    Outside,
    /// Its pick boxes from either side, or near its point: a point-like feature.
    Marker,
    Nothing,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct PointRef {
    /// What the relative axes are measured from: an expression such as `=hall.bottom_center`.
    /// Without one, a relative axis is measured from whatever its feature passes `resolve_from`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Box<crate::common::field::Field<Vec3>>>,
    pub x: AxisRef,
    pub y: AxisRef,
    pub z: AxisRef,
    #[serde(skip)]
    pub(crate) resolved_reference: Option<Vec3>,
    /// A failed resolve leaves its feature where it was, so this is the only sign.
    #[serde(skip)]
    pub(crate) unresolved: Option<PointResolutionError>,
}

impl PointRef {
    pub fn absolute(x: f32, y: f32, z: f32) -> Self {
        Self {
            base: None,
            x: AxisRef::absolute(x),
            y: AxisRef::absolute(y),
            z: AxisRef::absolute(z),
            resolved_reference: None,
            unresolved: None,
        }
    }

    /// Measured from `expression`, a whole point such as `hall.min`, by these offsets. It has no
    /// value until the map is evaluated.
    pub fn reading(expression: &str, dx: f32, dy: f32, dz: f32) -> Self {
        Self {
            base: Some(Box::new(crate::common::field::Field::new(format!("={expression}")))),
            x: AxisRef::relative(dx),
            y: AxisRef::relative(dy),
            z: AxisRef::relative(dz),
            resolved_reference: None,
            unresolved: None,
        }
    }

    /// With its base already standing at `at`, so it resolves before the map is evaluated.
    pub fn based_at(mut self, at: Vec3) -> Self {
        if let Some(base) = &mut self.base {
            **base = crate::common::field::Field::known(base.source().to_owned(), at);
        }
        self.resolved_reference = Some(at);
        self
    }

    /// On the point `key` of `feature`, read by name, with every axis relative and no offset.
    pub fn on(features: &HashMap<FeatureId, Feature>, feature: FeatureId, key: &str) -> Self {
        let mut point = Self::absolute(0.0, 0.0, 0.0);
        if let Some(found) = features.get(&feature)
            && let Some(expression) = found.member_expression(key)
        {
            let at = found.object.get_point(key).unwrap_or(Vec3::ZERO);
            point = Self::reading(&expression, 0.0, 0.0, 0.0);
            point.set_base(&expression, at);
        }
        point
    }

    pub fn resolve(&mut self, features: &HashMap<FeatureId, Feature>) -> Result<Vec3, PointResolutionError> {
        let result = self.resolve_against(features);
        self.unresolved = result.err();
        result
    }

    /// The feature and point key its base reads, when the base is exactly one of the points of a
    /// feature in `among`.
    pub fn reads_point(&self, features: &HashMap<FeatureId, Feature>, among: &[FeatureId]) -> Option<(FeatureId, String)> {
        let expression = self.base.as_ref()?.source().strip_prefix('=')?.trim();
        among.iter().filter_map(|id| Some((*id, features.get(id)?))).find_map(|(id, feature)| {
            let written = birdbrain::written_name(feature.name());
            let rest = expression.strip_prefix(written.as_str())?;
            if !(rest.is_empty() || rest.starts_with(['.', '['])) {
                return None;
            }
            let key = feature
                .object
                .available_point_keys()
                .into_iter()
                .map(|(key, _)| key)
                .chain([String::new()])
                .find(|key| feature.member_expression(key).as_deref() == Some(expression))?;
            Some((id, key))
        })
    }

    /// Keeps where the relative axes resolve while their base moves to `to`.
    fn rebase(&mut self, to: Vec3) {
        let old = self.resolved_reference.unwrap_or(to);
        for (axis, old, new) in [(&mut self.x, old.x, to.x), (&mut self.y, old.y, to.y), (&mut self.z, old.z, to.z)] {
            if axis.is_relative() {
                axis.shift(old - new);
            }
        }
        self.resolved_reference = Some(to);
    }

    /// For a base that is not a feature's point, such as a room's own min.
    pub fn resolve_from(&mut self, base: Vec3) -> Vec3 {
        self.resolved_reference = Some(base);
        self.unresolved = None;
        Vec3::new(
            self.x.resolve_with_base(Some(base.x)).unwrap_or(base.x),
            self.y.resolve_with_base(Some(base.y)).unwrap_or(base.y),
            self.z.resolve_with_base(Some(base.z)).unwrap_or(base.z),
        )
    }

    fn resolve_against(&mut self, _features: &HashMap<FeatureId, Feature>) -> Result<Vec3, PointResolutionError> {
        let base = self.base.as_ref().map(|base| base.value().ok_or(PointResolutionError::NoSuchPoint)).transpose()?;
        self.resolved_reference = base;
        Ok(Vec3::new(
            self.x.resolve_with_base(base.map(|b| b.x))?,
            self.y.resolve_with_base(base.map(|b| b.y))?,
            self.z.resolve_with_base(base.map(|b| b.z))?,
        ))
    }

    /// Writes one axis so it resolves to `world`, however that axis is stored. False for an axis that
    /// is not 0, 1 or 2.
    pub fn drag_axis(&mut self, axis: u8, world: f32) -> bool {
        let base = self.resolved_reference.map(|b| match axis {
            0 => b.x, 1 => b.y, _ => b.z,
        });
        let axis_ref = match axis {
            0 => &mut self.x,
            1 => &mut self.y,
            2 => &mut self.z,
            _ => return false,
        };
        axis_ref.set_world(world, base);
        true
    }

    /// The base, if any, then the three axes.
    pub fn fields(&self) -> Vec<&dyn crate::common::field::AnyField> {
        let base = self.base.iter().map(|base| &**base as &dyn crate::common::field::AnyField);
        let axes: [&dyn crate::common::field::AnyField; 3] = [self.x.field(), self.y.field(), self.z.field()];
        base.chain(axes).collect()
    }

    pub fn fields_mut(&mut self) -> Vec<&mut dyn crate::common::field::AnyField> {
        let base = self.base.iter_mut().map(|base| &mut **base as &mut dyn crate::common::field::AnyField);
        let axes: [&mut dyn crate::common::field::AnyField; 3] = [self.x.field_mut(), self.y.field_mut(), self.z.field_mut()];
        base.chain(axes).collect()
    }

    /// Measures the relative axes from `expression`, a whole point such as `hall.min`, keeping
    /// where the point stands as long as `at` is where that expression is now.
    pub fn set_base(&mut self, expression: &str, at: Vec3) {
        self.rebase(at);
        self.base = Some(Box::new(crate::common::field::Field::known(format!("={expression}"), at)));
    }

    pub fn editor_ui(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        features: &HashMap<FeatureId, Feature>,
        prior_feature_order: &[FeatureId],
        retarget_request: &mut Option<String>,
    ) -> bool {
        self.editor_ui_with_own(ui, label, features, prior_feature_order, retarget_request, None)
    }

    /// [`Self::editor_ui`], also offering `own` — a point of the feature this
    /// belongs to — as a base, which no other feature can name.
    pub fn editor_ui_with_own(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        features: &HashMap<FeatureId, Feature>,
        prior_feature_order: &[FeatureId],
        retarget_request: &mut Option<String>,
        own: Option<OwnBase>,
    ) -> bool {
        // Scoped by label: egui's automatic ids count every widget drawn before them, so a
        // feature's warning appearing above as a value changes would move focus to another field.
        ui.push_id(("point_ref", label), |ui| self.point_ui(ui, label, features, prior_feature_order, retarget_request, own)).inner
    }

    fn point_ui(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        features: &HashMap<FeatureId, Feature>,
        prior_feature_order: &[FeatureId],
        retarget_request: &mut Option<String>,
        mut own: Option<OwnBase>,
    ) -> bool {
        let mut changed = false;

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(label).strong());
            // In egui's emoji-icon-font, which proportional text falls back to; `⊕` is only in the
            // monospace font and drew as a missing glyph.
            if ui.small_button("⌖").on_hover_text(get!("tools.retarget")).clicked() {
                *retarget_request = Some(label.to_string());
            }
        });
        if let Some(error) = self.unresolved {
            ui.colored_label(BROKEN, unresolved_text(error));
        }

        let own_active = own.as_ref().is_some_and(|own| *own.active);
        let read = self.reads_point(features, prior_feature_order);
        let ref_label = match (&own, &read) {
            (Some(own), _) if own_active => own.label.to_string(),
            (_, Some((id, _))) => features[id].label(),
            _ if self.base.is_some() => get!("editor.point_ref.expression"),
            _ => get!("editor.point_ref.none"),
        };

        enum Target { Absolute, Own, Feature(FeatureId) }
        let mut target = None;

        egui::ComboBox::from_id_salt(format!("{}_ref", label))
            .selected_text(&ref_label)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                let absolute = self.base.is_none() && !own_active;
                if ui.selectable_label(absolute, get!("editor.point_ref.none")).clicked() && !absolute {
                    target = Some(Target::Absolute);
                }
                if let Some(own) = &own
                    && ui.selectable_label(own_active, own.label).clicked() && !own_active
                {
                    target = Some(Target::Own);
                }
                for &id in prior_feature_order {
                    if let Some(feature) = features.get(&id) {
                        let is_selected = read.as_ref().is_some_and(|(read, _)| *read == id);
                        if ui.selectable_label(is_selected, feature.label()).clicked() && !is_selected {
                            target = Some(Target::Feature(id));
                        }
                    }
                }
            });

        let mut chosen = None;
        match target {
            Some(Target::Absolute) => {
                let old_base = self.resolved_reference.unwrap_or(Vec3::ZERO);
                for (axis, base_val) in [(&mut self.x, old_base.x), (&mut self.y, old_base.y), (&mut self.z, old_base.z)] {
                    if axis.is_relative() {
                        axis.into_absolute(base_val);
                    }
                }
                self.base = None;
                self.resolved_reference = None;
                changed = true;
            }
            Some(Target::Own) => {
                if let Some(own) = &own {
                    self.rebase(own.point);
                }
                self.base = None;
                changed = true;
            }
            // A key belongs to one feature: "min" means nothing to a spawn.
            Some(Target::Feature(id)) => {
                let key = read.as_ref().map(|(_, key)| key.clone()).filter(|key| features[&id].object.get_point(key).is_ok());
                chosen = Some((id, key.or_else(|| features[&id].object.available_point_keys().into_iter().next().map(|(key, _)| key)).unwrap_or_default()));
            }
            None => {}
        }
        if let Some(own) = &mut own
            && target.is_some()
        {
            *own.active = matches!(target, Some(Target::Own));
        }

        // Only when it reads a feature's point and that feature has several.
        if chosen.is_none()
            && let Some((ref_id, key)) = &read
            && let Some(ref_feature) = features.get(ref_id)
            && ref_feature.object.point_count() > 1
        {
            let current_display = ref_feature.object.point_label(key).unwrap_or_else(|| get!("editor.point_ref.default"));
            egui::ComboBox::from_id_salt(format!("{}_key", label))
                .selected_text(current_display)
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for (option, display) in &ref_feature.object.available_point_keys() {
                        if ui.selectable_label(key == option, display).clicked() && key != option {
                            chosen = Some((*ref_id, option.clone()));
                        }
                    }
                });
        }
        if let Some((id, key)) = chosen
            && let Some(feature) = features.get(&id)
            && let Some(expression) = feature.member_expression(&key)
        {
            self.set_base(&expression, feature.object.get_point(&key).unwrap_or(Vec3::ZERO));
            changed = true;
        }

        if let Some(base) = &mut self.base {
            ui.horizontal(|ui| {
                ui.label(get!("editor.point_ref.base"));
                let mut text = base.source().to_owned();
                let edit = egui::TextEdit::singleline(&mut text).id(ui.id().with("base")).font(egui::TextStyle::Monospace).desired_width(160.0);
                if ui.add(edit).changed() {
                    base.set_source(text);
                    changed = true;
                }
                if let Some(at) = base.value() {
                    let shown = format!("({}, {}, {})", crate::common::expression::short(at.x as f64), crate::common::expression::short(at.y as f64), crate::common::expression::short(at.z as f64));
                    ui.label(egui::RichText::new(shown).monospace().weak());
                }
            });
        }

        let has_ref = self.base.is_some() || own.as_ref().is_some_and(|own| *own.active);
        let base = self.resolved_reference.unwrap_or(Vec3::ZERO);
        changed |= axis_row(ui, &mut self.x, "X", has_ref, base.x);
        changed |= axis_row(ui, &mut self.y, "Y", has_ref, base.y);
        changed |= axis_row(ui, &mut self.z, "Z", has_ref, base.z);

        changed
    }

    /// A taxicab path from the reference to the resolved point: X, then Z, then Y.
    pub fn debug_gizmos(&self, _resolved: Vec3, gizmos: &mut Gizmos) {
        let Some(base) = self.resolved_reference else { return; };
        const DASH: f32 = 0.15;
        const GAP: f32 = 0.1;

        let segments: [(&AxisRef, Vec3, Color); 3] = [
            (&self.x, Vec3::X, Color::srgb_u8(255, 80, 80)),
            (&self.z, Vec3::Z, Color::srgb_u8(80, 80, 255)),
            (&self.y, Vec3::Y, Color::srgb_u8(80, 255, 80)),
        ];

        let mut cursor = base;
        for (axis_ref, unit, color) in segments {
            if axis_ref.is_relative() {
                let offset = axis_ref.value();
                if offset.abs() < f32::EPSILON { continue; }
                let next = cursor + unit * offset;
                dashed_line(gizmos, cursor, next, color, DASH, GAP);
                cursor = next;
            }
        }
    }
}

const FEATURE_LIST_MIN_HEIGHT: f32 = 96.0;

/// The prop editor's color for a broken feature.
pub(crate) const BROKEN: egui::Color32 = egui::Color32::from_rgb(230, 130, 80);

fn unresolved_text(error: PointResolutionError) -> String {
    match error {
        PointResolutionError::NoSuchReferent => get!("editor.point_ref.missing_feature"),
        PointResolutionError::NoSuchPoint => get!("editor.point_ref.missing_point"),
        PointResolutionError::PropagatedError | PointResolutionError::Other => get!("editor.point_ref.unresolved"),
    }
}
const FEATURE_EDITOR_MIN_HEIGHT: f32 = 120.0;

/// Half, but never below the list's own minimum.
fn feature_editor_default_height(available: f32) -> f32 {
    let range = feature_editor_height_range(available);
    (available * 0.5).clamp(range.min, range.max)
}

/// The maximum is never below the minimum, so the range does not invert in a short panel.
fn feature_editor_height_range(available: f32) -> egui::Rangef {
    let min = FEATURE_EDITOR_MIN_HEIGHT.min(available);
    let max = (available - FEATURE_LIST_MIN_HEIGHT).max(min);
    egui::Rangef::new(min, max)
}

pub const FEATURE_EDITOR_PADDING: f32 = 8.0;

/// A margin and taller rows for a feature's own editor. The scroll area is inside the padding, or a
/// room's eight rows run off the bottom.
fn feature_editor_frame<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(egui::Margin::same(FEATURE_EDITOR_PADDING as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(
                FEATURE_EDITOR_PADDING,
                FEATURE_EDITOR_PADDING * 0.75,
            );
            ui.spacing_mut().interact_size.y = 22.0;
            ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(80.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, add_contents)
                .inner
        })
        .inner
}

fn axis_row(ui: &mut egui::Ui, axis_ref: &mut AxisRef, label: &str, has_ref: bool, base_val: f32) -> bool {
    let mut changed = false;
    // Its own id, so the unresolved line above appearing does not move focus between axes.
    ui.push_id(label, |ui| ui.horizontal(|ui| {
        let mut is_rel = axis_ref.is_relative();
        if ui.add_enabled(has_ref, egui::Checkbox::new(&mut is_rel, "")).changed() {
            if is_rel {
                axis_ref.into_relative(base_val);
            } else {
                axis_ref.into_absolute(base_val);
            }
            changed = true;
        }
        changed |= crate::common::field_edit::number_edit(ui, axis_ref.field_mut(), label, crate::common::field_edit::Look::meters());
    }));
    changed
}

fn dashed_line(gizmos: &mut Gizmos, start: Vec3, end: Vec3, color: Color, dash: f32, gap: f32) {
    let dir = end - start;
    let len = dir.length();
    if len < 0.001 { return; }
    let norm = dir / len;
    let mut t = 0.0;
    while t < len {
        let dash_end = (t + dash).min(len);
        gizmos.line(start + norm * t, start + norm * dash_end, color);
        t = dash_end + gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::global_point::GlobalPoint;

    #[test]
    fn an_equal_component_is_not_written_again() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let entity = world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();
        world.clear_trackers();
        let write = move |value: Transform| move |mut commands: Commands| insert_if_changed(&mut commands.entity(entity), value);
        world.run_system_once(write(Transform::from_xyz(1.0, 2.0, 3.0))).unwrap();
        assert!(!world.entity(entity).get_ref::<Transform>().unwrap().is_changed());
        world.run_system_once(write(Transform::from_xyz(4.0, 2.0, 3.0))).unwrap();
        assert!(world.entity(entity).get_ref::<Transform>().unwrap().is_changed());
        assert_eq!(world.get::<Transform>(entity).unwrap().translation.x, 4.0);
    }

    fn x_of(timeline: &FeatureTimeline, id: FeatureId) -> Option<f32> {
        timeline.get_feature(&id).map(|f| f.object().get_point("").unwrap().x)
    }

    fn move_to_x(timeline: &mut FeatureTimeline, id: FeatureId, x: f32) {
        let feature = timeline.features_mut().get_mut(&id).unwrap();
        feature.object_mut().get_point_ref_mut("location").unwrap().x = AxisRef::absolute(x);
        feature.object_mut().resolve_references(&HashMap::new());
    }

    /// Breaks if a Mirror's copy keeps the old kind's entity, or if the change is not one undo step.
    #[test]
    fn a_transmogrified_source_rebuilds_its_mirror_and_undoes_in_one_step() {
        use crate::editor::editor_room::EditorRoom;
        use crate::editor::mirror::Mirror;
        use crate::tool::Tools;

        let mut timeline = FeatureTimeline::default();
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(
            PointRef::absolute(2.0, 0.0, -1.0),
            PointRef::absolute(6.0, 3.0, 1.0),
        )));
        let mirror = timeline.apply_feature(Box::new(Mirror::new(PointRef::absolute(0.0, 0.0, 0.0)).with_sources(vec![room])));
        let mut world = World::new();
        for id in [room, mirror] {
            let entity = world.spawn_empty().id();
            timeline.features_mut().get_mut(&id).unwrap().object_mut().set_entity(Some(entity));
        }
        let old_entities: Vec<Entity> = [room, mirror].iter().filter_map(|id| timeline.get_feature(id).unwrap().object().entity()).collect();
        timeline.resolve_all();
        timeline.checkpoint(&MapMetadata::default());

        assert!(timeline.transmogrify(room, &Tools::Trigger));
        timeline.resolve_all();
        for id in [room, mirror] {
            assert_eq!(timeline.get_feature(&id).unwrap().object().entity(), None, "{id:?} is stood up again");
        }
        assert!(old_entities.iter().all(|entity| timeline.pending_despawns.contains(entity)));
        let copies = timeline.get_feature(&mirror).unwrap().object().standing_copies();
        assert!(!copies.is_empty() && copies.iter().all(|copy| copy.object.type_key() == "trigger"));

        timeline.undo(&mut MapMetadata::default());
        assert_eq!(timeline.get_feature(&room).unwrap().object().type_key(), "editor_room");
        let copies = timeline.get_feature(&mirror).unwrap().object().standing_copies();
        assert!(copies.iter().all(|copy| copy.object.type_key() == "editor_room"));
    }

    /// An un-checkpointed edit must be taken back by undo first rather than skipped.
    #[test]
    fn undo_and_redo_walk_whole_map_checkpoints() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.checkpoint(&MapMetadata::default());
        move_to_x(&mut timeline, a, 2.0);
        move_to_x(&mut timeline, a, 3.0);
        timeline.checkpoint(&MapMetadata::default());
        move_to_x(&mut timeline, a, 4.0);

        timeline.undo(&mut MapMetadata::default());
        assert_eq!(x_of(&timeline, a), Some(3.0), "the unrecorded edit is what undo takes back");
        timeline.undo(&mut MapMetadata::default());
        assert_eq!(x_of(&timeline, a), Some(1.0), "a whole gesture is one step");
        timeline.redo(&mut MapMetadata::default());
        timeline.redo(&mut MapMetadata::default());
        assert_eq!(x_of(&timeline, a), Some(4.0));
    }

    /// Breaks if an idle Features panel reports a change: the panel marks the
    /// timeline only on that answer, or the checkpoint serializes every frame.
    #[test]
    fn the_features_panel_left_alone_changes_nothing() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.apply_feature(Box::new(GlobalPoint::new(2.0, 0.0, 0.0)));
        timeline.select(Some(a));

        let ctx = egui::Context::default();
        let mut events = Vec::new();
        let mut retarget = None;
        // Several frames: egui lays out on the first and settles on the second.
        for frame in 0..3 {
            let mut touched = false;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                touched = FeatureTimeline::ui(ui, &mut timeline, &mut events, &mut retarget);
            });
            // Nothing renders here, so the font atlas is discarded on purpose.
            output.textures_delta.clear();
            assert!(!touched, "frame {frame} of an idle Features panel reported a change");
        }
        assert!(events.is_empty());
        assert_eq!(timeline.selected_feature, Some(a));
    }

    #[test]
    fn a_dragged_feature_stops_against_what_it_names_and_what_names_it() {
        use crate::editor::editor_room::EditorRoom;
        let (mut timeline, [a, b, c, d]) = four_points();
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(timeline.point(b, "", Vec3::ZERO), timeline.point(c, "", Vec3::ZERO))));

        assert!(timeline.move_to(room, 0));
        assert_eq!(timeline.feature_order(), &[a, b, c, room, d], "stopped just under its last corner");
        assert!(!timeline.move_to(room, 1), "already as high as it can go");

        assert!(timeline.move_to(b, 4));
        assert_eq!(timeline.feature_order(), &[a, c, b, room, d], "stopped just above its room");
        assert!(timeline.move_to(c, 4));
        assert_eq!(timeline.feature_order(), &[a, b, c, room, d]);
        assert!(!timeline.move_to(c, 4), "already as low as it can go");

        assert!(timeline.move_to(d, 0), "nothing pins an unrelated feature");
        assert_eq!(timeline.feature_order(), &[d, a, b, c, room]);
    }

    /// A feature with one field, standing in for the features that will have them.
    #[derive(Serialize, Deserialize)]
    struct Tall {
        height: crate::common::field::Field<f32>,
        #[serde(skip)]
        resolved: Option<f32>,
    }

    #[typetag::serde(name = "test_tall")]
    impl FeatureTrait for Tall {
        fn get_point(&self, _: &str) -> Result<Vec3, PointResolutionError> {
            self.resolved.map(|height| Vec3::Y * height).ok_or(PointResolutionError::NoSuchPoint)
        }
        fn editor_ui(&mut self, _: &mut egui::Ui, _: &HashMap<FeatureId, Feature>, _: &[FeatureId], _: &mut Option<String>) -> bool { false }
        fn type_name(&self) -> String { "Tall".into() }
        fn type_key(&self) -> &'static str { "test_tall" }
        fn debug_gizmos(&self, _: &mut Gizmos) {}
        fn entity(&self) -> Option<Entity> { None }
        fn set_entity(&mut self, _: Option<Entity>) {}
        fn apply_to_entity(&mut self, _: &mut Commands, _: Entity) {}
        fn resolve_references(&mut self, _: &HashMap<FeatureId, Feature>) {}
        fn parent_ids(&self) -> Vec<FeatureId> { Vec::new() }
        fn available_point_keys(&self) -> Vec<(String, String)> { Vec::new() }
        fn reference_points_for_ray(&self, _: &Ray3d) -> Vec<(String, Vec3)> { Vec::new() }
        fn fields(&self) -> Vec<&dyn crate::common::field::AnyField> { vec![&self.height] }
        fn resolve_fields(&mut self, scope: &birdbrain::Scope) -> Result<(), crate::common::field::FieldError> {
            self.resolved = Some(self.height.resolve(scope)?);
            Ok(())
        }
    }

    fn shown(timeline: &FeatureTimeline, id: FeatureId) -> Vec<RowShown> {
        let variables = timeline.get_feature(&id).unwrap().object().variables().unwrap();
        variables.rows().iter().map(|row| variables.shown(row.id).cloned().unwrap()).collect()
    }

    #[test]
    fn rows_are_evaluated_in_order_and_report_their_problems() {
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        let first = timeline.apply_feature(Box::new(
            Variables::default().with_row("story", "4").with_row("broken", "story +").with_row("early", "later"),
        ));
        let second = timeline.apply_feature(Box::new(
            Variables::default().with_row("floors", "story * 3").with_row("hurt", "broken * 2").with_row("later", "1"),
        ));
        timeline.resolve_all();

        let [story, broken, early] = shown(&timeline, first).try_into().unwrap();
        assert_eq!(story, RowShown::Value("4".into()));
        assert!(matches!(broken, RowShown::Problem(ref text) if text.contains("(character 8)")), "{broken:?}");
        assert!(matches!(early, RowShown::Problem(ref text) if text.contains("later")), "{early:?}");
        let [floors, hurt, later] = shown(&timeline, second).try_into().unwrap();
        assert_eq!(floors, RowShown::Value("12".into()));
        assert!(matches!(hurt, RowShown::Problem(ref text) if text.contains("broken")), "{hurt:?}");
        assert_eq!(later, RowShown::Value("1".into()));
    }

    #[test]
    fn a_field_reads_the_variables_above_and_keeps_its_value_when_it_fails() {
        use crate::common::field::Field;
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        let vars = timeline.apply_feature(Box::new(Variables::default().with_row("story", "4")));
        let tall = timeline.apply_feature(Box::new(Tall { height: Field::new("=story * 2"), resolved: None }));
        let height = |timeline: &FeatureTimeline| timeline.get_feature(&tall).unwrap().object().get_point("").ok().map(|at| at.y);
        timeline.resolve_all();
        assert_eq!((height(&timeline), timeline.field_problem(tall)), (Some(8.0), None));
        assert_eq!(timeline.reorder_bounds(tall).unwrap().0, 1..=1, "it stays under the variable it reads");

        timeline.features_mut().get_mut(&vars).unwrap().object = Box::new(Variables::default().with_row("story", "nope"));
        timeline.resolve_all();
        assert_eq!(height(&timeline), Some(8.0), "a failed field keeps what it last resolved");
        assert!(timeline.field_problem(tall).is_some_and(|problem| problem.contains("story")));
    }

    /// Fails if a feature's points cannot be read by its name, quoted or plain, or a reader can be
    /// moved above the feature it reads.
    #[test]
    fn a_field_reads_another_features_points_by_name() {
        use crate::common::field::Field;
        use crate::editor::editor_room::EditorRoom;
        let mut timeline = FeatureTimeline::default();
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(
            PointRef::absolute(0.0, 0.0, 0.0),
            PointRef::absolute(4.0, 3.0, 8.0),
        )));
        assert_eq!(timeline.get_feature(&room).unwrap().name(), format!("room_{room}"));
        let tall = timeline.apply_feature(Box::new(Tall { height: Field::new(format!("=room_{room}.max.y + room_{room}.bottom_center.z")), resolved: None }));
        let height = |timeline: &FeatureTimeline| timeline.get_feature(&tall).unwrap().object().get_point("").ok().map(|at| at.y);
        timeline.resolve_all();
        assert_eq!((height(&timeline), timeline.field_problem(tall)), (Some(7.0), None));
        assert_eq!(timeline.reorder_bounds(tall).unwrap().0, 1..=1, "it stays under the room it reads");

        assert!(timeline.rename(room, "Main Hall"));
        timeline.features_mut().get_mut(&tall).unwrap().object = Box::new(Tall { height: Field::new("=`Main Hall`.front_bottom_left.z"), resolved: None });
        timeline.resolve_all();
        assert_eq!(height(&timeline), Some(8.0));
    }

    /// Fails if a picked point does not read its feature by name, follow it, or drag by its offsets.
    #[test]
    fn a_picked_point_reads_its_feature_by_name_and_drags_by_its_offsets() {
        use crate::editor::editor_room::EditorRoom;
        let mut timeline = FeatureTimeline::default();
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(
            PointRef::absolute(0.0, 0.0, 0.0),
            PointRef::absolute(4.0, 3.0, 8.0),
        )));
        assert!(timeline.rename(room, "Main Hall"));
        timeline.resolve_all();
        let mut point = PointRef::on(timeline.features_map(), room, "bottom_plane_center");
        assert_eq!(point.base.as_ref().unwrap().source(), "=`Main Hall`.bottom_center");
        point.y = AxisRef::relative(1.0);
        let light = timeline.apply_feature(Box::new(GlobalPoint::from_point_ref(point)));
        let at = |timeline: &FeatureTimeline| timeline.get_feature(&light).unwrap().object().get_point("").unwrap();
        timeline.resolve_all();
        assert_eq!(at(&timeline), Vec3::new(2.0, 1.0, 4.0));

        let moved = EditorRoom::from_point_refs(PointRef::absolute(10.0, 0.0, 0.0), PointRef::absolute(14.0, 3.0, 8.0));
        timeline.features_mut().get_mut(&room).unwrap().object = Box::new(moved);
        timeline.resolve_all();
        assert_eq!(at(&timeline), Vec3::new(12.0, 1.0, 4.0), "it follows the room");

        let point = timeline.features_mut().get_mut(&light).unwrap().object_mut().get_point_ref_mut("").unwrap();
        assert!(point.drag_axis(0, 13.0));
        assert_eq!(point.base.as_ref().unwrap().source(), "=`Main Hall`.bottom_center", "a drag leaves the base");
        timeline.resolve_all();
        assert_eq!(at(&timeline), Vec3::new(13.0, 1.0, 4.0));
    }

    /// Fails if a placed prop's parameter is not resolved in the map's scope, or keeps no value
    /// through a failed row.
    #[test]
    fn a_prop_parameter_reads_the_maps_variables() {
        use crate::editor::prop::Prop;
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        let vars = timeline.apply_feature(Box::new(Variables::default().with_row("story", "4")));
        let prop = timeline.apply_feature(Box::new(Prop::new(0.0, 0.0, 0.0).with_parameter("height", "=story * 2").with_parameter("label", "\"tall\"")));
        // Fields in name order after the rotation: height, then label.
        let given = |timeline: &FeatureTimeline| -> std::collections::BTreeMap<&str, birdbrain::Value> {
            let object = timeline.get_feature(&prop).unwrap().object();
            let values = object.own_fields().into_iter().skip(1).map(|field| field.as_any().downcast_ref::<crate::common::field::ValueField>().unwrap().value().cloned());
            ["height", "label"].into_iter().zip(values).filter_map(|(name, value)| Some((name, value?))).collect()
        };
        timeline.resolve_all();
        assert_eq!(given(&timeline).get("height"), Some(&birdbrain::Value::Number(8.0)));
        assert_eq!(given(&timeline).get("label"), Some(&birdbrain::Value::Text("tall".into())));
        assert_eq!(timeline.reorder_bounds(prop).unwrap().0, 1..=1, "it stays under the variable it reads");

        timeline.features_mut().get_mut(&vars).unwrap().object = Box::new(Variables::default().with_row("story", "nope"));
        timeline.resolve_all();
        assert_eq!(given(&timeline).get("height"), Some(&birdbrain::Value::Number(8.0)), "a failed field keeps its last value");
        assert!(timeline.field_problem(prop).is_some());
    }

    #[test]
    fn an_edit_refreshes_readers_of_a_renamed_row_and_keeps_others_problems() {
        use crate::common::field::Field;
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        let vars = timeline.apply_feature(Box::new(Variables::default().with_row("story", "4")));
        let tall = timeline.apply_feature(Box::new(Tall { height: Field::new("=story * 2"), resolved: None }));
        let typo = timeline.apply_feature(Box::new(Tall { height: Field::new("=storey"), resolved: None }));
        let point = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        timeline.resolve_all();
        assert!(timeline.field_problem(typo).is_some());

        timeline.refresh_edited(vec![point]);
        assert!(timeline.field_problem(typo).is_some(), "an unrelated edit erased the problem");

        timeline.features_mut().get_mut(&vars).unwrap().object = Box::new(Variables::default().with_row("storey", "4"));
        let affected = timeline.refresh_edited(vec![vars]);
        assert!(affected.contains(&tall), "the reader of the old name was not refreshed");
        assert!(timeline.field_problem(tall).is_some_and(|problem| problem.contains("story")));
        assert_eq!(timeline.field_problem(typo), None);

        timeline.delete_feature(vars);
        assert!(timeline.field_problem(typo).is_some(), "deleting the rows left their readers resolved");
    }

    #[test]
    fn a_point_axis_reads_a_variable() {
        use crate::common::field::Field;
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        let vars = timeline.apply_feature(Box::new(Variables::default().with_row("story", "4")));
        let mut point = GlobalPoint::new(1.0, 0.0, 2.0);
        point.get_point_ref_mut("location").unwrap().y = AxisRef::Absolute(Field::new("=story * 2"));
        let point = timeline.apply_feature(Box::new(point));
        timeline.resolve_all();
        let at = |timeline: &FeatureTimeline| timeline.get_feature(&point).unwrap().object().get_point("").unwrap();
        assert_eq!(at(&timeline), Vec3::new(1.0, 8.0, 2.0));
        assert_eq!(timeline.reorder_bounds(point).unwrap().0, 1..=1, "it stays under the variable it reads");

        timeline.features_mut().get_mut(&vars).unwrap().object = Box::new(Variables::default().with_row("story", "nope"));
        timeline.resolve_all();
        assert_eq!(at(&timeline), Vec3::new(1.0, 8.0, 2.0), "a failed axis keeps where the point last stood");
        assert!(timeline.field_problem(point).is_some());
    }

    #[test]
    fn a_feature_whose_field_never_resolved_is_not_stood_up() {
        use crate::common::field::Field;
        let mut app = App::new();
        app.init_resource::<FeatureTimeline>().add_systems(Update, FeatureTimeline::sync_entities);
        let mut point = GlobalPoint::new(1.0, 0.0, 2.0);
        point.get_point_ref_mut("location").unwrap().y = AxisRef::Absolute(Field::new("=story"));
        let id = {
            let mut timeline = app.world_mut().resource_mut::<FeatureTimeline>();
            let id = timeline.apply_feature(Box::new(point));
            timeline.resolve_all();
            id
        };
        app.update();
        let entity = |app: &App| app.world().resource::<FeatureTimeline>().get_feature(&id).unwrap().object().entity();
        assert!(entity(&app).is_none());

        {
            let mut timeline = app.world_mut().resource_mut::<FeatureTimeline>();
            let vars = crate::editor::variables::Variables::default().with_row("story", "4");
            let vars = timeline.apply_feature(Box::new(vars));
            let at = timeline.feature_order.iter().position(|f| *f == vars).unwrap();
            let moved = timeline.feature_order.remove(at);
            timeline.feature_order.insert(0, moved);
            timeline.resolve_all();
        }
        app.update();
        assert!(entity(&app).is_some(), "it stands once its field has a value");
    }

    #[test]
    fn a_field_reading_a_failed_or_later_row_names_it() {
        use crate::common::field::Field;
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        timeline.apply_feature(Box::new(Variables::default().with_row("story", "nope")));
        let mut point = GlobalPoint::new(0.0, 0.0, 0.0);
        point.get_point_ref_mut("location").unwrap().y = AxisRef::Absolute(Field::new("=story + later"));
        let point = timeline.apply_feature(Box::new(point));
        timeline.resolve_all();
        assert_eq!(timeline.field_problem(point), Some(get!("editor.features.variables.blocked", "name", "story").as_str()));

        let mut timeline = FeatureTimeline::default();
        let mut point = GlobalPoint::new(0.0, 0.0, 0.0);
        point.get_point_ref_mut("location").unwrap().y = AxisRef::Absolute(Field::new("=later"));
        let point = timeline.apply_feature(Box::new(point));
        timeline.apply_feature(Box::new(Variables::default().with_row("later", "1")));
        timeline.resolve_all();
        assert_eq!(timeline.field_problem(point), Some(get!("editor.features.variables.reads_later", "name", "later").as_str()));
    }

    #[test]
    fn an_idle_point_editor_with_an_expression_reports_no_change() {
        use crate::common::field::Field;
        let mut point = GlobalPoint::new(1.0, 0.0, 2.0);
        point.get_point_ref_mut("location").unwrap().y = AxisRef::Absolute(Field::new("=4 * 2"));
        let ctx = egui::Context::default();
        for frame in 0..3 {
            let mut touched = true;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                touched = point.editor_ui(ui, &HashMap::new(), &[], &mut None);
            });
            output.textures_delta.clear();
            assert!(!touched, "frame {frame}");
        }
    }

    #[test]
    fn a_feature_number_reads_a_variable_and_a_mirror_copy_keeps_it() {
        use crate::common::field::Field;
        use crate::editor::grackle_point_light::GracklePointLight;
        use crate::editor::mirror::Mirror;
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        timeline.apply_feature(Box::new(Variables::default().with_row("story", "4")));
        let mut light = GracklePointLight::new(1.0, 2.0, 0.0);
        light.range = Field::new("=story * 3");
        let light = timeline.apply_feature(Box::new(light));
        let mirror = timeline.apply_feature(Box::new(Mirror::new(PointRef::absolute(0.0, 0.0, 0.0)).with_sources(vec![light])));
        timeline.resolve_all();
        let fields = timeline.get_feature(&light).unwrap().object().fields();
        assert!(fields.iter().all(|field| field.has_value()));
        let copies = timeline.get_feature(&mirror).unwrap().object().standing_copies();
        let copy = copies.first().expect("the light is copied");
        let copied = copy.object.fields();
        let range = copied.last().unwrap().as_any().downcast_ref::<Field<f32>>().unwrap();
        assert_eq!(range.value(), Some(12.0));
    }

    #[test]
    fn a_rebase_keeps_an_axis_expression() {
        use crate::common::field::Field;
        let mut axis = AxisRef::Relative(Field::new("=offset"));
        axis.into_absolute(3.5);
        assert!(!axis.is_relative());
        assert_eq!(axis.field().source(), "=(offset) + 3.5");
        axis.into_relative(1.0);
        assert_eq!(axis.field().source(), "=((offset) + 3.5) - 1");
        let mut number = AxisRef::relative(2.0);
        number.into_absolute(3.0);
        assert_eq!(number.value(), 5.0);
    }

    #[test]
    fn an_axis_is_written_as_a_number_or_its_expression() {
        use crate::common::field::Field;
        assert_eq!(ron::to_string(&AxisRef::relative(101.0)).unwrap(), "Relative(101.0)");
        let expression = AxisRef::Absolute(Field::new("=story"));
        let text = ron::to_string(&expression).unwrap();
        assert_eq!(text, r#"Absolute("=story")"#);
        let read: AxisRef = ron::from_str(&text).unwrap();
        assert_eq!(read.field().source(), "=story");
        let read: AxisRef = ron::from_str("Relative(101.0)").unwrap();
        assert_eq!(read.value(), 101.0);
    }

    #[test]
    fn a_variables_feature_stays_above_the_rows_that_read_it() {
        use crate::editor::variables::Variables;
        let mut timeline = FeatureTimeline::default();
        let first = timeline.apply_feature(Box::new(Variables::default().with_row("story", "4").with_row("spare", "1")));
        let point = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let second = timeline.apply_feature(Box::new(Variables::default().with_row("floors", "story * 3")));

        assert_eq!(timeline.dependants(first), vec![second]);
        assert!(timeline.move_to(second, 0));
        assert_eq!(timeline.feature_order(), &[first, second, point], "stopped just under the row it reads");
        assert!(!timeline.move_to(first, 2), "already as low as it can go");
        assert_eq!(timeline.with_descendants([first]), vec![first, second]);
    }

    /// Fails if a rename leaves a reader on the old name or takes a name in use, or a repeated name
    /// goes unmarked.
    #[test]
    fn renaming_a_feature_rewrites_what_reads_it_and_refuses_a_taken_name() {
        use crate::editor::variables::Variables;
        let (mut timeline, [a, b, _, _]) = four_points();
        let vars = timeline.apply_feature(Box::new(Variables::default().with_row("twice", "point_0 * 2")));
        let point = timeline.point(a, "", Vec3::new(0.0, 1.0, 0.0));
        let light = timeline.apply_feature(Box::new(GlobalPoint::from_point_ref(point)));
        timeline.resolve_all();

        assert!(timeline.rename(a, "Main Hall"));
        let base = |timeline: &FeatureTimeline| timeline.get_feature(&light).unwrap().object().point_refs()[0].base.as_ref().unwrap().source().to_owned();
        assert_eq!(base(&timeline), "=`Main Hall`");
        let row = |timeline: &FeatureTimeline| timeline.get_feature(&vars).unwrap().object().variables().unwrap().rows()[0].expression.clone();
        assert_eq!(row(&timeline), "`Main Hall` * 2");
        timeline.resolve_all();
        assert_eq!(timeline.field_problem(light), None);

        assert!(!timeline.rename(b, "Main Hall"), "taken by a feature");
        assert!(!timeline.rename(b, "twice"), "taken by a row");
        assert!(timeline.repeated_names().is_empty());
        timeline.features_mut().get_mut(&b).unwrap().name = "Main Hall".to_owned();
        assert_eq!(timeline.repeated_names().into_iter().collect::<Vec<_>>(), vec!["Main Hall"]);
    }

    /// Fails if a feature listed above a feature it reads (a hand-edited file) is not told so.
    #[test]
    fn a_feature_listed_above_what_it_reads_says_so() {
        use crate::editor::editor_room::EditorRoom;
        let (mut timeline, [a, b, c, d]) = four_points();
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(timeline.point(b, "", Vec3::ZERO), timeline.point(c, "", Vec3::ZERO))));
        timeline.feature_order = vec![room, a, b, c, d];
        timeline.resolve_all();
        let problem = timeline.field_problem(room).unwrap_or_default();
        assert!(problem.contains(timeline.get_feature(&b).unwrap().name()), "{problem}");
    }

    #[test]
    fn a_refresh_reaches_what_reads_a_feature() {
        use crate::editor::editor_room::EditorRoom;
        let (mut timeline, [_, b, c, _]) = four_points();
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(timeline.point(b, "", Vec3::ZERO), timeline.point(c, "", Vec3::ZERO))));
        timeline.features_mut().get_mut(&room).unwrap().object_mut().set_entity(Some(Entity::PLACEHOLDER));

        timeline.queue_refresh_for([c]);
        assert_eq!(timeline.get_feature(&room).unwrap().object().entity(), None);
        assert_eq!(timeline.pending_despawns, vec![Entity::PLACEHOLDER]);
    }

    #[test]
    fn a_repeated_id_or_a_self_parent_does_not_break_the_plan() {
        let (mut timeline, [a, b, c, d]) = four_points();
        timeline.feature_order = vec![a, b, a, c, d];
        assert_eq!(timeline.plan().len(), 4);
        assert!(timeline.reorder_bounds(a).is_some());

        use crate::editor::editor_room::EditorRoom;
        let room = timeline.apply_feature(Box::new(EditorRoom::from_point_refs(timeline.point(b, "", Vec3::ZERO), timeline.point(c, "", Vec3::ZERO))));
        timeline.features_mut().get_mut(&room).unwrap().object = Box::new(EditorRoom::from_point_refs(timeline.point(room, "", Vec3::ZERO), timeline.point(c, "", Vec3::ZERO)));
        timeline.feature_order = vec![room, a, b, c, d];
        assert!(timeline.reorder_bounds(room).is_some(), "a self-parent at the top underflowed");
    }

    #[derive(Clone, Copy)]
    enum Grab {
        Row(usize),
        /// The rollback bar, under this row.
        Bar(usize),
    }

    /// Presses on `from`, drags to `to` rows down (fractions land inside a row), sends `interrupt`
    /// mid-drag and lets go. Rows are found by egui's own spacing.
    fn drag_in_the_panel(timeline: &mut FeatureTimeline, from: impl Into<Grab>, to: f32, interrupt: Vec<egui::Event>) {
        let ctx = egui::Context::default();
        let spacing = ctx.global_style().spacing.clone();
        let pitch = spacing.interact_size.y + spacing.item_spacing.y;
        let row = |at: f32| egui::pos2(100.0, (at + 0.5) * pitch);
        let button = |pos, button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE };
        let start = match from.into() {
            Grab::Row(at) => row(at as f32),
            // The bar is 8 points tall and starts a row's spacing below it.
            Grab::Bar(under) => egui::pos2(100.0, (under + 1) as f32 * pitch + 4.0),
        };
        let end = row(to);
        let frames = vec![
            vec![],
            vec![egui::Event::PointerMoved(start), button(start, egui::PointerButton::Primary, true)],
            vec![egui::Event::PointerMoved(start + egui::vec2(0.0, 10.0))],
            vec![egui::Event::PointerMoved(end)],
            interrupt,
            vec![button(end, egui::PointerButton::Primary, false)],
            vec![],
        ];
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                FeatureTimeline::ui(ui, timeline, &mut Vec::new(), &mut None);
            });
            output.textures_delta.clear();
        }
    }

    impl From<usize> for Grab {
        fn from(at: usize) -> Self {
            Grab::Row(at)
        }
    }

    #[test]
    fn the_bar_drags_past_several_rows_and_lands_once() {
        let (mut timeline, [a, _, c, _]) = four_points();
        drag_in_the_panel(&mut timeline, Grab::Bar(3), 0.3, vec![]);
        assert_eq!(timeline.rollback(), Some(a), "rolled back three rows in one drag");

        // Rows under the bar sit its height lower, hence aiming deep into the row.
        drag_in_the_panel(&mut timeline, Grab::Bar(0), 2.9, vec![]);
        assert_eq!(timeline.rollback(), Some(c), "rolled forward two");

        drag_in_the_panel(&mut timeline, Grab::Bar(2), 9.0, vec![]);
        assert_eq!(timeline.rollback(), None, "past the last row is the whole map");

        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        drag_in_the_panel(&mut timeline, Grab::Bar(3), 0.3, vec![escape]);
        assert_eq!(timeline.rollback(), None, "a called-off drag, or one applied live, moved the bar");
    }

    #[test]
    fn drag_in_the_panel_lands_where_it_is_let_go() {
        let (mut timeline, [a, b, c, d]) = four_points();
        // Past the middle of the last row: after it.
        drag_in_the_panel(&mut timeline, 0, 3.3, vec![]);
        assert_eq!(timeline.feature_order(), &[b, c, d, a]);
        // Just past the middle of the first row: between it and the second.
        drag_in_the_panel(&mut timeline, 3, 0.6, vec![]);
        assert_eq!(timeline.feature_order(), &[b, a, c, d]);
    }

    #[test]
    fn a_row_in_a_multiple_selection_does_not_drag() {
        let (mut timeline, [a, b, c, d]) = four_points();
        timeline.select(Some(a));
        timeline.toggle_selected(b);
        drag_in_the_panel(&mut timeline, 0, 3.3, vec![]);
        assert_eq!(timeline.feature_order(), &[a, b, c, d]);

        drag_in_the_panel(&mut timeline, 2, -0.5, vec![]);
        assert_eq!(timeline.feature_order(), &[c, a, b, d], "a row outside the selection still drags");
    }

    #[test]
    fn escape_or_the_right_button_calls_off_a_drag() {
        let (mut timeline, ids) = four_points();
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        drag_in_the_panel(&mut timeline, 0, 3.3, vec![escape]);
        assert_eq!(timeline.feature_order(), &ids);

        let at = egui::pos2(100.0, 50.0);
        let right = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        drag_in_the_panel(&mut timeline, 0, 3.3, vec![right(true), right(false)]);
        assert_eq!(timeline.feature_order(), &ids);

        drag_in_the_panel(&mut timeline, 0, 3.3, vec![]);
        assert_eq!(timeline.feature_order()[3], ids[0], "a cancel outlived its drag");
    }

    #[test]
    fn moving_the_feature_under_the_bar_leaves_the_bar_where_it_was() {
        let (mut timeline, [a, b, c, d]) = four_points();
        timeline.roll_back_to(Some(c));
        assert!(timeline.move_to(c, 0));
        assert_eq!(timeline.feature_order(), &[c, a, b, d]);
        assert_eq!(timeline.rollback(), Some(b), "the bar went with the row");
        assert_eq!(timeline.shown_len(), 3);

        // Under the first row there is nothing above to hand it to.
        timeline.roll_back_to(Some(c));
        assert!(timeline.move_to(c, 3));
        assert_eq!(timeline.rollback(), Some(a));
        assert_eq!(timeline.shown_len(), 1);
    }

    #[test]
    fn a_move_never_leaves_the_bar_under_the_last_row() {
        let (mut timeline, [a, b, c, d]) = four_points();
        timeline.roll_back_to(Some(c));
        assert!(timeline.move_to(d, 0), "the one row past the bar came above it");
        assert_eq!(timeline.feature_order(), &[d, a, b, c]);
        assert_eq!(timeline.rollback(), None);
    }

    #[test]
    fn a_reorder_is_one_undo_step() {
        let (mut timeline, [a, b, c, d]) = four_points();
        timeline.checkpoint(&MapMetadata::default());
        timeline.move_to(a, 3);
        timeline.checkpoint(&MapMetadata::default());
        assert!(timeline.is_dirty());
        timeline.undo(&mut MapMetadata::default());
        assert_eq!(timeline.feature_order(), &[a, b, c, d]);
    }

    #[test]
    fn deleting_is_undone_by_the_same_mechanism() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.checkpoint(&MapMetadata::default());
        timeline.delete_feature(a);
        timeline.undo(&mut MapMetadata::default());
        assert_eq!(x_of(&timeline, a), Some(1.0));
        assert_eq!(timeline.feature_order(), &[a]);
    }

    fn four_points() -> (FeatureTimeline, [FeatureId; 4]) {
        let mut timeline = FeatureTimeline::default();
        let ids = [0.0, 1.0, 2.0, 3.0].map(|x| timeline.apply_feature(Box::new(GlobalPoint::new(x, 0.0, 0.0))));
        (timeline, ids)
    }

    fn shift() -> egui::Modifiers {
        egui::Modifiers { shift: true, ..Default::default() }
    }

    fn command() -> egui::Modifiers {
        egui::Modifiers { command: true, ..Default::default() }
    }

    #[test]
    fn shift_takes_a_range_from_the_anchor_and_command_toggles_one() {
        let (mut timeline, [a, b, c, d]) = four_points();
        timeline.click_row(b, egui::Modifiers::NONE);
        timeline.click_row(d, shift());
        assert_eq!(timeline.selection(), &[b, c, d]);
        assert_eq!(timeline.selected_feature(), Some(d));

        timeline.click_row(a, shift());
        assert_eq!(timeline.selection(), &[b, a], "a second range is measured from the same anchor");

        timeline.click_row(d, command());
        assert_eq!(timeline.selection(), &[b, a, d]);
        timeline.click_row(d, command());
        assert_eq!(timeline.selection(), &[b, a]);
        assert_eq!(timeline.selected_feature(), Some(a), "the primary falls back to the last pick");

        timeline.click_row(c, egui::Modifiers::NONE);
        assert_eq!(timeline.selection(), &[c]);
        timeline.click_row(c, egui::Modifiers::NONE);
        assert!(timeline.selection().is_empty());
    }

    #[test]
    fn a_range_stops_at_the_rollback_bar() {
        let (mut timeline, [a, b, _, d]) = four_points();
        timeline.click_row(a, egui::Modifiers::NONE);
        timeline.click_row(d, shift());
        timeline.roll_back_to(Some(b));
        assert_eq!(timeline.selection(), &[a, b]);
    }

    #[test]
    fn deleting_several_is_one_undo_step() {
        let (mut timeline, [a, b, c, d]) = four_points();
        let mut metadata = MapMetadata::default();
        timeline.checkpoint(&metadata);
        timeline.click_row(b, egui::Modifiers::NONE);
        timeline.click_row(d, command());
        timeline.delete_features(&timeline.selection().to_vec());
        assert_eq!(timeline.feature_order(), &[a, c]);
        assert!(timeline.selection().is_empty());
        assert_eq!(timeline.selected_feature(), None);
        timeline.checkpoint(&metadata);

        timeline.undo(&mut metadata);
        assert_eq!(timeline.feature_order(), &[a, b, c, d]);
        timeline.redo(&mut metadata);
        assert_eq!(timeline.feature_order(), &[a, c]);
    }

    #[test]
    fn a_blank_name_keeps_the_old_one_and_a_rename_is_undoable() {
        let (mut timeline, [a, ..]) = four_points();
        let mut metadata = MapMetadata::default();
        let original = timeline.get_feature(&a).unwrap().label();
        timeline.checkpoint(&metadata);
        timeline.rename(a, "   ");
        assert_eq!(timeline.get_feature(&a).unwrap().label(), original);
        timeline.rename(a, "  Spawn corner ");
        assert_eq!(timeline.get_feature(&a).unwrap().label(), "Spawn corner");
        timeline.checkpoint(&metadata);
        timeline.undo(&mut metadata);
        assert_eq!(timeline.get_feature(&a).unwrap().label(), original);
        timeline.redo(&mut metadata);
        assert_eq!(timeline.get_feature(&a).unwrap().label(), "Spawn corner");
    }

    /// `key: None` clicks away instead.
    fn rename_in_the_panel(timeline: &mut FeatureTimeline, id: FeatureId, text: &str, key: Option<egui::Key>) {
        timeline.renaming = Some(Renaming { id, typed: timeline.get_feature(&id).unwrap().label(), had_focus: false });
        let ctx = egui::Context::default();
        let press = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let click_away = [
            egui::Event::PointerMoved(egui::pos2(5.0, 590.0)),
            egui::Event::PointerButton {
                pos: egui::pos2(5.0, 590.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: egui::pos2(5.0, 590.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let frames: Vec<Vec<egui::Event>> = vec![
            vec![],
            vec![egui::Event::Text(text.to_owned())],
            match key {
                Some(key) => vec![press(key)],
                None => click_away.to_vec(),
            },
            vec![],
        ];
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                FeatureTimeline::ui(ui, timeline, &mut Vec::new(), &mut None);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn enter_and_clicking_away_save_a_rename_and_escape_reverts_it() {
        let (mut timeline, [a, b, c, _]) = four_points();
        let original = |timeline: &FeatureTimeline, id| timeline.get_feature(&id).unwrap().name().to_string();

        rename_in_the_panel(&mut timeline, a, "Entered", Some(egui::Key::Enter));
        assert_eq!(timeline.get_feature(&a).unwrap().label(), "Entered");
        assert!(timeline.renaming.is_none());

        rename_in_the_panel(&mut timeline, b, "Escaped", Some(egui::Key::Escape));
        assert_eq!(timeline.get_feature(&b).unwrap().label(), original(&timeline, b));
        assert!(timeline.renaming.is_none());

        rename_in_the_panel(&mut timeline, c, "Clicked away", None);
        assert_eq!(timeline.get_feature(&c).unwrap().label(), "Clicked away");
        assert!(timeline.renaming.is_none());
    }

    #[test]
    fn what_a_selection_reaches_is_listed_parents_first() {
        let mut timeline = FeatureTimeline::default();
        let min = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let max = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 1.0, 1.0)));
        let room = timeline.apply_feature(Box::new(crate::editor::editor_room::EditorRoom::from_point_refs(timeline.point(min, "", Vec3::ZERO), timeline.point(max, "", Vec3::ZERO))));
        timeline.click_row(room, egui::Modifiers::NONE);
        timeline.click_row(min, shift());
        assert_eq!(timeline.selection(), &[room, max, min]);
        assert_eq!(timeline.selection_affected(), Some(&[min, max, room][..]));
    }

    #[test]
    fn a_selection_reaches_nothing_past_the_rollback_bar() {
        let mut timeline = FeatureTimeline::default();
        let min = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let max = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 1.0, 1.0)));
        let room = timeline.apply_feature(Box::new(crate::editor::editor_room::EditorRoom::from_point_refs(timeline.point(min, "", Vec3::ZERO), timeline.point(max, "", Vec3::ZERO))));
        timeline.click_row(min, egui::Modifiers::NONE);
        assert_eq!(timeline.selection_affected(), Some(&[min, room][..]));
        timeline.roll_back_to(Some(max));
        assert_eq!(timeline.selection_affected(), Some(&[min][..]));
        timeline.roll_back_to(None);
        assert_eq!(timeline.selection_affected(), Some(&[min, room][..]));
    }

    /// The panel can be hidden while the field has focus; coming back must not leave a stuck field.
    #[test]
    fn a_rename_that_lost_focus_unseen_is_saved_when_next_drawn() {
        let (mut timeline, [a, ..]) = four_points();
        timeline.renaming = Some(Renaming { id: a, typed: "Unseen".into(), had_focus: true });
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            FeatureTimeline::ui(ui, &mut timeline, &mut Vec::new(), &mut None);
        });
        output.textures_delta.clear();
        assert!(timeline.renaming.is_none());
        assert_eq!(timeline.get_feature(&a).unwrap().label(), "Unseen");
    }

    /// An untouched feature keeps its entity; a changed one is respawned.
    #[test]
    fn undo_rebuilds_only_the_features_that_changed() {
        let mut timeline = FeatureTimeline::default();
        let still = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let moved = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        for id in [still, moved] {
            timeline.features_mut().get_mut(&id).unwrap().object_mut().set_entity(Some(Entity::PLACEHOLDER));
        }
        timeline.checkpoint(&MapMetadata::default());
        move_to_x(&mut timeline, moved, 5.0);
        timeline.undo(&mut MapMetadata::default());

        let entity = |id| timeline.get_feature(&id).unwrap().object().entity();
        assert_eq!(entity(still), Some(Entity::PLACEHOLDER), "an unchanged feature was rebuilt");
        assert_eq!(entity(moved), None, "a changed feature kept its stale entity");
        assert_eq!(timeline.pending_despawns.len(), 1);
    }

    #[test]
    fn reverting_is_one_undoable_step() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.mark_saved(&MapMetadata::default());
        let on_disk = crate::editor::save::parse(
            &crate::editor::save::to_text(&timeline, &Default::default()).unwrap(),
        )
        .unwrap()
        .timeline;

        move_to_x(&mut timeline, a, 9.0);
        timeline.checkpoint(&MapMetadata::default());
        assert!(timeline.is_dirty());

        timeline.replace_as_edit(on_disk, &MapMetadata::default(), &mut MapMetadata::default());
        assert_eq!(x_of(&timeline, a), Some(1.0));
        assert!(!timeline.is_dirty());

        timeline.undo(&mut MapMetadata::default());
        assert_eq!(x_of(&timeline, a), Some(9.0));
        assert!(timeline.is_dirty());
    }

    #[test]
    fn adding_while_rolled_back_builds_at_the_bar() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let b = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.roll_back_to(Some(a));
        assert_eq!(timeline.shown_len(), 1);
        assert_eq!(timeline.active_features().count(), 1);

        let c = timeline.apply_feature(Box::new(GlobalPoint::new(2.0, 0.0, 0.0)));
        assert_eq!(timeline.feature_order(), &[a, c, b]);
        assert_eq!(timeline.rollback(), Some(c));
        assert_eq!(timeline.shown_len(), 2);
    }

    #[test]
    fn the_bar_never_points_at_nothing() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let b = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.roll_back_to(Some(b));
        assert_eq!(timeline.rollback(), None);

        timeline.roll_back_to(Some(a));
        timeline.delete_feature(a);
        assert_eq!(timeline.rollback(), None);
        assert_eq!(timeline.shown_len(), 1);
    }

    /// Moving the bar is no undo step, and a save writes every feature regardless.
    #[test]
    fn rolling_back_is_not_an_edit() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.mark_saved(&MapMetadata::default());
        timeline.roll_back_to(Some(a));
        timeline.checkpoint(&MapMetadata::default());
        assert!(!timeline.can_undo() && !timeline.is_dirty());

        let text = crate::editor::save::to_text(&timeline, &Default::default()).unwrap();
        let loaded = crate::editor::save::parse(&text).unwrap().timeline;
        assert_eq!(loaded.feature_order().len(), 2);
        assert_eq!(loaded.rollback(), None);
    }

    /// Rolling to the end must stand up the rest, which entering Play relies on.
    #[test]
    fn the_world_holds_what_is_above_the_bar() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        let b = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.roll_back_to(Some(a));
        app.insert_resource(timeline);
        app.add_systems(Update, FeatureTimeline::sync_entities);
        app.update();

        let has_entity = |app: &App, id| {
            app.world().resource::<FeatureTimeline>().get_feature(&id).unwrap().object().entity().is_some()
        };
        assert!(has_entity(&app, a));
        assert!(!has_entity(&app, b), "a feature past the bar stood in the world");

        app.world_mut().resource_mut::<FeatureTimeline>().roll_back_to(None);
        app.update();
        assert!(has_entity(&app, b));
    }

    #[test]
    fn the_history_is_bounded() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
        timeline.mark_saved(&MapMetadata::default());
        let on_disk = || {
            let mut saved = FeatureTimeline::default();
            saved.apply_feature(Box::new(GlobalPoint::new(0.0, 0.0, 0.0)));
            saved
        };
        for step in 0..UNDO_DEPTH * 2 {
            move_to_x(&mut timeline, a, step as f32 + 1.0);
            timeline.checkpoint(&MapMetadata::default());
            timeline.replace_as_edit(on_disk(), &MapMetadata::default(), &mut MapMetadata::default());
        }
        assert_eq!(timeline.undo.len(), UNDO_DEPTH);
    }

    /// Breaks if opening another map is not told apart from editing this one, which is what evicts
    /// what was kept for the old map.
    #[test]
    fn only_adopting_another_map_counts_as_opening_one() {
        let mut timeline = FeatureTimeline::default();
        timeline.adopt(FeatureTimeline::default());
        timeline.adopt(FeatureTimeline::default());
        assert_eq!(timeline.adoptions(), 2);
        timeline.adopt_changes(FeatureTimeline::default());
        assert_eq!(timeline.adoptions(), 2, "a newer copy of the same map counted as another");
    }

    #[test]
    fn adopting_a_map_forgets_the_history() {
        let mut timeline = FeatureTimeline::default();
        let a = timeline.apply_feature(Box::new(GlobalPoint::new(1.0, 0.0, 0.0)));
        timeline.checkpoint(&MapMetadata::default());
        move_to_x(&mut timeline, a, 2.0);
        timeline.checkpoint(&MapMetadata::default());
        assert!(timeline.can_undo());

        timeline.adopt(FeatureTimeline::default());
        assert!(!timeline.can_undo() && !timeline.can_redo());
        assert!(!timeline.is_dirty());
    }

    /// The settings are part of the map's history, so a palette entry added is one step like a feature.
    #[test]
    fn palette_edits_are_undone_with_the_map() {
        let mut timeline = FeatureTimeline::default();
        let mut metadata = MapMetadata::default();
        timeline.mark_saved(&metadata);
        metadata.palette.roles.insert("trim".into(), Default::default());
        assert!(timeline.settings_changed(&metadata));
        timeline.checkpoint(&metadata);
        assert!(timeline.is_dirty());

        timeline.undo(&mut metadata);
        assert!(metadata.palette.roles.is_empty());
        assert!(!timeline.is_dirty());
        timeline.redo(&mut metadata);
        assert!(metadata.palette.roles.contains_key("trim"));
    }

    /// A map adopted without its settings in reach takes them as they stand at the next checkpoint,
    /// rather than recording them as an edit undo would take back.
    #[test]
    fn the_settings_an_adopted_map_arrives_with_are_no_edit() {
        let mut timeline = FeatureTimeline::default();
        let mut metadata = MapMetadata::default();
        timeline.adopt(FeatureTimeline::default());
        metadata.palette.roles.insert("trim".into(), Default::default());
        timeline.checkpoint(&metadata);
        assert!(!timeline.can_undo() && !timeline.is_dirty());
    }

    /// `f32::clamp` panics on inverted bounds, so a short panel would crash the editor.
    #[test]
    fn the_feature_editor_range_never_inverts() {
        for available in [0.0, 1.0, 50.0, 120.0, 200.0, 216.0, 400.0, 2000.0] {
            let range = feature_editor_height_range(available);
            assert!(
                range.min <= range.max,
                "inverted range at {available}: {range:?}"
            );
            let default = feature_editor_default_height(available);
            assert!(
                (range.min..=range.max).contains(&default),
                "default {default} outside {range:?} at {available}"
            );
        }
    }
}
