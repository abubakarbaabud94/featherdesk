//! The client's side of the server conversation, as a pure state machine:
//! signals in, actions out. The request is shown only after the PAKE.

use featherdesk_net::{ClientPending, Identity, PakeKeys, Secret, client_respond};
use featherdesk_proto::{Profile, SessionCode, Signal};

#[derive(Debug)]
pub enum Action {
    Send(Signal),
    ShowCode(SessionCode),
    ShowRequest { req: u64, controller: Profile },
    CloseRequest,
    /// Ask the server for a new ID (the secret and certificate change too).
    NewCode,
}

/// A request whose PAKE succeeded, waiting for Allow / Deny / Report.
pub struct Approved {
    pub req: u64,
    pub keys: PakeKeys,
    pub controller: Profile,
}

pub struct ClientState {
    code: Option<SessionCode>,
    /// The certificate the controller will pin; new with every code.
    identity: Identity,
    pending: Option<(u64, ClientPending, Profile)>,
    approved: Option<Approved>,
}

impl ClientState {
    pub fn new() -> ClientState {
        ClientState { code: None, identity: Identity::generate(), pending: None, approved: None }
    }

    #[cfg(test)]
    pub fn code(&self) -> Option<SessionCode> {
        self.code
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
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
            st.identity = Identity::generate();
            st.pending = None;
            st.approved = None;
            vec![Action::ShowCode(code)]
        }
        Signal::Request { req, pake, controller } => {
            let Some(code) = st.code else { return vec![Action::Send(Signal::Abandon { req })] };
            if st.pending.is_some() || st.approved.is_some() {
                // The server allows one request at a time; ignore a stray one.
                return vec![];
            }
            match client_respond(&code, &pake, &st.identity.fingerprint()) {
                Ok((pending, msg_b, confirm)) => {
                    st.pending = Some((req, pending, controller));
                    vec![Action::Send(Signal::PakeReply { req, pake: msg_b, confirm, fingerprint: st.identity.fingerprint().0 })]
                }
                Err(_) => vec![Action::Send(Signal::Abandon { req }), Action::NewCode],
            }
        }
        Signal::PakeConfirm { req, confirm } => {
            let Some((r, pending, controller)) = st.pending.take() else { return vec![] };
            if r != req {
                st.pending = Some((r, pending, controller));
                return vec![];
            }
            match pending.verify(&confirm) {
                Ok(keys) => {
                    st.approved = Some(Approved { req, keys, controller: controller.clone() });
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
    use featherdesk_net::{ControllerPake, Fingerprint};
    use featherdesk_proto::{Profile, SECRET_ALPHABET, SessionCode, Signal};

    fn profile() -> Profile {
        Profile { github_id: 1, login: "helper".into(), name: None, account_age_days: 400, avatar_png: vec![] }
    }

    fn registered() -> (ClientState, SessionCode) {
        let mut st = ClientState::new();
        let acts = on_signal(&mut st, Signal::Registered { id: 123_456_789 });
        let [Action::ShowCode(code)] = acts.as_slice() else { panic!("expected ShowCode, got {acts:?}") };
        (st, *code)
    }

    /// Runs the controller side against the state machine up to its confirmation.
    fn exchange(st: &mut ClientState, ctl_code: SessionCode) -> (u64, Vec<Action>) {
        let (pake, msg_a) = ControllerPake::start(&ctl_code);
        let acts = on_signal(st, Signal::Request { req: 7, pake: msg_a, controller: profile() });
        let [Action::Send(Signal::PakeReply { req: 7, pake: b, confirm, fingerprint })] = acts.as_slice() else {
            panic!("expected only PakeReply, got {acts:?}")
        };
        let confirm_a = match pake.finish(b, confirm, &Fingerprint(*fingerprint)) {
            Ok((_, c)) => c,
            Err(_) => [0; 32], // a controller with the wrong code cannot confirm
        };
        (7, on_signal(st, Signal::PakeConfirm { req: 7, confirm: confirm_a }))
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
        let (req, acts) = exchange(&mut st, code);
        assert!(matches!(acts.as_slice(), [Action::ShowRequest { req: r, controller }] if *r == req && controller.login == "helper"));
        assert!(st.approved(req).is_some());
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
        let acts = on_signal(&mut st, Signal::Request { req: 9, pake: vec![1, 2, 3], controller: profile() });
        assert!(matches!(acts.as_slice(), [Action::Send(Signal::Abandon { req: 9 }), Action::NewCode]), "{acts:?}");
    }
}
