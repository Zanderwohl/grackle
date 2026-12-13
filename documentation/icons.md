# Toolbar icons

Every toolbar button names an icon, a square SVG at `assets/default/icons/{file}.svg`.
Draw it in white on a transparent background, because the button tints it with its
text color. Avoid text inside the SVG. A missing file draws `hammer.svg`. See
[`src/common/icons.rs`](../src/common/icons.rs).

An icon is named for its picture, not for the tool, so one picture can serve several
tools. Which tool uses which is in code: `Tools::icon` for the map editor, `Tool::icon`
and `Shape::icon` for the prop editor, and the strings in `src/prop/ui.rs` for the rest.
A row in the map's feature list shows the icon of the tool that makes that feature
(`FeatureTrait::tool`).

When an icon ships, check its box.

## Icons

| Done | File | Picture | Used by |
| --- | --- | --- | --- |
| [x] | `hammer` | Claw hammer, head top left, face down, claw up | Construction; the fallback for everything else, including Model and Fit until they have pictures |
| [x] | `cursor` | Classic mouse cursor | Select (map editor), Select (sketch) |
| [x] | `assignments` | Two rows, each a short bar, an equals sign and a long bar | Variables |
| [x] | `axes` | 3-axis origin arrows | Point |
| [x] | `light_bulb` | Edison-style light bulb | Point Light |
| [x] | `t_pose` | T-pose humanoid figure, legs together | Spawn Point |
| [x] | `mug` | Coffee mug | Prop |
| [x] | `rifle` | Automatic rifle, like an AR-15 | Weapon |
| [x] | `cube_hollow` | Three-rhombus cube, outline only, hollow like the inverting-cube illusion | Room, Box |
| [x] | `cube_solid` | Solid hexagon, the exact footprint of `cube_hollow`, with its edges as negative-space lines | Block |
| [x] | `cube_exclamation` | `cube_hollow` with an exclamation point inside, outlined in negative space to give it a little margin | Trigger |
| [x] | `cube_crossed` | `cube_hollow` with an X over its lower right corner, outlined in negative space the same way | Delete (prop editor) |
| [x] | `double_pennant` | Irregular concave pentagon, like the flag of Nepal laid on its long side: two overlapping isosceles triangles of different heights on one base | Footprint |
| [x] | `double_pennant_solid` | `double_pennant` filled solid, the line between its two triangles in negative space | Footprint Block |
| [x] | `square_mirrored` | Square on the left, solid vertical line, dashed square on the right | Mirror (map editor), Mirror (prop editor) |
| [x] | `four_arrows` | A plus sign with an arrowhead at each of its four ends | Move (prop editor) |
| [x] | `square_turned_about_dot` | Dashed square, and a solid copy turned 30° about its lower left corner, marked by a dot, with a curved arrow round it | Rotate (prop editor) |
| [x] | `square_copied` | Dashed square top left, overlapped by a solid square bottom right | Duplicate (prop editor) |
| [x] | `runner` | Running human figure, side-on | Animation Display |
| [x] | `two_runners` | Two running human figures, side-on | Animation Grid |
| [x] | `runner_on_path` | A running figure over a dashed curve | Path Walkers |
| [x] | `band_along_curve` | An S-curve drawn as a solid band inside a fainter, wider one | Path Texture |
| [x] | `sword_on_path` | A sword, point up, over a dashed curve | Creeps |
| [x] | `triangular_prism` | Triangular prism, outline only, lying on one rectangular side, rear lines thinner | Prism |
| [x] | `cone` | Cone resting on its flat base, outline only | Cone |
| [x] | `sphere_shine` | Circle with a specular highlight, outline only | Sphere |
| [x] | `wedge` | Wedge, outline only | Wedge |
| [x] | `paint_swatches` | Three paint chips fanned out from their bottom ends, the middle one solid | Material (map and prop editors) |
| [x] | `square_arrow` | Vertical square, outline only, with an arrow from its center pointing right | Extrude |
| [x] | `axis_arrow_around` | Vertical line with a partial circular arrow turning about it | Revolve |
| [x] | `square_along_path` | A square, a dashed curve leading from it, and a smaller turned square at its end | Sweep, Chain |
| [x] | `square_joined_to_circle` | A square and a circle up and to its right, joined by two straight lines | Loft |
| [x] | `venn_union` | Circle and square overlapping like a Venn diagram, all three parts filled, lines in negative space | Union |
| [x] | `venn_subtract` | The same Venn diagram, only the square's part outside the circle filled | Subtract |
| [x] | `venn_intersect` | The same Venn diagram, only the overlap filled | Intersect |
| [x] | `two_squares` | Two squares side by side | Row pattern |
| [x] | `squares_in_circle` | Four squares in a circle | Circle pattern |
| [x] | `ground_square` | Flat square on the ground, in isometric view | Plane |
| [x] | `dashed_line_dots` | Dashed diagonal line with a dot on it near each end | Axis |
| [x] | `dot_crosshair` | Dot with four short lines pointing at it, a gap round it | Point |
| [x] | `pencil` | Pencil | Sketch |
| [x] | `film_camera` | Film camera with a big reel on top | Frame, Frame selected, Spectator Camera |
| [x] | `check_mark` | Check mark | Done, Finish sketch |
| [x] | `chevron_right` | Chevron pointing right | Next (moving a tool on to its next step) |
| [x] | `trash_can` | Trash can, macOS style | Cancel, Delete |
| [x] | `diagonal_line` | Diagonal line from lower left to top right | Line |
| [x] | `eraser` | Square rubber eraser | Erase |
| [x] | `arc_dots` | Quarter arc, a dot at its center and at each end, dashed radii to the ends | Arc (sketch) |
| [x] | `circle_dot` | Circle with a dot at its center | Circle (sketch) |
| [x] | `curve_handles` | S-curve with a dashed handle from each end to a dot | Bézier (sketch), Floor Path (map editor) |
| [x] | `curve_over_ground` | S-curve above a ground line, a dot at each end with a dashed line down from it | Floating Path |
| [x] | `cube_dashed` | `cube_hollow` drawn in dashed lines | Box Collider |
| [x] | `sphere_dashed` | Circle with an equator ellipse, both dashed | Sphere Collider |
| [x] | `capsule_dashed` | Upright capsule with two ring ellipses where its caps meet its side, all dashed | Capsule Collider |
| [x] | `curve_hull` | Wavy curve inside a dashed zigzag of control points | NURBS (sketch) |
