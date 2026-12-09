# The dedicated server

`grackle_server` is the hosted authority (`src/server/`) with no window hosting it: the same
headless `App`, on the process's main thread, which opens its own map, starts its own rounds,
bakes its own nav graph and rotates maps. `grackle` is still what `cargo run` starts.

```bash
cargo run --bin grackle_server -- --map arena --bot-only-matches true
```

It runs from a folder holding `assets/`, as every binary does. It stops on SIGTERM or SIGINT
(`docker stop`, Ctrl+C) the way a host's Close Server does: its clients are told the server is
closing before the process exits. A second signal exits at once.

## Settings

Every setting has three sources, the later overriding the earlier:

1. `server-config.toml` in the working directory. Another file is named by `--config PATH` or
   `GRACKLE_CONFIG`. The default file may be absent; a named one must exist.
2. An environment variable: `GRACKLE_` and the key in capitals, a dot becoming an underscore
   (`GRACKLE_SLOTS`, `GRACKLE_MAPS_ALLOW`). A blank variable counts as unset.
3. A flag: the key with dots and underscores as hyphens (`--slots`, `--maps-allow`).

A list is comma-separated in a variable or a flag. A boolean flag takes a value
(`--fill-with-bots true`), so a flag can turn off what the file turns on.

One table, `KEYS` in [`src/server/config.rs`](../src/server/config.rs), names every key with its
kind, so a key cannot have a flag and no variable. `every_key_is_read_by_the_config` fails for a
key the table lists and neither struct reads. An unknown key, a value out of range or a file that
does not parse stops the server at startup with the reason; it never falls back to defaults, since
nobody is watching an unattended server to notice.

`server-config.toml` is separate from `assets/user/server.toml` and from `servers/NAME.toml`
profiles, which belong to a server hosted from the editor. The dedicated server reads neither and
writes no settings file.

| Key | Meaning | Default |
| --- | --- | --- |
| `port` | UDP port | 27100 |
| `map` | The first map: a blueprint's name in any pack, or a path | the rotation's first |
| `write_dir` | Folder for `cache/`, `logs/` and `downloads/` | the working directory |
| `live_dir` | Folder for `server-operators.toml` and `server-bans.toml`, which the server writes while it runs | `write_dir` |
| `rounds` | Quit once this many rounds have ended | never |
| `class` | Everybody plays as this class | the mode's classes |
| `log_level` | `error`, `warn`, `info`, `debug`, `trace` | `info` |
| `log_days` | Days a log file is kept | 7 |
| `record_rounds` | Write each round's events to `cache/rounds/` | true |
| `round_days` | Days a round file is kept | 7 |
| `maps.allow`, `maps.deny`, `maps.rotation_mode` | The rotation, below | empty, empty, `allowed` |

The rest are the Server tab's keys, documented in
[`assets/default/servers/bot_arena.toml`](../assets/default/servers/bot_arena.toml): `slots`,
`bots_enabled`, `bot_fill`, `bot_skill`, `bots`, `time_limit`, `frag_limit`,
`bot_only_matches`, `pre_game_length`, `post_game_length`, `between_rounds_length`,
`respawn_time`, `name`, `motd`, `discoverable`. A blank `name` is "Grackle Server".

Nobody sits at a dedicated server, so every slot is a remote client's. A hosted server keeps one
slot for its host.

## Map rotation

A map is named by its blueprint's file name without `.gmb`, looked for in every pack's
`blueprints/`, a later pack's file replacing an earlier pack's of the same name. `pack:name`
names one pack's file (`default:arena`), and a deny entry written that way leaves out only that
pack's copy, so in `not_denied` mode the next pack down's copy plays instead.

- `rotation_mode = "allowed"` plays `maps.allow`, in its order.
- `rotation_mode = "not_denied"` plays every blueprint in every pack, in name order. That includes
  `new`, `demo` and `showcase` unless `maps.deny` lists them.
- A map in `maps.deny` is never played in either mode.

A voting mode is planned as a third value of `rotation_mode`.

An operator can change the rotation while the server runs, from the developer console:
`map_allow add|remove MAP`, `map_deny add|remove MAP` and `map_next MAP`. Adding a map to one list
takes it off the other. `map_next` may name a map the rotation leaves out or denies; it opens at
the next change of map, and the rotation goes on after the map before it. These changes are not
written to `server-config.toml`, so a restart goes back to the file.

As each match's time between rounds starts, with no body standing, the next map is opened
([`src/server/rotation.rs`](../src/server/rotation.rs)). The server stays in Play, and its clients
are sent the map as they are sent an edit. A rotation of one map, or none, replays the map being
played. `map` may name a map outside the rotation; the rotation's first map follows it.

A map that will not read is passed over with an error in the log, and the next one is tried.

The pre-game countdown does not start while the new map's nav graph or its sightlines are baking
(`HoldThePreGame`), since bots would stand still, for at most five minutes (`LONGEST_HOLD`); past
that the match starts without them, with a warning in the log. A bake is written to `cache/nav/`,
so each map is baked once per write folder. In an unoptimized build the first bake of a map takes from
tens of seconds to a few minutes.

The graph is not baked again during a match: while a match is live or in its post-game the nav
bake counts no change to props or pickups, and every breakable is stood back up as the time
between rounds starts, so the map hashes as it did when the match began.

In the pre-game after a map change, anybody whose seat the new map cannot give is sent back to
choosing (`reseat_whoever_the_map_cannot_seat`): a team the map has no spawns for, any team in a
mode without them, or no team in a mode with them. A bot left choosing is seated again at once.

## Write folder

`--write-dir PATH` (both binaries), else `GRACKLE_WRITE_DIR`, else `write_dir` in the dedicated
server's file, puts `cache/`, `logs/` and `downloads/` under that folder
([`src/common/write_dir.rs`](../src/common/write_dir.rs)). Without one they are in the working
directory, as before. `screenshots/` stays in the working directory.

The dedicated server writes nothing under `assets/`. Several servers can therefore mount one
`assets/` read-only and each have a write folder of its own. They must not share a write folder:
two servers playing one map would write the same round files.

The operator and ban lists ([`src/common/live_config.rs`](../src/common/live_config.rs)) are
the one thing a running server writes that is about people, not the map: `op`, `deop`, `ban` and
`unban` change them at once, and the server reads them on each connection and console line, so
they can also be edited by hand while it runs. `live_dir` may be shared by several servers, so a
ban on one holds on all; each edit takes a lock file beside the list, and a lock older than ten
seconds is taken to be a stopped server's.

The log's own pruning runs at startup, which a server that stays up never reaches again, and
nothing else deletes round files. The dedicated server deletes log files older than `log_days` and
round files older than `round_days` once an hour. It never deletes this launch's own log files,
nor a round file written in the last hour.

## Status line

The log gets a line when the socket's state, the client count or the match number changes, and
every five minutes otherwise:

```text
Status: up 6.2 h, Listening, 2 client(s), playing, match 31, 1428480 tick(s), 3 missed (1 live), longest 9.1 ms, 412 MiB resident
```

`missed` counts ticks that started more than a tick late, and `live` those of them missed while a
match was live. Each time ticks are missed the log also gets a line with the tick that ran long,
the match phase and the map, read after that tick, so a map change is logged under the phase and
map it led to:

```text
Missed 19 tick(s): tick 81290 took 303.3 ms, phase BetweenRounds, map arena
```
 Resident memory is read from
`/proc/self/status`, so it reads "memory unknown" outside Linux. Over a long run the memory and
the longest tick are the two figures to watch.

## Docker

[`deploy/Dockerfile`](../deploy/Dockerfile) builds the server with the release profile, and
[`deploy/compose.yaml`](../deploy/compose.yaml) runs two of them from one `assets/` mounted
read-only, each with a data volume. Both use host networking, so each answers LAN discovery on UDP
27101 and appears in the server browser.

```bash
docker compose -f deploy/compose.yaml up -d --build
```

The image carries the default pack at `/srv/grackle/assets`; a volume mounted there replaces it.
`GRACKLE_WRITE_DIR` is `/data`. The compose file gives both servers one `live` volume as
`GRACKLE_LIVE_DIR`, so they share operators and bans. The first level 1 operator is written into
`server-operators.toml` there by hand, as its comments show.

## Not built

- **Sunlight.** The server bakes no lightmap, so it lists none for its clients, and each client
  bakes the map's sunlight itself after joining.
- **Postcards.** They are photographs, which need a renderer. Clients of a dedicated server see no
  map postcards.
- **Path lines.** A path is draped onto baked room faces, which the server does not bake, so on a
  dedicated server a path's line is not laid onto the floor under it.
- **The first map's bake blocks startup.** Entering Play bakes the nav graph on the main thread;
  the socket is already bound, so a client that connects during it waits.
- **Settings are read once.** Changing the file needs a restart.
