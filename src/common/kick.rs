//! Putting a client off the server. The authority writes a [`Kick`]; the client is told why on
//! [`ControlChannel`], and its link is dropped [`LEAVING_SECONDS`] later. The client reports it
//! as a lost link.
//!
//! A client whose name starts with `@` is kicked as its settings arrive: the console reads a
//! value starting with `@` as `@me` or `@all` ([`crate::common::console`]). A client whose name
//! is banned ([`crate::common::live_config`]) is dropped then without being told why; netcode
//! normally refuses it before that, by the name hash in its id.

use bevy::prelude::*;
use lightyear::connection::client::DisconnectedReason;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::channels::ControlChannel;
use crate::common::net::NetSystems;
use crate::common::net_transport::{LinkLoss, LinkLost, NetLink, NetStatus, ToEveryLink};
use crate::common::player_settings::ClientSettings;

/// Netcode's disconnect would reach the client before a message still on its way.
const LEAVING_SECONDS: f32 = 0.3;

pub const RESERVED_NAME_START: char = '@';

pub fn name_is_reserved(name: &str) -> bool {
    name.trim_start().starts_with(RESERVED_NAME_START)
}

/// Where a name is typed, so this machine's player never has a name a server would refuse.
pub fn strip_reserved_start(name: &mut String) {
    if name_is_reserved(name) {
        *name = name.trim_start().trim_start_matches(RESERVED_NAME_START).to_owned();
    }
}

#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum KickReason {
    ByHost,
    ReservedName,
    /// Banned while connected; empty is no reason given.
    Banned { reason: String },
    /// No join ticket the server accepts arrived in time.
    AuthFailed,
}

impl KickReason {
    pub fn words(&self) -> String {
        match self {
            KickReason::ByHost => crate::get!("net.lost.kicked"),
            KickReason::ReservedName => crate::get!("net.lost.reserved_name"),
            KickReason::Banned { reason } if reason.trim().is_empty() => crate::get!("net.lost.banned"),
            KickReason::Banned { reason } => crate::get!("net.lost.banned_because", "reason", reason),
            KickReason::AuthFailed => crate::get!("net.lost.auth_failed"),
        }
    }
}

/// `link` is the client's link entity on the server.
#[derive(Message, Clone, Debug, PartialEq, Eq)]
pub struct Kick {
    pub link: Entity,
    pub reason: KickReason,
}

#[derive(Component)]
pub struct Leaving(Timer);

pub struct KickPlugin;

impl Plugin for KickPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);
        app.add_message::<Kick>();
        app.register_message::<KickReason>().add_direction(NetworkDirection::ServerToClient);
        app.add_systems(Update, (refuse_reserved_names, refuse_banned_names, tell_the_kicked, drop_the_kicked).chain().in_set(NetSystems::Authority));
    }
}

fn refuse_reserved_names(
    named: Query<(Entity, &ClientSettings), (Changed<ClientSettings>, Without<Leaving>)>,
    // Its name is this machine's own, which the Settings window keeps clear of the mark.
    #[cfg(not(target_arch = "wasm32"))] host: Query<(), With<crate::server::HostLink>>,
    mut kicks: MessageWriter<Kick>,
) {
    for (link, settings) in &named {
        #[cfg(not(target_arch = "wasm32"))]
        if host.contains(link) {
            continue;
        }
        if name_is_reserved(&settings.0.name) {
            info!("Refusing a client named {:?}: a name cannot start with {RESERVED_NAME_START}", settings.0.name);
            kicks.write(Kick { link, reason: KickReason::ReservedName });
        }
    }
}

/// Reads the bans as a client's settings arrive, which is as it connects or renames itself.
fn refuse_banned_names(
    mut commands: Commands,
    named: Query<(Entity, &ClientSettings), (Changed<ClientSettings>, Without<Leaving>)>,
    #[cfg(not(target_arch = "wasm32"))] host: Query<(), With<crate::server::HostLink>>,
    live: Option<Res<crate::common::live_config::LiveConfig>>,
    mut warned: Local<crate::common::live_config::WarnOnce>,
) {
    let Some(live) = live else { return };
    #[cfg(not(target_arch = "wasm32"))]
    let named = named.iter().filter(|(link, _)| !host.contains(*link));
    #[cfg(target_arch = "wasm32")]
    let named = named.iter();
    let mut bans = None;
    for (link, settings) in named {
        let Some(bans) = bans.get_or_insert_with(|| warned.read(live.bans(), "Letting clients stay without checking the bans")) else {
            return;
        };
        if bans.ban_of(&settings.0.name, crate::common::live_config::now()).is_some() {
            info!("Dropping a client named {:?}, which is banned", settings.0.name);
            commands.entity(link).try_insert(Disconnected { reason: DisconnectedReason::UserRequested(None) }).try_despawn();
        }
    }
}

fn tell_the_kicked(
    mut commands: Commands,
    mut kicks: MessageReader<Kick>,
    server: Option<Single<&Endpoint, With<Server>>>,
    links: Query<&RemoteId, (With<ClientOf>, Without<Leaving>)>,
    mut sender: ToEveryLink,
) {
    let Some(server) = server else {
        kicks.clear();
        return;
    };
    for kick in kicks.read() {
        let Ok(remote) = links.get(kick.link) else { continue };
        if let Err(e) = sender.send::<_, ControlChannel>(&kick.reason, &server, &NetworkTarget::Single(remote.0)) {
            warn!("Could not tell a client why it is kicked: {e}");
        }
        commands.entity(kick.link).try_insert(Leaving(Timer::from_seconds(LEAVING_SECONDS, TimerMode::Once)));
    }
}

fn drop_the_kicked(mut commands: Commands, time: Res<Time<Real>>, mut leaving: Query<(Entity, &mut Leaving)>) {
    for (link, mut leaving) in &mut leaving {
        if leaving.0.tick(time.delta()).is_finished() {
            info!("Dropping a kicked client's link");
            // Lightyear despawns the client's bodies when `Disconnected` is added. Netcode finds
            // a client by its link entity, so it frees this one's slot at its timeout.
            commands.entity(link).try_insert(Disconnected { reason: DisconnectedReason::UserRequested(None) }).try_despawn();
        }
    }
}

/// Reported now rather than when the link is seen to drop, which would give no reason. In the
/// transport's chain, before it reads the status.
pub(crate) fn hear_a_kick(
    mut receivers: Query<&mut MessageReceiver<KickReason>, With<NetLink>>,
    mut status: ResMut<NetStatus>,
    mut lost: MessageWriter<LinkLost>,
) {
    for mut receiver in &mut receivers {
        let Some(reason) = receiver.receive().last() else { continue };
        if matches!(*status, NetStatus::Failed(_)) {
            continue;
        }
        info!("Kicked from the server: {reason:?}");
        let message = reason.words();
        *status = NetStatus::Failed(message.clone());
        lost.write(LinkLost { loss: LinkLoss::Disconnected, message });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_reserved_by_its_first_character() {
        assert!(name_is_reserved("@me"));
        assert!(name_is_reserved("  @Ada"));
        assert!(!name_is_reserved("Ada@home"));
        assert!(!name_is_reserved(""));
        let mut typed = " @@Ada@home".to_owned();
        strip_reserved_start(&mut typed);
        assert_eq!(typed, "Ada@home");
    }

    /// Fails if a client whose settings name is banned keeps its link, or one who is not loses it.
    #[test]
    fn a_banned_name_loses_its_link_as_its_settings_arrive() {
        use crate::common::live_config::{Ban, LiveConfig, Until};
        use crate::common::player_settings::PlayerSettings;
        use bevy::ecs::system::RunSystemOnce;
        let live = LiveConfig { dir: std::env::temp_dir().join(format!("grackle_kick_ban_{}", std::process::id())) };
        let _ = std::fs::remove_dir_all(&live.dir);
        live.add_ban("Mallory", &Ban { reason: String::new(), until: Until::Forever, by_level: None }).unwrap();
        let mut world = World::new();
        world.insert_resource(live.clone());
        let named = |name: &str| ClientSettings(PlayerSettings { name: name.into(), ..default() });
        let mallory = world.spawn(named(" mallory")).id();
        let ada = world.spawn(named("Ada")).id();
        world.run_system_once(refuse_banned_names).unwrap();
        assert!(world.get_entity(mallory).is_err(), "the banned client kept its link");
        assert!(world.get_entity(ada).is_ok());
        let _ = std::fs::remove_dir_all(&live.dir);
    }

    /// Lightyear encodes with postcard, which cannot read an internally tagged enum back.
    #[test]
    fn a_kick_reason_survives_the_wire_encoding() {
        for reason in [KickReason::ByHost, KickReason::Banned { reason: "Spawn camping".into() }] {
            let bytes = postcard::to_allocvec(&reason).unwrap();
            assert_eq!(postcard::from_bytes::<KickReason>(&bytes).unwrap(), reason);
        }
    }
}
