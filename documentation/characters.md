# Character direction and replacement plan

Started from e2587010 on `codex/characters`. This is a design brief and work list. The existing rig, renderer and editor are still in use. Keep mechanics and map development independent on main. Record decisions and link comparison images here as prototypes land.

## Art direction

Make each person recognizable by occupation at a distance, by manner in motion, and by temperament up close. The working period is 1870–1910 in America. Leave the final setting open. Use period clothes and tools as evidence of how people work and live. Borrow optimism about ingenuity and the future from *Thunderbirds*. A period character can be delighted by a new machine.

Study Brad Bird's *The Iron Giant*, *The Incredibles* and early *Ray Gunn* publicity for graphic proportions, staging and economy of shape. Look to Precisionism for broad interlocking planes of direct color. Take the affectionate exaggeration and verge of kitsch from Norman Rockwell, especially the little social incidents you can read in a pose. These are design references from different periods. Keep the cast original.

A useful review question is “What was this person doing a second ago?” Give the designer control over a shoulder, a glance, or a cuff that answers it. Prefer a memorable exaggeration even when it costs anatomical fidelity.

## First lineup

Keep all six characters together in the default lineup, including the raptor and clockwork spider from the first blockout. The particular garments, gestures and builds below are studies to try. They imply no gameplay classes or abilities.

| Archetype | Black silhouette and clothing | Resting face and motion |
| --- | --- | --- |
| Cowboy | Long legs, short jacket, broad horizontal brim with one side curled, triangular neckerchief, slanted boot heels. Leave daylight between elbows and waist. | Squint on the sunny side, lower lip forward. Weight on one hip. Eyes lead a turn, then the brim follows. |
| Society lady in the tradition of Dolly Levi or Mrs. Astor | Small upright bodice over a great bell of skirt, high collar, gloves and an upward spray of hat trim. Try a bustle in profile. | Chin lifted, amused eyes, one brow poised. Small quick steps under a steady torso. She turns her head to acknowledge someone before turning the skirt. |
| Duplicitous businessman | Pear-shaped waistcoat below narrow shoulders, long divided coat tails, stiff collar and vertical hat. Try an immaculate light shirt wedge framed by dark lapels. | An obliging smile on one side, eyes already looking elsewhere. Leans in with an open palm, then checks his cuff as he withdraws. |
| Traveling circus performer | Try a strong acrobat with a cropped bolero, high sash, huge sleeves above tight forearms and narrow ankles. Keep the crown bare for contrast. | Expectant raised brows, lips pressed together before a flourish. Springy landings followed by a conspicuously still finish. |
| Raptor | Balance a long jaw against a sweeping tail. Leave a clear gap between the tucked forearms and the digitigrade legs. Try a team-colored shoulder mantle. | Tilts its head to inspect something with one side-set eye. The head stops first and the tail settles last. |
| Clockwork spider | A glass globe with visible clockwork inside. Eight articulated legs rise from the top, arch outward around the globe and descend to the ground. Leave air between the glass and the legs. Try team enamel on the crown and joints. | A small escapement ticks at rest. The spider lifts one foot and pauses as if testing the floor, then scurries away while the globe stays nearly level. |

Draw front, three-quarter, profile and back at a shared ground line and camera scale. Try the same lineup without hats. If two bodies become interchangeable, revisit their mass distribution, posture and clothing. Check skirt clearance in a crouch, coat tails at a sprint and brim shadows over the eyes. Check that the spider’s globe reads in silhouette and that reflections leave the moving gears visible in the shaded view.

## Color and lighting study

Block each costume into a dominant area, a secondary area and a small accent. Reserve a large connected panel visible from front and back for team color. Try the jacket, skirt, coat and bolero respectively. Check both teams and grayscale values against bright sky, dark interiors and busy map textures.

Prototype a TF2-style cheated backlight in the character material. Use the view angle to find grazing planes and a broad directional mask to favor one edge. Give the artist width, intensity and tint. Preserve the color of the cloth in shadow. Compare the same pose with the effect off and on. Reject a uniform luminous outline, bright seams on every fold, or a highlight that washes out team colors. Check moving cameras for flicker. Keep this local to characters so map lighting can evolve independently.

## First implementation milestone — lineup in the character editor

- [x] Compare six stand-ins at one scale with a shared ground plane, rotation and clock. The lineup uses a separate camera on the View texture and leaves the editing panes intact.

Run `cargo run -- --character` and toggle **Lineup**. Click a name to isolate it and Shift-click more names to compare. Drag the preview to rotate or choose a fixed angle. Fit frames the selected group. The meter presets use the player's vertical field of view, so the nearest view can crop a wide group. Scrubbing pauses the four-second loop. Toggle Lineup again to resume editing.

The cowboy, society lady, businessman and performer use the Sniper, Medic, Spy and Heavy builds. The cowboy has a fitted costume study. The others have temporary costume shapes. The raptor uses its own rig. The spider's animated rods and wheel are a motion study. Its links change length, its feet slide and it has no IK yet. This preview reads loaded builds, excluding unsaved edits and prop models.

**Stage 2 prototype.** Toggle **Sculpted heads** to compare the four human studies with their original heads. Isolate one human and choose **Close-up** to follow the head during playback. Inspect jaw width from the front, nose and chin projection in profile, and the brow and sockets in three-quarter clay. Use the same paused frame for comparisons.

With **Sculpted heads** on, select one human to edit the temple width, jaw width and rounding, chin and nose projection, brow thickness, eye spacing and ear size. Turn **Hats** off to check the underlying silhouette. **Compare with preset** temporarily shows the starting shape for that character. Turn it off to see the draft again. **Reset this head** puts the original preset into the draft. Save it explicitly to replace a saved version.

**Cowboy clothing.** Turn on **Costumes** to see the [denim jacket and boots](character-references/README.md#cowboy-outfit). **Hats** works independently. The [outfit](../src/character_editor/lineup/costumes.rs) takes its measurements from the cowboy body preset, or the current draft when **Sculpted bodies** is on. The lineup hides the covered body meshes. The [skinning prototype](../src/character_editor/lineup/skinning.rs) builds two closed pieces for the cowboy, jacket with sleeves and trousers. The strongman has one connected body from neck to wrists and boot shafts. The lineup blends up to two bone transforms per vertex on the CPU and computes normals before dividing the triangles by material. This keeps the striped singlet and exposed skin aligned. The outline and shadows use the posed geometry. Heads, hands, footwear, cuffs and small costume details still follow individual bones. See the [pose study](character-references/README.md#continuous-skinning). This study lives in the lineup and keeps the class and rig files unchanged.

**Sculpted bodies** changes the four humans independently of the heads. Select one to edit shoulder mass, chest width and depth, waist width, belly projection, arms, thighs and calves. Turn off **Costumes** to see past the skirt and puffed sleeves. Compare the cowboy with the businessman from the front and side with **Hats** off. Check both standing and crouching.

[Body studies](../src/character_editor/bodies.rs) sweep rounded cross sections along the existing bones. The chest and pelvis share waist dimensions. Only changed sections regenerate. Each section still rotates rigidly, so look for gaps or overlaps during bends. The [society lady’s dress](character-references/README.md#society-lady-outfit) also follows body edits. Her [skirt and petticoat](../src/character_editor/lineup/skirt.rs) are open at the hem. Both follow the waist and widen around the posed drawers and stockings. The shape depends on the current pose, so the same frame looks the same when played or scrubbed. The [bodice and puffed sleeves](character-references/README.md#puffed-sleeves) share a continuous mesh from the waistband to the glove cuffs. The widest sleeve rings move with the upper arm, with blended weights at the shoulder and elbow. The plaid insert, collar, bow and gloves remain separate. None of these controls change the rig, collision or gameplay class.

**Save head** writes to `assets/user/lineup/heads/{key}.toml` and **Save body** to `assets/user/lineup/bodies/{key}.toml`. The keys are `cowboy`, `society_lady`, `businessman` and `circus_performer`. The lineup reads both sets on first opening. A missing file uses the original preset. Unsaved drafts survive switching views until the app closes. **Reload** discards edits to the selected study and reads its file again. An invalid file leaves the draft intact and shows an error. Changes to saved values outside the editor block saving until you reload. The class editor's Save command remains separate because these characters borrow other classes' rigs.

**Cowboy head comparison.** With the cowboy visible and **Sculpted heads** enabled, switch between **Original volumes**, **Control cage**, **Subdivision 1** and **Subdivision 2** (default). See the [clay and color studies](character-references/README.md#cowboy-subdivision-trial). The choice is local to the preview. All four views read the same eight head parameters and the same saved file. The control cage shows faceted quads. While dragging a slider at level 2, the preview switches to level 1 and restores level 2 on release. Use the existing sliders to move groups of vertices. Individual point editing is still future work.

The cowboy, society lady and circus performer share a [closed quad cage](../src/character_editor/heads/cage.rs) with support rows across the mouth, nose and brow, and a connected ear on each side. Each has its own [contours](../src/character_editor/heads/contours.rs). The lady and performer use subdivision 2, dropping to 1 during edits. Each Catmull–Clark pass splits each quad into four. Parameter changes preserve the vertex order within a level. The brows project onto the chosen mesh. The eyes and hair retain the earlier construction.

On these three subdivision heads the neck grows from a loop behind the chin and below the ears. The cage closes inside the shirt. Subdivision interpolates each vertex’s neck weight alongside its position. During posing, the jaw follows the head bone, the base follows the neck bone, and the rings in between blend the two transforms. The head-height control measures from chin to crown and leaves the shoulder end in place. The original volume comparison and the businessman still use separate neck meshes.

[Head studies](../src/character_editor/heads.rs) specify proportions relative to the head bone. For the original volume option, [volume extraction](../src/common/skeleton/volume.rs) samples a signed field at 56 cells per axis for the cowboy and 36 for the businessman. The cowboy and lady also have separate hair meshes at 32 cells per axis. Rounded boxes, capsules, local blends and cavities feed a surface nets mesh. The lineup generates these on first use and rebuilds only the edited mesh. Dragging uses 24 cells per axis and releasing restores the full resolution. Closing the lineup releases the meshes. This synchronous preview is limited to small rigid pieces. The portraits have static closed smiles. Animated mouths, expression controls, and pack-defined parameters are future work.

The four human head studies have [preview eyes](../src/character_editor/eyes.rs) and brows. In **Sculpted heads**, isolate a human and choose **Close-up**. The gaze sliders offset each portrait's resting gaze. The upper and lower lids follow vertical gaze. **Automatic blinking** samples the same four-second loop as the body, with a separate blink time per character. Scrub to 1.20 seconds for the cowboy or 2.60 for the lady to inspect closure. Disable automatic blinking to set **Lid closure** manually. **Reset gaze** restores the resting gaze and automatic blinking. These controls are preview state, excluded from saved proportions. See the [portrait comparison](character-references/README.md).

Remaining work
- [ ] Add pause, scrub, fixed angles and distance presets using gameplay projection. Compare synchronized poses and independent idles. Allow a single design to appear twice for before/after comparisons.
- [ ] Add clay, flat color, black silhouette, team colors and final shading. Include lighting presets, rim toggle, expression picker and a way to hide accessories.
- [ ] Block out all six studies with the simplest available geometry. Capture them together at portrait and play distances. Ask viewers to identify the four occupations and both creatures without labels, then teams while moving. Record confusions and revise.

Review the stills before committing to the generator. A successful first pass gives us six characters we would put on the main menu.

## Replacement sequence

### 1. Resolve shapes and build a static cast

- [ ] Keep the existing animator usable while replacing the body representation. Start at [rig files](../src/common/skeleton/rig_file.rs), [profiles](../src/common/skeleton/mesh.rs) and [body files](../assets/default/bodies). Compare shipped skeleton transforms, constraints and measures before changing proportions.
- [ ] Resolve named parameters with units, limits and expressions into plain numbers. Evaluate Birdbrain Plan and Store for this. Support mirrored pairs, explicit sides and asymmetric overrides. Check range endpoints and combinations. Keep cosmetic variations independent of gameplay dimensions.
- [ ] Author reusable named shape profiles for jaws, noses, hands and clothing. Expose skull and face planes, chest depth, taper, belly placement, limb mass and stance independently. Preserve swept cross sections alongside tapered capsules, rounded boxes and superellipsoids. Give hard, soft and subtractive volumes local blend widths.
- [ ] Prototype surface nets at rest. Compare face and body resolution separately. Preserve intentional planes and creases through smoothing and simplification. Inspect the same chin and lapel before and after reduction.
- [ ] Give fitted clothing its own skinned regions, loose collars and tails extra pose controls, and rigid accessories bone attachments. Omit covered anatomy where safe. Keep fabric, hair, leather and skin independently assignable. Sample texture graphs with rest positions and stable rest-space projection weights.

### 2. Movement and deformation

- [ ] Derive initial weights from volumes. Visualize and correct them locally. Test armpits, bent elbows, shoulders, hips, hands, neck and jaw. Add forearm and neck twist where needed.
- [ ] Add character-specific resting posture, breathing, stride, arm swing, gaze timing, turns, landings and idle gestures through existing [animation layers](rigs.md). Keep foot contact, movement speed and gameplay aim consistent. Compare two personalities on one build.
- [ ] Exercise the raptor's digitigrade legs, lateral eyes, tail and long jaw alongside the rest of the cast.

#### Clockwork spider IK and animation tests

- [ ] Define eight independently timed leg chains in rig data. Draw each chain’s root, bend directions, joint limits, foot target and actual contact in the editor. Scrub a full stride from above and in profile. Check that the upper links keep their outward arch and clear the glass.
- [ ] Start with two alternating groups of four feet. Try a slow ripple gait with the same rig. Turn in place, reverse mid-stride, cross a step and stop on a slope. Check planted feet for sliding, neighboring legs for crossings and joints for sudden flips.
- [ ] Move a target beyond reach. Show the residual distance and test a recovery step without stretching rigid links or snapping the globe to the target.
- [ ] Layer the ticking mechanism, body tilt and exploratory foot lift over locomotion. Interrupt the idle with a run and check that the raised foot rejoins the gait without disturbing planted feet. Keep the clock running through the transition.

### 3. Faces and speech

- [ ] Separate cosmetic face bones from physics, hitboxes, IK and body region claims. Give corpses a resting pose of their own. Prototype rigid eyes, teeth and jaw with localized soft deformations for cheeks, lips and lids. Derive offsets on the neutral mesh to preserve vertex correspondence. Compare with bone-only poses.
- [ ] Start with independent brows, lids, squints, cheeks and mouth corners, plus jaw opening. Add constrained gaze per eye, small glances and staggered blinks. Test a sideways smile, concern and delight at actual viewing distances.
- [ ] Compose character resting expression, mood, speech, gaze, blink and authored clip controls in that order. Define additive and override behavior per control. Let a clip replace only the channels it keys. Preview extremes and combinations in the editor. Map moods by rig.
- [ ] Try a Supermarionation-inspired jaw driven by a smoothed amplitude envelope baked alongside audio. Start it with local voice playback, close on silence, and give the raptor its own range. Judge the rhythm and charm before investing in viseme tracks. Keep facial posing local, skip invisible faces, and resume at current playback time.

### 4. Runtime parity and migration

- [ ] Prototype skinned pieces, shared joints and animated shadow proxies early. Preserve identical positions, normals and weights on both copies of a connected cut. Remap influences only after separation. Cap exposed cuts. Check first-person arms, detachable pieces, corpses and shadows against the old renderer.
- [ ] Cache by resolved content and generator version. Generate off the main thread on native and incrementally in the browser. Track join progress. Evaluate sending resolved builds against current pack transfer before changing the protocol. Test serialization and replay of corpse builds. Keep presentation data out of server simulation.
- [ ] Benchmark **12 versus 12** with all 24 bodies visible, shared and distinct builds, accessories, shadows and extra corpses. Measure cold and warm joins, memory, draw calls, vertices, joints, CPU and GPU frame times including p99. Compare on the same map and camera with the current renderer. Establish budgets from measurements. Repeat on browser as the build permits.
- [ ] Keep the old renderer selectable until visual review, parity tests and performance checks pass. Coordinate any format or protocol break with main before merging.

Defer detailed dentistry, tongues, wrinkle maps, nictitating membranes, secondary soft motion, dual-quaternion skinning and a viseme timeline editor until a visible limitation warrants them.

### Airborne lineup

Select **Airborne** to preview the jumping and falling pedal cycle. Pause and scrub to compare poses. With the lady visible and **Costumes** on, switch off **Skirt** and **Petticoat** to inspect the [drawers, stockings and shoes](character-references/README.md#dress-layers). The humans and raptor use their own airborne animations. The lineup spider folds alternating groups of four legs, keeping its feet clear of the ground.
