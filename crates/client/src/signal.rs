//! The client's side of the server conversation, as a pure state machine:
//! signals in, actions out. The request is shown only after the PAKE, and
//! the session key's ID leaves the client only with Allow (main.rs).

use featherdesk_net::{ClientPending, EndpointId, PakeKeys, Secret, SecretKey, client_respond};
use featherdesk_proto::{Profile, SessionCode, Signal};

#[derive(Debug)]
pub enum Action {
    Send(Signal),
    ShowCode(SessionCode),
    ShowRequest { req: u64, controller: Profile },
    CloseRequest,
    /// Ask the server for a new ID (the secret and session key change too).
    NewCode,
}

/// A request whose PAKE succeeded, waiting for Allow / Deny / Report.
pub struct Approved {
    pub req: u64,
    pub keys: PakeKeys,
    pub controller: Profile,
    /// The ID the controller dials from, as the PAKE confirmed it.
    pub controller_id: EndpointId,
}

pub struct ClientState {
    code: Option<SessionCode>,
    /// The key of this code's session node; new with every code.
    session_key: SecretKey,
    pending: Option<(u64, ClientPending, Profile, EndpointId)>,
    approved: Option<Approved>,
}

impl ClientState {
    pub fn new() -> ClientState {
        ClientState { code: None, session_key: SecretKey::generate(), pending: None, approved: None }
    }

    #[cfg(test)]
    pub fn code(&self) -> Option<SessionCode> {
        self.code
    }

    pub fn session_key(&self) -> &SecretKey {
        &self.session_key
    }

    #[cfg(test)]
    pub fn approved(&self, req: u64) -> Option<&Approved> {
        self.approved.as_ref().filter(|a| a.req == req)
    }

    /// The request the user is answering now, if any.
    pub fn take_approved(&mut self) -> Option<Approved> {
        self.approved.take()
    }

    fn forget(&mut self, req: u64) -> bool {
        let p = self.pending.as_ref().is_some_and(|(r, ..)| *r == req);
        let a = self.approved.as_ref().is_some_and(|a| a.req == req);
        if p {
            self.pending = None;
        }
        if a {
            self.approved = None;
        }
        p || a
    }
}

fn new_secret() -> [u8; 4] {
    let random = Secret::generate().0;
    let mut i = 0;
    SessionCode::new_secret(|| {
        i += 1;
        random[i - 1]
    })
}

/// Handles one signal from the server.
pub fn on_signal(st: &mut ClientState, msg: Signal) -> Vec<Action> {
    match msg {
        Signal::Registered { id } => {
            let code = SessionCode { id, secret: new_secret() };
            st.code = Some(code);
            st.session_key = SecretKey::generate();
            st.pending = None;
            st.approved = None;
            vec![Action::ShowCode(code)]
        }
        Signal::Request { req, pake, controller, controller_id } => {
            let Some(code) = st.code else { return vec![Action::Send(Signal::Abandon { req })] };
            if st.pending.is_some() || st.approved.is_some() {
                // The server allows one request at a time; ignore a stray one.
                return vec![];
            }
            let Ok(controller_id) = EndpointId::from_bytes(&controller_id) else {
                return vec![Action::Send(Signal::Abandon { req }), Action::NewCode];
            };
            match client_respond(&code, &pake, &st.session_key.public()) {
                Ok((pending, msg_b, confirm, commit)) => {
                    st.pending = Some((req, pending, controller, controller_id));
                    vec![Action::Send(Signal::PakeReply { req, pake: msg_b, confirm, commit })]
                }
                Err(_) => vec![Action::Send(Signal::Abandon { req }), Action::NewCode],
            }
        }
        Signal::PakeConfirm { req, confirm } => {
            let Some((r, pending, controller, controller_id)) = st.pending.take() else { return vec![] };
            if r != req {
                st.pending = Some((r, pending, controller, controller_id));
                return vec![];
            }
            match pending.verify(&controller_id, &confirm) {
                Ok(keys) => {
                    st.approved = Some(Approved { req, keys, controller: controller.clone(), controller_id });
                    vec![Action::ShowRequest { req, controller }]
                }
                // A wrong code never shows a dialog; the code changes.
                Err(_) => vec![Action::Send(Signal::Abandon { req }), Action::NewCode],
            }
        }
        Signal::Cancelled { req } => {
            if st.forget(req) { vec![Action::CloseRequest, Action::NewCode] } else { vec![] }
        }
        other => {
            log::debug!("server: ignoring {other:?}");
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_net::{ControllerPake, EndpointId, SecretKey};
    use featherdesk_proto::{Profile, SECRET_ALPHABET, SessionCode, Signal, encode};

    fn profile() -> Profile {
        Profile { github_id: 1, login: "helper".into(), name: None, account_age_days: 400, avatar_png: vec![] }
    }

    fn registered() -> (ClientState, SessionCode) {
        let mut st = ClientState::new();
        let acts = on_signal(&mut st, Signal::Registered { id: 123_456_789 });
        let [Action::ShowCode(code)] = acts.as_slice() else { panic!("expected ShowCode, got {acts:?}") };
        (st, *code)
    }

    /// Runs the controller side (dialing from `ctl_id`) against the state
    /// machine up to its confirmation. Returns the request, the client's
    /// commitment, and the actions after the confirmation.
    fn exchange_from(st: &mut ClientState, ctl_code: SessionCode, req: u64, ctl_id: EndpointId) -> ([u8; 32], Vec<Action>, Vec<Action>) {
        let (pake, msg_a) = ControllerPake::start(&ctl_code);
        let first = on_signal(st, Signal::Request { req, pake: msg_a, controller: profile(), controller_id: *ctl_id.as_bytes() });
        let [Action::Send(Signal::PakeReply { req: r, pake: b, confirm, commit })] = first.as_slice() else {
            panic!("expected only PakeReply, got {first:?}")
        };
        assert_eq!(*r, req);
        let confirm_a = match pake.finish(b, confirm, &ctl_id) {
            Ok((_, c)) => c,
            Err(_) => [0; 32], // a controller with the wrong code cannot confirm
        };
        let commit = *commit;
        (commit, first, on_signal(st, Signal::PakeConfirm { req, confirm: confirm_a }))
    }

    fn exchange(st: &mut ClientState, ctl_code: SessionCode) -> (u64, Vec<Action>) {
        let (_, _, acts) = exchange_from(st, ctl_code, 7, SecretKey::generate().public());
        (7, acts)
    }

    #[test]
    fn registered_shows_code() {
        let (st, code) = registered();
        assert_eq!(code.id, 123_456_789);
        assert!(code.secret.iter().all(|c| SECRET_ALPHABET.contains(c)));
        assert_eq!(st.code(), Some(code));
    }

    #[test]
    fn good_pake_shows_request_after_confirm() {
        let (mut st, code) = registered();
        let ctl_id = SecretKey::generate().public();
        let (_, _, acts) = exchange_from(&mut st, code, 7, ctl_id);
        assert!(matches!(acts.as_slice(), [Action::ShowRequest { req: 7, controller }] if controller.login == "helper"));
        let a = st.approved(7).expect("approved");
        assert_eq!(a.controller_id, ctl_id);
    }

    #[test]
    fn wrong_code_never_shows_request() {
        let (mut st, code) = registered();
        let other = if code.secret == *b"2222" { *b"3333" } else { *b"2222" };
        let (req, acts) = exchange(&mut st, SessionCode { id: code.id, secret: other });
        assert!(matches!(acts.as_slice(), [Action::Send(Signal::Abandon { req: r }), Action::NewCode] if *r == req), "{acts:?}");
        assert!(st.approved(req).is_none());
    }

    #[test]
    fn cancelled_closes_request() {
        let (mut st, code) = registered();
        let (req, _) = exchange(&mut st, code);
        let acts = on_signal(&mut st, Signal::Cancelled { req });
        assert!(matches!(acts.as_slice(), [Action::CloseRequest, Action::NewCode]), "{acts:?}");
        assert!(st.approved(req).is_none());
    }

    #[test]
    fn garbage_pake_gets_new_code() {
        let (mut st, _) = registered();
        let ctl = *SecretKey::generate().public().as_bytes();
        let acts = on_signal(&mut st, Signal::Request { req: 9, pake: vec![1, 2, 3], controller: profile(), controller_id: ctl });
        assert!(matches!(acts.as_slice(), [Action::Send(Signal::Abandon { req: 9 }), Action::NewCode]), "{acts:?}");
    }

    #[test]
    fn new_code_gets_new_session_key() {
        let (mut st, _) = registered();
        let first = st.session_key().public();
        on_signal(&mut st, Signal::Registered { id: 223_456_789 });
        assert_ne!(st.session_key().public(), first);
    }

    #[test]
    fn commit_matches_the_session_key() {
        let (mut st, code) = registered();
        let ctl_id = SecretKey::generate().public();
        let (commit, _, _) = exchange_from(&mut st, code, 7, ctl_id);
        let a = st.approved(7).expect("approved");
        assert_eq!(a.keys.check_client(&st.session_key().public(), &commit), Ok(()));
    }

    /// The session ID leaves the client only in the Allow answer, which
    /// main.rs builds from the session node; nothing the state machine sends
    /// for a wrong code, a Deny or a cancelled request carries it.
    #[test]
    fn nothing_before_allow_reveals_the_session_id() {
        let mut sent: Vec<Signal> = Vec::new();
        let mut keep = |acts: Vec<Action>| {
            for a in acts {
                if let Action::Send(m) = a {
                    sent.push(m);
                }
            }
        };
        let (mut st, code) = registered();
        let needle = *st.session_key().public().as_bytes();
        // A wrong code.
        let other = if code.secret == *b"2222" { *b"3333" } else { *b"2222" };
        let (_, first, after) = exchange_from(&mut st, SessionCode { id: code.id, secret: other }, 1, SecretKey::generate().public());
        keep(first);
        keep(after);
        // Same code, a request that gets cancelled.
        let (_, first, after) = exchange_from(&mut st, code, 2, SecretKey::generate().public());
        keep(first);
        keep(after);
        keep(on_signal(&mut st, Signal::Cancelled { req: 2 }));
        // And one the user denies (main.rs sends an empty Answer).
        let (_, first, after) = exchange_from(&mut st, code, 3, SecretKey::generate().public());
        keep(first);
        keep(after);
        assert!(!sent.is_empty());
        for m in &sent {
            assert!(!encode(m).windows(32).any(|w| w == needle), "{m:?} carries the session ID");
            assert!(!matches!(m, Signal::Answer { addr, .. } if !addr.is_empty()), "{m:?}");
        }
    }
}
