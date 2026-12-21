//! Standing an actual socket up behind [`NetRole`].
//!
//! Bevy plugins can only be added before `run()`, so both plugin groups are
//! always present, even in a solo game; what comes and goes is one
//! [`NetLink`] entity. `Solo` holds none: nothing bound, nothing polled.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use bevy::prelude::*;
use lightyear::prelude::client::{Client, NetcodeClient, NetcodeConfig as ClientNetcodeConfig};
use lightyear::prediction::prelude::{CorrectionEase, CorrectionPolicy, PredictionManager};
use lightyear::prelude::server::{ClientOf, Started, Stop};
#[cfg(not(target_arch = "wasm32"))]
use lightyear::prelude::server::{NetcodeConfig as ServerNetcodeConfig, NetcodeServer, ServerUdpIo, Start};
use lightyear::prelude::*;

use crate::common::channels::ControlChannel;
use crate::common::match_state::ServerClosing;
use crate::common::net::{NetRequest, NetRole};
use crate::constants::{one_tick, DEV_PRIVATE_KEY, NETCODE_PROTOCOL_ID, TICK_HZ};

/// The link entity: our listen server or our client. A marker, so teardown
/// cannot take a link entity somebody else spawned.
#[derive(Component)]
pub struct NetLink;

/// On a listen server whose UDP port would not bind, with the operating system's reason.
#[derive(Resource, Debug, Clone)]
pub struct ListenFailed(pub String);

/// Sends to admitted clients ([`crate::common::auth::join`]). A link that has not finished the
/// handshake has no channels, and a message to it logs an error every frame.
pub type ToClients<'w, 's> = ServerMultiMessageSender<'w, 's, (With<ClientOf>, With<crate::common::auth::join::Admitted>)>;

/// Sends to every client that has finished the handshake, admitted or not: for the server's hello
/// and a kick, which an unadmitted link must hear.
pub type ToEveryLink<'w, 's> = ServerMultiMessageSender<'w, 's, With<ClientOf>>;

/// What the link is doing, as against what [`NetRole`] asked for: a role
/// changes instantly, a connection takes time and may fail.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Default)]
pub enum NetStatus {
    #[default]
    Offline,
    /// Bound and listening, with this many clients attached.
    Hosting { clients: usize },
    /// Handshaking with a server that has not answered yet.
    Connecting,
    Connected,
    /// Carries whatever the connection layer said.
    Failed(String),
}

impl NetStatus {
    /// Localized display text; not for parsing or comparing.
    pub fn describe(&self) -> String {
        match self {
            NetStatus::Offline => crate::get!("net.status.offline"),
            NetStatus::Hosting { clients } => {
                crate::get!("net.status.hosting", "clients", clients)
            }
            NetStatus::Connecting => crate::get!("net.status.connecting"),
            NetStatus::Connected => crate::get!("net.status.connected"),
            NetStatus::Failed(reason) => crate::get!("net.status.failed", "reason", reason),
        }
    }
}

/// Whether a lost client link had ever been connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkLoss {
    FailedToConnect,
    Disconnected,
    /// The server this window started could not listen on its port.
    CouldNotHost,
}

/// A client link that failed, with what to tell the player. Written once per link, when it fails;
/// a disconnect the player asked for is not one.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct LinkLost {
    pub loss: LinkLoss,
    pub message: String,
}

/// On a client link once it has been connected, so its failure reads as a disconnect.
#[derive(Component)]
struct WasConnected;

/// Netcode's states arrive as the name of a `ClientState` in a `TransportError`. Lightyear's own
/// wording is only logged; the server's or the operating system's text is passed through as data.
pub fn explain(reason: &DisconnectedReason) -> String {
    use crate::get;
    match reason {
        DisconnectedReason::TransportError(state) => match state.as_str() {
            "ConnectionRequestTimedOut" | "ChallengeResponseTimedOut" => get!("net.lost.no_answer"),
            "ConnectionTimedOut" => get!("net.lost.stopped_answering"),
            "ConnectionDenied" => get!("net.lost.denied"),
            "ConnectTokenExpired" => get!("net.lost.token_expired"),
            _ => get!("net.lost.ended"),
        },
        DisconnectedReason::ByPeer(None) | DisconnectedReason::LinkFailed(UnlinkReason::ServerStopped) => {
            get!("net.lost.closed")
        }
        DisconnectedReason::ByPeer(Some(why)) | DisconnectedReason::LinkFailed(UnlinkReason::ByPeer(why)) => {
            get!("net.lost.closed_because", "reason", why)
        }
        DisconnectedReason::LinkFailed(UnlinkReason::TransportError(why)) => get!("net.lost.network", "reason", why),
        DisconnectedReason::LinkFailed(UnlinkReason::Initial | UnlinkReason::UserRequested(_))
        | DisconnectedReason::UserRequested(_)
        | DisconnectedReason::Unknown => get!("net.lost.ended"),
    }
}

/// How fast a rollback's correction leaves the drawn body (`game::correction`): half of what is
/// left every 200 ms, Lightyear's default, stated here so tuning it is one place.
fn correction_policy() -> CorrectionPolicy {
    CorrectionPolicy::with_ease(CorrectionEase::Exponential { decay_ratio: 0.5, decay_period_secs: 0.2 }, 0.5)
}

/// Adds Lightyear and keeps its link entity in step with [`NetRole`].
pub struct NetTransportPlugin;

impl Plugin for NetTransportPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(target_arch = "wasm32")]
        app.add_systems(PreUpdate, super::browser_socket::pump);
        let tick_duration = one_tick();

        app
            // Tied to Lightyear's tick so the two clocks cannot drift apart.
            .insert_resource(Time::<Fixed>::from_hz(TICK_HZ))
            .add_plugins(client::ClientPlugins { tick_duration });
        // A browser never hosts.
        #[cfg(not(target_arch = "wasm32"))]
        app.add_plugins(server::ServerPlugins { tick_duration })
            .add_systems(Update, replicate_what_is_networked.run_if(crate::common::net::is_hosting));
        app
            // After both plugin groups and before any link entity: the
            // registries are hashed into the handshake.
            .add_plugins(crate::common::protocol::ProtocolPlugin)
            // After the protocol, since it registers a channel and a message.
            .add_plugins(crate::common::match_state::MatchStatePlugin)
            .add_plugins(crate::common::match_phase::MatchPhaseSyncPlugin)
            .add_plugins(crate::common::player_settings::PlayerSettingsSyncPlugin)
            .add_plugins(crate::game::team_choice::TeamChoiceSyncPlugin)
            .add_plugins(crate::game::class_choice::ClassChoiceSyncPlugin)
            .add_plugins(crate::game::loadout_choice::LoadoutChoiceSyncPlugin)
            .add_plugins(crate::game::picking::PickingSyncPlugin)
            .add_plugins(crate::common::map_sync::MapSyncPlugin)
            // The server's files: weapons, models, tables, clips, materials and a round's map.
            .add_plugins(crate::common::resource::sync::ResourceSyncPlugin)
            .add_plugins(crate::common::joining::JoiningPlugin)
            .add_plugins(crate::common::net_events::NetEventsPlugin)
            .add_plugins(crate::game::spray::SpraySyncPlugin)
            .add_plugins(crate::common::postcard_sync::PostcardSyncPlugin)
            .add_plugins(crate::game::soundtrack::SoundtrackSyncPlugin)
            .add_plugins(crate::game::chat::ChatSyncPlugin)
            .add_plugins(crate::common::kick::KickPlugin)
            .add_plugins(crate::common::auth::join::JoinPlugin)
            .add_plugins(crate::game::console::ConsoleSyncPlugin)
            .add_plugins(crate::common::host_commands::HostCommandsPlugin)
            .add_plugins(crate::common::net_stats::NetStatsPlugin)
            // Prediction is gated on this resource existing, so it stays: a
            // host now may be a client after the next menu click.
            // 32 ticks, as far as a shot is rewound: Lightyear's 20 is passed at about 130 ms each
            // way, and a rollback past the limit is skipped, leaving the prediction uncorrected.
            .insert_resource(PredictionManager {
                correction_policy: correction_policy(),
                rollback_policy: lightyear::prediction::prelude::RollbackPolicy { max_rollback_ticks: crate::game::remote_time::REWIND_TICKS as u16, ..default() },
                ..default()
            })
            .init_resource::<NetStatus>()
            .add_message::<LinkLost>()
            .init_resource::<OpenPending>()
            .add_observer(dress_new_client)
            .add_systems(Last, close_the_server_before_quitting.after(bevy::window::ExitSystems))
            .add_systems(
                Update,
                (
                    #[cfg(not(target_arch = "wasm32"))]
                    close_the_hosted_server.run_if(resource_changed::<NetRole>),
                    close_the_old_link.run_if(resource_changed::<NetRole>),
                    finish_closing,
                    #[cfg(not(target_arch = "wasm32"))]
                    (finish_closing_the_hosted_server, notice_the_server_thread_ending),
                    drop_links_that_never_connect,
                    open_link_for_role.run_if(|pending: Res<OpenPending>| pending.0),
                    leave_the_servers_world.run_if(resource_changed::<NetRole>),
                    #[cfg(not(target_arch = "wasm32"))]
                    hand_the_match_to_our_server.run_if(resource_changed::<NetRole>),
                    hear_the_server_close,
                    crate::common::kick::hear_a_kick,
                    report_status,
                    drop_a_failed_link,
                )
                    .chain()
                    // In the frame the role changes, so the new link resets the status before
                    // `drop_a_failed_link` can read the last attempt's failure.
                    .after(crate::common::net::apply_net_requests),
            );
    }
}

/// Keyed on lacking `Replicate` rather than on `Added`, so whatever stood before somebody picked
/// Host is sent too.
#[cfg(not(target_arch = "wasm32"))]
fn replicate_what_is_networked(
    mut commands: Commands,
    unsent: Query<Entity, (With<crate::common::net::Networked>, Without<Replicate>)>,
) {
    for entity in &unsent {
        commands.entity(entity).insert(Replicate::to_clients(NetworkTarget::All));
    }
}

/// How long a server with clients stays up after it is closed, so its `ServerClosing` and netcode's
/// disconnect packets reach them before the socket goes.
pub const CLOSING_SECONDS: f32 = 0.3;

/// When netcode is stopped, after `ServerClosing` is sent: a client disconnected by netcode drops
/// a message still on its way.
const STOP_AFTER_SECONDS: f32 = 0.1;

/// A server being closed: no longer a [`NetLink`], stopped and then despawned as the time runs.
#[derive(Component)]
pub(crate) struct Closing {
    since: Timer,
    stopped: bool,
}

/// The host's window's link while its server closes: the server is told to close, tells its
/// clients and exits, and the link goes once the thread has ended or after
/// [`HOSTED_CLOSING_SECONDS`], when dropping the thread stops it.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Component)]
pub(crate) struct ClosingHostedServer {
    since: Timer,
}

/// Longer than the server's own [`CLOSING_SECONDS`], so it has time to tell its clients.
#[cfg(not(target_arch = "wasm32"))]
const HOSTED_CLOSING_SECONDS: f32 = 1.0;

#[cfg(not(target_arch = "wasm32"))]
fn close_the_hosted_server(
    mut commands: Commands,
    mut hosting: Query<(Entity, &crate::server::ServerThread, &mut MessageSender<crate::common::host_commands::HostCommand>), With<NetLink>>,
) {
    for (link, thread, mut sender) in &mut hosting {
        if thread.running() {
            info!("Closing the server this window hosts");
            crate::common::host_commands::ask_to_close(&mut sender);
        }
        commands
            .entity(link)
            .remove::<NetLink>()
            .insert(ClosingHostedServer { since: Timer::from_seconds(HOSTED_CLOSING_SECONDS, TimerMode::Once) });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn finish_closing_the_hosted_server(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut closing: Query<(Entity, &mut ClosingHostedServer, &crate::server::ServerThread)>,
) {
    for (link, mut closing, thread) in &mut closing {
        closing.since.tick(time.delta());
        if !thread.running() || closing.since.is_finished() {
            if thread.running() {
                warn!("The server thread did not end in {HOSTED_CLOSING_SECONDS} s; stopping it");
            }
            commands.entity(link).despawn();
        }
    }
}

/// The hosted server's thread ended without being asked to: a panic, or its own `--rounds`.
#[cfg(not(target_arch = "wasm32"))]
fn notice_the_server_thread_ending(
    hosting: Query<&crate::server::ServerThread, With<NetLink>>,
    mut status: ResMut<NetStatus>,
    mut lost: MessageWriter<LinkLost>,
) {
    for thread in &hosting {
        if thread.running() || matches!(*status, NetStatus::Failed(_)) {
            continue;
        }
        warn!("The server thread ended");
        let message = crate::get!("net.lost.server_stopped");
        *status = NetStatus::Failed(message.clone());
        lost.write(LinkLost { loss: LinkLoss::Disconnected, message });
    }
}

/// The role's link is still to be opened, once no server is closing: two `Listen`s on one port
/// would not both bind.
#[derive(Resource, Default)]
struct OpenPending(bool);

/// Always despawns, even between two `Listen` ports, since rebinding in place is a half-applied
/// state. A server with clients is closed over [`CLOSING_SECONDS`] instead, so they see "Server
/// Closed" rather than a timeout.
fn close_the_old_link(
    mut commands: Commands,
    role: Res<NetRole>,
    existing: Query<(Entity, Option<&Endpoint>), With<NetLink>>,
    links_of: Query<&LinkOf, With<ClientOf>>,
    mut status: ResMut<NetStatus>,
    // Links still joining are told too.
    mut sender: ToEveryLink,
    mut pending: ResMut<OpenPending>,
) {
    for (link, server) in &existing {
        let has_clients = links_of.iter().any(|of| of.endpoint == link);
        match server {
            Some(server) if has_clients => {
                info!("Closing the server; telling its clients");
                if let Err(e) = sender.send::<_, ControlChannel>(&ServerClosing, server, &NetworkTarget::All) {
                    warn!("Could not tell the clients the server is closing: {e}");
                }
                commands
                    .entity(link)
                    .remove::<NetLink>()
                    .insert(Closing { since: Timer::from_seconds(CLOSING_SECONDS, TimerMode::Once), stopped: false });
            }
            _ => commands.entity(link).despawn(),
        }
    }
    // Going solo because the link failed keeps saying why.
    if !(*role == NetRole::Solo && matches!(*status, NetStatus::Failed(_))) {
        *status = NetStatus::Offline;
    }
    pending.0 = true;
}

fn finish_closing(mut commands: Commands, time: Res<Time<Real>>, mut closing: Query<(Entity, &mut Closing)>) {
    for (server, mut closing) in &mut closing {
        closing.since.tick(time.delta());
        if !closing.stopped && closing.since.elapsed_secs() >= STOP_AFTER_SECONDS {
            closing.stopped = true;
            commands.trigger(Stop { entity: server });
        }
        if closing.since.is_finished() {
            commands.entity(server).despawn();
        }
    }
}

/// Quitting while clients are connected closes the server first: the exit is held, the role goes
/// solo, and the exit is let through once the server is gone. Runs after the window's own exit
/// systems, which write a new exit every frame once the window is closed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn close_the_server_before_quitting(
    mut exits: ResMut<Messages<AppExit>>,
    servers: Query<Entity, (With<NetLink>, With<Started>)>,
    closing: Query<(), With<Closing>>,
    links_of: Query<&LinkOf, With<ClientOf>>,
    role: Option<Res<NetRole>>,
    #[cfg(not(target_arch = "wasm32"))] closing_hosted: Query<(), With<ClosingHostedServer>>,
    mut requests: MessageWriter<NetRequest>,
    mut held: Local<Option<AppExit>>,
) {
    // A hosted server is closed whether or not it has clients, since its thread must end.
    let hosts = role.as_deref().is_some_and(|role| role.hosting_port().is_some() && !role.serves());
    let has_clients = hosts || servers.iter().any(|server| links_of.iter().any(|of| of.endpoint == server));
    #[cfg(not(target_arch = "wasm32"))]
    let closing_hosted = !closing_hosted.is_empty();
    #[cfg(target_arch = "wasm32")]
    let closing_hosted = false;
    let closing = !closing.is_empty() || closing_hosted;
    if held.is_none() && (exits.is_empty() || (!has_clients && !closing)) {
        return;
    }
    // Every exit asked for meanwhile is kept, an error over a success, so none is lost.
    for exit in exits.drain() {
        if held.as_ref().is_none_or(|held| !held.is_error()) {
            *held = Some(exit);
        }
    }
    if has_clients || closing {
        if has_clients {
            info!("Closing the server before quitting");
            requests.write(NetRequest::GoSolo);
        }
        return;
    }
    if let Some(exit) = held.take() {
        exits.write(exit);
    }
}

/// The server said it is closing: report it now rather than wait for the link to time out.
fn hear_the_server_close(
    // A hosted server closing because its window asked is not news to that window.
    mut receivers: Query<&mut MessageReceiver<ServerClosing>, With<NetLink>>,
    mut status: ResMut<NetStatus>,
    mut lost: MessageWriter<LinkLost>,
) {
    for mut receiver in &mut receivers {
        if receiver.receive().count() == 0 || matches!(*status, NetStatus::Failed(_)) {
            continue;
        }
        info!("The server is closing");
        let message = crate::get!("net.lost.closed");
        *status = NetStatus::Failed(message.clone());
        lost.write(LinkLost { loss: LinkLoss::Disconnected, message });
    }
}

fn open_link_for_role(
    #[cfg(target_arch = "wasm32")] warm_up: Query<(), With<crate::game::warm_up::WarmUp>>,
    mut commands: Commands,
    role: Res<NetRole>,
    closing: Query<(), With<Closing>>,
    mut pending: ResMut<OpenPending>,
    mut status: ResMut<NetStatus>,
    round: Option<Res<crate::common::round_settings::RoundSettings>>,
    #[cfg(not(target_arch = "wasm32"))] hosting: (
        Option<Res<crate::server::HostRecipe>>,
        crate::server::GatherSetup,
        Query<(), With<ClosingHostedServer>>,
        Option<Res<crate::server::HostIo>>,
    ),
    nobody_here: Option<Res<crate::game::respawn::NobodyHere>>,
    (netcode_key, live, auth): (crate::common::auth::join::NetcodeKey, Option<Res<crate::common::live_config::LiveConfig>>, Option<Res<crate::common::auth::join::ServerAuth>>),
    mut lost: MessageWriter<LinkLost>,
) {
    if !closing.is_empty() {
        return;
    }
    // A browser compiles the warm-up pipelines on the same thread that pumps the socket.
    // Start the handshake after those frames, while the server's join deadline is still free.
    #[cfg(target_arch = "wasm32")]
    if !warm_up.is_empty() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let (recipe, gather, closing_hosted, host_link) = hosting;
    #[cfg(not(target_arch = "wasm32"))]
    if !closing_hosted.is_empty() {
        return;
    }
    pending.0 = false;
    let mut fail = |status: &mut NetStatus, message: String| {
        *status = NetStatus::Failed(message.clone());
        lost.write(LinkLost { loss: LinkLoss::FailedToConnect, message });
    };

    match &*role {
        NetRole::Solo => {}
        #[cfg(not(target_arch = "wasm32"))]
        NetRole::Listen { port } => {
            // `UNSPECIFIED` so the LAN can reach it.
            let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), *port);
            let hosted = host_link.is_some();
            let settings = round.as_deref().copied().unwrap_or_default();
            // A dedicated server has no host holding a slot, so every slot is a remote client's.
            let max_clients = match nobody_here.is_some() && !hosted {
                true => settings.slots as usize,
                false => settings.netcode_clients(hosted),
            };
            let server = commands
                .spawn((
                    NetLink,
                    Name::from("Listen server"),
                    NetcodeServer::new(ServerNetcodeConfig {
                        protocol_id: NETCODE_PROTOCOL_ID,
                        private_key: DEV_PRIVATE_KEY,
                        max_clients,
                        // `LocalAddr` is `0.0.0.0`, which the check matches only against a loopback
                        // token, so it would ignore a client that joined by the LAN address. With
                        // `DEV_PRIVATE_KEY` in the binary the check proves nothing.
                        server_addr_check: false,
                        // An `Arc` because Lightyear's hook takes one.
                        connection_request_handler: live.as_deref().map(|live| {
                            let issuer = auth.as_deref().and_then(|auth| auth.config.url()).map(ToString::to_string);
                            std::sync::Arc::new(crate::common::live_config::BanGate::new(live.clone(), issuer))
                                as std::sync::Arc<dyn lightyear::connection::shared::ConnectionRequestHandler>
                        }),
                        ..default()
                    }),
                ))
                .id();
            // Bound once here for the reason: Lightyear's own bind reports a failure only to the
            // error handler. A server whose port will not bind still serves its host's link.
            match std::net::UdpSocket::bind(address) {
                Ok(probe) => {
                    drop(probe);
                    commands.entity(server).insert((ServerUdpIo::default(), LocalAddr(address)));
                    commands.remove_resource::<ListenFailed>();
                    info!("Listening on {address}");
                }
                Err(error) => {
                    warn!("Cannot listen on {address}: {error}");
                    commands.insert_resource(ListenFailed(error.to_string()));
                }
            }
            commands.trigger(Start { entity: server });
        }
        #[cfg(not(target_arch = "wasm32"))]
        NetRole::Host { port } => {
            let Some(recipe) = recipe.as_deref().copied() else {
                error!("Hosting with no server recipe");
                fail(&mut status, crate::get!("net.lost.ended"));
                return;
            };
            let setup = match gather.setup(*port) {
                Ok(setup) => setup,
                Err(error) => {
                    error!("Cannot hand our map to a server: {error}");
                    fail(&mut status, crate::get!("net.lost.ended"));
                    return;
                }
            };
            let (thread, io) = crate::server::start(move |io| (recipe.0)(setup, io));
            let netcode = match NetcodeClient::new(
                Authentication::Manual {
                    // Never checked (`server_addr_check: false`), and nothing is sent to it.
                    server_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), *port),
                    client_id: rand::random::<u64>(),
                    private_key: DEV_PRIVATE_KEY,
                    protocol_id: NETCODE_PROTOCOL_ID,
                },
                // No timeout, carried in the token to both ends: a window frame or server warm-up
                // past netcode's 3 s would drop this in-process link. A dead thread is noticed by
                // `notice_the_server_thread_ending`.
                ClientNetcodeConfig { client_timeout_secs: -1, ..default() },
            ) {
                Ok(netcode) => netcode,
                Err(error) => {
                    error!("Cannot build a connect token: {error}");
                    fail(&mut status, crate::get!("net.lost.no_token"));
                    return;
                }
            };
            let client = commands
                .spawn((
                    NetLink,
                    Name::from("Host's client"),
                    netcode,
                    Client,
                    crate::common::channels::transport(),
                    ReplicationReceiver,
                    PingManager::default(),
                    io,
                    thread,
                ))
                .id();
            commands.trigger(Connect { entity: client });
            *status = NetStatus::Connecting;
            info!("Hosting on port {port} from a thread of our own");
        }
        NetRole::Client { host, port } => {
            let relay = host.strip_prefix(super::directory::PREFIX).filter(|id| super::directory::valid_id(id));
            #[cfg(target_arch = "wasm32")]
            if relay.is_none() {
                fail(&mut status, "Select a listed game or use an invite link.".into());
                return;
            }
            let peer = if relay.is_some() {Ok(SocketAddr::from(([127,0,0,1],*port)))} else {resolve(host, *port)};
            let address = match peer {
                Ok(address) => address,
                Err(message) => {
                    warn!("Cannot connect to {host}:{port}: {message}");
                    fail(&mut status, crate::get!("net.lost.unresolved", "host", host, "reason", message));
                    return;
                }
            };
            // Carries the hash of the name or account id, so a server can refuse a banned user
            // before it connects.
            let client_id = crate::common::live_config::client_id_for(&netcode_key.for_server(host, *port));
            let netcode = match NetcodeClient::new(
                Authentication::Manual {
                    server_addr: address,
                    client_id,
                    private_key: DEV_PRIVATE_KEY,
                    protocol_id: NETCODE_PROTOCOL_ID,
                },
                ClientNetcodeConfig {
                    // A browser can spend several seconds compiling its first WebGPU pipelines.
                    #[cfg(target_arch = "wasm32")]
                    client_timeout_secs: 40,
                    ..default()
                },
            ) {
                Ok(netcode) => netcode,
                Err(error) => {
                    error!("Cannot build a connect token: {error}");
                    fail(&mut status, crate::get!("net.lost.no_token"));
                    return;
                }
            };

            let client = commands
                .spawn((
                    NetLink,
                    Name::from("Client"),
                    netcode,
                    // Without `ReplicationReceiver` replication metadata
                    // arrives with nothing to interpret it.
                    Client,
                    // Before `MessageManager` requires a default one, which has no limiter.
                    crate::common::channels::transport(),
                    ReplicationReceiver,
                    PingManager::default(),

                    // Port 0: any free local port, in the peer's family, or
                    // nothing an IPv6 server sends can reach it.
                    LocalAddr(SocketAddr::new(unspecified_like(address), 0)),
                    PeerAddr(address),
                ))
                .id();
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(id) = relay {
                commands.entity(client).insert(super::relay_native::join(id));
            } else { commands.entity(client).insert(UdpIo::default()); }
            #[cfg(target_arch = "wasm32")]
            match super::browser_socket::connect(client, relay.unwrap()) {
                Ok(io) => { commands.entity(client).insert(io); }
                Err(reason) => {
                    commands.entity(client).despawn();
                    fail(&mut status, reason);
                    return;
                }
            }
            commands.trigger(Connect { entity: client });
            *status = NetStatus::Connecting;
            info!("Connecting to {address} as {client_id}");
        }
    }
}

fn unspecified_like(peer: SocketAddr) -> IpAddr {
    match peer {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    }
}

/// Once we stop being a client nothing will update or despawn what the server
/// sent, so it goes, and a round we were only watching ends, back in the mode we
/// joined from: as the authority now, we would otherwise be playing on a world
/// nobody set up.
fn leave_the_servers_world(
    mut commands: Commands,
    role: Res<NetRole>,
    mut was_client: Local<bool>,
    replicated: Query<Entity, With<Replicated>>,
    mode: Option<Res<State<crate::common::app_mode::AppMode>>>,
    next: Option<ResMut<NextState<crate::common::app_mode::AppMode>>>,
    joined: Option<Res<crate::common::app_mode::JoinedFrom>>,
) {
    let client = role.takes_the_servers_world();
    if !std::mem::replace(&mut *was_client, client) || client {
        return;
    }
    for entity in &replicated {
        commands.entity(entity).despawn();
    }
    if mode.is_some_and(|mode| *mode.get() == crate::common::app_mode::AppMode::Play)
        && let Some(mut next) = next
    {
        next.set(joined.as_deref().copied().unwrap_or_default().after_leaving());
    }
}

/// The window starting to host stops being the authority: what it simulated goes, and its server
/// stands its own up, which reaches the window by replication. A round in progress ends, as
/// leaving a server's does, and the server says when the next starts.
#[cfg(not(target_arch = "wasm32"))]
fn hand_the_match_to_our_server(
    mut commands: Commands,
    role: Res<NetRole>,
    ours: Query<
        Entity,
        (
            Or<(With<crate::common::net::Networked>, With<crate::game::bot::BotSeat>, With<crate::game::path_walker::PathWalkerSeat>, With<crate::game::creep::CreepSeat>)>,
            Without<Replicated>,
        ),
    >,
    mode: Option<Res<State<crate::common::app_mode::AppMode>>>,
    next: Option<ResMut<NextState<crate::common::app_mode::AppMode>>>,
) {
    if !matches!(*role, NetRole::Host { .. }) {
        return;
    }
    for entity in &ours {
        commands.entity(entity).despawn();
    }
    commands.remove_resource::<crate::game::respawn::OurIdentity>();
    if mode.is_some_and(|mode| *mode.get() == crate::common::app_mode::AppMode::Play)
        && let Some(mut next) = next
    {
        next.set(crate::common::app_mode::AppMode::Editor);
    }
}

/// Every client gets its own `LinkOf` child, and replication is addressed through it. Its
/// `ReplicationSender` comes once it is admitted ([`crate::common::auth::join`]).
fn dress_new_client(add: On<Add<LinkOf>>, mut commands: Commands) {
    commands
        .entity(add.entity)
        .insert((
            // With the limiter on, so channel priorities take effect. Lightyear gives a transport
            // its channels when `ClientOf` arrives, later than this.
            crate::common::channels::transport(),
            // Prediction syncs timelines against round-trip time; without
            // this, pings are dropped with a warning.
            PingManager::default(),
            LinkAge::default(),
            Name::from("Client of"),
        ));
}

/// Before a link that has not connected is dropped. A client gives up well before this.
const UNCONNECTED_LINK_SECONDS: f32 = 10.0;

/// Seconds a link has waited to connect, each frame counting at most [`LONGEST_FRAME_SECONDS`].
#[derive(Component, Default)]
struct LinkAge(f32);

/// So a host frame stalled by a bake does not age a link through its handshake at once.
const LONGEST_FRAME_SECONDS: f32 = 0.1;

/// Lightyear makes a link for any address that sends a packet, including a client that has just
/// disconnected, and removes a link only when a connected client leaves. A link that never
/// connects would otherwise stay until the server closes and be counted as a client.
fn drop_links_that_never_connect(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut links: Query<(Entity, &mut LinkAge, Option<&PeerAddr>), (With<LinkOf>, Without<Connected>)>,
) {
    let frame = time.delta_secs().min(LONGEST_FRAME_SECONDS);
    for (link, mut age, address) in &mut links {
        age.0 += frame;
        if age.0 < UNCONNECTED_LINK_SECONDS {
            continue;
        }
        match address {
            Some(address) => info!("Dropping the link from {} that did not connect in {UNCONNECTED_LINK_SECONDS} s", address.0),
            None => info!("Dropping a link that did not connect in {UNCONNECTED_LINK_SECONDS} s"),
        }
        commands.entity(link).try_despawn();
    }
}

/// Reads the link's state into [`NetStatus`] for the UI. Decides nothing. The host's window reports
/// its server's status, from the thread.
#[allow(clippy::too_many_arguments)]
fn report_status(
    mut commands: Commands,
    mut status: ResMut<NetStatus>,
    role: Res<NetRole>,
    servers: Query<Entity, (With<NetLink>, With<Started>)>,
    clients: Query<
        (Entity, Option<&Connected>, Option<&Connecting>, Option<&Disconnected>, Has<WasConnected>),
        (With<NetLink>, With<lightyear::prelude::client::Client>),
    >,
    links_of: Query<&LinkOf, With<ClientOf>>,
    #[cfg(not(target_arch = "wasm32"))] mut threads: Query<&mut crate::server::ServerThread, With<NetLink>>,
    mut lost: MessageWriter<LinkLost>,
) {
    // A failure stays until the next role change, so it does not blink past
    // on its way back to `Offline`.
    if matches!(*status, NetStatus::Failed(_)) {
        return;
    }

    let next = if let Some(server) = servers.iter().next() {
        NetStatus::Hosting {
            clients: links_of.iter().filter(|link| link.endpoint == server).count(),
        }
    } else if let Some((link, connected, connecting, disconnected, was_connected)) = clients.iter().next() {
        match (connected, connecting, disconnected) {
            (Some(_), _, _) => {
                if !was_connected {
                    commands.entity(link).insert(WasConnected);
                }
                match *role {
                    #[cfg(not(target_arch = "wasm32"))]
                    NetRole::Host { port } => {
                        let hosted = threads.single_mut().map(|mut thread| thread.status().clone()).unwrap_or_default();
                        match hosted.socket {
                            crate::server::ServerSocket::Failed(reason) => {
                                let message = crate::get!("net.lost.cannot_listen", "port", port, "reason", reason);
                                lost.write(LinkLost { loss: LinkLoss::CouldNotHost, message: message.clone() });
                                NetStatus::Failed(message)
                            }
                            crate::server::ServerSocket::Binding => NetStatus::Connecting,
                            crate::server::ServerSocket::Listening => NetStatus::Hosting { clients: hosted.clients },
                        }
                    }
                    _ => NetStatus::Connected,
                }
            }
            (_, Some(_), _) => NetStatus::Connecting,
            // `Unknown` is also the state before any attempt; not a failure.
            (_, _, Some(disconnected)) => match &disconnected.reason {
                DisconnectedReason::Unknown => NetStatus::Connecting,
                reason => {
                    info!("Lost the link to the server: {reason}");
                    let message = explain(reason);
                    let loss = match was_connected {
                        true => LinkLoss::Disconnected,
                        false => LinkLoss::FailedToConnect,
                    };
                    lost.write(LinkLost { loss, message: message.clone() });
                    NetStatus::Failed(message)
                }
            },
            _ => NetStatus::Connecting,
        }
    } else {
        NetStatus::Offline
    };

    status.set_if_neq(next);
}

/// Going solo clears the spectating and Disconnect; [`NetStatus::Failed`]
/// still says why.
fn drop_a_failed_link(status: Res<NetStatus>, role: Res<NetRole>, mut requests: MessageWriter<NetRequest>) {
    if matches!(*status, NetStatus::Failed(_)) && role.is_online() {
        requests.write(NetRequest::GoSolo);
    }
}

/// Blocking DNS on the main thread: native only and once per menu click.
/// WebTransport resolves its own URLs, so the browser will not come here.
///
/// IPv4 first: a listen server binds IPv4 only, and macOS resolves
/// `localhost` to `::1` first, which times out against it. A host with only
/// an IPv6 address still connects to an IPv6 server.
fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    if let Ok(ip) = host.parse::<IpAddr>() { return Ok(SocketAddr::new(ip, port)); }
    use std::net::ToSocketAddrs;

    let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|error| error.to_string())?.collect();
    addresses
        .iter()
        .find(|address| address.is_ipv4())
        .or(addresses.first())
        .copied()
        .ok_or_else(|| format!("{host} resolved to no addresses"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::get;

    #[test]
    fn a_hostname_that_exists_resolves() {
        assert!(resolve("localhost", 27100).is_ok());
    }

    #[test]
    fn a_hostname_that_does_not_is_an_error_rather_than_a_panic() {
        assert!(resolve("this-host-does-not-exist.invalid", 27100).is_err());
    }

    #[test]
    fn a_failed_link_goes_solo_once() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<NetRequest>>();
        world.insert_resource(NetStatus::Failed("timed out".into()));
        world.insert_resource(NetRole::Client { host: "example".into(), port: 1 });
        world.run_system_once(drop_a_failed_link).unwrap();
        let sent = |world: &World| world.resource::<Messages<NetRequest>>().len();
        assert_eq!(sent(&world), 1);
        assert!(matches!(world.resource::<Messages<NetRequest>>().iter_current_update_messages().next(), Some(NetRequest::GoSolo)));

        *world.resource_mut::<NetRole>() = NetRole::Solo;
        world.run_system_once(drop_a_failed_link).unwrap();
        assert_eq!(sent(&world), 1, "already solo, and asked again");
    }

    #[test]
    fn localhost_resolves_to_ipv4_where_the_listen_server_is() {
        assert!(resolve("localhost", 27100).unwrap().is_ipv4());
    }

    #[test]
    fn a_client_binds_in_its_peers_family() {
        assert!(unspecified_like("127.0.0.1:1".parse().unwrap()).is_ipv4());
        assert!(unspecified_like("[::1]:1".parse().unwrap()).is_ipv6());
    }

    #[test]
    fn leaving_a_server_mid_round_drops_what_it_sent_and_goes_back_to_the_editor() {
        use crate::common::app_mode::AppMode;
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin)
            .insert_state(AppMode::Play)
            .insert_resource(NetRole::Client { host: "example".into(), port: 1 })
            .add_systems(Update, leave_the_servers_world.run_if(resource_changed::<NetRole>));
        app.update();
        let theirs = app.world_mut().spawn(Replicated).id();
        let ours = app.world_mut().spawn_empty().id();

        *app.world_mut().resource_mut::<NetRole>() = NetRole::Solo;
        app.update();
        app.update();
        assert!(app.world().get_entity(theirs).is_err(), "the server's entity outlived the link");
        assert!(app.world().get_entity(ours).is_ok());
        assert_eq!(*app.world().resource::<State<AppMode>>().get(), AppMode::Editor);
    }

    /// An app with the real transport and nothing else; every system missing a resource from the
    /// rest of the game is skipped.
    fn networked_app(mode: crate::common::app_mode::AppMode) -> App {
        let mut app = App::new();
        app.set_error_handler(bevy::ecs::error::ignore);
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin, bevy::asset::AssetPlugin::default()))
            .insert_state(mode)
            .add_plugins(crate::common::net::NetPlugin)
            .add_plugins(NetTransportPlugin)
            .init_resource::<Lost>()
            .add_systems(Last, |mut lost: MessageReader<LinkLost>, mut kept: ResMut<Lost>| kept.0.extend(lost.read().cloned()));
        app.finish();
        app.cleanup();
        app
    }

    #[derive(Resource, Default)]
    struct Lost(Vec<LinkLost>);

    fn lost(app: &App) -> &[LinkLost] {
        &app.world().resource::<Lost>().0
    }

    fn run_until(apps: &mut [&mut App], seconds: f32, done: impl Fn(&[&mut App]) -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f32() < seconds {
            for app in apps.iter_mut() {
                app.update();
            }
            if done(apps) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        false
    }

    /// A UDP port nothing is bound to, by binding port 0 and letting it go. Another process could
    /// take it in between, but tests running at once never draw the same one.
    fn free_port() -> u16 {
        std::net::UdpSocket::bind("0.0.0.0:0").and_then(|socket| socket.local_addr()).expect("a free port").port()
    }

    /// This machine's address on its LAN, found by routing a socket without sending anything.
    fn lan_address() -> Option<IpAddr> {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("10.254.254.254:1").ok()?;
        Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
    }

    /// Fails if a retry after a timeout reads the last attempt's failure and goes solo at once.
    #[test]
    fn a_retry_after_a_failed_connect_tries_again() {
        let mut app = networked_app(crate::common::app_mode::AppMode::Editor);
        let join = |app: &mut App| app.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port: 1 });
        join(&mut app);
        let failed = |apps: &[&mut App]| matches!(*apps[0].world().resource::<NetRole>(), NetRole::Solo)
            && matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Failed(_));
        assert!(run_until(&mut [&mut app], 10.0, failed), "the first attempt never failed");
        assert_eq!(lost(&app), [LinkLost { loss: LinkLoss::FailedToConnect, message: get!("net.lost.no_answer") }]);

        join(&mut app);
        let connecting = |apps: &[&mut App]| *apps[0].world().resource::<NetStatus>() == NetStatus::Connecting;
        assert!(run_until(&mut [&mut app], 1.0, connecting), "the retry did not try");
        assert!(!run_until(&mut [&mut app], 1.0, failed), "the retry went solo before timing out");
    }

    /// Fails if a client joining by the host's LAN address is ignored, if it joins a round in the
    /// editor, or if it does not follow the host in and out of Play.
    #[test]
    fn a_client_joins_by_lan_address_and_follows_the_host() {
        use crate::common::app_mode::AppMode;
        let host_ip = lan_address().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let port = free_port();

        let mut host = networked_app(AppMode::Play);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        let mode = |app: &App| *app.world().resource::<State<AppMode>>().get();
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));

        client.world_mut().write_message(NetRequest::Join { host: host_ip.to_string(), port });
        let playing = |want: AppMode| move |apps: &[&mut App]| *apps[1].world().resource::<State<AppMode>>().get() == want;
        assert!(
            run_until(&mut [&mut host, &mut client], 10.0, playing(AppMode::Play)),
            "joined {host_ip} mid-round and is in {:?}, status {:?}",
            mode(&client),
            client.world().resource::<NetStatus>(),
        );

        host.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        assert!(run_until(&mut [&mut host, &mut client], 5.0, playing(AppMode::Editor)), "stayed in Play after the host left it");
        host.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        assert!(run_until(&mut [&mut host, &mut client], 5.0, playing(AppMode::Play)), "stayed in the editor when the host started a round");
        assert!(lost(&client).is_empty(), "{:?}", lost(&client));
    }

    #[test]
    #[ignore = "requires a running directory and local UDP sockets"]
    fn a_native_client_follows_a_private_host_through_the_directory() {
        use crate::common::{app_mode::AppMode, directory, relay_native, round_settings::ServerListing};

        let mut host = networked_app(AppMode::Play);
        relay_native::HostRelayPlugin.build(&mut host);
        host.insert_resource(ServerListing { listed: false, relayed: true, ..default() });
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port: free_port() };
        assert!(run_until(&mut [&mut host], 15.0, |_| relay_native::host_invite().is_some()), "host did not receive an invite");

        let link = relay_native::host_invite().unwrap();
        let mut client = networked_app(AppMode::Editor);
        client.world_mut().write_message(directory::request(directory::invite_id(&link).unwrap()));
        let playing = |apps: &[&mut App]| *apps[1].world().resource::<State<AppMode>>().get() == AppMode::Play;
        assert!(run_until(&mut [&mut host, &mut client], 15.0, playing), "relayed client did not join Play");
        host.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        assert!(run_until(&mut [&mut host, &mut client], 5.0, |apps| {
            *apps[1].world().resource::<State<AppMode>>().get() == AppMode::Editor
        }), "relayed client did not follow the host into Edit");
        assert!(lost(&client).is_empty());
    }

    fn connected_pair() -> (App, App) {
        use crate::common::app_mode::AppMode;
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));
        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
        let both = |apps: &[&mut App]| {
            *apps[1].world().resource::<NetStatus>() == NetStatus::Connected
                && *apps[0].world().resource::<NetStatus>() == NetStatus::Hosting { clients: 1 }
        };
        assert!(run_until(&mut [&mut host, &mut client], 10.0, both), "never connected");
        let admitted = |apps: &[&mut App]| {
            let world = apps[0].world();
            world.try_query_filtered::<(), With<crate::common::auth::join::Admitted>>().is_some_and(|mut query| query.iter(world).next().is_some())
        };
        assert!(run_until(&mut [&mut host, &mut client], 3.0, admitted), "connected but never admitted");
        (host, client)
    }

    /// Fails if a link that never shook hands stays up and is counted as a client, or if a
    /// connected client's link is dropped for its age.
    #[test]
    fn a_link_that_never_connects_is_dropped_and_not_counted() {
        let (mut host, mut client) = connected_pair();
        let server = host.world_mut().query_filtered::<Entity, (With<NetLink>, With<Started>)>().single(host.world()).unwrap();
        let stray = host.world_mut().spawn(LinkOf { endpoint: server }).id();
        host.update();
        assert_eq!(*host.world().resource::<NetStatus>(), NetStatus::Hosting { clients: 1 }, "the stray link was counted");
        let theirs = host.world_mut().query_filtered::<Entity, With<Connected>>().single(host.world()).unwrap();
        host.world_mut().entity_mut(stray).insert(LinkAge(UNCONNECTED_LINK_SECONDS));
        host.world_mut().entity_mut(theirs).insert(LinkAge(UNCONNECTED_LINK_SECONDS));
        run_until(&mut [&mut host, &mut client], 0.1, |_| false);
        assert!(host.world().get_entity(stray).is_err(), "the stray link outlived its wait");
        assert!(host.world().get_entity(theirs).is_ok(), "a connected client was dropped");
        assert_eq!(*client.world().resource::<NetStatus>(), NetStatus::Connected);
    }

    /// Fails if a client does not see a pickup taken and put back.
    #[test]
    fn a_client_sees_a_pickup_taken_and_restocked() {
        use crate::game::world_prop::{Pickup, WorldProp};
        let (mut host, mut client) = connected_pair();
        let prop = WorldProp { model: "health_pack".into(), at: Vec3::new(3.0, 0.0, 0.0), rotation: Quat::IDENTITY, given: Default::default() };
        // As on a host, where the archetype, and so the `Pickup`, is known only once the model bakes.
        let on_host = host.world_mut().spawn(prop).id();
        let arrived = |apps: &[&mut App]| {
            let world = apps[1].world();
            world.try_query::<&WorldProp>().unwrap().iter(world).next().is_some()
        };
        assert!(run_until(&mut [&mut host, &mut client], 3.0, arrived), "the prop never reached the client");
        host.world_mut().entity_mut(on_host).insert(Pickup::default());
        let seen = |taken: bool| {
            move |apps: &[&mut App]| {
                let world = apps[1].world();
                world.try_query::<&Pickup>().unwrap().iter(world).any(|pickup| pickup.taken == taken)
            }
        };
        assert!(run_until(&mut [&mut host, &mut client], 3.0, seen(false)), "the pickup never reached the client");
        host.world_mut().get_mut::<Pickup>(on_host).unwrap().taken = true;
        assert!(run_until(&mut [&mut host, &mut client], 3.0, seen(true)), "the client never saw it taken");
        host.world_mut().get_mut::<Pickup>(on_host).unwrap().taken = false;
        assert!(run_until(&mut [&mut host, &mut client], 3.0, seen(false)), "the client never saw it back");
    }

    #[derive(Resource, Default)]
    struct Deaths(Vec<crate::common::damage::Died>);

    /// Fails if a death naming a body spawned in the same tick reaches the client before that body
    /// does, mapped to nothing or to some other entity.
    #[test]
    fn a_death_names_the_body_spawned_in_its_tick() {
        use crate::common::damage::{DamageSource, Died};
        use crate::game::world_prop::WorldProp;
        let (mut host, mut client) = connected_pair();
        client.init_resource::<Deaths>().add_systems(Last, |mut died: MessageReader<Died>, mut kept: ResMut<Deaths>| kept.0.extend(died.read().cloned()));

        let body = host.world_mut().spawn(WorldProp { model: "crate".into(), at: Vec3::new(1.0, 2.0, 3.0), rotation: Quat::IDENTITY, given: Default::default() }).id();
        host.world_mut().write_message(Died {
            victim: body,
            victim_name: Some("Crate".into()),
            victim_id: None,
            killer: DamageSource::World,
            assist: None,
            at: Vec3::ZERO,
            cause: Default::default(),
            killer_health: None,
            rand: 0,
        });
        let told = |apps: &[&mut App]| !apps[1].world().resource::<Deaths>().0.is_empty();
        assert!(run_until(&mut [&mut host, &mut client], 3.0, told), "the death never reached the client");
        let world = client.world_mut();
        let ours = world.query_filtered::<Entity, With<WorldProp>>().single(world).expect("the body reached the client");
        let deaths = &client.world().resource::<Deaths>().0;
        assert_eq!(deaths.len(), 1);
        assert_eq!(deaths[0].victim, ours, "the death was mapped before the body arrived");
    }

    fn closed() -> LinkLost {
        LinkLost { loss: LinkLoss::Disconnected, message: get!("net.lost.closed") }
    }

    /// Fails if a host going solo leaves its clients to time out rather than say the server closed.
    #[test]
    fn a_host_that_closes_the_server_tells_its_clients() {
        let (mut host, mut client) = connected_pair();
        host.world_mut().write_message(NetRequest::GoSolo);
        let told = |apps: &[&mut App]| !lost(apps[1]).is_empty();
        assert!(run_until(&mut [&mut host, &mut client], 1.0, told), "the client was not told within a second");
        assert_eq!(lost(&client), [closed()]);
        assert!(run_until(&mut [&mut host, &mut client], 1.0, |apps| *apps[1].world().resource::<NetRole>() == NetRole::Solo));
    }

    /// Fails if quitting with clients connected leaves before telling them, or never leaves.
    #[test]
    fn quitting_while_hosting_closes_the_server_first() {
        let (mut host, mut client) = connected_pair();
        host.world_mut().write_message(AppExit::Success);
        host.update();
        assert_eq!(host.should_exit(), None, "quit before closing the server");
        let quit = |apps: &[&mut App]| apps[0].should_exit().is_some();
        assert!(run_until(&mut [&mut host, &mut client], 2.0, quit), "never quit");
        assert!(run_until(&mut [&mut client], 1.0, |apps| !lost(apps[0]).is_empty()));
        assert_eq!(lost(&client), [closed()]);
    }

    /// Fails if a quit asked for just after the server was closed leaves before the close is done,
    /// or an error asked for meanwhile is lost.
    #[test]
    fn a_quit_during_a_close_waits_and_keeps_an_error() {
        let (mut host, mut client) = connected_pair();
        host.world_mut().write_message(NetRequest::GoSolo);
        host.update();
        host.world_mut().write_message(AppExit::Success);
        host.update();
        assert_eq!(host.should_exit(), None, "quit before the close was done");
        host.world_mut().write_message(AppExit::error());
        let quit = |apps: &[&mut App]| apps[0].should_exit().is_some();
        assert!(run_until(&mut [&mut host, &mut client], 2.0, quit), "never quit");
        assert!(host.should_exit().is_some_and(|exit| exit.is_error()), "the error was lost");
    }

    /// Fails if a connection that worked and then went silent reads as a failure to connect.
    #[test]
    fn a_server_that_vanishes_reads_as_a_disconnect() {
        let (host, mut client) = connected_pair();
        drop(host);
        assert!(run_until(&mut [&mut client], 10.0, |apps| !lost(apps[0]).is_empty()), "never noticed");
        assert_eq!(
            lost(&client),
            [LinkLost { loss: LinkLoss::Disconnected, message: get!("net.lost.stopped_answering") }],
        );
    }

    /// The default pack, with this machine's own pistol: the file the host also has, changed.
    struct OwnPistol;

    const OUR_PISTOL: &str = "name_key = \"weapon.names.pistol\"\n# this machine's own\n";

    impl crate::common::assets::AssetSource for OwnPistol {
        fn read(&self, pack: &std::path::Path, relative: &str) -> Result<Vec<u8>, crate::common::assets::AssetError> {
            match relative == "weapons/pistol.toml" && pack == std::path::Path::new("assets/default") {
                true => Ok(OUR_PISTOL.as_bytes().to_vec()),
                false => crate::common::assets::NativeFiles.read(pack, relative),
            }
        }

        fn list(&self, pack: &std::path::Path, folder: &str) -> Vec<String> {
            crate::common::assets::NativeFiles.list(pack, folder)
        }
    }

    /// Fails if a client keeps its own copy of a file the host has another version of, if it
    /// fetches files it already has, or if its own file is written to.
    #[test]
    fn a_client_fetches_the_hosts_version_and_nothing_it_has() {
        use crate::common::resource::sync::{DownloadsRoot, Fetch, FetchPhase};
        use crate::common::app_mode::AppMode;
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        let root = std::env::temp_dir().join(format!("grackle-downloads-{}-fetches", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        client.world_mut().insert_resource(DownloadsRoot(root));
        client.world_mut().insert_resource(crate::common::assets::Assets::new(Box::new(OwnPistol)));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));
        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });

        let joining = |apps: &[&mut App]| *apps[1].world().resource::<State<AppMode>>().get() == AppMode::Joining;
        assert!(run_until(&mut [&mut host, &mut client], 5.0, joining), "the client never showed the joining screen");
        let joined = |apps: &[&mut App]| *apps[1].world().resource::<State<AppMode>>().get() == AppMode::Editor;
        assert!(run_until(&mut [&mut host, &mut client], 15.0, joined), "the client never left the joining screen for the server's mode");
        assert_eq!(client.world().resource::<Fetch>().phase, FetchPhase::Mounted, "the client left joining before mounting");

        let theirs = std::fs::read("assets/default/weapons/pistol.toml").unwrap();
        let assets = client.world().resource::<crate::common::assets::Assets>();
        assert_eq!(assets.read_from_packs("weapons/pistol.toml").unwrap(), theirs, "the client kept its own pistol");
        assert_eq!(assets.read_local(std::path::Path::new("assets/default"), "weapons/pistol.toml").unwrap(), OUR_PISTOL.as_bytes());
        let fetch = client.world().resource::<Fetch>();
        assert_eq!(fetch.bytes_wanted, theirs.len() as u64, "the client fetched files it already had");
        let catalog = crate::common::weapon_file::load_catalog(assets, &assets.match_packs());
        assert!(catalog.weapons().iter().any(|weapon| weapon.key == "pistol"), "the server's pistol does not load");
    }

    /// Fails if a file larger than a client's download window stalls.
    #[test]
    fn a_file_larger_than_the_download_window_arrives() {
        use crate::common::app_mode::AppMode;
        use crate::common::resource::sync::{DownloadsRoot, Fetch, FetchPhase};
        use crate::common::resource::{ContentHash, ResourceKind};
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        let mut loaded = crate::editor::save::parse(&std::fs::read_to_string("assets/default/blueprints/new.gmb").unwrap()).unwrap();
        loaded.metadata.display_name = Some("long ".repeat(200_000));
        let played = crate::editor::save::to_text(&loaded.timeline, &loaded.metadata).unwrap();
        host.world_mut().insert_resource(loaded.timeline);
        host.world_mut().insert_resource(loaded.metadata);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        let root = std::env::temp_dir().join(format!("grackle-downloads-{}-window", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        client.world_mut().insert_resource(DownloadsRoot(root.clone()));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));
        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
        let mounted = |apps: &[&mut App]| apps[1].world().resource::<Fetch>().phase == FetchPhase::Mounted;
        assert!(run_until(&mut [&mut host, &mut client], 15.0, mounted), "the server's files were never mounted");

        host.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        let hash = ContentHash::of(played.as_bytes());
        let arrived = |apps: &[&mut App]| {
            let assets = apps[1].world().resource::<crate::common::assets::Assets>();
            assets.session().is_some_and(|session| {
                session.manifest.entries.iter().any(|entry| entry.key.kind() == ResourceKind::Blueprint && entry.key.hash == hash)
            }) && apps[1].world().resource::<Fetch>().phase == FetchPhase::Mounted
        };
        assert!(run_until(&mut [&mut host, &mut client], 20.0, arrived), "the download stalled");
        let stored = root.join("objects").join(crate::common::resource::store::object_name(hash, "gmb"));
        assert_eq!(std::fs::read(&stored).unwrap().len(), played.len());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Fails if a client does not keep the map each round started on, or records no session.
    #[test]
    fn a_client_keeps_each_rounds_map() {
        use crate::common::app_mode::AppMode;
        use crate::common::resource::sync::{DownloadsRoot, Fetch, FetchPhase};
        use crate::common::resource::{ContentHash, ResourceKind};
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        let loaded = crate::editor::save::parse(&std::fs::read_to_string("assets/default/blueprints/new.gmb").unwrap()).unwrap();
        let played = crate::editor::save::to_text(&loaded.timeline, &loaded.metadata).unwrap();
        host.world_mut().insert_resource(loaded.timeline);
        host.world_mut().insert_resource(loaded.metadata);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        let root = std::env::temp_dir().join(format!("grackle-downloads-{}-rounds", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        client.world_mut().insert_resource(DownloadsRoot(root.clone()));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));
        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
        let mounted = |apps: &[&mut App]| apps[1].world().resource::<Fetch>().phase == FetchPhase::Mounted;
        assert!(run_until(&mut [&mut host, &mut client], 15.0, mounted), "the server's files were never mounted");

        host.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        let hash = ContentHash::of(played.as_bytes());
        let kept = |apps: &[&mut App]| {
            let assets = apps[1].world().resource::<crate::common::assets::Assets>();
            assets.session().is_some_and(|session| {
                session.manifest.entries.iter().any(|entry| entry.key.kind() == ResourceKind::Blueprint && entry.key.hash == hash)
            }) && apps[1].world().resource::<Fetch>().phase == FetchPhase::Mounted
        };
        assert!(run_until(&mut [&mut host, &mut client], 15.0, kept), "the round's map never reached the client");
        let stored = root.join("objects").join(crate::common::resource::store::object_name(hash, "gmb"));
        assert_eq!(std::fs::read(&stored).unwrap(), played.as_bytes(), "the round's map was not stored");
        let sessions = std::fs::read_dir(root.join("sessions")).unwrap().flatten().flat_map(|server| std::fs::read_dir(server.path()).unwrap().flatten());
        let record: Vec<String> = sessions.map(|file| std::fs::read_to_string(file.path()).unwrap()).collect();
        assert!(record.iter().any(|text| text.contains(&hash.to_string())), "no session record names the round: {record:?}");
    }

    /// Fails if a client that leaves a server and joins it again, with its map unchanged, is held
    /// on the joining screen waiting for a map it already has.
    #[test]
    fn a_client_that_rejoins_an_unchanged_map_finishes_joining() {
        use crate::common::app_mode::AppMode;
        use crate::common::resource::sync::DownloadsRoot;
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        let loaded = crate::editor::save::parse(&std::fs::read_to_string("assets/default/blueprints/new.gmb").unwrap()).unwrap();
        host.world_mut().insert_resource(loaded.timeline);
        host.world_mut().insert_resource(loaded.metadata);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        client.world_mut().insert_resource(crate::editor::editable::FeatureTimeline::default());
        client.world_mut().insert_resource(crate::editor::map_metadata::MapMetadata::default());
        client.add_message::<crate::tool::room::CalculateRoomGeometry>();
        let root = std::env::temp_dir().join(format!("grackle-downloads-{}-rejoin", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        client.world_mut().insert_resource(DownloadsRoot(root));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));

        let in_mode = |want: AppMode| move |apps: &[&mut App]| *apps[1].world().resource::<State<AppMode>>().get() == want;
        for attempt in ["first", "second"] {
            client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
            assert!(run_until(&mut [&mut host, &mut client], 5.0, in_mode(AppMode::Joining)), "{attempt} join: never joining");
            assert!(run_until(&mut [&mut host, &mut client], 15.0, in_mode(AppMode::Editor)), "{attempt} join: held on the joining screen");
            client.world_mut().write_message(NetRequest::GoSolo);
            let solo = |apps: &[&mut App]| *apps[1].world().resource::<NetRole>() == NetRole::Solo;
            assert!(run_until(&mut [&mut host, &mut client], 5.0, solo), "{attempt} join: never left");
            assert!(run_until(&mut [&mut host, &mut client], 5.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { clients: 0 })));
        }
    }

    /// Fails if a client joining a map with postcards does not fetch them as files and show them.
    #[test]
    fn a_client_receives_the_postcards_as_files() {
        use crate::common::app_mode::AppMode;
        use crate::common::postcard_print::{HEIGHT, WIDTH};
        use crate::common::postcard_sync::{PostcardFiles, PrintedPostcards};
        use crate::common::resource::sync::{DownloadsRoot, Fetch, FetchPhase};
        use crate::common::resource::ContentHash;
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        client.init_asset::<Image>();
        let root = std::env::temp_dir().join(format!("grackle-downloads-{}-postcards", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        client.world_mut().insert_resource(DownloadsRoot(root.clone()));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));

        let card = |shade: u8| {
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(WIDTH, HEIGHT, image::Rgba([shade, 90, 160, 255])))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            png
        };
        let pngs = vec![card(40), card(200)];
        host.world_mut().insert_resource(PostcardFiles { pngs: pngs.clone(), generation: 1 });

        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
        let shown = |apps: &[&mut App]| {
            apps[1].world().resource::<Fetch>().phase == FetchPhase::Mounted && apps[1].world().resource::<PrintedPostcards>().cards().len() == 2
        };
        assert!(run_until(&mut [&mut host, &mut client], 15.0, shown), "the client never showed the server's postcards");
        let fetch = client.world().resource::<Fetch>();
        let card_bytes: u64 = pngs.iter().map(|png| png.len() as u64).sum();
        assert!(fetch.bytes_wanted >= card_bytes, "the cards were not counted in the download");
        for png in &pngs {
            let stored = root.join("objects").join(crate::common::resource::store::object_name(ContentHash::of(png), "png"));
            assert_eq!(std::fs::read(&stored).unwrap(), *png, "a card was not stored");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Losing the port would connect to the right machine on the wrong port.
    #[test]
    fn resolving_keeps_the_port() {
        assert_eq!(resolve("127.0.0.1", 27016).unwrap().port(), 27016);
    }

    /// An auth service on loopback that publishes one key and signs a ticket for whatever audience
    /// it is asked; `wrong_audience` signs every ticket for another server.
    fn fake_auth_service(wrong_audience: bool, ticket_delay: std::time::Duration) -> auth_token::AuthUrl {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = auth_token::AuthUrl::parse(&format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).unwrap();
        let issuer = url.to_string();
        std::thread::spawn(move || {
            let key = auth_token::SigningKey::from_bytes(&[9; 32]);
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let body = loop {
                    let Ok(read) = stream.read(&mut buffer) else { break String::new() };
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                    if body.len() >= length || read == 0 {
                        break format!("{head}\n{body}");
                    }
                };
                let answer = if body.starts_with("GET /.well-known/jwks.json") {
                    serde_json::to_string(&auth_token::Jwks::of(&[("k1", key.verifying_key())])).unwrap()
                } else if body.starts_with("POST /api/tickets") {
                    std::thread::sleep(ticket_delay);
                    let asked: serde_json::Value = serde_json::from_str(body.rsplit('\n').next().unwrap()).unwrap();
                    let aud = match wrong_audience {
                        true => auth_token::server_audience(&[1; 32]),
                        false => asked["aud"].as_str().unwrap().to_string(),
                    };
                    let now = crate::common::live_config::now();
                    let claims = auth_token::TicketClaims { iss: issuer.clone(), sub: "account-1".into(), name: "Ada".into(), aud, iat: now, exp: now + 300, jti: "j".into() };
                    serde_json::json!({ "ticket": auth_token::sign_ticket(&claims, "k1", &key), "expires_at": now + 300 }).to_string()
                } else {
                    String::new()
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
            }
        });
        url
    }

    /// A server accepting tickets from `url`, and a client with an account there when `signed_in`,
    /// whose name in its settings is Bob.
    fn auth_pair(url: &auth_token::AuthUrl, signed_in: bool) -> (App, App) {
        use crate::common::app_mode::AppMode;
        use crate::common::auth::calls::{Answer, AuthCalls};
        use crate::common::auth::join::{NeedsAccount, TicketFetched};
        let port = free_port();
        let mut host = networked_app(AppMode::Editor);
        host.insert_resource(crate::common::auth::join::ServerAuth::new(auth_token::AuthConfig::Active { url: url.clone() }));
        *host.world_mut().resource_mut::<NetRole>() = NetRole::Listen { port };
        let mut client = networked_app(AppMode::Editor);
        let mut accounts = crate::common::auth::accounts::Accounts::default();
        if signed_in {
            accounts.put(crate::common::auth::accounts::Account { url: url.clone(), token: "t".into(), id: "account-1".into(), name: "Ada".into() });
        }
        client
            .insert_resource(accounts)
            .insert_resource(AuthCalls::new(false))
            .insert_resource(crate::common::player_settings::PlayerSettings { name: "Bob".into(), ..default() })
            .init_resource::<Needed>()
            // What `AuthPlugin`'s answer reader does for tickets, without its files.
            .add_systems(Update, |calls: Res<AuthCalls>, mut fetched: MessageWriter<TicketFetched>| {
                for answer in calls.drain() {
                    if let Answer::Ticket { url, result } = answer {
                        fetched.write(TicketFetched { url, result });
                    }
                }
            })
            .add_systems(Last, |mut needs: MessageReader<NeedsAccount>, mut kept: ResMut<Needed>| kept.0.extend(needs.read().cloned()));
        assert!(run_until(&mut [&mut host], 2.0, |apps| matches!(*apps[0].world().resource::<NetStatus>(), NetStatus::Hosting { .. })));
        client.world_mut().write_message(NetRequest::Join { host: "127.0.0.1".into(), port });
        (host, client)
    }

    #[derive(Resource, Default)]
    struct Needed(Vec<crate::common::auth::join::NeedsAccount>);

    fn verified(host: &mut App) -> Option<crate::common::auth::join::Verified> {
        let world = host.world_mut();
        world.query::<&crate::common::auth::join::Verified>().iter(world).next().cloned()
    }

    /// Fails if a client with an account at the server's service is not admitted under that
    /// account's name, or is sent the game before it is.
    #[test]
    fn a_ticket_admits_a_client_under_its_accounts_name() {
        use crate::common::auth::join::Admitted;
        let url = fake_auth_service(false, std::time::Duration::ZERO);
        let (mut host, mut client) = auth_pair(&url, true);
        let connected = |apps: &[&mut App]| *apps[1].world().resource::<NetStatus>() == NetStatus::Connected;
        assert!(run_until(&mut [&mut host, &mut client], 10.0, connected), "never connected");
        let world = host.world_mut();
        let early = world.query_filtered::<Has<ReplicationSender>, With<ClientOf>>().iter(world).collect::<Vec<_>>();
        if world.query_filtered::<(), (With<ClientOf>, Without<Admitted>)>().iter(world).next().is_some() {
            assert_eq!(early, [false], "an unadmitted link may be sent the world");
        }
        let admitted = |apps: &[&mut App]| {
            let world = apps[0].world();
            world.try_query_filtered::<(), (With<ClientOf>, With<Admitted>)>().is_some_and(|mut query| query.iter(world).next().is_some())
        };
        assert!(run_until(&mut [&mut host, &mut client], 10.0, admitted), "never admitted; lost: {:?}", lost(&client).iter().map(|l| &l.message).collect::<Vec<_>>());
        let verified = verified(&mut host).unwrap();
        assert_eq!((verified.issuer.as_str(), verified.account.as_str(), verified.name.as_str()), (url.as_str(), "account-1", "Ada"));
        let named = |apps: &[&mut App]| {
            let world = apps[0].world();
            world.try_query::<&crate::common::player_settings::ClientSettings>().is_some_and(|mut query| query.iter(world).any(|settings| settings.0.name == "Ada"))
        };
        assert!(run_until(&mut [&mut host, &mut client], 3.0, named), "the settings' name stood over the account's");
        assert_eq!(*client.world().resource::<NetStatus>(), NetStatus::Connected);
    }

    /// Fails if a link waiting seconds for its ticket, with no `ReplicationSender` yet, is dropped.
    #[test]
    fn a_slow_ticket_still_admits_the_client() {
        use crate::common::auth::join::Admitted;
        let url = fake_auth_service(false, std::time::Duration::from_secs(4));
        let (mut host, mut client) = auth_pair(&url, true);
        let admitted = |apps: &[&mut App]| {
            let world = apps[0].world();
            world.try_query_filtered::<(), (With<ClientOf>, With<Admitted>)>().is_some_and(|mut query| query.iter(world).next().is_some())
        };
        assert!(run_until(&mut [&mut host, &mut client], 9.0, admitted), "never admitted; lost: {:?}", lost(&client).iter().map(|l| &l.message).collect::<Vec<_>>());
        run_until(&mut [&mut host, &mut client], 1.0, |_| false);
        assert_eq!(*client.world().resource::<NetStatus>(), NetStatus::Connected);
    }

    /// Fails if a client without an account at the server's service stays, or is not asked to add one.
    #[test]
    fn a_client_without_an_account_there_leaves_and_asks_to_add_one() {
        let url = fake_auth_service(false, std::time::Duration::ZERO);
        let (mut host, mut client) = auth_pair(&url, false);
        let asked = |apps: &[&mut App]| !apps[1].world().resource::<Needed>().0.is_empty();
        assert!(run_until(&mut [&mut host, &mut client], 10.0, asked), "never asked to add an account");
        let needed = &client.world().resource::<Needed>().0;
        assert_eq!(needed.len(), 1);
        assert_eq!(needed[0].url, url);
        let port = match *host.world().resource::<NetRole>() {
            NetRole::Listen { port } => port,
            ref other => panic!("the host is {other:?}"),
        };
        assert!(matches!(&needed[0].again, Some(NetRequest::Join { host, port: again }) if host == "127.0.0.1" && *again == port), "{:?}", needed[0].again);
        let solo = |apps: &[&mut App]| *apps[1].world().resource::<NetRole>() == NetRole::Solo;
        assert!(run_until(&mut [&mut host, &mut client], 3.0, solo), "the client stayed");
        assert!(lost(&client).is_empty(), "leaving to add an account is not a lost link");
        assert!(verified(&mut host).is_none());
    }

    /// Fails if a ticket for another server is accepted, or the client is not told why it is kicked.
    #[test]
    fn a_ticket_for_another_server_is_refused() {
        let url = fake_auth_service(true, std::time::Duration::ZERO);
        let (mut host, mut client) = auth_pair(&url, true);
        let kicked = |apps: &[&mut App]| !lost(apps[1]).is_empty();
        assert!(run_until(&mut [&mut host, &mut client], 10.0, kicked), "the client was never kicked");
        assert_eq!(lost(&client)[0].message, crate::get!("net.lost.auth_failed"));
        assert!(verified(&mut host).is_none());
    }
}
