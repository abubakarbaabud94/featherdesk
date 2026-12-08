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
