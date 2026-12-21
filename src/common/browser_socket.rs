//! One WebSocket binary message carries one Lightyear datagram to the site's UDP relay.
use bevy::prelude::*;
use crossbeam_channel::Receiver;
use lightyear::crossbeam::CrossbeamIo;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{BinaryType, MessageEvent, WebSocket};

pub struct BrowserSocket {
    socket: WebSocket,
    _receive: Closure<dyn FnMut(MessageEvent)>,
    outgoing: Receiver<bytes::Bytes>,
    entity: Entity,
}

impl Drop for BrowserSocket {
    fn drop(&mut self) {
        self.socket.set_onmessage(None);
        let _ = self.socket.close();
    }
}

thread_local! { static ACTIVE: std::cell::RefCell<Option<BrowserSocket>> = const { std::cell::RefCell::new(None) }; }

pub fn connect(entity: Entity, id: &str) -> Result<CrossbeamIo, String> {
    let host = web_sys::window()
        .ok_or("No browser window")?
        .location()
        .host()
        .map_err(|_| "No site address")?;
    let socket = WebSocket::new(&format!("wss://{host}/directory/join/{id}"))
        .map_err(|_| "Cannot open the game socket")?;
    socket.set_binary_type(BinaryType::Arraybuffer);
    let (to_link, incoming) = crossbeam_channel::bounded(2048);
    let (from_link, outgoing) = crossbeam_channel::unbounded();
    let receive = Closure::new(move |event: MessageEvent| {
        if let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>()
            && buffer.byte_length() <= 1472
        {
            let _ = to_link.try_send(js_sys::Uint8Array::new(&buffer).to_vec().into());
        }
    });
    socket.set_onmessage(Some(receive.as_ref().unchecked_ref()));
    ACTIVE.with_borrow_mut(|active| {
        *active = Some(BrowserSocket {
            socket,
            _receive: receive,
            outgoing,
            entity,
        })
    });
    Ok(CrossbeamIo::new(from_link, incoming))
}

pub fn pump(links: Query<(), With<super::net_transport::NetLink>>) {
    ACTIVE.with_borrow_mut(|active| {
        let Some(link) = active else { return };
        if !links.contains(link.entity) || link.socket.ready_state() >= WebSocket::CLOSING {
            *active = None;
            return;
        }
        if link.socket.ready_state() == WebSocket::OPEN {
            for packet in link.outgoing.try_iter() {
                if link.socket.buffered_amount() < 256 * 1024 {
                    let _ = link.socket.send_with_u8_array(&packet);
                }
            }
        }
    });
}
