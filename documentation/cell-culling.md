# Culling the map by cell

A view draws only the walls that some straight line from it reaches. Which walls those are is
worked out ahead of time by the **BSP bake**, and looked up each frame by the cell the view is in.

| Part | Where |
| --- | --- |
| The tree, its cells and openings, and what each cell sees | [`crates/map_cells`](../crates/map_cells) |
| The bake, its cache, its row in the Bakes panel | [`src/tool/cell_bake.rs`](../src/tool/cell_bake.rs) |
| Parting the meshes and culling them | [`src/game/cell_culling.rs`](../src/game/cell_culling.rs) |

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
is not parted: a piece is in the cells its box touches.

`cull_by_cell` then takes what the eye's cell does not see off the camera's `VisibleEntities`, after
Bevy has frustum culled it. It acts on the play camera and the forward camera only. Bodies, props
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
tells its server which file with `HostCommand::Cells`. The server app makes no cells and uses none;
neither does the dedicated server, so its clients bake their own.

## Not built

- The server deciding what to send each client by what its cell sees.
- Culling bodies and props by cell.
- Parting a face where it crosses cells. A long floor is drawn whole from every cell that sees any
  of it.
