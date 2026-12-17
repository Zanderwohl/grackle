//! Putting a weapon's model in a body's hands. The weapon is placed first,
//! weapon clips move it, and then both arms are solved onto it. See
//! [the plan](../../documentation/weapons-in-hand.md).
//!
//! Nothing is cached on arrival: `Equipped`, the catalog and the model each
//! arrive on their own schedule, so what is drawn is compared with what is
//! held every frame and redrawn when they differ.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;

use crate::common::assets::Assets as PackAssets;
use crate::common::class::Class;
use std::collections::BTreeMap;

use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::play::{
    apply_stack, grip_offsets, ClipAssetsPlugin, ClipStack, Frames, Layer, LayerBlends, Regions,
};
use crate::common::skeleton::rig::ScratchPose;
use crate::common::skeleton::{Pose, Skeleton};
use crate::common::weapon::{Ammo, Equipped, WeaponCatalog, WeaponId};
use crate::common::taunt::{Taunts, WeaponTaunts};
use crate::game::condition::Condition;
use crate::game::player::{LocalPlayer, Player, ViewMode};
use crate::game::skeleton::SkeletonRoot;
use crate::prop::baked::{PropCache, SurfaceMaterials};
use crate::game::collision::CollisionWorld;
use crate::game::spin::BarrelTurn;
use crate::prop::rig::{place_part, OnPropBone, PropRig};
use crate::prop::hold::{carry_frame, grip_hands, weapon_transform, HoldSpec, MuzzleFlashSpec, MuzzleSpec, ViewmodelSpec};

/// Meters above a point to start looking for the floor, and below it to keep
/// looking. Generous: a keyed foot mid-stride is above the ground, and one on a
/// step down is below.
const GROUND_PROBE: f32 = 2.0;
const GROUND_DROP: f32 = 4.0;

/// One drawn part of the weapon a body is holding.
#[derive(Component)]
pub struct HeldPart;

/// Where the weapon is, in the body's own frame. Written by
/// [`place_the_weapon`] and weapon clips; read by the arms and the drawing.
#[derive(Component, Default)]
pub struct WeaponInHand(pub Transform);

/// What is currently drawn in a body's hand, and what it was drawn for.
#[derive(Component, Default)]
#[require(ClipStack, Performance, crate::game::reloading::ReloadSeen, crate::game::sun_map::FineShadowCaster)]
pub struct HeldModel {
    weapon: Option<WeaponId>,
    /// The catalog and prop cache have both answered, possibly with "no
    /// model". Without it, a weapon whose catalog entry had not arrived yet
    /// would be recorded as nothing to draw and never revisited.
    resolved: bool,
    /// Cache generation the answer came from. A server's model can arrive after
    /// a client cached a miss from its own packs.
    cached_at: u64,
    parts: Vec<Entity>,
    /// Copied off the model so the pose layer never needs the prop cache.
    hold: HoldSpec,
    viewmodel: ViewmodelSpec,
    /// In the model's own space.
    muzzle: Option<MuzzleSpec>,
    /// Handles off the bake, so a save refilled under them is what plays.
    clips: BTreeMap<String, Handle<Clip>>,
    rig: PropRig,
    /// The class the hold and clips were chosen for, so a `Class` arriving late re-dresses it.
    class: Option<Class>,
}

/// What a body's weapon, or the viewmodel's, is in the middle of doing. Named
/// rather than held by handle, so a re-bake cannot leave a stale clip playing.
#[derive(Component, Default)]
pub struct Performance {
    playing: Option<Playback>,
    /// A change of weapon restarts the clip; comparing needs no event.
    started_for: Option<WeaponId>,
}

#[derive(Clone, Debug, PartialEq)]
struct Playback {
    clip: WeaponClip,
    /// Real seconds since it started.
    seconds: f32,
    /// The fraction it started at and the seconds the whole clip takes, for a
    /// clip stretched to the weapon's length. `None` plays at its own speed.
    fit: Option<(f32, f32)>,
}

impl Playback {
    fn time(&self, length: f32) -> f32 {
        match self.fit {
            None => self.seconds,
            Some((from, whole)) if whole > 0.0 => (from + self.seconds / whole) * length,
            Some(_) => length,
        }
    }
}

impl Performance {
    /// Cuts whatever was playing: a shot during a deploy matters more.
    pub fn start(&mut self, clip: WeaponClip) {
        self.playing = Some(Playback { clip, seconds: 0.0, fit: None });
    }

    /// Stretched so the whole clip takes `whole` seconds, starting `from` of
    /// the way in.
    pub fn start_fitted(&mut self, clip: WeaponClip, from: f32, whole: f32) {
        self.playing = Some(Playback { clip, seconds: 0.0, fit: Some((from.clamp(0.0, 1.0), whole)) });
    }

    /// Only if `clip` is what is playing.
    pub fn stop(&mut self, clip: &WeaponClip) {
        if self.clip() == Some(clip) {
            self.playing = None;
        }
    }

    pub fn clip(&self) -> Option<&WeaponClip> {
        self.playing.as_ref().map(|playing| &playing.clip)
    }

    /// Where the playing clip is, for a clip of `length`.
    #[cfg(test)]
    pub(crate) fn time_into(&self, length: f32) -> Option<f32> {
        self.playing.as_ref().map(|playing| playing.time(length))
    }
}

/// Where a weapon clip comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum WeaponClip {
    /// One the held prop ships, by name.
    Prop(String),
    /// See [`SharedWeaponClips`].
    Recoil,
    Reload,
}

impl WeaponClip {
    /// A shot's kick, in either view.
    pub fn is_kick(&self) -> bool {
        match self {
            WeaponClip::Recoil => true,
            WeaponClip::Prop(name) => matches!(
                name.strip_suffix("_cycle").unwrap_or(name),
                "recoil" | "alt_recoil" | "fire" | "alt_fire"
            ),
            WeaponClip::Reload => false,
        }
    }
}

/// What a prop that ships no clip of its own plays instead.
#[derive(Resource, Default)]
pub struct SharedWeaponClips {
    pub recoil: Option<Handle<Clip>>,
    pub reload: Option<Handle<Clip>>,
}

pub const RECOIL_CLIP: &str = "recoil";
pub const RELOAD_CLIP: &str = "reload";

fn load_shared_weapon_clips(
    mut commands: Commands,
    packs: Res<PackAssets>,
    mut clips: ResMut<Assets<Clip>>,
    mut named: ResMut<crate::common::clip_file::NamedClips>,
) {
    let recoil = named.load(&packs, &mut clips, RECOIL_CLIP);
    let reload = named.load(&packs, &mut clips, RELOAD_CLIP);
    commands.insert_resource(SharedWeaponClips { recoil, reload });
}

impl HeldModel {
    /// The weapon the parts were built for, and the cache generation they came
    /// from.
    pub fn showing(&self) -> (Option<WeaponId>, u64) {
        (self.weapon, self.cached_at)
    }

    /// The catalog and prop cache have both answered.
    pub fn is_resolved(&self) -> bool {
        self.resolved
    }

    pub fn parts(&self) -> &[Entity] {
        &self.parts
    }

    pub fn hold(&self) -> &HoldSpec {
        &self.hold
    }

    pub fn viewmodel(&self) -> ViewmodelSpec {
        self.viewmodel
    }

    pub fn muzzle(&self) -> Option<Vec3> {
        self.muzzle.as_ref().map(|muzzle| muzzle.point())
    }

    /// The prop bone the muzzle rides on, if it names one the rig has.
    pub fn muzzle_bone(&self) -> Option<OnPropBone> {
        let name = self.muzzle.as_ref()?.bone.as_deref()?;
        self.rig.index_of(name).map(OnPropBone)
    }

    pub fn muzzle_flash(&self) -> Option<MuzzleFlashSpec> {
        self.muzzle.as_ref().and_then(|muzzle| muzzle.flash())
    }

    pub fn rig(&self) -> &PropRig {
        &self.rig
    }

    pub fn has_clip(&self, name: &str) -> bool {
        self.clips.contains_key(name)
    }

    /// Holding something whose prop ships clips of these names, for tests
    /// that only ask which clip is chosen.
    #[cfg(test)]
    pub(crate) fn with_muzzle(muzzle: Vec3) -> HeldModel {
        HeldModel { muzzle: Some(MuzzleSpec { at: muzzle.to_array(), bone: None, flash: None }), ..default() }
    }

    #[cfg(test)]
    pub(crate) fn with_parts_and_muzzle(parts: Vec<Entity>, muzzle: MuzzleSpec, rig: PropRig) -> HeldModel {
        HeldModel { weapon: Some(WeaponId::of("held")), resolved: true, parts, muzzle: Some(muzzle), rig, ..default() }
    }

    #[cfg(test)]
    pub(crate) fn with_hold(hold: HoldSpec) -> HeldModel {
        HeldModel { weapon: Some(WeaponId::of("held")), resolved: true, hold, ..default() }
    }

    #[cfg(test)]
    pub(crate) fn with_clips(names: &[&str]) -> HeldModel {
        let clips = names.iter().map(|name| (name.to_string(), Handle::default())).collect();
        HeldModel { clips, ..default() }
    }
}

pub struct HeldWeaponPlugin;

impl Plugin for HeldWeaponPlugin {
    fn build(&self, app: &mut App) {
        crate::common::air_lit::ensure(app);
        app.add_plugins(ClipAssetsPlugin)
            .init_resource::<PropCache>()
            .init_resource::<SurfaceMaterials>()
            .init_resource::<SharedWeaponClips>()
            .init_resource::<crate::common::clip_file::NamedClips>()
            .init_resource::<WeaponTaunts>()
            .add_systems(Startup, load_shared_weapon_clips)
            .add_systems(Update, (dress_held_weapons, show_held_weapons).chain())
            .add_systems(Update, learn_weapon_taunts)
            .add_systems(Update, bake_what_we_carry.run_if(crate::common::app_mode::simulating))
            // Before propagation, with the bone meshes, or a held part is drawn
            // a frame behind the hand.
            .add_systems(
                PostUpdate,
                place_held_weapons.before(TransformSystems::Propagate),
            );
    }
}

/// What a body's hands resolve to. Split out so the three cases can be tested
/// without a `World`.
#[derive(Debug, PartialEq)]
enum Wanted<'a> {
    /// Held, but the catalog entry has not arrived (it comes on a different
    /// channel). Ask again next frame.
    Unknown,
    /// Settled: empty hands, or a weapon with no model.
    Nothing,
    Model(&'a str),
}

fn wanted_model<'a>(equipped: &Equipped, catalog: &'a WeaponCatalog) -> Wanted<'a> {
    let Some(id) = equipped.held() else {
        return Wanted::Nothing;
    };
    let Some(weapon) = catalog.get(id) else {
        return Wanted::Unknown;
    };
    match weapon.model.as_deref() {
        Some(model) => Wanted::Model(model),
        None => Wanted::Nothing,
    }
}

/// A model the server sent or the prop editor saved is read from the cache; the rest are read off
/// the packs once each, since any later change to one reaches the cache.
fn learn_weapon_taunts(
    catalog: Res<WeaponCatalog>,
    cache: Res<PropCache>,
    packs: Res<PackAssets>,
    mut taunts: ResMut<WeaponTaunts>,
    mut learned_at: Local<Option<u64>>,
    mut on_disk: Local<std::collections::HashMap<String, Option<String>>>,
) {
    if !catalog.is_changed() && *learned_at == Some(cache.generation()) {
        return;
    }
    *learned_at = Some(cache.generation());
    let learned = WeaponTaunts(
        catalog
            .weapons()
            .iter()
            .filter_map(|weapon| {
                let model = weapon.model.as_deref()?;
                let taunt = match cache.get(model) {
                    Some(baked) => baked.taunt.clone(),
                    None => on_disk
                        .entry(model.to_owned())
                        .or_insert_with(|| crate::prop::document::taunt_named_by(&packs, model))
                        .clone(),
                };
                Some((weapon.id, taunt?))
            })
            .collect(),
    );
    taunts.set_if_neq(learned);
}

/// Every carried weapon, not only the one in hand: a prop is photographed when
/// baked, and the selector shows them all.
fn bake_what_we_carry(
    catalog: Res<WeaponCatalog>,
    packs: Res<PackAssets>,
    mut cache: ResMut<PropCache>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut clips: ResMut<Assets<Clip>>,
    ours: Option<Single<&Equipped, With<LocalPlayer>>>,
) {
    let Some(equipped) = ours else { return };
    for id in equipped.carried() {
        let Some(model) = catalog.get(*id).and_then(|weapon| weapon.model.as_deref()) else {
            continue;
        };
        if !cache.knows(model) {
            cache.ensure(model, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clips);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dress_held_weapons(
    mut commands: Commands,
    catalog: Res<WeaponCatalog>,
    packs: Res<PackAssets>,
    mut cache: ResMut<PropCache>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut clip_assets: ResMut<Assets<Clip>>,
    view: Res<ViewMode>,
    taunts: Option<Res<Taunts>>,
    bodies: Query<
        (
            Entity,
            &Equipped,
            Option<&Class>,
            Has<LocalPlayer>,
            Has<crate::game::player::Watched>,
            Option<&HeldModel>,
            Option<&Condition>,
            Option<&RenderLayers>,
        ),
        With<Skeleton>,
    >,
) {
    for (body, equipped, class, ours, watched, drawn, condition, own_layers) in &bodies {
        let ours = ours || watched;
        let held = equipped.held();
        if let Some(drawn) = drawn
            && drawn.weapon == held
            && drawn.resolved
            && drawn.cached_at == cache.generation()
            && drawn.class == class.copied()
        {
            continue;
        }

        match wanted_model(equipped, &catalog) {
            // Recorded only if the held weapon changed, so waiting for a
            // catalog does not re-insert the component every frame.
            Wanted::Unknown => {
                if drawn.is_none_or(|drawn| drawn.weapon != held) {
                    replace_parts(
                        &mut commands, body, drawn, vec![], held, false, HoldSpec::default(),
                        ViewmodelSpec::default(), None, BTreeMap::new(), PropRig::default(), cache.generation(), class.copied(),
                    );
                }
            }
            Wanted::Nothing => {
                replace_parts(
                    &mut commands, body, drawn, vec![], held, true, HoldSpec::default(),
                    ViewmodelSpec::default(), None, BTreeMap::new(), PropRig::default(), cache.generation(), class.copied(),
                )
            }
            Wanted::Model(model) => {
                let mut spawned = Vec::new();
                let mut hold = HoldSpec::default();
                let mut viewmodel = ViewmodelSpec::default();
                let mut muzzle = None;
                let mut clips = BTreeMap::new();
                let mut rig = PropRig::default();
                if let Some(baked) = cache.ensure(
                    model, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clip_assets,
                ) {
                    let parts = baked.parts.clone();
                    hold = baked.hold.for_class(class.copied());
                    viewmodel = baked.viewmodel;
                    muzzle = baked.muzzle.clone();
                    clips = crate::common::skeleton::clip::clips_for_class(
                        &baked.clips,
                        class.map(|class| Class::key(*class)).as_deref(),
                    );
                    rig = baked.rig.clone();
                    for part in parts {
                        let mut spawning = commands.spawn((
                                HeldPart,
                                // Spawned already hidden: `show_held_weapons`
                                // only catches it a frame later, which
                                // flashes the weapon across your view.
                                held_visibility(ours, *view, condition.copied(), taunts.as_deref(), own_layers),
                                Mesh3d(part.mesh),
                                MeshMaterial3d(part.material),
                                // Overwritten by `place_held_weapons`
                                // before it is drawn.
                                Transform::IDENTITY,
                            ));
                        if let Some(bone) = part.bone {
                            spawning.insert(OnPropBone(bone));
                        }
                        spawned.push(spawning.id());
                    }
                }
                let cached_at = cache.generation();
                replace_parts(
                    &mut commands, body, drawn, spawned, held, true, hold, viewmodel, muzzle,
                    clips, rig, cached_at, class.copied(),
                );

            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn replace_parts(
    commands: &mut Commands,
    body: Entity,
    drawn: Option<&HeldModel>,
    parts: Vec<Entity>,
    weapon: Option<WeaponId>,
    resolved: bool,
    hold: HoldSpec,
    viewmodel: ViewmodelSpec,
    muzzle: Option<MuzzleSpec>,
    clips: BTreeMap<String, Handle<Clip>>,
    rig: PropRig,
    cached_at: u64,
    class: Option<Class>,
) {
    if let Some(drawn) = drawn {
        for part in &drawn.parts {
            commands.entity(*part).despawn();
        }
    }
    let model = HeldModel { weapon, resolved, parts: parts.clone(), hold, viewmodel, muzzle, clips, rig, cached_at, class };
    crate::game::body_mesh::hang_parts(commands, body, parts, (model, WeaponInHand::default()));
}

/// Put the weapon where the hold says it goes, composing onto the animator and
/// look pass. Split from [`grip_the_weapon`] so weapon clips can run between
/// placing the weapon and solving the arms onto it.
pub(crate) fn place_the_weapon(
    mut bodies: Query<(
        (Option<&Player>, Option<&crate::game::remote_time::StateBuffer>),
        &Skeleton,
        &Pose,
        Option<&SkeletonRoot>,
        &HeldModel,
        &mut WeaponInHand,
    )>,
) {
    for ((player, remote), skeleton, pose, offset, held, mut weapon) in &mut bodies {
        if !held.resolved || held.weapon.is_none() {
            continue;
        }

        let root = Transform::from_translation(offset.map_or(Vec3::ZERO, |offset| offset.0));
        // `-Z` is forward and positive `X` rotation lifts it: the opposite sign
        // to a spine bone.
        // A body nobody steers, a portrait's, aims level.
        let aim = Quat::from_rotation_x(player.map_or(0.0, |player| crate::game::remote_time::drawn_pitch(player, remote)));

        let Some(placed) = weapon_transform(skeleton, pose, &root, &held.hold, aim) else {
            continue;
        };
        weapon.0 = placed;
        // Give the pistol and the magazine clearance over the singlet.
        // The viewmodel has its own framing and reach calibration.
        if held.class == Some(Class::Strongman) && held.weapon == Some(WeaponId::of("pistol")) {
            weapon.0.translation += aim * Vec3::NEG_Z * 0.025;
        }
    }
}

/// Start the deploy clip when a weapon is brought out, and tick the running
/// clip. A switch is noticed by comparing, so a weapon that resolves late still
/// deploys.
///
/// A clip that ends or is replaced is sent out rather than dropped, and fades
/// at its layer's blend; see `fade_the_layers`.
///
/// Not simulation: nothing here is predicted, replicated or reconciled.
pub(crate) fn perform_weapon_clips(
    time: Res<Time>,
    clips: Res<Assets<Clip>>,
    shared: Option<Res<SharedWeaponClips>>,
    catalog: Res<WeaponCatalog>,
    mut bodies: Query<(&HeldModel, &mut Performance, &mut ClipStack)>,
) {
    let delta = time.delta_secs();
    for (held, mut performance, mut stack) in &mut bodies {
        perform(held, &catalog, shared.as_deref(), &mut performance, &mut stack, &clips, delta);
    }
}

/// For a body or the viewmodel alike.
pub(crate) fn perform(
    held: &HeldModel,
    catalog: &WeaponCatalog,
    shared: Option<&SharedWeaponClips>,
    performance: &mut Performance,
    stack: &mut Mut<ClipStack>,
    clips: &Assets<Clip>,
    delta: f32,
) {
    // A different weapon restarts; the same weapon re-resolving (a re-bake, a
    // late catalog) does not.
    if performance.started_for != held.weapon {
        performance.started_for = held.weapon;
        performance.playing = held.clips.get(DEPLOY).map(|_| Playback {
            clip: WeaponClip::Prop(DEPLOY.to_string()),
            seconds: 0.0,
            fit: None,
        });
    }

    // Fitted to the deploy time here, not at the start: the catalog can
    // arrive after the weapon.
    if let Some(playback) = performance.playing.as_mut()
        && playback.fit.is_none()
        && matches!(&playback.clip, WeaponClip::Prop(name) if name == DEPLOY)
        && let Some(deploy) = held.weapon.and_then(|id| catalog.get(id)).map(|weapon| weapon.deploy)
    {
        if deploy > 0.0 {
            playback.fit = Some((0.0, deploy));
        } else {
            performance.playing = None;
        }
    }

    let Some(playback) = performance.playing.as_mut() else {
        stop(stack);
        return;
    };
    playback.seconds += delta;

    // Resolved every frame: a save mid-round is refilled under the same
    // handle, and a re-bake without this clip ends it.
    let handle = match &playback.clip {
        WeaponClip::Prop(name) => held.clips.get(name.as_str()),
        WeaponClip::Recoil => shared.and_then(|shared| shared.recoil.as_ref()),
        WeaponClip::Reload => shared.and_then(|shared| shared.reload.as_ref()),
    };
    let found = handle.and_then(|handle| Some((handle, clips.get(handle)?)));
    let Some((handle, clip)) = found else {
        performance.playing = None;
        stop(stack);
        return;
    };
    let time = playback.time(clip.length);
    if !clip.looping && time > clip.length {
        performance.playing = None;
        stop(stack);
        return;
    }

    if let Some(playing) = stack.keep(is_the_weapons, Some((Layer::Weapon, handle))) {
        playing.time = time;
    }
}

fn is_the_weapons(layer: Layer) -> bool {
    layer == Layer::Weapon
}

/// Send the weapon's clips out, without marking the stack changed when there
/// were none.
fn stop(stack: &mut Mut<ClipStack>) {
    if stack.has_staying(is_the_weapons) {
        stack.keep(is_the_weapons, None);
    }
}

/// After everything that starts or stops a clip, so one sent out this frame
/// starts fading this frame.
pub(crate) fn fade_the_layers(
    time: Res<Time>,
    clips: Res<Assets<Clip>>,
    blends: Res<LayerBlends>,
    mut stacks: Query<&mut ClipStack>,
) {
    let delta = time.delta_secs();
    for mut stack in &mut stacks {
        if stack.is_fading() {
            stack.fade(delta, &clips, &blends);
        }
    }
}

/// The clip a weapon plays when it is brought out. A prop without one simply
/// appears.
pub const DEPLOY: &str = "deploy";

/// Run a body's clips between placing the weapon and gripping it, so a weapon
/// clip moves `WeaponInHand` and [`grip_the_weapon`] solves the arms onto
/// wherever it ended up. A recoil is authored once and fits every class.
///
/// `Axis::Ground` is a ray down the collision world in a match, and the body's
/// own floor with no collision built (editor, tests, animation grid).
pub(crate) fn play_the_clips(
    mut bodies: Query<(
        (Option<&Player>, Option<&crate::game::remote_time::StateBuffer>),
        &Skeleton,
        &mut Pose,
        Option<&SkeletonRoot>,
        &ClipStack,
        Option<&mut WeaponInHand>,
    )>,
    clips: Res<Assets<Clip>>,
    world: Option<Res<CollisionWorld>>,
) {
    for ((player, remote), skeleton, mut pose, offset, stack, weapon) in &mut bodies {
        if stack.0.is_empty() {
            continue;
        }

        let root = Transform::from_translation(offset.map_or(Vec3::ZERO, |offset| offset.0));
        // A body nobody steers, an animation grid's, looks level.
        let aim = Quat::from_rotation_x(player.map_or(0.0, |player| crate::game::remote_time::drawn_pitch(player, remote)));

        // Read before the closure borrows anything.
        let floor = root.translation.y;
        let world = world.as_deref();
        let ground = move |at: Vec3| match world {
            Some(world) => {
                let from = at + Vec3::Y * GROUND_PROBE;
                world
                    .ray_hit(&Ray3d::new(from, Dir3::NEG_Y), GROUND_PROBE + GROUND_DROP)
                    .map(|(distance, _)| from.y - distance)
                    .unwrap_or(floor)
            }
            None => floor,
        };

        let mut weapon = weapon;
        let placed = weapon.as_deref().map(|weapon| weapon.0);
        let frames = Frames {
            body: root,
            carry: carry_frame(skeleton, &pose, &root, aim).unwrap_or(root),
            weapon: placed,
            // Filled by the viewmodel pass, which solves in eye space.
            eye: None,
            ground: &ground,
            // Weapon clips run on seconds, not footfalls.
            footfalls: None,
        };

        let mut moving = placed.unwrap_or_default();
        // `commit_poses` says whether it changed.
        apply_stack(stack, &clips, skeleton, pose.bypass_change_detection(), &frames, Some(&mut moving));
        if let Some(weapon) = weapon.as_deref_mut() {
            weapon.0 = moving;
        }
    }
}

/// Solve both arms onto `WeaponInHand`, wherever clips left it. The work is in
/// [`prop::hold`], shared with the prop editor's reference figure so the two
/// cannot disagree.
///
/// An arm a layer above the weapon owns is left alone, or a humiliated hand
/// twists round a weapon nobody is holding. A layer fading over the arm pulls
/// the solved grip back toward its clip by its weight.
///
/// [`prop::hold`]: crate::prop::hold
pub(crate) fn grip_the_weapon(
    mut bodies: Query<(
        &Skeleton,
        &mut Pose,
        Option<&SkeletonRoot>,
        &HeldModel,
        &WeaponInHand,
        Option<&ClipStack>,
    )>,
    clips: Res<Assets<Clip>>,
) {
    for (skeleton, mut pose, offset, held, weapon, stack) in &mut bodies {
        if !held.resolved || held.weapon.is_none() {
            continue;
        }
        // `commit_poses` says whether it changed.
        let pose = pose.bypass_change_detection();
        let root = Transform::from_translation(offset.map_or(Vec3::ZERO, |offset| offset.0));
        grip_pose(skeleton, pose, &root, held, weapon, stack, &clips);
    }
}

/// Resolve the same grip against a client-side torso turn.
pub(crate) fn grip_pose(
    skeleton: &Skeleton, pose: &mut Pose, root: &Transform, held: &HeldModel,
    weapon: &WeaponInHand, stack: Option<&ClipStack>, clips: &Assets<Clip>,
) {
    let anatomy = skeleton.anatomy();
    let arms = [0, 1].map(|hand| anatomy.hand(hand).map_or(Regions::NONE, |limb| limb.region));
    // A clip's `Weight` on `Controller::Hold` lets go as a layer covering the arm would.
    let holding = stack.map_or(1.0, |stack| {
        crate::common::skeleton::play::controller_weight(stack, clips, crate::common::skeleton::clip::Controller::Hold)
    });
    let grips = stack.map_or(Default::default(), |stack| grip_offsets(stack, clips, skeleton));
    let mut cover = arms.map(|arm| stack.map_or(0.0, |stack| stack.cover(arm, Layer::Weapon)).max(1.0 - holding));
    // A one-handed weapon's free hand is held only as far as a clip takes it.
    if held.hold.support_frame().is_none() {
        cover[1] = cover[1].max(1.0 - grips.taken[1]);
    }
    if cover.iter().all(|cover| *cover >= 1.0) {
        return;
    }

    let partly = |cover: f32| cover > 0.0 && cover < 1.0;
    let clipped = cover.iter().any(|cover| partly(*cover)).then(|| {
        let mut clipped = ScratchPose::take();
        clipped.copy_from(pose);
        clipped
    });
    grip_hands(skeleton, pose, root, &held.hold, &weapon.0, cover.map(|cover| cover < 1.0), grips);

    let Some(clipped) = clipped else { return };
    for (arm, cover) in arms.into_iter().zip(cover) {
        if !partly(cover) {
            continue;
        }
        for index in 0..skeleton.bones().len() {
            if anatomy.region_of(index) == arm {
                let gripped = skeleton.joint(pose, index);
                skeleton.set_joint(pose, index, gripped.slerp(skeleton.joint(&clipped, index), cover));
            }
        }
    }
}

/// The only writer of a held part's visibility and layers; `hide_own_body` leaves held parts to
/// this.
fn held_visibility(
    ours: bool,
    view: ViewMode,
    condition: Option<Condition>,
    taunts: Option<&Taunts>,
    body_layers: Option<&RenderLayers>,
) -> (Visibility, RenderLayers) {
    let taken_away = condition.is_some_and(|condition| !condition.shows_weapon(taunts));
    let visibility = if taken_away { Visibility::Hidden } else { Visibility::Inherited };
    (visibility, crate::common::render_layers::part_layers(body_layers, ours && !view.shows_own_body()))
}

fn show_held_weapons(
    mut commands: Commands,
    view: Res<ViewMode>,
    taunts: Option<Res<Taunts>>,
    bodies: Query<(
        Entity,
        Ref<HeldModel>,
        Option<Ref<LocalPlayer>>,
        Option<Ref<crate::game::player::Watched>>,
        Option<Ref<Condition>>,
        Option<&RenderLayers>,
    )>,
    mut parts: Query<(&mut Visibility, Option<&RenderLayers>), With<HeldPart>>,
    mut no_longer_ours: RemovedComponents<LocalPlayer>,
    mut no_longer_watched: RemovedComponents<crate::game::player::Watched>,
    mut no_longer_conditioned: RemovedComponents<Condition>,
) {
    fn changed<T: Component>(marker: &Option<Ref<T>>) -> bool {
        marker.as_ref().is_some_and(|marker| marker.is_changed())
    }
    let everybody = view.is_changed() || taunts.as_ref().is_some_and(|taunts| taunts.is_changed());
    let lost: Vec<Entity> =
        no_longer_ours.read().chain(no_longer_watched.read()).chain(no_longer_conditioned.read()).collect();
    for (body, held, ours, watched, condition, own_layers) in &bodies {
        if !everybody
            && !held.is_changed()
            && !changed(&ours)
            && !changed(&watched)
            && !changed(&condition)
            && !lost.contains(&body)
        {
            continue;
        }
        let (ours, watched, condition) = (ours.is_some(), watched.is_some(), condition.as_deref());
        let (wanted, layers) = held_visibility(ours || watched, *view, condition.copied(), taunts.as_deref(), own_layers);
        for part in &held.parts {
            let Ok((mut visibility, had)) = parts.get_mut(*part) else { continue };
            // Assigned only on change, so parts are not dirtied every frame.
            if *visibility != wanted {
                *visibility = wanted;
            }
            if had.cloned().unwrap_or_default() != layers {
                commands.entity(*part).insert(layers.clone());
            }
        }
    }
}

/// Prop bones are posed here rather than in the pose chain, since only the drawing reads them.
pub(crate) fn place_held_weapons(
    clips: Res<Assets<Clip>>,
    catalog: Option<Res<WeaponCatalog>>,
    bodies: Query<(&HeldModel, &WeaponInHand, &ClipStack, Option<&Ammo>, Option<&BarrelTurn>)>,
    mut parts: Query<(&mut Transform, Option<&OnPropBone>), With<HeldPart>>,
) {
    for (held, weapon, stack, ammo, turned) in &bodies {
        let loaded = loaded(catalog.as_deref(), held.weapon, ammo);
        let deltas = held.rig.drawn_deltas(stack, &clips, loaded, turned.map_or(0.0, |turned| turned.0));
        for part in &held.parts {
            let Ok((mut transform, bone)) = parts.get_mut(*part) else { continue };
            transform.set_if_neq(place_part(weapon.0, &deltas, bone));
        }
    }
}

/// `weapon` is the one the parts were built for: a switch changes `Equipped` a frame before the
/// parts. Anything not known yet counts as loaded.
pub(crate) fn loaded(catalog: Option<&WeaponCatalog>, weapon: Option<WeaponId>, ammo: Option<&Ammo>) -> u32 {
    let Some((weapon, state)) = weapon.and_then(|id| Some((catalog?.get(id)?, ammo?.at(id)?))) else {
        return u32::MAX;
    };
    if weapon.magazine.clip.is_some() { state.clip } else { state.reserve }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::common::skeleton::play::Playing;
    use crate::common::weapon::Weapon;
    use crate::common::class::Class;
    use crate::common::skeleton::rig::bone;
    use crate::common::skeleton::{default_humanoid, humanoid, Pose};

    fn holding(id: Option<WeaponId>) -> Equipped {
        Equipped::carrying(id)
    }

    /// Two cases draw nothing, but only a missing catalog entry is retried.
    #[test]
    fn an_unknown_weapon_is_asked_about_again_and_an_unmodeled_one_is_not() {
        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon::bare("modeled", Some("rocket_launcher")));
        catalog.insert(Weapon::bare("bare", None));

        assert_eq!(
            wanted_model(&holding(Some(WeaponId::of("modeled"))), &catalog),
            Wanted::Model("rocket_launcher"),
        );
        assert_eq!(
            wanted_model(&holding(Some(WeaponId::of("bare"))), &catalog),
            Wanted::Nothing,
            "a weapon nobody has modeled is an answer, not a thing to retry",
        );
        assert_eq!(
            wanted_model(&holding(Some(WeaponId::of("never heard of"))), &catalog),
            Wanted::Unknown,
            "a weapon whose catalog entry is still in flight must be retried",
        );
        assert_eq!(wanted_model(&holding(None), &catalog), Wanted::Nothing);
    }

    /// A weapon's model name reaches meshes on the body, using the prop the
    /// default pack ships so a rename or broken file fails here.
    #[test]
    fn a_modeled_weapon_reaches_the_hand() {
        let mut world = World::new();
        world.insert_resource(Assets::<Mesh>::default());
        world.insert_resource(Assets::<LitMaterial>::default());
        world.insert_resource(Assets::<Clip>::default());
        world.init_resource::<PropCache>();
        world.init_resource::<SurfaceMaterials>();
        world.init_resource::<PackAssets>();
        world.init_resource::<ViewMode>();

        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon::bare("launcher", Some("rocket_launcher")));
        catalog.insert(Weapon::bare("bare", None));
        world.insert_resource(catalog);

        let held = world
            .spawn((
                default_humanoid().clone(),
                Pose::rest(),
                holding(Some(WeaponId::of("launcher"))),
            ))
            .id();
        let empty = world
            .spawn((
                default_humanoid().clone(),
                Pose::rest(),
                holding(Some(WeaponId::of("bare"))),
            ))
            .id();

        world.run_system_once(dress_held_weapons).unwrap();

        let drawn = world.get::<HeldModel>(held).expect("the body was never dressed");
        assert!(drawn.resolved);
        assert!(!drawn.parts.is_empty(), "the launcher's model never reached the hand");
        for part in &drawn.parts {
            assert!(world.get::<HeldPart>(*part).is_some());
            // Hung off the body, or `hide_own_body` will not find it in first
            // person.
            assert_eq!(world.get::<ChildOf>(*part).map(|parent| parent.parent()), Some(held));
        }

        let bare = world.get::<HeldModel>(empty).expect("the body was never dressed");
        assert!(bare.resolved, "an unmodeled weapon should not be retried");
        assert!(bare.parts.is_empty());
    }


    fn body_holding(world: &mut World, class: Class, pitch: f32) -> Entity {
        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
        world.init_resource::<Assets<Clip>>();
        world
            .spawn((
                skeleton,
                Pose::rest(),
                Player { pitch, ..default() },
                HeldModel {
                    weapon: Some(WeaponId::of("something")),
                    resolved: true,
                    parts: vec![],
                    hold: HoldSpec::default(),
                    viewmodel: ViewmodelSpec::default(),
                    muzzle: None,
                    clips: BTreeMap::new(),
                    rig: PropRig::default(),
                    cached_at: 0, class: None,
                },
                WeaponInHand::default(),
            ))
            .id()
    }

    /// The weapon sits in front of the chest and tilts with the pitch.
    #[test]
    fn the_weapon_is_carried_in_front_of_the_chest_and_aims_with_the_pitch() {
        let mut world = World::new();
        let level = body_holding(&mut world, Class::Soldier, 0.0);
        let up = body_holding(&mut world, Class::Soldier, 0.6);
        world.run_system_once(place_the_weapon).unwrap();

        let at = |body| world.get::<WeaponInHand>(body).unwrap().0;
        let level = at(level);
        let up = at(up);

        assert!(level.translation.z < -0.1, "the weapon is not out in front: {}", level.translation);
        assert!(level.translation.y > 1.0, "the weapon is not up at chest height");
        // `-Z` is forward, so aiming up gives a positive `y`.
        assert!(
            (level.rotation * Vec3::NEG_Z).y.abs() < 1e-3,
            "a level body is not aiming level",
        );
        assert!(
            (up.rotation * Vec3::NEG_Z).y > 0.5,
            "pitching up did not raise the weapon: {}",
            (up.rotation * Vec3::NEG_Z),
        );
        assert!(up.translation.y > level.translation.y, "aiming up did not lift the weapon");
    }

    /// A deploy that never started is a weapon that just appears; one that
    /// never ended leaves the weapon halfway up for the rest of the match.
    #[test]
    fn repeated_shots_finish_a_pump_stroke_before_starting_another() {
        use crate::game::recoil::{ShotSeen, start_recoil};
        use crate::game::weapon::Button;
        let mut world = World::new();
        world.init_resource::<Messages<ShotSeen>>();
        let mut clips = Assets::<Clip>::default();
        let mut model = HeldModel::default();
        model.clips.insert("recoil_cycle".into(), clips.add(Clip { length: 0.47, ..default() }));
        world.insert_resource(clips);
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs_f32(0.1));
        world.insert_resource(time);
        world.init_resource::<WeaponCatalog>();
        let body = world.spawn((model, Performance::default(), ClipStack::default())).id();
        for expected in [Some(0.1), Some(0.2), Some(0.3), Some(0.4), None, Some(0.1)] {
            world.write_message(ShotSeen { body, button: Button::Primary });
            world.run_system_once(start_recoil).unwrap();
            world.run_system_once(perform_weapon_clips).unwrap();
            assert_eq!(world.get::<Performance>(body).unwrap().time_into(0.47), expected);
        }
    }

    #[test]
    fn bringing_out_a_weapon_deploys_it_once() {
        use std::time::Duration;

        let mut world = World::new();
        let mut assets = Assets::<Clip>::default();
        let clips = BTreeMap::from([(
            DEPLOY.to_string(),
            assets.add(Clip { length: 0.4, ..Clip::default() }),
        )]);
        world.insert_resource(assets);
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.1));
        world.insert_resource(time);
        world.init_resource::<WeaponCatalog>();

        let body = world
            .spawn((
                HeldModel {
                    weapon: Some(WeaponId::of("something")),
                    resolved: true,
                    parts: vec![],
                    hold: HoldSpec::default(),
                    viewmodel: ViewmodelSpec::default(),
                    muzzle: None,
                    clips,
                    rig: PropRig::default(),
                    cached_at: 0, class: None,
                },
                Performance::default(),
                ClipStack::default(),
            ))
            .id();

        world.run_system_once(perform_weapon_clips).unwrap();
        assert_eq!(world.get::<ClipStack>(body).unwrap().0.len(), 1, "nothing deployed");

        // Still running a moment later: same weapon, no restart.
        world.run_system_once(perform_weapon_clips).unwrap();
        let stack = world.get::<ClipStack>(body).unwrap();
        assert!(stack.0[0].time > 0.1, "the deploy did not advance: {}", stack.0[0].time);

        for _ in 0..8 {
            world.run_system_once(perform_weapon_clips).unwrap();
        }
        assert!(
            world.get::<ClipStack>(body).unwrap().0.iter().all(|playing| playing.leaving),
            "the deploy never ended",
        );
    }

    /// Fails if a save mid-deploy does not reach the deploy already playing,
    /// through the handle the body already holds.
    #[test]
    fn a_mid_round_save_reaches_a_deploy_already_playing() {
        use crate::prop::document::PropDoc;
        use std::time::Duration;

        let saved = |length: f32| {
            let mut doc = PropDoc::new("prop.untitled");
            doc.animations
                .clips
                .insert(DEPLOY.into(), Clip { length, ..Clip::default() });
            doc
        };

        let mut cache = PropCache::default();
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<LitMaterial>::default();
        let mut surfaces = SurfaceMaterials::default();
        let mut assets = Assets::<Clip>::default();
        cache.adopt("launcher", &saved(0.5), &mut meshes, &mut materials, &mut surfaces, &mut assets, None);
        let clips = cache.get("launcher").unwrap().clips.clone();

        let mut world = World::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.1));
        world.insert_resource(time);
        world.init_resource::<WeaponCatalog>();
        world.insert_resource(assets);
        let body = world
            .spawn((
                HeldModel {
                    weapon: Some(WeaponId::of("launcher")),
                    resolved: true,
                    parts: vec![],
                    hold: HoldSpec::default(),
                    viewmodel: ViewmodelSpec::default(),
                    muzzle: None,
                    clips,
                    rig: PropRig::default(),
                    cached_at: 0, class: None,
                },
                Performance::default(),
                ClipStack::default(),
            ))
            .id();

        world.run_system_once(perform_weapon_clips).unwrap();
        let playing = world.get::<ClipStack>(body).unwrap().0[0].clip.clone();

        // Saved again, longer — and re-adopted under the same name.
        {
            let mut assets = world.resource_mut::<Assets<Clip>>();
            cache.adopt("launcher", &saved(3.0), &mut meshes, &mut materials, &mut surfaces, &mut assets, None);
        }
        assert_eq!(cache.get("launcher").unwrap().clips[DEPLOY], playing, "the save minted a new handle");

        // Past the old length and still running: the new clip, same handle.
        for _ in 0..8 {
            world.run_system_once(perform_weapon_clips).unwrap();
        }
        let stack = world.get::<ClipStack>(body).unwrap();
        assert_eq!(stack.0.len(), 1, "the deploy ended at the length it was saved with first");
        assert_eq!(stack.0[0].clip, playing);
        assert_eq!(world.resource::<Assets<Clip>>().get(&playing).unwrap().length, 3.0);
    }

    /// A clip moves the weapon between placing and gripping, and the hands
    /// follow without any hand keys.
    #[test]
    fn a_clip_moves_the_weapon_and_the_hands_follow_it() {
        use crate::common::skeleton::clip::{Axis, Channel, Clip, Combine, Key, Space, Track, Unit};
        use crate::common::skeleton::Interpolation;

        let wrist = |world: &World, body: Entity| {
            let skeleton = world.get::<Skeleton>(body).unwrap().clone();
            let pose = world.get::<Pose>(body).unwrap().clone();
            let index = skeleton.index_of(crate::common::skeleton::rig::bone::FOREARM_R).unwrap();
            skeleton.posed_bones(&pose, &Transform::IDENTITY)[index].tail
        };

        // The same body twice: held plainly, and with a clip that drops the
        // weapon 0.2 m.
        let mut plain = World::new();
        let still = body_holding(&mut plain, Class::Soldier, 0.0);
        plain.run_system_once(place_the_weapon).unwrap();
        plain.run_system_once(play_the_clips).unwrap();
        plain.run_system_once(grip_the_weapon).unwrap();

        let mut world = World::new();
        let moved = body_holding(&mut world, Class::Soldier, 0.0);
        let clip = Clip {
            length: 1.0,
            tracks: vec![Track {
                combine: Combine::Compose,
                space: Space::Carry,
                unit: Unit::Meters,
                enabled: true,
                timing: Default::default(),
                channel: Channel::Weapon {
                    keys: vec![Key {
                        at: 0.0,
                        to: [Axis::Free, Axis::Value(-0.2), Axis::Free],
                        ease: Interpolation::Linear,
                        space: None,
                    }],
                    turn: Default::default(),
                },
            }],
            ..Clip::default()
        };
        let clip = world.resource_mut::<Assets<Clip>>().add(clip);
        world.entity_mut(moved).insert(ClipStack(vec![Playing::new(Layer::Weapon, clip, 0.0)]));
        world.run_system_once(place_the_weapon).unwrap();
        world.run_system_once(play_the_clips).unwrap();
        world.run_system_once(grip_the_weapon).unwrap();

        let dropped = world.get::<WeaponInHand>(moved).unwrap().0;
        let held = plain.get::<WeaponInHand>(still).unwrap().0;
        assert!(
            (held.translation.y - dropped.translation.y - 0.2).abs() < 1e-4,
            "the clip did not move the weapon: {} then {}",
            held.translation.y,
            dropped.translation.y,
        );

        assert!(
            wrist(&plain, still).y - wrist(&world, moved).y > 0.05,
            "the weapon moved and the hand stayed behind: {} then {}",
            wrist(&plain, still).y,
            wrist(&world, moved).y,
        );
    }

    /// A layer above the weapon owns the arms, so the grip leaves them.
    #[test]
    fn a_hand_a_higher_layer_owns_is_not_gripped() {
        let hand = |world: &World, body: Entity| {
            let skeleton = world.get::<Skeleton>(body).unwrap().clone();
            let pose = world.get::<Pose>(body).unwrap().clone();
            let index = skeleton.index_of(crate::common::skeleton::rig::bone::FOREARM_R).unwrap();
            skeleton.posed_bones(&pose, &Transform::IDENTITY)[index].tail
        };
        let mut world = World::new();
        let gripping = body_holding(&mut world, Class::Medic, 0.0);
        let humiliated = body_holding(&mut world, Class::Medic, 0.0);
        let rest = hand(&world, humiliated);
        // An empty clip: what matters is who owns the arms, not what it keys.
        let nothing = world.resource_mut::<Assets<Clip>>().add(Clip::default());
        world
            .entity_mut(humiliated)
            .insert(ClipStack(vec![Playing::new(Layer::Humiliation, nothing, 0.0)]));

        world.run_system_once(place_the_weapon).unwrap();
        world.run_system_once(play_the_clips).unwrap();
        world.run_system_once(grip_the_weapon).unwrap();

        assert!(hand(&world, gripping).distance(rest) > 0.05, "the plain body did not grip at all");
        assert_eq!(hand(&world, humiliated), rest, "the grip took a hand a higher layer owns");
    }

    /// Halfway into humiliation, the hand is halfway off the weapon.
    #[test]
    fn a_layer_fading_over_an_arm_shares_it_with_the_grip() {
        let hand = |world: &World, body: Entity| {
            let skeleton = world.get::<Skeleton>(body).unwrap().clone();
            let pose = world.get::<Pose>(body).unwrap().clone();
            let index = skeleton.index_of(crate::common::skeleton::rig::bone::FOREARM_R).unwrap();
            skeleton.posed_bones(&pose, &Transform::IDENTITY)[index].tail
        };
        let mut world = World::new();
        let gripping = body_holding(&mut world, Class::Medic, 0.0);
        let halfway = body_holding(&mut world, Class::Medic, 0.0);
        let rest = hand(&world, halfway);
        let nothing = world.resource_mut::<Assets<Clip>>().add(Clip::default());
        world.entity_mut(halfway).insert(ClipStack(vec![Playing {
            weight: 0.5,
            ..Playing::new(Layer::Humiliation, nothing, 0.0)
        }]));

        world.run_system_once(place_the_weapon).unwrap();
        world.run_system_once(play_the_clips).unwrap();
        world.run_system_once(grip_the_weapon).unwrap();

        let gripped = hand(&world, gripping);
        let shared = hand(&world, halfway);
        let span = gripped.distance(rest);
        assert!(shared.distance(rest) > 0.2 * span, "the hand stayed where the clip left it");
        assert!(shared.distance(gripped) > 0.2 * span, "the hand snapped onto the weapon");
    }

    /// Fails if a fading reload snaps a one-handed weapon's free hand onto it.
    #[test]
    fn a_fading_reload_brings_the_free_hand_in_part_way() {
        let doc = crate::prop::document::parse(include_str!("../../assets/default/props/rpg.gpp")).unwrap();
        let reload = doc.animations.clips["body_reload"].clone();
        let hand = |weight: Option<f32>| {
            let mut world = World::new();
            let body = body_holding(&mut world, Class::Soldier, 0.0);
            world.get_mut::<HeldModel>(body).unwrap().hold = doc.hold.clone();
            if let Some(weight) = weight {
                let clip = world.resource_mut::<Assets<Clip>>().add(reload.clone());
                world.entity_mut(body).insert(ClipStack(vec![Playing { weight, ..Playing::new(Layer::Weapon, clip, 0.3) }]));
            }
            world.run_system_once(place_the_weapon).unwrap();
            world.run_system_once(play_the_clips).unwrap();
            world.run_system_once(grip_the_weapon).unwrap();
            let skeleton = world.get::<Skeleton>(body).unwrap().clone();
            let pose = world.get::<Pose>(body).unwrap().clone();
            let weapon = world.get::<WeaponInHand>(body).unwrap().0;
            let index = skeleton.index_of(bone::HAND_L).unwrap();
            weapon.rotation.inverse() * (skeleton.posed_bones(&pose, &Transform::IDENTITY)[index].head - weapon.translation)
        };
        let (free, taken, halfway) = (hand(None), hand(Some(1.0)), hand(Some(0.5)));
        let span = free.distance(taken);
        assert!(span > 0.1, "the reload did not take the hand");
        assert!(halfway.distance(free) > 0.2 * span, "the hand stayed where it was");
        assert!(halfway.distance(taken) > 0.2 * span, "the hand jumped onto the weapon");
    }

    /// Fails if a build, the raptor through its own clip, misses a key of the RPG's reload or lets
    /// the round slip in its free hand.
    #[test]
    fn the_rpgs_reload_carries_the_round_in_the_free_hand() {
        let doc = crate::prop::document::parse(include_str!("../../assets/default/props/rpg.gpp")).unwrap();
        assert!(!doc.hold.two_handed);
        let rig = PropRig::of(&doc.bones);
        let round = rig.index_of("round").unwrap();
        // The warhead's middle, seated, in the prop's frame.
        let grasp = Vec3::new(0.0, 0.22, -0.67);
        let builds = crate::common::class::ClassBuilds::shipped();
        let classes: Vec<Class> = builds.humanoids().into_iter().chain([Class::Raptor]).collect();

        for class in classes {
            let reload = crate::common::skeleton::clip::clips_for_class(&doc.animations.clips, Some(&Class::key(class)))
                ["body_reload"]
                .clone();
            let hold = doc.hold.for_class(Some(class));
            let mut hand_to_round = None;
            for step in 0..=20 {
                let time = reload.length * step as f32 / 20.0;
                let mut world = World::new();
                let body = body_holding(&mut world, class, 0.0);
                world.entity_mut(body).insert(builds.rig_for(class));
                world.get_mut::<HeldModel>(body).unwrap().hold = hold.clone();
                let clip = world.resource_mut::<Assets<Clip>>().add(reload.clone());
                let stack = ClipStack(vec![Playing::new(Layer::Weapon, clip, time)]);
                world.entity_mut(body).insert(stack.clone());
                world.run_system_once(place_the_weapon).unwrap();
                world.run_system_once(play_the_clips).unwrap();
                world.run_system_once(grip_the_weapon).unwrap();

                let skeleton = world.get::<Skeleton>(body).unwrap().clone();
                let pose = world.get::<Pose>(body).unwrap().clone();
                let weapon = world.get::<WeaponInHand>(body).unwrap().0;
                let free = skeleton.anatomy().hand(1).and_then(|limb| limb.chain.tip).unwrap();
                let index = skeleton.index_of(free).unwrap();
                let hand = skeleton.posed_bones(&pose, &Transform::IDENTITY)[index].head;
                let clips = world.resource::<Assets<Clip>>();
                let grips = grip_offsets(&stack, clips, &skeleton);
                assert!(grips.taken[1] >= 1.0, "the reload does not take the free hand at {time}");
                let wanted = weapon.transform_point(hold.loose_support_frame().translation + grips[1]);
                assert!(
                    hand.distance(wanted) < 0.02,
                    "{class:?}'s free hand is {} off where the reload put it at {time}",
                    hand.distance(wanted),
                );

                // Seated, the hand lets go of it.
                let deltas = rig.drawn_deltas(&stack, clips, 0, 0.0);
                if deltas[round].scale == Vec3::ZERO || deltas[round].translation.length() < 1e-3 {
                    continue;
                }
                let held_at = weapon.transform_point(deltas[round].transform_point(grasp));
                let apart = held_at - hand;
                let first = *hand_to_round.get_or_insert(apart.length());
                assert!(
                    (apart.length() - first).abs() < 0.01,
                    "{class:?}'s round slips {} in the hand at {time}",
                    (apart.length() - first).abs(),
                );
            }
            assert!(hand_to_round.is_some(), "the round never left the tube");
        }
    }

    /// The shared reload takes the support hand to the magazine well and back,
    /// and every build reaches the whole way.
    #[test]
    fn a_reload_takes_the_support_hand_off_its_grip_and_back() {
        let packs = [std::path::PathBuf::from("assets/default")];
        let reload = crate::common::clip_file::load_named_clip(&Default::default(), &packs, "reload")
            .expect("the default pack ships no reload");
        let hold = HoldSpec::default();
        assert!(hold.two_handed);

        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            for step in 0..=20 {
                let time = reload.length * step as f32 / 20.0;
                let mut world = World::new();
                let body = body_holding(&mut world, class, 0.0);
                let clip = world.resource_mut::<Assets<Clip>>().add(reload.clone());
                let stack = ClipStack(vec![Playing::new(Layer::Weapon, clip, time)]);
                world.entity_mut(body).insert(stack.clone());
                world.run_system_once(place_the_weapon).unwrap();
                world.run_system_once(play_the_clips).unwrap();
                world.run_system_once(grip_the_weapon).unwrap();

                let skeleton = world.get::<Skeleton>(body).unwrap().clone();
                let pose = world.get::<Pose>(body).unwrap().clone();
                let weapon = world.get::<WeaponInHand>(body).unwrap().0;
                let index = skeleton.index_of(bone::HAND_L).unwrap();
                let hand = skeleton.posed_bones(&pose, &Transform::IDENTITY)[index].head;
                let offset = grip_offsets(&stack, world.resource::<Assets<Clip>>(), &skeleton)[1];
                let wanted = weapon.transform_point(hold.support().unwrap() + offset);
                assert!(
                    hand.distance(wanted) < 0.02,
                    "{class:?}'s support hand is {} off where the reload put it at {time}",
                    hand.distance(wanted),
                );
                if step == 10 {
                    assert!(offset.length() > 0.1, "the reload did not take the hand off its grip");
                }
                if step == 20 {
                    assert!(offset.length() < 1e-5, "the reload did not bring the hand back");
                }
            }
        }
    }

    /// A carry is in fractions of arm length so it retargets; a class whose
    /// hand cannot reach the grip holds nothing.
    #[test]
    fn every_class_can_get_its_trigger_hand_onto_the_grip() {
        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let mut world = World::new();
            let body = body_holding(&mut world, class, 0.0);
            world.run_system_once(place_the_weapon).unwrap();
            world.run_system_once(grip_the_weapon).unwrap();

            let skeleton = world.get::<Skeleton>(body).unwrap().clone();
            let pose = world.get::<Pose>(body).unwrap().clone();
            let weapon = world.get::<WeaponInHand>(body).unwrap().0;

            let index = skeleton.index_of(bone::HAND_R).expect("bone is in the rig");
            let hand = &skeleton.posed_bones(&pose, &Transform::IDENTITY)[index];
            let grip = weapon.transform_point(HoldSpec::default().grip());

            assert!(
                (hand.head - grip).length() < 0.02,
                "{class:?} holds the grip at {} while it sits at {grip}",
                hand.head,
            );
        }
    }

    /// A drawn part goes where the hold put the weapon; left at identity it sits
    /// at the body's feet.
    #[test]
    fn a_held_part_is_placed_where_the_hold_put_the_weapon() {
        let decided = Transform::from_xyz(0.1, 1.2, -0.3)
            .with_rotation(Quat::from_rotation_x(0.4));

        let mut world = World::new();
        world.insert_resource(Assets::<Clip>::default());
        let part = world.spawn((HeldPart, Transform::IDENTITY)).id();
        world.spawn((
            HeldModel {
                weapon: None, resolved: true, parts: vec![part],
                hold: HoldSpec::default(), viewmodel: ViewmodelSpec::default(), muzzle: None,
                clips: BTreeMap::new(), rig: PropRig::default(), cached_at: 0, class: None,
            },
            WeaponInHand(decided),
        ));

        world.run_system_once(place_held_weapons).unwrap();
        assert_eq!(*world.get::<Transform>(part).unwrap(), decided);
    }

    #[test]
    fn a_held_part_follows_its_bone() {
        use crate::common::skeleton::clip::{Channel, Key, Track};
        use crate::common::skeleton::interpolation::Interpolation;

        let mut world = World::new();
        let mut assets = Assets::<Clip>::default();
        let mut clip = Clip { length: 1.0, ..default() };
        clip.tracks.push(Track::of(Channel::PropBoneOffset {
            bone: "slide".into(),
            keys: vec![Key::all(0.0, [0.0, 0.0, 0.03], Interpolation::Linear)],
        }));
        let handle = assets.add(clip);
        world.insert_resource(assets);

        let slide = world.spawn((HeldPart, OnPropBone(0), Transform::IDENTITY)).id();
        let frame = world.spawn((HeldPart, Transform::IDENTITY)).id();
        let weapon = Transform::from_xyz(1.0, 0.0, 0.0);
        world.spawn((
            HeldModel {
                parts: vec![slide, frame],
                rig: PropRig::of(&[crate::prop::rig::PropBone::new("slide", Vec3::ZERO)]),
                ..default()
            },
            WeaponInHand(weapon),
            ClipStack(vec![crate::common::skeleton::play::Playing::new(Layer::Weapon, handle, 0.0)]),
        ));
        world.run_system_once(place_held_weapons).unwrap();

        assert_eq!(*world.get::<Transform>(frame).unwrap(), weapon);
        let moved = world.get::<Transform>(slide).unwrap().translation;
        assert!(moved.abs_diff_eq(Vec3::new(1.0, 0.0, 0.03), 1e-6), "{moved}");
    }
}
