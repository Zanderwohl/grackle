//! A body jolting when it is hurt, drawn from the `DamageDealt` records every
//! machine already has. See `documentation/animation-layers.md`.
//!
//! [`Layer::Flinch`] claims nothing, so its tracks compose onto whatever won,
//! a taunt included.

use bevy::prelude::*;

use crate::common::assets::Assets as PackAssets;
use crate::common::damage::{DamageDealt, DamageSource, PlayerId};
use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::play::{ClipStack, Layer};

/// Which way a hit pushes a body, in the body's own frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Push {
    /// Away from its front: shot from in front.
    Back,
    Forward,
    /// Toward its own left (`-X`).
    Left,
    Right,
}

impl Push {
    const ALL: [Push; 4] = [Push::Back, Push::Forward, Push::Left, Push::Right];

    fn clip_name(self) -> &'static str {
        match self {
            Push::Back => "flinch_back",
            Push::Forward => "flinch_forward",
            Push::Left => "flinch_left",
            Push::Right => "flinch_right",
        }
    }

    /// `travel` in the body's frame, `-Z` forward. No direction at all is a
    /// hit from in front.
    pub fn of(travel: Vec3) -> Push {
        let flat = Vec2::new(travel.x, travel.z);
        if flat.length_squared() < 1e-8 {
            return Push::Back;
        }
        match flat.x.abs() > flat.y.abs() {
            true if flat.x > 0.0 => Push::Right,
            true => Push::Left,
            false if flat.y > 0.0 => Push::Back,
            false => Push::Forward,
        }
    }
}

/// A missing clip is a direction with no flinch. A rig file's own clips, under its folder of
/// `animations/`, come before the shared ones, which name the humanoid's bones.
#[derive(Resource, Default)]
pub struct FlinchClips {
    shared: [Option<Handle<Clip>>; 4],
    rigs: std::collections::HashMap<String, [Option<Handle<Clip>>; 4]>,
}

impl FlinchClips {
    #[cfg(test)]
    fn shared(shared: [Option<Handle<Clip>>; 4]) -> Self {
        Self { shared, rigs: default() }
    }

    /// The rig's own flinch, else the one of the rig it borrows clips from, else the shared one.
    fn of(&self, rigs: crate::common::skeleton::rig::ClipRigs, push: Push) -> Option<&Handle<Clip>> {
        let index = Push::ALL.iter().position(|each| *each == push).unwrap_or(0);
        rigs.iter().find_map(|rig| self.rigs.get(rig).and_then(|own| own[index].as_ref())).or(self.shared[index].as_ref())
    }
}

pub struct FlinchPlugin;

impl Plugin for FlinchPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FlinchClips>()
            .init_resource::<crate::common::clip_file::NamedClips>()
            .add_systems(Startup, load_flinch_clips)
            // A client is sent the server's builds, and with them perhaps rigs it had not read.
            .add_systems(
                Update,
                load_flinch_clips.run_if(resource_exists_and_changed::<crate::common::class::ClassBuilds>),
            )
            .add_systems(
                Update,
                (start_flinches, end_flinches)
                    .chain()
                    .before(crate::game::held::fade_the_layers)
                    .run_if(crate::common::app_mode::simulating),
            );
    }
}

fn load_flinch_clips(
    packs: Res<PackAssets>,
    builds: Option<Res<crate::common::class::ClassBuilds>>,
    mut clips: ResMut<Assets<Clip>>,
    mut named: ResMut<crate::common::clip_file::NamedClips>,
    mut loaded: ResMut<FlinchClips>,
) {
    loaded.shared = Push::ALL.map(|push| named.load(&packs, &mut clips, push.clip_name()));
    for rig in builds.iter().flat_map(|builds| builds.clip_rigs()) {
        let own = Push::ALL.map(|push| named.load(&packs, &mut clips, &format!("{rig}/{}", push.clip_name())));
        loaded.rigs.insert(rig.clone(), own);
    }
}

pub fn is_a_flinch_clip(name: &str) -> bool {
    Push::ALL.iter().any(|push| push.clip_name() == name)
}

/// A hit this big flinches fully; anything bigger flinches no more.
const FULL_FLINCH_DAMAGE: f32 = 60.0;
/// The least a hit flinches, so an afterburn tick still shows.
const SLIGHTEST_FLINCH: f32 = 0.2;

fn strength_of(amount: u32) -> f32 {
    (amount as f32 / FULL_FLINCH_DAMAGE).clamp(SLIGHTEST_FLINCH, 1.0)
}

fn is_a_flinch(layer: Layer) -> bool {
    layer == Layer::Flinch
}

/// Pushed away from the attacker's body where there is one, otherwise from
/// where the hit landed (your own rocket, the map, an attacker already dead).
/// A hit mid-flinch keeps what is left of the one it interrupts if that is
/// stronger, so a pistol shot does not shrink a rocket's jolt.
fn start_flinches(
    mut hits: MessageReader<DamageDealt>,
    clips: Res<FlinchClips>,
    assets: Res<Assets<Clip>>,
    attackers: Query<(Entity, &PlayerId, &GlobalTransform)>,
    mut bodies: Query<(&GlobalTransform, &mut ClipStack, Option<&crate::common::skeleton::Skeleton>)>,
) {
    for hit in hits.read() {
        let Ok((placed, mut stack, skeleton)) = bodies.get_mut(hit.target) else { continue };
        let at = placed.translation();
        let from = match hit.source {
            DamageSource::Player(id) => attackers
                .iter()
                .find(|(entity, attacker, _)| **attacker == id && *entity != hit.target)
                .map(|(_, _, attacker)| attacker.translation()),
            DamageSource::World => None,
        }
        .unwrap_or(hit.point);
        let travel = placed.rotation().inverse() * (at - from);

        let rig = skeleton.map_or(crate::common::skeleton::rig::ClipRigs::HUMANOID, |skeleton| skeleton.clip_rigs());
        let Some(clip) = clips.of(rig, Push::of(travel)) else { continue };
        let left = stack
            .0
            .iter()
            .filter(|playing| is_a_flinch(playing.layer) && !playing.leaving)
            .map(|playing| {
                let length = assets.get(&playing.clip).map_or(0.0, |clip| clip.length);
                let through = if length > 0.0 { (playing.time / length).min(1.0) } else { 1.0 };
                playing.strength * (1.0 - through)
            })
            .fold(0.0, f32::max);
        if let Some(playing) = stack.keep(is_a_flinch, Some((Layer::Flinch, clip))) {
            playing.time = 0.0;
            playing.strength = strength_of(hit.amount).max(left);
        }
    }
}

fn end_flinches(time: Res<Time>, clips: Res<Assets<Clip>>, mut stacks: Query<&mut ClipStack>) {
    for mut stack in &mut stacks {
        if !stack.has_staying(is_a_flinch) {
            continue;
        }
        let mut over = false;
        for playing in stack.0.iter_mut().filter(|playing| is_a_flinch(playing.layer) && !playing.leaving) {
            playing.time += time.delta_secs();
            over |= clips.get(&playing.clip).is_none_or(|clip| playing.time > clip.length);
        }
        if over {
            stack.keep(is_a_flinch, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::common::skeleton::play::{apply, Frames};
    use crate::common::skeleton::rig::bone;
    use crate::common::skeleton::{humanoid, Pose};

    /// A hit's direction of travel, in the body's frame, picks the push.
    #[test]
    fn a_hit_pushes_the_way_it_traveled() {
        assert_eq!(Push::of(Vec3::Z), Push::Back, "shot from in front");
        assert_eq!(Push::of(Vec3::NEG_Z), Push::Forward, "shot from behind");
        assert_eq!(Push::of(Vec3::X), Push::Right);
        assert_eq!(Push::of(Vec3::NEG_X), Push::Left);
        assert_eq!(Push::of(Vec3::Y * 3.0), Push::Back, "no direction is taken as from in front");
    }

    /// Each shipped flinch moves the head the way its name says, and lets go
    /// by the end. A roll's sign is easy to get backwards.
    #[test]
    fn every_flinch_moves_the_head_the_way_it_is_named() {
        let rig = humanoid(crate::common::class::ClassBuilds::shipped().of(crate::common::class::Class::Soldier));
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let head = |pose: &Pose| {
            rig.posed_bones(pose, &Transform::IDENTITY)[rig.index_of(bone::HEAD).unwrap()].tail
        };
        let rest = head(&Pose::rest());
        let packs = [std::path::PathBuf::from("assets/default")];

        for (push, wanted) in [
            (Push::Back, Vec3::Z),
            (Push::Forward, Vec3::NEG_Z),
            (Push::Left, Vec3::NEG_X),
            (Push::Right, Vec3::X),
        ] {
            let clip = crate::common::clip_file::load_named_clip(&Default::default(), &packs, push.clip_name())
                .unwrap_or_else(|| panic!("no {}", push.clip_name()));
            let at = |time| {
                let mut pose = Pose::rest();
                apply(&clip, time, &rig, &mut pose, &frames, None);
                head(&pose)
            };
            let moved = (at(0.06) - rest).with_y(0.0);
            assert!(moved.dot(wanted) > 0.05, "{push:?} moved the head {moved}");
            assert!((at(clip.length) - rest).length() < 1e-4, "{push:?} did not let go");
        }
    }

    /// Breaks if a raptor flinch moves its head the wrong way, or does not let go by its end.
    #[test]
    fn every_raptor_flinch_moves_the_head_the_way_it_is_named() {
        let rig = crate::common::class::ClassBuilds::shipped().rig_for(crate::common::class::Class::Raptor);
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        let head = |pose: &Pose| rig.posed_bones(pose, &Transform::IDENTITY)[rig.index_of("head").unwrap()].tail;
        let rest = head(&Pose::rest());
        let packs = [std::path::PathBuf::from("assets/default")];
        for (push, wanted) in [
            (Push::Back, Vec3::Z),
            (Push::Forward, Vec3::NEG_Z),
            (Push::Left, Vec3::NEG_X),
            (Push::Right, Vec3::X),
        ] {
            let name = format!("raptor/{}", push.clip_name());
            let clip = crate::common::clip_file::load_named_clip(&Default::default(), &packs, &name)
                .unwrap_or_else(|| panic!("no {name}"));
            let at = |time| {
                let mut pose = Pose::rest();
                apply(&clip, time, &rig, &mut pose, &frames, None);
                head(&pose)
            };
            let moved = (at(0.08) - rest).with_y(0.0);
            assert!(moved.dot(wanted) > 0.03, "{push:?} moved the head {moved}");
            assert!((at(clip.length) - rest).length() < 1e-4, "{push:?} did not let go");
        }
    }

    /// A second hit restarts the flinch; it ends with its clip.
    #[test]
    fn a_hit_starts_a_flinch_and_it_runs_out() {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<Messages<DamageDealt>>();
        let mut assets = Assets::<Clip>::default();
        let clip = assets.add(Clip { length: 0.4, ..default() });
        world.insert_resource(assets);
        world.insert_resource(FlinchClips::shared([Some(clip.clone()), Some(clip.clone()), Some(clip.clone()), Some(clip)]));
        let body = world.spawn((GlobalTransform::IDENTITY, ClipStack::default())).id();
        let hit = |world: &mut World| {
            world.write_message(DamageDealt {
                target: body,
                source: DamageSource::World,
                amount: 10,
                remaining: 90,
                point: Vec3::new(0.0, 1.0, -1.0),
                from: None,
                cause: Default::default(),
            });
            world.run_system_once(start_flinches).unwrap();
        };
        let flinch = |world: &World| {
            world.get::<ClipStack>(body).unwrap().0.iter().find(|playing| playing.layer == Layer::Flinch).cloned()
        };
        let pass = |world: &mut World, seconds: f32| {
            world.resource_mut::<Time>().advance_by(std::time::Duration::from_secs_f32(seconds));
            world.run_system_once(end_flinches).unwrap();
        };

        hit(&mut world);
        assert!(flinch(&world).is_some_and(|playing| !playing.leaving), "the hit started no flinch");
        pass(&mut world, 0.3);
        hit(&mut world);
        assert_eq!(flinch(&world).unwrap().time, 0.0, "a second hit did not start it again");
        pass(&mut world, 0.5);
        assert!(flinch(&world).unwrap().leaving, "the flinch outlived its clip");
    }

    /// A small hit straight after a big one keeps most of the big one's jolt.
    #[test]
    fn a_flinch_is_as_strong_as_the_hit() {
        let mut world = World::new();
        world.init_resource::<Messages<DamageDealt>>();
        let mut assets = Assets::<Clip>::default();
        let clip = assets.add(Clip { length: 0.4, ..default() });
        world.insert_resource(assets);
        world.insert_resource(FlinchClips::shared([Some(clip.clone()), Some(clip.clone()), Some(clip.clone()), Some(clip)]));
        let body = world.spawn((GlobalTransform::IDENTITY, ClipStack::default())).id();
        let hit = |world: &mut World, amount: u32| {
            world.write_message(DamageDealt {
                target: body,
                source: DamageSource::World,
                amount,
                remaining: 50,
                point: Vec3::new(0.0, 1.0, -1.0),
                from: None,
                cause: Default::default(),
            });
            world.run_system_once(start_flinches).unwrap();
            // A fresh reader per run would read every earlier hit again.
            world.resource_mut::<Messages<DamageDealt>>().clear();
            world.get::<ClipStack>(body).unwrap().0.iter().find(|playing| !playing.leaving).unwrap().strength
        };

        assert_eq!(hit(&mut world, 90), 1.0, "a rocket did not flinch fully");
        world.get_mut::<ClipStack>(body).unwrap().0[0].time = 0.1;
        let after = hit(&mut world, 3);
        assert!((after - 0.75).abs() < 1e-5, "a tick a quarter into a full flinch left {after}");

        world.get_mut::<ClipStack>(body).unwrap().0[0].time = 0.4;
        assert!((hit(&mut world, 30) - 0.5).abs() < 1e-5, "half the full damage is not half a flinch");
        world.get_mut::<ClipStack>(body).unwrap().0[0].time = 0.4;
        assert_eq!(hit(&mut world, 1), SLIGHTEST_FLINCH, "a scratch did not flinch at all");
    }

    /// An animation grid's body flinches too, with no `Player`.
    #[test]
    fn a_grid_body_flinches() {
        use crate::common::skeleton::SkeletonAnimator;

        let mut world = World::new();
        world.init_resource::<Messages<DamageDealt>>();
        let packs = [std::path::PathBuf::from("assets/default")];
        let mut assets = Assets::<Clip>::default();
        let back = assets.add(
            crate::common::clip_file::load_named_clip(&Default::default(), &packs, "flinch_back").unwrap(),
        );
        world.insert_resource(assets);
        world.insert_resource(FlinchClips::shared([Some(back), None, None, None]));
        let body = world
            .spawn((
                humanoid(crate::common::class::ClassBuilds::shipped().of(crate::common::class::Class::Heavy)),
                Pose::rest(),
                SkeletonAnimator::default(),
                GlobalTransform::IDENTITY,
            ))
            .id();
        assert!(world.get::<ClipStack>(body).is_some(), "an animated body came without a stack");

        world.write_message(DamageDealt {
            target: body,
            source: DamageSource::World,
            amount: 90,
            remaining: 90,
            point: Vec3::new(0.0, 1.0, -1.0),
            from: None,
            cause: Default::default(),
        });
        world.run_system_once(start_flinches).unwrap();
        world.get_mut::<ClipStack>(body).unwrap().0[0].weight = 1.0;
        world.get_mut::<ClipStack>(body).unwrap().0[0].time = 0.06;
        world.run_system_once(crate::game::held::play_the_clips).unwrap();

        let chest = world.get::<Pose>(body).unwrap().joint(bone::CHEST);
        assert!(chest.angle_between(Quat::IDENTITY) > 0.1, "the grid body did not flinch");
    }
}

