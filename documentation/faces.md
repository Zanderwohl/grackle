# Faces: eyes, jaw, lips, lids and face animation

A body's face moves: any number of eyes look around, a jaw opens, lips make mouth shapes and lids
blink, driven by layers (a mood, speech, where the eyes look, a blink and clips) composed into one
face pose. This builds on the skin in [body-templates.md](body-templates.md), whose skin is
generated over a rig's parts and weighted to its bones. The humanoid and the raptor both get
faces; the raptor is the check that nothing here assumes a human head.

## Where things are

| Piece | File |
| --- | --- |
| Rig files | `assets/default/rigs/humanoid.toml`, `assets/default/rigs/raptor.toml` |
| The rig file format | `src/common/skeleton/rig_file.rs` |
| Joint constraints, reused for eyes and lids | `src/common/skeleton/joints.rs` |
| Clips and tracks | `src/common/skeleton/clip.rs` |
| The layer stack, `ClipStack`, `Regions` | `src/common/skeleton/play.rs`, `documentation/animation-layers.md` |
| The head's look pass (`look_with_the_head`) | `src/game/player.rs`, `src/game/skeleton.rs` |
| Conditions (humiliation), fire, taunts | `src/game/` |
| Voice commands and chat | `src/game/chat.rs`, `src/game/voice_menu.rs` |
| Voice line scripts | `documentation/voice_lines/` |

## Decisions

### Face bones are drawn, not simulated

The face is moved by small bones: one per eye, a jaw, lips and lids. They are marked `face = true`
in `[[bones]]`.

- **A face bone is a joint of the skin** and is posed every frame, like any bone.
- **A face bone is not a ragdoll bone.** The ragdoll's two points per bone would add a dozen
  small, light bones to every corpse, which is the kind of change that makes corpses restless
  (see "The ragdoll's response by zone" in [skeleton-files.md](skeleton-files.md)). A corpse's
  face takes a fixed `dead` pose of controls instead: jaw slack, lids half shut.
- **A face bone has no hitbox, no IK chain and no region**, and the layer stack's claims never
  reach it. Only the face system poses it, through face controls (below).
- **The head box is the rig's `[head_box]`**, so no face bone changes what a shot hits.

### Eyes, any number of them

A rig lists `[[eyes]]`. Each eye is a face bone that is a child of a head or of any other bone,
so a creature can have eyes on stalks or on its back.

```toml
[[eyes]]
bone = "eye"
mirror = true
radius = "=0.012 * eye_size"
iris = 0.55
color = "=iris_color"
constraint = "eye"
lids = { upper = "lid_upper", lower = "lid_lower" }
```

- **The eyeball is its own rigid mesh** on its bone, not part of the skin: a sphere with an iris
  and a pupil drawn by its material. The skin has a socket cavity round each eye, so the skin
  meets the eyeball at the lids.
- **Each eye aims at the look target on its own.** Two forward eyes converge on a near target,
  and an eye that cannot reach the target stops at its constraint, using the swing model joints
  already have. The raptor's eyes are set to the sides, so a target straight ahead is at the
  edge of each eye's range.
- **The constraint is an ordinary `[[constraints]]` entry**, so the character editor's cones
  draw an eye's range with no new code.
- **The gameplay eye is separate.** `[measures] eye` stays where shots and bot senses start.
  Drawn eyes never change it.

### The look target

Every machine works out each body's look target from what it already knows. Nothing is sent.

- **By default it is the aim**, from `Player.yaw` and `Player.pitch` (drawn from the
  `StateBuffer` for a remote body), at a fixed distance.
- **The look layer may move it** to glance at something nearby: the nearest body this machine
  draws within a few meters, a blast that just went off, or a killer during the kill cam. A glance
  moves only the eyes and lids, never the aim or the head.
- **Eyes ease toward a new target in a saccade**, a fast turn over a few hundredths of a second,
  then hold still. They do not drift smoothly behind the target, which reads as a doll's eyes.

### The jaw and the mouth

- **The jaw is a face bone** hanging from the head, with a hard jaw part under the skin. Opening
  it is a turn about its hinge, within its constraint.
- **The mouth is a cavity** in the skin field between the lips, so the skin has an opening.
- **Teeth are rigid meshes** on the jaw and the head, as eyeballs are, not part of the skin. The
  humanoid's are small and mostly hidden. The raptor's are a row along each jaw and show when it
  snarls.
- **A tongue is left for later.** A dark mouth interior, a cavity whose inner wall is drawn in a
  dark material, is enough for a stylized face.

### Lips (humanoid only)

The humanoid has lip bones: the middle of the upper lip, the middle of the lower lip and each
corner. A soft part on each gives the lips their shape. Mouth shapes (open, wide, round, smile,
frown) are poses of these bones and the jaw. The raptor has no lips: its mouth shapes are the jaw,
and a snarl that draws the skin of the upper jaw back off the teeth.

### Lids

- **Each eye has an upper and a lower lid bone**, turning about the eye's center. The lid is the
  skin over the eye weighted to that bone, so it slides over the eyeball as a shell would.
- **Lids follow the eye.** The upper lid follows part of the eye's pitch, so looking down lowers
  it, as a real lid does. The share is a number on the eye.
- **The raptor also has a nictitating membrane**: a third lid bone that sweeps across the eye
  sideways, drawn as a thin translucent shell on the eyeball rather than as skin. It closes with
  a blink and when the raptor is hurt.
- **Where the skin cannot form a clean lid**, the lid falls back to a thin shell over the eyeball,
  colored as the skin. This is decided per eye in the rig.

### The face is extracted open

The skin is extracted at rest ([body-templates.md](body-templates.md)). Extracted with a closed
mouth, the two lips would come out as one surface with nothing between them to open, and closed
lids would merge with the eyeball's socket. So the rest pose for extraction has the jaw open a few
millimeters, the lips apart and the lids open. A rig states this as its `extract` pose of face
controls. The face's `neutral` pose then closes the lips and sets the lids where a relaxed face
holds them, which is what a body shows with no other face layer playing.

### Face controls

A face is driven by named scalar **controls**, each 0 to 1 (or −1 to 1 where it has two
directions). The rig lists them:

```toml
[[face_controls]]
name = "jaw_open"
combine = "add"

[[face_controls]]
name = "smile"
combine = "add"

[[face_controls]]
name = "blink"
combine = "max"
```

- **Each control has a pose**: the face bones' turns and moves at full strength, kept as a
  one-key clip in `animations/<rig>/face/<control>.gpa` and authored in the animation editor
  like any clip.
- **The face pose is the neutral pose plus each control's pose times its weight.** It is linear,
  cheap per body, and previewed by dragging one slider per control.
- **A rig has its own controls.** The humanoid's include `jaw_open`, `smile`, `frown`,
  `lips_round`, `lips_wide`, `brow_raise`, `brow_lower`, `squint` and a `blink` per eye. The
  raptor's include `jaw_open`, `snarl`, `blink` and `membrane`.
- **A pose may name a control another rig lacks** with no effect, as a clip may name a bone a rig
  lacks.
- **Wrinkle maps are later.** A control may name a normal map that its weight blends into the
  skin's detail map (a raised brow's creases).

### Face layers combine; they do not rank

The layer stack in [animation-layers.md](animation-layers.md) gives each region to the highest
layer that claims it. A face needs several things at once, so face layers instead each write
control weights, and each control's `combine` rule joins them:

- **`add`** sums the layers' weights and clamps to the control's range (a smile while talking).
- **`max`** takes the largest (a blink from either the blink layer or a flinch).
- **`override`** takes the highest layer that writes it.

A clip on any layer may also set `face_override`, which, while it plays, replaces the layers below
it for every control it keys, so a taunt's grin is not added to a frown.

The layers, lowest first:

| Layer | What writes it |
| --- | --- |
| Mood | The body's state: hurt below a share of health, on fire, humiliated, among the winners in the post-game, taunting. `moods.toml` in a pack maps each mood to control weights per rig. |
| Speech | Visemes from the voice line playing (below). |
| Look | The eyes' target and glances; the lids' share of the eyes' pitch. |
| Blink | Every few seconds by each body's own phase, as `AnimationPhase` is, and faster while on fire. |
| Clip | Control tracks on any clip playing on the body: a taunt, a flinch, humiliation. |

### Speech

Voice lines will exist as audio with timing. A line's mouth movement is a **viseme timeline**
kept beside its audio, `voice/{line}.visemes.toml`: a list of times, visemes and weights.

- **A viseme** is a mouth shape for a group of sounds: closed (m, b, p), open (a), round (o, u),
  wide (e, i), teeth on lip (f, v), and a few more. A rig maps each viseme to control weights in
  its file. The humanoid maps them to its lips and jaw. The raptor maps every viseme to
  `jaw_open` alone, so it moves its jaw in time with a line and does not speak.
- **The speech layer** reads the timeline at the line's playback time and eases between
  visemes, writing control weights.
- **A voice line's start reaches every machine already** as a relayed `ChatEntry::Voice`. Each
  machine starts the line's audio and its visemes together when the entry arrives.
- **A viseme timeline editor comes later**: the line's waveform, its text, and visemes placed and
  dragged along it, saved beside the audio. Until then a timeline is written by hand.

### What runs where

- **Nothing about a face is sent.** Moods come from replicated state, speech from the relayed
  voice entry, the look target from the drawn aim, blinks from each body's phase. Every machine
  draws its own faces.
- **A face is posed only when it can be seen**: in the view, within a distance, and not our own
  body seen from inside its head. A body far away keeps its last face pose.
- **The server poses no faces.** A dedicated or hosted server has no renderer, and nothing about
  a face changes gameplay.

### The raptor as the benchmark

The raptor checks that each piece is general:

- **Eyes**: two, on the sides of the head, each with its own range; a target ahead sits at the
  edge of both.
- **Jaw**: long, with teeth along it and a snarl that bares them.
- **Lids**: upper and lower per eye, and a nictitating membrane.
- **Speech**: the jaw alone, through the same viseme timelines the humanoid uses.
- **Moods**: its own control weights per mood in `moods.toml`.

A test resolves both rigs, poses every control at full strength and at zero, and checks no skin
vertex moves further than its control allows and every eye stays within its constraint.

## Checklist

1. **Face bones.**
   - [ ] `face = true` on bones: skinned and posed, left out of the ragdoll, hitboxes, IK and
         region claims.
   - [ ] A corpse's `dead` face pose.
2. **Eyes.**
   - [ ] `[[eyes]]`: bone, radius, iris, color, constraint, lids; `mirror` and any count.
   - [ ] Eyeball meshes and socket cavities.
   - [ ] Each eye aims at the look target within its constraint; saccades.
   - [ ] The humanoid's two eyes and the raptor's two side-set eyes.
3. **Jaw and mouth.**
   - [ ] Jaw bones and hard jaw parts on both rigs; mouth cavities.
   - [ ] Teeth as rigid meshes; the raptor's rows.
4. **Lips and lids.**
   - [ ] The humanoid's four lip bones and lip parts.
   - [ ] Upper and lower lids per eye, following the eye's pitch; the shell fallback.
   - [ ] The raptor's nictitating membrane.
   - [ ] The `extract` pose (mouth and lids open) and the `neutral` pose.
5. **Controls.**
   - [ ] `[[face_controls]]` with combine rules; a pose clip per control.
   - [ ] The animation editor edits control poses with a slider per control.
   - [ ] Clips gain control tracks, edited as weight tracks are.
6. **Layers.**
   - [ ] Mood, speech, look, blink and clip layers; `face_override`.
   - [ ] `moods.toml` per pack, per rig.
   - [ ] Posing only faces that can be seen.
7. **Speech.**
   - [ ] Viseme timelines beside voice line audio; a rig's viseme map.
   - [ ] The speech layer started by `ChatEntry::Voice` with the line's audio.
   - [ ] The viseme timeline editor.
8. **Later.**
   - [ ] Wrinkle maps blended by control weights.
   - [ ] A tongue.
