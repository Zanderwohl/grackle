# Rocinante LAN game

The [site](https://dev.grackle.pikaia.space/) serves the browser client at `/play`, CSS examples at `/storybook`, and links to the GitHub releases. The browser needs WebGPU and a trusted HTTPS connection. Both the site and `accounts.dev.grackle.pikaia.space` resolve to `10.37.1.100` on the LAN.

The Go service renders HTML, exchanges the auth service's one-use code using PKCE, and keeps the session in a secure, HTTP-only, host-only cookie. Signing out also revokes account-management sessions and pending handoffs opened from that website session. Only a short-lived game ticket goes to the WASM client. Each signed-in browser gets a same-origin WebSocket at `/socket` and a UDP connection to the arena configured in Compose. Native clients from the same game revision can connect directly to `10.37.1.100:27120`. The preexisting arena on UDP 27100 is a separate match.

## Build and deploy

From the Grackle root, install the WASM target and the CLI version matching `wasm-bindgen` in Cargo.lock. Build the browser bundle before building the web container.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.128 --locked
scripts/build_web.py
docker --context rocinante compose -f deploy/browser.yaml up -d --build
```

The two services share the private `grackle-lan` Compose network. Only the web container also joins the external `lightcone` network for Caddy and auth. The game server stores its key and writable data in the `arena` volume. The web image copies the shipped pack and generated WASM bundle. It does not need the user's pack.

The web image versions the launcher, wasm-bindgen JavaScript and WASM together using a SHA-256 digest of their checksums. The play page selects one immutable bundle. Each web container publishes its bundle atomically to the `browser-bundles` volume before accepting requests. The volume keeps at most three versions: the active bundle and the two most recently active alternatives. A rollback refreshes that version’s place in the history. Publishing removes the oldest version before copying a new bundle. Each retained bundle keeps its audio files by content hash. Identical audio files share storage across bundles. A page that still needs files from an evicted version must reload. The original unversioned URLs expire with the first bundle.

The Caddy route lives in `~/infra/rocinante/caddy/Caddyfile`. Deploy changes with `tools/deploy.sh proxy` from `~/rust/rusty-space`. The auth service has its own database volume and deployment. See [auth-deploy.md](auth-deploy.md) for its environment and Compose project.

## Asset loading

The WASM build indexes `assets/default` and embeds the files needed by synchronous pack readers. Audio plays over HTTP. For a server's audio, the client compares the manifest hash with the build's media index before reusing a shipped URL. Other server content arrives over the game connection and is checked by hash before the tab stores it in Bevy's in-memory asset reader. The tab keeps objects for its mounted map and the incoming manifest during a transition. It drops unused objects on mount and clears the store on disconnect.

Browser players can watch a connected host edit the map and join play when the host starts the round. Local authoring is available in the native client.
