# Variables: expressions in the map and prop editors

A mapper types `story = 4` once and sizes every floor with `=story`; a modeler
types `barrel_r = 0.02` and drills the bore with `=barrel_r * 0.6`. Change the
variable and everything that reads it follows. The language is
[birdbrain](https://github.com/Zanderwohl/birdbrain), shared with Century. This
is the plan; the checklist is at the bottom.

## Where it starts (December 2026)

- **birdbrain** parses, type-checks and runs small expressions of numbers, text
  and bools, deterministically on every platform (libm, no host floats). Its
  `Plan` orders keyed nodes that define and read names, and its `Store`
  evaluates them in order, reporting problems per node. Its `docs/language.md`
  and `docs/evaluation.md` describe both. Century already uses it for its
  Variables and `Field<T>`.
- **The map** is an ordered list of `FeatureTrait` objects. Numbers are typed
  into each feature's own fields; a position is a `PointRef`, a reference to
  another feature's named point with an `AxisRef` per axis, absolute or an
  offset. `FeatureTimeline::resolve_all` resolves features in list order, and
  `reorder_bounds` keeps a feature below its `parent_ids` and above its
  dependants. An unresolved point leaves its feature where it last stood and
  turns it orange.
- **A prop** is an ordered list of `FeatureOp`s, evaluated top to bottom by
  `prop::feature::evaluate`. Its numbers are plain `f32`s and `u32`s in the
  ops, written by `nice_f32` as the shortest decimal.

## Decisions

### The language gains tuples (birdbrain)

Points need arithmetic: `corner + (0, story, 0)`, a plan position lifted to a
height, a midpoint. birdbrain gets **tuples**, two to four long, every
component of one type (numbers, text or bools), as a type of their own
(`Type::Tuple(element, n)`), so a tuple is checked like any other value before
anything runs. `(1, "a")` is a type error.

- `(a, b)` and `(a, b, c)` make one; parentheses without a comma still group.
- `.x`, `.y`, `.z` and `.w` read one component as a number. Two or more letters
  make a tuple of those components (`p.xz`), which is how a 3D point reads its
  plan position.
- `extend` and `truncate`, the component reads and `==` and `!=` work on a tuple
  of any element type. Arithmetic and the vector functions below take tuples of
  numbers only.
- `+` and `-` between tuples of one length, `*` and `/` between a tuple and a
  number, unary `-`, and `==` and `!=` work component by component. A tuple
  times a tuple is refused, since it could mean three different things.
- `extend(t, v)` appends a component of the tuple's element type,
  `truncate(t)` drops the last.
  `length`, `distance`, `dot`, `normalize`, `cross` (3 only) and `lerp`
  (component by component) join the library.
- Each component must stay finite, as a number must.

One element type per tuple, deliberately: a tuple of mixed types needs a type
per position, and nothing in either editor asks for one.

### Angles are degrees, lengths are meters

Both editors already show degrees. birdbrain gains a host-declared angle unit
beside its inputs (`Env::angles`, `Types::angles`, radians by default), which
`sin`, `cos`, `tan`, `asin`, `acos`, `atan` and `atan2` follow. Grackle
declares degrees; Century keeps radians. Lengths have no unit in the language:
a number in a length field is meters, and the inspector shows the unit beside
the field, as the weapon editor's form does.

### The field type

`Field<T>` ([`src/common/field.rs`](../src/common/field.rs), new) is Century's:
a literal of the type the field wants, or `=` and an expression that gives it.
It is checked against the variables above it without running, and resolved
when its feature resolves. One type serves both editors.

- `T` is `f32`, `u32`, `u8`, `bool`, `String`, `Vec2` or `Vec3`. birdbrain computes in
  `f64`; the field converts once, at the end, which is the same on every
  machine.
- **A count refuses a fraction.** `sides = 6.5` is a Problem, not a rounding;
  `round()` is in the library for an expression that means it.
- **A name is refused where it is used.** A text field that names a pack file
  (a material, a picture, a model) checks the name when its feature resolves,
  and a name with no file is a Problem on that feature. The variable that made
  the text has no Problem, since it does not know what its text is for.
- **A literal stays a number in the file.** A field writes its literal as the
  number it always was (through `nice_f32` in a prop) and only an expression as
  a string, so every shipped blueprint and prop reads unchanged and diffs stay
  as small as they are. RON and the prop format read both shapes.
- `FeatureTrait::fields` and a `FeatureOp`'s fields list every `Field` a
  feature holds, so the plan can ask what it reads. One left out reads nothing
  and orders wrong, so a test counts the `=` strings in a feature's serialized
  form against its list, as `every_point_ref_is_listed` does for points.

### A Variables feature holds several variables

One feature, **Variables**, holds an ordered list of rows, each a name and an
expression, so a map's or prop's numbers are visible together. Each row is a
node of its own in birdbrain's `Plan`, in the feature's own order: a row reads
the rows above it in the same feature and anything above the feature. A row
has a stable id, so reordering rows or renaming one moves no reference.

- **Map:** `Variables`, a `FeatureTrait` with no entity, no gizmo and no
  geometry, edited as a table in the inspector. Its rows reorder by drag, within
  the bounds the plan gives them.
- **Prop:** `FeatureOp::Variables`, making no body, edited the same way.
- **Dragging the feature** is bounded by the union of its rows' bounds: below
  everything any row reads, above everything that reads any row.
- **A name** is a birdbrain identifier that is not a keyword. A later row or
  feature may define a name again, and what is below it reads the newer one.

### The map timeline moves onto birdbrain's Plan

Ordering stops being Grackle's own code. Each feature is a `Node` keyed by its
id (each Variables row by its feature and row id): `parent_ids` become its
`depends_on`, the names its fields read become its `reads`, and a Variables row
`defines` its name. `reorder_bounds`, `dependants` and the refresh of what is
built on an edit read the plan. `resolve_all` becomes a `Store` evaluation: the
host resolves each feature with a scope of what is bound above it.

The prop's list is already evaluated in order, so it builds a scope as it goes
and its reordering and delete warnings read the same plan.

### BestEffort, with the feature drawn where it last stood

birdbrain runs in `Mode::BestEffort` in both editors: a row that fails binds
nothing, and whatever reads it has a Problem naming it. A feature whose field
fails keeps the geometry it last resolved, marked orange, which is what an
unresolved `PointRef` already does, so a typo mid-edit does not make half the
map vanish. A feature that has never resolved (a broken expression in a file
just opened) is not stood up until it does.

### Prop parameters

A prop's Variables row may be marked a **parameter**. Its expression is the
default, and its type (a number, text, a bool, or a tuple of one of them) is
the type the map's field wants. A map's `Prop` feature lists the model's parameters as fields of its
own, empty for the default, evaluated in the map's scope, so a map variable can
drive them: one `support` prop with a `height` parameter serves every support
on the map.

- A prop evaluates with its parameters bound to the values given, in place of
  their rows' expressions. What reads them follows.
- `PropCache` keys a bake by name and parameter values, so two supports of one
  height share one bake. Colliders, hitboxes and the nav bake read the
  instance's bake.
- Parameters change only in the editor. A round plays the values the map had
  when it started, and the map's text carries them to every client, which bakes
  its own copy.
- Thumbnails, weapons, hats and pickups use the defaults: nothing gives them
  values.

### What stays the same

- **No inputs.** Nothing changes during a round, so expressions read no clock.
- **Determinism is birdbrain's.** Every machine evaluates the same text with
  the same library to the same bits, and a client's walls match the server's.
- **Errors are Grackle's words.** birdbrain returns enums; Grackle maps each
  `ErrorKind` to an `expression.error.*` lang key.

## Deferred

- **Drag handles on an expression field.** A handle on a field with an
  expression is inert until this is decided.
- **Reading a feature's points by name** (`hall.max`), which will exist. It
  needs a record type or dotted names in birdbrain. Once it does, picking a
  point writes its expression into the field (`=hall.max.y`), so a picked
  reference and a typed one are the same thing and `PointRef`'s reference can
  go.
- **A whole point as one tuple field.** Points stay a field per axis first.
- **`AllOrNothing`.** Features resolve in place, so keeping the last good map
  needs features to return their resolved geometry instead.

## Checklist

birdbrain
- [x] `Type::Tuple(element, n)` and `Value::Tuple`, two to four components of
      one type.
- [x] Tuple literals, component reads and swizzles.
- [x] Tuple arithmetic and comparison, and the refusal of tuple times tuple.
- [x] `extend`, `truncate`, `length`, `distance`, `dot`, `normalize`, `cross`,
      and `lerp` on tuples.
- [x] `Env::angles` and `Types::angles`, followed by the trig functions.
- [x] `docs/language.md`.

Grackle, shared
- [x] `Field<T>` for `f32`, `u32`, `u8`, `bool`, `String`, `Vec2` and `Vec3`,
      literal as a number in the file.
- [x] Counts refuse a fraction.
- [ ] Names of pack files are checked where a text field is used.
- [x] `expression.error.*` lang keys and the `ErrorKind` mapping.

Map editor
- [x] `FeatureTimeline` ordering on birdbrain's `Plan`.
- [x] `FeatureTrait::fields` and its counting test.
- [x] The Variables feature, its inspector table and row reordering. Its
      button is the first after Select, and adds the feature in one click.
- [x] `resolve_all` through a `BestEffort` `Store`; a failed field keeps the
      last geometry. Each row shows its value or its problem.
- [x] A never-resolved feature is not stood up.
- [x] A field reading a variable whose row failed names that row, rather than
      reporting an unknown name.
- [x] `AxisRef` values as fields. Every number in a map feature's inspector is
      one box (`field_edit::number_edit`): a number drags sideways, 0.1 per
      pixel up to 10 and a hundredth of the value above, landing on steps of
      that decade; a click types a number or an `=` expression, shown with its
      value. A drag writes a number. No sliders.
- [x] Other numbers as fields: footprint heights, light intensity, radius and
      range, pickup respawn and ammo, trigger rates, creeps and walkers, path
      texture, decal size and depth, yaws and rotations, field of view.

Prop editor
- [x] `FeatureOp::Variables`: the map's row table, bound row by row in list
      order as the prop evaluates; a failed row unbinds its name, so a row
      below reading it says which row failed.
- [x] Ops' numbers as fields: primitives, placements, extrude ends and taper,
      pattern count, spacing and degrees, revolve, rotate, sweep, mirror,
      planes, colliders. `feature::resolve` walks the list once before the
      evaluator, binding rows and resolving each copy's fields
      (`FeatureOp::expression_fields`); the editor hands back the last
      resolved copy (`evaluate_after`), so a typo keeps the last value, and a
      field that never had one disables its feature with a Problem. A feature
      placed or sized by an expression has no drag handles.
- [x] Sketch points as fields: each point's x and y, and a circle's radius.
      A move writes only the axes that hold numbers, so a point with one
      expression axis still drags along the other. Last values are matched by
      point and circle id. Each build copies what the expressions came to onto
      the document's own fields (`remember_values`), which the open sketch's
      drawing and tools read. Expressions read Variables rows, not other
      points; points made by tools hold numbers.
- [x] Reordering and delete warnings on the plan: `PropDoc::plan` makes a
      node per feature or Variables row, and `relations` reads every
      feature's bounds and dependants from one plan, which the feature list,
      `legal_range` and the delete warning share.

Prop parameters
- [x] Marking a row a parameter: a checkbox in the prop's Variables table,
      written `parameter = true`. `PropDoc::parameters` lists the first row of
      each name; a later one of that name is a Problem and is never given a
      value. `feature::resolve_with` binds given values in place of their
      defaults, unless the default resolves to another type.
- [x] Parameter fields on the map's `Prop` feature: a `ValueField` per value
      given, of any type, evaluated in the map's scope with or without a
      leading `=`. The inspector lists the model's parameters
      (`publish_prop_parameters` reads and resolves the prop file, never bakes
      it), each empty for its default, shown as the hint; a value of another
      type than the default's is marked. A value for a name the model lacks is
      kept and marked.
- [x] `PropCache` keyed by parameter values; colliders per instance's bake.
      The map's `Prop` puts its resolved values on its entity
      (`PropParameters`), `WorldProp` carries them as a `Given`, and every
      machine bakes that instance from the name's kept document
      (`PropCache::ensure_given`); two placements giving equal values share a
      bake. Drawing, colliders, hitboxes, pickups and the bots' reading of a
      pickup's kind all read the instance's bake.
