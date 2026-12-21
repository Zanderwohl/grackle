# Deploying the auth service

Runs `services/auth` at `https://accounts.dev.grackle.pikaia.space` on Rocinante, for the home
network only. The service and its settings are in [auth.md](auth.md).

## Layout

- `grackle-auth`: the container from `services/auth/deploy/compose.yaml`. It listens on 8080 on the
  Docker network `lightcone` and publishes no port. The database is in the volume
  `grackle-auth_auth-data`, and the settings are in `~/.config/grackle-auth/auth.env`.
- `lightcone-proxy`: the Caddy 2.11 container already on ports 80 and 443. It terminates TLS and
  reaches containers by name on `lightcone`. It gets certificates from Let's Encrypt by DNS-01
  through the Namecheap API, so Rocinante needs no public address. Its Caddyfile is built into the
  image. The compose project and `lightcone.env` are in `~/.config/lightcone/`.

Google and Steam never connect to the service; the browser and the service connect to them. A
name that resolves only on the LAN therefore works for every sign-in method.

## 1. DNS

In Namecheap's Advanced DNS for `pikaia.space`, add an A record with host `accounts.dev.grackle`
and value `10.37.1.100`, Rocinante's LAN address. Check it:

```bash
dig +short accounts.dev.grackle.pikaia.space
```

## 2. Copy the source

Run from the repository root:

```bash
rsync -a --delete --exclude target --exclude .git --exclude assets --exclude cache --exclude logs --exclude downloads --exclude screenshots ./ zandy@rocinante.alexanderlowry.com:~/grackle-auth/
```

The image needs no packs.

## 3. Settings

On Rocinante:

```bash
mkdir -p ~/.config/grackle-auth
cp ~/grackle-auth/services/auth/deploy/auth.env.example ~/.config/grackle-auth/auth.env
chmod 600 ~/.config/grackle-auth/auth.env
head -c 64 /dev/urandom | base64 -w0
```

Put the last command's output in `AUTH_COOKIE_KEY`. Without it, a restart ends sign-ins in
progress.

`AUTH_PUBLIC_URL` must be exactly the address browsers use. It is the Steam realm, the start of the
Google redirect URI, and the issuer game servers check tickets against, so changing it later signs
every client and server out of this service.

Enable at least one sign-in method; the service will not start with none.

### Steam

Set `ENABLE_AUTH_STEAM=true`. Nothing is registered with Valve, and no Web API key is needed.

### Google

1. At <https://console.cloud.google.com/>, create or pick a project.
2. In **Google Auth Platform** → **Branding**, set the app name, a support email, and the
   authorized domain `pikaia.space`.
3. In **Audience**, choose **External**. In **Testing**, only the listed test users can sign in;
   **Publish app** opens it to everyone. The service requests `openid profile` to show the linked Google account’s name.
4. In **Clients** → **Create client**, choose **Web application** and add the redirect URI
   `https://accounts.dev.grackle.pikaia.space/callback/google`.
5. Put the client ID and secret in `AUTH_GOOGLE_CLIENT_ID` and `AUTH_GOOGLE_CLIENT_SECRET`, and set
   `ENABLE_AUTH_GOOGLE=true`.

If Google shows `redirect_uri_mismatch`, the URI in step 4 differs from `AUTH_PUBLIC_URL` +
`/callback/google`, often by a trailing slash or `http`.

### Playtest

Set `ENABLE_AUTH_QA=true`. Anyone on the network can then sign in as any Playtest name, including
one someone else made. Accounts it made keep working in tickets while it is off, but nobody can sign
in to them.

## 4. Start the container

```bash
cd ~/grackle-auth/services/auth/deploy
AUTH_ENV_FILE=~/.config/grackle-auth/auth.env docker compose up -d --build
docker logs grackle-auth
```

The log ends with `Serving https://accounts.dev.grackle.pikaia.space on 0.0.0.0:8080`. If compose
reports `network lightcone declared as external, but could not be found`, start lightcone first.

## 5. Caddy

The accounts and game hosts in `~/infra/rocinante/caddy/Caddyfile` both import `grackle_lan_only`. Deploy proxy changes with `tools/deploy.sh proxy` from `~/rust/rusty-space`.

The global `acme_dns namecheap` option covers the new name if `pikaia.space` is in the same
Namecheap account as `NAMECHEAP_USER`. If it is in another account, give the block its own
`tls { dns namecheap { … } }` with that account's credentials.

Rebuild the proxy image the way lightcone deploys, then run `docker compose up -d proxy` in
`~/.config/lightcone`. `docker logs lightcone-proxy` reports `certificate obtained successfully`
for the name. To avoid spending Let's Encrypt's weekly limit while testing, first set
`ACME_CA=https://acme-staging-v02.api.letsencrypt.org/directory` in `lightcone.env`; this applies to
lightcone's names too.

After the first certificate, check that `pikaia.space`'s other DNS records still exist. Namecheap's
API replaces a domain's whole record list in one call.

## 6. Check

```bash
curl -s https://accounts.dev.grackle.pikaia.space/healthz
curl -s https://accounts.dev.grackle.pikaia.space/.well-known/jwks.json
```

The first prints `ok`, and the second one key with `"crv":"Ed25519"`. Then open this in a browser
and sign in with each enabled method:

```
https://accounts.dev.grackle.pikaia.space/onboarding?port=51234&state=check-the-deploy-01&code_challenge=OLWbUX2PUqiS-Ti7LIisWudauPNqvQVc3a5u6HbbV68
```

A sign-in ends at `http://127.0.0.1:51234/callback?…`, which fails to load because no game is
listening.

## Operations

| Task | Command |
| --- | --- |
| Logs | `docker logs -f grackle-auth`; add `RUST_LOG=debug` to the env file for more |
| Update | Step 2, then `AUTH_ENV_FILE=~/.config/grackle-auth/auth.env docker compose up -d --build` in the deploy folder. Migrations run at startup. |
| Change a setting | Edit the env file, then run the same `docker compose up -d` |
| Back up | `docker compose stop`, then `docker run --rm -v grackle-auth_auth-data:/data -v ~/backups:/out debian:bookworm-slim cp /data/auth.sqlite3 /out/auth-$(date +%F).sqlite3`, then `docker compose start` |
| Restore | Stop, copy the file into the volume the same way, start |
| Rotate the cookie key | Replace `AUTH_COOKIE_KEY` and restart; only sign-ins in progress end |

Signing keys rotate every 90 days without intervention. The database is the only state. Losing it
loses every account, and operator and ban entries that reference accounts by id stop matching.
