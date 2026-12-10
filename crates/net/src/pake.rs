//! SPAKE2 on the session code. The server relays these messages but cannot
//! learn the code's secret or guess it offline. The confirmations bind the
//! controller's iroh ID (as the server reported it to the client), and the
//! client commits to its fresh session ID without revealing it: the client
//! sends that ID only after Allow, and the controller checks it against the
//! commitment, so the server cannot swap in another client.

use featherdesk_proto::SessionCode;
use iroh::EndpointId;
use ring::hmac;
use spake2::{Ed25519Group, Identity as PakeId, Password, Spake2};

use crate::Secret;

const ID_CONTROLLER: &[u8] = b"featherdesk controller";
const ID_CLIENT: &[u8] = b"featherdesk client";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PakeError {
    /// The two sides used different codes (or someone in between changed a message).
    WrongCode,
    /// A PAKE message was not valid.
    Malformed,
}

/// What both sides know after a successful PAKE.
pub struct PakeKeys {
    /// Sent by the controller in `Message::Auth` on the session.
    pub auth: Secret,
    key: Key,
}

impl PakeKeys {
    /// Controller: is `session_id` (sent after Allow) the one the client
    /// committed to in its PAKE reply?
    pub fn check_client(&self, session_id: &EndpointId, commit: &[u8; 32]) -> Result<(), PakeError> {
        self.key.check(CLIENT_COMMIT, Some(session_id), commit)
    }
}

fn password(code: &SessionCode) -> Password {
    Password::new(format!("{:09}:{}", code.id, code.secret_str()).as_bytes())
}

struct Key(hmac::Key);

impl Key {
    fn new(k: &[u8]) -> Key {
        Key(hmac::Key::new(hmac::HMAC_SHA256, k))
    }

    fn msg(label: &[u8], id: Option<&EndpointId>) -> Vec<u8> {
        let mut m = label.to_vec();
        if let Some(id) = id {
            m.extend_from_slice(id.as_bytes());
        }
        m
    }

    fn tag(&self, label: &[u8], id: Option<&EndpointId>) -> [u8; 32] {
        hmac::sign(&self.0, &Key::msg(label, id)).as_ref().try_into().expect("HMAC-SHA256 is 32 bytes")
    }

    fn check(&self, label: &[u8], id: Option<&EndpointId>, tag: &[u8; 32]) -> Result<(), PakeError> {
        hmac::verify(&self.0, &Key::msg(label, id), tag).map_err(|_| PakeError::WrongCode)
    }

    fn keys(self) -> PakeKeys {
        let t = self.tag(b"fd session auth", None);
        PakeKeys { auth: Secret(t[..16].try_into().unwrap()), key: self }
    }
}

const CLIENT_CONFIRM: &[u8] = b"fd client confirm";
const CONTROLLER_CONFIRM: &[u8] = b"fd controller confirm";
const CLIENT_COMMIT: &[u8] = b"fd client id commit";

/// The controller's half (SPAKE2 side A).
pub struct ControllerPake(Spake2<Ed25519Group>);

impl ControllerPake {
    /// Starts the exchange; send the returned message to the client.
    pub fn start(code: &SessionCode) -> (ControllerPake, Vec<u8>) {
        let (s, msg) = Spake2::<Ed25519Group>::start_a(&password(code), &PakeId::new(ID_CONTROLLER), &PakeId::new(ID_CLIENT));
        (ControllerPake(s), msg)
    }

    /// Checks the client's answer; on success returns the keys and the
    /// confirmation to send back, which binds `own_id`, the ID this
    /// controller dials from.
    pub fn finish(self, client_pake: &[u8], client_confirm: &[u8; 32], own_id: &EndpointId) -> Result<(PakeKeys, [u8; 32]), PakeError> {
        let k = Key::new(&self.0.finish(client_pake).map_err(|_| PakeError::Malformed)?);
        k.check(CLIENT_CONFIRM, None, client_confirm)?;
        let confirm = k.tag(CONTROLLER_CONFIRM, Some(own_id));
        Ok((k.keys(), confirm))
    }
}

/// The client between its answer and the controller's confirmation.
pub struct ClientPending {
    key: Key,
}

/// The client's half (SPAKE2 side B): answers the controller's message.
/// Returns the pending state, the client's message, its confirmation and
/// its commitment to `session_id` (which it reveals only after Allow).
pub fn client_respond(
    code: &SessionCode,
    controller_pake: &[u8],
    session_id: &EndpointId,
) -> Result<(ClientPending, Vec<u8>, [u8; 32], [u8; 32]), PakeError> {
    let (s, msg) = Spake2::<Ed25519Group>::start_b(&password(code), &PakeId::new(ID_CONTROLLER), &PakeId::new(ID_CLIENT));
    let key = Key::new(&s.finish(controller_pake).map_err(|_| PakeError::Malformed)?);
    let confirm = key.tag(CLIENT_CONFIRM, None);
    let commit = key.tag(CLIENT_COMMIT, Some(session_id));
    Ok((ClientPending { key }, msg, confirm, commit))
}

impl ClientPending {
    /// Only after this succeeds may the client show the request.
    /// `controller_id` is the ID the server says the controller dials from:
    /// the confirmation proves the controller vouches for it.
    pub fn verify(self, controller_id: &EndpointId, controller_confirm: &[u8; 32]) -> Result<PakeKeys, PakeError> {
        self.key.check(CONTROLLER_CONFIRM, Some(controller_id), controller_confirm)?;
        Ok(self.key.keys())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_proto::{Signal, SessionCode, encode};
    use iroh::SecretKey;

    fn code(secret: &[u8; 4]) -> SessionCode {
        SessionCode { id: 123_456_789, secret: *secret }
    }

    fn id() -> EndpointId {
        SecretKey::generate().public()
    }

    #[test]
    fn right_code_confirms_both_ways_and_commit_checks() {
        let (ctl_id, session_id) = (id(), id());
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (pending, msg_b, confirm, commit) = client_respond(&code(b"K7QX"), &msg_a, &session_id).unwrap();
        let (ctl_keys, ctl_confirm) = ctl.finish(&msg_b, &confirm, &ctl_id).unwrap();
        let client_keys = pending.verify(&ctl_id, &ctl_confirm).unwrap();
        assert_eq!(ctl_keys.check_client(&session_id, &commit), Ok(()));
        assert_eq!(ctl_keys.auth, client_keys.auth);
    }

    #[test]
    fn wrong_code_fails_at_controller() {
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (_pending, msg_b, confirm, _commit) = client_respond(&code(b"K7QY"), &msg_a, &id()).unwrap();
        assert_eq!(ctl.finish(&msg_b, &confirm, &id()).err(), Some(PakeError::WrongCode));
    }

    #[test]
    fn swapped_controller_id_fails_at_client() {
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (pending, msg_b, confirm, _commit) = client_respond(&code(b"K7QX"), &msg_a, &id()).unwrap();
        let (_keys, ctl_confirm) = ctl.finish(&msg_b, &confirm, &id()).unwrap();
        assert_eq!(pending.verify(&id(), &ctl_confirm).err(), Some(PakeError::WrongCode));
    }

    #[test]
    fn swapped_session_id_fails_commit() {
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (_pending, msg_b, confirm, commit) = client_respond(&code(b"K7QX"), &msg_a, &id()).unwrap();
        let (keys, _ctl_confirm) = ctl.finish(&msg_b, &confirm, &id()).unwrap();
        assert_eq!(keys.check_client(&id(), &commit), Err(PakeError::WrongCode));
    }

    #[test]
    fn reply_does_not_contain_session_id() {
        let session_id = id();
        let (_ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (_pending, msg_b, confirm, commit) = client_respond(&code(b"K7QX"), &msg_a, &session_id).unwrap();
        let reply = encode(&Signal::PakeReply { req: 7, pake: msg_b, confirm, commit });
        let needle = session_id.as_bytes();
        assert!(!reply.windows(32).any(|w| w == needle), "the reply carries the session ID");
        assert_ne!(&confirm, needle);
        assert_ne!(&commit, needle);
    }

    #[test]
    fn client_rejects_bad_controller_confirm() {
        let (_ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (pending, _msg_b, _confirm, _commit) = client_respond(&code(b"K7QX"), &msg_a, &id()).unwrap();
        assert_eq!(pending.verify(&id(), &[0; 32]).err(), Some(PakeError::WrongCode));
    }

    #[test]
    fn garbage_pake_is_malformed() {
        assert_eq!(client_respond(&code(b"K7QX"), &[1, 2, 3], &id()).err(), Some(PakeError::Malformed));
    }
}
