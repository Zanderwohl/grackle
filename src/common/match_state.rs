//! The server decides, for everybody, whether the match is being played or
//! edited, so everyone enters and leaves the round together. On a client F5
//! is answered with a log line rather than swallowed.

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::channels::ControlChannel;
use crate::common::app_mode::AppMode;
use crate::common::net::NetRole;

/// A statement of the mode, not a toggle: a missed toggle leaves a client
/// inverted, and a client joining mid-round needs to be told where things stand.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchMode {
    pub playing: bool,
}

impl From<AppMode> for MatchMode {
    fn from(mode: AppMode) -> Self {
        Self { playing: mode == AppMode::Play }
    }
}

/// Lossy on purpose: the server has no opinion on `AppMode::Prop`, so a client
/// modeling a prop when the round ends goes back to the map editor.
impl From<MatchMode> for AppMode {
    fn from(mode: MatchMode) -> Self {
        match mode.playing {
            true => AppMode::Play,
            false => AppMode::Editor,
        }
    }
}

/// Sent to every client as the host closes the server, so a client says "Server Closed" rather
/// than waiting for the link to time out. Its channel is reliable and ordered, so it follows
/// anything already sent.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerClosing;

/// Where the mode is sent. Whatever a client needs before a round starts (the map) is sent
/// before this, on the same ordered channel, so it arrives first.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnnounceMode;

pub struct MatchStatePlugin;

impl Plugin for MatchStatePlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::channels::ensure(app);

        app.register_message::<MatchMode>()
            .add_direction(NetworkDirection::ServerToClient);
        app.register_message::<ServerClosing>()
            .add_direction(NetworkDirection::ServerToClient);

        app.init_resource::<ServerMode>().add_systems(
            Update,
            (
                announce_mode_change
                    .run_if(state_changed::<AppMode>)
                    .in_set(crate::common::net::NetSystems::Authority)
                    .in_set(AnnounceMode),
                // A client connecting between mode changes still has to be
                // told, and there may be no change coming.
                tell_new_clients.in_set(AnnounceMode),
                follow_the_server,
                // After, so a client that left for a mode not offered networked is solo by then.
                back_to_the_map_editor_when_networked.after(crate::common::net::apply_net_requests),
            ),
        );
    }
}

/// Somebody modeling a prop when they start hosting or join goes back to the
/// map editor, as the Mode menu offers nothing else while networked.
pub fn back_to_the_map_editor_when_networked(
    role: Res<NetRole>,
    mode: Res<State<AppMode>>,
    mut next: ResMut<NextState<AppMode>>,
) {
    if role.is_online() && !mode.get().offered_networked() && !matches!(*next, NextState::Pending(_)) {
        next.set(AppMode::Editor);
    }
}

/// Runs with or without clients; sending to an empty server is a no-op.
fn announce_mode_change(
    mode: Res<State<AppMode>>,
    server: Option<Single<&Endpoint, With<Server>>>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    let Some(server) = server else { return Ok(()) };
    sender.send::<_, ControlChannel>(
        &MatchMode::from(*mode.get()),
        &server,
        &NetworkTarget::All,
    )
}

fn tell_new_clients(
    mode: Res<State<AppMode>>,
    joined: Query<Entity, (With<ClientOf>, Added<Connected>)>,
    mut sender: crate::common::net_transport::ToClients,
) -> Result {
    for client in &joined {
        sender.send_to_entities::<_, ControlChannel>(
            &MatchMode::from(*mode.get()),
            core::iter::once(client),
        )?;
    }
    Ok(())
}

/// The mode the server last stated, which a client still joining goes to once it is done.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerMode(pub Option<AppMode>);

fn follow_the_server(
    mut receivers: Query<&mut MessageReceiver<MatchMode>>,
    current: Res<State<AppMode>>,
    mut next: ResMut<NextState<AppMode>>,
    mut server_mode: ResMut<ServerMode>,
) {
    for mut receiver in &mut receivers {
        for message in receiver.receive() {
            let wanted = AppMode::from(message);
            server_mode.0 = Some(wanted);
            if *current.get() == AppMode::Joining || matches!(*next, NextState::Pending(AppMode::Joining)) {
                debug!("Server says the match is {wanted:?}, which joining goes to once it is done");
                continue;
            }
            // `set` runs the transition even for the same state, and
            // `OnEnter(Play)` rebuilds the match; a restatement must not
            // restart the round.
            if wanted == *current.get() {
                debug!("Server restated the mode: still {wanted:?}");
                continue;
            }
            info!("Server says the match is now {wanted:?}");
            next.set(wanted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_survives_the_round_trip() {
        for mode in [AppMode::Editor, AppMode::Play] {
            assert_eq!(AppMode::from(MatchMode::from(mode)), mode);
        }
    }

    #[test]
    fn the_message_is_a_statement_not_a_toggle() {
        assert_eq!(MatchMode::from(AppMode::Play), MatchMode { playing: true });
        assert_eq!(MatchMode::from(AppMode::Editor), MatchMode { playing: false });
    }
}
