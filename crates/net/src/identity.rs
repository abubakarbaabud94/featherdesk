use std::fmt;
use std::str::FromStr;

use sha2::{Digest, Sha256};

/// A self-signed certificate and its private key. The client presents it; the
/// controller pins its SHA-256 fingerprint instead of trusting any CA.
pub struct Identity {
    pub(crate) cert_der: Vec<u8>,
    pub(crate) key_der: Vec<u8>,
}

impl Identity {
    pub fn generate() -> Identity {
        let ck = rcgen::generate_simple_self_signed(vec!["featherdesk".to_string()])
            .expect("self-signed certificate generation cannot fail with a fixed SAN");
        Identity { cert_der: ck.cert.der().to_vec(), key_der: ck.signing_key.serialize_der() }
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.cert_der)
    }

    /// The certificate and key as PEM text (a CERTIFICATE and a PRIVATE KEY
    /// block), for a server that keeps its identity across restarts.
    pub fn to_pem(&self) -> String {
        pem::encode_many(&[
            pem::Pem::new("CERTIFICATE", self.cert_der.clone()),
            pem::Pem::new("PRIVATE KEY", self.key_der.clone()),
        ])
    }

    pub fn from_pem(text: &str) -> Result<Identity, crate::NetError> {
        let blocks = pem::parse_many(text).map_err(crate::other)?;
        let find = |tag: &str| blocks.iter().find(|b| b.tag() == tag).map(|b| b.contents().to_vec());
        match (find("CERTIFICATE"), find("PRIVATE KEY")) {
            (Some(cert_der), Some(key_der)) => Ok(Identity { cert_der, key_der }),
            _ => Err(crate::NetError::Other("identity file needs a CERTIFICATE and a PRIVATE KEY".into())),
        }
    }
}

/// SHA-256 of an end-entity certificate's DER bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    pub fn of(cert_der: &[u8]) -> Fingerprint {
        Fingerprint(Sha256::digest(cert_der).into())
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub struct BadFingerprint;

impl fmt::Display for BadFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("fingerprint must be 64 hex characters")
    }
}

impl std::error::Error for BadFingerprint {}

impl FromStr for Fingerprint {
    type Err = BadFingerprint;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != 64 || !s.is_ascii() {
            return Err(BadFingerprint);
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| BadFingerprint)?;
        }
        Ok(Fingerprint(out))
    }
}

#[cfg(test)]
mod pem_tests {
    use super::*;

    #[test]
    fn identity_pem_roundtrip() {
        let id = Identity::generate();
        let back = Identity::from_pem(&id.to_pem()).unwrap();
        assert_eq!(back.fingerprint(), id.fingerprint());
        assert!(Identity::from_pem("not a pem file").is_err());
    }
}
