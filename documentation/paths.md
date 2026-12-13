# Paths

A path is a map feature that marks a route: the track a payload cart follows,
or the lane creeps walk in tower defense. A **floor path** lies on the floor; a
**floating path** runs through its nodes wherever they are, midair included.
Both are one feature, `EditorPath`, with a `lay` (`PathLay::Floor` or
`PathLay::Floating`), so everything built for paths serves both.
This page records how a path is stored, drawn and edited, and what is left.

Code: [`src/editor/path.rs`](../src/editor/path.rs) (the feature, its curves
and `drape`), [`src/tool/path.rs`](../src/tool/path.rs) (the wizard's build and
preview, laying paths on the floor, drawing them) and
[`src/tool/path_drag.rs`](../src/tool/path_drag.rs) (handles).

## What a path is

A floor path is 2.5D. It is drawn in plan (world `x` and `z`), and each point on it
lies on whatever floor is under it, 2 cm above it (`LIFT`). It has no height of
its own. Two paths may cross over each other on a bridge, because each lands on
the floor nearest below its own nodes.

- **Nodes** are `PointRef`s named by `SketchId`, as a prop sketch's points are.
  A node may be a place in the world or a point of another feature, so a path
  can be pinned to a room's corner and follow it.
- **Spans** run end to end: the first from `start`, each later one from where
  the one before it ends, to its own `to`. A path is therefore one chain by
  construction. A loop is a chain whose last span ends on `start`.
- **A span's shape** is one of:
  - `Line`.
  - `Arc { through }`: the circle through its start, `through` and its end.
  - `Bezier { controls }`: one control is a quadratic, two a cubic.
  - `BSpline { controls }`: a clamped B-spline of degree three at most, whose
    control polygon runs from the span's start through its controls to its
    end. It passes through only its ends.
- **Height.** Between a span's ends, the height is interpolated by distance
  along the span. The controls' heights are not used. `drape` then cuts the
  curve into pieces no longer than 25 cm (`DRAPE_STEP`) and drops each point
  from 60 cm above it (`REACH_UP`) onto the first walkable face under it. So a
  node's height only picks which floor the path lands on near it: a step of up
  to 60 cm between two nodes is followed, and a path whose nodes are on a
  bridge stays on the bridge.

**A floating path** is drawn in space instead (`EditorPath::span_in_space`): a
line between its ends, an arc in the plane of its three nodes, and a Bézier or
B-spline evaluated on each axis from its controls in space, so a control
raised above the chord pulls the curve up. Nothing is laid on a floor: its
`PathLine` is its curve, lifted `LIFT` as a draped line is. Path walkers,
creeps and path textures follow floor paths only: their tools and inspectors
offer no floating path, and one turned floating after it was chosen is passed
over (`PathLay::followed`). A new curve's controls start from the way in and the
chord in space (`arc_default_in_space`, `bezier_defaults_in_space`), and two
nodes stacked one above the other make a span, not a zero-length one. Its pick
boxes do not reach above the curve.

The file form is the feature's serde, in RON, like every feature. `lay` is
written only for a floating path, so a floor path's file is as it was. The enum is
externally tagged, because RON cannot read back an internally tagged one.

## On entities

`apply_to_entity` puts a `PathCurve` on the feature's entity: each unbroken run
of spans, before it is laid on the floor, and its `PathLay`. `drape_paths` (every mode, not only
the editor) copies a floating path's curve to `PathLine` as it is, and lays each run of a floor path onto the faces of the baked rooms
(`BakedRoomGeometry`, which includes stairs) and writes `PathLine`. A consumer
reads `PathLine`. A path is laid again whenever its curve changes, or when a room
it stands over, or stood over, is baked again. Each point is tested only
against the floors filed in its 2 m cell of an `x`, `z` grid. The pick boxes
along a path reach `REACH_UP` above its curve, so clicking the line where it
climbs onto a floor still selects it. A Mirror's copies carry their own `PathCurve`, so they are laid
on the floor and drawn the same way.

## Drawing one

The Floor Path tool (`Tools::Path`, on the toolbar between Stairs and Mirror,
in a cluster with Path Texture) and the Floating Path tool (`Tools::FloatingPath`, in a
cluster of its own joined to it, sharing an edge) are wizard entries with one `MapKind::Chain` step
each, and draw the same way but for where a point goes:

- With the Floor Path tool, each click adds a point on the surface under the
  cursor (or measured from a named point with Shift, as every tool's points
  are).
- With the Floating Path tool, the first point is on the surface under the
  cursor and each later one on the level plane through the point before
  (`level_cursor`), so each point starts at the height of the last. The wheel
  raises or lowers the next point by 20 cm a notch (`MapWizard::lift`, snapped
  to 10 cm, and back to nothing as each point is placed or taken back), and the
  camera takes the wheel only with the modifier held, or over a side view, which
  shows height itself (`lifts_with_the_wheel`). Where the perspective view sees
  the plane nearly edge on (within 5°) and the crossing is behind the camera or
  more than four times as far as the point before, the point is the one on the
  ray nearest the point before, at its height (`level_crossing`). A side view puts the point at the mouse's height. A ring
  marks the next point, a dashed line runs down from it to the surface under
  it, and another to the plane of the point before when the wheel has moved
  it off that plane. The status bar shows its height.
- The status bar under the toolbar offers Line, Arc, Bézier and B-spline. The
  span that ends at a point is drawn as the kind chosen when that point was
  clicked (`MapWizard::path_kinds`).
- An arc leaves the way the span before it arrives. A Bézier gets two
  controls a third of the chord in, the first along the way in, so spans meet
  without a corner. Consecutive B-spline clicks make one span, and the points
  between its ends are its controls.
- Enter or Done finishes with two points or more. Once there are three, a
  click on the first point (within 30 cm) closes the path into a loop and
  finishes it.
- Escape takes back the last point.

The inspector's last section turns a floor path into a floating one and back
(`transmogrify`), keeping its nodes and id; only how it is drawn changes. The
nodes keep their heights both ways. A floor path ignores its controls'
heights, so a control raised or lowered while the path was on the floor pulls
the curve up or down once it floats. Both tools place a curve's controls
between its ends' heights, so this shows only after a control was moved in
height by hand.

A path is extended only by its own tool: picking the other path tool during
an Edit starts a new path.

## Editing one

While a path is selected, a handle stands on each node: a cube on each end
and a blue sphere on each control. A floor path's handle is dragged onto the
surface under the cursor in the perspective view, and a floating path's along
the level plane it is on. Either is dragged across the view's plane in an
orthographic one, and straight up and down with the modifier held
(`up_and_down`).

While a floating path is selected, and while the Floating Path tool has
points placed, a gray dashed line runs from each node and control down to the
first ground under it: a floor, a block's top or a flight of stairs
(`draw_drops`, through `surface_below`), unless paths are hidden in the Show
menu. A point with no ground under it, or within 5 cm of it, has none. A
point's line is cast again only when it moves or a room, block or flight
changes.

The inspector shows the path's length, Reverse (the end becomes the start, and
every span draws the same curve), Edit (grayed out on a loop), which takes up
the path's own tool again from its end, so each click adds a span to the same
path and a click on its start closes it, and a row per span with its kind, Split
(cuts it halfway along its length, each half with fresh controls), and Add
Control and Remove Control on a Bézier or B-spline. Changing a span's kind replaces its
controls with new ones placed as the tool places them. Below that, each node
is a `PointRef` editor, and each end node has a Remove button: the first or
last drops its span, and a node between two spans joins them into one line.
On a loop the start is between the last span and the first, so they join and
the path stays a loop of two spans at least. An open path keeps one span at
least.

Problems shown in the inspector: a span naming a node that is missing or does
not resolve (its run is broken there), an arc through three points on one line
(drawn straight), and a line or arc whose ends stand in one place (its run is
broken there).

## Path walkers

The **Path Walkers** tool, in the toolbar's animation group, takes one path
(selected first, or picked) and makes a `PathWalkers` feature. Its inspector
picks the path, the seconds between walkers, how many may be on the path at
once (1 to 20), and the classes: **All** sends every class in turn and starts
again, **Shuffle** sends every class once in a shuffled order, then
shuffles again, and below a separator each class sends only that class. Its entity carries a `WalkerDispatch`.

In a round, while the match is live, the authority sends a walker whenever the
interval is up and fewer than the most are walking (`dispatch_walkers` in
[`src/game/path_walker.rs`](../src/game/path_walker.rs)). A walker is a bot
body standing on the path's start, facing along it, with a `PathWalkerSeat`
holding its `Identity`: it is dealt a bot name and has a standing, on no team.
It has no senses, so it never thinks, looks for enemies or fires.

`walk_paths` cuts every run of the `PathLine`, in order, into points a meter apart and
sets one after another as the bot's goal, which `steer_bots` routes to over the
nav graph, because a straight line between two nodes leaves a curve. A point is
reached within 10 cm, once the route to it ends on the ground, since a route ends on the
nav cell holding its goal (cells are 50 cm across), or once the bot has gone past it by
less than 2 m, since a cell on a slope can be half a cell behind its point and turning back
for it at a run circles it. `walk_paths` runs before `steer_bots`, so a bot at a point is
sent on in the same tick. A point no nav cell is under is passed over for the next point a cell is under.

**Obstacles are found as the walker is sent** (`Course::lay`), from the drawn curve, the line laid
on the floor and the map's collision, at the line's 25 cm samples. Where the line lies more than a
step under the curve and comes back within 6 m, and the floor there is more than a step below both
sides, the path was drawn over a **hole**: it has a point on either side and none down in it. A
path with a node at the hole's bottom is followed down. Where the line goes up more than a step
between two samples, or a wall stands across it and a body fits again within 6 m, there is a
**block**. Neither keeps any points inside it.

Within 2 m of an obstacle's near side the bot runs along the line across it, and each tick flies the
jump it would make through `step`, the body's own movement, uncrouched and then crouched in the air,
as a player can (`Ground::lands`). It jumps a block as soon as that lands on top or beyond, and a
hole as soon as it lands 30 cm past the far edge, else as near the edge as still gets over, so it
can stop on a narrow far side. With no such jump it looks up to 20 ticks ahead for a run-up that
ends in one, every eighth tick since that flies many, and meanwhile eases back to the start of the
longest run-up there is floor for, up to 1.5 m. After three seconds without one it is routed round
over the nav graph, so a block too tall to jump is walked round. Having fallen off a block, it goes
back to where the path climbed from that floor. Knocked more than 2 m from the near side, it is
routed back to it first. A point counts as reached or passed only within 1.5 m up or down, so a point
on a bridge is not passed from under it. While it replays a leap of its
route, `walk_paths` leaves its intent alone, since a new goal would replan and cut the leap
off in the air. `BotIntent::rush` keeps the
bot at full speed, where a route otherwise eases in over its last 1.5 m, and it
sprints. At the last point it takes 1000 damage from the map. Where no nav
cell is under it (bots switched off, or off the graph's edge) it runs straight
at each point, and it runs straight at a point no route reaches.

## Creeps

The **Creeps** tool, beside Path Walkers, makes a `Creeps` feature on a path
([`src/editor/creeps.rs`](../src/editor/creeps.rs)). Its inspector picks the
path, the **team** (Neutral, Red, Blue, Yellow or Green), the **spawn
interval** in seconds, the **group size** (1 to 10, sent at once), how many may
be alive at once (1 to 40), the **detour limit** in meters (0 to 50), the
classes as Path Walkers' are picked, and a **weapon table**: rows of a weight
and a weapon, picked as a weapon pickup's is, with an x to remove a row. A
creep's chance of a row's weapon is its weight over the total of all weights,
shown beside each row. Rows with no weight or no weapon are left out. Its
entity carries a `CreepDispatch`.

In a round, while the match is live, the authority sends a group whenever the
interval is up, as many of the group as fit under the most alive
(`dispatch_creeps` in [`src/game/creep.rs`](../src/game/creep.rs)). A group
stands in rows of three across the path's start, each row 1.2 m further back,
each place falling back to the start where a body does not fit. A creep is a
bot body with a `CreepSeat` holding its `Identity`, seated on its team. It
carries only the weapon the table chose, never its class's loadout; with an
empty table it carries nothing. Its `BotMind` is rolled at the server's bot
skill. It takes no pickups of any kind: its body carries `NoPickups`, which
`take_pickups` leaves out.

A creep walks its path with the path walker's `march` and takes 1000 damage at
its end. Unlike a walker it has senses, aim and a `BotAim`, so `sense` and
`fight` run for it: it shoots at any enemy it sees, wherever it is. It has no
`BotThought`, so `think` skips it, and `drive_creeps` sets its goal instead.
An armed creep leaves the path for the nearest enemy it has noticed whose
place is within the detour limit of the path, routed to that place while the
enemy is out of sight, and holding no route while in sight, so `fight` walks
in or backs off to its standoff and strafes; with no standoff for what it
holds, it is routed to the enemy in sight too. An unarmed creep never leaves
its path. A chase whose route is lost is given up, and that enemy is left alone
for 5 s unless the creep sees them. While marching it routes past enemies as if
they were not there (`crowd` is filled only while detouring). It gives up the chase once it is more than 2 m past
the limit, and on coming back rejoins the path at the point nearest it, no more
than one point behind where it left. A neutral creep is hostile to everybody
but other neutral creeps, which it never targets; splash still hurts them,
since damage goes by team alone. A creep has a `Standing`, so it is named in
the kill feed and on the scoreboard, but its `scores` is false: its frags reach
no frag limit and count toward no winner, its team's included.

**Each creep keeps a meter from its comrades**, the creeps on its team (or
neutral, for a neutral creep): `separation` adds a push away from each one
nearer than 1 m and within 1.5 m up or down, stronger the nearer, as
`BotIntent::nudge`, which `steer_bots` adds to the legs after the route and
its easing.

## Checklist

- [x] Feature, serialization, curves, height interpolation.
- [x] Laying onto the floor (`drape`, `PathLine`).
- [x] Path tool with a kind per span, closing on the first point.
- [x] Handles, inspector editing, Mirror copies.
- [x] Floating paths: curves in space, the Floating Path tool with a carried
  height and the wheel, vertical handle drags, floor and floating turned into each other.
- [ ] A path origin, so the whole path can be moved at once, as a footprint's
  origin moves its corners.
- [ ] Controls measured from their span's ends, so moving an end carries its
  controls.
- [ ] Inserting a point into a span by clicking on the path.
- [ ] Width per path, and height above the floor per path, once a consumer
  needs them.
- [x] Path walkers, for watching bots run a path.
- [x] Creeps: armed groups that walk a path and leave it to fight within a detour limit.
- [ ] A gamemode consumer: payload, tower defense lanes.
- [ ] Postcards and `map_stats` drawing paths.
