# Character editing: saving, constraints and a drop test

The character editor shows a class's build under sliders and draws each joint's constraints over
the body ([skeleton-files.md](skeleton-files.md), "The character editor"). Nothing it does is
saved. This plan covers:

1. **Saving**: a class's build to its body file and a rig to `rigs/<name>.toml`, either in place
   or as a copy under a new name in the user pack.
2. **Editing constraints**, with a ragdoll dropped in the studio to test them, tuned by a
   `[ragdoll]` section in the rig file.
3. **New classes**, made by copying an existing one, which needs `Class` to be data rather than
   an enum.

Editing a rig's structure (bones, lengths, parents) comes after, listed at the end and not
planned in detail here.

## Where things are

| Piece | File |
| --- | --- |
| The editor's state, undo and studio | `src/character_editor/mod.rs` |
| Its panels | `src/character_editor/ui.rs` |
| The constraint display | `src/character_editor/constraints.rs` |
| Class builds: format and loading | `assets/default/bodies/<class>.toml`, `src/common/class_file.rs` |
| Rig files: format, `build_rig`, `RigFile::check` | `src/common/skeleton/rig_file.rs` |
| In-place TOML saving, the pattern to follow | `src/weapon_editor/save.rs` |
| The ragdoll solver | `src/game/ragdoll.rs` |

## Decisions

### Two files, and the editor says which

A class's **build** is `rig`, `scale`, `girth`, `belly` and `[lengths]`, its body file
`bodies/<class>.toml`. A **rig** is its lengths, constraints and bones, in `rigs/<name>.toml`, shared by
every class built on it: every humanoid class shares `humanoid.toml`.

The Proportions tab edits the build. A new **Rig** tab, beside it, edits the rig. The Rig tab
names the file it writes and lists the classes built on it, since an edit there changes all of
them.

### Saved in place, or copied into the user pack

Both files are edited through `toml_edit`, as the weapon editor saves weapon files: an untouched
entry is not touched, an edited one is merged so only changed values move, and comments survive.
`saving_an_untouched_weapon_changes_no_bytes` is the guard to copy.

The default pack always ships with the game, so editing it in place is allowed. There are two
ways to save:

- **Save** writes in place: a build to its body file in the pack it was read from, a rig to the
  pack its file was read from, the default pack included.
- **Save as New…** writes a copy under a new name into the user pack: a rig as
  `assets/user/rigs/<new>.toml`, starting from the original's text so its comments carry over; a
  class as a body file and entries in the user pack's `loadouts.toml` and `modes.toml` lists
  (see "New classes"). The editor then edits the copy. A name already taken in any pack is refused
  as it is typed, as the `NewDialog` refuses one.
- `rigs/humanoid.toml` in the default pack is also compiled in (`rig::humanoid_file`), so saving
  it changes the compiled copy at the next build. They stay one file.
- A file changed on disk since it was read is refused, as the weapon editor refuses one.
- `[[constraints]]` is an array of tables matched by `name`, not by position, so reordering in the
  file does not misdirect a save.

### The draft is the editor's, and Save publishes it

The editor holds a draft rig (`RigFile`) and builds its own skeleton from it with `build_rig`, so
an edit shows at once without touching `ClassBuilds`. Save writes the files, then reloads
`ClassBuilds` from the packs, so F5 plays what is on disk. This is the weapon editor's rule:
"Saving writes and then publishes."

The draft is checked with `RigFile::check` on every edit. A draft that fails keeps the last
skeleton that built and shows the problem in red; Save is refused while it fails.

### Undo covers the draft

Undo today walks `(Class, Build)`. It becomes `(Class, Build, RigFile)`, still whole snapshots
taken when idle. A rig file is a few kilobytes, so a snapshot per step costs nothing, as the prop
editor's does. **Revert to Saved** reloads both files as one undo step.

### Constraints are edited as the file states them

The panel shows the picked joint's constraint by its `name` (`shoulder`, `knee`), with flex,
abduct and twist each as hard, soft and center, in degrees, as the file writes them.

- **A constraint is shared.** Both shoulders name `shoulder`, so the panel lists every bone that
  uses it. Editing it edits all of them.
- **Values are shown unmirrored.** A right-side bone carries its constraint mirrored (abduct and
  twist negated, `JointConstraint::mirrored`), but the file states one set of numbers, positive
  away from the midline. The panel shows and edits the file's numbers whichever side was picked,
  and the display draws each side as the solver will.
- **A bone's constraint is picked from the file's list**, with a button that duplicates the
  current one under a new name, so one bone can be given its own limits without editing the
  others'.
- **Soft stops left absent stay absent.** `AxisEntry::soft` is optional, meaning "at the hard
  stops". The panel shows it as equal to hard and only writes it once it differs.
- **Order is enforced as it is typed.** `JointAxis::problem` already refuses stops out of order or
  a rest outside the hard stops; the field that breaks it turns red.

### A drop test in the studio

A **Drop** button raises a ragdoll from the current pose, as `raise_ragdolls` would, and runs the
real solver on a floor at the studio's feet. While it runs, the studio body shows the corpse's pose
(`Ragdoll::pose`) instead of the animator's, with the constraint display drawn over it. A second
press, or any edit, stands the body back up.

- The floor is a `CollisionWorld` with one room around the studio, built once.
- It steps at the game's tick (`TICK_HZ`) from a fixed accumulator, so it behaves as in a match.
- A **Shove** control (none, a stop-sign hit, a rocket blast) throws it as the game's kills do,
  reusing the shoves `survey_stop_sign_kills` writes.
- It reports seconds to sleep and turns of spin, as the survey does, so a change can be compared
  with the last.

### The ragdoll's tuning is a `[ragdoll]` section per rig

`SOFT_SPRING`, `JOINT_DAMPING` and `SPRING_DAMPING_RATIO` move out of `ragdoll.rs` into the rig
file, so the raptor can be tuned apart from the humanoid:

```toml
[ragdoll]
spring = [0.04, 0.6]     # turn per tick per radian past the soft stop, at the soft and hard stop
damping = 0.05           # share of a joint's turn against its parent taken away per tick
spring_damping = 0.5     # extra damping past the soft stop, as a share of critical
```

Each field is optional and defaults to today's constant, so a rig file without the section plays
as now. The section rides with the rig in `ClassBuilds`, so a client is sent it with the rig. A
corpse reads it from its `CorpseBuild`'s rig, as it reads its constraints. The Rig tab edits it,
and the drop test uses the draft's values, so a change is tried before it is saved.

The ragdoll's other constants (`DRAG`, `FRICTION`, the sleep thresholds) stay in code: they are
about contact and settling, the same for every body.

### New classes are copies, so `Class` becomes data

A new rig is a copy of an existing rig file, and needs no code. A new class does: `Class` is an
enum (`src/common/class.rs`), named in 254 places across 44 files, mostly tests and the
`Mercenary` placeholder.

`Class` becomes a key: a name read from `loadouts.toml` and the body files, interned so it stays
`Copy` and cheap to replicate, with the shipped classes still available as named constants for
code and tests that mean a particular one. **New Class…** copies an existing class's build and
loadout entry under a new key into the user pack, and adds it to the modes that allowed the
original. The class picker, `modes.toml`'s class lists, `--class KEY` and the portraits already
read classes by key, so they take a new one with no change.

What a class is beyond its build and loadout (the picker's portrait taunt, its hat) is already in
`loadouts.toml`, so a copied entry carries it.

## Checklist

1. **Saving.**
   - [x] `ClassBuilds` records the pack each build and each rig was read from (`build_packs`,
         `rig_packs`).
   - [x] `save_build` (`src/character_editor/save.rs`): one class's entry rewritten in place; an
         untouched file changes no bytes.
   - [x] `save_rig`: a rig file rewritten in place, `[[constraints]]` and `[[bones]]` matched by
         name (`common::toml_merge`, which the weapon editor's saver now uses too); an untouched
         file changes no bytes.
   - [x] Refuse a file changed on disk since it was read.
   - [x] File menu: Save (`Ctrl+S`), and Revert to Saved on the Edit menu while anything is
         unsaved; the menu bar names the class and rig, with `*` when unsaved.
   - [x] Save Rig as New… (`Ctrl+Shift+S`): the draft rig copied under a new name into the user
         pack, starting from the original's text, and the build then names it; a build naming a
         rig only the user pack has is saved to the user pack. Names taken or not
         `[a-z0-9_]` are refused as typed. Copying a class waits for stage 4.
   - [x] Save refuses a build taller than spawns are checked for, and reloads `ClassBuilds`.
   - [x] Undo snapshots `(Class, Build, RigFile)`.
2. **Editing constraints.**
   - [x] The editor builds its skeleton from a draft `RigFile` (`CharacterEditor::skeleton`),
         falling back to the class table's rig while the draft does not build.
   - [x] The draft checked on every edit (`RigFile::check`), its problem shown in red at the top
         of the Rig tab; Save is refused while it fails.
   - [x] Rig tab (`src/character_editor/rig_tab.rs`), beside Proportions: the file it writes, the
         classes built on it. The joint picker and Show all moved there from Proportions.
   - [x] The picked joint's constraint: name, bones that share it, flex, abduct and twist as
         hard, soft and center in degrees, as the file states them. An axis's checkbox lets it
         move or holds it; an axis whose stops are out of order shows why in red.
   - [x] Pick a bone's constraint from the file's list; Duplicate copies it under a new name,
         after the original, for that bone alone.
   - [x] `[[constraints]]` saved in the draft's order: `toml_merge::renumber` draws each array of
         tables in its new order, each table keeping its comments.
   - [x] Tests: an edited constraint round-trips through save and load; a shared constraint's
         edit reaches both sides, mirrored on the right; a duplicate is the original's copy for
         one bone.
3. **Drop test and ragdoll tuning.**
   - [x] `[ragdoll]` in the rig file (`RagdollEntry`): `spring`, `damping`, `spring_damping`, each
         defaulting to today's constant (`RagdollTuning::default`), carried on the `Skeleton`, so
         `drive_joints` reads the corpse's own rig. A spring weaker at the hard stop than the soft,
         a negative value or damping past 1 is refused when the rig builds.
   - [x] The shipped rigs state today's values; the stop-sign survey comes out identical.
   - [x] The Rig tab edits the section, a value the file leaves out written once it is edited.
   - [x] Drop (`src/character_editor/drop.rs`): a ragdoll raised from the current pose onto a
         20 m floor of the studio's own, at the game's tick, with the draft's limits and tuning.
   - [x] The body shows the corpse while it runs, with no animator, clip or weapon, and the
         cameras follow it; Stand Up, or any edit to the build or rig, stands it back up.
   - [x] Shoves: none, the stop sign's swing and kill shove, and a rocket's blast beside it.
   - [x] Seconds to sleep and turns of spin shown as it falls and after; given up on at twice a
         corpse's life.
4. **New classes.**
   - [x] `Class` as an interned key (`&'static str`, leaked once per class), the shipped classes
         as named constants so code naming one is unchanged; serialized as its key, so a class only
         the server's pack has still reaches a client. A pack declares a class by giving it a
         loadout; the builds, catalog and modes loaders each declare first, so none depends on
         load order. A build for a key no pack declares is still dropped.
   - [x] New Class… (File menu): the class's build as edited and its loadout copied under a new
         key into the user pack, and each mode that allowed it written into the user pack's
         `modes.toml` with the copy after the original (a whole mode entry, since a later pack
         replaces a mode's entry). The game's loaders read the three files again. Its name is the
         key read as words until a lang file names it.
5. **Characters modeled in the prop editor.** See "Characters from props" below.
   - [x] Body files (`bodies/<class>.toml`) replace `classes.toml`, one per class; the shipped
         file converted into twelve, identical in what they hold. Each is read by name for every
         class the packs declare, sent to clients as a `Body` resource naming its rig, saved in
         place, and copied whole (comments included) by New Class.
   - [x] `model` and `[[parts]]` on a body: the prop it is drawn from and which of its bodies
         rides which bone, rigidly, bound in the rest pose at the body's own lengths; a bone
         with no part keeps its generated mesh. The prop reaches clients with the body. Parts
         are drawn in the body's material, so a team's color still reads; a part on a bone the
         rig lacks is dropped at load with a warning.
   - [x] A `character` archetype, and the prop editor's stand-in choosing a body to model round:
         the chosen class's build stands at the origin facing `-Z` in both workspaces, not
         movable, and a new character prop starts with it shown.
   - [x] The character editor's Model picker and part assignment: click a body then a bone, or
         Auto by nearest bone; the mesh see-through while editing. A **Model** tab beside Rig
         lists every pack's character props and a row per prop body with its bone; while it is up
         the View draws the model at 35% over the bones in place of the body (the Silhouette
         keeps the body as drawn in a match), a bound body carried by its bone and an unbound one
         red, where it was modeled. A part naming a body the model lacks is listed with Remove.
   - [x] Bone editing in the Rig tab: joint handles in the views, a bone's own or shared length,
         rename, re-parent, add and remove, checked against clips, limbs, feet, hands and the
         anatomy (`RigFile::check`). The picked bone (any bone, the root included) shows its name,
         parent, place along it, direction, thickness and length (a named length and a share,
         with Give It Its Own while shared); a rename reaches every place the file names it and
         the body's parts; a bone something names cannot be removed, and a removed bone's
         children hang where it did. In the rest pose its tail is a handle in the View that turns
         its direction. Clips keying a bone the draft lacks are listed. A rename carries into
         the rig's clips at once (and back on undo, redo or Revert), and Save writes them to the
         rig's pack with the body clips' other unsaved edits.
   - [x] `clips_from`: a rig borrowing another rig's clips by bone name. States, taunts and
         flinches all fall back to it (`Skeleton::clip_rigs`), its clips are loaded and sent to
         clients with the rig, the Rig tab chooses it under **Use animations from**, the
         Animations list shows the borrowed clips after the rig's own, and Save Rig as New sets
         it to the rig copied.
6. **Later.**
   - [ ] Skinning across joints, and skin in place of per-bone mesh profiles: planned in
         [body-templates.md](body-templates.md), with faces in [faces.md](faces.md).
   - [ ] Drag handles on the cones and arcs, editing the stops directly.

## Characters from props

The flow: a character is modeled in the prop editor round a stand-in of its rig; the character
editor imports it as the body's model; the skeleton is edited inside the mesh; the prop's bodies
are assigned to bones; constraints and lengths are tuned; animations are watched on it.

- **The rig file owns the skeleton; the prop is only the mesh.** Clips, limbs, feet, hands,
  hitboxes, the ragdoll, IK and constraints all read a rig's bones by name, so a prop's own
  `[[bones]]` do not become a second skeleton format.
- **A body file is a character.** `bodies/<class>.toml` holds what `classes.toml` held for one
  class (`rig`, `scale`, `girth`, `belly`, `[lengths]`) and, once modeled, its `model` and
  `[[parts]]`. A rig keeps only the skeleton, so every humanoid still shares `humanoid.toml` and a
  mesh of its own does not need a copy of it. New Class copies one body file.
- **Parts are rigid first.** Each prop body rides one bone, its vertices taken into that bone's
  frame in the rest pose at the body's own lengths, as today's generated meshes are placed. A
  later length edit moves a part with its bone without reshaping it until it is bound again.
  Skinning comes later, without changing the file.
