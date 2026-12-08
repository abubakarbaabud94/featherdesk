//! SPAKE2 on the session code. The server relays these messages but cannot
//! learn the code's secret, guess it offline, or swap the client's certificate.

use featherdesk_proto::SessionCode;
use ring::hmac;
use spake2::{Ed25519Group, Identity as PakeId, Password, Spake2};

use crate::{Fingerprint, Secret};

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
    /// Sent by the controller in `Message::Auth` on the direct connection.
    pub auth: Secret,
}

fn password(code: &SessionCode) -> Password {
    Password::new(format!("{:09}:{}", code.id, code.secret_str()).as_bytes())
}

struct Key(hmac::Key);

impl Key {
    fn new(k: &[u8]) -> Key {
        Key(hmac::Key::new(hmac::HMAC_SHA256, k))
    }

    fn tag(&self, label: &[u8], fp: Option<&Fingerprint>) -> [u8; 32] {
        let mut ctx = hmac::Context::with_key(&self.0);
        ctx.update(label);
        if let Some(fp) = fp {
            ctx.update(&fp.0);
        }
        ctx.sign().as_ref().try_into().expect("HMAC-SHA256 is 32 bytes")
    }

    fn check(&self, label: &[u8], fp: &Fingerprint, tag: &[u8; 32]) -> Result<(), PakeError> {
        let mut msg = label.to_vec();
        msg.extend_from_slice(&fp.0);
        hmac::verify(&self.0, &msg, tag).map_err(|_| PakeError::WrongCode)
    }

    fn keys(&self) -> PakeKeys {
        let t = self.tag(b"fd session auth", None);
        PakeKeys { auth: Secret(t[..16].try_into().unwrap()) }
    }
}

const CLIENT_CONFIRM: &[u8] = b"fd client confirm";
const CONTROLLER_CONFIRM: &[u8] = b"fd controller confirm";

/// The controller's half (SPAKE2 side A).
pub struct ControllerPake(Spake2<Ed25519Group>);

impl ControllerPake {
    /// Starts the exchange; send the returned message to the client.
    pub fn start(code: &SessionCode) -> (ControllerPake, Vec<u8>) {
        let (s, msg) = Spake2::<Ed25519Group>::start_a(&password(code), &PakeId::new(ID_CONTROLLER), &PakeId::new(ID_CLIENT));
        (ControllerPake(s), msg)
    }

    /// Checks the client's answer; on success returns the keys and the
    /// confirmation to send back. `client_fp` is the certificate the client
    /// announced: a matching confirmation proves the client sent it.
    pub fn finish(
        self,
        client_pake: &[u8],
        client_confirm: &[u8; 32],
        client_fp: &Fingerprint,
    ) -> Result<(PakeKeys, [u8; 32]), PakeError> {
        let k = Key::new(&self.0.finish(client_pake).map_err(|_| PakeError::Malformed)?);
        k.check(CLIENT_CONFIRM, client_fp, client_confirm)?;
        Ok((k.keys(), k.tag(CONTROLLER_CONFIRM, Some(client_fp))))
    }
}

/// The client between its answer and the controller's confirmation.
pub struct ClientPending {
    key: Key,
    fp: Fingerprint,
}

/// The client's half (SPAKE2 side B): answers the controller's message.
/// Returns the pending state, the client's message and its confirmation.
pub fn client_respond(
    code: &SessionCode,
    controller_pake: &[u8],
    own_fp: &Fingerprint,
) -> Result<(ClientPending, Vec<u8>, [u8; 32]), PakeError> {
    let (s, msg) = Spake2::<Ed25519Group>::start_b(&password(code), &PakeId::new(ID_CONTROLLER), &PakeId::new(ID_CLIENT));
    let key = Key::new(&s.finish(controller_pake).map_err(|_| PakeError::Malformed)?);
    let confirm = key.tag(CLIENT_CONFIRM, Some(own_fp));
    Ok((ClientPending { key, fp: *own_fp }, msg, confirm))
}

impl ClientPending {
    /// Only after this succeeds may the client show the request.
    pub fn verify(self, controller_confirm: &[u8; 32]) -> Result<PakeKeys, PakeError> {
        self.key.check(CONTROLLER_CONFIRM, &self.fp, controller_confirm)?;
        Ok(self.key.keys())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_proto::SessionCode;

    fn code(secret: &[u8; 4]) -> SessionCode {
        SessionCode { id: 123_456_789, secret: *secret }
    }

    fn fp(b: u8) -> Fingerprint {
        Fingerprint([b; 32])
    }

    #[test]
    fn same_code_agrees() {
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (pending, msg_b, client_confirm) = client_respond(&code(b"K7QX"), &msg_a, &fp(1)).unwrap();
        let (ctl_keys, ctl_confirm) = ctl.finish(&msg_b, &client_confirm, &fp(1)).unwrap();
        let client_keys = pending.verify(&ctl_confirm).unwrap();
        assert_eq!(ctl_keys.auth, client_keys.auth);
    }

    #[test]
    fn wrong_secret_fails_confirmation() {
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (_pending, msg_b, client_confirm) = client_respond(&code(b"K7QY"), &msg_a, &fp(1)).unwrap();
        assert_eq!(ctl.finish(&msg_b, &client_confirm, &fp(1)).err(), Some(PakeError::WrongCode));
    }

    #[test]
    fn swapped_fingerprint_fails() {
        let (ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (_pending, msg_b, client_confirm) = client_respond(&code(b"K7QX"), &msg_a, &fp(1)).unwrap();
        assert_eq!(ctl.finish(&msg_b, &client_confirm, &fp(2)).err(), Some(PakeError::WrongCode));
    }

    #[test]
    fn client_rejects_bad_controller_confirm() {
        let (_ctl, msg_a) = ControllerPake::start(&code(b"K7QX"));
        let (pending, _msg_b, _confirm) = client_respond(&code(b"K7QX"), &msg_a, &fp(1)).unwrap();
        assert_eq!(pending.verify(&[0; 32]).err(), Some(PakeError::WrongCode));
    }

    #[test]
    fn garbage_pake_is_malformed() {
        assert_eq!(client_respond(&code(b"K7QX"), &[1, 2, 3], &fp(1)).err(), Some(PakeError::Malformed));
    }
}
