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
      `ServerMutateTicks::last_tick`, resolved through `ReplicationCheckpointMap`, reaches it, then
      maps its entities through replicon's `ServerEntityMap` (an unknown one is
      `Entity::PLACEHOLDER`). Replicon sends nothing in a frame where nothing replicated changed,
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
      camera's eye, the rig's feet and the pose; the laser dot and the `F4` laser do not take
      it yet). A jump over 2 m snaps. For area F: a `DrawnCorrection` is drawing state on a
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

Checklist:

- [ ] Design pass, written here: an inventory of every resource the authority reads that the
      window's `World` writes today, and how each reaches the server app. Known so far:
      `FeatureTimeline` and `MapMetadata` (edit message), `RoundSettings` and `ServerListing`
      (Round tab), the weapon catalog and saved props (`PacksChanged`, read from disk), the
      nav graph and sightlines (`cache/nav/{hash}.bin`, baked before F5 by round prep), the sun
      bake (`cache/lightmap/{hash}.bin`), `PlayerSettings` for the host's own name and color
      (sent as any client's are), `AppMode` transitions (the server owns `MatchMode`; the
      window follows it as a client does).
- [ ] Add Lightyear's `crossbeam` feature. Spike: a server app on a thread and a window client
      over crossbeam, one body walking.
- [ ] Move `Listen` to start the server app and connect the window to it; `Close Server` and quit
      stop the thread after `ServerClosing` is sent, as `close_the_old_link` does now.
- [ ] Round prep (`round_prep.rs`) still holds F5 in the editor until bakes land, so the server
      app reads finished caches and never bakes on its tick thread.
- [ ] A conditioned-link test harness: two apps over real sockets with Lightyear's link
      conditioner (latency, jitter, loss). D and F tune against it.
- [ ] Net stats in the `F3` overlay: RTT, loss, rollbacks per second, correction size, packets
      per second, and the server thread's tick time.
- [ ] Confirm received states can be matched to their server `Tick` through
      `lightyear_replication::checkpoint`, which F's buffer needs.

Done when: under the conditioned harness, with the host's window held at 20 fps, a remote
client receives 64 states a second per moving body and the server thread never misses a tick.

## F. Remote time: interpolation, then lag compensation (phase 3)

Goal: other players and projectiles move smoothly, and a shot hits what the shooter saw.

Owns: `src/game/player.rs` (`interpolate_bodies`, `face_bodies`), a new
`src/game/remote_time.rs`, `src/game/hitbox.rs` (history), `src/game/hitscan.rs`,
`src/game/melee.rs`, `src/game/flame.rs`, `PlayerInput` (one new field).

Interpolation:

- [ ] A `StateBuffer` on every non-`Simulated` replicated body and projectile on a client: the
      last few received `(Tick, PhysicsBody.current, yaw, pitch, duck)`.
- [ ] A client-wide `RenderTick`: the newest received server tick minus 2 ticks, advanced
      smoothly by the client's clock and pulled toward that target when it drifts, so a late
      packet slows it a little rather than freezing bodies.
- [ ] `interpolate_bodies` draws non-`Simulated` bodies from the buffer at `RenderTick`, and
      `face_bodies` turns them by the buffered yaw (shortest arc). Own body unchanged. With an
      empty buffer, draw the latest state.
- [ ] First check whether `lightyear_interpolation` in 0.31 interpolates on the same entity. Its
      earlier version made a second entity, which the one-writer rule forbids. Use it if it no
      longer does; write the buffer otherwise.
- [ ] Test: with the conditioner adding jitter, a remote body walking at constant speed is never
      drawn moving backward.

Lag compensation:

- [ ] On the authority, a ring of the last 200 ms of `Hitboxes` per body, by tick, written after
      `update_hitboxes`.
- [ ] `PlayerInput::seen: Tick`, the client's `RenderTick` when the input was gathered.
- [ ] Hitscan, melee and the flame cone test against the hitboxes at `seen`, clamped to the last
      200 ms. Walls are not rewound (the map does not change in a round). Projectiles and
      blasts are not rewound: the server flies them.
- [ ] Test: a client fires at a remote body it sees under 100 ms of latency, and the server
      registers the hit although the body has moved since.

Done when: both tests pass, and a playtest over the conditioned link reads as smooth.
