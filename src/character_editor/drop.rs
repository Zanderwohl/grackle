//! The Drop test: the studio body raised as a ragdoll from the pose it has, onto a floor of its own,
//! stepped by the game's solver at the game's tick with the draft rig's limits and tuning. See
//! `documentation/character-editing.md`.

use bevy::prelude::*;

use crate::common::skeleton::rig::{Pose, Skeleton};
use crate::game::collision::CollisionWorld;
use crate::game::ragdoll::{Push, Ragdoll};
use crate::tool::room::Room;

/// The game's tick, seconds.
const TICK: f32 = 1.0 / crate::constants::TICK_HZ as f32;
/// Seconds a drop is stepped before it is given up on as never sleeping. Twice a corpse's life.
const GIVE_UP: f32 = crate::game::ragdoll::RAGDOLL_LIFETIME * 2.0;
/// The most a slow frame steps, so a hitch slows the drop rather than leaping through it.
const MOST_PER_FRAME: f32 = 0.25;
/// Ticks between samples of the body's heading, so a shudder does not add up to turns.
const SAMPLE_EVERY: u32 = 8;
const FALL: f32 = -crate::common::movement_rules::DEFAULT_GRAVITY;

/// What throws the body as it drops, as the game's kills do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shove {
    #[default]
    None,
    /// A stop-sign kill from in front: the swing's own shove and its kill shove.
    StopSign,
    /// A rocket's blast beside the body.
    Blast,
}

impl Shove {
    pub const ALL: [Shove; 3] = [Shove::None, Shove::StopSign, Shove::Blast];

    pub fn name_key(self) -> &'static str {
        match self {
            Shove::None => "character_editor.drop.shoves.none",
            Shove::StopSign => "character_editor.drop.shoves.stop_sign",
            Shove::Blast => "character_editor.drop.shoves.blast",
        }
    }

    /// Thrown at a body standing at `root`, facing `-Z`, `height` tall.
    fn throw(self, ragdoll: &mut Ragdoll, root: Vec3, height: f32) {
        match self {
            Shove::None => {}
            Shove::StopSign => {
                // As `melee::swing` and `apply_damage` write them for the stop sign's 35.
                let at = root + Vec3::new(0.0, height * 0.75, 0.3);
                ragdoll.shove(at, Push::Along(Vec3::NEG_Z * 35.0 * 0.15), 0.4, TICK);
                ragdoll.shove(at, Push::Along(Vec3::NEG_Z * 9.0 + Vec3::Y * 3.0), 1.2, TICK);
            }
            // The rocket launcher's knockback and radius.
            Shove::Blast => ragdoll.shove(root + Vec3::new(0.6, 0.2, 0.6), Push::Outward(9.0), 2.8, TICK),
        }
    }
}

/// How the last drop went, for the Rig tab.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Report {
    pub seconds: f32,
    /// Seconds until it slept, once it has.
    pub asleep_after: Option<f32>,
    /// Turns of the line from the hips to the head about the vertical.
    pub spin: f32,
    pub gave_up: bool,
}

/// A body falling, or lying where it fell.
pub struct Dropped {
    ragdoll: Ragdoll,
    owed: f32,
    ticks: u32,
    heading: Option<f32>,
    pub report: Report,
}

/// The floor the studio body stands on, in the studio's own collision world.
pub fn floor(feet: Vec3) -> CollisionWorld {
    let mut world = CollisionWorld::default();
    world.rebuild(&[Room::new(feet - Vec3::new(10.0, 0.0, 10.0), feet + Vec3::new(10.0, 8.0, 10.0))]);
    world
}

impl Dropped {
    pub fn start(skeleton: &Skeleton, pose: &Pose, root: &Transform, floor: &CollisionWorld, shove: Shove) -> Dropped {
        let mut ragdoll = Ragdoll::from_body(skeleton, pose, root, Vec3::ZERO).seated(skeleton, floor);
        shove.throw(&mut ragdoll, root.translation, skeleton.height());
        let heading = heading(&ragdoll, skeleton);
        Dropped { ragdoll, owed: 0.0, ticks: 0, heading, report: Report::default() }
    }

    /// Steps it for `seconds` of real time at the game's tick, until it sleeps or is given up on.
    pub fn advance(&mut self, skeleton: &Skeleton, floor: &CollisionWorld, seconds: f32) {
        if self.report.asleep_after.is_some() || self.report.gave_up {
            return;
        }
        self.owed += seconds.min(MOST_PER_FRAME);
        while self.owed >= TICK {
            self.owed -= TICK;
            self.ragdoll.step(skeleton, floor, FALL, TICK);
            self.ticks += 1;
            self.report.seconds = self.ticks as f32 * TICK;
            let asleep = self.ragdoll.is_asleep();
            if self.ticks % SAMPLE_EVERY == 0 || asleep {
                let now = heading(&self.ragdoll, skeleton);
                if let (Some(was), Some(now)) = (self.heading, now) {
                    self.report.spin += crate::common::skeleton::joints::turn_to(was, now).abs() / std::f32::consts::TAU;
                }
                self.heading = now;
            }
            if asleep {
                self.report.asleep_after = Some(self.report.seconds);
                return;
            }
            if self.report.seconds >= GIVE_UP {
                self.report.gave_up = true;
                return;
            }
        }
    }

    /// The middle of the box round the body, which the cameras follow while it is dropped.
    pub fn middle(&self) -> Option<Vec3> {
        self.ragdoll.bounds().map(|(least, most)| (least + most) * 0.5)
    }

    /// Where the body is drawn and how it is posed.
    pub fn pose(&self, skeleton: &Skeleton) -> (Transform, Pose) {
        self.ragdoll.pose(skeleton)
    }
}

/// The heading of the line from the root to the head's tail, while the body lies down enough for
/// it to mean anything.
fn heading(ragdoll: &Ragdoll, skeleton: &Skeleton) -> Option<f32> {
    let head = skeleton.anatomy().head?;
    let (root, _) = ragdoll.bone_points(0);
    let (_, crown) = ragdoll.bone_points(head);
    let length = crown - root;
    (length.x.hypot(length.z) > skeleton.height() * 0.25).then(|| length.x.atan2(length.z))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::rig::{humanoid, Build};

    /// Fails if a dropped body does not come to rest on the studio's floor, or a stop-sign hit spins
    /// it a turn or more, as the solver's own test bounds it.
    #[test]
    fn a_dropped_body_falls_asleep_on_the_floor() {
        let skeleton = humanoid(Build::default());
        let feet = Vec3::new(0.0, -6000.0, 0.0);
        let floor = floor(feet);
        for shove in Shove::ALL {
            let mut dropped = Dropped::start(&skeleton, &Pose::rest(), &Transform::from_translation(feet), &floor, shove);
            for _ in 0..(GIVE_UP / 0.1) as usize {
                dropped.advance(&skeleton, &floor, 0.1);
            }
            let report = dropped.report;
            assert!(report.asleep_after.is_some(), "{shove:?}: still moving after {} s", report.seconds);
            assert!(report.spin < 1.0, "{shove:?}: spun {} turns", report.spin);
            let (lowest, _) = dropped.ragdoll.bounds().unwrap();
            assert!((lowest.y - feet.y).abs() < 0.2, "{shove:?}: its lowest point came to rest at {} m", lowest.y - feet.y);
        }
    }
}
