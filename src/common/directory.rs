//! Directory identifiers route a connection through the relay without exposing a host's address.
use super::lan_discovery::Reply;
use bevy::prelude::*;

pub const SITE: &str = "https://dev.grackle.pikaia.space";
pub const PREFIX: &str = "relay-";

pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn invite_id(link: &str) -> Option<&str> {
    let id = link
        .trim()
        .strip_prefix("https://dev.grackle.pikaia.space/play#invite=")?;
    valid_id(id).then_some(id)
}

pub fn request(id: &str) -> super::net::NetRequest {
    super::net::NetRequest::Join {
        host: format!("{PREFIX}{id}"),
        port: crate::constants::DEFAULT_PORT,
    }
}

#[derive(serde::Deserialize)]
pub struct Entry {
    pub id: String,
    pub playing: bool,
    pub reply: Reply,
}

#[derive(Resource, Default)]
pub struct Directory {
    pub entries: Vec<Entry>,
    pub error: Option<String>,
    pending: Option<crossbeam_channel::Receiver<Result<Vec<Entry>, String>>>,
    next: f64,
}

impl Directory {
    pub fn refresh(&mut self, now: f64, opened: bool) {
        if let Some(result) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.pending = None;
            match result {
                Ok(entries) => {
                    self.entries = entries;
                    self.error = None;
                }
                Err(error) => {
                    self.entries.clear();
                    self.error = Some(error);
                }
            }
            self.next = now + 3.0;
        }
        if !opened {
            self.next = 0.0;
            return;
        }
        if self.pending.is_some() || now < self.next {
            return;
        }
        let (send, recv) = crossbeam_channel::bounded(1);
        self.pending = Some(recv);
        let req = ehttp::Request::get(format!("{SITE}/directory/games"))
            .with_timeout(Some(std::time::Duration::from_secs(6)));
        ehttp::fetch(req, move |answer| {
            let entries = answer.map_err(|e| e.to_string()).and_then(|res| {
                if !res.ok {
                    return Err(format!("HTTP {}", res.status));
                }
                let values: Vec<serde_json::Value> =
                    serde_json::from_slice(&res.bytes).map_err(|e| e.to_string())?;
                Ok(values
                    .into_iter()
                    .filter_map(|v| serde_json::from_value::<Entry>(v).ok())
                    .filter(|entry| valid_id(&entry.id))
                    .collect())
            });
            let _ = send.send(entries);
        });
    }
}

#[cfg(target_arch = "wasm32")]
pub fn follow_invite(
    mut requests: MessageWriter<super::net::NetRequest>,
    mut checked: Local<bool>,
) {
    if std::mem::replace(&mut *checked, true) {
        return;
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    if let Ok(hash) = window.location().hash()
        && let Some(id) = hash.strip_prefix("#invite=").filter(|id| valid_id(id))
    {
        requests.write(request(id));
    }
}
