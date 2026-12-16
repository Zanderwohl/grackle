# Culling the map by cell

A view draws only the walls that some straight line from it reaches. Which walls those are is
worked out ahead of time by the **BSP bake**, and looked up each frame by the cell the view is in.

| Part | Where |
| --- | --- |
| The tree, its cells and openings, and what each cell sees | [`crates/map_cells`](../crates/map_cells) |
| The bake, its cache, its row in the Bakes panel | [`src/tool/cell_bake.rs`](../src/tool/cell_bake.rs) |
| Parting the meshes and culling them | [`src/game/cell_culling.rs`](../src/game/cell_culling.rs) |
| Which clients are sent what | [`src/server/sight.rs`](../src/server/sight.rs) |

## The bake

1. **Walls.** Every volume's share of the map's surface (`world_surface::share`).
2. **Tree.** Space is cut along the walls' planes until each leaf is all air or all solid. An air
   leaf is a **cell**: convex, with no wall inside it. A cut is chosen for splitting few walls and
   for balance.
3. **Openings.** Two cells that touch share an opening, a convex polygon both look through.
4. **Sight.** From each opening, the openings beyond it are walked depth first, each clipped to what
   a line through the first and the last can still reach, as Quake's `vis` does. What two cells have
   no chain of openings between is hidden. The result is a bit per pair of cells.

The answer is **conservative**: a cell is never left out of one that sees it, and a few are kept
that no line reaches. A search that passes `MOST_STEPS` keeps everything that could be in front of
its opening, and the bake logs how many did.

Stairs and props hide nothing, since the tree is made from rooms and blocks only.

The crate is compiled optimized in every profile. Measured with the rest of Grackle unoptimized:

| Map | Cells | Bake | Pairs of cells that see each other |
| --- | --- | --- | --- |
| Material Showcase | 87 | 5 ms | 39% |
| Waterworks | 275 | 0.3 s | 21% |
| Cloister | 181 | 0.4 s | 55% |
| Foundry | 126 | 1.7 s | 90% |

Foundry is one hall open to itself, so it gains almost nothing. A large outdoor map with much cover
takes longest: one of 613 cells took 44 s, in the background.

`CellBake` keys the result by a hash of the volumes alone (footprints, heights, order, air or
solid), so painting a wall does not bake again. It is kept at `cache/cells/{hash}.bin` and
read back when the volumes hash the same. It is never incremental, because moving one corner can
open a line across the whole map. **Nothing waits for it**: a round, joining and startup go on
without it, and until it lands everything is drawn. `cells()` is `None` whenever the last cells to
land are not of the map as it stands.

## Culling

A face is drawn from the cells that see any cell it faces into. `part_the_slots` replaces each slot
mesh of a room by one mesh per distinct set of such cells, 3 ms of them a frame, carrying the slot's
material and lightmap over. A slot seen as one keeps its mesh. Paint (decals, sprays, path textures)
and placed props belong to every cell touched by their world-space bounding box, padded by 2 cm.
A mesh outside all cells stays visible. A change to a mesh's bounds, world transform or cell bake
updates its cell set. This includes pickups that spin and prop parts that move on bones.

For placed props, `BakedProp::placed_parts` combines opaque meshes that share a material and bone
once per model and parameter set. Copies reuse the same mesh and material handles so Bevy can
instance them after culling. The prop editor and character bindings keep the individual bodies.

`cull_by_cell` then takes what the eye's cell does not see off the camera's `VisibleEntities`, after
Bevy has frustum culled it. It acts on the play camera and the forward camera only. Player bodies
and particles are never culled this way.

- The entities stay visible, because the sun map, lamps' shadows, the editor's viewports and the
  postcards draw the same meshes from other places.
- An eye in no cell, inside a wall or outside the map, is shown everything.
- An eye within 5 cm of a plane between cells looks out of both.
- What the eye's cells see stays drawn for a second after the eye leaves them (`LINGER`), and so does
  everything after it leaves a wall. Some cells are centimeters thick and see far more than the cells
  beside them, so hundreds of pieces came and went in a few frames as the eye flew through one,
  which the wireframe showed as flicker.
- The **Wireframe** camera filter draws lines per piece, culled with the piece, so it shows exactly
  what is drawn. Fly through a map with it to see the culling, a second behind the eye.

Settings → Developer → **Use BSP tree culling**, on by default, turns the culling off on this
machine. It does not stop the bake.

## Clients and servers

The bake standing on a server is in its manifest as `cells/{hash}.bin` (`ResourceKind::Cells`),
beside the lightmap, and a client puts it in its own cache, where its bake finds it. A host's window
tells its server which file with `HostCommand::Cells`. A hosted server makes no cells: it reads the
window's from `cache/cells/` once per hash the window names, once that file is on disk. The dedicated server
bakes its own, as it does its nav graph, and serves them to its clients.

## Which clients are sent what

A server does not send a client an enemy body, projectile or effect that no line from that
client's body could reach (`SightPlugin`), so a modified client has no position to draw through a
wall. Each tick, before
replicon writes the tick's replication:

- A body is **in sight** of a client when the cells its box touches meet the cells that see the
  cells the client's own body's box touches. Both boxes are the hull grown by `MARGIN` (1.5 m) each
  way, about how far a sprinting body moves while news of it reaches a client and is drawn, so an
  enemy is sent before it can step round a corner. A grown box keeps only cells its own cells see, so a margin
  never reaches through a wall: a body just behind a thin wall is hidden.
- A scoped sniper whose laser dot lies in a cell the client sees is in sight, since the dot is drawn
  from the sniper's body.
- A body stays sent for `LINGER` (1 s) after it was last in sight, so one walking along a cell
  boundary is not despawned and spawned again every few ticks.
- Every body is sent to a client with no living body (choosing, spectating, dead and watching the
  kill cam), to the host's window, to operators (`SeesEverything`, from the operator list, read once
  a second and as somebody is admitted or names themself), and while the server has no cells of the
  map as it stands.
- Teammates are always sent. In a mode without teams everybody else is an enemy.
- A **projectile** is in sight when the cells round it meet what the client sees, its box grown in
  every direction by its speed times `LOOKAHEAD` (0.3 s), and by `MARGIN`: longer than news of it
  takes to reach a client and be drawn, so it is on the client before it flies into sight. Every
  direction, since a grenade bounces. The client's own projectiles and its teammates' are always
  sent. It lingers as a body does.

A hidden body is **despawned on that client** (Lightyear's `lose_visibility`, replicon's
`WhileVisible` scope) and spawned again, every component with it, when it comes into sight. Keeping
it on the client without updates (`lose_visibility_retained`) was rejected: the client would draw
tracers, flames and muzzle flashes from a body standing where it was last seen, and a modified
client would still know where that was. A body hidden from a client in the tick it is stood up is
never sent to it.

**Relayed events are sorted per client** (`Unseen` on the link, `Relayed::told`), against the
cells the client saw this tick, grown by 1 m:

- A damage record or death naming a hidden body names it as `Entity::PLACEHOLDER`, so the client
  does not hold the event `HOLD_LIMIT` waiting for a body that will not come, and the kill feed is
  not late for deaths out of sight.
- A blast is sent where its sphere's box meets a cell the client sees, an airblast where its cone's
  box does, and a shot's recoil (`Effect::Fired`) only when its body is sent.
- **A hitscan's trail is always sent.** Working out whether any part of a line is seen would walk
  the tree along it for every client, and a trail that crosses into sight must be drawn whole.

What still tells a client where a hidden enemy is: hitscan trails; damage numbers and deaths, which
carry where; corpses and sprays, which are not hidden; and the scoreboard.

## Not built

- Culling player bodies by cell in the renderer.
- Parting a face where it crosses cells. A long floor is drawn whole from every cell that sees any
  of it.
