//! The body standing behind the prop, for scale.
//!
//! It holds the prop through [`crate::prop::hold`], the same code the game
//! uses.
//!
//! The prop stays at its own origin, where its feature gizmos are drawn; the
//! body is placed by inverting where the hold says the weapon would be, so its
//! feet end up well below the grid.
//!
//! A rig with a [`Pose`] and no `SkeletonAnimator`: the pose is written here
//! and nothing else may touch it.

use bevy::prelude::*;

use crate::common::class::Class;
use crate::common::skeleton::ik::Reach;
use crate::common::skeleton::{Pose, Skeleton};
use crate::game::body_mesh::BodyTint;
use crate::prop::camera::ViewmodelPreview;
use crate::prop::document::PropEditor;
use crate::common::skeleton::play::{apply_stack, grip_offsets, ClipStack, Frames};
use crate::prop::archetype::{hat_transform, Archetype};
use crate::prop::hold::{carry_frame, grip_hands, weapon_transform, HoldSpec};

/// Which class is standing there, if any. View state, not part of the document.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScaleFigure(pub Option<Class>);

#[derive(Component)]
pub struct ScaleFigureMarker;

/// Whether each hand made it onto the weapon, trigger hand first. Read where
/// the handles are drawn, so an unreachable grip shows on screen.
#[derive(Component, Clone, Copy, Debug)]
pub struct FigureReach(pub [Reach; 2]);

/// What the reference figure is performing. A resource because the figure is
/// respawned when the class changes. Absent outside the animation editor.
#[derive(Resource, Default)]
pub struct FigurePerformance(pub ClipStack);

/// Which body state the figure's performance is the clip of, and the inputs it
/// is at — so the corrections the game makes after a body clip are made here
/// too. `None` for a weapon clip, or for nothing playing.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct FigureCorrections(
    pub Option<(crate::common::skeleton::state::AnimationState, crate::common::skeleton::state::PoseInputs)>,
);

/// What the animator would pose beneath the figure's performance, how far the body has turned,
/// and whether the top layer hides the weapon. The performance plays over it as in a match,
/// with `stand_where_claimed` first.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct FigureBeneath {
    pub state: Option<(
        crate::common::skeleton::state::AnimationState,
        crate::common::skeleton::state::PoseInputs,
    )>,
    /// Radians about the feet.
    pub yaw: f32,
    pub hides_weapon: bool,
}

/// What `stand_where_claimed` stands a claimed region in.
fn still_of(state: crate::common::skeleton::state::AnimationState) -> crate::common::skeleton::state::AnimationState {
    use crate::common::skeleton::state::{AnimationState, BodyRequests};
    AnimationState::from_requests(&BodyRequests {
        crouching: state.ducks(),
        airborne: matches!(state, AnimationState::Airborne | AnimationState::CrouchAirborne),
        ..default()
    })
}

/// Where the prop is being held, once a performance has moved it.
///
/// In the animation editor the weapon moves and the body stands still: through
/// the modeling surface's inversion, a clip that lowers the weapon would tip
/// the body over instead.
#[derive(Resource, Debug, Clone, Copy)]
pub struct FigureWeapon(pub Transform);

impl Default for FigureWeapon {
    fn default() -> Self {
        FigureWeapon(Transform::IDENTITY)
    }
}

/// How the animation editor stages the figure. Outside that mode it reads as
/// its default (see [`stage_in_force`]).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FigureStage {
    pub holding: bool,
    pub anchor: Anchor,
}

impl Default for FigureStage {
    fn default() -> Self {
        FigureStage { holding: true, anchor: Anchor::Weapon }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Anchor {
    /// The grip sits at the origin, as on the modeling surface. A body clip's
    /// bob then shows up as the feet bobbing.
    #[default]
    Weapon,
    /// The feet stand at the origin and the weapon is placed off the animated
    /// chest, as in a match.
    Floor,
}

impl Anchor {
    pub const ALL: [Anchor; 2] = [Anchor::Weapon, Anchor::Floor];

    pub fn name_key(self) -> &'static str {
        match self {
            Anchor::Weapon => "anim.anchor.weapon",
            Anchor::Floor => "anim.anchor.floor",
        }
    }
}

pub fn stage_in_force(
    stage: Option<&FigureStage>,
    mode: Option<&State<crate::common::app_mode::AppMode>>,
) -> FigureStage {
    let animating = mode.is_some_and(|mode| *mode.get() == crate::common::app_mode::AppMode::Animation);
    match (animating, stage) {
        (true, Some(stage)) => *stage,
        _ => FigureStage::default(),
    }
}

/// Meters to the side of a placed prop the figure stands, clear of a crate.
const PLACED_PROP_CLEARANCE: f32 = 1.0;

/// Not a team color: the figure has no side.
const FIGURE_TINT: Color = Color::srgb(0.34, 0.40, 0.36);

/// Keyed on the choice or the builds changing: re-inserting a `Skeleton`
/// reads as changed and rebuilds the body's meshes.
pub fn refresh_the_figure(
    mut commands: Commands,
    choice: Res<ScaleFigure>,
    builds: Res<crate::common::class::ClassBuilds>,
    rig: Option<Res<FigureRig>>,
    existing: Query<Entity, With<ScaleFigureMarker>>,
    mut last: Local<Option<(ScaleFigure, Option<crate::common::skeleton::rig::Build>)>>,
) {
    let instead = rig.as_deref().and_then(|rig| rig.0.as_ref());
    let seen = (*choice, instead.map(|rig| rig.build().clone()));
    if last.as_ref() == Some(&seen) && !existing.is_empty() && !builds.is_changed() {
        return;
    }
    *last = Some(seen);

    for entity in &existing {
        commands.entity(entity).despawn();
    }

    let Some(class) = choice.0 else { return };

    commands.spawn((
        ScaleFigureMarker,
        crate::prop::view::PropScene,
        // Both written by `pose_the_figure`.
        Transform::IDENTITY,
        Pose::rest(),
        Visibility::Inherited,
        BodyTint(FIGURE_TINT),
        Name::new("Scale figure"),
        FigureReach([Reach::Impossible; 2]),
        instead.cloned().unwrap_or_else(|| builds.rig_for(class)),
    ));
}

/// Where the strip's clip aims each effector and look-at track this frame, by track index, in the
/// figure's own frame so the drawing follows it.
#[derive(Resource, Default)]
pub struct FigureTargets(pub Vec<(usize, Vec3)>);

/// What the editors read off the figure as it is posed this frame.
#[derive(Resource, Default)]
pub struct FigureReadings {
    /// The animation editor's handles for the strip's clip, in the figure's own frame, as
    /// [`FigureTargets`] is.
    pub handles: Vec<crate::common::skeleton::play::TrackHandle>,
    /// Where the hold puts the weapon before any clip moves it, in world space: what a first-person
    /// eye is framed from. `None` while the figure carries nothing.
    pub weapon_at_rest: Option<Transform>,
    /// The playing clips' moves of each grip, as the viewmodel's arms are solved with.
    pub grips: crate::common::skeleton::play::Grips,
    /// What the strip's clip was measured against this frame, so its keys can be carried into
    /// another frame without moving.
    pub frames: Option<FrameReading>,
}

/// The frames a clip's tracks are read in, in world space, and the pose beneath the clip.
#[derive(Clone, Debug)]
pub struct FrameReading {
    pub body: Transform,
    pub carry: Transform,
    pub weapon: Option<Transform>,
    /// The floor's height.
    pub ground: f32,
    pub before: Pose,
    /// Each hand's grip on the weapon, in the weapon's frame, trigger hand first.
    pub grips: [Transform; 2],
}

/// A rig the figure stands up as instead of its class's: in the animation editor, the rig whose
/// clip is being edited.
#[derive(Resource, Default)]
pub struct FigureRig(pub Option<Skeleton>);

pub fn pose_the_figure(
    editor: Res<PropEditor>,
    choice: Res<ScaleFigure>,
    preview: Res<ViewmodelPreview>,
    performance: Option<Res<FigurePerformance>>,
    clips: Option<Res<Assets<crate::common::skeleton::clip::Clip>>>,
    mut held: Option<ResMut<FigureWeapon>>,
    stage: Option<Res<FigureStage>>,
    corrections: Option<Res<FigureCorrections>>,
    beneath: Option<Res<FigureBeneath>>,
    library: Option<Res<crate::common::skeleton::state::ClipLibrary>>,
    mut targets: Option<ResMut<FigureTargets>>,
    mut readings: Option<ResMut<FigureReadings>>,
    mode: Option<Res<State<crate::common::app_mode::AppMode>>>,
    mut figures: Query<
        (&Skeleton, &mut Pose, &mut Transform, &mut FigureReach, &mut Visibility),
        With<ScaleFigureMarker>,
    >,
    mut hold_for: Local<Option<(u64, ScaleFigure, HoldSpec)>>,
) {
    if hold_for.as_ref().is_none_or(|(generation, class, _)| (*generation, *class) != (editor.generation(), *choice)) {
        *hold_for = Some((editor.generation(), *choice, editor.doc().hold.for_class(choice.0)));
    }
    let Some((_, _, hold)) = hold_for.as_ref() else { return };
    let stage = stage_in_force(stage.as_deref(), mode.as_deref());
    let beneath = beneath.as_deref().copied().unwrap_or_default();
    let holding = stage.holding && !beneath.hides_weapon;
    if let Some(readings) = readings.as_deref_mut() {
        readings.weapon_at_rest = None;
        readings.frames = None;
        readings.handles.clear();
        readings.grips = Default::default();
    }
    for (skeleton, mut pose, mut transform, mut reach, mut visibility) in &mut figures {
        // Hidden during the viewmodel preview: the eye is inside this head.
        let wanted = match preview.on {
            true => Visibility::Hidden,
            false => Visibility::Inherited,
        };
        if *visibility != wanted {
            *visibility = wanted;
        }

        // A hat stays at the origin and the figure stands under it. Inverted
        // with the hat's scale, so a larger hat shows as a smaller figure.
        if editor.doc().archetype == Archetype::Hat {
            let fit = editor.doc().hat.for_class(choice.0);
            let Some(hat) = hat_transform(skeleton, &Pose::rest(), &Transform::IDENTITY, &fit)
            else {
                continue;
            };
            place(&mut pose, &mut transform, Pose::rest(), Transform::from_matrix(hat.to_matrix().inverse()));
            continue;
        }

        // A character is modeled round a body standing at its origin.
        if editor.doc().archetype == Archetype::Character {
            place(&mut pose, &mut transform, Pose::rest(), Transform::IDENTITY);
            continue;
        }

        // A placed prop stands on the floor at its origin, so the figure stands
        // on the same floor beside it.
        if editor.doc().archetype.is_placed() {
            place(&mut pose, &mut transform, Pose::rest(), Transform::from_translation(Vec3::X * PLACED_PROP_CLEARANCE));
            continue;
        }

        let mut standing = Pose::rest();

        let Some(local) =
            weapon_transform(skeleton, &standing, &Transform::IDENTITY, &hold, Quat::IDENTITY)
        else {
            continue;
        };
        // Placed from the hold before any clip runs; placed from the animated
        // weapon, the inversion tips the body over.
        let rotation = local.rotation.inverse();
        let root = match stage.anchor {
            Anchor::Weapon => Transform::from_translation(rotation * -local.translation)
                .with_rotation(rotation),
            Anchor::Floor => Transform::IDENTITY,
        };
        // The weapon's facing comes from the aim, not the root.
        let aim = Quat::from_rotation_y(beneath.yaw);
        let root = Transform::from_rotation(aim) * root;

        if let Some((state, inputs)) = beneath.state {
            let library = library.as_deref();
            standing = crate::common::skeleton::ik::ducked_pose(skeleton, state, &inputs, &root, library, None);
            if let Some(performance) = performance.as_deref() {
                crate::game::skeleton::stand_where_claimed(skeleton, &mut standing, &performance.0, || {
                    crate::common::skeleton::ik::finish_pose(skeleton, still_of(state), &inputs, &root, library)
                });
            }
        }

        let mut placed = Transform::from_rotation(aim)
            * match stage.anchor {
                Anchor::Weapon => Transform::IDENTITY,
                Anchor::Floor => local,
            };
        let at_rest = placed;
        if let Some(readings) = readings.as_deref_mut() {
            readings.weapon_at_rest = holding.then_some(at_rest);
        }
        if let (Some(performance), Some(clips)) = (performance.as_deref(), clips.as_deref()) {
            let ground = move |_: Vec3| root.translation.y;
            let frames = Frames {
                body: root,
                carry: carry_frame(skeleton, &standing, &root, aim)
                    .unwrap_or(root),
                weapon: holding.then_some(placed),
                eye: None,
                ground: &ground,
                // Same answer `ik::animation_pose` gives in a match.
                footfalls: corrections.as_deref().and_then(|c| c.0).or(beneath.state).and_then(|(state, inputs)| {
                    state
                        .stance(&inputs)
                        .and_then(|stance| crate::common::skeleton::gait::footfalls(inputs.stride, stance, skeleton.anatomy()))
                }),
            };
            if let Some(readings) = readings.as_deref_mut() {
                readings.frames = Some(FrameReading {
                    body: frames.body,
                    carry: frames.carry,
                    weapon: frames.weapon,
                    ground: root.translation.y,
                    before: standing.clone(),
                    grips: [hold.grip_frame(), hold.loose_support_frame()],
                });
            }
            let weapon = holding.then_some(&mut placed);
            let before = standing.clone();
            apply_stack(&performance.0, clips, skeleton, &mut standing, &frames, weapon);
            let found = performance.0 .0.last().and_then(|playing| Some((playing, clips.get(&playing.clip)?)));
            let into_the_figure = root.to_matrix().inverse();
            if let Some(readings) = readings.as_deref_mut() {
                let weapon = holding.then_some(placed);
                let turn_back = root.rotation.inverse();
                readings.handles = found.map_or_else(Vec::new, |(playing, clip)| {
                    crate::common::skeleton::play::track_handles(clip, playing.time, skeleton, &before, &standing, &frames, weapon)
                        .into_iter()
                        .map(|mut handle| {
                            use crate::common::skeleton::play::HandleKind;
                            handle.at = into_the_figure.transform_point3(handle.at);
                            handle.short_of = handle.short_of.map(|tip| into_the_figure.transform_point3(tip));
                            if let Some(pole) = &mut handle.pole {
                                pole.from = into_the_figure.transform_point3(pole.from);
                                pole.set = turn_back * pole.set;
                                pole.bends = pole.bends.map(|bends| turn_back * bends);
                            }
                            match &mut handle.kind {
                                HandleKind::Move { frame, .. } | HandleKind::Turn { frame, .. } => *frame = turn_back * *frame,
                            }
                            handle
                        })
                        .collect()
                });
            }
            // The strip's clip is the last pushed; its targets read off the pose beneath it.
            if let Some(targets) = targets.as_deref_mut() {
                targets.0 = found.map_or_else(Vec::new, |(playing, clip)| {
                    crate::common::skeleton::play::track_targets(clip, playing.time, skeleton, &before, &frames)
                        .into_iter()
                        .map(|(track, at)| (track, into_the_figure.transform_point3(at)))
                        .collect()
                });
            }
        }
        // The game's body-clip corrections, before the weapon is placed from
        // the pose they leave.
        if let Some((state, inputs)) = corrections.as_deref().and_then(|c| c.0) {
            crate::common::skeleton::ik::correct_for_state(
                skeleton,
                &mut standing,
                state,
                &inputs,
                &root,
            );
        }

        // On the floor the weapon follows the animated chest, as in the game,
        // with the weapon clip's change from rest carried on top.
        if stage.anchor == Anchor::Floor && holding {
            if let Some(animated) =
                weapon_transform(skeleton, &standing, &root, &hold, aim)
            {
                let moved = placed.compute_affine() * at_rest.compute_affine().inverse();
                placed = Transform::from_matrix(Mat4::from(moved * animated.compute_affine()));
            }
        }

        if let Some(held) = held.as_deref_mut() {
            if held.0 != placed {
                held.0 = placed;
            }
        }

        if holding {
            let grips = match (performance.as_deref(), clips.as_deref()) {
                (Some(performance), Some(clips)) => grip_offsets(&performance.0, clips, skeleton),
                _ => Default::default(),
            };
            if let Some(readings) = readings.as_deref_mut() {
                readings.grips = grips;
            }
            let reached = grip_hands(skeleton, &mut standing, &root, hold, &placed, [true; 2], grips);
            if reach.0 != reached {
                reach.0 = reached;
            }
        }

        place(&mut pose, &mut transform, standing, root);
    }
}

/// Written only when they differ: a written pose re-places every one of the figure's meshes, and
/// an idle figure is posed the same way every frame.
fn place(pose: &mut Mut<Pose>, transform: &mut Mut<Transform>, standing: Pose, root: Transform) {
    if !same_pose(pose, &standing) {
        **pose = standing;
    }
    if **transform != root {
        **transform = root;
    }
}

/// By what a pose answers rather than how it stores it: a joint left out and one set to its rest
/// rotation read alike.
fn same_pose(a: &Pose, b: &Pose) -> bool {
    a.root_offset == b.root_offset
        && a.posed_joints().all(|(name, rotation)| b.joint(name) == rotation)
        && b.posed_joints().all(|(name, rotation)| a.joint(name) == rotation)
}

pub fn clear_the_figure(
    mut commands: Commands,
    existing: Query<Entity, With<ScaleFigureMarker>>,
    mut last: Local<Option<ScaleFigure>>,
) {
    for entity in &existing {
        commands.entity(entity).despawn();
    }
    *last = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::humanoid;
    use crate::common::skeleton::rig::bone;
    use crate::prop::hold::{grip_with, HoldSpec};

    fn staged(stage: FigureStage, mode: crate::common::app_mode::AppMode) -> (World, Entity) {
        staged_beneath(stage, mode, FigureBeneath::default())
    }

    fn staged_beneath(
        stage: FigureStage,
        mode: crate::common::app_mode::AppMode,
        beneath: FigureBeneath,
    ) -> (World, Entity) {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.insert_resource(beneath);
        world.insert_resource(PropEditor::default());
        world.insert_resource(ScaleFigure(Some(Class::Mercenary)));
        world.insert_resource(ViewmodelPreview::default());
        world.insert_resource(FigureWeapon::default());
        world.insert_resource(stage);
        world.insert_resource(State::new(mode));
        world.init_resource::<Assets<crate::common::skeleton::clip::Clip>>();
        let figure = world
            .spawn((
                ScaleFigureMarker,
                Transform::IDENTITY,
                Pose::rest(),
                Visibility::Inherited,
                FigureReach([Reach::Impossible; 2]),
                humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Mercenary)),
            ))
            .id();
        world.run_system_once(pose_the_figure).unwrap();
        (world, figure)
    }

    #[test]
    fn a_floor_anchored_figure_stands_on_the_origin() {
        use crate::common::app_mode::AppMode;
        let (world, figure) = staged(
            FigureStage { holding: true, anchor: Anchor::Floor },
            AppMode::Animation,
        );
        assert_eq!(*world.get::<Transform>(figure).unwrap(), Transform::IDENTITY);
        let weapon = world.resource::<FigureWeapon>().0;
        assert!(weapon.translation.y > 0.9, "the weapon is at {}", weapon.translation);
    }

    #[test]
    fn empty_hands_are_not_put_on_a_grip() {
        use crate::common::app_mode::AppMode;
        let (world, figure) = staged(
            FigureStage { holding: false, anchor: Anchor::Weapon },
            AppMode::Animation,
        );
        assert!(hand_to_grip(&world, figure) > 0.05, "an empty hand went to the grip");
    }

    fn hand_to_grip(world: &World, figure: Entity) -> f32 {
        let skeleton = world.get::<Skeleton>(figure).unwrap();
        let pose = world.get::<Pose>(figure).unwrap();
        let root = world.get::<Transform>(figure).unwrap();
        let index = skeleton.index_of(bone::HAND_R).expect("bone is in the rig");
        let hand = skeleton.posed_bones(pose, root)[index].head;
        (hand - HoldSpec::default().grip()).length()
    }

    /// Fails if a turned figure's weapon does not turn with it under either anchor.
    #[test]
    fn a_turned_figure_turns_its_weapon_with_it() {
        use crate::common::app_mode::AppMode;
        let turn = Quat::from_rotation_y(0.7);
        for anchor in Anchor::ALL {
            let stage = FigureStage { holding: true, anchor };
            let ahead = staged(stage, AppMode::Animation).0.resource::<FigureWeapon>().0;
            let turned = staged_beneath(stage, AppMode::Animation, FigureBeneath { yaw: 0.7, ..default() })
                .0
                .resource::<FigureWeapon>()
                .0;
            assert!(turned.rotation.angle_between(turn * ahead.rotation) < 1e-3, "{anchor:?}: the weapon did not turn");
            assert!((turned.translation - turn * ahead.translation).length() < 1e-3, "{anchor:?}: the weapon was left behind");
        }
    }

    #[test]
    fn the_prop_editor_always_stands_holding_at_the_origin() {
        use crate::common::app_mode::AppMode;
        let (world, figure) = staged(
            FigureStage { holding: false, anchor: Anchor::Floor },
            AppMode::Prop,
        );
        assert_ne!(*world.get::<Transform>(figure).unwrap(), Transform::IDENTITY);
        assert!(hand_to_grip(&world, figure) < 0.02, "the hands were not solved");
    }

    /// Fails if a body clip is previewed without the game's corrections: the
    /// idle's settle then lifts the feet off the floor.
    #[test]
    fn a_previewed_idle_keeps_its_feet_on_the_floor() {
        use crate::common::app_mode::AppMode;
        use crate::common::skeleton::play::{Layer, Playing};
        use crate::common::skeleton::state::{AnimationState, PoseInputs};
        use bevy::ecs::system::RunSystemOnce;

        let text = std::fs::read_to_string("assets/default/animations/idle.gpa")
            .expect("the default pack ships an idle");
        let clip: crate::common::skeleton::clip::Clip = toml::from_str(&text).unwrap();
        // The deepest point of the settle.
        let time = 2.0;

        let foot_height = |corrected: bool| {
            let (mut world, figure) = staged(
                FigureStage { holding: false, anchor: Anchor::Floor },
                AppMode::Animation,
            );
            let clip = world
                .resource_mut::<Assets<crate::common::skeleton::clip::Clip>>()
                .add(clip.clone());
            world.insert_resource(FigurePerformance(ClipStack(vec![Playing::new(Layer::Locomotion, clip, time)])));
            world.insert_resource(FigureCorrections(corrected.then_some((
                AnimationState::Idle,
                PoseInputs { seconds: time, ..Default::default() },
            ))));
            world.run_system_once(pose_the_figure).unwrap();
            let skeleton = world.get::<Skeleton>(figure).unwrap();
            let pose = world.get::<Pose>(figure).unwrap();
            let root = world.get::<Transform>(figure).unwrap();
            let index = skeleton.index_of(bone::FOOT_L).expect("bone is in the rig");
            skeleton.posed_bones(pose, root)[index].head.y
        };

        let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Mercenary));
        let index = skeleton.index_of(bone::FOOT_L).unwrap();
        let resting = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY)[index].head.y;

        assert!(
            (foot_height(false) - resting).abs() > 0.01,
            "the uncorrected clip no longer moves the feet — this test has lost its point",
        );
        assert!(
            (foot_height(true) - resting).abs() < 0.005,
            "a planted foot left the floor: {} against {resting}",
            foot_height(true),
        );
    }

    /// Fails if any class's hand misses the grip at the prop's origin, through
    /// the two calls `pose_the_figure` makes.
    #[test]
    fn every_class_stands_holding_the_prop_where_it_is() {
        let hold = HoldSpec::default();
        for class in [
            Class::Scout, Class::Soldier, Class::Pyro, Class::Demoman,
            Class::Heavy, Class::Engineer, Class::Medic, Class::Sniper,
            Class::Spy, Class::Civilian, Class::Mercenary,
        ] {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(class));
            let mut pose = Pose::rest();

            let local = weapon_transform(
                &skeleton, &pose, &Transform::IDENTITY, &hold, Quat::IDENTITY,
            )
            .expect("a humanoid has a chest");
            let rotation = local.rotation.inverse();
            let root = Transform::from_translation(rotation * -local.translation)
                .with_rotation(rotation);

            grip_with(&skeleton, &mut pose, &root, &hold, &Transform::IDENTITY);

            let index = skeleton.index_of(bone::HAND_R).expect("bone is in the rig");
            let hand = skeleton.posed_bones(&pose, &root)[index].head;
            assert!(
                (hand - hold.grip()).length() < 0.02,
                "{class:?} stands with its hand at {hand} while the grip is at {}",
                hold.grip(),
            );

            assert!(
                root.translation.y < -0.9,
                "{class:?} stands {} below its own hand",
                -root.translation.y,
            );
        }
    }
}

