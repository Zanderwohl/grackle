//! Props placed in a map: obstacles, breakables and pickups. See
//! [the plan](../../documentation/prop-archetypes.md).
//!
//! A map `Prop` feature exists on every machine, but a breakable has health and
//! a pickup can be taken, so something has to be believed about each. As with
//! carousel bodies, the authority stands one replicated [`WorldProp`] up per
//! feature that names a model, and every machine draws and collides with those.

use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;
use crate::common::match_phase::MatchPhase;
use crate::common::assets::Assets as PackAssets;
use crate::common::class::Stance;
use crate::common::damage::{Armor, DamageDealt, Damageable, Healed, PlayerId};
use crate::common::hitbox::{Box3, Hitboxes};
use crate::common::skeleton::clip::Clip;
use crate::common::weapon::{Ammo, Equipped, WeaponCatalog, WeaponId};
use crate::editor::prop::{PropMarker, PropModel, PropParameters};
use crate::editor::weapon_pickup::WeaponPickupSpec;
use crate::game::collision::CollisionWorld;
use crate::game::player::{PhysicsBody, Player};
use crate::game::weapon::{draw, Trigger};
use crate::game::trigger::TriggerIndex;
use crate::game::collision::PropShape;
use crate::prop::archetype::{Archetype, PickupKind, PickupSpec, PickupStyle};
use crate::prop::collider::ColliderRole;
use crate::prop::baked::{BakedProp, Given, PropCache, SurfaceMaterials};
use crate::prop::rig::{place_part, OnPropBone, PropPose};

/// A placed prop, as every machine sees it. One component so a viewer is
/// never handed a model with nowhere to put it.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[require(Transform, Visibility, crate::common::net::Networked, crate::game::sun_map::FineShadowCaster)]
pub struct WorldProp {
    pub model: String,
    pub at: Vec3,
    pub rotation: Quat,
    /// The placement's parameter values, which each machine bakes its own copy of the model with.
    #[serde(default)]
    pub given: Given,
}

impl WorldProp {
    pub fn transform(&self) -> Transform {
        Transform::from_translation(self.at).with_rotation(self.rotation)
    }
}

/// Replicated so a viewer stops drawing a pack somebody took. The countdown
/// back is [`Restock`], which only the authority keeps.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pickup {
    pub taken: bool,
}

/// Somebody took a pickup, for whoever keeps count; nothing that decides anything reads it.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct PickupTaken {
    pub by: Option<PlayerId>,
    /// The prop's model, or a weapon pickup's weapon.
    pub what: PickupWhat,
    pub at: Vec3,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PickupWhat {
    Prop(String),
    Weapon(crate::common::weapon::WeaponId),
}

/// Seconds until a taken pickup is back.
#[derive(Component)]
struct Restock(f32);

/// Where a pickup can be taken from and how long it takes to come back, worked out once rather
/// than every frame: a pickup's placement and model almost never change.
#[derive(Component)]
struct PickupReach {
    triggers: Vec<PropShape>,
    /// The box round every trigger; `None` while there is nothing to take.
    reach: Option<Box3>,
    respawn: Option<f32>,
    /// [`PropCache::bakes`] when it was worked out, so a rebaked model is reached for again.
    baked_at: u64,
}

impl PickupReach {
    fn of(gives: Option<&GivesWeapon>, cache: &PropCache, prop: &WorldProp) -> PickupReach {
        let baked = cache.get_given(&prop.model, &prop.given);
        let respawn = match (gives, baked) {
            (Some(gives), _) => Some(gives.respawn),
            (None, Some(baked)) => Some(baked.pickup.respawn),
            (None, None) => None,
        };
        let triggers = match respawn {
            Some(_) => pickup_triggers(gives, baked, &prop.transform()),
            None => Vec::new(),
        };
        let reach = bounding(triggers.iter());
        PickupReach { triggers, reach, respawn, baked_at: cache.bakes() }
    }
}

/// A pickup that gives a weapon, stood up by [`sync_weapon_pickups`] from a
/// [`crate::editor::weapon_pickup::WeaponPickup`]. Its [`WorldProp`] draws the
/// weapon's own model; its trigger is a fixed sphere, since a held prop has no
/// colliders and a pickup volume is a game rule rather than a modeler's.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GivesWeapon {
    pub weapon: WeaponId,
    /// Fraction of the weapon's reserve, for somebody who already has it.
    pub ammo: f32,
    pub respawn: f32,
    pub style: PickupStyle,
}

/// On a body that walks through every pickup without taking it.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NoPickups;

/// Which feature an instance stands for. On the authority only.
#[derive(Component, Clone, Copy, Debug)]
pub struct OfPropFeature(pub Entity);

/// On a feature: the instance it stood up. An instance that has gone while the
/// link stays is a breakable that broke, and is not stood back up until the
/// round changes.
#[derive(Component, Clone, Copy, Debug)]
pub struct StandsFor(pub Entity);

/// Which model and bake an instance was given its components for.
#[derive(Component)]
struct Kitted {
    model: String,
    generation: u64,
}

/// What is drawn for an instance, and for which bake.
#[derive(Component)]
#[require(PropPerformance, PartsPlacedAt)]
struct DrawnProp {
    model: String,
    generation: u64,
    parts: Vec<Entity>,
}

/// An event clip over the idle, and seconds into it. Drawn only: each machine starts it from the
/// event it reads.
#[derive(Component, Default)]
pub struct PropPerformance {
    playing: Option<(&'static str, f32)>,
}

/// What a placed prop loops, on every machine's clock.
pub const IDLE_CLIP: &str = "idle";
/// What a placed prop plays when it is hurt.
pub const HIT_CLIP: &str = "hit";

#[derive(Component)]
pub(super) struct WorldPropPart;

/// Where [`place_world_prop_parts`] last put a still prop's parts, so a prop that has not moved
/// is not placed again. `None` after any frame they were animated.
#[derive(Component, Default)]
struct PartsPlacedAt(Option<Transform>);

/// How far a weapon's parts are lifted so its lowest point is where it
/// stands: a held prop's origin is its grip, not its base. Measured when it is
/// dressed.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
struct RestsOn(f32);

/// An instance's colliders in the world, by role in [`ColliderRole::ALL`]'s order. Kept on every
/// machine. A taken pickup has none.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct PlacedColliders {
    shapes: [Vec<PropShape>; ColliderRole::ALL.len()],
    /// One per shape playing [`ColliderRole::Hurts`], in the same order.
    hurt_per_second: Vec<u32>,
    /// The instance's origin, which its hurt is drawn as coming from.
    origin: Vec3,
}

impl PlacedColliders {
    pub fn of(baked: &BakedProp, at: &Transform) -> Self {
        let mut placed = PlacedColliders { origin: at.translation, ..default() };
        for collider in &baked.colliders {
            let shape = collider.placed(at);
            for role in &collider.roles {
                placed.push(*role, shape.clone(), collider.hurt_per_second);
            }
        }
        placed
    }

    fn push(&mut self, role: ColliderRole, shape: PropShape, hurt_per_second: u32) {
        self.shapes[role.index()].push(shape);
        if role == ColliderRole::Hurts {
            self.hurt_per_second.push(hurt_per_second);
        }
    }

    pub fn playing(&self, role: ColliderRole) -> &[PropShape] {
        &self.shapes[role.index()]
    }

    fn bounds_for(&self, roles: &[ColliderRole]) -> Option<(Vec3, Vec3)> {
        let shapes = roles.iter().flat_map(|&role| self.playing(role));
        let bounds = bounding(shapes)?;
        let half = bounds.half_extents + 1.0e-3;
        Some((bounds.center - half, bounds.center + half))
    }

    /// The highest rate among the overlapping shapes, so a prop of several shapes hurts as one.
    fn hurt_per_second(&self, center: Vec3, half: Vec3) -> u32 {
        self.playing(ColliderRole::Hurts)
            .iter()
            .zip(&self.hurt_per_second)
            .filter(|(shape, _)| shape.overlaps(center, half))
            .map(|(_, per_second)| *per_second)
            .max()
            .unwrap_or(0)
    }
}

const PRICK_INTERVAL: f32 = 1.0;

/// Counts down whether or not the body touches a hurting prop, so stepping off and back on does
/// not hurt again early, and touching one hurts at once.
#[derive(Component, Debug, Default)]
pub struct Pricked {
    until_next: f32,
}

impl Pricked {
    fn tick(&mut self, dt: f32, touching: bool) -> bool {
        self.until_next = (self.until_next - dt).max(0.0);
        if !touching || self.until_next > 0.0 {
            return false;
        }
        self.until_next = PRICK_INTERVAL;
        true
    }
}

/// The trigger a pickup with no trigger colliders is taken through, in meters.
pub const DEFAULT_PICKUP_RADIUS: f32 = 0.4;

/// The trigger a weapon is taken through, in meters, centered on where it
/// hovers.
pub const WEAPON_PICKUP_RADIUS: f32 = 0.6;

/// How far above where it stands a weapon's lowest point hovers, in meters,
/// whatever its style: a weapon on the floor is lost against it.
pub const WEAPON_HOVER: f32 = 1.0;

/// How far a [`PickupStyle::Tf2`] pickup is drawn above where it stands, in
/// meters, and how fast it turns.
const HOVER: f32 = 0.15;
const SPIN_DEGREES_PER_SECOND: f32 = 90.0;

/// Meters a placed prop's parts are lifted while authoring. Must match [`place_world_prop_parts`].
pub fn authoring_lift(baked: &BakedProp) -> f32 {
    match baked.archetype == Archetype::Pickup && baked.pickup.style == PickupStyle::Tf2 {
        true => HOVER,
        false => 0.0,
    }
}

/// Added beside the game rather than inside `GamePlugin`, because it bakes
/// models and so needs the asset plugins the game's own tests run without.
pub struct WorldPropPlugin;

impl Plugin for WorldPropPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::net::NetSetsExt::net_sets_in(app, OnEnter(AppMode::Play));
        crate::common::net::NetSetsExt::net_sets_in(app, OnExit(AppMode::Play));
        crate::common::net::NetSetsExt::net_sets_in(app, OnEnter(MatchPhase::BetweenRounds));
        crate::common::air_lit::ensure(app);
        app.add_message::<Healed>()
            .add_message::<PickupTaken>()
            .init_resource::<PropCache>()
            .init_resource::<SurfaceMaterials>()
            .add_plugins(crate::game::pickup_beam::PickupBeamPlugin)
            .add_systems(
                Update,
                // Not mode-gated: props are map content, standing in the
                // editor as in a round. Authority-gated: see the module docs.
                (sync_world_props, sync_weapon_pickups, kit_world_props)
                    .chain()
                    .in_set(crate::common::net::NetSystems::Authority),
            )
            .add_systems(Update, drop_our_own_instances.in_set(crate::common::net::NetSystems::Client))
            // Not authority-gated, as the room rebuild beside it is not: a
            // client predicting its movement walks into its own copy.
            .add_systems(
                FixedUpdate,
                // Outside Play too, so the nav bake reads what stands now rather than what stood
                // at the end of the last round. Not in the weapon editor, whose range has a
                // collision world of its own swapped in.
                collide_with_props
                    .after(crate::game::rebuild_collision_when_rooms_change)
                    .in_set(crate::game::phases::TickSystems::Prepare)
                    .run_if(not(in_state(AppMode::Weapon))),
            )
            // Ungated: a client draws what it is sent.
            .add_message::<DamageDealt>()
            // Also `DamagePlugin`'s; here too for an app with no damage layer.
            .add_message::<crate::common::damage::Kill>()
            .add_message::<crate::common::damage::Damage>()
            .add_systems(
                Update,
                // After the instances are stood up and taken down, so nothing inserts onto one
                // despawned this frame (a placement's parameters changed).
                (place_world_props, place_prop_colliders, dress_world_props, start_hit_clips, place_world_prop_parts, box_breakables)
                    .chain()
                    .after(kit_world_props),
            )
            .add_systems(
                FixedUpdate,
                // After the triggers, so a body that a trigger and a prop both reach ends the tick
                // with the same `Burning` every time.
                (act_on_bodies_touching_props, resupply_on_entry).chain()
                    .after(crate::game::trigger::act_on_bodies_in_triggers)
                    .in_set(crate::game::damage::DamageSystems::Deal)
                    .run_if(in_state(AppMode::Play))
                    .in_set(crate::common::net::NetSystems::Authority),
            )
            // With the bones on F6: both are what a body is measured against.
            .add_systems(
                PostUpdate,
                draw_prop_colliders
                    .run_if(resource_exists::<GizmoConfigStore>)
                    .run_if(resource_exists::<crate::game::skeleton::ShowBones>)
                    .run_if(crate::common::app_mode::showing_the_world),
            )
            .add_systems(
                Update,
                take_pickups
                    .run_if(in_state(AppMode::Play))
                    .in_set(crate::common::net::NetSystems::Authority),
            )
            // A round starts and ends with everything standing again.
            .add_systems(
                OnEnter(AppMode::Play),
                stand_everything_back_up.in_set(crate::common::net::NetSystems::Authority),
            )
            .add_systems(
                OnExit(AppMode::Play),
                stand_everything_back_up.in_set(crate::common::net::NetSystems::Authority),
            )
            // Matches run back to back without leaving Play.
            .add_systems(
                OnEnter(MatchPhase::BetweenRounds),
                stand_everything_back_up.in_set(crate::common::net::NetSystems::Authority),
            );
    }
}

/// One instance per feature naming a model, kept where the feature is. Asks
/// about absence, as the body rule does, so a feature added mid-round or a
/// model renamed needs no case of its own.
pub fn sync_world_props(
    mut commands: Commands,
    features: Query<(Entity, &PropModel, Option<&PropParameters>, &Transform, Option<&StandsFor>), With<PropMarker>>,
    mut instances: Query<(Entity, &mut WorldProp, &OfPropFeature), Without<GivesWeapon>>,
) {
    let none = Given::default();
    for (feature, model, parameters, placed, stands) in &features {
        let given = parameters.map_or(&none, |parameters| &parameters.0);
        // Built only when spawning or changing, not to compare every frame.
        let wanted = || WorldProp {
            model: model.0.clone(),
            at: placed.translation,
            rotation: placed.rotation,
            given: given.clone(),
        };
        let existing = stands.and_then(|stands| instances.get_mut(stands.0).ok());

        match (model.0.is_empty(), stands, existing) {
            (true, Some(stands), _) => {
                commands.entity(stands.0).try_despawn();
                commands.entity(feature).remove::<StandsFor>();
            }
            (true, None, _) => {}
            (false, None, _) => {
                let instance = commands.spawn((wanted(), OfPropFeature(feature))).id();
                commands.entity(feature).insert(StandsFor(instance));
            }
            // Broken this round.
            (false, Some(_), None) => {}
            (false, Some(_), Some((instance, mut prop, _))) => {
                if prop.model != model.0 || prop.given != *given {
                    // A different model, or other parameters, is a different set of components,
                    // so a fresh instance rather than a patched one.
                    commands.entity(instance).despawn();
                    let instance = commands.spawn((wanted(), OfPropFeature(feature))).id();
                    commands.entity(feature).insert(StandsFor(instance));
                } else if prop.at != placed.translation || prop.rotation != placed.rotation {
                    prop.at = placed.translation;
                    prop.rotation = placed.rotation;
                }
            }
        }
    }

    for (instance, _, of) in &instances {
        if features.get(of.0).is_err() {
            commands.entity(instance).despawn();
        }
    }
}

/// One stood up while this machine was solo, as after a failed link, would stand where the server's
/// does and never be taken. The features forget them too, so going back to solo stands them up.
fn drop_our_own_instances(
    mut commands: Commands,
    ours: Query<Entity, With<OfPropFeature>>,
    features: Query<Entity, With<StandsFor>>,
) {
    for instance in &ours {
        commands.entity(instance).despawn();
    }
    for feature in &features {
        commands.entity(feature).remove::<StandsFor>();
    }
}

/// One instance per weapon pickup, as [`sync_world_props`] does for props.
/// Its model is whatever the weapon names now, so a weapon re-modeled between
/// rounds is drawn anew; a weapon nobody defines yet stands nothing up.
#[allow(clippy::type_complexity)]
pub fn sync_weapon_pickups(
    mut commands: Commands,
    catalog: Res<WeaponCatalog>,
    features: Query<(Entity, &WeaponPickupSpec, &Transform, Option<&StandsFor>)>,
    mut instances: Query<(Entity, &mut WorldProp, &mut GivesWeapon, &OfPropFeature)>,
) {
    for (feature, spec, placed, stands) in &features {
        let weapon = catalog.get(spec.weapon);
        let model = || weapon.and_then(|weapon| weapon.model.as_deref()).unwrap_or_default();
        // Built only when spawning or changing, not to compare every frame.
        let wanted_prop = || WorldProp { model: model().to_owned(), at: placed.translation, rotation: placed.rotation, given: Given::default() };
        let gives = GivesWeapon { weapon: spec.weapon, ammo: spec.ammo, respawn: spec.respawn, style: spec.style };
        let existing = stands.and_then(|stands| instances.get_mut(stands.0).ok());

        match (weapon.map(|_| gives), stands, existing) {
            (None, Some(stands), _) => {
                commands.entity(stands.0).try_despawn();
                commands.entity(feature).remove::<StandsFor>();
            }
            (None, None, _) => {}
            (Some(gives), None, _) => {
                let instance = commands.spawn((wanted_prop(), gives, Pickup::default(), OfPropFeature(feature))).id();
                commands.entity(feature).insert(StandsFor(instance));
            }
            // Gone without the feature going: put back on the round's edge.
            (Some(_), Some(_), None) => {}
            (Some(gives), Some(_), Some((_, mut was_prop, mut was_gives, _))) => {
                if was_prop.model != model() || was_prop.at != placed.translation || was_prop.rotation != placed.rotation {
                    *was_prop = wanted_prop();
                }
                if *was_gives != gives {
                    *was_gives = gives;
                }
            }
        }
    }

    for (instance, _, _, of) in &instances {
        if features.get(of.0).is_err() {
            commands.entity(instance).despawn();
        }
    }
}

/// Give an instance what its archetype says it is. Re-run when the model is
/// re-baked, so a crate saved as a pickup between rounds becomes one.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn kit_world_props(
    mut commands: Commands,
    packs: Res<PackAssets>,
    mut cache: ResMut<PropCache>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut clips: ResMut<Assets<Clip>>,
    instances: Query<(Entity, &WorldProp, Option<&Kitted>, Has<Damageable>, Has<Pickup>), Without<GivesWeapon>>,
) {
    let generation = cache.generation();
    for (entity, prop, kitted, damageable, pickup) in &instances {
        if kitted.is_some_and(|kitted| kitted.model == prop.model && kitted.generation == generation) {
            continue;
        }
        let archetype = cache
            .ensure_given(&prop.model, &prop.given, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clips)
            .map(|baked| (baked.archetype, baked.breakable.health));

        let mut entity = commands.entity(entity);
        entity.insert(Kitted { model: prop.model.clone(), generation });
        match archetype {
            Some((Archetype::Breakable, health)) if !damageable => {
                entity.insert(Damageable::with_health(health.max(1)));
            }
            Some((Archetype::Breakable, _)) => {}
            _ if damageable => {
                entity.remove::<Damageable>();
            }
            _ => {}
        }
        match archetype {
            Some((Archetype::Pickup, _)) if !pickup => {
                entity.insert(Pickup::default());
            }
            Some((Archetype::Pickup, _)) => {}
            _ if pickup => {
                entity.remove::<(Pickup, Restock)>();
            }
            _ => {}
        }
    }
}

fn place_world_props(mut instances: Query<(&WorldProp, &mut Transform), Changed<WorldProp>>) {
    for (prop, mut transform) in &mut instances {
        *transform = prop.transform();
    }
}

/// The model's parts as children. Compared every frame rather than keyed on
/// arrival: the instance, the model and a re-bake each turn up on their own
/// schedule.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn dress_world_props(
    mut commands: Commands,
    packs: Res<PackAssets>,
    mut cache: ResMut<PropCache>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut clips: ResMut<Assets<Clip>>,
    instances: Query<(Entity, &WorldProp, Option<Ref<DrawnProp>>, Option<Ref<Pickup>>, Has<GivesWeapon>)>,
    mut parts: Query<&mut Visibility, With<WorldPropPart>>,
    mut unpicked: RemovedComponents<Pickup>,
) {
    let unpicked: Vec<Entity> = unpicked.read().collect();
    for (entity, prop, drawn, pickup, weapon) in &instances {
        let pickup_changed = pickup.as_ref().is_some_and(Ref::is_changed) || unpicked.contains(&entity);
        let pickup = pickup.as_deref();
        let drawn_changed = drawn.as_ref().is_some_and(Ref::is_changed);
        let drawn = drawn.as_deref();
        let visibility = match pickup.is_some_and(|pickup| pickup.taken) {
            true => Visibility::Hidden,
            false => Visibility::Inherited,
        };

        let current = drawn.filter(|drawn| {
            drawn.model == prop.model && drawn.generation == cache.generation()
        });
        if let Some(drawn) = current {
            // Parts are spawned shown as the pickup stood then.
            if !pickup_changed && !drawn_changed {
                continue;
            }
            // The parts, not the root: the prop editor hides roots, and
            // restores what it found.
            for part in &drawn.parts {
                if let Ok(mut shown) = parts.get_mut(*part)
                    && *shown != visibility
                {
                    *shown = visibility;
                }
            }
            continue;
        }

        if let Some(drawn) = drawn {
            for part in &drawn.parts {
                commands.entity(*part).try_despawn();
            }
        }
        let mut spawned = Vec::new();
        if let Some(baked) =
            cache.ensure_given(&prop.model, &prop.given, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clips)
        {
            let parts = baked.placed_parts(&mut meshes, &materials);
            if weapon {
                let lowest = parts
                    .iter()
                    .filter_map(|part| match meshes.get(&part.mesh)?.attribute(Mesh::ATTRIBUTE_POSITION)? {
                        bevy::mesh::VertexAttributeValues::Float32x3(positions) => {
                            positions.iter().map(|p| p[1]).reduce(f32::min)
                        }
                        _ => None,
                    })
                    .fold(f32::INFINITY, f32::min);
                commands.entity(entity).try_insert(RestsOn(if lowest.is_finite() { -lowest } else { 0.0 }));
            }
            commands.entity(entity).with_children(|instance| {
                for part in parts {
                    let mut spawning =
                        instance.spawn((WorldPropPart, Mesh3d(part.mesh.clone()), MeshMaterial3d(part.material.clone()), visibility));
                    if let Some(bone) = part.bone {
                        spawning.insert(OnPropBone(bone));
                    }
                    spawned.push(spawning.id());
                }
            });
        }
        commands.entity(entity).try_insert(DrawnProp {
            model: prop.model.clone(),
            generation: cache.generation(),
            parts: spawned,
        });
    }
}

fn start_hit_clips(mut dealt: MessageReader<DamageDealt>, mut props: Query<&mut PropPerformance>) {
    for hit in dealt.read() {
        if let Ok(mut performance) = props.get_mut(hit.target) {
            performance.playing = Some((HIT_CLIP, 0.0));
        }
    }
}

/// Lift and turn the parts of a hovering pickup, leaving the instance where it
/// stands so its trigger does not move with the drawing, and move each part by
/// its bone. Purely drawn: the angle is this machine's clock, and nobody needs
/// to agree on it. A pickup is still while authoring, so a mapper lines up one
/// that is not turning, but lifted, so it stands at the height it will in a round.
#[allow(clippy::type_complexity)]
fn place_world_prop_parts(
    mut pose: Local<PropPose>,
    mut deltas: Local<Vec<Transform>>,
    time: Res<Time>,
    mode: Res<State<AppMode>>,
    cache: Res<PropCache>,
    clips: Res<Assets<Clip>>,
    mut instances: Query<(
        &WorldProp,
        Ref<DrawnProp>,
        &mut PropPerformance,
        &mut PartsPlacedAt,
        Option<&GivesWeapon>,
        Option<&RestsOn>,
    )>,
    mut parts: Query<(&mut Transform, Option<&OnPropBone>), With<WorldPropPart>>,
) {
    // Wrapped, or an `f32` of seconds steps visibly after a day. The wrap
    // period is a whole number of turns at this speed, so there is no jump.
    let clock = time.elapsed_secs_wrapped();
    let spin = if mode.is_authoring() {
        Quat::IDENTITY
    } else {
        Quat::from_rotation_y((clock * SPIN_DEGREES_PER_SECOND).to_radians())
    };
    // In `f64`: an idle's length has nothing to do with the wrap period above.
    let idle_clock = time.elapsed_secs_f64();
    for (prop, drawn, mut performance, mut placed_at, gives, rests) in &mut instances {
        let lift = match (gives, rests) {
            (Some(_), Some(rests)) => rests.0 + WEAPON_HOVER,
            (Some(_), None) => WEAPON_HOVER,
            (None, _) => 0.0,
        };
        let baked = cache.get_given(&prop.model, &prop.given);
        let style = gives.map(|gives| gives.style).or_else(|| {
            baked.filter(|baked| baked.archetype == Archetype::Pickup).map(|baked| baked.pickup.style)
        });
        let wanted = match style {
            Some(PickupStyle::Tf2) if gives.is_some() => Transform::from_xyz(0.0, lift, 0.0).with_rotation(spin),
            Some(PickupStyle::Tf2) => Transform::from_xyz(0.0, lift + HOVER, 0.0).with_rotation(spin),
            _ => Transform::from_xyz(0.0, lift, 0.0),
        };
        let rigged = baked.filter(|baked| !baked.rig.is_empty());
        // No bones, so a started clip has nothing to play on.
        if rigged.is_none() && performance.playing.is_some() {
            performance.playing = None;
        }
        // With no idle and nothing playing a rig stands in rest, where every delta is the identity.
        let animated = rigged.filter(|baked| performance.playing.is_some() || baked.clips.contains_key(IDLE_CLIP));
        if animated.is_none() && !drawn.is_changed() && placed_at.0 == Some(wanted) {
            continue;
        }
        placed_at.0 = animated.is_none().then_some(wanted);
        if let Some(baked) = animated {
            pose_placed(baked, &clips, idle_clock, time.delta_secs(), &mut performance, &mut pose);
            baked.rig.deltas_into(&pose, &mut deltas);
        } else {
            deltas.clear();
        }
        for part in &drawn.parts {
            let Ok((mut transform, bone)) = parts.get_mut(*part) else { continue };
            let placed = place_part(wanted, &deltas, bone);
            // Compared first, so a still prop is not a changed one.
            if *transform != placed {
                *transform = placed;
            }
        }
    }
}

/// The idle at `clock`, then whatever event clip is playing over it until it ends.
fn pose_placed(
    baked: &BakedProp,
    clips: &Assets<Clip>,
    clock: f64,
    delta: f32,
    performance: &mut PropPerformance,
    pose: &mut PropPose,
) {
    pose.0.clear();
    pose.0.resize(baked.rig.bones.len(), Transform::IDENTITY);
    let clip = |name: &str| baked.clips.get(name).and_then(|handle| clips.get(handle));
    if let Some(idle) = clip(IDLE_CLIP) {
        let time = if idle.looping && idle.length > 0.0 { clock % idle.length as f64 } else { clock };
        crate::prop::rig::apply_clip(idle, time as f32, &baked.rig, pose);
    }
    let Some((name, seconds)) = performance.playing.as_mut() else { return };
    *seconds += delta;
    match clip(name) {
        Some(event) if event.looping || *seconds <= event.length => {
            crate::prop::rig::apply_clip(event, *seconds, &baked.rig, pose)
        }
        _ => performance.playing = None,
    }
}

#[allow(clippy::type_complexity)]
fn place_prop_colliders(
    mut commands: Commands,
    cache: Res<PropCache>,
    mut placed_for: Local<Option<u64>>,
    mut instances: Query<
        (Entity, Ref<WorldProp>, Option<Ref<Pickup>>, Option<&mut PlacedColliders>),
        Without<GivesWeapon>,
    >,
) {
    let rebaked = *placed_for != Some(cache.bakes());
    *placed_for = Some(cache.bakes());
    for (entity, prop, pickup, placed) in &mut instances {
        let pickup_changed = pickup.as_ref().is_some_and(Ref::is_changed);
        if !rebaked && !prop.is_changed() && !pickup_changed && placed.is_some() {
            continue;
        }
        let taken = pickup.is_some_and(|pickup| pickup.taken);
        let wanted = match (taken, cache.get_given(&prop.model, &prop.given)) {
            (false, Some(baked)) => PlacedColliders::of(baked, &prop.transform()),
            _ => PlacedColliders::default(),
        };
        match placed {
            Some(mut placed) => {
                if *placed != wanted {
                    *placed = wanted;
                }
            }
            None => {
                commands.entity(entity).try_insert(wanted);
            }
        }
    }
}

/// Its trigger colliders, else a small sphere; a weapon's is a fixed sphere. Placed from the model,
/// since [`PlacedColliders`] is empty while the pickup is taken and refilled a frame after.
fn pickup_triggers(gives: Option<&GivesWeapon>, baked: Option<&BakedProp>, at: &Transform) -> Vec<PropShape> {
    if gives.is_some() {
        return vec![weapon_trigger(at)];
    }
    let triggers: Vec<PropShape> = baked
        .into_iter()
        .flat_map(|baked| &baked.colliders)
        .filter(|collider| collider.has(ColliderRole::Trigger))
        .map(|collider| collider.placed(at))
        .collect();
    match triggers.is_empty() {
        true => vec![PropShape::sphere(at.translation, DEFAULT_PICKUP_RADIUS)],
        false => triggers,
    }
}

/// A breakable is shot as the box around its shot colliders, and has no head, so a shot through a
/// corner of the box that misses a turned or round collider still counts. Every machine works
/// this out, since a client draws hitboxes too. A prop that stops being breakable loses them, or shots would go on
/// stopping at it.
fn box_breakables(
    mut commands: Commands,
    instances: Query<(Entity, Ref<PlacedColliders>, Option<&Hitboxes>, Option<Ref<Damageable>>)>,
) {
    for (entity, placed, boxes, breakable) in &instances {
        let wanted = breakable
            .filter(|_| !placed.playing(ColliderRole::Shots).is_empty())
            .and_then(|breakable| {
                if !placed.is_changed() && !breakable.is_added() && boxes.is_some() {
                    return boxes.copied();
                }
                Some(Hitboxes { body: bounding(placed.playing(ColliderRole::Shots).iter())?, head: None })
            });
        match wanted {
            Some(wanted) if boxes != Some(&wanted) => {
                commands.entity(entity).try_insert(wanted);
            }
            Some(_) => {}
            None if boxes.is_some() => {
                commands.entity(entity).remove::<Hitboxes>();
            }
            None => {}
        }
    }
}

fn bounding<'a>(shapes: impl Iterator<Item = &'a PropShape>) -> Option<Box3> {
    let (min, max) = shapes.fold(None, |bounds: Option<(Vec3, Vec3)>, shape| {
        let (lo, hi) = shape.bounds();
        Some(match bounds {
            Some((min, max)) => (min.min(lo), max.max(hi)),
            None => (lo, hi),
        })
    })?;
    Some(Box3 { center: (min + max) * 0.5, half_extents: (max - min) * 0.5 })
}

/// Build the solid and shot-stopping props into the collision world. On every machine, so a
/// client predicting its movement walks into the same crate the server does. Run each tick
/// before the step, rebuilding only when an instance came, went or changed its colliders, or
/// something else wrote the collision world.
pub fn collide_with_props(
    mut collision: ResMut<CollisionWorld>,
    instances: Query<&PlacedColliders>,
    changed: Query<(), Changed<PlacedColliders>>,
    mut built: Local<Option<usize>>,
) {
    let seen = instances.iter().len();
    if *built == Some(seen) && changed.is_empty() && !collision.is_changed() {
        return;
    }
    *built = Some(seen);
    let shapes = |role| instances.iter().flat_map(|placed| placed.playing(role)).cloned().collect();
    collision.bypass_change_detection().set_props(shapes(ColliderRole::Solid), shapes(ColliderRole::Shots));
}

/// Remember each visit even if the player arrived full. Overlapping boxes on
/// one prop count as a single visit, and leaving or despawning ends it.
#[allow(clippy::type_complexity)]
fn resupply_on_entry(
    instances: Query<(Entity, Ref<PlacedColliders>)>,
    mut index: Local<TriggerIndex>,
    mut bodies: Query<
        (Entity, &PhysicsBody, &Stance, &crate::game::condition::Condition, &mut Damageable, Option<(&Equipped, &mut Ammo)>),
        (With<Player>, Without<crate::game::death::Dying>, Without<NoPickups>),
    >,
    catalog: Option<Res<WeaponCatalog>>,
    mut previous: Local<Vec<(Entity, Entity)>>,
    mut current: Local<Vec<(Entity, Entity)>>,
) {
    index.update(&instances, |placed| placed.bounds_for(&[ColliderRole::Resupply]));
    current.clear();
    for (body, position, stance, condition, mut health, mut gear) in &mut bodies {
        if condition.noclip || !health.is_alive() {
            continue;
        }
        let half = stance.half_extents();
        for (prop, placed) in instances.iter_many(index.near(position.current, half)).flatten() {
            let boxes = placed.playing(ColliderRole::Resupply);
            if !boxes.iter().any(|shape| shape.overlaps(position.current, half)) {
                continue;
            }
            current.push((body, prop));
            if previous.contains(&(body, prop)) {
                continue;
            }
            if !health.is_full() {
                health.restore();
            }
            if let (Some((equipped, ammo)), Some(catalog)) = (gear.as_mut(), catalog.as_deref()) {
                for &id in equipped.carried() {
                    if let Some(weapon) = catalog.get(id) {
                        let state = ammo.at_mut(id);
                        // A charge meter is separate from the magazine.
                        let mut full = Ammo::full(&weapon.magazine);
                        full.charge = state.charge;
                        *state = full;
                    }
                }
            }
        }
    }
    std::mem::swap(&mut *previous, &mut *current);
}

/// Credited to the map. A body already burning starts its afterburn over.
#[allow(clippy::type_complexity)]
fn act_on_bodies_touching_props(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    instances: Query<(Entity, Ref<PlacedColliders>)>,
    mut index: Local<TriggerIndex>,
    mut bodies: Query<
        (
            Entity,
            &PhysicsBody,
            &Stance,
            &crate::game::condition::Condition,
            Option<&mut crate::common::flame::Burning>,
            Option<&mut Pricked>,
        ),
        (With<Player>, Without<crate::game::death::Dying>),
    >,
    mut kills: MessageWriter<crate::common::damage::Kill>,
    mut damage: MessageWriter<crate::common::damage::Damage>,
) {
    use crate::common::damage::{Cause, Damage, DamageSource, How, Kill};
    use crate::common::flame::{Burning, FlameSpec};
    let dt = time.delta_secs();
    index.update(&instances, |placed| placed.bounds_for(&[ColliderRole::Kills, ColliderRole::Hurts, ColliderRole::Ignites]));
    for (body, placed, stance, condition, burning, pricked) in &mut bodies {
        if condition.noclip {
            continue;
        }
        let (center, half) = (placed.current, stance.half_extents());
        let nearby = index.near(center, half);
        let touching = |role| {
            instances.iter_many(nearby.clone()).flatten().any(|(_, placed)| {
                placed.playing(role).iter().any(|shape| shape.overlaps(center, half))
            })
        };
        if touching(ColliderRole::Kills) {
            kills.write(Kill { target: body, source: DamageSource::World, point: center, how: How::Kill });
            continue;
        }
        let mut per_second = 0;
        let mut worst: Option<(u32, Vec3)> = None;
        for (_, placed) in instances.iter_many(nearby.clone()).flatten() {
            let rate = placed.hurt_per_second(center, half);
            per_second += rate;
            if rate > 0 && worst.is_none_or(|(most, _)| rate > most) {
                worst = Some((rate, placed.origin));
            }
        }
        let prick = match pricked {
            Some(mut pricked) => pricked.tick(dt, per_second > 0),
            None if per_second > 0 => {
                let mut pricked = Pricked::default();
                let prick = pricked.tick(dt, true);
                commands.entity(body).try_insert(pricked);
                prick
            }
            None => false,
        };
        if prick {
            damage.write(Damage {
                target: body,
                source: DamageSource::World,
                amount: per_second,
                point: center,
                from: worst.map(|(_, origin)| origin),
                kill_shove: None,
                cause: Cause::of(None, How::Prop),
            });
        }
        if !touching(ColliderRole::Ignites) {
            continue;
        }
        match burning {
            Some(mut burning) => burning.relight(&FlameSpec::FLAMETHROWER, DamageSource::World),
            None => {
                commands.entity(body).try_insert(Burning::lit(&FlameSpec::FLAMETHROWER, DamageSource::World));
            }
        }
    }
}

/// Count taken pickups back in, and let anybody standing in a ready one take
/// it — unless it would give them nothing.
#[allow(clippy::type_complexity)]
fn take_pickups(
    mut commands: Commands,
    time: Res<Time>,
    cache: Res<PropCache>,
    catalog: Res<WeaponCatalog>,
    mut pickups: Query<(
        Entity,
        Ref<WorldProp>,
        &mut Pickup,
        Option<&mut Restock>,
        Option<Ref<GivesWeapon>>,
        Option<&mut PickupReach>,
    )>,
    mut bodies: Query<
        (
            Entity,
            &PhysicsBody,
            &Stance,
            Option<&mut Damageable>,
            Option<&mut Armor>,
            Option<&mut Ammo>,
            Option<&mut Equipped>,
            Option<&mut Trigger>,
            Option<&PlayerId>,
            Option<&crate::game::condition::Condition>,
        ),
        (With<Player>, Without<NoPickups>),
    >,
    mut healed: MessageWriter<Healed>,
    mut taken: MessageWriter<PickupTaken>,
) {
    for (entity, prop, mut pickup, restock, gives, reach) in &mut pickups {
        if pickup.taken {
            match restock {
                Some(mut restock) => {
                    restock.0 -= time.delta_secs();
                    if restock.0 <= 0.0 {
                        pickup.taken = false;
                        commands.entity(entity).remove::<Restock>();
                    }
                }
                // Taken with no clock, which nothing writes: put it back.
                None => pickup.taken = false,
            }
            continue;
        }

        let stale = |reach: &PickupReach| {
            reach.baked_at != cache.bakes() || prop.is_changed() || gives.as_ref().is_some_and(Ref::is_changed)
        };
        // A new pickup is takeable from the frame after it is stood up.
        let Some(mut found) = reach else {
            commands.entity(entity).try_insert(PickupReach::of(gives.as_deref(), &cache, &prop));
            continue;
        };
        if stale(&found) {
            *found = PickupReach::of(gives.as_deref(), &cache, &prop);
        }
        let found = found.into_inner();
        let gives = gives.as_deref();
        let (Some(respawn), Some(reach)) = (found.respawn, found.reach) else { continue };
        let triggers = &found.triggers;
        for (body_entity, body, stance, health, armor, ammo, equipped, trigger, id, condition) in &mut bodies {
            let half = stance.half_extents();
            // Overlapping a trigger needs overlapping the box around all of them.
            if ((body.current - reach.center).abs() - half - reach.half_extents).max_element() > 1.0e-4 {
                continue;
            }
            if !triggers.iter().any(|trigger| trigger.overlaps(body.current, half)) {
                continue;
            }
            let gained = match gives {
                Some(gives) => {
                    let (Some(mut ammo), Some(mut equipped), Some(mut trigger)) = (ammo, equipped, trigger) else {
                        continue;
                    };
                    let draws = condition.is_none_or(|condition| condition.may_switch_weapons());
                    give_weapon(gives, &mut equipped, &mut ammo, &mut trigger, &catalog, draws)
                }
                None => {
                    let Some(baked) = cache.get_given(&prop.model, &prop.given) else { continue };
                    let ammo = ammo.zip(equipped).map(|(ammo, equipped)| (ammo, equipped.into_inner() as &Equipped));
                    match give(&baked.pickup, health, armor, ammo, &catalog) {
                        None => false,
                        Some(amount) => {
                            if let Some(&healer) = id
                                && amount > 0
                            {
                                healed.write(Healed { target: body_entity, healer, amount });
                            }
                            true
                        }
                    }
                }
            };
            if !gained {
                continue;
            }
            pickup.taken = true;
            taken.write(PickupTaken {
                by: id.copied(),
                what: gives.map_or_else(|| PickupWhat::Prop(prop.model.clone()), |gives| PickupWhat::Weapon(gives.weapon)),
                at: prop.at,
            });
            commands.entity(entity).try_insert(Restock(respawn.max(0.0)));
            break;
        }
    }
}

/// `None` if the taker got nothing, else how much health it got back.
fn give(
    spec: &PickupSpec,
    health: Option<Mut<Damageable>>,
    armor: Option<Mut<Armor>>,
    ammo: Option<(Mut<Ammo>, &Equipped)>,
    catalog: &WeaponCatalog,
) -> Option<u32> {
    let fraction = spec.amount.max(0.0);
    match spec.kind {
        PickupKind::Health => {
            let mut health = health?;
            if health.is_full() {
                return None;
            }
            let amount = share(health.max(), fraction);
            let healed = health.heal(amount);
            (healed > 0).then_some(healed)
        }
        PickupKind::Ammo => {
            let (mut ammo, equipped) = ammo?;
            let mut gained = false;
            for &id in equipped.carried() {
                let Some(weapon) = catalog.get(id) else { continue };
                let max = weapon.magazine.reserve;
                // Read before writing, so a full body is not marked changed.
                if ammo.at(id).map_or(0, |state| state.reserve) >= max {
                    continue;
                }
                let amount = share(max, fraction);
                let state = ammo.at_mut(id);
                state.reserve = (state.reserve + amount).min(max);
                gained = true;
            }
            gained.then_some(0)
        }
        PickupKind::Armor => {
            let mut armor = armor?;
            if armor.is_full() {
                return None;
            }
            let amount = share(armor.max(), fraction);
            (armor.add(amount) > 0).then_some(0)
        }
        // Specced, with no behavior yet: there is no flag mode.
        PickupKind::Flag => None,
    }
}

/// Every placed prop's colliders in the colors of their roles, and each pickup's trigger: bright
/// while it can be taken, dim while it restocks.
fn draw_prop_colliders(
    show: Res<crate::game::skeleton::ShowBones>,
    cache: Res<PropCache>,
    instances: Query<(&WorldProp, Option<&Pickup>, Option<&GivesWeapon>)>,
    mut gizmos: Gizmos,
) {
    if !show.0 {
        return;
    }
    for (prop, pickup, gives) in &instances {
        let at = prop.transform();
        let taken = pickup.is_some_and(|pickup| pickup.taken);
        let dim = |color: Color| if taken { color.with_alpha(0.25) } else { color };
        let baked = cache.get_given(&prop.model, &prop.given);
        let fallback = pickup.is_some()
            && baked.is_none_or(|baked| !baked.colliders.iter().any(|collider| collider.has(ColliderRole::Trigger)));
        if gives.is_some() || fallback {
            let reach = if gives.is_some() { WEAPON_PICKUP_RADIUS } else { DEFAULT_PICKUP_RADIUS };
            let center = if gives.is_some() { at.transform_point(Vec3::Y * WEAPON_HOVER) } else { at.translation };
            gizmos.sphere(Isometry3d::from_translation(center), reach, dim(Color::srgb(0.4, 0.9, 0.5)));
        }
        if gives.is_some() {
            continue;
        }
        let Some(baked) = baked else { continue };
        for collider in &baked.colliders {
            collider.draw(&mut gizmos, &at, dim(collider.color()));
        }
    }
}

fn weapon_trigger(at: &Transform) -> PropShape {
    PropShape::sphere(at.transform_point(Vec3::Y * WEAPON_HOVER), WEAPON_PICKUP_RADIUS)
}

/// A weapon not carried is added with full ammo, and drawn if `draws`; one
/// carried tops up its reserve. Returns whether the taker got anything.
fn give_weapon(
    gives: &GivesWeapon,
    equipped: &mut Mut<Equipped>,
    ammo: &mut Mut<Ammo>,
    trigger: &mut Trigger,
    catalog: &WeaponCatalog,
    draws: bool,
) -> bool {
    let Some(weapon) = catalog.get(gives.weapon) else { return false };

    if equipped.carries(weapon.id) {
        let max = weapon.magazine.reserve;
        // Read before writing, so a full body is not marked changed.
        if ammo.at(weapon.id).map_or(0, |state| state.reserve) >= max || gives.ammo <= 0.0 {
            return false;
        }
        let state = ammo.at_mut(weapon.id);
        state.reserve = (state.reserve + share(max, gives.ammo)).min(max);
        return true;
    }

    equipped.add(weapon.id);
    *ammo.at_mut(weapon.id) = Ammo::full(&weapon.magazine);
    if draws {
        draw(weapon.id, equipped, ammo, trigger, catalog);
    }
    true
}

/// `fraction` of `max`, rounded up and at least one. Rounded up only past
/// float noise: `0.6 * 100.0` is `60.000002` in `f32`.
fn share(max: u32, fraction: f32) -> u32 {
    ((max as f32 * fraction - 1.0e-3).ceil() as u32).max(1)
}

/// Mend what is standing in place and forget which broke, so the next frame
/// stands those back up. Mended rather than respawned, so the props a body is
/// spawned against are never all missing at once.
fn stand_everything_back_up(
    mut commands: Commands,
    features: Query<(Entity, &StandsFor)>,
    mut instances: Query<(Entity, Option<&mut Damageable>, Option<&mut Pickup>), With<WorldProp>>,
) {
    for (feature, stands) in &features {
        if instances.get(stands.0).is_err() {
            commands.entity(feature).remove::<StandsFor>();
        }
    }
    for (instance, health, pickup) in &mut instances {
        if let Some(mut health) = health {
            health.restore();
        }
        if let Some(mut pickup) = pickup {
            pickup.taken = false;
            commands.entity(instance).remove::<Restock>();
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::common::weapon::{Magazine, Mounted, Weapon, WeaponId};

    fn feature(world: &mut World, model: &str, at: Vec3) -> Entity {
        world
            .spawn((PropMarker, PropModel(model.into()), Transform::from_translation(at)))
            .id()
    }

    fn instances(world: &mut World) -> Vec<WorldProp> {
        world.query::<&WorldProp>().iter(world).cloned().collect()
    }

    #[test]
    fn a_feature_naming_a_model_gets_one_instance_and_keeps_it() {
        let mut world = World::new();
        feature(&mut world, "crate", Vec3::X);
        feature(&mut world, "", Vec3::Y);

        for _ in 0..3 {
            world.run_system_once(sync_world_props).unwrap();
        }
        let standing = instances(&mut world);
        assert_eq!(standing.len(), 1, "the cube got an instance, or the crate got several");
        assert_eq!(standing[0].at, Vec3::X);
    }

    #[test]
    fn an_instance_follows_its_feature_and_goes_with_it() {
        let mut world = World::new();
        let crate_feature = feature(&mut world, "crate", Vec3::X);
        world.run_system_once(sync_world_props).unwrap();

        world.get_mut::<Transform>(crate_feature).unwrap().translation = Vec3::Z;
        world.run_system_once(sync_world_props).unwrap();
        assert_eq!(instances(&mut world)[0].at, Vec3::Z, "the instance stayed behind");

        world.despawn(crate_feature);
        world.run_system_once(sync_world_props).unwrap();
        assert!(instances(&mut world).is_empty(), "an orphan was left standing");
    }

    /// Fails if a broken crate is stood straight back up by the absence rule.
    #[test]
    fn a_broken_prop_stays_broken_until_the_round_changes() {
        let mut world = World::new();
        feature(&mut world, "crate", Vec3::X);
        world.run_system_once(sync_world_props).unwrap();

        let instance = world.query_filtered::<Entity, With<WorldProp>>().single(&world).unwrap();
        world.despawn(instance);
        world.run_system_once(sync_world_props).unwrap();
        assert!(instances(&mut world).is_empty(), "the crate came straight back");

        world.run_system_once(stand_everything_back_up).unwrap();
        world.run_system_once(sync_world_props).unwrap();
        assert_eq!(instances(&mut world).len(), 1, "a new round did not bring it back");
    }

    /// Fails if a new round respawns what is still standing, which leaves a
    /// frame with no props for a body to be spawned against.
    #[test]
    fn a_new_round_mends_what_is_standing_in_place() {
        let mut world = World::new();
        feature(&mut world, "crate", Vec3::X);
        world.run_system_once(sync_world_props).unwrap();
        let instance = world.query_filtered::<Entity, With<WorldProp>>().single(&world).unwrap();
        let mut health = Damageable::with_health(50);
        health.apply(30);
        world.entity_mut(instance).insert(health);

        world.run_system_once(stand_everything_back_up).unwrap();
        world.run_system_once(sync_world_props).unwrap();
        let standing = world.query_filtered::<Entity, With<WorldProp>>().single(&world).unwrap();
        assert_eq!(standing, instance, "a standing crate was respawned");
        assert!(world.get::<Damageable>(instance).unwrap().is_full(), "the crate was not mended");
    }

    fn app_with_assets() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::state::app::StatesPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::render::mesh::MeshPlugin,
        ));
        app.init_asset::<StandardMaterial>();
        app.add_plugins(crate::common::skeleton::ClipAssetsPlugin);
        app.init_state::<AppMode>()
            .init_resource::<PackAssets>()
            .init_resource::<CollisionWorld>()
            .init_resource::<WeaponCatalog>()
            .add_plugins(WorldPropPlugin);
        app
    }

    /// Run with GRACKLE_BENCH_MAP pointing to a blueprint. Keep loading and placement out of the timings.
    #[test]
    #[ignore = "local map timing"]
    fn time_map_collisions() {
        use crate::game::ragdoll_soak::{Case, humanoid_rig};
        use std::time::Instant;
        let path = std::env::var("GRACKLE_BENCH_MAP").unwrap();
        let mut timeline = crate::editor::save::load(std::path::Path::new(&path)).unwrap().timeline;
        timeline.resolve_all();
        let mut app = app_with_assets();
        let mut volumes = Vec::new();
        let mut stairs = Vec::new();
        for (_, feature) in timeline.active_features() {
            let object = feature.object();
            volumes.extend(object.volumes());
            stairs.extend(object.stairs());
            stairs.extend(object.standing_copies().iter().filter_map(|copy| copy.object.stairs()));
        }
        app.insert_resource(timeline);
        app.world_mut().run_system_once(crate::editor::editable::FeatureTimeline::sync_entities).unwrap();
        app.world_mut().resource_mut::<CollisionWorld>().rebuild_map(&volumes, &stairs);
        for _ in 0..3 {
            app.update();
        }
        app.world_mut().run_system_once(collide_with_props).unwrap();
        let world = app.world().resource::<CollisionWorld>();
        let mut low = Vec3::splat(f32::MAX);
        let mut high = Vec3::splat(f32::MIN);
        for volume in volumes {
            let (min, max) = volume.shape.bounds();
            low = low.min(min);
            high = high.max(max);
        }
        let rig = humanoid_rig();
        let cases: Vec<_> = (0..12).map(|seed| Case::rolled(seed, &rig, world, low, high)).collect();
        eprintln!("{} solid shapes, {} ray shapes", world.props().len(), world.shots().len());
        for _ in 0..5 {
            let mut bodies: Vec<_> = cases.iter().flat_map(|case| case.corpses(&rig, world)).collect();
            let start = Instant::now();
            for _ in 0..32 {
                for body in &mut bodies {
                    body.step(&rig, world, -crate::common::movement_rules::DEFAULT_GRAVITY, 1.0 / 64.0);
                }
            }
            let elapsed = start.elapsed();
            let sum: Vec3 = bodies.iter().map(|body| body.pelvis()).sum();
            eprintln!("{} pieces, 32 ticks {elapsed:?}, checksum {sum:?}", bodies.len());
        }
    }

    #[test]
    fn repeated_cacti_share_one_mesh_per_material_and_bone() {
        let mut app = app_with_assets();
        let model = "cactus_prickly_pear_03";
        feature(app.world_mut(), model, Vec3::ZERO);
        feature(app.world_mut(), model, Vec3::X);
        app.update();
        app.update();

        let world = app.world_mut();
        let mut query = world.query::<&DrawnProp>();
        let props = query.iter(world).collect::<Vec<_>>();
        let [a, b] = props.as_slice() else { panic!("expected two props") };
        let original = &world.resource::<PropCache>().get(model).unwrap().parts;
        let meshes = world.resource::<Assets<Mesh>>();
        let handles = |prop: &DrawnProp| prop.parts.iter().map(|&entity| {
            let mesh = world.get::<Mesh3d>(entity).unwrap();
            let material = world.get::<MeshMaterial3d<LitMaterial>>(entity).unwrap();
            (mesh.0.id(), material.0.id())
        }).collect::<Vec<_>>();
        let drawn = handles(a);
        assert_eq!(drawn, handles(b));
        assert!(drawn.len() < original.len());
        assert_eq!(
            drawn.iter().map(|&(mesh, _)| meshes.get(mesh).unwrap().indices().unwrap().len()).sum::<usize>(),
            original.iter().map(|part| meshes.get(&part.mesh).unwrap().indices().unwrap().len()).sum::<usize>(),
        );
    }

    /// The shipped crate, from its file to something that can be shot and
    /// walked into. Fails if any link between the archetype and the
    /// components it stands for breaks.
    #[test]
    fn a_placed_crate_is_shootable_solid_and_drawn() {
        if std::fs::metadata("assets/default/props/crate.gpp").is_err() {
            // Not run from the repo root.
            return;
        }
        let mut app = app_with_assets();
        app.world_mut()
            .spawn((PropMarker, PropModel("crate".into()), Transform::from_xyz(2.0, 0.0, 0.0)));
        app.update();
        app.update();

        let world = app.world_mut();
        let (health, boxes, drawn) = world
            .query_filtered::<(&Damageable, &Hitboxes, &DrawnProp), With<WorldProp>>()
            .single(world)
            .expect("the crate was not stood up with health, hitboxes and a model");
        assert_eq!(health.max(), 75);
        assert!(boxes.head.is_none(), "a crate has a head");
        assert!(boxes.body.contains(Vec3::new(2.0, 0.3, 0.0)));
        assert!(!drawn.parts.is_empty(), "nothing was drawn");

        world.run_system_once(collide_with_props).unwrap();
        let collision = world.resource::<CollisionWorld>();
        assert_eq!(collision.props().len(), 1, "the crate is not solid");
    }

    /// The shipped crate jolts when it is hurt and is still again once its `hit` clip ends.
    #[test]
    fn a_hurt_crate_plays_its_hit_clip_and_settles() {
        if std::fs::metadata("assets/default/props/crate.gpp").is_err() {
            return;
        }
        let mut app = app_with_assets();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_millis(40)));
        app.world_mut().spawn((PropMarker, PropModel("crate".into()), Transform::default()));
        app.update();
        app.update();
        let (instance, part) = {
            let world = app.world_mut();
            let (instance, drawn) = world.query::<(Entity, &DrawnProp)>().single(world).unwrap();
            (instance, drawn.parts[0])
        };
        let at = |app: &App| *app.world().get::<Transform>(part).unwrap();
        assert_eq!(at(&app), Transform::IDENTITY, "a crate nobody hurt is moving");

        app.world_mut().write_message(DamageDealt {
            target: instance,
            source: crate::common::damage::DamageSource::World,
            amount: 10,
            remaining: 65,
            point: Vec3::ZERO,
            from: None,
            cause: default(),
        });
        app.update();
        assert!(at(&app).translation.y > 0.01, "the crate did not jolt: {:?}", at(&app));
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(at(&app), Transform::IDENTITY, "the crate never settled");
    }

    fn adopt_pickup(app: &mut App, style: PickupStyle) {
        let mut doc = crate::prop::document::PropDoc::new("hovering");
        doc.push(crate::prop::feature::FeatureOp::Primitive {
            shape: crate::prop::solid::Shape::boxed([0.2; 3]),
            placement: Default::default(),
            surface: Default::default(),
        });
        doc.archetype = Archetype::Pickup;
        doc.pickup.style = style;
        adopt(app, "hovering", &doc);
    }

    fn adopt(app: &mut App, name: &str, doc: &crate::prop::document::PropDoc) {
        let world = app.world_mut();
        world.resource_scope(|world, mut cache: Mut<PropCache>| {
            world.resource_scope(|world, mut meshes: Mut<Assets<Mesh>>| {
                world.resource_scope(|world, mut materials: Mut<Assets<LitMaterial>>| {
                    world.resource_scope(|world, mut surfaces: Mut<SurfaceMaterials>| {
                        let mut clips = world.resource_mut::<Assets<Clip>>();
                        cache.adopt(name, doc, &mut meshes, &mut materials, &mut surfaces, &mut clips, None);
                    });
                });
            });
        });
    }

    #[test]
    fn a_placed_props_parameters_survive_the_wire_encoding() {
        let tuple = birdbrain::Value::tuple(vec![birdbrain::Value::Number(1.0), birdbrain::Value::Number(2.5)]).unwrap();
        let given = Given::new([("size".to_string(), tuple), ("label".to_string(), birdbrain::Value::Text("tall".into()))].into());
        let prop = WorldProp { model: "post".into(), at: Vec3::ONE, rotation: Quat::IDENTITY, given };
        assert_eq!(postcard::from_bytes::<WorldProp>(&postcard::to_allocvec(&prop).unwrap()).unwrap(), prop);
    }

    /// Fails if a placement's parameters do not reach its bake, or two placements giving the same
    /// values bake twice.
    #[test]
    fn each_placement_bakes_with_its_parameters_and_equal_values_share_a_bake() {
        use crate::common::field::Field;
        let mut app = app_with_assets();
        let mut doc = crate::prop::document::PropDoc::new("post");
        let (mut rows, mut next_row) = (Vec::new(), 0);
        crate::editor::variables::add_row(&mut rows, &mut next_row, "height", "1");
        rows[0].parameter = true;
        doc.push(crate::prop::feature::FeatureOp::Variables { next_row, rows });
        doc.push(crate::prop::feature::FeatureOp::Collider {
            roles: [crate::prop::collider::ColliderRole::Solid].into(),
            hurt_per_second: crate::prop::collider::DEFAULT_HURT_PER_SECOND,
            shape: crate::prop::collider::ColliderShape::Box { size: Field::new("=(0.2, height, 0.2)") },
            placement: Default::default(),
        });
        doc.archetype = Archetype::Obstacle;
        adopt(&mut app, "post", &doc);
        let tall = Given::new([("height".to_string(), birdbrain::Value::Number(2.0))].into());
        for (x, given) in [(0.0, Given::default()), (2.0, tall.clone()), (4.0, tall.clone())] {
            app.world_mut().spawn((PropMarker, PropModel("post".into()), PropParameters(given), Transform::from_xyz(x, 0.0, 0.0)));
        }
        for _ in 0..3 {
            app.update();
        }
        let cache = app.world().resource::<PropCache>();
        let height = |baked: &BakedProp| baked.colliders[0].shape.half_extents().y * 2.0;
        assert!((height(cache.get("post").unwrap()) - 1.0).abs() < 1e-5);
        let instance = cache.get_given("post", &tall).expect("the tall posts were baked");
        assert!((height(instance) - 2.0).abs() < 1e-5);
        let bake = instance.bake;
        let world = app.world_mut();
        let placed: Vec<(f32, f32)> = world
            .query::<(&WorldProp, &PlacedColliders)>()
            .iter(world)
            .map(|(prop, colliders)| {
                let shape = &colliders.playing(crate::prop::collider::ColliderRole::Solid)[0];
                (prop.at.x, shape.bounds().1.y - shape.bounds().0.y)
            })
            .collect();
        assert_eq!(placed.len(), 3);
        for (x, height) in placed {
            let wanted = if x == 0.0 { 1.0 } else { 2.0 };
            assert!((height - wanted).abs() < 1e-4, "the post at {x} is {height} tall");
        }
        assert_eq!(world.resource::<PropCache>().get_given("post", &tall).unwrap().bake, bake, "baked once for both");
        let unused = Given::new([("label".to_string(), birdbrain::Value::Text("old".into())), ("height".to_string(), birdbrain::Value::Bool(true))].into());
        let cache = world.resource::<PropCache>();
        assert_eq!(cache.get_given("post", &unused).unwrap().bake, cache.get("post").unwrap().bake, "values the bake ignores share the default bake");
    }

    /// Fails if changing a placement's values, as a drag does every frame, inserts onto the instance
    /// it replaces (a panic) or leaves more than one standing.
    #[test]
    fn dragging_a_parameter_replaces_the_instance_each_frame() {
        use crate::common::field::Field;
        let mut app = app_with_assets();
        let mut doc = crate::prop::document::PropDoc::new("post");
        let (mut rows, mut next_row) = (Vec::new(), 0);
        crate::editor::variables::add_row(&mut rows, &mut next_row, "height", "1");
        rows[0].parameter = true;
        doc.push(crate::prop::feature::FeatureOp::Variables { next_row, rows });
        doc.push(crate::prop::feature::FeatureOp::Primitive {
            shape: crate::prop::solid::Shape::boxed([0.2; 3]),
            placement: Default::default(),
            surface: Default::default(),
        });
        doc.push(crate::prop::feature::FeatureOp::Collider {
            roles: [crate::prop::collider::ColliderRole::Solid].into(),
            hurt_per_second: crate::prop::collider::DEFAULT_HURT_PER_SECOND,
            shape: crate::prop::collider::ColliderShape::Box { size: Field::new("=(0.2, height, 0.2)") },
            placement: Default::default(),
        });
        doc.archetype = Archetype::Obstacle;
        adopt(&mut app, "post", &doc);
        let feature = app.world_mut().spawn((PropMarker, PropModel("post".into()), PropParameters::default(), Transform::default())).id();
        app.update();
        for step in 1..=6 {
            let height = 1.0 + step as f64 * 0.1;
            let given = Given::new([("height".to_string(), birdbrain::Value::Number(height))].into());
            app.world_mut().entity_mut(feature).insert(PropParameters(given));
            app.update();
        }
        app.update();
        let world = app.world_mut();
        let standing: Vec<f32> = world
            .query::<(&WorldProp, &PlacedColliders)>()
            .iter(world)
            .map(|(_, colliders)| {
                let (low, high) = colliders.playing(crate::prop::collider::ColliderRole::Solid)[0].bounds();
                high.y - low.y
            })
            .collect();
        assert_eq!(standing.len(), 1);
        assert!((standing[0] - 1.6).abs() < 1e-4, "the post is {} tall", standing[0]);
    }

    #[test]
    fn a_placed_fan_turns_on_its_idle() {
        use crate::common::skeleton::clip::{Channel, Key, Track};
        use crate::common::skeleton::interpolation::Interpolation;

        let mut app = app_with_assets();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_millis(100)));
        let mut doc = crate::prop::document::PropDoc::new("fan");
        let blade = doc.push(crate::prop::feature::FeatureOp::Primitive {
            shape: crate::prop::solid::Shape::boxed([0.6, 0.02, 0.1]),
            placement: Default::default(),
            surface: Default::default(),
        });
        doc.archetype = Archetype::Obstacle;
        doc.bones.push(crate::prop::rig::PropBone { parts: vec![blade], ..crate::prop::rig::PropBone::new("rotor", Vec3::ZERO) });
        let mut idle = Clip { length: 1.0, looping: true, ..default() };
        idle.tracks.push(Track::of(Channel::PropBone {
            bone: "rotor".into(),
            keys: vec![
                Key::all(0.0, [0.0, 0.0, 0.0], Interpolation::Linear),
                Key::all(1.0, [0.0, std::f32::consts::PI, 0.0], Interpolation::Linear),
            ],
        }));
        doc.animations.clips.insert(IDLE_CLIP.into(), idle);
        adopt(&mut app, "fan", &doc);
        app.world_mut().spawn((PropMarker, PropModel("fan".into()), Transform::default()));
        for _ in 0..4 {
            app.update();
        }
        let world = app.world_mut();
        let drawn = world.query::<&DrawnProp>().single(world).unwrap();
        let turned = world.get::<Transform>(drawn.parts[0]).unwrap().rotation;
        assert!(turned.angle_between(Quat::IDENTITY) > 0.1, "the fan stood still");
    }

    /// Fails if a client does not hide a pickup taken on the server, or show it when it is back.
    #[test]
    fn a_client_hides_a_pickup_the_server_says_is_taken() {
        let mut app = app_with_assets();
        app.insert_resource(crate::common::net::NetRole::Client { host: "localhost".into(), port: 1 });
        adopt_pickup(&mut app, PickupStyle::Quake);
        let instance = app
            .world_mut()
            .spawn((WorldProp { model: "hovering".into(), at: Vec3::ZERO, rotation: Quat::IDENTITY, given: Default::default() }, Pickup::default()))
            .id();
        let shown = |app: &mut App| {
            app.update();
            app.update();
            let world = app.world_mut();
            let drawn = world.get::<DrawnProp>(instance).expect("the client drew nothing").parts.clone();
            assert!(!drawn.is_empty());
            drawn.iter().all(|part| world.get::<Visibility>(*part) != Some(&Visibility::Hidden))
        };
        assert!(shown(&mut app), "a pickup standing was hidden");
        app.world_mut().get_mut::<Pickup>(instance).unwrap().taken = true;
        assert!(!shown(&mut app), "a pickup taken was still drawn");
        app.world_mut().get_mut::<Pickup>(instance).unwrap().taken = false;
        assert!(shown(&mut app), "a pickup back was still hidden");
    }

    /// Fails if a machine that becomes a client keeps the pickups it stood up alone, or going back
    /// to solo does not stand them up.
    #[test]
    fn a_client_draws_only_the_servers_pickups() {
        let mut app = app_with_assets();
        adopt_pickup(&mut app, PickupStyle::Quake);
        app.world_mut().spawn((PropMarker, PropModel("hovering".into()), Transform::default()));
        let ours = |app: &mut App| {
            app.update();
            app.update();
            let world = app.world_mut();
            world.query_filtered::<(), With<WorldProp>>().iter(world).count()
        };
        assert_eq!(ours(&mut app), 1, "solo stood up no pickup");
        app.insert_resource(crate::common::net::NetRole::Client { host: "localhost".into(), port: 1 });
        assert_eq!(ours(&mut app), 0, "a client kept the pickup it stood up alone");
        app.insert_resource(crate::common::net::NetRole::Solo);
        assert_eq!(ours(&mut app), 1, "back to solo, the pickup was not stood up again");
    }

    /// Fails if a TF2 pickup turns while it is being placed, or stops turning
    /// in a round.
    #[test]
    fn a_tf2_pickup_turns_only_in_a_round() {
        let mut app = app_with_assets();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_millis(100)));
        adopt_pickup(&mut app, PickupStyle::Tf2);
        app.world_mut().spawn((PropMarker, PropModel("hovering".into()), Transform::default()));
        let turn = |app: &mut App| {
            for _ in 0..3 {
                app.update();
            }
            let world = app.world_mut();
            let drawn = world.query::<&DrawnProp>().single(world).unwrap();
            world.get::<Transform>(drawn.parts[0]).unwrap().rotation
        };

        assert_eq!(turn(&mut app), Quat::IDENTITY, "it turned in the editor");
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        assert_ne!(turn(&mut app), Quat::IDENTITY, "it stood still in a round");
    }

    /// Fails if flipping the style moves what the pickup is taken through, or
    /// if flipping it back leaves the drawing in the air.
    #[test]
    fn a_tf2_pickup_hovers_where_a_quake_one_sits() {
        let mut app = app_with_assets();
        adopt_pickup(&mut app, PickupStyle::Tf2);
        let at = Vec3::new(1.0, 2.0, 3.0);
        app.world_mut().spawn((PropMarker, PropModel("hovering".into()), Transform::from_translation(at)));
        app.update();
        app.update();

        let world = app.world_mut();
        let (prop, drawn) = world.query::<(&WorldProp, &DrawnProp)>().single(world).unwrap();
        assert_eq!(prop.at, at, "the instance moved with its drawing");
        let part = drawn.parts[0];
        assert_eq!(world.get::<Transform>(part).unwrap().translation, Vec3::Y * HOVER);

        adopt_pickup(&mut app, PickupStyle::Quake);
        app.update();
        app.update();
        let world = app.world_mut();
        let drawn = world.query::<&DrawnProp>().single(world).unwrap();
        assert_eq!(*world.get::<Transform>(drawn.parts[0]).unwrap(), Transform::IDENTITY);
    }

    #[test]
    fn a_placed_pickup_is_not_solid() {
        if std::fs::metadata("assets/default/props/health_pack.gpp").is_err() {
            return;
        }
        let mut app = app_with_assets();
        app.world_mut().spawn((PropMarker, PropModel("health_pack".into()), Transform::IDENTITY));
        app.update();
        app.update();

        let world = app.world_mut();
        assert!(world.query_filtered::<(), (With<WorldProp>, With<Pickup>)>().single(world).is_ok());
        world.run_system_once(collide_with_props).unwrap();
        assert!(world.resource::<CollisionWorld>().props().is_empty(), "a health pack is a wall");
    }

    #[test]
    fn colliders_reach_the_collision_world_by_their_roles() {
        use crate::prop::collider::ColliderShape;
        use crate::prop::feature::FeatureOp;
        let mut app = app_with_assets();
        let mut doc = crate::prop::document::PropDoc::new("rack");
        doc.archetype = Archetype::Obstacle;
        for roles in [vec![ColliderRole::Solid, ColliderRole::Shots], vec![ColliderRole::Solid], vec![ColliderRole::Trigger]] {
            doc.push(FeatureOp::Collider {
                roles: roles.into_iter().collect(),
                hurt_per_second: crate::prop::collider::DEFAULT_HURT_PER_SECOND,
                shape: ColliderShape::boxed([0.5; 3]),
                placement: crate::prop::profile::Placement::new([0.0, 0.25, 0.0], [0.0, 0.5, 0.0]),
            });
        }
        adopt(&mut app, "rack", &doc);
        app.world_mut().spawn((PropMarker, PropModel("rack".into()), Transform::from_xyz(3.0, 0.0, 0.0)));
        app.update();
        app.update();

        let world = app.world_mut();
        world.run_system_once(collide_with_props).unwrap();
        let collision = world.resource::<CollisionWorld>();
        assert_eq!((collision.props().len(), collision.shots().len()), (2, 1));
        assert!(collision.props()[0].overlaps(Vec3::new(3.0, 0.25, 0.0), Vec3::splat(0.1)), "not where the prop stands");
    }

    fn touching(world: &mut World, role: ColliderRole) -> Entity {
        let mut placed = PlacedColliders { origin: Vec3::new(0.0, 0.5, 0.0), ..default() };
        placed.push(role, PropShape::sphere(Vec3::new(0.0, 1.0, 0.0), 0.5), 25);
        world.spawn(placed);
        world.init_resource::<Messages<crate::common::damage::Kill>>();
        world.init_resource::<Messages<crate::common::damage::Damage>>();
        world.init_resource::<Time<Fixed>>();
        let inside = world.spawn((Player::default(), PhysicsBody::at(Vec3::new(0.0, 1.0, 0.7)), Stance::Standing)).id();
        world.spawn((Player::default(), PhysicsBody::at(Vec3::new(5.0, 1.0, 0.0)), Stance::Standing));
        world.run_system_once(act_on_bodies_touching_props).unwrap();
        inside
    }

    #[test]
    fn resupply_requires_leaving_before_another_refill() {
        let mut world = World::new();
        let body = touching(&mut world, ColliderRole::Resupply);
        let (mut catalog, _) = rifle();
        let id = WeaponId::of("rifle");
        let other = with_launcher(&mut catalog);
        let equipped = Equipped::carrying([id, other]);
        let full = Ammo::full(&catalog.get(id).unwrap().magazine);
        let other_full = Ammo::full(&catalog.get(other).unwrap().magazine);
        world.insert_resource(catalog);
        let mut health = Damageable::with_health(125);
        health.apply(60);
        world.entity_mut(body).insert((health, equipped, Ammo::default()));
        let mut schedule = Schedule::default();
        schedule.add_systems(resupply_on_entry);
        schedule.run(&mut world);
        assert_eq!(world.get::<Damageable>(body).unwrap().health(), 125);
        assert_eq!(world.get::<Ammo>(body).unwrap().at(other), Some(&other_full));
        assert_eq!(world.get::<Ammo>(body).unwrap().at(id), Some(&full));

        world.get_mut::<Damageable>(body).unwrap().apply(20);
        world.get_mut::<Ammo>(body).unwrap().at_mut(id).reserve = 0;
        schedule.run(&mut world);
        assert_eq!(world.get::<Damageable>(body).unwrap().health(), 105);
        assert_eq!(world.get::<Ammo>(body).unwrap().at(id).unwrap().reserve, 0);
        world.get_mut::<PhysicsBody>(body).unwrap().current.x = 5.0;
        schedule.run(&mut world);
        world.get_mut::<PhysicsBody>(body).unwrap().current.x = 0.0;
        schedule.run(&mut world);
        assert!(world.get::<Damageable>(body).unwrap().is_full());
        assert_eq!(world.get::<Ammo>(body).unwrap().at(id), Some(&full));
    }

    #[test]
    fn a_hurting_collider_hurts_from_the_props_origin() {
        let mut world = World::new();
        touching(&mut world, ColliderRole::Hurts);
        let hurts: Vec<_> = world.resource_mut::<Messages<crate::common::damage::Damage>>().drain().collect();
        assert_eq!(hurts.len(), 1, "{hurts:?}");
        assert_eq!(hurts[0].from, Some(Vec3::new(0.0, 0.5, 0.0)));
    }

    #[test]
    fn a_killing_collider_kills_only_whoever_touches_it() {
        let mut world = World::new();
        let inside = touching(&mut world, ColliderRole::Kills);
        let kills: Vec<_> = world.resource_mut::<Messages<crate::common::damage::Kill>>().drain().collect();
        assert_eq!(kills.len(), 1, "{kills:?}");
        assert_eq!(kills[0].target, inside);
    }

    #[test]
    fn an_igniting_collider_sets_alight_only_whoever_touches_it() {
        let mut world = World::new();
        let inside = touching(&mut world, ColliderRole::Ignites);
        let mut alight = world.query_filtered::<Entity, With<crate::common::flame::Burning>>();
        assert_eq!(alight.iter(&world).collect::<Vec<_>>(), vec![inside]);
        assert!(world.resource::<Messages<crate::common::damage::Kill>>().is_empty());
    }

    #[test]
    fn a_hurting_collider_hurts_at_once_then_once_a_second() {
        let mut world = World::new();
        let inside = touching(&mut world, ColliderRole::Hurts);
        let drain = |world: &mut World| -> Vec<(Entity, u32)> {
            world.resource_mut::<Messages<crate::common::damage::Damage>>().drain().map(|hurt| (hurt.target, hurt.amount)).collect()
        };
        assert_eq!(drain(&mut world), vec![(inside, 25)]);
        let tick = std::time::Duration::from_secs_f32(0.25);
        for _ in 0..3 {
            world.resource_mut::<Time<Fixed>>().advance_by(tick);
            world.run_system_once(act_on_bodies_touching_props).unwrap();
        }
        assert!(drain(&mut world).is_empty(), "hurt again inside the second");
        world.resource_mut::<Time<Fixed>>().advance_by(tick);
        world.run_system_once(act_on_bodies_touching_props).unwrap();
        assert_eq!(drain(&mut world), vec![(inside, 25)]);
    }

    fn rifle() -> (WeaponCatalog, Equipped) {
        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon {
            key: "rifle".into(),
            id: WeaponId::of("rifle"),
            name_key: "weapon.names.rifle".into(),
            model: None,
            icon: None,
            bucket: 1,
            deploy: 0.0,
            primary: Mounted::EMPTY,
            secondary: Mounted::EMPTY,
            scoped_primary: None,
            magazine: Magazine { clip: Some(10), reserve: 40, reload: 1.0, reload_one_at_a_time: false, first_reload: None },
            rev: None,
        });
        let rifle = WeaponId::of("rifle");
        (catalog, Equipped::carrying([rifle]))
    }

    fn with_launcher(catalog: &mut WeaponCatalog) -> WeaponId {
        let id = WeaponId::of("launcher");
        catalog.insert(Weapon {
            key: "launcher".into(),
            id,
            name_key: "weapon.names.launcher".into(),
            model: Some("rocket_launcher".into()),
            icon: None,
            bucket: 4,
            deploy: 0.0,
            primary: Mounted::EMPTY,
            secondary: Mounted::EMPTY,
            scoped_primary: None,
            magazine: Magazine { clip: Some(4), reserve: 20, reload: 1.0, reload_one_at_a_time: true, first_reload: None },
            rev: None,
        });
        id
    }

    fn gives(weapon: WeaponId) -> GivesWeapon {
        GivesWeapon { weapon, ammo: 0.5, respawn: 15.0, style: PickupStyle::Tf2 }
    }

    /// Runs [`give_weapon`] on a body carrying `equipped`, returning what it
    /// gained and how it came out.
    fn take_weapon(
        gives: GivesWeapon,
        equipped: Equipped,
        ammo: Ammo,
        catalog: &WeaponCatalog,
    ) -> (bool, Equipped, Ammo, Trigger) {
        take_weapon_drawing(gives, equipped, ammo, catalog, true)
    }

    fn take_weapon_drawing(
        gives: GivesWeapon,
        equipped: Equipped,
        ammo: Ammo,
        catalog: &WeaponCatalog,
        draws: bool,
    ) -> (bool, Equipped, Ammo, Trigger) {
        let mut world = World::new();
        let body = world.spawn((equipped, ammo)).id();
        let mut trigger = Trigger::default();
        let mut query = world.query::<(&mut Equipped, &mut Ammo)>();
        let (mut e, mut a) = query.get_mut(&mut world, body).unwrap();
        let gained = give_weapon(&gives, &mut e, &mut a, &mut trigger, catalog, draws);
        (gained, world.get::<Equipped>(body).unwrap().clone(), world.get::<Ammo>(body).unwrap().clone(), trigger)
    }

    #[test]
    fn a_weapon_not_carried_is_added_with_full_ammo() {
        let (mut catalog, equipped) = rifle();
        let launcher = with_launcher(&mut catalog);

        let (gained, equipped, ammo, _) = take_weapon(gives(launcher), equipped, Ammo::default(), &catalog);

        assert!(gained);
        assert_eq!(equipped.carried(), [WeaponId::of("rifle"), launcher]);
        assert_eq!((ammo.at(launcher).unwrap().clip, ammo.at(launcher).unwrap().reserve), (4, 20));
    }

    /// A body taunting keeps the weapon its taunt may be using.
    #[test]
    fn a_weapon_taken_mid_taunt_is_carried_but_not_drawn() {
        let (mut catalog, equipped) = rifle();
        let launcher = with_launcher(&mut catalog);
        let held = equipped.held();

        let (gained, equipped, _, _) = take_weapon_drawing(gives(launcher), equipped, Ammo::default(), &catalog, false);

        assert!(gained);
        assert!(equipped.carries(launcher));
        assert_eq!(equipped.held(), held, "the pickup was drawn mid-taunt");
    }

    #[test]
    fn a_weapon_already_carried_tops_up_its_reserve_and_then_is_walked_past() {
        let (catalog, equipped) = rifle();
        let mut ammo = Ammo::default();
        ammo.at_mut(WeaponId::of("rifle")).reserve = 10;

        let (gained, equipped, ammo, _) = take_weapon(gives(WeaponId::of("rifle")), equipped, ammo, &catalog);
        assert!(gained);
        assert_eq!(ammo.at(WeaponId::of("rifle")).unwrap().reserve, 30);

        let (gained, _, ammo, _) = take_weapon(gives(WeaponId::of("rifle")), equipped.clone(), ammo, &catalog);
        assert!(gained);
        assert_eq!(ammo.at(WeaponId::of("rifle")).unwrap().reserve, 40, "topped up past the reserve");
        let (gained, _, _, _) = take_weapon(gives(WeaponId::of("rifle")), equipped, ammo, &catalog);
        assert!(!gained, "a full reserve took it");
    }

    /// The class's six loadout slots are no bound on what a body carries.
    #[test]
    fn a_body_carrying_many_weapons_still_takes_a_new_one() {
        let (mut catalog, _) = rifle();
        let launcher = with_launcher(&mut catalog);
        let many: Vec<WeaponId> = (0..12).map(|n| WeaponId::of(&format!("filler {n}"))).collect();
        let equipped = Equipped::carrying(many);

        let (gained, after, _, _) = take_weapon(gives(launcher), equipped, Ammo::default(), &catalog);
        assert!(gained);
        assert_eq!(after.carried().len(), 13);
        assert_eq!(after.held(), Some(launcher));
    }

    #[test]
    fn a_new_weapon_is_drawn_and_one_already_carried_is_not() {
        let (mut catalog, equipped) = rifle();
        let launcher = with_launcher(&mut catalog);
        let mut quick = catalog.get(launcher).unwrap().clone();
        quick.deploy = 0.5;
        catalog.insert(quick);
        let mut ammo = Ammo::default();
        ammo.at_mut(WeaponId::of("rifle")).reloading = 1.0;

        let (_, drawn, ammo, trigger) = take_weapon(gives(launcher), equipped, ammo, &catalog);
        assert_eq!(drawn.held(), Some(launcher));
        assert!(!trigger.deployed(), "it was drawn without a deploy");
        assert_eq!(ammo.at(WeaponId::of("rifle")).unwrap().reloading, 0.0, "the rifle went on reloading in a holster");

        let mut low = ammo.clone();
        low.at_mut(WeaponId::of("rifle")).reserve = 0;
        let (gained, after, _, trigger) = take_weapon(gives(WeaponId::of("rifle")), drawn.clone(), low, &catalog);
        assert!(gained);
        assert_eq!(after.held(), Some(launcher), "topping up the rifle drew it");
        assert!(trigger.deployed());
    }

    #[test]
    fn a_weapon_hovers_with_its_lowest_point_at_the_hover_height_in_either_style() {
        for style in PickupStyle::ALL {
            let mut world = World::new();
            world.insert_resource(Time::<()>::default());
            world.insert_resource(State::new(AppMode::Editor));
            world.init_resource::<PropCache>();
            world.insert_resource(Assets::<Clip>::default());
            let part = world.spawn((WorldPropPart, Transform::IDENTITY)).id();
            world.spawn((
                WorldProp { model: "launcher".into(), at: Vec3::ZERO, rotation: Quat::IDENTITY, given: Default::default() },
                DrawnProp { model: "launcher".into(), generation: 0, parts: vec![part] },
                GivesWeapon { style, ..gives(WeaponId::of("launcher")) },
                // The grip is 0.2 m above the weapon's lowest point.
                RestsOn(0.2),
            ));

            world.run_system_once(place_world_prop_parts).unwrap();
            assert_eq!(world.get::<Transform>(part).unwrap().translation.y, 0.2 + WEAPON_HOVER, "{style:?}");
        }
    }

    #[test]
    fn a_weapon_pickup_stands_up_drawn_as_its_weapon_and_goes_with_its_feature() {
        let mut world = World::new();
        let (mut catalog, _) = rifle();
        let launcher = with_launcher(&mut catalog);
        world.insert_resource(catalog);
        let spec = crate::editor::weapon_pickup::WeaponPickupSpec {
            weapon: launcher,
            ammo: 0.5,
            respawn: 15.0,
            style: PickupStyle::Tf2,
        };
        let feature = world.spawn((spec, Transform::from_xyz(1.0, 0.0, 2.0))).id();

        world.run_system_once(sync_weapon_pickups).unwrap();
        world.flush();
        let (prop, gives) = world.query::<(&WorldProp, &GivesWeapon)>().single(&world).unwrap();
        assert_eq!(prop.model, "rocket_launcher");
        assert_eq!(prop.at, Vec3::new(1.0, 0.0, 2.0));
        assert_eq!(gives.weapon, launcher);

        world.despawn(feature);
        world.run_system_once(sync_weapon_pickups).unwrap();
        world.flush();
        assert_eq!(world.query::<&WorldProp>().iter(&world).count(), 0);
    }

    /// Breaks if a body marked [`NoPickups`] takes a pickup it stands in, or one without the mark
    /// does not.
    #[test]
    fn a_body_with_no_pickups_walks_through_one() {
        let (mut catalog, equipped) = rifle();
        let launcher = with_launcher(&mut catalog);
        let mut world = World::new();
        world.insert_resource(catalog);
        world.init_resource::<PropCache>();
        world.init_resource::<Time>();
        world.init_resource::<Messages<Healed>>();
        world.init_resource::<Messages<PickupTaken>>();
        let at = Vec3::new(1.0, 0.0, 2.0);
        let pickup = world.spawn((WorldProp { model: "rocket_launcher".into(), at, rotation: Quat::IDENTITY, given: Default::default() }, Pickup::default(), gives(launcher))).id();
        let body = |world: &mut World| {
            let stance = Stance::Standing;
            world.spawn((Player::default(), PhysicsBody::at(crate::common::class::body_center_from_feet(at)), stance, equipped.clone(), Ammo::default(), Trigger::default())).id()
        };
        let creep = body(&mut world);
        world.entity_mut(creep).insert(NoPickups);
        // The first run works out where the pickup reaches.
        world.run_system_once(take_pickups).unwrap();
        world.run_system_once(take_pickups).unwrap();
        assert!(!world.get::<Pickup>(pickup).unwrap().taken, "the marked body took it");
        assert!(!world.get::<Equipped>(creep).unwrap().carries(launcher));

        let person = body(&mut world);
        world.run_system_once(take_pickups).unwrap();
        assert!(world.get::<Pickup>(pickup).unwrap().taken);
        assert!(world.get::<Equipped>(person).unwrap().carries(launcher));
    }

    #[test]
    fn a_pickup_of_a_weapon_nobody_defines_stands_nothing_up() {
        let mut world = World::new();
        world.insert_resource(WeaponCatalog::default());
        let spec = crate::editor::weapon_pickup::WeaponPickupSpec {
            weapon: WeaponId::of("nothing"),
            ammo: 0.5,
            respawn: 15.0,
            style: PickupStyle::Tf2,
        };
        world.spawn((spec, Transform::IDENTITY));

        world.run_system_once(sync_weapon_pickups).unwrap();
        world.flush();
        assert_eq!(world.query::<&WorldProp>().iter(&world).count(), 0);
    }

    fn give_to(spec: PickupSpec, health: &mut Damageable, ammo: &mut Ammo, equipped: &Equipped, catalog: &WeaponCatalog) -> bool {
        let mut world = World::new();
        let body = world.spawn((*health, ammo.clone())).id();
        let mut query = world.query::<(&mut Damageable, &mut Ammo)>();
        let (h, a) = query.get_mut(&mut world, body).unwrap();
        let gained = give(&spec, Some(h), None, Some((a, equipped)), catalog).is_some();
        *health = *world.get::<Damageable>(body).unwrap();
        *ammo = world.get::<Ammo>(body).unwrap().clone();
        gained
    }

    #[test]
    fn a_health_pack_heals_by_a_fraction_and_is_walked_past_at_full() {
        let (catalog, equipped) = rifle();
        let spec = PickupSpec { kind: PickupKind::Health, amount: 0.25, respawn: 1.0, ..default() };
        let mut ammo = Ammo::default();

        let mut health = Damageable::with_health(200);
        assert!(!give_to(spec, &mut health, &mut ammo, &equipped, &catalog), "full health took it");

        health.apply(120);
        assert!(give_to(spec, &mut health, &mut ammo, &equipped, &catalog));
        assert_eq!(health.health(), 130);
    }

    #[test]
    fn an_ammo_pack_tops_up_reserves_and_no_further() {
        let (catalog, equipped) = rifle();
        let spec = PickupSpec { kind: PickupKind::Ammo, amount: 0.5, respawn: 1.0, ..default() };
        let mut health = Damageable::with_health(100);
        let mut ammo = Ammo::default();
        ammo.at_mut(WeaponId::of("rifle")).reserve = 30;

        assert!(give_to(spec, &mut health, &mut ammo, &equipped, &catalog));
        assert_eq!(ammo.at(WeaponId::of("rifle")).unwrap().reserve, 40, "topped up past the reserve");
        assert!(!give_to(spec, &mut health, &mut ammo, &equipped, &catalog), "full reserves took it");
    }

    #[test]
    fn a_flag_gives_nothing_yet() {
        let (catalog, equipped) = rifle();
        let mut health = Damageable::with_health(100);
        health.apply(50);
        let mut ammo = Ammo::default();
        let spec = PickupSpec { kind: PickupKind::Flag, amount: 1.0, respawn: 1.0, ..default() };
        assert!(!give_to(spec, &mut health, &mut ammo, &equipped, &catalog));
    }

    #[test]
    fn armor_fills_by_a_fraction_of_its_maximum_and_is_walked_past_full() {
        let mut world = World::new();
        let body = world.spawn(Armor::with_max(100)).id();
        let spec = PickupSpec { kind: PickupKind::Armor, amount: 0.6, respawn: 1.0, ..default() };
        let take = |world: &mut World| {
            let armor = world.get_mut::<Armor>(body).unwrap();
            give(&spec, None, Some(armor), None, &WeaponCatalog::default()).is_some()
        };

        assert!(take(&mut world));
        assert_eq!(world.get::<Armor>(body).unwrap().points(), 60);
        assert!(take(&mut world), "a part-full body was refused");
        assert!(world.get::<Armor>(body).unwrap().is_full());
        assert!(!take(&mut world), "full armor took it");
    }
}
