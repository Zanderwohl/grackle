# Named points

An expression can read a point of another feature by the feature's name:
`hall.min`, `hall.bottom_center.y`, `route[3]`, `` `Main Hall`.max ``. Picking a
point in the editor writes such an expression, so a picked reference and a typed
one are the same thing. This replaces `PointRef`'s feature id and point key, and
finishes two items [variables.md](variables.md) deferred: reading a feature's
points by name, and a whole point as one field.

## The language (birdbrain)

### Quoted names

A name in backticks is one name, whatever it holds: `` `Main Hall` ``,
`` `Room 12` ``, `` `spawn (red)` ``. Inside, `` \` `` is a backtick and `\\` a
backslash; a line break ends it with an error. Backticks rather than another
quote, because `"` is text and `'` may want to be an apostrophe in a name. A
quoted name that is also a plain name (`` `hall` ``) is the same name as
`hall`. Anything a plain name can be (a variable, a feature, a function), a
quoted one can be too.

### Members

A binding can be an **object**: a set of named members, each a value, which
a host gives a feature. A member is read with `.name` or `[n]`, chained:

- `hall.min`, `hall.bottom_center`
- `route[3]`, the path node whose id is 3
- `` `Mirror 2`.hall[1].min ``, the first copy of `hall` made by that Mirror

`n` is a whole number literal. A computed index (`route[i]`) is refused,
because the type of what an index finds must be known before anything runs,
and every machine must agree on it without evaluating.

Reading resolves the longest member chain the object has, and any `.x`,
`.xz` and so on left after it are tuple component reads: in `hall.min.y`,
`hall`'s member is `min`, a three-tuple, and `.y` is its second component.
So a member named `x` on an object wins over a component read, which is
never ambiguous since an object is not a tuple.

An object alone is not a value: `hall` by itself, `hall + 1`, or
`hall.missing` is an error that names what `hall` has
(`ErrorKind::NoMember`, `ErrorKind::ObjectAsValue`).

- `Bound::Object(BTreeMap<Vec<Member>, Value>)`, keyed by the member chain.
- `Env::member(name, chain)` and `Types::member_ty(name, chain)`, defaulting to
  none, so a host without objects is unchanged. `Scope` answers both from its
  bindings.
- `reads` reports the object's name (`hall`), so a `Plan` orders a reader after
  the feature that defines it with no change to the plan.
- `[` and `]` are new tokens. Nothing else in the language uses them.

## Grackle: what a feature publishes

A feature's node in the timeline's plan defines its **name** and binds an
object of its points. An expression writes the name plainly when it is a valid
name and in backticks otherwise; the picker writes whichever it needs.

- **Every feature has a name.** `Feature::name` is a `String`, no longer an
  `Option`. A new feature is named by its kind and id (`room_12`,
  `spawn_point_4`), and a feature read from a file without one gets that name
  as it is read. The label is the name.
- **Two features with one name**: the later shadows the earlier for readers
  after it, as a Variables row does, and the feature list marks both.
- **Renaming a feature rewrites every expression that reads the old name**,
  in the same undo step, with birdbrain's `rename` (and `rename_member` for a
  Mirror's copies, read as `mirror.hall[1]`), so nothing breaks. A name another
  feature or a Variables row already has is refused.
- **A feature whose only point is its center is bound as that point**, so a
  Global Point is read as `=origin`, not `=origin.center`.

`FeatureTrait::members()` lists `(chain, value)`, derived from
`available_point_keys` and `get_point` through `member_chain`, which a Mirror
overrides. The members, by feature:

| Feature | Members |
| --- | --- |
| Room, block, trigger | `center`, `min`, `max`; plane centers `top_center`, `bottom_center`, `front_center`, `back_center`, `left_center`, `right_center`; corners `front_bottom_left` and the other seven; edges `front_top_edge` and the other eleven |
| Footprint room and block | `origin`, `floor`, `[n]` per corner by id, `[n].ceiling` |
| Path | `start`, `end`, `[n]` per node by id |
| Point, light, prop, pickup, spawn camera | `center` (where it stands) |
| Spawn point | `center` (the feet), `eyes` |
| Stairs | `start`, `end`, `width`, `height` |
| Mirror | `center`, and each copy's members under the source's name and image: `mirror.hall[1].min` |

`[n]` is a stable id, not a position: the id the inspector shows ("Node 3"),
so inserting a node does not move what `route[3]` reads.

The cuboid names drop the old keys' suffixes (`bottom_plane_center` is
`bottom_center`, `front_bottom_left_corner` is `front_bottom_left`); `centroid`
is gone, since it was `center`.

## Grackle: a point is a base and offsets

`PointRef` keeps an `AxisRef` per axis, absolute or relative, and drops its
feature id and point key for a **base**: a `Field<Vec3>` that is empty or an
expression (`=hall.bottom_center`, `=route[3] + (0, 2, 0)`). A relative axis
adds its offset to the base's component; an absolute axis ignores the base.

Without a base, a relative axis is measured from what its feature passes to
`resolve_from` (a footprint's origin, a room's own min), and has no value
otherwise. A footprint corner that reads a feature is a corner with a base.

- **Dragging still works.** A handle moves the offsets, which stay numbers, as
  a relative axis does today. A base is never dragged.
- **Picking writes the base.** The point picker, Shift-click in Select, a
  wizard's named-point step and Retarget all write `=name.member` and set the
  axes relative with zero offsets, as they do now with an id and a key.
- **Ordering comes from the expression.** A feature's node reads what its bases
  read, so `parent_ids` and `referenced_features` go, and the plan orders it
  after the features it names.
- **An unresolved base** is the field problem every field already has: the
  feature stands where it last resolved and its row turns orange. A reader
  listed above what it reads is told so, as a row read too early is.
- Shipped blueprints are rewritten by `new_map_template`; `default.gmb` and
  user maps were converted once by a script that is not kept.

## Grackle: the prop editor

A prop feature's node binds an object the same way, by the feature's name:

| Prop feature | Members |
| --- | --- |
| Datum point | `center` |
| Sketch | `[n]` per point by id, a three-tuple in prop space |
| Body (a product) | not bound; see below |

A tool given a sketch point or a datum point writes it as an expression
(`` =`Sketch 2`[4] ``, `=Point`) when it finishes (`FeatureOp::name_points`),
first giving that feature a name no other feature has, since prop features
often share their kind's name. A prop's fields are resolved before its geometry
is built, so `evaluate_with` resolves again with the points the last build
found, bound below their features, until nothing moves (at most
`MEMBER_PASSES`). A prop that reads no feature's name pays for one pass.

**Corners and junctions stay typed** (`PointRef::Corner`, `::Junction`). They
are named by `GeomRef`, which already survives edits, and a product made from
several features has corners from each generator, whose outline numbers
collide, so `Barrel[2]` has no single meaning yet.

## Checklist

### birdbrain

- [x] Backtick-quoted names, with escapes and errors.
- [x] `[` `]` tokens; `.name` and `[n]` member chains in the parser.
- [x] `Bound::Object`, `Env::member`, `Types::member_ty`; longest-chain lookup,
      then component reads.
- [x] `NoMember`, `ObjectAsValue` and `NotAnObject` errors.
- [x] `docs/language.md`; tests; review; push (birdbrain 0.3.0, f79cc9d).
      A wrapper that implements `Env` or `Types` by delegating must pass
      `is_object` and `member` on, since they have defaults; Grackle's
      `InDegrees` does.

### Grackle, map

- [x] `Feature::name` is a `String`; default names by kind and id. Shipped
      maps regenerated.
- [x] Feature nodes define the feature's name and bind its members.
- [x] `FeatureTrait::members`, for now derived from `available_point_keys` and
      `get_point` through `member_chain` (`key_chain`); a Mirror's copies are
      `source[n]` chains.
- [x] `PointRef` base field; relative axes read it; drag edits offsets.
- [x] Pickers write `=name.member` (`PointRef::on`): the point picker, a
      wizard's named point and selected marker, Retarget, and the inspector's
      drop-downs. The inspector shows the base as a text field.
- [x] `reference` and `point_key` are gone, and `parent_ids` only lists
      features named by id.
- [x] Rename rewrites readers (birdbrain 0.3.2's `rename`, `rename_member`);
      a taken name is refused; repeated names are marked.
- [x] `new_map_template` writes bases; shipped and user maps converted.

### Grackle, props

- [x] Sketches and datum points are bound by name, in extra passes.
- [x] `PointRef::Expression`; tools write sketch and datum points as
      expressions; renaming a prop feature rewrites its readers, committed when
      the Inspector's name field is left.
- [ ] Bodies' corners by name, once a product's corners have one numbering.
- [ ] The Inspector edits a point's expression as text; today it shows it
      and a re-pick replaces it.
