# Body templates: parameters, sides and skin

A rig file becomes a template: its numbers may be birdbrain expressions over parameters it
declares, and a body file sets those parameters. The flesh drawn on the bones is replaced by a
skin generated over hard and soft parts of the body's anatomy, and skinned to the bones. This is
for developers building classes, not for players. Faces (eyes, jaw, lips, lids and face
animation) build on this and are planned in [faces.md](faces.md).

The groundwork this extends is [skeleton-files.md](skeleton-files.md) (the rig file format, soft
constraints and the natural body posture) and [character-editing.md](character-editing.md) (the
character editor and saving). Expressions are birdbrain through `Field<T>`, as in
[variables.md](variables.md).

## Where things are

| Piece | File |
| --- | --- |
| The rig file format and `build_rig` | `src/common/skeleton/rig_file.rs` |
| `Build` and the skeleton | `src/common/skeleton/rig.rs` |
| Bone meshes today (`Profile`, `Ring`) | `src/common/skeleton/mesh.rs` |
| Body files and `ClassBuilds` | `src/common/class_file.rs`, `assets/default/bodies/<class>.toml` |
| Rig files | `assets/default/rigs/humanoid.toml`, `assets/default/rigs/raptor.toml` |
| Drawing a body: `BodyMeshCache`, `BuildKey`, materials | `src/game/body_mesh.rs` |
| The first-person arms | `src/game/viewmodel.rs` |
| Gibs and decapitation (`Ragdoll::keeps`, `BlownApart`) | `src/game/ragdoll.rs` |
| The head hitbox | `src/common/hitbox.rs` |
| Sun shadow proxies | `src/game/sun_map.rs` |
| The lit material and triplanar textures | `src/common/air_lit.rs`, `src/common/air_lit.wesl` |
| A field that may be an expression | `src/common/field.rs` |

## Decisions

### A template is resolved once, and only the result is used

A body is made in one step: a rig template and a body file's parameter values are resolved into
a **resolved body**, a flat rig with plain numbers and no expressions, together with its skin.
The editor shows the template. The game, the server and the wire only ever see resolved bodies.

- **The server sends resolved bodies**, never templates, so a client never evaluates a body's
  expressions and nothing depends on two machines computing the same bits.
- **`ClassBuilds` holds resolved bodies.** A corpse's `CorpseBuild` refers to one by class key
  and content hash rather than carrying a `Build` to rebuild from.
- **A resolved body is cached by hash** of its template's text and its values, in
  `cache/bodies/{hash}.bin`, as the nav graph and lightmaps are. Generating the skin costs far
  more than `build_rig` does today, so a client builds each class once.
- **Everything after the resolve step keeps plain `f32`s.** `Skeleton`, `Bone`,
  `JointConstraint`, IK and the ragdoll do not change for expressions.
- **`scale` is applied after the expressions**, as it is today: an expression gives meters at
  scale 1. `scale` is the one build number that stays outside the parameter system.

### Parameters replace lengths

`[[lengths]]` becomes an ordered `[[params]]` list. A row has a `name`, a `default` (a literal or
an expression), a `unit` (`m`, `deg`, `share` or none) and an optional slider `range`. A row may
read the rows above it, ordered by birdbrain's `Plan` as the map's Variables are.

```toml
[[params]]
name = "arm"
default = 0.62
unit = "m"

[[params]]
name = "shoulder_slope"
default = 4.76
unit = "deg"
range = [0.0, 20.0]

[[bones]]
name = "clavicle"
mirror = true
parent = "chest"
direction = "=(side, -tan(shoulder_slope), 0)"
length = "shoulder"
```

- **A body file gives values, not expressions**: `[params]` of literals, overriding defaults by
  name. All logic stays in the template, and a body file reads as a list of slider positions.
- **What may be an expression**: lengths and shares, `at`, `offset`, `direction`, `sole`,
  constraint stops and centers, the head box, and every number of the skin's parts. Each is a
  `Field` of the matching type (`f32`, `Vec2`, `Vec3`).
- **What stays literal**: the bone set, names, parents, sides, limbs, regions, feet, the `look`
  and `twist` lists, `[[eyes]]` and face controls. Clips, anatomy, hitboxes and IK find bones
  by name, so structure is not a parameter. A body with an optional tail is a second rig with
  `clips_from`.
- **`girth` and `belly` stop being fields of `Build`.** They become ordinary parameters the
  humanoid declares, read by its skin parts. The twelve body files are rewritten once; there is
  no migration chain.
- **A slider's range is a promise.** The tests that loop over builds also run each parameter
  at both ends of its range on the default build, so a range cannot reach a body that fails
  them.
- **A failed resolve drops the build** with a warning, as a build taller than
  `TALLEST_CLASS_HEIGHT` is dropped today. In the editor the resolve runs `BestEffort` and the
  last body that resolved stays on screen, as an orange feature does in the map editor.

### Sides are declared; asymmetry is allowed

Today `build_rig` mirrors a bone's abduct when its midpoint lies right of `x = 1e-4`, which a
direction parameter could flip without an error.

- **Every bone has a `side`**: `left`, `right` or `center` (the default). Constraint mirroring
  reads the side, never the geometry.
- **`mirror = true` makes a pair.** One entry named `clavicle` becomes `clavicle.l` and
  `clavicle.r`, with its parent's side suffix added where the parent is mirrored too, and its
  direction, offset and skin parts reflected across the body's YZ plane. An expression in a
  mirrored entry may read `side`, −1 on the left and 1 on the right.
- **Each side may differ.** A parameter may have a per-side value, `arm.l` and `arm.r` in the
  body file, which defaults to the shared `arm`. A mirrored entry reads its own side's value.
  A Charger-style arm is one override plus heavier skin parts on that side.
- **A bone with no partner** states `side = "right"` (or left) and mirrors nothing, so an extra
  limb on one side is an ordinary bone.
- **Existing rig files are rewritten** with `mirror = true` in place of each written-out pair,
  and the resolved rigs are checked bone by bone against today's.

### The head hitbox is its own parameter

`hitbox::head_box` encloses the head bone's thickness and length, so a bigger head would mean
easier headshots. A rig's `[head_box]` instead states a `size` and an `offset` in the head bone's
frame, each a field. The head's skin does not reach the hitbox. A test checks each shipped class's
box against its stated size, and the humanoid's defaults are set to today's box on the default
build.

### Skin: a field over hard and soft parts

The chamfered blocks are replaced by one skin stretched over the body's anatomy. A rig file
lists **parts**, each riding a bone:

- **Hard parts**: bone shafts as capsules, a skull, a rib cage, a pelvis, a jaw, knuckles. The
  skin fits closely over them.
- **Soft parts**: ellipsoid and capsule masses for muscles, fat, a belly and organs. The skin
  blends over them with a wider radius. A soft part may ride two bones with a share each, for a
  mass that spans a joint (a buttock, a shoulder cap).
- **Cavities**: parts that subtract, for the mouth and the eye sockets (see
  [faces.md](faces.md)).

```toml
[[parts]]
name = "skull"
bone = "head"
kind = "hard"
shape = { ellipsoid = "=(0.09, 0.11, 0.1) * head_size" }
at = 0.55

[[parts]]
name = "biceps"
mirror = true
bone = "upper_arm"
kind = "soft"
shape = { capsule = { radius = "=0.04 * muscle", from = 0.25, to = 0.8 } }
offset = "=(0, 0, -0.02)"
blend = 0.03
```

How the skin is made:

- **The field** is the smooth union of every part's distance, each with its own blend radius,
  minus the cavities, moved out by a skin thickness. Hard parts default to a small blend and soft
  parts to a large one.
- **It is extracted at rest**, with the mouth and eyes open (see [faces.md](faces.md)), by
  surface nets on a grid sized to the body, then smoothed and reduced to a vertex budget per
  class (about 8,000 to start). Surface nets is chosen over marching cubes for fewer slivers.
- **Skin weights come from the field.** A vertex's weights are each part's share of the smooth
  union at that point, given to that part's bone or bones, keeping the four largest. A biceps
  mass weights its skin to the upper arm, and a mass spanning the elbow splits between both
  bones. Nobody paints weights.
- **Skinning is linear blend** with twist bones on the forearm and neck, which spread a twist
  along the limb. Dual-quaternion skinning needs a vertex shader of our own and is left for later.
- **It is generated off the main thread** natively. On wasm it runs in chunks across frames as
  a `BakeJob` does. Joining a server counts body generation in the joining screen's build steps.
- **The old bone meshes stay behind a switch** until the skin draws everything they draw:
  bodies, corpses, gibs, the viewmodel and shadows.

### Skin pieces

One skinned mesh cannot hide one bone, and three things hide parts of a body: gibs
(`Ragdoll::keeps`), decapitation (`BlownApart::Head`) and the first-person arms. So the skin is
cut into **pieces** along cut lines the rig states, at the neck, the waist, each elbow and each
wrist for the humanoid.

- **A cut duplicates the vertices along it** with the same positions and normals, so the whole
  body shows no seam.
- **Each piece also has a cap** over each cut, drawn only while the piece is shown without its
  neighbor: a gib's stump, a neck, a first-person elbow.
- **A piece is a set of bones**, and `Ragdoll::keeps` chooses pieces instead of bones. A gib that
  keeps a bone keeps the piece that bone's skin is cut into.
- **A cut line is a plane in a bone's frame**, so it moves with the parameters. Vertices weighted
  across a cut are given to the side their largest weight is on, and their weights renormalized.

### First-person arms are skin pieces

The viewmodel draws the forearm and hand pieces, cut at the elbow, skinned to the same bones
`place_the_viewmodel_arms` solves today, in eye space from the rest pose. The elbow cap closes
the cut, though it is behind the near plane in the usual framing. An arm that did not reach is
still not drawn. The meshes and material are the body's own, as they are today, so a first-person
forearm is the third-person forearm seen closer.

### Skin detail: color and normal maps in rest space

The look is plausible but stylized, so there are no pores. Skin may have a color map and a normal
map for wrinkles, creases and detail, laid on as `LitMaterial`'s triplanar texture is.

- **Textures are sampled in rest space.** `lay_on_triplanar` reads the mesh's own space from the
  drawn position. On a skinned mesh that is the posed position, so a texture would slide over the
  skin as the body moves. The skin carries its rest position as a vertex attribute, and the
  triplanar lookup reads that instead.
- **Detail is a texture-graph material** per class, picked in the character editor as a prop
  surface's material is.
- **Wrinkles that follow the face** (a brow's creases when it is raised) are a second normal map
  blended in by a face control's weight. This is later work, in [faces.md](faces.md).

### Drawing a skinned body

Nothing in the repo uses `SkinnedMesh` yet.

- **A body becomes a root with one entity per skin piece**, each a `SkinnedMesh` whose joints are
  the body's bone entities, in place of a mesh per bone.
- **`BodyMeshCache` keys by resolved body hash** rather than `BuildKey`, and holds the pieces.
- **Tint, fire glow and `BodyMaterials` work unchanged**: Bevy's mesh pipeline skins
  `ExtendedMaterial`s such as `LitMaterial`.
- **Each `ShadowProxy` copies its mesh's `SkinnedMesh`**, or a body's shadow stays in the rest
  pose. A test checks a proxy of a posed body moves with it.
- **Prop parts bound to bones** (a body file's `model` and `[[parts]]`, hats, armor) stay rigid
  props. A bone with a prop part may leave the skin out over that part, by a cavity the part
  states.

## Checklist

1. **Resolve step.**
   - [ ] `[[params]]` with units and ranges; `Field`s for every number listed above; a body file's
         `[params]` of literals.
   - [ ] A resolved body type with plain numbers, built by birdbrain's `Plan` and `Store`.
   - [ ] Shipped rigs resolve bit-identical to today's skeletons on every shipped build.
   - [ ] `girth` and `belly` as parameters; body files rewritten.
   - [ ] Tests loop over shipped builds and each parameter's range ends.
2. **Sides.**
   - [ ] `side` on every bone; constraint mirroring reads it.
   - [ ] `mirror = true` expanding to pairs; `side` readable in expressions; per-side values.
   - [ ] Shipped rigs rewritten with `mirror`, checked bone by bone.
3. **Head box.**
   - [ ] `[head_box]` with size and offset; `head_box` reads it; defaults match today's box.
4. **The wire and the cache.**
   - [ ] The server sends resolved bodies; clients never resolve.
   - [ ] `cache/bodies/{hash}.bin`; `CorpseBuild` refers to a resolved body.
   - [ ] A postcard round-trip test for the resolved body.
5. **Character editor.**
   - [ ] Proportions sliders from `[[params]]`, by unit and range; per-side values.
   - [ ] The Rig tab edits expressions with an error line, as the weapon editor does.
   - [ ] Skin parts drawn over the body, picked and edited.
6. **Skin.**
   - [ ] Hard, soft and cavity parts in the rig file.
   - [ ] Surface nets extraction at rest, smoothing and reduction to a budget.
   - [ ] Weights from the field; twist bones on forearms and necks.
   - [ ] Generated off the main thread, chunked on wasm, cached.
   - [ ] Humanoid and raptor parts authored to match today's silhouettes, then reshaped.
7. **Pieces.**
   - [ ] Cut lines in the rig; duplicated vertices; caps.
   - [ ] `Ragdoll::keeps` and decapitation choose pieces.
   - [ ] First-person forearms and hands as pieces.
8. **Drawing.**
   - [ ] Skinned pieces in place of bone meshes, behind a switch until parity.
   - [ ] Shadow proxies skinned.
   - [ ] Rest position as a vertex attribute; triplanar detail read from it.
   - [ ] The old bone meshes and `Profile` removed.
9. **Later.**
   - [ ] Named profiles of parts, chosen by name.
   - [ ] Soft parts that jiggle: a spring per soft part, drawing only.
   - [ ] Dual-quaternion skinning.
