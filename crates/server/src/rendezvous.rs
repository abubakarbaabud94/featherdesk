//! Meets controllers and clients by session ID and forwards their signals.
//! The server only routes: it never sees the code's secret or any content.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use featherdesk_net::{EndpointId, NetError, SignalLink, SignalListener};
use featherdesk_proto::{GoneReason, Profile, Signal, is_valid_id};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::config::Limits;
use crate::github::GitHub;
use crate::login;
use crate::store::{Ended, Store};

type Tx = UnboundedSender<Signal>;

struct ClientEntry {
    tx: Tx,
    /// The client's iroh ID on its link to us, kept for reports.
    node: EndpointId,
    /// The one request this client is answering or in session with.
    busy: Option<u64>,
}

#[derive(PartialEq)]
enum ReqState {
    /// PAKE pending: the controller has not proved the code yet.
    Pending,
    /// The controller's PAKE confirmation went to the client: Allow pending.
    Confirmed,
    /// Allowed: a session may be running until `SessionOver`.
    Allowed,
}

struct ReqEntry {
    client_id: u32,
    client_node: EndpointId,
    controller: Tx,
    github_id: u64,
    login: String,
    state: ReqState,
    allowed_at: Option<Instant>,
}

#[derive(Default)]
struct Inner {
    clients: HashMap<u32, ClientEntry>,
    requests: HashMap<u64, ReqEntry>,
}

/// Shared routing state of one server.
#[derive(Clone)]
pub struct Registry {
    inner: Arc<Mutex<Inner>>,
    next_req: Arc<AtomicU64>,
    store: Arc<Mutex<Store>>,
    limits: Limits,
}

/// Stands for an allowed session's end; `drop_request` fills in its time.
const ALLOWED: Ended = Ended::Allowed { secs: 0 };

/// One day, for the per-account limits.
const DAY_SECS: i64 = 86_400;

/// The metadata line logged when an allowed session ends (never content).
pub fn session_summary(login: &str, client: u32, secs: u64) -> String {
    format!("session @{login} → {client}: {secs} s")
}

fn random_id(taken: &HashMap<u32, ClientEntry>) -> u32 {
    let rng = SystemRandom::new();
    loop {
        let mut b = [0u8; 4];
        rng.fill(&mut b).expect("system randomness");
        let id = 100_000_000 + u32::from_le_bytes(b) % 900_000_000;
        if is_valid_id(id) && !taken.contains_key(&id) {
            return id;
        }
    }
}

impl Registry {
    pub fn new(store: Arc<Mutex<Store>>, limits: Limits) -> Registry {
        Registry { inner: Arc::default(), next_req: Arc::new(AtomicU64::new(1)), store, limits }
    }

    /// Why `github_id` may not send a request now, if it may not. Its
    /// requests still open count as well as the logged ones. A store error
    /// lets the request through (and is logged). Called with `inner` held.
    fn refusal(&self, inner: &Inner, github_id: u64) -> Option<String> {
        let open = inner.requests.values().filter(|r| r.github_id == github_id).count() as u32;
        let s = self.store.lock().unwrap();
        let check = || -> anyhow::Result<Option<String>> {
            if s.is_blocked(github_id)? {
                return Ok(Some(login::BLOCKED.into()));
            }
            let n = self.limits.requests_per_day;
            if s.requests_since(github_id, crate::store::now() - DAY_SECS)? + open >= n {
                return Ok(Some(format!("you have reached this server's limit of {n} requests in 24 hours; try again later")));
            }
            Ok(None)
        };
        check().unwrap_or_else(|e| {
            log::warn!("checking the limits of {github_id}: {e:#}");
            None
        })
    }

    /// Ends a request, telling the controller `to_controller`. An allowed one
    /// logs the session's metadata.
    /// `ended` is how it ended; `ALLOWED` is filled in from the session.
    fn drop_request(&self, inner: &mut Inner, req: u64, to_controller: Option<Signal>, ended: Ended) {
        if let Some(r) = inner.requests.remove(&req) {
            let mut ended = ended;
            if let Some(at) = r.allowed_at {
                let secs = at.elapsed().as_secs();
                log::info!("{}", session_summary(&r.login, r.client_id, secs));
                if ended == ALLOWED {
                    ended = Ended::Allowed { secs };
                }
            }
            if let Err(e) = self.store.lock().unwrap().log_request(r.github_id, crate::store::now(), &ended) {
                log::warn!("logging a request: {e:#}");
            }
            if let Some(c) = inner.clients.get_mut(&r.client_id) {
                if c.busy == Some(req) {
                    c.busy = None;
                }
            }
            if let Some(m) = to_controller {
                let _ = r.controller.send(m);
            }
        }
    }

    /// Gives the client a fresh ID, freeing its old one (and anything pending on it).
    fn register(&self, old: Option<u32>, tx: &Tx, node: EndpointId) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        if let Some(old) = old {
            self.forget_client(&mut inner, old);
        }
        let id = random_id(&inner.clients);
        inner.clients.insert(id, ClientEntry { tx: tx.clone(), node, busy: None });
        id
    }

    fn forget_client(&self, inner: &mut Inner, id: u32) {
        if let Some(c) = inner.clients.remove(&id) {
            if let Some(req) = c.busy {
                // After Allow the two are in their session: nothing to tell.
                let pending = inner.requests.get(&req).is_some_and(|r| r.state != ReqState::Allowed);
                let tell = pending.then_some(Signal::Gone { reason: GoneReason::Closed });
                let ended = if pending { Ended::ClientLeft } else { ALLOWED };
                self.drop_request(inner, req, tell, ended);
            }
        }
    }

    /// A message from client `id` about one of its requests.
    fn from_client(&self, id: u32, m: Signal) {
        let mut inner = self.inner.lock().unwrap();
        let req_of = |m: &Signal| match m {
            Signal::PakeReply { req, .. }
            | Signal::Abandon { req }
            | Signal::Answer { req, .. }
            | Signal::Report { req }
            | Signal::SessionOver { req } => Some(*req),
            _ => None,
        };
        let Some(req) = req_of(&m) else {
            log::debug!("client {id}: unexpected {m:?}");
            return;
        };
        match inner.requests.get(&req) {
            Some(r) if r.client_id == id => {}
            _ => return, // not this client's request (or already over)
        }
        match m {
            Signal::PakeReply { pake, confirm, commit, .. } => {
                let _ = inner.requests[&req].controller.send(Signal::ClientPake { pake, confirm, commit });
            }
            Signal::Abandon { .. } => {
                log::info!("controller @{} → {id}: wrong code", inner.requests[&req].login);
                self.drop_request(&mut inner, req, Some(Signal::Gone { reason: GoneReason::WrongCode }), Ended::WrongCode);
            }
            // Only once, and only after the controller proved the code: before
            // that the controller gets no address.
            Signal::Answer { allow: true, .. } if inner.requests[&req].state != ReqState::Confirmed => {
                log::debug!("client {id}: Allow out of turn for request {req}");
            }
            Signal::Answer { allow: true, addr, .. } => {
                let r = inner.requests.get_mut(&req).expect("checked above");
                r.state = ReqState::Allowed;
                r.allowed_at = Some(Instant::now());
                log::info!("controller @{} → {id}: allowed", r.login);
                let _ = r.controller.send(Signal::Allowed { addr });
            }
            Signal::Answer { allow: false, .. } => {
                log::info!("controller @{} → {id}: denied", inner.requests[&req].login);
                self.drop_request(&mut inner, req, Some(Signal::Denied), Ended::Denied);
            }
            Signal::Report { .. } => {
                let r = &inner.requests[&req];
                log::info!("controller @{} → {id}: reported", r.login);
                if let Err(e) = self.store.lock().unwrap().add_report(r.github_id, &r.client_node.to_string()) {
                    log::warn!("storing a report: {e:#}");
                }
                self.drop_request(&mut inner, req, Some(Signal::Denied), Ended::Reported);
            }
            Signal::SessionOver { .. } => self.drop_request(&mut inner, req, None, ALLOWED),
            _ => unreachable!("filtered above"),
        }
    }

    /// `Connect` from a logged-in controller. Returns the new request.
    fn connect(&self, id: u32, pake: Vec<u8>, ctl: &Tx, controller_id: EndpointId, profile: &Profile) -> Option<u64> {
        let mut inner = self.inner.lock().unwrap();
        // Checked and the request added under one `inner` lock, so parallel
        // links of one account cannot all slip under the limit.
        if let Some(reason) = self.refusal(&inner, profile.github_id) {
            log::info!("controller @{} → {id}: refused: {reason}", profile.login);
            let _ = ctl.send(Signal::Refused { reason });
            return None;
        }
        let Some(client) = inner.clients.get_mut(&id) else {
            let _ = ctl.send(Signal::NoSuchCode);
            return None;
        };
        if client.busy.is_some() {
            log::info!("controller @{} → {id}: busy", profile.login);
            let _ = ctl.send(Signal::Busy);
            return None;
        }
        let req = self.next_req.fetch_add(1, Ordering::Relaxed);
        client.busy = Some(req);
        let _ = client.tx.send(Signal::Request { req, pake, controller: profile.clone(), controller_id: *controller_id.as_bytes() });
        let client_node = client.node;
        inner.requests.insert(
            req,
            ReqEntry {
                client_id: id,
                client_node,
                controller: ctl.clone(),
                github_id: profile.github_id,
                login: profile.login.clone(),
                state: ReqState::Pending,
                allowed_at: None,
            },
        );
        Some(req)
    }

    /// Passes the controller's PAKE confirmation on; the client may now Allow.
    fn confirm(&self, req: u64, confirm: [u8; 32]) {
        let mut inner = self.inner.lock().unwrap();
        let Some(r) = inner.requests.get_mut(&req) else { return };
        if r.state != ReqState::Pending {
            return;
        }
        r.state = ReqState::Confirmed;
        let client_id = r.client_id;
        if let Some(c) = inner.clients.get(&client_id) {
            let _ = c.tx.send(Signal::PakeConfirm { req, confirm });
        }
    }

    /// The controller cancelled or left: a request not yet allowed ends.
    fn controller_left(&self, req: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.requests.get(&req).is_some_and(|r| r.state != ReqState::Allowed) {
            let client_id = inner.requests[&req].client_id;
            if let Some(c) = inner.clients.get(&client_id) {
                let _ = c.tx.send(Signal::Cancelled { req });
            }
            self.drop_request(&mut inner, req, None, Ended::Cancelled);
        }
    }
}

/// Sends queued signals and returns the next one from the link.
async fn next(link: &SignalLink, rx: &mut UnboundedReceiver<Signal>) -> Result<Option<Signal>, NetError> {
    loop {
        tokio::select! {
            m = link.recv() => return m,
            out = rx.recv() => match out {
                Some(m) => link.send(&m).await?,
                None => return Ok(None),
            },
        }
    }
}

async fn client_task(link: SignalLink, reg: Registry) {
    let node = link.remote_id();
    let (tx, mut rx) = unbounded_channel();
    let mut id = None;
    let mut first = Some(Signal::Register);
    loop {
        let m = match first.take() {
            Some(m) => Ok(Some(m)),
            None => next(&link, &mut rx).await,
        };
        match m {
            Ok(Some(Signal::Register)) => {
                let new = reg.register(id, &tx, node);
                log::info!("client {new} registered");
                id = Some(new);
                if link.send(&Signal::Registered { id: new }).await.is_err() {
                    break;
                }
            }
            Ok(Some(m)) => {
                if let Some(id) = id {
                    reg.from_client(id, m);
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    if let Some(id) = id {
        let mut inner = reg.inner.lock().unwrap();
        reg.forget_client(&mut inner, id);
        log::info!("client {id} left");
    }
}

async fn controller_task(link: SignalLink, profile: Profile, reg: Registry) {
    let controller_id = link.remote_id();
    let (tx, mut rx) = unbounded_channel();
    let mut req: Option<u64> = None;
    loop {
        match next(&link, &mut rx).await {
            Ok(Some(Signal::Connect { id, pake })) => {
                if let Some(old) = req.take() {
                    reg.controller_left(old);
                }
                req = reg.connect(id, pake, &tx, controller_id, &profile);
            }
            Ok(Some(Signal::ControllerConfirm { confirm })) => {
                if let Some(r) = req {
                    reg.confirm(r, confirm);
                }
            }
            Ok(Some(Signal::Cancel)) => {
                if let Some(r) = req.take() {
                    reg.controller_left(r);
                }
            }
            Ok(Some(other)) => log::debug!("controller @{}: unexpected {other:?}", profile.login),
            Ok(None) | Err(_) => break,
        }
    }
    if let Some(r) = req {
        reg.controller_left(r);
    }
}

/// How long an app has, after Hello, to say what it is.
const FIRST_MESSAGE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Serves apps on `listener` until it closes, with the default limits.
pub async fn serve_on(listener: SignalListener, gh: Arc<dyn GitHub>, store: Arc<Mutex<Store>>) {
    serve_limited(listener, gh, store, Limits::default()).await
}

/// GitHub logins started over the last hour: per app (iroh ID) and in total.
#[derive(Clone, Default)]
struct LoginRate(Arc<Mutex<(HashMap<EndpointId, Vec<Instant>>, Vec<Instant>)>>);

impl LoginRate {
    /// Counts a login from `node`; false (and not counted) if it is over
    /// `per_id` for that app or `total` for everyone.
    fn admit(&self, node: EndpointId, per_id: u32, total: u32) -> bool {
        let hour = std::time::Duration::from_secs(3600);
        let now = Instant::now();
        let mut guard = self.0.lock().unwrap();
        let (by_id, all) = &mut *guard;
        by_id.retain(|_, v| {
            v.retain(|t| now.duration_since(*t) < hour);
            !v.is_empty()
        });
        all.retain(|t| now.duration_since(*t) < hour);
        let mine = by_id.entry(node).or_default();
        if mine.len() >= per_id as usize || all.len() >= total as usize {
            return false;
        }
        mine.push(now);
        all.push(now);
        true
    }
}

/// `serve_on`, with the safeguards in `limits`.
pub async fn serve_limited(listener: SignalListener, gh: Arc<dyn GitHub>, store: Arc<Mutex<Store>>, limits: Limits) {
    let reg = Registry::new(store.clone(), limits.clone());
    let logins = LoginRate::default();
    loop {
        let incoming = match listener.incoming().await {
            Ok(i) => i,
            Err(_) => return, // the listener closed
        };
        let (reg, gh, store, logins, limits) = (reg.clone(), gh.clone(), store.clone(), logins.clone(), limits.clone());
        // Each handshake in its own task: a slow or silent peer holds up no one.
        tokio::spawn(async move {
            let link = match incoming.finish().await {
                Ok(l) => l,
                Err(e) => return log::debug!("refused a connection: {e}"),
            };
            let first = match tokio::time::timeout(FIRST_MESSAGE_WAIT, link.recv()).await {
                Ok(Ok(Some(m))) => m,
                _ => return link.close("no first message"),
            };
            match first {
                Signal::Register => client_task(link, reg).await,
                Signal::StartLogin if !logins.admit(link.remote_id(), limits.logins_per_id_per_hour, limits.logins_per_hour) => {
                    log::info!("too many logins (from {} or in total)", link.remote_id().fmt_short());
                    let reason = "too many logins; try again in an hour".to_string();
                    let _ = link.send(&Signal::LoginFailed { reason }).await;
                    link.shutdown("login rate").await;
                }
                m @ (Signal::Resume { .. } | Signal::StartLogin) => match login::run(&link, m, gh.as_ref(), &store, limits.min_account_age_days).await {
                    Ok(Some((_user, profile))) => controller_task(link, profile, reg).await,
                    Ok(None) => link.shutdown("login ended").await,
                    Err(e) => log::warn!("login: {e:#}"),
                },
                other => {
                    let _ = link.send(&Signal::Error { reason: format!("unexpected first message {other:?}") }).await;
                    link.shutdown("protocol error").await;
                }
            }
        });
    }
}
