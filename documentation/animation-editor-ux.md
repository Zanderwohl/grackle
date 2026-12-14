# The animation editor's layout, revised

The first cut of the animation editor (`src/anim/`) had every piece of data
reachable, and almost none of it reachable from where you were already
looking. This is the plan for the second cut, and the checklist for it. Tick
items as they land; anything struck out was decided against, with why.

## What was wrong

1. **One row, two selections, two places.** A track was picked in the right
   dock's Track tab; its keys on the bottom strip. The strip's row labels did
   nothing, and picking a key did not pick its track.
2. **Things read together were on sibling tabs.** A key's numbers mean nothing
   without its track's space and unit, but Track and Key were two tabs of one
   dock. The clip's length, clock and looping — which set the ruler — were in
   the left panel, as far from the ruler as the window allows.
3. **The source toggle is global, drawn as local.** It decides what Save,
   Undo and the dirty marker mean, and sat at the top of one tab.
4. **Problems are a tab you open once you already suspect something**, and
   name tracks by index while the strip names them by bone.
5. **Scene was nearly empty, and there was no transport** —
   `TimelineCursor::playing` existed and nothing read it.

## The shape it is going to

**One selection, one inspector, and the strip as the main surface.**

```
┌ File  Mode │ deploy — rocket_launcher.gpp* │ Preview: [Mercenary ▾] ─────────┐
├──────────────┬──────────────────────────────────────────┬────────────────────┤
│ LIBRARY      │                                          │ INSPECTOR          │
│ ▾ Weapon     │            four viewports                │ ▸ Clip   deploy    │
│   deploy  ●  │                                          │ ▾ Track  Weapon    │
│   + fire     │                                          │     space · unit   │
│ ▾ Body       │                                          │ ▾ Key @ 0.000      │
│   idle    ●  │                                          │     axes, ease     │
│   run_fwd ○  │                                          │                    │
├──────────────┴──────────────────────────────────────────┴────────────────────┤
│ ▶ ⏸  0.213 / 0.45 s   Length · Clock · Loops   Snap        [+ Track ▾]      │
│ ● ⚠ Weapon       │──◆──────────────◆───────────────────────────────────────  │
│ ●   Weapon turn  │──◆───────◆──────────────────────────────────────────────  │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Left — Library.** Replaces the Clips tab *and* the source toggle: one tree
  grouped by where a clip is saved. Picking a clip picks its source. Body
  states all listed, with whether each is data or still a built-in function;
  the names the game asks for (`deploy`) offered as placeholders. Right-click:
  rename, duplicate, delete, revert-to-built-in.
- **Bottom — the strip is the track editor.** A transport row (play, pause,
  time, the clip's length/clock/looping, snap). Track headers are controls:
  click selects the track, a toggle for `enabled`, a badge when a problem
  names that track. Reordering, because order matters for `Compose`.
- **Right — one Inspector**, stacked Clip → Track → Key sections, shown as deep
  as the selection reaches. A key is always shown under its track's space and
  unit. Fields with no home before live here: `note`, `pole`, a key's time.
  Problems shown inline in the section they belong to.
- **Scene goes away**: the figure picker moves onto the menu bar, because
  checking a parametric clip on another build should be one click.

## Rules that fall out of it

- **Picking a key picks its track.** The selection is one thing; the track is
  the key selection's first track whenever there are keys picked, and only
  free-standing when none are.
- **A multi-key edit writes only what changed**, never the first key's whole
  `to` across the others — a selection spanning a rotation and a position
  would otherwise write degrees into meters. Only keys of the same kind
  (angles or places) as the first are written to.
- Display text through `get!` — including track row names and Problems.
- **The UI is not a tutorial.** It shows current state ("No track picked."),
  never how to use it ("Click a track's name…"). Menu items and buttons name
  the action.

## Notes from implementation

- `follow_the_document` used to re-frame the strip whenever `AnimEditor`
  changed — and the panels' mutable borrow marks it changed every frame. It
  now re-frames when *which clip is picked* changes, tracked in a `Local`.
- `K` with no keys picked keys the picked track; with no track picked either,
  every track, as before.
- The Track tab's list of tracks is gone: the strip's headers are the list.
- **Track headers are egui, painted over the Bevy strip's names column.** A
  header is a checkbox, a name, a warning and a context menu — controls, which
  Bevy UI has none of. The strip's own input never reads the names column, so
  the two cannot both answer a click. The Bevy row labels were removed.
- **The transport is egui too**, framed at the top of the reserved bottom
  panel; the Bevy strip is whatever is left under it.
- `AnimPanels::egui_wants_pointer` is now "egui is using the pointer, or a
  non-background layer (menu, combo list, context menu) is under it". It was
  `egui_wants_pointer_input`, which is true over any panel while no button is
  held — including the strip — so the wheel never reached the timeline.
- `Clip::problems` returns `ClipProblem { track, message }`, with messages
  from `[anim.problem]`, so the strip can badge the row a problem is about.
- Playback: `Space` or ▶. A one-shot holds its last frame and stops; play on a
  finished one restarts it; scrubbing stops playback. A stride clip plays at
  one stride a second.
- Library: picking a clip picks its document (`AnimEditor::source`). Body
  states with no clip are listed as built-in with a `+` to animate one;
  right-click a body clip to revert it. Prop clips: rename, duplicate, delete;
  the game's played names (`game::held::DEPLOY`) offered until they exist.
- The Scene tab is gone; the figure picker is on the menu bar, after a label
  naming the clip and the document Save writes.

- **Add track** is a menu with submenus: *Bone* lists every bone of the rig
  and *Reach* every limb, so a track is made already pointing at what it
  drives. Body, Weapon and Weapon turn are plain items. `ChainRef::ALL` is the
  one list of limbs.

- **Check a symbol is really in egui's fonts before using it.** The Library
  first marked rows ● and ○; `emoji-icon-font` maps U+25CF to glyph 0, so ●
  drew as the missing-glyph box while ○ was fine. Having an entry in a font's
  character map is not the same as having a glyph. The markers were dropped; a
  built-in state is told apart by being dimmed and carrying a `+`.

- **Staging the figure** (`prop::figure::FigureStage`, menu bar, animation
  editor only): *Holding* off hides the prop and leaves the hands to the
  pose — a body holding nothing. *Grid Frame* chooses what stays still: the
  **Weapon** (grip at the origin, body hung off it — right for weapon clips)
  or the **Floor** (feet at the origin; the weapon placed off the animated
  chest, then moved by whatever the clip did to it — what a body clip looks
  like in a match). The modeling surface always reads the default.

- **A body clip is previewed through its state's corrections**
  (`ik::correct_for_state`, shared with `finish_pose`): duck, then plant the
  feet. Without them the idle's settle — which lowers the hips — moved the
  whole body, feet and all, and read as the feet floating. The port itself was
  exact: the ported idle and `idle_pose` give the same root offset at the same
  time. `FigureCorrections` carries the state; only the Body source sets it.

## Third revision: editing in the viewport

- **Handles on the key under the playhead.** With a track picked and the
  playhead on one of its keys, the viewport shows arrows (point tracks) or rings
  (rotation tracks) at what the key moves; dragging writes that key, one undo
  step. Picking a single key moves the playhead to it, so the handles appear.
  A key under the playhead takes a press before the playhead does, and a press
  on the ruler jumps the playhead to the pointer before scrubbing.
  The mapping is `play::track_handles`, built while the figure is posed, so a
  handle is where the game puts the target.
- **A right-click menu on the lanes.** Empty spot: Add Key, Paste. On a key:
  Duplicate, Copy, Paste, Delete. Copy writes TOML to the system clipboard;
  Paste reads it when the menu opens and is offered only for a track of the same
  kind. The lanes are Bevy UI, so the right click is read from egui's input and
  the menu is an `egui::Popup` at the pointer.
- **The prop's name on the menu bar opens the prop Library**, so a weapon's
  clips are edited without going back to the prop editor.
- **A First-Person layout.** The free camera's label steps through four views,
  the free camera alone, and, in the prop and animation editors, the free
  camera with the prop as the viewmodel frames it in the top right third. The
  eye is placed from the weapon's place before any clip moves it, so a kick or a
  reload moves the weapon across that view as it does in a match.

### Checklist
- [x] Move arrows for effector, look-at, weapon and root keys; rings for bone and
      weapon rotation keys.
- [x] Lane menu: add, duplicate to the next free grid step, copy, paste, delete,
      each undoable.
- [x] Prop button on the menu bar opens the Library and switches the prop.
- [x] First-Person layout after the single view, prop modes only.
- [x] Key handles draw over the body and everything else (`KeyHandleGizmos`, depth bias −1).
- [x] An effector keyed out of reach points the limb at it, arms included; only a weapon grip
      lets go (`reach_or_leave`).
- [x] A key's axes are a diamond (filled while keyed), the axis name in its handle's color and a
      number. A free axis shows, dimmed, what the layer beneath puts there (`free_values`, from the
      figure's `TrackHandle` for a key on the playhead); dragging it or clicking the diamond keys
      it. Ground is a checkbox on the vertical axis; a weight key shows its one number.
- [x] An effector whose target is out of reach is orange in the view, with a line from where the
      limb's tip ends up (`TrackHandle::short_of`), and its header says so.
- [ ] The First-Person view draws no forearms or hands, which a match's
      viewmodel does.
- [ ] Handles for prop-bone tracks (posed by `prop::rig`, not `apply`).
- [ ] A ring on a replacing track with free axes writes all three; it could
      keep the free ones free when they did not change.

## Fourth revision: a limb's place and turn on one track

### Why the split hurts

An animator moving a hand wants to say where it is and which way it faces, on one track. Today
that takes two tracks, and the second one's meaning depends on where it sits in the list:

- An `Effector` key is a place only. `ik::solve` keeps the tip's world rotation from before the
  solve (`keep_tip`), so the hand comes out facing however the layers beneath left it.
- A `Rotation` track on `hand.r` turns the hand in its parent's frame. Listed after the effector,
  the turn is relative to the solved forearm. Listed before it, the turn is relative to where the
  forearm was before the solve, and the solve then keeps that world rotation. Neither reading is
  "the hand faces this way relative to the body", and moving a track up or down changes the pose.
- The weapon is split the same way, into `Weapon` and `WeaponRotation`. They are separate rows with
  separate enable switches, and each can be duplicated, moved or deleted without the other.

### The shape

`Effector` and `Weapon` each get an optional **turn lane**, a second key list on the same track:

```toml
[tracks.channel]
channel = "effector"
chain = "right_arm"

[[tracks.channel.keys]]
at = 0.0
to = [0.1, 1.2, -0.3]

[tracks.channel.turn]
combine = "replace"

[[tracks.channel.turn.keys]]
at = 0.0
to = [0.0, 0.5, 0.0]
```

- `turn` is `Turn { combine, keys }`, left out of the file while it has no keys, so a clip without
  turns reads and writes as it does now.
- The lane has its **own combine**, since the shipped files need it: in `flash.gpp`'s `deploy`
  the weapon's place composes and its rotation replaces. Space, timing and the enable switch are
  the track's and are shared. Unit applies to places only.
- **`WeaponRotation` is removed.** A one-off script merges each shipped `weapon_rotation` track into
  the `weapon` track of the same clip as its turn lane, carrying its combine (no migration code;
  see the format rule). Every shipped pair already shares its space and timing. `pistol_twirl.rs`
  writes a turn lane, and `bake_body_clips` rewrites `taunt_twirl.gpa` from it.
- `Rotation` tracks on a hand or foot with no effector (the wave, the shadowbox, the raptor's feet)
  stay as they are: turning a bone in its parent's frame is still a tool of its own.
  `humiliated.gpa` and `flash.gpp`'s `reload` pair an arm effector with a hand `Rotation` track.
  They keep posing as now; moving them into turn lanes needs their angles expressed in the track's
  space, which is not part of this revision.

### What a turn key means

- **It is applied inside its track, right after the solve**, so the order of tracks no longer
  decides it. It is applied whether or not the limb reached.
- **Replace**: the tip's world rotation is `frame * turn * natural`, where `frame` is the track's
  space and `natural` is the tip's rotation in the body's frame in the rest pose. So all zeros is the
  hand turned as it is at rest, relative to the track's space. A free axis keeps what was beneath,
  through `angles_for`, as `WeaponRotation` does now.
- **Compose**: the tip's rotation is multiplied by the turn, about the tip's own axes, as the weapon
  composes now.
- **A key in a space of its own** blends with its neighbors in world space, as `WeaponRotation`'s
  keys do now. The weapon and the effector share one function for all of this, taken from
  `WeaponRotation`'s arm in `apply_masked_into`.
- **For the weapon `natural` is identity**, so the converted numbers pose the weapon exactly as the
  `weapon_rotation` tracks they came from.
- The tip is turned with `ik::set_world_rotation_at`, as the grip turns a hand
  (`prop::hold`).

### The editor

- **A key is addressed by its lane**: `KeyAt { track, lane, key }`, with `Lane::Place` and
  `Lane::Turn`, and `Channel::lane`/`lane_mut`. `Channel::keys` stays the place lane, for playback
  code that reads only that.
- **The strip draws a track with a turn lane as two rows**, Position and Rotation, under one
  header naming the track ("Right arm"). An `Effector` or `Weapon` track always shows its Rotation
  row, empty or not, so a turn can be keyed without a menu. `row_top(slot)` becomes a map from
  `(track, lane)` to a row.
- **Selection, nudging, the box select, the key menu and copy and paste go by lane.** A copied key
  pastes into a lane of the same kind (angles or places), as it does into a track now.
- **The Inspector's Track section** has a Rotation combine row for a track with a turn lane. The Key
  section's rows are unchanged; whether a key is angles is a question about its lane, not its
  channel (`KeyEdit::write_across` and the mixed-selection count ask the lane).
- **The viewport shows both sets of handles on the tip**: arrows for the place key on the playhead
  and rings for the turn key on the playhead. `track_handles` returns one `TrackHandle` per lane,
  each naming its lane, and `free_values` reads a turn lane's free axes from the tip's rotation.
- **Problems**: a Ground axis in a turn lane is a problem, as on any rotation.
- The New Track menu loses "Weapon rotation".

### Not in this revision

- Moving `humiliated.gpa`'s and `flash.gpp`'s `reload`'s hand `Rotation` tracks into turn lanes.
- A turn lane on `LookAt`, which already turns its bone.
- Folding a track's lanes into one row.

### Checklist

#### Stage 1: data and playback

- [x] `Turn { combine, keys }` as `turn` on `Effector` and `Weapon`, left out of the file while
      empty.
- [x] The rotation-in-a-space function, taken from `WeaponRotation`'s arm and used by the weapon's
      turn lane and, after the solve, by the effector's.
- [x] Before removing `WeaponRotation`: a one-off check that samples every shipped clip at many
      times, before and after the merge, and finds the same poses and weapon placements.
- [x] Merge the shipped `weapon_rotation` tracks into turn lanes; remove `WeaponRotation`;
      `pistol_twirl.rs` writes a turn lane and `bake_body_clips` rewrites `taunt_twirl.gpa`.
- [x] Tests: a hand turned in the body's space faces the same way whatever order the tracks are
      in and wherever the arm goes, reached or not; a turn of all zeros is the hand's rest rotation
      relative to the space; a composed turn turns about the hand's own axes.

Notes from stage 1:

- The merge was done with `toml_edit`, not by parsing and writing the files again: the prop files
  do not write back as they read (old `boolean` features, clip order), and that would have been
  unrelated churn. Copied tables were rebuilt without their old positions, or `toml_edit` writes
  them where the rotation track stood. Every merged clip read back equal to the in-memory merge and
  posed the same, body and weapon, at 65 times across its length.
- `bake_body_clips` finds the merged `taunt_twirl.gpa` already a faithful seeding.

#### Stage 2: the editor

- [x] `KeyAt::lane`, `Lane`, `Channel::lane` and `lane_mut`.
- [x] Two rows on the strip for a track with a turn lane.
- [x] Selection, nudging, box select, the key menu and copy and paste by lane.
- [x] The Inspector: Rotation combine on the track, key kind by lane.
- [x] A handle per lane in the viewport; `free_values` for a turn lane.
- [x] Strings: `anim.lane.position`, `anim.lane.rotation`, `anim.label.turn_combine` (and
      `anim.label.place_combine` for the other row); drop `anim.channel.weapon_rotation`.

Notes from stage 2:

- Set Key with nothing selected keys the picked track's picked lane: the row of the header or
  the key last clicked. A lane the track does not have falls back to its place.
- Copied turn keys paste onto any angles in the same space, a bone's rotation included; a unit
  is compared only for places.
- A replacing turn's rings turn `frame * now`, the tip without its rest turn, so at rest they lie
  along the space's axes and a ring's angles are the Inspector's. A composing turn's rings are
  the tip's own axes.
- Checked by tests and a minute's run of `--anim` with no errors. Dragging the rings by hand is
  not checked here.

#### Done means

An animator keys a hand's place and rotation on one "Right arm" track, drags its arrows and rings
together in the viewport, and moving the track up or down the list leaves the pose unchanged.

## Fifth revision: frames and poles

- [x] "Measured from" is **Frame**. The Inspector's Track section has no On (the strip's header
      has it), no Limb (chosen with the track) and no Frame.
- [x] A track's Frame is a submenu of its header's right-click menu, the one in use checked.
      Choosing another carries every key on the track's frame into it (`play::reframe`): the point
      or turn is resolved in the old frame at the key's time, with the tracks above applied, and
      read back in the new one. A free axis is keyed with its value there; a grounded height stays
      grounded where the new frame is upright; a key with a frame of its own is left alone. A change
      is refused where some key's frame is missing at its time (the eye in the editor, the weapon
      with none in hand), and a replacing turn key moved onto a grip keeps its old frame as its own. The
      Grip frame is a hand's grip point on the weapon as the tracks above move it.
- [x] A key's Frame names the frame it uses, starred where it is the track's. Choosing another
      carries the picked keys into it the same way (`play::reframe_keys`); the starred one stores
      no frame on the key.
- [x] A unit change rescales the place keys (`play::reunit`).
- [x] `pole` is `{ yaw, pitch }` in radians, edited in degrees; `humiliated.gpa` and
      `taunt_twirl.gpa` converted.
- [x] With the pole set on the picked track: a magenta arrow along it from the limb's root joint
      and a cyan one along the way the middle joint bends (the pole's part square to the reach),
      each the limb's full length, drawn over the body.

Known limits: the conversion reads the pose beneath the clip at the playhead for every key, so
under a moving underlay a key in a bone's frame can shift a little; a foot-timed track's keys are
read at the same clip time as their own time.

## Follow-ups, not in this revision

- Stride clips are scrubbed and played against a seconds ruler.
- A solo control on track headers (switch off every other track).
- The strip does not scroll vertically; headers stop at its bottom edge.
- ~~The walking states are not ported.~~ They are, through foot-timed tracks
  and heading blends — see [animation-blending.md](animation-blending.md).

## Checklist

### Stage 1 — cheap, no new kinds of widget
- [x] Picking a key on the strip picks its track (`AnimEditor::track` follows
      the key selection).
- [x] Clicking a track's row label on the strip picks that track (and clears
      the key selection).
- [x] Track and Key merged into one stacked **Inspector** tab (Clip → Track →
      Key sections, collapsible).
- [x] Clip length / clock / looping moved out of the left panel into the
      Inspector's Clip section (stage 2 moves them onto the transport row).
- [x] Multi-key edits write only the changed axis / ease, and only to keys of
      the same kind.
- [x] Picked track drawn highlighted on the strip.

### Stage 2 — the strip as the track editor
- [x] Transport row on the strip: play/pause (Space), time readout, loop.
      `TimelineCursor::playing` actually advances the playhead.
- [x] Length / clock / looping on the transport row.
- [x] `+ Track` on the strip.
- [x] Track header `enabled` toggle; a disabled track's keys drawn dimmed.
- [x] Track reorder (move up / down) and duplicate, on a right-click menu.
- [x] Problem badge on a track header; Problems carry which track they name.

### Stage 3 — Library and inspector completeness
- [x] Library tree replaces the Clips tab and the source toggle; picking a
      clip picks its source.
- [x] Body states listed with data/built-in status; revert one to built-in.
- [x] Prop: the names the game plays (`deploy`) offered as placeholders.
- [x] Rename and duplicate a clip.
- [x] Inspector: `note`, `pole`, key time as a typed number.
- [x] Menu bar names the document Save will write.
- [x] Figure picker on the menu bar; Scene tab removed.

### Strings
- [x] Track row names through `get!` (no `{:?}`).
- [x] `Clip::problems` text through the lang layer.

### Done means
- [x] `cargo check --all-targets` and `cargo test` pass.
- [x] CLAUDE.md's animation-editor notes (if any) agree with the layout — it has none; this file is the record.
