//! The four channels every message is sent on, and each link's byte budget.
//!
//! A channel's `priority` orders what goes into each packet only while the link's bandwidth
//! limiter is on, which [`transport`] turns on. Lightyear's own channels sit around these: inputs
//! at infinity, replication's updates and acks at 10, its mutations at 1.

use bevy::prelude::*;
use lightyear::prelude::*;
use lightyear::transport::channel::registry::ChannelKind;

/// Damage, deaths, effects and shoves. Unordered: two numbers drawn in the wrong order is
/// imperceptible; reliable: a dropped kill never reaches the kill feed. Held on a client until
/// the replication they follow is applied (`net_events`), which is the ordering that matters.
pub struct EventChannel;

/// Ordered and reliable, so the mode, the phase, the map and everything a client chooses arrive
/// in the order they were sent: a client is never told to play a round before it holds the map
/// that round is on.
pub struct ControlChannel;

/// Sequenced and unreliable: the countdown, where only the latest value matters.
pub struct StatusChannel;

/// Ordered and reliable, and last in every packet: pack files, their receipts and spray pictures.
pub struct BulkChannel;

/// Before Lightyear sends an unacknowledged bulk message again. Its own delay is 1.5 round trips,
/// a few milliseconds on a LAN and shorter than a client takes to acknowledge, so every chunk
/// would go out twice.
const BULK_RESEND_AFTER: std::time::Duration = std::time::Duration::from_millis(100);

/// Bytes a second each link may send, each way. About 80 Mbit/s, under what a LAN carries, so
/// downloads queue in the channel, behind gameplay, rather than in the socket.
pub const LINK_BYTES_PER_SECOND: u32 = 10 * 1024 * 1024;
/// What a link may send in one go after being idle. Above a frame's chunks (128 KiB) and a
/// frame's gameplay traffic together, so neither waits a frame behind the other on a quiet link.
const LINK_BURST_BYTES: u32 = 512 * 1024;

/// A link's transport with the bandwidth limiter on. Inserted where a link entity is spawned, or
/// added, before Lightyear gives it its channels.
pub fn transport() -> Transport {
    Transport::new(PriorityConfig::new(LINK_BYTES_PER_SECOND).with_burst_size(LINK_BURST_BYTES))
}

/// Registers the four channels once. Every plugin that sends calls it, since plugins stand alone
/// in tests; the order is fixed here, so the protocol is the same whichever plugin asks first.
pub fn ensure(app: &mut App) {
    if app
        .world()
        .get_resource::<ChannelRegistry>()
        .is_some_and(|registry| registry.get_net_from_kind(&ChannelKind::of::<ControlChannel>()).is_some())
    {
        return;
    }
    app.add_channel::<EventChannel>(ChannelSettings {
        mode: ChannelMode::UnorderedReliable(ReliableSettings::default()),
        priority: 5.0,
        ..default()
    })
    .add_direction(NetworkDirection::ServerToClient);
    app.add_channel::<ControlChannel>(ChannelSettings {
        mode: ChannelMode::OrderedReliable(ReliableSettings::default()),
        priority: 3.0,
        ..default()
    })
    .add_direction(NetworkDirection::Bidirectional);
    app.add_channel::<StatusChannel>(ChannelSettings {
        mode: ChannelMode::SequencedUnreliable,
        priority: 3.0,
        // A countdown held back by the limiter is stale by the next frame.
        retry_unsent_messages: false,
        ..default()
    })
    .add_direction(NetworkDirection::ServerToClient);
    app.add_channel::<BulkChannel>(ChannelSettings {
        mode: ChannelMode::OrderedReliable(ReliableSettings { rtt_resend_min_delay: BULK_RESEND_AFTER, ..default() }),
        priority: 0.1,
        ..default()
    })
    .add_direction(NetworkDirection::Bidirectional);
}
