//! A weapon being reloaded, drawn from the replicated `Ammo` rather than an
//! event, so nothing new crosses the wire and a body seen mid-reload starts
//! the clip partway.
//!
//! The clip is fitted to the weapon's reload time. The body plays the prop's
//! `body_reload`, the viewmodel its `reload`, each falling back to the shared
//! `animations/reload.gpa`.

use bevy::prelude::*;

use crate::common::weapon::{Ammo, Equipped, WeaponCatalog};
use crate::game::held::{HeldModel, Performance, WeaponClip};
use crate::game::player::{LocalPlayer, Watched};
use crate::game::viewmodel::Viewmodel;

/// The reload as last seen, and whether each view owes its clip a start once
/// its kick is done.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct ReloadSeen {
    /// Seconds left last frame, to tell a start from a countdown.
    left: f32,
    /// Seconds the reload took when it started.
    whole: f32,
    // Remember which clip to stop even after the ammo count advances.
    slot: u32,
    body_waits: bool,
    view_waits: bool,
}

pub struct ReloadingPlugin;

impl Plugin for ReloadingPlugin {
    fn build(&self, app: &mut App) {
        crate::game::phases::ensure(app);
        app.add_systems(
            Update,
            perform_reloads
                .after(crate::game::recoil::start_recoil)
                .in_set(crate::game::phases::AnimationSystems::Start)
                .run_if(crate::common::app_mode::simulating),
        );
    }
}

/// A rise of more than this is a reload beginning; otherwise it only counts down.
const STARTED: f32 = 1e-4;

/// A reload that waited out a kick plays whole over the time left, but no faster
/// than this many times its pace; past that it starts partway.
const MOST_HURRIED: f32 = 2.0;

pub(crate) fn perform_reloads(
    catalog: Res<WeaponCatalog>,
    mut bodies: Query<
        (&Equipped, &Ammo, &HeldModel, &mut Performance, &mut ReloadSeen, Has<LocalPlayer>, Has<Watched>),
        Without<Viewmodel>,
    >,
    mut views: Query<&mut Performance, With<Viewmodel>>,
) {
    for (equipped, ammo, held, mut performance, mut seen, ours, watched) in &mut bodies {
        let state = equipped.held().and_then(|id| ammo.at(id));
        let left = state.map_or(0.0, |state| state.reloading);
        let mut next = *seen;
        let starts = left > seen.left + STARTED;
        if starts {
            next.slot = state.map_or(1, |state| state.clip.saturating_add(1));
            // A reload rising from nothing is its first round; the next round of one goes round
            // again from just above zero.
            next.whole = catalog.held_by(equipped).map_or(0.0, |weapon| {
                weapon.magazine.first_reload.filter(|_| seen.left <= 0.0).unwrap_or(weapon.magazine.reload)
            });
        }
        next.left = left;

        // A numbered reload uses the same prop-relative hand path in both views.
        let numbered = (next.slot > 1 && (left > 0.0 || seen.left > 0.0))
            .then(|| format!("reload_slot_{}", next.slot))
            .filter(|name| held.has_clip(name));
        let own_or_shared = |name: &str| {
            if let Some(key) = &numbered {
                WeaponClip::Prop(key.clone())
            } else if held.has_clip(name) {
                WeaponClip::Prop(name.to_string())
            } else {
                WeaponClip::Reload
            }
        };
        let reload = Reload { starts, left, whole: next.whole };
        reload.follow(&mut performance, own_or_shared("body_reload"), &mut next.body_waits);
        if ours || watched {
            let view = own_or_shared("reload");
            for mut viewmodel in &mut views {
                reload.follow(&mut viewmodel, view.clone(), &mut next.view_waits);
            }
        }

        if next != *seen {
            *seen = next;
        }
    }
}

struct Reload {
    /// It rose this frame.
    starts: bool,
    left: f32,
    whole: f32,
}

impl Reload {
    /// Plays `clip` on one view while the reload lasts. A kick, whether it came
    /// before the reload was seen or after, plays out first, and the reload's
    /// clip then plays whole over what is left of it.
    fn follow(&self, performance: &mut Performance, clip: WeaponClip, waits: &mut bool) {
        if self.left <= 0.0 || self.whole <= 0.0 {
            // Done, or cut short by a shot or a switch.
            *waits = false;
            performance.stop(&clip);
            return;
        }
        if performance.clip().is_some_and(WeaponClip::is_kick) {
            *waits = true;
            return;
        }
        if self.starts {
            *waits = false;
            performance.start_fitted(clip, 1.0 - self.left / self.whole, self.whole);
        } else if *waits {
            *waits = false;
            let over = self.left.max(self.whole / MOST_HURRIED);
            performance.start_fitted(clip, 1.0 - self.left / over, over);
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::common::class::Class;
    use crate::common::weapon::{Loadout, Magazine, Mounted, Slot, SlotChoices, Weapon, WeaponId};

    const RELOAD_SECONDS: f32 = 2.0;

    /// Our body and our viewmodel, holding a weapon that reloads in
    /// [`RELOAD_SECONDS`] and ships no clips of its own.
    fn a_reloader(world: &mut World) -> (Entity, Entity) {
        let id = WeaponId::of("test");
        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon {
            id,
            key: "test".into(),
            name_key: "weapon.names.test".into(),
            model: None,
            icon: None,
            bucket: 1,
            deploy: 0.0,
            primary: Mounted::EMPTY,
            secondary: Mounted::EMPTY,
            scoped_primary: None,
            magazine: Magazine { clip: Some(4), reserve: 8, reload: RELOAD_SECONDS, reload_one_at_a_time: false, first_reload: None },
            rev: None,
        });
        let mut loadout = Loadout::default();
        loadout.set(Slot::Primary, SlotChoices { permitted: vec![id], default: Some(id) });
        catalog.set_loadout(Class::Mercenary, loadout);
        let (equipped, ammo) = catalog.starting_equipment(Class::Mercenary, None);
        world.insert_resource(catalog);
        let body = world.spawn((LocalPlayer, equipped, ammo, HeldModel::default())).id();
        let view = world.spawn((Viewmodel::default(), Performance::default())).id();
        (body, view)
    }

    fn reloading(world: &mut World, body: Entity, left: f32) {
        world.get_mut::<Ammo>(body).unwrap().at_mut(WeaponId::of("test")).reloading = left;
        world.run_system_once(perform_reloads).unwrap();
    }

    fn playing(world: &World, entity: Entity) -> Option<WeaponClip> {
        world.get::<Performance>(entity).unwrap().clip().cloned()
    }

    /// A reload starts both views' clips; one cut short ends them.
    #[test]
    fn a_reload_plays_while_it_lasts() {
        let mut world = World::new();
        let (body, view) = a_reloader(&mut world);

        reloading(&mut world, body, RELOAD_SECONDS);
        assert_eq!(playing(&world, body), Some(WeaponClip::Reload));
        assert_eq!(playing(&world, view), Some(WeaponClip::Reload), "our viewmodel did not reload");
        assert_eq!(world.get::<Performance>(body).unwrap().time_into(1.0), Some(0.0));

        reloading(&mut world, body, 1.5);
        assert_eq!(playing(&world, body), Some(WeaponClip::Reload), "counting down restarted nothing");

        reloading(&mut world, body, 0.0);
        assert_eq!(playing(&world, body), None, "a reload cut short left its clip playing");
        assert_eq!(playing(&world, view), None);
    }

    /// Seen halfway through, the clip starts halfway through; another shell
    /// going in starts it again.
    #[test]
    fn a_reload_seen_late_starts_partway_and_a_shell_restarts_it() {
        let mut world = World::new();
        let (body, _) = a_reloader(&mut world);

        reloading(&mut world, body, RELOAD_SECONDS / 2.0);
        let at = world.get::<Performance>(body).unwrap().time_into(1.0).unwrap();
        assert!((at - 0.5).abs() < 1e-5, "joined halfway, started at {at}");

        reloading(&mut world, body, 0.1);
        reloading(&mut world, body, RELOAD_SECONDS);
        let at = world.get::<Performance>(body).unwrap().time_into(1.0).unwrap();
        assert_eq!(at, 0.0, "the next shell did not start the clip again");
    }

    /// The reload waits out the last shot's kick, then plays whole over what is left.
    #[test]
    fn a_reload_waits_for_the_last_shots_kick() {
        let mut world = World::new();
        let (body, view) = a_reloader(&mut world);
        world.get_mut::<Performance>(body).unwrap().start(WeaponClip::Recoil);
        world.get_mut::<Performance>(view).unwrap().start(WeaponClip::Recoil);

        reloading(&mut world, body, RELOAD_SECONDS);
        assert_eq!(playing(&world, body), Some(WeaponClip::Recoil), "the reload cut the kick");
        assert_eq!(playing(&world, view), Some(WeaponClip::Recoil), "the reload cut the viewmodel's kick");

        world.get_mut::<Performance>(body).unwrap().stop(&WeaponClip::Recoil);
        reloading(&mut world, body, RELOAD_SECONDS * 0.75);
        assert_eq!(playing(&world, body), Some(WeaponClip::Reload), "the reload never started");
        assert_eq!(playing(&world, view), Some(WeaponClip::Recoil), "the viewmodel's kick was cut by the body's ending");
        let body_at = world.get::<Performance>(body).unwrap();
        assert_eq!(body_at.time_into(1.0), Some(0.0), "the reload did not start from its beginning");

        world.get_mut::<Performance>(view).unwrap().stop(&WeaponClip::Recoil);
        reloading(&mut world, body, RELOAD_SECONDS * 0.7);
        assert_eq!(playing(&world, view), Some(WeaponClip::Reload), "the viewmodel's reload never started");
        assert_eq!(world.get::<Performance>(view).unwrap().time_into(1.0), Some(0.0));
    }

    /// A kick seen after the reload started takes over, and the reload comes back after it.
    #[test]
    fn a_reload_comes_back_after_a_late_kick() {
        let mut world = World::new();
        let (body, _) = a_reloader(&mut world);

        reloading(&mut world, body, RELOAD_SECONDS);
        world.get_mut::<Performance>(body).unwrap().start(WeaponClip::Recoil);
        reloading(&mut world, body, RELOAD_SECONDS * 0.9);
        assert_eq!(playing(&world, body), Some(WeaponClip::Recoil));

        world.get_mut::<Performance>(body).unwrap().stop(&WeaponClip::Recoil);
        reloading(&mut world, body, RELOAD_SECONDS * 0.8);
        assert_eq!(playing(&world, body), Some(WeaponClip::Reload), "the reload stayed lost under the kick");
    }

    /// Little left after a kick, the clip runs at most twice its pace and starts partway.
    #[test]
    fn a_reload_after_a_long_kick_is_hurried_only_so_far() {
        let mut world = World::new();
        let (body, _) = a_reloader(&mut world);
        world.get_mut::<Performance>(body).unwrap().start(WeaponClip::Recoil);
        reloading(&mut world, body, RELOAD_SECONDS);

        world.get_mut::<Performance>(body).unwrap().stop(&WeaponClip::Recoil);
        reloading(&mut world, body, RELOAD_SECONDS / 4.0);
        let at = world.get::<Performance>(body).unwrap().time_into(1.0).unwrap();
        assert!((at - 0.5).abs() < 1e-5, "started at {at}, not halfway at twice the pace");
    }

    /// A fitted clip takes the reload's length, however long it was authored.
    #[test]
    fn a_fitted_clip_runs_at_the_weapons_pace() {
        let mut performance = Performance::default();
        performance.start_fitted(WeaponClip::Reload, 0.25, 4.0);
        assert_eq!(performance.time_into(1.0), Some(0.25));
        assert_eq!(performance.time_into(3.0), Some(0.75), "the start is a fraction, not seconds");
    }

    /// The shipped reloads move the weapon and put it back by the end.
    #[test]
    fn the_shipped_reloads_move_the_weapon_and_bring_it_back() {
        use crate::common::skeleton::play::{apply, Frames};
        use crate::common::skeleton::{humanoid, Pose};

        let packs = [std::path::PathBuf::from("assets/default")];
        let shared = crate::common::clip_file::load_named_clip(&Default::default(), &packs, "reload")
            .expect("the default pack ships no reload");
        let doc = crate::prop::document::parse(
            &std::fs::read_to_string("assets/default/props/rocket_launcher.gpp").unwrap(),
        )
        .unwrap();
        let own = doc.animations.get("reload").expect("the rocket launcher has no reload").clone();

        let rig = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Soldier));
        let ground = |_: Vec3| 0.0;
        let frames = Frames::standing(Transform::IDENTITY, Transform::IDENTITY, &ground);
        for clip in [shared, own] {
            let weapon_at = |time: f32| {
                let mut weapon = Transform::IDENTITY;
                apply(&clip, time, &rig, &mut Pose::rest(), &frames, Some(&mut weapon));
                weapon
            };
            assert!(weapon_at(0.5).translation.y < -0.05, "the weapon did not come down");
            let end = weapon_at(clip.length);
            assert!(end.translation.length() < 1e-4 && end.rotation.angle_between(Quat::IDENTITY) < 1e-4);
        }
    }
}
