use std::net::IpAddr;

use bevy::ecs::schedule::{InternedScheduleLabel, ScheduleLabel};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;

use crate::constants::DEFAULT_PORT;
use crate::get;

/// Which end of the wire this process is.
///
/// `Solo` is a real role with no socket, not a degenerate server: laying out a
/// room must not need a loopback connection. While hosting, the window's `World` is `Host`, a
/// client of the authority, which is `Listen` in a second `World` on its own thread
/// (`crate::server`). A browser never hosts, so neither exists on wasm.
///
/// Ask [`NetRole::is_authority`] rather than matching the variant, so a fourth
/// role does not have to be found again in every match.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Default)]
pub enum NetRole {
    #[default]
    Solo,
    /// The authority of a hosted match, in the server's own `World`.
    #[cfg(not(target_arch = "wasm32"))]
    Listen { port: u16 },
    /// The host's window: a client of its own server, which runs in this process.
    #[cfg(not(target_arch = "wasm32"))]
    Host { port: u16 },
    Client { host: String, port: u16 },
}

impl NetRole {
    /// Whether this process decides what happened. Anything that resolves damage,
    /// death or pickups belongs behind this, not behind `AppMode::Play` alone.
    pub fn is_authority(&self) -> bool {
        match self {
            NetRole::Solo => true,
            #[cfg(not(target_arch = "wasm32"))]
            NetRole::Listen { .. } => true,
            #[cfg(not(target_arch = "wasm32"))]
            NetRole::Host { .. } => false,
            NetRole::Client { .. } => false,
        }
    }

    pub fn is_online(&self) -> bool {
        !matches!(self, NetRole::Solo)
    }

    /// The port while hosting, in the server's `World` or the host's window. Always `None` on
    /// wasm, which cannot host.
    pub fn hosting_port(&self) -> Option<u16> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            NetRole::Listen { port } | NetRole::Host { port } => Some(*port),
            _ => None,
        }
    }

    /// Whether this `World` edits the map and bakes it: solo, or the host's window, which the
    /// server app reads the bakes of from `cache/`. Also whether it may start and end a round,
    /// which the host's window does by asking its server.
    pub fn edits_the_map(&self) -> bool {
        match self {
            NetRole::Solo => !cfg!(target_arch = "wasm32"),
            #[cfg(not(target_arch = "wasm32"))]
            NetRole::Host { .. } => true,
            _ => false,
        }
    }

    /// Whether the server's map and files are another machine's: a client of somebody else's
    /// server, not the host's window, whose packs and map are its server's.
    pub fn takes_the_servers_files(&self) -> bool {
        matches!(self, NetRole::Client { .. })
    }

    /// Whether this `World`'s bodies, corpses and props are replicated from a server: a client, or
    /// the host's window.
    pub fn takes_the_servers_world(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(self, NetRole::Host { .. }) {
            return true;
        }
        matches!(self, NetRole::Client { .. })
    }

    /// Whether this `World` is the server clients are sent to: the hosted authority, never the
    /// host's window.
    pub fn serves(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return matches!(self, NetRole::Listen { .. });
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Localized display text; not for parsing or comparing.
    pub fn describe(&self) -> String {
        match self {
            NetRole::Solo => get!("net.role.solo"),
            #[cfg(not(target_arch = "wasm32"))]
            NetRole::Listen { port } | NetRole::Host { port } => get!("net.role.listen", "port", port),
            NetRole::Client { host, port } => {
                get!("net.role.client", "host", host, "port", port)
            }
        }
    }
}

/// Sent to every client while hosting: `replicate_what_is_networked` gives it `Replicate`. A
/// client's own body is the exception, replicated where it is stood up, since it also carries
/// `PredictionTarget` and `ControlledBy`.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct Networked;

/// A request to change [`NetRole`]. A message so that [`apply_net_requests`] is
/// the only writer of the role.
#[derive(Message, Debug, Clone)]
pub enum NetRequest {
    /// Also how a client leaves a server.
    GoSolo,
    #[cfg(not(target_arch = "wasm32"))]
    Host { port: u16 },
    Join { host: String, port: u16 },
}

/// Which side of the wire a system runs on, and whether a rollback replays it.
///
/// A system's side is the set it is in, not a `run_if` of its own. Each set is configured once
/// per schedule by [`ensure_sets`] (the main schedules) and [`NetSetsExt::net_sets_in`] (any
/// other, such as `OnEnter(AppMode::Play)`). A set used in a schedule nobody configured has no
/// condition and runs everywhere; `every_schedule_with_a_net_set_configures_it` catches that.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetSystems {
    /// Where this process decides what happened: solo or hosting. Also with no `NetPlugin`,
    /// which is a closed game.
    Authority,
    /// On a client of somebody else's server.
    Client,
    /// Not re-run when Lightyear replays fixed ticks to roll back, for state nothing rolls back.
    /// Every system in `FixedUpdate` runs again on a replay unless it is in this set.
    NotReplayed,
}

/// The schedules [`NetSystems`] is already configured in, so configuring twice adds no second
/// condition.
#[derive(Resource, Default)]
struct NetSetSchedules(HashSet<InternedScheduleLabel>);

/// Configure [`NetSystems`] in the main schedules. Every plugin that puts a system in one calls
/// it, since plugins stand alone in tests.
pub fn ensure_sets(app: &mut App) {
    app.net_sets_in(PreUpdate)
        .net_sets_in(FixedPreUpdate)
        .net_sets_in(FixedUpdate)
        .net_sets_in(FixedPostUpdate)
        .net_sets_in(Update)
        .net_sets_in(PostUpdate);
}

pub trait NetSetsExt {
    /// Configure [`NetSystems`] in `schedule`, once.
    fn net_sets_in(&mut self, schedule: impl ScheduleLabel) -> &mut Self;
}

impl NetSetsExt for App {
    fn net_sets_in(&mut self, schedule: impl ScheduleLabel) -> &mut Self {
        let label = schedule.intern();
        let mut done = self.world_mut().get_resource_or_init::<NetSetSchedules>();
        if !done.0.insert(label) {
            return self;
        }
        self.configure_sets(
            label,
            (
                NetSystems::Authority.run_if(has_authority),
                NetSystems::Client.run_if(is_remote_client),
                NetSystems::NotReplayed.run_if(not(lightyear::prelude::is_in_rollback)),
            ),
        )
    }
}

/// Not gated on `AppMode`: a listen server that dropped its role on F5 would
/// drop its players with it.
pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        ensure_sets(app);
        app.init_resource::<NetRole>()
            .add_message::<NetRequest>()
            .add_systems(Startup, announce_role)
            .add_systems(Update, apply_net_requests);
    }
}

/// The CLI inserts [`NetRole`] directly, so without this a mistyped `--serve`
/// would host silently.
fn announce_role(role: Res<NetRole>) {
    info!("{}", role.describe());
}

/// The only writer of [`NetRole`]. Knows nothing about sockets;
/// `NetTransportPlugin` reacts to `Changed<NetRole>`.
pub fn apply_net_requests(mut requests: MessageReader<NetRequest>, mut role: ResMut<NetRole>) {
    for request in requests.read() {
        let wanted = match request {
            NetRequest::GoSolo => NetRole::Solo,
            #[cfg(not(target_arch = "wasm32"))]
            NetRequest::Host { port } => NetRole::Host { port: *port },
            NetRequest::Join { host, port } => NetRole::Client {
                host: host.clone(),
                port: *port,
            },
        };

        // Change detection fires on any write; re-hosting the same port must
        // not read as a reason to rebind.
        if *role == wanted {
            continue;
        }

        info!("Network role: {:?} -> {:?}", *role, wanted);
        *role = wanted;
    }
}

/// Run condition. `Option` so a build or test without `NetPlugin` counts as a
/// closed game, which is its own authority.
pub fn has_authority(role: Option<Res<NetRole>>) -> bool {
    role.is_none_or(|role| role.is_authority())
}

/// On a server with no window hosting it: it opens its own map, starts its own rounds and bakes
/// its own nav graph, where a hosted server app is told or reads its window's.
#[derive(Resource, Default)]
pub struct Dedicated;

/// Run condition: [`NetRole::edits_the_map`], solo with no `NetPlugin`.
pub fn edits_the_map(role: Option<Res<NetRole>>) -> bool {
    role.is_none_or(|role| role.edits_the_map())
}

/// Run condition: [`NetRole::takes_the_servers_files`].
pub fn takes_the_servers_files(role: Option<Res<NetRole>>) -> bool {
    role.is_some_and(|role| role.takes_the_servers_files())
}

pub fn is_remote_client(role: Option<Res<NetRole>>) -> bool {
    !has_authority(role)
}

/// Run condition: there are clients to send things to. A run condition, not an
/// early return, so `Added` filters still see what was added while solo.
pub fn is_hosting(role: Option<Res<NetRole>>) -> bool {
    role.is_some_and(|role| role.serves())
}

/// Whether `ip` is on this network rather than the internet: loopback, private (10/8,
/// 172.16/12, 192.168/16), link-local, and their IPv6 counterparts.
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => {
                let first = ip.segments()[0];
                ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
            }
        },
    }
}

/// Split `host`, `host:port` or `[::1]:port`. Hand-rolled because
/// `ToSocketAddrs` resolves DNS, blocking, on a string still being typed.
pub fn parse_endpoint(text: &str) -> Result<(String, u16), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(get!("net.error.empty"));
    }

    // Bracketed IPv6 literal: the colons inside are part of the address.
    if let Some(rest) = text.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| get!("net.error.unclosed_bracket"))?;
        return match tail {
            "" => Ok((host.to_owned(), DEFAULT_PORT)),
            _ => {
                let port = tail
                    .strip_prefix(':')
                    .ok_or_else(|| get!("net.error.malformed"))?;
                Ok((host.to_owned(), parse_port(port)?))
            }
        };
    }

    match text.rsplit_once(':') {
        // Several colons without brackets is a bare IPv6 literal with no port.
        Some(_) if text.matches(':').count() > 1 => Ok((text.to_owned(), DEFAULT_PORT)),
        Some((host, port)) if !host.is_empty() => Ok((host.to_owned(), parse_port(port)?)),
        Some(_) => Err(get!("net.error.no_host")),
        None => Ok((text.to_owned(), DEFAULT_PORT)),
    }
}

fn parse_port(text: &str) -> Result<u16, String> {
    match text.parse::<u16>() {
        // Port 0 means "any free port" to the OS, never what a user typed it for.
        Ok(0) | Err(_) => Err(get!("net.error.port", "port", text)),
        Ok(port) => Ok(port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_process_is_closed() {
        assert_eq!(NetRole::default(), NetRole::Solo);
        assert!(!NetRole::default().is_online());
    }

    /// A listen server that gave up authority would ask itself for permission.
    #[test]
    fn only_a_client_gives_up_authority() {
        assert!(NetRole::Solo.is_authority());
        assert!(NetRole::Listen { port: 27015 }.is_authority());
        assert!(!NetRole::Client { host: "h".into(), port: 27015 }.is_authority());
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(NetPlugin);
        app
    }

    fn request(app: &mut App, request: NetRequest) {
        app.world_mut().write_message(request);
        app.update();
    }

    #[test]
    fn a_request_is_what_moves_the_role() {
        let mut app = app();
        assert_eq!(*app.world().resource::<NetRole>(), NetRole::Solo);

        request(&mut app, NetRequest::Host { port: 27015 });
        assert_eq!(*app.world().resource::<NetRole>(), NetRole::Host { port: 27015 });

        request(&mut app, NetRequest::Join { host: "example".into(), port: 40 });
        assert_eq!(
            *app.world().resource::<NetRole>(),
            NetRole::Client { host: "example".into(), port: 40 }
        );

        request(&mut app, NetRequest::GoSolo);
        assert_eq!(*app.world().resource::<NetRole>(), NetRole::Solo);
    }

    /// The transport rebinds on `Changed<NetRole>`, so re-picking "Host" would
    /// drop everybody connected.
    #[test]
    fn asking_for_the_role_we_already_have_changes_nothing() {
        let mut app = app();
        request(&mut app, NetRequest::Host { port: 27015 });

        // Clear the change tick this update left behind.
        app.update();
        assert!(!app.world().resource_ref::<NetRole>().is_changed());

        request(&mut app, NetRequest::Host { port: 27015 });
        assert!(
            !app.world().resource_ref::<NetRole>().is_changed(),
            "re-hosting the port we are already hosting read as a change"
        );
    }

    #[test]
    fn local_addresses_are_loopback_private_and_link_local() {
        for local in ["127.0.0.1", "10.1.2.3", "172.20.0.5", "192.168.1.9", "169.254.3.3", "::1", "fd00::1", "fe80::1", "::ffff:192.168.0.2"] {
            assert!(is_local(local.parse().unwrap()), "{local}");
        }
        for remote in ["8.8.8.8", "172.32.0.1", "100.64.0.1", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!is_local(remote.parse().unwrap()), "{remote}");
        }
    }

    #[test]
    fn a_bare_host_gets_the_default_port() {
        assert_eq!(parse_endpoint("localhost"), Ok(("localhost".into(), DEFAULT_PORT)));
        assert_eq!(parse_endpoint("  10.0.0.4 "), Ok(("10.0.0.4".into(), DEFAULT_PORT)));
    }

    #[test]
    fn a_port_is_taken_from_the_end() {
        assert_eq!(parse_endpoint("localhost:27016"), Ok(("localhost".into(), 27016)));
    }

    #[test]
    fn ipv6_needs_brackets_to_carry_a_port() {
        assert_eq!(parse_endpoint("::1"), Ok(("::1".into(), DEFAULT_PORT)));
        assert_eq!(parse_endpoint("[::1]"), Ok(("::1".into(), DEFAULT_PORT)));
        assert_eq!(parse_endpoint("[::1]:27016"), Ok(("::1".into(), 27016)));
    }

    #[test]
    fn nonsense_is_refused_rather_than_guessed_at() {
        assert!(parse_endpoint("").is_err());
        assert!(parse_endpoint("   ").is_err());
        assert!(parse_endpoint("localhost:0").is_err());
        assert!(parse_endpoint("localhost:99999").is_err());
        assert!(parse_endpoint("localhost:http").is_err());
        assert!(parse_endpoint(":27015").is_err());
        assert!(parse_endpoint("[::1").is_err());
    }
}
