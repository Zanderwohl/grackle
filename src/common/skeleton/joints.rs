//! How far a joint is allowed to bend; see `documentation/skeleton-files.md`.
//!
//! A [`Pose`](super::Pose) is unchecked rotations, since an animation's author
//! already knows a knee goes one way. A ragdoll solver is handed positions and
//! does not, so the limits live here. They are angles, so valid on every build.
//!
//! Every constraint is in the bone's own rest frame (`+Y` along the bone, rest
//! is identity), in three axes:
//!
//! - `flex`, about local `+X`: positive swings the tail toward local `+Z`,
//!   which the rig points at the front of the body.
//! - `abduct`, about local `+Z`. In a [`Bone`](super::Bone) positive swings the
//!   tail toward local `-X`; a rig file states it as positive away from the
//!   body's midline, and [`JointConstraint::mirrored`] turns one into the other
//!   for a bone on the right.
//! - `twist`, about the bone's length. In a `Bone` positive turns its front
//!   (local `+Z`) toward local `+X`; a rig file states it as positive toward
//!   the midline (an inward turn), mirrored as abduct is. The ragdoll carries
//!   each bone's twist as an angle of its own, since its two points per bone
//!   cannot see a roll.
//!
//! Each axis has hard stops, soft stops inside them and a center, the natural
//! body posture. The hard stops are a projection; the soft ones are read by the
//! ragdoll's springs.
//!
//! A swing is read as the rotation from rest to the tail's direction, its axis
//! times its angle split onto `X` and `Z`, and allowed inside four
//! quarter-ellipses, one per sign of each. Two equal axes are a cone. An axis
//! held at zero leaves a hinge, read instead as the angle in the other axis's
//! plane, so motion off that plane is removed rather than limited and a knee
//! stays out of the other leg.

use bevy::prelude::*;
use std::f32::consts::PI;

/// One axis of a joint, radians from rest. `hard[0] <= soft[0] <= center <= soft[1] <= hard[1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointAxis {
    pub hard: [f32; 2],
    pub soft: [f32; 2],
    pub center: f32,
}

impl JointAxis {
    pub const HELD: JointAxis = JointAxis { hard: [0.0; 2], soft: [0.0; 2], center: 0.0 };

    /// Soft stops at the hard ones and the center at rest.
    pub const fn hard(min: f32, max: f32) -> JointAxis {
        JointAxis { hard: [min, max], soft: [min, max], center: 0.0 }
    }

    /// Symmetric about rest, soft at hard.
    pub const fn either_way(radians: f32) -> JointAxis {
        JointAxis::hard(-radians, radians)
    }

    /// Below this a stop is treated as no room at all, so an ellipse never divides by it.
    const ROOM: f32 = 1.0e-6;

    pub fn is_held(&self) -> bool {
        self.hard[0] > -Self::ROOM && self.hard[1] < Self::ROOM
    }

    /// The stop on `angle`'s side of rest.
    fn reach(stops: [f32; 2], angle: f32) -> f32 {
        if angle >= 0.0 { stops[1] } else { -stops[0] }
    }

    /// Why it would not load, or `None`.
    pub fn problem(&self) -> Option<String> {
        let [hard_min, hard_max] = self.hard;
        let [soft_min, soft_max] = self.soft;
        let ordered = hard_min <= soft_min && soft_min <= self.center && self.center <= soft_max && soft_max <= hard_max;
        if !ordered {
            return Some(format!(
                "its stops are out of order: hard {:.1}°, soft {:.1}°, center {:.1}°, soft {:.1}°, hard {:.1}°",
                hard_min.to_degrees(),
                soft_min.to_degrees(),
                self.center.to_degrees(),
                soft_max.to_degrees(),
                hard_max.to_degrees()
            ));
        }
        if hard_min > 0.0 || hard_max < 0.0 {
            return Some("its hard stops leave out its rest".into());
        }
        if hard_min < -PI || hard_max > PI {
            return Some("its hard stops go past half a turn".into());
        }
        None
    }

    /// `angle` brought inside the hard stops, measured around the circle.
    pub fn clamp(&self, angle: f32) -> f32 {
        clamp_around(angle, self.hard)
    }

    /// `angle` brought inside the soft stops, measured around the circle.
    pub fn soft_clamp(&self, angle: f32) -> f32 {
        clamp_around(angle, self.soft)
    }

    /// How far past its soft stops `angle` is, toward the hard ones: 0 inside the soft stops, 1 at
    /// or past the hard one.
    pub fn depth(&self, angle: f32) -> f32 {
        let (soft, hard, past) = if angle > self.soft[1] {
            (self.soft[1], self.hard[1], angle - self.soft[1])
        } else if angle < self.soft[0] {
            (self.soft[0], self.hard[0], self.soft[0] - angle)
        } else {
            return 0.0;
        };
        let room = (hard - soft).abs();
        if room < Self::ROOM { 1.0 } else { (past / room).min(1.0) }
    }

    fn negated(self) -> JointAxis {
        JointAxis { hard: [-self.hard[1], -self.hard[0]], soft: [-self.soft[1], -self.soft[0]], center: -self.center }
    }
}

/// The signed short way round from `from` to `to`, in `-π..=π`.
pub fn turn_to(from: f32, to: f32) -> f32 {
    use std::f32::consts::TAU;
    (to - from + PI).rem_euclid(TAU) - PI
}

/// One angle against stops, the nearest measured around the circle rather than
/// by `f32::clamp`: an `atan2` angle driven past a stop wraps across `±π`, and a
/// plain clamp would then pick the opposite stop and snap a knee through
/// straight.
fn clamp_around(angle: f32, [min, max]: [f32; 2]) -> f32 {
    if angle >= min && angle <= max {
        return angle;
    }
    if turn_to(angle, min).abs() <= turn_to(angle, max).abs() { min } else { max }
}

/// What a joint will let its bone do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointConstraint {
    pub flex: JointAxis,
    pub abduct: JointAxis,
    pub twist: JointAxis,
}

/// How a constraint reads a direction; see the module docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Held,
    /// Only `flex`, read in the `YZ` plane.
    Flex,
    /// Only `abduct`, read in the `XY` plane.
    Abduct,
    Swing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stops {
    Hard,
    Soft,
}

impl Stops {
    pub fn of(self, axis: &JointAxis) -> [f32; 2] {
        match self {
            Stops::Hard => axis.hard,
            Stops::Soft => axis.soft,
        }
    }
}

impl JointConstraint {
    /// Held at rest: the pelvis, which has no parent to bend against.
    pub const FIXED: JointConstraint = JointConstraint { flex: JointAxis::HELD, abduct: JointAxis::HELD, twist: JointAxis::HELD };

    /// Anywhere within `radians` of rest, in any direction.
    pub const fn cone(radians: f32) -> JointConstraint {
        JointConstraint { flex: JointAxis::either_way(radians), abduct: JointAxis::either_way(radians), twist: JointAxis::HELD }
    }

    /// One axis only, between two stops.
    pub const fn hinge(min: f32, max: f32) -> JointConstraint {
        JointConstraint { flex: JointAxis::hard(min, max), abduct: JointAxis::HELD, twist: JointAxis::HELD }
    }

    /// The same joint on a bone on the other side of the body: abduct's and twist's signs flip.
    pub fn mirrored(self) -> JointConstraint {
        JointConstraint { abduct: self.abduct.negated(), twist: self.twist.negated(), ..self }
    }

    pub fn problem(&self) -> Option<String> {
        [("flex", self.flex), ("abduct", self.abduct), ("twist", self.twist)]
            .into_iter()
            .find_map(|(name, axis)| axis.problem().map(|problem| format!("{name}: {problem}")))
    }

    /// Bends about `flex` alone, as a knee or an elbow does.
    pub fn is_hinge(&self) -> bool {
        self.shape() == Shape::Flex
    }

    pub fn shape(&self) -> Shape {
        match (self.flex.is_held(), self.abduct.is_held()) {
            (true, true) => Shape::Held,
            (false, true) => Shape::Flex,
            (true, false) => Shape::Abduct,
            (false, false) => Shape::Swing,
        }
    }

    /// `(flex, abduct)` of a unit direction in the bone's rest frame.
    fn angles(&self, direction: Vec3) -> Vec2 {
        match self.shape() {
            Shape::Held | Shape::Swing => swing_of(direction),
            Shape::Flex => Vec2::new(direction.z.atan2(direction.y), (-direction.x).atan2(direction.y.hypot(direction.z))),
            Shape::Abduct => Vec2::new(direction.z.atan2(direction.x.hypot(direction.y)), (-direction.x).atan2(direction.y)),
        }
    }

    /// The direction [`JointConstraint::angles`] reads `(flex, abduct)` from.
    fn direction(&self, angles: Vec2) -> Vec3 {
        let (flex, abduct) = (angles.x, angles.y);
        match self.shape() {
            Shape::Held | Shape::Swing => {
                let angle = angles.length();
                if angle < 1.0e-9 {
                    return Vec3::Y;
                }
                let (ax, az) = (flex / angle, abduct / angle);
                // `+Y` turned by `angle` about `(ax, 0, az)`.
                Vec3::new(-az * angle.sin(), angle.cos(), ax * angle.sin())
            }
            Shape::Flex => Vec3::new(-abduct.sin(), abduct.cos() * flex.cos(), abduct.cos() * flex.sin()),
            Shape::Abduct => Vec3::new(-abduct.sin() * flex.cos(), abduct.cos() * flex.cos(), flex.sin()),
        }
    }

    /// The direction in the bone's rest frame that `flex` and `abduct` (radians) name, read as
    /// this constraint's [`Shape`] reads them.
    pub fn pointing(&self, flex: f32, abduct: f32) -> Vec3 {
        self.direction(Vec2::new(flex, abduct))
    }

    /// A point on the edge of a swing's region, `around` radians round it from `+flex` toward
    /// `+abduct`, in the bone's rest frame: each quarter's ellipse, where [`JointConstraint::nearest`]
    /// (for [`Stops::Hard`]) stops. A side with no room collapses onto the axis between.
    pub fn edge(&self, stops: Stops, around: f32) -> Vec3 {
        let (u, v) = (around.cos(), around.sin());
        let flex = u * JointAxis::reach(stops.of(&self.flex), u);
        let abduct = v * JointAxis::reach(stops.of(&self.abduct), v);
        self.direction(Vec2::new(flex, abduct))
    }

    /// The nearest direction the hard stops accept, in the bone's rest frame. A
    /// direction already inside comes back unchanged, so this is a projection
    /// and safe to iterate.
    pub fn nearest(&self, direction: Vec3) -> Vec3 {
        self.nearest_within(direction, |axis| axis.hard)
    }

    /// The nearest direction the soft stops accept, as [`JointConstraint::nearest`] is for the
    /// hard ones: where a direction past them is pulled back to.
    pub fn nearest_soft(&self, direction: Vec3) -> Vec3 {
        self.nearest_within(direction, |axis| axis.soft)
    }

    fn nearest_within(&self, direction: Vec3, stops: fn(&JointAxis) -> [f32; 2]) -> Vec3 {
        let Some(direction) = direction.try_normalize() else {
            // A collapsed bone.
            return Vec3::Y;
        };
        let angles = self.angles(direction);
        match self.inside(angles, stops) {
            Some(within) if within == angles => direction,
            Some(within) => self.direction(within),
            None => Vec3::Y,
        }
    }

    /// How far past its soft stops `direction` is, toward the hard ones: 0 inside the soft
    /// region, 1 at or past the hard edge.
    pub fn depth(&self, direction: Vec3) -> f32 {
        let Some(direction) = direction.try_normalize() else { return 0.0 };
        let angles = self.angles(direction);
        let soft = self.radius(angles, |axis| axis.soft);
        let hard = self.radius(angles, |axis| axis.hard);
        match (soft, hard) {
            (Some(soft), Some(hard)) if soft > 1.0 => {
                // Along the ray from rest through `angles`, the soft edge is at `1 / soft` and
                // the hard one at `1 / hard` of the way.
                let (soft_edge, hard_edge) = (1.0 / soft, 1.0 / hard.max(1.0e-9));
                if hard_edge <= soft_edge + 1.0e-9 {
                    return 1.0;
                }
                ((1.0 - soft_edge) / (hard_edge - soft_edge)).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    /// The direction every axis's center gives, in the bone's rest frame.
    pub fn center(&self) -> Vec3 {
        self.direction(Vec2::new(self.flex.center, self.abduct.center))
    }

    /// The rotation from rest that points the bone at its center, twist included.
    pub fn center_rotation(&self) -> Quat {
        Quat::from_rotation_arc(Vec3::Y, self.center()) * Quat::from_rotation_y(self.twist.center)
    }

    /// `angles` brought inside the region `stops` bounds, or `None` for a direction with no
    /// room at all.
    fn inside(&self, angles: Vec2, stops: fn(&JointAxis) -> [f32; 2]) -> Option<Vec2> {
        match self.shape() {
            Shape::Held => Some(Vec2::ZERO),
            Shape::Flex => Some(Vec2::new(clamp_around(angles.x, stops(&self.flex)), 0.0)),
            Shape::Abduct => Some(Vec2::new(0.0, clamp_around(angles.y, stops(&self.abduct)))),
            Shape::Swing => {
                let radius = self.radius(angles, stops)?;
                if radius <= 1.0 {
                    return Some(angles);
                }
                let flat = self.flatten(angles, stops);
                let radius = self.radius(flat, stops)?;
                Some(if radius <= 1.0 { flat } else { flat / radius })
            }
        }
    }

    /// Each component with no room on its side set to zero.
    fn flatten(&self, angles: Vec2, stops: fn(&JointAxis) -> [f32; 2]) -> Vec2 {
        let room = |axis: &JointAxis, angle: f32| JointAxis::reach(stops(axis), angle) > JointAxis::ROOM;
        Vec2::new(
            if room(&self.flex, angles.x) { angles.x } else { 0.0 },
            if room(&self.abduct, angles.y) { angles.y } else { 0.0 },
        )
    }

    /// Where `angles` sits against the quarter-ellipse it falls in: 1 on its edge. A component
    /// with no room on its side counts as infinitely far out unless it is zero.
    fn radius(&self, angles: Vec2, stops: fn(&JointAxis) -> [f32; 2]) -> Option<f32> {
        if self.shape() != Shape::Swing {
            let (axis, angle) = match self.shape() {
                Shape::Flex => (&self.flex, angles.x),
                Shape::Abduct => (&self.abduct, angles.y),
                _ => return Some(if angles == Vec2::ZERO { 0.0 } else { f32::INFINITY }),
            };
            let reach = JointAxis::reach(stops(axis), angle);
            return Some(if reach > JointAxis::ROOM { angle.abs() / reach } else if angle == 0.0 { 0.0 } else { f32::INFINITY });
        }
        let part = |axis: &JointAxis, angle: f32| {
            let reach = JointAxis::reach(stops(axis), angle);
            if reach > JointAxis::ROOM {
                Some(angle / reach)
            } else if angle.abs() < 1.0e-9 {
                Some(0.0)
            } else {
                None
            }
        };
        match (part(&self.flex, angles.x), part(&self.abduct, angles.y)) {
            (Some(f), Some(a)) => Some(f.hypot(a)),
            _ => Some(f32::INFINITY),
        }
    }
}

/// The twist about `+Y` left in `rotation` once the shortest swing taking `+Y` to where `rotation`
/// takes it is undone, in `-π..=π`: the inverse of [`JointConstraint::center_rotation`]'s
/// composition.
pub fn twist_of(rotation: Quat) -> f32 {
    let swing = Quat::from_rotation_arc(Vec3::Y, (rotation * Vec3::Y).normalize_or(Vec3::Y));
    let twist = swing.inverse() * rotation;
    turn_to(0.0, 2.0 * twist.y.atan2(twist.w))
}

/// The swing from `+Y` to `direction` as axis times angle, split onto `X` (flex)
/// and `Z` (abduct).
fn swing_of(direction: Vec3) -> Vec2 {
    let angle = direction.y.clamp(-1.0, 1.0).acos();
    // `Y × d` is `(d.z, 0, -d.x)`. Straight down has no swing axis; `+Z` it is.
    let axis = Vec2::new(direction.z, -direction.x).try_normalize().unwrap_or(Vec2::new(0.0, 1.0));
    axis * angle
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNEE: JointConstraint = JointConstraint::hinge(-2.4, 0.05);
    const ELBOW: JointConstraint = JointConstraint::hinge(-0.05, 2.6);

    /// Otherwise every solve drags joints toward rest and a corpse stands up.
    #[test]
    fn a_cone_leaves_a_direction_it_allows_alone() {
        let limit = JointConstraint::cone(1.0);
        let inside = Quat::from_rotation_z(0.5) * Vec3::Y;
        assert!(limit.nearest(inside).abs_diff_eq(inside, 1e-5));
    }

    /// Outside comes back to the edge in the same plane, not snapped to rest.
    #[test]
    fn a_cone_pulls_a_direction_back_to_its_edge() {
        let limit = JointConstraint::cone(1.0);
        for outside in [Quat::from_rotation_z(2.0) * Vec3::Y, Quat::from_rotation_x(-2.5) * Vec3::Y, Vec3::new(0.3, -0.2, 0.5).normalize()] {
            let nearest = limit.nearest(outside);
            assert!((nearest.angle_between(Vec3::Y) - 1.0).abs() < 1e-4, "{nearest}");
            let plane = Vec3::Y.cross(outside).normalize();
            assert!(nearest.dot(plane).abs() < 1e-4, "swung out of plane: {nearest}");
        }
    }

    /// Fails if the swing is read differently from the direction it is turned back into.
    #[test]
    fn a_swing_reads_back_as_the_direction_it_came_from() {
        let joint = JointConstraint::cone(3.0);
        for direction in [Vec3::new(0.2, 0.9, 0.3), Vec3::new(-0.7, -0.1, 0.4), Vec3::new(0.0, 0.5, -0.8)] {
            let direction = direction.normalize();
            let back = joint.direction(joint.angles(direction));
            assert!(back.abs_diff_eq(direction, 1e-5), "{direction} read back as {back}");
        }
        let hinge = JointConstraint::hinge(-3.0, 3.0);
        let direction = Vec3::new(0.3, 0.5, -0.6).normalize();
        assert!(hinge.direction(hinge.angles(direction)).abs_diff_eq(direction, 1e-5));
    }

    /// The four stops of an elliptical swing are each its own.
    #[test]
    fn each_side_of_a_swing_stops_at_its_own_angle() {
        let joint = JointConstraint {
            flex: JointAxis::hard(-0.3, 1.5),
            abduct: JointAxis::hard(-0.2, 0.8),
            twist: JointAxis::HELD,
        };
        let far = 3.0;
        for (axis, wanted) in [(Vec2::X, 1.5), (-Vec2::X, 0.3), (Vec2::Y, 0.8), (-Vec2::Y, 0.2)] {
            let nearest = joint.nearest(joint.direction(axis * far));
            assert!((nearest.angle_between(Vec3::Y) - wanted).abs() < 1e-4, "{axis}: {nearest}");
        }
    }

    /// Otherwise the legs cross.
    #[test]
    fn a_hinge_removes_sideways_motion_rather_than_limiting_it() {
        let limit = JointConstraint::hinge(-1.0, 1.0);
        let sideways = Vec3::new(0.6, 0.8, 0.0).normalize();
        assert!(limit.nearest(sideways).x.abs() < 1e-5);
    }

    #[test]
    fn a_knee_does_not_bend_forwards() {
        let forwards = Vec3::new(0.0, 0.5, 0.87);
        let nearest = KNEE.nearest(forwards);

        assert!(nearest.z <= 0.05, "the knee bent forwards: {nearest}");
    }

    #[test]
    fn a_knee_bends_backwards_as_far_as_it_is_told_to() {
        let min = KNEE.flex.hard[0];
        let folded = Quat::from_rotation_x(min * 0.9) * Vec3::Y;
        assert!(KNEE.nearest(folded).abs_diff_eq(folded, 1e-5), "the bend was refused");

        let past = Quat::from_rotation_x(min - 1.0) * Vec3::Y;
        let stopped = Quat::from_rotation_x(min) * Vec3::Y;
        assert!(KNEE.nearest(past).abs_diff_eq(stopped, 1e-4));
    }

    /// Catches elbow and knee being swapped.
    #[test]
    fn an_elbow_bends_the_opposite_way_to_a_knee() {
        let forwards = Vec3::new(0.0, 0.5, 0.87);
        let backwards = Vec3::new(0.0, 0.5, -0.87);

        assert!(ELBOW.nearest(forwards).z > 0.5, "an elbow must bend forwards");
        assert!(ELBOW.nearest(backwards).z <= 0.05, "an elbow bent backwards");
        assert!(KNEE.nearest(backwards).z < -0.5, "a knee must bend backwards");
    }

    #[test]
    fn a_held_joint_points_at_rest() {
        assert!(JointConstraint::FIXED.nearest(Vec3::X).abs_diff_eq(Vec3::Y, 1e-6));
    }

    /// Depth is what the ragdoll's spring is scaled by.
    #[test]
    fn depth_runs_from_the_soft_stop_to_the_hard_one() {
        let joint = JointConstraint {
            flex: JointAxis { hard: [-1.0, 1.0], soft: [-0.5, 0.5], center: 0.0 },
            abduct: JointAxis { hard: [-1.0, 1.0], soft: [-0.5, 0.5], center: 0.0 },
            twist: JointAxis::HELD,
        };
        let at = |angle: f32| joint.depth(Quat::from_rotation_x(angle) * Vec3::Y);
        assert_eq!(at(0.3), 0.0);
        assert!((at(0.75) - 0.5).abs() < 1e-4, "{}", at(0.75));
        assert_eq!(at(1.4), 1.0);
    }

    #[test]
    fn twist_depth_runs_from_the_soft_stop_to_the_hard_one() {
        let twist = JointAxis { hard: [-1.0, 0.5], soft: [-0.5, 0.25], center: 0.1 };
        assert_eq!(twist.depth(0.0), 0.0);
        assert!((twist.depth(0.375) - 0.5).abs() < 1e-5);
        assert!((twist.depth(-0.75) - 0.5).abs() < 1e-5);
        assert_eq!(twist.depth(2.0), 1.0);
        assert_eq!(twist.clamp(0.7), 0.5);
        assert_eq!(twist.clamp(-3.0), -1.0, "nearer -1 than 0.5 the short way round");
        assert_eq!(JointAxis::HELD.depth(0.1), 1.0);
    }

    /// Fails if the twist is read differently from how a center composes it.
    #[test]
    fn a_twist_reads_back_as_the_twist_it_was_turned_by() {
        let joint = JointConstraint {
            flex: JointAxis { center: 0.6, ..JointAxis::either_way(1.0) },
            abduct: JointAxis { center: -0.3, ..JointAxis::either_way(1.0) },
            twist: JointAxis { center: 0.4, ..JointAxis::either_way(1.0) },
        };
        assert!((twist_of(joint.center_rotation()) - 0.4).abs() < 1e-5);
    }

    #[test]
    fn a_mirrored_joint_abducts_the_other_way() {
        let joint = JointConstraint { abduct: JointAxis { hard: [-0.2, 1.0], soft: [-0.1, 0.5], center: 0.3 }, ..JointConstraint::cone(1.0) };
        let mirrored = joint.mirrored();
        assert_eq!(mirrored.abduct.hard, [-1.0, 0.2]);
        assert_eq!(mirrored.abduct.center, -0.3);
        assert_eq!(mirrored.twist, joint.twist.negated());
        assert_eq!(mirrored.mirrored(), joint);
    }

    #[test]
    fn stops_out_of_order_are_a_problem() {
        let mut joint = JointConstraint::cone(1.0);
        assert_eq!(joint.problem(), None);
        joint.flex.center = 2.0;
        assert!(joint.problem().is_some());
        joint = JointConstraint::hinge(0.2, 1.0);
        assert!(joint.problem().is_some(), "rest is outside");
    }

    /// Fails if the drawn edge of a swing is not where the solver stops: a point on it is left
    /// alone by [`JointConstraint::nearest`], and one a little past it is brought back.
    #[test]
    fn a_swings_edge_is_where_its_hard_stops_hold() {
        let hip = JointConstraint {
            flex: JointAxis { hard: [-1.3, 1.3], soft: [-0.26, 1.22], center: 0.9 },
            abduct: JointAxis { hard: [-0.6, 1.0], soft: [-0.17, 0.52], center: 0.13 },
            twist: JointAxis::HELD,
        };
        for step in 0..24 {
            let around = step as f32 * std::f32::consts::TAU / 24.0;
            let edge = hip.edge(Stops::Hard, around);
            assert!(hip.nearest(edge).distance(edge) < 1.0e-4, "the edge at {around} is outside its stops");
            let angles = swing_of(edge);
            let past = hip.pointing(angles.x * 1.05, angles.y * 1.05);
            assert!(hip.nearest(past).distance(past) > 1.0e-3, "a point past the edge at {around} is inside its stops");
            let soft = hip.edge(Stops::Soft, around);
            assert!(hip.nearest(soft).distance(soft) < 1.0e-4, "the soft edge at {around} is outside the hard stops");
        }
    }
}
