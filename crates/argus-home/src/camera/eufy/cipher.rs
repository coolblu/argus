//! The encryption eufy's servers expect around every request, on top of TLS.
//! Values and steps follow the Apache-2.0 eufy-sdk client.
use super::{Fault, Result, UNAVAILABLE};
use aws_lc_rs::{
    agreement::{ECDH_P256, PrivateKey, UnparsedPublicKey, agree},
    cipher::{
        AES_128, AES_256, Algorithm, DecryptionContext, EncryptionContext,
        PaddedBlockDecryptingKey, PaddedBlockEncryptingKey, UnboundCipherKey,
    },
    hmac,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};
use std::fmt::Write;
use zeroize::Zeroizing;

/// Published in eufy's own app. It identifies the app, not an account.
pub(super) const APP_KEY: &str = "2500a7d5617812f9d52515b2c8f20a3d";
/// eufy's public key for passwords.
pub(super) const PASSWORD_KEY: &str = concat!(
    "04c5c00c4f8d1197cc7c3167c52bf7acb054d722f0ef08dcd7e0883236e0d72a38",
    "68d9750cb47fa4619248f3d83f0f662671dadc6e2d31c2f41db0161651c7c076"
);
const REFUSED: Fault = UNAVAILABLE;

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a string cannot fail.
        let _infallible = write!(text, "{byte:02x}");
        text
    })
}

pub(super) fn unhex(text: &str) -> Result<Zeroizing<Vec<u8>>> {
    let digit = |b: u8| char::from(b).to_digit(16);
    let bytes = text
        .as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [a, b] => u8::try_from(digit(*a)? << 4 | digit(*b)?).ok(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>();
    bytes.map(Zeroizing::new).ok_or(REFUSED)
}

fn encrypt(kind: &'static Algorithm, key: &[u8], iv: [u8; 16], text: &[u8]) -> Result<Vec<u8>> {
    let mut data = text.to_vec();
    UnboundCipherKey::new(kind, key)
        .and_then(PaddedBlockEncryptingKey::cbc_pkcs7)
        .and_then(|k| k.less_safe_encrypt(&mut data, EncryptionContext::Iv128(iv.into())))
        .map_err(|_| REFUSED)?;
    Ok(data)
}

/// Encrypt under a 16-byte key written as hex.
pub(super) fn seal(key: &str, text: &[u8]) -> Result<String> {
    let mut iv = [0u8; 16];
    getrandom::getrandom(&mut iv).map_err(|_| REFUSED)?;
    let body = encrypt(&AES_128, &unhex(key)?, iv, text)?;
    Ok(STANDARD.encode([&iv[..], &body].concat()))
}

pub(super) fn open(key: &str, sealed: &str) -> Result<Zeroizing<Vec<u8>>> {
    let mut data = Zeroizing::new(STANDARD.decode(sealed).map_err(|_| REFUSED)?);
    let (iv, body) = data.split_first_chunk_mut::<16>().ok_or(REFUSED)?;
    let context = DecryptionContext::Iv128((*iv).into());
    let text = UnboundCipherKey::new(&AES_128, &unhex(key)?)
        .and_then(PaddedBlockDecryptingKey::cbc_pkcs7)
        .and_then(|k| k.decrypt(body, context).map(|text| text.to_vec()))
        .map_err(|_| REFUSED)?;
    Ok(Zeroizing::new(text))
}

fn stamp(parts: &[&str]) -> String {
    parts.join("+")
}

/// eufy signs with the key's hex letters rather than its bytes.
pub(super) fn sign(key: &str, parts: &[&str]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    hex(hmac::sign(&key, stamp(parts).as_bytes()).as_ref())
}

pub(super) fn signed(key: &str, parts: &[&str], signature: &str) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    unhex(signature).is_ok_and(|given| hmac::verify(&key, stamp(parts).as_bytes(), &given).is_ok())
}

/// eufy's name for an account in request headers.
pub(super) fn account_tag(user: &str) -> String {
    hex(&Md5::digest(user.as_bytes()))
}

/// Half of a key agreement. The other half comes from the server.
pub(super) struct Half {
    private: PrivateKey,
    pub(super) public: String,
}

impl Half {
    pub(super) fn new() -> Result<Self> {
        let private = PrivateKey::generate(&ECDH_P256).map_err(|_| REFUSED)?;
        let public = private.compute_public_key().map_err(|_| REFUSED)?;
        Ok(Self {
            public: hex(public.as_ref()),
            private,
        })
    }

    fn secret(&self, peer: &str) -> Result<Zeroizing<Vec<u8>>> {
        let peer = UnparsedPublicKey::new(&ECDH_P256, unhex(peer)?.to_vec());
        agree(&self.private, peer, REFUSED, |secret| {
            Ok(Zeroizing::new(secret.to_vec()))
        })
    }

    /// The 16-byte key, as hex, that protects later requests.
    pub(super) fn share(&self, peer: &str) -> Result<Zeroizing<String>> {
        let secret = self.secret(peer)?;
        Ok(Zeroizing::new(hex(secret.get(..16).ok_or(REFUSED)?)))
    }
}

/// A password only `recipient` can read, and the public key it needs to do so.
pub(super) fn lock(password: &str, recipient: &str) -> Result<(String, String)> {
    let half = Half::new()?;
    let secret = half.secret(recipient)?;
    let iv = *secret.first_chunk::<16>().ok_or(REFUSED)?;
    let locked = encrypt(&AES_256, &secret, iv, password.as_bytes())?;
    Ok((half.public, STANDARD.encode(locked)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// eufy-sdk's published vector, `src/core/__tests__/vector.json`.
    #[test]
    fn requests_match_the_published_vector() -> Result<()> {
        let key = "0123456789abcdef0123456789abcdef";
        let body = concat!(
            "Dw4NDAsKCQgHBgUEAwIBAON7nAdtN7DzIooLLHfGyy/gYJMK1jWa/qbASxRBJcl6",
            "Hw62mx/9J0Bw1nLTUhsURA=="
        );
        let parts = ["1700000000", "00112233445566778899aabbccddeeff", body];
        let signature = "9860cd44b02b7b68e7feb1ea128e87c8304982b3de1250a5b49c0fda96f0ba10";
        assert_eq!(
            &open(key, body)?[..],
            br#"{"example":"synthetic-test-vector","n":42}"#
        );
        assert_eq!(sign(key, &parts), signature);
        assert!(signed(key, &parts, signature));
        assert!(!signed(key, &parts[..2], signature));
        assert_eq!(account_tag("abc"), "900150983cd24fb0d6963f7d28e17f72");
        Ok(())
    }

    #[test]
    fn sealed_text_is_fresh_each_time_and_damage_is_refused() -> Result<()> {
        let sealed = seal(APP_KEY, b"private")?;
        assert_ne!(sealed, seal(APP_KEY, b"private")?);
        assert_eq!(&open(APP_KEY, &sealed)?[..], b"private");
        for damaged in ["", "AAAA", "not base64", &sealed[..24]] {
            assert!(open(APP_KEY, damaged).is_err());
        }
        for odd in ["0", "zz", "0é"] {
            assert!(unhex(odd).is_err());
        }
        Ok(())
    }

    #[test]
    fn only_the_recipient_can_unlock_a_password() -> Result<()> {
        let recipient = Half::new()?;
        let (public, locked) = lock("synthetic secret", &recipient.public)?;
        let secret = recipient.secret(&public)?;
        let iv = *secret.first_chunk::<16>().ok_or(REFUSED)?;
        let again = encrypt(&AES_256, &secret, iv, b"synthetic secret")?;
        assert_eq!(STANDARD.encode(again), locked);
        assert_ne!(lock("synthetic secret", &recipient.public)?.1, locked);
        assert_eq!(unhex(PASSWORD_KEY)?.len(), 65);
        lock("synthetic secret", PASSWORD_KEY).map(drop)
    }
}
