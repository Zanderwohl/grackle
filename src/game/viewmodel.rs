//! What you see of your own weapon in first person: drawn by its own camera,
//! a child of the play camera, so its near plane and field of view keep the
//! weapon from clipping into walls. Every camera query filters on a marker;
//! see CLAUDE.md, "Editor and game in one process".
//!
//! The weapon is placed by the prop's
//! [`ViewmodelSpec`](crate::prop::hold::ViewmodelSpec), not the body's carry:
//! the carry put the grip 0.39 m under the eye where the frustum is 0.16 m
//! tall, off the bottom of the screen.
//!
//! The arms are solved onto it with the same
//! [`grip_with`](crate::prop::hold::grip_with) a body uses, in eye space from
//! the rest pose, so they neither bob nor crouch with the body.

use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::camera::Hdr;
use bevy::ecs::change_detection::Tick;
use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::flame::OnFire;
use crate::common::skeleton::ik::Reach;
use crate::common::skeleton::{Pose, PosedBone, Skeleton};
use crate::common::player_color::PlayerColor;
use crate::common::team::Team;
use crate::common::weapon::{WeaponCatalog, WeaponId};
use crate::game::camera_filter::OwnMaterial;
use crate::common::air_lit::LitMaterial;
use crate::character_editor::cast;
use crate::game::hands::Hand;
use crate::game::body_mesh::{body_look, BodyMaterials, BodyMeshCache, BodyTint};
use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::play::{apply_stack, grip_offsets, ClipStack, Frames};
use crate::prop::rig::{place_part, OnPropBone};
use crate::game::held::{perform, HeldModel, HeldPart, Performance, SharedWeaponClips};
use crate::game::sights::{shown, Rechamber, Sights};
use crate::game::player::{PlayerCamera, ViewMode, Viewed, PLAY_CAMERA_ORDER};
use crate::common::skeleton::anatomy::EYE_UP_THE_HEAD;
use crate::prop::hold::{grip_hands, HoldSpec};

pub const VIEWMODEL_LAYER: usize = crate::common::render_layers::VIEWMODEL;

/// Drawn over the play camera, under the HUD camera.
pub const VIEWMODEL_CAMERA_ORDER: isize = PLAY_CAMERA_ORDER + 1;

/// Close enough that a weapon at arm's length never crosses it. `pub` so the
/// prop editor's viewmodel preview matches it.
pub const VIEWMODEL_NEAR: f32 = 0.005;

/// Narrower than the play camera's: at 90° a weapon across the eye bends round
/// the screen edges.
pub const VIEWMODEL_FOV: f32 = 70.0 * std::f32::consts::PI / 180.0;

#[derive(Component)]
pub struct ViewmodelCamera;

#[derive(Component)]
pub struct ViewmodelPart;

#[derive(Component, Clone, Copy)]
pub struct ViewmodelArm {
    /// Index into [`Skeleton::posed_bones`].
    bone: usize,
    /// Index into [`grip_hands`]'s answer: 0 trigger hand, 1 support.
    hand: usize,
}


/// What the viewmodel is showing, so it can tell when to rebuild.
#[derive(Component, Default)]
pub struct Viewmodel {
    parts: Vec<Entity>,
    /// Weapon and cache generation, as [`HeldModel::showing`].
    showing: Option<(Option<WeaponId>, u64)>,
    arms: Vec<Entity>,
    /// The body the arms were built for. A respawn, class change or a client
    /// being handed a body all show up as a different entity.
    armed_for: Option<Entity>,
    /// What the arms were last solved from, so a frame that changed none of
    /// it costs a comparison rather than a solve. Cleared whenever the arms are
    /// rebuilt: they spawn hidden, and only placing them shows them.
    arms_placed_for: Option<ArmsKey>,
    /// Where the weapon was drawn this frame, after its clips: what the arms
    /// are solved onto.
    weapon: Option<Transform>,
    /// The weapon before its clips. A rig stood by its carry is stood from this, so a clip moves
    /// the weapon and not the body.
    framed: Option<Transform>,
    /// Where the clips moved each hand's grip, trigger hand first.
    grips: crate::common::skeleton::play::Grips,
}

impl Viewmodel {
    /// Where the weapon was drawn this frame, in the viewmodel camera's frame, after its clips.
    pub fn weapon(&self) -> Option<Transform> {
        self.weapon
    }
}

/// Everything [`place_the_viewmodel_arms`] reads, and nothing else.
///
/// The rig and the held model are only ever *inserted* — a respawn, a class
/// change, a weapon switch or a model arriving from the server — so when each
/// last changed stands in for comparing either by value. The frustum is
/// compared bit for bit: an epsilon would be a second opinion about when the
/// weapon has moved.
#[derive(Clone, Copy, PartialEq, Debug)]
struct ArmsKey {
    body: Entity,
    skeleton: Tick,
    held: Tick,
    fov: u32,
    aspect: u32,
    /// The weapon as drawn, so a clip moving it re-solves the arms.
    weapon: [u32; 7],
    framed: [u32; 7],
    /// The grips, so a clip taking a hand off the weapon does too.
    grips: [[u32; 3]; 2],
    taken: [u32; 2],
}

/// Everything that places the viewmodel, for whatever draws over it.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ViewmodelSystems;

fn bits(transform: &Transform) -> [u32; 7] {
    let (t, r) = (transform.translation, transform.rotation);
    [t.x, t.y, t.z, r.x, r.y, r.z, r.w].map(f32::to_bits)
}

/// Where the viewed body's shots appear to leave, in world space: the held
/// model's muzzle where the viewmodel draws it. `None` in third person, or
/// holding something with no muzzle. Display only; every shot really leaves
/// the eye.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub struct ApparentMuzzle(pub Option<Vec3>);

pub struct ViewmodelPlugin;

impl Plugin for ViewmodelPlugin {
    fn build(&self, app: &mut App) {
        crate::game::phases::ensure(app);
        app.init_resource::<ApparentMuzzle>()
            // Straight after the view is aimed and widened, so a shot dressed this frame starts
            // from where the barrel is drawn this frame, carried across to this frame's field
            // of view.
            .add_systems(
                RunFixedMainLoop,
                find_the_apparent_muzzle
                    .after(crate::game::player::widen_the_view)
                    .in_set(RunFixedMainLoopSystems::AfterFixedMainLoop)
                    .run_if(crate::common::app_mode::simulating),
            )
            .add_systems(OnExit(AppMode::Play), |mut muzzle: ResMut<ApparentMuzzle>| {
                muzzle.0 = None;
            })
            .add_systems(
            Update,
            (
                give_the_view_its_own_camera,
                dress_the_viewmodel,
                dress_the_viewmodel_arms,
                perform_viewmodel_clips,
                place_the_viewmodel,
                place_the_viewmodel_arms,
                show_it_only_in_first_person,
            )
                .chain()
                .in_set(ViewmodelSystems)
                // After the shots of this frame are seen.
                .after(crate::game::phases::AnimationSystems::Start)
                .run_if(crate::common::app_mode::simulating),
        );
    }
}

fn give_the_view_its_own_camera(
    mut commands: Commands,
    views: Query<Entity, (With<PlayerCamera>, Without<Viewmodel>)>,
) {
    for view in &views {
        // Its own performance and stack: first person plays the prop's `fire`
        // and `reload`, not the body's clips.
        commands
            .entity(view)
            .insert((Viewmodel::default(), Performance::default(), ClipStack::default()))
            .with_children(|view| {
            view.spawn((
                ViewmodelCamera,
                Camera3d::default(),
                Camera {
                    order: VIEWMODEL_CAMERA_ORDER,
                    // Or it would paint over the world under it.
                    clear_color: ClearColorConfig::None,
                    ..default()
                },
                // Must match the play camera's: stacked cameras with different
                // HDR settings render to different textures, and the top one
                // composites as nothing, with no error.
                Hdr,
                Tonemapping::TonyMcMapface,
                Projection::Perspective(PerspectiveProjection {
                    fov: VIEWMODEL_FOV,
                    near: VIEWMODEL_NEAR,
                    ..default()
                }),
                RenderLayers::layer(VIEWMODEL_LAYER),
                Transform::IDENTITY,
                Name::new("Viewmodel view"),
            ));
        });
    }
}

/// A second copy of the held weapon, in front of the eye rather than in the
/// body's hand. Compared against `HeldModel::showing`, since the model may
/// still be in flight.
pub fn dress_the_viewmodel(
    mut commands: Commands,
    catalog: Option<Res<WeaponCatalog>>,
    held: Query<(Entity, &HeldModel), Viewed>,
    // Copied off the body's own parts rather than a second cache lookup that
    // could disagree.
    drawn: Query<(&Mesh3d, &MeshMaterial3d<LitMaterial>, Option<&OnPropBone>, Option<&OwnMaterial>), With<HeldPart>>,
    exists: Query<()>,
    mut views: Query<(Entity, &mut Viewmodel)>,
    cameras: Query<Entity, With<ViewmodelCamera>>,
) {
    let Ok(camera) = cameras.single() else { return };
    // Otherwise the last body's weapon stays on the camera.
    let Ok((body, held)) = held.single() else {
        for (_, mut viewmodel) in &mut views {
            if viewmodel.showing.is_some() {
                viewmodel.showing = None;
                for part in viewmodel.parts.drain(..) {
                    commands.entity(part).despawn();
                }
            }
        }
        return;
    };

    for (_, mut viewmodel) in &mut views {
        let wanted = Some(held.showing());
        if viewmodel.showing == wanted {
            continue;
        }
        viewmodel.showing = wanted;

        for part in viewmodel.parts.drain(..) {
            commands.entity(part).despawn();
        }

        let mut parts = Vec::new();
        let mut gone = 0;
        let mut undrawn = 0;
        commands.entity(camera).with_children(|camera| {
            for part in held.parts() {
                let Ok((mesh, material, bone, own)) = drawn.get(*part) else {
                    if exists.contains(*part) {
                        undrawn += 1;
                    } else {
                        gone += 1;
                    }
                    continue;
                };
                // The world's copy may be the Light filter's white one, which the viewmodel never is.
                let material = own.map_or_else(|| material.clone(), |own| MeshMaterial3d(own.0.clone()));
                let mut spawning = camera.spawn((
                    ViewmodelPart,
                    mesh.clone(),
                    material,
                    RenderLayers::layer(VIEWMODEL_LAYER),
                    // Written by `place_the_viewmodel`, which needs the
                    // camera's shape.
                    Transform::IDENTITY,
                ));
                if let Some(bone) = bone {
                    spawning.insert(*bone);
                }
                parts.push(spawning.id());
            }
        });
        report_the_copy(body, held, catalog.as_deref(), parts.len(), gone, undrawn);
        viewmodel.parts = parts;
    }
}

/// Logged once per rebuild, which happens only when the viewed body's weapon or its bake changes,
/// so a viewmodel left empty stays empty until then.
fn report_the_copy(body: Entity, held: &HeldModel, catalog: Option<&WeaponCatalog>, copied: usize, gone: usize, undrawn: usize) {
    let (weapon, generation) = held.showing();
    let entry = weapon.and_then(|id| catalog?.get(id));
    let key = entry.map_or_else(|| format!("{weapon:?}"), |weapon| weapon.key.clone());
    let listed = held.parts().len();
    debug!("The viewmodel copied {copied} of {listed} part(s) of {key} from {body} (bake generation {generation})");
    if gone > 0 || undrawn > 0 {
        warn!(
            "The viewmodel of {key} from {body} is missing {} of {listed} part(s): {gone} despawned, {undrawn} without a mesh or material",
            gone + undrawn
        );
    } else if listed == 0
        && held.is_resolved()
        && let Some(model) = entry.and_then(|weapon| weapon.model.as_deref())
    {
        warn!("The viewmodel of {key} from {body} is empty: the body holds no parts of the prop {model}");
    }
}

/// The same performance a body runs, on a stack of its own.
fn perform_viewmodel_clips(
    time: Res<Time>,
    clips: Res<Assets<Clip>>,
    shared: Option<Res<SharedWeaponClips>>,
    catalog: Res<WeaponCatalog>,
    held: Query<&HeldModel, Viewed>,
    mut views: Query<(&mut Performance, &mut ClipStack), With<Viewmodel>>,
) {
    let Ok(held) = held.single() else { return };
    for (mut performance, mut stack) in &mut views {
        perform(held, &catalog, shared.as_deref(), &mut performance, &mut stack, &clips, time.delta_secs());
    }
}

/// Every frame: the placement is a fraction of the frustum, so it changes with
/// the window's aspect, and toward the sighted framing as far as the sights are
/// shown up. Then the viewmodel's clips move it, in eye space:
/// `Space::Carry` is [`carry_in_view`] and `Space::Eye` the camera.
fn place_the_viewmodel(
    clips: Res<Assets<Clip>>,
    catalog: Option<Res<WeaponCatalog>>,
    rechamber: Option<Res<Rechamber>>,
    held: Query<
        (
            Entity,
            &HeldModel,
            &Skeleton,
            Option<(&Sights, &crate::common::weapon::Equipped)>,
            Option<&crate::common::weapon::Ammo>,
            Option<&crate::game::spin::BarrelTurn>,
        ),
        Viewed,
    >,
    mut views: Query<(&mut Viewmodel, &ClipStack)>,
    cameras: Query<(&Camera, &Projection, &Children, &ChildOf), With<ViewmodelCamera>>,
    mut parts: Query<(&mut Transform, Option<&OnPropBone>), With<ViewmodelPart>>,
) {
    let Ok((body, held, skeleton, sights, ammo, turned)) = held.single() else { return };
    let loaded = crate::game::held::loaded(catalog.as_deref(), held.showing().0, ammo);
    let spec = held.viewmodel();
    let raised = sights.zip(catalog.as_deref()).map_or(0.0, |((sights, equipped), catalog)| {
        shown(body, sights, equipped, catalog, rechamber.as_deref()).raised
    });

    for (camera, projection, children, view) in &cameras {
        let Projection::Perspective(perspective) = projection else { continue };
        let Some(size) = camera.logical_viewport_size().filter(|size| size.y > 0.0) else {
            continue;
        };
        let Ok((mut viewmodel, stack)) = views.get_mut(view.parent()) else { continue };

        let framed = spec.transform_raised(perspective.fov, size.x / size.y, raised);
        let placed = played(framed, held.hold(), stack, skeleton, &clips);
        if viewmodel.weapon != Some(placed) {
            viewmodel.weapon = Some(placed);
        }
        if viewmodel.framed != Some(framed) {
            viewmodel.framed = Some(framed);
        }
        let grips = grip_offsets(stack, &clips, skeleton);
        if viewmodel.grips != grips {
            viewmodel.grips = grips;
        }
        let deltas = held.rig().drawn_deltas(stack, &clips, loaded, turned.map_or(0.0, |turned| turned.0));
        for child in children.iter() {
            let Ok((mut transform, bone)) = parts.get_mut(child) else { continue };
            let wanted = place_part(placed, &deltas, bone);
            // Compared first: this runs every frame, and an unchanged
            // transform marked changed is a propagation for nothing.
            transform.set_if_neq(wanted);
        }
    }
}

/// `framed` moved by whatever the stack is playing.
fn played(framed: Transform, hold: &HoldSpec, stack: &ClipStack, skeleton: &Skeleton, clips: &Assets<Clip>) -> Transform {
    if stack.0.is_empty() {
        return framed;
    }
    let ground = |_: Vec3| 0.0;
    let frames = Frames {
        body: eye_space(skeleton),
        carry: carry_in_view(skeleton, hold, &framed),
        weapon: Some(framed),
        eye: Some(Transform::IDENTITY),
        ground: &ground,
        footfalls: None,
    };
    // The pose is thrown away: the arms are solved onto the weapon afterward.
    let mut pose = Pose::rest();
    let mut moving = framed;
    apply_stack(stack, clips, skeleton, &mut pose, &frames, Some(&mut moving));
    moving
}

/// `muzzle` in the play camera's frame, for a weapon drawn at `weapon` in the
/// viewmodel camera's. The cameras share a frame but not a field of view, so
/// the point moves to where the play camera sees the same pixel and depth.
pub fn muzzle_in_view(weapon: &Transform, muzzle: Vec3, viewmodel_fov: f32, play_fov: f32) -> Vec3 {
    let drawn = weapon.transform_point(muzzle);
    let widen = (play_fov / 2.0).tan() / (viewmodel_fov / 2.0).tan();
    Vec3::new(drawn.x * widen, drawn.y * widen, drawn.z)
}

/// From the weapon as drawn, kick and all. That is last frame's drawing, since
/// this runs before `Update`; a frame's lag is inside a muzzle flash.
pub fn find_the_apparent_muzzle(
    view: Res<ViewMode>,
    held: Query<&HeldModel, Viewed>,
    viewmodels: Query<(&Camera, &Projection), With<ViewmodelCamera>>,
    plays: Query<(&Transform, &Projection, Option<&Viewmodel>), With<PlayerCamera>>,
    mut apparent: ResMut<ApparentMuzzle>,
) {
    let found = || {
        if view.shows_own_body() {
            return None;
        }
        let held = held.single().ok()?;
        let muzzle = held.muzzle()?;
        let (camera, Projection::Perspective(viewmodel)) = viewmodels.single().ok()? else {
            return None;
        };
        let (eye, Projection::Perspective(play), drawn) = plays.single().ok()? else { return None };
        let size = camera.logical_viewport_size().filter(|size| size.y > 0.0)?;
        let weapon = drawn
            .and_then(|drawn| drawn.weapon)
            .unwrap_or_else(|| held.viewmodel().transform(viewmodel.fov, size.x / size.y));
        let seen = muzzle_in_view(&weapon, muzzle, viewmodel.fov, play.fov);
        Some(eye.transform_point(seen))
    };
    apparent.set_if_neq(ApparentMuzzle(found()));
}

/// Dress the arms and hands to match the selected character.
fn dress_the_viewmodel_arms(
    mut wardrobe: ResMut<cast::Wardrobe>,
    mut commands: Commands,
    mut cache: ResMut<BodyMeshCache>,
    mut palette: ResMut<BodyMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut models: crate::game::body_mesh::BodyModels,
    bodies: Query<
        (Entity, Ref<Skeleton>, Option<&Team>, Option<&PlayerColor>, Option<&BodyTint>, Option<&OnFire>, Option<Ref<crate::common::class::Class>>),
        Viewed,
    >,
    mut views: Query<&mut Viewmodel>,
    cameras: Query<Entity, With<ViewmodelCamera>>,
) {
    let Ok(camera) = cameras.single() else { return };
    let body = bodies.single().ok();

    for mut viewmodel in &mut views {
        // A changed rig is also a model baked since the arms were made (`rebuild_for_new_models`).
        let rigged_again = body.as_ref().is_some_and(|(_, skeleton, .., class)| {
            skeleton.is_changed() || class.as_ref().is_some_and(|c| c.is_changed())
        });
        if viewmodel.armed_for == body.as_ref().map(|(entity, ..)| *entity) && !rigged_again {
            continue;
        }
        viewmodel.armed_for = body.as_ref().map(|(entity, ..)| *entity);
        viewmodel.arms_placed_for = None;

        for arm in viewmodel.arms.drain(..) {
            commands.entity(arm).despawn();
        }

        // No body: no arms, rather than somebody else's.
        let Some((_, skeleton, team, player, tint, burning, class)) = body.as_ref() else { continue };
        let (team, player, tint, burning) = (*team, *player, *tint, *burning);

        let look = body_look(team, player, tint, burning);
        let slot = class.as_deref().copied().and_then(cast::slot);
        let mut custom = slot.map(|s| wardrobe.view_arms(s, skeleton, look.color, &mut meshes)).unwrap_or_default();
        let mut arms = Vec::new();
        let mut spawn = |bone, hand, mesh: Handle<Mesh>, material: Handle<LitMaterial>, fingers: Option<Hand>| {
            let mut e = commands.spawn((
                ChildOf(camera), ViewmodelArm { bone, hand }, Mesh3d(mesh),
                MeshMaterial3d(material), RenderLayers::layer(VIEWMODEL_LAYER),
                Transform::IDENTITY, Visibility::Hidden,
            ));
            if let Some(fingers) = fingers { e.insert(fingers); }
            arms.push(e.id());
        };
        if let Some(slot) = slot.filter(|_| !custom.is_empty()) {
            let mut material = |mut mat: LitMaterial| {
                if look.burning { mat.base.emissive = crate::game::body_mesh::BURNING_GLOW; }
                materials.add(mat)
            };
            let skin = material(cast::hand_material(slot, look.color));
            for &(bone, hand) in &skeleton.anatomy().viewmodel {
                if skeleton.bones()[bone].name.starts_with("hand.") {
                    let fingers = Hand::new(slot, hand, &mut meshes);
                    spawn(bone, hand, fingers.mesh.clone(), skin.clone(), Some(fingers));
                }
            }
            for (bone, mesh, base) in custom.drain(..) {
                if skeleton.bones()[bone].name == "upper_arm.l" {
                    spawn(bone, 1, mesh, material(base), None);
                } else if let Some(&(_, hand)) = skeleton.anatomy().viewmodel.iter().find(|&&(i, _)| i == bone) {
                    spawn(bone, hand, mesh, material(base), None);
                }
            }
        } else {
            let material = palette.get(look, &mut materials);
            let model = models.model(skeleton.build(), &mut meshes, &mut materials);
            let handles = cache.handles(skeleton, model, &mut meshes);
            for &(bone, hand) in &skeleton.anatomy().viewmodel {
                if let Some(handle) = handles.get(bone) {
                    spawn(bone, hand, handle.clone(), material.clone(), None);
                }
            }
        }
        viewmodel.arms = arms;
    }
}

/// Solve the arms onto the viewmodel's weapon, whenever what they are solved
/// from has changed.
///
/// An arm that did not reach is hidden: `grip_with` leaves it where it was,
/// which in front of an eye is a forearm across the screen. Solved again when an
/// input in `ArmsKey` changes, and every frame while a clip poses an arm.
fn place_the_viewmodel_arms(
    bodies: Query<(Entity, Ref<Skeleton>, Ref<HeldModel>), Viewed>,
    cameras: Query<(&Camera, &Projection, &Children, &ChildOf), With<ViewmodelCamera>>,
    clips: Res<Assets<Clip>>,
    mut views: Query<(&mut Viewmodel, &ClipStack)>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut parts: Query<(&ViewmodelArm, &mut Transform, &mut Visibility, Option<&mut Hand>)>,
) {
    let Ok((body, skeleton, held)) = bodies.single() else { return };

    for (camera, projection, children, view) in &cameras {
        let Projection::Perspective(perspective) = projection else { continue };
        let Some(size) = camera.logical_viewport_size().filter(|size| size.y > 0.0) else {
            continue;
        };
        let aspect = size.x / size.y;

        let Ok((mut viewmodel, stack)) = views.get_mut(view.parent()) else { continue };
        let framed = viewmodel.framed.unwrap_or_else(|| held.viewmodel().transform(perspective.fov, aspect));
        let weapon = viewmodel.weapon.unwrap_or(framed);
        let key = ArmsKey {
            body,
            skeleton: skeleton.last_changed(),
            held: held.last_changed(),
            fov: perspective.fov.to_bits(),
            aspect: aspect.to_bits(),
            weapon: bits(&weapon),
            framed: bits(&framed),
            grips: viewmodel.grips.offsets.map(|grip| grip.to_array().map(f32::to_bits)),
            taken: viewmodel.grips.taken.map(f32::to_bits),
        };
        let clip_moves_an_arm = arms_moved(stack, &clips, &skeleton) != [0.0; 2];
        if viewmodel.arms_placed_for == Some(key) && !clip_moves_an_arm {
            continue;
        }
        // The key does not hold the clip's time; dropping it makes the frame after the clip solve again.
        viewmodel.arms_placed_for = (!clip_moves_an_arm).then_some(key);

        let skeleton: &Skeleton = &skeleton;
        let mut stood = stand_and_grip(skeleton, held.hold(), &weapon, &framed, viewmodel.grips, Some((stack, &clips)));
        // Fit wrists before drawing any sleeves, regardless of child order.
        if let Some(meshes) = meshes.as_deref_mut() {
            for child in children.iter() {
                if let Ok((arm, _, _, Some(mut fingers))) = parts.get_mut(child) {
                    let object = held.showing().0.map(|id| (id, held.hold(), weapon));
                    stood.fit_hand(meshes, skeleton, arm.hand, &mut fingers, object, viewmodel.grips);
                }
            }
        }
        let (reached, posed) = (stood.reached, &stood.arms);

        for child in children.iter() {
            let Ok((arm, mut transform, mut visibility, _)) = parts.get_mut(child) else { continue };
            let wanted = match reached[arm.hand] {
                Reach::Reached => Visibility::Inherited,
                _ => Visibility::Hidden,
            };
            visibility.set_if_neq(wanted);

            let bone = &posed[arm.hand][arm.bone];
            // The mesh is already bone-sized; a scale would skew its normals.
            transform.set_if_neq(Transform {
                translation: bone.head,
                rotation: bone.rotation,
                ..default()
            });
        }
    }
}

pub(crate) struct Stood {
    pub root: Transform,
    pub reached: [Reach; 2],
    /// Each arm's bones in eye space, trigger hand first.
    pub arms: [Vec<PosedBone>; 2],
    /// [`held_root`].
    pub held_by: Transform,
}

impl Stood {
    fn fit_hand(
        &mut self, meshes: &mut Assets<Mesh>, rig: &Skeleton, side: usize, hand: &mut Hand,
        object: Option<(WeaponId, &HoldSpec, Transform)>, grips: crate::common::skeleton::play::Grips,
    ) {
        // A short reach leaves the whole arm in rest. The shoulder is outside
        // the first-person frame, so bring the forearm along with the wrist.
        if self.reached[side] == Reach::Short
            && let Some((_, hold, weapon)) = object
            && let Some(frame) = if side == 0 { Some(hold.grip_frame()) } else { hold.support_frame() }
            && let Some(chain) = rig.anatomy().hand(side).map(|limb| &limb.chain)
            && let Some(tip) = chain.tip.and_then(|name| rig.index_of(name))
            && let Some(lower) = rig.index_of(chain.lower)
        {
            let wrist = weapon.transform_point(frame.translation + grips[side]);
            let arm = &mut self.arms[side];
            arm[tip].head = wrist;
            arm[tip].rotation = weapon.rotation * frame.rotation;
            arm[lower].head = wrist + Vec3::new(if side == 0 { 0.14 } else { -0.14 }, -0.23, 0.16);
            self.reached[side] = Reach::Reached;
        }
        hand.pose_arm(meshes, rig, &mut self.arms[side], object, grips, None);
    }
}

/// Stands the rig by its eye, or by its carry when a hand that should grip cannot reach from the
/// eye: the raptor's eye is half a meter above its shoulders, and a humanoid's support hand falls
/// short of most two-handed weapons' framing. The shoulders stay outside the frame. From rest, because the camera does not bob.
///
/// A clip on `played` with a track on an arm then poses that arm, on a one-handed weapon too,
/// from [`held_root`], so its keys land where a body's do; from the eye they are often out of reach.
/// A gripping arm is blended from its grip by the clip's weight, in eye space, since the two
/// stand on different roots.
pub(crate) fn stand_and_grip(
    skeleton: &Skeleton,
    hold: &HoldSpec,
    weapon: &Transform,
    framed: &Transform,
    grips: crate::common::skeleton::play::Grips,
    played: Option<(&ClipStack, &Assets<Clip>)>,
) -> Stood {
    let grip = |root: Transform, weapon: &Transform, which: [bool; 2], grips| {
        let mut pose = Pose::rest();
        let reached = grip_hands(skeleton, &mut pose, &root, hold, weapon, which, grips);
        (root, pose, reached)
    };
    let root = stance(skeleton, hold, framed, |root| grip(root, framed, [true; 2], Default::default()).2);
    let (root, pose, mut reached) = grip(root, weapon, [true; 2], grips);
    let held_by = held_root(skeleton, hold, framed).unwrap_or(root);
    let gripped = skeleton.posed_bones(&pose, &root);
    let mut arms = [gripped.clone(), gripped];
    // Slide the unseen shoulder just
    // far enough to keep a free hand on its animated grip beyond normal reach.
    if reached[1] != Reach::Reached && grips.taken[1] > 0.0 && !hold.two_handed
        && let Some(limb) = skeleton.anatomy().hand(1)
        && let Some(upper) = skeleton.index_of(limb.chain.upper)
        && let Some(lower) = skeleton.index_of(limb.chain.lower)
    {
        let target = weapon.transform_point(hold.loose_support_frame().translation + grips[1] / grips.taken[1]);
        let shoulder = arms[1][upper].head;
        let elbow = arms[1][lower].head;
        let span = shoulder.distance(elbow) + elbow.distance(arms[1][lower].tail);
        let delta = target - shoulder;
        let mut shifted = root;
        shifted.translation += delta - delta.clamp_length_max(span * 0.98);
        let (_, support, result) = grip(shifted, weapon, [false, true], grips);
        arms[1] = skeleton.posed_bones(&support, &shifted);
        reached[1] = result[1];
    }
    let shown = played.map_or([0.0; 2], |(stack, clips)| arms_moved(stack, clips, skeleton));
    let Some((stack, clips)) = played.filter(|_| shown != [0.0; 2]) else {
        return Stood { root, reached, arms, held_by };
    };

    let moved = shown.map(|shown| shown > 0.0);
    let (_, mut clipped, _) = grip(held_by, weapon, moved, grips);
    let ground = |_: Vec3| 0.0;
    // As a body's clips read them: the weapon before any clip moves it.
    let frames = Frames {
        body: held_by,
        carry: carry_in_view(skeleton, hold, framed),
        weapon: Some(*framed),
        eye: Some(Transform::IDENTITY),
        ground: &ground,
        footfalls: None,
    };
    // Whole, and eased onto the grip below: a free arm blended toward rest is a forearm across
    // the screen.
    let mut whole = stack.clone();
    for playing in &mut whole.0 {
        playing.weight = 1.0;
        playing.strength = 1.0;
    }
    apply_stack(&whole, clips, skeleton, &mut clipped, &frames, None);
    let posed = skeleton.posed_bones(&clipped, &held_by);
    let anatomy = skeleton.anatomy();
    for hand in (0..2).filter(|hand| moved[*hand]) {
        let Some(arm) = anatomy.hand(hand).map(|limb| limb.region) else { continue };
        let along = if reached[hand] == Reach::Reached { shown[hand] } else { 1.0 };
        for index in (0..skeleton.bones().len()).filter(|index| anatomy.region_of(*index).overlaps(arm)) {
            let (from, to) = (&mut arms[hand][index], &posed[index]);
            from.head = from.head.lerp(to.head, along);
            from.tail = from.tail.lerp(to.tail, along);
            from.rotation = from.rotation.slerp(to.rotation, along);
        }
        reached[hand] = Reach::Reached;
    }
    Stood { root, reached, arms, held_by }
}

/// The root of a body whose hold puts the weapon at `framed`.
fn held_root(skeleton: &Skeleton, hold: &HoldSpec, framed: &Transform) -> Option<Transform> {
    let at_rest =
        crate::prop::hold::weapon_transform(skeleton, &Pose::rest(), &Transform::IDENTITY, hold, Quat::IDENTITY)?;
    Some(framed.mul_transform(Transform::from_matrix(at_rest.to_matrix().inverse())))
}

/// How far a clip posing each arm shows, 0 to 1, trigger hand first. Grip and weight tracks act
/// on the grip, not the arm. Layers below `Weapon` do not count, as in `grip_the_weapon`.
fn arms_moved(stack: &ClipStack, clips: &Assets<Clip>, skeleton: &Skeleton) -> [f32; 2] {
    use crate::common::skeleton::clip::{Channel, Space};
    use crate::common::skeleton::play::{shown_layers_where, Layer, Regions};
    let anatomy = skeleton.anatomy();
    let arms = [0, 1].map(|hand| anatomy.hand(hand).map_or(Regions::NONE, |limb| limb.region));
    let mut moved = [0.0f32; 2];
    for (_, clip, shown, masked) in shown_layers_where(stack, clips, |playing| playing.layer >= Layer::Weapon) {
        let tracks = clip.tracks.iter().filter(|track| {
            track.enabled && track.space != Space::Grip && !matches!(track.channel, Channel::Weight { .. })
        });
        for track in tracks {
            let region = Regions::of_track(&track.channel, skeleton);
            for (hand, arm) in arms.into_iter().enumerate() {
                if region.overlaps(arm) && !masked.overlaps(arm) {
                    moved[hand] = moved[hand].max(shown);
                }
            }
        }
    }
    moved
}

/// Chosen from the weapon at rest, not as a clip moves it, so the root does not switch partway
/// through a reload and jump the forearms.
fn stance(
    skeleton: &Skeleton,
    hold: &HoldSpec,
    framed: &Transform,
    reach_from: impl Fn(Transform) -> [Reach; 2],
) -> Transform {
    let gripped = |reached: [Reach; 2]| reached.iter().filter(|r| **r == Reach::Reached).count();
    let wanted = 1 + hold.support_frame().is_some() as usize;
    let by_eye = eye_space(skeleton);
    let from_eye = gripped(reach_from(by_eye));
    if from_eye >= wanted {
        return by_eye;
    }
    match held_root(skeleton, hold, framed) {
        Some(by_carry) if gripped(reach_from(by_carry)) > from_eye => by_carry,
        _ => by_eye,
    }
}

/// The carry frame of the body [`held_root`] stands.
fn carry_in_view(skeleton: &Skeleton, hold: &HoldSpec, framed: &Transform) -> Transform {
    let carry = crate::prop::hold::carry_frame(skeleton, &Pose::rest(), &Transform::IDENTITY, Quat::IDENTITY);
    held_root(skeleton, hold, framed).zip(carry).map_or(*framed, |(root, carry)| root.mul_transform(carry))
}

/// Where the rig's root goes for its eye to sit at the camera. No rotation:
/// the rig and a camera both face `-Z`.
fn eye_space(skeleton: &Skeleton) -> Transform {
    let bones = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY);
    let eye = skeleton
        .anatomy()
        .head
        .map(|head| bones[head].head.lerp(bones[head].tail, EYE_UP_THE_HEAD))
        .unwrap_or_default();
    Transform::from_translation(-eye)
}

/// And only out of a body: a spectator camera is first person too.
fn show_it_only_in_first_person(
    view: Res<ViewMode>,
    viewed: Query<(), Viewed>,
    mut cameras: Query<&mut Camera, With<ViewmodelCamera>>,
) {
    let wanted = !view.shows_own_body() && !viewed.is_empty();
    for mut camera in &mut cameras {
        // Assigned only on change, so the camera is not dirtied every frame.
        if camera.is_active != wanted {
            camera.is_active = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::player::LocalPlayer;
    use crate::common::skeleton::rig::bone;
    use bevy::ecs::system::RunSystemOnce;

    use crate::common::class::Class;
    use crate::common::skeleton::humanoid;
    use crate::common::skeleton::ik::Reach;
    use crate::prop::document;
    use crate::prop::hold::{grip_with, HoldSpec, ViewmodelSpec};

    use super::*;


    /// Breaks if a spectator camera's view draws a weapon.
    #[test]
    fn the_viewmodel_is_drawn_only_out_of_a_body() {
        let mut world = World::new();
        world.insert_resource(ViewMode::FirstPerson);
        let camera = world.spawn((ViewmodelCamera, Camera::default())).id();
        world.run_system_once(show_it_only_in_first_person).unwrap();
        assert!(!world.get::<Camera>(camera).unwrap().is_active, "drawn with no body to look out of");

        world.spawn(crate::game::player::Watched);
        world.run_system_once(show_it_only_in_first_person).unwrap();
        assert!(world.get::<Camera>(camera).unwrap().is_active, "not drawn out of a watched body");
    }

    /// An arm that comes up short is left where it was, so a weapon floats in
    /// front of hands elsewhere. A viewmodel is not a hold, so the body tests
    /// do not cover this.
    #[test]
    fn every_class_can_reach_the_viewmodel() {
        let hold = HoldSpec::default();
        let weapon = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);

        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let mut pose = Pose::rest();
            let reached = grip_with(&skeleton, &mut pose, &eye_space(&skeleton), &hold, &weapon);
            assert_eq!(
                reached[0],
                Reach::Reached,
                "{class:?} cannot get its trigger hand to its own viewmodel",
            );
        }
    }

    /// Fails if a class's support hand falls short of a two-handed weapon in first person, where
    /// its forearm would be hidden and the weapon held in one hand.
    #[test]
    fn every_class_holds_two_handed_weapons_with_both_hands_in_first_person() {
        let builds = crate::common::class::ClassBuilds::shipped();
        let hold = HoldSpec::default();
        let weapon = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        for class in builds.humanoids() {
            let skeleton = builds.rig_for(class);
            let reached = stand_and_grip(&skeleton, &hold, &weapon, &weapon, Default::default(), None).reached;
            assert_eq!(reached, [Reach::Reached; 2], "{class:?}");
        }
    }

    /// Fails if a rig whose eye is far from its shoulders, as the raptor's is, cannot get its
    /// hands onto a shipped weapon in first person: they would be hidden.
    #[test]
    fn the_raptor_holds_every_shipped_weapon_in_first_person() {
        let skeleton = crate::common::class::ClassBuilds::shipped().rig_for(Class::Raptor);
        for path in std::fs::read_dir("assets/default/props").unwrap().flatten().map(|entry| entry.path()) {
            if path.extension().and_then(|e| e.to_str()) != Some("gpp") {
                continue;
            }
            let doc = document::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
            if doc.archetype != crate::prop::archetype::Archetype::Held {
                continue;
            }
            let hold = doc.hold.for_class(Some(Class::Raptor));
            let weapon = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
            let reached = stand_and_grip(&skeleton, &hold, &weapon, &weapon, Default::default(), None).reached;
            assert_eq!(reached[0], Reach::Reached, "the raptor's trigger hand misses {}", path.display());
            assert_eq!(
                reached[1] == Reach::Reached,
                hold.support_frame().is_some(),
                "the raptor's support hand on {}",
                path.display(),
            );
        }
    }

    /// Fails if the RPG's first-person reload takes the free hand somewhere on screen it cannot
    /// reach, where the arm would be hidden and the round would float.
    #[test]
    fn the_rpgs_free_hand_reaches_through_its_first_person_reload() {
        let doc = document::parse(include_str!("../../assets/default/props/rpg.gpp")).unwrap();
        let framed = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
        let builds = crate::common::class::ClassBuilds::shipped();
        for class in builds.humanoids().chain([Class::Raptor]) {
            let mut clips = Assets::<Clip>::default();
            let own = crate::common::skeleton::clip::clips_for_class(&doc.animations.clips, Some(&Class::key(class)));
            let reload = clips.add(own["reload"].clone());
            let skeleton = builds.rig_for(class);
            let hold = doc.hold.for_class(Some(class));
            for step in 0..=20 {
                let time = step as f32 / 20.0;
                let stack = ClipStack(vec![crate::common::skeleton::play::Playing::new(
                    crate::common::skeleton::play::Layer::Weapon,
                    reload.clone(),
                    time,
                )]);
                let weapon = played(framed, &hold, &stack, &skeleton, &clips);
                let grips = grip_offsets(&stack, &clips, &skeleton);
                let reached = stand_and_grip(&skeleton, &hold, &weapon, &framed, grips, None).reached;
                // A hidden arm below the frame is not seen.
                let target = weapon.transform_point(hold.loose_support_frame().translation + grips[1]);
                let below_the_frame = -target.y > -target.z * (VIEWMODEL_FOV / 2.0).tan();
                assert!(
                    reached[1] == Reach::Reached || below_the_frame,
                    "{class:?}'s free hand misses on screen at {time}",
                );
            }
        }
    }

    /// Fails if a body-space effector on the free arm of a one-handed weapon does not pose and show it.
    #[test]
    fn a_reload_poses_the_free_arm_of_a_one_handed_weapon() {
        use crate::common::skeleton::clip::{Axis, ChainRef, Channel, Combine, Key, Space, Track, Unit};
        use crate::common::skeleton::interpolation::Interpolation;
        use crate::common::skeleton::play::{Layer, Playing};
        let builds = crate::common::class::ClassBuilds::shipped();
        let hold = HoldSpec { two_handed: false, ..default() };
        let framed = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        for class in builds.humanoids() {
            let skeleton = builds.rig_for(class);
            let limb = skeleton.anatomy().hand(1).unwrap();
            let lower = skeleton.index_of(limb.chain.lower).unwrap();
            let carry = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY)[lower].tail;
            let at = [carry.x * 0.5, carry.y + 0.25, -0.45];
            let track = Track {
                combine: Combine::Replace,
                space: Space::Body,
                unit: Unit::Meters,
                ..Track::of(Channel::Effector {
                    chain: ChainRef::named(limb.name),
                    pole: None,
                    keys: vec![Key { at: 0.0, to: at.map(Axis::Value), ease: Interpolation::Linear, space: None }],
                    turn: Default::default(),
                })
            };
            let mut clips = Assets::<Clip>::default();
            let clip = clips.add(Clip { tracks: vec![track], length: 1.0, ..default() });
            let stack = ClipStack(vec![Playing::new(Layer::Weapon, clip, 0.5)]);

            let alone = stand_and_grip(&skeleton, &hold, &framed, &framed, Default::default(), None).reached;
            assert_ne!(alone[1], Reach::Reached, "{class:?}'s free hand grips with no clip");

            let stood = stand_and_grip(&skeleton, &hold, &framed, &framed, Default::default(), Some((&stack, &clips)));
            assert_eq!(stood.reached[1], Reach::Reached, "{class:?}'s free arm is hidden");
            let hand = stood.arms[1][lower].tail;
            let wanted = stood.held_by.transform_point(Vec3::from_array(at));
            assert!((hand - wanted).length() < 0.05, "{class:?}'s left hand is at {hand}, its key at {wanted}");
            let half = (VIEWMODEL_FOV / 2.0).tan();
            let on_screen = hand.z < 0.0 && hand.y.abs() < -hand.z * half && hand.x.abs() < -hand.z * half * 16.0 / 9.0;
            assert!(on_screen, "{class:?}'s left hand is off screen at {hand}");
        }
    }

    /// Fails if a hand keyed in the weapon's or the carry's frame lands somewhere else on the
    /// weapon in first person than on a body in third person.
    #[test]
    fn a_hand_keyed_on_the_weapon_lands_on_it_in_both_views() {
        use crate::common::skeleton::clip::{Axis, Channel, ChainRef, Combine, Key, Space, Track, Unit};
        use crate::common::skeleton::interpolation::Interpolation;
        use crate::common::skeleton::play::{Layer, Playing};
        use crate::prop::hold::{carry_frame, weapon_transform};
        let skeleton = crate::common::class::ClassBuilds::shipped().rig_for(Class::Mercenary);
        let hold = HoldSpec::default();
        let weapon_track = Track {
            combine: Combine::Compose,
            space: Space::Weapon,
            unit: Unit::Meters,
            ..Track::of(Channel::Weapon {
                keys: vec![Key { at: 0.0, to: [0.03, 0.06, 0.08].map(Axis::Value), ease: Interpolation::Linear, space: None }],
                turn: Default::default(),
            })
        };
        let limb = skeleton.anatomy().hand(1).unwrap();
        let lower = skeleton.index_of(limb.chain.lower).unwrap();
        let time = 0.5;

        for (space, at) in [(Space::Weapon, [-0.08, 0.06, -0.35]), (Space::Carry, [0.05, -0.05, -0.45])] {
            let arm = Track {
                combine: Combine::Replace,
                space,
                unit: Unit::Meters,
                channel: Channel::Effector {
                    chain: ChainRef::named(limb.name),
                    pole: None,
                    keys: vec![Key { at: 0.0, to: at.map(Axis::Value), ease: Interpolation::Linear, space: None }],
                    turn: Default::default(),
                },
                ..weapon_track.clone()
            };
            let clip = Clip { tracks: vec![weapon_track.clone(), arm], length: 1.0, ..default() };
            let mut clips = Assets::<Clip>::default();
            let stack = ClipStack(vec![Playing::new(Layer::Weapon, clips.add(clip), time)]);

            let rest = Pose::rest();
            let at_rest = weapon_transform(&skeleton, &rest, &Transform::IDENTITY, &hold, Quat::IDENTITY).unwrap();
            let ground = |_: Vec3| 0.0;
            let frames = Frames {
                body: Transform::IDENTITY,
                carry: carry_frame(&skeleton, &rest, &Transform::IDENTITY, Quat::IDENTITY).unwrap(),
                weapon: Some(at_rest),
                eye: None,
                ground: &ground,
                footfalls: None,
            };
            let mut body = Pose::rest();
            let mut moved = at_rest;
            apply_stack(&stack, &clips, &skeleton, &mut body, &frames, Some(&mut moved));
            let third = skeleton.posed_bones(&body, &Transform::IDENTITY)[lower].tail;
            let on_the_body = at_rest.to_matrix().inverse().transform_point3(third);

            let framed = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
            let weapon = played(framed, &hold, &stack, &skeleton, &clips);
            let grips = grip_offsets(&stack, &clips, &skeleton);
            let stood = stand_and_grip(&skeleton, &hold, &weapon, &framed, grips, Some((&stack, &clips)));
            let first = stood.arms[1][lower].tail;
            let in_view = framed.to_matrix().inverse().transform_point3(first);
            assert!(
                (on_the_body - in_view).length() < 0.02,
                "{space:?}: the hand is at {on_the_body} on the body's weapon and {in_view} on the viewmodel's",
            );
        }
    }

    #[test]
    fn the_lamplighter_pump_stays_in_the_support_hand() {
        use crate::common::skeleton::play::{Layer, Playing};
        use crate::prop::rig::{apply_clip, PropPose, PropRig};
        let text = std::fs::read_to_string("assets/default/props/flamethrower.gpp").unwrap();
        let doc = document::parse(&text).unwrap();
        let rig = PropRig::of(&doc.bones);
        assert!(crate::prop::rig::problems(&doc.bones).is_empty());
        let built = doc.evaluate();
        let seal = doc.features.iter().find(|f| f.name == "Seal coin 2").unwrap();
        let back = built.bodies.iter().find(|(id, _)| id.feature == seal.id).unwrap().1.bounds().unwrap().1.z;
        let pump = rig.index_of("pump").unwrap();
        let builds = crate::common::class::ClassBuilds::shipped();
        let framed = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
        let mut clips = Assets::<Clip>::default();
        for name in ["fire_cycle", "recoil_cycle"] {
            let clip = &doc.animations.clips[name];
            let handle = clips.add(clip.clone());
            for class in builds.humanoids().chain([Class::Raptor]) {
                let skeleton = builds.rig_for(class);
                let hold = doc.hold.for_class(Some(class));
                let lower = skeleton.index_of(skeleton.anatomy().hand(1).unwrap().chain.lower).unwrap();
                let rest = hold.support_frame().unwrap().translation;
                for step in 0..=24 {
                    let time = clip.length * step as f32 / 24.0;
                    let stack = ClipStack(vec![Playing::new(Layer::Weapon, handle.clone(), time)]);
                    let grips = grip_offsets(&stack, &clips, &skeleton);
                    let stood = stand_and_grip(&skeleton, &hold, &framed, &framed, grips, Some((&stack, &clips)));
                    let mut pose = PropPose::rest(&rig);
                    apply_clip(clip, time, &rig, &mut pose);
                    let grip = rig.deltas(&pose)[pump].transform_point(rest);
                    let wrist = stood.arms[1][lower].tail;
                    // Check the hand's full thickness against the closest face of the cask.
                    if let Some(tip) = skeleton.anatomy().hand(1).unwrap().chain.tip {
                        let hand = stood.arms[1][skeleton.index_of(tip).unwrap()].prism();
                        let extent = (hand.rotation.inverse() * Vec3::Z).abs().dot(hand.scale) * 0.5;
                        let clearance = hand.translation.z - extent - framed.translation.z - back;
                        assert!(clearance > 0.005, "{class:?} at {time}: cask clearance {clearance}");
                    }
                    let gap = wrist.distance(framed.transform_point(grip));
                    let half_height = -wrist.z * (VIEWMODEL_FOV / 2.0).tan();
                    assert!(wrist.y.abs() < half_height && wrist.x.abs() < half_height * 16.0 / 9.0);
                    assert_eq!(stood.reached, [Reach::Reached; 2], "{class:?} at {time}");
                    assert!(gap < 0.005, "{name} {class:?} at {time}: {gap}");
                    if step == 12 {
                        assert!(grip.y > rest.y + 0.05);
                    }
                }
            }
        }
    }

    #[test]
    fn the_shotgun_shell_stays_with_the_support_hand() {
        use crate::common::skeleton::play::{Layer, Playing};
        use crate::prop::rig::{apply_clip, PropPose, PropRig};
        let text = std::fs::read_to_string("assets/default/props/shotgun.gpp").unwrap();
        let doc = document::parse(&text).unwrap();
        let rig = PropRig::of(&doc.bones);
        let shell = rig.index_of("shell").unwrap();
        let builds = crate::common::class::ClassBuilds::shipped();
        let mut clips = Assets::<Clip>::default();
        let reload = clips.add(doc.animations.clips["reload"].clone());
        let aspects = [4.0 / 3.0, 16.0 / 9.0, 2560.0 / 1410.0, 21.0 / 9.0];
        for (class, aspect) in builds.humanoids().chain([Class::Raptor]).flat_map(|c| aspects.map(|a| (c, a))) {
            let skeleton = builds.rig_for(class);
            let hold = doc.hold.for_class(Some(class));
            let lower = skeleton.index_of(skeleton.anatomy().hand(1).unwrap().chain.lower).unwrap();
            let framed = doc.viewmodel.transform(VIEWMODEL_FOV, aspect);
            for step in 0..=100 {
                let time = step as f32 / 100.0;
                let stack = ClipStack(vec![Playing::new(Layer::Weapon, reload.clone(), time)]);
                let weapon = played(framed, &hold, &stack, &skeleton, &clips);
                let grips = grip_offsets(&stack, &clips, &skeleton);
                let stood = stand_and_grip(&skeleton, &hold, &weapon, &framed, grips, Some((&stack, &clips)));
                assert_eq!(stood.reached[1], Reach::Reached, "{class:?} at {time}, aspect {aspect}");
                // While the shell is visible, the wrist follows it and the elbow stays below the frame.
                if !(36..=65).contains(&step) {
                    continue;
                }
                let mut pose = PropPose::rest(&rig);
                apply_clip(&doc.animations.clips["reload"], time, &rig, &mut pose);
                let center = rig.deltas(&pose)[shell].transform_point(rig.bones[shell].pivot);
                let arm = &stood.arms[1][lower];
                let gap = arm.tail.distance(weapon.transform_point(center));
                assert!(gap < 0.025, "{class:?} at {time}, aspect {aspect}: gap {gap}");
                assert!(arm.head.y < arm.head.z * (VIEWMODEL_FOV / 2.0).tan(), "{class:?} at {time}, aspect {aspect}");
            }
        }
    }

    #[test]
    fn articulated_wrists_follow_the_weapon_through_every_reload() {
        use crate::common::skeleton::play::{Layer, Playing};
        let builds = crate::common::class::ClassBuilds::shipped();
        for name in ["shotgun", "pistol", "rocket_launcher", "pill_launcher", "rpg"] {
            let text = std::fs::read_to_string(format!("assets/default/props/{name}.gpp")).unwrap();
            let doc = document::parse(&text).unwrap();
            for class in [Class::Cowboy, Class::SocietyLady, Class::Strongman] {
                let rig = builds.rig_for(class);
                let hold = doc.hold.for_class(Some(class));
                let mut meshes = Assets::default();
                let mut hands = [0, 1].map(|side| Hand::new(cast::slot(class).unwrap(), side, &mut meshes));
                let mut clips = Assets::default();
                for (key, clip) in &doc.animations.clips {
                    if !key.starts_with("reload") || key.contains('@') { continue; }
                    let handle = clips.add(clip.clone());
                    for aspect in [1.0, 16.0 / 9.0] {
                        let framed = doc.viewmodel.transform(VIEWMODEL_FOV, aspect);
                        for step in 0..=20 {
                            let time = clip.length * step as f32 / 20.0;
                            let stack = ClipStack(vec![Playing::new(Layer::Weapon, handle.clone(), time)]);
                            let weapon = played(framed, &hold, &stack, &rig, &clips);
                            let grips = grip_offsets(&stack, &clips, &rig);
                            let mut pose = stand_and_grip(&rig, &hold, &weapon, &framed, grips, Some((&stack, &clips)));
                            for (side, hand) in hands.iter_mut().enumerate() {
                                if side == 1 && !hold.two_handed && grips.taken[1] == 0.0 { continue; }
                                pose.fit_hand(&mut meshes, &rig, side, hand, Some((WeaponId::of(name), &hold, weapon)), grips);
                                assert_eq!(pose.reached[side], Reach::Reached, "{class:?} {name} {key} {time} {side}");
                                let chain = &rig.anatomy().hand(side).unwrap().chain;
                                let arm = &pose.arms[side][rig.index_of(chain.lower).unwrap()];
                                let wrist = &pose.arms[side][rig.index_of(chain.tip.unwrap()).unwrap()];
                                assert!(arm.tail.distance(wrist.head) < 0.001);
                                if side == 1 {
                                    let upper = &pose.arms[side][rig.index_of(chain.upper).unwrap()];
                                    assert!(upper.tail.distance(arm.head) < 0.001);
                                    assert!((upper.head.distance(upper.tail) - upper.length).abs() < 0.001);
                                    if matches!(name, "pill_launcher" | "rocket_launcher") && step == 9 && key == "reload" {
                                        let bend = (upper.tail - upper.head).angle_between(arm.tail - arm.head);
                                        assert!(bend > 0.5, "{class:?} {name} elbow only bent {bend} radians");
                                    }
                                }
                                assert!(arm.rotation.is_finite() && wrist.rotation.is_finite());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn launcher_hands_follow_each_incoming_round() {
        use crate::common::skeleton::play::{Layer, Playing};
        use crate::prop::rig::PropRig;
        let builds = crate::common::class::ClassBuilds::shipped();
        for (model, grip) in [("pill_launcher", 0.086), ("rocket_launcher", 0.087)] {
            let text = std::fs::read_to_string(format!("assets/default/props/{model}.gpp")).unwrap();
            let doc = document::parse(&text).unwrap();
            let rig = PropRig::of(&doc.bones);
            let framed = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
            for slot in 1..=4 {
                let name = if slot == 1 { "reload".to_string() } else { format!("reload_slot_{slot}") };
                let mut clips = Assets::<Clip>::default();
                let handle = clips.add(doc.animations.clips[&name].clone());
                let index = rig.bones.iter().position(|b| b.clip_slot == Some(slot)).unwrap();
                for class in builds.humanoids().chain([Class::Raptor]) {
                    let skeleton = builds.rig_for(class);
                    let hold = doc.hold.for_class(Some(class));
                    let lower = skeleton.index_of(skeleton.anatomy().hand(1).unwrap().chain.lower).unwrap();
                    for step in 21..=72 {
                        let time = step as f32 / 100.0;
                        let stack = ClipStack(vec![Playing::new(Layer::Weapon, handle.clone(), time)]);
                        let deltas = rig.drawn_deltas(&stack, &clips, slot - 1, 0.0);
                        for (bone, delta) in rig.bones.iter().zip(&deltas) {
                            if let Some(n) = bone.clip_slot {
                                assert_eq!(delta.scale != Vec3::ZERO, n <= slot);
                            }
                        }
                        let weapon = played(framed, &hold, &stack, &skeleton, &clips);
                        let grips = grip_offsets(&stack, &clips, &skeleton);
                        let stood = stand_and_grip(&skeleton, &hold, &weapon, &framed, grips, Some((&stack, &clips)));
                        let at = deltas[index].transform_point(rig.bones[index].pivot + Vec3::Z * grip);
                        let gap = stood.arms[1][lower].tail.distance(weapon.transform_point(at));
                        assert!(gap < 0.035, "{class:?} {model} {slot} at {time}: {gap}");
                    }
                }
            }
        }
    }

    /// Fails if a shipped clip that poses an arm in first person draws a forearm reaching into
    /// the view from above, beside or behind it. One reaching up from below the frame is a hand
    /// out of sight.
    #[test]
    fn every_shipped_clip_keeps_a_posed_hand_in_front_of_the_eye() {
        use crate::common::skeleton::play::{Layer, Playing};
        let builds = crate::common::class::ClassBuilds::shipped();
        let aspect = 16.0 / 9.0;
        let half = (VIEWMODEL_FOV / 2.0).tan();
        for path in std::fs::read_dir("assets/default/props").unwrap().flatten().map(|entry| entry.path()) {
            if path.extension().and_then(|e| e.to_str()) != Some("gpp") {
                continue;
            }
            let doc = document::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
            if doc.archetype != crate::prop::archetype::Archetype::Held {
                continue;
            }
            let framed = doc.viewmodel.transform(VIEWMODEL_FOV, aspect);
            for class in builds.humanoids().chain([Class::Raptor]) {
                let skeleton = builds.rig_for(class);
                let hold = doc.hold.for_class(Some(class));
                let own = crate::common::skeleton::clip::clips_for_class(&doc.animations.clips, Some(&Class::key(class)));
                for (name, clip) in &own {
                    let mut clips = Assets::<Clip>::default();
                    let handle = clips.add(clip.clone());
                    for step in 0..=20 {
                        let time = clip.length * step as f32 / 20.0;
                        let stack = ClipStack(vec![Playing::new(Layer::Weapon, handle.clone(), time)]);
                        let moved = arms_moved(&stack, &clips, &skeleton);
                        if moved == [0.0; 2] {
                            continue;
                        }
                        let weapon = played(framed, &hold, &stack, &skeleton, &clips);
                        let grips = grip_offsets(&stack, &clips, &skeleton);
                        let stood = stand_and_grip(&skeleton, &hold, &weapon, &framed, grips, Some((&stack, &clips)));
                        for hand in (0..2).filter(|hand| moved[*hand] > 0.0) {
                            let lower = skeleton.index_of(skeleton.anatomy().hand(hand).unwrap().chain.lower).unwrap();
                            let forearm = &stood.arms[hand][lower];
                            let at = forearm.tail;
                            let in_view = |p: Vec3| {
                                p.z < -VIEWMODEL_NEAR && p.y.abs() <= -p.z * half && p.x.abs() <= -p.z * half * aspect
                            };
                            let below = at.y < 0.0 && (at.z >= 0.0 || -at.y > -at.z * half);
                            let seen = (0..=8).any(|i| in_view(forearm.head.lerp(forearm.tail, i as f32 / 8.0)));
                            assert!(
                                in_view(at) || below || !seen,
                                "{class:?}'s hand {hand} in {name} of {} at {time:.2} is at {at}",
                                path.display(),
                            );
                        }
                    }
                }
            }
        }
    }

    /// Fails if a gripping support arm jumps as a clip that poses it starts: at a small weight its
    /// forearm is where the grip alone draws it.
    #[test]
    fn a_gripping_arm_eases_into_a_clip() {
        use crate::common::skeleton::clip::{Axis, ChainRef, Channel, Combine, Key, Space, Track, Unit};
        use crate::common::skeleton::interpolation::Interpolation;
        use crate::common::skeleton::play::{Layer, Playing};
        let builds = crate::common::class::ClassBuilds::shipped();
        let hold = HoldSpec::default();
        let framed = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        for class in builds.humanoids() {
            let skeleton = builds.rig_for(class);
            let limb = skeleton.anatomy().hand(1).unwrap();
            let lower = skeleton.index_of(limb.chain.lower).unwrap();
            let track = Track {
                combine: Combine::Replace,
                space: Space::Weapon,
                unit: Unit::Meters,
                ..Track::of(Channel::Effector {
                    chain: ChainRef::named(limb.name),
                    pole: None,
                    keys: vec![Key { at: 0.0, to: [-0.1, 0.1, -0.3].map(Axis::Value), ease: Interpolation::Linear, space: None }],
                    turn: Default::default(),
                })
            };
            let mut clips = Assets::<Clip>::default();
            let clip = clips.add(Clip { tracks: vec![track], length: 1.0, ..default() });
            let stack = ClipStack(vec![Playing { weight: 0.01, ..Playing::new(Layer::Weapon, clip, 0.5) }]);
            let alone = stand_and_grip(&skeleton, &hold, &framed, &framed, Default::default(), None);
            assert_eq!(alone.reached[1], Reach::Reached, "{class:?}'s support hand does not grip");
            let eased = stand_and_grip(&skeleton, &hold, &framed, &framed, Default::default(), Some((&stack, &clips)));
            for end in [|bone: &PosedBone| bone.head, |bone: &PosedBone| bone.tail] {
                let (from, to) = (end(&alone.arms[1][lower]), end(&eased.arms[1][lower]));
                assert!((from - to).length() < 0.01, "{class:?}'s support forearm jumped from {from} to {to}");
            }
        }
    }

    #[test]
    fn the_miniguns_kick_keeps_the_barrels_pointing_at_the_crosshair() {
        let doc = document::parse(include_str!("../../assets/default/props/minigun.gpp")).unwrap();
        let skeleton = crate::common::class::ClassBuilds::shipped().rig_for(Class::Mercenary);
        let hold = doc.hold.for_class(Some(Class::Mercenary));
        let mut clips = Assets::<Clip>::default();
        let fire = clips.add(doc.animations.clips["fire"].clone());
        let framed = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
        for t in [0.0, 0.025, 0.05, 0.075, 0.1] {
            let stack = ClipStack(vec![crate::common::skeleton::play::Playing::new(
                crate::common::skeleton::play::Layer::Weapon,
                fire.clone(),
                t,
            )]);
            let drawn = played(framed, &hold, &stack, &skeleton, &clips);
            // A camera-parallel line projects toward the center of the screen.
            assert!((drawn.rotation * Vec3::NEG_Z).distance(Vec3::NEG_Z) < 1e-5, "at {t}");
            if t == 0.025 {
                assert!(drawn.translation.z > framed.translation.z);
            }
        }
    }

    /// Breaks if the stop sign's face is not on the crosshair at the bottom of its first-person
    /// chop, so the swing does not look as if it connects, at any aspect or framing roll.
    #[test]
    fn the_stop_signs_chop_lands_on_the_crosshair() {
        let doc = document::parse(include_str!("../../assets/default/props/stop_sign_held.gpp")).unwrap();
        // The octagon's middle, in the prop's frame.
        let face = Vec3::new(0.0, 0.9, -0.01);
        let skeleton = crate::common::class::ClassBuilds::shipped().rig_for(Class::Mercenary);
        let mut clips = Assets::<Clip>::default();
        let fire = clips.add(doc.animations.clips["fire"].clone());
        let mut rolled = doc.viewmodel.clone();
        rolled.rotation[2] = 0.2;
        for (viewmodel, aspect) in [&doc.viewmodel, &rolled].into_iter().flat_map(|viewmodel| [4.0 / 3.0, 16.0 / 9.0, 21.0 / 9.0].map(|aspect| (viewmodel, aspect))) {
            let framed = viewmodel.transform(VIEWMODEL_FOV, aspect);
            let stack = ClipStack(vec![crate::common::skeleton::play::Playing::new(
                crate::common::skeleton::play::Layer::Weapon,
                fire.clone(),
                0.22,
            )]);
            let hold = doc.hold.for_class(Some(Class::Mercenary));
            let drawn = played(framed, &hold, &stack, &skeleton, &clips).transform_point(face);
            let off = Vec2::new(drawn.x, drawn.y) / -drawn.z;
            assert!(drawn.z < -0.2 && off.length() < 0.05, "at {aspect}: the face is drawn at {drawn:?}");
        }
    }

    /// A humanoid holding a weapon in one hand stands by its eye: its trigger hand reaches from
    /// there.
    #[test]
    fn a_humanoid_stands_by_its_eye() {
        let hold = HoldSpec { two_handed: false, ..default() };
        let weapon = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let root = stand_and_grip(&skeleton, &hold, &weapon, &weapon, Default::default(), None).root;
            assert_eq!(root, eye_space(&skeleton), "{class:?} was stood by its carry");
        }
    }

    /// The eye is the rig's own, with the shoulders below it.
    #[test]
    fn the_eye_is_the_rigs_own_and_the_shoulders_hang_below_it() {
        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let root = eye_space(&skeleton);
            let bones = skeleton.posed_bones(&Pose::rest(), &root);

            let head = skeleton.index_of(bone::HEAD).expect("a rig has a head");
            let eye = bones[head].head.lerp(bones[head].tail, EYE_UP_THE_HEAD);
            assert!(eye.length() < 1e-5, "{class:?}'s eye is at {eye}, not at the camera");

            let shoulder = skeleton.index_of(bone::UPPER_ARM_R).expect("a rig has an arm");
            let at = bones[shoulder].head;
            assert!(at.y < 0.0, "{class:?}'s shoulder is above its own eye");
            // The rig faces `-Z` with `+Y` up, so its right is `+X`.
            assert!(at.x > 0.0, "{class:?}'s right shoulder is not on its right");
        }
    }

    /// A support hand with no grip must report not reaching, or its forearm is
    /// drawn across the screen.
    #[test]
    fn a_hand_with_no_grip_to_hold_does_not_reach() {
        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Soldier));
        let weapon = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        let mut pose = Pose::rest();

        let reached =
            grip_with(&skeleton, &mut pose, &eye_space(&skeleton), &HoldSpec::default(), &weapon);
        assert_eq!(reached[0], Reach::Reached, "the trigger hand has a grip and should be on it");
        assert_ne!(
            reached[1],
            Reach::Reached,
            "a support hand with nothing to hold reported holding it",
        );
        assert_eq!(
            skeleton.anatomy().viewmodel.iter().filter(|(_, hand)| *hand == 1).count(),
            2,
            "the support hand's bones are no longer the ones this hides",
        );
    }

    /// The shipped launcher's tuned hold and viewmodel, which nothing else here
    /// exercises. Asserts the support hand matches what the file states.
    #[test]
    fn the_shipped_launcher_is_held_in_first_person() {
        let doc = document::parse(
            &std::fs::read_to_string("assets/default/props/rocket_launcher.gpp")
                .expect("the default pack ships a rocket launcher"),
        )
        .expect("the shipped launcher parses");

        let weapon = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
        for class in crate::common::class::ClassBuilds::shipped().humanoids() {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let hold = doc.hold.for_class(Some(class));
            let mut pose = Pose::rest();
            let reached = grip_with(&skeleton, &mut pose, &eye_space(&skeleton), &hold, &weapon);
            assert_eq!(
                reached[0],
                Reach::Reached,
                "{class:?} cannot get its trigger hand to the launcher in view",
            );
            assert_eq!(
                reached[1] == Reach::Reached,
                hold.support_frame().is_some(),
                "{class:?}'s support hand disagrees with what the file states",
            );
        }
    }

    /// Different builds have different shoulders in view.
    #[test]
    fn a_bigger_build_has_its_own_arms() {
        let reach = |class: Class| {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let bones = skeleton.posed_bones(&Pose::rest(), &eye_space(&skeleton));
            bones[skeleton.index_of(bone::UPPER_ARM_R).unwrap()].head
        };
        assert!(
            (reach(Class::Heavy) - reach(Class::Scout)).length() > 0.01,
            "every class has the same shoulders",
        );
    }

    /// A viewmodel camera that also answered to `PlayerCamera` would be moved
    /// by `place_camera` and projected through by damage numbers.
    #[test]
    fn the_viewmodel_camera_is_not_the_players() {
        let mut world = World::new();
        let view = world.spawn(PlayerCamera).id();

        world.run_system_once(give_the_view_its_own_camera).unwrap();

        let mut cameras = world.query_filtered::<Entity, With<ViewmodelCamera>>();
        let made: Vec<Entity> = cameras.iter(&world).collect();
        assert_eq!(made.len(), 1, "expected exactly one viewmodel camera");

        let viewmodel = made[0];
        assert!(
            world.get::<PlayerCamera>(viewmodel).is_none(),
            "the viewmodel camera answers to `PlayerCamera` and will be driven as the view",
        );
        // A child, so it follows the view and `despawn_the_view` removes it.
        assert_eq!(world.get::<ChildOf>(viewmodel).map(|of| of.parent()), Some(view));
    }

    /// The `Viewmodel` component on the view records that it already has one.
    #[test]
    fn a_view_is_only_given_one_camera() {
        let mut world = World::new();
        world.spawn(PlayerCamera);

        for _ in 0..3 {
            world.run_system_once(give_the_view_its_own_camera).unwrap();
        }

        let mut cameras = world.query_filtered::<Entity, With<ViewmodelCamera>>();
        assert_eq!(cameras.iter(&world).count(), 1, "a camera per frame");
    }

    /// Breaks if a shot's apparent start drifts off the barrel as the
    /// play camera's field of view differs from the viewmodel's.
    #[test]
    fn the_apparent_muzzle_is_on_the_pixel_the_barrel_is_drawn_at() {
        let spec = crate::prop::hold::ViewmodelSpec {
            across: [0.6, -0.5],
            depth: 0.4,
            rotation: [0.1, 0.3, 0.0],
            sighted: None,
        };
        let muzzle = Vec3::new(0.0, 0.05, -0.5);
        let play_fov = std::f32::consts::FRAC_PI_2;

        for aspect in [4.0 / 3.0, 16.0 / 9.0, 32.0 / 9.0] {
            let on_screen = |point: Vec3, fov: f32| {
                let half = (fov / 2.0).tan();
                Vec2::new(point.x / (-point.z * half * aspect), point.y / (-point.z * half))
            };
            let weapon = spec.transform(VIEWMODEL_FOV, aspect);
            let drawn = weapon.transform_point(muzzle);
            let seen = muzzle_in_view(&weapon, muzzle, VIEWMODEL_FOV, play_fov);

            let (want, got) = (on_screen(drawn, VIEWMODEL_FOV), on_screen(seen, play_fov));
            assert!(want.abs_diff_eq(got, 1e-5), "drawn at {want}, seen at {got}");
            assert_eq!(seen.z, drawn.z, "the depth moved");
        }
    }

    /// A kick moves where an own tracer starts: the apparent muzzle follows
    /// the weapon as drawn, not as framed.
    #[test]
    fn the_apparent_muzzle_follows_the_kick() {
        let mut world = World::new();
        world.insert_resource(ViewMode::FirstPerson);
        world.init_resource::<ApparentMuzzle>();
        world.spawn((LocalPlayer, HeldModel::with_muzzle(Vec3::new(0.0, 0.0, -0.5))));
        let mut camera = Camera::default();
        camera.computed.target_info = Some(bevy::camera::RenderTargetInfo {
            physical_size: UVec2::new(1600, 900),
            scale_factor: 1.0,
        });
        let projection = |fov| Projection::Perspective(PerspectiveProjection { fov, ..default() });
        world.spawn((ViewmodelCamera, camera, projection(VIEWMODEL_FOV)));
        let framed = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        let view = world
            .spawn((PlayerCamera, Transform::IDENTITY, projection(VIEWMODEL_FOV), Viewmodel {
                weapon: Some(framed),
                ..default()
            }))
            .id();

        let muzzle = |world: &mut World| {
            world.run_system_once(find_the_apparent_muzzle).unwrap();
            world.resource::<ApparentMuzzle>().0.expect("no muzzle found")
        };
        let resting = muzzle(&mut world);
        let kick = Vec3::new(0.0, 0.02, 0.06);
        world.get_mut::<Viewmodel>(view).unwrap().weapon =
            Some(Transform { translation: framed.translation + kick, ..framed });
        let kicked = muzzle(&mut world);
        assert!((kicked - resting).abs_diff_eq(kick, 1e-5), "the muzzle moved {} for a kick of {kick}", kicked - resting);
    }

    /// Drawn over the world and under the UI.
    #[test]
    fn it_sits_between_the_world_and_the_interface() {
        assert!(VIEWMODEL_CAMERA_ORDER > PLAY_CAMERA_ORDER, "the viewmodel draws under the world");
        assert!(
            VIEWMODEL_CAMERA_ORDER < crate::game::hud::HUD_CAMERA_ORDER,
            "the viewmodel draws over the HUD",
        );
    }

    /// The body's carry put the grip off the bottom of the screen; the default
    /// viewmodel must be inside the frustum.
    #[test]
    fn the_default_viewmodel_is_somewhere_the_camera_can_see() {
        let placed = ViewmodelSpec::default().transform(VIEWMODEL_FOV, 16.0 / 9.0);
        let depth = -placed.translation.z;
        assert!(depth > VIEWMODEL_NEAR, "the weapon is behind the near plane");

        let half_height = depth * (VIEWMODEL_FOV / 2.0).tan();
        assert!(
            placed.translation.y.abs() < half_height,
            "the grip sits {:.3} m off the view axis where the frustum is {half_height:.3} m tall",
            placed.translation.y,
        );
    }

    /// A viewmodel camera with a play camera above it and the four arm bones
    /// under it, and a body to hold them — what `dress_the_viewmodel_arms`
    /// leaves, without the meshes it needs a renderer for.
    fn a_viewmodel_with_arms(world: &mut World) -> (Entity, Entity, Vec<Entity>) {
        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Soldier));
        let arms = skeleton.anatomy().viewmodel.clone();
        let body = world.spawn((LocalPlayer, skeleton, HeldModel::default())).id();

        let mut camera = Camera::default();
        camera.computed.target_info = Some(bevy::camera::RenderTargetInfo {
            physical_size: UVec2::new(1600, 900),
            scale_factor: 1.0,
        });
        world.init_resource::<Assets<Clip>>();
        let view = world.spawn((Viewmodel::default(), ClipStack::default())).id();
        let camera = world
            .spawn((
                ViewmodelCamera,
                camera,
                Projection::Perspective(PerspectiveProjection { fov: VIEWMODEL_FOV, ..default() }),
                ChildOf(view),
            ))
            .id();
        let arms = arms
            .into_iter()
            .map(|(bone, hand)| {
                world
                    .spawn((
                        ViewmodelArm { bone, hand },
                        Transform::IDENTITY,
                        Visibility::Hidden,
                        ChildOf(camera),
                    ))
                    .id()
            })
            .collect();
        (body, camera, arms)
    }

    /// Breaks if a spectator looking out of somebody is given no viewmodel.
    #[test]
    fn a_watched_body_is_given_the_viewmodel() {
        let mut world = World::new();
        let (body, _, _) = a_viewmodel_with_arms(&mut world);
        world.entity_mut(body).remove::<LocalPlayer>().insert(crate::game::player::Watched);

        world.run_system_once(place_the_viewmodel_arms).unwrap();
        let placed = world.query::<&Viewmodel>().single(&world).unwrap().arms_placed_for;
        assert_eq!(placed.map(|key| key.body), Some(body));
    }

    fn when_placed(world: &World, arms: &[Entity]) -> Vec<Tick> {
        arms.iter()
            .map(|arm| world.entity(*arm).get_ref::<Transform>().unwrap().last_changed())
            .collect()
    }

    /// Fails if the arms are solved again when nothing they read changed, or
    /// not solved again when something did.
    #[test]
    fn the_arms_are_solved_again_only_when_something_they_read_changes() {
        let mut world = World::new();
        let (body, camera, arms) = a_viewmodel_with_arms(&mut world);
        let mut schedule = Schedule::default();
        schedule.add_systems(place_the_viewmodel_arms);

        schedule.run(&mut world);
        let first = when_placed(&world, &arms);
        let trigger_arm = arms[0];
        assert_eq!(
            world.get::<Visibility>(trigger_arm),
            Some(&Visibility::Inherited),
            "the trigger hand was never placed on its grip",
        );

        schedule.run(&mut world);
        assert_eq!(when_placed(&world, &arms), first, "the arms were re-placed with nothing changed");

        // Prove the solve was skipped, not merely a no-op: a hand moved by hand stays moved.
        let solved = *world.get::<Transform>(trigger_arm).unwrap();
        world.get_mut::<Transform>(trigger_arm).unwrap().translation = Vec3::splat(9.0);
        schedule.run(&mut world);
        assert_eq!(
            world.get::<Transform>(trigger_arm).unwrap().translation,
            Vec3::splat(9.0),
            "the arms were solved again with nothing they read changed",
        );
        *world.get_mut::<Transform>(trigger_arm).unwrap() = solved;

        // A wider field of view moves the weapon, and the hands with it.
        if let Projection::Perspective(perspective) =
            &mut *world.get_mut::<Projection>(camera).unwrap()
        {
            perspective.fov = 90.0_f32.to_radians();
        }
        schedule.run(&mut world);
        let at_ninety = *world.get::<Transform>(trigger_arm).unwrap();
        assert_ne!(at_ninety, solved, "a new field of view left the arms where they were");

        // So does a window of another shape.
        world.get_mut::<Camera>(camera).unwrap().computed.target_info =
            Some(bevy::camera::RenderTargetInfo {
                physical_size: UVec2::new(900, 900),
                scale_factor: 1.0,
            });
        schedule.run(&mut world);
        assert_ne!(
            *world.get::<Transform>(trigger_arm).unwrap(),
            at_ninety,
            "a resized window left the arms where they were",
        );

        // And a weapon switch, which is the held model being put back.
        world.entity_mut(body).insert(HeldModel::default());
        world.get_mut::<Transform>(trigger_arm).unwrap().translation = Vec3::splat(9.0);
        schedule.run(&mut world);
        assert_ne!(
            world.get::<Transform>(trigger_arm).unwrap().translation,
            Vec3::splat(9.0),
            "a new held model did not put the hands back on it",
        );
    }

    /// Fails if an arm stays in a clip's pose after the clip leaves the stack.
    #[test]
    fn the_arms_are_solved_again_once_a_clip_stops_posing_one() {
        let mut world = World::new();
        let (_, _, arms) = a_viewmodel_with_arms(&mut world);
        let mut schedule = Schedule::default();
        schedule.add_systems(place_the_viewmodel_arms);
        schedule.run(&mut world);
        let support: Vec<Entity> = arms
            .iter()
            .copied()
            .filter(|arm| world.get::<ViewmodelArm>(*arm).unwrap().hand == 1)
            .collect();
        let gripped: Vec<Transform> = support.iter().map(|arm| *world.get::<Transform>(*arm).unwrap()).collect();

        let doc = document::parse(include_str!("../../assets/default/props/flash.gpp")).unwrap();
        let reload = world.resource_mut::<Assets<Clip>>().add(doc.animations.clips["reload"].clone());
        let view = world.query_filtered::<Entity, With<Viewmodel>>().single(&world).unwrap();
        world.get_mut::<ClipStack>(view).unwrap().0 =
            vec![crate::common::skeleton::play::Playing::new(crate::common::skeleton::play::Layer::Weapon, reload, 0.5)];
        schedule.run(&mut world);
        let posed: Vec<Transform> = support.iter().map(|arm| *world.get::<Transform>(*arm).unwrap()).collect();
        assert_ne!(posed, gripped, "the reload did not move the support arm, so this test has lost its point");

        world.get_mut::<ClipStack>(view).unwrap().0.clear();
        schedule.run(&mut world);
        let after: Vec<Transform> = support.iter().map(|arm| *world.get::<Transform>(*arm).unwrap()).collect();
        assert_eq!(after, gripped, "the support arm stayed where the reload put it");
    }

    /// Fails if a clip below the weapon's layer takes an arm off its grip.
    #[test]
    fn a_locomotion_clip_does_not_pose_a_viewmodel_arm() {
        let doc = document::parse(include_str!("../../assets/default/props/flash.gpp")).unwrap();
        let skeleton = crate::common::class::ClassBuilds::shipped().rig_for(Class::Mercenary);
        let mut clips = Assets::<Clip>::default();
        let reload = clips.add(doc.animations.clips["reload"].clone());
        let on = |layer| {
            ClipStack(vec![crate::common::skeleton::play::Playing::new(layer, reload.clone(), 0.5)])
        };
        use crate::common::skeleton::play::Layer;
        assert_eq!(arms_moved(&on(Layer::Weapon), &clips, &skeleton), [0.0, 1.0]);
        assert_eq!(arms_moved(&on(Layer::Locomotion), &clips, &skeleton), [0.0; 2]);
    }

    /// Fails if a fading clip draws a free arm partway to the rest pose.
    #[test]
    fn a_free_arm_is_not_blended_toward_rest_as_its_clip_fades() {
        let doc = document::parse(include_str!("../../assets/default/props/flash.gpp")).unwrap();
        let class = Class::Mercenary;
        let skeleton = crate::common::class::ClassBuilds::shipped().rig_for(class);
        let hold = doc.hold.for_class(Some(class));
        let mut clips = Assets::<Clip>::default();
        let reload = clips.add(doc.animations.clips["reload"].clone());
        let framed = doc.viewmodel.transform(VIEWMODEL_FOV, 16.0 / 9.0);
        let hand_at = |weight: f32| {
            let stack = ClipStack(vec![crate::common::skeleton::play::Playing {
                weight,
                ..crate::common::skeleton::play::Playing::new(
                    crate::common::skeleton::play::Layer::Weapon,
                    reload.clone(),
                    0.5,
                )
            }]);
            let stood =
                stand_and_grip(&skeleton, &hold, &framed, &framed, Default::default(), Some((&stack, &clips)));
            assert_eq!(stood.reached[1], Reach::Reached, "the free arm is hidden at weight {weight}");
            let lower = skeleton.index_of(skeleton.anatomy().hand(1).unwrap().chain.lower).unwrap();
            stood.arms[1][lower].tail
        };
        let (fading, whole) = (hand_at(0.3), hand_at(1.0));
        assert!((fading - whole).length() < 1e-4, "the fading hand is at {fading}, the whole clip's at {whole}");
    }

    /// Fails if rebuilt arms for unchanged inputs are left hidden.
    #[test]
    fn rebuilt_arms_are_placed_even_when_nothing_else_changed() {
        let mut world = World::new();
        let (_, _, arms) = a_viewmodel_with_arms(&mut world);
        let mut schedule = Schedule::default();
        schedule.add_systems(place_the_viewmodel_arms);
        schedule.run(&mut world);

        // What `dress_the_viewmodel_arms` does on a rebuild.
        let mut views = world.query::<&mut Viewmodel>();
        for mut viewmodel in views.iter_mut(&mut world) {
            viewmodel.arms_placed_for = None;
        }
        world.entity_mut(arms[0]).insert((Transform::IDENTITY, Visibility::Hidden));

        schedule.run(&mut world);
        assert_eq!(world.get::<Visibility>(arms[0]), Some(&Visibility::Inherited));
        assert_ne!(world.get::<Transform>(arms[0]), Some(&Transform::IDENTITY));
    }

    /// Fails if an unmoved weapon is marked moved by the every-frame placing.
    #[test]
    fn an_unmoved_viewmodel_is_not_marked_moved() {
        let mut world = World::new();
        let (_, camera, _) = a_viewmodel_with_arms(&mut world);
        let part = world.spawn((ViewmodelPart, Transform::IDENTITY, ChildOf(camera))).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(place_the_viewmodel);

        schedule.run(&mut world);
        let first = when_placed(&world, &[part]);
        schedule.run(&mut world);
        assert_eq!(when_placed(&world, &[part]), first, "an unchanged weapon was marked moved");
    }

    /// A fixed view-space offset drifts toward the middle as the view widens,
    /// showing the weapon's cut end. Placement must be a fraction of the frustum.
    #[test]
    fn a_viewmodel_stays_where_it_was_put_however_the_view_changes() {
        let spec = ViewmodelSpec::default();

        let screen_place = |fov: f32, aspect: f32| {
            let placed = spec.transform(fov, aspect);
            let half_height = spec.depth * (fov / 2.0).tan();
            Vec2::new(
                placed.translation.x / (half_height * aspect),
                placed.translation.y / half_height,
            )
        };

        let reference = screen_place(VIEWMODEL_FOV, 16.0 / 9.0);
        for (fov, aspect) in [
            (VIEWMODEL_FOV, 4.0 / 3.0),
            (VIEWMODEL_FOV, 21.0 / 9.0),
            (110.0_f32.to_radians(), 16.0 / 9.0),
            (60.0_f32.to_radians(), 1.0),
        ] {
            let at = screen_place(fov, aspect);
            assert!(
                at.abs_diff_eq(reference, 1e-5),
                "at {:.0}° and {aspect:.2}:1 the weapon sits at {at} rather than {reference}",
                fov.to_degrees(),
            );
        }
    }
}


