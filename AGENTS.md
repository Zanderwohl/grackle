# Grackle

A Bevy engine and editor for quake-style shooters, aimed at the browser.

## First!

Please copy the user assets folder from the main checkout `~/rust/grackle/assets/user` into this checkout's folder
at `./assets`, so the user can test things out with existing assets.

## Writing style

In all responses, aim to be specific and clear, avoiding metaphor and simile. Straightforward
grammar without too much recursion is important. The following table gives examples of writing
tics that make you hard to understand, as well as examples with corrections.

| Tic | Example | Better |
| --- | --- | --- |
| Negation-first reveal | It is not a wrong answer. It is a non-answer. | It does not answer the question. |
| Significance designation | It is the leg that answers the actual question. | This leg compares the two configurations on identical hardware, so it isolates the effect we’re testing. |
| Abstraction agency | Median hides it. / The table shows it. | The median stays flat, so the spike appears only in the p99 values. / In Table 2, rows 3–5 run about twice as slow as the rest. |
| Deferred noun | Five of those six rows are one cluster. The sixth is not. | Five of the six rows come from cluster A, but the sixth comes from cluster B. |
| Coy or thesis-shaped header | What "exhausted" means / The one gap that does clear the bar | Definition of "exhausted" / Memory bandwidth gap (above threshold) |
| Aphoristic closer | It is the kind of number that looks like evidence and is not. | This figure comes from a single run with no variance estimate, so it can’t support the conclusion. |
| Straw-man knockdown | "It thinks twice as long" is the obvious reading, and it is wrong. | The output is twice as long, but most of the extra tokens restate the prompt. |
| Fragment cadence | Six legs. One GPU, one server build, one sampler, one question set. | All six legs ran on the same GPU, server build, sampler, and question set. |
| Dressed metaphor | That is information loss wearing the costume of a style fix. | The change was labeled a style fix, but it removes the units column, so readers lose information. |
| "Names" for a reference | The taunt the weapon names. / A field that names a prop. | The taunt the weapon references. / A field that references a prop by its string key. |

Do not use the words "surface" (as a verb), "quietly" or "held", or the phrase "flag rather than
bury".

## What this is for

The target game is a variation on TF2 crossed with Ultimate Chicken Horse: teams
modify the map between rounds. **The editor and the game are one binary**, and
swapping between them has to be seamless and fast — that is a gameplay feature,
not a convenience. Design accordingly:

- The editor and the local game share one `World`; a hosted match's authority
  is a second `World` on its own thread in the same process (see "Which end of
  the wire this is"). Prefer a Bevy `State` transition over a process boundary,
  a reload, or a round-trip through a file.
- Anything that only works because the editor is native (a file dialog, a
  blocking call, a background thread, a C library) becomes a problem the moment
  editing happens mid-match in a browser tab. See "Targeting wasm" below.
- Two file formats, and the split is deliberate:
  - **Blueprint (`.gmb`)** — a map: its feature list as RON text, written by
    the features' own serde. No undo history — that lives in memory, as a
    prop's does. This is what the editor saves **and what ships**.
  - **Prop (`.gpp`)** — a *thing*, not a place: a weapon, a crate, a control
    point. Flat text, because the game reads one — see "Modeling
    a prop" below.

  **There is no compiled map file.** Flat runtime geometry is resolved in
  memory; baked textures and lighting are a cache keyed by content hash, like
  `cache/thumbnails/`, never authoritative; an art-heavy map's weight is meshes
  and textures, which are pack content. Materials ship as texture-graphs, not
  pixels — see [documentation/surfaces.md](documentation/surfaces.md).

The intended service topology — accounts, items, matchmaking, play servers,
client — is sketched in [documentation/sketch.md](documentation/sketch.md).
None of it is built. Read it before adding anything networked. The one thing
in it that constrains code written today: items must record their provenance
(granting server, timestamp, match) from the first grant onward.

## State of the repo

The editor is real and works. **The game barely exists.** There is a damage
layer, weapons read off disk, teams, and a server-authoritative network layer
that carries the map, the weapons, the bodies, damage, deaths and corpses.
Weapons have clips, reserves and reloads. A server in Play runs matches back
to back — a pre-game countdown with no bodies, the match, a post-game in
which every loser is humiliated, then the scoreboard between rounds — through `MatchPhase`, a sub-state of Play
that the authority drives and clients follow
([`src/game/match_cycle.rs`](src/game/match_cycle.rs),
[documentation/match-cycle.md](documentation/match-cycle.md)). Within a match
a body that dies leaves a ragdoll and comes back a few seconds later, on the
same side, as the same player. A client predicts its own movement and is rolled back when the
server disagrees. There is also no wasm build yet. Adding the runtime is the
current frontier, not a finished thing to extend.

`src/unlock` and the `crate_drop` binary are a self-contained TF2-style
crate-unboxing prototype. It is orthogonal to both the editor and the game.
Don't wire new work into it.

There is a player body that walks, falls and jumps in `src/game/`, but it is
still a prototype for feeling out room sizes: it has health and can shoot, and
that is the whole of it.

Bots move, choose where to go, and fight. A bot is a `BotSeat` holding an `Identity` the way
a client's link does, served a body by `give_bodies_to_whoever_needs_one`. It
has no picker, so it takes the seat Random would give a person
(`team_choice::seat_for_a_bot`), and bots count in the balance people choose
against; the
body carries a `BotIntent` (where to go and look, which buttons) that
`steer_bots` turns into its `Inputs` each tick, the component a keyboard fills,
so nothing downstream can tell a bot from a person. Routes come from
`NavGraph::path`, with a caller's extra cost per link, and a drop or jump is
replayed from the input the bake found it with (`src/game/bot.rs`); one baked from a
standstill (a jump onto a meter-high block) is set off as a rocket jump is: approached crouched, and taken from a stop
within 10 cm of its start, since one set off at a run lands short against the ledge's face. A cell
only a crouched body fits is on the graph, marked `crouched`, reached by
`Crouch` links and sampled crouched by every field; a bot ducks 1.5 m ahead of
one, since the duck takes a fifth of a second before the box shrinks. A
leap that passes through a pickup's sphere is kept as a link that `grabs` it
when no cell takes it standing, and **rocket jumps** are baked for the
catalog's flat rocket by firing it straight down on a jump from a standstill
(`own_blast` is `explode`'s rule for one's own blast, without entities, and the
shot is flown by `projectile::advance`, which `step_projectiles` runs too); a
bot takes one only while it carries that launcher loaded and the jump would
not kill it, unless its temperament's **shortsightedness** (a chance per plan,
0 to 0.1) forgets to ask, and sets off from a standstill within 10 cm of the
start with the launcher drawn. A `Goal` is a place or a pickup. The
**Server** tab, right of Metadata, holds the server's `RoundSettings`
([`src/common/round_settings.rs`](src/common/round_settings.rs)) — not the
map's, so neither saved nor sent: **slots**, the host and bots included, which
caps the clients a server takes from when it starts listening (netcode's cap is one more on a
hosted server, since the host's window is a netcode client of it; `netcode_clients`); a **name**,
a **message of the day** and **discoverable over LAN** (on by default), which are
`ServerListing`, kept apart from `RoundSettings` because they are about finding the server;
**bots enabled** (on by default), which off retires every bot seat, grays out the other bot
settings, and lets a round start without the nav graph or its sightlines,
neither of which is baked during it (`RoundSettings::wants_bots`); and **fill empty
slots with bots**, which `fill_empty_slots` keeps true through a round as
people come and go, with seats marked `FillsASlot`; **allow bot-only
matches** (off by default), without which no match starts while no person is
playing; the **pre-game**, **post-game** and **between-rounds** lengths; and the **respawn time** (3 s by default). **Bot skill** — Easy, Normal, Hard or Varied
(`BotSkill`) — narrows the rolls of the traits that went with a high score over
295 Varied rounds: aim error (by far), settle, ease, reaction, turn rate,
tracking, airblast attempt, standoff comfort, drift and the health drive; every other trait
rolls its whole range, as every trait does at **Varied**, and changing it rolls every bot's mind again at once. **A bot never keeps
anybody out**: the cap counts people only, so a slot a bot fills is open, and
somebody joining takes a filler's seat and body in the same frame, before
`give_bodies_to_whoever_needs_one` stands theirs up. A spectator takes no
slot; somebody still choosing does. A **time limit** in seconds ends the round
as the **frag limit** does — the server's for now, in every mode, though a
mode's own `frag_limit` in `modes.toml` still decides whether it keeps a
scoreboard — into the post-game, not back to the editor.
All of it is kept in `assets/user/server.toml` (`USER_SERVER_CONFIG`), which
the Server tab writes back to half a second after its last change, editing the
file in place so comments and `bots` survive, and dropping any key no setting reads, since one
such key makes the whole file unreadable (`RoundSettingsFilePlugin`, `written_into`, the app
binaries only, not tests). `--server-config PATH` reads all of it, and bots to seat by hand,
from another TOML file for the run (`ServerConfig`;
[`assets/default/servers/bot_arena.toml`](assets/default/servers/bot_arena.toml)
is the example), and never writes to it. **`--server-profile NAME`** runs
the server as a profile, as `--profile N` does a player (`ServerFiles`):
`servers/NAME.toml` from the highest pack below the user's is read until the
user pack has its own copy, which the Server tab saves to, starting from the
shipped file's text so its comments and `bots` carry over; a name no pack has
starts from the defaults, with a warning. A file that will not read is passed
over with a warning in the log (`ServerConfig::resolve`): the named file, then
the saved one, then the profile's shipped copy, then the defaults. **An unattended round** is
`--map PATH --server-config PATH --play --spectate --rounds 1`: `--map` opens
a blueprint as its file, `--spectate` takes the Spectate seat each round,
`--rounds N` quits once N rounds have ended (the cycle starts each next one), and every round's standings are
logged as a table as it ends (`rounds::report`). **Telemetry**
([`src/game/telemetry.rs`](src/game/telemetry.rs), authority only) writes every
game event to the log as a `GAME_EVENT {json}` line (`log_event`, target
`grackle::event`; hits, bots' goals, sightings and samples at debug) — a kill
carries victim, killer and assist with health, place and goal pulls, the weapon,
how it killed and every attacker's share, and a `RoundRecord` at the round's
end each bot's temperament and the scoreboard — and, where an app binary asks
(`RecordRounds`, so tests write nothing), the same events as a JSON Lines file
per round — each match's live phase, so matches
back to back are a file each — at `cache/rounds/{pack}/{map}/{started}.jsonl`:
spawns, hits, kills, pickups, goal changes (a retreat marked), first sightings
and every body once a second. A hit knows its weapon because `Damage` and
`DamageDealt` carry a `Cause` — weapon, how, reflected — from the trigger pull
on, through projectiles, blasts and burns; nothing decides anything from it.
The log itself goes to `logs/` too ([`src/common/log_file.rs`](src/common/log_file.rs)):
one file per launch, split at 32 MiB, each line with its source file and line,
deleted after Settings → Developer's **Keep logs for** days (7 by default); its
**Log level** (Info by default) is read at startup. See "Logging". What a bot goes
for is `think`'s ([`src/game/bot_think.rs`](src/game/bot_think.rs)), the one
writer of `BotIntent::goal`: health, armor, arms, a hunt, cover, an ambush or a
roam, each scored by its temperament's `Drives`, the one it has getting a
commitment bonus, and shown with its score and the runner-up on its `F8` tag. A route is weighed by `RouteCosts` —
seconds of travel, plus that time again per weighted unit of exposure,
knockback danger and Hurt in the cells entered, and, in exposed cells, for how far
their engagement range is off the held weapon's standoff — so risk is priced, not
forbidden. Each seat rolls its own temperament (every weight scaled by 0.1 to
1.5) and keeps it across lives, so bots are neither alike nor perfect. A
temperament also has a **misjudgment**, 0 to 0.8: each 4 m stretch of floor
reads to the bot as safer or riskier than the bake says, even dear where
nothing threatens, by a hash of the stretch and the bot's `beliefs`, which are
rolled again each life. `F8` draws each bot's route in its color, its view,
and a line to each enemy it knows of: solid while seen, dashed when only hurt
by them, fading as it forgets. The nav graph they walk — walks, steps, drops and jumps, the last two found by running the movement step — is baked (`src/game/nav.rs`,
the third bake), with knockback, pickup distance, traffic and, as a fourth bake,
sightlines on it (`src/game/nav_field.rs`), rated into kinds of place — cramped,
precarious, an ambush, a death trap — for the map's statistics (`src/game/nav_rating.rs`); all
of it is drawn over the floor from its section of the Bakes panel. Only solo and the host's
window bake the graph and its sightlines: a client reports both `Skipped` and drops
a graph it had before joining (`forget_the_graph_as_a_client`), and a hosted server never bakes,
reading `cache/nav/{hash}.bin` as its round starts and again on each `HostCommand::BakesLanded`,
which the window sends once a write to the cache has finished (`NavBake::written`). Three fields are
derived from the sightlines and links in the bake's last pass, with no more rays
(`src/game/nav_derived.rs`, [documentation/nav-derived-fields.md](documentation/nav-derived-fields.md)):
**engagement range**, the median and quartiles of the distances a cell sees and
is seen across; **escape**, the walking seconds to the nearest cell that nothing
seeing this one sees, and that cell (none past 4 s); and, asked for rather than
stored, each spawn's **first weapon**, the nearest weapon pickup it does not start
with, the seconds to it and the exposure on the way (`first_weapons`, which a
baked pickup's `WeaponId` and the bake's `Fields::spawns` make possible). The plan is
[documentation/bots.md](documentation/bots.md). The brain — senses with a 90°
view, goals scored by utility with a commitment bonus, and aim with human
limits — is planned in [documentation/bot-brain.md](documentation/bot-brain.md).
Its senses are built (`src/game/bot_sense.rs`): **a bot never reads where an
enemy is**, only its `BotSenses` — who is in its 90° view with a clear ray to
them, what it heard (`Effect`s) and which way a hit came from — remembered for a few seconds
and passed on only after its `BotMind`'s reaction time. Noises within a meter
of each other are one noise, timed for the reaction from when it was first
heard, and a bot keeps 16. `think` reads them, and
`fight` ([`src/game/bot_fight.rs`](src/game/bot_fight.rs)) shoots only at what they
have in sight: aim turning at a rate with an error that settles as it tracks,
rockets led and put at the feet, fire held without a clear ray, the weapon by
range, a strafe onto floor the graph has, and an airblast at a rocket it sees
coming, tried for and timed by its rolled `Reflexes`, so it often misses. **A
bot looks through a scope** at whatever it fights from `SCOPE_FROM` (10 m) out,
with a weapon whose scope is on the secondary and which has a scoped primary:
it presses the secondary while its `Sights` are not as it wants them, holds fire
until they are up, stands still (`BotIntent::hold`), turns at the scope's
`look_speed`, and its aim error is divided by the scope's magnification. A
scoped primary counts toward a weapon's worth from `SCOPE_FROM` out, so a bot
draws the rifle for a distant enemy, and its standoff may reach
`SCOPED_FURTHEST_STANDOFF` (40 m) rather than 25. Sighted, `sense` sees only the scope's field of view, as wide as
it is tall, out to `SCOPED_SIGHT_RANGE`, and hears nothing (`View`); a hit still
reaches it (`BotSenses::hurt`), and lowers the scope for `SCOPE_REST`. It is
done, and lowers it, `SCOPE_LINGER` seconds after it last saw what it fought.
With a weapon whose `headshot_multiplier` pays, it goes for the head of a target
by its `Aim::headhunting` chance, rolled as the target is taken, for
`HEAD_PATIENCE` seconds of tracking before it settles for the body. **A bot
camps** (`Want::Camp`, scored by the `camp` drive) only while the weapon in hand
keeps a standoff past `LONG_RANGE` (25 m): it goes to one of the map's best
camp places (`camps`, kept in `MapIndex`), cells that see much floor, are seen
from less, and have a long median engagement range (`camp_value`), and holds it
for its patience as it would an ambush; a camp's distance costs it half what a
pickup's does, and while such a weapon is in hand a weapon not carried and an
enemy out of sight are worth half (`LONG_RANGE_ARMS`, `LONG_RANGE_HUNT`), so it
keeps the rifle drawn rather than collecting the map. Arrived, `think` writes the busiest
floor that place sees from 10 m or more as `BotIntent::watch`, and `fight`
turns to it and raises the scope. **A
bot keeps its distance**: it hunts from a place at its weapon's
`comfortable_range` with a clear line to the quarry, preferring one whose median
engagement range is near that standoff, walks in or backs off to
hold that range once its route is done, and routes round the floor beside
enemies it knows of (`BotIntent::crowd`). A threatened bot's cover is its cell's
escape, the nearest place out of sight of all that sees it, else the least seen
cell within 10 m; and a bot carrying only what it spawned with wants a weapon it
does not carry more the nearer that weapon is. `steer_bots` adds the strafe across
the look, and eases the route's speed, the strafe and the walk in or out over
the bot's `Footwork::ramp` (`BotStride`), so it neither stops dead nor flips
a strafe in a tick.

There is a prop editor, which models the things a map and a class refer to.
It is a third `AppMode` and the frontier next to it: the geometry it builds is
correct and nothing yet *holds* one — a weapon names its model and no system
reads that name.

`cargo check --all-targets` and `cargo test` both pass. `EditorRoom` is what a
mapper edits; the `Room` component it stands up is the volume of air the map's
surface, its collision and its picking are all built from (see "What a body is
drawn as" for collision and `src/common/world_surface.rs`).

**Rooms are axis-aligned boxes today and will not stay that way.** Doom-style
polygon rooms and Source-style displacements are planned, though not for this
version. New code that consumes room geometry (materials, bakes, collision)
should take triangles and normals rather than a room's min and max, so a new
shape is a new producer and not a rewrite of every consumer — see
[documentation/surfaces.md](documentation/surfaces.md).

## Layout

| Path | What lives there |
| --- | --- |
| `src/launch.rs` | Plugin wiring for the app binary, `grackle` (`src/bin/grackle.rs`), which opens onto the main menu, or the map editor with `--editor`. |
| `src/main_menu.rs` | `AppMode::MainMenu`: the game's first screen. See "The main menu". |
| `src/editor/` | The document model: features, timeline, save/load, panels, cameras. |
| `src/tool/` | One module per editor tool, each its own `Plugin` with its own `Tools` state. |
| `src/server/` | The hosted authority: a headless `App` on a thread of its own, stepped a tick at a time, and its half of the host commands; and the dedicated server (`dedicated.rs`, `config.rs`, `rotation.rs`), the same `App` with no window hosting it. Native only. See "Which end of the wire this is" and "The dedicated server". |
| `src/game/` | Playing the open map: `AppMode` swap, player body, collision, weapons, damage, ragdolls, placed props, hats. |
| `src/prop/` | The prop editor: a CSG kernel, the modeling feature list, and the mode around it. |
| `src/material/` | The material editor: texture-graph's panels as an authoring mode. See "Editing a material". |
| `src/character_editor/` | The character editor: a class's build under sliders, posed by any clip, holding any weapon, in a lit View and a black Silhouette that orbit together, with each joint's constraints drawn over the body (`constraints.rs`). Its Rig tab edits the rig's bones — renamed, re-parented, added and removed everywhere the file names them, and turned by a handle at the picked bone's tail in the rest pose (`bones.rs`) — its constraints and `[ragdoll]` tuning (`rig_tab.rs`), and Drop runs the real ragdoll in the studio (`drop.rs`). Its Model tab picks the body's `model` among the character props and binds each prop body to a bone, by a click on the body then on a bone in the View, by a row's bone, or all at once by nearest bone, the model drawn see-through over the bones while it is up (`model.rs`). Save writes the class's build and its rig back in place, and Save Rig as New… copies the rig into the user pack (`save.rs`). The plan is [documentation/character-editing.md](documentation/character-editing.md). `--character` opens it. |
| `src/weapon_editor/` | The weapon editor: every pack's weapon files (`weapons/{key}.toml`), edited and written back in place. See "Editing a weapon". |
| `src/loadout_screen.rs` | The loadout screen, opened from the main menu. See "Loadouts". |
| `src/lang_editor/` | The lang editor: a pack's strings for one language. See "Editing a lang file". |
| `src/common/` | Shared: i18n, geometry, rays, gamemodes, items. |
| `src/unlock/` | The crate-drop prototype. Orthogonal — see above. |
| `src/bin/` | `grackle_server` (the dedicated server; `grackle` stays `default-run`), `ensure_lang` (fills missing translation keys), `new_map_template` (writes the new-map, arena, cloister, waterworks and showcase blueprints), `map_stats` (bakes a blueprint's nav graph headless and prints its statistics and top-down charts of each field), `decal_images` (rasterizes the default pack's decal SVGs), `render_prop` (a prop's catalog picture; see "Thumbnails"), `bake_body_clips` (seeds a pack's body animations from the pose functions they replace, and writes the clips `seed::WRITTEN` generates key by key), `default_materials` (writes the default pack's materials), `crate_drop`. |
| `deploy/` | The dedicated server's `Dockerfile`, a `compose.yaml` running two servers from one `assets/`, and the example `server-config.toml`. |
| `crates/map_cells/` | The BSP tree over the map's walls and which of its cells see which; math only, compiled optimized in every profile. |
| `scripts/` | `encode_sounds.sh` (encodes every pack's sounds to Ogg Vorbis; see [documentation/sounds.md](documentation/sounds.md)). |
| `assets/default/` | The default pack: `lang/`, `blueprints/`, `servers/` (example `--server-config` files), `images/backgrounds/title/` (main-menu backgrounds). |
| `assets/user/` | The user pack: gitignored, made at startup with `blueprints/`, `props/` and `images/backgrounds/title/`, last in `default_packs()` so it overrides the shipped one. A new map or prop is saved here unless the document already has a folder. Also holds `settings.toml`, the player settings, `shortcuts.toml`, `server.toml` (the Server tab), `recent.toml` (the File menu's Recent lists) and `stats.toml`: this machine's player's running totals (deaths, frags, assists, healing, points, seconds seated, matches joined and completed) under `[{profile}.lifetime]` and `[{profile}.maps.{name}.{hash}]`, profile 0 being the usual player, added to as each match ends or is left ([`src/game/career.rs`](src/game/career.rs), the app binary only). |
| `cache/` | Gitignored, in the write folder (the working directory unless `--write-dir` or `GRACKLE_WRITE_DIR` names another; [`src/common/write_dir.rs`](src/common/write_dir.rs), which `logs/` and `downloads/` follow too), derived from the packs and maps: `thumbnails/{pack}/props/{name}.png`, `nav/{hash}.bin`, `lightmap/{hash}.bin`, `cells/{hash}.bin`, `postcards/{pack}/{map}/*.png`, `catalog/{pack}/{name}.png`, `rounds/{pack}/{map}/*.jsonl`, `trash/{kind}/` (deleted pack files, kept 30 days). What is about one pack file is filed under its pack and name ([`src/common/cache_path.rs`](src/common/cache_path.rs)); a file in no pack under `_no_pack/`, and a map with no file under `_no_pack/untitled` (its postcards in `_no_pack/untitled_{hash}`, so two unsaved maps keep a set each). Safe to delete, though the trash is the only copy of what is in it. |
| `downloads/` | Gitignored: what servers sent, `objects/{ab}/{rest of hash}.{ext}`, and a record per connection in `sessions/{server}/{started}.toml` listing its rounds' maps and every object it used; never a pack (see "Naming pack files across machines"). Pruned at startup. |
| `logs/` | Gitignored: the log's file drain, one file per launch, and the Bakes panel's ECS dumps (`grackle_ecsdump_{stamp}.txt`, whose path the panel shows as a link that selects the file in the file manager), all deleted after the days set in Settings → Developer. |
| `screenshots/` | Gitignored, made at startup: `F12` saves the window as drawn, HUD and egui included, as `{date}_{time}_{millisecond}.png` ([`src/common/screenshot.rs`](src/common/screenshot.rs)). |

## Spawn points and class metrics

A `SpawnPoint` ([`src/editor/spawn_point.rs`](src/editor/spawn_point.rs)) marks
where **the feet** go — that is the part a mapper lines up against a floor.
Everything above it comes from
[`src/common/class.rs`](src/common/class.rs), which is deliberately the single
home for body metrics: the body the game moves, the clearance a spawn is
checked for, and the gizmo the editor draws all read the same constants. Let
those drift and a spawn point passes in the editor while wedging a head in the
ceiling at runtime.

**A class is a key** (`Class`, an interned `&'static str` sent as its key): the shipped ones are
named constants (`Class::Scout`, `Class::SHIPPED` in display order), and a pack adds one by giving
it a loadout in `loadouts.toml`, which every loader of class data declares first
(`weapon_file::declare_classes`), so none depends on which loads first. `Class::known` is every
class; a name comes from `class.names.{key}`, else the key read as words. The character editor's
**New Class…** copies a class's build, loadout and modes into the user pack.

What each class is *built* like is pack content: a body file per class, `assets/default/bodies/<class>.toml`
(its rig, sizes, and optionally a `model` prop whose `[[parts]]` each ride a bone rigidly, bound at
the rest pose, drawn in the body's material by `BodyMeshCache` in place of that bone's generated
mesh),
read into the `ClassBuilds` resource by
[`src/common/class_file.rs`](src/common/class_file.rs). A build taller than
`TALLEST_CLASS_HEIGHT`, measured on the built rig, is dropped at load for the
reason above, and a class with no build is drawn as the default build rather
than not at all. Tests and tools read `ClassBuilds::shipped()`; there is no
table in Rust to drift from the file.

**Every body is a rig file**, `rigs/<name>.toml`
([`src/common/skeleton/rig_file.rs`](src/common/skeleton/rig_file.rs),
[documentation/skeleton-files.md](documentation/skeleton-files.md)): named
`lengths`, joint `constraints`, and bones that refer to both, each a direction,
a length (or a share of one) and where on its parent it hangs. A bone states no
literal length. A `Build` is `rig` (default `humanoid`), `scale`, `girth`,
`belly` and `[lengths]` overriding the file's by name; it is what a skeleton, a
corpse and the mesh cache remember, and the character editor's sliders are the
rig's lengths. The humanoid is `rigs/humanoid.toml`, also compiled in
(`rig::humanoid_file`), so `humanoid(build)` works before any pack is read; a
pack's own copy replaces it through `ClassBuilds`. A rig file is loaded because
a build names it and checked by building it. The rigs ride in `ClassBuilds`, so
a client is sent them with the builds. Everything that rigs a body asks
`ClassBuilds::rig_for` or `skeleton(build)`, never `humanoid` directly. Another rig's state clips are
`animations/<rig>/<state>.gpa`; without one a state plays the clip of the rig its file names in
`clips_from`, matched by bone name (`Skeleton::clip_rigs`, which taunts and flinches ask too), and
else stands in rest. The
raptor's, its taunt included, are written by `bake_body_clips` from
[`raptor_seed`](src/common/skeleton/raptor_seed.rs), the one place besides
its rig file that names its bones; a `Seed` names its rig. Its flinches are
`animations/raptor/flinch_*.gpa`, written by `raptor_seed::flinch` through `bake_body_clips` as
turns about the body's axes composed onto each bone; a flinch plays a rig's own copy before the
shared one (`FlinchClips`), whose keys name the humanoid's bones. The
animation editor lists every rig on disk, each with its states, and previews
a rig's clip on that rig (`FigureRig`).

A clip names a rig's parts by name: an effector's `chain` is any limb
(`ChainRef`, interned), `Space::Bone` measures from any bone's tail, and
`Timing::Foot(n)` times against any foot. A rig may name regions of its own
after the six every rig has (`Anatomy::region_names`); a taunt's claims are
names, resolved against each body's rig as it taunts.

**`Class::Raptor`** is the first class on a rig file: two digitigrade legs, a
neck, a tail and two short arms folded under the chest, named `right_arm` and
`left_arm` as the humanoid's are, so the hold's carry (from the spine's tail, in
its arm-lengths) and grip work on it and shared clips that move an arm move
its. A rig with no hands may instead state a `mount`, where the weapon is fixed
and nothing grips. A rig file may name the bone its eye sits in (`[measures]
eye`); `measure_eyes` copies that height onto `Player.eye` on the authority,
and the camera, every shot and a bot's senses start there, crouched lower by
the shared heights' share. Without one, as on the humanoid, the eye is the
shared 1.8 m. The hull stays the same for every class. A limb's `bends_away` names the joint that bends away from its pole,
and only a three-bone leg's last (knee forward, hock back) is accepted: it is
solved exactly by `ik::digitigrade`, the metatarsus keeping its rest angle to
the thigh, within the knee's and hock's own hinge stops. A
taunt names another rig's clip in its `rigs`, and a body is offered only the
taunts it has a clip for. `--class KEY` makes it the mode's only class, so
nobody is asked (`PlayAs`, read by `publish_game_rules`). The humanoid's
own tests loop over `ClassBuilds::humanoids()`.

**Legs turn toward where a body is going; the body above takes it back.**
`ik::ducked_pose` swings the legs 0.75 of the way to the travel (from the
measured `Gait`, so every viewer agrees; backing up turns them toward the way
it backs from) and turns each bone in the rig's `twist` list back by its share:
the humanoid's chest faces halfway, its head the aim, and the grip brings the
arms to the weapon, which is placed from the aim. On a rig with a `twist`, a
strafe steps as a run (`with_turned_legs`), so its strafe clips do not play.
`advance_gaits` measures the stride in the turned legs' frame and the state's
own shape (`ik::stepping`), or the planted foot slides.

**The gait clips are baked at a run** (`seed::SEED_SPEED`), since a body in a
match sprints; a clip has one speed, so a walk plays the run's upper body and
the fidelity test checks that speed only. The legs stay live: a foot rolls
heel to toe (`FootOffset::pitch`), turning about its toes as the heel rises,
so `plant_feet` raises the ankle to keep them down, and a slide test watches
the toes then rather than the ankle (`ik::left_foot_contact`).

**`Interpolation::Spline` is the one ease that reads past its segment**:
`sample_at` hands it the keys either side (round the seam on a loop), so it
passes through each key at one speed where every other ease stops or turns a
corner. The baker keys every looping clip with it (`seed::fit`), and a key
on an empty track starts as one. **A rotation track is sampled as turns, not angles**
(`play::sample_turn`): each key's Euler angles become a quaternion and the keys are joined by the
shortest arc, a spline through the turn vectors either side, so angles written a whole turn apart
do not spin. A track holds one key per time (`clip::SAME_TIME`): a key dragged onto another replaces
it, Set Key on a key picks it, and `Clip::problems` reports two in a file. Keys snap to the finest
gridline drawn (`timeline::snap_step`), always 1, 2 or 5 of a decade.

**In the air the legs pedal** (`AIRBORNE_PERIOD`, on the shared clock, so each
body by its own phase). Ducked in the air the box keeps its head and loses its
lower half, so after `duck_under` puts the crown at its top,
`ik::tuck_into_the_box` lifts each foot until the whole leg clears its bottom.
A rig's `crouched_crown` (in `[measures]`, 1 for the humanoid) puts a planted
crouch's crown lower than the box needs, so the raptor stalks; in the air
the crown stays at the box's top, since the legs need the room.

A chain of three or more bones (a limb's `between`) is solved by FABRIK within
each joint's limit, at a fixed round count so every machine agrees; two bones
stay on the exact solver. It starts from the rig's natural posture swung to
point at the target, and again from an arc bowed toward the limb's pole if that
falls short, since a chain in a bend the other way can fold against its limits
short of a target in reach; `every_rig_clip_reaches_its_targets` samples each rig's
clips for it. A clip's `LookAt` turns a bone toward a target, and
its `Weight` tracks turn down the procedural passes — feet planted, head
following the aim, hands on the weapon (`play::controller_weight`). The look
yields the head to any layer above the weapon that claims it. A key may name
its own space; between keys in different spaces the target blends in world
space. An `Effector` or `Weapon` track may carry a `turn` lane (`clip::Turn`, its own
combine): the tip's or weapon's rotation in the track's space, applied inside the track right after
the solve, so a hand faces that way wherever the arm went and whatever order the tracks are in.
Replacing, all zeros is the tip as it is at rest against that space. An effector keyed out of reach
points the limb at its target; only a weapon grip lets go (`ik::reach_or_leave`). An effector's `pole`
is two angles (`clip::Pole`, yaw left of straight ahead and pitch above level, in the body's frame,
seen from the limb's root joint); the solver takes `Pole::direction`. While the picked track has
one, the viewport draws it from the root joint, a limb's length long, beside the way the middle
joint really bends (`PoleReading`). **A track's frame is set from its header's menu on the strip**
(`play::reframe`), which rewrites each key that uses the track's frame so the clip poses the same
at that key, with the tracks above it applied; a key's own frame is changed the same way
(`play::reframe_keys`), and a unit by rescaling (`play::reunit`).

Usability is decided by `CollisionWorld::fits` — the body box must be in the
map and touching no wall. There is no separate notion of "headroom": a low
ceiling *is* a slab the body overlaps. Unusable spawns are skipped with a
warning, and a map with none falls back to the largest room rather than
refusing to start — to somewhere in it a body fits, since a block may stand
on its middle.

The new-map template (`assets/default/blueprints/new.gmb`), which the editor
opens to and File → New loads, is the smallest map that plays: a point at the
origin, a 16×4×16 m room pinned to it, a neutral spawn on the room's
`bottom_plane_center` — so resizing the room takes the spawn with it — and a
light half a meter under its `top_plane_center`, each named. What a new map has to
*provide* is a room, a light, and a spawn point with headroom, which is what
the test at the bottom of [`save.rs`](src/editor/save.rs) checks, of this and
the demo scene alike. Don't pin coordinates there.

**File → Demo Maps → Demo Scene** (`range.gmb`, map editor only) is a free-for-all practice range:
every weapon pickup, stairs, blocks, pits, triggers, and a path with Path Walkers on it that goes up
ramps, over blocks and across holes. It was made in the editor and is edited there, not written by
`new_map_template`; `a_walker_finishes_the_demo_maps_path` runs a walker along its path, so keep a
path, a spawn and a Kill trigger in it. Both open untitled, so a save asks where.

**`arena.gmb`** (Foundry) is a free-for-all map for bots, opened with `--map`:
a 40 m hall open to the sky, a stepped platform in the middle ringed by a
pinwheel of 6 m walls, a wall across each side of the ring, a ledge up each
side wall, a corridor behind each end wall holding a rocket launcher, a kill pit
on each side, and eight spawns in alcoves and corner nooks out of the hall's
sight. Point-symmetric, with every weapon in pairs a half turn apart. Its
layout was tuned against the nav bake's statistics: the first version was
94% open floor with a mean exposure of 824 m², the perch and the rocket
launcher on one spot and spawns on stages. Stair treads are a meter deep: on a
narrower one the nav bake finds nowhere a body fits, and the flight is cut.
`every_arena_spawn_stands_clear_and_walks_everywhere` walks the nav graph from
each spawn to every other and onto the platform.

**`cloister.gmb`** (Cloister) is a second free-for-all map, of distinct kinds of place: an open
courtyard with a sunken basin holding the armor and a bridge high across it between two balconies,
a two-story hall at each end with a gallery looking down through crouch-high windows, a colonnade
down each side walled off but for three arches, a tunnel under the courtyard, and a passage behind
each hall that is the way round it. Half-turn symmetric, every piece placed with its turn. It was
tuned against bot rounds: the first version ran every route through the halls (31% of the time,
36% of the deaths) and its spawns on a through-route were the ones camped.
`every_cloister_spawn_stands_clear_and_walks_everywhere` walks it as the arena's test does.

**`waterworks.gmb`** (Waterworks) is a third free-for-all map, half again as big (2,250 m² of
floor against about 1,450) and not symmetric: an outdoor plaza round a water tower and the armor,
a sunken canal open to the sky that bends twice and is cut by sluices, a warehouse with a
mezzanine, a hedged garden, a pillared cistern under the plaza reached by a stairwell cut into
the plaza's floor, a market street walled into a slalom, a yard with a tower holding the sniper
rifle, and narrow tunnels and dog-legs between them. The plaza and the canal are footprint rooms.
Its eight spawns stand round a corner in nooks off quiet rooms, away from every pickup. It was
tuned against 4- and 8-bot rounds and `map_stats`: against Cloister on the same settings, a spawn
is hit within 4 s half as often (21% against 39%), 13% of first sightings are past 25 m (18%),
and bots spend 28% and 46% of a round in a fight rather than 57% and 71%, so there are quiet
stretches between them. **Every gap a body walks through is at least 1.5 m**: a meter-wide gap
between two hedges, a stair whose foot met a wall and a pillar in a doorway each held bots
wedged for the rest of the round, and nothing reported it but the round's kill count.
`every_waterworks_spawn_stands_clear_and_walks_everywhere` walks it.

**`showcase.gmb`** (Material Showcase) shows every role and material on walls: four arms off a hub
open to the sky, Red's built and a quarter-turn Mirror making Blue's, Yellow's and Green's, each
with a bay per palette role (the built-in ones and its own `team_plaster`) painted with that role,
and an unmirrored gallery off the hub with an alcove per material no role names. Both lists are
read when it is written, the materials from the default pack's folder, so run the generator again
after adding a role or a material. It opens untitled from **File → Demo Maps → Material
Showcase**, as the demo scene does (`ExampleMap`). `every_showcase_spawn_stands_clear_and_walks_everywhere` walks
it, Mirror copies included.

All but `range.gmb` are text and diff like it. Still, don't edit them by saving over them
from the editor — they are written by
`cargo run --bin new_map_template`
([`src/bin/new_map_template.rs`](src/bin/new_map_template.rs)), run from the
repo root, and that file is where their contents are reviewable.

In a mode without teams a body takes the spawn farthest from every
other living body — distances summed, each capped at 15 m and costing more
inside 8 m, a spawn with anybody within
`respawn::CROWDED` (2.5 m) all but last — counting each body stood up in the
same frame, so a round start shares the spawns out before doubling up; ties,
as with nobody else standing, are random. With teams, choice is uniform random among the spawns on the body's own side — a spawn's
`Side`, from a Mirror (see "Mirroring half a map") — falling back to spawns
nobody claimed, then to anybody's, so a map with no spawn for a team still
starts. Sides are chosen before headroom: a team whose own spawns are all
blocked goes to the largest room, not into the enemy base. Facing comes from the spawn point. Not dropping people on each other
in a team mode is still a gamemode question.

## Editor and game in one process

`AppMode` ([`src/common/app_mode.rs`](src/common/app_mode.rs)) is `Editor`,
`Prop`, `Animation`, `Character`, `Material`, `Weapon`, `Lang`, `Play`, `MainMenu`, `Onboarding`, `Joining` or `Starting`, iterable in that order, which is
the Mode menu's order, with a separator above Play and above the main menu (`AppMode::in_the_menu`
leaves out the last three). **`Starting`** ([`src/startup_screen.rs`](src/startup_screen.rs)) is the
*initial* state of a bare launch: a title picture, the "pikaia.space" wordmark centered over it, and
a progress window in the bottom right with no button. The wordmark's letters are PNGs in
`assets/default/images/wordmark/`, pre-rendered from Nabla in Chrome (Bevy's text does not paint
COLRv1 color fonts) and placed by the `LETTERS` table; each drops from above the window with
easeOutElastic over 0.5 s, 0.2 s after the one before, on a clock that moves at most a twentieth of
a second a frame. The screen is up while the warm-up cameras and the lens compile their pipelines, the picture loads and
the startup map's rooms and light settle, and then until ten frames in a row take under 0.1 s;
then the box reads Done!. It stays until the wordmark has landed and a second more, which `Action::SkipIntro`
(a left or right click, in the `Menu` context) skips once loading is done, and gives up waiting after 20 s. The warm-up cameras stay off behind a shut `WarmUpGate` until
the picture has been up two frames, since each pipeline compiled in a frame holds that frame back
from the window; every warm-up particle spawner is restarted once it opens, so a burst that died
behind it is drawn again. A picture that will not load counts as up, so it cannot hold the gate. It then goes to `AfterStartup`, the main menu or onboarding, and the main menu's first
picture is the startup screen's (`BackgroundSet::Startup`), so the one leads into the other. **`Joining`** ([`src/common/joining.rs`](src/common/joining.rs),
[`src/joining_screen.rs`](src/joining_screen.rs)) is where a client is from the moment its role
becomes a client until the server's files are fetched and built: `follow_the_server` records the
server's mode in `ServerMode` instead of switching while it lasts, and `finish_joining` goes there
once the server's pack is mounted, every prop and material its manifest lists is baked (a frame
each), the server's map is in and the room and sun bakes have settled. Its screen is a small egui
window over a picture from `images/backgrounds/loading/` (the title screen's while that holds
none; never the last one shown): "Joining {server}", a progress bar — comparing to 5%,
downloading by bytes to 80%, building by weighted steps to 100% (`joining::progress`) — a line
naming the phase and file, and Disconnect, which leaves as the pause menu's does and drops
everything held for the server. **`Onboarding`** ([`src/onboarding.rs`](src/onboarding.rs)) is never in the
menu: it is where startup goes (`AfterStartup`, inserted by `OnboardingPlugin` with `Starting`) when the saved player name is
blank, or the home auth service (`auth.toml`, `--auth`, `--offline`; [documentation/auth.md](documentation/auth.md)) is active with no account
there, and the command line names nothing to open or play (`EditorParams::chooses_where_to_start`:
any mode flag (`--editor` among them), `--map`, `--serve`, `--connect`, `--server-config`, `--server-profile`, `--spectate`, `--rounds` or
`--class`; not `--lang`, `--game`, `--profile`, `--auth` or `--offline`). Without an account it signs in through the browser, or
**Continue Without an Account** goes on to the name. Otherwise it asks for a name and a field of
view (45°–110°, default 80°), and Continue writes those two fields to `PlayerSettings`, leaving the rest as the Settings window left them, requests File → Demo
Maps → Demo Scene and enters the main menu. A bare launch by a named player starts up into the main menu.
Any start flag skips onboarding and the main menu, unnamed player or not, and starts in the map
editor, where the flags take it on from. `--editor` opens the map editor and nothing else.

**The main menu** ([`src/main_menu.rs`](src/main_menu.rs)) is Bevy UI plates
(`game::menu`) on the egui context camera, the one camera live outside the
viewport modes, over a picture chosen at random each time it goes up from every
pack's `images/backgrounds/title/` (PNG or JPEG, its extension lower case; a higher pack's file replacing a
lower one's at the same path), sized to cover the window at its own aspect and
resized with it ([`src/title_background.rs`](src/title_background.rs)): Browse Servers, the server browser
([`src/server_browser.rs`](src/server_browser.rs), an egui window opening centered: a table of
the servers LAN discovery found, sorted by name until a header is clicked, the header pinned
above the scroll, "Querying..." while empty, a search bar whose space-separated terms must each
appear in the name, MOTD, map or mode, and filters in sections that wrap with the window's width:
Game (mode, map name alone), Players (has a person, not full, bots) and Other (max ping), each
drawn at the size of the largest as measured the frame before; a
double-click or Join connects. The controls are an `egui::Panel` laid out before the table, which
takes what height is left: a table sized by a guess at the controls' height grew the window every
frame, which `the_window_keeps_its_height` catches); and Direct Join, the connect dialog's join half. A **Loadouts** plate at the
bottom left opens the loadout screen (see "Loadouts"). A dock of small icon
plates in the bottom right, on a dark plate of its own so their edges show,
holds two clusters, each a `PlateRow`: Settings
(the gear), which in this mode draws the Settings window's contents
full-screen over Accept (Back while nothing changed), Revert and Apply,
`Escape` asking about changes as Close does, joined to Tools (the hammer),
the map editor; and apart from them, in red, Quit (the power symbol), a
question of its own in Bevy UI that `Escape` or Back dismisses. Its icons are pack SVGs rasterized as
the kill feed's are (`kill_icon::rasterize`).
egui draws over Bevy UI but does not stop Bevy's picking, so while a dialog,
the page or the question is up a `Blocker` node covers the menu and takes the
pointer. It is not offered while networked, so joining from it lands in the
map editor with everybody else, and a file action queued before joining (the
demo scene onboarding asks for) is dropped there, since a client's map is the
server's.

**`F5` swaps between the map editor and Play, and nothing
else** — the only way back to the editor, as `Escape` belongs to the pause
menu. From the prop editor it is answered with a line in the log rather than
starting a round: the key's whole meaning is that it toggles between *two*
modes, and one that went one way from a third would have no way back to where
it came from. From Play it goes back to the mode the round was entered from
(`CameFrom`, written by `remember_where_play_came_from` on each transition into Play), as the
pause menu does: never to a mode chosen by which binary is running, so a round started from
`grackle`'s map editor ends in the map editor, not on its main menu. A host goes to the map
editor instead when that mode is not offered networked (`CameFrom::after_a_round`). No reload,
no second process — that is the between-round editing feature, so keep it that way.

**The prop editor has no shortcut, deliberately.** Every mode is reachable
from the menu bar's **Mode** pulldown, which both authoring modes show and
neither owns — `mode_menu` lives beside the enum, because what the variants
are called and which can be reached from where is one thing, and splitting it
is how a fourth mode ends up offered from one menu bar and not the other. A
third mode key would be something to remember in exchange for saving a click
on something nobody does mid-fight. `--prop` opens it at startup, which is the
only way to reach it from a script.

**No system reads a key; every system reads an action.**
[`src/common/keybind/`](src/common/keybind/mod.rs) is three layers: a
`Keymap` (`assets/user/shortcuts.toml`, defaults in `keymap.rs`) says which
`Chord`s — a `KeyCode` or a `MouseButton` with Ctrl/Super, Shift and Alt —
fire which `Action`; `resolve_actions` reads Bevy's `ButtonInput`s in
`PreUpdate` (`ResolveActions`, after `InputSystems`) into the `Actions`
resource, pressed, just pressed and just released per action; systems read
`Actions`. That is before `RunFixedMainLoop`, so `gather_input` sees a press in
the frame it arrived and the indirection costs no latency. egui only *draws*
bindings: a menu's hint comes from `keybind::hint`, out of a copy of the keymap
the Settings plugin puts in egui's memory. A new key is an `Action` variant (the
`actions!` table: its file name, its `Context`, whether it is exact), a default
in `keymap.rs` and a `keybind.action.*` string — the tests fail on a missing
one — and any plugin reading `Actions` calls `keybind::ensure`, since plugins
stand alone in tests. A test that runs a system directly calls
`keybind::resolve_now` first.

- **Keys are positions** (`KeyCode`), so WASD stays put on any layout; `Ctrl+Z`
  is positional too.
- **Editor commands are exact, game actions are loose.** `Ctrl+Shift+S` is not
  `Ctrl+S`, but `R` reloads while crouched on Ctrl. Where two loose actions
  match one press, the one whose chord the other extends is dropped, so a
  `Shift+G` binding does not also taunt.
- **Clashes are by `Context`** (everywhere, editors, map, prop,
  animation, play): `F` in Play and `F` in the prop editor are never live at
  once, so they do not clash. The Keybinds page marks a clash in red.
- **Escape and Enter are fixed** (`Action::FIXED`: pause, cancel, confirm):
  read from the table like any action, never rebindable, never saved, so the
  key that gives the mouse back is always the same key.
- **Nothing on a key fires while egui wants the keyboard**, mouse buttons
  and bare modifiers (Shift-click) still do — `Ctrl+Z` in a text field means undo the text. Read from the
  previous frame's `EguiWantsInput`, since egui drops a text field's focus on
  the frame the Escape arrives. **Nothing fires while the Settings
  window is open** (`Quiet`), so a key being bound does nothing else.
  `Action::THROUGH_QUIET` (the screenshot and the console) is the exception: it
  fires over the window, and over a text field when its chord is a function key
  (the console from any key), but never while a binding is waited for.
- The editor's pointer gestures (`CurrentMouseInput`: click, drag, orbit,
  pan) still read the mouse buttons; the mouse wheel is read where it is used.

[`src/common/shortcuts.rs`](src/common/shortcuts.rs) turns the document
actions into the `EditorChords` every authoring mode answers: save, save as,
new, undo, redo.

**The Settings window** ([`src/common/settings/`](src/common/settings/mod.rs),
ported from redwing) is **Edit → Settings…** in every authoring mode, or
`Ctrl+,` — for a client too, whose other Edit entries are grayed out. A
floating window, not a dock tab, because every mode opens it; in the main
menu its contents fill the screen over Accept (apply and go back; Back while nothing changed), Revert
and Apply instead (`show_as_page`), and Apply and Close belong to the
window, not the contents. It
edits a draft — nothing is saved or in force until Apply, and Close with
changes asks. `Escape` is Close (or answers the question by keeping the
window), unless a binding is waiting for a key or a text field has the
keyboard; `capture_binding` reads it from the keymap, since every action is quiet. Pages: **General** (the language, in
`assets/user/settings.toml`; `--lang` overrides it for one run; and the
player's name, auto-reload and field of view, which are `PlayerSettings`, and under
**Accessibility**: a crouch toggle, each press of crouch ducking or standing (`CrouchToggled`,
reset for each new body); a sighting toggle, on by default, which off holds the sights up only
while a scope's button is held (`PlayerInput::hold_sights`, in the input so a replayed tick reads
it as the server did); and reduce particles, which leaves only the side flames on the HUD while
on fire and starts no afterburn flames on the body we view, ours or a watched one),
**Graphics** (the debris decal caps, also `PlayerSettings`),
**Sound** (master, effects and music volume and mute music on LAN, also
`PlayerSettings`),
**Keybinds** (`keybind/sheet.rs`: click a binding, press a key, mouse button
or chord; a modifier let go alone is bound alone; a mouse button is bound
only when pressed on the prompt, and a press elsewhere stops the wait; Escape
stops it too; keys are captured from Bevy's input, not egui's) and **Developer** (the mouse wheel's and trackpad's scroll speeds in the editors, the log level
and how many days of logs to keep, in `settings.toml`, the level taking effect at the next launch
with a note in yellow saying so; how many days to keep downloads, and Delete All Downloads, which
acts at once; and every pack's `icons/*.svg` in a grid with its name). In Play it is opened from the pause
menu (`OpenSettings`), and `MouseHeld::settings` keeps the cursor free while it
is up. Starting a round closes it, dropping an unapplied draft, since a window
carried into Play with the cursor grabbed could not be closed and would keep
every action quiet.

**Every authoring mode has the same File menu**
([`src/common/file_menu.rs`](src/common/file_menu.rs)): New, Open, Save, Save As…, then
**Library…**, then a **Recent** submenu and a **Demo** submenu named for what the mode edits (Demo Maps, Demo Props,
…), then Quit. Each mode answers every `FileAction`. The one exception is the character editor, which edits no file yet, so its File menu holds only Quit. **Recent** lists, per `DocumentKind`, the
files that mode last saved, newest first, ten at most, in `assets/user/recent.toml`
([`src/common/recent_files.rs`](src/common/recent_files.rs)) — a file joins when it is saved,
never when it is opened, and a file that is gone is left out of the submenu. Its own file
because the Settings window writes `settings.toml` from a draft. The animation editor's list is
the props it saved, and opening one switches it to that prop's clips. Opening a recent file or a
demo over unsaved changes asks first (`DiscardQuestion`; the lang editor asks its own question). **Demo** opens a shipped
file untitled, so a save asks where (`DocumentKind::demos`): the demo scene and the material
showcase for maps, the rocket launcher, health pack and top hat for props, nothing yet for the
rest, whose submenu is grayed out.

**The Library** ([`src/common/library.rs`](src/common/library.rs)) is every file of the mode's
kind in every pack (`assets/*/{folder}`, read again each time it opens) as a grid of previews in
an `egui::Modal`, for maps, props, weapons and materials (`DocumentKind::has_library`; grayed out
in the animation and lang editors, which list their files beside what they edit). A click opens
the file as `FileAction::OpenPath`, which Recent sends too. It is drawn by a system of each mode's
own (`show_map_library`, `show_prop_library`, …), so the mode's panel system, often at Bevy's
parameter limit, only opens it and takes what was chosen (`Library::take`). Each passes its
kind's preview: props their thumbnails, weapons their models', materials their color maps, maps
the postcard of their first spectator camera in carousel order, else `top.png`
(`postcard_bake::preview_file`, on a 3:2 tile), and a file with none is drawn as the white
"[No preview]" tile. The tile is
[`preview_grid`](src/common/preview_grid.rs)'s, which the pickers draw too. Its **New…** button is
the `NewDialog`, also asked by the weapon and lang editors' own New buttons and the weapon
editor's File → New: a name, a pack (User, Default, the other folders under `assets/`, then New…
naming a new pack), an archetype for a prop and a game mode for a map. A name taken in the chosen
pack, or a pack name taken, is refused as it is typed. It answers `FileAction::Create`, which
writes the file at once (a weapon joins the draft) and opens it. **Every folder under `assets/`
is a pack**: `default_packs()` reads them, the default pack first, the user pack last and the
rest by name between.

**A listing's rows are [`list_row`](src/common/list_row.rs)s** — the animation editor's clips and
taunts, the weapon editor's weapons, the lang editor's files: as wide as the list, picked by a
click, with Rename, Duplicate and Delete… on the right-click menu. Rename turns the row into a
field (`begin_rename`): Enter or leaving it commits, Escape puts it back, and a name the caller's
check refuses keeps the field up on Enter. Delete asks first (`confirm_delete`). **A deleted file
goes to `cache/trash/{kind}/`** ([`src/common/trash.rs`](src/common/trash.rs)), named by when it
went, and is emptied at startup once it has been there 30 days: a lang file at once, a weapon or
a body clip when the deletion is saved. A prop's clips and the taunts are entries in a file, so
deleting one is an undo step only.

**Every authoring mode has the same Edit menu**, just right of File:
[`src/common/edit_menu.rs`](src/common/edit_menu.rs), with Undo, Redo and
*Revert to Saved*, then **Settings…**. Each mode passes an `EditAvailability` and each entry is
grayed out on its own when it cannot be done — nothing to undo, nothing to
redo, no file to go back to, or (where a mode can tell) nothing changed since
it was saved. Each mode answers the request with the same handler its chords
go through, so a chord and its menu entry are one action. **Revert is one undo
step in the prop and animation editors** (`PropEditor::revert_to`,
`BodyClips::reload`), because their history lives only in memory, so a revert
clicked by mistake is a `Ctrl+Z` away. **In the map editor it is not undoable**:
the blueprint carries its own history, so reverting reloads that too — what
was undoable at the last save still is, and edits made since are gone.

**A save with nowhere to save to is a save-as**, in both editors and from both
the menu and the chord. That is one function each (`ask_where_to_save`), shared
by *Save As* and by a *Save* on a document that has never been written, because
it is the same question either way.

The map editor's shortcuts are their own system rather than more parameters on
`EditorPanels::ui`, which is at Bevy's limit; they hand the request over in
`CurrentFilePath::requested_op` so a keyboard save and a menu save are answered
by the same code.

`AppMode::selectable_from` is the whole rule, out of the egui closure so it can
be tested: you are never offered the mode you are in — `NextState::set` runs
the transition even for the same state, and `OnEnter(Play)` tears the match
down — and **starting *or* ending a round needs authority**, which is why the
clause names `Play` on either side rather than asking whether it is a change.
Swapping between the two authoring modes is local and needs nothing — but
**while networked, host or client, only the map editor and Play are offered**,
for now, and `back_to_the_map_editor_when_networked` takes anybody already in
another mode back to the map editor.

Ask **`AppMode::is_authoring()`** rather than matching `Editor` wherever the
question is really "is the match running" — same rule as `NetRole::is_authority`.
A fourth authoring mode then joins by answering `true` rather than by being
found again in every match that forgot about it.

Across the wire `Prop` does not exist: `MatchMode` states whether the match is
*being played*, and modeling is one of the ways of not playing. That is lossy
on purpose — a client modeling a weapon is put back in the map editor with
everybody else when the server ends the round, which is the same authority
rule rather than an exception to it.

**On a client the server owns the mode**, and F5 does nothing.
[`src/common/match_state.rs`](src/common/match_state.rs) sends a `MatchMode`
whenever the server's `AppMode` changes and again to each client as it
connects, and the client follows. Everyone drops into the editor between rounds
together and drops back into the round together, which only works if one
process owns the transition. Two details there are load-bearing: the message
states what the mode *is* rather than that it changed, so a client joining
mid-round is told where things stand and a dropped message is corrected by the
next one instead of leaving somebody inverted; and a restatement of the mode
the client is already heading to is ignored, because `NextState::set` runs the transition even
for the same state and `OnEnter(Play)` tears the match down and rebuilds it. "Heading to" is
the pending `NextState`, not the state in force: Play, the editor and Play again in one client
frame restart the round rather than leaving the client in the editor (`match_state::follow`).
A client forgets the server's phase and countdown when the server's last word is that it is not
playing (`match_phase::hear_the_server`), not on leaving Play, so a statement of the new match
heard in that frame survives. The countdown goes out when its shown whole second changes, once a
second otherwise, and to a client as it joins, not every tick.
`toggle_mode` answers a client's F5 with a line in the log rather than
swallowing it — a key that silently does nothing reads as a bug.

**`Escape` opens the pause menu**, unless an overlay takes it first: a
system in `TakeEscape` sets `EscapeTaken`. The team picker does, when the
player opened it (`TeamPicker::closable`; one that bars the way in cannot
close, so the menu opens over it)
([`src/game/pause_menu.rs`](src/game/pause_menu.rs)), and releasing the mouse
is the point of it — a grabbed cursor is not something a player can get out of
by clicking elsewhere, so a window with no way to hand the pointer back is a
window you have to kill the process to leave. Plain Bevy UI, not `egui`: the
panels are egui because they are editor tools, and this is part of the game, so
it has to exist in a build with no editor and on a browser tab where the egui
layer is one more thing to have gone wrong. It offers **Resume**, **Settings**
(closes the menu and opens the Settings window), **Change Teams** ("Join or Spectate" in a mode without teams to somebody not yet playing; closes the menu and brings up the team picker, as `.` does) and **Return to {mode}** — on the
authority, back to the mode the round was entered from (`CameFrom::after_a_round`, as F5),
ending the round for everybody, who stay connected — or, on a
client, **Disconnect**, which also leaves Play in the same frame for the mode it was in when
it joined (`JoinedFrom`, recorded by `remember_where_a_client_joined_from` in the frame its role
becomes a client, before it is moved to the map editor): the main menu for somebody who joined
from it. A client that stops being one drops every entity the server sent (lightyear's `Remote`)
and, mid-round, goes back to that same mode (`leave_a_round_without_a_server`). Its buttons are `PlateButton`s
([`src/game/plate_button.rs`](src/game/plate_button.rs)): a `Plate` that is
lighter while hovered and darker while held, and triggers `ButtonActivated` on
release; reuse it for any in-game button. A plate's child marked
`FollowsTheLean` is moved sideways to keep its distance from the slanted sides. Plates that are
children of a `PlateRow` (`plate_row`) are one group: each pulled left over
the one before by the slant and both strokes (`join_the_rows`, after layout,
since the slant depends on the row's height), so their slanted sides meet,
with square corners where they do. Rows only: stacked plates' slanted sides
would not line up at one width.

Four things there are easy to get wrong and none of them errors:

- **`gather_input` is gated on `not_paused`, but `gather_aim` is not.** A
  `MessageReader` has its own cursor, so a frame the system does not run is a
  frame of mouse motion still waiting to be read — gate it and closing the menu
  applies every scrap of motion made while it was up, in one frame. It drains
  first and answers the pause question itself.
- **Opening the menu calls `release_controls`, not `InputLatch::default`.** A
  key held as the menu goes up would stay held with `gather_input` not running
  to correct it, so the body walks into a wall for as long as the menu is open.
  But `yaw` and `pitch` are not keys being held — they are where the player
  *put* the view — and clearing them too spins you round to face north the
  moment you open the menu. `PlayerInput::release_controls` is the one place
  that distinction is written down, deliberately listing the fields rather than
  spreading `..default()` around, so a new field gets classified on purpose.
- **The cursor is only touched while in Play**, by `grab_the_cursor` alone:
  grabbed while we have a body (`LocalPlayer`) and no menu holds the mouse,
  free otherwise, so a spectator or somebody waiting to come back always has
  it. Change detection counts a resource's insertion as a change, so a
  `resource_changed` system that sets the cursor unconditionally grabs it
  inside the editor on the first frame of the process.
- **Focus is part of the grab.** The OS drops a grab when the window loses
  focus, so `pause_on_blur` opens the menu then (unless something already
  holds the mouse), and `grab_the_cursor` writes the grab again on regaining
  focus, since it otherwise writes only when what it wants changes.

The **HUD camera** carries `IsDefaultUiCamera`: the window has eight cameras
in it and Bevy UI otherwise picks one by ambiguity rules rather than by being
told. It is a UI-only `Camera2d`, a child of the play camera, ordered above the
viewmodel's — on the play camera the arms painted over the HUD, and the
viewmodel camera is off in third person. It is `Hdr` like the cameras under it
and `Tonemapping::None`, since it draws no scene to grade.

The HUD's readouts sit in a **safe zone**
([`src/game/hud.rs`](src/game/hud.rs)): a 4:3 box the height of the window,
centered, so on an ultrawide the numbers stay near the crosshair. `F9`
outlines it. Its width is in viewport heights, not `aspect_ratio`, which
shrank it to the top of a portrait window. The **window safe zone**
(`WindowSafeZone`, 20 px in from every edge, outlined in blue by the same
key) is for what belongs at the screen's edges: the damage direction
indicator ([`src/game/damage_direction.rs`](src/game/damage_direction.rs)),
a trapezoid just inside it pointing at the damage's source — the `from` a
`Damage` carries: a muzzle, a blast, your own rocket — kept as a fixed point
in the world so it tracks as you turn, one per source, wider with damage up
to 200.
Inside it too is the **name tag** ([`src/game/name_tag.rs`](src/game/name_tag.rs)):
whoever the crosshair is on, bots included, named on a leaning panel in their
color as wide as the name, centered under their feet on screen or over their
head when there is no room below. While `F8` is on, every bot's tag is up, its
goal on a second line — spectating too, which is why the HUD goes up with the
round rather than with a body: without one its crosshair and readouts hide. Each stays up half a second after the
crosshair leaves, so several can be up at once. While the kill cam replays, our killer has none: the
kill cam's banner names them there.

The **kill feed** ([`src/game/kill_feed.rs`](src/game/kill_feed.rs)) is up to five recent deaths
at the top right of the window safe zone, in the order they happened, oldest at the top. A line is up
for ten seconds, or twenty if it names us; the latest two naming us are kept, and the other
slots go to the latest of the rest, so ours are bumped less. It is built from the `Died` every
machine gets, so spectators and every mode see it. "Killer [icon] victim" or "killer + assist [icon] victim" is
painted in the killer's color; "assist finished off [icon] victim" (killed by themself or the map, with help),
"[icon] victim died" and, from the explode key (`How::Exploded`), "[icon] victim exploded" are cream. Those three
are arrays of wordings in the lang file, and any line's key may be: `Died::rand`, a `u8` the authority draws, picks
one as `rand % len`, so every machine on one language reads the same line. The icon is what killed ([`src/game/kill_icon.rs`](src/game/kill_icon.rs)): a
weapon's `icon` in `weapons/{key}.toml`, a white SVG under `icons/` rasterized at runtime, else the flame for
afterburn, the explosion for splash, `kill_headshot` for a headshot and the skull for the map, a suicide or a weapon with none. Each line is a **`Plate`** ([`src/game/plate.rs`](src/game/plate.rs)):
a node with `PlateText` children, given its leaning panel after layout, repainted when its size
or `swatch` changes, its text black or white by `Swatch::text`. Its lines and panel stay hidden
until the panel is laid out; the plate's own `Visibility` is its owner's, which is how a name tag
hides one that is off screen. Name tags and the watched and killer banners are plates too. After
layout, `PlateSystems::Fit` scales and places panels to fit the window, then
`PlateSystems::Paint` paints plates at the size and scale they ended up with. A **`PlateBar`**
([`src/game/plate_bar.rs`](src/game/plate_bar.rs)) is a plate's panel as a bar: its swatch over
`t` of its width (or height, `BottomToTop`) from the end its `BarDirection` fills from, and the swatch at a fifth of its
chroma over the rest, the colored panel drawn whole inside a node that clips it, so `t` moves only
the clip. Below its `attention_below`, a `#FF3333` glow pulses under it: the outline stroked 5 px
past the edge at 20% opacity and 1 Hz at the threshold, to 30 px, 40% and 3 Hz at empty, on real
time. The panel behind the health number is one, always in `Swatch::blood` (the kill cam's red)
whatever the team, `t` the viewed body's health over its class's, glowing below 0.2; the armor
panel is another, in the HUD's color, `t` the armor over its cap (`fill_the_bars`). The HUD
portrait's medallion is `Swatch::backdrop`: the same hue, grayer and lighter (darker for yellow and
neutral, which white barely contrasts with), a fixed OKLab distance from the base, so every team's
and player's pair looks as far apart.

**The chat** ([`src/game/chat.rs`](src/game/chat.rs), [`src/game/chat_window.rs`](src/game/chat_window.rs))
is egui, on **`Y`**. The authority decides every line: a client sends a `SayChat` (text and an
`Audience`, only `All` for now) on `ControlChannel`, and the server writes a `ChatEntry` — `Said`,
carrying the speaker's name, team and color as they stood, `Voice` (a `VoiceCommand` sent as a `SayVoice`, drawn as `Said` with its summary as the text), or `Round` (`RoundEvent`: the start,
`TimeLeft { seconds }` at 5 and 1 minutes, `FragsLeft { frags }` at 2 and 1, each once per
match; `Streak` at 3, 5, 10 and 15 kills in one life, `Standing::streak`; `MultiKill` for a
second kill in one life within `MULTI_KILL_SECONDS` (10 s) and again for each kill past it, from
`Standing::kill_times`, which only the authority keeps; `Won` as the post-game starts, naming
the banner's winners; `NextRoundIn { seconds }` as the time between rounds starts; drawn in yellow) — and relays it. From each speaker it takes a typed line at most once a second and a voice line three times a second, and at most ten of the two together in any five seconds (`LastSaid`); a line refused for that is answered with a `TooFast` sent to its speaker alone, which floats and fades with the latest lines but is left out of the open window's log. Every machine keeps the
entries in `ChatLog`, which a `ChatEntry::Clear` the server sends at each pre-game empties: in
line with the chat, since the phase comes on another channel.
`Audience` and `ChatEntry` are matched with no catch-all arm, so a new variant (team chat, a
whisper, another announcement) is a compile error wherever it needs an answer. The window goes
left of the HUD's safe zone where that strip is at least 320 px wide, else above the HUD's
readouts (`chat_zone`). Closed, the latest lines float there and fade; open, it is the round's log
above a text field, and it holds the mouse (`MouseHeld::chat`). `Y` closes it while the field does
not have the keyboard; `Escape`, `Enter` (which sends), a click outside it or the window losing
focus close it from anywhere (a blur also opens the pause menu), and a closing click holds the mouse until it is let go, so it does
not fire.

**The voice menu** ([`src/game/voice_menu.rs`](src/game/voice_menu.rs)) is egui, on **`Z`**: the
nine `VoiceCommand`s (Help!, Thanks!, Go!, Cheer, Jeer, Nice shot!, Push now!, Fall back!, Okay.)
under the weapon buckets' keys `1`–`9`, in a box as wide as `chat_zone` with its bottom just above it.
A choice sends a `SayVoice`, which the authority writes as `ChatEntry::Voice` under the chat's
limits, with a `rand` it draws that picks the wording as `Died::rand` does
(`VoiceCommand::said`; the menu lists the first); there are no recordings yet. `0` (`Action::PlayDismiss`), `Q` and `Z` put it down; the chat key
puts it down and opens the chat, and `G` puts it down and opens the taunt menu. It holds no
mouse, so it reads Play's keys and never the Menu context's choices; while up it owns the digits and `Q` (`VoiceMenu::holds_the_keys`, read by
`choose_weapons` and the taunt menu), and it is read first in the input chain.

**The viewmodel's arms are solved, not authored.** `place_the_viewmodel_arms`
calls the same `grip_with` that puts a body's hands on a weapon, so a grip
tuned in the prop editor is the grip first person uses and there is no second
set of numbers to drift. What differs is the frame: a body's arms are solved
where the body is, and these in **eye space** — the rig stood so its own eye is
at the camera — from the **rest pose**, never the animated one, because the
arms are welded to a view that neither bobs nor crouches. The eye is taken off
the **rig** rather than the movement hull, whose 1.8 m is the same for every
class and would hang a Scout's arms from a Heavy's shoulders.

A rig whose trigger hand cannot reach the weapon from its eye (the raptor's
eye is half a meter above its shoulders) is stood **by its carry** instead,
set back from the weapon by the hold's carry, so its hands are where a match's
hold puts them (`stand_and_grip`).
**An arm a clip poses is solved from the body a match's hold would put behind
the framed weapon** (`held_root`), and drawn from there, against the frames a
body's clips read: `Weapon` is the weapon before any clip moves it, `Carry`
that body's carry (`carry_in_view`). A key on the weapon then lands on the same
spot of it in both views; from the eye it is often out of the arm's reach.

Three consequences: only **forearms and hands** are drawn, since an upper arm
runs back to a shoulder beside the camera and at a 5 mm near plane reads as a
slab of shoulder in the corner; **an arm that did not reach is not drawn**,
because `grip_with` leaves an unsolved hand where it was and in front of an eye
that is a forearm lying across the screen; and the meshes and material are the
**body's own**, from `BodyMeshCache` and `BodyMaterials`, so a first-person
forearm is that forearm seen closer up, in your team's color, alight when you
are.

A prop's `ViewmodelSpec` is **not** its carry: a carry is anatomical, in arm
lengths, putting the weapon where a body really holds it — well below the eye —
while a viewmodel is a framing decision. Reusing the carry drew the weapon
perfectly, off the bottom of the screen.

It is stated **across the frustum rather than in meters sideways**: a weapon
pinned at a fixed offset in view space drifts toward the middle of the screen
as the field of view widens or the window gets wider, and a weapon that drifts
inwards eventually shows the cut end it is meant to be hanging off the edge of.
As a fraction of the frustum at its own depth it stays where it was put
whatever shape the window is, which is why `place_the_viewmodel` runs every
frame and reads the camera's aspect rather than placing it once. Depth stays in
meters, because that is the one part of the framing that is about size.

**Shots are drawn from the barrel in first person, and fired from the eye
always.** A prop may mark a `[muzzle]` (the Fit workspace's Hold panel, and
a handle there); `ApparentMuzzle` is where that point is drawn — the
viewmodel's muzzle, as kicked by whatever clip is playing on it, carried
across to the play camera's field of view, at the same pixel and depth — and is `None` in third person or with no muzzle.
Only the shooter's own machine uses it, and only to draw: an own projectile
gets a `FromTheMuzzle` offset that eases onto its real path over half a
second's flight — measured in distance, and cut short by the first wall or
body in its way, so a rocket fired at a near wall is on its path when it goes
off — and an own tracer simply starts there, since it is gone
before an ease would show. Knowing whose shot is whose is why
`Effect::Tracer` carries a `PlayerId`. The offset composes onto
`interpolate_bodies` in the same frame the shot appears; a frame later and it
is drawn once at the eye.

**Every camera carries a zero-sized marker and every query filters on one** —
`Multicam` for the four editor viewports, `PlayerCamera` for the view,
`ViewmodelCamera` for the one drawn over it, `HudCamera` for the UI over both. A query that asks for `&Camera`
alone gets whichever ones happen to match, and the failure is not a compile
error: it is `place_camera` moving two cameras, or damage numbers projected
through the wrong one. The viewmodel camera is a **child** of the play camera,
so the two can never disagree about where you are looking and
`despawn_the_view` takes it down without knowing it exists.

**Only the bottom camera on a window clears.** Cameras on one window with
matching settings share a main texture, and a clear wipes all of it, not
just the camera's viewport — so the four editor viewports clear only on the
lowest-order one, the same way the viewmodel and HUD cameras already set
`ClearColorConfig::None`. Let each clear and every view but the top one is
blank, with no error.

Every key named in this file is a default binding; Settings → Keybinds
rebinds it. Debug views and cheats (`Action::is_debug`) are listed in a
section of their own there, but clash by their context like any action.

Five more keys while playing: **`.`** brings the team picker back and **`,`** the class picker (see "Teams"), **`F`** swaps between first and third person
(`ViewPreference` in [`src/game/player.rs`](src/game/player.rs), which a
condition can override: one choice for our own body, first person by default, and one for a
watched body, third person by default, so a dead player watching from behind a body can tell
they are not playing; `F` changes our own body's while we have one, the watched body's while spectating one, and nothing while no body is on screen (the death cam, a spectator camera); `ViewMode` is what is drawn, and the camera swings
between the two over `CAMERA_PULL_SECONDS` rather than cutting — your own body and
its hitboxes are hidden from inside your own head, nobody else's are),
**`F4`** toggles the hitbox gizmos, the debug laser aimed at them and each shot's line, and
**`F6`** toggles the bone gizmos, the pickups' trigger volumes, the flame's and airblast's cones and each blast's damage sphere
(green, dim while one restocks), **`F7`** shows the nav overlay picked in
the Bakes panel, and **`F8`** draws each bot's route over the floor, its view
and what it senses, in its color, and puts its name tag up with its goal. All four are off by default: they are debug
views, and now that bodies have geometry none is what a player sees. `F3`
is the perf overlay in both modes. **Histogram**, unbound by default, toggles an egui window of the view's luminance, red, green and blue, 256 bins each, every column's bars drawn tallest first ([`src/game/histogram.rs`](src/game/histogram.rs)): counted on the GPU from the play camera, else the free view, after tonemapping and before a camera filter's pass (`FilterPass`), and read back with Bevy's `Readback` only while the window is open.

Weapons are drawn by **bucket** on **`1`–`9`** and the **wheel** (see
"Choosing a weapon" below), the left mouse button fires the weapon's
primary and the right its secondary — held, for anything automatic — and
**`R`** reloads. Holding **`Tab`** swaps the HUD for a scoreboard
ranked by points (`tab_board`, recomputed from the key every frame so it
cannot stick). **Humiliate**, unbound by default, toggles humiliation, a debug key until there are
rounds to lose: hands up, no weapon, no firing, third person. **`G`** opens
the taunt menu ([`src/game/taunt_menu.rs`](src/game/taunt_menu.rs)) and `G`
again plays its first: the held weapon's own taunt, else the first in
`assets/default/taunts.toml` (a wave, which ends by itself). **`Q`**
(`Action::PlayCancel`, "Cancel") puts the menu down, which says so on its plate — the one
exception to the UI stating what is, since the menu holds the digits. `G` or `Q` during a taunt
ends it only if it loops (no `length`); one that plays once plays out (`Taunts::may_stop`, which
the authority checks on `TauntRequest::Stop`). It works while humiliated, as in TF2. **A weapon's taunt is
named by its prop** (`taunt`, a key in `taunts.toml`, picked in the Fit
workspace's Hold panel): the prop refers to it and the taunt and its clip stay
in `taunts.toml` and `animations/`. A taunt some weapon names is offered only
while that weapon is held, and the authority refuses it otherwise
(`WeaponTaunts`, built on every machine from the catalog and the props by
`learn_weapon_taunts`). The pistol's is `twirl`: spun on the trigger finger,
caught, and raised barrel-up before the mouth to be blown across, written by
[`pistol_twirl`](src/common/skeleton/pistol_twirl.rs) through `bake_body_clips`;
its tests play the shipped clip through the game's hold and grip on every
humanoid build. With `weapon = "shown"` its clip moves the
weapon with a `Weapon` track (its place, and its turn in the track's `turn` lane) and
`PropBone` tracks and the grip
follows, so it should claim `weapon` and leave the arms that hold it unclaimed.
**Nobody switches weapons while taunting** (`Condition::may_switch_weapons`):
`select_weapons` drops the request, the selector stays shut, and a weapon
picked up mid-taunt is carried but not drawn. **`O`** is
suicide and **`P`** the same death blown apart through the torso (`BlownApart::Torso`) by a rocket-sized blast there, which hurts whoever is near, **`T`** puts your spray on the surface you look at within 2 m, or moves it there (see "Decals"), 1000 damage credited to yourself, a debug key for the death cam; **Ignite self**, unbound by default, sets you alight with the flamethrower's afterburn, credited to yourself; **Headshot self**, unbound by default, kills you headless as a headshot does (`Action::Behead`); nobody
crouches while taunting; each taunt states what it claims, whether it
shows the weapon, how far you can move, and how far your body (never the
camera) can turn, and optionally a `view`: degrees left of the body's facing
the third-person camera swings to as it starts and back from as it ends
([`src/game/taunt_view.rs`](src/game/taunt_view.rs)), an offset on the camera
alone; while it plays the mouse turns that offset and not the aim, so the body
faces where it started when the taunt frees it — all of it edited in the animation editor's **Taunts**
section (`write_taunts` edits the file in place, so its comments survive).
`length = "clip"` lasts as long as the clip (until `G` again if the clip is
in no pack); it is resolved to a number where the table is loaded, so a client
is sent the authority's number. Saving writes what changed and what the target
pack already holds, never an unchanged taunt or clip another pack supplies. What each slot
holds is a property of the class, which is read off disk; see "What a weapon is" below.

## Modeling a prop

A **prop** is geometry with a life of its own — a weapon first of all — and it
is deliberately *not* map content: it lives in a pack beside `weapons/`,
is named rather than embedded, and one model serves a weapon a class carries,
a prop a mapper places, and whatever comes next. `src/prop/` is the editor for
one, from the menu bar's **Mode** pulldown or `--prop`.

It is a feature list for the same reason the map is: an edit halfway down is
felt by everything after it, so a barrel drilled through stays drilled through
when the barrel gets longer. Four things about it differ from the map's model,
and each is a decision rather than a shortcut:

- **A modeling feature is an `enum`, not a `typetag` trait object.** The
  map's features are a trait because a map is open-ended. A boolean has to
  *know what it is subtracting*, so there is no writing "cut B out of A"
  against a trait object without the kernel answering for every shape anyway —
  the openness would be a costume. Closing the set buys exhaustive matching,
  plain serde, and an evaluator that cannot be handed something it has never
  heard of. Adding a feature is a variant, its arm in `evaluate`, its
  references listed in `FeatureOp::fields` (and written by `set_field`), and a
  row in `tool::TOOLS` — `consumes`, `references`, re-picking and the
  Inspector's Pick rows are all read from `fields`.
  `every_reference_is_a_field` fails for a reference left out. The one
  reference outside `fields` is a surface's material (below), chosen by its
  own picker rather than a Pick row.
- **Undo is whole-document snapshots**, not before-and-after deltas. A prop is
  a couple of kilobytes, so cloning per edit is free and correct by
  construction: no pair to get the wrong way round, no operation that can
  forget to record itself. The price — history does not survive closing the
  file — is one the map now pays too, having moved onto the same model.
- **The file is flat text.** A prop is read by the *game*, so it has to reach
  a browser tab. It goes through `AssetSource` like
  `weapons/{key}.toml`, the kernel is hand-written, and the only `std::fs` is on the
  saving side.
- **Numbers are written the way they were typed.** `src/prop/nice_f32.rs`
  widens an `f32` through its own shortest decimal, so a file says `0.05`
  rather than `0.05000000074505806`. Lossless by construction — the round trip
  is pinned by a test — and the whole reason a text format was worth having.

**One rule runs the evaluator: a feature that consumes bodies produces bodies
under its own id, numbered in the order of the targets they came from.** A
Union eats every body it names and leaves one; a Subtract leaves one per
target; a Mirror, Pattern or Paint one per target; a primitive eats none. What is left standing is what gets drawn.
Without the consuming half, subtracting a bore from a barrel would draw the
barrel, the bore *and* the result, visible only where they disagree.
**Then each body is one connected piece** ([`pieces.rs`](src/prop/pieces.rs),
`settle` in `feature.rs`): once a feature runs, faces that lie flush in one
plane with one surface and share an edge become one face, named by the tag
interned first, whether they came from one feature or two; a reference to a
face taken in finds the face that took it in (`FaceTable::standing`). Each
connected piece becomes a body of its own, numbered by target and then by
piece, and a name an earlier piece carries is renamed as a copy. So a
pattern whose copies do not touch makes a body per copy, a cut through a bar
makes two, a mirror onto itself makes one box of six faces, and a union of
bodies that do not touch leaves them apart. A closed hollow stays with the
piece around it. Edges and corners a merge leaves inside a face are not
offered, and a merged face is drawn by its seams. Two consequences:

- **Nothing refuses.** A feature naming a body that was deleted, disabled, or
  already eaten is skipped with a note that reaches the Problems panel. A tool
  that stopped at the first dangling reference would blank the viewport every
  time somebody deleted a feature.
- **A feature that fails puts back whatever it took.** Finding an operand and
  taking it are two steps for exactly this reason: a boolean that took its
  first operand and then failed to find its second would delete a body it
  never used, and the half that vanishes is not the feature that looks wrong.

**A body is named by a `BodyRef`, not by its feature** (`feature.rs`): the
feature, the body's index among those it made, and how many it made (`of`). A
reference whose `of` no longer matches is a Problem rather than a quiet swap to
another body. A feature's only body is written as its bare feature id
(`index: 0, of: 1`). How many a feature makes depends on its geometry, so
only an evaluation knows: `Evaluated::source_of` is which target a body came
from, which its product name and its bone follow, and `FeatureOp::bodies_made`
is only the count before splitting, which `PropEditor::select` guesses with
until `settle_picks` replaces the picks with every body that stands.
`consumes` answers which features are eaten, for ordering; `eats` which bodies.
**Operands are lists** (`Union { bodies }`, `Subtract { targets, tools }`,
`targets` on Mirror, Paint, Pattern and the sweeps); `document::parse` reads the
single `target` and the old `boolean` feature into them, the one old form read,
so the shipped props still name one. See
[documentation/tool-wizards.md](documentation/tool-wizards.md).

The kernel ([`src/common/csg.rs`](src/common/csg.rs), shared with the map's
surface and generic over what a face is made of) is the `csg.js` BSP
algorithm written out, and **a solid is a bag of convex polygons that happens
to be closed**. Two departures from `csg.js`, both for speed and neither
changing what is inside: a boolean returns the operands' own polygons
clipped, never the pieces building a tree cut them into, and a polygon the
tree would cut but keep every piece of stays whole; and operands whose boxes
do not meet, or a polygon outside the other operand's box, skip the tree. A
pattern of sixteen copies was 18,000 triangles and two seconds before. Nothing checks either property and both matter: a plane cuts a
convex polygon into exactly two pieces, which is the assumption the splitter
is written on, and "inside" only means anything for a surface with no gaps.
That is why the one sweep, [`skin.rs`](src/prop/skin.rs), emits triangles or
planar convex faces — a quad only where a step just moves the loop, so the
quad is a parallelogram; two triangles wherever a step turns it, since a quad
with a corner on a revolve's axis has two corners in one place — and why a cap is **ear-clipped
rather than fanned** — a fan is right for a rectangle and silently wrong for
anything with a notch in it.

**A solid's faces point outwards, and that is measured rather than derived.**
What measuring cannot catch is one face wound against its neighbors: a part
turn's caps lie in planes through the axis and add nothing to the volume, so
inward caps measured right and broke every boolean against them.
`every_sweep_is_wound_consistently` checks that each edge is walked once each
way, which is the property the kernel actually relies on.
`Solid::oriented_outward` computes the enclosed volume and flips the whole
thing if it came out negative, so no sweep has to get its winding right by
reasoning and no mirror has to remember that a negative scale inverts a
surface. Inside-out is the failure that does not announce itself: it renders
as a hole from one side and correctly from the other, and a boolean against it
keeps exactly the wrong half. The tests measure volume for the same reason —
"does this look right" is not a question a test can ask, and the volume of a
box with a hole in it is arithmetic.

**Materials are the layer above the kernel's.** The kernel keeps a face's own
surface through a cut, which is arithmetically honest and the wrong answer for
a modeling tool: drilling a bore through a steel barrel should leave steel
inside the bore, not whatever color the drill was, and nobody sets a drill's
color because a drill is not part of the finished prop. So `Solid::subtract`
and `intersect` repaint the tool with the target's dominant surface — by
**area**, since a barrel is mostly its long sides — and `union` deliberately
does not, because joining a wooden stock to a steel receiver is two materials
meeting.

A **style** (metal, plastic, wood) is how light comes off a surface and a
**tint** is what color it was painted; they are kept apart so a red plastic
grip and a red painted barrel are obviously different objects. A style is four
numbers on a `StandardMaterial`, not a texture — the right fidelity for
flat-shaded polygons and the only one that costs a browser nothing. **Custom**
is the style whose three numbers (metallic, roughness, reflectance) the surface
holds itself (`Surface::finish`), starting from the preset it was switched from.

**A material is a feature** (`FeatureOp::Material`, the toolbar's swatches
button), which makes no body: a surface, optionally with a texture-graph
texture, that a later feature's surface names instead of its own
(`Surface::material`, chosen in the inspector from a picker of the material
features above it, each tiled as its color or its texture tinted). `evaluate`
swaps the material's surface in, keeping the id on every polygon, so one color
set in one place repaints everything naming it. It is a reference like any other: `references`
lists it, so reordering and delete warnings respect it, and one named from below
it, or deleted, is a Problem and the feature keeps its own style and tint, which
naming a material never overwrites. **A textured surface's maps decide
metallic and roughness** and its tint multiplies the texture's color. **It is laid on
triplanar, not through UVs** (`AirLit::set_triplanar`, `air_lit.wesl`): sampled on the three
planes of the mesh's own space, which for a prop is prop space, in repeats of its `tile` (meters
per repeat), blended by the normal raised to the fourth, and its normal map added to the surface
normal per plane, so a curve has no seam and the texture moves with the prop. Opposite faces show
mirror images. Each plane (`xy`, `xz`, `yz`) can turn the image by quarter turns
(`PlaneTurns`, written as degrees), so a pattern that runs along one face of a shape can be made
to run along the others too. The maps go in the extension's own bindings, not `StandardMaterial`'s, which keep
reading UVs. The texture is laid on after the fact: `SurfaceMaterials` makes the material
untextured and
`prop_textures::texture_prop_surfaces` ([`src/material/prop_textures.rs`](src/material/prop_textures.rs))
asks `MaterialLibrary` for the texture ahead of the pickers' previews and gives it the
maps once baked, again whenever the texture is baked anew. A prop's thumbnail waits up to 600
frames for its textures to be laid on. A prop names its textures to
the resource closure (`named::describe`), so a client is sent them.

**Forward camera** is the one style that is not: in the viewmodel a lens of
it shows a square from the middle of the play view, rendered by a camera
under the play camera and drawn through `LensMaterial`, which bulges the
middle as a convex lens would, darkens the rim and splits it a little by
color ([`src/game/forward_camera.rs`](src/game/forward_camera.rs),
`lens.wesl`). It is live **only in the viewmodel** — `swap_in_the_lenses`
replaces the copied material there; everywhere else it is glass, because
someone else's scope showing your view is wrong and a lens in the world could
be seen by the camera writing the texture it samples. The baker gives each
connected piece of such a part UVs across the whole view as the viewmodel's
eye sees it, and the camera only renders while a live lens is on screen in
first person. It renders linear into `Rgba16Float` with no tonemapping, since
the viewmodel camera tonemaps the lens with everything else, and it does not
draw `render_layers::GIZMOS` — gizmos live there, drawn by the editor
viewports and the play camera — or a debug overlay from the eye would sit in
the lens. `draw_gizmos_on_their_own_layer` moves every gizmo group still on
the default layer there, and leaves a group with a layer of its own alone:
each editor viewport's (`viewport_gizmos`, from `render_layers::VIEWPORT_FIRST`)
is drawn by that viewport only, so a grid fades by that view's zoom. `ForwardCameraPlugin` is added in
`launch.rs`, as `WorldPropPlugin` is, since the game's tests have no renderer.

**The lens is drawn once at startup, out of sight.** Bevy compiles a pipeline
the first time something draws with it, and on macOS and wasm it does so
synchronously, on the frame: the first scoped weapon picked up was half a
second of frozen screen. `warm_up_the_lens` stands up a camera set up as the
forward camera is, on `render_layers::WARM_UP`, drawing a lens triangle whose
corners are all one point, and `end_the_warm_up` takes both down a few frames
after the shader loads. It has to match what it warms: the warm-up mesh is laid
out as a baked lens is (`the_warm_up_lens_is_laid_out_like_the_scope_glass`),
and its camera is HDR, perspective and default MSAA like the viewmodel camera,
since those are the view's half of the pipeline key. Nothing else needed it —
the world's materials, the sky and weapon models are all drawn by the editor's
HDR perspective viewport, or by a pickup on the map, before any round — but a
material that first appears mid-round would, and it joins the same way.

The mode itself ([`view.rs`](src/prop/view.rs)) does three reversible things
on the way in: the world is **hidden rather than unloaded** (a prop is
centimeters across and a map is tens of meters, so leaving it in puts the prop
inside a wall), the four editor cameras are **framed on the prop and saved**
so they go back where they were, and the prop gets **its own lights**, since
the map's lights are feature entities and went out with everything else. The
prop is rebuilt on `PropEditor::generation` rather than on anything being
`Changed`: evaluating is a boolean kernel doing real work, and doing it again
because egui reported a hover would be felt.

**The hiding rule asks what is *not* the prop scene**, rather than naming the
kinds of thing that might be in the way. Naming them was the first attempt and
it was wrong within one map: the animation grid's bodies stand in the world
rather than inside the grid feature — `OfGrid` replaced `ChildOf` so they could
be replicated — so a rule that hid feature entities left sixty people standing
around the weapon. Corpses, projectiles, tracers and emitters are loose in the
same way. `PropScene` marks every root the mode owns and everything else gets
a `Visibility::Hidden`; a new kind of loose entity is hidden the day it is
written. Three details carry it:

- **Roots only** (`Without<ChildOf>`), because `Visibility` inherits: hiding a
  body hides its bone meshes. Walking children too would fight the systems
  that legitimately hide one part of a visible thing.
- **`Without<Node>`**, because Bevy UI carries `Visibility` and the viewport
  labels are UI. They are chrome rather than scene.
- **What was hidden is put back, not blanket-set to visible.** Plenty of things
  are hidden on purpose — a spawn point's preview during a round, the body you
  are looking out of — so the previous value is recorded, and something
  *already* hidden when the mode opened is never recorded and so stays hidden.

It runs every frame rather than only on the way in, because a map edit can land
mid-session (`sync_entities` is deliberately ungated) and a server can be
replicating a round the whole time.

**A gizmo is not an entity, so none of that reaches one.** A debug overlay is a
system drawing lines every frame, which no amount of hiding touches —
`draw_hitboxes` and `draw_skeletons` were drawing the animation grid's sixty
bodies around a weapon. They ask **`AppMode::shows_the_world`** instead, which
is true in the map editor and in Play and false in the prop editor. A question
rather than two named variants at each call site, for the same reason
`is_authoring` is one: an overlay written later answers it once rather than
being the next thing to leak. `update_hitboxes` deliberately keeps running —
the boxes are a fact about a body, and not computing them would leave stale
ones the moment anybody left the mode. It is skipped on a rollback replay:
only a client's own movement is replayed, and nothing replayed reads a box.

**Getting around** ([`camera.rs`](src/prop/camera.rs)) reuses the four
viewports and deliberately *not* the map editor's movement. The gesture is the
same — **right button drags, the modifier key turns a rotate into a pan, and
the middle button always pans** (in an ortho view both buttons pan) — so
a mapper who has learned one has learned the other, but two things differ
because a prop is not a map:

- **The perspective view orbits a pivot** rather than turning in place. There
  is no center to a map, so free-look is the only thing flying one could mean;
  a prop *is* a center, and seeing the other side of it is what you want a
  hundred times an hour. The orbit works in spherical coordinates about the
  pivot rather than by composing rotations, because composing them drifts —
  and a horizon a degree off after ten minutes is worse than one obviously
  wrong.
- **The perspective view zooms toward the pivot**, clamped short of it, because
  zoom that could reach zero is zoom you cannot come back out of. The map
  editor's free camera has no pivot and flies along its view instead.

**The wheel is one thing in both editors** ([`src/editor/scroll.rs`](src/editor/scroll.rs)):
no button held, acting on the view a drag started in, else the one under the
pointer, and read **once per frame for one camera** — a `MessageReader` has its
own cursor, so reading it inside a camera loop would give the first camera every
notch and the rest none. Every step is a constant ratio per notch: of an ortho
view's scale, of the distance to the prop's pivot, and in the map of the distance
to the first wall the free camera sees from its front (`distance_ahead`, at least
2 m, which is what carries it through a wall). With the **Modifier** held a scroll
changes the free camera's field of view (30°–110°) or moves an ortho view along
its axis, and that view's label shows the number (`label_views`). In the prop
editor the ortho views draw what is behind them too, until moved in depth: then
the view cuts the prop open there, until it is framed, reset or turned to its
other side. macOS turns Shift and a wheel into a sideways scroll, so `Scroll`
reads either axis while the modifier is held. Wheel and trackpad have a speed
each, in Settings → Developer → **Scrolling**.

**Panning carries the pivot with it.** Leave it behind and the next orbit
swings around a point that is no longer anywhere near what is on screen.

`Numpad0` puts the view **under the cursor** back where framing would put it —
one view, because the reason to reach for it is that one view has been dragged
somewhere useless, and resetting the other three as collateral would cost more
than it saved. Over no viewport it does nothing, which is the honest answer to
"reset which one?". Framing one camera and framing all four are the same
function (`frame_one`), so two views cannot disagree about what framed means.

`EditorInputPlugin` therefore runs in **both authoring modes** rather than only
in the map editor — the prop editor needs the same two questions answered,
which viewport the pointer is over and how far it has moved, and `in_camera` is
exactly what tells `Numpad0` which view to reset. It stays off in Play, which
is the gating that matters. Safe because every *tool* carries
`in_state(AppMode::Editor)` of its own, so waking the resources does not wake a
tool. `AppMode::authoring` is the run condition, the counterpart to
`has_authority`: `in_state` can only name a variant, and a system wanted in two
modes would otherwise name both and have to be found again when a third
appears.

**The reference figure** ([`figure.rs`](src/prop/figure.rs)) is a body standing
holding the prop, off by default — a `ScaleFigure` resource of `Option<Class>`,
in the Model workspace the prop's stand-in record on a held prop or a hat (see
below), and always up in the Fit workspace. A weapon is modeled in meters and nothing in an
empty viewport says how big a meter is; the question being asked is never "how
long is this" but "does this look right in somebody's hands". It is a rig with
a `Pose` and deliberately **no `SkeletonAnimator`** — the pose is set once and
nothing else may write it, the rule a corpse already follows — so the ungated
`BodyMeshPlugin` dresses it from the same cached meshes as every other body of
that build. A reference figure is not a second kind of body.

**The Context tab** of the Model workspace has four sections: Stand-in, Light Presets, Sun and
Lamps. **The lights are this machine's, not the prop's** ([`lighting.rs`](src/prop/lighting.rs),
`PropLighting`): a directional sun (azimuth, altitude, lux), the ambient (which
`follow_the_map_ambient` writes into `GlobalAmbientLight` while a prop is shown), and three white
point lights reaching 200 m, each with a place, lumens and a color. Opening another prop keeps
them; they are written to `assets/user/prop_lighting.toml` (`prop_lighting-{n}.toml` for
`--profile N`) half a second after the last change, by `PropLightingFilePlugin`, the app binary
only. The presets (Daytime, Studio) replace all of it, and Undo Preset puts back what was there
until the lights are edited. The sun is off while a thumbnail is taken, since a directional light
reaches every render layer. The animation editor stands on the same stage, so it is lit the same
way.

**The stand-in** ([`stand_in.rs`](src/prop/stand_in.rs)) is the Context tab's first section:
whether a body is shown and its class, saved in
the prop as `[stand_in]` so it comes back as it was left, and read by nothing
outside the prop editor. On a held prop or a hat that body is the reference
figure, holding or wearing it (`model_figure`, written each frame by the
panels). On a placed prop it is a body in its rest pose (an A-pose on the
humanoid) standing where it is put — the record's feet and turn, edited in the
tab or dragged by three move arrows at its feet and a ring round them. On a character it stands at the
origin facing `-Z`, the frame a body file binds its parts in, and does not move. Moving it is an undo step
but no rebuild, since the rebuild compares features. Its handles go before a
feature's and picking's, which stand back while one is under the pointer
(`StandInGrab::busy`).

Three things about it are worth knowing before retuning the pose:

- **Bones are aimed, not given quaternions.** `aim` poses everything decided so
  far, reads where a bone currently points, and writes the rotation that closes
  the gap — so the pose reads as "the forearm points forward" rather than as a
  quaternion that is wrong by a mirror on one side of the body. **Parents
  before children**: a bone's frame is its parent's.
- **The torso twist is load-bearing, not decoration.** This rig's arms are
  short — about 0.55 m shoulder to fingertip on a 1.85 m body — and with the
  chest square on, the support hand simply cannot reach a weapon held anywhere
  near the other hand. Turning the left shoulder forward is what a person
  actually does and it buys the reach back.
- **The figure is placed twice over**: its right hand goes to the origin, and
  it is *turned* so the line between its hands runs down the prop's axis. A
  figure facing a fixed direction would put the support hand out beside the
  weapon rather than on it. The angle is taken from the pose rather than
  written down, so retuning the pose cannot silently stop the hands lining up.

The panels ([`ui.rs`](src/prop/ui.rs)) are their own `DockState` rather than
tabs on `EditorPanels` — that system is already at Bevy's parameter limit, and
the two surfaces are modes and never up at once. Every write goes through
`begin_gesture`/`end_gesture` rather than `edit`, because egui reports a drag
as a change per frame and per-change undo steps would turn one pull on a
radius into forty presses of Ctrl+Z. The gesture closes when the pointer *and*
the keyboard are idle, which is what makes typing a name one step rather than
one per letter.

**The verbs act on the selection**, not on whatever was added last, and **none
is ever grayed out** ([`tool.rs`](src/prop/tool.rs)). Each tool is a row in
`TOOLS` stating what it needs as a list of [`Slot`](src/prop/slot.rs)s — a
`Kind`, a prompt and named checks, such as "the axis lies in the regions'
plane", that see the other slots' values — Combine a body then a second body (target, then
tool: the order it is said in), Mirror a body then a plane, Revolve regions
then an axis — and clicking one fills the slots from the selection in pick
order, drops whatever fits none, and asks for the rest in the toolbar ("Pick a
plane or a flat face"). While it waits, the viewport hovers and takes only
picks that fit: over a body's corner when a body is wanted, the body is what
lights. It finishes the moment every slot is full; a last slot taking any
number of regions waits for **Done** or `Enter`. Where an answered slot would take more and a
later one is empty, `Enter` and a **Next** button move on instead, closing that slot. `Escape`
takes back the last thing done, a pick or moving on, and with nothing picked puts the tool down;
the trash button puts it down at once. While a tool waits on Enter, the view draws what it would
make as a wireframe (`tool::would_make`, `view::preview_the_result`). While a tool waits, the Inspector is a
section per slot (for a re-pick, per field with a Pick row), the one the next pick goes to
outlined, each pick with an [x] that draws it red in the view while hovered. Double-clicking a
section jumps to it, unless a slot before it is unanswered or it takes no more: picks made then
are pinned to that slot (`wizard::Marks`), so a later slot's picks never slide back into it, and
Escape takes the jump back once the picks made since are gone. Removing a pick with its [x] pins
the rest where they are, so an emptied slot does not take a later slot's picks. In a re-pick a
jump writes the field under way, if answered and changed, and re-picks the other. Filling, readiness and
stepping back are [`src/common/wizard.rs`](src/common/wizard.rs)'s, which the map editor's
tools are planned to share ([documentation/tool-wizards.md](documentation/tool-wizards.md)).
Undo and redo are on an **Edit** menu.

The picks a tool is collecting **are the selection** rather than a list of its
own, so "skip straight to the second pick" is just having picked the first,
and there are never two lists of what is picked to disagree. Where a plane is
wanted, a flat face is offered too, and finishing makes a plane feature through
it in the same undo step (`PropEditor::add_pair`), so a sketch can go straight
on a face.

**A reference is typed by what it is, not where it came from**
([`refs.rs`](src/prop/refs.rs)): a `PointRef` is a corner, a sketch point, a
datum point or an expression (`=Sketch[4]`, `=Point`), which is what a tool
writes for a sketch or datum point it was given (`FeatureOp::name_points`,
naming the feature apart from any other first); a prop's sketches and datum
points are bound by name for the features below them, resolved in extra passes
only while some field reads one (`evaluate_with`); a `CurveRef` an edge, a sketch's line, an origin axis (drawn
across the origin planes for that reason) or a datum axis; a `DirectionRef` a
straight curve or a plane's or flat face's normal; `PathRef` curves joined end
to end; `AnyRef` any of them. Each resolves through `Resolve` against one
`Scope` — what stands at that point in the list — which `evaluate` builds per
feature and `Evaluated::scope` for the finished prop. A `Pick` is what a click
landed on, and says what it stands for through one conversion per kind
(`as_point`, `as_curve`, `as_direction`, `as_plane_source`, `body`), so a new
pickable thing is a variant and its arms in one file. A revolve turns about a
`CurveRef`, a row runs along a `DirectionRef`, a circle turns about a
`CurveRef`, and a mirror is about a `PlaneRef`. None is a
dropdown: the Inspector's References section has a **Pick** button per field
of `FeatureOp::fields` marked `picked`, which is the same machinery as a tool
with one slot (`Task::Repick { feature, field }`), its checks seeing the
feature's other fields. While a re-pick is up the view stops just before the
feature (`tool::peeked`, the peek's one writer being `keep_the_session`), so
the bodies it eats stand and can be clicked, and body operands are Pick rows
like any field. A list field (bodies, a path) starts from what it names, so a
click adds and Escape takes one back, and Enter finishes; a single field is
picked fresh. A re-pick offers only what stands before the feature, since that
is all it could resolve against. A revolve's axis must lie in its sketch's plane, which the hover
checks and the evaluator reports.

**The selection is an ordered list of `Pick`s** — bodies, named corners,
edges and faces, and plane features — and in the viewport **every click
toggles**: a click adds what is under the pointer, the same click again
removes it, a click on nothing clears. **A double-click on an edge picks the
loop round the face beside it** — the face the pointer is over, else the first
the edge borders — walked from the seams naming that face, an offered seam
picked as itself and any other as the generator edges it lies on, in order
from the edge so a path slot takes them end to end
([`edge_loop.rs`](src/prop/edge_loop.rs)). Another double-click on the same
edge swaps that loop for the other face's, taking back only what the last
loop added. Building a plane is always several
picks, so a held modifier would be a key held for every one of them. The last
pick is the primary. With more than one, the Inspector lists them, each with a
button that drops it, above the primary's details. `pick_in_the_viewport`
takes a corner within a few pixels over an edge, an edge over a plane's
border, a border over the flat face under the pointer, and a face over its
body — faces tested as faces, not boxes, so a click down a bore reaches what
is behind — and runs after the handle drag so a press that grabbed a handle
does not also pick.

**A face stands in for its body** (`Pick::body`): clicking a surface picks the
face, and Combine, Mirror, Pattern, framing and the Inspector treat it as the
body it is on — so a face on the barrel and one on the bore still offer
Combine, and two faces of one body are not a pair. A corner or an edge does
not stand in, and a plane is not a body. `Pick::feature` is the looser
question the feature list, handles and Inspector ask: a body *or plane*,
eaten or not.

**Every sweep is one function** ([`skin.rs`](src/prop/skin.rs)): Extrude,
Revolve, Sweep and every primitive produce a `Run` of `Section`s — loops placed by
frames — and `skin` builds the solid and its `Outline`, so all of them name
their corners, edges and faces by one rule. A face is one profile segment
swept along one piece of path (`OutlineFace` holds its facets), so a revolved
segment is one face, flat or curved, not a ring of facets, and an edge between
two facets of one face is not listed. `skin` reports sections that do not
match, a mirrored frame and a profile folding back through itself as
Problems. A **Sweep** carries regions along a `PathRef` — curves end to end,
picked into a `Path` slot that takes a curve joining either end, or extended
by **Chain** along everything that continues without a corner — placing the
profile at frames from [`path.rs`](src/prop/path.rs): rotation-minimizing by
double reflection, Frenet, or fixed, with a twist and an end scale by
distance, a closed path's leftover turn spread along it. Its faces are named
per path curve and profile entity. A **Loft** joins one region per sketch, in
pick order, through straight faces ([`loft.rs`](src/prop/loft.rs)): each
frame is turned to face along the loft, loops are matched entity to entity
when every profile has as many, and otherwise cut to the largest point count
with the extra points in the longest segments, so corners stay; each loop
starts at a picked point or the turn nearest the profile before. Faces are
named by the first profile's entities and the span. The skin draws a side as
a quad only between two copies of one loop. An **Extrude** runs along its sketch's normal or a
picked direction, each side a distance, up to a point, plane or flat face (the
end stays parallel to the sketch), or through every body's bounds, with an
optional taper. **A flat face can be the profile** of an Extrude, Revolve or Sweep
(`ProfileSource::Face`, [`face_profile.rs`](src/prop/face_profile.rs)), picked where regions
are: its boundary is read off the body as it stands when the feature runs, in a frame from the
generator face's first edge, and each side face is numbered by the face across that piece of
boundary, so a notch cut into the face renames none of them. Extrude, Revolve, Sweep and Loft each carry a `SweepOp` —
new body, join, cut, intersect — and a `target`, which the feature eats
through `fields` while it joins, cuts or intersects, so one feature is a cut. Its polygons come out in the order the old extrude and revolve used,
because the BSP picks splitting planes in polygon order: moving onto it left
every shipped prop's volume and triangle count unchanged.

**A corner or edge is named by the generator that made it, never by the
kernel's output** ([`reference.rs`](src/prop/reference.rs)). BSP polygons are
split anew by every boolean, so nothing in a `Solid` survives an evaluation;
a `GeomRef` is instead a feature, an index into that feature's `Outline`, and
every mirror or pattern copy it went through (`CopyOf` — an original is never
named, so inserting a pattern does not rename what it copies). The evaluator
carries each body's `Wire`s through the list beside its solid, so lengthening
a bore does not rename the barrel's corners, and a corner a boolean cut away
still *resolves*. It is not *offered*: only elements on their body's surface
are pickable. Two things to keep: an `Outline` is numbered from the profile
**as authored**, not as wound for the kernel, so dragging a point across the
loop does not renumber everything; and a primitive's solid and outline both
come from one `skin`, so the two cannot drift —
`every_primitives_outline_lies_on_its_surface` is what notices if they do.

**A face is carried through the kernel.** Every polygon's `Face` holds its
material and a tag ([`solid.rs`](src/prop/solid.rs)): a sweep's own face
number until the evaluator turns it into an index into the `FaceTable`
([`seam.rs`](src/prop/seam.rs)), interned there as the face's `GeomRef` —
mirror and pattern copies retagged through their `CopyOf` — and kept through
every split, a subtract's repaint included. A click reads the face off the
polygon it hit (`Evaluated::surface_of_hit`), so a piece of a cut face, a
sphere's band and a hole's wall are all their named face.

**An edge a boolean made is a seam**, named by the two faces it separates
(`SeamRef`: both faces sorted, and an index when they meet more than once),
and a corner where three or more meet is a `JunctionRef`. `seam::find` works
on the finished solid: boundary segments are filed by the line they lie on
(under both senses, on a grid moved half a cell so an axis sits mid-cell) and
matched by overlap, never by shared corners, since the BSP leaves a corner of
one polygon partway along another's edge; pieces between one pair of faces
are joined into runs. A seam lying on one offered generator edge is not
offered, so an edge keeps the name it had first; one lying along several — a
revolved corner's circle — is offered as one curve in their place. They are found the first
time something asks (`Evaluated::seams`, a `OnceLock`), since the game bakes
props through the same `evaluate` and never asks. A `CurveRef::Seam`
resolves to a polyline (`Curve3::Polyline`); a straight one serves wherever a
line does. Each facet
stores an `outward` direction rather than trusting its winding, which nothing
promises before `Solid::oriented_outward` measures it;
`every_flat_face_points_out_of_its_body` is what fails if that is ever derived
instead. A face is flat only if all its facets are (`Located::is_flat`), so a
revolved segment square to the axis is a flat ring something can be sketched
on, and a cylinder is not.

**A plane is a feature that makes no body** (`FeatureOp::Plane { def }`,
[`plane.rs`](src/prop/plane.rs)): through three points, a line and a point,
two coplanar lines or one flat face, from any source; offset from a plane;
turned about a line along a plane; or halfway between two planes. Through
points, the frame comes from pick order, or from a face's own outward normal,
so something sketched on it extrudes out of the body. **Datum axes and points**
(`FeatureOp::Axis`, `FeatureOp::Point`, [`datum.rs`](src/prop/datum.rs)) are
the same kind of feature. What a selection makes with the Plane, Axis and
Point tools is [`construct.rs`](src/prop/construct.rs)'s one table, and a face
standing in for a plane there is given a plane feature in the same undo step
(`PropEditor::add_chain`). **Its references are resolved as the prop stood when it
runs**, against the bodies live at that point in the list, so a mirror below
it that takes the original away does not move it. It is drawn as a gray dashed
square and picked by its border, so one through a body does not stop clicks
reaching the body. `FeatureOp::references` is what it names without consuming,
and `depends_on` — operands and references together — is what the feature
list's reordering and delete warnings use; `consumes` alone would let a plane
be dragged above the cube it was made on.

Sketches — a 2D drawing on a plane that Extrude and Revolve sweep — are
planned in [documentation/sketches.md](documentation/sketches.md), with the
decisions behind them and a checklist. References by kind, named seams, sketch
curves and one sweep core under Extrude, Revolve, Sweep and Loft are planned in
[documentation/prop-modeling.md](documentation/prop-modeling.md). Four things
about what is built:

- **A sketch is a flat set, not a feature list** ([`sketch.rs`](src/prop/sketch.rs)):
  lines and curves name their points by id, so a shared corner is one point and "is this
  closed" is about ids, not coordinates. It has no undo of its own; it is part
  of `PropDoc`. Its entities are lines, arcs (center, start, end; the end kept
  on the circle), circles, Béziers and NURBS; each resolves to a `Curve2`
  ([`curve.rs`](src/prop/curve.rs)), cut into straight pieces within
  `CHORD_TOLERANCE` for the arrangement. The **Use** tool (`U`, [`sketch_use.rs`](src/prop/sketch_use.rs))
  copies model edges, seams and other sketches' curves in, projected straight down the plane:
  positions, not references, so they do not follow the model. The **Midpoint** tool puts a point halfway along each picked line or curve by length (`Sketch::midpoint`; none on a circle), or, with none picked, along each one clicked; a point on a line is a cut the eraser stops at. Every piece remembers its entity
  (`Region::outer_entities`), and sweeps tag their loops with it, so an arc
  sweeps one face however many pieces it was cut into, and a piece count
  that changes as it is dragged renames nothing.
- **Regions are derived** ([`region.rs`](src/prop/region.rs)) by cutting every
  line at its crossings and walking the faces of the planar graph, so crossing
  lines split rather than fail. A region is named by the lines round its
  outside and which side of each, never by index.
- **A sweep names an entry on its sketch, not a region**
  (`Sketch::regions`, `SketchRegion`): one place to label it, and one
  re-pick re-points every sweep using it. `Arrangement::resolve` is what an
  entry means now. It is **split-tolerant and merge-strict**: lines drawn
  across a region join its pieces back up, since the outline still encloses
  the same ground, and an outline partly erased and rerouted (a notch drawn
  into or out of it) is the face all its named lines still bound. But a
  region whose bounding line is gone is a Problem, with the region at its old
  spot *offered* in the Inspector and never adopted — after a merge that
  region is bigger than the one meant. The stored `hint` only breaks ties
  between candidates with the same name.
- **Editing one is a third workspace** ([`sketch_edit.rs`](src/prop/sketch_edit.rs)),
  and `SketchSession::editing` is the only answer to whether it is up: the
  toolbar, the Inspector, the view and the model's picking and handles
  (`not_sketching`) all ask it. While it is set a left click belongs to the
  sketch. The sketch being edited is drawn from the document, not the
  debounced build, so a dragged point does not lag. The view stops at the open
  sketch through `PropEditor::peek`, which is not the rollback bar: nothing
  is inserted at it, it is not drawn in the list, and the earlier of the two
  wins.

A placement's orientation is edited as **"points along" and "spin"** about the
feature's own length axis (`FeatureOp::main_axis`), via
`rotation::aim_and_spin` and its exact inverse; the Euler angles are still
what is stored, and are behind a fold. The plan this is part of, with what is left, is
[documentation/prop-editor-ux.md](documentation/prop-editor-ux.md). **The UI
states what is; it is not a tutorial** — no hover text or empty state telling
somebody what to click. The one exception is a waiting tool's prompt ("Pick a
plane or a flat face"), which states what that tool is still missing.

**The rollback bar** (`PropEditor::rollback`) shows the prop as it stood
partway down the list: the view evaluates `PropEditor::shown()` rather than
the whole document, so meshes, picking, framing and which bodies the toolbar
offers all agree. It is the **id** of the last feature shown rather than a
count, so edits above it cannot quietly move it; new features go in at it
(`PropEditor::add`, which everything that creates a feature calls instead of
`push`). It is view state — not saved, not undone, not dirtying — and is
cleared on leaving the mode, since the animation editor builds the same prop.

The feature list's rows carry **reordering** and nothing else; renaming (in
place, through [`list_row`](src/common/list_row.rs)), suppressing,
**repainting**, duplicating, rolling back and deleting are on a **right-click
menu**, which is also where a feature is told
what is built on it before it is deleted rather than after (`dependants`). The
menu item names the *action* — "Suppress" on something that is on — because a
label naming the state reads as a checkbox with no box, and you would have to
guess whether clicking agreed or disagreed with it. Right-clicking selects, so
the inspector is not still showing something else. Three row states are drawn
three ways and are not the same thing: **struck through** is suppressed,
**weak** is a body a later feature has already eaten, **orange** is broken.

**A product is a body left standing**, listed under the features in the
Features tab, below a divider dragged to share the height (half each at first,
kept in egui's memory). Its name is `PropDoc::products`, by `BodyRef`; a
product with none takes the name given to the body it came from through
`FeatureOp::source_of` (a cut barrel stays "Barrel"), else its feature's
(`PropDoc::product_name`). Selection is one list of `Pick`s: a product is a
`Pick::Body`, so picking one selects the feature that made it last, and
`PropEditor::select` picks every body a feature makes, the first as the
primary. The Inspector's **Product** section, under Feature, renames the
selected feature's standing bodies; the list's right-click menu renames, hides, moves
and duplicates. **Hide** is view state on `PropEditor` (`hidden`), as the rollback bar is:
not saved, undone or sent, and forgotten when another prop is opened. A hidden product's
meshes are hidden in the prop editor only (never the animation editor or the game). It is
drawn as a wireframe in the operands' ghost color while it or its feature is selected, its
faces let clicks through, and its row is faded as a feature past the bar is.

**Some operands are named but not eaten** (`FeatureOp::kept`): a boolean's
tools with **Keep tools** (`keep_tools`; for a union or intersection, every body
after the first), and a **Transform**'s targets with **Keep original**. They
stay standing under their own `BodyRef`, are left out of `eats` and
`consumes`, and are counted in `references`, so reordering still holds the
feature after them; what they gave a result is named as a copy, so no face
name stands on two bodies. A **Transform** (the Move and Duplicate tools, which
differ only in `keep_original` and the name they give the feature) moves its
targets by `by.origin` and turns them by `by.rotation` about the center of
their box as they stood, which `Evaluated::pivots` records for its arrows and
rings ([`transform_gizmo.rs`](src/prop/transform_gizmo.rs)). A **Rotate**
(the Rotate tool, second in the Move group) turns its targets `degrees` about a
picked straight line instead (a `CurveRef`, right-handed along it), and keeps them
with **Keep original** as a Transform does. A **Delete** (last in the Move group, and on a product's
right-click menu) eats its targets and makes nothing, so features above it may
name them and none below it can, and they are not in the finished prop.

**What a boolean may point at is what was live when it ran**, not what is live
now — so a re-pick shows the prop as it stood just before the feature and offers
what is standing there, rather than the panel working the consuming rule out a
second time.

The prop editor opens onto a new, untitled prop, as File → New does; the
shipped rocket launcher is under File → Demo Props.
`every_prop_the_default_pack_ships_loads_and_builds` is what keeps
the shipped files honest — there is no schema version and no migration chain,
which is the trade for being text somebody can read, so the guard is replaying
each file and insisting it comes out as geometry with nothing to complain
about.

**A message carrying an internally tagged enum cannot cross the wire.**
Lightyear encodes with postcard, which refuses `deserialize_any` — what
`#[serde(tag = "kind")]` needs to read itself back — and that tagging is
exactly what makes `weapons/{key}.toml` and a `.gpp` readable. It fails in the
way nobody notices: the send reports success and the receive errors inside
Lightyear. So pack files cross as the bytes of the files
([`resource::sync`](src/common/resource/sync.rs)), and
[`map_sync`](src/common/map_sync.rs) sends the blueprint's text as bytes; a new message
of typed pack content gets a postcard round-trip test.

**A weapon's model reaches the hand, and nothing else about it is built yet.**
`Weapon.model` names a prop; [`prop::baked`](src/prop/baked.rs) bakes it once
by name and [`game::held`](src/game/held.rs) hangs it off `hand.r`. It looks
wrong while walking, on purpose: the body still animates as it always did, and
the upper-body layer that fixes it is stage 3 of
[documentation/weapons-in-hand.md](documentation/weapons-in-hand.md), which is
where the grip convention, the aim split, sending models on connect and the
viewmodel pipeline are all written down.

**The weapon is placed first and the hands follow it.** `hold_the_weapon` runs
last in the pose chain, composing onto what the animator and the look pass
left: it puts the weapon in front of the chest along `Player.pitch` and then
solves both arms onto its grip points with `ik::solve`. Parenting the model to
`hand.r` instead — which is what stage 1 did — makes a hold a property of the
*body's* animation, so every weapon would need poses per class and per movement
state.

Three things there are load-bearing:

- **The pivot's position comes from the animated chest and its orientation from
  the aim.** Following the chest's rotation would make a crouch's lean tilt the
  weapon away from where the shot goes; ignoring its position would detach the
  weapon from a body that is bobbing.
- **`carry` is in fractions of arm length**, the way a crouch's root offset is
  in hip-heights. A Heavy's arms are not a Scout's, and a carry in meters puts
  one of them out of its own reach.
- **A hand that cannot reach does not stretch for it.** `ik::solve` writes a
  straightened limb and *then* reports `Short` — right for a foot pointed at a
  floor, wrong for an arm, which reads as broken rather than as not holding. So
  `reach_for` puts the joints back.

Ranking what may drive which bones — taunts, humiliation, firing, reloads,
the hold, locomotion — and which passes yield when outranked is planned in
[documentation/animation-layers.md](documentation/animation-layers.md). Each
`Playing` carries a `Layer` and the `Regions` it claims; `apply_stack` ranks
the stack, and **`grip_the_weapon` leaves an arm alone when a layer above the
weapon owns it**. A `Condition` (humiliation now) is gameplay state written
by the authority and read by firing, the held weapon, the view and the
stack; nothing in the animation decides whether a body may shoot. Clips fade
in and out at their layer's blend from `assets/default/layers.toml`: an owner
sends a clip out with `ClipStack::keep` rather than removing it, and
`fade_the_layers` is the only thing that takes one off. A region claimed by a
layer above the weapon stands still beneath it (`stand_where_claimed`), so a
taunt that claims the legs owns them whether or not it keys them.
Humiliation's claims are in `layers.toml` too (`LayerClaims`); a taunt's are
its own.

**The animation editor edits every clip under a pack's `animations/`**: the
states', the taunts', and those played by name (`humiliated`, `flinch_*`,
`recoil`, `reload`), which it lists off the disk since the game is told each
name by whatever plays it. A clip played by name is one handle per name in
`NamedClips`, so an edit refills it under every system holding it. Each
previews on the layer it plays on, over a chosen body state posed as the
animator would pose it (`FigureBeneath`), and a taunt can be previewed
**Moving**: at its speed, turning no faster than it allows after an aim swept
side to side.

**The keys under the playhead on the picked track have handles in the viewport**
([`src/anim/handles.rs`](src/anim/handles.rs)): arrows along its space's axes on
a point lane (effector, look-at, weapon, root), rings on a rotation track's bone and on a turn
lane's hand or weapon, both at once on a track keyed in both lanes. Picking one key takes the
playhead to it. What a drag means is `play::track_handles`, a handle per lane, worked out as the
figure is posed (`FigureHandles`): a unit on axis `k` moves the point `scale` meters along the
frame's axis `k` whether the track replaces or composes, and a turn is `frame * now`. A ring
writes all three angles. Prop bones and weights have none. **A key is addressed by its lane**
(`KeyAt { track, lane, key }`, `clip::Lane`): an effector or weapon track is two rows on the
strip, Position and Rotation, under one header, and selection, drags, Set Key, the key menu and
the Inspector each work on one lane.
**A right click on the strip's lanes** is a menu
([`src/anim/key_menu.rs`](src/anim/key_menu.rs)): Add Key and Paste on an empty
spot, Duplicate (the next free grid step), Copy, Paste and Delete on a key, each
one undo step. Copied keys are TOML on the system clipboard, timed from the
first, and paste only into a track of the same kind (angles, places, weights),
replacing a key already at a pasted time. The prop's name on the menu bar is a
button opening the prop Library, so another prop's clips are a click away.

**The free camera's label steps through the layouts** (`MulticamState::layout`, `ViewLayout`): four
views, the free camera alone, and, where a prop is shown, **First-Person**
([`src/prop/first_person.rs`](src/prop/first_person.rs)): the free camera with an inset over the top
right third of the viewport area, drawn by a camera of its own into an image egui shows. It frames
the prop as the viewmodel does (`ViewmodelSpec::framing`), from where the hold puts the weapon
before any clip moves it (`FigureReadings::weapon_at_rest`; the origin in the prop editor), so a
clip's kick moves the weapon across it. It draws only `render_layers::FIRST_PERSON`, which the
prop's meshes and lamps carry beside `WORLD`, so the figure is not round the eye.

**[`prop::hold`](src/prop/hold.rs) is the one description of how a body holds
a thing**, and both the reference figure and a body in a match go through it.
They did not always: the figure had an authored pose of its own and the game
read its *hand orientation* back out of that, so the editor showed a hold the
game did not perform. Unifying them needed a **grip to be a frame rather than a
point** — a hand in the right place with the wrong rotation holds a weapon by
the back of its wrist, and once the figure is no longer the source of that
rotation it has to be stated on the hold.

**A class may hold a thing differently**, through `HoldSpec::per_class` —
keyed the way `loadouts.toml` keys a class, which is `Class::key`, so how a
class is written down lives in one place.
An override states only what differs. Absence means "not overridden" there and
"use the default" in the base hold: opposite readings, both honest, because
they are different questions — which is also why `two_handed` is an `Option` in
an override and a plain flag in the base, where absence has to mean *something*
and TOML has no null.

**In the prop editor the prop does not move; the figure does.** A prop is
authored around its own origin and its feature gizmos are drawn there, so the
body is placed by inverting where the hold says the weapon would be — and
dragging the figure is therefore how a carry is authored. `carry_handle` and
the drag that reads it are exact inverses, which has a test, because a sign
error there is a handle that runs away from the pointer.

The hold's handles and a feature's are **mutually exclusive**, and which are up
is the **workspace**: a toggle at the start of the toolbar, **Model** or
**Fit**. A grip sits at the prop's origin by convention, which is exactly where
a feature's move arrows are, so the two cannot share a viewport — and modeling
and fitting are different jobs anyway. Model has the verbs, the inspector and
the feature handles; Fit has the Hold panel, the hold's handles, and a body
standing there (`PropPanels::switch_to` stands one up, remembers the class, and
gives Model back whatever figure it had). `HoldHandles` is derived from the
workspace every frame, never ticked.

**Saving a model is publishing it.** `PropCache` is keyed by name and bakes
once, so without something saying otherwise a weapon drawn before an edit keeps
the shape it had for the rest of the process — you save, press F5, and are
holding the old barrel. `publish_the_saved_prop` adopts the document the moment
it is written, through the same `PropCache::adopt` the server's models come
through, and the generation bump is what makes every body redress. On a listen
server the same counter rebuilds the clients' manifest
([`resource::sync`](src/common/resource/sync.rs)), so a host who retouches a
barrel between rounds is not the only person holding the new shape.

The trigger is a **count of saves, not `Res::is_changed`**: every frame of a
drag changes the editor, and re-baking a boolean kernel at frame rate for
nobody is the cost this cache exists to avoid. The name it publishes under is
the file's **stem**, because that is what `load` turns back into a path — a
document that has never been saved has no name and so is nothing the game could
be holding.

**`prop::baked` is the only thing that bakes a prop.** The prop editor's
viewport and a weapon in somebody's hand go through it alike; two bakers for
one format would show up as a weapon that looks one way in the editor it was
modeled in and another in a match. `Weapon.model`
is an `Option<String>` naming a prop under a pack's `props/`; a client is sent
the prop file with the weapon's, and each machine builds the model itself — the
same arrangement `Equipped` already has, one level down.
Nothing draws it. That is the next piece, not a gap in this one.

**A prop may have bones** ([`src/prop/rig.rs`](src/prop/rig.rs)): a
`[[bones]]` section, each a pivot, a parent listed above it and the features
whose bodies ride on it, edited in the **Bones** tab beside the Inspector. A
body takes the bone of its own feature, else of the first operand it ate that
has one, so cutting a bore through a bound barrel keeps it bound. Meshes stay
in prop space and a part is moved by its bone's change from rest, so baking
re-centers nothing. Clips key them with `PropBone` (a turn about the pivot) and
`PropBoneOffset` (a move in the parent's frame), posed into a `PropPose` by
`prop::rig::apply_stack` from whatever stack is already playing — the body's
for a held part, the viewmodel's, the figure's on the editor's stage — and
masked where a layer above claims the weapon. A placed prop loops its `idle`
and plays `hit` on each `DamageDealt` naming it, which is relayed, so every
machine draws it; hats and thumbnails stand in rest. The pistol's slide kicks
on `fire` and its magazine drops in its reloads; the crate jolts on `hit`.
A bone marked **`round`** holds the round ready to fire: in hand and in first
person it is scaled to nothing while the held weapon has none (`Ammo::loaded`),
unless a playing clip has reached that bone's first key
(`PropRig::drawn_deltas`). A clip ends, so the ammo keeps a fired round
hidden, and a reload shows the next one from the key that places it. A projectile
fired by a weapon whose prop has one flies as that bone's parts, the round's tail
at the projectile's position and its `-Z` down the flight
([`projectile_round`](src/game/projectile_round.rs)). Without a round, or before the
model is baked, it is the orange ball. Its `weapon` is sent for this. The RPG's
rocket is one; its reloads fetch it from the hip in the free hand. A bone with
**`spins`** turns with the held weapon's barrels (see "What a weapon is"): the
minigun's `barrels`. A
one-handed weapon's free hand is gripped onto it at the stored support point
as far as a clip keying a `Space::Grip` track for it shows (`Grips::taken`),
by the whole key, its arm mixed with what it was doing, so a clip's
`blend_in` and `blend_out` ease it on and off. A prop clip named
`{clip}@{class key}` (`body_reload@raptor`) is what that class plays for
`{clip}`, chosen as the hold's `per_class` is (`clips_for_class`). A rig stood
by its carry in first person (the raptor) is stood from the weapon's framing,
not from where its clips move it, so a swing moves the weapon and not the body.

## What a prop can be

A prop names an **archetype** — `held`, `hat`, `obstacle`, `breakable`,
`pickup` or `character` ([`src/prop/archetype.rs`](src/prop/archetype.rs)) — and the archetype
is a preset over components rather than a type: a breakable is a placed model
with a `Damageable`, `Hitboxes` and colliders, a pickup one with a `Pickup`.
The plan and what is left is
[documentation/prop-archetypes.md](documentation/prop-archetypes.md). Every
section of the file is kept whatever the archetype, so flipping it and back
loses nothing, and a held prop writes none of them.

**A collider is a feature** (`FeatureOp::Collider`, [`src/prop/collider.rs`](src/prop/collider.rs))
that makes no body: a box, a sphere or a capsule, placed and turned any way, made from the
toolbar's collider group, and playing any of seven **roles** — `trigger` (a pickup is taken
through it), `shots` (stops bullets, projectiles, blasts and sight; what a breakable is shot
through), `solid` (bodies walk into it), `hurts` (deals the collider's `hurt_per_second`, 10 by
default, on touching and once a second after, credited to the map; a prop's shapes hurt as its
highest one, and props add up), `ignites` (sets a body alight, credited to the map),
`kills` (kills outright) and `resupply` (restores health, clips and reserves once per player
on entering the prop, resetting after leaving all its resupply shapes). A new one plays `trigger` on a pickup and `shots` and `solid`
otherwise. In the world each is exact however it is turned
([`src/game/collision/shape.rs`](src/game/collision/shape.rs), `PropShape`): a box is a `Hull`,
a capsule a segment swept round by a radius (a sphere when its ends meet). Every machine places
an instance's colliders by role in `PlacedColliders`; `CollisionWorld` keeps the solid ones in
`props` and the shot-stopping ones in `shots`, which every ray test meets as it meets a wall,
except a ray that starts inside or on one. A breakable is damaged through the box round its shot
colliders (`Hitboxes`). A file's old `colliders` section is read as collider features.

**The map editor's Prop tool starts in the prop Library** ([`src/tool/prop.rs`](src/tool/prop.rs)),
opened by `Library::choose`, which leaves out the New button and puts a Stand-in tile first (no
model, the teal cube). It opens again on coming back to the map editor before a choice. Closing it
with nothing chosen puts the tool down. A choice becomes `MapWizard::prop_model`, and only then
does the wizard take a point: the chosen model is drawn at the cursor at half opacity
(`show_the_ghost`, translucent copies of the baked parts' materials, lifted as a placed pickup's
are and lit where it stands through `sunlit::LitWhereItStands`, editor viewports only), and a
click places a `Prop` naming it and selects it.

**Placed props follow the carousel rule.** The map `Prop` feature names a
model; on the authority `sync_world_props`
([`src/game/world_prop.rs`](src/game/world_prop.rs)) stands one replicated
`WorldProp` up per feature that names one, and every machine draws and collides
with those. A client drops any instance it stood up itself while it was the authority
(`drop_our_own_instances`): after a failed link or a disconnect it is solo with the server's map,
and its copies would stand where the server's do, never taken. A broken breakable is remembered as a feature whose `StandsFor`
points at nothing, so the absence rule does not stand it straight back up;
entering or leaving Play forgets, and so does each match's time between rounds, which mends
what stands. **The nav bake counts no change to props or pickups while a match is live or in its
post-game**, so a broken breakable does not rebake the graph. `WorldPropPlugin` is added in `launch.rs`
beside `GamePlugin` rather than inside it, because it bakes models and the
game's tests run with no asset plugins.

**A weapon pickup is a map feature naming a weapon, not a model**
([`src/editor/weapon_pickup.rs`](src/editor/weapon_pickup.rs)): the weapon
names its own model, so the two cannot disagree. `sync_weapon_pickups` stands
it up as a `WorldProp` of that model plus a `GivesWeapon`, hovering 1 m up by
its lowest point over a beam of light (`pickup_beam`, dimmed while it
restocks), and taking one adds the weapon to what the body carries, where
its bucket decides the digit, and draws it — unless it was already carried, which
only tops up its ammo. See "Weapon
pickups" in [documentation/arena.md](documentation/arena.md).

A placed prop's origin is where it stands on the floor. A pickup with no
trigger collider is taken through a small sphere, and is walked past by somebody it
would give nothing to. A pickup's **style** is drawing only: `Tf2`
lifts and turns its parts (`float_pickups`; lifted but still while authoring), never the instance, so the same
placement and trigger serve both and the switch can be flipped freely. Armor and the flag are kinds with no behavior yet.

**A hat sits at the crown** — the head bone's tail — in the *body's* frame
(`-Z` forward), carried along by however far the head has turned from rest,
so the head bone's own odd rest rotation never reaches a hat's numbers. A
class's default hat is `hat` on its entry in `loadouts.toml`, which no shipped class has; a player's body wears what its
`Cosmetics` says (see "Loadouts"). In Fit a hat stays
at the origin and the figure stands under it, inverted through the same
`hat_transform` the game uses.

## Editing a weapon

`AppMode::Weapon` ([`src/weapon_editor/`](src/weapon_editor/)) edits every
pack's weapons as one draft, a file each at `weapons/{key}.toml`, **the file's
stem being the weapon's key** — what a map's pickup and `loadouts.toml` name it
by: a Weapons browser on the left, the
selected weapon on the right, and the range between them; `--weapon` opens it.
The plan and what is left is
[documentation/weapon-editor.md](documentation/weapon-editor.md).

- **The range plays the game, not an animation**
  ([`range.rs`](src/weapon_editor/range.rs)): puppets are `spawn_player`
  bodies whose `Inputs` a director writes each tick, as `steer_bots` does, so
  recoil, reloads, the viewmodel, damage and ragdolls are the match's own.
  **`AppMode::simulates()`** (the `simulating` run condition, true in Play and
  Weapon) is what those systems ask instead of `in_state(Play)`; seating,
  scoring, respawning, telemetry, bots and the map's collision rebuild still
  ask for Play. A new system the range should show joins by asking it, and
  one that seats or scores must not.
- **The views are stacked**: first person on the top half of the middle, the stage camera
  under it, eased onto the closest place from the shooter's right that frames every puppet within
  8 m and the floor under the spawn (`frame_the_stage`, `thumbnail::frame_wide`).
  A body is kept out of its own eye by `render_layers::INSIDE_HEAD`, a layer the play camera
  does not draw, rather than by `Visibility::Hidden`, so the stage camera, which draws it, still
  shows the shooter, its hat and its weapon.
- **The stage is 2 km under the map** (`RANGE_ORIGIN`), on its own
  `CollisionWorld`, swapped in on entry and back on exit, so the map's
  triggers and pickups never touch a puppet. The map's roots are hidden as
  they stand on entry and put back on exit: the prop mode's every-frame rule
  would hide every shot, blast and corpse the range makes.
- **A beat comes from the weapon** (`beats_for`, `loop_for`): each button's
  action contributes its own, every puppet is stood up again per beat so a
  pass is comparable with the last, and the strip under the views logs what
  each came to. `every_action_kind_contributes_a_beat` fails for a new
  `WeaponAction` with nothing to show.

- **The draft is the catalog while the mode is open.** Entering stashes the
  published `WeaponCatalog` (`PublishedCatalog`) and puts `catalog_of` the
  draft in its place, rebuilt whenever the undo checkpoint moves; leaving puts
  the stash back. Saving writes and then publishes, so F5 plays what is on
  disk. Not offered while networked, so a half-edited catalog is never sent.
- **One loader, two callers.** `weapon_file` reads each pack into `PackWeapon`s
  (`read_pack_weapons`), and `catalog_of` and `problems` apply one rule
  (`problem`) to both the startup catalog and the draft, so the editor lists
  exactly what the loader would drop.
- **Saving edits each file in place** (`weapon_editor::save`, through `common::toml_merge`, which the character editor's saving shares; `[[arrays of tables]]` there are matched by `name`): an
  untouched weapon is not touched, an edited one is merged three ways (the
  file's tree, what it parsed to, the edit) so only changed values move, a
  key serde ignores is kept, and floats are written as their `f32`'s shortest
  decimal. `saving_an_untouched_weapon_changes_no_bytes` is the guard. Only
  files that changed are written (`WeaponEditor::changed_files`); a deleted
  weapon deletes its file, and a renamed one is written from its old file's
  text, so its comments carry over, before the old file goes (`Rename`). A file
  changed on disk since it was read is refused.
- **File offers New, Open, Save and Save As**, and Recent and the Library, whose files open as Open's do. New asks
  for a key and a pack (the `NewDialog`), as its New button does; Open reads any `{pack}/weapons/{key}.toml`
  into the draft and selects it; Save writes every changed file; Save As writes
  only the selected weapon, as edited, to the chosen file — its pack and key
  read off the path — and puts the weapon it was back to what its own file
  holds (`WeaponEditor::save_as`).
- **The form is reflection** ([`form.rs`](src/weapon_editor/form.rs)): a
  weapon's `Magazine` and each `Mounted` are walked as structs, enums and
  options, labeled from `weapon_editor.fields.*` and `variants.*` by name, so a
  field added to a spec shows up with no UI code — and fails
  `every_weapon_field_has_a_label` until it has a label. **Every float in a
  spec carries `#[reflect(@Unit::...)]`** (`every_number_states_its_unit`),
  which sets its suffix and step; radians are shown in degrees. A variant
  switched to is built from its fields' `Default`s in the type registry, so
  every spec has a `Default` and `#[reflect(Default)]`, and what a switch or a
  cleared option put down is kept per weapon in `FormMemory` for the session.
- **A rename can carry into the loadouts.** It is staged in the draft (so undo
  takes it back) and written to every pack's `loadouts.toml` only after the
  weapons save. Rename and delete list what names the key: loadouts and the
  open map's pickups and creeps (`FeatureTrait::weapons_named`); blueprints on disk are not
  read.

## The developer console

An egui window in every mode ([`src/game/console_window.rs`](src/game/console_window.rs)): the log
of what was typed and answered, a text field and a Send button. `Action::Console` opens and closes
it in every mode and state, and has no default binding; it is heard over any text field, the
console's own included, and over the Settings window (`Action::OVER_ANY_FIELD`). The window's close
button closes it too. `Enter` sends, and the up and down arrows bring back lines sent before.
`Escape` closes it while its field has the keyboard, and in Play without it too; in an editor an
`Escape` elsewhere is a tool's. **A line goes to the authority**: this game while solo, the server
while a client, the host's own window included. One typed while a client is not connected is
refused in the window. Every change of `NetRole`, every connection and every `LinkLost` (a kick
among them) is logged in the window as it happens (`log_the_link`), so the log says where each
line went. In Play it frees the mouse (`MouseHeld::console`). The
field's row is an `egui::Panel` laid out before the log, as the server browser's controls are
(`the_window_keeps_its_height`). A `PlateButton` under any egui area ignores a click, and the main
menu's `Blocker` is up while the console is open.

**A command is a row in `COMMANDS`** ([`src/common/console/mod.rs`](src/common/console/mod.rs)): a
`CommandId`, a name, abbreviations, a `Permission` (`Everyone` or `Host`) and its `Arg`s, each a
name, an `ArgType` (`Int`, `Float`, `Text`, `Bool`, `Time`, `Map`, `Player`, or `Choice` of a fixed list), whether it is
positional, and a default written as it would be typed (none means required). Its summary,
description and each argument's description are lang strings under `console.commands.{name}`;
`every_command_is_described_and_readable` fails for a missing one. `help` prints `table`, and
`help {command}` prints `Command::help`; both pad columns with spaces, so the log is drawn in a
fixed-pitch font.

**How a line is read** ([`parse.rs`](src/common/console/parse.rs)): spaces part it into words,
except inside double quotes, where `\"` and `\\` are a quote and a backslash. The first word is
the command. A later word is `name:value` when what comes before its first colon is the name of
one of the command's arguments (ASCII letters and digits, starting with a letter) and no quote came
before that colon. Any other word with a colon is refused as naming an unknown argument, except by
a command with a positional `Map` argument, which takes it as a bare value, colon and all, so
`default:arena` reaches it whole; there, when the bare values are more than the positionals take
and one was a word with a colon, it is refused as an unknown argument. Other words are bare
values, which go, in order, to the positional arguments not given by name. A keyword argument is given only by name, and each
argument at most once. A value that starts with `[` is a list, `[a, b, c]`: items are parted by
commas, and an item with a space, a comma or a bracket in it is quoted. Only a `Player` argument
takes a list, and it always may: its value is a `Vec<PlayerArg>`, one long for a single name.
`@me` is whoever typed the line and `@all` every player; any other value starting with `@` is
refused. A `Time` is hours, minutes and seconds, each at most once and in that order (`4s`, `3m44s`,
`1h`, `2h40s`; only the seconds may have a fraction), read into seconds by `seconds_of` and
written back by `time_text`.

**The authority answers every line but `help`** ([`src/game/console.rs`](src/game/console.rs)).
The window parses first, so a mistyped line is refused in its own language with no round trip,
then sends the text as a `ConsoleLine` on `ControlChannel`. The server parses it again, and
`decide`, which matches `CommandId` with no catch-all arm, turns it into a `Deed` or a refusal.
The answer is a `Reply`, an enum worded by the machine that shows it, sent to the sender alone
(`Answer::to`). From each client it takes at most `BURST_LINES` (10) lines in any `BURST_SECONDS`
(5 s); the rest are dropped, and the client is sent `Reply::TooFast` once. **The host** is the player at a solo game or the `HostLink` of a hosted server;
a dedicated server has none. **An operator** (see "Operators and bans") may use every host
command; "host only" below means the host or an operator. A player is named by their `Standing`'s name, else their settings'
name, matched without regard to case; two people with one name are refused as ambiguous, and
somebody unnamed is reached only by `@me` or `@all`. A command with several players is answered
player by player, each named once (`targets`), with a `Reply` each. Somebody only `@all` brought
in is passed over without a reply where the command does not apply to them (a dead body, a bot to
kick).

- **`kill user method:damage|explode`**: anybody may name themself, the host anybody. It marks the
  body `Condemned`, and `suicide` or `explode_yourself` answers that on the next tick with a
  `Kill`, credited to the player for their own and to the map for the host's.
- **`noclip user enabled`**, host only: sets `Condition::noclip` on each named body, or switches
  it with `enabled` left out (a bool whose default is empty is `Value::Unset` when left out, read
  by `Invocation::maybe_bool`; usage brackets an argument with a default). A bot is refused, since
  its steering would fly it off along its aim. `step` then flies the body
  along its aim, pitch included, at `NOCLIP_SPEED` (`fly`), with no collision, gravity or
  knockback, before the duck, so a crouch inside a wall does not stick; triggers and prop
  colliders that hurt pass it over. `Condition` is replicated, so a client predicts its own flight; a new body starts
  without it. Turned off inside a wall, the next step's `depenetrate` puts the body out.
- **`bots_enabled enabled`**, **`bot_skill skill`** (`bs`), **`bot_fill enabled`**,
  **`bot_only_matches enabled`**, **`server_name name`** and **`server_motd motd`**, host only:
  set the Server tab's setting of the same name in `server.toml` (a `Setting`, applied to
  `RoundSettings` or `ServerListing`). So do **`discoverable enabled`**, **`frag_limit frags`**
  (0 is no limit), **`round_time_limit time`** (`0s` is no limit), **`round_pre time`**,
  **`round_post time`**, **`round_time_between time`** and **`respawn_time time`**; a length changed
  while its phase runs takes effect the next time the phase starts. An `enabled` is
  `ArgType::Bool`: `on`, `off`, `true`, `false`, `yes`, `no`, `enabled`, `disabled`, `1` or `0`.
  A skill change rolls every bot's mind again
  (`reroll_for_the_skill`). A hosted server sends the change to its host's window as a
  `SettingChanged`, which the window applies, so the Server tab shows it and its file is written as
  for an edit there; a solo game's own change is written the same way, and a dedicated server
  writes nothing.
- **`round_start`**, **`round_end`** and **`round_skip`**, host only: write a `RoundControl`,
  which `match_cycle::obey_round_controls` acts on. Start ends the pre-game at once, without
  waiting for a person or `HoldThePreGame`, and nobody coming or going restarts that match
  (`Cycle::forced`). End goes from a live round to the post-game, as a limit does. Skip does too,
  with the post-game and the time between rounds lasting no time (`Cycle::skip_the_wait`), so the
  winners are named and the match counts as completed, a dedicated server opens its next map and
  the next pre-game starts; in the post-game or between rounds it ends what is left. Each is refused in a phase it does not apply
  to, and outside Play. End and skip count the round as finished (`RoundHistory::run_out`).
- **`map_allow add|remove map`**, **`map_deny add|remove map`** and **`map_next map`**, host
  only: a dedicated server's rotation, refused elsewhere (`Reply::NoRotation`). `decide` passes a
  `RotationRequest` on, and `rotation::answer_rotation_requests` edits `Rotation` and replies. A
  map is `name`, for the highest pack with one that is not denied, or `pack:name`
  (`config::MapId`). Adding a map to the allow list takes off every deny entry naming it; adding
  one to the deny list takes off the allow entries that play that file, and the reply lists the rotation as it now stands. `map_next`
  may name any map, denied or not; it is opened at the next change of map, and the rotation goes
  on after the map before it. Nothing is written to the config file.
- **`kick user`**, host only: writes a `Kick` ([`src/common/kick.rs`](src/common/kick.rs)). The
  client is sent a `KickReason`, and 0.3 s later its link is given `Disconnected`, on which
  Lightyear despawns its body, and despawned; the client reports it as a lost link. Netcode finds
  a client by its link entity, so it hears no more from a kicked one and frees the slot at its
  3 s timeout.
- **`op user level`**, **`deop user`**, **`ban user reason`** and **`unban user`**, host only: edit
  the operator and ban lists. `user` is `Text`, not `Player`, since the user need not be connected.
  **The lists know people by their account on a server whose auth is active, else by their
  settings name** (`live_config::Who`, `kick::who_is`), never the scoreboard's, which deals a blank
  name one from the bot pool. A typed name is, in order, a connected person's, an entry's in either
  list (on an auth server, one from its service), else on an auth server the service's public
  lookup (`GET {url}/api/users?name=`): the line is answered `Reply::LookingUp` and decided again
  when the service replies (`Lookup`). A reply names an account with its id.
  Nobody may give a level at or above their own, nor `deop` or `ban` somebody at or above it (the
  host is `HOST_LEVEL`, 0, above level 1). `ban` is forever, records the sender's level as
  `by_level`, and kicks every connected client of that name with `KickReason::Banned`, whose reason
  the client shows; `unban` lifts every ban, and needs the highest `by_level` among them (level 1
  for a ban written without one). A solo game has no lists, and answers `Reply::NoLiveConfig`.

### Operators and bans

[`src/common/live_config.rs`](src/common/live_config.rs): `server-operators.toml` and
`server-bans.toml` in the `LiveConfig` folder, which a server has and a solo game does not: the
write folder on a server the app binary hosts (`KeepLiveLists`, so a test that hosts writes
nothing), `live_dir` (else the write folder) on a dedicated one. Kept apart
from the server's settings because these are read while the server runs: the operators once a
frame in which console lines arrive, the bans as a client's settings arrive and on each
connection request (parsed again only when the file's modified time or size changes). **A change
is written at once**, through `toml_edit` so comments and unknown keys survive, under a
`{file}.lock` that spans the read and the write, since servers may share the folder, and through a
file beside it named for the process and write, renamed into place, before the command is
answered; a file that does not read as its structs is refused rather than written over. A file
that will not read is warned about once until it reads again (`WarnOnce`). The server writes each file
as its commented example at startup if it is missing. Each is a `[[users]]` list of `name`,
`issuer` and `id`: on a server whose auth is active an entry matches by `issuer` and `id` alone,
and one without an `issuer` matches nobody; on any other server every entry matches by `name`
(without regard to case). Writing an account's entry fills in all three, and an account that
connects under a new name has it written into its entries (`refresh_listed_names`). An operator
has a `level` (1 highest, 3 lowest) and a banned user `bans`, each a `reason` and an `until` (Unix
seconds or `"forever"`). **A banned user is refused before they connect**: a client's netcode id
is a hash (`name_hash`, the top 32 bits) over random bits (`client_id_for`), of its account id
where it knows the server's service and has an account there (`join::NetcodeKey`, from
`KnownAuth`, which the server browser and every hello fill in), else of its name; `BanGate`,
Lightyear's connection request hook on the server's `NetcodeServer`, refuses a hash in force with
no reason given, hashing ids on an auth server and names elsewhere. The id is the client's claim,
so `refuse_the_banned` checks again, with the ban's reason, as a client's settings arrive or on an
auth server as its account is verified, before it is admitted.

**No name starts with `@`.** The server kicks a client whose settings name does
(`refuse_reserved_names`, `KickReason::ReservedName`), the Settings window and onboarding strip it
as it is typed, and a saved name loses it as the settings are read.

## Credits

[`src/common/attribution.rs`](src/common/attribution.rs) lists a pack's files
under a folder (native only, as the icon grid is; a browser build will read a
manifest) and reads `attribution.txt`, one `Key: Value` per line.
**Music** ([`src/common/music.rs`](src/common/music.rs), `MusicLibrary`) is
`music/{file}.{ext}`, credited to nobody, or every sound file in
`music/{folder}/` credited by that folder's `attribution.txt`, whatever the
files are named; a file that is not `Key: Value` lines with a known key is
kept as text and shown word for word. **Fonts**
([`src/common/pack_fonts.rs`](src/common/pack_fonts.rs), `PackFonts`) are
`fonts/{folder}/` with an `attribution.txt` naming its face, and each is an
egui family of its own (`fonts::family`); `every_shipped_font_is_attributed`
fails for a shipped font folder without one. `credits::credits` draws
Grackle's own credit, the music and the fonts into any `Ui`; Settings shows
it on its **Attribution** page, and its **Fonts** page draws a sample in each
font.

**A map names its music** (`MapMetadata::music`, the Metadata tab): tracks by
their path within a pack (`music/Pump/Pump.mp3`), so any pack's copy answers.
The authority picks from that list and sends a `MusicCue`, never while only
bots play (a person joining restarts the match, and the music with it)
([`src/game/soundtrack.rs`](src/game/soundtrack.rs)) on `ControlChannel`: one
with under five seconds of the pre-game left, played over anything, and one each
time somebody new comes within one frag of the limit, never the opening track,
played only where nothing is playing — each machine's own question, since the
server cannot hear a client. A machine whose packs lack the track plays
nothing; nothing checks or sends tracks yet. Volumes and **mute music on LAN**
are `PlayerSettings::sound` (Settings → **Sound**), the mute on by default:
a client is on a local network when its server is at a loopback, private or
link-local address, or it named a `.local` host. A host is never muted, since
it may be the machine on the room's speakers. Bevy plays
MP3, FLAC and WAV through the features named in `Cargo.toml`, Ogg Vorbis by
default; an Opus file is listed but will not decode. **A pack's sounds are Ogg Vorbis** (q9, about 320 kbps stereo,
resampled to 48 kHz at most), encoded by `scripts/encode_sounds.sh` beside the original they came from; an
original over 1 MB is named in its folder's `.gitignore`. Adding one is in
[documentation/sounds.md](documentation/sounds.md). Where one place holds a sound in several formats, the one earliest
in `SOUND_EXTENSIONS` (Ogg first) is the track (`music::one_format_each`).

## Editing a material

`AppMode::Material` ([`src/material/`](src/material/)) is
[texture-graph](https://github.com/Zanderwohl/texture-graph)'s editor —
`texture-graph-editor`, egui panels and nothing else — under Grackle's File,
Edit and Mode menus, editing one `.tgraph` under a pack's `materials/`. What
a material is *for* is [documentation/surfaces.md](documentation/surfaces.md);
rooms paint with them — see "Materials on rooms".

- **The crates track texture-graph's `main`, and it moves with Bevy.**
  Cargo.lock holds the commit; `cargo update -p texture-graph-core` moves
  it. The editor's egui and wgpu must be the ones bevy_egui and Bevy use, or
  its types are not ours, so update the two together.
- **It takes the whole window**, so `AppMode::shows_the_viewports` is false
  for it and the four editor cameras are switched off on entry. A mode that
  shows them switches them back on.
- **`MaterialEditor` is a non-`Send` resource**, because the editor holds its
  host's texture registry as a trait object.
- **Undo is whole-graph snapshots taken when idle**, as the map's is,
  compared as RON text because `Graph` has no `PartialEq`. texture-graph
  queues edits as commands and keeps no history.
- **The panels add their canvas on first draw**, which is housekeeping, not an
  edit. `MaterialEditor::show` adds it on open and restore so a fresh file
  neither reads as changed nor offers an undo that removes the canvas.
- **Previews bake on Bevy's own device**
  ([`src/material/gpu.rs`](src/material/gpu.rs)). bevy_egui only draws
  `Image` assets, so a baked texture is given an invented `AssetId` with no
  `Image` behind it, registered as a weak handle, and a `GpuImage` wrapping
  it is put into `RenderAssets<GpuImage>` after Bevy prepares its own. With
  no asset, nothing in Bevy ever removes the entry; freeing it is ours.
- **The registry is lent per frame**, not owned by the editor, because it
  borrows `EguiContexts`, which also holds bevy_egui's user textures — ask
  for `EguiUserTextures` beside it and Bevy refuses the system at startup.
- **Previews are viewed as `Rgba8UnormSrgb`.** texture-graph stores
  sRGB-encoded bytes in `Rgba8Unorm` (storage writes cannot be sRGB);
  bevy_egui blends in linear space, so drawn as they are every preview is
  washed out, with no error.

## Editing a lang file

`AppMode::Lang` ([`src/lang_editor/`](src/lang_editor/)) edits one
`assets/<pack>/lang/<code>.toml` — from the Mode menu or `--lang-editor` — and
takes the whole window, as the material editor does. A browser on the left
lists every pack's lang files (open, duplicate into a chosen pack, delete
after asking); the rest is the file's dotted keys as a tree, with `en-US`
beside each value.

- **The file is edited through `toml_edit`**, not re-serialized, so an edit
  touches only its own line: order, comments, dotted keys and `[headers]`
  survive. A new key goes at the end of its table; a new table is dotted under
  a dotted one and a header otherwise, landing after its parent's last table.
  `every_shipped_file_survives_a_save_unchanged` pins the round trip.
- **Checked against every pack's `en-US`, merged** (`lang::merged_layer`):
  keys missing from the file, `MISSING <key>` stubs from `ensure_lang`, `{ name }`
  slots that differ (`lang::placeholders_in`, the check
  `every_language_keeps_its_placeholders` makes) and keys `en-US` lacks. An
  `en-US` file is checked against nothing.
- **An array of strings is a list leaf**: a field per entry, `−` on each but
  the last and `+` under them, edited in place so a list written one entry per
  line stays that way. A key's right-click menu turns text into a list of one
  and a list of one back. Its slots are checked as the union over its entries.
- Undo is whole-file text snapshots taken when idle, as the map's is. **Saving
  remerges the strings in force** (`remerge`), so the editor's own labels change
  at once; that is a few small files parsed.

## Materials on rooms

A room names a material per **slot** — floor, walls, ceiling — as
`RoomSurfaces` on its feature, copied onto its entity. `None` draws the
slot's default (`default_material`): a grid ruled on every meter, `grid_gray`
on floors, `orange` on walls and `grid_light` on ceilings. So does a name with
no file behind it; plain white only if the default is missing too. All of
them are one graph, `grid` in `default_materials`. The material editor's own
GPU path draws them ([`src/material/library.rs`](src/material/library.rs),
[`gpu.rs`](src/material/gpu.rs)).

- **Slots are sorted by inward normal**, not by side of the box
  (`RoomSlot::of`), so a room that is not a box sorts the same way. Each slot
  is its own child mesh (`RoomSlotMesh`) under the room's
  `BakedRoomGeometry`; a slot opened up entirely is not baked.
- **Painting is not baking.** `paint_rooms` picks each slot's material every
  frame, so changing a name repaints without rebuilding walls, and a material
  that bakes late — no device yet — arrives on its own.
- **Texture coordinates are world-space**, in tiles of
  `MATERIAL_TILE_METERS`, so a material runs on across neighboring walls and
  does not stretch with the room. The tile size is a stand-in: it belongs to
  the material, which has nowhere to say it yet. A flight of stairs may instead
  run its material along or across itself (`StairsGrain`): `world_surface::Grain`
  projects each face onto its own plane in the flight's axes, so nothing stretches.
- **A material is baked once per name** into a `TILE_TEXELS` tile, as the
  three maps `StandardMaterial` reads — color, glTF-packed
  metallic-roughness, normal — each with a full mip chain, by texture-graph's
  `MaterialMapper`. Sampled trilinear and 16x anisotropic: a wall seen
  edge-on is where tiling shimmers. **Baking is off the main thread**
  (`library::run_bakes`): one at a time on the async compute pool, the files read on the main
  thread and the maps made into assets there when the bake lands, so a picker full of previews
  never holds a frame. A room's slot keeps what it drew until its material lands, and the startup
  screen waits for the queue to empty. Saving one in the material editor makes
  the map bake it again.
- **Color is viewed as sRGB and the other two are not** (`Encoding`).
  texture-graph stores display bytes; metallic-roughness and normals are
  data, and decoding them as color bends every value.
- **Normal maps are flipped in Y** (`FLIP_NORMAL_MAP_Y`): texture-graph's are
  +Y down the image, Bevy's bitangent points up it. Unflipped, every bump is
  lit from the wrong side and nothing errors;
  `texture_graph_normals_face_uphill_on_a_wall` rebuilds a world normal from
  a room mesh's own tangents to decide it. Room meshes carry mikktspace
  tangents for this.
- **Metal reads dark** without an environment map to reflect: the map has
  only its point lights.
- **A material repeats, so it must tile.** Value noise with a lattice period
  equal to its frequency; `every_shipped_material_tiles` checks each shipped
  one's opposite edges on the CPU. The default pack's are written by
  `cargo run --bin default_materials`, like the map template.
- **A slot may name a role instead**, which the map's palette
  ([`src/common/palette.rs`](src/common/palette.rs), in `MapMetadata`)
  resolves by the room's `Side` — so a Mirror's copy comes out in the other
  team's colors with nothing on the copy saying so. A role's name shadows a
  material of the same name. The palette is edited in the Metadata panel; a
  role's name is committed when its field is left, and a renamed or removed
  role leaves the rooms naming it drawing the default. `publish_palette` is the one writer of the
  `Palette` resource; nothing reads `MapMetadata` for it.
- **Every map has `team_grid`** (`palette::TEAM_GRID`), a built-in role that
  paints the grid in each team's color and orange unsided, so a map with no
  art pass still shows whose room is whose, and **`team_brick`**
  (`palette::TEAM_BRICK`), painted brick the same way (`painted_brick_*`, orange
  unsided), **`team_tiles`** (`palette::TEAM_TILES`), glazed tiles the same way
  (`tiles_*`), **`team_linoleum`** (`palette::TEAM_LINOLEUM`), vinyl tiles
  checkered in two shades of each team's color the same way (`linoleum_*`;
  `linoleum_gray` is in no role), **`team_linoleum_large`**
  (`palette::TEAM_LINOLEUM_LARGE`), the same in 500 mm tiles rather than 333
  (`linoleum_large_*`), and **`team_cladding`** (`palette::TEAM_CLADDING`): Red's wooden
  fence, Blue's corrugated steel, Yellow's and Green's stripes, orange stripes
  unsided. A map role of the same name shadows one; `Palette::every_role` is
  what the picker lists, and every material a built-in role names must ship
  (`every_built_in_role_paints_with_shipped_materials`).
- **No palette field is skipped when empty.** It crosses the wire inside the
  settings, with postcard, which cannot read a field left out: a skipped
  field decodes as garbage after it, and `the_settings_survive_the_wire_encoding`
  is what failed.
- **`skybox` is a material with no file** (`sky::SKYBOX`, shadowing a pack
  material of that name): the slot stays a wall — it collides and hides what
  is behind it — but is drawn by `SkyMaterial`
  ([`src/material/sky.rs`](src/material/sky.rs)), colored by the direction
  from the eye alone, so it reads as sky at infinite distance. There is no sky
  anywhere else, and from outside the map every surface is a back face. The
  gradient is the map's `SkyTime` (Metadata panel), stops by elevation mixed
  in **Oklab**, on the CPU in [`src/common/sky.rs`](src/common/sky.rs) for
  previews and tests and again in `sky.wesl`; change one, change both. Sky
  slots are `NotShadowCaster`, so a sun added later can shine in through them,
  and take no decals (`decal::takes_decals`).
- **`pit` is a material with no file too** (`pit::PIT`,
  [`src/material/pit.rs`](src/material/pit.rs)): one unlit black
  `StandardMaterial`, so no light, lightmap or ambient brightens it — the
  bottom of a pit with a kill trigger in it.
- **A slot is picked, not typed** ([`src/material/picker.rs`](src/material/picker.rs)):
  a fixed-width button opening a searchable grid of every pack's `materials/`
  and the palette's roles. A feature's `editor_ui` gets only egui, so
  `publish_choices` leaves the choices in egui's memory, and it reads the
  directories and bakes previews only while a picker is open. The widget is
  [`src/common/picker.rs`](src/common/picker.rs), one `PickerKind` per thing
  picked, its tiles the Library's (`preview_grid`): a `Prop`'s model ([`src/prop/picker.rs`](src/prop/picker.rs), every
  pack's `props/` as thumbnails, badged with the archetype) and a weapon
  pickup's weapon (pictured by its model) use it too.
- **A material is tagged for maps, props or both** by `"maps"` and `"props"` in its `.tgraph`'s
  metadata `tags` ([`src/material/uses.rs`](src/material/uses.rs)); a file with neither is for
  maps, and other tags are kept and ignored. Only the pickers read them — the room slot picker
  offers maps' and a prop material's texture picker props' — so a map or prop already naming a
  material draws it whatever its tags. The material editor's menu bar edits them for the open file
  ("Offered for: Maps, Props"), as an undo step saved with the file; the last box checked cannot
  be unchecked. The default pack's are set by `FOR_PROPS` in `default_materials`.
- **A picked material carries values for its graph's parameters** (`MaterialRef`,
  [`src/common/material_ref.rs`](src/common/material_ref.rs)): a room slot, a palette role's
  side, a path texture and a prop surface's texture each hold a name and `ParamSetting`s, a
  number, an sRGB color or an expression (below), written as the bare name when none is given, so older files read
  unchanged. Under the picker, `params_ui` puts a field per number (a slider in the prop editor), over the
  graph's declared range, and a color button per color; a value equal to the default is not stored. The
  declarations are read from the file by `publish_params`, again after a save. The library keys
  a bake by name and values (`BakeKey`), so two values are two bakes, and binds them into the bake's
  `EvalCtx`. A bake with values that no room slot, path texture or prop surface asks for is
  dropped, queued or baked (`evict_unwanted_bakes`), so dragging a slider leaves one bake behind;
  a new kind of thing drawing such a material is listed there. Joining waits for the library's
  queue to empty, since the manifest lists materials only by file. A label is
  `editor.material_picker.params.{name}`, else the graph's description. A role's own values are the ones a slot naming it draws with. The shipped params:
  `tint`, `brightness`, `band_contrast` (0 to 2: 0 is plain rock, and past 1 only the beds'
  lightness and relief go on from their mean) and `band_thickness` (0.5 to 2 times as thick) on the
  canyon rocks (`bright_angel_sandstone`, `redwall_sandstone` and `muav_limestone`, wall and floor),
`pattern` on their floors (0 to 1: which of five noise fields shapes the terraces, one whole
field at each quarter, so an expression of `x` and `z` breaks up the repeating peaks),
  `brightness` on `desert_sand`, `desert_stripes` and `dirt_path`, `wear` on
  `hardwood_floor_worn` (1 by default, 0 is the fresh floor) and on every vinyl tile floor (0 by
  default; `vinyl_wear`: dulled wax and a yellow film along the traffic, black heel marks, dirt
  packed into the tile edges, chipped corners). A param binds only where texture-graph takes
  one: a Mix's factor, a Wave's input, a ramp stop's color, the output's roughness and metallic.
- **A number parameter may be an expression of the position on the map**
  ([`src/common/varied.rs`](src/common/varied.rs), `varied.wesl`): `=1 + 0.3 * sin(y * 45)`, a
  birdbrain expression of `x`, `y` and `z`, the world position in meters, with angles in degrees.
  A bake is a tile that repeats, so the material is baked at levels of each such parameter over its
  declared range (5 for one, 3 × 3 for two, `MOST_AXES` at most) into texture arrays, and the shader
  works the expression out per pixel on a stack machine and blends the levels either side. The
  value is clamped to the declared range; where there is none (a division by zero) the graph's
  default is drawn. `BakeKey` holds which parameters vary and not how, so a changed expression
  needs no bake, and two expressions of one parameter share one (`Sheet`). One material's array is
  about 20 MiB for one parameter and 36 MiB for two, beside its usual 4 MiB. An expression reading no position
  is a plain number. Text, tuples and random functions are refused, and the map's variables are not
  read. A prop draws one that reads a position at the default. A new birdbrain function is a case in
  `varied.wesl` and in `the_shader_agrees_with_birdbrain`, which runs each on the GPU.
- **A Material feature** (`MapMaterial`, [`src/editor/map_material.rs`](src/editor/map_material.rs), beside
  Variables in the toolbar) sets a pack material's parameters once, under the feature's own name, for
  the features below it to pick. Its name may be a pack material's or a role's, which it then shadows
  for the features below it only, a role's own materials included; it is always based on a pack's
  material, so one shadowing `brick` may be based on `brick`. Values stored on a consumer do not
  count, and its parameter fields are hidden. The picker offers only those above the feature being
  edited, outlined in orange. `FeatureTimeline::hand_out_materials`, run by `sync_entities` after any
  change or a palette edit, copies what each painted feature can draw of the definitions above it into its `defined_above`
  (`RoomSurfaces::defined`, `PathTextureSpec::defined`, not saved), which `Palette::resolve` reads
  first, so an edit repaints and never rebuilds a room. A new feature that draws a material answers
  `painted`, `painted_mut`, `defined_above` and `defined_above_mut`. Renaming one carries into what names
  it below, a trigger's kept materials (`kept_materials_mut`) included, and it stays above what is painted
  with it, through a role too. A role's own material is the palette's, not the feature's, so renaming a
  definition that shadowed one stops the shadowing.
- **Sent to clients by name.** The manifest lists every material a map is painted with (see "The
  server's files reach its clients"); a client still without the file draws that slot as the default.

## Decals

Marks on the map's surface ([`src/common/decal.rs`](src/common/decal.rs),
[`src/game/decal.rs`](src/game/decal.rs), [documentation/decals.md](documentation/decals.md)).
**Not Bevy's decals**: `ClusteredDecal` is off on Metal and in browsers, and `ForwardDecal`
needs a depth prepass on every camera and paints bodies. A decal is a box cut out of the baked
`world_surface` faces it covers, one `DecalPiece` mesh per room, each `DecalPieceOf` its root
and `PaintedOn` its room's `BakedRoomGeometry` (both `linked_spawn`), with `UV_1` from the
room's lightmap chart. A root marked `Uncut` is cut next frame; a room rebaked in place recuts
the lasting decals on it and drops the transient ones.

- **A slot whose material refuses decals is left out of the cut** — sky, so far
  (`decal::takes_decals`). `TakesDecals` on each `BakedRoomGeometry` notes which slots take
  them, written only when it differs; a change recuts every decal on that room, transient ones
  included. A mark whose ray first meets a refusing face is never made (`surface_hit`), so it
  takes no place in a transient ring.
- **Three lifetimes, one marker each**: `MapDecal` (an `EditorDecal` feature: a picture under a
  pack's `decals/`, pressed along its `-Z`), `Spray` (its owner's connection, and cleared on leaving Play) and `Transient`
  (bullet holes, scorch and blood: a ring per kind capped by this machine's `PlayerSettings::debris`, fading out over their last
  seconds, cleared on entering and leaving Play).
- **Transient marks are drawn, not sent**: every machine places them from the `Effect`s and
  `DamageDealt`s it already gets. They are `AlphaMode::Multiply` and unlit, so they take no
  light and overlap in any order; sprays and map decals blend, lit by their room's lightmap
  (`light_decals`, as `put_slots_on_the_sheet` does walls).
- **Sprays** ([`src/game/spray.rs`](src/game/spray.rs)): a client paints a 512×512 picture (a
  disk in its HUD color, its name in black, "Player" when blank) and sends it as a PNG; the server
  numbers each link's owner (`SprayOwner`, the host is 0) and relays every picture. `Y` places a
  replicated `SprayAt` on the authority; on a server it is `SprayedBy` its link, so a
  disconnect despawns it. There is no way to pick another picture yet.
- **Their pipelines are compiled at startup** (`warm_up_decals`), drawn for a few frames by the
  shared warm-up cameras in [`src/game/warm_up.rs`](src/game/warm_up.rs): one per kind of view
  that draws the world (play, orthographic editor viewport, forward camera). A material added
  later must join it, and a view setting added to one of those cameras must be added there, or
  the first draw is a hitch.
- The pictures are SVGs in `assets/default/decals/svg/`, rasterized by
  `cargo run --bin decal_images`; a decal image gets its mip chain on load (`with_mips`).

## Thumbnails

[`src/prop/thumbnail.rs`](src/prop/thumbnail.rs) photographs a prop whenever
`PropCache` bakes one: a studio of a camera, a key, a fill and a back light,
and the prop's own meshes, all on `render_layers::THUMBNAIL`, rendered to a
256 px image with a transparent background. Nothing else draws that layer and
the map's lights are not on it, so a picture does not depend on what map is
open.

**Framing is solved, not estimated.** For a fixed viewing direction, keeping
a point inside the frame is two linear bounds on where the camera stands, so
`frame` finds the closest position that keeps every vertex inside a fixed
padding — a bounding sphere would leave a long weapon small in a square
picture.

Pictures are cached beside their pack, the picture of
`assets/{pack}/props/{name}.gpp` at `cache/thumbnails/{pack}/props/{name}.png`.
One is reused only while it is no older than its file, so saving in the prop
editor, which re-bakes, re-photographs. A picker asks `Thumbnails::look_on_disk`
first and bakes only on a miss, so browsing a pack does not keep every prop's
meshes alive. A model the server sent has no file and
is photographed into memory only. Reading and writing run on the IO pool, and
the cache is native-only. Lighting or framing changes do not invalidate it:
delete `cache/` after touching either.

Three things there fail silently:

- **One sitting at a time.** Every studio is on the same layer, so two up at
  once photograph each other's props.
- **The studio's root is on the thumbnail layer**, which is what the prop
  editor's hiding rule reads: it leaves alone any root no viewport draws.
  Without that, every picture taken in that mode is empty.
- **A picture that is all one color, or that never comes back, is
  retaken**, because pipelines compile in the background and a capture can
  be dropped. After about ten seconds the prop is given up on until the next
  bake.

`Thumbnails::prop` is the handle; it is kept across a retake, so whatever
shows it updates in place. Nothing shows one yet.

**`cargo run --bin render_prop -- NAME [OUTPUT]`** ([`src/prop/catalog.rs`](src/prop/catalog.rs))
draws a prop with no window to a transparent 1536×2048 PNG: the thumbnail's view across the top, and
under it the six elevations at one shared scale, Front, Top, Right over Back, Bottom, Left as the
prop editor names them. The prop is a name (the user pack first, the default pack last),
`pack:name` or a path; the output is `cache/catalog/{pack}/{name}.png` unless given. `--all` draws
every pack's but `assets/error`'s. It draws one view at a time, the lights moved with the camera,
and steps its own `App` with pipelines compiled synchronously, so a picture never lacks a part.

## Baking before a round

**Entering Play bakes the map first.** `BakeSystems::All`
([`src/tool/bakes.rs`](src/tool/bakes.rs)) runs on `OnEnter(AppMode::Play)`
and `reset_for_play`/`enter_play` are ordered `.after` it, so a round is set up
against a world that has been rebuilt rather than one that is about to be.

It is a **set, not a list of named systems**, for the same reason
`DamageSystems` is one: rooms and then sunlight are baked today, and another
kind — navmesh, material atlases — joins by naming
the set. Name the systems instead and the ordering lives somewhere that does
not know about them, and forgetting one produces no error, just a round that
starts before its world is finished.

The bake is unconditional rather than message-driven, because the case it
exists for is a client: it is handed the server's map and enters Play in the
same breath, and the `CalculateRoomGeometry` that adoption writes is read a
frame later than the round starts. What a missed bake costs is *not* a body
falling through the world — collision is built from the `Room` components, so
the walls are all still there — it is a round played in a map nobody can see.
That is why it is easy to miss.

`bake_room_geometry` is also **no longer gated on `AppMode::Editor`**, unlike
the rest of `BakePlugin`. A map can change while a round is being played; that
is the whole between-round editing feature, and geometry that stopped being
rebuilt the moment somebody pressed F5 would leave the match looking at the map
as it was before the edit. Joining a round therefore bakes twice — once on
adoption, once entering Play — which is the right trade: the message covers a
map arriving mid-round, the set covers one arriving as the round starts.

**A round asked for with its bakes behind waits in the editor**
([`src/tool/round_prep.rs`](src/tool/round_prep.rs)): `F5`, the Mode menu or
`--play` while rooms, sunlight or the nav graph are stale is held back before
`StateTransition`, the bakes are asked for, and a modal shows each one's
progress until they land and the round starts — or Cancel or `Escape` drops
it. Entering Play then finds nothing to do, so the frame never freezes. Only
on the authority: a client follows the
server's mode, and without the plugin entering Play still bakes, blocked.

The actual work is the free function `bake_rooms`, called by both paths, so
that "somebody pressed the button" and "a round is starting" cannot bake
slightly differently.

**Auto-bake** (`RoomBake`, on by default, a checkbox in the Bakes panel)
rebuilds only the rooms a change touches, `ROOMS_PER_FRAME` at a time, so a
big map opens into an editor you can already work in. **Every bake waits
`bake_job::SETTLE_SECONDS` (1 s) after the latest change** before it starts,
so a drag is baked once, when it stops: `RoomBake::last_stale` and
`BackgroundBake`'s pending hash are rewritten on every change, and the wait
counts from them. A load-in (nothing seen yet) and a bake asked for do not
wait. A room's mesh depends on
every room touching it, so a changed box queues itself, whatever touched its
old box and whatever touches its new one — the old box being the one *seen
when last queued*, not the one its mesh was baked from, which a room dragged
before its first bake does not have. Edits jump ahead of a load-in still in
progress. With it on, `CalculateRoomGeometry` only skips the wait (a round
held for its bakes writes it; rebuilding everything at once would stall the
frame the budget protects) and the panel's Bake is grayed out; Clear forgets what was
seen, so it is a rebuild from scratch. Entering Play still bakes everything at
once. The room and stair bake is `BakeSystems::Rooms` in `Update`, and whatever is cut from or
lit on their faces (decals, path textures, sunlight, postcards) runs after that set.

**Sunlight is the second bake** ([`src/tool/sun_bake.rs`](src/tool/sun_bake.rs),
[documentation/sun.md](documentation/sun.md)): a lightmap per room, the light
that comes in through `skybox` surfaces plus the base ambient, ordered after
the room bake in `BakeSystems::All`. A texel is sunlit when the first face
toward the sun is sky ([`src/common/sunlight.rs`](src/common/sunlight.rs)),
cast against the whole map, so light crosses thresholds with nothing to
stitch. It is never incremental — a skylight brightens the corridor beyond it —
and auto-bake waits for the map to be still and for the room bake to settle.
The room bake writes `UV_1` and keeps its faces on `BakedRoomGeometry`; both
chart them with `Atlas::of` ([`src/common/lightmap.rs`](src/common/lightmap.rs)),
and **light is replaced, never dropped**: `SunBake` keeps it by `Room` entity,
which outlives every rebuild of its meshes, and a rebuilt room has its old light
carried onto its new layout (`Atlas::carry_over`) until a bake lands — so F5 on
an unchanged map is free. Only the clear beside the Sunlight button forgets it.
**Every room's light is on one texture, the light sheet** (`LightSheet`), which every
`LitMaterial` binds; a lightmapped mesh's `MeshTag` holds `lightmap::LIGHTMAPPED` and its room's
corner there (`sheet_tag`), and its `UV_1` is in texels from that corner. **Nothing uses Bevy's
`Lightmap`**: on Metal it costs a bind group per entity, made again every frame, which was 7 ms a
frame on a map cut into BSP wall pieces.
The Bakes panel's **Light** section, above the nav graph's, picks a `LightMode`
(`SunBake::mode`, not saved): **Sunlight Bake**, whose auto-bake switch and button sit under the
choice and are grayed out otherwise, **Fullbright** or **Halfbright**, the last two for testing.
Either skips the sun bake: no slot takes a lightmap, the global ambient is the sun or half of it
(never below the map's ambient), nothing that moves is sunlit, and the Sunlight status is
`Skipped`, which a round does not wait for. The light already baked is kept, so going back to
Sunlight Bake puts it back.
Every bake is written to `cache/lightmap/{hash}.bin` and read back by a map
whose snapshot hashes the same, as the nav graph is from `cache/nav/`
([`src/tool/bake_cache.rs`](src/tool/bake_cache.rs)), so a map opens lit. Both
keys are FNV (`common::stable_hash`), never `DefaultHasher`; after changing how
either bakes, bump its `FORMAT`.
The bake runs on the async compute pool from a copy of the faces; entering Play
waits only when the light is stale. Each texel is the base ambient and sky
light plus one bounce gathered every meter (`LitSurface::ambient`); **the sun
itself is not baked**. The lightmap replaces the ambient on walls, so
`GlobalAmbientLight` lights only what moves. **The sun is drawn from a sun map**
([`src/common/sun_map.rs`](src/common/sun_map.rs), [`src/game/sun_map.rs`](src/game/sun_map.rs),
[documentation/lighting.md](documentation/lighting.md)): an orthographic camera
on `render_layers::SUN_MAP` draws the depth, seen from the sun, of every solid
face turned away from it into an image covering the sky faces' footprint, and
every `LitMaterial` ([`src/common/air_lit.rs`](src/common/air_lit.rs)) reads it
per pixel with a soft edge (`sun_visibility` in `air_lit.wesl`). A point outside
the map, or behind a caster, is shade, which matches the old rule that the
first face toward the sun must be sky. **Things that move cast** into a second,
**fine** map drawn every frame 10 m round the view, which holds only them: each
mesh under a `FineShadowCaster` (bodies, corpses, props, a weapon in hand,
projectiles; never the viewmodel) gets a shadow proxy child on
`render_layers::SUN_MAP_FINE`, and the shader multiplies the two maps' answers,
fading the fine one out from 9 to 10 m. Walls, sprays, map decals and path
textures are `LitMaterial` too (`air_lit::map_lit`, which marks them lit by the
map whatever their tag). **Things that move are lit where they stand** ([`src/game/sunlit.rs`](src/game/sunlit.rs)):
each one's meshes carry a `MeshTag` of `LIT_WHERE_IT_STANDS`, and their
`LitMaterial` — body parts, every prop surface, projectiles — adds the sun and
scales its ambient, per pixel, by the bake's `AirLight` (the gather on a 2 m world
lattice), uploaded as a 3D texture (`sunlit::AirMap`) whose texels carry a weight
in `w`, 0 inside a wall, so the filtered light divided by it mixes only air. A plugin that makes one calls `air_lit::ensure`, since those
plugins also stand alone in tests. **Not a `DirectionalLight`**: Bevy applies one to every mesh a camera
draws whatever the mesh's render layers, so it lit every wall unshadowed and
washed the lightmaps out.

**The BSP bake** ([`src/tool/cell_bake.rs`](src/tool/cell_bake.rs), `crates/map_cells`,
[documentation/cell-culling.md](documentation/cell-culling.md)) divides the map's air into convex
cells and works out which see which, so the play camera and the forward camera leave out the walls
no line from them reaches ([`src/game/cell_culling.rs`](src/game/cell_culling.rs)). It has its own
checkbox in the Bakes panel, is keyed by the volumes alone in `cache/cells/`, is sent to clients as
the lightmap is (a dedicated server bakes its own, a hosted one reads its window's), and **nothing waits for it**: without it, or with Settings → Developer → **Use BSP
tree culling** off, everything is drawn. A slot's walls are parted into a `RoomSlotMesh` per set of
cells that sees them (`SlotPiece`, `SeenFrom`), so **a room may have several children of one slot**,
and code that stands up or dresses a slot must not assume one. Culling edits the camera's
`VisibleEntities` after `CheckVisibility`, never an entity's visibility, since other cameras draw the
same meshes. Walls, stairs, paint and placed prop meshes are culled. A placed prop shares one opaque mesh
per material and bone across copies of the same bake (`BakedProp::placed_parts`), so Bevy can
instance them. Each mesh belongs to every cell its world bounds touch (`place_by_bounds`). The server uses the cells to decide which enemy bodies each client is sent (below).

**Postcards are the last bake** ([`src/tool/postcard_bake.rs`](src/tool/postcard_bake.rs)):
photographs of the map rendered at 1152×768 whatever the window's size and halved to 576×384 — the size a card prints its picture at, so nothing resamples it again — with no HUD, one through each
spectator camera at its own vertical field of view and one orthographic from straight above, turned
in 5° steps to whichever angle lets the rooms' and blocks' corners fill the most of the 3:2 frame.
They go to `cache/postcards/{pack}/{map}/` for the map's file, named by `PostcardChoice::file_stem`
(`top.png`, `camera_{order}_{feature}.png`, `camera_{order}_{feature}_copy_{image}.png`, so they
sort as the carousel does once the numbers are read as numbers; in memory and in the picker a
picture is known by `PostcardChoice::key`, which has no order), beside a `hash.txt` naming the hash
they were taken under. A folder whose hash differs is taken again. The hash is FNV over every feature
as saved (`FeatureTimeline::content_hash`), the settings a picture can show
(`SavedMetadata::pictured`, so naming the map or choosing postcards is no miss), the light mode,
so fullbright and halfbright pictures, taken without sunlight, are not taken for sunlit ones, and the folder, so a map
saved somewhere new is photographed there. Pack content is not in
the hash: delete the folder after editing a material. Taken only in the map editor and never while
rolled back, once rooms and sunlight are up to date (or skipped) and the map has been still for the
settle wait, by one camera re-aimed per shot, with spawn-point bodies hidden while it shoots.
**Only the authority takes them**, and sends the chosen ones to clients (below); any machine reads a set already on disk, and the set read or
taken most recently is kept (`CapturedPostcards`), until another replaces it,
and evicted when another map is opened (`FeatureTimeline::adoptions`, bumped by every `adopt`) or
the `NetRole` changes. A set is baked only once its write lands; a write that fails, or a sitting
whose captures never come back, gives up on that hash until the map changes or a bake is asked for.
A map names three for its display in the Metadata tab's **Postcards** section
(`MapMetadata::postcards`, `PostcardChoice`: a built-in, only `Top` so far, or a spectator camera
by feature id and Mirror image), saved in the blueprint without the pictures. Each slot is a picker
one tile wide (`PickerKind::captioned`) offering every postcard the map would have, with its
picture or a gray "Not generated" placeholder (`Choice::placeholder`). Its
own checkbox in the Bakes panel, on by default; a round never waits for it. `PostcardBakePlugin` is
added in `launch.rs`, since it renders.

**The chosen postcards are on the HUD** while nobody is fighting — the pre-game, between rounds,
and while the team picker, the class picker or the pause menu is up ([`src/game/postcards.rs`](src/game/postcards.rs)); when none of those holds they fly out off the bottom (easeInQuart, a quarter second apart, or a tenth when every card leaves or within half a second of the pause menu opening or closing; however many cards, the last sets off at most half a second after the first). Up to
three are laid out tilted — 4° at the tallest to 20° at the smallest, up to 8° more toward the
bottom of the window, never past 30° — in the space left by every visible node marked
`KeptClear` — the pickers' and the pause menu's panels, the scoreboards and the banner's lines. A new piece of
pre-game UI is marked too, or a card may land on it. The kill feed is not: cards draw over the HUD
and under the pickers, since a feed line coming and going moved them. Cards are placed as large as
fit, up to a third of the window high, each as near its zone's anchor as it can be. The cards are
`PrintedPostcards` (below), replaced only as a whole set, and a new set flies in from below the
screen (easeOutQuart, each card a quarter second after the one before, staggered as they fly out), on a clock that moves at most
a twentieth of a second a frame so a hitch slows a flight rather than skipping it; and each card stays one entity
that moves to its place in a new layout (easeInOutQuart), staggered the same way. A layout is redone for every new window
size once the window has held it for 0.3 s — always, so cards a small window had no room for, which
wait below the screen, come back — and, with the window still, when a card stops fitting or what is
kept clear changes while a card waits for room (`lays_out_again`). `PostcardHudPlugin` is added in
`launch.rs` beside the bake.

**A tip is on a card of its own** ([`src/game/liminal_postcards.rs`](src/game/liminal_postcards.rs)):
each machine picks one of `liminal.tips` by a random `u8` (`get_random!`, so 256 tips at most) as
the pre-game and the time between rounds start and each time the tip comes to be wanted up, in its
own language, prints it on the async pool and shows it at the bottom middle, tilted a little;
nothing is sent. The tip is up when the map's cards are and also, alone, while Settings is up
(`Wanted`). Cards are laid out
in order of priority, each kept off those before it and taking the first of its zones (`Spot`)
still free with room: the map's first two, the tip, then the map's third. A zone is data in
`ZONES`; the tip's are the bottom middle in the bottom half, then the same anywhere. Two cards may overlap by `OVERLAP` (5%) of the narrower one's width,
which stays inside their margins. **The stats card** is another of this machine's own: this player's totals on the map from
`stats.toml` (`career::map_totals`, every version of the map added together, the map named as
`career` files it), read and typed on the IO pool at the same moments the tip is picked, and
not printed where the player has never played the map or no `StatsPath` exists. It is up when the
map's cards are, last in priority, at the upper right, else the right (`Spot::Stats`).
`typed_postcard` types it in `TYPEWRITER_FONT` (Special Elite) on a fixed pitch, the widest
ASCII character the card uses, with each value at the first tab stop (every four cells) past the longest
label and the heading overstruck with underscores. A new card of this machine's own is a field of
`LiminalPostcards`, a `Spot` and a place in `shown_cards`.

**A card is printed, not drawn** ([`src/common/postcard_print.rs`](src/common/postcard_print.rs)):
`Postcard::blank` is 768×512 grained off-white paper, and `print` presses any picture into an
`Area` of it as a layer, desaturated a little, speckled, unevenly inked and multiplied onto what is
there, so the paper shows through every layer and ink is never black. `postcard` is the usual card:
the `outline` layer, then a 3:2 picture an eighth of the card in from every side. `text_postcard`
prints a `TextCard` instead, a heading and a body in `TEXT_FONT` (Nova Round), each wrapped and
shrunk to fit its area inside those margins (`text_layer`). The noise is a
hash of each pixel's place and the layer's number, so every machine prints the same card.

**The authority prints the cards and sends them** ([`src/common/postcard_sync.rs`](src/common/postcard_sync.rs)):
whenever its kept set or the choice changes it prints the chosen postcards on the async compute pool,
a task per card (a fifth of a second a card unoptimized; the paper and outline, the same on every
card, are printed once), and keeps them as `PrintedPostcards` once every card is done, their PNGs
as `PostcardFiles`. Resource sync lists each PNG in the manifest as `postcards/{slot}_{hash}.png`
(`ResourceKind::Postcard`, a generated file as a lightmap is, so never in a lock or a kept copy),
so a client fetches them in chunks with every other file it lacks, into `downloads/objects/`,
before its joining screen ends. Once the server's files are mounted the client reads and decodes
the cards on the pool in slot order, refusing one over 4 MiB or not 768×512, replaces its
`PrintedPostcards` once all are decoded, and drops them when its role changes. A client prints
nothing and its HUD never shows its own disk's pictures.

**Every bake reports the same way**
([`src/tool/bake_job.rs`](src/tool/bake_job.rs)): a `BakeStatus` per
`BakeKind` in the `BakeProgress` resource — a state (up to date, stale,
waiting, baking), whether auto-bake is on, items completed of items
scheduled, and what it is working on — written by the bake itself each frame,
so a panel draws any bake without knowing which it is. A bake of the whole
map in the background is a `BakeJob` run by `BackgroundBake`, which owns the
hash, the settle delay, the one-at-a-time rule and the wait at round start.
The job is stepped an item at a time: on native straight through, sending its
progress back over a channel every `CHUNK`; on wasm, where the pool runs a
task in one go on the main thread, in chunks of `CHUNK` sent out again each
frame, which is what spreads it across frames. Rooms are not a
`BakeJob`: they are incremental and build meshes on the main thread, and
report their queue instead.

## What a body is drawn as

Three volumes, and they are kept apart on purpose — the movement hull, the
hitboxes and the bones are covered in
[`src/common/hitbox.rs`](src/common/hitbox.rs). As in TF2, only the head box
matters to damage, and it is **wherever the head is**: built on the tick from
the same layers the body is drawn in (animator, claims, look, stack), so
looking down, a lean or a taunt moves the headshot with the head. The body box
is the hull and never moves. The mesh is a fourth, and it is
the only one that is authoritative about nothing: it is built from the bones
and nothing tests against it.

One child entity per bone, carrying that bone's mesh, placed by that bone
([`src/game/body_mesh.rs`](src/game/body_mesh.rs)). Rigid parenting — a
shoulder does not stretch, and two parts meeting at a joint interpenetrate.
That is a first cut, and the shape of it is what a skinned version wants:
vertices are authored in bone space in
[`src/common/skeleton/mesh.rs`](src/common/skeleton/mesh.rs), so warping them
across a joint later replaces the placing system and leaves the geometry alone.

The geometry itself is quads built by hand
([`src/common/mesh.rs`](src/common/mesh.rs)) rather than Bevy primitives,
because two `Cuboid`s meeting at a knee are two closed surfaces with no shared
edge to sew. Everything is built from **rings** — a closed loop of points
across a shape — so a limb is a stack of cross-sections, and welding two parts
later means sharing a ring rather than rewriting a shape. Winding is
counter-clockwise seen from outside, everywhere; get it backwards and a part is
not missing, it is inside out.

**Nothing outside the rig's builder names a bone.** A `Skeleton` publishes its
`Anatomy` ([`src/common/skeleton/anatomy.rs`](src/common/skeleton/anatomy.rs)):
its limbs by the names clips use, the feet it plants and at what phase, the two
hands, the bone a weapon hangs from, the head, the look shares, the viewmodel's
bones, a region per bone, and leg, arm and hip in meters. Clips, the grip, hats,
hitboxes, the viewmodel, the look pass, foot planting and the ragdoll all ask
it, so a rig of another shape is a new builder; see
[documentation/rigs.md](documentation/rigs.md). **A pose is stored by bone
index** in its rig's `BoneLayout` (the rig's bone names in its parents-first
order, interned per distinct list, so every build of a rig shares one); a
skeleton reads and writes it through `Skeleton::joint`/`set_joint`, which do no
name lookup. Name lookups (`Skeleton::index_of`, `Pose::joint`) are hashed, for
authoring and seeds. A pose built by name with no rig keeps those joints by
name until a rig lays it out, so one pose still fits every build.

A bone's shape is a `Profile`: a handful of rings down its length, each a
multiplier on the bone's own thickness. So nothing here is a second opinion
about how big a body is — `girth` and `belly` already differ per class, and a
new class is a few lengths rather than a model somebody authored. Meshes are
cached per build, not per body, which is what makes the sixty-body animation
grid ten meshes; materials are cached per color, `BodyTint` overriding the
default on a body that wants its own.

**Hitboxes are asked for, not handed out.** Every rig gets a `Gait`, because
every body has a stride, but `Hitboxes` come from `#[require(Hitboxes)]` on the
markers that mean *this is a real body*: `Player`, `CarouselBody` and
`AnimationDisplayMarker`. A `SpawnPoint` carries none of them — its body is
a drawing of the space a body needs, so it is green, has no animator, has no
hit volumes, and is hidden while playing rather than left for a spawning player
to materialise inside.

One trap when a feature stands up a body: `apply_to_entity` runs on **every**
edit, and re-inserting a `Skeleton` reads as a changed one, so a plain `insert`
throws the mesh away and rebuilds it on every frame of a drag. Insert the rig
with `insert_if_new` and let the edit change only what it actually changes.

Every editor system is gated with `.run_if(in_state(AppMode::Editor))` at its
`add_systems` call, and `EditorInputPlugin` is gated too so the resources every
tool reads go quiet in Play. **Two systems are deliberately not gated**:
`FeatureTimeline::sync_entities` and `handle_edits` keep running while playing,
which is what lets a map edit land mid-match. If you add an editor system,
gate it; if you add something the game needs to see, do not.

**Physics runs on `FixedUpdate` at 64 Hz**, and the split across three
schedules is deliberate:

| Schedule | What runs there | Why |
| --- | --- | --- |
| `BeforeFixedMainLoop` | `gather_input`, `gather_aim` | Aim at 64 Hz is latency you can feel; input gathered here reaches the same frame's steps. |
| `FixedUpdate` | `step_player`, collision rebuild | Everything deciding where a body ends up, so the same inputs give the same trajectory at any frame rate. |
| `AfterFixedMainLoop` | `sample_states`, `interpolate_bodies`, `place_camera` | Draws between steps, so 64 Hz does not visibly step on a 144 Hz display; a body a client does not predict is drawn from its `StateBuffer` instead. |

**A tick runs in phases** ([`src/game/phases.rs`](src/game/phases.rs)), sets chained in
`FixedUpdate`, and a system joins a phase rather than naming the systems it must follow:

| Phase | What is in it |
| --- | --- |
| `TickSystems::Prepare` | The collision rebuild, `collide_with_props`, conditions and taunts ending, bot seats retired. |
| `TickSystems::Move` | `step_player`. |
| `TickSystems::Pose` | The animation clock, strides, `follow_stance`, `update_hitboxes`, `record_hitboxes`. |
| `TickSystems::Act` | Switching, sights, barrels, reloads, `pull_trigger`, `announce_shots`, sprays, laser dots. |
| `DamageSystems::Deal`, `Apply`, `Resolve` | See "Damage, weapons and projectiles". |
| `TickSystems::React` | Corpses shoved, stepped and retired; bots' `sense`, `think` and `fight`. |

The phases carry no run conditions: a system's side is still its `NetSystems` set. Order inside a
phase is still a named `.after`. In `Update`, `AnimationSystems::Start` (recoil, reloads,
flinches, a hovered portrait's taunt) runs before `AnimationSystems::Pose` (the pose chain, from
`describe_player_bodies` to `commit_poses`), and whatever a shot lights follows `Start`. A plugin
that uses a phase calls `phases::ensure`, since plugins stand alone in tests.
`report_ambiguities` (ignored, in `src/server/tests.rs`) lists, per schedule, every pair of
Grackle systems whose access conflicts and whose order nothing states; run it with
`--ignored --nocapture` after adding systems.

Two rules that follow, and both are easy to break by accident:

- **Never read `ButtonInput` from `FixedUpdate`.** It is cleared once per
  frame while `FixedUpdate` runs zero, one or several times, so edges get
  double-counted on a slow frame and dropped on a fast one. Latch into
  `InputLatch` in `gather_input` and let the tick take it.
- **Physics writes `PhysicsBody`, never `Transform`.** `interpolate_bodies`
  owns `Transform.translation`; writing it from a step would be overwritten and
  would skip interpolation. `face_bodies` owns `Transform.rotation`, for every
  body, from `Player.yaw` or the buffered yaw.

`PlayerInput` is the seam prediction will need when it comes back: the step is
a function of `(state, input, fixed dt)`, so a client and a server fed the same
values reach the same position. Keep it that way — a step that reads the
keyboard, the wall clock, or an RNG directly cannot be reconciled. Nothing
predicts today; see "One rule" below.

**`PlayerInput` is a component on the body, not a resource**, and that is what
makes the step a function of one body's inputs rather than of whatever the
last writer said. A server steps every player in the same tick from a
different set of inputs; a global input would walk them all the same way.
`Player` requires it, so no body can exist without one.

Two consequences worth knowing:

- **Aim travels in the input, and nowhere else.** `gather_aim` accumulates
  `yaw`/`pitch` onto the latch and the step copies them onto the body — or
  follows them only as far as a taunt's `turning` allows, since the step is
  the one writer of `Player.yaw` and the rate limit is state plus input. Facing
  decides which way "forward" is, so a server handed movement without aim walks
  the body the wrong way. Nothing writes a body's rotation from the mouse — the
  view is a separate entity aimed straight from the latch, which is what keeps
  looking around instant without giving a body's rotation two writers.
- **`LocalPlayer` marks the one body this machine's view follows.** Everything
  that reads a keyboard or a mouse looks for it and nothing else; a system
  querying `With<Player>` would steer every body in the world at once.

### Three clocks, and what consumes an edge

Input crosses two clock boundaries and each has its own home:

| Where | What lives there |
| --- | --- |
| `InputLatch` (resource) | What this machine's keyboard has said since the last tick. A fact about the peripherals, not about a body, so it outlives every body — which is why `reset_for_play` clears it. |
| `Inputs` = `ActionState<PlayerInput>` (component) | What *this tick* asked one body to do. Written by `write_client_inputs`, buffered and sent by Lightyear, replayed by rollback. |
| `Player`, `PhysicsBody`, `Stance` | What the step made of it. |

**The latch is seeded from the body, not left at zero.** A body knows its
facing before this machine does — from a spawn point on a host, from the server
on a client — and the latch is both what the view is aimed from and what the
next tick sends. `aim_the_view_at_our_body` copies `Player.yaw`/`pitch` across
on `Added<LocalPlayer>`, which covers a fresh round, a respawn and a client
being handed a body without any of them knowing about the others.

It runs in **`PreUpdate`**, and that is the only place early enough. The body
is created by a command in `Update`, so the mark lands at the end of that
frame; `write_client_inputs` runs in the fixed loop of the *next* frame, before
`Update` gets another turn. Seed any later and the latch's zero is copied onto
the body first — a spawn point's facing thrown away by the very input meant to
carry it.

**`write_client_inputs` is the only place an edge is consumed.** It runs in
`FixedPreUpdate` inside Lightyear's `WriteClientInputs` set, copies the latch
onto the local body's `Inputs`, and clears `jump`, `attack` and `select` from
the latch. **In a frame of several ticks the press goes to the last one**, and the
earlier ticks carry what is held and no press: a frame's ticks are sent together
when it ends, so after a long frame the server has already run the first. Level fields — movement, sprint, aim — are carried across, since
`gather_input` reassigns them every frame and the latest reading is the right
one.

**Nothing downstream may consume what it reads.** `step_player`, `pull_trigger`
and `select_weapons` take `&Inputs`, never `&mut`. Rollback replays a tick from
its buffered input, so a step that took the jump out of it would replay as a
step that never jumped — and the symptom is not an error, it is a body that
lands somewhere slightly different every time the connection hiccups. That is
also why `select_weapons` selects rather than takes: selecting the slot already
held is not a second switch, so replaying it changes nothing.
`replaying_a_tick_reads_the_same_input_again` is the test that pins it.

`Inputs` is Lightyear's `ActionState` used directly as the storage rather than
a `PlayerInput` of our own kept beside it. The alternative is a bridge that has
to be exactly right about *when* it copies, and rollback replays ticks out of
order; one value written and read in place has no such window to get wrong.

One trap when adding a system that wants the local body's `Transform`
alongside the camera's: put `With<Player>` in the filter next to
`With<LocalPlayer>`, redundant as it looks. It is what proves the query
disjoint from the camera's `Without<Player>` one, and without it Bevy refuses
the system at runtime rather than at compile time.

**Rendering, collision and editor picking all come from one surface**
([`src/common/world_surface.rs`](src/common/world_surface.rs)): the boundary of
the union of the rooms, faces pointing into the air, cut with the CSG kernel.
Each room's share is its own walls clipped against every room touching it, so
auto-bake still rebuilds one room at a time. Collision
([`src/game/collision/`](src/game/collision/mod.rs)) stands each face out into
the solid behind it as a hull — never further than that solid goes, or a thin
floor or block would wall off the air beyond it — straight from the rooms rather than from the
baked meshes, so an edit lands without waiting for a bake — and an opening you
can see through is an opening you can walk and shoot through. Because it is a
union, a room wholly inside another adds nothing, and a room's wall inside
another room is gone even where the old rectangle bake kept it. Two collision
operations, and they are not interchangeable:

- `slide` is swept: it stops at the first surface the box would touch, takes
  the part of the move that goes into it out, and goes on, so speed cannot
  tunnel through a wall. What it returns is the **normals** it touched, never
  axes: `Player.ground` is a touched floor no steeper than `WALKABLE`, and
  `against_wall` is anything neither floor nor ceiling. On the ground the walk
  follows the floor and gravity does nothing, which is what lets a body stand
  on a slope without sliding down it. A wall lower than `STEP_HEIGHT` is
  walked up (`step_up`), but only when that gets the body further than the
  plain slide did — otherwise pressing into a real wall hops on the spot.
  A body that was on the ground and did not jump is held to a floor up to
  `STEP_HEIGHT` below it after the move, as Source's `StayOnGround` does, so
  running over a ramp's crest or down a step does not leave the floor.
- `depenetrate` handles the world moving instead of the body: a floor raised
  onto a standing player encloses it having crossed nothing. It prefers escapes
  that land inside a room over shorter ones that do not, because the short way
  out of a floor is downwards, through the map.

**A `Block` is solid where a room is air**
([`src/editor/block.rs`](src/editor/block.rs),
[documentation/blocks.md](documentation/blocks.md)): the map is a sequence of
volumes in timeline order, and a point is air when the last volume containing
it is a room, so a block cuts the rooms before it and a room after it tunnels
back through. It cannot leak — only a room makes air. Where faces coincide the
later volume owns the face. Anything building from the surface asks
`MapVolumes` for the volumes in order, never `Query<&Room>`, whose order is
archetype order; a volume's place is its `VolumeOrder`, a Mirror copy's being
its source's. `Block` is never a `Room`: everything asking for `&Room` means
air.

**Stairs** ([`src/editor/stairs.rs`](src/editor/stairs.rs), geometry in
[`src/common/stairs.rs`](src/common/stairs.rs)) are four `PointRef`s and always level: start and
end give the run seen from above, the width point's level distance off that line the width, and the
ramp runs from the start edge at start's height to the end edge at the height point's, climbing or
descending; no other part of a point is read, so no point can tilt a flight. What collides is the ramp from the start edge
on the base toward the end edge at full height — thick, the solid under it; thin, a slab under
it as deep as what is drawn. It passes through the middle of every tread, so each step is half
above it and half below; the first and last risers are half a step, and for steps the collider
goes flat at the last tread's height halfway along it. A flight is no volume: it cuts nothing, its walls are a `BakedRoomGeometry` of its
own marked `BakedStairs` (painted, lit and decaled as a room's), baked under the room bake's
auto-bake switch and settle wait, while its collider joins `CollisionWorld` straight from the
`Stairs` component, as a room's walls do from `Room`. Collision from the map is
`CollisionWorld::rebuild_map(volumes, stairs)`, which the game, the nav bake and `map_stats` call. The Stairs tool
([`src/tool/stairs.rs`](src/tool/stairs.rs)) is a wizard entry of four points, previewing the
run, the width and then the ramp, and keeps the end and width point level with the start and the height point at least 0.1 m above
it. A selected flight has a handle per point (`src/tool/stairs_drag.rs`): start, end and width move
level at start's height, the height point up and down, staying 0.1 m off start on its side. The steepness
warning is `WALKABLE`, which every class shares.

A `Room` is a prism — a floor plan, not necessarily convex and possibly with
holes, between two heights — and a box is the four-corner case. `EditorRoom`
stands up a box; `FootprintRoom`
([`src/editor/footprint_room.rs`](src/editor/footprint_room.rs),
[documentation/footprint-rooms.md](documentation/footprint-rooms.md)) is a
sketch whose corners are `PointRef`s, each named region one room on a child
entity, every one painted from the feature's one `RoomSurfaces`. Its
**origin** is the first corner drawn (the global origin in a file that names
none), its `y` the floor; every corner naming no feature is an offset from it,
so dragging its handle moves the whole footprint. Anything that needs a feature's rooms asks `FeatureTrait::rooms`,
never its `type_key` or its box. Tools that edit a footprint's own drawing
reach it through `FeatureTrait::footprint`/`footprint_mut` — a typetag trait
object has no `Any` to downcast through. What a drawn chain makes a room is
one rule, `FootprintRoom::add_chain`'s, for a new footprint and an added
chain alike: a region a new line bounds that no room of it already covers.
Ask it for `bounds`, `contains` and `solid` rather than treating it as a box.
`FootprintBlock` ([`src/editor/footprint_block.rs`](src/editor/footprint_block.rs))
is a footprint whose regions stand up as `Block`s rather than rooms, drawn by
the same tool under `Tools::FootprintBlock`, for columns of any floor plan.
**Each room's share is cut relative to its own corner**: the kernel's
tolerance is absolute, and an angled face far enough from the origin is split
by its own plane. The footprint tool, stairs and displacements are the stages
left in [documentation/collision.md](documentation/collision.md).

## What a body does once it is dead

A corpse is a **second entity**, not the same one with its animator taken
away. [`src/game/ragdoll.rs`](src/game/ragdoll.rs) copies the dying body's
pose out and stands its own entity up in it; `reap_the_dead` then removes the
original as it always did. Keeping the same entity would mean everything that
asks the world about players has to ask whether each one is still alive — a
corpse would still have hitboxes, a `PlayerId`, a camera hanging off it and a
health pool at zero waiting to be reaped again.

**The rule is a query, not a marker**: a `Skeleton` and a `Damageable` at
zero. A crate has health and no skeleton, so it vanishes as before; a spawn
point's preview has a skeleton and no health, so nothing can kill it. The
corpse carries the *same* `Skeleton`, so `BodyMeshPlugin` dresses it from the
same cached meshes in the same color — a class's corpse is its own build,
with no second asset anywhere. What it must never carry is a
`SkeletonAnimator`: the solver owns a corpse's `Pose`, and two writers on one
component is a body that lies there playing its idle.

The ordering spans two plugins and nothing in the type system holds it
together: `raise_ragdolls` has to run **before** `reap_the_dead`, because by
the time the body is reaped there is no pose left to copy. Break it and bodies
quietly stop leaving corpses — there is no error. There is a test at the
bottom of `ragdoll.rs` that assembles both plugins for exactly this reason.

**A direct hit that kills leaves gibs.** When the fatal `Damage` is
`How::Direct` (a projectile striking the body), `apply_damage` marks it
`BlownApart` at the hit, and `raise_ragdolls` calls `Ragdoll::blown_apart`:
whichever of the hips (the root), torso (`Anatomy::carry`) and head is
nearest the hit is lost with its parent and children, and each
connected piece left is a corpse of its own. A piece is a `Ragdoll` over the
whole rig that keeps only its own bones (`Ragdoll::keeps`) and hangs from the
one bone whose parent it lacks, so the wire, the build and the mesh cache are
unchanged; `build_body_meshes` hides the parts it lacks. The blast's own
`RagdollShove` throws every piece, as it would have the whole corpse. Only the
largest piece carries `CorpseOf`, so the death cam follows one. A splash kill
leaves a whole corpse. A piece striking a surface faster than `GIB_SPLAT_SPEED`
(2 m/s, measured on the swept move before the solve stops it) writes a
`GibImpact`, and `mark_the_world` puts blood there; each machine finds its own
from its own copy of the piece, so nothing is sent.

**A headshot that kills takes the head off** (`BlownApart::Head`): a hit on the
head box by a weapon whose `headshot_multiplier` is above one, and not a crit
(which pays no headshot bonus), sets `Cause::headshot`, and `apply_damage` marks the body. Only the head and what
hangs from it go, so the corpse is one piece. Blood bursts where the head was
and fountains from the neck's tail (`Ragdoll::stump`, sent with the seed) for
`FOUNTAIN_SECONDS`, as the hit spurt's falling lumps (`gib_blood.rs`).

**A corpse is replicated, not raised locally** — see "Corpses are props" below.
The authority makes one and everybody else is sent the seed.

**A corpse's clock is its own.** `RAGDOLL_LIFETIME` is ten seconds of game time
and nothing else ends it: a body and its corpse are not mutually exclusive, and
since respawning is quicker than that, clearing a corpse when its owner came back would
be a corpse nobody ever saw. Standing over your own body is the correct
picture. Only the round ends one early — `clear_ragdolls` on leaving Play and
`reset_for_play` on entering it, both on the authority, since a client's copies
go away with the despawns it is sent.

Simulation is position-based dynamics over **two points per bone**, a head and
a tail, hand-written for the same reasons the rest of the physics is: no C
library, so it builds for wasm, and every constraint is something the rig
already states — a bone's length, a joint's offset from its parent, and the
joint constraints its rig file names
([`src/common/skeleton/joints.rs`](src/common/skeleton/joints.rs)). A
new class ragdolls correctly because its bones are already the right length.
**A joint has soft stops inside its hard ones and a center**, the rig's natural
body posture (NASA's for the humanoid, the fossil death pose for the raptor):
every joint is damped, between soft and hard it springs back toward the soft
stop, harder the deeper, and the hard stop is the projection it always was. The
spring and damping change velocities once a tick (`drive_joints`), so the
damping works against the spring; moved as positions, a sprung joint swung
through its range. Their strengths are the rig file's `[ragdoll]` (`RagdollTuning`). No spring acts inside the soft stops, since a force that
never dies out is what makes a corpse crawl, and the spring fades as the corpse
grows drowsy. **A joint never turns the whole body**: it acts on its child
alone, so the turn each joint pass and spring kick gives the body is taken back
by turning every point together (`take_back_turn`), about the vertical alone
for the kicks once drowsy. Without it a stop-sign kill spun a body two and a
half turns on the floor, and a contorted body floating with no gravity spun
itself up; `a_contorted_body_untangles_without_spinning` and
`stop_sign_kills_settle_without_spinning` are what fail. **Twist is enforced the same way**: two
points cannot see a bone's roll, so every jointed bone carries its twist from
its joint's rest as an angle of its own (`Roll`), seeded from the death pose,
under Verlet like the points and held by its joint's `twist` axis; a frame a
limit is measured in is twisted by it. Only a hinge turns a roll: a knee or
elbow bent out of its plane turns its parent's twist toward that plane
(`ROLL_FOLLOWS`). Without it a twist kept from death froze each knee's plane,
and a leg lying across a floor it could not fold against flailed: restless
corpses went from 1 to 11 of 1,800. The root's roll is never turned (below).
Four things about it are load-bearing and easy to undo by accident:

- **The walls are solved *with* the rig, not before or after.** Rig last and a
  foot is pushed back through the floor a little further every tick, until the
  corpse crawls across the room. Walls last and nothing restores a bone's
  length after the world moved one end of it, so the body stretches.
- **Velocity is read off where the body ended up**, at the end of the tick,
  not written during the move. Otherwise a foot lifted out of the floor picks
  up an upward velocity for having been lifted, hovers, never registers
  contact, and so never feels friction — and a corpse that lands spinning
  spins forever.
- **The root bone has no joint and must not be given one.** A limit needs a
  parent to be measured against; applied to the pelvis it is measured against
  the world, which welds the body upright with every other joint straining
  against it.
- **Nothing the solver moves may feed back into the root's frame.** Two points
  cannot express a twist, and the root's twist is the one that matters: it is
  the frame every limit on the body is ultimately stated against. Reading it
  off the hips looks obviously right and is a closed loop with gain — the roll
  sets the legs' limit frames, the limits move the legs, the legs move the
  hips. Bodies pick up a bias that drag exactly cancels and slide across the
  room forever. It is seeded from the pose the body died in and only ever
  swung onto wherever the pelvis now points.
- **A limit never pushes a point into a surface it is touching.** A joint
  whose allowed direction points into the floor was lifted back out every
  pass, and the sideways remainder walked the corpse across the room. The
  limits are measured in a parent's frame whose roll only a hinge turns, and
  the root's not at all, which is why the raptor's arm joints are all wide
  cones.
- **Limits are relaxed toward, not snapped onto.** A hinge removes sideways
  motion outright, and a hard projection fighting the distance constraints
  overshoots — an arm flaps at the elbow for as long as you watch it.
- **Limits are stated in the bone's own rest frame.** That is what lets one
  table cover both sides of the body: the rig builds mirrored rest rotations,
  so "an elbow bends forwards" is the same local rotation on both arms.
- **A corpse is seated before it is torn.** A body dies in a pose its hull
  does not bound, so `Ragdoll::seated` sweeps every point out from the pelvis
  to the body's side of any wall; once a hand starts through a wall or a head
  through a ceiling, the walls hold it there. A gib's own root may be the
  part through the wall, which is why `raise_ragdolls` seats the whole body
  and then calls `Ragdoll::tear`.
- **A point moved further than its radius is swept, not pushed out.** The rig
  teleports points, and depenetration sends one more than halfway into a thin
  wall out of its far side.

Force arrives as `RagdollShove` — a **point, a `Push` and a radius**, not a
bone. The bones inside the radius are shoved and the joints drag the rest
along, which is what makes one message serve a bullet (a tight radius, one or
two bones) and an explosion (a wide one) without either knowing about the
other. The `Push` is the one thing they cannot share: a bullet is
`Push::Along` a fixed direction, an explosion is `Push::Outward` from its own
point. Write a blast as a directed shove and it slides every corpse in the
room the same way instead of throwing them off it. A weapon writes a shove for
*every* hit it lands and never asks whether anything died; the shot that happens to be fatal lands on a corpse
raised earlier in the same tick. A shove only the *fatal* hit should throw
(the shotgun's `kill_shove`) rides on the `Damage` request instead, and
`apply_damage` throws it, since that is the one place a hit is known to kill.
Its units are honest: `push` is a speed at
the center, not momentum to be divided by a mass. Mass is real — a bone's own
volume — and what it decides is how much of the body a shove drags with it,
not how fast the bone that was hit leaves, because a rocket that flings a
scout's hand at two hundred meters per second is a correct simulation and a
bad game.

None of that announces itself when it breaks — you get a corpse that crawls,
buzzes, stretches or windmills an arm, and each has a different cause. The
test that catches them is `every_corpse_settles_however_it_lands`, which drops
**forty** bodies rather than one, because whether any single body settles turns
out to depend on exactly how it lands. Run it after touching any constant in
that file.

Corpses belong to the match: cleared on leaving Play and again in
`reset_for_play` — on the authority, whose despawns carry to everybody else —
and they age on game time, so nothing rots while somebody is in the editor.
They sleep once settled, and a shove wakes them.

## Teams

Four — Red, Blue, Yellow, Green — as `Team` in
[`src/common/team.rs`](src/common/team.rs), a component on a body and nothing
else. Map content that belongs to a team carries `Side` instead, which the
friendly-fire rule never reads — see "Mirroring half a map". The whole rule is
three cases:

- Two teams that differ hurt each other.
- **No team is hostile to everybody.** A crate, a training dummy and the map
  have no side, and that is deliberate rather than a gap to be closed — making
  them pick one means deciding which team a door is on.
- **You always hurt yourself.** Stated as a *self* exception on the
  `PlayerId`, not as "splash ignores teams", so a rocket at your feet costs you
  and costs the teammate beside you nothing. This is what rocket jumping will
  need; take it out and self-damage goes with it.

**The gate is `apply_damage` and nowhere else.** A weapon writes its `Damage`
without asking whose side anything is on, and a request at a teammate is
dropped there — dropped entirely, so no health comes off and no `DamageDealt`
is written and there is no number over a friend's head reading zero. The
lookup is `Allegiances`, a `SystemParam`, because a team is matched on the
`PlayerId` a `DamageSource` carries rather than on an entity: the shooter may
be a corpse by the time an afterburn tick lands.

**One weapon has to ask for itself, and only one.** `fire_flame` *lights*
bodies, which is a second effect that never passes through `apply_damage`; a
teammate walking away on fire from a flame that did them no damage would be
the rule with a hole through it. Anything else with an effect that is not a
`Damage` message has the same problem — ask `Allegiances::may_hurt`, do not
re-derive the rule.

A body's color is its team (`body_look`), outranking its `PlayerColor` and `BodyTint` — a tint says
"draw this specially", a team says which side you are on, and the second is
what you read across a room in a fight. A spawn point's preview stays green
even with a `Side` — that is not a `Team` — and the editor draws a ring at its
feet in the side's color instead. Corpses keep their team, so a pile of them
still says which way a fight went.

**A mode may have no teams** — arena, from `assets/default/modes.toml` via
`GameRules` ([`src/common/game_rules.rs`](src/common/game_rules.rs), written
only by `publish_game_rules`; a mode with no entry plays as below). Then a
body carries no `Team`, spawns anywhere, and is drawn in its own
`PlayerColor` ([`src/common/player_color.rs`](src/common/player_color.rs)),
which the authority picks and replicates — never derived from join order. The
new-map template is an arena map. A mode with a `frag_limit` keeps score on a
replicated `Standing` per player ([`src/game/score.rs`](src/game/score.rs)),
shows it top-left, and ends the round at the limit; the editor's **Rounds**
tab lists the newest 100 round files under `cache/rounds/{pack}/{map}/`, read on the IO pool
when a round ends or on Refresh, and shows the chosen one as sortable tables —
players, weapons, who killed whom, bots' wants and senses, every kill, pickups —
counted from the file's events, not its closing scoreboard
([`src/game/round_file.rs`](src/game/round_file.rs),
[`src/editor/rounds_panel.rs`](src/editor/rounds_panel.rs)). A client, which
writes no files, also lists the standings of the rounds it saw
([`src/game/rounds.rs`](src/game/rounds.rs)).
The HUD is painted with `Swatch::of_body`: team, else player color, else
neutral. See
[documentation/arena.md](documentation/arena.md).

Otherwise **the player chooses**
([`src/game/team_choice.rs`](src/game/team_choice.rs)). Everybody enters a
match `Seat::Choosing` — on their `Identity`, with no body and no claim to one,
so they count as dead — behind the **team picker**
([`src/game/team_picker.rs`](src/game/team_picker.rs)): Random, each team in
play, and Spectate (see below). A mode without teams
offers "Free for All", which is Random into no team. `.` brings it back
mid-match. The teams in play are the `Side`s the spawn points are on, or Red
and Blue on a map with fewer than two.

- **The authority decides and offers.** A team is open if, once joined, it is
  no more than `MOST_AHEAD` players ahead of any other; your own team never
  is. Random is the fewest players, then the fewest points, then a coin, and
  never your own team. Offers are per player, since leaving a team counts
  before joining one, and a client's goes out only when it changes (`Offer`
  on its link).
- **A request names the seat it was asked from** and is dropped if that seat
  is already gone, so a second click on Random cannot become a switch.
- **Switching with a body kills it**, a `Kill` credited to yourself — a point
  off, and the respawn timer starts on the new team.
- **The picker holds the mouse through `MouseHeld`**, beside the pause menu's
  flag, so every `not_paused` check and the one cursor writer cover it too
  without either menu rebuilding on the other's change. A choice closes the
  picker only once the seat it was asked from is left, so a refusal leaves it
  up showing the new offer. Before any body,
  the view looks out of the first spectator camera the seat may use, else
  from behind a spawn point (`overlook_while_choosing`, a `DeathCam` of
  nobody's), which is why `spawn_the_view` no longer waits for a body.

**Classes are chosen after a seat**
([`src/game/class_choice.rs`](src/game/class_choice.rs),
[`src/game/class_picker.rs`](src/game/class_picker.rs)). A mode lists the
classes it allows in `modes.toml`, in the picker's order (`ModeRules::classes`;
empty allows all): Arena the Mercenary, the Scout and the Raptor, every other
mode all but the Spy, the Sniper and the Raptor. The choice is
`Identity::class`, and a person is owed a body only once
`ModeRules::class_for` answers: the class chosen, if the mode allows it, else
the mode's only class, so a mode of one never asks. Choices are forgotten at
each match's pre-game. A living body keeps its `Class`: a choice made while
alive is the next body's, one made while dead the coming one's, and nothing is
killed for it. A bot has no picker: its seat rolls a class at random among the
allowed ones that start with a weapon (`ModeRules::random_class_for_a_bot`) as
its first body of the match is stood up, and keeps it on its `Identity` until
the next match's pre-game. A client is told its choices and what
it chose (`ClassOptions`) on the team picker's channel.

- **The picker** is a plate with a button per class: its key, a portrait and
  its name. Up while a seated person owes a class (`ClassPicker::bars_the_way`),
  else on `,`; never over the team picker, and it holds the mouse as
  `MouseHeld::class_picker`. The first ten are chosen at once by
  `Action::CHOICES`, in the **`Menu`** context — `1`–`9`, `0` by default, the
  weapon buckets' digits, read only while a menu holds the mouse — or by a
  click; the button shows the key bound. Buttons are one width; the row's
  names share one size, the largest its longest name fits at (`fit_the_names`),
  centered on a full-size name's line, and the number row keeps its height with
  no key bound, so every row lines up across the buttons. The plate is scaled
  down, as a `UiTransform` after layout, to stay inside the window safe zone
  (`fit_the_panel`); `follow_the_lean` divides by a plate's scale so a scaled
  plate's lines lean as an unscaled one's do.
- **A portrait is drawn live**: per class an idling body (`PortraitBody`, rigged
  where it is stood up, with no hitboxes) far under the map, its parts on its
  own layer from their first frame (`build_body_meshes` copies a body's
  `RenderLayers` onto its parts), an
  orthographic camera on `render_layers::PORTRAIT` and an image the button
  shows. The bodies stand `SPACING` apart, so no camera's box reaches another's
  body. They stand only while the picker is up. A body wears the viewer's team
  color, else their own (`ClassOptions::color`), and loops its class's
  `picker_taunt` (in `loadouts.toml`, beside `hat`; absent is the wave) while the
  pointer is over its button, put straight on its `ClipStack` and taken off with
  no fade when the pointer leaves (`taunt_while_hovered`).
- The Mercenary, the Scout and the Raptor start with the pistol, and in arena the stop sign too; every other
  class has no loadout yet and spawns carrying nothing, so no bot rolls one
  while an armed class is allowed.

**Spectating is a seat**, `Seat::Spectating`
([`src/game/spectate.rs`](src/game/spectate.rs)): on no team, owed no body,
with no `Standing` — so on neither scoreboard nor the Rounds tab — and
counted in no team's balance, since a tally counts only teams. Only
`Seat::Playing` is owed a body or a standing (`Seat::is_playing`); ask that
rather than comparing against `Choosing`. Choosing it with a body kills the
body like any switch, and choosing a team from `.` ends it. A client reads
its seat off the server's `TeamOptions`, so the view below runs on every
machine from what it is told.

- **The view is a list, not cameras**: every **spectator camera** the seat
  may look through, then every living body's eye (by `PlayerId`), then — on
  a map with no camera — every spawn point (by entity), stepped with the
  left button and back with the right, wrapping. A `SpectatorCamera`
  ([`src/editor/spectator_camera.rs`](src/editor/spectator_camera.rs)) is a
  placed feature like a prop — a `PointRef` and a turn — with a field of
  view, an `Order` (lower first; ties by feature id, a Mirror copy after
  its source) and a box per seat that may use it: unassigned (choosing or
  spectating), free for all, and each team. **Local Team** (on by default)
  splits on a Mirror as a palette role does: a camera with a `Side` admits
  only that team of the teams, so a copy is its own side's camera; seats on
  no team, and unsided cameras, are not limited by it. Looking out of one is a
  `ThroughCamera` resource, written only by `look_through` and placed
  exactly by `place_camera` ahead of a `DeathCam`; `widen_the_view` is the one writer of the view's field of
  view, the camera's while looking through one and the player's own
  `field_of_view` setting otherwise, derived each frame so nothing has to
  put a width back. A seat waiting for a body looks out of the first camera
  it may use before it falls back to overlooking a spawn. `SpectatorView` holds the *target*, so a
  death or a join rebuilds the list without moving the view; a target that
  goes is replaced by whatever took its place in the list.
- **A spawn is a `DeathCam`** of nobody's, framed by the same `overlook` the
  picker uses. **An eye is `Watched`** on that body: `place_camera` looks out
  of it at its eye, aimed by its replicated `Player.yaw`/`pitch`, ahead of
  any `DeathCam`, eased onto that aim in yaw and pitch over `WATCHED_EASE`
  (a bot's aim jumps a quarter turn in a tick), cutting to a new body rather
  than swinging; and its body and held weapon are hidden from inside as our
  own are. **Watching is playing without the controls**: everything that
  shows a player their own body asks for `Viewed` — ours or the watched body
  — rather than `LocalPlayer`. So `F` pulls the view out behind a watched
  body as it would behind ours (one `place_camera` path, the pivot and aim
  being all that differ), a watched body's condition forces third person as
  ours would, the health, armor and ammo readouts and the HUD's color are its,
  its row is lit on both scoreboards (which go up with the round, not with a
  body), damage direction is its hits, and the viewmodel, its arms, kicks and
  reloads are its, and so is the apparent muzzle its shots are drawn from;
  the weapon selector stays ours, since it answers this machine's input. Looking out
  of a body but not a spectator camera, "Spectating {name}" is on a plate at the top middle of the
  safe zone in their color, and a vignette darkens the window's edges; through the post-game the
  same plate says "{winner} wins!" instead, a team in a team mode
  ([`src/game/top_banner.rs`](src/game/top_banner.rs)). It sits 1.5 of its own heights down, clear
  of the kill feed's first line. A watched bot's name and goal are also on a name-tag panel at the
  bottom middle of the safe zone while `F8` is on (`name_whoever_is_watched`). With `F8` on, a
  watched bot's every want and its pull is a table top right of the window
  safe zone, alphabetical, the chosen one bright
  ([`src/game/pull_table.rs`](src/game/pull_table.rs)).
- **Nothing else reads the clicks.** With no body the latch's edges are
  consumed by `write_client_inputs` with nothing to fire, and `watch`
  ignores clicks while `MouseHeld`, so the click that closes the picker
  does not also step the view. `watch` drops `OurLastBody` too: chosen, not
  died, so there is no corpse to watch.

**The animation grid does choose.** `RosterTeam` on the feature is a panel
combo — *Striped* ("Four teams, then colors"), or one of the four. Striped
puts the first four cells on the four teams and the rest on none, each of
those in a `PlayerColor` rolled at random — these are not players, so they take
no hue a player could have had. Pick a single team and it is a plain firing
range. The grid is a testing convenience due to go. `One(Team)` rather than four
more variants, so a fifth team is one more entry and nothing else. It goes to
disk by name through the grid's serde, like every field of every feature —
adding one to an existing feature is adding the field.

`team_carousels` keeps standing bodies in step with the choice. It walks the
bodies and asks each which grid it is on rather than walking a grid's children,
because these bodies stand in the world so they can be replicated — `OfGrid` is
what replaced the parenting. And it **compares before it writes**. `apply_to_entity` runs on every edit, so the
grid's `RosterTeam` reads as changed on every frame of a drag — and a written
`Team` is a changed one, which is `build_body_meshes` throwing sixty bodies
away and rebuilding them for as long as the point is moving. Same trap as
re-inserting a `Skeleton`, one component along.

## Loadouts

A player chooses what each class spawns with
([`src/common/player_loadouts.rs`](src/common/player_loadouts.rs),
[documentation/loadouts.md](documentation/loadouts.md)). For each profile and
class there are five weapon loadouts and five cosmetic loadouts, each with a
name, and one of each kind is in use. In this section a class loadout is the
pack's entry in `loadouts.toml`, and a player loadout is a player's choice
within it.

- **A class has one file**, `assets/user/player_loadouts/{class key}.toml`
  (`player_loadouts-{n}/` for `--profile N`), read at startup into the
  `PlayerLoadouts` resource by `PlayerSettingsPlugin`. Loadouts are numbered
  tables (`[weapons.2]`, `[cosmetics.1]`), with `weapons_in_use` and
  `cosmetics_in_use` beside them. A file that will not parse is skipped with a
  warning, and the class uses the defaults.
- **A slot is a `Choice`**: an absent key is `Default` (the class loadout's
  `default`), `""` is `Empty`, and any other value is `Named`, a weapon key or
  a hat prop's file stem. A loadout with no table is all defaults and is not
  written.
- **Saving edits the file in place** (`PlayerLoadoutsFilePlugin`, through
  `toml_merge`, the app binary only), half a second after the last change.
  `saving_an_untouched_file_changes_no_bytes` is the guard.
- **`Loadout::resolve` is the one rule** for what a `ChosenLoadout` gives a
  body. A named weapon the slot does not permit or no pack has, and a hat no
  pack has, give nothing. The key stays in the file. The screen's portrait and
  the authority both call it.
- **The authority decides** ([`src/game/loadout_choice.rs`](src/game/loadout_choice.rs)).
  A client sends `ChosenLoadouts` on `ControlChannel` once, as it connects: the
  loadout in use for every class it has a file for. The server keeps a link's
  first message as `ClientLoadouts`, reads at most 64 classes, and reads a key
  longer than 64 bytes as an empty slot. `spawn_player` takes an `Outfit` and
  resolves it against the server's own tables, so the client's packs decide
  nothing. A bot, a path walker and a range puppet take the class defaults.
- **A mode's `loadout` in `modes.toml` replaces the weapon loadout.** The
  cosmetic loadout still applies.
- **A body's hat is its replicated `Cosmetics`** (`replicate_once`), which
  `dress_hats` reads. A body without one (a grid body, a portrait) wears its
  class's hat. A player's body is not dressed until its `Cosmetics` arrives.
- **A chosen hat is a manifest root.** `loadouts.toml` does not reference it,
  so `learn_the_hats` lists the hats of connected clients in `WornProps`, for
  the classes the mode allows, and resource sync sends each file before a body
  wears it. `HatProps` remembers whether a stem is a prop of the `hat`
  archetype in the match's packs, until the packs change. The list is cut at
  each pre-game to the hats still chosen.

**The loadout screen** ([`src/loadout_screen.rs`](src/loadout_screen.rs)) is
Bevy UI plates over the main menu, behind its `Blocker`: the class list, a
portrait, and for each kind five tabs, a name field and a row per slot. A
click on a row opens a picker of the permitted weapons, or of every `hat` prop
in this machine's packs, with a tile for Empty. `Escape` closes an open picker
first, then the screen.

- **A tab click shows that loadout and puts it in use.**
- **A tile equal to the class default writes `Choice::Default`**, so the slot
  follows a later change to the class loadout.
- **A slot with nothing permitted has no row.** Its nodes are spawned and
  left out of layout (`RowLine`, `Display::None`).
- **The nodes are spawned once and written in place.** `show_or_hide` spawns
  them when the screen opens or the classes change, and otherwise writes what
  differs in `Shown` onto them: a button's swatch, a text, a picture, a name
  field's text. Respawning hid every plate for the frame its panel takes to be
  laid out. Only the picker is spawned and despawned.
- **A name field is set before `take_the_names` reads it**, so a change of
  tab or class does not copy the last loadout's name into the next.
- **The class buttons and Back follow the panel's slanted sides**
  (`HugsTheEdge`, `hug_the_edges`, after layout): each stands `EDGE_GAP` from
  the side at its own height. Back is at the bottom right.
- **The name field is `bevy_ui_widgets`' `TextInput`**, and `resolve_actions`
  fires no action on a key while one has the keyboard, as for an egui text
  field. It runs before `InputFocusSystems::Dispatch`, or the cancel key that
  leaves a field also closes the screen.
- **Hats are listed by each prop file's top-level `archetype` line**
  (`is_a_hat_file`), so opening the screen parses no prop.

## Paths

A **path** ([`src/editor/path.rs`](src/editor/path.rs),
[documentation/paths.md](documentation/paths.md)) marks a route for gamemodes
that need one (payload, tower defense); nothing reads one yet. A **floor path**
is described below. A **floating path** is the same feature with
`PathLay::Floating`: its spans are drawn through their nodes and controls in
space (an arc in the plane of its three nodes), its `PathLine` is its curve
laid on nothing, and it is drawn by the Floating Path tool, in a toolbar
cluster of its own, whose points start level with the one before and which
the wheel raises and lowers (the camera takes the wheel with the modifier). While one is selected or being drawn, a gray dashed line runs from each of its points down to the ground under it (`draw_drops`).
Path walkers, creeps and path textures follow floor paths only
(`PathLay::on_the_floor`, `PathLay::followed`). Either kind turns into the other from the
inspector (`transmogrify`), keeping every node's height, and new
path tools join one of the two clusters rather than a new feature, so every
path stays one `EditorPath`. A path
is a start node and a chain of spans end to end, each a line, an arc through a
point, a Bézier or a B-spline, its nodes `PointRef`s named by `SketchId` as a
sketch's points are. A floor path is 2.5D: drawn in plan, its height interpolated
between a span's ends, then laid onto the first walkable face under each point
from 60 cm above it and lifted 2 cm (`drape`), so it follows slopes and steps
and stays on a bridge its nodes are on. Its entity carries the curve as
`PathCurve`, and `drape_paths` (every mode) writes the laid line as `PathLine`
from the baked rooms, which is what a consumer reads. The Floor Path tool (`Tools::Path`) is a
wizard entry of one `MapKind::Chain` step, each span drawn as the kind chosen
in the status bar when its end was clicked; Enter finishes, and a click on the
first point closes a loop. A selected path has a handle per node
(`src/tool/path_drag.rs`), moved up and down with the modifier held, and the inspector reshapes, splits, reverses and
removes. Its **Edit** takes up the path's own tool again from its end
(`MapWizard::extend_path`), so new spans join the same feature, and a click on
its start closes it; a loop cannot be extended.

**Path Texture** ([`src/editor/path_texture.rs`](src/editor/path_texture.rs),
[`src/common/path_texture.rs`](src/common/path_texture.rs),
[`src/game/path_texture.rs`](src/game/path_texture.rs),
[documentation/path-textures.md](documentation/path-textures.md)), beside Path in the toolbar, lays
a material or role over the floor in a band round a path's `PathLine`: full `strength` out to its
radius, fading to nothing over its feather, the edge moved by world-space noise (`breakup`). Each
room it reaches gets one blended piece cut from its baked faces into cells a third of the feather
across, each vertex's alpha its opacity, lit by the room's lightmap through the decals'
`light_decals` (`Charted`, `PaintedOn`, `Lit`). A point is measured only from the line within
0.6 m of its height, so a band on a bridge leaves the floor under it alone. It is recut a second
after the latest change to it, its line, or a room it reaches; a slot painted sky or pit takes
none. Drawing only: the server app does not add `PathTexturePlugin`.

**Path Walkers** ([`src/editor/path_walkers.rs`](src/editor/path_walkers.rs),
[`src/game/path_walker.rs`](src/game/path_walker.rs)), in the toolbar's animation group, is
the one consumer so far: picked onto a path, it sends a bot down it every few seconds in a round,
up to 20 at once, each class in turn, shuffled, or one class, which sprints the `PathLine` and takes 1000
damage from the map at its end. A walker is a bot body (`BotOf` a `PathWalkerSeat`, which holds
its `Identity`, so it is named and on the scoreboard) with no senses, so `think` and `fight`
pass it over; `walk_paths` routes it over the nav graph to one point after another a meter
apart, with `BotIntent::rush` so it never eases in, and walks straight at each without a graph.
A hole the path is drawn over (floor well under the drawn curve, with no point down in it) and a
block it goes onto or through are found as the walker is sent (`Course::lay`), and jumped when
the jump, flown ahead through `step`, lands; after three seconds without one it is routed round.

**Creeps** ([`src/editor/creeps.rs`](src/editor/creeps.rs), [`src/game/creep.rs`](src/game/creep.rs)),
beside Path Walkers, send armed bots down a path in groups (`group_size` every `spawn_interval`
seconds, up to a most alive), on a team or neutral, each carrying only a weapon drawn from a weighted
table, never its class's loadout, and takes no pickups (`NoPickups`, left out of `take_pickups`). A creep walks the path with the walker's `march` and dies at its end,
but it has senses and a `BotAim`, so `fight` shoots at whatever it sees; it has no `BotThought`,
so `think` skips it and `drive_creeps` writes its goal over `fight`'s look and trigger. An armed one
leaves the path for a noticed enemy within `detour_limit` of the path, gives up 2 m past it or
when no route reaches the enemy, and rejoins at the nearest point. Its `Standing` has `scores`
false, so its frags reach no frag limit and win nothing (`winners`). Neutral creeps never target each other (`Creep::comrades`, in `sense`).
Every creep is pushed away from comrades on its team nearer than 1 m (`separation`), as
`BotIntent::nudge`, which `steer_bots` adds to the legs after the route. See
[documentation/paths.md](documentation/paths.md).

## Mirroring half a map

A **Mirror** ([`src/editor/mirror.rs`](src/editor/mirror.rs)) is a feature
holding a center (a `PointRef`, so it can ride on a room), a `Symmetry` —
mirror across X, mirror across Z, rotate 180° about Y, or rotate 90° about Y
four ways — a list of source features and a team per half or quarter. The
workflow it serves is a CTF map built as one half (or quarter) and finished
by symmetry.

- **The copies are live.** Every resolve clones each source through its own
  serde, resolves it, and calls `FeatureTrait::mirror` to carry its resolved
  geometry across; the copies stand as `MirrorCopy` children of the Mirror's
  entity. A `Symmetry` is a list of `Motion`s, one copy each (`images`) — a
  reflection or a whole number of quarter turns, computed exactly so a room's
  corners stay on round numbers — and a `MirrorCopy` carries which image it
  is. An edit to a source is an edit to its copy — the sources are the
  Mirror's parents. A copy is not a feature: nothing references it, and
  clicking one selects the Mirror. A type joins by implementing `mirror`; one
  that does not (the animation features) is listed in orange and left out.
- **A Mirror can mirror a Mirror**, which is how a map gets four-way
  symmetry: a second Mirror listing the first *and* its sources copies both
  halves. The copy of a Mirror is its copies carried across one by one; a
  copy is never resolved again, so its own symmetry (which a quarter turn
  would change) is never asked. It is rebuilt on
  every resolve like any copy, so it takes over its predecessor's entities
  (`Mirror::inherit_entities`, through `FeatureTrait::mirror_mut`) rather than
  standing a second set beside them.
- **Copies are re-applied, not respawned**, keyed by source and image in
  `copy_entities`, which is why `apply_to_entity` takes `&mut self`. A
  respawned spawn point rebuilds its body every frame of a drag.
- **A mirror carries forward and up, and gives up handedness.** A rotation
  cannot also be a reflection, so a mirrored prop is the same model turned
  round, never scaled inside out; yaws are reflected (`Mirroring::yaw`), so a
  spawn facing away from the plane faces away from it on the other side.
  `Rotate180` keeps handedness and has no such caveat.
- **`Side` has one writer, `assign_sides`**, which is ungated and asks every
  frame what the standing Mirrors say: originals get the first team, copies
  the second, and anything no Mirror claims has none. A four-way turn has
  four teams: `teams` for the originals and the quarter turn, `turned_teams`
  for the half and three-quarter turns — absent, and not written, when they
  alternate the first two, so a two-way Mirror's file is unchanged. Any
  repeat is allowed: Red, Blue, Blue, Green is three teams. A copy of a copy takes
  the inner Mirror's copy side carried through each Mirror around it by that
  Mirror's `TeamMap`: by default its pair swaps and a team outside it passes
  through, so an outer Mirror of Red and Red keeps the inner split and one of
  Red and Blue makes a checkerboard; under a four-way turn a team on the
  cycle moves round it as far as that quarter does. The inspector shows a row per team
  arriving from a nested Mirror ("Blue becomes"), stored in `remap` only
  where it differs from the default, which is how four quarters go on four
  teams — a two-way Mirror only, since a four-way one would need a remap per
  quarter. Sides, not materials, are what four teams turn on: the palette
  already paints a role per team, and spawns read the same `Side`. Deleting a Mirror,
  rolling back past it or dropping a source therefore takes the side away with
  nothing to remember. A feature has no team field of its own, deliberately —
  that would be a second writer.
- Deleting any feature now refreshes everything built on it, which is what
  stops a deleted source's copy standing on.

## Coming back

Death used to be the end of the session: the body was despawned, the camera
went with it as a child, and what was left was a map with nobody in it. Now you
come back, and the rule that puts you there is the same one that hands
a body to somebody joining mid-round — see "Who gets a body, and when it goes
away" below. There is no respawn system: `give_bodies_to_whoever_needs_one`
asks who should have a body and does not, and dying is one of the ways to be in
that state.

The wait is the Server tab's respawn time (`RoundSettings::respawn_time`); wave respawns and spawn
protection are a gamemode's numbers. A dead player is not owed a body while
their `RespawnTimers` entry runs, nor while they have the team or class picker up
([`src/game/picking.rs`](src/game/picking.rs)): they are probably changing, so the body waits
until both are down. Each machine works its own player's out from its pickers, counting a class
picker that bars the way even under the team picker so the hand-over is never a frame with
neither up, and a client sends it to the server on the team picker's ordered channel after its
choices (`PickerUp`, kept as `LinkAtAPicker` on the link). That is the absence rule with more
clauses rather than a queue. Meanwhile the view is the **death cam**:
`DeathCam` starts at our eye where the body last was, once the body is gone
*and* we have seen it `Dying` or read a `Died` naming us
(`start_the_death_cam`, `OurLastBody`). Not on `Added<Dying>` alone: `Dying`
and the despawn are a tick apart, a slow frame runs both before `Update`, and
the camera froze at the eye. A body gone without dying — a disconnect, a round
ending — is no death cam. `place_camera` orbits it in third person under the
mouse. `follow_our_corpse` eases the pivot onto the pelvis
of the youngest corpse whose replicated `CorpseOf` names our `PlayerId`
(corpses outlive the respawn delay, so there may be two) — the corpse
carries an id for this and nothing else, so it is still not a player. `decide_the_view` ends it when a living body is ours
again, and cuts back in rather than swinging from the corpse.

**Killed by somebody else, the death cam is a kill cam**
([`src/game/kill_cam.rs`](src/game/kill_cam.rs),
[documentation/kill-cam.md](documentation/kill-cam.md)): the match slows to a
stop over a second while the view swings out over our corpse and glides to a
framing of the killer, head to feet and never further than we died, holds two
seconds, then spectates from the top of the list, a spectator camera first, until the next body, which cuts it
short at any point. Until it spectates, a panel over or under the killer, whichever has more room,
names the killer ("the late" once they have died since, by a `Died` or their body going) and the weapon (`Died` carries the killing
`Cause`), with a blood-red square `PlateBar` under its left end filling bottom to top with the health they had as we died
(`Died::killer_health`).
The killer is `Died`'s, the last hit; a death at our own
hand or the map's keeps the orbit. Somebody who hurt a body inside the window
before it killed itself is its assist (`DamageLog::assist` passes over the
victim and the map). **The slow motion is drawn, not simulated**
([`src/game/replay.rs`](src/game/replay.rs)): while `Replay` exists, every
world mesh's `GlobalTransform` is recorded after propagation and an older one,
tweened, written in its place before visibility; the live values are put back
in `First`, so nothing that simulates reads a replayed one. A mesh born after
the view time is drawn out of sight and one despawned before it by a ghost.
Particles cannot be recorded, so `Time<EffectSimulation>` runs at the
replay's speed instead and catches up afterward; the emitters' idle timers
count on it, a burst waits for that clock to reach it (`HeldBursts`), and an
emitter that follows a body is replayed like a mesh. A rocket trail samples its
projectile's live path at the particles' time. Anything that reads a `GlobalTransform` to draw
(gizmos, name tags) runs after `ReplaySystems`, so it draws what the replay shows.
Without `Replay` nothing is recorded and the history is empty. Two parts of the
shape are not placeholders, and both live in
[`src/game/respawn.rs`](src/game/respawn.rs):

- **Your identity outlives your body.** `Identity` is a `PlayerId` and a
  `Seat`, and every body somebody is given carries the *same* one. This is the
  opposite of what `F5` does, deliberately: a new match is a new player, a new
  life is not. A fresh id per death shows a scoreboard one player per life, and
  a fresh team is being put on the other side for dying.

  It is never stored on a body, since a body is the thing that keeps being
  destroyed. It lives where the *player* lives, and there are two of those:
  `OurIdentity` — a resource — for the person at this machine, dropped by
  `enter_play` so the next match is a new player; and a component on the
  **link entity** for each connected client, which appears with the connection
  and goes with it, and is dropped by `forget_client_identities` on entering
  Play so a client is a new player each match too. Two homes rather than one because those are two genuinely
  different lifetimes, and each is already exactly right — nothing has to keep
  a roster in step with who is actually here.

  A client holds no identity of its own. It is *told* who it is by the body the
  server hands it, and a second opinion held locally is the two-writers mistake
  most of this section is about.
- **The choice of where is shared with the first spawn**, in `choose_spawn`.
  Two copies of "pick a usable spawn point, fall back to the largest room" is
  one copy that quietly stops matching the other, and the failure is a body
  that respawns inside a wall on maps the first spawn handles fine.

## Damage, weapons and projectiles

**Nothing applies damage to a health pool except one system.** Nor to
`Armor`, the pool in front of it that `apply_damage` spends first. A weapon writes
a `Damage` message — target, source, amount, where — and is finished;
`apply_damage` ([`src/game/damage.rs`](src/game/damage.rs)) is the only thing
that touches a `Damageable`, clamps the overkill and writes the `DamageDealt`
record everything downstream reads. Two weapons each doing that for themselves
is how a scoreboard ends up adding to more health than the map contains.

The order inside a tick is stated as **sets, not as named systems**
(`DamageSystems`):

| Set | What is in it |
| --- | --- |
| `Deal` | Everything that writes `Damage` or `Kill`: `fire_hitscan`, `step_projectiles`, `explode`, `fire_flame`, `burn`, `act_on_bodies_in_triggers`. |
| `Apply` | `apply_damage`, and nothing else, ever. |
| `Resolve` | `record_damage`, `announce_the_dead`, then `reap_the_dead`. |

**A shot leaves after the move**: `pull_trigger` runs after `step_player`, a
projectile is launched, flown its first tick and set off in the tick it is
fired (`fire_projectiles` and `step_projectiles` chained, `explode` after
them, the boxes updated in `TickSystems::Pose` before any of it), and the blast's push is taken on the next
move. The nav bake's rocket jumps are worked out in that order, so it is not
tidiness. A body's box for blasts and shots is its hull, wherever a duck
draws the feet.

A new damage source joins `Deal` and says nothing about what happens after it.
Before the sets, `DamagePlugin` had to name every weapon so it could order
itself after them, and forgetting one produced no error — just the occasional
kill credited to nobody.

**An explosion is a message too.** `Explosion` (a point, a radius, splash
damage, knockback, a source, and an optional direct hit) is written by anything
that goes off, and `src/game/explosion.rs` is the only thing that knows what
splash means. Three rules live there and a player notices immediately if any is
wrong: a wall stops a blast (the same `ray_distance` that shortens a bullet), a
direct hit takes the blast's center once rather than splash on top of it —
there is no separate direct-hit number — splash falls to the projectile's
`splash_at_edge` share at the radius, corpses are thrown `Push::Outward` rather than along, and each damage
number is anchored **over the body it hurt** rather than over the blast —
every victim of one rocket shares the blast's center exactly, so numbers put
there are superimposed rather than merely close and six hits read as one.
Anything that hurts several bodies at once from a single origin wants that
last one. Splash reaches anything with `Hitboxes` — being shootable and being
catchable in a blast are deliberately the same property.

**A crouch is TF2's proportions**: a 1.5 m box under a 2.0 m one, the eye at
1.2 m, a squat with the chest leaned 20° rather than a body folded double.
**A duck takes `DUCK_SECONDS`** (0.2 s), as in Source: `Player.duck` moves at a
steady rate toward the key, so a tap turns back partway, and the eye, the
pose (each state blended with its crouched counterpart, `ducked_pose`: the
hips drop with the feet replanted and the torso leans in late) and the
head box follow it. The box is `Stance` and changes when the duck finishes on
the ground, keeping the feet, but at once in the air, keeping the head — the
crouch-jump; `Duck::feet` draws the feet catching up rather than jumping with
the box. Shots leave from the same eased eye. Both ends of the duck ride in the
replicated `Player`, so every machine draws it between steps.

**Movement has momentum**: Quake's friction and acceleration at TF2's numbers,
with air strafing and chained hops kept (see "Momentum" in
[documentation/arena.md](documentation/arena.md)). **A blast pushes living
bodies** by TF2's formula — by the damage it deals, harder crouched, half as
hard from your own blast on the ground — writing an `Impulse` that
`step_player` takes at the start of the step, so velocity keeps one writer; it is authority-only and not replicated,
so a client's own rocket jump starts a round trip late. Hurting yourself is
scaled by the mode's `self_damage` in `apply_damage`; knockback is not.

### Triggers

A **trigger** ([`src/editor/trigger.rs`](src/editor/trigger.rs)) is a
room's box with an effect instead of walls: drawn by the Room tool under
`Tools::Trigger`, anchored and dragged like a room, never asked for `rooms`,
so it carves nothing. It stands a `TriggerVolume` up on every machine and
the authority acts on any body whose movement box overlaps one
([`src/game/trigger.rs`](src/game/trigger.rs)): **Hurt** deals its rate every
half second from `DamageSource::World`, **Kill** writes a `Kill`, which
`apply_damage` answers by emptying the pool past armor and teams — still
the one writer of health — and **Ignite** sets a body alight with the
flamethrower's afterburn for its seconds (4 by default), credited to the map,
unless the body's afterburn already has longer left; a shorter one is replaced,
since a body has one `Burning`. The nav bake prices an ignite cell as Hurt at
the afterburn's rate. Invisible in a round except on `F6`.

### What a weapon is

**An action is what one mouse button does; a weapon is a pair of them.**
`WeaponAction` ([`src/common/weapon.rs`](src/common/weapon.rs)) is a hitscan, a
projectile, a cone of flame, an airblast, a melee swing, a barrel spin, `None`, or one of
three stubs — heal beam, invuln, scope — that have their real specs and no
behavior yet. A
`Weapon` mounts one on each button, with a `Cadence` and a `Cost` per button
and a `Magazine` for the whole thing. Adding a *weapon* is a row in a file;
adding a *kind* of weapon is a variant and a system that answers for it.

**A melee swing hits on the tick it is fired** ([`src/game/melee.rs`](src/game/melee.rs),
`MeleeSpec`): the nearest body it may hurt that any of five rays from the eye reaches short of a
wall, spread `width` across at its `range`, for `damage` (`How::Melee`); a teammate in the way is
swung through, its `kill_shove` throwing a body it kills away
from the swing, level. It has no wind-up
and no delay. What a swing looks like is the held prop's `recoil` and `fire` clips, started by
`start_recoil` as any shot's kick: the stop sign's chop down to level in 0.07 s, held there until
0.3 s and brought back by its 0.5 s interval; in first person the hold's place and turn are keyed in eye
space (a `Replace` rotation track's keys may name spaces of their own, as a point's do) so the
sign's face is on the crosshair at any aspect or framing (`the_stop_signs_chop_lands_on_the_crosshair`). Its
`automatic` cadence swings again while the button is held, a `semi` one once per press; with `recoil@raptor` moving the raptor's hand half as far. A weapon whose costs are
all free is armed for a bot whatever its ammo, and no standoff is past where its weapon reaches, so a
bot with only a stop sign closes to 2 m and swings it.

**Damage over distance is the damage formula's**: a hitscan's, a projectile's or a flame's
`damage` reads `distance` (`ShotInputs::distance`), worked out again at each hit from the shot's
inputs and the shooter's random stream (`Formula::at_distance`); `if distance < 5 then … else …`
puts a bend where it wants one. A hitscan measures from the eye to each pellet's hit and rounds a
body's share once, after the pellets are added; a flame from the eye to the hit, leaving afterburn
alone; a projectile from where its shooter is to the blast, as the `Explosion`'s `scale` against
the damage at **`REFERENCE_DISTANCE`** (5 m), which is what the shooter's own blast takes. Every
other field, and `.get()`, reads the reference distance. Bots weigh a weapon by the same formula,
and the weapon editor graphs it from 0.5 m to a quarter past where it stops changing.

**Almost every number in a spec is a `Formula`** ([`src/common/formula.rs`](src/common/formula.rs),
[documentation/weapon-formulas.md](documentation/weapon-formulas.md)): a literal, or `=` and a
birdbrain expression reading `rev`, `revved`, `firing`, `shot`, `pellet` and `distance` (`ShotInputs`) and
drawing random numbers. `pull_trigger` resolves every formula of the button fired into a plain copy
carried by value in `WeaponActionFired`, so firing systems read `.get()` and know nothing of shots;
outside a shot `.get()` is the nominal value settled at load (`ShotInputs::NOMINAL`, every draw at
its middle), which bots, the nav bake and the editor read. Postcard writes a formula's value only.
The weapon editor graphs an expression against the input it reads. **The draws are the server's
alone** (`ShotRandom`, [`src/game/shot_random.rs`](src/game/shot_random.rs)): a stream per player
from a secret rolled at startup, so no client can tell where its next shot strays and aim against
it; a client never predicts a shot's spread. A hitscan's or projectile's `spread` is a
`Formula<Vec2>` in meters across per meter ahead, a hitscan's resolved once per pellet.

**A weapon may have barrels** (`Weapon::rev`, `RevSpec { up, down }`; the minigun): holding the
primary spins them and fires once they reach `RevSpec::fires_at` of full speed (0.2 on the minigun, so the spin-up's shots pay the spread that narrows with `rev`), and a `WeaponAction::Spin` button spins
them without firing ([`src/game/spin.rs`](src/game/spin.rs)). **`Spin` is predicted**, as `Sights`
is: spinning is never refused, so `spin_the_barrels` runs on every `Simulated` body, and the recoil
guess waits for `fires_at` as `pull_trigger` does. A switch starts the next weapon's barrels still.
While they turn at all a body moves at `RevSpec::walk` of its usual speed (`step`'s `slowed`, from
the last tick's `Spin`). A prop bone with `spins` turns about the prop's `Z` through its pivot by
the body's `BarrelTurn`, which each machine counts from `Spin::speed` for drawing only.

**A critical hit belongs to the shot**: `WeaponActionFired::critical`, copied
onto a projectile and its `Explosion`, and recorded in `Cause::critical`. It
is `CRIT_MULTIPLIER` (3) times the damage at `REFERENCE_DISTANCE`, whatever the hit's distance,
and a headshot does not stack on it; a blast's splash falloff still
applies, the shooter's own splash and anybody's knockback are not raised, and a
reflected projectile is a crit only if the reflector's airblast was. A body fires them while
its `Condition::crit_boosted` is set, which only the post-game does, for the
winners.

`ProjectileSpec` ([`src/common/projectile.rs`](src/common/projectile.rs)) is
a handful of numbers, and the rocket launcher's two barrels, the pipe bomb and the
TF2C-style RPG are all values of it. A grenade is a rocket that falls, spins,
bounces and goes off on a timer.

**Weapons are pack content, not map content.** Every pack's `weapons/*.toml`,
a weapon per file keyed by its stem, a later pack's file of the same name
retuning it, and `loadouts.toml`, read at `Startup` through
[`src/common/assets.rs`](src/common/assets.rs) — a trait that reads a file and
lists a folder. Nothing behind a `fetch` can enumerate a directory, so the
browser build replaces `NativeFiles`, answering `list` from a manifest, and one
line in `GamePlugin`. What each field means is
[`assets/default/weapons/README.md`](assets/default/weapons/README.md). There is **no second catalog written in Rust**: one that
drifted from the files would be a game that plays differently under test than
it does in front of you.

A bad file is not fatal. A file that will not parse leaves the catalog as it
was; a bad entry — a colliding id, a default outside its own permitted list, a
loadout naming a weapon nobody defines — is dropped with a line saying which
file and why. The failure then reads as "the Mercenary has no rocket launcher",
which you can see, rather than as a panic on a listen server with people
connected.

A class's starting **health** and its **armor** cap are `health` and `armor`
on its entry in `loadouts.toml` (absent are `DEFAULT_HEALTH` and
`DEFAULT_MAX_ARMOR`), read by `spawn_player`.

**A class states what it may carry, per slot**, and there are six named slots
(`Primary`, `Secondary`, `Melee`, `Utility`, `Gadget`, `Special`). A class that
uses three leaves three empty. Slots decide what a body *spawns* with; what
it carries afterward is unbounded (see below). Nobody picks a class yet, so `Class::Mercenary`
is the placeholder everybody plays as — deliberately a sampler, *permitting* one
of every kind of action, so the whole table is reachable through a mode's
loadout or a pickup. A slot with no `default` spawns empty; the Mercenary
starts with no rifle and no wrench.
`the_placeholder_class_carries_one_of_everything` is what fails when a new
variant is wired to nothing. It decides what a body *carries* and nothing
else: a corpse's build is still read off the rig, because keying a *corpse* on a class is the bug
that replicated every corpse in the game correctly except a player's.

`dress_new_players` does build a body's rig from its `Class` now, which is a
different thing: a rig is built once, from a component the body has, and a
corpse still reads its build off whatever rig it ended up with. Two details
there are load-bearing. It is **keyed on the absence of a rig, not on
`Added<Class>`** — a `Class` is `replicate_once` and arrives in its own
message, so a body keyed on the class arriving would go undressed for the rest
of the match if it turned up a frame late, and undressed is invisible rather
than an error. And `dress_bodies_from_elsewhere` carries a `Without<Player>`,
because a player's body has a `Class` too now and that system inserts no
`SkeletonRoot` — a player dressed by the wrong one is drawn half a meter off
the ground.

**The catalog and the class builds are one description each, held by the
authority.** A client is sent the files they are read from — the weapon files,
`loadouts.toml`, the body files, the rigs — and once the server's files are
mounted it reads them with the same loaders the server used
([`resource::sync`](src/common/resource/sync.rs), `Assets::match_packs`), so a
server can ship its own weapons and builds and nobody else needs the files.

A client rigs its bodies from its own pack until the server's builds arrive,
which can be after the bodies did, so `rebuild_rigs_for_new_builds` re-rigs any
body whose rig no longer matches its class. Corpses are left alone: they keep
the build they died with.

Its collections are **lists and not maps**, and the on-disk types are
`BTreeMap`s, because a `HashMap` walks in an order nobody chose and two reads
of the same files would compare unequal.

**A body carries ids, never numbers.** `Equipped` — the carried `WeaponId`s,
starting weapons first and pickups after, and the one held — and `Ammo`,
keyed by weapon id rather than by place in that list since the two arrive
in different packets, are replicated and neither is predicted; a client
guessing its switch landed is the same mistake as guessing a kill, and the
price is a HUD naming a new weapon a round trip late. `Equipped` is one
component rather than two for the reason the corpse layer already paid for:
replication does not promise to deliver two components in one packet, and half
an answer is a body nothing can describe. A `WeaponId` is a hash of its name
rather than an index, because an index is a fact about the order a catalog
loaded in.

An id and the catalog that describes it arrive on different channels, so a
body really can be holding a weapon nobody can name yet. **Nothing caches a
resolution**: an id is looked up every time it is drawn, and one that resolves
to nothing draws blank. Key on absence, not on arrival.

Things worth knowing before touching `src/game/projectile.rs`:

- **The move is swept**, against the walls and the hitboxes at once, using the
  same two functions hit registration uses (`trace`, `CollisionWorld::ray_hit`).
  A rocket covers half a meter a tick and a wall slab is half a meter thick, so
  a teleport-then-overlap test waves it straight through.
- **Bounces are resolved inside the step**, bounded at four contacts. A pipe
  thrown into a corner meets two walls in the same 15 ms.
- **A projectile never direct-hits the body that fired it** — the muzzle is
  inside your own hitbox. That is not a friendly-fire rule: your own splash
  hurts you like anyone else's, because there are no teams.
- **The spec is copied onto the projectile**, so switching weapons cannot reach
  back and change a shot that has already left.
- Position goes through `PhysicsBody`, which buys interpolation for free —
  drawn at the tick, a 30 m/s rocket visibly stutters.

### Choosing a weapon

A weapon names its **bucket** — the digit that draws it, `1`–`9`, as in
Source — and a **deploy** time, in `weapons/{key}.toml`. A bucket is the weapon's;
a `Slot` is a place in a class's loadout, and the two are deliberately not
the same thing. Several weapons may share a bucket: pressing its digit again
moves along them, in the order they were carried (a class's starting
weapons, then pickups), and the wheel steps through
everything carried (up is back toward `1`).

**What is chosen and what is held are two things.** Choosing moves only
`WeaponSelection::highlight`; one switch is sent when it settles
(`SETTLE_SECONDS` of quiet) or on a left click, and a right click cancels.
A switch per notch would have the server draw every weapon scrolled past,
restarting its deploy and canceling a reload nobody meant to touch. A digit
for a bucket of one weapon chooses between nothing, so it switches at once.
The confirming or canceling click is the selector's: `choose_weapons` takes it
back off the latch until the button is let go, and the recoil guess asks
`holds_the_buttons` — otherwise the click that picks a rifle also fires the
launcher it is leaving.

**What "again" means is decided on the machine with the keyboard**
([`src/game/weapon_select.rs`](src/game/weapon_select.rs)) and sent as a
plain `WeaponId`, never a place in the list, because "next in bucket 2" depends on what is held and a
replayed tick must reach the same loadout from the same input. While the
selector is open a second press moves on from the highlight, not from the replicated `Equipped`, which
is a round trip behind: from that, a quick double-tap would choose the same
weapon twice.

**A weapon being drawn neither fires nor reloads.** `select_weapons` starts
`Trigger`'s deploy clock and `reload_weapons` and `pull_trigger` wait on it; a
press made during it is dropped, not saved for later. A body spawns ready. The
model's `deploy` clip is stretched to the deploy time, as a reload's is, and a
client's recoil guess waits it out from the moment it *sees* the switch.

The selector ([`src/game/weapon_select_hud.rs`](src/game/weapon_select_hud.rs))
is the row of buckets across the top, the open one a card per weapon with its
thumbnail on the HUD's panel shapes. It only draws `WeaponSelection`.
`bake_what_we_carry` bakes every carried model rather than only the one in
hand, because a prop is photographed when it is baked.

### Raising the sights

A `scope` action ([`src/game/sights.rs`](src/game/sights.rs)) toggles a body's
`Sights` on each press, or holds them up while held when its input says `hold_sights`: the weapon comes up to its prop's sighted pose
(`ViewmodelSpec::sighted`, the Fit workspace's Hold panel) over the scope's
`raise` seconds and back down over `lower`, the viewmodel moving between the
two framings. Only once it is all the way up does the view narrow to the
scope's `fov` (`widen_the_view`, first person only), the mouse turn at
`look_speed` (`gather_aim`), and the primary fire the weapon's
`scoped_primary` in place of `primary` (`Sights::mounted`, read by
`pull_trigger`); lowering drops all three at once. A switch, or a condition
that forbids firing, puts the sights down. **`Sights` is predicted**: scoping is
never refused, so `work_the_sights` runs on every `Simulated` body, a client's
own included, reading the press straight from `Inputs` rather than from a
fired action, and Lightyear rolls it back where the server disagrees (a switch
or a condition the client heard of late). `pull_trigger` skips a scope, so a
press writes no `WeaponActionFired` or `Effect::Fired`: nothing kicks and no
bot hears it. A press toggles only as the button goes down (`Sights::button_down`),
so a server repeating a late tick's input sees one press, not up and back down.
`scoped_primary` needs the scope on the secondary; the loader leaves out a
weapon with one and no scope there.

**A scope with `laser_dot` shows everybody where it is aimed**
([`src/game/laser_dot.rs`](src/game/laser_dot.rs)): while sighted, the
authority traces the scoped primary's ray each tick, walls and bodies, into a
replicated `LaserDot` on the body (`None` while not sighted or when the ray
reaches nothing), and every machine draws one red quad there, facing the view,
lifted toward it and widened with distance. **The sniper's own machine draws
its own dot** instead, traced as it draws from the drawn eye along the latch's
aim (`our_own_dot`), since the replicated one trails the mouse by a round trip;
it decides nothing, so it is not predicted and never corrected. A rechamber
hides the viewed body's dot while it has the rifle down, on drawing only.
`LaserDotPlugin` is added in `launch.rs` and joins the shared warm-up; the trace
is `WeaponPlugin`'s.

As the sights rise, black closes in from the screen's edges until only the
weapon is left and the scope's lens is the one view out
([`src/game/scope_vignette.rs`](src/game/scope_vignette.rs)): a quad on the
viewmodel layer behind the weapon, so it hides the world and depth hides it
behind the weapon, darkened by `Sights::raised` both ways and joined to the
shared warm-up. The narrower view lands once it is black, so the swap is never
seen. A scope's `rechamber` (0.5 s on the sniper rifle) brings the weapon
down that long after a sighted shot, as if working its bolt, and back up to land
in the scope as the cooldown ends, so its arrival says the next shot is ready
(`Rechamber`, timed on each machine from the viewed body's `ShotSeen` and the
interval of what fired). It is drawing only: `Sights` stays up, so the next
shot is the scoped one, but everything that draws or aims asks `sights::shown`,
which lowers the weapon, opens the vignette, and gives back the player's own
field of view and mouse speed while it is down.

### Pulling a trigger, and paying for it

Every firing system reads `WeaponActionFired`, which `pull_trigger` writes
after taking the `PlayerInput::attack` latch **once**. Several firing systems
each taking the latch for themselves is a race where whichever ran first ate
the press.

**The action travels by value.** `pull_trigger` is the only thing that asks
what a body is holding, and what it found is what everything downstream answers
for — the same rule `launch` follows when it copies a spec onto a projectile,
so a weapon switched in the same tick cannot change a shot already decided on.
It also means a firing system needs no access to a loadout at all, which is
what took `fire_hitscan` off a component only the authority has ever had.
`the_action_that_was_fired_is_the_one_the_message_carries` pins it.

Whether holding a button keeps firing is the `Cadence` mounted on it — a
`semi` button has an `interval` too, so clicking cannot outrun a rocket
launcher, and a press inside it is dropped — and the
cooldown lives in a `Trigger` on the body — **one clock per button**, because
one would let an alt-fire's cooldown eat the stream the primary is meant to be
putting out, which reads as lag rather than as a bug. It counts *down*, so the
default of zero is a body that may fire immediately; counting up would make a
freshly spawned player wait out an interval before their first shot and read as
a misfire. The rate is quantized to whole ticks, deliberately: carrying the
remainder would let a weapon that had been idle empty several shots on
consecutive ticks.

**Ammo is spent in `pull_trigger` and nowhere else**, because that is already
the one place that decides a shot happens, so it is the one place that can
decline for want of a round. A firing system debiting its own pool would be
several writers on one number. A shot that cannot be paid for writes no message
*and* arms no cooldown, so an empty weapon is silent and instantly ready rather
than dry-firing on a timer.

`reload_weapons` is the only thing that *starts* a reload — asked for with `R`,
after a second without firing if the player's `AutoReload` is on (their
`PlayerSettings`, see "Player settings" in
[documentation/arena.md](documentation/arena.md)), or automatically once the
clip is empty, because a weapon that needed a
keypress to become useful again reads as broken before it reads as empty. A
clip that is merely short does not top up while you are firing, or the
magazine size would mean nothing. Switching weapons cancels a reload rather than remembering it: a clip
that filled in a holster is a weapon reloading with nobody holding it. **A
shot cancels one too**, in `pull_trigger` where the shot is paid for: firing
with a round left is choosing to fire rather than to reload.

**Recoil is drawn, not simulated** ([`src/game/recoil.rs`](src/game/recoil.rs)).
Every shot the authority decides becomes an `Effect::Fired`, relayed like a
tracer; every machine turns it into a kick for that body. A client starts its
own kick from its own mouse press, guessed from what it can see (condition,
replicated ammo, its own cooldown), and skips its own `Fired` when it
arrives — waiting a round trip for your own recoil is lag you feel. Each view
plays the held prop's own kick where it ships one — `recoil`/`alt_recoil` on
the body, `fire`/`alt_fire` on the viewmodel, which has a stack of its own and
whose arms are solved onto the kicked weapon — and the shared
`animations/recoil.gpa` where it does not.

**Reloads are drawn from the replicated `Ammo`**
([`src/game/reloading.rs`](src/game/reloading.rs)), not from an event: a reload
starting — or starting again, a shell at a time — starts the clip, one cut
short ends it, and a body seen mid-reload starts it partway. A kick plays out first, whether it
was seen before the reload or after, and each view's reload clip then plays whole over the time
left, at most twice its pace (`MOST_HURRIED`). The clip is
*fitted* to the weapon's reload time (`Performance::start_fitted`), since that
is gameplay and differs per weapon; `body_reload` on the body and `reload` on
the viewmodel, each falling back to the shared `animations/reload.gpa`.
**A clip moves a hand by moving its grip**: an arm effector in `Space::Grip`
is an offset from that hand's grip in the weapon's axes, read by
`grip_offsets` and solved by the grip, so the shared reload takes the support
hand to the magazine well and back without a second solver over the arms.

**A body flinches when it is hurt** ([`src/game/flinch.rs`](src/game/flinch.rs)),
from the `DamageDealt` every machine already reads, as hard as the hit hurt
(`Playing::strength`, not the weight, which `fade` owns). The flinch layer claims
nothing, so it composes onto whatever won — a taunt included — and one of four
clips is picked by the way the hit traveled in the body's own frame. Every
`SkeletonAnimator` brings a `ClipStack` and `play_the_clips` takes bodies with
no `Player` (aiming level), so an animation grid's bodies flinch too; a
corpse has no animator and does not.

**`Magazine.clip: None` is the minigun**: no magazine, each shot straight out
of the reserve, never reloads. Stated as an absent clip rather than as a clip
the size of the reserve, because the second is a lie the reload system then has
to keep believing.

Everything in `WeaponPlugin` consumes mutable state inside `FixedUpdate`, which
the rest of the fixed loop is forbidden from doing. It is correct there because
the whole plugin is in `NetSystems::Authority` and a rollback replays only a
client's own movement. Anything that stops being authority-only stops being
allowed to spend.

### Fire

Fire is the first source whose interesting half happens *after* the hit, and
it needed no new machinery for that: `burn` sits in `Deal` and writes a
`Damage` every half second like anything else would.

- **`Burning` is the state and the tag.** It carries who lit it last, which is
  who afterburn is credited to — the shooter may be dead or gone by the time
  the last tick lands.
- **Re-lighting resets the timer, never extends or maxes it.** A short burn on
  top of a long one is a short burn. But re-lighting deliberately does *not*
  touch `until_next`: a flamethrower re-lights ten times a second, and pushing
  the next tick out each time is a burn that never ticks while somebody keeps
  burning you. That one is easy to "fix" into a bug and has a test.
- **The cone is sampled, and the sampling is worth nothing.** A puff is
  `FlameSpec::rays` traces and a body caught by four of them takes one puff. A
  weapon that hurt more because it was traced more finely would be a weapon
  whose damage is a fidelity setting. There is no RNG in the spread — a fixed
  pattern is what a server can re-run and what a player can learn to aim.
- **Being on fire is an input to how a body is drawn, not a `BodyTint`
  written onto it.** What is drawn is `OnFire`, a replicated marker the
  authority keeps on exactly the bodies with `Burning`
  (`show_who_is_on_fire`), so solo, host and client draw it alike; `Burning`,
  whose timers change every tick, never leaves the authority. Overwriting the tint means remembering what was underneath and putting
  it back, and forgetting leaves a body scorched for the rest of the match.
  `body_look` in [`body_mesh.rs`](src/game/body_mesh.rs) is the one place that
  decides, and `recolor_bodies` swaps materials on the existing parts rather
  than rebuilding a body because somebody set it on fire.
- **Fire is a glow, not a hue.** It used to lerp the base color toward
  orange, which worked while every body was the same gray; now that a body's
  color is its team, an emissive term (`BURNING_GLOW`) is the one signal that
  reads the same on all four of them. A burning red pulling further toward
  red is a burning body you cannot see. It is faint now that the afterburn's
  flames show the fire.

**Flames are particles** ([`src/game/flame_jet.rs`](src/game/flame_jet.rs)),
a `bevy_hanabi` emitter per body lit by each `ShotSeen`, at the muzzle (the
viewmodel's in first person). Each flies straight down the cone for three
quarters of its range, or to a quarter short of a wall, then brakes to a
stop at the end of the range while it rises and fades. A body `OnFire` has
an emitter of the same flames rising from inside its hull, drawn in first
person too, since the glow is faint. While the body we see out of is `OnFire`, 2D flames from the same sheet rise
up the HUD: quick ones in the strips left and right of the safe zone, tallest at the window's
edges, and bigger, fainter ones along the whole bottom, which the safe zone pushes aside
([`src/game/hud_fire.rs`](src/game/hud_fire.rs)). Each corpse or gib of a body that died burning is
marked `DiedBurning` (`raise_ragdolls`, replicated once) and smolders for as
long as it lies there: half the afterburn's flames, a third the size, rising
a sixth as fast and lasting twice as long, started in the middle half of the box
round its kept bones (`Ragdoll::bounds`). Each flame is a billboard from a generated sheet of flame
shapes (`flame_sheet`), stood upright on screen rather than along its flight,
since a flame flying away from the eye would be a sliver. They are unlit and
brighter than one, so they glow and light nothing. The traced cone is drawn
only on `F6`. The flamethrower's `fire` and `recoil` clips are a flat pull back that
outlasts its shot interval, so each shot restarts the same pose and the clip's
`blend_out` takes the weapon home after the trigger is let go.

**An airblast hurts nobody** ([`src/game/airblast.rs`](src/game/airblast.rs),
`AirblastSpec`), so `apply_damage` never sees it and each of its parts asks
`Allegiances` itself: a body it may hurt is pushed along the aim (an
`Impulse`), a hostile projectile in the cone is turned along the aim and
becomes the airblaster's — owner, shooter, and so whose distance its blast is
scaled by, its fuse and bounces starting again — and a teammate on fire is put
out. A projectile's blast is measured from its shooter, or from where it was
fired once they are gone. Each part is a field, so a
weapon can push without reflecting. It runs in `Deal` before
`step_projectiles`, so a rocket turned this tick flies back this tick, and its
cone is an `Effect::Gust`, which bots hear like a shot. What a player sees is a smoke ring
([`src/game/gust_ring.rs`](src/game/gust_ring.rs)): a burst of puffs from a generated sheet,
started on a circle round the muzzle and flown down the aim, widening with the cone and coming to
rest at its end; the cone itself is drawn on `F6`.

**A blast is a fireball** ([`src/game/blast_cloud.rs`](src/game/blast_cloud.rs)): one burst per
`Effect::Blast`, clouds started in a small sphere and flown outward to rest inside the damage
radius over a quarter second, burning yellow-orange, red, dark red, black, gray and a white that
fades out (`BURN`). The clouds are white SVGs, `particles/svg/cloud_{1..8}.svg`, rasterized into
one sheet at startup; a pack without them draws the airblast's puffs. The damage sphere is drawn
on `F6`.

**A projectile may trail clouds** ([`src/game/rocket_trail.rs`](src/game/rocket_trail.rs)):
`trail = "cloud"` on its spec in `weapons/{key}.toml` (the rocket launcher and the RPG). The blast's
clouds, lasting longer and burning on to white, then fading as they grow, with no gravity, left where it passed, a dozen per meter. The emitter is its own
entity replaying the projectile's drawn path 10 cm behind it, so our own shot trails from the
barrel; when the projectile goes it runs on to where the projectile was going a tick on, stopped
at a wall, since the drawn position lags the simulated one, and stops; it is despawned once its
clouds fade. It cuts across a
bounce, so nothing that bounces has one (`only_projectiles_that_never_bounce_trail`).

**A shot flashes at the muzzle** ([`src/game/muzzle_flash.rs`](src/game/muzzle_flash.rs)) when
its prop turns one on: `[muzzle.flash]` (the Fit workspace's Hold panel, under the muzzle) sizes a
truncated cone along the weapon's `-Z`, from a ring at the muzzle to a crown of points. It is four
nested crowns, red outside to cream in the middle, in one mesh with the outer layer first in the
index buffer, drawn blended with no depth write and no culling, so each inner layer lands on the
one outside it from any angle while the world's depth still hides it. The shader reads progress
from the `MeshTag`: the points grow out to the crown, then an eraser of the same shape follows from
the muzzle, every layer on one
schedule, so the erase edges move as one shrunken copy of the flash. Lit by `ShotSeen` like recoil, so nothing is sent: one under the
body's held weapon, one under the viewmodel while that body is viewed in first person, each placed
every frame from where the weapon is drawn and moved by the prop bone `[muzzle]` names in `bone`,
if any, as the parts on that bone are (renaming or removing the bone carries to it). Fit previews it at the muzzle when asked
(`FlashPreview`, view state): continuous, with a pause, or still at a time picked on a slider.

`ProjectileEmitter` fires a spec along its own forward on an interval.
Nothing places one: the player's key for it is gone, and it is meant to come
back as a map feature.

## Which end of the wire this is

`NetRole` ([`src/common/net.rs`](src/common/net.rs)) is `Solo`, `Host { port }`,
`Listen { port }` or `Client { host, port }`, and **the default is `Solo` — a closed game with no
socket at all**. Opening the editor to lay out a room must not involve the
network, so a solo game is a real role rather than a server nobody connected
to; making it a degenerate listen server would put a loopback connection in the
way of the one thing this editor exists to make fast.

**A browser never hosts.** On wasm `NetRole::Listen`, `NetRole::Host` and `NetRequest::Host` do not exist, so code
that matches them fails to compile there rather than at runtime; Lightyear's `ServerPlugins` and
`replicate_what_is_networked` are not added, the Multiplayer menu has no Host entry, and clap
refuses `--serve`. Ask `NetRole::hosting_port` rather than matching `Listen`. A browser build is
`Solo` or `Client`, so the authority for other people always runs natively and may use threads.

`--serve [PORT]` is a **listen server, not a dedicated one**: the window still
opens, the editor is still there, and the host is a player. That is what makes
between-round editing testable with somebody else standing in the map.

**A hosted match's authority is a second `App`, with its own `World`, on a thread of its own**
([`src/server/`](src/server/mod.rs), area E of
[documentation/netcode-rework.md](documentation/netcode-rework.md)), stepped one tick at a time
at `TICK_HZ`, each `update` one fixed tick and then Lightyear's send, so clients get a state every
tick whatever the host's window is doing. The roles split by `World`:

| `World` | Role | `is_authority` | `serves` | `edits_the_map` |
| --- | --- | --- | --- | --- |
| window, solo | `Solo` | yes | no | yes |
| window, hosting | `Host { port }` | no | no | yes |
| the server app | `Listen { port }` | yes | yes | no |
| window, joined elsewhere | `Client { .. }` | no | no | no |

- **The host's window is a client of its server**, over Lightyear's in-process crossbeam link
  (`CrossbeamIo`), predicted and corrected as any client is. The server spawns that link itself
  (`link_the_host`) and marks it `HostLink`. The UDP socket and LAN discovery's responder are the
  server app's. `NetRequest::Host` and `--serve` set `Host`; only the server app is `Listen`.
- **What the window edits reaches the server as host commands**
  ([`src/common/host_commands.rs`](src/common/host_commands.rs), [`src/server/commands.rs`](src/server/commands.rs)),
  client-to-server messages believed only from the `HostLink`: the map's blueprint text
  (`HostMap`, sent outside Play by byte comparison, and always before a `Play`), `Play` and
  `EndRound`, the Server tab's settings and listing, the sun bake's and the BSP bake's hashes, every path's draped line
  (the server bakes no rooms to drape onto), `BakesLanded`, the printed postcards and `Close`.
  Only the last mode request in a server frame counts. The server mounts
  a kept map's lock from `HostMap`'s file path, as the window does. The server is built from a `ServerSetup` the window gathers when hosting starts
  (`GatherSetup`), through the `HostRecipe` the app binary inserts.
- **A mode change on the host's window is a request.** `take_mode_requests` takes a pending Play,
  or a pending map editor while the server plays, before `StateTransition` and after round prep's
  hold, and asks the server; the window then follows `MatchMode` as any client does. So round prep
  holds F5 until the window's bakes land, and the server reads finished caches
  (`cache/nav/`, `cache/lightmap/`). The server never bakes. Round prep never holds a `Play` the
  window follows because its server already plays. `ServerMode` is forgotten on every role change.
- **Ask which question you mean.** `edits_the_map` (`Solo` or `Host`): the editor, undo, the
  bakes, round prep and printing postcards. `takes_the_servers_files` (`Client` only): adopting a
  server's map and fetching its files; the host's window shares its server's packs.
  `takes_the_servers_world` (`Client` or `Host`): what replication brought goes on leaving.
  `serves` (`Listen` only): sending to clients and answering LAN discovery. `hosting_port`: the
  menus and the hosting summary.
- **The server app has nobody at it** (`NobodyHere`), so it never makes an `OurIdentity`.
- **The server app runs every game plugin headless**: `server::headless_base` registers the asset
  types the simulation makes (meshes, images, materials, clips) and `GizmoPlugin` without a
  renderer, and `the_server_app_runs_every_system` fails if any system there is skipped for a
  missing parameter. A system the server needs whose resource lives only in a window shows up
  there.
- **Closing** sends `Close`, keeps the window's link as `ClosingHostedServer` until the thread
  ends (or a second passes), and the server goes solo, telling its clients, before its `AppExit`
  goes through. Quitting while hosting is held until then. A thread that ends unasked is a lost
  link. The `ServerThread` component on the link tells the thread to stop when dropped and joins
  it only if it has ended, detaching one still in an update; the thread checks between warm-up
  updates too.
- **The host's link has no netcode timeout** (`client_timeout_secs: -1`, carried in its connect
  token), so a window frame or a server warm-up longer than 3 s does not drop it and close the
  server on everybody.
- `F3` shows the link (round trip, jitter, packets in, rollbacks, the largest correction) and, on
  the host's window, the server's tick time and missed ticks (`common::net_stats`).
- `conditioned_link_states_per_second` (ignored; run it alone) is the harness: the server app on
  its thread, the window over crossbeam at 20 fps, and a remote client over UDP behind Lightyear's
  link conditioner. It counts each remote body's states by server tick through
  `ReplicationCheckpointMap`. **Replicon drops a mutation that arrives after a newer one** unless
  the entity carries a marker registered with `need_history`; the harness puts one on the
  remote's bodies, and anything that buffers states needs the same.
`--connect HOST[:PORT]` joins one. The two conflict at the clap level.
`--profile N` (1–9) plays with `assets/user/player-N.toml` rather than the
usual player settings, so two copies on one machine are two players. Bare
`--serve` takes `DEFAULT_PORT`. The same two choices are in the `Multiplayer`
menu, which opens the connect dialog in
[`src/editor/net_menu.rs`](src/editor/net_menu.rs) — a floating
`egui::Window` rather than an `egui_dock` tab on purpose: the panels rule is
about surfaces you work in, and this is a modal question with an answer. While hosting, the menu
offers only **Close Server**, since hosting again or joining elsewhere would close it too.
While hosting, the map editor's menu bar ends, against its right edge, with
"Hosting on port N | Listening | K clients" (`hosting_summary`), the status in place of the last
two while the socket is not yet bound or has failed, so a host can see the server is open. The
host's window reads that from its server thread (`HostedStatus`, written by
`report_hosted_status`): K counts remote clients only, and a port that will not bind is a
failure ("Could Not Host", with the operating system's reason), which takes the window solo.

Two rules, and both are easy to undo:

- **A system's side is the set it is in** ([`NetSystems`](src/common/net.rs)), not a
  `run_if` of its own: `NetSystems::Authority` runs where this process decides what
  happened (solo or hosting, and with no `NetPlugin` at all), `NetSystems::Client` on a
  client of somebody else's server, and `NetSystems::NotReplayed` is left out when Lightyear
  replays fixed ticks for a rollback. Solo and the server app (`Listen`) simulate and are
  believed; a client, the host's window included, is told and draws. A plugin that puts a system in one calls `net::ensure_sets`,
  which configures the main schedules, and `net_sets_in` for any other schedule it uses
  (`OnEnter(AppMode::Play)`); a set nobody configured has no condition and runs on both
  sides, which `every_schedule_with_a_net_set_configures_it` fails for, and
  `a_client_runs_no_authority_system` fails if an authority system runs on a client. Inside
  a system that does both halves, ask `NetRole::is_authority()`, never which variant it is.
- **`NetRole` is written in exactly one place**, `apply_net_requests`, which
  reads `NetRequest`. Everything else — the CLI, the menu, the dialog — asks.
  There is nothing to tear down today; the moment there is, every caller
  already routes through the place that will do it. It also declines to write a
  role equal to the one already set, because the transport will hang off
  `Changed<NetRole>` and re-picking "Host" must not drop everybody connected.

### The dedicated server

`grackle_server` ([`src/server/dedicated.rs`](src/server/dedicated.rs),
[documentation/dedicated-server.md](documentation/dedicated-server.md)) is the server app on the
process's main thread with no window hosting it, marked by the `Dedicated` resource
([`src/common/net.rs`](src/common/net.rs)). Its role is `Listen`, and it does itself what a hosted
server is told or reads from its window:

- **It opens its map from disk** and starts Play (`start_playing`), again whenever it is not
  playing. `start_in_play` waits for a window only without `Dedicated`.
- **It bakes its own nav graph** (`bakes_the_graph`), with the nav auto-bake on, and writes it to
  `cache/nav/`. Entering Play bakes on the main thread; a map the rotation opens is baked in the
  background.
- **It rotates maps** ([`src/server/rotation.rs`](src/server/rotation.rs)): on entering
  `MatchPhase::BetweenRounds`, when no body stands, the next map is opened with `adopt`, staying
  in Play, and clients are sent it as an edit. `HoldThePreGame` (match_cycle.rs) keeps the
  countdown at its full length while the new graph or its sightlines bake, for at most
  `LONGEST_HOLD` (5 minutes). In that pre-game a seat the new map cannot give (a team it lacks, or
  a team rule that changed) goes back to choosing (`team_choice::seat_fits`).
- **Every slot is a remote client's** (`open_link_for_role`): `NobodyHere` with no `HostLink`
  caps netcode at `slots`, where a hosted server keeps one slot for its host.
- **SIGTERM and SIGINT close it** as `HostCommand::Close` does (`close_when_asked`, fed by a
  channel the `ctrlc` handler holds), so clients are told before the exit.
- **It deletes old logs and round files hourly** (`prune_old_files`), since the log's pruning runs
  only at startup. Pruning never deletes this launch's own log files (`log_file::OWN_STEM`).

**Its settings are layered: flag, then environment variable, then `server-config.toml` in the
working directory** ([`src/server/config.rs`](src/server/config.rs)). `KEYS` is the one table of
keys; a flag is the key with hyphens and a variable is `GRACKLE_` and the key in capitals. A new
setting is a row there and a field of `Own` or `ServerConfig`. A bad value stops the server at
startup; it never falls back. The file is not the Server tab's, and the server writes no settings.
`maps.allow`, `maps.deny` and `maps.rotation_mode` (`allowed` or `not_denied`) pick the rotation,
maps named by blueprint file stem, or `pack:name` for one pack's; a voting mode will be another
value of `rotation_mode`. The console's `map_allow`, `map_deny` and `map_next` change it while
the server runs.

**It writes nothing under `assets/`**, so several containers mount one `assets/` read-only, each
with its own write folder. A system added to `server::app::simulation` must keep that true.

Not built: the server bakes no sunlight (each client bakes its own), prints no postcards, and
drapes no path lines.

### Naming pack files across machines

[`src/common/resource/`](src/common/resource/mod.rs) is stage 1 of
[documentation/resource-streaming.md](documentation/resource-streaming.md); nothing sends with it
yet. A file is a `LogicalPath` inside a pack (`props/crate.gpp`, checked on construction and when
deserialized, so a path off the wire never leaves a pack) and the BLAKE3 hash of its bytes; two
files with one path and different hashes are different resources. `closure` walks what each file
names from `match_roots(map)` — the map, the tables, every weapon file and the top-level clips —
into a `Manifest`, reading names through the loader that owns each format: a feature answers
`FeatureTrait::resources_named`, so **a feature that names a pack file must list it there**
(a material it is painted with in `painted` instead), or it is not sent. A role brings every material it paints with. `HashIndex` (`cache/hashes.bin`)
keeps each local file's hash by size and modified time.

**The server's files are a pack in `Assets`** (stage 2): a `SessionPack` — a manifest over the
`downloads/objects/` store, named by hash and extension — mounted with `Assets::mount` and listed
as `<server>` above every local pack. Read game content over `assets.packs()`, and the gameplay
tables (weapons, loadouts, classes, taunts, modes, layers, body clips) over
`assets.match_packs()`, which is the server's pack alone while one is mounted, so a file only this
machine has is never in the match. `default_packs()` is the local packs, for the editors and for
what a client reads from its own disk (lang, fonts, menus); it never lists the server's. The
`AssetServer` reads the store as `object://` (`Assets::asset_path`).

**Keeping and locking** (stage 5): a pack's `pack.toml`
([`pack_info`](src/common/pack_info.rs)) names its authors, and for a kept pack where it came from
and each file's hash and authors. Every save writes the map's lock, `requires`, the paths and
hashes it needed (`save::lock_for`). **A kept pack is left out of `default_packs()`**: opening one
of its maps mounts its lock as the session pack ([`resource::lock`](src/common/resource/lock.rs)),
so its files are found by hash, and nothing else ever sees them. A client's Multiplayer menu offers
**Keep a Copy of This Round's Map**, copying the round's map (written with a lock) and every
manifest file into `assets/{server}-{date}/`; a kept map's Save is a Save As. The app binary prunes
`downloads/` at startup ([`resource::prune`](src/common/resource/prune.rs)): a session record lists
the objects it used, and what no record younger than Settings → Developer → **Keep downloads for**
(14 days) lists goes, oldest first past 1 GiB.

**The server's files reach its clients** (stage 3,
[`resource::sync`](src/common/resource/sync.rs)): the authority rebuilds a
`Manifest` — the closure of the live map, which is walked but not sent, plus the
map each round started on, the sun bake standing, as `lightmap/{hash}.bin`, the BSP bake
standing, as `cells/{hash}.bin`, and
the printed postcards, as `postcards/{slot}_{hash}.png` — when what the map names,
a saved prop, the catalog, a round, either bake or the postcards change, and sends it on connect and on change. A client compares it with its
store and its own packs (by size, then hash; a local file with the same bytes
is copied into the store), sends a `Want` naming only the hashes it lacks,
takes `Chunk`s and, once every file is stored,
mounts the session pack and writes `PacksChanged`, on which each loader reads
again, the prop cache and the material library forget what they baked, and a
lightmap and the cells go where their bakes look. Each round's map is kept and listed in
`downloads/sessions/{server}/{started}.toml`. Not being a client any more
unmounts it. Client-to-server messages carry hashes only, and a `Want` is
answered only for hashes in the current manifest. `Fetch` is the client's
progress, which the joining screen draws; the comparison runs 8 MiB of local reads a frame.

**Chunks go out under two limits** (`send_chunks`): 128 KiB a frame for all clients together
(`BYTES_PER_FRAME`), shared a 32 KiB chunk at a time in turn, since every client is sent from one
socket and a larger burst was dropped with `ENOBUFS`; and 256 KiB per client not yet reported back
(`WINDOW_BYTES`), which each client drains by sending `Received` with the bytes it took each
frame. A client that stops reading, as while it bakes, is sent no more than its window, and
Lightyear resends no more than that to it. `BulkChannel` waits `BULK_RESEND_AFTER` (100 ms) before
resending: Lightyear's own wait is 1.5 round trips, a few milliseconds on a LAN, which sent every
chunk twice.

### Finding a server on the LAN

[`src/common/lan_discovery.rs`](src/common/lan_discovery.rs), native only, since a browser cannot
send a UDP broadcast. While the server browser is open, a client broadcasts a `Question` to
`255.255.255.255:27101` (`DISCOVERY_PORT`) every two seconds; a listen server whose
`ServerListing` is discoverable answers a sender on a local address (`net::is_local`) with a
`Reply`: its game port, name (blank falls back to the host's player name), MOTD, map, mode key,
netcode protocol id and build, people taking a slot (spectators and bots do not), slots, whether
bots are enabled, and the question's nonce, which times the ping. The server's address is the
reply's source address, since a server bound to every interface does not know which of its
addresses the client can reach. Every server binds the discovery port with `SO_REUSEADDR` and
`SO_REUSEPORT` (`socket2`), so several on one machine all hear a broadcast; a bind that fails is
tried again every 5 s, warned about once. A reply is up to 85 times a question's size and a UDP
source can be forged, so a server answers an address (IP and port) at most once a second and 20
replies a second in all (`Throttle`). Both sockets are non-blocking and read in `First` and `Last`,
so a datagram waits about half a frame at most, timed on a monotonic clock read at the send and
the read; a server's ping is the lowest of its last four round trips. Each datagram is a magic, `DISCOVERY_VERSION` and a postcard
body; strings are capped by characters so a reply fits one datagram, cut on sending and refused
past the cap on reading. `ServerList` exists only in `AppMode::MainMenu`, and a server silent for
`FORGET_AFTER` drops off it. A server whose netcode protocol differs is listed grayed out and
cannot be joined.

### What a networked body is

A body is one entity on every machine, in four layers. Which layer a component
belongs to decides who writes it and whether it crosses the wire, and almost
every bug in this area has been a component in the wrong layer.

| Layer | Components | Written by | On the wire |
| --- | --- | --- | --- |
| **State** | `PhysicsBody`, `Player`, `Stance` | the step, on the authority | replicated |
| **Consequence** | `Damageable` (+`DamageLog`) | the damage layer, on the authority only | replicated |
| **Identity** | `PlayerId`, `Team` | the server, once | `replicate_once` |
| **Intent** | `Inputs` (`ActionState<PlayerInput>`) | the owning client | client → server only |
| **Description** | `BodyRequests` | `describe_player_bodies`, on the authority | replicated |
| **Presentation** | `Skeleton`, `Pose`, `SkeletonAnimator`, `Gait`, `AnimationPhase`, `SkeletonRoot`, `BodyMesh`, `Hitboxes` | every process, locally | **never** |
| **Props** | `Ragdoll` | the authority, once | `replicate_once` |

**Where a body is looking is `Player.yaw`/`Player.pitch`**, and both ride along
in the replicated `Player`. Applying them is split across two systems, because
they do different things to a body:

- `face_bodies` turns the whole body to `yaw`, for **every** body including our
  own. It is the only writer of a body's rotation anywhere. That is not only a
  drawing question: hitboxes are built from the body's `GlobalTransform`, so a
  body left unturned has its head boxed where its head is not, and a shot that
  visibly lands does not register.
- `look_with_the_head` bends the neck and head to `pitch`, running after
  `advance_animators` and composing onto the pose it left — which is the
  arrangement that system's own docs describe for a look-at. The pitch is split
  0.4/0.6 between neck and head, because a head alone at eighty degrees reads
  as a broken neck, and the shares sum to one.

  **The head stops at 45° up and 70° down; the aim does not.** `head_pitch` is
  the one place `Player.pitch` is narrowed, so the aim stays the truth and the
  head's angle is derived from it — a second opinion about which is which is a
  body whose head and weapon disagree about where it is looking. Past the limit
  the head holds still and the weapon carries on, which is what a person does
  and what every shooter draws. Further down than up, because a body has more
  room to look at the floor and spends more time doing it.

**A spine bone's positive `X` rotation is *down*, and pitch is positive *up*,**
so the look pass negates. A bone's `+Y` runs up its length and the rig faces
`-Z`, so folding forward is positive — which is why `CROUCH_LEAN` is positive
on the chest and negative on the neck, where it lifts the head back up.

The trap underneath that is worth stating on its own, because it cost a round
trip: **the head bone's rest rotation is not identity.** Its local `-Z` points
at world `+Z`, which is *behind* the body, so a test that measures
`rotation * NEG_Z` is watching the back of the head and will happily confirm
that looking down is looking up. Measure `rotation * Z`, and assert the
convention itself first — `a_body_at_rest_faces_the_way_it_walks` exists so
that re-authoring a rest rotation fails loudly instead of quietly inverting
everybody's aim.

`face_bodies` writes the rotation exactly rather than smoothing it: from the
replicated `yaw` for a body this process steps, and from the `StateBuffer` at
the render tick for one a client draws from the past (see "Remote bodies are
drawn from the past" below), turning the short way across ±π.

**The pose chain writes `Pose` without change detection**, and `commit_poses`,
last in it, marks a pose changed only when it differs from the one last shown
(`ShownPose`). A system added to the chain writes the same way, or a body
standing still re-places its meshes every frame.

**Poses are never transmitted.** A pose is twenty-odd quaternions per body per
tick and it is the *output* of a state machine that is deterministic and
present on every machine. What crosses is the machine's input — `BodyRequests`,
nine bools — and each process runs `AnimationState` over it. `Gait` is not sent
either: it is advanced from ground covered, and the ground covered is
`PhysicsBody`, which is. `AnimationPhase` is derived from `PlayerId` by
`phase_bodies_by_id`, so two clients put the same body at the same point in its
cycle; an `Entity` index or an RNG would give every viewer a different answer.

#### Corpses are props, and props are replicated

A corpse is the one piece of presentation that **does** cross the wire, and the
reason is ordering rather than physics. Every arrangement where a viewer raises
its own corpse from the fact that a body died is a race against that body's
despawn: a death is *always* a despawn, the fact and the removal arrive
together, and by the time anything can copy the pose the entity has been
recycled. A `Died` message, a `Dying` marker, a tick of grace — each makes the
window narrower and none removes it, and the symptom is silent. The measured
gap got down to 1.3 ms and still lost every time.

Making the corpse a replicated entity settles it by construction: the spawn and
the despawn are on the same channel, and replication is ordered with itself.
That is also what a corpse *is* — nothing can touch one, nothing collides with
one (not even another corpse), and it takes no input. It is a prop that used to
be a person, so it goes on the wire the way a prop does.

What crosses is the **seed**, not the simulation. `Ragdoll` is
`replicate_once`: two points per bone at the moment of death, sent once and
never again, and each machine runs the same solver over them from there —
twenty bones of physics per corpse once, not per tick. A `Skeleton` still never
crosses; the corpse carries a `CorpseBuild` — the `Build` read straight
off the rig the body had — and `dress_corpses_from_elsewhere` puts the rig
back from it.

**The build comes off the rig, not off a `Class`.** Keyed on a class, every
corpse in the game replicated correctly *except* a player's — the one death
anybody actually watches — because a player's body did not carry one, and it
failed as an invisible corpse rather than as an error. Player bodies *do* carry
a `Class` now (`dress_new_players` builds their rig from it), so the bug is no
longer reachable that way; the rule stands anyway, because every body has a rig
by definition and a rig knows what it was built from, whereas not every body
has to have a class.

Four things about that are load-bearing:

- **Dressing is keyed on absence, not on `Added<Ragdoll>`.** The seed and the
  build are two components on one entity, and replication does not promise to
  deliver them in one packet. Keyed on the seed's arrival, a corpse whose build
  came a tick later is never dressed at all — three in eight, measured — and an
  undressed corpse is invisible rather than an error.
- **A corpse must never be given a `SkeletonAnimator`.** The solver owns its
  pose. That is why dressing a corpse is its own system rather than
  `dress_bodies_from_elsewhere`, which hands one out — and why that system
  carries a `Without<Ragdoll>`.
- **Only the authority retires one.** `retire_ragdolls` is split out of
  `step_ragdolls` for exactly that: a client counting down its own lifetime
  would remove something that is not its to remove, at a slightly different
  moment, since its copy started aging when the spawn arrived.
- **`RagdollShove` is relayed on `EventChannel`**, like `Effect` and for the
  same reason — it is pure geometry, so no entity mapping. Without it the
  simulation is identical on every machine except that nobody but the server
  ever saw the rocket hit the body, and corpses elsewhere would simply crumple.

`Dying` still crosses, and its one remaining job is to hide the body for the
tick it outlives itself by (`hide_the_dying`, which runs everywhere) — without
it the body stands upright inside its own corpse until the despawn lands.

### One rule: the server decides, and a client guesses only its own movement, sights and barrels

**The server simulates. Every other machine draws what it is told**, a little in
the past (see "Remote bodies are drawn from the past") — with three
exceptions, all things the server never refuses. A client runs `step_player`
on the body it controls, so moving feels immediate, `work_the_sights`, so a
scope comes up on the press, and `spin_the_barrels`, so a minigun spins up on
the press; Lightyear rewinds and replays when the server
disagrees. It fires no weapon, resolves no damage and describes no animation;
those are not predicted, because guessing a kill and being wrong is a body that
falls over and stands back up.

What holds it together is **one writer per value**. Almost every bug in this
area was two writers for one thing — a body turned by the mouse locally and by
its yaw remotely, a body spawned by the map on one end and by replication on
the other — and each showed up as something that looked unrelated to its cause.
Prediction was smeared through movement, input, damage and drawing before, and
that is what made the two ends disagree; it went back on afterward, as one
layer, changing the behavior of exactly one system.

Three markers, and they are not synonyms:

| Marker | Means | Who has it |
| --- | --- | --- |
| `Player` | this is a person's body | every body, everywhere |
| `LocalPlayer` | **this machine's view follows it** | exactly one body, or none |
| `Simulated` | **this process steps it** | every body on a server; the predicted one on a client |

`Simulated` is read by **`step_player`, `work_the_sights` and `spin_the_barrels` and nothing else**, which is the whole
difference between it and the version that got deleted: it was once a decision
five systems each had to make correctly, none of which errored on getting it
wrong. `spawn_player` adds it, because whoever stands a body up steps it, and
`claim_our_own_body` adds it to the body a client is handed. Those coincide by
construction — the server predicts a body only to the client that controls it —
so "ours", "what we drive" and "what we predict" cannot come apart.

`LocalPlayer` gates `gather_input`, `write_client_inputs`, `place_camera`,
`spawn_the_view` and `aim_the_view_at_our_body`, and answers "is this mine" in
`hide_own_body`, `draw_hitboxes` and `draw_skeletons`. `NetSystems::Authority`, which runs
with no network layer at all, so a solo game is unchanged, holds the weapon systems,
`describe_player_bodies`, all of `DamageSystems` and every system that hands out a body;
`reset_for_play` restores health only on the authority.

**Lightyear replays a rollback by re-running `FixedUpdate`**, so everything in
it runs several times on a frame where the server disagreed. That is exactly
why nothing downstream may consume what it reads — see "Three clocks" above.
The collision rebuild is in there too and is no longer authority-gated: a
client predicting movement walks into its own copy of the walls, so that copy
has to be current.

**A rollback happens only on a real disagreement**
([`src/common/protocol.rs`](src/common/protocol.rs)): `PhysicsBody` compares
within a millimeter, and `Player` within the same tolerance but without `yaw`
and `pitch`, which the step copies from the input and which can only differ by
lag — except while `catching_up` on either end (a taunt's turn limit, or catching
up after one), when the step rate-limits them and they are state. A new `Player` field is a compile error there until it is classified.

**A correction is eased in the drawing, never in the step**
([`src/game/correction.rs`](src/game/correction.rs)). Lightyear's own
`add_correction_fn` is not used: it adds the error to the live component in
`PostUpdate` and puts the simulated value back before the fixed loop, so
`interpolate_bodies`, which draws earlier, would never see it, and everything
between `PostUpdate` and the next fixed loop would read a drawn position as the
body's. Instead the drawn position and duck are remembered before Lightyear's
`RollbackSystems::Check`, compared after `EndRollback`, and the difference kept
as a `DrawnCorrection` that `interpolate_bodies` adds to the position and
`Duck::corrected` to the duck, decaying on `PredictionManager::correction_policy`
(set in `net_transport.rs`). A jump past `SNAP_DISTANCE` (2 m) is drawn where it
lands.

**The authority sanitizes a remote client's input before any step reads it**
([`src/game/input_guard.rs`](src/game/input_guard.rs), bodies with
`ControlledBy` only): non-finite aim or movement becomes the last sane value,
pitch is clamped to `PITCH_LIMIT`, yaw wrapped to `(-π, π]` and movement held to
length 1. **A tick whose input was late or lost repeats what is held and no press**: Lightyear
fills it with the last input it has, so the guard clears the presses (`PlayerInput::clear_presses`,
the list the latch is cleared by) when the body's `InputBuffer` has nothing for the tick. A client wraps its own yaw the same way in `write_client_inputs`, so
the yaw it predicts with is the yaw the server steps with; the latch itself
stays unwrapped, since the taunt view measures how far it moved each frame.

### Remote bodies are drawn from the past

**A client draws every body and projectile it does not predict about two ticks
behind the newest state it has received**
([`src/game/remote_time.rs`](src/game/remote_time.rs), area F of
[documentation/netcode-rework.md](documentation/netcode-rework.md)). Drawn at the
latest state, a body steps forward whenever a state arrives and stands still
whenever one is late, and jitter draws it moving backward; the harness counted
21 such frames in 3.4 s at 20 ms with 8 ms of jitter, and none since.

- **`StateBuffer`** on each such entity (`record_states`, `NetSystems::Client`,
  in `PreUpdate` after replication is applied): the last 16 received states,
  each `(Tick, position, yaw, pitch, duck, Stance)`, its tick the server tick that
  replication's `ConfirmHistory` resolves to through `ReplicationCheckpointMap`.
  A body that becomes `Simulated` loses its buffer.
- **`RenderTick`**, one resource, forgotten on every change of `NetRole`
  (`forget_the_render_tick`): the newest received server tick minus
  `RENDER_DELAY_TICKS` (2), advanced by this machine's clock at a speed pulled
  toward that target by at most a quarter, the error measured after the frame's
  step. It never stops and never runs backward; more than 16 ticks behind it
  jumps forward, and more than 128 ahead it starts again (a new server).
- **`sample_states`**, ungated, before `interpolate_bodies`, writes each buffer's
  `drawn()` state at the render tick: position lerped, yaw the short way. Past
  the newest state it draws the newest; with an empty buffer it draws nothing,
  and the body is drawn as before.
- **Everything that draws a body from its state reads the drawn state through
  `drawn_duck`, `drawn_stance`, `drawn_pitch` and `drawn_yaw`** (player.rs, skeleton.rs,
  held.rs, `place_camera` for a watched body, the `F4` laser) and falls back to the live value.
  The stance is buffered with the position because the box's height decides where
  its center sits over the feet; across a change of stance the feet's offset from
  the center is what is blended, so a body crouching never draws its feet jumping.
  `update_hitboxes` on a client boxes a buffered body where it is drawn, so `F4`
  and a client's own traces see what is on screen.
- **Replication still writes the latest state.** Lightyear's interpolation keeps
  its history on the same entity, but by replacing replication's write, so the
  live `Player` and `PhysicsBody` would hold delayed values for gaits,
  conditions and anything else that reads them. Only drawing reads the past.

**The server checks a shot against what its shooter saw.** The authority keeps
every body's `Hitboxes` for the last `REWIND_TICKS` (32, half a second) in a
`HitboxHistory` (`record_hitboxes`, after `update_hitboxes`, before
`DamageSystems::Deal`), each boxed by its `Player.yaw` on the tick rather than by
its `GlobalTransform`, which `face_bodies` writes after the fixed loop.
`write_client_inputs` puts how many ticks behind its own tick the client draws the
others in **`PlayerInput::behind`** — an offset, not a tick, measured once a frame
(`RenderTick::measure_behind`), so it repeats from tick to tick and Lightyear's
input compression can send it as unchanged. `sanitize_inputs` holds it to the
link's **`rewind_window`**: its measured round trip, four times its jitter, two
ticks of input lead, the render delay and 6 ticks of margin, at most `REWIND_TICKS`.
Everything with `Hitboxes` is recorded, breakables and grid bodies included, since a target with
no history at the tick seen is left out. `behind` is measured from the next tick to run, the one a
press seen on this frame is applied on.
`fire_hitscan`, `swing` and `fire_flame` take their targets from **`Rewind`**, a
`SystemParam` that answers each shooter's boxes `behind` ticks before the tick the
shot is checked on (`boxes_into`, into a buffer the system keeps), leaving out a
target whose history does not reach that tick (a body respawned since). Only a
shooter with `ControlledBy` is rewound for; a bot's and a solo player's shots are
checked at the present whatever their input says. Walls are not rewound, since the
map does not change in a round; projectiles and blasts are not, since the server
flies them. The cap is half a second, not the 200 ms first planned: a shooter sees
a body a whole round trip late, plus Lightyear's input lead (four times the jitter
and two ticks) and the render delay, which came to 310 to 360 ms at 100 ms each way.
`a_shot_hits_the_body_as_its_shooter_saw_it` is the test.

Known gaps: a projectile is despawned about two ticks before it is drawn
arriving; a corpse is raised at its body's latest position, about two ticks
ahead of where the body was drawn.

### The view is not the body

`place_camera` puts the camera at the local body's position and aims it
**straight from this machine's latch**. The camera is its own entity, not a
child of the body, and that is load-bearing: as a child it would inherit the
body's rotation, and the body's rotation is a round-trip behind. Looking around
has to be instant even when moving is not.

So aim goes to exactly one place — the latch — and comes back as `Player.yaw`
for the body. `face_bodies` turns **every** body from that one value, our own
included. Nothing writes a body's rotation from the mouse.

### Who gets a body, and when it goes away

The server spawns every body, its own included. A client never spawns one.

**There is one rule and it is about absence:**
`give_bodies_to_whoever_needs_one` hands a body to every player who should
have one and does not. That single question covers starting a solo game,
joining mid-round, being connected when the round starts, and dying — all of
which used to be a system each, with respawn lined up to be a fifth.

Asking about absence rather than about events is what makes it hold: there is
no queue to keep, no timer keyed to an entity that has already been despawned,
and nothing to get wrong when a case nobody thought of turns up.

**The respawn delay is a placeholder rather than a decision.**
When a body comes back — on a wave, after a delay, at your team's end of the
map — is a gamemode question, and this layer answers none of those. What it
guarantees is only that being alive is the resting state.

| Moment | What happens |
| --- | --- |
| Anybody seated has no body | `give_bodies_to_whoever_needs_one`, once any respawn timer is out, wearing the `Identity` they already had |
| Client's body reaches it | `claim_our_own_body` marks it `LocalPlayer` + `InputMarker` |
| Client disconnects | `ControlledBy { lifetime: SessionBased }` despawns it on the server; the despawn replicates |
| Round ends | the server's `leave_play` despawns every body; a client's despawns none, because they are not its to despawn |

`enter_play` no longer spawns anything: it rebuilds `CollisionWorld`, drops
`OurIdentity` so the new match is a new player, and turns the editor cameras off. The
body follows on the next `Update`, because by then somebody is a player with no
body.

**One entity per body, everywhere.** `Controlled` — the receiver-side half of
the server's `ControlledBy` — is how a client knows which body is its own. No
`PredictionTarget` and no `InterpolationTarget`: both make a *second* copy of a
body on the receiving end, and a second copy is a second writer.

**What is sent is marked `Networked`** ([`src/common/net.rs`](src/common/net.rs)), required by
`Player`, `Projectile`, `Ragdoll`, `CarouselBody`, `WorldProp`, `SprayAt` and `Standing`.
`replicate_what_is_networked` gives everything marked and not yet replicated
`Replicate::to_clients(NetworkTarget::All)` while hosting, so whatever stood before somebody
picked Host is sent too. A client's own body is the one exception: `spawn_body_for` replicates
it where it stands it up, together with its `PredictionTarget` and `ControlledBy`. A new kind of
replicated entity requires the marker rather than inserting `Replicate` itself.

**A client is not sent an enemy body, projectile or effect its cell cannot see** ([`src/server/sight.rs`](src/server/sight.rs),
"Which clients are sent what" in [documentation/cell-culling.md](documentation/cell-culling.md)):
each tick the server matches the BSP bake's cells round both bodies, grown by 1.5 m but never through a wall, and hides a body
out of sight for a second from that link with Lightyear's `lose_visibility`, which despawns it on that
client. The host's window, operators, a client with no living body and teammates are sent everything,
and so is everybody while the server has no cells of the map as it stands. A relayed event names a
hidden body to that client as `Entity::PLACEHOLDER` (`Unseen`, `Relayed::told`). A projectile's box
reaches 0.3 s of its flight in every direction, so it is sent before it can fly into sight; a blast
or airblast out of sight and a hidden body's recoil are not sent; a hitscan's trail always is. So a client must
expect any enemy body to come and go: key on absence, and never keep an enemy's `Entity` across frames
expecting it to stay.

### State is replicated; events are relayed

Replication carries **state**: health is a component, so a client is told the
number. It cannot carry **events** — a hit landed *here*, for *this much*, by
*this person* — because an event is not a value anything holds afterward. Two
hits of thirty in one tick and one hit of sixty leave a body at identical
health, and a client watching only the number would draw one number instead of
two, in the wrong place, credited to nobody.

So `DamageDealt`, `Died`, `Effect` and `RagdollShove` are relayed as messages by
[`src/common/net_events.rs`](src/common/net_events.rs): the server reads the
same local queue the floating numbers read and sends each record on; a client
writes what arrives into its own local queue. Everything downstream then reads
one queue and never asks where a record came from — and the damage layer stays
unaware there is a network, so a new source joining `DamageSystems::Deal` is
relayed without naming itself anywhere.

They are **feedback only** on the receiving end. Nothing a client does with a
`DamageDealt` touches a health pool, because `DamageSystems` does not run
there. A record arriving late, out of order, or not at all costs a floating
number, never a disagreement about who is alive — which is why `EventChannel` is
unordered.

**An event never lands before the replication it follows.** Each goes out as a
`Stamped` event carrying the server `Tick` it was sent on, the tick that frame's
replication carries too, and a client holds it (`Held`) until it has applied
replication from that tick or later: the newer of replicon's `ServerUpdateTick`
and `ServerMutateTicks::last_tick`, turned into server ticks by Lightyear's
`ReplicationCheckpointMap`. **Its entities are mapped through replicon's `ServerEntityMap` as it
arrives**, before the frame's replication is applied, since a killed body is despawned the tick
after its hit and a client applying both in one frame (any client under 64 fps) no longer knows it
at release (`a_killing_hit_names_its_body_though_the_despawn_came_in_the_same_frame`). An entity
not known yet is mapped again at release, and an event naming one waits for it up to `HOLD_LIMIT`
even once replication from its tick is applied, since a mutation for a later tick can be applied
before the update that spawns it; so a death naming a body spawned in the same tick finds that
body (`a_death_names_the_body_spawned_in_its_tick`). Replicon sends
nothing in a frame where nothing replicated changed, so an event held
`HOLD_LIMIT` (a quarter second) goes through anyway. Replicon's own server
events would order themselves after replication, but Lightyear 0.31 bridges
only replicon's three replication channels, so they cannot be sent.

**Records carry entities, and an entity is the sender's.** `DamageDealt` and
`Died` implement `MapEntities`, which `Relayed::map` calls at release. An entity
this machine never heard of, or has despawned, maps to `Entity::PLACEHOLDER`,
never to the server's own number, which may name an unrelated local entity.

**`Effect` travels the same way, and is the only thing the visuals read.**
[`src/common/effects.rs`](src/common/effects.rs) is a tracer or a blast — pure
geometry, no entities, so nothing about it needs mapping and one whose target
has already been despawned is still perfectly drawable. `mark_blasts` used to
read `Explosion` directly, which worked exactly as long as the only machine
that mattered was the one deciding the damage: `explode` is in
`DamageSystems::Deal`, so a client watching it would see nothing go off, ever.
Reading a queue filled either locally or off the wire is what lets the drawing
not know which it was.

Two things about tracers specifically:

- **A shot that hits nothing still writes one.** It is written before the early
  return that skips the damage, because a tracer is where the bullet went — a
  fact about the world, not about whether it found anybody. Fire into open
  space with no tracer and the weapon reads as jammed.
- **A tracer is an entity with a lifetime, not a gizmo call at the moment of
  firing.** Firing happens on the tick and drawing at frame rate, so a gizmo
  written inside `fire_hitscan` is drawn for one frame if the rates happen to
  line up and not at all if they do not.
- **What a player sees is a streak, not the tracer's gizmo**
  ([`src/game/streak.rs`](src/game/streak.rs)): a white mesh 3 m long flown
  from the shot point to where it stopped at 150 m/s, one per pellet, so a
  shotgun blast is nine, widened with distance from the view so a far one
  stays at least a pixel or so wide. `mark_tracers` writes each path as a
  `ShotPath` message, the viewed body's starting at its barrel, and spawns
  the `Tracer` that draws the line and ball only while the hitboxes are shown
  (`F4`). `StreakPlugin` is added in `launch.rs`, since it builds a mesh and a
  material, and joins the shared warm-up as the decals do.
- **A hitscan action names its `trail`** in `weapons/{key}.toml`, required on every
  one: `"streak"` above, or `"beam"` ([`src/game/beam.rs`](src/game/beam.rs),
  the sniper rifle's): a line over the whole path in the shooter's swatch, both
  ends fixed as it arrives, fading in over 0.25 s and out over the next 1 s.
  Every shot's path starts at its shooter's barrel: the viewmodel's for the
  viewed body in first person, else the held model's muzzle, else the eye.

### Projectiles are replicated, not re-simulated

Every client could step the same spec from the same origin and get the same
arc — the map is identical and the math is deterministic — right up until it
meets a body, and a client's copy of a remote body is always a little behind
the server's. A locally simulated rocket would detonate against a player who,
on the server, was never there: a puff of smoke and no damage, which reads as
the game losing a hit that plainly landed.

So the server flies it and everybody watches. `PhysicsBody` carries the
position and a client draws it from its `StateBuffer`, exactly as a body. The
stepping needs no gate of its own: `fire_projectiles`, `run_emitters` and
`step_projectiles` are all in `DamageSystems::Deal`, which is already
authority-only.

Two things had to move out of the step, because a client draws what it does not
fly:

- **Spin.** `spin_projectiles` turns the transform from the replicated
  `Projectile.spin`. Left in the step, a replicated pipe bomb would be a
  tumbling projectile that does not tumble.
- **Scale.** `dress_projectiles` sizes the transform from `spec.radius`. A
  replicated projectile is built by inserting components and never went through
  `launch`, so its transform starts at unit scale and a rocket is drawn a meter
  wide.

`Projectile.shooter` is `#[serde(skip)]`: it is only ever asked by the process
resolving the hit, which is always the authority, and skipping it keeps the
component off the list of things needing entity mapping.

### Features describe the map; the authority builds the bodies

A room is map content: every machine builds its own from the same features and
they agree because the features do. **A body is not.** It has health and
hitboxes, so something has to be believed about whether it is alive — and built
on every machine from the same feature, the copies are *different entities with
the same shape*. Shoot one on the server and the client's copy, which nobody
told anything, goes on standing there.

So `sync_animation_grids`, `follow_moved_grids` and `drive_carousels` are in
`NetSystems::Authority`. The grid *feature* still exists everywhere — it is map
content, it draws its gizmos, a mapper can still move it — but the bodies it
stands up come from the authority like every other body, and reach everybody
else by replication.

**A viewer is never told what a carousel body is.** `CarouselBody` and `OfGrid`
do not cross the wire; what does is a `PhysicsBody`, a `Class` and a
`ForcedAnimation`/`DisplaySpeed` — a body somewhere, of some build, doing
something. That is the same set of facts a player's body is drawn from, so
`dress_bodies_from_elsewhere` gives it a rig and the ordinary drawing does the
rest. Grids, cells and rosters stay on the authority, which is the only place
they mean anything.

That is why the bodies **stand in the world rather than inside the grid**. They
were children, which made moving and despawning free but made a body's
transform relative to a parent a viewer has never heard of. `OfGrid` replaces
`ChildOf`, and `follow_moved_grids` and `clear_orphaned_carousels` are the
bookkeeping that buys — the second of which is *not* authority-gated, since a
client holds these bodies and has to drop them when the grid goes.

`interpolate_bodies` is also no longer gated on `AppMode::Play`: `PhysicsBody`
is where a thing *is*, and that is as true of a body standing in a grid in the
editor as of a player mid-round. Gated, a replicated display body sits at the
origin until somebody starts a round.

**Known gaps, all of them "not sent yet" rather than "broken":**

- A remote body's flames are lit by the relayed `Effect::Fired`, but their
  spec is looked up from what it is holding, so a puff fired by somebody whose
  weapon you cannot resolve yet draws nothing.
- `BodyTint` is not replicated either, so a corpse elsewhere is drawn in its
  class's default color rather than whatever its body was tinted.

### The map every client is standing in

A client predicting its own movement steps the same physics against its own
copy of the walls, so the two copies have to *be* the same walls. When they are
not, prediction does not fail loudly — the client walks through a doorway the
server stops it at, is corrected, walks into it again, and rubber-bands there
for as long as you watch it.

[`src/common/map_sync.rs`](src/common/map_sync.rs) sends the **feature
timeline**, not the baked geometry, as the blueprint a `.gmb` holds written
compact (`save::to_wire_text`, a third smaller than the pretty `save::to_text` a file gets; both
read back by `save::parse`), the map's settings and the
server's file stem with it: features are what the editor edits, so
sending them is what will let an edit made between rounds reach everybody. The
snapshot goes on connect rather than on entering Play, because a client is in
the editor with everyone else between rounds and an empty editor is not one
anybody can work in.

- **`FeatureTimeline::adopt` is what replaces a map**, and it queues the old
  map's despawns rather than doing them, so `sync_entities` performs them
  alongside the incoming spawns. Skip it and the client stands in two maps at
  once with a `CollisionWorld` built from both — which looks like a working
  sync. The file-open path in `panels.rs` goes through the same function.
  A client handed a newer copy uses `adopt_changes` instead, which rebuilds
  only the features whose serialized form differs, as an undo does —
  adopting every resend wholesale rebuilt every room for each moved grid.
  Each snapshot carries the server's `FeatureTimeline::adoptions`, and a new
  count is another map, which the client takes with `adopt`, as opening it.
- **Re-bake room geometry after adopting.** The features have no entities until
  `sync_entities` has run, so a bake fired in the same frame bakes nothing;
  `CalculateRoomGeometry` is written and read a frame later, which is what
  makes it work.
- **`entity` is `#[serde(skip)]` on every feature, and has to stay that way.**
  A decoded feature that arrives believing it already has an entity is skipped
  by `sync_entities`, so the map is adopted and never appears.
- Only the client adopts, and the guard is on `NetRole::is_authority()` rather
  than on holding a receiver — a listen server has one too, and adopting its
  own map back would despawn the entities it is replicating.
- No history crosses: undo is a fact about whoever made the edits, and a client
  that could undo the server's map would be editing a map it does not own.
- **A client is read-only in the editor.** Nothing sends its edits upstream,
  so an edit it made would stand only until the server next sent the map —
  and into a round, where its walls would disagree with the server's.
  `spectate_while_a_client` holds it in the hidden `Tools::Spectate`, under
  which no tool runs; its panels are disabled but for Player, the File, Edit
  and Mode menus are grayed out but for Multiplayer, its save and undo chords
  do nothing, and each viewport says *Spectating host:port* top right.
  Editing between rounds as a client is the feature this stands in for.

**Edits reach clients by sending the whole map again**, not by sending the
edit. `broadcast_map_changes` re-encodes the timeline, compares it with the
bytes it last sent, and puts it on the wire if they differ. A delta protocol
would be a *second* description of a map, and two descriptions of one thing is
the shape every bug in this layer has had.

Two things keep the cost of that honest:

- **The comparison is on the bytes, not on a dirty flag.** `FeatureTimeline` is
  marked changed by selecting a feature, so a flag would broadcast the whole
  map because somebody clicked a wall. `only_an_edit_changes_the_bytes` pins
  it.
- **`RESEND_INTERVAL` is a floor of a quarter-second.** Dragging a room edits
  the timeline every frame and adopting rebuilds every feature entity and
  re-bakes, so sending at frame rate would spend a client's frame budget
  watching somebody resize a wall. An edit lands visibly late, which is the
  right way round: this is editing between rounds, not aiming. The wait is
  skipped in the frame the mode changes, and the map is sent before the mode
  (`AnnounceMode`) on the same ordered channel, so a round never starts on a
  map a client has not been sent.

A client also declines to adopt a map identical to the one it already has,
since adopting is a visible rebuild in exchange for nothing.

The wire format is the blueprint's RON, the same text a saved map is, so there is
one description of a map on disk and on the wire. A compact binary encoding of the
same blueprint, parsed as defensively as [sketch.md](documentation/sketch.md)
asks, can replace it later.

### The transport behind it

[`src/common/net_transport.rs`](src/common/net_transport.rs) is what makes a
role true, using **Lightyear** — chosen because WebTransport reaches a browser
(`renet` upstream has no transport that does) and because it ships prediction
and rollback rather than leaving them to us.

**Both `ClientPlugins` and `ServerPlugins` are always added, in every process,
including a closed solo one.** Bevy cannot add a plugin after `run()`, so
"start hosting" can never mean "add the server plugins now". What comes and
goes is a single entity, marked `NetLink`, and `Solo` holds none: nothing bound,
nothing polled, no loopback between two halves of one process. A role change
always despawns before it spawns, even from one `Listen` port to another —
rebinding in place is a half-applied state that only surfaces later. On the host's
window that entity is a netcode client over crossbeam carrying the `ServerThread`;
in the server app it is the UDP server, and the `HostLink` is one more `LinkOf`
child of it beside the UDP clients' (UDP sends only to its own `UdpLinkOfIO`
children, so the two kinds share one server entity).

Two things about assembling that entity are not optional and fail silently:

- **Every admitted connection needs a `ReplicationSender` on its `LinkOf`
  child**, which `join.rs` inserts once the link's ticket (or, on an inactive server, its hello)
  checks out; the link is `Admitted` a round trip later, once replicon has authorized it
  ([`src/common/auth/join.rs`](src/common/auth/join.rs)), so nothing sent on admission arrives
  before replication. The server endpoint is one socket;
  the child entity per client is what replication is addressed through, and
  nothing inserts this for you. A link waiting for its ticket has none and is sent no
  replication, but its hello and ticket keep it alive (`a_slow_ticket_still_admits_the_client`
  waits 4 s). An admitted link without one is a link nothing flows to, dropped on the
  server's three-second timeout, after which the client panics deep inside
  `lightyear_interpolation` on a negative tick delta.
- **The client needs `ReplicationReceiver`**, or replication metadata arrives
  with nothing willing to interpret it.
- **Send to clients with `ToClients`, never a bare `ServerMultiMessageSender`.**
  `ToClients` sends only to `Admitted` links; `ToEveryLink` reaches unadmitted ones too and
  carries only the server's hello and kicks. A system reacting to somebody joining keys on
  `Added<Admitted>`, not `Added<Connected>`, and one counting or seating clients asks
  `With<Admitted>`.
  Lightyear makes a `LinkOf` for any address that sends a packet, and it has no
  channels until its handshake makes it a `ClientOf`; a message sent to it is
  a `ChannelNotFound` error in the log, every frame. `ToClients` filters on
  `ClientOf`. A client that disconnects often sends one more packet, and
  Lightyear only removes links of connected clients, so
  `drop_links_that_never_connect` despawns a link still unconnected after
  `UNCONNECTED_LINK_SECONDS`; without it each one stayed until the server
  closed and was counted as a client.

**Every message goes on one of four channels**
([`src/common/channels.rs`](src/common/channels.rs)), registered by `channels::ensure`, which
every plugin that sends calls: `EventChannel` (unordered reliable: damage, deaths, effects,
shoves, held on a client as above), `ControlChannel` (ordered reliable: the match mode, the phase,
`ServerClosing`, team, class and picker messages, player settings, chat, soundtrack cues, and the
map snapshot with its settings, so a client is never told to play a round before it holds that round's
map), `StatusChannel` (sequenced unreliable: the countdown) and `BulkChannel` (ordered reliable,
last in every packet: pack files and postcards, their wants and receipts, spray pictures). A new message joins
one of them rather than adding a fifth. **Each link's transport has Lightyear's bandwidth limiter
on** (`channels::transport`, `LINK_BYTES_PER_SECOND`, about 80 Mbit/s each way), inserted where
a link entity is spawned or added; without it a channel's priority does nothing. Resource sync's
`WINDOW_BYTES` stays, since it is about what a client can take, not what the socket can.

`TICK_HZ` in `constants.rs` sets both `Time<Fixed>` and Lightyear's
`tick_duration`. They are the same number from one place on purpose — a tick is
the unit prediction reconciles in, and two clocks that agree by coincidence
will stop agreeing.

`NetStatus` is what the link is *doing*, as against what `NetRole` asked for.
Keep them apart: a role changes the instant a menu item is picked, whereas a
connection is attempted, takes time, and may fail. A UI reading the role would
cheerfully say "Connected" about a host that never answered. A link that **fails** — a
connect that times out, a server that goes away — asks to go solo
(`drop_a_failed_link`), so the spectating label, the read-only editor and
Disconnect go with it, and the status keeps the failure's reason. Hosts are
resolved IPv4 first, because a listen server binds IPv4 and macOS resolves
`localhost` to `::1` first. **The server does not check the address in a connect token**
(`server_addr_check: false`): it binds `0.0.0.0`, which Lightyear matches only against a token for
a loopback address, so a client that joined by the host's LAN address was ignored until it timed
out, and was left in the map editor. The check would prove only that a token was minted for this
address, and `DEV_PRIVATE_KEY` lets anybody mint one. The transport's systems run after
`apply_net_requests`, so a retry's new link resets the status before `drop_a_failed_link` reads
it; otherwise the last attempt's failure sent the retry solo at once.
`a_client_joins_by_lan_address_and_follows_the_host` runs a host and a client over real sockets.

**A client link that fails says why and goes back.** `report_status` writes one `LinkLost` per
failed client link, `Disconnected` if it was ever connected (`WasConnected`) and `FailedToConnect`
otherwise, with Lightyear's reason in words (`explain`: no answer, stopped answering, refused,
"Server Closed", a network error). Lightyear's own wording is only logged; the only text passed
through is the server's or the operating system's. `go_back_after_a_lost_link` sends the client to the mode it
joined from (`JoinedFrom`), wherever it is, and an egui window in every mode says "Disconnected"
or "Failed to Connect", the reason, and Ok (`LinkNotice`, which the main menu's `Blocker` counts).
A disconnect the player asked for writes none. **A host with clients closes the server rather
than dropping it** (`close_the_old_link`): it sends `ServerClosing` on `ControlChannel`, stops
netcode a tenth of a second later (a client disconnected first drops the message), and despawns
the server after `CLOSING_SECONDS`, opening the next role's link only then. Quitting while
clients are connected is held in `Last` until that is done (`close_the_server_before_quitting`),
since the window's own exit systems write an exit every frame once it is closed.

`DEV_PRIVATE_KEY` is compiled into the binary, so anyone with the game can mint
a token for any client id. That is the right trade for a LAN listen server with
no accounts behind it, and it is exactly what the token backend in
`documentation/sketch.md` replaces.

**Relays are received and released in `PreUpdate`, after `MessageSystems::Receive`
and `ReplicationSystems::Receive`.** Not tidiness: `FixedUpdate` runs before `Update`, so a record taken in `Update` is
not read until the next frame's fixed loop — thirteen milliseconds on this
machine, and things happen in it.

## The feature model

The core abstraction is `FeatureTrait` in
[`src/editor/editable.rs`](src/editor/editable.rs) — a `#[typetag::serde]`
trait object. Implementors today: `GlobalPoint`, `GracklePointLight`,
`EditorRoom`, `FootprintRoom`, `FootprintBlock`, `EditorTrigger`, `EditorBlock`, `EditorStairs`, `SpawnPoint`, `SpectatorCamera`, `EditorDecal`, `Prop`, `WeaponPickup`,
`AnimationDisplay`, `AnimationGrid`, `PathWalkers`, `Mirror`, `MapMaterial` and `EditorPath`.

A feature does not store bare coordinates. It stores `PointRef`s, each three
axes, absolute or relative, and an optional **base**: an expression reading
another feature's point by that feature's name, such as `=hall.bottom_center`,
`` =`Main Hall`.max `` or `=route[3]`
([documentation/named-points.md](documentation/named-points.md)). That is what
makes edits cascade: move a point and every room anchored to it follows. Every
feature has a name (by default its kind and id, `room_3`), and its node in the
timeline's plan defines that name and binds its points (`Feature::binding`), so
a base orders its feature after the one it reads, as any expression does. A
feature whose only point is its center is that point (`=origin`). Picking a
point writes a base (`PointRef::on`, `FeatureTimeline::point`); renaming a
feature rewrites every expression that reads it, and refuses a name in use.
Consequences to respect when adding a feature type:

- Implement `resolve_references()` honestly, and `parent_ids()` only for
  features named by id (a Mirror's sources): a base's feature is found from
  its reads.
- `available_point_keys()` is what an expression and the Retarget tool can
  read, each key's member written by `member_chain` (`key_chain`:
  `bottom_plane_center` is `bottom_center`, `node#3` is `[3]`); a point you
  don't publish there cannot be referenced.
- A `PointRef` cannot read its own feature — that is a cycle. A room's far
  corner can still be measured from its own min (`MaxBase::OwnMin`, which is
  what the Room tool draws unless Shift picks another point): the base lives
  beside the `PointRef`, and the Retarget tool and the corner's dropdown offer
  it through `FeatureTrait::own_bases` / `rebase_on_own`. With it, a min
  face's handle shortens the max's offset so a drag resizes rather than moves.
- **Saving, loading, undo and sending to clients need nothing per type.**
  They all go through the feature's own serde — `typetag` names the type —
  so a new `FeatureTrait` implementor saves the day it is written. What can
  still go wrong is a field that does not round-trip: anything the world can
  recompute (a resolved position, the entity) must be `#[serde(skip)]`, and
  anything that is the map must not be. Add the new type to
  `one_of_every_feature` at the bottom of [`save.rs`](src/editor/save.rs);
  `every_feature_type_survives_a_save_and_load` is the test that notices.
- **List every `PointRef` in `point_refs`.** Its base is resolved with the
  feature's fields, and a point not listed is never resolved;
  `every_point_ref_is_listed` counts them against the serialized form. A base
  that stops resolving — its feature deleted, or a Mirror's copy gone — is a
  field problem, and the feature stays where it last stood.
- **A Mirror's copies are read under it**: `` =mirror_2.hall[1].min `` is the
  first copy of `hall`'s min, and renaming `hall` rewrites that too.
- **Kinds that share a shape transmogrify**: a room, block and trigger are one
  box, and a footprint and footprint block one drawing
  ([`transmogrify.rs`](src/editor/transmogrify.rs), one family each). The
  inspector's last section turns the feature into another of its family in
  place, keeping its id, so what names its points still resolves; it is an
  ordinary undo step. A kind joins a family by answering
  `FeatureTrait::transmogrify`, and its tool builds through the same function.
- To make it visible, add its Show switch in [`show.rs`](src/tool/show.rs)
  (`GizmoVisibility` plus both matches). To make it clickable, answer
  `picked_by` if it is not a point-like marker (the default), and `pick_boxes`;
  [`MapProducts`](src/tool/map_products.rs) reads them.

**Undo is whole-map snapshots in memory**, the prop editor's model: each
feature's serialized form, in order, and the map's settings (`SavedMetadata`)
— compared rather than change-detected, since the panels hold `MapMetadata`
mutably every frame. A snapshot taken by `adopt` cannot see the settings and
takes them as they stand at the next checkpoint. Nothing records itself —
`checkpoint_when_idle` takes a snapshot whenever the map has changed and the
editor is idle (no mouse button held, no text field holding the keyboard), so
a drag or a typed name is one step and a tool cannot forget to record its edit.
Two things keep that cheap and correct:

- **A restore rebuilds only the features whose serialized form differs**,
  plus what is built on them, so undoing one wall does not respawn every room.
- **`sync_entities` bypasses change detection.** Which entity stands for which
  feature is bookkeeping, not an edit; marked as a change, it made the
  timeline read as edited every frame.

History is not saved and does not cross the wire: `adopt` — opening a file,
or a client being handed the server's map — resets it. Revert to Saved is one
undo step (`replace_as_edit`), and the map knows whether it matches its file
(`is_dirty`), which is what grays Revert out and puts the asterisk in the menu
bar.

**The Features panel is the feature list**, with a rollback bar drawn in it:
drag it past any number of rows and let go to see the map as it stood
partway through — applied once on release, not live, since each step rebuilds
what it crosses; Escape or the right button calls it off — or roll back from a
row's menu. The bar is `rollback: Option<FeatureId>` — the last feature shown,
by id, so edits above it cannot move it — and it is **view state**: not saved,
not sent, not an undo step. Adding a feature while rolled back inserts it at
the bar (`apply_feature`); it used to delete everything past it. **A round is
always played on the whole map**: the Editor → Play transition rolls to the
end and runs `sync_entities` there, before `OnEnter(Play)` bakes and builds
collision, so the rooms past the bar have entities in time.

**Rows drag to reorder**, one at a time — a row in a multiple selection does
not drag — and stop against what the feature names and what names it
(`FeatureTimeline::reorder_bounds`). Escape or the right button calls a drag
off. The range, the drop line and the cancel are
[`src/common/reorder.rs`](src/common/reorder.rs), shared with the prop
editor's list so the two cannot disagree. The bar stays between the same two
rows: dragging the feature it sits under hands it to the row above rather than
carrying it off. A feature's parents are always asked of it
(`Feature::parents` calls `parent_ids`) and never stored, so no edit can leave
them stale.

## Save format

`.gmb` is pretty RON: the map's metadata, the next id, and every feature in
order, written straight from the features' serde by
[`src/editor/save.rs`](src/editor/save.rs). RON because it writes an `f32` as
its shortest decimal, has `None`/`Some`, and reads as the Rust it came from.
**There is no version and no migration chain** — no blueprint from before this
format is read, deliberately, and a field added to a feature is simply a field.
Saves write through a `.bak` and restore it on failure.

**Map settings** are the metadata header (`MapMetadata`, saved as
`SavedMetadata`): a display name (`None` falls back to the file name),
authors, game mode, the postcards it shows, the sky (`SkyTime`), the sun's position and how bright the
ambient, sun and sky are (`Brightness`, see [documentation/sun.md](documentation/sun.md)),
and a movement section — the sprint policy (Always by
default, which makes Shift do nothing, as does Disabled) and gravity in
m/s². A setting added later is `#[serde(default)]`, so older maps open with
its default. The game never reads `MapMetadata`: `publish_movement_rules` is
the one writer of the `MovementRules` resource that `step_player`, projectiles
and ragdolls read. Settings go to clients inside the map snapshot's text, on `ControlChannel`, since
`adopt_changes` rebuilds only features whose text differs, so changing gravity
rebuilds nothing; a predicting client stepping under different gravity from the
server's is the rubber-banding `map_sync` exists to prevent.

## Strings

Every user-visible string goes through the lang layer in
[`src/common/lang.rs`](src/common/lang.rs). Never hardcode display text.
**The one exception is the material editor's panels**, which are
texture-graph's and English; Grackle's menus around them still go through
the layer.

```rust
get!("tools.select")                          // plain lookup
get!("room.messages.ghost", "me", a, "other", b)   // fills { me } / { other }
```

Placeholder syntax in the TOML files is `{ name }`. A missing key renders as
`<tools.select>` rather than panicking, so a wrong key is visible on screen and
not a crash.

**A key may hold an array of strings**, one of which is wanted at random (the
kill feed's blameless deaths). `get!` takes the first, since it is asked every
frame and a fresh pick each time would flicker. `get_random!(key, seed, ...)`
takes the entry at `seed` modulo the array's length, and a plain string for any
seed; it never draws a number itself. The caller draws one seed (any integer)
per line or widget and keeps it, so an immediate-mode UI shows the same entry
every frame.

**Lookups and filled templates are cached**, 1024 entries in two generations: a full young
generation becomes the old one and the old one is dropped, and a hit in the old one moves the
entry back, so a string asked for every frame survives. A language change, a remerge, every
`AppMode` exit (`LangCachePlugin`, before the next mode's `OnEnter`) and `lang::flush_cache()` empty it. `F3` shows its size,
hit rate, misses and rotations over the last second (`lang::cache_stats`); rotations that keep climbing
on one screen mean that screen's strings do not fit. A string whose arguments change all the time
belongs in `fill_uncached`.

Files live at `assets/<pack>/lang/<code>.toml`. Loading merges two layers: every
pack's `en-US` first as a base, then the chosen language on top, each walking
packs lowest-priority-first. So **an incomplete translation degrades to English
per key**, not to `<key>`. `default_packs()` is the stand-in until Grackle has a
real pack list; when one arrives, pass it and call `remerge()` on changes.

`de-DE` is well behind `en-US`. Because of the base layer that is cosmetic
rather than broken, which is why there is no coverage test — only
`every_language_keeps_its_placeholders`, which checks the keys a translation
does cover. Once `de-DE` catches up, replace
`an_incomplete_translation_falls_back_key_by_key` with a real coverage
assertion.

`cargo run --bin ensure_lang` stubs missing keys into non-reference files. It
writes `MISSING <key>` as the value, which will trip the placeholder test on any
key that has slots — fill those in by hand.

## Logging

Once `LogPlugin` is up, everything goes through the log macros, so it reaches `logs/`;
`eprintln!` is only for a failure before then (the command line, the lang files, the log file
itself). The command-line tools in `src/bin/` build no app and print with `println!`. Levels:

- `error!`: something the user asked for did not happen (a save, an open, a screenshot), or a bug.
- `warn!`: content skipped or defaulted (a pack file that will not parse), input refused (a host
  name that does not resolve), a cache write that failed, or a system run without what it needs
  (a missing egui context, which names its system: these find scheduling-order bugs).
- `info!`: milestones and state changes, a few a second at most.
- `debug!`: anything that may repeat every frame or tick.

A failure names its file and what was being done. Nothing logs every frame: a failure that can
repeat warns once and stays quiet until it clears (`lan_discovery`'s `read_failing`). A game
event is a `GAME_EVENT {json}` line from `telemetry::log_event`, never prose. The plan this came
from is [documentation/logging.md](documentation/logging.md).

**To open a path on the desktop, write a `RequestPathOpen`**
([`src/common/path_open.rs`](src/common/path_open.rs)): `PathOpen::Open` hands it to its default
program, `PathOpen::Reveal` shows its folder with it selected (`open -R` on macOS,
`explorer /select,` on Windows, freedesktop `FileManager1.ShowItems` over `dbus-send` on Linux,
else the folder alone). `handle_path_open_requests` runs the command on the IO pool and logs a
failure; nothing on wasm.

## Conventions

- **A map tool is a wizard entry** ([`src/tool/map_wizard.rs`](src/tool/map_wizard.rs)): a
  `Tools` variant and a row in `ENTRIES` naming its steps (a point, a loop of corners, features,
  or a named point), where a point may land (`place`: the Room, Block and Trigger tools keep the far corner at least 0.1 m from the first on every axis, so no box leaves the wizard flat), what it builds and its preview. One
  driver picks for every tool: a point through `PointPicker` (a click at the cursor, or Shift and
  a named point, which adds an offset step answered by a second click or a right click for
  none), Escape takes back the last pick and leaves with none, Enter moves on or finishes, the
  Tools tab shows the step's prompt with Next or Done, and a tool starts from the selection (a
  selected point-like feature for a point step, other features for a feature step) unless that
  would finish it, since finishing selects what was made. Shift-click in Select picks a named
  point, which the next tool takes first, and which may finish it. What a feature offers to clicks is
  `FeatureTrait::picked_by` (walls, a box from outside, a marker or nothing), gathered with its
  boxes and named points into `MapProducts` (`src/tool/map_products.rs`) once per state of the
  timeline; hover and the wizard ask it rather than matching on `type_key`. Retarget and
  a Mirror's sources (its panel's **Pick**) are hidden entries that edit a feature, a feature
  step taking only what comes before it. Other editor systems are still `Plugin`s gated on a
  `Tools` state; add those to `ToolPlugin::build` rather than to the editor directly.
- Every render layer is named in
  [`src/common/render_layers.rs`](src/common/render_layers.rs), with what draws
  it. Claim a new one there rather than writing a number at the call site;
  `RenderLayers` is not inherited, and a light only lights its own layers.
- A mesh a tool stands in the world — a drag handle, an arrow, a ring — takes
  `multicam::editor_only()`, a render layer only the editor viewports draw. It
  is hidden from the play camera by layer rather than despawned on leaving the
  editor, so no tool's teardown can forget one. `RenderLayers` is not
  inherited: every mesh entity needs it, not just the root. A model-less
  `Prop` feature's placeholder cube is on it too.
- Panels are `egui_dock` tabs — add a `TabKinds` variant in
  [`src/editor/panels.rs`](src/editor/panels.rs), not a floating `egui::Window`.
  A dialog is the exception: a modal question (the connect dialog) or a window
  every mode opens (Settings), which no one mode's dock can hold.
- Asset paths are relative to the working directory (`assets/default/...`), so
  binaries must run from the repo root.
- **Every binary links `lib.rs`; none re-declares the module tree.** `bin/grackle.rs`
  is a call to `launch::run`, where the wiring is. This used to be
  `mod common; mod editor; mod tool;`, which compiled a second copy of the
  whole tree with its own `LANG` table and its own caches. That is not a build
  time problem to get round to — a client and a server that must reach the same
  position from the same inputs cannot be two copies of the simulation, and the
  moment a second copy exists there is no way to tell which one a bug is in.
  A new binary goes in `src/bin/` and imports; if something it needs is
  `pub(crate)`, widen it rather than reaching around it.

## Comments

Comments are a cost. Write the minimum a competent reader with the code in front of them
actually needs. The `decimate-comments` skill is the pass that enforces this.

Delete:

- restatements of the code — `// increment i`, `/// Returns the name.` on `fn name()`
- section banners and decorative rules
- narration of obvious control flow
- history — what something used to do or used to be; git remembers it
- commented-out code
- design-document prose. This file and `documentation/` exist; link to them instead of
  inlining them.

Keep:

- **why**, where the why is not derivable: a constraint, a discarded alternative, a bug this
  shape prevents
- units, ranges and frames the type does not carry
- numerical hazards — cancellation, overflow, saturation, tolerance choices
- invariants a caller must uphold

One line is usually enough. A paragraph needs a reason. Module docs carry shared context so
items do not repeat it. Prefer making the code say it: a named constant, a smaller function,
or a better type removes the comment that would have explained it.

## Targeting wasm

Nothing here builds for `wasm32-unknown-unknown` today, but **every
dependency now does**: the blueprint is RON text, so `rusqlite` and its bundled
C are gone. What is left is Grackle's own code:

- **The UDP transport** in [`net_transport.rs`](src/common/net_transport.rs):
  `ServerUdpIo`/`UdpIo` do not exist on wasm, where the transport has to be
  WebTransport — the reason Lightyear was chosen.
- **`rfd` + `pollster::block_on` inside `std::thread::spawn`**
  ([`panels.rs:402`](src/editor/panels.rs:402), and the same pattern in
  [`src/prop/ui.rs`](src/prop/ui.rs) and
  [`src/material/ui.rs`](src/material/ui.rs)) — no threads on wasm, and blocking the
  main thread deadlocks — and on wasm `FileHandle::path()` and `pick_folder`
  do not exist at all, which is what the compiler stops on. All of it is on
  the *authoring* side; `src/prop/`'s reading path deliberately is not.
- **`lang.rs` reads `assets/` via `std::fs`** at first use, outside Bevy's
  `AssetServer`.

Four are already dealt with: the blueprint's SQLite (above), `objc2` is
scoped to macOS, `getrandom` has its `wasm_js` feature plus the
`getrandom_backend` rustflag in
[`.cargo/config.toml`](.cargo/config.toml) — both halves are required, the
feature alone selects nothing — and `iyes_perf_ui`, which was pinned to a git
branch rather than a release, is gone: the F3 overlay in
[`src/common/perf.rs`](src/common/perf.rs) is now a plain `bevy_egui` window
over `FrameTimeDiagnosticsPlugin`, so there is no per-Bevy-release fork to
chase.

`cargo check --lib --target wasm32-unknown-unknown` is worth running as a
probe: it now compiles every dependency and stops on nine errors in
Grackle's own code — the transport and the file dialogs above.

When adding runtime code, keep it free of these rather than porting them later.
