# Lighting: a sun map in place of the sun bake

This plan replaces how the sun reaches the map. The checklist is at the bottom.
[sun.md](sun.md) describes the system it replaces, and stays the reference for
what is kept (charting, the lattice, `Brightness`, `SunPosition`, light modes).

## Where it starts (December 2026)

- **Point lights** are real-time and look right. This plan does not touch them.
- **Sun on walls** is baked on the CPU into a lightmap per room, at
  `lightmap::TEXEL` (0.25 m), `SUN_RAYS` (8) rays per texel across the sun's
  disc (`LitSurface::sun_reaching`). It is the slowest part of the bake, and the
  part that looks worst: shadow edges step at texel size and the blend between
  sun and shade is blotchy.
- **Sky light and one bounce** are gathered on the CPU every meter
  (`AMBIENT_STEP`), 64 rays a sample (`LitSurface::ambient`), and interpolated
  onto the texel lattice.
- **Things that move** get one `MeshTag` per mesh (`game/sunlit.rs`): one ray
  toward the sun from the thing (`OpenSky::sees_sun`) for an on/off sun, and the
  air's light from a 2 m lattice (`AirLight`). A body half in a light shaft is
  lit all over or not at all, and the lattice's cells show as steps.

## The idea

A point is sunlit when nothing solid lies between it and the sun. The set of
sunlit points is a 2D shape extruded along the sun's direction, not a set of
cubes. A depth texture rendered from the sun's direction stores that shape
exactly: each texel holds how far along the sun's direction the first occluder
in its column is. Testing a point is one projection and one comparison, and it
works the same for a wall pixel, a pixel on a body and a point in the air.

That texture is the **sun map**. Everything about the sun moves to it, out of
the bake.

## Decisions

### The sun map draws only the solid faces turned away from the sun

The map's surface faces into the air. Take a ray from a point in the air
toward the sun. The first face it meets is entered from the face's air side,
so that face's normal points away from the sun. A face whose normal points
toward the sun can never be the first occluder of anything.

So the sun map draws every **non-sky** face of the map's surface whose normal
points away from the sun, and nothing else:

- **This is the old rule, without the ray caster.** sun.md's rule is "a point
  is sunlit when the first face toward the sun is sky". A ray leaves the closed
  union of rooms through some face; if that face is solid, it faces away from
  the sun and is in the map. So a point is in the sun map's light only if its
  ray leaves through sky.
- **One difference, accepted:** a solid face further out along the ray, past
  the sky face (another room hanging above a skylight), now casts a shadow. The
  old rule stopped at the sky face. The new behavior matches what a building
  above would do.
- **No acne.** A surface the sun lights faces the sun, so it is never drawn
  into the map it is tested against. The only self-comparison is at the line
  where a wall turned away from the sun meets a floor, which a small offset
  along the receiver's normal covers.
- **The faces are chosen on the CPU** (`sun_map::casts`) and drawn with culling
  off, so nothing depends on which way a face's triangles wind. The mesh is
  rebuilt when the sun moves, which costs a pass over the faces and no rays.
- **Sky faces are left out of the mesh**, so what is sky is part of what the
  mesh is built from, as it is for `OpenSky` today: the slot by normal, the
  room's `RoomSurfaces`, then the palette (`Palette::paint`).
- Blocks and stairs are faces of the map's surface like any room's, so they are
  in it. Placed props are not, as they are not today (see "Things that move do
  not cast" below).

Bevy's `DirectionalLight` is still not used. sun.md explains why: Bevy applies
it to every mesh a camera draws whatever the mesh's layers, and its shadow pass
culls exactly the faces this map needs. The sun stays a term our own shaders
add.

### The map covers only the sky faces, as the sun sees them

Light enters only through sky faces, so a point whose column misses every sky
face is in shade. The map's bounds are the sky faces' footprint in sun space
(the plane square to the sun's direction), and a lookup outside the bounds
reads as shade. A map with no sky faces has no sun map, and its sun term is
zero.

- The texel is the footprint's longer side over the map's size, never finer
  than 1 cm. The size starts at 2048², so a 50 m courtyard is about 2.5 cm a
  texel. A map with a 200 m sky footprint gets 10 cm; if that looks too coarse,
  the fix is a tile per cluster of sky faces, not a bigger texture.
- The image is `Rgba16Float` (see "It is rendered, not baked"), holding the
  distance along the sun's direction from the near plane, cleared to "no
  occluder". At 2048² the image is 32 MiB, and the camera's own float main
  texture and depth buffer add about as much again. A render pass of our own
  writing straight into an `R32Float` image is the later saving.

### It is rendered, not baked

The sun map is one orthographic draw on the GPU, on its own render layer
(`render_layers::SUN_MAP`), into an image (`game/sun_map.rs`). Its mesh, image
and camera are rebuilt when the faces, what is sky, the sun's position or the
light mode change.

- **The camera draws every frame while there is a map.** Drawing once would
  race the pipeline's compilation, which on some platforms finishes frames
  later and would leave the map empty, so everything sunlit. It is one draw of
  a static mesh. Turning the camera off once the pipeline is known to be ready
  is a later saving.
- **The depth is encoded in two channels of an `Rgba16Float` image**
  (`sun_map::encode`): a Bevy camera draws into a float main texture and copies
  it out, so a single half-float channel would keep only centimeters. `r` holds
  1024ths of the range and `g` the remainder, about a millimeter over hundreds
  of meters. The camera has no multisampling, tonemapping or dithering, each of
  which would change the values.
- **No settle wait and no disk cache.** It is expected to cost milliseconds.
  Measure that before adding either.
- **Not in `BakeSystems::All` and not on `BakeProgress`.** A round does not
  wait for it, and the Bakes panel has nothing to show for it. The startup
  screen and joining wait for its first draw, as they wait for the room bake.
- **Drawing only.** Nothing gameplay-related reads it, as with every bake (see
  "Nothing reads a texel" in sun.md). The server app does not add its plugin,
  so a dedicated or hosted server draws no sun map; `SunMapPlugin` is added in
  `launch.rs`, beside `PostcardBakePlugin`.

### Soft edges come from the distance to the occluder

The sun is a disc (`sunlight::SUN_RADIUS`), so a shadow's edge widens with the
distance from the occluder to the receiver. The lookup is two steps:

1. **Blocker search:** average the occluder distance over a small region round
   the receiver's texel, counting only texels nearer the sun than the receiver.
   None means fully lit.
2. **Filter:** compare against the map over a disc whose width is
   `(receiver distance − blocker distance) × tan(SUN_RADIUS)`, never under one
   texel, and return the lit fraction.

Both use a fixed sunflower pattern of points (the one `sunlight::sunflower`
uses), not a random one, so a frame is the same on every machine and nothing
shimmers from frame to frame. The edge under a window ledge 30 cm up is sharp;
the edge of a 6 m wall's shadow at the far side of a courtyard is wide.

### One shader function lights walls and things that move

`sun_visibility(world_position, normal)` is written once in WESL and called by:

- **`LitMaterial`** (`air_lit.wesl`): bodies, corpses, projectiles and every prop
  surface. It replaces the `OpenSky` bit in the `MeshTag`, so sun on a body is
  per pixel. `OpenSky` and its probe positions (`CHEST`, `ABOVE_ORIGIN`) go.
- **Room slot meshes**, which move from plain `StandardMaterial` to an
  extension of it that keeps reading the lightmap and adds the sun term. It may
  be `LitMaterial` itself with a flag for "the ambient comes from a lightmap";
  decide when writing it.
- **Decals and path textures**, which are lit by their room's lightmap
  (`light_decals`). Without the sun term a spray in a sunlit patch would read as
  shade.

The sun term is `N·L × visibility × illuminance`, with the illuminance as
`sunlit.rs` computes it now (`SUN_BRIGHTNESS × π` scaling), so a wall and a body
in the same sunlight stay equally bright.

**The lightmap no longer holds the sun.** It holds the base ambient, sky light
and the bounce. Those are smooth, so the lightmap's texel may grow; decide by
looking once the sun is out of it.

Fullbright and Halfbright keep their meaning: no lightmap, the global ambient
raised, and no sun term.

### Things that move cast from a fine map near the view (stage 4)

Stages 1 to 3 left the sun map static: nothing that moves cast a sun shadow.
Stage 4 adds a second sun map, the **fine map**, drawn every frame:

- **It covers 10 m round the view**: a square 20 m a side in the sun's frame,
  centered on the point under the view in use (the play camera, a spectator
  camera, or the map editor's perspective viewport). At 1024 texels a side, a
  texel is 2 cm, against the static map's coarser texel. Its center moves in
  whole texels, so a shadow's edge does not crawl as the view moves.
- **It draws the static casters too**, so within 10 m it is the whole answer
  and the static map is not read. It shares the static map's direction, near
  plane and far plane, so a room overhead still shades the floor under it, and
  one encoded depth means the same in both. The static caster mesh joins its
  layer; nothing about the static map changes, and it is still drawn only when
  the faces, the sky or the sun change.
- **It fades into the static map over a 1 m ring**: a point less than 9 m from
  the view reads the fine map only, a point past 10 m the static map only, and
  between the two the visibilities are blended by distance. So a shadow does not
  appear or vanish at a line as someone walks; a moving thing's shadow fades out
  from 9 to 10 m. The distance is horizontal from the view's position, so
  looking up or down changes nothing.
- **Outside the static map's bounds is still shade.** Sun only enters through
  the sky faces the static map covers, so the fine map's answer is multiplied by
  the static map's "inside the bounds" test.

**Which things cast is a marker, `FineShadowCaster`**, on a root: bodies,
corpses and gibs, the animation grid's bodies, placed props and pickups, held
weapons in third person, and projectiles. Not the viewmodel, a spawn point's
preview body, a class portrait, the prop editor's figure or a thumbnail's
studio, none of which carry it. For each mesh under a marked root,
`game::sun_map` keeps a **shadow proxy**: a child entity with the same `Mesh3d`,
the sun's depth material and only the fine map's render layer. A camera draws
an entity with its own material, so the mesh cannot simply join the layer. As a
child the proxy follows every bone, and hides when its mesh is hidden, as a
gib's missing parts are. **Our own body casts**, in first person too, so a
player sees their shadow on the floor; its proxies are on the fine map's layer,
not `INSIDE_HEAD`, so the eye's hiding does not reach them.

**A body's shadow falls on itself.** Movers are drawn with their faces toward
the sun culled, so the map holds each body's far side. A point on the lit side
of an arm is then not shaded by the arm's own near surface (no acne), but is
shaded by a head or a weapon between it and the sun. The static casters keep
culling off, since their mesh holds only faces turned away already. Two depth
materials, then, or a flag on one: a separate pipeline, so it joins the
warm-up.

Fullbright and Halfbright draw no fine map, as they draw no static one. The
dedicated and hosted servers draw neither, since nothing there renders.

### Sky light moves to the GPU, after the sun

Once the sun is out of the bake, what is left is the gather. It can use the
same pass as the sun map: render the map's away-facing solid faces from each of
about 64 directions over the sphere, one direction at a time, and after each
render draw every room's charts in their `UV_1` space and add, per texel,
`max(0, N·d) × sky color(d)` where the texel is visible from direction `d`. That
makes sky visibility exact at the texel's resolution, which darkens corners and
creases with no separate occlusion term.

The bounce is harder on the GPU, because a direction map knows the first
surface from outside, not the first surface seen from the texel. Two
candidates, to choose between once the sky term is in and measured:

- keep the CPU bounce at 1 m, with its "is the hit point sunlit" ray replaced
  by a sun map lookup on a CPU copy;
- gather from the sun map's sunlit texels as small lights (a reflective shadow
  map), ignoring visibility between them and the receiver.

### Air light becomes a texture sampled per pixel

The sun in the air is the sun map's job, so the air lattice only carries sky
light and bounce, which are smooth. It stays a lattice, but is uploaded as a 3D
texture over the map's bounds and sampled with trilinear filtering in
`LitMaterial` from the pixel's world position, so no step between cells shows.
The `MeshTag` packing (`air_light::pack`) goes.

Trilinear filtering across a wall mixes the two rooms' light. Samples inside
solid are filled from their air neighbors before upload, and the lattice may go
to 1 m; check a bright room beside a dark one before choosing.

## Benchmark

**Canyon** (`assets/user/blueprints/canyon.gmb`) is the map every stage is
measured and judged on. It is the user's hand-made level for testing the
tools, so it has footprint rooms, many sky faces and the most surface of any
map (sun.md's charting section names it). It is in the user pack, which is
gitignored, so it is copied from the main checkout into a worktree's
`assets/user/`, as CLAUDE.md asks. Before stage 1 changes anything, record the
old bake's time on it and F12 screenshots from a fixed set of spectator
cameras, so each stage is compared with the same views.

The views are the postcard bake's: one through each spectator camera and one
from above, written to `cache/postcards/user/canyon/` once the light has
settled. To repeat a run, launch with an empty write folder, so nothing is read
from a cache:

```bash
./target/debug/grackle --map assets/user/blueprints/canyon.gmb --write-dir /path/to/empty/folder
```

and read `Baked sunlight for … in N ms` from its log. Every run is a debug build,
so the times are slow but comparable with each other.

**Baseline, before stage 1** (2026-12-11, commit `f6a8a47c`, debug build):

| Measure | Value |
| --- | --- |
| Rooms | 41 |
| Texels | 1,245,540 |
| Rays | 9,022,368 |
| Bake time (the job's own count) | 89.4 s |
| Wall clock, launch to bake landed | about 92 s |
| Views | `top`, six spectator cameras (`camera_10_47`, `camera_100_77`, `camera_500_46`, `camera_1000_43/44/45`) |

**After stage 1** (2026-12-11, debug build, same command):

| Measure | Value |
| --- | --- |
| Rays | 6,344,896 (the sun's are gone) |
| Bake time (the job's own count) | 71.8 s, 20% less |
| Sun map | 2048 texels a side, 3.9 cm a texel, about 2,400 casting triangles |

The remaining bake is the sky and bounce gather and the air lattice, which stage
2 replaces. The postcards (`screenshots/lighting-baseline/` and
`screenshots/lighting-stage1/`, gitignored) differ by 0.3% to 1.6% RMS. Shadow
edges are sharper. A few stair flights that the old bake drew flat dark are lit,
treads shaded; both bakes read the same faces, so the old lightmap's charting of
narrow faces is the likely cause, but this was not proven.

The sun map's own GPU time could not be measured on the M-series Mac this ran on:
Bevy's `RenderDiagnosticsPlugin` times passes with timestamps inside a render
pass, which Apple GPUs do not support, so it reported nothing. With the sun map
camera on and off the debug build ran at the same 42 fps, but that build is
limited by the CPU, so this shows only that the sun map is not what limits it.
A GPU capture in Xcode, or a release build, would give the number.

**After stage 2's sky term** (2026-12-11, debug build, same command):

| Measure | Value |
| --- | --- |
| CPU bake (bounce on walls, sky and bounce in the air) | 70.3 s, 6,344,896 rays |
| Sky pass | 4.0 s for 589,665 baked texels over 128 directions, one batch drawn twice while its pipeline compiled |

The CPU's time did not move: a gather ray is cast for the bounce whether or not
it ends in sky, so taking the sky off the CPU saves no rays. The postcards
(`screenshots/lighting-stage2/`) differ from stage 1's by 0.1% RMS, and their mean
brightness agrees to 0.003%, so the GPU's sky term matches the CPU's in size. At
576×384 the 25 cm texels' crease shading is too small to see.

**After the coarser bounce** (2026-12-11, debug build, same command):

| Measure | Value |
| --- | --- |
| CPU bake | 23.4 s, 2,659,936 rays: 14.4 s the walls' bounce, 9.0 s the air |
| Sky pass | 3.7 s |
| Total against the baseline | 27.1 s against 89.4 s |

The postcards (`screenshots/lighting-stage2-bounce/`) differ from the 1 m
bounce's by 0.1% to 0.25% RMS, and side by side show no difference. Light either
side of a threshold now differs by up to about 2.3%, against 2% before, since a
gather sample past a room's floor is pulled onto it and the lattice is coarser.

**After stage 3** (2026-12-11): the bake is unchanged, since the air's samples
are the same. The postcards differ from the coarser bounce's by under 0.02% RMS:
only the few props in them changed, now lit per pixel rather than once each.

## Later, not in this plan

- Visible shafts in the air, by stepping along each view ray through the sun map
  in a fullscreen pass. It needs the main view's depth, so it may start
  native-only.

## Checklist

### Stage 1: the sun map

- [x] Claim `render_layers::SUN_MAP`
- [x] A mesh of every solid face turned away from the sun (rooms, blocks, stairs), rebuilt when the faces, what is sky or the sun change (`sun_map::caster_triangles`)
- [x] Sun-space bounds from the sky faces' footprint; the texel from the bounds and the map's size; no map when there are no sky faces (`SunFrame::of`)
- [x] An orthographic camera on `SUN_MAP` drawing into an `Rgba16Float` image, culling off, writing encoded distance along the sun's direction, cleared to "no occluder"
- [x] A `SunMap` resource (image and `SunMapUniform`), bound into every `LitMaterial` by `keep_the_sun_on_lit_materials`
- [x] `sun_visibility` in WESL: blocker search, then a filter as wide as the penumbra, on a fixed sunflower pattern; outside the bounds is shade
- [x] `LitMaterial` lights by it; `OpenSky` is removed, and the tag's top bit now means "the map applies"
- [x] Room slot meshes on `LitMaterial` (`map_lit`, `flags.y`), which reads the lightmap and adds the sun term; the library, the pit, the room bake's plain material, the light filter's white, `paint_rooms` and `attach_lightmaps` follow
- [x] Decals and path textures add the sun term (`DecalMaterial::Lit`, `path_texture::blended`)
- [x] The sun term is dropped from the lightmap bake (`sun_reaching`, `SUN_RAYS`); bump the lightmap cache's `FORMAT`
- [x] Fullbright and Halfbright draw no sun term (`flags.x` is 0)
- [x] The startup screen and joining wait for the first draw (`SunMap::drawn`: two frames after the map was last drawn again, or found not needed)
- [x] The new pipelines join the shared warm-up (`game/warm_up.rs`): the sun map's own camera and material, and a `LitMaterial` with a lightmap as walls draw it (`warm_up_the_sun_map`)
- [x] Tests, on the CPU (`common::sun_map`): which faces cast, the bounds, the camera's frame, the encoding, the old rule against the new over a courtyard, and a room above a skylight
- [x] Measure on Canyon (see "Benchmark"): the remaining CPU bake time against the old bake's, and screenshots of the same views before and after (the sun map's draw time could not be measured; see "Benchmark")
- [x] Update sun.md and CLAUDE.md's sun paragraph to describe the sun map

### Stage 2: sky light on the GPU

- [x] Direction maps drawn as the sun map is, four directions a batch, 128 directions over the sphere (`common::sky_light`, `game::sky_pass`)
- [x] A pass adding sky light per baked texel from each direction map: one point per texel at its sample, so it samples where the CPU bake did, read back and summed on the CPU, alpha counting the directions drawn so a batch that drew nothing is drawn again
- [x] The bounce stays on the CPU, gathered every 2 m with 32 rays rather than every meter with 64 (`AMBIENT_STEP`, `GATHER_RAYS`). A reflective shadow map was passed over: it has no visibility between a sunlit point and a receiver, so light would leak through walls
- [x] The CPU gather on walls is bounce only (`LitSurface::bounce`); the air still gathers sky and bounce until stage 3
- [x] Spread the passes across frames, so a bake never holds a frame

### Stage 3: air light as a texture

- [x] Upload `AirLight` as a 3D texture over its samples' bounds (`AirGrid`, `sunlit::AirMap`). Rather than filling solid samples from their neighbors, each texel carries a weight in `w`, 0 where there is no sample, and the shader divides the filtered light by it, which is `AirLight::at`'s rule
- [x] `LitMaterial` samples it per pixel; `air_light::pack` is gone, and the `MeshTag` is one bit, `LIT_WHERE_IT_STANDS`, the same for every mesh, so a moving thing writes nothing
- [x] The lattice stays at 2 m. A bright room and a closed one 1 m apart read no light through the wall at either spacing; at 2 m the bright room reads up to 10% dark within a meter of the wall, which 1 m fixes, but 1 m casts eight times the air's rays (about 70 s on Canyon rather than 9)

### Stage 4: shadows from things that move

- [ ] Claim `render_layers::SUN_MAP_FINE`
- [ ] `FineShadowCaster`, required by `Player`, the corpse and gib roots, `CarouselBody`, `WorldProp` and `Projectile`, and on a third-person held model
- [ ] Shadow proxies: a child per mesh under a marked root, same mesh, the movers' depth material, only `SUN_MAP_FINE`; made as meshes join and gone with them
- [ ] The movers' depth material culls faces toward the sun; the static one keeps culling off
- [ ] The fine frame (`SunFrame::fine`): 20 m square round the view's point, the static frame's direction and depth range, snapped to whole texels; 1024 texels
- [ ] A camera on `SUN_MAP_FINE` drawing it every frame into its own image; the static caster mesh joins the layer
- [ ] The view's point: the play camera, else a spectator camera, else the perspective editor viewport
- [ ] `SunMapUniform` carries the fine frame and the fade (9 m, 10 m); `LitMaterial` binds the fine image
- [ ] `sun_visibility` reads the fine map within 9 m, the static one past 10 m, a blend between, and the static bounds test throughout
- [ ] Fullbright and Halfbright draw no fine map
- [ ] The new pipelines join the shared warm-up
- [ ] Tests on the CPU: the fine frame's snapping and bounds, the fade's weights, a body's own far side shading a point behind it but not its lit face
- [ ] Measure on Canyon: frame time with bots playing, against stage 3; screenshots of a body's shadow on a sunlit floor and on a wall, and walking through the fade ring
- [ ] Update sun.md and CLAUDE.md
