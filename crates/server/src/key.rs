//! The server's iroh secret key, kept in a file as 64 hex characters.

use std::path::Path;

use anyhow::{Context, bail};
use featherdesk_net::SecretKey;

/// Loads the key at `path`, creating it if the file does not exist. Any
/// other problem (unreadable, not 64 hex characters) is an error and the
/// file is left alone: a new key would be a new server ID.
pub fn load_or_create_key(path: &Path) -> anyhow::Result<SecretKey> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(text.trim()).with_context(|| format!("{} is not a featherdesk server key (64 hex characters)", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            let hex: String = key.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
            std::fs::write(path, hex + "\n").with_context(|| format!("cannot write {}", path.display()))?;
            // On stdout, not only the log: a new key is a new server ID, and
            // apps built for an earlier one will not find this server.
            println!("created a NEW server key in {} (a new server ID: apps built for another ID will not connect)", path.display());
            Ok(key)
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn parse(s: &str) -> anyhow::Result<SecretKey> {
    if s.len() != 64 || !s.is_ascii() {
        bail!("wrong length");
    }
    let mut b = [0u8; 32];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)?;
    }
    Ok(SecretKey::from_bytes(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("featherdesk-key-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn key_file_is_created_then_reused() {
        let p = temp("reuse");
        let a = load_or_create_key(&p).unwrap();
        let b = load_or_create_key(&p).unwrap();
        assert_eq!(a.public(), b.public());
        assert_eq!(std::fs::read_to_string(&p).unwrap().trim().len(), 64);
        let _ = std::fs::remove_file(&p);
    }

    /// Review Focus 2.
    #[test]
    fn corrupt_key_file_is_an_error() {
        let p = temp("corrupt");
        std::fs::write(&p, "zz").unwrap();
        assert!(load_or_create_key(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "zz");
        std::fs::write(&p, "z".repeat(64)).unwrap();
        assert!(load_or_create_key(&p).is_err());
        let _ = std::fs::remove_file(&p);
    }
}
