//! The phases a tick and a frame of the game go through, as sets, so a system joins a phase
//! rather than naming the systems it must follow. See "The phases of a tick" in `CLAUDE.md`.
//!
//! The sets carry no run conditions: a system's side is still its [`NetSystems`] set, and whether
//! it runs outside Play its own `run_if`.
//!
//! [`NetSystems`]: crate::common::net::NetSystems

use bevy::prelude::*;

use crate::game::damage::DamageSystems;

/// The order of one fixed tick, in `FixedUpdate`, with [`DamageSystems`] between `Act` and
/// `React`.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TickSystems {
    /// What the step reads: the walls, props in the way, conditions, seats going away.
    Prepare,
    /// `step_player`, and nothing else.
    Move,
    /// Clocks, strides and boxes, from where the step left each body.
    Pose,
    /// Weapons: switching, sights, barrels, reloads and the trigger.
    Act,
    /// What follows a tick's damage: corpses moving, and bots sensing and deciding.
    React,
}

/// The order of a frame's animation, in `Update`.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimationSystems {
    /// Whatever starts or ends a clip on a stack: recoil, reloads, flinches, hovered taunts.
    Start,
    /// The pose chain: animators, the look, the held weapon and its clips, the grip.
    Pose,
}

/// Present once the phases are configured, so configuring twice adds nothing.
#[derive(Resource, Default)]
struct PhasesConfigured;

/// Configure the phases. Every plugin that puts a system in one calls it, since plugins stand
/// alone in tests.
pub fn ensure(app: &mut App) {
    if app.world().contains_resource::<PhasesConfigured>() {
        return;
    }
    app.init_resource::<PhasesConfigured>()
        .configure_sets(
            FixedUpdate,
            (
                TickSystems::Prepare,
                TickSystems::Move,
                TickSystems::Pose,
                TickSystems::Act,
                DamageSystems::Deal,
                DamageSystems::Apply,
                DamageSystems::Resolve,
                TickSystems::React,
            )
                .chain(),
        )
        .configure_sets(Update, (AnimationSystems::Start, AnimationSystems::Pose).chain());
}
