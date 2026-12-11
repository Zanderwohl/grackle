# Weapon formulas, spread and spinning barrels

A weapon's numbers may be birdbrain expressions worked out for every shot, so a
weapon can spread, ramp or tighten over a burst without new code. This is what
the minigun is built from.

## Formulas

`Formula<T>` ([`src/common/formula.rs`](../src/common/formula.rs)) is a literal
or `=` and an expression, for `T` in `f32`, `u32`, `Vec2` and `Radians`
(degrees in the file). Almost every number in `HitscanSpec`, `ProjectileSpec`,
`FlameSpec`, `AirblastSpec`, `MeleeSpec`, `KillShoveSpec`,
`PelletGrid` and `Cadence` is one. Left as plain numbers: the magazine, the
scope's numbers and `RevSpec`, since nothing about a single shot changes them.

- **Specs stay `Copy`.** An expression's text is interned for the process's
  life, capped in count and length so a server's files cannot grow memory
  without bound.
- **A formula is resolved once per shot, in `pull_trigger`**, into a plain copy
  of the `Mounted` carried by value in `WeaponActionFired`. Every firing system
  reads `.get()` and needs no shot context. A projectile carries its resolved
  spec; postcard writes a formula's value alone, so the wire format is the
  value.
- **The nominal value** is what `.get()` holds outside a shot: resolved at load
  from `ShotInputs::NOMINAL` (fully spun, settled, first shot) with every random
  draw at 0.5. Bots, the nav bake and the weapon editor read it.
- **Inputs**: `rev`, `revved`, `firing`, `shot`, `pellet`, `distance`
  (`ShotInputs`). Every field reads the same names, so an expression moves
  between fields. `distance` is `REFERENCE_DISTANCE` (5 m) when the shot is
  resolved; only `damage` reads it again per hit (`Formula::at_distance`), and
  a crit is three times the damage at 5 m.

## Damage over distance

A hitscan's, flame's or projectile's `damage` is the whole curve:

```toml
damage = "=if distance < 5 then lerp(22.5, 15, distance / 5) else lerp(15, 7.5, clamp((distance - 5) / 5, 0, 1))"
```

A hitscan reads the meters from the eye to each pellet's hit, a flame to the
hit, and a projectile from its shooter to the blast; a blast's `Explosion`
carries the ratio to the damage at 5 m as its `scale`, which the shooter's own
splash ignores. The weapon editor graphs it from 0.5 m to a quarter past where
it stops changing, at most 50 m, and no further than the weapon reaches.
- A formula that does not resolve at load leaves the weapon out
  (`WeaponProblem::Formula`). One that fails at fire time warns once per
  weapon and field and fires with the nominal values.
- The weapon editor shows an expression as text, with a red message when it
  does not resolve, and a small graph of the value against the input it reads.
  A time input is graphed to a quarter past where the value last changes, so
  a curve that settles in one second is not drawn flat for nine more.

## Spread

`HitscanSpec::spread` and `ProjectileSpec::spread` are `Formula<Vec2>`: where a
shot strays from the aim, in meters across per meter ahead, in the view's
right and up. A hitscan resolves it once per pellet (with `pellet` set) and
adds it to the pellet grid's fixed offset.

## Randomness

birdbrain takes a `Random` from its caller; Grackle's is `ShotRandom`
([`src/game/shot_random.rs`](../src/game/shot_random.rs)), on the authority
only. Each player draws from a stream of their own: BLAKE3 keyed by a 256-bit
secret rolled at startup, over the player and a count. The hash has to be
keyed rather than an invertible mix such as SplitMix64's finalizer. With one,
a client that knows its own id and shot count can brute-force the secret from
a few tracers.

- **Clients never predict spread.** In TF2 the spread seed came from the
  client's command number, so a cheat could predict each shot's scatter and
  aim against it. Here the secret never leaves the server, and a client draws
  where the server's tracers say a shot went. The cost is that a client's own
  tracers arrive a round trip late, which they did already.
- **A stream per player**, so the order bodies are handled in one tick does not
  change anybody's draws, and a bot's shots do not move a person's.
- A player is keyed by `PlayerId`, a body without one by its entity.

## Spinning barrels

`Weapon::rev: Option<RevSpec { up, down }>` gives a weapon barrels. `Spin`
([`src/game/spin.rs`](../src/game/spin.rs)) on every body holds which weapon's
barrels turn, their speed (0 to 1) and seconds at full speed.

- Holding the primary spins them and fires once they reach `fires_at` of full
  speed (0.2 by default), so the shots of the spin-up pay a spread that
  narrows with `revved`; a button whose
  action is `WeaponAction::Spin` spins them without firing. Only the primary
  waits for them: a secondary with an action of its own fires at any speed.
- A weapon without barrels reads `rev` as 1 and `revved` as settled, the same
  as the nominal value, so bots read what its shots do.
- **`Spin` is predicted** like `Sights`: spinning is never refused, so
  `spin_the_barrels` runs on every `Simulated` body, a client's own included,
  and the recoil guess waits for `fires_at` as `pull_trigger` does.
- A switch starts the next weapon's barrels from still. A condition that
  forbids firing lets them run down.

- **While the barrels turn at all, a body moves at `RevSpec::walk`** of its
  usual speed (0.5 on the minigun). `step_player` reads the last tick's `Spin`,
  since `spin_the_barrels` runs after it, on the server and a predicting client
  alike; `step` takes the factor as `slowed`, and every other caller passes 1.
- **A prop bone with `spins`** (turns per second at full speed) turns about the
  prop's `Z` axis through its pivot, on top of whatever a clip does to it.
  `BarrelTurn`, on every body with a `Spin`, counts seconds at full speed on
  each machine (`turn_the_barrels`, drawing only), and the held model and the
  viewmodel pass it to `PropRig::drawn_deltas`. The minigun's `barrels` bone
  carries its six barrels and two rings.

## Not done

- Spin-up, spin and spin-down sounds, once the game plays sounds.
