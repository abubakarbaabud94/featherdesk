//! Session codes: `123 456 789 · K7QX`. The 9-digit ID comes from the server;
//! the 4-character secret is made by the client and never reaches the server.

use std::fmt;
use std::str::FromStr;

/// Characters of the secret part: no 0/1/I/O, so it reads well over the phone.
pub const SECRET_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// True for the 9-digit IDs the server hands out.
pub fn is_valid_id(id: u32) -> bool {
    (100_000_000..=999_999_999).contains(&id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionCode {
    pub id: u32,
    /// ASCII characters from `SECRET_ALPHABET`.
    pub secret: [u8; 4],
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadCode;

impl fmt::Display for BadCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a code is 9 digits and 4 letters, like 123 456 789 · K7QX")
    }
}

impl std::error::Error for BadCode {}

impl SessionCode {
    /// A new secret from random bytes (pass a CSPRNG).
    pub fn new_secret(mut rng: impl FnMut() -> u8) -> [u8; 4] {
        std::array::from_fn(|_| SECRET_ALPHABET[(rng() % 32) as usize])
    }

    pub fn secret_str(&self) -> &str {
        std::str::from_utf8(&self.secret).expect("secret is ASCII")
    }
}

impl fmt::Display for SessionCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = self.id;
        write!(f, "{:03} {:03} {:03} · {}", id / 1_000_000, id / 1_000 % 1_000, id % 1_000, self.secret_str())
    }
}

impl FromStr for SessionCode {
    type Err = BadCode;

    fn from_str(s: &str) -> Result<SessionCode, BadCode> {
        let chars: Vec<u8> = s.bytes().filter(u8::is_ascii_alphanumeric).map(|b| b.to_ascii_uppercase()).collect();
        if chars.len() != 13 || !chars[..9].iter().all(u8::is_ascii_digit) {
            return Err(BadCode);
        }
        let id: u32 = std::str::from_utf8(&chars[..9]).unwrap().parse().map_err(|_| BadCode)?;
        if !is_valid_id(id) || !chars[9..].iter().all(|c| SECRET_ALPHABET.contains(c)) {
            return Err(BadCode);
        }
        Ok(SessionCode { id, secret: chars[9..].try_into().unwrap() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_displays_grouped() {
        let c = SessionCode { id: 123_456_789, secret: *b"K7QX" };
        assert_eq!(c.to_string(), "123 456 789 · K7QX");
    }

    #[test]
    fn code_parses_loose_input() {
        for s in ["123 456 789 · K7QX", "123456789k7qx", "123-456-789 k7qx", " 123.456.789  K7QX "] {
            assert_eq!(s.parse::<SessionCode>(), Ok(SessionCode { id: 123_456_789, secret: *b"K7QX" }), "{s}");
        }
    }

    #[test]
    fn code_rejects_bad_input() {
        for s in ["", "12345678K7QX", "1234567890K7QX", "123456789K7Q", "123456789K7Q0", "099999999K7QX"] {
            assert!(s.parse::<SessionCode>().is_err(), "{s}");
        }
    }

    #[test]
    fn secret_uses_alphabet_only() {
        let mut n = 0u8;
        let s = SessionCode::new_secret(|| {
            n = n.wrapping_add(77);
            n
        });
        assert!(s.iter().all(|c| SECRET_ALPHABET.contains(c)));
    }
}
