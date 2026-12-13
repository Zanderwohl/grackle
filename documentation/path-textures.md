# Path textures: a material laid along a path

A path texture lays a second material over the map's surface in a band around
a path, fading out at its edges: a worn track across a courtyard, a dry
riverbed down a canal, a muddy rut along a fence. It adds variation to an area
whose rooms are painted one material per slot. This is the plan; the checklist
is at the bottom.

## Where it starts (December 2026)

- A path ([paths.md](paths.md)) is a chain of spans drawn in plan. Its entity
  carries `PathCurve`, and `drape_paths` lays it onto the baked floors as
  `PathLine`, again whenever a room under it is rebaked. Path walkers are its
  only consumer.
- A room's slots are `StandardMaterial`s from `MaterialLibrary`, with world-space
  `UV_0` in tiles of `MATERIAL_TILE_METERS` and a lightmap on `UV_1`
  (`world_surface::slot_meshes`, `paint_rooms`, `put_slots_on_the_sheet`).
- Decals ([decals.md](decals.md)) cut a box out of the baked faces into one
  piece per room, `PaintedOn` that room's `BakedRoomGeometry`, lifted 1 mm,
  blended and lit by the room's lightmap (`light_decals`).
- [surfaces.md](surfaces.md) plans a `Paint` feature (a box and a material) and
  a clean/worn blend driven by geometry inputs. Neither is built.

## Techniques considered

### A. An overlay mesh, cut from the baked faces (chosen)

The decal approach with a different shape. For each room the band reaches,
take its faces, cut them into small cells, give each vertex an opacity from its
distance to the path, and draw the result over the room in the stamp material,
blended, lit by the room's lightmap.

- No new shader: `StandardMaterial` multiplies its base color's alpha by the
  mesh's vertex color, so the stamp material's own color, metallic-roughness and
  normal maps are drawn as they are on a wall, with the vertex alpha as the mask.
- Rooms are untouched, so room bakes, auto-bake, the sun bake and postcards
  need no change. The faces it reads are triangles and normals, so a footprint
  room, stairs and later displacements work as they are.
- It works per room, as decals do, and follows a room's rebake through the same
  relations.

Costs: one transparent draw per room piece, and opacity is interpolated across
cells, so the feather is only as smooth as the cell size (see "Cells" below).

### B. Blend inside the room's own material (rejected for now)

Replace each room slot's `StandardMaterial` with a material extension that
samples a second material through a mask texture. The result would be exact per
fragment, with no extra draw, but:

- every slot would need a material per combination of stamps over it, and a
  slot under two stamps needs two layers, so the extension grows a layer count;
- the mask must come from somewhere per fragment: a texture per slot, which is
  the full atlas bake surfaces.md plans and has not built, or a path in a
  storage buffer, which WebGL 2 does not have;
- it rewrites `paint_rooms`, `put_slots_on_the_sheet` and every warm-up for one
  feature.

The atlas bake in surfaces.md is the right home for this later: once walls bake
to atlas pages, a path texture becomes one more layer in that bake, and the
overlay meshes go away. Nothing in plan A's feature or its file has to change
for that.

### C. A mask texture in plan, sampled by world `x` and `z` (rejected)

One texture per path texture, a distance field over its bounds, sampled in a
shader. It cannot tell a bridge from the floor under it, it needs a custom
material anyway, and the vertex mask in A is good enough at a 15 cm cell.

## Decisions

### A feature that names a path

`PathTexture` is a map feature (`src/editor/path_texture.rs`), as `PathWalkers`
is: it references a path by `FeatureId` and lists it in `parent_ids`, so
reordering stops at it and an edit to the path reaches it. A missing path is a
line in orange in the inspector. Its fields:

| Field | Meaning | Default |
| --- | --- | --- |
| `path` | The path it follows | picked |
| `radius` | Meters from the path's line to where the fade starts | 1.0 |
| `feather` | Meters over which opacity falls from `strength` to nothing | 0.5 |
| `strength` | Opacity inside the radius, 0 to 1 | 1.0 |
| `material` | A material or a palette role, picked as a room slot's is | none |
| `slots` | Which of floor, walls and ceiling it lands on | floor only |
| `breakup` | Meters the edge wanders, from world-space noise | 0.0 |
| `grain` | `World` (tiles as the room does) or `AlongPath` | `World` |

Every field round-trips through serde, and the feature crosses the wire in the
blueprint's text like any other.

### Distance is measured from `PathLine`, in 3D

The band is everything within `radius + feather` of the draped line. A vertex's
distance is its plan distance to the nearest segment of `PathLine`, and it is
taken only if its height is within `REACH` (0.6 m, the drape's `REACH_UP`) of the
line's height at that nearest point. So a band on a bridge does not stain the
floor under it, and a band laid up a ramp follows the ramp. Walls, when chosen,
take the band up to `REACH` above the line, which is what a riverbank stain
needs.

Opacity is `strength * (1 - smoothstep(radius, radius + feather, d + n))`,
where `n` is `breakup` times value noise in world `x`, `z`. Noise is in world
space (surfaces.md's rule), so a Mirror's copy has a different edge from its
source.

### Cells

A face cannot carry a curve's falloff across one triangle, so each face the
band's bounds touch is cut on a grid of world axes, `CELL` across at its finest
(`min(feather / 3, 0.25)`, at least 5 cm), each cell clipped to the face with the
same Sutherland–Hodgman clip `decal::cut` uses. The face is first cut into
squares about 2 m across, and a square is split in four only while the band's
edge may pass through it: one wholly inside `radius - breakup` is kept whole and
one wholly beyond the reach is dropped, by the distance from its vertices' mean
plus the farthest vertex. So a hard edge on a wide band costs cells along its
edge, not across its area. Every kept polygon gets a vertex wherever its edges
cross a grid line, so a large square meets the small ones beside it vertex to
vertex. A polygon whose corners all take no opacity is dropped.

`decal::clip` is `pub(crate)` and the band cutter lives beside it in
`src/common/path_texture.rs`, a pure function of faces, the line and the
settings, so it is tested without an app.

### Pieces follow rooms, as decals do

Each room the band reaches gets one piece: a child mesh `PathTexturePieceOf` the
feature's entity (`linked_spawn`) and `PaintedOn` the room's
`BakedRoomGeometry`, so a room going away takes its piece. Pieces are cut again
when:

- the feature changes (its own serde form, compared as the timeline compares);
- its path's `PathLine` changes, which already happens after any rebake under it;
- a room's `faces_hash` changes.

The cut waits `bake_job::SETTLE_SECONDS` after the latest of these, as the room
bake does, so dragging a path node rebuilds once when the drag stops. It is
cheap enough to run on the main thread at first; it moves to the async compute
pool if a long path shows up in the frame time.

`PaintedOn` and `light_decals` are shared, not copied: `light_decals` lights any
mesh carrying `PaintedOn`, `Lit` and `Charted` (the room's `faces_hash` its
`UV_1` was cut against), so a path texture piece takes its room's lightmap by the
same `MeshTag` on the light sheet.

The code is [`src/game/path_texture.rs`](../src/game/path_texture.rs): a
`Stamp` on the feature's entity records when it last changed and the box its
pieces can reach, so a rebaked room recuts only the stamps that reach it, and a
repaint or palette change recuts all of them. The first cut does not wait.
Dressing is apart from cutting and runs every frame: it resolves the material
through the palette by the feature's `Side`, asks `MaterialLibrary` for it ahead
of its queue, and puts a blended copy of the library's material on every piece,
kept per library material. A material not baked yet leaves the pieces undrawn
until it lands.

### Drawing

- `UV_0` is world space in `MATERIAL_TILE_METERS`, computed as
  `world_surface::slot_meshes` computes it, so `World` grain lines up with the
  room's own tiling. `AlongPath` sets `u` to arc length along the line and `v`
  to signed distance across it, for materials with a direction (tire ruts,
  flow lines), as `StairsGrain` does for stairs.
- `UV_1` is the room's lightmap chart, exactly as a decal's: every vertex lies
  on a face.
- Tangents are generated (mikktspace), since the stamp's normal map is read.
- The material is a clone of the library entry's `StandardMaterial` with
  `AlphaMode::Blend` and a depth bias, kept per material name. A role resolves
  through the palette by the feature's `Side`, as a slot does.
- Pieces are lifted half a millimeter, under a decal's 1 mm, and their material's
  depth bias is `STAMP_DEPTH_BIAS` (1000). Bevy sorts blended meshes by distance
  plus that bias, so a stamp is drawn before every decal and particle over it;
  in the depth test the same bias keeps it in front of its floor.
- A slot painted `skybox` or `pit` takes no stamp, and a stamp naming either draws nothing.

### Mirrors

`mirror` carries `PathTexture` across like any feature. A copy must follow the
copy of its path, not the original: when the path is a source of the same
Mirror, the copy references `{path}@{image}`; when it is not, the copy stamps
the original path's line reflected, which is the copy's own geometry carried
through `Mirroring`. The first case is what a mapper means, so it is built
first; the second waits until somebody needs it.

### Editing

- A wizard entry, **Path Texture**, beside Path Walkers: one feature step taking
  a path (the selected one, or a click).
- Inspector: the path (with Pick), radius, feather, strength, breakup, the
  material picker (`PickerKind` for materials, offering roles), the slot
  checkboxes and grain.
- The band's inner and outer edges are drawn along the path's curve, the outer
  one fainter, under the Paths Show switch.
- `picked_by` offers the band's pick boxes along the line, so clicking the
  stamped area in the view selects it before the path under it.
- `resources_named` lists the material's file, so it is sent once materials are
  sent at all.

### Where it runs

Drawing only. The plugin is added in `launch.rs` beside `DecalPlugin`, not in
the server app: nothing about gameplay reads it, the nav bake ignores it, and a
dedicated server draws nothing. It needs nothing native, so it builds for wasm.

## Open questions

- **Order between two stamps that overlap.** Both are blended on the same
  surface and Bevy sorts transparent draws by their distance to the camera,
  which is equal for two pieces with the same origin. The first cut accepts
  either order. If it matters, each stamp's depth bias steps by its place in
  the timeline, staying well above the decals' 8.
- **Radius per node.** One radius for the whole path is the first cut. A width
  at each node, interpolated along each span, is the path checklist's "width
  per path" item and fits the same cutter.

## Checklist

- [x] Plan
- [x] `src/common/path_texture.rs`: cut faces into cells, opacity from
      `PathLine` with height reach, breakup noise, `World` UVs; tests for
      opacity at the radius and edge, a bridge over a floor, and an empty band
- [x] `PathTexture` feature, serde, `parent_ids`, a line in the inspector for a
      missing path; added to `one_of_every_feature`
- [x] Pieces per room, `PaintedOn`, recut on feature, `PathLine` and
      `faces_hash` changes after the settle wait
- [x] Blended stamp material per name, roles through the palette, sky and pit
      refused, lit through the shared `light_decals`
- [x] Wizard entry, inspector, band edges under the Paths Show switch, pick boxes
- [x] Warm-up: one zero-area stamp piece in `warm_up_decals`
- [ ] Mirror copies follow the path's copy
- [x] `AlongPath` grain
- [x] Under decals and everything else blended (`STAMP_DEPTH_BIAS`)
- [ ] Overlap order between two stamps
- [ ] Radius per node
- [ ] Fold into the atlas bake once surfaces.md's full bake exists
