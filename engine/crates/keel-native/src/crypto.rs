//! Hashes, message authentication, randomness, authenticated encryption, password-based keys and
//! signatures, all from `ring`.

use crate::*;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::KeyPair;
use ring::{aead, digest, hmac, pbkdf2, signature};
use std::num::NonZeroU32;

/// 0 SHA-256, 1 SHA-384, 2 SHA-512, 3 SHA-1 (only for protocols that require it).
fn algorithms(id: i64) -> Result<(&'static digest::Algorithm, hmac::Algorithm), String> {
    Ok(match id {
        0 => (&digest::SHA256, hmac::HMAC_SHA256),
        1 => (&digest::SHA384, hmac::HMAC_SHA384),
        2 => (&digest::SHA512, hmac::HMAC_SHA512),
        3 => (&digest::SHA1_FOR_LEGACY_USE_ONLY, hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY),
        _ => return Err("unknown hash".into()),
    })
}

fn random(len: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0; len];
    SystemRandom::new().fill(&mut out).map_err(|_| "the system gave no randomness".to_string())?;
    Ok(out)
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_digest(hash: i64, data: *const u8, len: i64) -> i64 {
    bytes(|| Ok(digest::digest(algorithms(hash)?.0, slice(data, len)).as_ref().to_vec()))
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_hmac(hash: i64, key: *const u8, key_len: i64, data: *const u8, len: i64) -> i64 {
    bytes(|| {
        let key = hmac::Key::new(algorithms(hash)?.1, slice(key, key_len));
        Ok(hmac::sign(&key, slice(data, len)).as_ref().to_vec())
    })
}

/// 1 when `tag` authenticates `data`, 0 otherwise, in constant time.
#[no_mangle]
pub unsafe extern "C" fn keel_crypto_hmac_verify(hash: i64, key: *const u8, key_len: i64, data: *const u8, len: i64, tag: *const u8, tag_len: i64) -> i64 {
    number(|| {
        let key = hmac::Key::new(algorithms(hash)?.1, slice(key, key_len));
        Ok(hmac::verify(&key, slice(data, len), slice(tag, tag_len)).is_ok() as i64)
    })
}

#[no_mangle]
pub extern "C" fn keel_crypto_random(len: i64) -> i64 {
    bytes(|| {
        if !(0..=1 << 24).contains(&len) {
            return Err("between 0 and 16 MiB of randomness at a time".into());
        }
        random(len as usize)
    })
}

fn aead_key(key: &[u8]) -> Result<aead::LessSafeKey, String> {
    let algorithm = match key.len() {
        16 => &aead::AES_128_GCM,
        32 => &aead::AES_256_GCM,
        _ => return Err("an AES key is 16 or 32 bytes".into()),
    };
    aead::UnboundKey::new(algorithm, key).map(aead::LessSafeKey::new).map_err(|_| "bad key".into())
}

/// AES-GCM with a fresh random nonce: the result is nonce (12 bytes), ciphertext, tag (16).
#[no_mangle]
pub unsafe extern "C" fn keel_crypto_seal(key: *const u8, key_len: i64, data: *const u8, len: i64, context: *const u8, context_len: i64) -> i64 {
    bytes(|| {
        let key = aead_key(slice(key, key_len))?;
        let mut out = random(aead::NONCE_LEN)?;
        let nonce = aead::Nonce::try_assume_unique_for_key(&out).map_err(|_| "bad nonce".to_string())?;
        let mut body = slice(data, len).to_vec();
        key.seal_in_place_append_tag(nonce, aead::Aad::from(slice(context, context_len)), &mut body).map_err(|_| "encryption failed".to_string())?;
        out.extend(body);
        Ok(out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_open(key: *const u8, key_len: i64, data: *const u8, len: i64, context: *const u8, context_len: i64) -> i64 {
    bytes(|| {
        let key = aead_key(slice(key, key_len))?;
        let data = slice(data, len);
        let wrong = || "wrong key or context, or the data was changed".to_string();
        if data.len() < aead::NONCE_LEN {
            return Err(wrong());
        }
        let (nonce, body) = data.split_at(aead::NONCE_LEN);
        let nonce = aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| wrong())?;
        let mut body = body.to_vec();
        let plain = key.open_in_place(nonce, aead::Aad::from(slice(context, context_len)), &mut body).map_err(|_| wrong())?;
        Ok(plain.to_vec())
    })
}

/// PBKDF2 with HMAC-SHA-256.
#[no_mangle]
pub unsafe extern "C" fn keel_crypto_pbkdf2(password: *const u8, password_len: i64, salt: *const u8, salt_len: i64, rounds: i64, len: i64) -> i64 {
    bytes(|| {
        let rounds = u32::try_from(rounds).ok().and_then(NonZeroU32::new).ok_or("rounds must be positive")?;
        if !(1..=1024).contains(&len) {
            return Err("derive between 1 and 1024 bytes".into());
        }
        let mut out = vec![0; len as usize];
        pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, slice(salt, salt_len), slice(password, password_len), &mut out);
        Ok(out)
    })
}

/// A new Ed25519 private key, as PKCS#8.
#[no_mangle]
pub extern "C" fn keel_crypto_ed25519_generate() -> i64 {
    bytes(|| {
        signature::Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map(|k| k.as_ref().to_vec()).map_err(|_| "key generation failed".into())
    })
}

unsafe fn key_pair(private: *const u8, len: i64) -> Result<signature::Ed25519KeyPair, String> {
    signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(slice(private, len)).map_err(|_| "not an Ed25519 private key".into())
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_ed25519_public(private: *const u8, len: i64) -> i64 {
    bytes(|| Ok(key_pair(private, len)?.public_key().as_ref().to_vec()))
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_ed25519_sign(private: *const u8, key_len: i64, data: *const u8, len: i64) -> i64 {
    bytes(|| Ok(key_pair(private, key_len)?.sign(slice(data, len)).as_ref().to_vec()))
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_ed25519_verify(public: *const u8, key_len: i64, data: *const u8, len: i64, sig: *const u8, sig_len: i64) -> i64 {
    number(|| {
        let key = signature::UnparsedPublicKey::new(&signature::ED25519, slice(public, key_len));
        Ok(key.verify(slice(data, len), slice(sig, sig_len)).is_ok() as i64)
    })
}

/// The hex checksum of a file, read in pieces. `algorithm` as in [`algorithms`], or 4 for CRC-32.
pub(crate) fn file_checksum(algorithm: i64, path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut file = std::fs::File::open(path).map_err(fail)?;
    let mut sha = if algorithm == 4 { None } else { Some(digest::Context::new(algorithms(algorithm)?.0)) };
    let mut crc = flate2::Crc::new();
    let mut buf = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buf).map_err(fail)? {
            0 => break,
            n => match &mut sha {
                Some(sha) => sha.update(&buf[..n]),
                None => crc.update(&buf[..n]),
            },
        }
    }
    Ok(match sha {
        Some(sha) => sha.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect(),
        None => format!("{:08x}", crc.sum()),
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_crypto_checksum(algorithm: i64, path: *const c_char) -> i64 {
    bytes(|| Ok(file_checksum(algorithm, std::path::Path::new(text(path)?))?.into_bytes()))
}
