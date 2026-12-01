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
| Class builds | `assets/default/bodies/<class>.toml`, read by `src/common/class_file.rs` |
| The ragdoll's soft response | `Ragdoll::hold_joints` in `src/game/ragdoll.rs` |
| Sliders and the NBP row | `src/character_editor/ui.rs`, `src/character_editor/mod.rs` |
| The constraint display | `src/character_editor/constraints.rs` |

There is no `Proportions` and no humanoid built in Rust. `humanoid(build)` builds the compiled-in
`humanoid.toml`; `ClassBuilds::skeleton(build)` builds whichever rig file the build names, a
pack's own `rigs/humanoid.toml` included. The default pack's file and the compiled-in copy are the
same file, so they cannot drift.

## The file format

`rigs/humanoid.toml`'s header documents it for people editing the file. In short:

```toml
sole = 0.08            # the lowest bone end's height off the floor, meters at scale 1
clips_from = "humanoid" # optional: another rig whose clips play where this one has none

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

- **`clips_from` borrows another rig's clips.** Where the rig has no clip of its own for a state,
  a taunt or a flinch, it plays the named rig's, matched to its bones and limbs by name; a track
  naming a bone or limb it lacks does nothing. `humanoid` is the shared clips under no folder, and
  a rig borrowing them also falls back to the humanoid's pose functions. **Save Rig as New** sets
  it to the rig copied, so a copy moves before it has clips of its own. A rig may not name itself.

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
  scale 1. A body file states only what differs from the default.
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
- **Twist is posed by the natural posture and enforced by the ragdoll.** A rig file states it as
  positive toward the midline, mirrored on the right as abduct is. The ragdoll's two points per
  bone cannot see a roll, so each jointed bone carries its twist from its joint's rest as an angle
  of its own (`Roll` in `src/game/ragdoll.rs`): seeded from the death pose (`joints::twist_of`),
  stepped under Verlet as a point is, and answered by zone as the swing is (below), in the same
  per-tick shares. A bone's frame, which its children's limits are measured in, is its shortest
  swing from rest and then that twist within its hard stops. A third point per bone was passed
  over: it would add mass and collision to every bone, renumber every point, and still be turned
  only by its own constraints.
- **Only a hinge turns a roll.** A knee or elbow bent out of its plane turns its parent's twist
  toward that plane, by `ROLL_FOLLOWS` (half per pass) of the sine of its azimuth off the side it
  folds to times how bent it is, so a straight limb says nothing. Without it the twist a body died
  with froze each knee's plane, and restless corpses in the survey went from 1 to 11 of 1,800; with
  it, 4 of 3,600 before and after. The root's roll is still seeded once and never turned, and a
  hinge hanging from the root turns nothing, so no roll is read back into the root's frame.
  IK solves directions and still cannot see a roll.

### The ragdoll's response by zone

| Zone | Response |
| --- | --- |
| Anywhere | Damping: `damping` (5%) of the bone's turn against its parent taken away per tick. |
| Between soft and hard | A spring toward the soft stop, as a change of speed: `(nearest soft direction − direction) × s` per tick, with `s` from `spring[0]` (0.04) at the soft stop to `spring[1]` (0.6) at the hard one, by depth squared; and more damping, `spring_damping` (0.5) of the spring's critical damping. |

The three values are the rig file's `[ragdoll]` (`RagdollTuning`), each defaulting to the figure above, so the raptor can be tuned apart from the humanoid.
| At or past hard | The projection, in every solver pass. |

The twist is driven the same way, on its `Roll`.

**The spring and damping change velocities, once a tick** (`Ragdoll::drive_joints`), after the
positions are final. An earlier version moved positions toward the target each pass, and the
velocity that move left behind carried the joint through its range: with the spring doubled, a
thigh twisted past its soft stop swung through its center to the far soft stop. As velocities,
the damping works against the spring wherever the joint is. The spring pulls toward the soft stop,
not the center, so it starts at nothing there; a pull toward the center jumped from nothing to
`0.04 × (soft − center)` at the boundary.

The spring fades as the corpse grows drowsy (`DROWSY_AFTER`), since a joint the floor will not
let reach its soft stop otherwise rolls the body over for good; the damping stays.

**A joint never turns the whole body** (`Ragdoll::take_back_turn`). A joint acts on its child
alone, so each projection and each spring kick added angular momentum to the body: a body
floating with no gravity in a contorted pose spun itself up until 93% of its motion was rigid
rotation, and a stop-sign kill spun a body up to 2.5 turns on the floor. After each joint pass,
and after the spring kicks, the turn they gave the body about its center of mass is taken back by
turning every point together, which changes no length or joint angle. Pushing back on each parent
directly did conserve it, but sent short parents like the pelvis flying. The inertia is padded by
`TURN_BACK_PADDING` (1% of its trace) on each axis, or a torn-off straight leg is spun like a drill
about its length. Once the corpse is drowsy, the spring kicks' turn is taken back about the
vertical alone: turning a lying body back about a level axis pressed it into the floor and walked
it across the room. The kicks' net push is taken back off the whole body too, for the same reason.

Measured with `survey_stop_sign_kills` (360 kills: eight facings, three heights, three offsets,
standing, running three ways and critical) and `survey_restless_corpses` at 600 seeds per map:

| Model | Mean / worst spin (turns) | Mean / slowest settle (s) | Restless of 1,800 |
| --- | --- | --- | --- |
| Moves toward the center, spring `[0.02, 0.3]` | | | 1 |
| Moves toward the center, spring doubled | 0.59 / 2.56 | 3.0 / 6.6 | 4 |
| Moves toward the soft stop | 0.57 / 2.52 | 3.1 / 6.7 | 5 |
| Velocities, joints turn the body back | 0.13 / 0.69 | 2.8 / 5.8 | 4 |

`a_contorted_body_untangles_without_spinning` floats each rig with every joint halfway from its
soft stop to its hard one and fails if its angular momentum passes a tenth of its total motion;
the position model reached 93%. `stop_sign_kills_settle_without_spinning` checks a fifth of the
kills for under a turn and asleep within 8 s; the position model spun one 1.28 turns.

### IK

FABRIK, a clip's `LookAt` and the digitigrade solver clamp to the hard stops. FABRIK starts
from the natural posture, swung whole about the chain's base so its tip points at the target, and
from the arc bowed toward the pole only when that falls short (the raptor's raised tail lifted
high). `a_tail_swung_about_its_base_keeps_its_natural_bend` checks the first.

## Natural body posture

The NBP is each constraint's center, so there is one source. `RigFile::natural_pose` sets every
joint to `JointConstraint::center_rotation` (flex and abduct, then twist about the bone). The
character editor's **Natural Body Posture** row, directly under A-Pose, shows it.

### Humanoid (NASA)

From NASA-STD-3000, Vol. I, §3.3.4.3, Figure 3.3.4.3-1 (Skylab, 12 subjects, means with standard
deviations), redrawn as Figure 4.3-2 of the Human Integration Design Handbook (NASA/SP-2010-3407).
Neither document says what each arc measures, so the readings come from where each arc sits in the
drawing. One sentence is explicit: the feet are tilted about 111° to a line through the torso.

| Figure | View | What it measures | Center |
| --- | --- | --- | --- |
| 24° (±5) | side | Head from the body's vertical | neck flex 9.6°, head flex 14.4° (the look pass's 0.4 / 0.6) |
| 36° (±19) | side | Upper arm forward of the trunk's vertical | shoulder flex 29.2° and abduct −5.4° give 36° and 39° as seen |
| 39° (±11) | front | Upper arm out from the midline | (as above) |
| 49° (±20) | front | Upper arm to the level forearm, at the elbow | not used; 49 + 39 is about 90, so it agrees |
| 122° (±24) | side | Elbow, interior | elbow flex 58° |
| 128° (±7) | side | Trunk to thigh, interior | hip flex 51.6° and abduct 7.4° give 52° and 12° as seen |
| 12° (±6) | front | Thigh out from the midline | (as above) |
| 200° (±10) | front | Knee, measured on the outside: the shin comes back 20° toward the midline | hip twist −22° (turned out), which with the knee's bend gives 19.5° |
| 133° (±8) | side | Knee, interior | knee flex −47° |
| 111° (±6) | side | Shin to the sole | ankle flex −21° |
| 10°, 15° (±2) | side | Line of sight below horizontal in 1 g, and a further 15° in microgravity | not a joint |
| 126°, 92°, 114°, 9° | top | Upper arm from the rear midline, elbow seen from above; 114° and 9° unresolved | not used |

`the_humanoids_natural_posture_is_nasas` measures each of these as the figure does: projected onto
the side or front plane where the figure is.

The figure's angles are means measured separately, and they are not all consistent with each other.
Its forearms are level and cross in front of the body. With a 122° elbow and the upper arm at 36°
and 39°, turning the upper arm inward tips the forearm down instead. The STS-57 report (Mount et
al., NASA/TM-2003-104805, Table 1) lists the same posture with a 90° elbow flexion and 86.6° of
medial shoulder rotation, which would cross the forearms, but disagrees with the figure elsewhere
(hip abduction 18.5° against 12°). The figure is the primary source, so the elbow stays at 122°.
The shoulder is turned inward 10°, which leaves the forearm 6° inward of straight ahead and 9° below
level.

The ± values are the spread across the people measured, not a range of motion, so they set no
stops. The soft stops are my estimate of a comfortable range, inside the old hard stops, which are
unchanged. The shoulder and hip have twist axes now (±90° and ±45° hard), which only the natural
posture reads.

### Raptor

The opisthotonic pose of fossil theropods and film raptors, with the neck an S as Jurassic Park
draws it: the neck's base drawn back past vertical, the segments above it curving forward and the
head tipped down at the end, each tail joint +12°, the arms folded (shoulder −15°, elbow +30°,
wrist −40°), and the legs crouched (hip
+20°, knee −25°, hock +20°, ankle −15°, which keeps the foot flat). The tail and the three arm
joints have constraints of their own so each can have its own center.

The neck is three bones, `neck.1`–`neck.3`, each naming one `neck_segment` length (0.12693 m),
laid along one direction so they rest as one straight neck. Each has its own constraint so each
has its own center:

| Joint | Flex center | Flex soft | Flex hard | Abduct soft, hard |
| --- | --- | --- | --- | --- |
| `neck_base` (`neck.1`) | −33° | −35° to 8° | −36° to 10° | ±8.3°, ±13.4° |
| `neck_middle` (`neck.2`) | 10° | −7° to 13° | −8° to 15° | ±8.3°, ±13.4° |
| `neck_top` (`neck.3`) | 12° | −7° to 13° | −8° to 15° | ±8.3°, ±13.4° |
| `head` | 10° | −25° to 20° | ±28.6° | ±15°, ±28.6° |

The three segments' hard stops add up to −52° to 40° of flex and ±40° of abduct, near what one
neck bone with ±40° allowed. Three bones each allowed ±40° would let the neck fold back on itself.
With the upper two stopped at −5°, one of `every_corpse_settles_however_it_lands`'s forty raptor
drops lay with its neck bent back against those stops and did not settle in 30 s; at −8° all
forty settle.

The base bends back further than it bends forward and the upper two the other way, so each center
stays inside its soft stops while the hard ranges still hold rest. At rest the neck leans 23°
forward of vertical, so the base's −33° leans it 10° back of vertical. The head's tip ends about
3 cm higher and 15 cm further back than at rest.

`raptor_seed` states a neck turn once and sets a third of it on each segment. The raptor's clips
key each segment with a third of what the one neck had (each Euler angle divided by three). The
three segments rest in one frame, so this composes to the old turn exactly for a turn about one
axis and closely for a small turn about several. The look shares the
neck's 0.4 of the pitch and the twist its 0.25 equally among the segments.

`the_raptors_natural_posture_is_drawn_back` checks the S: the base leans back of vertical, the
base bends back from rest while the two segments and the head above it bend forward, and the
head ends higher and further back. It also checks the tail is raised and the legs crouched.

## The character editor

The Proportions tab shows the built height (read-only), a Scale slider, a slider per length the
rig file names (in centimeters at the build's scale, read as words from the length's name), then
Girth and Belly. One code path serves every rig.

**Joint constraints** are drawn over the body in the View, for the joint picked under **Joint
constraints** and, with **Show all constraints**, faintly for every other. **Show bones** draws
each bone as a cyan line from head to tail.

| Mark | What it shows |
| --- | --- |
| Yellow cone or slice | Where the bone may point within the hard stops |
| Green cone or slice | Within the soft stops |
| Gray circle | A hinge's plane |
| Black line | The joint's center, the natural posture |
| White line | Where the bone points now |
| Ring half way down the bone, square to it | Its twist: yellow hard and green soft slices, a black tick at the center and a white one at the twist it has now |

A swing's cone is walked round its edge (`JointConstraint::edge`), so it is lopsided as the four
quarter-ellipses are, and its edge is where the solver stops
(`a_swings_edge_is_where_its_hard_stops_hold`). Each mark is placed in the frame the solver
measures in: the parent as posed, turned by the bone's rest, at the bone's head. In the natural
posture every black line lies along its bone
(`in_the_natural_posture_every_center_line_lies_along_its_bone`).

Three cameras stacked over the View draw the hard regions, then the soft ones, then the lines and
bones, each on a layer of its own (`CHARACTER_HARD`, `CHARACTER_SOFT`, `CHARACTER_MARKS`) and
clearing depth, so the body hides none of it and green always lands on yellow. The Silhouette
draws none of it. The marks are rebuilt only when the body's constraints change, so dragging a
length slider rebuilds nothing.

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
   - [x] Constraints drawn over the body: hard and soft regions, twist rings, center and current
         lines, bones; the picked joint bright and, with Show all, the rest faint.
5. **NBP centers.**
   - [x] Humanoid centers from NASA-STD-3000 as read above.
   - [x] Raptor opisthotonic centers.
   - [x] Tests: rest inside every hard range and center inside every soft range (enforced by
         load), and each rig's posture checked.
   - [x] NASA readings checked against the figure, the HIDH redraw and the STS-57 table; the
         shoulder's abduction, the hips' abduction and the knee's frontal angle were corrected,
         and the shoulder and hip got twist centers.
6. **Soft response in the ragdoll.**
   - [x] Damping, a rising spring between soft and hard, projection at hard.
   - [x] Spring and damping as velocities, toward the soft stop; joints' turn of the whole body
         taken back.
   - [x] Soft stops for both rigs; restlessness surveyed against the base commit.
   - [ ] Tune `[ragdoll]` by eye, with the character editor's Drop test.
7. **Later.**
   - [x] FABRIK started from the NBP, kept only if `every_rig_clip_reaches_its_targets` and the
         digitigrade tests hold.
   - [x] Twist enforced in the ragdoll: an angle per bone, hard, soft and damped as the swing
         is, and turned by a hinge bent out of its plane. Restlessness surveyed against the base
         commit over 3,600 seeds.
   - [x] A raptor neck of three segments for a real S-curve. The eleven hand-edited clips' neck
         tracks were split into thirds; the four flinches were rebaked.
   - [ ] Editing bones, joints and connections in the character editor: planned in
         [character-editing.md](character-editing.md).
