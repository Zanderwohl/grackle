//! Render-only finger rig. The existing IK wrist is its root, so no finger
//! transforms need to travel over the network or enter the ragdoll solver.
use crate::common::skeleton::{PosedBone, Skeleton, play::Grips};
use crate::{common::weapon::WeaponId, prop::hold::HoldSpec};
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};

#[derive(Clone, Copy, PartialEq)]
struct Contact {
    id: WeaponId,
    frame: Transform,
    amount: u8,
    loading: u8,
    release: u8,
}

#[derive(Component)]
pub(crate) struct Hand {
    pub mesh: Handle<Mesh>,
    slot: usize,
    side: usize,
    far: bool,
    contact: Option<Contact>,
    rig: Rig,
    fist: u8,
}

impl Hand {
    pub fn new(slot: usize, side: usize, meshes: &mut Assets<Mesh>) -> Self {
        let rig = Rig::pose(slot, side, None);
        // Rest geometry depends only on slot and handedness. Keep raw CPU
        // templates, never asset handles or a cache of animated grips.
        use std::sync::OnceLock;
        static REST: [[OnceLock<Mesh>; 2]; HAND_SIZE.len()] =
            [const { [const { OnceLock::new() }; 2] }; HAND_SIZE.len()];
        let mesh = meshes.add(REST[slot][side].get_or_init(|| rig.mesh(false)).clone());
        Self {
            mesh,
            slot,
            side,
            far: false,
            contact: None,
            rig,
            fist: 0,
        }
    }

    // The clips mark contact points, sometimes inside the handle or round.
    // Place the visible wrist behind the knuckles and bring the cuff with it.
    // The gameplay pose and weapon transform stay untouched.
    pub fn pose_arm(
        &mut self,
        meshes: &mut Assets<Mesh>,
        rig: &Skeleton,
        bones: &mut [PosedBone],
        weapon: Option<(WeaponId, &HoldSpec, Transform)>,
        grips: Grips,
        world_distance: Option<f32>,
    ) {
        let Some(chain) = rig.anatomy().hand(self.side).map(|limb| &limb.chain) else {
            return;
        };
        let Some(tip) = chain.tip.and_then(|name| rig.index_of(name)) else {
            return;
        };
        let Some(lower) = rig.index_of(chain.lower) else {
            return;
        };
        let contact = weapon.and_then(|(id, hold, weapon)| {
            let support = self.side == 1;
            let loose = support && !hold.two_handed;
            if loose && grips.taken[1] <= 0. {
                return None;
            }
            let frame = if support {
                hold.loose_support_frame()
            } else {
                hold.grip_frame()
            };
            let offset = if loose {
                grips[1] / grips.taken[1]
            } else {
                grips[self.side]
            };
            let target = weapon.transform_point(frame.translation + offset);
            // A short reach leaves the solver in rest. The round still
            // supplies a contact during the full-weight part of its clip.
            if world_distance.is_some() && self.slot == 3 && grips.taken[1] >= 0.999 {
                bones[tip].head = target;
            }
            let gap = target.distance(bones[tip].head);
            let amount = ((1. - (gap - 0.015) / 0.095).clamp(0., 1.) * 6.).round() as u8;
            if amount == 0 {
                return None;
            }
            let loading = if loose {
                12
            } else if support
                && (id == WeaponId::of("shotgun")
                    || id == WeaponId::of("pistol")
                    || id == WeaponId::of("future_pistol"))
            {
                ((offset.length() / 0.072).min(1.) * 12.).round() as u8
            } else {
                0
            };
            // On the approach the hand is below the tube. The return
            // stroke starts at the tube and moves left past the seated round.
            let release =
                if support && id == WeaponId::of("rpg") && offset.y > -0.12 && offset.z > -0.35 {
                    ((-offset.x / 0.047).clamp(0., 1.) * 12.).round() as u8
                } else {
                    0
                };
            let c = Contact {
                release,
                id,
                frame,
                amount,
                loading,
            };
            let grip = Grip::for_weapon(c, self.side);
            let t = amount as f32 / 6.;
            let mut shift =
                weapon.rotation * (grip.wrist(self.side, self.slot) - frame.translation) * t;
            if support && id == WeaponId::of("shotgun") {
                // Withdraw to the left as the shell enters the breech.
                let seated = ((offset.x - 0.02) / 0.058).clamp(0., 1.);
                let low = ((0.155 - offset.y) / 0.04).clamp(0., 1.);
                // Move onto the trailing end before the case enters the barrel.
                let trailing = Vec3::new(-0.013, 0.029, 0.031);
                shift +=
                    weapon.rotation * trailing.lerp(Vec3::new(-0.103, 0.04, 0.), low) * seated * t;
            }
            shift += weapon.rotation * Vec3::NEG_Y * (0.056 * release as f32 / 12.) * t;
            if matches!(grip.style, Support::Ball | Support::Firework) {
                // Cup the round around its middle, then slide back to push
                // the base as it enters the chamber.
                let seat = if grip.style == Support::Ball {
                    0.086
                } else {
                    0.59
                };
                let exposed = ((offset.z - seat) / 0.12).clamp(0., 1.);
                shift += weapon.rotation * Vec3::Z * (0.043 - 0.104 * exposed) * t;
            }
            let hand = &mut bones[tip];
            hand.head += shift;
            hand.rotation = hand.rotation.slerp(weapon.rotation * frame.rotation, t);
            hand.tail = hand.head + hand.rotation * Vec3::Y * hand.length;
            let wrist = hand.head;
            let arm = &mut bones[lower];
            let mut axis = (wrist - arm.head).normalize_or(arm.rotation * Vec3::Y);
            // Keep the forearm from doubling back across the grip when
            // a recoil or melee clip swings the handle toward the elbow.
            let forward = weapon.rotation
                * if grip.style == Support::Handle {
                    grip.axes * Vec3::NEG_Z
                } else {
                    (grip.origin - grip.wrist(self.side, self.slot)).normalize()
                };
            let along = axis.dot(forward);
            if along < 0.18 {
                axis = (axis + forward * (0.18 - along) * t).normalize_or(forward);
            }
            if world_distance.is_none() {
                // Carry the round from the left, with the elbow high enough
                // that the forearm continues into the back of the hand.
                if matches!(grip.style, Support::Ball | Support::Firework) {
                    axis = axis
                        .lerp(Vec3::new(0.94, 0.10, -0.30), t)
                        .normalize_or(axis);
                }
                // Keep the trigger elbow outside the stock during the draw.
                if !support && id != WeaponId::of("stop_sign") {
                    let right = weapon.rotation * Vec3::X;
                    axis = (axis - right * (axis.dot(right) + 0.14).max(0.)).normalize_or(-right);
                }
                // Keep the shoulder end of the sleeve outside the picture.
                let up =
                    Vec3::new(0., 1., -(super::viewmodel::VIEWMODEL_FOV / 2.).tan()).normalize();
                let slope = if support {
                    // Leave room for the upper arm to cross the bottom of the frame.
                    ((wrist.dot(up) - 0.31) / arm.length).clamp(-0.5, 0.98)
                } else {
                    ((wrist.dot(up) + 0.14) / (arm.length + SLEEVE_EXTENSION)).clamp(0., 0.98)
                };
                if axis.dot(up) < slope {
                    let tangent = axis.reject_from_normalized(up).normalize_or(Vec3::X);
                    axis = tangent * (1. - slope * slope).sqrt() + up * slope;
                }
            }
            arm.rotation = Quat::from_rotation_arc(arm.rotation * Vec3::Y, axis) * arm.rotation;
            arm.tail = wrist;
            arm.head = wrist - axis * arm.length;
            if world_distance.is_some()
                && let Some(upper) = rig.index_of(chain.upper)
            {
                // Project the preferred elbow onto the circle where the arm
                // segments meet. This keeps the shoulder and cuff connected.
                let elbow = arm.head;
                let b = arm.length;
                let shoulder = bones[upper].head;
                let a = bones[upper].length;
                let line = wrist - shoulder;
                let distance = line.length().max(0.001);
                let dir = line.normalize_or(axis);
                let x = ((distance * distance + a * a - b * b) / (2. * distance)).clamp(-a, a);
                let bend = (elbow - shoulder)
                    .reject_from_normalized(dir)
                    .normalize_or(dir.any_orthonormal_vector());
                let joint = shoulder + dir * x + bend * (a * a - x * x).max(0.).sqrt();
                let upper_arm = &mut bones[upper];
                let aim = (joint - shoulder).normalize_or(dir);
                upper_arm.rotation =
                    Quat::from_rotation_arc(upper_arm.rotation * Vec3::Y, aim) * upper_arm.rotation;
                upper_arm.tail = joint;
                let forearm = &mut bones[lower];
                let aim = (wrist - joint).normalize_or(dir);
                forearm.rotation =
                    Quat::from_rotation_arc(forearm.rotation * Vec3::Y, aim) * forearm.rotation;
                forearm.head = wrist - aim * b;
            }
            Some(c)
        });
        if world_distance.is_none()
            && self.side == 1
            && let Some(upper) = rig.index_of(chain.upper)
        {
            // A viewmodel can slide the shoulder without disturbing the
            // wrist target. Keep the upper arm at its authored length.
            let elbow = bones[lower].head;
            let arm = &mut bones[upper];
            // Guide the shoulder toward the left side of the chest as the
            // elbow travels inwards, without letting it swing into the camera.
            let lateral = ((elbow.x + 0.30) * 1.4).clamp(-0.23, 0.34);
            let direction = Vec3::new(lateral, 0.80, -0.61).normalize();
            arm.tail = elbow;
            arm.head = elbow - direction * arm.length;
            arm.rotation = Quat::from_rotation_arc(Vec3::Y, direction);
        }
        self.update(meshes, contact, world_distance.unwrap_or(0.));
    }

    // Remove excess wrist bend without undoing the elbow or a wave.
    // A punch keeps the knuckles in line with the forearm.
    pub fn gesture(
        &mut self,
        meshes: &mut Assets<Mesh>,
        rig: &Skeleton,
        bones: &mut [PosedBone],
        distance: f32,
        guard: f32,
    ) {
        let Some(limb) = rig.anatomy().hand(self.side) else {
            return;
        };
        let Some(tip) = limb.chain.tip.and_then(|name| rig.index_of(name)) else {
            return;
        };
        let Some(lower) = rig.index_of(limb.chain.lower) else {
            return;
        };
        let forearm = bones[lower].rotation;
        let hand = &mut bones[tip];
        let relative = forearm.inverse() * hand.rotation;
        let twist = Quat::from_xyzw(0., relative.y, 0., relative.w);
        let twist = if twist.length_squared() > 1e-6 {
            twist.normalize()
        } else {
            Quat::IDENTITY
        };
        let swing = relative * twist.inverse();
        let limit = |q: Quat, max: f32| {
            Quat::IDENTITY.slerp(
                q,
                (max / q.angle_between(Quat::IDENTITY).max(0.001)).min(1.),
            )
        };
        let neutral = forearm * limit(swing, 0.55) * limit(twist, 1.15);
        hand.rotation = neutral.slerp(forearm, guard);
        hand.tail = hand.head + hand.rotation * Vec3::Y * hand.length;
        let fist = (guard * 10.).round() as u8;
        if fist == 0 {
            self.relax(meshes, distance);
            return;
        }
        let far = distance > if self.far { 13. } else { 16. };
        if self.fist == fist && far == self.far {
            return;
        }
        self.fist = fist;
        self.far = far;
        self.contact = None;
        self.rig = Rig::pose(self.slot, self.side, None);
        self.rig.curl(self.side, fist as f32 / 10.);
        if let Some(mut mesh) = meshes.get_mut(&self.mesh) {
            *mesh = self.rig.mesh(far);
        }
    }

    pub fn relax(&mut self, meshes: &mut Assets<Mesh>, distance: f32) {
        self.update(meshes, None, distance);
    }

    fn update(&mut self, meshes: &mut Assets<Mesh>, contact: Option<Contact>, distance: f32) {
        let far = distance > if self.far { 13. } else { 16. };
        if self.fist == 0 && far == self.far && contact == self.contact {
            return;
        }
        self.fist = 0;
        self.contact = contact;
        self.far = far;
        self.rig = Rig::pose(self.slot, self.side, contact);
        if let Some(mut mesh) = meshes.get_mut(&self.mesh) {
            *mesh = self.rig.mesh(far);
        }
    }
}

pub(crate) fn relaxed(slot: usize, side: usize) -> Mesh {
    Rig::pose(slot, side, None).mesh(false)
}

// Each digit starts at a metacarpal joint in palm space. Three local
// rotations and lengths form a chain, including the thumb's basal joint.
#[derive(Clone, Copy)]
struct Phalanx {
    rotation: Quat,
    length: f32,
}
struct Digit {
    base: Vec3,
    bones: [Phalanx; 3],
}
impl Digit {
    fn fit(points: [Vec3; 4]) -> Self {
        let mut parent = Quat::IDENTITY;
        let bones = std::array::from_fn(|i| {
            let delta = points[i + 1] - points[i];
            let length = delta.length();
            let rotation =
                Quat::from_rotation_arc(Vec3::Y, parent.inverse() * delta.normalize_or(Vec3::Y));
            parent *= rotation;
            Phalanx { rotation, length }
        });
        Self {
            base: points[0],
            bones,
        }
    }
    fn joints(&self) -> [Vec3; 4] {
        let mut p = [self.base; 4];
        let mut rotation = Quat::IDENTITY;
        for (i, b) in self.bones.iter().enumerate() {
            rotation *= b.rotation;
            p[i + 1] = p[i] + rotation * Vec3::Y * b.length;
        }
        p
    }
}

// Grip coordinates in metres: +X is the back of the hand, +Y goes
// from little finger to index, -Z goes from the wrist to the knuckles.
#[derive(Clone, Copy, PartialEq)]
enum Support {
    Handle,
    Stock,
    Shell,
    Ball,
    Firework,
}
struct Grip {
    style: Support,
    origin: Vec3,
    axes: Quat,
    width: f32,
    depth: f32,
    trigger: Option<Vec3>,
}
impl Grip {
    fn for_weapon(c: Contact, side: usize) -> Self {
        let is = |key| c.id == WeaponId::of(key);
        let w = c.frame.translation;
        let mut g = Self {
            style: Support::Handle,
            origin: w + Vec3::new(-0.025, 0.032, -0.055),
            axes: Quat::IDENTITY,
            width: 0.021,
            depth: 0.026,
            trigger: None,
        };
        if is("pistol") || is("future_pistol") {
            g.origin = Vec3::new(0., if side == 0 { 0.117 } else { 0.098 }, -0.055);
            g.width = if side == 0 { 0.016 } else { 0.037 };
            g.depth = if side == 0 { 0.025 } else { 0.045 };
            if side == 0 {
                g.trigger = Some(Vec3::new(0., 0.16, -0.098));
            }
        } else if is("stop_sign") {
            g.origin = Vec3::new(0., w.y + 0.018, 0.);
            g.width = 0.02;
            g.depth = 0.02;
        } else if is("shotgun") || is("sniper_rifle") {
            let rifle = is("sniper_rifle");
            if side == 0 {
                g.origin = Vec3::new(0., -0.08, if rifle { 0.35 } else { 0.27 });
                g.trigger = Some(Vec3::new(0., -0.07, if rifle { 0.289 } else { 0.185 }));
                g.width = if rifle { 0.024 } else { 0.032 };
                g.depth = if rifle { 0.033 } else { 0.04 };
                g.axes = Quat::from_rotation_x(-0.94);
            } else {
                g.style = Support::Stock;
                g.origin = Vec3::new(0., -0.032, if rifle { 0.086 } else { 0.012 });
                g.width = if rifle { 0.026 } else { 0.016 };
                g.depth = if rifle { 0.027 } else { 0.049 };
                g.axes = Quat::from_mat3(&Mat3::from_cols(Vec3::Y, Vec3::NEG_Z, Vec3::NEG_X));
            }
        } else if is("minigun") || is("flamethrower") {
            if side == 0 {
                g.origin = Vec3::new(0., if is("minigun") { -0.15 } else { -0.126 }, 0.401);
                g.width = 0.017;
                g.depth = 0.019;
            } else if is("minigun") {
                g.origin = Vec3::new(-0.119, -0.109, 0.22);
                g.axes = Quat::from_mat3(&Mat3::from_cols(Vec3::Y, Vec3::NEG_Z, Vec3::NEG_X));
            } else {
                g.origin = Vec3::new(-0.15, -0.10, 0.22);
                g.axes = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
            }
        } else if is("rocket_launcher") || is("rpg") || is("pill_launcher") || is("medi_wrench") {
            g.origin = Vec3::new(
                if is("rocket_launcher") { 0.075 } else { 0. },
                if is("rocket_launcher") { 0.077 } else { 0.11 },
                if is("medi_wrench") { -0.06 } else { 0. },
            );
            if is("medi_wrench") {
                g.axes = Quat::from_rotation_x(0.21);
            }
            g.width = if is("rocket_launcher") { 0.027 } else { 0.025 };
            g.depth = if is("rocket_launcher") { 0.035 } else { 0.031 };
        } else if side == 1 {
            g.origin = w + Vec3::new(0.045, 0.04, -0.025);
            g.axes = Quat::from_mat3(&Mat3::from_cols(Vec3::Y, Vec3::NEG_Z, Vec3::NEG_X));
        }
        if c.loading > 0 {
            if is("shotgun") {
                g.style = Support::Shell;
            }
            if is("pill_launcher") || is("rocket_launcher") {
                g.style = if is("pill_launcher") {
                    Support::Ball
                } else {
                    Support::Firework
                };
                g.axes = Quat::from_mat3(&Mat3::from_cols(Vec3::NEG_Y, Vec3::Z, Vec3::NEG_X));
                g.origin = w + Vec3::new(0.019, 0.01, 0.009);
                g.width = 0.033;
                g.depth = 0.033;
                return g;
            }
            // A round carried lengthwise rests across the palm. The pistol
            // magazine stays upright, with the thumb alongside its spine.
            let t = c.loading as f32 / 12.;
            let (axes, radius, offset) = if is("pistol") || is("future_pistol") {
                (Quat::IDENTITY, 0.016, Vec3::new(0.021, -0.041, -0.036))
            } else {
                let radius = if is("shotgun") {
                    0.016
                } else if is("rpg") {
                    0.048
                } else {
                    0.033
                };
                (
                    Quat::from_mat3(&Mat3::from_cols(Vec3::Y, Vec3::NEG_Z, Vec3::NEG_X)),
                    radius,
                    if is("rpg") {
                        // The authored wrist path is below the warhead.
                        Vec3::new(0., 0.16, 0.013)
                    } else if is("shotgun") {
                        Vec3::new(0.013, 0.013, -0.005)
                    } else {
                        // Push the trailing end without entering the drum.
                        Vec3::new(0.018, 0.009, 0.059)
                    },
                )
            };
            g.origin = g.origin.lerp(w + offset, t);
            // Clear the side of the receiver on the way to the ammunition.
            if is("shotgun") {
                let clearance = 4. * t * (1. - t);
                g.origin.x -= clearance * 0.09;
                g.origin.y -= clearance * 0.103;
            }
            g.axes = g.axes.slerp(axes, t);
            g.width = g.width.lerp(radius, t);
            g.depth = g.depth.lerp(radius, t);
        }
        g
    }

    fn wrist(&self, side: usize, slot: usize) -> Vec3 {
        let sign = if side == 0 { 1. } else { -1. };
        let size = HAND_SIZE[slot];
        if self.style != Support::Handle {
            let offset = match self.style {
                Support::Stock | Support::Shell => Vec3::new(-0.054, -self.width - 0.031, 0.079),
                Support::Ball => Vec3::new(-0.089, 0.071, 0.056),
                Support::Firework => Vec3::new(-0.092, 0.064, 0.045),
                _ => unreachable!(),
            };
            return self.origin + offset * size;
        }
        // A shoulder stock continues past the wrist. Keep the cuff
        // to its right and below the comb.
        if self.trigger.is_some() && self.axes != Quat::IDENTITY {
            return self.origin + Vec3::new(0.09 * size, -0.046 * size, 0.076 * size);
        }
        self.origin
            + self.axes
                * Vec3::new(
                    sign * (self.width + 0.033 * size),
                    -0.013 * size,
                    0.092 * size - self.depth * 0.4,
                )
    }
}

pub(crate) const SLEEVE_EXTENSION: f32 = 0.46;
const HAND_SIZE: [f32; 4] = [1., 0.91, 1., 1.30];

mod skin;

struct Rig {
    glove: bool,
    left: bool,
    palm: [Vec3; 4],
    across: Vec3,
    fingers: [Digit; 4],
    thumb: Digit,
    size: f32,
}
impl Rig {
    fn pose(slot: usize, side: usize, contact: Option<Contact>) -> Self {
        let size = HAND_SIZE[slot];
        let sign = if side == 0 { 1. } else { -1. };
        let grip = contact.map(|c| Grip::for_weapon(c, side));
        let free = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let point = |x: f32, y: f32, z: f32| Vec3::new(sign * x, y, z);
        let mut basis = free;
        let mut center = Vec3::ZERO;
        let mut t = 0.;
        let (mut w, mut d) = (0., 0.);
        if let (Some(c), Some(g)) = (contact, grip.as_ref()) {
            t = c.amount as f32 / 6.;
            let inv = c.frame.rotation.inverse();
            basis = free.slerp(inv * g.axes, t);
            center = inv * (g.origin - g.wrist(side, slot)) * t;
            w = g.width;
            d = g.depth;
        }
        if let (Some(c), Some(g)) = (contact, &grip)
            && g.style != Support::Handle
        {
            let mut hand = Self::pose(slot, side, None);
            hand.support(c, g, slot);
            return hand;
        }
        let local = |open: Vec3, closed: Vec3| center + basis * (open * size).lerp(closed, t);
        let r = 0.011 * size;
        let knuckle = local(Vec3::NEG_Z * 0.094, point(w + 1.42 * r, 0., -d * 0.53));
        let palm = [
            Vec3::ZERO,
            knuckle * 0.30 + basis * point(r * t, 0., 0.),
            knuckle * 0.77 + basis * point(r * t, 0., 0.),
            knuckle,
        ];
        let long_gun = contact.is_some_and(|c| {
            c.id == WeaponId::of("shotgun") || c.id == WeaponId::of("sniper_rifle")
        });
        let cradle =
            side == 1 && (long_gun || contact.is_some_and(|c| c.id == WeaponId::of("minigun")));
        let fingers = std::array::from_fn(|i| {
            let y = (1.5 - i as f32) * 0.021 * size;
            let length = [0.081, 0.088, 0.081, 0.067][i];
            let spread = y * 0.22;
            let base = point(0., y / size, -0.092 + if i == 3 { 0.009 } else { 0. });
            let open = [
                base,
                base + point(-0.006, spread * 0.4, -length * 0.47),
                base + point(-0.018, spread * 0.8, -length * 0.78),
                base + point(-0.031, spread, -length * 0.97),
            ];
            let mut closed = [
                point(w + 1.33 * r, y, -d * 0.48),
                point(w + r, y, -d - r),
                point(-w - r * 0.68, y, -d - r * 1.08),
                point(-w - r * 1.3, y, -d * 0.32),
            ];
            if side == 1
                && let Some(c) = contact.filter(|c| {
                    c.id == WeaponId::of("pistol") || c.id == WeaponId::of("future_pistol")
                })
            {
                // Until the magazine clears the heel, keep the finger pads
                // against the front face of the grip.
                let magazine = c.loading as f32 / 12.;
                closed[1].z -= 0.021 * magazine;
                closed[2].z -= 0.021 * magazine;
                closed[3].z = closed[2].z + 0.003;
            }
            // Wrap long rounds in an arc, keeping the pads on the casing.
            if contact.is_some_and(|c| {
                c.loading == 12
                    && !long_gun
                    && c.id != WeaponId::of("pistol")
                    && c.id != WeaponId::of("future_pistol")
            }) {
                let release = contact.map_or(0., |c| c.release as f32 / 12.);
                let radius = w + 1.38 * r;
                for (joint, angle) in closed.iter_mut().zip([0.39_f32, 1.13, 1.91, 2.63]) {
                    let angle = angle * (1. - 0.56 * release);
                    *joint = point(radius * angle.cos(), y, -radius * angle.sin());
                }
            }
            // Keep fingertips alongside the barrel.
            if cradle {
                closed[3] = point(-w - r * 1.6, y, -d - r);
            }
            if i == 0
                && let Some(g) = &grip
                && let Some(trigger) = g.trigger
            {
                let target = g.axes.inverse() * (trigger - g.origin);
                closed[1] = Vec3::new(w + r, target.y, target.z + 0.018);
                closed[2] = Vec3::new(w * 0.75, target.y, target.z - r);
                closed[3] = target + Vec3::new(-0.008, 0., -r);
            }
            Digit::fit(std::array::from_fn(|j| local(open[j], closed[j])))
        });
        // The support thumb lies alongside the pistol, pointing forward.
        let brace = (long_gun && side == 0)
            || side == 1
                && contact.is_some_and(|c| {
                    c.id == WeaponId::of("pistol") || c.id == WeaponId::of("future_pistol")
                });
        let mut thumb = Digit::fit([
            palm[1] * 0.32 + basis * point(-0.007, 0.020, 0.) * size,
            local(
                point(-0.018, 0.049, -0.046),
                if brace {
                    point(w + 1.6 * r, 0.03 * size, d * 0.55)
                } else {
                    point(0., 0.029 * size, d + 1.9 * r)
                },
            ),
            local(
                point(-0.031, 0.062, -0.065),
                if brace {
                    point(w + 1.6 * r, 0.047 * size, 0.)
                } else {
                    point(-w - 1.16 * r, 0.035 * size, d + r)
                },
            ),
            local(
                point(-0.037, 0.068, -0.087),
                if brace {
                    point(w + 1.6 * r, 0.05 * size, -d * 0.58)
                } else {
                    point(
                        -w - 1.5 * r,
                        0.034 * size,
                        if cradle { d + 1.4 * r } else { -d * 0.45 },
                    )
                },
            ),
        ]);
        if let Some(c) = contact.filter(|c| c.release > 0) {
            let mut joints = thumb.joints();
            let release = c.release as f32 / 12.;
            for (i, p) in joints.iter_mut().enumerate().skip(1) {
                *p = p.lerp(
                    local(Vec3::ZERO, point(w + r, 0.02 * i as f32, d + r)),
                    release,
                );
            }
            thumb = Digit::fit(joints);
        }
        Self {
            glove: slot == 1,
            left: side == 1,
            palm,
            across: basis * Vec3::Y,
            fingers,
            thumb,
            size,
        }
    }
    fn curl(&mut self, side: usize, t: f32) {
        let s = self.size;
        let inward: f32 = if side == 0 { -1. } else { 1. };
        let point = |x, y, z| Vec3::new(inward * x, y, z) * s;
        for finger in &mut self.fingers {
            let [a, b, c, d] = finger.joints();
            *finger = Digit::fit([
                a,
                b.lerp(a + point(0.013, 0.029, 0.), t),
                c.lerp(a + point(0.043, 0.022, 0.), t),
                d.lerp(a + point(0.047, -0.009, 0.), t),
            ]);
        }
        let [a, b, c, d] = self.thumb.joints();
        self.thumb = Digit::fit([
            a,
            b.lerp(point(0.032, 0.058, 0.042), t),
            c.lerp(point(0.056, 0.076, 0.031), t),
            d.lerp(point(0.061, 0.082, 0.004), t),
        ]);
    }

    // Contact points are measured from the object in weapon axes. The
    // wrist trails the fingers so the elbow can stay below and behind them.
    fn support(&mut self, c: Contact, g: &Grip, slot: usize) {
        let s = self.size;
        let t = c.amount as f32 / 6.;
        let inv = c.frame.rotation.inverse();
        let origin = g.origin - g.wrist(1, slot);
        let over = matches!(g.style, Support::Ball | Support::Firework);
        let pinch = if g.style == Support::Shell {
            c.loading as f32 / 12.
        } else {
            0.
        };
        let tilt = Quat::from_rotation_x(-0.78 * pinch);
        let local = |p: Vec3| inv * (origin + tilt * p);
        let v = Vec3::new;
        let depth = g.depth + 0.012 * s;
        let bottom = -g.width - 0.016 * s;
        let top = g.width + 0.016 * s;
        let knuckle = if over {
            v(-0.005, top, 0.)
        } else {
            v(-0.006, bottom, 0.).lerp(v(-0.059, 0.011, 0.014), pinch)
        };
        let end = local(knuckle);
        self.across = self
            .across
            .lerp(
                inv * tilt
                    * if over {
                        Vec3::Z
                    } else {
                        Vec3::NEG_Z.lerp(Vec3::Y, 0.35 * pinch).normalize()
                    },
                t,
            )
            .normalize_or(Vec3::Y);
        for (i, p) in self.palm.iter_mut().enumerate() {
            *p = p.lerp(end * [0., 0.33, 0.72, 1.][i], t);
        }
        let blend = |digit: &mut Digit, points: [Vec3; 4]| {
            let rest = digit.joints();
            *digit = Digit::fit(std::array::from_fn(|j| rest[j].lerp(local(points[j]), t)));
        };
        for (i, f) in self.fingers.iter_mut().enumerate() {
            let z = (i as f32 - 1.5) * 0.021 * s;
            let len = [1., 1.09, 1., 0.8][i];
            let mut points = [
                v(-0.006, bottom, z),
                v(depth * 0.83, bottom, z),
                v(depth, -0.01, z),
                v(depth, 0.022 * len, z - 0.006),
            ];
            if over {
                // Stagger the fingertips across the shoulder of the grenade.
                let ball = g.style == Support::Ball;
                let radius = g.width + 0.015 * s;
                points = std::array::from_fn(|j| {
                    let angle = [-0.14, 0.56, 1.27, 2.03][j] * len;
                    let spread = if ball { [1., 1.19, 1.12, 0.79][j] } else { 1. };
                    v(
                        radius * f32::sin(angle),
                        radius * f32::cos(angle),
                        -z * spread,
                    )
                });
            } else if pinch > 0. {
                // Index pad above the shell. The other fingers curl back
                // toward the palm, leaving the thumb free to oppose it.
                let curl = if i == 0 {
                    [
                        v(-0.064, 0.031, -0.009),
                        v(-0.037, 0.042, -0.008),
                        v(-0.012, 0.032, -0.004),
                        v(0.006, 0.025, 0.),
                    ]
                } else {
                    let a = v(
                        -0.059,
                        0.028 - i as f32 * 0.019 * s,
                        0.013 + i as f32 * 0.009,
                    );
                    [
                        a,
                        a + v(0.024, 0.005, 0.012),
                        a + v(0.029, -0.014, 0.024),
                        a + v(0.012, -0.024, 0.02),
                    ]
                };
                for j in 0..4 {
                    points[j] = points[j].lerp(curl[j], pinch);
                }
            }
            blend(f, points);
        }
        let mut thumb = [
            v(-depth - 0.012, -0.015, 0.034),
            v(-depth - 0.004, 0.001, 0.008),
            v(-depth - 0.002, 0.01, -0.026),
        ];
        if over {
            thumb = [
                v(-0.059, 0.026, 0.053),
                v(-0.048, -0.006, 0.041),
                v(-0.029, -0.031, 0.006),
            ];
        } else if pinch > 0. {
            let pad = [
                v(-0.044, -0.041, 0.024),
                v(-0.021, -0.033, 0.009),
                v(0.006, -0.024, 0.),
            ];
            for j in 0..3 {
                thumb[j] = thumb[j].lerp(pad[j], pinch);
            }
        }
        // Keep the basal joint at the heel even when the grip moves the thumb tip.
        let mut joints = self.thumb.joints();
        joints[0] = self.palm[1] * 0.32 + self.across * 0.020 * s;
        for (joint, target) in joints[1..].iter_mut().zip(thumb) {
            *joint = joint.lerp(local(target), t);
        }
        self.thumb = Digit::fit(joints);
    }

    fn mesh(&self, far: bool) -> Mesh {
        if !far {
            return skin::build(self);
        }
        let mut skin = Skin::default();
        let s = self.size;
        let n = 6;
        skin.loft(
            &self.palm,
            self.across,
            &[
                (0.032, 0.026),
                (0.038, 0.026),
                (0.046, 0.021),
                (0.042, 0.015),
            ],
            s,
            n,
        );
        let finger = |skin: &mut Skin, j: [Vec3; 4], width: f32, r: f32| {
            let tip = j[3].lerp(j[2], 0.22);
            skin.loft(
                &[j[0].lerp(j[1], -0.15), j[1], j[2], tip, j[3]],
                self.across,
                &[
                    (width, r),
                    (width, r * 0.97),
                    (width * 0.89, r * 0.86),
                    (width * 0.82, r * 0.78),
                    (width * 0.52, r * 0.49),
                ],
                s,
                n,
            );
        };
        finger(&mut skin, self.thumb.joints(), 0.014, 0.014);

        let [a, b] = [1, 2].map(|i| self.fingers[i].joints());
        finger(
            &mut skin,
            std::array::from_fn(|i| a[i].lerp(b[i], 0.5)),
            0.044,
            0.013,
        );
        skin.finish()
    }
}

#[derive(Default)]
struct Skin {
    points: Vec<[f32; 3]>,
    indices: Vec<u32>,
}
impl Skin {
    fn loft(&mut self, centers: &[Vec3], across: Vec3, radii: &[(f32, f32)], size: f32, n: usize) {
        let start = self.points.len() as u32;
        let mut u = across;
        for (i, &center) in centers.iter().enumerate() {
            let axis = (centers[(i + 1).min(centers.len() - 1)] - centers[i.saturating_sub(1)])
                .normalize_or(Vec3::Y);
            let v = axis.cross(u).normalize_or(axis.any_orthonormal_vector());
            u = v.cross(axis);
            let (a, b) = radii[i];
            for j in 0..n {
                let (sin, cos) = (std::f32::consts::TAU * j as f32 / n as f32).sin_cos();
                self.points
                    .push((center + size * (u * a * cos + v * b * sin)).to_array());
                let x = start + (i * n + j) as u32;
                let y = start + (i * n + (j + 1) % n) as u32;
                let k = n as u32;
                if i > 0 {
                    self.indices.extend([x - k, y - k, x, x, y - k, y]);
                }
                if j > 0 && j + 1 < n {
                    if i == 0 {
                        self.indices.extend([start, y, x]);
                    }
                    if i + 1 == centers.len() {
                        self.indices.extend([start + (i * n) as u32, x, y]);
                    }
                }
            }
        }
    }
    fn finish(self) -> Mesh {
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0f32; 2]; self.points.len()])
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.points)
        .with_inserted_indices(Indices::U32(self.indices));
        mesh.compute_area_weighted_normals();
        mesh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::class::{Class, ClassBuilds};
    use crate::game::viewmodel::{VIEWMODEL_FOV, stand_and_grip};
    use bevy::mesh::VertexAttributeValues;

    #[test]
    fn viewmodel_hands_reach_grips_and_release_when_the_wrist_moves_away() {
        let builds = ClassBuilds::shipped();
        let mut meshes = Assets::default();
        for (slot, class) in [
            (0, Class::Cowboy),
            (1, Class::SocietyLady),
            (3, Class::Strongman),
        ] {
            let rig = builds.rig_for(class);
            for name in [
                "pistol",
                "shotgun",
                "rocket_launcher",
                "stop_sign_held",
                "minigun",
                "sniper_rifle",
                "flamethrower",
                "medi_wrench",
                "rpg",
                "pill_launcher",
            ] {
                let doc = crate::prop::document::parse(
                    &std::fs::read_to_string(format!("assets/default/props/{name}.gpp")).unwrap(),
                )
                .unwrap();
                let hold = doc.hold.for_class(Some(class));
                let weapon = doc.viewmodel.transform(VIEWMODEL_FOV, 16. / 9.);
                let stood = stand_and_grip(&rig, &hold, &weapon, &weapon, default(), None);
                for side in 0..2 {
                    let bone = rig
                        .index_of(rig.anatomy().hand(side).unwrap().chain.tip.unwrap())
                        .unwrap();
                    let mut arm = stood.arms[side].clone();
                    let mut hand = Hand::new(slot, side, &mut meshes);
                    let object =
                        Some((WeaponId::of(name.trim_end_matches("_held")), &hold, weapon));
                    hand.pose_arm(&mut meshes, &rig, &mut arm, object, default(), None);
                    let wrist = &arm[bone];
                    assert_eq!(
                        hand.contact.is_some(),
                        side == 0 || hold.two_handed,
                        "{class:?} {name} {side}"
                    );
                    if let Some(c) = hand.contact {
                        let g = Grip::for_weapon(c, side);
                        let forearm = &arm[rig
                            .index_of(rig.anatomy().hand(side).unwrap().chain.lower)
                            .unwrap()];
                        assert!(forearm.tail.distance(wrist.head) < 1e-5);
                        let knuckles = wrist.rotation * hand.rig.palm[3];
                        if side == 1 && matches!(name, "shotgun" | "sniper_rifle" | "minigun") {
                            let palm = weapon.rotation.inverse()
                                * (wrist.head + knuckles - weapon.translation);
                            assert!(palm.y < g.origin.y, "{class:?} {name} palm above fore-end");
                            assert!((weapon.rotation.inverse() * knuckles).x > 0.);
                        }
                        let joints = hand.rig.fingers[1].joints();
                        let local = joints.map(|p| {
                            g.axes.inverse()
                                * (weapon.rotation.inverse()
                                    * (wrist.head + wrist.rotation * p - weapon.translation)
                                    - g.origin)
                        });
                        assert!(
                            local[0].x * local[3].x < 0. && local[2].z <= -g.depth,
                            "{class:?} {name} {side}: {local:?}"
                        );
                    }
                    let mesh = meshes.get(&hand.mesh).unwrap();
                    let near = mesh.count_vertices();
                    let Some(VertexAttributeValues::Float32x3(points)) =
                        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                    else {
                        panic!()
                    };
                    assert!(points.iter().flatten().all(|f| f.is_finite()));
                    hand.update(&mut meshes, hand.contact, 17.);
                    assert!(meshes.get(&hand.mesh).unwrap().count_vertices() < near / 3);
                    hand.update(&mut meshes, hand.contact, 14.);
                    assert!(hand.far);
                    arm[bone].head += Vec3::Y;
                    hand.pose_arm(&mut meshes, &rig, &mut arm, object, default(), Some(12.));
                    assert!(!hand.far && hand.contact.is_none());
                }
            }
        }
    }
    #[test]
    fn support_pads_meet_the_correct_side_of_each_object() {
        for slot in [0, 1, 3] {
            for name in [
                "shotgun",
                "sniper_rifle",
                "flamethrower",
                "rocket_launcher",
                "pill_launcher",
            ] {
                let id = WeaponId::of(name);
                let doc = crate::prop::document::parse(
                    &std::fs::read_to_string(format!("assets/default/props/{name}.gpp")).unwrap(),
                )
                .unwrap();
                let frame = doc.hold.loose_support_frame();
                for loading in [0, 12] {
                    if loading == 0 && !doc.hold.two_handed
                        || loading > 0 && matches!(name, "sniper_rifle" | "flamethrower")
                    {
                        continue;
                    }
                    let c = Contact {
                        id,
                        frame,
                        amount: 6,
                        loading,
                        release: 0,
                    };
                    let g = Grip::for_weapon(c, 1);
                    let hand = Rig::pose(slot, 1, Some(c));
                    let at = |p| g.wrist(1, slot) + frame.rotation * p - g.origin;
                    let index = hand.fingers[0].joints().map(at);
                    assert!(
                        hand.thumb.base.length() < 0.035 * hand.size,
                        "{name} thumb base left the wrist"
                    );
                    let thumb = at(hand.thumb.joints()[3]);
                    match g.style {
                        Support::Shell => {
                            let untilt = Quat::from_rotation_x(0.78);
                            assert!((untilt * thumb).y < -0.015 && (untilt * index[3]).y > 0.015);
                            assert!(thumb.distance(index[3]) < 0.06);
                        }
                        Support::Stock => {
                            assert!(index[0].y < 0. && thumb.x < 0. && index[3].x > 0.)
                        }
                        _ => assert!(index[0].y > 0. && index[3].y < 0., "{name}: {index:?}"),
                    }
                }
            }
        }
    }

    #[test]
    fn boxing_keeps_the_fist_in_line_with_the_forearm() {
        use crate::common::skeleton::{
            humanoid_seed::{TAUNT_SHADOWBOX, named},
            state::PoseInputs,
        };
        let builds = ClassBuilds::shipped();
        let rig = builds.rig_for(Class::Cowboy);
        let mut meshes = Assets::default();
        for side in 0..2 {
            let mut hand = Hand::new(0, side, &mut meshes);
            let chain = &rig.anatomy().hand(side).unwrap().chain;
            for step in 0..=26 {
                let pose = named(
                    TAUNT_SHADOWBOX,
                    &PoseInputs {
                        seconds: 0.3 + 0.05 * step as f32,
                        ..default()
                    },
                );
                let mut bones = rig.posed_bones(&pose, &Transform::IDENTITY);
                hand.gesture(&mut meshes, &rig, &mut bones, 1., 1.);
                let tip = &bones[rig.index_of(chain.tip.unwrap()).unwrap()];
                let arm = &bones[rig.index_of(chain.lower).unwrap()];
                assert!((arm.rotation * Vec3::Y).dot(tip.rotation * Vec3::Y) > 0.999);
                for f in &hand.rig.fingers {
                    let joints = f.joints();
                    assert!(joints[3].y < joints[1].y);
                }
            }
        }
    }
}
