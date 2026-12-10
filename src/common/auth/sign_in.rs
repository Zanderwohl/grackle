//! A sign-in through the system browser (RFC 8252): a listener on a loopback port the OS picks, the
//! browser opened at the service's onboarding page with a `state` and a PKCE challenge, and the
//! code the service redirects back with traded for a session. Native only, since a browser tab
//! cannot listen on a port.

use auth_token::AuthUrl;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
use sha2::{Digest, Sha256};

use super::calls::CallError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The first run's sign-in at the home service.
    Onboarding,
    /// Settings → Accounts → Add Account…
    Add,
    /// A server's service, asked for on joining it.
    ForServer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for the browser to come back to the listener.
    Browser,
    /// The code is being traded for a session.
    Finishing,
    Failed(Problem),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// No loopback port could be bound.
    Listener(String),
    /// `--offline`.
    Offline,
    Call(CallError),
}

pub struct Attempt {
    pub service: AuthUrl,
    pub purpose: Purpose,
    pub phase: Phase,
    /// Where the browser was sent, shown when it could not be opened.
    pub browser_url: String,
    pub browser_failed: bool,
    verifier: String,
    /// The code, or why the listener stopped.
    codes: Receiver<Result<String, String>>,
    /// Dropped with the attempt, which stops the listener's thread.
    _stop: Sender<()>,
}

/// A sign-in that finished, for whoever started it.
#[derive(Message, Clone, Debug)]
pub struct SignedIn {
    pub url: AuthUrl,
    pub purpose: Purpose,
}

/// One sign-in at a time: starting another drops the first.
#[derive(Resource, Default)]
pub struct SignIn {
    attempt: Option<Attempt>,
    /// `--offline`: an attempt fails at once, with no listener and no browser.
    offline: bool,
}

fn random() -> String {
    B64.encode(rand::random::<[u8; 32]>())
}

fn challenge_of(verifier: &str) -> String {
    B64.encode(Sha256::digest(verifier.as_bytes()))
}

/// What the account page lists this sign-in as.
fn label() -> String {
    format!("Grackle ({})", std::env::consts::OS)
}

impl SignIn {
    pub fn new(offline: bool) -> Self {
        SignIn { attempt: None, offline }
    }

    pub fn attempt(&self) -> Option<&Attempt> {
        self.attempt.as_ref()
    }

    pub fn start(&mut self, service: AuthUrl, purpose: Purpose) {
        let (verifier, state) = (random(), random());
        let (stop, stopped) = crossbeam_channel::bounded(1);
        let (found, codes) = crossbeam_channel::bounded(1);
        let done = service.join("/onboarding/done");
        let listening = match self.offline {
            true => Err(Problem::Offline),
            false => listener::start(state.clone(), done, found, stopped).map_err(Problem::Listener),
        };
        let (phase, browser_url) = match listening {
            Ok(port) => {
                let mut url = url::Url::parse(&service.join("/onboarding")).expect("a service URL parses");
                url.query_pairs_mut()
                    .append_pair("port", &port.to_string())
                    .append_pair("state", &state)
                    .append_pair("code_challenge", &challenge_of(&verifier));
                (Phase::Browser, url.to_string())
            }
            Err(problem) => (Phase::Failed(problem), String::new()),
        };
        info!("Signing in at {service}");
        let mut attempt = Attempt { service, purpose, phase, browser_url, browser_failed: false, verifier, codes, _stop: stop };
        if attempt.phase == Phase::Browser {
            open_browser(&mut attempt);
        }
        self.attempt = Some(attempt);
    }

    pub fn open_browser_again(&mut self) {
        if let Some(attempt) = self.attempt.as_mut().filter(|attempt| attempt.phase == Phase::Browser) {
            open_browser(attempt);
        }
    }

    pub fn cancel(&mut self) {
        self.attempt = None;
    }

    /// Takes a code the browser brought back, once, and the PKCE verifier it was bound to.
    pub(super) fn take_code(&mut self) -> Option<(AuthUrl, String, String)> {
        let attempt = self.attempt.as_mut().filter(|attempt| attempt.phase == Phase::Browser)?;
        let code = match attempt.codes.try_recv().ok()? {
            Ok(code) => code,
            Err(error) => {
                attempt.phase = Phase::Failed(Problem::Listener(error));
                return None;
            }
        };
        attempt.phase = Phase::Finishing;
        Some((attempt.service.clone(), code, attempt.verifier.clone()))
    }

    /// The attempt at `url` waiting on its session, if any.
    pub(super) fn finishing(&mut self, url: &AuthUrl) -> Option<&mut Attempt> {
        self.attempt.as_mut().filter(|attempt| &attempt.service == url && attempt.phase == Phase::Finishing)
    }

    pub(super) fn finish(&mut self) -> Option<Attempt> {
        self.attempt.take()
    }
}

pub(super) fn label_for_session() -> String {
    label()
}

fn open_browser(attempt: &mut Attempt) {
    attempt.browser_failed = match webbrowser::open(&attempt.browser_url) {
        Ok(()) => false,
        Err(error) => {
            warn!("Could not open the browser for signing in at {}: {error}", attempt.service);
            true
        }
    };
}

#[cfg(not(target_arch = "wasm32"))]
mod listener {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::time::Duration;

    use crossbeam_channel::{Receiver, Sender, TryRecvError};

    const POLL: Duration = Duration::from_millis(50);
    const LONGEST_REQUEST: usize = 8 * 1024;

    /// Binds a port on 127.0.0.1 and answers on a thread until the browser brings back `state`
    /// with a code, or `stop` is dropped.
    pub fn start(state: String, done: String, found: Sender<Result<String, String>>, stop: Receiver<()>) -> Result<u16, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|error| error.to_string())?;
        listener.set_nonblocking(true).map_err(|error| error.to_string())?;
        let port = listener.local_addr().map_err(|error| error.to_string())?.port();
        std::thread::Builder::new()
            .name("auth sign-in".into())
            .spawn(move || listen(listener, &state, &done, &found, &stop))
            .map_err(|error| error.to_string())?;
        Ok(port)
    }

    fn listen(listener: TcpListener, state: &str, done: &str, found: &Sender<Result<String, String>>, stop: &Receiver<()>) {
        loop {
            if !matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
                return;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(code) = answer(stream, state, done) {
                        let _ = found.send(Ok(code));
                        return;
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => std::thread::sleep(POLL),
                // A browser dropping a connection it opened ahead of time.
                Err(error) if matches!(error.kind(), ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset | ErrorKind::Interrupted) => {}
                Err(error) => {
                    let _ = found.send(Err(error.to_string()));
                    return;
                }
            }
        }
    }

    /// The code from a `GET /callback` carrying our `state`; the browser is sent on to the
    /// service's "Signed in" page. Anything else is a 404.
    fn answer(mut stream: TcpStream, state: &str, done: &str) -> Option<String> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") && request.len() < LONGEST_REQUEST {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&buffer[..read]),
            }
        }
        let code = code_in(&String::from_utf8_lossy(&request), state);
        let reply = match &code {
            Some(_) => format!("HTTP/1.1 302 Found\r\nLocation: {done}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
        };
        let _ = stream.write_all(reply.as_bytes());
        code
    }

    pub(super) fn code_in(request: &str, state: &str) -> Option<String> {
        let target = request.lines().next()?.strip_prefix("GET ")?.split(' ').next()?;
        let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
        if url.path() != "/callback" {
            return None;
        }
        let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        let value = |key: &str| pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
        (value("state").as_deref() == Some(state)).then(|| value("code")).flatten().filter(|code| !code.is_empty())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_a_callback_with_our_state_carries_a_code() {
            let good = "GET /callback?code=abc&state=s1 HTTP/1.1\r\nHost: x\r\n\r\n";
            assert_eq!(code_in(good, "s1").as_deref(), Some("abc"));
            assert_eq!(code_in(good, "s2"), None);
            assert_eq!(code_in("GET /favicon.ico HTTP/1.1\r\n\r\n", "s1"), None);
            assert_eq!(code_in("POST /callback?code=abc&state=s1 HTTP/1.1\r\n\r\n", "s1"), None);
            assert_eq!(code_in("GET /callback?state=s1 HTTP/1.1\r\n\r\n", "s1"), None);
        }

        #[test]
        fn the_listener_hands_over_the_code_and_redirects_the_browser() {
            let (found, codes) = crossbeam_channel::bounded(1);
            let (_stop, stopped) = crossbeam_channel::bounded::<()>(1);
            let port = start("s1".into(), "https://accounts.example/onboarding/done".into(), found, stopped).unwrap();
            let mut stray = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stray.write_all(b"GET /callback?code=abc&state=wrong HTTP/1.1\r\n\r\n").unwrap();
            let mut reply = String::new();
            stray.read_to_string(&mut reply).unwrap();
            assert!(reply.starts_with("HTTP/1.1 404"), "{reply}");

            let mut browser = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            browser.write_all(b"GET /callback?code=abc&state=s1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            let mut reply = String::new();
            browser.read_to_string(&mut reply).unwrap();
            assert!(reply.contains("Location: https://accounts.example/onboarding/done"), "{reply}");
            assert_eq!(codes.recv_timeout(Duration::from_secs(2)).unwrap(), Ok("abc".to_string()));
        }

        #[test]
        fn dropping_the_stop_ends_the_thread_and_frees_the_port() {
            let (found, _codes) = crossbeam_channel::bounded(1);
            let (stop, stopped) = crossbeam_channel::bounded::<()>(1);
            let port = start("s1".into(), "https://a.example/done".into(), found, stopped).unwrap();
            drop(stop);
            std::thread::sleep(POLL * 4);
            assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod listener {
    use crossbeam_channel::{Receiver, Sender};

    pub fn start(_state: String, _done: String, _found: Sender<Result<String, String>>, _stop: Receiver<()>) -> Result<u16, String> {
        Err("a browser tab cannot listen for the sign-in".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a running service with Playtest on: `GRACKLE_AUTH_TEST_URL=http://127.0.0.1:8080
    /// cargo test --lib -- --ignored against_a_running_service`. `curl` stands in for the browser.
    #[test]
    #[ignore]
    #[cfg(not(target_arch = "wasm32"))]
    fn against_a_running_service() {
        use super::super::calls::{Answer, AuthCalls, CallError};
        use std::process::Command;
        use std::time::{Duration, Instant};

        let service = AuthUrl::parse(&std::env::var("GRACKLE_AUTH_TEST_URL").expect("GRACKLE_AUTH_TEST_URL")).unwrap();
        let (verifier, state) = (random(), random());
        let (found, codes) = crossbeam_channel::bounded(1);
        let (_stop, stopped) = crossbeam_channel::bounded::<()>(1);
        let port = listener::start(state.clone(), service.join("/onboarding/done"), found, stopped).unwrap();
        let mut start = url::Url::parse(&service.join("/onboarding")).unwrap();
        start.query_pairs_mut().append_pair("port", &port.to_string()).append_pair("state", &state).append_pair("code_challenge", &challenge_of(&verifier));

        let jar = std::env::temp_dir().join(format!("grackle-auth-jar-{}", std::process::id()));
        let curl = |args: &[&str]| {
            let out = Command::new("curl").args(["-sS", "-b", jar.to_str().unwrap(), "-c", jar.to_str().unwrap()]).args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap()
        };
        curl(&[start.as_str()]);
        let form = curl(&[&service.join("/login/playtest")]);
        let csrf = form.split("name=\"csrf\" value=\"").nth(1).and_then(|rest| rest.split('"').next()).expect("a csrf field");
        let name = format!("client_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 1_000_000_000);
        let named = curl(&["-L", "--data-urlencode", &format!("csrf={csrf}"), "--data-urlencode", &format!("name={name}"), &service.join("/login/playtest")]);
        assert!(named.contains("/onboarding/name"), "a new Playtest name goes on to the name page: {named}");
        let done = curl(&["-L", "-o", "/dev/null", "-w", "%{url_effective}", "--data-urlencode", &format!("csrf={csrf}"), "--data-urlencode", &format!("name={name}"), &service.join("/onboarding/name")]);
        assert_eq!(done, service.join("/onboarding/done"), "the listener sends the browser on to the done page");
        let code = codes.recv_timeout(Duration::from_secs(5)).expect("the listener hands over a code").expect("the listener failed");
        let _ = std::fs::remove_file(&jar);

        let calls = AuthCalls::new(false);
        let next = || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(answer) = calls.drain().next() {
                    return answer;
                }
                assert!(Instant::now() < deadline, "no answer");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        calls.token(&service, &code, &verifier, "test");
        let (token, info) = match next() {
            Answer::Token { result: Ok(session), .. } => session,
            other => panic!("no session: {other:?}"),
        };
        assert_eq!(info.name, name);
        calls.token(&service, &code, &verifier, "test");
        assert!(matches!(next(), Answer::Token { result: Err(CallError::Refused), .. }), "a code is good once");

        let account = super::super::accounts::Account { url: service.clone(), token, id: info.id.clone(), name };
        calls.me(&account);
        assert!(matches!(next(), Answer::Me { result: Ok(me), .. } if me == info));
        calls.web_code(&account);
        assert!(matches!(next(), Answer::WebCode { result: Ok(page), .. } if page.starts_with(&service.join("/account/enter?code="))));
        calls.revoke(&account);
        std::thread::sleep(Duration::from_millis(500));
        calls.me(&account);
        assert!(matches!(next(), Answer::Me { result: Err(CallError::Refused), .. }), "a revoked session is refused");
    }

    #[test]
    fn an_offline_sign_in_fails_without_listening() {
        let mut sign_in = SignIn::new(true);
        sign_in.start(AuthUrl::parse("https://accounts.example").unwrap(), Purpose::Add);
        let attempt = sign_in.attempt().unwrap();
        assert_eq!(attempt.phase, Phase::Failed(Problem::Offline));
        assert!(attempt.browser_url.is_empty());
    }

    #[test]
    fn the_challenge_is_s256_of_the_verifier() {
        // RFC 7636, appendix B.
        assert_eq!(challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random().len(), 43);
    }
}
