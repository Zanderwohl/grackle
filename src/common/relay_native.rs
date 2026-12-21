//! Outbound connections to the directory. Each relayed player has a distinct loopback UDP
//! socket on the host, and enters through the same admission path as a direct player.
use bevy::prelude::*;
use futures_util::{SinkExt, StreamExt};
use std::{sync::Mutex, time::Duration};
use tokio::{
    net::{TcpStream, UdpSocket},
    sync::watch,
    time::{interval, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

use super::{
    directory::{SITE, valid_id},
    lan_discovery::Describe,
    round_settings::ServerListing,
};
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Error = Box<dyn std::error::Error + Send + Sync>;
static INVITE: Mutex<Option<String>> = Mutex::new(None);

pub fn host_invite() -> Option<String> {
    INVITE.lock().unwrap().clone()
}

fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

async fn connect(base: &str, path: &str) -> Result<Socket, Error> {
    let url = format!("{base}/directory/{path}");
    let (socket, _) = timeout(
        Duration::from_secs(6),
        tokio_tungstenite::connect_async(url),
    )
    .await??;
    Ok(socket)
}

fn websocket_base() -> String {
    SITE.replacen("https:", "wss:", 1)
}

#[derive(Resource)]
pub struct LiveListing(pub bool);

pub struct HostRelayPlugin;
impl Plugin for HostRelayPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, update_host);
    }
}

#[derive(serde::Serialize, Clone, PartialEq)]
struct Status {
    listed: bool,
    playing: bool,
    reply: super::lan_discovery::Reply,
}

fn update_host(
    time: Res<Time>,
    mut next: Local<f64>,
    mut worker: Local<Option<watch::Sender<Status>>>,
    describe: Describe,
    listing: Res<ServerListing>,
    mode: Res<State<super::app_mode::AppMode>>,
    listening: Query<
        (),
        (
            With<lightyear::prelude::server::ServerUdpIo>,
            With<lightyear::prelude::server::Started>,
        ),
    >,
    live: Option<Res<LiveListing>>,
) {
    if (!listing.relayed
        && !live
            .as_ref()
            .is_some_and(|setting| setting.0 || worker.is_some()))
        || listening.is_empty()
    {
        worker.take();
        return;
    }
    if time.elapsed_secs_f64() < *next && !listing.is_changed() {
        return;
    }
    *next = time.elapsed_secs_f64() + 0.5;
    let Some(reply) = describe.reply(0) else {
        return;
    };
    let status = Status {
        listed: live.as_ref().map_or(listing.listed, |live| live.0),
        playing: *mode.get() == super::app_mode::AppMode::Play,
        reply: reply.capped(),
    };
    if let Some(tx) = worker.as_ref() {
        tx.send_if_modified(|old| {
            if *old == status {
                return false;
            }
            *old = status;
            true
        });
        return;
    }
    let (tx, mut rx) = watch::channel(status);
    *worker = Some(tx);
    std::thread::spawn(move || {
        let Ok(rt) = runtime() else { return };
        let base = std::env::var("GRACKLE_RELAY_URL").unwrap_or_else(|_| websocket_base());
        rt.block_on(async {
            loop {
                if rx.has_changed().is_err() {
                    break;
                }
                if let Err(error) = host_connection(&base, &mut rx).await {
                    warn!("Directory connection ended: {error}");
                }
                *INVITE.lock().unwrap() = None;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    });
}

async fn host_connection(base: &str, status: &mut watch::Receiver<Status>) -> Result<(), Error> {
    let mut socket = connect(base, "host").await?;
    let port = status.borrow().reply.port;
    let mut peers = tokio::task::JoinSet::new();
    let mut heartbeat = interval(Duration::from_secs(4));
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {}
            changed = status.changed() => { if changed.is_err() {return Ok(());} }
            Some(_) = peers.join_next(), if !peers.is_empty() => {continue;}
            message = socket.next() => {
                match message.transpose()? {
                    Some(Message::Text(text)) => {
                        let notice: serde_json::Value = serde_json::from_str(&text)?;
                        if let Some(id) = notice["invite"].as_str().filter(|id|valid_id(id)) {
                            let link = format!("{SITE}/play#invite={id}");
                            info!("Relay invite: {link}");
                            *INVITE.lock().unwrap() = Some(link);
                        } else if let Some(id) = notice["peer"].as_str().filter(|id|valid_id(id)) && peers.len()<128 {
                            let base = base.to_owned();
                            let path = format!("attach/{id}");
                            peers.spawn(async move { let _ = host_peer(&base, &path, port).await; });
                        }
                    }
                    None | Some(Message::Close(_)) => return Ok(()),
                    _ => {}
                }
                continue;
            }
        }
        let update = serde_json::to_string(&*status.borrow_and_update())?;
        timeout(
            Duration::from_secs(4),
            socket.send(Message::Text(update.into())),
        )
        .await??;
    }
}

async fn host_peer(base: &str, path: &str, port: u16) -> Result<(), Error> {
    let udp = UdpSocket::bind(("127.0.0.1", 0)).await?;
    udp.connect(("127.0.0.1", port)).await?;
    let mut ws = connect(base, path).await?;
    let mut buffer = [0; 1473];
    loop {
        tokio::select! {
            size = udp.recv(&mut buffer) => {
                let size=size?;
                if size<=1472 {ws.send(Message::binary(buffer[..size].to_vec())).await?;}
            }
            message = ws.next() => match message.transpose()? {
                Some(Message::Binary(bytes)) if bytes.len()<=1472 => {udp.send(&bytes).await?;}
                Some(Message::Ping(_) | Message::Pong(_)) => {}
                _ => return Ok(()),
            }
        }
    }
}

pub fn join(id: &str) -> lightyear::crossbeam::CrossbeamIo {
    let (send, incoming) = crossbeam_channel::bounded(2048);
    let (outgoing, recv) = crossbeam_channel::bounded(2048);
    let path = format!("join/{id}");
    std::thread::spawn(move || {
        let Ok(rt) = runtime() else { return };
        let result: Result<(),Error> = rt.block_on(async {
            let mut ws = connect(&websocket_base(), &path).await?;
            let mut pump = interval(Duration::from_millis(4));
            loop {
                tokio::select! {
                    _ = pump.tick() => loop {
                        match recv.try_recv() {
                            Ok(bytes) => ws.send(Message::Binary(bytes)).await?,
                            Err(crossbeam_channel::TryRecvError::Empty) => break,
                            Err(crossbeam_channel::TryRecvError::Disconnected) => return Ok(()),
                        }
                    },
                    message = ws.next() => match message.transpose()? {
                        Some(Message::Binary(bytes)) if bytes.len()<=1472 => { let _ = send.try_send(bytes); }
                        Some(Message::Ping(_) | Message::Pong(_)) => {}
                        _ => return Ok(()),
                    }
                }
            }
        });
        if let Err(error) = result {
            warn!("Game relay: {error}");
        }
    });
    lightyear::crossbeam::CrossbeamIo::new(outgoing, incoming)
}
