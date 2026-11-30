# Skeleton files: named lengths, soft joint constraints, natural body posture

The goal is a skeleton built entirely from a file, so that humanoids, animals and aliens are
all data and a later editor can build, connect and constrain one. This document covers the
groundwork, which is built: the file format, soft joint constraints, a natural body posture
(NBP) per rig, and a character editor whose sliders are read from the file. Editing a skeleton's
bones, joints and connections in the editor is later work.

## Where things are

| Piece | File |
| --- | --- |
| The constraint type, its math and its tests | `src/common/skeleton/joints.rs` |
| The file format and `build_rig` | `src/common/skeleton/rig_file.rs` |
| The humanoid | `assets/default/rigs/humanoid.toml`, compiled in by `rig::humanoid_file` |
| The raptor | `assets/default/rigs/raptor.toml` |
| Class builds | `assets/default/classes.toml`, read by `src/common/class_file.rs` |
| The ragdoll's soft response | `Ragdoll::hold_joints` in `src/game/ragdoll.rs` |
| Sliders and the NBP row | `src/character_editor/ui.rs`, `src/character_editor/mod.rs` |

There is no `Proportions` and no humanoid built in Rust. `humanoid(build)` builds the compiled-in
`humanoid.toml`; `ClassBuilds::skeleton(build)` builds whichever rig file the build names, a
pack's own `rigs/humanoid.toml` included. The default pack's file and the compiled-in copy are the
same file, so they cannot drift.

## The file format

`rigs/humanoid.toml`'s header documents it for people editing the file. In short:

```toml
sole = 0.08            # the lowest bone end's height off the floor, meters at scale 1

[[lengths]]
name = "leg"
length = 0.9804409     # meters at scale 1

[[constraints]]
name = "knee"
flex = { hard = [-137.5099, 2.8648], soft = [-120.0, 0.0], center = -47.0 }

[[bones]]
name = "thigh.l"
parent = "pelvis"
at = 0.0                                                    # absent: 1, the parent's tail
offset = { length = "hip_width", along = [-1.0, 0.0, 0.0] } # or [x, y, z] meters
direction = [-0.03, -1.0, 0.0]
length = { of = "leg", share = 0.5 }                        # or a name: length = "foot"
thickness = [0.22, 0.22]
girth = 1.0                                                 # share of the build's girth (default 1)
belly = 0.0                                                 # share of the build's belly (default 0)
region = "legs"
constraint = "hip"
profile = "thigh"
```

How each part works:

- **A bone has no literal length.** It names a length, or a share of one. A share lets the
  bones of one limb grow together: the humanoid's upper arm, forearm and hand are 0.45, 0.40 and
  0.28 of `arm`, so the Arm slider lengthens all three. Several bones naming one length also grow
  together: the raptor's three tail bones name `tail_segment`.
- **An offset may name a length**, so the humanoid's and raptor's hip widths are sliders.
- **Height is a result.** `Skeleton::height` is the crown's height at rest. The loader drops a
  build taller than `TALLEST_CLASS_HEIGHT` (with 0.1 mm of slack for rounding), measured on the
  built rig.
- **A build** is `rig` (default `humanoid`), `scale` (multiplies every length, offset, thickness
  and the sole), `girth`, `belly`, and `[lengths]` overriding the file's by name, in meters at
  scale 1. `classes.toml` states only what differs from the default.
- **`[measures] arm`** is a limb, whose reach is an arm-length, or `{ length = "arm" }`. The
  humanoid uses the length because a hold's carry is in shoulder-to-wrist lengths, and its arm
  bones add up to more than that (the hand overlaps).
- **Constraints are degrees from rest in the bone's own frame.** `flex` is about local X
  (positive swings the tail forward), `abduct` about local Z (positive away from the midline; on
  the midline, to the body's right), `twist` about the bone's length. An axis left out is held at
  rest. Absent `soft` is the hard stops; absent `center` is rest. Load refuses
  `hard[0] <= soft[0] <= center <= soft[1] <= hard[1]` out of order, a hard range that leaves out
  rest, and a name nothing defines.
- **Left and right share a constraint.** Each bone's local X points roughly along world +X
  whichever side it is on, so a rotation about local Z swings a left bone outward and a right
  bone inward. `build_rig` mirrors the abduct axis for a bone whose midpoint is right of center
  (`JointConstraint::mirrored`), so the file's "outward" holds on both sides.

### Conversion of the humanoid

`humanoid.toml` and the class builds were checked against the old Rust builder for every class,
bone by bone, before it was deleted: every head and tail matched within 0.0004 mm except the
clavicle. The old clavicle dropped a fixed 0.01 of the height over a run that depends on the
build's shoulder width, so its slope differed per class. A file direction is shared, so the
clavicle now slopes at 1 in 12 for every build, and `shoulder` is its length. On the default build
this is the old geometry. On the widest builds (Civilian, Heavy) the shoulder joint sits up to
about 1 cm lower. An exact alternative put a 2 cm gap between the clavicle and the upper arm; the
ragdoll then compressed the clavicle under a hard throw, so it was dropped.

## The constraint model

`JointConstraint` has three `JointAxis { hard, soft, center }`, in radians, as a `Bone` holds them
(abduct already mirrored).

- **Swing is read as two angles.** The tail's direction in the rest frame gives the rotation from
  rest; its axis times its angle, split onto X and Z, is `(flex, abduct)`. The allowed region is
  four quarter-ellipses, one per sign pair, with semi-axes from the matching stops. Two equal axes
  are exactly the old cone, projection included.
- **A hinge is read in its plane.** With abduct held, flex is the angle in the YZ plane, so motion
  off the plane is removed rather than limited, as the old hinge did. A joint with only abduct is
  read in the XY plane.
- **Hazards kept from the old code.** Straight down (`-Y`) has no swing axis and picks `+Z`. A
  hinge clamps around the circle, so an angle driven past a stop does not wrap to the far stop.
- **`depth`** is 0 inside the soft region and 1 at or past the hard edge, measured along the ray
  from rest through the direction.
- **Twist is stored and not enforced.** The ragdoll has two points per bone and IK solves
  directions, so neither can see a bone's roll. Enforcing it needs a third point or an
  orientation per bone in the ragdoll.

### The ragdoll's response by zone

| Zone | Response |
| --- | --- |
| Inside the soft region | Damping: the bone's direction relative to its parent is eased `SOFT_DAMPING` (5%) per tick toward where it was last tick. |
| Between soft and hard | A spring toward the center: from `SOFT_SPRING[0]` (2%) per tick at the soft stop to `SOFT_SPRING[1]` (30%) at the hard one, by depth squared. |
| At or past hard | The projection, as before. |

The spring and the damping shape the direction a joint is headed toward. The joint still moves
only `LIMIT_RELAXATION` of the way there per pass, as before: an earlier version re-projected onto
the hard stop after easing, which snapped limits and made more corpses restless. The shares are
per tick and converted per pass (`per_pass`), so changing `SOLVER_ITERATIONS` does not retune them.
Their momentum goes through the same return as the hard limits', which `shift` takes back.

There is no spring toward the center inside the soft region, deliberately. A spring active on
every bone every tick is a force that does not die out as the corpse settles, and the ragdoll's
documented failures (corpses crawling, never sleeping) come from exactly that kind of force.
Damping only removes energy.

Measured with `survey_restless_corpses` at 600 seeds per shipped map:

| Build | Restless of 1,800 |
| --- | --- |
| Base commit | 2 (1 still moving fast) |
| New constraints, spring and damping off | 1 (1 moving fast) |
| New constraints, spring and damping on | 1 (0 moving fast) |

`every_corpse_settles_however_it_lands` (forty drops) and `a_joint_past_its_soft_stop_springs_back`
pass; the second fails with the spring off.

### IK

FABRIK, a clip's `LookAt` and the digitigrade solver clamp to the hard stops. Starting FABRIK from
the natural posture instead of its arc bowed toward the pole is not done; see the checklist.

## Natural body posture

The NBP is each constraint's center, so there is one source. `RigFile::natural_pose` sets every
joint to `JointConstraint::center_rotation` (flex and abduct, then twist about the bone). The
character editor's **Natural Body Posture** row, directly under A-Pose, shows it.

### Humanoid (NASA)

From NASA-STD-3000, Vol. I, §3.3.4.3, as I read the figures:

| Figure | Reading | Center |
| --- | --- | --- |
| 24° (±5) | Head forward of the body's vertical | neck flex 9.6°, head flex 14.4° (the look pass's 0.4 / 0.6) |
| 36° (±19) | Shoulder flexion | shoulder flex 37°, abduct −21.5°: the upper arm 36° forward and about 20° out, from the A-pose's 45° out |
| 122° (±24) | Elbow, interior | elbow flex 58° |
| 128° (±7) | Trunk to thigh | hip flex 52° |
| 200° (±10) | Between the thighs | hip abduct 8° |
| 133° (±8) | Knee, interior | knee flex −47° |
| 111° (±6) | Shin to foot | ankle flex −21° |
| 49° (±20), 39° (±11) | Front view, arms | not used; the 20° of shoulder abduction is my estimate from the figure |
| 126°, 114°, 92°, 12°, 9° | Top and front views | not used: thigh and arm angles in plan, forearm twist, toe-out |

These readings should be checked against the standard's text. The ± values are the spread
across the people measured, not a range of motion, so they set no stops. The soft stops are my
estimate of a comfortable range, inside the old hard stops, which are unchanged.

`the_humanoids_natural_posture_is_nasas` checks the result: knees forward with a 47° bend, hands
in front of the chest, upper arms nearer vertical than the A-pose, head tipped forward.

### Raptor

The opisthotonic pose of fossil theropods and film raptors: neck flex −35°, head −20°, each tail
joint +12°, the arms folded (shoulder −15°, elbow +30°, wrist −40°), and the legs crouched (hip
+20°, knee −25°, hock +20°, ankle −15°, which keeps the foot flat). The tail and the three arm
joints have constraints of their own so each can have its own center.

The raptor has two neck-side bones, so its S-curve is the neck drawn back and the head with it. A
real S needs `neck.1`–`neck.3` naming one `neck_segment` length. That renames `neck`, which
`raptor_seed` and the raptor's clips key on, so it is left for later.

`the_raptors_natural_posture_is_drawn_back` checks the head is drawn back, the tail raised and the
legs crouched.

## The character editor

The Proportions tab shows the built height (read-only), a Scale slider, a slider per length the
rig file names (in centimeters at the build's scale, read as words from the length's name), then
Girth and Belly. One code path serves every rig.

## Checklist

1. **Constraint model.**
   - [x] `JointConstraint` with `flex` / `abduct` / `twist`; swing as two angles; quarter-ellipses;
         hinges in their plane; the ±π and straight-down cases.
   - [x] Old cones and hinges reproduced; `joints.rs` tests ported.
2. **File format.**
   - [x] `sole`, `[[lengths]]`, `[[constraints]]`; bones take `length` (a name or a share),
         `at`, `offset`, `direction`, `girth`, `belly`, `constraint`; load refuses unknown names
         and stops out of order.
   - [x] `raptor.toml` converted. Its three tail bones now share one length, which moved the tail
         tip under 2 mm; its four written flinch clips were rebaked (float-level changes).
   - [x] Builds are `rig`, `scale`, `girth`, `belly`, `[lengths]`; `group` and `scales` are gone.
3. **Humanoid as a file.**
   - [x] `humanoid.toml`, checked against the old builder for every class (see above), and the
         builder, `Proportions` and the `joints.rs` table deleted.
   - [x] `classes.toml` converted. `Build::stocky()` and `Build::lanky()` are the old test builds.
4. **Character editor.**
   - [x] Sliders read from `lengths`, plus scale, girth and belly; height read-only.
   - [x] Natural Body Posture row under A-Pose.
5. **NBP centers.**
   - [x] Humanoid centers from NASA-STD-3000 as read above.
   - [x] Raptor opisthotonic centers.
   - [x] Tests: rest inside every hard range and center inside every soft range (enforced by
         load), and each rig's posture checked.
   - [ ] Check the NASA readings against the standard's text, especially the front and top views.
6. **Soft response in the ragdoll.**
   - [x] Damping inside soft, a rising spring between soft and hard, projection at hard; per-tick
         shares; momentum returned as before.
   - [x] Soft stops for both rigs; restlessness surveyed against the base commit.
   - [ ] Tune `SOFT_SPRING` and `SOFT_DAMPING` by eye in a match.
7. **Later.**
   - [ ] FABRIK started from the NBP, kept only if `every_rig_clip_reaches_its_targets` and the
         digitigrade tests hold.
   - [ ] Twist enforced in the ragdoll (a third point or an orientation per bone).
   - [ ] A raptor neck of three segments for a real S-curve.
   - [ ] Editing bones, joints and connections in the character editor.
