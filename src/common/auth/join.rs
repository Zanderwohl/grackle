//! Joining a server ([documentation/auth.md](../../../documentation/auth.md), "Joining an auth
//! server"). The client sends a nonce; the server answers with its auth service, its key and the
//! nonce signed; the client fetches a join ticket for that key from its account there and sends
//! it; the server checks it offline and admits the link.
//!
//! **A link is sent nothing until it is [`Admitted`]**: [`crate::common::net_transport::ToClients`]
//! leaves it out and nothing seats it. A link is `Cleared` by its ticket, or at once by its hello on
//! a server whose auth is inactive; that gives it its `ReplicationSender`, and it is admitted once
//! replicon has checked its protocol, a round trip later, so nothing sent on admission can arrive
//! before replication does.

use std::collections::HashMap;
use std::time::Duration;

use auth_token::{check_ticket, server_audience, AuthConfig, AuthUrl, Jwks, KeyCache, Signer, TicketError};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use super::server_key::{holds_key, signed_bytes, ServerKey};
use crate::common::channels::ControlChannel;
use crate::common::kick::{Kick, KickReason, Leaving};
use crate::common::net::NetSystems;
use crate::common::net_transport::{NetLink, ToEveryLink};
use crate::common::player_settings::ClientSettings;

/// Seconds an unadmitted link has before it is kicked.
pub const ADMIT_WITHIN_SECONDS: f32 = 10.0;

#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuthHello {
    pub nonce: [u8; 32],
}

#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ServerHello {
    /// The server's auth service as an [`AuthUrl`]'s text; `None` is inactive.
    pub auth: Option<String>,
    pub key: [u8; 32],
    /// Of [`signed_bytes`]; 64 bytes.
    pub signature: Vec<u8>,
}

#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub jwt: String,
}

/// On a server's link once it may be sent the game.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Admitted;

/// On a link whose ticket checked out. Its name replaces the one in the link's [`ClientSettings`].
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    pub issuer: String,
    pub account: String,
    pub name: String,
}

/// On a link whose join checked out, until replication to it starts.
#[derive(Component)]
struct Cleared;

/// A link's ticket, kept while the key that signed it is fetched.
#[derive(Component)]
struct PendingTicket(String);

/// Seconds waited for admission, at most a tenth of a second a frame, so one stalled frame does
/// not use up the limit.
#[derive(Component, Default)]
struct JoinClock(f32);

#[derive(Resource)]
pub struct ServerAuth {
    pub config: AuthConfig,
    keys: KeyCache,
    fetching: bool,
    fetched: (Sender<Result<Jwks, String>>, Receiver<Result<Jwks, String>>),
}

impl ServerAuth {
    pub fn new(config: AuthConfig) -> Self {
        ServerAuth { config, keys: KeyCache::default(), fetching: false, fetched: crossbeam_channel::unbounded() }
    }
}

pub struct JoinPlugin;

impl Plugin for JoinPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);
        app.register_message::<AuthHello>().add_direction(NetworkDirection::ClientToServer);
        app.register_message::<ServerHello>().add_direction(NetworkDirection::ServerToClient);
        app.register_message::<Ticket>().add_direction(NetworkDirection::ClientToServer);
        app.init_resource::<ClientJoin>().init_resource::<KnownAuth>().add_message::<NeedsAccount>().add_message::<TicketFetched>();
        // The server app inserts its own first; elsewhere, as in tests, auth is inactive.
        if !app.world().contains_resource::<ServerAuth>() {
            app.insert_resource(ServerAuth::new(AuthConfig::Inactive));
        }
        if !app.world().contains_resource::<ServerKey>() {
            app.insert_resource(ServerKey::fresh());
        }
        app.add_systems(
            Update,
            (start_the_clock, answer_hellos, take_tickets, fetch_keys, check_tickets, replicate_to_the_cleared, admit, keep_verified_names, kick_the_slow)
                .chain()
                .in_set(NetSystems::Authority),
        );
        app.add_systems(Update, (say_hello, hear_hello, send_tickets).chain().in_set(NetSystems::Client));
    }
}

/// Not the host's link, which has no netcode timeout either: a window frame can stall for seconds.
fn start_the_clock(
    mut commands: Commands,
    joined: Query<Entity, (With<ClientOf>, Added<Connected>, Without<Admitted>)>,
    #[cfg(not(target_arch = "wasm32"))] host: Query<(), With<crate::server::HostLink>>,
) {
    for link in &joined {
        #[cfg(not(target_arch = "wasm32"))]
        if host.contains(link) {
            continue;
        }
        commands.entity(link).insert(JoinClock::default());
    }
}

fn answer_hellos(
    mut commands: Commands,
    auth: Option<Res<ServerAuth>>,
    key: Option<Res<ServerKey>>,
    server: Option<Single<&Endpoint, With<Server>>>,
    mut links: Query<(Entity, &RemoteId, &mut MessageReceiver<AuthHello>), (With<ClientOf>, Without<Leaving>)>,
    mut sender: ToEveryLink,
) {
    let (Some(auth), Some(key), Some(server)) = (auth, key, server) else { return };
    for (link, remote, mut hellos) in &mut links {
        let Some(hello) = hellos.receive().last() else { continue };
        let public = key.public();
        let answer = ServerHello {
            auth: auth.config.url().map(ToString::to_string),
            key: public,
            signature: key.0.sign(&signed_bytes(&hello.nonce, &public)).to_bytes().to_vec(),
        };
        if let Err(error) = sender.send::<_, ControlChannel>(&answer, &server, &NetworkTarget::Single(remote.0)) {
            warn!("Could not answer a client's hello: {error}");
            continue;
        }
        if auth.config == AuthConfig::Inactive {
            commands.entity(link).insert(Cleared);
        }
    }
}

fn take_tickets(mut commands: Commands, mut links: Query<(Entity, &mut MessageReceiver<Ticket>), (With<ClientOf>, Without<Admitted>)>) {
    for (link, mut tickets) in &mut links {
        if let Some(ticket) = tickets.receive().last() {
            commands.entity(link).insert(PendingTicket(ticket.jwt));
        }
    }
}

fn fetch_keys(mut auth: Option<ResMut<ServerAuth>>, pending: Query<&PendingTicket>) {
    let Some(auth) = auth.as_deref_mut() else { return };
    let AuthConfig::Active { url } = auth.config.clone() else { return };
    while let Ok(result) = auth.fetched.1.try_recv() {
        auth.fetching = false;
        match result {
            Ok(jwks) => auth.keys.store(&jwks, crate::common::live_config::now()),
            Err(error) => warn!("Could not fetch the keys of {url}: {error}"),
        }
    }
    let now = crate::common::live_config::now();
    // A key a ticket names that the set lacks; the service may have added one since the last fetch.
    let missing = pending.iter().find_map(|ticket| match unchecked_kid(&ticket.0) {
        Some(kid) if auth.keys.keys().get(&kid).is_none() => Some(kid),
        _ => None,
    });
    if auth.fetching || !auth.keys.should_fetch(now, missing.as_deref()) {
        return;
    }
    auth.keys.attempted(now);
    auth.fetching = true;
    let sender = auth.fetched.0.clone();
    ehttp::fetch(ehttp::Request::get(url.jwks()).with_timeout(Some(Duration::from_secs(10))), move |result| {
        let result = result.and_then(|response| match response.status {
            200 => serde_json::from_slice::<Jwks>(&response.bytes).map_err(|error| error.to_string()),
            status => Err(format!("HTTP {status}")),
        });
        let _ = sender.send(result);
    });
}

/// The `kid` in a ticket's header, read without checking anything, to decide whether to fetch.
fn unchecked_kid(jwt: &str) -> Option<String> {
    use base64::Engine;
    #[derive(Deserialize)]
    struct Header {
        kid: String,
    }
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(jwt.split('.').next()?).ok()?;
    serde_json::from_slice::<Header>(&header).ok().map(|header| header.kid)
}

fn check_tickets(
    mut commands: Commands,
    auth: Option<Res<ServerAuth>>,
    key: Option<Res<ServerKey>>,
    pending: Query<(Entity, &PendingTicket), Without<Leaving>>,
    mut kicks: MessageWriter<Kick>,
) {
    let (Some(auth), Some(key)) = (auth, key) else { return };
    let Some(issuer) = auth.config.url() else { return };
    let audience = server_audience(&key.public());
    for (link, ticket) in &pending {
        match check_ticket(&ticket.0, auth.keys.keys(), issuer, &audience, crate::common::live_config::now()) {
            Ok(claims) => {
                info!("Admitting {} ({}) from {issuer}", claims.name, claims.sub);
                commands
                    .entity(link)
                    .remove::<PendingTicket>()
                    .insert((Verified { issuer: claims.iss, account: claims.sub, name: claims.name }, Cleared));
            }
            // Kept while a fetch may still bring the key; the clock kicks it otherwise.
            Err(TicketError::UnknownKey { .. }) => {}
            Err(error) => {
                info!("Refusing a client's ticket: {error}");
                commands.entity(link).remove::<PendingTicket>();
                kicks.write(Kick { link, reason: KickReason::AuthFailed });
            }
        }
    }
}

fn replicate_to_the_cleared(mut commands: Commands, cleared: Query<Entity, (With<ClientOf>, Added<Cleared>)>) {
    for link in &cleared {
        commands.entity(link).insert(ReplicationSender);
    }
}

fn admit(
    mut commands: Commands,
    authorized: Query<Entity, (With<ClientOf>, With<Cleared>, With<bevy_replicon::server::AuthorizedClient>, Without<Admitted>)>,
) {
    for link in &authorized {
        commands.entity(link).remove::<(JoinClock, Cleared)>().insert(Admitted);
    }
}

/// For settings stored before the link was verified; `take_client_settings` covers later ones.
fn keep_verified_names(mut links: Query<(&Verified, &mut ClientSettings), Or<(Changed<ClientSettings>, Added<Verified>)>>) {
    for (verified, mut settings) in &mut links {
        if settings.0.name != verified.name {
            settings.0.name = verified.name.clone();
        }
    }
}

fn kick_the_slow(time: Res<Time<Real>>, mut links: Query<(Entity, &mut JoinClock), Without<Leaving>>, mut kicks: MessageWriter<Kick>) {
    let frame = time.delta_secs().min(0.1);
    for (link, mut clock) in &mut links {
        clock.0 += frame;
        if clock.0 >= ADMIT_WITHIN_SECONDS {
            info!("Kicking a client that was not admitted within {ADMIT_WITHIN_SECONDS} s");
            clock.0 = f32::NEG_INFINITY;
            kicks.write(Kick { link, reason: KickReason::AuthFailed });
        }
    }
}

/// The client's half, for the server its link is joining.
#[derive(Resource, Default)]
pub struct ClientJoin {
    nonce: Option<[u8; 32]>,
    pub phase: JoinPhase,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum JoinPhase {
    #[default]
    Connecting,
    /// The hello is sent; waiting for the server's.
    Hello,
    /// Fetching a ticket from this service.
    Ticket(AuthUrl),
    /// The server has what it needs to admit us.
    Sent,
}

/// The server's service has no account here: the client has left, and asks to add one.
#[derive(Message, Clone, Debug)]
pub struct NeedsAccount {
    pub url: AuthUrl,
    /// What joins the same server again, or hosts it again from the host's window.
    pub again: Option<crate::common::net::NetRequest>,
}

fn again(role: &crate::common::net::NetRole) -> Option<crate::common::net::NetRequest> {
    use crate::common::net::{NetRequest, NetRole};
    match role {
        NetRole::Client { host, port } => Some(NetRequest::Join { host: host.clone(), port: *port }),
        #[cfg(not(target_arch = "wasm32"))]
        NetRole::Host { port } => Some(NetRequest::Host { port: *port }),
        _ => None,
    }
}

/// Each server's auth service, by `host:port` as joined, from the server browser or the server's
/// hello; `None` is inactive.
#[derive(Resource, Default)]
pub struct KnownAuth(HashMap<String, Option<AuthUrl>>);

impl KnownAuth {
    pub fn remember(&mut self, host: &str, port: u16, auth: Option<AuthUrl>) {
        self.0.insert(format!("{host}:{port}"), auth);
    }
}

/// What a client's netcode id hashes for a server: its account id where the server's service is
/// known and it has an account there, else its name.
#[derive(SystemParam)]
pub struct NetcodeKey<'w> {
    known: Option<Res<'w, KnownAuth>>,
    accounts: Option<Res<'w, super::accounts::Accounts>>,
    player: Option<Res<'w, crate::common::player_settings::PlayerSettings>>,
}

impl NetcodeKey<'_> {
    pub fn for_server(&self, host: &str, port: u16) -> String {
        let service = self.known.as_deref().and_then(|known| known.0.get(&format!("{host}:{port}"))).cloned().flatten();
        match service.and_then(|url| self.accounts.as_deref()?.at(&url).map(|account| account.id.clone())) {
            Some(id) => id,
            None => self.player.as_deref().map(|player| player.name.clone()).unwrap_or_default(),
        }
    }
}

/// A ticket fetched for the server being joined, from [`super::calls::AuthCalls::ticket`].
#[derive(Message, Clone, Debug)]
pub struct TicketFetched {
    pub url: AuthUrl,
    pub result: Result<String, super::calls::CallError>,
}

fn say_hello(mut join: ResMut<ClientJoin>, mut links: Query<(Ref<Connected>, &mut MessageSender<AuthHello>), (With<lightyear::prelude::client::Client>, With<NetLink>)>) {
    let Ok((connected, mut sender)) = links.single_mut() else {
        if join.phase != JoinPhase::Connecting {
            *join = ClientJoin::default();
        }
        return;
    };
    if connected.is_added() || join.nonce.is_none() {
        let nonce = rand::random();
        join.nonce = Some(nonce);
        join.phase = JoinPhase::Hello;
        sender.send::<ControlChannel>(AuthHello { nonce });
    }
}

#[allow(clippy::too_many_arguments)]
fn hear_hello(
    mut join: ResMut<ClientJoin>,
    mut links: Query<&mut MessageReceiver<ServerHello>, (With<lightyear::prelude::client::Client>, With<NetLink>)>,
    accounts: Option<Res<super::accounts::Accounts>>,
    calls: Option<Res<super::calls::AuthCalls>>,
    role: Res<crate::common::net::NetRole>,
    mut known: ResMut<KnownAuth>,
    mut requests: MessageWriter<crate::common::net::NetRequest>,
    mut needs: MessageWriter<NeedsAccount>,
    mut lost: MessageWriter<crate::common::net_transport::LinkLost>,
) {
    let Ok(mut hellos) = links.single_mut() else { return };
    let Some(hello) = hellos.receive().last() else { return };
    let Some(nonce) = join.nonce.filter(|_| join.phase == JoinPhase::Hello) else { return };
    let leave = |requests: &mut MessageWriter<crate::common::net::NetRequest>, lost: &mut MessageWriter<crate::common::net_transport::LinkLost>, message: String| {
        lost.write(crate::common::net_transport::LinkLost { loss: crate::common::net_transport::LinkLoss::FailedToConnect, message });
        requests.write(crate::common::net::NetRequest::GoSolo);
    };
    if !holds_key(&nonce, &hello.key, &hello.signature) {
        warn!("The server's hello was not signed by the key it named; leaving");
        return leave(&mut requests, &mut lost, crate::get!("net.lost.bad_server_key"));
    }
    let remember = |known: &mut KnownAuth, url: Option<AuthUrl>| {
        if let crate::common::net::NetRole::Client { host, port } = &*role {
            known.remember(host, *port, url);
        }
    };
    let Some(auth) = hello.auth else {
        remember(&mut known, None);
        join.phase = JoinPhase::Sent;
        return;
    };
    let Ok(url) = AuthUrl::parse(&auth) else {
        warn!("The server named an auth service that is not a service's URL: {auth:?}");
        return leave(&mut requests, &mut lost, crate::get!("net.lost.bad_server_key"));
    };
    remember(&mut known, Some(url.clone()));
    #[cfg(target_arch = "wasm32")]
    if url.as_str().trim_end_matches('/') == "https://accounts.dev.grackle.pikaia.space"
        && let Some(calls) = calls.as_deref()
    {
        calls.website_ticket(url.clone(), &server_audience(&hello.key));
        join.phase = JoinPhase::Ticket(url);
        return;
    }
    match (accounts.as_deref().and_then(|accounts| accounts.at(&url)), calls) {
        (Some(account), Some(calls)) if !calls.is_offline() => {
            info!("Fetching a join ticket from {url}");
            calls.ticket(account, &server_audience(&hello.key));
            join.phase = JoinPhase::Ticket(url);
        }
        _ => {
            info!("The server signs in at {url}, where there is no account here");
            join.phase = JoinPhase::Connecting;
            needs.write(NeedsAccount { url, again: again(&role) });
            requests.write(crate::common::net::NetRequest::GoSolo);
        }
    }
}

fn send_tickets(
    mut join: ResMut<ClientJoin>,
    mut fetched: MessageReader<TicketFetched>,
    mut links: Query<&mut MessageSender<Ticket>, (With<lightyear::prelude::client::Client>, With<NetLink>)>,
    role: Res<crate::common::net::NetRole>,
    mut requests: MessageWriter<crate::common::net::NetRequest>,
    mut needs: MessageWriter<NeedsAccount>,
    mut lost: MessageWriter<crate::common::net_transport::LinkLost>,
) {
    for TicketFetched { url, result } in fetched.read() {
        if join.phase != JoinPhase::Ticket(url.clone()) {
            continue;
        }
        match result {
            Ok(jwt) => {
                if let Ok(mut sender) = links.single_mut() {
                    sender.send::<ControlChannel>(Ticket { jwt: jwt.clone() });
                    join.phase = JoinPhase::Sent;
                }
            }
            // The session was revoked or the account deleted: sign in there again.
            Err(super::calls::CallError::Refused) => {
                join.phase = JoinPhase::Connecting;
                needs.write(NeedsAccount { url: url.clone(), again: again(&role) });
                requests.write(crate::common::net::NetRequest::GoSolo);
            }
            Err(error) => {
                warn!("Could not fetch a join ticket from {url}: {error:?}");
                join.phase = JoinPhase::Connecting;
                lost.write(crate::common::net_transport::LinkLost {
                    loss: crate::common::net_transport::LinkLoss::FailedToConnect,
                    message: crate::get!("net.lost.no_ticket", "url", url.to_string()),
                });
                requests.write(crate::common::net::NetRequest::GoSolo);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if a client's netcode id is not keyed by its account at a server whose service it
    /// knows, or by its name at any other.
    #[test]
    fn the_netcode_key_is_the_account_where_the_service_is_known() {
        use bevy::ecs::system::RunSystemOnce;
        let url = AuthUrl::parse("https://accounts.example").unwrap();
        let mut accounts = super::super::accounts::Accounts::default();
        accounts.put(super::super::accounts::Account { url: url.clone(), token: "t".into(), id: "id-ada".into(), name: "Ada".into() });
        let mut known = KnownAuth::default();
        known.remember("10.0.0.2", 27100, Some(url));
        known.remember("10.0.0.3", 27100, None);
        let mut world = World::new();
        world.insert_resource(accounts);
        world.insert_resource(known);
        world.insert_resource(crate::common::player_settings::PlayerSettings { name: "Bob".into(), ..default() });
        let keys = world
            .run_system_once(|key: NetcodeKey| [key.for_server("10.0.0.2", 27100), key.for_server("10.0.0.3", 27100), key.for_server("10.0.0.4", 27100)])
            .unwrap();
        assert_eq!(keys, ["id-ada", "Bob", "Bob"]);
    }

    #[test]
    fn a_tickets_key_id_is_read_without_checking() {
        use base64::Engine;
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"k1"}"#);
        assert_eq!(unchecked_kid(&format!("{header}.e30.sig")).as_deref(), Some("k1"));
        assert_eq!(unchecked_kid("not a ticket"), None);
    }
}
