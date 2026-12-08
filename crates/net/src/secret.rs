//! A one-time session secret: shown by the client next to its fingerprint,
//! sent by the controller first. Without it nobody who merely reaches the
//! client's port can control the PC. (Plan 3 replaces it with a PAKE.)

use std::fmt;
use std::str::FromStr;

use ring::rand::{SecureRandom, SystemRandom};

#[derive(Clone, Copy, Debug)]
pub struct Secret(pub [u8; 16]);

impl Secret {
    pub fn generate() -> Secret {
        let mut b = [0u8; 16];
        SystemRandom::new().fill(&mut b).expect("the OS random source works");
        Secret(b)
    }

    /// Constant-time comparison.
    pub fn matches(&self, other: &[u8; 16]) -> bool {
        self.0.iter().zip(other).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Secret) -> bool {
        self.matches(&other.0)
    }
}
impl Eq for Secret {}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

#[derive(thiserror::Error, Debug)]
#[error("a secret is 32 hex characters")]
pub struct BadSecret;

impl FromStr for Secret {
    type Err = BadSecret;
    fn from_str(s: &str) -> Result<Secret, BadSecret> {
        if s.len() != 32 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(BadSecret);
        }
        let mut b = [0u8; 16];
        for (i, out) in b.iter_mut().enumerate() {
            *out = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| BadSecret)?;
        }
        Ok(Secret(b))
    }
}
