//! The only place Telchar uses the `pgp` crate (rPGP), and only to verify:
//! it reads one armored public key and one armored detached signature,
//! and checks the signature over some bytes with that key's primary key.
//! It never signs, decrypts or keeps a keyring (D114).

use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
use pgp::types::KeyDetails;

/// The most of an armored key or signature that is parsed.
const MAX_ARMOR: usize = 64 * 1024;

/// A public key read from armored text.
pub struct Key(SignedPublicKey);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({})", self.fingerprint())
    }
}

impl Key {
    /// Read an armored public key (`-----BEGIN PGP PUBLIC KEY BLOCK-----`).
    pub fn from_armored(text: &str) -> Result<Key, String> {
        if text.len() > MAX_ARMOR {
            return Err("the key is too large".into());
        }
        SignedPublicKey::from_string(text)
            .map(|(k, _)| Key(k))
            .map_err(|e| format!("the key could not be read: {e}"))
    }

    /// The primary key's fingerprint: upper-case hex, no spaces.
    pub fn fingerprint(&self) -> String {
        format!("{:X}", self.0.primary_key.fingerprint())
    }

    /// Whether `signature` (armored, detached) is this key's signature over
    /// `data`.
    pub fn verify(&self, data: &[u8], signature: &str) -> Result<(), String> {
        if signature.len() > MAX_ARMOR {
            return Err("the signature is too large".into());
        }
        let (sig, _) = DetachedSignature::from_string(signature)
            .map_err(|e| format!("the signature could not be read: {e}"))?;
        sig.verify(&self.0.primary_key, data)
            .map_err(|e| format!("the signature doesn't verify: {e}"))
    }
}

/// A fingerprint grouped as GnuPG shows it: ten groups of four, with two
/// spaces in the middle.
pub fn grouped(fingerprint: &str) -> String {
    let groups: Vec<String> = fingerprint
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    let half = groups.len() / 2;
    if groups.len() == 10 {
        format!("{}  {}", groups[..half].join(" "), groups[half..].join(" "))
    } else {
        groups.join(" ")
    }
}
