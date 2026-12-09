//! Putting a client off the server. The authority writes a [`Kick`]; the client is told why on
//! [`ControlChannel`], and its link is dropped [`LEAVING_SECONDS`] later. The client reports it
//! as a lost link.
//!
//! A client whose name starts with `@` is kicked as its settings arrive: the console reads a
//! value starting with `@` as `@me` or `@all` ([`crate::common::console`]).

use bevy::prelude::*;
use lightyear::connection::client::DisconnectedReason;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::channels::ControlChannel;
use crate::common::net::NetSystems;
use crate::common::net_transport::{LinkLoss, LinkLost, NetLink, NetStatus, ToClients};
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

#[derive(Message, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum KickReason {
    ByHost,
    ReservedName,
}

impl KickReason {
    pub fn words(self) -> String {
        match self {
            KickReason::ByHost => crate::get!("net.lost.kicked"),
            KickReason::ReservedName => crate::get!("net.lost.reserved_name"),
        }
    }
}

/// `link` is the client's link entity on the server.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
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
        app.add_systems(Update, (refuse_reserved_names, tell_the_kicked, drop_the_kicked).chain().in_set(NetSystems::Authority));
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

fn tell_the_kicked(
    mut commands: Commands,
    mut kicks: MessageReader<Kick>,
    server: Option<Single<&Endpoint, With<Server>>>,
    links: Query<&RemoteId, (With<ClientOf>, Without<Leaving>)>,
    mut sender: ToClients,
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
}
