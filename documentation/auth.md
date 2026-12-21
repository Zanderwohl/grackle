# Auth service

> **Status: steps 1 to 6 of the build order are built**: `crates/auth_token`, `services/auth`
> with sign-in, names, codes, sessions, tickets, keys and the account page, the game client, the
> game server's join (`src/common/auth/`), and operators, bans and the netcode id by account
> (`src/common/live_config.rs`, `src/game/console.rs`). Deployment is not. This is the "Accounts" process from
> [sketch.md](sketch.md). Open questions are at the end.

The auth service tells a game server who a player is. It signs players in through Google or Steam,
keeps each player's account (an id and a username), and issues tokens that game servers check.
Auth is optional on both ends. A client or server set to `inactive` behaves as the game does today:
it believes the name a player claims. Anybody may run their own auth service and point their
clients or servers at it.

## Summary of decisions

| Question | Decision |
| --- | --- |
| Stack | tokio, axum, sqlx on SQLite, askama templates, grass for SCSS, vendored htmx 4 |
| Where it lives | `services/auth/` in a new Cargo workspace, with a small shared crate `crates/auth_token/` |
| Identity providers | Google through OpenID Connect; Steam through OpenID 2.0 (Steam offers no public OAuth2) |
| What the app keeps | A list of accounts, one per service, each with a **session token**: opaque, long-lived, revocable, sent only to its own service |
| What a game server sees | A **join ticket**: a signed JWT (EdDSA), five minutes long, bound to that one server |
| How a server checks a ticket | Offline, against the auth service's public keys (`/.well-known/jwks.json`), cached |
| How the token reaches the app | The browser redirects to a loopback port on the app (RFC 8252), with PKCE |
| Where config lives | `auth.toml` in any pack; the highest pack's copy wins, as with every pack file |
| Ops and bans | Keyed by `(issuer, account id)` when the server's auth is active; by name when inactive |
| Server on a service with no account | The client asks "Add?", signs in there, appends the account and joins again |
| Accounts | One Google and one Steam sign-in per account; printable-ASCII names; a rename every 5 minutes; deletion from the account page |
| Deployment | `services/auth/deploy/compose.yaml`, run on Rocinante at `accounts.dev.grackle.pikaia.space` |

## Two corrections to the brief

**Steam does not offer OAuth2 to the public.** Steam's web sign-in is OpenID 2.0
("Sign in through Steam"). The service redirects to `steamcommunity.com/openid/login`, Steam
redirects back with signed parameters, and the service confirms them by posting them back to Steam
with `openid.mode=check_authentication`. The result is a SteamID64 and nothing else. Steam's
OAuth exists only for Steamworks partners. A Steamworks session ticket (from the Steam client SDK)
is a possible later path if the game ships on Steam.

**The service should not store the providers' tokens.** It needs only the provider's stable
user id: Google's `sub` claim and the SteamID64. Storing Google access or refresh tokens would give
the service a credential it never uses and a liability if the database leaks. An account is linked
to `(provider, subject)` pairs.

## Config

### The file

`auth.toml`, at the top of a pack. Each machine reads the copy from the highest pack that has one,
so `assets/user/auth.toml` overrides `assets/default/auth.toml`, and a pack between them may set its
own.

```toml
# assets/default/auth.toml
mode = "active"
url = "https://accounts.dev.grackle.pikaia.space"
```

```toml
# assets/user/auth.toml: play without accounts
mode = "inactive"
```

In Rust:

```rust
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AuthConfig {
    Inactive,
    Active { url: AuthUrl },
}
```

`AuthUrl` is a normalized `https://` URL with no path, query or trailing slash, so two spellings of
one service compare equal. `http://` is accepted only for loopback hosts, for local development.
This file is internally tagged and is never sent over the wire. Where the URL must cross the wire,
it is sent as an `Option<String>`.

**The file is not part of a match's packs.** `auth.toml` is read with `default_packs()`, never with
`match_packs()`, so a server cannot change a client's auth service by shipping a file in its session
pack. It is not a manifest root either.

### What the file means on each end

- **On a server**, it is the whole rule: `inactive` accepts claimed names, and `active` accepts tickets
  from that one URL.
- **On a client**, it names the **home service**: the one onboarding signs in to on first run, and the
  one a server hosted from this window uses. It does not limit which servers the client can join. The
  client keeps a list of accounts, one per service (see "The client"), and joins a server with the
  account for that server's service.

### Overrides

- The game: `--auth inactive` or `--auth https://…` for one run, as `--lang` overrides the language.
- The game: `--offline` (not with `--auth`) calls no auth service for the run: no refresh, no
  sign-in, no revoke, and the home service is inactive. The account list is read and left as it is.
  The player plays under the home service's account's name (the service the packs name), else the
  first account's; with no account, a blank saved name goes to the name screen. The name is put in
  the player settings before the first frame, so it is saved only if a later change saves them.
- The dedicated server: a row `auth` in `KEYS` (`--auth`, `GRACKLE_AUTH`, `auth = "…"` in
  `server-config.toml`), above the pack file. The value is `inactive` or a URL.
- Settings → **Accounts** shows the home service and where it came from. Changing it writes
  `assets/user/auth.toml`, in place through `toml_edit`. It removes no account.

### Who decides for a match

The server's config decides. A hosted server takes its host window's config (passed in
`ServerSetup`), and a dedicated server takes its own.

| Server | Client's accounts | Result |
| --- | --- | --- |
| inactive | any | The server accepts the claimed name: the General page's name. No ticket is sent. |
| active(A) | has an account at A | The client fetches a join ticket from A with that account and sends it. |
| active(A) | none at A | The client asks whether to add an account at A (below). |

LAN discovery's `Reply` gains `auth: Option<String>` and `server_key: [u8; 32]` (below). The server
browser shows each server's auth service in a column. Every server stays joinable, since joining one
on a service with no account offers to add one.

A host whose home service is active needs an account there to join its own server, so starting a
hosted server with no such account offers the same window first.

### Adding a server's service

When a server's `ServerHello` names an auth service the client has no account at, the client
disconnects and shows a window (egui, like the lost-link notice, in every mode):

> Server uses other auth service at: https://auth.example.org. Add?
>
> **Add** **Cancel**

The URL is printed in full, because a hostile server could name a look-alike service to collect
sign-ins; the player decides whether to trust it. The text comes from the lang file
(`auth.add.question`, with a `{ url }` slot).

- **Add** runs the sign-in flow against that service. While the browser is up, the client shows the
  sign-in screen from onboarding, with Cancel. When the session arrives it is appended to the
  account list, and the client connects to the same server again.
- **Cancel**, at either step, adds nothing and goes back to the mode the client joined from, as a
  lost link does.
- Adding an account changes neither the home service nor any other account.

## Accounts

```sql
CREATE TABLE accounts (
    id          TEXT PRIMARY KEY,      -- UUIDv7, as text
    name        TEXT NOT NULL,         -- as the player typed it
    name_key    TEXT NOT NULL UNIQUE,  -- normalized for uniqueness (below)
    created_at  INTEGER NOT NULL,      -- Unix seconds
    renamed_at  INTEGER                -- the 5-minute rename cooldown
);

CREATE TABLE identities (
    provider    TEXT NOT NULL,         -- 'google' | 'steam' | 'playtest'
    subject     TEXT NOT NULL,         -- Google `sub`, SteamID64, the Playtest name
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    linked_at   INTEGER NOT NULL,
    label       TEXT,                  -- optional provider label for the signed-in account page
    PRIMARY KEY (provider, subject),
    UNIQUE (account_id, provider)      -- at most one Google and one Steam per account
);

CREATE TABLE sessions (
    token_hash  BLOB PRIMARY KEY,      -- SHA-256 of the token
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,         -- 'app' (90 days, sliding) | 'web' (the account page's cookie, 1 hour)
    created_at  INTEGER NOT NULL,
    last_used   INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    label       TEXT NOT NULL          -- "Grackle on macOS", for the account page
);

CREATE TABLE auth_codes (               -- one-use, 60 s
    code_hash       BLOB PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    purpose         TEXT NOT NULL,     -- 'app' (browser → app, PKCE) | 'web' (app → account page)
    code_challenge  TEXT,              -- PKCE S256, for 'app' only
    expires_at      INTEGER NOT NULL
);

CREATE TABLE signing_keys (
    kid         TEXT PRIMARY KEY,
    private_key BLOB NOT NULL,         -- Ed25519
    created_at  INTEGER NOT NULL,
    retired_at  INTEGER                -- still published until its last ticket has expired
);

CREATE TABLE name_history (             -- so an operator can see who a name used to be
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    until       INTEGER NOT NULL
);
```

The account id is the identity. A username can change, and every reference that must survive a
rename (an op, a ban, an item's owner later) stores the id.

### Usernames

The rules match `PlayerSettings::cleaned` where they overlap, so a name typed in either place means
the same thing:

- 3 to 24 characters (`NAME_LIMIT`).
- Printable ASCII only: letters, digits, space, and the ASCII symbols (`!` through `~`, which include
  `_` and `-`). Code points `0x20` to `0x7E`, nothing else.
- No space at either end, and no two spaces in a row, so the trimmed name is the name.
- Does not start with `@`, which the console reserves.
- Unique by `name_key`: the name with ASCII letters lowercased. This is what
  `live_config::same_name` compares, so the console and the service agree on when two names are
  one. ASCII only means no Unicode normalization and no lookalike letters from other scripts.
- A reserved list (`admin`, `host`, `server`, `grackle`, …) in the service's config.
- **A rename is allowed once every 5 minutes** (`renamed_at`). A name given up by a rename or by a
  deleted account is free at once.

Symbols include `"`, `[`, `]`, `,` and `:`, which the console's parser treats specially. A name with
any of them is typed in double quotes there, as any value with a space already is. The console's
`Player` argument already reads a quoted value.

## Tokens

There are three kinds, and each goes to exactly one place.

| Token | Form | Lifetime | Kept by | Sent to |
| --- | --- | --- | --- | --- |
| Auth code | random 32 bytes | 60 s, one use | the browser, then the app | the auth service, once |
| Session token | random 32 bytes, base64url | 90 days, sliding | the app, on disk | the auth service only |
| Join ticket | JWT, EdDSA | 5 minutes | the app, in memory | one game server |

**A game server never sees a session token.** A hostile server operator can collect join tickets,
which is why tickets are short-lived and bound to one server.

### Join tickets

```json
{
  "iss": "https://accounts.dev.grackle.pikaia.space",
  "sub": "0193b3f2-…",
  "name": "Ada",
  "aud": "grackle-server:3q2-7w…",   // the server's public key, base64url
  "iat": 1765300000,
  "exp": 1765300300,
  "jti": "…"
}
```

A game server accepts a ticket only when:

1. `iss` equals the server's configured auth URL. This is the "only tokens from the same auth
   server" rule.
2. The signature verifies against a key from that URL's `/.well-known/jwks.json`, found by `kid`.
3. `aud` is this server's own public key.
4. `exp` has not passed, with 30 s of clock skew allowed.

The server caches the key set and fetches it again at most once a minute when it meets an unknown
`kid`. A server that cannot reach its auth service keeps using the keys it has, so a short outage of
the auth service stops new sign-ins but not joins with keys already fetched.

**Why `aud` is a server key and not an address.** A client knows a server by whatever address it
typed, which the server does not know. Instead each server has an Ed25519 keypair, made on first run
and kept in its `LiveConfig` folder (`server-key.toml`; two dedicated servers sharing one folder
share a key, which is fine since one operator runs both). Without `aud`, a hostile server could take
a joining player's ticket and replay it on another server within the five minutes, as that player,
with that player's operator level.

The client must also check that the server owns the key it claims, or a hostile server could claim
another server's key and the replay would still work. So the server signs a nonce the client chose
(see the join below). This costs one signature per join.

## Flows

### First run: onboarding

```
App                         Browser                     Auth service              Google / Steam
 |  bind 127.0.0.1:0         |                            |                          |
 |  make state, PKCE pair    |                            |                          |
 |-- open /onboarding?port&state&code_challenge --------->|                          |
 |                           |<-- choose a provider ------|                          |
 |                           |--- /login/google --------->|                          |
 |                           |<-- 302 to Google (state, nonce, PKCE) ----------------|
 |                           |------------------------------------------------------>|
 |                           |<-- 302 /callback/google?code -------------------------|
 |                           |--- /callback/google ------>|-- exchange, verify ID -->|
 |                           |                            |   token; read `sub`      |
 |                           |   [new subject] name page (htmx live check) ...       |
 |                           |--- POST /onboarding/name ->|  create account          |
 |                           |<-- 302 http://127.0.0.1:port/callback?code&state -----|
 |<-- GET /callback?code&state                            |                          |
 |-- 302 to /onboarding/done --> "Signed in"              |                          |
 |-- POST /api/token {code, code_verifier} -------------->|                          |
 |<-- {session_token, account: {id, name}} ---------------|                          |
```

1. **The app** starts a loopback listener on `127.0.0.1` with a port the OS picks, makes a random
   `state` and a PKCE verifier, and opens the system browser at
   `{url}/onboarding?port={port}&state={state}&code_challenge={S256(verifier)}`. The listener is a
   `std::net::TcpListener` on a thread (native only; see "The browser build").
2. **The service** stores those three values in a signed, encrypted, `HttpOnly` cookie good for 15
   minutes (the "flow cookie"), and shows the provider page: a button for each enabled sign-in
   (Google, Steam, Playtest; see "Sign-in methods").
3. **Google:** an OpenID Connect authorization code flow with its own `state`, `nonce` and PKCE. The
   service exchanges the code, checks the ID token's signature, `iss`, `aud`, `exp` and `nonce`, and
   reads `sub`. **Steam:** OpenID 2.0 with `return_to` set to `/callback/steam`. The service posts the
   parameters back to Steam with `check_authentication`, checks that `openid.claimed_id` matches
   `https://steamcommunity.com/openid/id/{17 digits}` and that `return_to` is its own, and reads the
   SteamID64.
4. **An existing `(provider, subject)`** goes straight to step 7.
5. **A new one** stores the identity in the flow cookie and shows the name page. Its field checks the
   name as it is typed:
   ```html
   <input name="name" hx-get="/onboarding/name/check" hx-trigger="input changed delay:250ms"
          hx-target="#name-status">
   ```
   The check returns a small fragment: available, taken, or which rule it breaks. It is rate limited
   per flow cookie.
6. **Submitting the name** checks it again inside the insert (the unique index on `name_key` is the
   real check; the live check only reports). A lost race shows "taken" on the same page. On success
   the service creates the account and the identity in one transaction.
7. **The service** makes an auth code bound to the PKCE challenge and redirects to
   `http://127.0.0.1:{port}/callback?code={code}&state={state}`.
8. **The app** checks `state`, replies to the browser with a redirect to `{url}/onboarding/done` (a
   page saying "Signed in"), closes the listener, and
   posts the code and the PKCE verifier to `/api/token`. The answer is the session token and the
   account's id and name.

The loopback redirect plus PKCE is the standard for native apps (RFC 8252). The auth code is useless
without the verifier, which never leaves the app, so another program on the machine that reads the
redirect cannot use it. The service accepts a redirect only to `127.0.0.1` with a port, never a host
name.

### Later runs

At startup the app calls `GET /api/me` at each service in its account list, all at once. A 200
answer refreshes that account's name. A 401 answer (revoked, expired, or the account deleted)
removes that account from the list and logs a line. A network failure keeps the account and its
last known name, so the game starts without the service.

If the home service is active and the list has no account there, startup goes to onboarding.

### The account page

`/account` is where a player links a second provider, sees their sessions and deletes the
account. It needs a web session: a `web` row in `sessions`, kept in an encrypted cookie for an hour
and not extended by use. The cookie also carries the CSRF token every form on the page posts.

**Getting there.** Two ways:

- From the game: Settings → Accounts → **Account Page** on that account's row. The app posts that
  account's session token to
  `/api/web-code`, which answers a one-use `web` auth code (60 s), and opens
  `{url}/account/enter?code={code}` in the browser. The service swaps the code for the cookie and
  redirects to `/account`. The player does not sign in again.
- Directly: `/account` with no cookie shows the enabled provider buttons, each starting a flow with
  `intent=account`. Signing in there with a linked provider sets the cookie. A provider identity
  with no account is told so and sent to the game; this sign-in never makes an account.

**What it shows:**

- The heading shows the current display name. Players edit it on the main website’s account page.
- **Sign-in methods:** each linked identity can show a provider label beneath its title: a Google profile name, a SteamID64, or a Playtest login name. A later sign-in refreshes it. Existing Playtest identities use their stored login name. Other identities without a label omit the subtitle. There is one row per provider: Google, Steam, then Playtest. A linked provider shows
  **Remove**, grayed out when it is the only one, since an account with no provider could never be
  signed in to. An unlinked provider that is enabled shows **Add**. Playtest is never added: it is
  only ever an account's first sign-in, so its row appears only when linked.
- **Games signed in:** each `app` session's label and when it was last used, each with **Sign Out**,
  and **Sign Out Everywhere**, which also revokes pages opened through the website’s linked handoff. A direct or native-game account-page session lasts until its own expiry or sign-out.
- **Delete Account**, at the bottom, apart from the rest.

A notice after an action is chosen by a key in the URL (`?notice=added&provider=steam`) from a fixed
list, so no text from the URL reaches the page.

**Adding a provider.** **Add Steam** goes to `/login/steam?intent=link`, the flow cookie recording the
intent and the account. Back at the callback:

- The identity is not linked anywhere: it is linked to this account.
- It is already linked to this account: nothing changes.
- It is linked to another account: the page says "This Steam account is already linked to another
  Grackle account." Merging accounts is not offered, and the page does not say which account it is.

The `UNIQUE (account_id, provider)` constraint allows one Google and one Steam per account.

**Deleting the account.** **Delete Account** opens a modal: a real `<dialog>` element, opened with
`showModal()`, so the rest of the page is inert behind it and Escape closes it. The button opens it
with the Invoker Commands API (`commandfor="delete-dialog" command="show-modal"`), so no script of
ours runs. `/account?confirm=delete` renders the page with the dialog already open (not modal), as a
failed delete does. The dialog says:

> Delete your account? This removes your name, your sign-in methods and every session. It cannot
> be undone.
>
> Type your name to confirm: [________]
>
> **Delete Account** **Cancel**

**Delete Account** stays disabled until the typed name equals the account's name: htmx checks it
when the page loads and as it is typed, and the server checks again. The button is rendered
enabled, and htmx's first check disables it, so with JavaScript off it works and only the server
checks. It posts to `/account/delete` with the CSRF token. The
service deletes the account row, which cascades to its identities, sessions, codes and name history,
clears the cookie and shows a page saying the account is gone. What follows:

- The name is free at once.
- The game's next `/api/me` to that service gets a 401 and removes the account from its list.
- A join ticket already issued stays valid until it expires, up to 5 minutes.
- Game servers' op and ban entries keep the id, which no longer matches anybody. Signing in again
  with the same Google or Steam account makes a new account with a new id, so deleting an account
  escapes its bans. This is accepted for now. Keeping a hash of each deleted identity, refused for
  some days, would close it, at the cost of keeping data about a deleted account.

### Joining an auth server

```
Client                                 Game server (auth = A)              Auth service A
 |== netcode connect (as today) ======>|                                   |
 |-- AuthHello { nonce } ------------->|                                   |
 |<- ServerHello { auth: Some(A),      |                                   |
 |     key, sig(nonce ‖ key) } --------|                                   |
 | verify sig with key                 |                                   |
 |-- POST /api/tickets { aud: key } ---------------------------------------->|
 |<- ticket -----------------------------------------------------------------|
 |-- Ticket { jwt } ------------------>| verify offline (cached JWKS)      |
 |                                     | -> Verified { issuer, id, name }  |
 |<- map, offers, seat (as today) -----|                                   |
```

- Both hellos and the ticket go on `ControlChannel`.
- **A link is unverified until its ticket checks out.** An unverified link is sent nothing but
  `ServerHello`: no map, no team offer, no seat, no chat. Today the map goes on connect, so
  `map_sync`, `team_choice`, resource sync and chat ask `VerifiedLink` first. A link with no valid
  ticket after 10 s is kicked with `KickReason::AuthFailed`.
- **The client picks the account** whose URL equals the server's `auth`. It never sends a ticket
  or token from another service.
- **On a server with auth inactive**, `ServerHello { auth: None }` verifies the link at once and the
  client sends its General page name as today.
- **With no account at the server's service**, the client disconnects and offers to add one (see
  "Adding a server's service").
- The joining screen gains a phase, "Signing in", between connecting and comparing files.
- The host's own window is a client too, and joins the same way. Its ticket's `aud` is its server's
  key. Treating `HostLink` as trusted would also work, but one path is easier to keep correct.
  A host with no account at its home service is asked to add one when its window first joins:
  leaving closes the server, and Add hosts it again on the same port.
- **As built** (`src/common/auth/join.rs`, `server_key.rs`, `add_service.rs`):
  - `ToClients` sends only to `Admitted` links; `ToEveryLink` carries the hello, kicks and
    `ServerClosing`. A link whose ticket checks out is given its `ReplicationSender` and is
    admitted once replicon authorizes it; every on-join system keys on `Added<Admitted>`. The
    host's link has no admission limit, as it has no netcode timeout. Chat, voice, console lines and spray pictures from an unadmitted link
    wait until it is admitted.
  - The hello's signature covers `grackle-server-hello:`, the nonce and the key.
  - The server fetches its service's JWKS through `KeyCache`'s limits, and keeps a ticket naming
    an unknown `kid` until a fetch brings it or the 10 s run out.
  - The verified name is written over the link's `ClientSettings` name, which the scoreboard,
    chat and console read, and is put in place of the client's own as each new copy of its
    settings is stored.
  - A server's auth: the hosted server takes the window's home service (inactive under
    `--offline`); the dedicated server takes `auth` (`--auth`, `GRACKLE_AUTH`, `auth = "…"`),
    else the packs' `auth.toml`. A server stood up any other way (tests) is inactive.
  - The key is `server-key.toml` in the live config folder, written `0600`; a server with no
    folder, or one whose file will not read, signs with a key made for the run.
  - The joining screen shows "Signing in at {url}" while the ticket is fetched.
  - LAN discovery's `Reply` gains `auth` (ASCII, at most 96 characters, else sent as none) and
    `server_key`; `DISCOVERY_VERSION` is 2, and the build field is capped at 16 characters so the
    widest reply stays under 1200 bytes. The server browser's **Accounts** column shows the
    service's host, or None.
  - Tests in `net_transport.rs` join servers with auth active against a fake service on loopback:
    a good ticket, a slow one (4 s), no account there, and a ticket for another server.
- **The verified identity is a component on the link entity**, `Verified { issuer, account, name }`,
  next to `Identity`. The scoreboard name, the chat name and the console's name matching read it
  before `PlayerSettings.name`. A client cannot rename itself on an auth server; it renames on the
  account page and rejoins.

### The netcode client id

A client joining by address does not know the server's auth before it connects, so it puts an
account's hash in its id only for a server whose service it knows: one the browser found, whose
reply names its service, or one whose hello it has heard before (`KnownAuth`, keyed by
`host:port`).

Today the top 32 bits of a client's netcode id are a hash of its name, so `BanGate` can refuse a
banned name before netcode connects. On an auth server the client puts a hash of its account id
there instead, using the same `name_hash` function on the id string. The client mints its own
connect token, so this id is a claim and `BanGate` stays a cheap early filter. The ticket check is
the binding check, and it kicks a banned account however the id was spelled.

Netcode connect tokens minted by the auth service were considered and rejected: that design needs
every game server's netcode private key in the auth service, which cannot work for servers run by
strangers.

## Operators and bans

`server-operators.toml` and `server-bans.toml` gain two fields per user and lose `uuid`:

```toml
[[users]]
name = "Ada"                                     # last name seen; for people, and for inactive mode
issuer = "https://accounts.dev.grackle.pikaia.space"  # absent: matched by name only
id = "0193b3f2-…"
level = 1
```

**Matching:** on a server with auth active, an entry with an `issuer` equal to the server's matches
by `id` only, and an entry with no `issuer` matches nobody (a name alone proves nothing there). On a
server with auth inactive, every entry matches by `name`, since nobody's id is known.

**Naming somebody in the console:** `op`, `deop`, `ban` and `unban` still take a name. The server
looks it up in this order: a connected player whose verified name matches; an entry already in the
file; then the auth service's public lookup, `GET {url}/api/users?name=Ada`, which answers the
account's id and current name. The command's reply names both, so an operator can see which account
was banned. When the server writes an entry it also refreshes `name` to the account's current name,
and refreshes it again whenever that account connects.

There is no migration code. The shipped files have no users in them, so the change is to the
templates, the structs and the tests.

**As built:** `live_config::Who` is somebody to the lists, `Name` or `Account { issuer, id, name }`,
and `kick::who_is` gives a link's: its `Verified` account on an auth server (none before its
ticket checks out), else its settings name. A ban is checked as settings arrive or as the account
is verified, before admission, and kicks with the ban's reason. The console's lookup answers
"Asking {url} for the account named {name}." at once and decides the line again when the service
replies, so the sender's level is read again then; a name the service lacks is answered "{url} has
no account named {name}." The `name` field of an account's entries is rewritten when it connects
under another name (`refresh_listed_names`), reading first so an unchanged name writes nothing.

## The client

- **Account list:** `assets/user/auth_accounts.toml` (`auth_accounts-{n}.toml` for `--profile N`),
  an array with at most one entry per service:
  ```toml
  [[accounts]]
  url = "https://accounts.dev.grackle.pikaia.space"
  token = "…"           # the session token
  id = "0193b3f2-…"
  name = "Ada"          # last known
  ```
  A token is sent only to its own entry's `url`. Signing in again at a service already in the list
  replaces that entry. The file is in the user pack only, it is never a manifest root, and "Keep a
  Copy" copies only manifest files, so it is never sent anywhere. It is written whole, through a file
  beside it renamed into place, since every value in it is the app's own.
- **Names:** each auth server shows the name of the account for its service. The General page's name
  is for solo play and servers whose auth is inactive. When an account is added and the General name
  is blank, the General name is set to the account's name.
- **Onboarding** (`src/onboarding.rs`) decides by the home service:
  - active, with no account there: the new sign-in screen. It says "Signing in at
    accounts.dev.grackle.pikaia.space", has **Open Browser Again** and **Continue Without an Account**,
    and keeps the field of view slider, since the player has time to set it while the browser is up.
    When the session arrives it goes on to the main menu, as Continue does today.
  - inactive, with a blank General name: the screen as it is today.
  - **Continue Without an Account** goes to today's name screen. That player can play solo, join
    servers whose auth is inactive, and add accounts later.
- **Settings → Accounts** (a new page):
  - **Home service:** a field holding the URL or `inactive`, with **Save**, and where it came from.
    Grayed out under `--auth` or `--offline`.
  - **A row per account**, in the order added: the service's URL, the account's name, and two
    buttons. **Account Page** opens that service's account page signed in, for renaming, providers
    and deletion. **Remove…** asks in a modal window, "Remove the account Ada at
    https://auth.example.org from this game? You can sign in to it again later.", with **Remove** and
    **Cancel**. Remove revokes the session at that service (`POST /api/sessions/revoke`, best effort,
    so it works offline) and deletes the entry. It does not delete the account; that is on the
    account page.
  - **Add Account…**: a URL field, prefilled with the home service, and **Sign In**, which runs the
    sign-in flow against it and appends the account.
  - Everything on the page acts at once, not on Apply.
  - The app has no signal when the account page changes a name, so it calls `/api/me` for every
    account whenever the Settings window opens and whenever the game regains focus.
- **HTTP from the game:** `ehttp`, which runs on threads natively and on `fetch` in a browser, with
  answers read back through a channel in a Bevy system. It does not pull tokio into the game.
- **Opening the browser:** `webbrowser`, already in the tree. When it fails, the sign-in shows the
  address to copy.
- **Code:** `src/common/auth/`: `home.rs` (the home service), `accounts.rs` (the list),
  `calls.rs` (the HTTP calls), `sign_in.rs` (PKCE, the loopback listener), `page.rs` (Settings →
  Accounts), and `AuthPlugin` in `mod.rs`, added before `OnboardingPlugin`.
  `against_a_running_service` (ignored) signs in with Playtest against a running service, `curl`
  standing in for the browser.

## The service

### Routes

| Route | What it does |
| --- | --- |
| `GET /onboarding` | Starts a flow: checks `port`, `state`, `code_challenge`; sets the flow cookie; provider page |
| `GET /login/google`, `GET /callback/google` | Google OpenID Connect |
| `GET /login/steam`, `GET /callback/steam` | Steam OpenID 2.0 |
| `GET /login/playtest`, `POST /login/playtest` | Playtest: a name, signed in to, or on to the name page |
| `GET /login/playtest/check?name=` | htmx fragment: new account, existing account, or the rule broken |
| `GET /onboarding/name` | Name page, for a new identity |
| `GET /onboarding/name/check?name=` | htmx fragment: available, taken, or the rule broken |
| `POST /onboarding/name` | Creates the account, redirects to the app |
| `GET /onboarding/done` | "Signed in" |
| `GET /account` | The account page, or its provider buttons with no web session; `?confirm=delete` renders the delete dialog open |
| `GET /account/enter?code=` | Swaps a one-use `web` code for the account page's cookie |
| `GET /login/{provider}?intent=account` | Signs in to the account page; makes no account |
| `GET /login/{provider}?intent=link` | Adds a provider to the signed-in account (not Playtest) |
| `POST /account/identities/{provider}/remove` | Removes a provider, if another remains |
| `POST /account/sessions/{id}/revoke`, `POST /account/sessions/revoke-all` | Signs sessions out |
| `POST /account/sign-out` | Ends the page's web session |
| `GET /account/delete/check?name=` | htmx fragment: enables the dialog's Delete button when the name matches |
| `POST /account/delete` | Deletes the account |
| `POST /api/token` | Auth code + PKCE verifier → session token |
| `POST /api/web-code` | Session token → `{ code, url }`, a one-use code and the `/account/enter` URL to open. The website supplies `?linked=true` to tie the code and resulting web session to its app session. |
| `GET /api/me` | The session's account |
| `POST /api/me/name` | Changes the session owner’s display name from JSON `{ "name": "Robin" }`. Returns 204 on success, 409 for a taken name, 422 for an invalid name, or 429 with a Unix `retry_at` during the rename cooldown. |
| `POST /api/tickets` | `{ aud }` → join ticket; rate limited per session |
| `POST /api/sessions/revoke` | Revokes the calling session |
| `GET /api/users?name=`, `GET /api/users/{id}` | Public lookup for game servers' consoles: id and current name only |
| `GET /.well-known/jwks.json` | Public signing keys |
| `GET /healthz` | For the container's health check |

`/api/*` takes and returns JSON, and authenticates with `Authorization: Bearer {session token}`.
The pages are server-rendered HTML; htmx is used for the live name check and the account page's
small updates, and every page works as plain forms with JavaScript off, except that the name check
then runs on submit.

### Code layout

```
Cargo.toml                    # a workspace; the game stays the root package
crates/auth_token/            # claims, AuthUrl, ticket signing and checking, JWKS cache; no tokio, no bevy
services/auth/
  Cargo.toml                  # axum, axum-extra (private cookies), tokio, sqlx (sqlite), askama, reqwest (rustls)
  build.rs                    # grass compiles styles/main.scss into OUT_DIR
  migrations/                 # sqlx migrations (the service's own database, not a game format)
  src/main.rs                 # startup, hourly key rotation and expiry sweep, graceful shutdown
  src/lib.rs                  # AppState, the router, security headers
  src/config.rs               # settings: flag, else environment variable, else .env
  src/store.rs                # every table: accounts, identities, codes, sessions, signing keys
  src/flow.rs                 # the flow cookie and its intent: the game, the account page, or linking
  src/names.rs                # rules and the name key, shared by the check and the insert
  src/providers/{google,steam}.rs
  src/pages.rs                # sign-in: the provider page, provider callbacks, Playtest, the name page
  src/account.rs              # the account page and its cookie
  src/api.rs, src/assets.rs
  templates/*.html            # askama
  styles/main.scss
  static/htmx-4.0.2.min.js    # vendored; version, source and SHA-256 in static/VENDORED.md
  tests/flow.rs, account.rs   # sign-in and the account page through the router
  deploy/                     # Dockerfile, compose.yaml, auth.env.example
```

The game depends on `crates/auth_token` for the claim types and for ticket checking, and the service
for signing, so the claims are written down once. Tickets are compact JWS written out with
`ed25519-dalek` rather than through a JWT library: EdDSA is the one algorithm, so no `alg` header can
switch the checker to another, and nothing in it needs C. The key cache there holds no clock and does
no I/O; the caller fetches the key set and reports the time. That crate must build for wasm too, since a browser client reads the claim
types (it never verifies a ticket; only servers do, and servers are native).

`sqlx` migrations are the right tool here despite the repo's no-migration rule for game formats:
the database holds live accounts, so it cannot be regenerated. Its schema changes go through
migrations from the first release.

**Styles:** `build.rs` compiles `styles/main.scss` with grass, and the CSS is embedded with
`include_str!` and served with a content hash in its URL. htmx is embedded the same way. The binary
then has no files to find at runtime besides its database.

**htmx 4:** 4.0.0 was released on 2026-08-28, and npm still tags it `next`, not `latest`, so it is
fetched by explicit version. Its attribute inheritance is explicit by default, which suits these
small pages.

### Security details

- Cookies: `HttpOnly`, `SameSite=Lax`, `Secure` over https, signed and encrypted with
  `axum-extra`'s `PrivateCookieJar` under `AUTH_COOKIE_KEY`.
- Headers on every answer: a CSP of `default-src 'self'` whose `form-action` also allows
  `http://127.0.0.1:*` (the name form's redirect to the game), `Referrer-Policy: no-referrer`, since
  codes travel in URLs, `X-Content-Type-Options: nosniff`, and `Cache-Control: no-store` except on
  the hashed assets.
- Google's ID token is taken straight from Google's token endpoint over TLS, so its signature is not
  checked (OpenID Connect Core 3.1.3.7 allows this); its issuer, audience, expiry and nonce are.
- The live name check answers only inside a sign-in (a flow cookie with an identity), so it is not a
  public directory of names.
- CSRF: every POST from a page carries a token from the flow or account cookie. `SameSite=Lax`
  covers most of it, and the token covers the rest.
- Rate limits (`tower_governor`): the name check, `/api/tickets`, `/api/token`, and the provider
  callbacks, per IP and per session. **Not built yet**; they belong with deployment, since behind a
  proxy the client's address comes from a forwarded header.
- Signing keys rotate every 90 days. A retired key stays in the JWKS for a day after rotation, far
  longer than a ticket lives.
- Logs never contain tokens, codes or provider ids in full.
- The public lookup returns only ids and names. Linked providers are shown only to the account's
  owner.

## Sign-in methods

Each method is off unless its switch is true, and the service refuses to start with none on.

| Switch | Flag | Method |
| --- | --- | --- |
| `ENABLE_AUTH_GOOGLE` | `--enable-auth-google=true` | Google; also needs `AUTH_GOOGLE_CLIENT_ID` and `AUTH_GOOGLE_CLIENT_SECRET` |
| `ENABLE_AUTH_STEAM` | `--enable-auth-steam=true` | Steam |
| `ENABLE_AUTH_QA` | `--enable-auth-qa=true` | Playtest |

**Playtest** is for QA and playtests, so the sign-in can be used by later features without real
Google or Steam accounts. The player types a name of lowercase ASCII letters, digits and
underscores, starting with a letter, within the usual 3 to 24 characters and reserved names. That
name is the identity's subject: a name with a Playtest identity signs in to its account, and from
the game a name no Playtest identity has goes on to the name page, as every provider does, with the
Playtest name filled in. Another account's name does not take a Playtest name; only the account's
name must be free. Anybody can sign in as any Playtest name, so it proves
nothing about who is playing; the service warns at startup while it is on.

## Settings

Every setting is a variable, read from its command-line flag, else the environment, else a line in
`.env` in the working directory (read without putting it in the environment). The flag is the
variable in lower case with hyphens; a switch given as a flag alone is true. `--help` lists them.

| Variable | Default | Meaning |
| --- | --- | --- |
| `AUTH_PUBLIC_URL` | required | Where browsers reach the service; tickets' issuer |
| `AUTH_LISTEN` | `127.0.0.1:8080` | The address to bind |
| `AUTH_DATABASE` | `auth.sqlite3` | The SQLite file, made if missing |
| `AUTH_COOKIE_KEY` | random per start | Base64 of at least 64 bytes; without it a restart ends sign-ins under way |
| `AUTH_GOOGLE_CLIENT_ID`, `AUTH_GOOGLE_CLIENT_SECRET` | unset | Google's OAuth client |
| `ENABLE_AUTH_GOOGLE`, `ENABLE_AUTH_STEAM`, `ENABLE_AUTH_QA` | `false` | The sign-in methods, above |
| `AUTH_RESERVED_NAMES` | none | Comma-separated names nobody may take, besides the built-in list |

A switch is `true` or `false` (`1` and `0` too); anything else stops the service at startup.

### Running it locally

```bash
cargo run -p grackle_auth -- --auth-public-url=http://127.0.0.1:8080 --enable-auth-qa=true
```

## Deployment

The runbook is [auth-deploy.md](auth-deploy.md): the container, Rocinante's Caddy, DNS, and each
provider's setup.

## The browser build

A browser cannot listen on a loopback port. When the wasm build exists, its sign-in opens the
onboarding page in a popup with `redirect=web` and the game's origin; the service checks that origin
against an allow list and returns the code to the game page through `postMessage`. The rest (PKCE,
`/api/token`, the session token in `localStorage`) is the same. Nothing in the native design blocks
this.

## Build order

1. `crates/auth_token`: `AuthUrl`, `AuthConfig`, the claims, ticket checking with a JWKS cache, and
   tests against a key made in the test.
2. `services/auth`: database, Google and Steam sign-in, the name page with the live check, auth codes,
   `/api/token`, `/api/me`, `/api/tickets`, JWKS. Runs locally on `http://127.0.0.1:8080`.
3. The account page: entry by code, rename, adding and removing providers, sessions, and the delete
   dialog.
4. Game client: `auth.toml` loading and overrides, the account list, the loopback listener, the new
   onboarding screen, Settings → Accounts.
5. Game server: the server key, `AuthHello`/`ServerHello`/`Ticket`, `VerifiedLink` gating, the kick
   reason, names from `Verified`, discovery's two new fields, the browser's column, and the client's
   add-service window.
6. Operators and bans by `(issuer, id)`, with the console's name lookup.
7. Deployment on Rocinante, and `assets/default/auth.toml` switched to `active`. Until this step the
   default pack ships `mode = "inactive"`, so nobody's game depends on a service that is not up.

## Items

[sketch.md](sketch.md) puts items in a separate service that trusts Accounts. The account id here is
what an item's owner column will hold. Nothing else in this design depends on items.
