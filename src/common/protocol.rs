//! What goes over the wire, and which end is believed about it.
//!
//! One binary, so both ends register the same components in the same order;
//! Lightyear hashes the registries and refuses a handshake when they differ.
//!
//! Must be added after the client and server plugin groups and before any
//! link entity is spawned — see [`NetTransportPlugin`].
//!
//! [`NetTransportPlugin`]: crate::common::net_transport::NetTransportPlugin

use bevy::ecs::entity::{EntityMapper, MapEntities};
use bevy::prelude::*;
use lightyear::prelude::input::native::InputPlugin;
use lightyear::prelude::*;

use crate::common::class::Stance;
use crate::common::damage::{Armor, Damageable, PlayerId};
use crate::common::skeleton::BodyRequests;
use crate::game::player::{PhysicsBody, Player, PlayerInput};

pub struct ProtocolPlugin;

impl Plugin for ProtocolPlugin {
    fn build(&self, app: &mut App) {
        // Client to server, in a redundant queue of the last several ticks so
        // one lost packet is not one lost step.
        app.add_plugins(InputPlugin::<PlayerInput>::default());

        // Everything the step reads back, so a rollback replays from the right
        // state: position, velocity and on-ground flag, and hull height.
        app.component::<PhysicsBody>().replicate().predict().with_rollback_condition(body_differs);
        app.component::<Player>().replicate().predict().with_rollback_condition(player_differs);
        app.component::<Stance>().replicate().predict();

        // Poses are never sent; each process runs `AnimationState` over these
        // nine bools. `Gait` is derived from `PhysicsBody`.
        app.component::<BodyRequests>().replicate();

        // Not predicted: a wrongly guessed kill is a body that falls over and
        // stands back up.
        app.component::<Damageable>().replicate();
        app.component::<Armor>().replicate();
        app.component::<crate::game::score::Standing>().replicate();

        // With `PhysicsBody`, everything a viewer needs to draw a body somebody
        // else drives, grid bodies included.
        app.component::<crate::common::class::Class>().replicate_once();
        // Once: what a body wears is decided as it is stood up.
        app.component::<crate::game::hat::Cosmetics>().replicate_once();
        // Once: a new side is a new life, which is a new body.
        app.component::<crate::common::team::Team>().replicate_once();
        app.component::<crate::common::player_color::PlayerColor>().replicate_once();
        app.component::<crate::common::skeleton::ForcedAnimation>().replicate();
        app.component::<crate::common::skeleton::gait::DisplaySpeed>().replicate();

        // Hides the body for the tick it outlives itself by, so it does not
        // stand inside its own corpse until the despawn arrives.
        app.component::<crate::game::death::Dying>().replicate_once();

        // A corpse's seed only; every machine runs the same solver from it.
        // Raising corpses locally from a death cannot work: the death and the
        // despawn arrive together, so the pose is gone before it can be copied.
        app.component::<crate::game::ragdoll::Ragdoll>().replicate_once();
        // The build is read off the rig, not a `Class`, which not every body has.
        app.component::<crate::game::ragdoll::CorpseBuild>().replicate_once();
        app.component::<crate::game::ragdoll::CorpseOf>().replicate_once();
        app.component::<crate::game::ragdoll::DiedBurning>().replicate_once();

        // Replicated rather than re-simulated: see `replicate_projectiles`.
        app.component::<crate::game::projectile::Projectile>().replicate();

        // One component rather than two: replication does not promise to
        // deliver two components in one packet. Not predicted, so there is
        // one writer.
        app.component::<crate::common::weapon::Equipped>().replicate();

        // Drawing only; the afterburn's timers stay on the authority.
        app.component::<crate::common::flame::OnFire>().replicate();

        // Not predicted, though a client's own body reads it: one writer.
        app.component::<crate::game::condition::Condition>().replicate();

        // Separate from `Equipped` because it changes every shot, and
        // replication is change-detected per component.
        app.component::<crate::common::weapon::Ammo>().replicate();

        // Predicted: never refused, so a client works its own from its presses.
        app.component::<crate::game::sights::Sights>().replicate().predict();
        app.component::<crate::game::spin::Spin>().replicate().predict();
        app.component::<crate::game::laser_dot::LaserDot>().replicate();

        // Placed props: the model and where, and whether a pickup is there to
        // take. A breakable's health is its `Damageable`, above.
        app.component::<crate::game::world_prop::WorldProp>().replicate();
        app.component::<crate::game::world_prop::Pickup>().replicate();
        app.component::<crate::game::world_prop::GivesWeapon>().replicate();

        // Where a spray is and whose; each machine cuts it from its own walls.
        app.component::<crate::game::spray::SprayAt>().replicate();

        // Once. Animation phase is derived from it, so every client puts a body
        // at the same point in its cycle.
        app.component::<PlayerId>().replicate_once();
    }
}

/// Meters, and meters per second: a difference smaller than this between the server's state and
/// the prediction is float noise, not a misprediction.
const ROLLBACK_TOLERANCE: f32 = 1e-3;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= ROLLBACK_TOLERANCE
}

fn near3(a: Vec3, b: Vec3) -> bool {
    a.distance(b) <= ROLLBACK_TOLERANCE
}

fn body_differs(confirmed: &PhysicsBody, predicted: &PhysicsBody) -> bool {
    !near3(confirmed.current, predicted.current) || !near3(confirmed.previous, predicted.previous)
}

/// Aim is left out while the step copies it from the input, since then it can only differ by lag.
/// While `catching_up` (a taunt's turn limit) the step rate-limits it, so it is state and compared.
/// Velocity is in, which a wrong aim moves. Destructured so a new field has to be classified here.
fn player_differs(confirmed: &Player, predicted: &Player) -> bool {
    let Player { velocity, yaw, pitch, ground, against_wall, catching_up, sliding, duck, duck_before, eye } = confirmed;
    let aim_differs = (*catching_up || predicted.catching_up)
        && (crate::common::rotation::wrap_angle(*yaw - predicted.yaw).abs() > ROLLBACK_TOLERANCE || !near(*pitch, predicted.pitch));
    let duck_differs = |a: &crate::game::player::Duck, b: &crate::game::player::Duck| !near(a.amount, b.amount) || !near(a.feet, b.feet);
    let ground_differs = match (ground, predicted.ground) {
        (Some(a), Some(b)) => !near3(*a, b),
        (None, None) => false,
        _ => true,
    };
    !near3(*velocity, predicted.velocity)
        || aim_differs
        || ground_differs
        || *against_wall != predicted.against_wall
        || *catching_up != predicted.catching_up
        || !near(*sliding, predicted.sliding)
        || duck_differs(duck, &predicted.duck)
        || duck_differs(duck_before, &predicted.duck_before)
        || !near(*eye, predicted.eye)
}

/// Nothing in [`PlayerInput`] is an entity, deliberately: a client asserts
/// what it did (slot, aim), not what it hit.
impl MapEntities for PlayerInput {
    fn map_entities<M: EntityMapper>(&mut self, _mapper: &mut M) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails to compile if a registered component stops satisfying the
    /// replication or prediction bounds, and fails at runtime if a
    /// registration needs a window, renderer or socket.
    #[test]
    fn the_protocol_registers() {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.add_plugins(bevy::time::TimePlugin);
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.add_plugins(lightyear::prelude::client::ClientPlugins {
            tick_duration: crate::constants::one_tick(),
        });
        app.add_plugins(ProtocolPlugin);
        app.add_plugins(crate::common::resource::sync::ResourceSyncPlugin);
        app.add_plugins(crate::common::postcard_sync::PostcardSyncPlugin);
        app.finish();
    }

    /// Fails if turning the mouse would roll a client back, or if a real disagreement would not.
    #[test]
    fn a_mouse_turn_causes_no_rollback() {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.add_plugins(bevy::time::TimePlugin);
        app.add_plugins(lightyear::prelude::client::ClientPlugins { tick_duration: crate::constants::one_tick() });
        app.add_plugins(ProtocolPlugin);
        let registry = app.world().resource::<lightyear::prediction::prelude::PredictionRegistry>();

        let server = Player { velocity: Vec3::new(1.0, 0.0, 2.0), ground: Some(Vec3::Y), ..default() };
        let turned = Player { yaw: server.yaw + 1.3, pitch: 0.4, ..server.clone() };
        assert!(!registry.should_rollback(&server, &turned), "a turn rolled back");
        let noisy = Player { velocity: server.velocity + Vec3::splat(1e-5), ..server.clone() };
        assert!(!registry.should_rollback(&server, &noisy), "float noise rolled back");
        let held = Player { catching_up: true, ..server.clone() };
        let held_turned = Player { yaw: held.yaw + 0.3, ..held.clone() };
        assert!(registry.should_rollback(&held, &held_turned), "a rate-limited yaw did not roll back");
        let held_wrapped = Player { yaw: held.yaw + std::f32::consts::TAU, ..held.clone() };
        assert!(!registry.should_rollback(&held, &held_wrapped), "a whole turn rolled back");
        let wrong = Player { velocity: server.velocity + Vec3::X * 0.5, ..server.clone() };
        assert!(registry.should_rollback(&server, &wrong), "a wrong velocity did not roll back");
        let airborne = Player { ground: None, ..server.clone() };
        assert!(registry.should_rollback(&server, &airborne), "a wrong ground did not roll back");

        let at = PhysicsBody::at(Vec3::new(4.0, 1.0, -2.0));
        let close = PhysicsBody::at(at.current + Vec3::X * 5e-4);
        let far = PhysicsBody::at(at.current + Vec3::X * 5e-3);
        assert!(!registry.should_rollback(&at, &close), "half a millimeter rolled back");
        assert!(registry.should_rollback(&at, &far), "five millimeters did not roll back");
    }
}
