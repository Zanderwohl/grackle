# Netcode rework

A plan for the multiplayer fixes from the December 2026 architecture review. Each area below is
sized for one sub-session and lists the files it owns, so two sessions running at once do not
edit the same files. Phases run in order; areas inside one phase can run in parallel.

Facts this plan relies on:

- **The map never changes during a round.** A server is either in Play or in an authoring mode.
  Map edits, postcard bakes and resource-manifest rebuilds happen between rounds or while a client
  is joining. Nothing here needs to handle a map edit landing mid-round. (CLAUDE.md still says a
  map can change while a round is played, in "Baking before a round"; that text is out of date.)
- **Self-kill keys are deliberate** (suicide, explode, ignite, behead). They stay as inputs the
  server honors.
- **A browser build can never host.** Only a native build runs the authority for other people.
  A browser build is `Solo` or `Client`. Nothing enforces this yet; area A adds the gate. It also
  means the authority may use threads.
- **Internet play and wallhack protection are out of scope.** The dev key, `server_addr_check:
  false` and sending every entity to every client stay as they are.
- Lightyear 0.31 sits on bevy_replicon. A received update can be matched to its server `Tick`
  through `lightyear_replication::checkpoint` (`RepliconTick -> Tick`). Replication sends once per
  frame, in `PostUpdate`, after the fixed loop; ticks that ran in the same frame are collapsed
  into the latest state.
- Channel `priority` only takes effect when Lightyear's bandwidth limiter is on
  (`lightyear_transport`'s `PriorityManager`/`BandwidthLimiter`).

## Phases

| Phase | Areas | Why this order |
| --- | --- | --- |
| 0 | A. Authority gating and replication setup | Touches the most files. Every later area writes new systems into its sets. |
| 1 | B. Content on the wire · C. Channels and event ordering · D. Prediction and input guards | Independent of each other once A has landed. |
| 2 | E. Server timing: the authority on its own thread | Takes simulation and sends out of the render frame and gives every state a server tick, which F needs. |
| 3 | F. Remote time: interpolation, then lag compensation | Lag compensation rewinds to the tick the interpolation drew. |

## A. Authority gating and replication setup (phase 0)

Goal: a system's side (authority, client, both) and its rollback behavior are decided by which
set it is in, configured once, instead of by about 130 separate `run_if` calls.

Owns: `src/common/net.rs`, `src/common/net_transport.rs` (the `Replicate` systems only),
`src/common/net_events.rs` (the `replicate_*` systems only), every `run_if(has_authority)` /
`run_if(is_remote_client)` call site, the `Replicate` insert sites (`path_walker.rs`, `score.rs`,
`net_bodies.rs`, `spray.rs`).

- [x] Add system sets in `net.rs`: `NetSystems::Authority`, `NetSystems::Client`, and
      `NetSystems::NotReplayed` (`run_if(not(is_in_rollback))`, which the systems audit's B3
      added by hand). No `Replayable` set: replaying is what an unmarked system already does, so
      the set would carry no condition. Set conditions belong to one schedule, so configuring
      them in `NetPlugin` alone left them unconfigured in tests that add a plugin without it, and
      in every `OnEnter`/`OnExit` schedule. Instead `net::ensure_sets(app)`, called by each plugin
      that uses a set, configures the main schedules once each (`PreUpdate`, `FixedPreUpdate`,
      `FixedUpdate`, `FixedPostUpdate`, `Update`, `PostUpdate`), and
      `app.net_sets_in(OnEnter(...))` configures any other schedule. Both are idempotent.
- [x] Consider making `NetRole` a Bevy `State` with a computed `Side` state (`Authority`,
      `Client`), so role changes get `OnEnter`/`OnExit` instead of `resource_changed::<NetRole>`
      checks. `apply_net_requests` stays the one writer, through `NextState`. Decide in the
      session; the sets work either way.
      **Decided: `NetRole` stays a resource.** A state is applied in `StateTransition`, a frame
      section after the request, so the transport (which opens and closes links on the change)
      and the rest of the frame would see the old role for part of a frame. About eight systems
      react to the change today, and each needs the change itself rather than an entry or exit (two
      reset a `Local`, three despawn or reset on any change, including client to another
      client). The run conditions treat a missing `NetRole` as a closed game, which tests and
      tools rely on; `in_state` on a state nobody registered is false instead. And about 60
      systems read `Res<NetRole>` for the data it carries (host, port).
- [x] Move every gated system into a set. `DamageSystems` is configured `in_set(Authority)` as a
      whole rather than per system. A system whose body returned early on the role became a set
      member too (the client's send and receive halves, the phase announcements, resource sync's
      client steps, `clear_projectiles`, the respawn timers and body hand-out). A system that does
      different work on each side, or something on both before it asks, still asks
      `NetRole::is_authority()` inside: `reset_for_play`, `leave_play`, the match cycle's
      `OnEnter` systems, `see_shots`, `log_the_chat`, `share_our_spray`, `forget_the_postcards`,
      `adopt_the_servers_metadata`, `report_nav`, the editor panels and the round prep.
- [x] A test that builds a client app with the game plugins and fails if any system in
      `NetSystems::Authority` ran (a counting run condition, or a schedule walk).
      `a_client_runs_no_authority_system` initializes every schedule, records each authority
      system's last-run tick, runs into Play and over some ticks, and compares.
      `every_schedule_with_a_net_set_configures_it` fails for a set used in a schedule nobody
      configured (both in `src/game/mod.rs`).
- [x] One `Networked` marker, required by `Projectile`, `Ragdoll`, `CarouselBody`, `WorldProp`,
      `SprayAt`, `Standing` and path-walker bodies. One system,
      `replicate_what_is_networked`, inserts `Replicate::to_clients(NetworkTarget::All)` on
      `(With<Networked>, Without<Replicate>)` while hosting. Player bodies keep their own insert,
      since they carry `PredictionTarget` and `ControlledBy`.
      `Player` requires the marker too, which covers path walkers, bots and the host's own
      body; only a client's body (`spawn_body_for`) keeps its own insert, since that one carries
      `PredictionTarget` and `ControlledBy`. A host's body and its bots stood up while solo are
      now sent when it starts hosting, as props already were.
- [x] Hosting is native only. On `wasm32`: `NetRole::Listen` does not exist (`#[cfg]` on the
      variant, so code that matches it fails to compile there rather than at runtime),
      `ServerPlugins` and server-only sync systems are not added, the Multiplayer menu has no
      Host entry, and `--serve` is rejected by clap. LAN discovery's server half is already
      native only.
      `NetRequest::Host` and `ConnectMode::Host` are cfg'd out with it; `NetRole::hosting_port`
      answers "am I hosting" on both targets. Not added on wasm: `ServerPlugins`, the server's
      netcode and UDP imports, and `replicate_what_is_networked`. The per-feature send systems
      (`send_hits`, `announce_the_phase`, `send_map_to_new_clients` and the rest) are still added:
      they find no `Server` entity on wasm and do nothing, and `ToClients` validates there because
      `ClientPlugins` also inserts `NetworkingMetadata`. Cutting them out needs a `cfg` at each of
      about fifteen `add_systems` sites, or a hosting-only set; area B or C can take it if it
      matters. LAN discovery's sockets are native only, but its systems matched `Listen`; they now
      ask `hosting_port`, which is always `None` on wasm. The wasm probe went
      from 13 errors to 12, since `ServerUdpIo` is no longer imported there.
- [x] Update CLAUDE.md: the "Ask `NetRole::is_authority()`" rule becomes "put it in a set", and
      "Which end of the wire this is" states that a browser never hosts.

Done when: `grep -rn "run_if(has_authority)"` finds only the set configuration, one system adds
`Replicate` to non-player entities, and the tests pass.

For the later areas: a new system that runs on one side goes in `NetSystems::Authority` or
`NetSystems::Client`; its plugin calls `crate::common::net::ensure_sets(app)` and, for a schedule
other than the main ones, `app.net_sets_in(schedule)`. A new replicated entity requires
`Networked`. Area A also changed `net_transport.rs` outside its `Replicate` systems (the
`ServerPlugins` and server-import `cfg`s), and the client-side halves of `match_phase.rs`,
`match_state.rs`, `map_sync.rs`, `postcard_sync.rs` and `resource/sync.rs` now carry
`in_set` rather than an early return.

## B. Content on the wire (phase 1)

Goal: one text format for maps and one delivery path, with byte budgets, for generated files.

Owns: `src/common/map_sync.rs`, `src/common/postcard_sync.rs`, `src/common/resource/sync.rs`,
`src/common/resource/closure.rs`, `src/game/postcards.rs` (reading side only).

- [x] Map stream as RON: `map_sync` encodes with the same writer as `.gmb` (`save::to_text`) and
      decodes with the `.gmb` parser. Remove `serde_json` from `map_sync`. Keep the byte
      comparison and `adopt_changes`.
      `save::parse` also resolves references, which the JSON path left to `adopt`; resolving
      twice is harmless.
- [x] Decide whether `MetadataSnapshot` folds into the RON text. It was kept apart so a gravity
      change did not rebuild the map; since `adopt_changes` rebuilds only features whose text
      differs, folding it in may cost nothing. Check, then choose.
      **Decided: folded in.** `adopt_changes` restores from the incoming features' serialized
      state, and with no feature differing it rebuilds nothing and reports no rooms touched, so
      no bake is asked for (`a_settings_change_rebuilds_nothing`). `MapSnapshot` now carries the
      blueprint text (settings included), `opened` and the server's file stem, so the map and its
      settings arrive as one ordered message. A settings change resends the whole text, at most
      every `RESEND_INTERVAL`; the panel marking `MapMetadata` changed every frame does not
      trigger an encode, since the broadcast first compares with the settings last encoded
      (`SavedMetadata::matches`).
- [x] Postcards through resource sync, following the lightmap's precedent
      (`lightmap/{hash}.bin`, a generated file with no pack source): the authority adds
      `postcards/{hash}.png` entries to the manifest in `MapMetadata::postcards` order. Clients
      fetch them with the existing chunk budget (`BYTES_PER_FRAME`, `WINDOW_BYTES`) and store them
      in `downloads/objects/`. A client builds `PrintedPostcards` from the stored files with the
      current checks (4 MiB, 768×512).
      A manifest is sorted by path, so the order is in the name: `postcards/{slot}_{short
      hash}.png`, a new `ResourceKind::Postcard`. `ResourceKind::is_generated` (lightmap and
      postcard) keeps both out of a map's lock, a kept copy and the paths loaders read again.
      The authority's PNGs are the `PostcardFiles` resource; a new generation forces a manifest
      rebuild. A client decodes the cards once the manifest that lists them is mounted.
- [x] Remove `PostcardChannel` and its messages.
- [x] The joining screen counts postcards in its download progress (they are now manifest
      entries). No change was needed: `joining::progress` weighs every wanted manifest entry by
      bytes and counts it as a file.

Done when: no JSON crosses the wire, a client joining a map with postcards receives them as
chunks, and `a_client_rejoins_an_unchanged_map_finishes_joining` still passes.

## C. Channels and event ordering (phase 1)

Goal: four channels with priorities, and gameplay events that never arrive before the
replication state they refer to.

Owns: every `add_channel` call (`match_state.rs`, `match_phase.rs`, `team_choice.rs`,
`chat.rs`, `spray.rs`, `player_settings.rs`, `map_sync.rs`'s channel declaration,
`resource/sync.rs`'s channel declaration), `src/common/net_events.rs`, the bandwidth limiter in
`net_transport.rs`. Coordinate with B on `map_sync.rs` and `resource/sync.rs`: C changes only
the channel type they send on.

Target layout:

| Channel | Mode | Priority | Carries |
| --- | --- | --- | --- |
| (Lightyear) inputs, replication | internal | highest | |
| `EventChannel` | synced with replication (below) | high | `DamageDealt`, `Died`, `Effect`, `RagdollShove` |
| `ControlChannel` | ordered reliable | medium | `MatchMode`, `ServerClosing`, match phase, team/class/picker offers and requests, player settings, chat, soundtrack cues, map and metadata snapshots |
| `StatusChannel` | sequenced unreliable | medium | the countdown (today's `CountdownChannel`) |
| `BulkChannel` | ordered reliable | lowest | resource manifest, wants, chunks, receipts; spray pictures |

- [x] The four channels are declared once, in `src/common/channels.rs`, and registered by
      `channels::ensure(app)`, which every plugin that sends calls (plugins stand alone in tests).
      Priorities: `EventChannel` 5, `ControlChannel` 3, `StatusChannel` 3, `BulkChannel` 0.1;
      Lightyear's own are inputs at infinity, replication updates and acks at 10, mutations at 1.
      `StatusChannel` does not retry a message the limiter held back. The bulk resend delay
      (`BULK_RESEND_AFTER`, 100 ms) moved there from `resource/sync.rs`. Postcards travel inside resource sync since area B,
      so they are on `BulkChannel` too.
- [x] The map snapshot goes on `ControlChannel`, not `BulkChannel`, so it stays ordered with
      `MatchMode`: a client must never be told Play before it has the map that round uses.
      Since the map only changes between rounds, its size does not compete with gameplay
      traffic.
      One channel orders what is sent, not when it is sent, so `map_sync`'s sends run before
      `match_state::AnnounceMode`, and `broadcast_map_changes` skips its quarter-second resend
      wait in the frame the mode changes: an edit made just before F5 goes out ahead of Play.
      Those are the only `map_sync.rs` changes besides the channel type.
- [x] Turn on Lightyear's bandwidth limiter per link with a LAN-sized budget, so priorities
      take effect. Keep resource sync's `WINDOW_BYTES`, which is about the client's ability to
      take data, not the socket.
      `channels::transport()`: 10 MiB/s each way with a 512 KiB burst, inserted in the client
      link's spawn bundle and on each server `LinkOf` (`dress_new_client`). Lightyear gives a
      transport its channels on `Insert<(Transport, ClientOf)>`, so replacing the default one
      before `ClientOf` arrives loses nothing.
- [x] Event ordering. First choice: register the four events as bevy_replicon server events,
      which are by default delivered only after the replication message for the same tick
      (unless marked independent). Confirm Lightyear 0.31 exposes that path with its
      `RepliconPlugins`. Fallback: stamp each event with its server `Tick` and hold it on the
      client until the confirmed replication tick (from `checkpoint`) reaches it, then map its
      entities.
      **Used the fallback.** Lightyear 0.31's `RepliconChannelMap` holds only replicon's three
      replication channels, and `send_server_packets` indexes it by replicon's channel index, so a
      replicon server event would panic on send. Each event goes out as `Stamped<E> { tick, event }`
      with the server's `LocalTimeline` tick, which is the tick that frame's replication carries.
      A client holds it (`Held<E>`) until the newer of `ServerUpdateTick` and
      `ServerMutateTicks::last_tick`, resolved through `ReplicationCheckpointMap`, reaches it. Its
      entities are mapped through replicon's `ServerEntityMap` as it arrives, and those not known
      yet again at release (an unknown one is `Entity::PLACEHOLDER`); see "Fixes after review". Replicon sends nothing in a frame where nothing replicated changed,
      so an event held `HOLD_LIMIT` (0.25 s) goes through anyway. `bevy_replicon` is now a direct
      dependency (the same locked version), since Lightyear does not re-export those two types.
- [x] A test that delivers a `Died` naming a body spawned in the same tick and checks the
      client maps it to the right entity.
      `a_death_names_the_body_spawned_in_its_tick` (real sockets, in `net_transport.rs`) fails
      every run with the hold switched off; `net_events.rs` tests the hold and the mapping alone.

Done when: `grep -rn "add_channel"` finds four channels, and the ordering test passes.

## D. Prediction and input guards (phase 1)

Goal: corrections ease rather than snap, rollbacks happen only on real disagreement, and the
server never steps a body with invalid input.

Owns: `src/common/protocol.rs` (prediction registrations), `src/game/player.rs` (`step_player`
input handling only), a new `src/game/input_guard.rs`.

- [x] `add_should_rollback` on `Player` that ignores `yaw` and `pitch` (copied from input, so
      they can only differ by lag) and compares the rest with a small tolerance.
- [x] `add_should_rollback` on `PhysicsBody` with a tolerance (start at 1 mm).
- [x] `add_correction_fn` on `PhysicsBody` (linear on `previous` and `current`) and on `Player`'s
      `duck`. Check Lightyear 0.31's correction semantics first: the step must read the corrected
      truth, and only the drawn value may ease. If Lightyear eases the component itself, add the
      error as a drawing offset in `interpolate_bodies` instead.
      **Lightyear eases the component itself.** Its `update_visual_correction` adds the error
      to the live `C` in `PostUpdate`, after `FrameInterpolationSystems::Interpolate` has
      written the frame's value, and `FrameInterpolationSystems::Restore` puts the simulated
      value back in `RunFixedMainLoop` before the fixed loop. So the step reads the truth, but
      `interpolate_bodies` (in `AfterFixedMainLoop`, before `PostUpdate`) would never see the
      eased value, and `PreUpdate` and the start of the next frame would read a drawn value.
      Registering it would also put Lightyear's frame interpolation on `PhysicsBody`, a second
      writer beside `interpolate_bodies`. So nothing is registered: `src/game/correction.rs`
      remembers the drawn position and duck before `RollbackSystems::Check`, compares after
      `EndRollback`, and keeps the difference as `DrawnCorrection`, which
      `interpolate_bodies` adds to the position and `Duck::corrected` to the duck (the
      camera's eye, the rig's feet, the pose, the laser dot and the `F4` laser). A jump over 2 m snaps. For area F: a `DrawnCorrection` is drawing state on a
      client's own body only, and the buffered remote bodies F adds never get one.
- [x] Set `PredictionManager::correction_policy` explicitly (start with the 0.5 s default, tune
      with E's link conditioner).
      `net_transport::correction_policy`, read by `game::correction` rather than Lightyear.
- [x] `sanitize_inputs`, on the authority, after Lightyear writes `ActionState<PlayerInput>` and
      before `step_player`: a non-finite `yaw`, `pitch` or `movement` is replaced with the last
      valid value; `pitch` is clamped to `±PITCH_LIMIT`; `yaw` is wrapped to `(-π, π]`;
      `movement` is clamped to length 1. One place, so every reader downstream gets clean input.
      In `FixedPreUpdate` after the server's `InputSystems::UpdateActionState`, on bodies with
      `ControlledBy` only (a bot's and the host's input are this process's). The client wraps
      the yaw it sends in `write_client_inputs`, so its predicted yaw matches; `TauntTurning::
      follow` already turns the short way across the wrap.
- [x] Tests: a NaN yaw leaves the body where it was; a pitch of 10 rad is clamped; a mouse turn
      causes no rollback.
      The rollback test checks the registered conditions through `PredictionRegistry`
      (`a_mouse_turn_causes_no_rollback`); no test runs a predicted client over sockets yet, so
      "a client turning in place reports zero rollbacks" is not measured end to end.

Done when: a client turning in place reports zero rollbacks, and the input tests pass.

## E. Server timing: the authority on its own thread (phase 2)

Goal: a hosted match simulates and sends at a steady 64 Hz whatever the host's window is doing,
and every state a client receives carries the tick it describes.

Hosting is native only (see A), so the authority can run on a thread of its own. That takes it
out of the render frame entirely: vsync, a slow egui frame or a GPU stall on the host no longer
delay anybody's ticks, and nothing about the present mode needs changing.

Owns: `src/common/net_transport.rs`, `src/launch.rs`, a new `src/server/` (the server app and
its thread), `src/constants.rs`, `src/common/perf.rs` (net stats), a new conditioned-link test
module. This is the largest area; it starts with a design pass written into this document before
code.

Shape:

- **While hosting, the authority is a second `App` with its own `World`**, built from the same
  game plugins with no renderer, window or egui (the game's tests already run headless), and
  stepped by a dedicated thread one tick at a time at `TICK_HZ`. Each step runs one tick and then
  Lightyear's send, so clients get one state per tick with no catch-up bursts.
- **The host's window is a client of it**, connected through Lightyear's `crossbeam` link (the
  `crossbeam` feature, in-process channels, no socket). The host is predicted and drawn exactly
  as a remote client is, and loses the zero-latency advantage it has today. The UDP socket and
  LAN discovery live in the server app.
- **Solo stays as it is**: one `World`, no server app, no link, so opening the editor and pressing
  F5 alone is as fast as now. A's sets make the same systems run as authority in either place.
- **The editor stays in the window's `World`.** Map edits between rounds go from the editor to the
  server app over the crossbeam link as a host-only "edit" message carrying the RON blueprint
  (B's format), and the server app broadcasts them as it does today. This is the same upstream
  path that client-side editing between rounds will need later.
- **CLAUDE.md's one-`World` rule changes** to: the editor and the local game share one `World`; a
  hosted match's authority is a second `World` on its own thread in the same process. What the
  rule protects still holds: no process boundary, no reload, no file round trip.

### Design (written before the code)

#### Roles

`NetRole` gains a variant, so the existing sets keep meaning what they mean in each `World`:

| `World` | Role | `is_authority` | `serves` | `hosting_port` |
| --- | --- | --- | --- | --- |
| window, solo | `Solo` | yes | no | none |
| window, hosting | `Host { port }` | no | no | `port` |
| server app | `Listen { port }` | yes | yes | `port` |
| window, joined elsewhere | `Client { .. }` | no | no | none |

`NetRequest::Host` and `--serve` now set `Host`; only the server app is ever `Listen`. So every
system in `NetSystems::Authority` runs unchanged in the server app and never in the host's
window, and every system in `NetSystems::Client` runs in the host's window. `is_hosting` (the run
condition for sending, such as `replicate_what_is_networked`) and LAN discovery's responder ask
`serves`; the menus and the hosting summary ask `hosting_port`. Three questions are new, because
the host's window is a client that still does some of the authority's old work:

- `NetRole::bakes_for_its_server()` (`Solo` or `Host`): the nav, sun and postcard bakes and
  round prep run in the window, which has the renderer and the editor; the server reads what
  they leave in `cache/`.
- `NetRole::edits_its_server()` (`Host`): the editor stays editable, F5 and the Mode menu work,
  and the window sends host commands (below) instead of setting `NextState<AppMode>`.
- `NetRole::takes_the_servers_map()` (`Client` only): the host's window never adopts the map the
  server sends back, which would reset its undo history and selection.

#### What the authority reads that the window writes, and how each reaches the server app

The server app is built on its thread from a `ServerSetup` gathered from the window when hosting
starts; after that, everything reaches it as a **host command**: a Lightyear message on
`ControlChannel`, client to server, believed only from the link entity marked `HostLink` (the
crossbeam link the server spawns itself, so no remote client can send one).

| State | Window-side writer today | In the server app |
| --- | --- | --- |
| `NetRole` | `apply_net_requests` | `Listen { port }`, fixed for the thread's life. |
| `FeatureTimeline`, `MapMetadata`, `CurrentFilePath` (map name) | editor, tools, File menu, Metadata tab | Initial blueprint text and file stem in `ServerSetup`. Then `HostCommand::Map { blueprint, file }` (B's RON text, as `MapSnapshot`), sent by the same byte comparison and `RESEND_INTERVAL` as `broadcast_map_changes`, only outside Play (the map never changes in a round), and always just before a `Play` command on the same ordered channel. The server adopts it with `adopt_changes` and broadcasts it to every client as today. `GameRules`, `MovementRules` and `Palette` are derived from it there by the same ungated systems. |
| `AppMode` | F5, Mode menu, pause menu, main menu, round prep, `--play` | The server app has two modes, `Editor` (between rounds) and `Play`. `HostCommand::Play` and `HostCommand::EndRound` set its `NextState<AppMode>`; `MatchMode` comes back to every client, the window included, which follows it as `follow_the_server` already does. `CameFrom` stays in the window. While hosting, the window offers only the map editor and Play, as now. |
| `RoundSettings`, `ServerListing` | Server tab, `server.toml` | Initial values in `ServerSetup`; `HostCommand::RoundSettings` and `HostCommand::Listing` on each change. The window keeps writing the file. |
| `BotsAtStartup`, `StartInPlay`, `StartSpectating`, `QuitAfterRounds`, `PlayAs`, `RecordRounds` | `launch.rs` from the command line | In `ServerSetup`. `--spectate` becomes the window's own spectate request, sent as any client's. `--rounds N` makes the server app exit after N rounds; the window quits when its thread ends. |
| Host's `PlayerSettings` (name, color, auto-reload) | Settings window, onboarding | Sent by `PlayerSettingsSync` as any client's. The host's name, which LAN replies and the joining screen use when the listing has no name, rides in `HostCommand::Listing`. |
| Host's input, team and class choices, chat, voice, spray, picker state | keyboard, pickers, chat window | Sent as any client's, over the crossbeam link. The server app has **no local player**: a `NobodyHere` resource stops `give_bodies_to_whoever_needs_one` from making an `OurIdentity`, and the `Chair::Ours` branches in team choice, class choice, chat and spray find nothing. They stay for `Solo`. |
| Nav graph and sightlines (`NavBake`) | nav bake, in `ToolPlugin` | Baked by the window under round prep; read by the server from `cache/nav/{hash}.bin` with the map's hash. The cache loader moves out of `NavBakePlugin` into a plugin both apps add; the server never bakes. A missing file with bots enabled is a warning and a round with no bots, not a bake on the tick thread. |
| Sun bake (`SunBake::baked_hash`, the lightmap) | sun bake | Read by the server from `cache/lightmap/{hash}.bin` when it rebuilds the manifest. |
| Postcards (`CapturedPostcards`, `PostcardFiles`) | postcard bake (cameras) | The window still takes them; the server reads the chosen ones from `cache/postcards/{pack}/{map}/` whose `hash.txt` matches, prints them on its async pool as now and lists them in the manifest. `HostCommand::BakesLanded` tells it to look again. |
| `BakeProgress` | room and sun bakes | Window only. Round prep sends `Play` instead of letting the transition through once the bakes it waits for are up to date, so the server only ever reads finished caches. |
| `WeaponCatalog`, `ClassBuilds`, `Taunts`, clips, `PropCache` | weapon, character, animation and prop editors | Read from the same packs at the server app's `Startup`. None of those editors is offered while networked, so nothing changes them while a server runs. `HostCommand::PacksChanged` is there for when one is. |

#### Plugins the server app adds

The server app is `MinimalPlugins`, `StatesPlugin`, `InputPlugin` (several game systems read
`ButtonInput` resources, empty here) and `AssetPlugin`, plus the authority halves of the game. No
`LogPlugin` (the tracing subscriber is global and already set), no window, renderer, egui, audio,
hanabi or picking. Today several plugins mix what the authority needs with what only a window
draws, so they are split, each into a simulation half both apps add and a drawing half only the
window adds:

- `GamePlugin` → the simulation (step, collision, bodies, triggers, score, chat, teams, classes,
  telemetry, rounds) and the HUD, pickers, pause menu, plates, kill feed and camera.
- `SkeletonPlugin` → animator, hitboxes, weapons and damage (the head box follows the animated
  head, so the server must animate) and body meshes, held models, hats, viewmodel.
- `WorldPropPlugin` → instances, colliders and pickups and their drawing. `PropCache` bakes CSG
  into `Mesh` assets; the server inits `Assets<Mesh>`, `Assets<Clip>` and the material asset
  types without a renderer so the cache builds the same way and colliders come out identical.
- `EditorStepsPlugin` → `FeatureTimeline`, `sync_entities`, `handle_edits` and the metadata
  publishers, and the editor's undo, gizmos and egui input. `undo_redo` and
  `checkpoint_when_idle` leave the Authority set for `edits_its_server`.
- `ToolPlugin` → the nav cache loader and `AnimationGridPlugin`'s authority systems move out.
- `SprayPlugin`, `PostcardSyncPlugin`, `SoundtrackPlugin` → the authority's relay and cues apart
  from images and audio.

Also added: `NetPlugin`, `NetTransportPlugin`, `NetBodiesPlugin`, the bot plugins,
`PathWalkerPlugin`, `MatchCyclePlugin`, `CareerPlugin`'s authority half (none today: career is
this machine's player's, so it stays in the window), and `LanDiscoveryPlugin`'s responder. The
UDP socket (`ServerUdpIo`) is the server app's; the window's link is crossbeam only.

The server app runs with an error handler that records each system skipped for a missing
parameter, and a test fails if any system is skipped there (`the_server_app_runs_every_system`):
a system the server needs but whose resource lives only in the window is then a test failure, not a
silent gap.

#### The thread

`server::start` spawns the thread, which builds the `App` (an `App` is not `Send`), sets
`TimeUpdateStrategy::FixedTimesteps(1)` so each `update` runs exactly one fixed tick and then
`PostUpdate`'s send, runs its first two updates (schedule building, about 100 ms each in a debug
build) before keeping time, then sleeps to each tick's deadline. A tick that starts more than a
whole tick late is counted missed and the schedule restarts from now rather than running the lost
ticks back to back. It sends a `TickReport` (ticks, missed, last and longest run time) for the
`F3` overlay. The `ServerThread` is a component on the window's link entity.

#### Closing and quitting

- **Close Server** (`GoSolo` in the window): the window sends `HostCommand::Close` and keeps the
  link entity as `Closing`. The server app runs today's close in its own `World` (`ServerClosing`
  to every client, netcode stopped after 0.1 s, the server despawned after `CLOSING_SECONDS`)
  and then writes `AppExit`, which ends the thread. The window drops the link once
  `ServerThread::running()` is false, or after a second, detaching a thread that has not ended.
  The window's own `hear_the_server_close` says nothing for a close it asked for.
- **Quit**: `close_the_server_before_quitting` holds the exit, as now, until the thread has ended.
- **The thread ends on its own** (a panic, `--rounds N`): the window sees `running()` false, and
  reads it as a lost link ("Disconnected: the server stopped") or, after `--rounds`, quits.

#### Tests

`server::tests` builds the pair as the spike does: one function for the plugins both ends share,
a `HostRecipe` (a function pointer the window's link uses to build the server app) for the
server's extras, and the window updated on the test's thread at whatever frame rate the test
wants. Tests that need to look inside the server's `World` send it a probe, a `fn(&mut World)`
run between ticks with its answer sent back on a channel. The existing two-app UDP tests already
model the server app and a remote client (`Listen` keeps its meaning) and stay. The conditioned
harness is the server app on its thread, the window over crossbeam at 20 fps, and a remote client
over UDP behind Lightyear's link conditioner.

#### What the spike found

`src/server/` and `a_body_walks_on_a_server_thread`: the server app is `GamePlugin`,
`NetBodiesPlugin` and the transport on `MinimalPlugins`, on its own thread; the window is the
same plugins as `Host`, connected over `CrossbeamIo` with netcode; the window chose a team, held
`W` at 20 fps, and the server moved the body 2.6 m in about 1.3 s. Findings:

- **Netcode works unchanged over crossbeam.** The server spawns the window's `LinkOf` with the
  crossbeam half itself (`link_the_host`) once its server has started. UDP only sends to its own
  `UdpLinkOfIO` children, so a crossbeam link and UDP links share one server entity.
- **Pacing holds.** After the first two updates every tick ran in about 1 ms but one, which took
  20 ms (the first body and the first full replication). In the debug build that is one missed
  tick on a client joining; a real check under load is step 2's harness.
- **The host's window skips `Joining`**: `JoiningPlugin` enters it only for `Client`. That is
  right for the host, whose packs are the server's, so it mounts no session pack and copies
  nothing into `downloads/`.
- **No local player.** The server app made an `OurIdentity` (seat `Choosing`, a hue and an id)
  for nobody, which LAN replies, team balance and hue choice count. Hence `NobodyHere`.
- Not exercised by the spike: the map path (neither app had a `FeatureTimeline`), props, bots,
  and states per second at the client.

#### Costs, and whether the shape is still right

The shape works: transport, thread, pacing and prediction needed no workaround. The costs:

1. **Plugin splitting is most of the work.** Eight plugins mix simulation with drawing, and
   splitting them touches files other areas own (F owns parts of `player.rs`). This is a one-time
   cost and leaves a dedicated server one step away.
2. **The host loses zero latency.** Its body is predicted and corrected like a remote client's,
   and at a low frame rate its inputs reach the server in bursts, a frame late. That is what any
   client on that machine would see, and D's correction and F's interpolation apply to it.
3. **Two copies of the game data.** Both `World`s load the catalog, builds, clips, props and the
   nav graph, and starting a server bakes every prop again on its thread (a second or two in a
   debug build), during which the window says Connecting.
4. **Shared process state** has to be safe across threads: the lang table and its cache, interned
   class and chain names and the global task pools are already thread-safe, and the server's
   async tasks (postcard printing, nav loading) share the compute pool with the window's bakes,
   which delays those tasks but never a tick.

None of these argues for another shape. The alternative, keeping one `World` and decoupling only
the fixed loop, does not remove the frame from the send: replication runs in `PostUpdate`, once
per frame.

#### What was built, and where it differs from the design

- **Role questions.** The three new questions are `NetRole::edits_the_map()` (`Solo` or `Host`:
  the editor, undo, the bakes, round prep and postcard printing), `takes_the_servers_files()`
  (`Client` only: adopting the server's map, resource sync's client half, dropping the nav graph)
  and `takes_the_servers_world()` (`Client` or `Host`: what replication brought is dropped on
  leaving). Undo, file shortcuts and the checkpoint moved from the Authority set to
  `edits_the_map`, or the host's window would have lost undo.
- **Host commands** are three messages in `src/common/host_commands.rs`, registered on every
  build so the protocol hash matches a browser client's: `HostMap` (the blueprint text,
  `FeatureTimeline::adoptions` and the file path), `HostCommand` (`Play`, `EndRound`,
  `RoundSettings`, `Listing` with the host's name filled in, `Lightmap`, `PathLines`, `Close`) and
  `HostPostcards` on `BulkChannel`. The server's half is `src/server/commands.rs`, reading only
  from the `HostLink` entity.
- **Mode requests.** `take_mode_requests` runs in `PreUpdate` after round prep's hold and before
  `StateTransition`: a pending Play, or a pending map editor while the server plays, is reset and
  sent to the server instead (after the map, on the same ordered channel). F5, the Mode menu, the
  pause menu, `--play` and round prep all reach the server this way without knowing it is there.
  The server's `start_in_play` waits for that request, so a `--serve --play` round starts after
  the window's bakes.
- **Postcards** are printed by the window, which takes the pictures, and sent as PNGs
  (`HostPostcards`), not read from `cache/postcards/` by the server. The lightmap's hash is sent
  by `HostCommand::Lightmap`, and resource sync serves `cache/lightmap/{hash}.bin` from it
  (`HostLightmap`). `PacksChanged` was not needed. `BakesLanded` came with the review fixes
  below, for the nav graph.
- **No plugin was split.** `server::headless_base` registers `Mesh`, `Image`, `StandardMaterial`
  and `Clip` assets and adds `GizmoPlugin`, and with that every system of `GamePlugin`,
  `SkeletonPlugin`, `WorldPropPlugin` and `EditorStepsPlugin` runs on the server app;
  `the_server_app_runs_every_system` plays the arena with seven bots through a match and finds
  none skipped. The drawing systems run over empty queries there. Splitting them is still the way
  to a smaller server, and nothing depends on it now.
- **The nav graph.** The server adds `NavBakePlugin` and never bakes: it reads
  `cache/nav/{hash}.bin` as its round starts (`read_the_graph_for_the_round`) and again on each
  `HostCommand::BakesLanded` (`read_the_graph_the_host_baked`), each time without the
  once-per-hash rule the window's auto-bake keeps. The window sends `BakesLanded` when a nav cache
  write has finished (`NavBake::written`), so a graph or sightlines written after `Play` reach the
  server. Its Bakes status reads `Skipped` on the server.
- **Becoming Host** drops what the window simulated (`Networked` entities, bot seats and
  `OurIdentity`, `hand_the_match_to_our_server`) and leaves Play; the server stands its own up.
- **Closing.** `close_the_hosted_server` sends `Close` and keeps the link as
  `ClosingHostedServer` until the thread ends or for `HOSTED_CLOSING_SECONDS` (1 s). The server
  goes solo, which tells its clients, and its held `AppExit` goes through once they are told.
  Dropping `ServerThread` then joins the thread only if it has ended and otherwise detaches it;
  the thread checks for a stop between warm-up updates as well as between ticks.
  Quitting while hosting is held the same way. A thread that ends unasked is a lost link
  ("The server this window was hosting stopped").
- **The thread** runs its first four updates before keeping time.
- **Tests** use statics rather than a probe to see inside the server's `World`.
- **States per server tick.** The harness reads each remote body's replicon `ConfirmHistory`
  and turns every confirmed replicon tick into a server `Tick` through
  `ReplicationCheckpointMap`; every one resolved. Replicon discards a mutation that arrives after
  a newer one unless the entity carries a marker registered with `need_history`, so the harness
  puts one on the remote's bodies to count what arrived in any order. F's buffer will want the same
  marker, or it loses out-of-order states.
- **`F3`** shows round trip and jitter (Lightyear's `LinkStats`), packets in per second (counted
  off the link before netcode reads it), rollbacks per second (`PredictionMetrics`), the largest
  drawn correction on our body over the last second, and on the host's window the server's last
  and longest tick and its missed ticks. Lightyear 0.31 keeps its packet-loss figure private, so
  loss is not shown.

Measured (`conditioned_link_states_per_second`, debug build, arena with four bots, the window at
20.1 fps, the remote at 62.5 fps, 10 s): the server ran 640 ticks (64.0 a second) and missed none.
The body the server moved on every tick reached the remote as 640 states of 640 (64.0 a second)
with 20 ms latency each way and 4 ms jitter, and 631 of 640 (63.1 a second) with 1% loss added; a
lost mutation is replaced by the next tick's and never resent. Bodies that stood still part of the
time were sent only the ticks they changed on.

- **Paths.** `drape_paths` lays a path onto baked room faces, which the server does not bake.
  The window sends every path feature's draped line (`HostCommand::PathLines`, keyed by feature
  id) whenever one changes, so always before `Play`, and the server lays each on its own path
  entity (`lay_the_hosts_paths`). Chosen over baking room faces on the server because the room bake
  is CSG per room plus meshes and materials, the lines are a few kilobytes, the map never changes
  in a round, and the server then walks exactly the line the host sees.
  `a_hosted_servers_path_walker_gets_a_line_and_walks` drapes a path in a window with the room
  bake, hosts, and checks the server's walker walks 3 m of it.
- **A kept map's lock.** The server runs `lock_kept_maps` too, on the file its host's map came
  from (`HostMap::path`, in `ServerSetup` and in every map the window sends), so opening another
  kept map remounts it there as in the window. `a_hosted_kept_map_serves_the_files_its_lock_names`
  hosts a kept pack whose pistol differs from every local pack's and checks a client is sent it.

Left out: loss in `F3`, above.

#### Review fixes

A read-only review of the merged code found these, each confirmed before it was fixed:

- **The server read the nav cache once per hash.** `bakes_the_graph` was true for `Listen`, so the
  server ran `auto_bake_nav`, whose `looked_up` read the cache once, usually before the window had
  written it; `bake_nav_for_the_round` then asked the same gate and found nothing, and bots stood
  idle. The server did not bake the graph itself (its auto-bake is off), but its sightline bake is
  on, and it cast sightlines on a graph read without them and wrote the same `.partial` file the
  window writes. Fixed as above: the server never bakes, and reads on round start and on
  `BakesLanded`. `a_hosted_server_reads_its_nav_graph_from_the_windows_cache` starts the round
  before the window bakes.
- **Slots counted the host twice.** Netcode's cap was `slots - 1`, and the host's window is a
  netcode client over crossbeam, so two slots let in nobody. The cap is now
  `RoundSettings::netcode_clients(hosted)`, one more on a hosted server; who may play is still
  counted in people.
- **Closing could freeze the window**: `Drop for ServerThread` joined the thread, and warm-up
  never checked for a stop. `dropping_a_busy_server_thread_does_not_wait_for_it`.
- **The host's link could not survive a stall.** Netcode's timeout is in the connect token, 3 s by
  default, on both ends; a window frame longer than that dropped the link, the window went solo
  and the server closed on everybody. The host's token has no timeout (`client_timeout_secs: -1`);
  the window learns of a dead thread from `ServerThread::running`. Reconnecting was not needed.
  `a_two_slot_server_takes_a_remote_player_and_keeps_its_host_through_a_stall` covers this and
  the slots.
- **Mode commands compared against the current state**, so `EndRound` then `Play` in one server
  frame lost the `Play`. Only the frame's last mode request counts now.
- **`ServerMode` survived a role change**, so after joining a server in Play, leaving and hosting,
  an early F5 entered Play in the window alone. `enter_joining` forgets it on every role change.
- **The host's status read "Connected".** The server app writes `HostedStatus` (its socket and its
  remote clients) and the thread sends it on change; the window shows "Hosting on port N |
  Listening | K clients", and a port that will not bind as "Could Not Host" with the reason.
- **Smaller ones.** The server took `ServerSetup`'s `opened` count as unknown, so a map opened
  between gathering the setup and connecting was adopted as changes rather than afresh.
  `JoinedFrom` is now recorded on hosting too, so losing the hosted thread goes back to the map
  editor rather than to where an earlier join started. Round prep let through a `Play` the
  window only follows. The window compared every path line and the listing every frame, and the
  server every laid line; each now runs only on a change. The per-tick `eprintln!` in the server
  thread is gone.

Checklist:

- [x] Design pass, written here: an inventory of every resource the authority reads that the
      window's `World` writes today, and how each reaches the server app. Known so far:
      `FeatureTimeline` and `MapMetadata` (edit message), `RoundSettings` and `ServerListing`
      (Server tab), the weapon catalog and saved props (`PacksChanged`, read from disk), the
      nav graph and sightlines (`cache/nav/{hash}.bin`, baked before F5 by round prep), the sun
      bake (`cache/lightmap/{hash}.bin`), `PlayerSettings` for the host's own name and color
      (sent as any client's are), `AppMode` transitions (the server owns `MatchMode`; the
      window follows it as a client does). The full table is under "Design" above.
- [x] Add Lightyear's `crossbeam` feature. Spike: a server app on a thread and a window client
      over crossbeam, one body walking.
- [x] Move `Listen` to start the server app and connect the window to it; `Close Server` and quit
      stop the thread after `ServerClosing` is sent, as `close_the_old_link` does now.
- [x] Round prep (`round_prep.rs`) still holds F5 in the editor until bakes land, so the server
      app reads finished caches and never bakes on its tick thread.
- [x] A conditioned-link test harness: two apps over real sockets with Lightyear's link
      conditioner (latency, jitter, loss). D and F tune against it.
- [x] Net stats in the `F3` overlay: RTT, loss, rollbacks per second, correction size, packets
      per second, and the server thread's tick time.
- [x] Confirm received states can be matched to their server `Tick` through
      `lightyear_replication::checkpoint`, which F's buffer needs.

Done when: under the conditioned harness, with the host's window held at 20 fps, a remote
client receives 64 states a second per moving body and the server thread never misses a tick.

## F. Remote time: interpolation, then lag compensation (phase 3)

Goal: other players and projectiles move smoothly, and a shot hits what the shooter saw.

Owns: `src/game/player.rs` (`interpolate_bodies`, `face_bodies`), a new
`src/game/remote_time.rs`, `src/game/hitbox.rs` (history), `src/game/hitscan.rs`,
`src/game/melee.rs`, `src/game/flame.rs`, `PlayerInput` (one new field).

Interpolation:

- [x] A `StateBuffer` on every non-`Simulated` replicated body and projectile on a client: the
      last few received `(Tick, PhysicsBody.current, yaw, pitch, duck, Stance)`.
      *`Stance` was added after review: drawn with the live stance over a buffered position, a
      body crouching or standing drew its feet about 0.25 m off for two or three ticks. Across a
      change of stance the feet's offset from the box's center is what is blended
      (`BufferedState::lerp`), and every drawing reader takes `drawn_stance` with `drawn_duck`.*
- [x] A client-wide `RenderTick`: the newest received server tick minus 2 ticks, advanced
      smoothly by the client's clock and pulled toward that target when it drifts, so a late
      packet slows it a little rather than freezing bodies.
- [x] `interpolate_bodies` draws non-`Simulated` bodies from the buffer at `RenderTick`, and
      `face_bodies` turns them by the buffered yaw (shortest arc). Own body unchanged. With an
      empty buffer, draw the latest state.
- [x] First check whether `lightyear_interpolation` in 0.31 interpolates on the same entity. Its
      earlier version made a second entity, which the one-writer rule forbids. Use it if it no
      longer does; write the buffer otherwise.
      *It keeps its history on the same entity, but by replacing replication's write, so the live
      `Player` and `PhysicsBody` would hold delayed values for everything else that reads them.
      `remote_time::StateBuffer` is written instead, and only drawing reads it.*
- [x] Test: with the conditioner adding jitter, a remote body walking at constant speed is never
      drawn moving backward.

Lag compensation:

- [x] On the authority, a ring of the last ~~200~~ 500 ms of `Hitboxes` per body, by tick, written after
      `update_hitboxes`.
- [x] ~~`PlayerInput::seen: Tick`~~ `PlayerInput::behind: u8`: ticks before the input's own tick
      that the client's `RenderTick` stood at.
      *A tick changed every input, so Lightyear's input compression (`SameAsPrecedent`) never
      applied and every redundant input went out in full. `behind` is measured once a frame
      (`RenderTick::measure_behind`), capped at the newest received tick when the interpolation
      clock outruns the stream. Each additional fixed step adds one to the age so the last step
      still references the same drawing. `RenderTick` is forgotten on every change of `NetRole`
      (`forget_the_render_tick`): a solo game kept the last server's and had every shot checked
      500 ms back.*
- [x] Hitscan, melee and the flame cone test against the hitboxes at `seen`, clamped to the last
      ~~200~~ 500 ms. Walls are not rewound (the map does not change in a round). Projectiles and
      blasts are not rewound: the server flies them.
      *After review: only a body with `ControlledBy` is rewound for; a target whose
      `HitboxHistory` lacks the tick seen is left out (a body respawned since could not have been
      seen); each link is held to `rewind_window` (its measured round trip, four times its jitter,
      two ticks of input lead, the render delay and 6 ticks of margin, at most 32); and the history
      boxes a body by `Player.yaw` on the tick rather than by its `GlobalTransform`, which
      `face_bodies` writes after the fixed loop.*
- [x] Test: a client fires at a remote body it sees under 100 ms of latency, and the server
      registers the hit although the body has moved since.
      *200 ms was too short. A shooter sees a body a whole round trip late, plus Lightyear's input
      lead (four times the measured jitter, plus two ticks) and the render delay: at 100 ms each
      way with 10 ms of jitter, `seen` trailed the server by 20 to 23 ticks (310 to 360 ms), and
      every shot clamped to 200 ms missed. `REWIND_TICKS` is 32 (500 ms).*

Done when: both tests pass, and a playtest over the conditioned link reads as smooth.

*Measured: `a_remote_body_walking_is_never_drawn_moving_backward` (host's window at 20 fps,
remote at 20 ms with 8 ms of jitter) drew the walking body moving backward on 0 of 204 frames;
drawn at the latest state, the same run had 21 (worst 108 mm). The render tick trailed the newest
received tick by 1.93 ticks on average, 3.55 at worst, and ran 1.82 ticks past it at its least,
where the newest state is drawn. The earlier `a_shot_hits_the_body_as_its_shooter_saw_it` run conditioned only the client
receive path (100 ms, 141 ms measured round trip) and recorded seven historical hits. The
current test conditions both receive paths at 100 ms with 5 ms jitter each.
`conditioned_link_states_per_second` still passes: 64 ticks a second, none missed, 63.3 states a
second for the moving body. The playtest is not done.*

## Fixes after review

A read-only review of A–F found these; each was confirmed by reading the code before the fix.

- [x] **A killing hit's target mapped to nothing on a slow client.** Events were mapped at
      release, after replication was applied; a body is despawned the tick after its killing hit,
      so a client applying both ticks in one frame had dropped it from `ServerEntityMap`, and the
      blood pool and hit spurt never appeared. `net_events::receive` now runs before replicon's
      `ClientSystems::Receive` and maps what it can as the event arrives; an entity not known yet
      is mapped at release, keeping what was found on arrival (`ServerEntities::earlier`). Tests:
      `a_killing_hit_names_its_body_though_the_despawn_came_in_the_same_frame` (real sockets, the
      client drawing one frame while the host runs ten) and the unit tests beside it. Releasing
      no longer collects into a `Vec` (`extract_if`).
- [x] **Mode messages were compared with the state in force.** Play, the editor and Play in one
      client frame left the client in the editor. `match_state::follow` compares with the pending
      `NextState`; the editor left and returned to within a frame is not entered again, Play is.
      `forget_the_server_phase` on `OnExit(Play)` wiped a phase statement heard in that frame;
      the client now forgets the phase in `hear_the_server` when the server's last mode is not
      Play, and `OnExit(Play)` resets only the authority's count. Tests:
      `two_flips_in_one_frame_end_in_the_servers_last_mode`,
      `a_client_keeps_the_phase_heard_as_the_round_restarts`. The server-side twin in
      `src/server/commands.rs` is the server session's.
- [x] **The countdown went out every tick.** Now when its shown whole second changes, once a
      second otherwise (its channel is unreliable), and to a client as it joins.
- [x] **The map went out as pretty RON.** `save::to_wire_text` writes it compact for the wire;
      files keep `to_text`. The byte comparison compares compact bytes with compact bytes.
- [x] `print_the_postcards` compares the kept set's generation and the raw choice instead of
      formatting keys every frame.
- [x] A manifest rebuild no longer copies the round's map and the printed cards: their sources
      are `Source::Round` and `Source::Postcard(slot)`, read where they are kept when sent.
- [x] `class_choice`, `picking` and `soundtrack`'s sync plugins call `channels::ensure`.

## Second review

A second read of A–F, with two end-to-end measurements. Fixed:

- [x] **A remote client could not shoot a breakable or a grid body.** `record_hitboxes` kept a
      `HitboxHistory` only for `Player` bodies, and `Rewind` leaves out a target with no history at
      the tick seen. The host's window is a client too, so on a hosted server no hitscan, melee
      or flame reached a crate. Everything with `Hitboxes` is recorded now
      (`a_breakable_is_recorded_and_so_can_be_shot_by_a_remote_client`).
- [x] **A tick whose input was late or lost fired the last press again.** Lightyear's server fills
      such a tick with the last input it has, and its native `decay_tick` does nothing, so
      `attack`, `humiliate`, `taunt` and the rest repeated: a semi-automatic weapon fired again
      once its interval ran out, and humiliation toggled every tick. `sanitize_inputs` clears the
      presses (`PlayerInput::clear_presses`, the list `write_client_inputs` clears from the latch)
      on a tick the body's `InputBuffer` has nothing for
      (`a_tick_whose_input_never_arrived_repeats_what_is_held_and_no_press`).
- Late input recovery runs before Lightyear consumes redundant packets. For eight ticks (125 ms)
  after a missing input, its first delivered copy can supply a press once on a later tick.
  The server prefers live presses, consumes at most one late snapshot per tick, and releases
  stale controls after eight consecutive misses. A late attack uses its original aim and adds
  the elapsed ticks to the drawing age before the normal link limit applies. Movement and world
  simulation are never replayed. A missing packet with no surviving copy cannot be recovered.
  `a_stalled_uplink_delivers_each_reload_once` checks delivery at the input guard over UDP.
- [x] **`behind` was measured (1 − overstep) ticks short.** It compared the render tick with the
      last tick run plus the overstep, but a press seen on a frame is applied on the next tick to
      run, so the server checked a shot half a tick later than it was drawn, on average. Measured
      from the next tick now.
- [x] **A phase statement could go out ahead of the mode.** The phase senders had no order
      against `AnnounceMode`; a client that reads a phase while it believes the server is not
      playing drops it, and the phase is restated only on a change. They run after it now.
- [x] **The host's window could encode the map every frame.** The panels mark `MapMetadata`
      changed every frame, and `send_what_changed` reset its interval only on a real send. It
      resets whenever it encodes.
- [x] **Rollback depth.** `max_rollback_ticks` was Lightyear's 20, which a link passes at about
      130 ms each way; a rollback past it is skipped. Now 32, as `REWIND_TICKS`.
- [x] Lightyear logs each late input that differs from its guess at `error!` with the whole input
      buffer (target `lightyear_debug::input`); the app binary's log filter turns that target off.
- [x] **A press made during a long client frame could be lost.** `write_client_inputs` gave a
      press to the frame's first tick. A frame's ticks are sent together when it ends, so after a
      hitch longer than the client's lead the server had already run that tick. A press now goes
      to the frame's last tick (`Time<Fixed>`'s overstep is under a timestep), and the earlier
      ticks carry what is held and no press, so nothing fires twice
      (`a_press_goes_to_the_last_tick_of_its_frame`). Below 64 fps a press lands up to a frame's
      worth of ticks later than before.

Measured: `a_predicted_client_moving_alone_is_not_rolled_back` (remote client at 50 ms each way
with 5 ms of jitter, strafing, hopping, crouching and turning the mouse for 5 s, 28 m): 0 rollbacks
and no drawn correction. That is area D's "done when", end to end.

Found and left:

- **Resource sync, rare paths.** A `Want` for the file being sent is ignored, so a manifest that
  drops and restores a file mid-transfer makes the client give the file up after four tries
  (`take_wants`, `read_chunks`); a queued file that cannot be read is skipped without a manifest
  rebuild, so the client waits for it forever (`next_chunk`).
- **Remote clients keep netcode's 3 s timeout**, so a client frame or a server update longer than
  that drops the link. Only the host's link has none.
- Map broadcasts and manifests also go to the host's own link, which never reads them. The
  resource closure runs on the server's tick thread at each round start; not measured.
- Input redundancy is Lightyear's default 5 ticks (78 ms); a longer loss burst falls back to the
  repeated input above.
- Closing a hosted server and hosting again within a second can fail to bind, since a thread still
  in an update is detached with the port held.
- Not predicted, by design: knockback on a client's own body (a rocket jump starts a round trip
  late and is then corrected).
