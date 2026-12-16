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

- **The static camera stops after the render world reports a ready pass.**
  It stays active while the caster mesh is missing from the camera's opaque
  phase or its pipeline is compiling. An empty map needs only the clear.
  Each rebuild gets a new mesh ID and completion flag, so an older frame
  finishing late cannot stop the new draw. The fine map keeps drawing.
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
Stage 4 adds a second sun map, the **fine map**, drawn every frame
(`game::sun_map`):

- **It holds only things that move.** The shader multiplies the static map's
  answer by the fine map's, so a body's shadow darkens whatever light the map
  lets through, and a point in a wall's shade stays in shade. With the walls in
  it too, reading it cost 4 to 5 ms a frame on Canyon (below); without them,
  most points find nothing in its blocker search and stop there.
- **It covers 10 m round the view** (`FINE_REACH`), the view being the play
  camera, else the map editor's perspective viewport. It is a square 30 m a side
  in the sun's frame, 2048 texels across (1.46 cm a texel), and its corner is on
  a whole texel, so a shadow's edge does not crawl.
- **It moves in steps.** Moving it changes every lit material's uniform, so it
  is moved only once the view is 5 m (`FINE_SLACK`) from its center, level;
  that slack is why it reaches 15 m each way. The materials are updated after
  `PlaceSunMaps`, in the same frame the camera moves, or that frame's shadows
  land in the wrong place.
- **It fades out over a 1 m ring**: full within 9 m of the camera drawing,
  level, none past 10 m, so a shadow does not appear or vanish at a line. It
  also fades out before its own edge, where the blocker search would reach
  past it.
- It shares the static map's direction and depth range, so one encoded depth
  means the same in both.

**Which things cast is a marker, `FineShadowCaster`**, required by `Player`,
`Ragdoll` (corpses and gibs), `CarouselBody`, `AnimationDisplayMarker`,
`WorldProp`, `Projectile` and `HeldModel`. The viewmodel, a spawn point's
preview body, a class portrait, the prop editor's figure and a thumbnail's
studio do not carry it, and a mesh marked `NotShadowCaster` (a muzzle flash, a
pickup beam, a laser dot) is passed over. For each mesh under a marked root,
`keep_shadow_proxies` keeps a **shadow proxy**: a child entity with the same
`Mesh3d`, the movers' depth material and only `SUN_MAP_FINE`. A camera draws an
entity with its own material, so the mesh cannot join the layer itself. As a
child the proxy follows every bone and hides when its mesh is hidden. Our own
body hides from the eye by render layer, so its proxies still cast; the
first-person weapon hides by visibility, so it does not.

**A body's shadow falls on itself.** The movers' depth material culls the faces
toward the sun, so the map holds each body's far side. A lit face is not shaded
by itself, and an arm or a weapon between a face and the sun shades it.

**The blocker search** reaches at most 0.2 m in the fine map
(`FINE_FARTHEST_SEARCH`), the penumbra of a body 10 m above what it shades,
against the static map's 0.6 m: a wider search over 1.5 cm texels scatters the
reads. Both searches also test the point's own texel, since a thin blocker could
fall between all 12 of the others and leave a lit stripe through its shadow.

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

## Live first-person reflections

Settings → Graphics → **Live first-person reflections** defaults to on.
Apply saves `live_reflections` in this machine's `assets/user/settings.toml`.
Turning it off stops both capture and blending and removes the environment
light from the first-person camera.

[LiveReflectionPlugin](../src/game/live_reflection.rs) draws one 64×64 HDR
cubemap face per frame from the eye. The faces stay aligned with the world
as the player turns. Only the first-person camera samples this cubemap.
The [compute shader](../src/game/live_reflection.wgsl) blends each face
from its previous capture to its latest over six frames. After a camera
restart, a change of body or an eye movement over 4 m in one frame, each
face uses its first new capture immediately.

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

**After stage 4** (2026-12-11, debug build, vsync off, a spectated round with
eight bots, means over 10 s windows):

| Run | Frame time |
| --- | --- |
| No sun shadows at all | 16.9 ms |
| Fine map holding the walls too | 21.5 ms |
| Fine map holding only things that move | 18.5 ms |
| That, with its search cut to 0.2 m | 17.3 ms |

Drawing the bodies into the fine map cost nothing measurable, nor did drawing
the static map every frame; the shader's reads of the fine map were the cost.
The proxies' system takes 0.36 ms of the debug build's CPU. The postcards
differ from stage 3's by under 0.03% RMS.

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
- [x] Room slot meshes on `LitMaterial` (`map_lit`, `flags.y`), which reads the lightmap and adds the sun term; the library, the pit, the room bake's plain material, the light filter's white, `paint_rooms` and `put_slots_on_the_sheet` follow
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

- [x] Claim `render_layers::SUN_MAP_FINE`
- [x] `FineShadowCaster`, required by `Player`, `Ragdoll`, `CarouselBody`, `AnimationDisplayMarker`, `WorldProp`, `Projectile` and `HeldModel`
- [x] Shadow proxies: a child per mesh under a marked root, same mesh, the movers' depth material, only `SUN_MAP_FINE`
- [x] The movers' depth material culls faces toward the sun
- [x] The fine frame (`SunFrame::fine`): 30 m square round the view, the static frame's direction and depth range, snapped to whole texels; 2048 texels; moved in 5 m steps
- [x] A camera on `SUN_MAP_FINE` drawing it every frame into its own image, with things that move only
- [x] The view: the play camera, else the perspective editor viewport
- [x] `LitMaterial` binds the fine map's uniform and image, updated after `PlaceSunMaps`
- [x] `sun_visibility` multiplies the static map's answer by the fine map's, faded out from 9 to 10 m and before the fine map's edge
- [x] Fullbright and Halfbright draw no fine map
- [x] The movers' pipeline joins the shared warm-up
- [x] Tests on the CPU: the fine frame's snapping and bounds, the fade's weights
- [ ] A test of a body's own far side shading a point behind it but not its lit face
- [x] Measure on Canyon: frame time with bots playing; checked in play that shadows show, without stripes or a flicker as the map moves
- [x] Update sun.md and CLAUDE.md
