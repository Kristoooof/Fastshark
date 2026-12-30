//! What `crypto.subtle` needs. The ciphers themselves come from the library
//! that also protects the connections; here is how keys are written down
//! (DER), and what of the standard the library leaves out.
//!
//! Private keys are bytes in here: a number for curves, `RSAPrivateKey` for
//! RSA. Public keys are an uncompressed point, or `RSAPublicKey`.

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ParsedPublicKey, PrivateKey, agree};
use aws_lc_rs::cipher::{self, DecryptingKey, DecryptionContext, EncryptingKey, EncryptionContext, UnboundCipherKey};
use aws_lc_rs::cipher::{PaddedBlockDecryptingKey, PaddedBlockEncryptingKey};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::encoding::{AsBigEndian, AsDer, Curve25519SeedBin, EcPrivateKeyBin};
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{self, KeySize, OaepAlgorithm, OaepPrivateDecryptingKey, OaepPublicEncryptingKey};
use aws_lc_rs::rsa::{PrivateDecryptingKey, PublicEncryptingKey};
use aws_lc_rs::signature::{self, EcdsaCurve, EcdsaKeyPair, EcdsaSignatureFormat, EcdsaSigningAlgorithm};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, RsaPssSaltLength, RsaSignatureEncoding, RsaSignaturePadding};
use aws_lc_rs::signature::{RsaParameters, UnparsedPublicKey, VerificationAlgorithm};
use aws_lc_rs::{digest, hkdf, hmac, pbkdf2};
use std::num::NonZeroU32;

/// An argument from a script.
#[derive(Clone, Debug)]
pub enum Arg {
    Bytes(Vec<u8>),
    Text(String),
    Number(f64),
}

/// Why something did not work, as the name of an exception.
pub type Failed = &'static str;
type Out = Result<Vec<Vec<u8>>, Failed>;

const OPERATION: Failed = "OperationError";
const DATA: Failed = "DataError";
const UNKNOWN: Failed = "NotSupportedError";

struct Args(std::vec::IntoIter<Arg>);

impl Args {
    fn bytes(&mut self) -> Result<Vec<u8>, Failed> {
        if let Some(Arg::Bytes(b)) = self.0.next() { Ok(b) } else { Err(OPERATION) }
    }
    fn text(&mut self) -> Result<String, Failed> {
        if let Some(Arg::Text(t)) = self.0.next() { Ok(t) } else { Err(OPERATION) }
    }
    fn number(&mut self) -> Result<usize, Failed> {
        if let Some(Arg::Number(n)) = self.0.next() { Ok(n as usize) } else { Err(OPERATION) }
    }
}

fn yes(ok: bool) -> Out {
    Ok(vec![vec![u8::from(ok)]])
}

/// Does one step. Every argument may be nonsense.
pub fn call(what: &str, args: Vec<Arg>) -> Out {
    let a = &mut Args(args.into_iter());
    let one = |b: Vec<u8>| Ok(vec![b]);
    match what {
        "digest" => {
            let (h, data) = (hash(&a.text()?)?, a.bytes()?);
            one(digest::digest(h, &data).as_ref().to_vec())
        }
        "hmac" => {
            let (h, key, data) = (hmac_of(&a.text()?)?, a.bytes()?, a.bytes()?);
            one(hmac::sign(&hmac::Key::new(h, &key), &data).as_ref().to_vec())
        }
        "same" => yes(verify_slices_are_equal(&a.bytes()?, &a.bytes()?).is_ok()),
        "aes-cbc" => {
            let (seal, key, iv, data) = (a.number()? > 0, a.bytes()?, a.bytes()?, a.bytes()?);
            one(cbc(seal, &key, &iv, data)?)
        }
        "aes-ctr" => {
            let (key, start, bits, data) = (a.bytes()?, a.bytes()?, a.number()?, a.bytes()?);
            one(ctr(&key, &start, bits, data)?)
        }
        "aes-gcm" => {
            let (seal, key, iv, more) = (a.number()? > 0, a.bytes()?, a.bytes()?, a.bytes()?);
            let (tag, data) = (a.number()?, a.bytes()?);
            one(gcm(seal, &key, &iv, &more, tag / 8, data)?)
        }
        "aes-kw" => {
            let (wrap, key, data) = (a.number()? > 0, a.bytes()?, a.bytes()?);
            one(if wrap { wrap_key(&key, &data)? } else { unwrap_key(&key, &data)? })
        }
        "pbkdf2" => {
            let (h, word, salt, rounds, n) = (a.text()?, a.bytes()?, a.bytes()?, a.number()?, a.number()?);
            let h = match h.as_str() {
                "SHA-1" => pbkdf2::PBKDF2_HMAC_SHA1,
                "SHA-256" => pbkdf2::PBKDF2_HMAC_SHA256,
                "SHA-384" => pbkdf2::PBKDF2_HMAC_SHA384,
                "SHA-512" => pbkdf2::PBKDF2_HMAC_SHA512,
                _ => return Err(UNKNOWN),
            };
            let rounds = u32::try_from(rounds).ok().and_then(NonZeroU32::new).ok_or(OPERATION)?;
            let mut out = room(n)?;
            if n > 0 {
                pbkdf2::derive(h, rounds, &salt, &word, &mut out);
            }
            one(out)
        }
        "hkdf" => {
            let (h, secret, salt, info, n) = (a.text()?, a.bytes()?, a.bytes()?, a.bytes()?, a.number()?);
            let h = match h.as_str() {
                "SHA-1" => hkdf::HKDF_SHA1_FOR_LEGACY_USE_ONLY,
                "SHA-256" => hkdf::HKDF_SHA256,
                "SHA-384" => hkdf::HKDF_SHA384,
                "SHA-512" => hkdf::HKDF_SHA512,
                _ => return Err(UNKNOWN),
            };
            struct Length(usize);
            impl hkdf::KeyType for Length {
                fn len(&self) -> usize {
                    self.0
                }
            }
            let mut out = room(n)?;
            let key = hkdf::Salt::new(h, &salt).extract(&secret);
            key.expand(&[&info], Length(n)).and_then(|o| o.fill(&mut out)).map_err(|_| OPERATION)?;
            one(out)
        }
        _ => curves(what, a),
    }
}

/// Room for a result whose length a script has chosen.
fn room(n: usize) -> Result<Vec<u8>, Failed> {
    if n <= 64 << 20 { Ok(vec![0; n]) } else { Err(OPERATION) }
}

fn hash(name: &str) -> Result<&'static digest::Algorithm, Failed> {
    Ok(match name {
        "SHA-1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => &digest::SHA256,
        "SHA-384" => &digest::SHA384,
        "SHA-512" => &digest::SHA512,
        _ => return Err(UNKNOWN),
    })
}

fn hmac_of(name: &str) -> Result<hmac::Algorithm, Failed> {
    Ok(match name {
        "SHA-1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => hmac::HMAC_SHA256,
        "SHA-384" => hmac::HMAC_SHA384,
        "SHA-512" => hmac::HMAC_SHA512,
        _ => return Err(UNKNOWN),
    })
}

// ---- AES ----

fn aes(key: &[u8]) -> Result<UnboundCipherKey, Failed> {
    let kind = match key.len() {
        16 => &cipher::AES_128,
        24 => &cipher::AES_192,
        32 => &cipher::AES_256,
        _ => return Err(OPERATION),
    };
    UnboundCipherKey::new(kind, key).map_err(|_| OPERATION)
}

fn cbc(seal: bool, key: &[u8], iv: &[u8], mut data: Vec<u8>) -> Result<Vec<u8>, Failed> {
    let iv: [u8; 16] = iv.try_into().map_err(|_| OPERATION)?;
    let iv = FixedLength::from(iv);
    if seal {
        let k = PaddedBlockEncryptingKey::cbc_pkcs7(aes(key)?).map_err(|_| OPERATION)?;
        k.less_safe_encrypt(&mut data, EncryptionContext::Iv128(iv)).map_err(|_| OPERATION)?;
        return Ok(data);
    }
    let k = PaddedBlockDecryptingKey::cbc_pkcs7(aes(key)?).map_err(|_| OPERATION)?;
    let n = k.decrypt(&mut data, DecryptionContext::Iv128(iv)).map_err(|_| OPERATION)?.len();
    data.truncate(n);
    Ok(data)
}

/// The last `bits` of the start count the blocks, and begin again at 0.
fn ctr(key: &[u8], start: &[u8], bits: usize, mut data: Vec<u8>) -> Result<Vec<u8>, Failed> {
    let start = u128::from_be_bytes(start.try_into().map_err(|_| OPERATION)?);
    if !(1..=128).contains(&bits) {
        return Err(OPERATION);
    }
    let mask = if bits == 128 { u128::MAX } else { (1 << bits) - 1 };
    let blocks = data.len().div_ceil(16) as u128;
    if bits < 64 && blocks > mask + 1 {
        return Err(OPERATION);
    }
    let k = EncryptingKey::ctr(aes(key)?).map_err(|_| OPERATION)?;
    let left = mask - (start & mask);
    let first = if blocks > left { ((left + 1) * 16).min(data.len() as u128) as usize } else { data.len() };
    let (a, b) = data.split_at_mut(first);
    for (part, from) in [(a, start), (b, start & !mask)] {
        if !part.is_empty() {
            let from = EncryptionContext::Iv128(FixedLength::from(from.to_be_bytes()));
            k.less_safe_encrypt(part, from).map_err(|_| OPERATION)?;
        }
    }
    Ok(data)
}

fn gcm(seal: bool, key: &[u8], iv: &[u8], more: &[u8], tag: usize, mut data: Vec<u8>) -> Result<Vec<u8>, Failed> {
    if !(4..=16).contains(&tag) || !seal && data.len() < tag {
        return Err(OPERATION);
    }
    // The usual way is much faster.
    if let (Ok(iv), 16) = (<[u8; 12]>::try_from(iv), tag) {
        let kind = match key.len() {
            16 => &aead::AES_128_GCM,
            24 => &aead::AES_192_GCM,
            32 => &aead::AES_256_GCM,
            _ => return Err(OPERATION),
        };
        let k = LessSafeKey::new(UnboundKey::new(kind, key).map_err(|_| OPERATION)?);
        let (iv, more) = (Nonce::assume_unique_for_key(iv), Aad::from(more));
        if seal {
            k.seal_in_place_append_tag(iv, more, &mut data).map_err(|_| OPERATION)?;
        } else {
            let n = k.open_in_place(iv, more, &mut data).map_err(|_| OPERATION)?.len();
            data.truncate(n);
        }
        return Ok(data);
    }
    let h = u128::from_be_bytes(block(key, [0; 16], true)?);
    let start = match <[u8; 12]>::try_from(iv) {
        Ok(iv) => {
            let mut b = [0; 16];
            b[..12].copy_from_slice(&iv);
            b[15] = 1;
            u128::from_be_bytes(b)
        }
        Err(_) => ghash(h, &[], iv),
    };
    let next = start & !0xFFFF_FFFF | u128::from((start as u32).wrapping_add(1));
    let given = if seal { Vec::new() } else { data.split_off(data.len() - tag) };
    let sealed = if seal { ctr(key, &next.to_be_bytes(), 32, data)? } else { data };
    let sum = ghash(h, more, &sealed);
    let own = (sum ^ u128::from_be_bytes(block(key, start.to_be_bytes(), true)?)).to_be_bytes();
    if seal {
        return Ok([sealed, own[..tag].to_vec()].concat());
    }
    verify_slices_are_equal(&own[..tag], &given).map_err(|_| OPERATION)?;
    ctr(key, &next.to_be_bytes(), 32, sealed)
}

/// The checksum of GCM: a polynomial over a field with 2^128 elements.
fn ghash(h: u128, more: &[u8], data: &[u8]) -> u128 {
    let mut y = 0;
    let mut add = |b: &[u8]| {
        let mut whole = [0; 16];
        whole[..b.len()].copy_from_slice(b);
        y = multiply(y ^ u128::from_be_bytes(whole), h);
    };
    more.chunks(16).for_each(&mut add);
    data.chunks(16).for_each(&mut add);
    add(&(((more.len() as u128 * 8) << 64) | (data.len() as u128 * 8)).to_be_bytes());
    y
}

/// Takes the same time for all values.
fn multiply(x: u128, mut v: u128) -> u128 {
    let mut z = 0;
    for i in (0..128).rev() {
        z ^= v & 0u128.wrapping_sub(x >> i & 1);
        v = v >> 1 ^ 0xE1 << 120 & 0u128.wrapping_sub(v & 1);
    }
    z
}

fn block(key: &[u8], mut b: [u8; 16], seal: bool) -> Result<[u8; 16], Failed> {
    if seal {
        let k = EncryptingKey::ecb(aes(key)?).map_err(|_| OPERATION)?;
        k.less_safe_encrypt(&mut b, EncryptionContext::None).map_err(|_| OPERATION)?;
    } else {
        let k = DecryptingKey::ecb(aes(key)?).map_err(|_| OPERATION)?;
        k.decrypt(&mut b, DecryptionContext::None).map_err(|_| OPERATION)?;
    }
    Ok(b)
}

/// RFC 3394
fn wrap_key(key: &[u8], data: &[u8]) -> Result<Vec<u8>, Failed> {
    if !data.len().is_multiple_of(8) || data.len() < 16 {
        return Err(OPERATION);
    }
    let mut out = [&[0xA6; 8], data].concat();
    let n = data.len() / 8;
    for t in 1..=6 * n {
        let at = ((t - 1) % n + 1) * 8;
        let mut b = [0; 16];
        b[..8].copy_from_slice(&out[..8]);
        b[8..].copy_from_slice(&out[at..at + 8]);
        let b = block(key, b, true)?;
        let head = u64::from_be_bytes(b[..8].try_into().map_err(|_| OPERATION)?) ^ t as u64;
        out[..8].copy_from_slice(&head.to_be_bytes());
        out[at..at + 8].copy_from_slice(&b[8..]);
    }
    Ok(out)
}

fn unwrap_key(key: &[u8], data: &[u8]) -> Result<Vec<u8>, Failed> {
    if !data.len().is_multiple_of(8) || data.len() < 24 {
        return Err(OPERATION);
    }
    let mut out = data.to_vec();
    let n = data.len() / 8 - 1;
    for t in (1..=6 * n).rev() {
        let at = ((t - 1) % n + 1) * 8;
        let head = u64::from_be_bytes(out[..8].try_into().map_err(|_| OPERATION)?) ^ t as u64;
        let mut b = [0; 16];
        b[..8].copy_from_slice(&head.to_be_bytes());
        b[8..].copy_from_slice(&out[at..at + 8]);
        let b = block(key, b, false)?;
        out[..8].copy_from_slice(&b[..8]);
        out[at..at + 8].copy_from_slice(&b[8..]);
    }
    verify_slices_are_equal(&out[..8], &[0xA6; 8]).map_err(|_| OPERATION)?;
    Ok(out.split_off(8))
}

// ---- Curves and RSA ----

fn agreement_of(curve: &str) -> Result<&'static agreement::Algorithm, Failed> {
    Ok(match curve {
        "P-256" => &agreement::ECDH_P256,
        "P-384" => &agreement::ECDH_P384,
        "P-521" => &agreement::ECDH_P521,
        "X25519" => &agreement::X25519,
        _ => return Err(UNKNOWN),
    })
}

fn signing(curve: &str, h: &str) -> Result<&'static EcdsaSigningAlgorithm, Failed> {
    let curve = match curve {
        "P-256" => EcdsaCurve::P256,
        "P-384" => EcdsaCurve::P384,
        "P-521" => EcdsaCurve::P521,
        _ => return Err(UNKNOWN),
    };
    EcdsaSigningAlgorithm::get(curve, hash(h)?, EcdsaSignatureFormat::Fixed).ok_or(UNKNOWN)
}

/// An uncompressed point that is on the curve.
fn point(curve: &str, b: &[u8]) -> Result<Vec<u8>, Failed> {
    if curve == "Ed25519" || curve == "X25519" {
        return if b.len() == 32 { Ok(b.to_vec()) } else { Err(DATA) };
    }
    // Compressed ones are optional in the standard.
    let whole = b.first() == Some(&4);
    let k = agreement::UnparsedPublicKey::new(agreement_of(curve)?, b);
    if whole && ParsedPublicKey::try_from(k).is_ok() { Ok(b.to_vec()) } else { Err(DATA) }
}

fn public(curve: &str, d: &[u8]) -> Result<Vec<u8>, Failed> {
    if curve == "Ed25519" {
        let k = Ed25519KeyPair::from_seed_unchecked(d).map_err(|_| DATA)?;
        return Ok(k.public_key().as_ref().to_vec());
    }
    let k = PrivateKey::from_private_key(agreement_of(curve)?, d).map_err(|_| DATA)?;
    Ok(k.compute_public_key().map_err(|_| DATA)?.as_ref().to_vec())
}

fn generate(curve: &str) -> Out {
    let d = match curve {
        "Ed25519" => {
            let k = Ed25519KeyPair::generate().map_err(|_| OPERATION)?;
            let seed = k.seed().map_err(|_| OPERATION)?;
            let seed: Curve25519SeedBin = seed.as_be_bytes().map_err(|_| OPERATION)?;
            seed.as_ref().to_vec()
        }
        _ => {
            let k = PrivateKey::generate(agreement_of(curve)?).map_err(|_| OPERATION)?;
            if curve == "X25519" {
                let b: Curve25519SeedBin = k.as_be_bytes().map_err(|_| OPERATION)?;
                b.as_ref().to_vec()
            } else {
                let b: EcPrivateKeyBin = k.as_be_bytes().map_err(|_| OPERATION)?;
                b.as_ref().to_vec()
            }
        }
    };
    let p = public(curve, &d)?;
    Ok(vec![d, p])
}

fn padding(scheme: &str) -> RsaSignaturePadding {
    if scheme == "RSA-PSS" { RsaSignaturePadding::PSS } else { RsaSignaturePadding::PKCS1 }
}

fn oaep(h: &str) -> Result<&'static OaepAlgorithm, Failed> {
    Ok(match h {
        "SHA-1" => &rsa::OAEP_SHA1_MGF1SHA1,
        "SHA-256" => &rsa::OAEP_SHA256_MGF1SHA256,
        "SHA-384" => &rsa::OAEP_SHA384_MGF1SHA384,
        "SHA-512" => &rsa::OAEP_SHA512_MGF1SHA512,
        _ => return Err(UNKNOWN),
    })
}

fn rsa_pair(der: &[u8]) -> Result<rsa::KeyPair, Failed> {
    rsa::KeyPair::from_der(der).map_err(|_| DATA)
}

fn curves(what: &str, a: &mut Args) -> Out {
    let one = |b: Vec<u8>| Ok(vec![b]);
    match what {
        "curve-make" => generate(&a.text()?),
        "curve-public" => one(public(&a.text()?, &a.bytes()?)?),
        "curve-point" => one(point(&a.text()?, &a.bytes()?)?),
        "curve-sign" => {
            let (curve, h, d, data) = (a.text()?, a.text()?, a.bytes()?, a.bytes()?);
            if curve == "Ed25519" {
                let k = Ed25519KeyPair::from_seed_unchecked(&d).map_err(|_| OPERATION)?;
                return one(k.sign(&data).as_ref().to_vec());
            }
            let p = public(&curve, &d)?;
            let k = EcdsaKeyPair::from_private_key_and_public_key(signing(&curve, &h)?, &d, &p);
            let s = k.map_err(|_| OPERATION)?.sign(&SystemRandom::new(), &data).map_err(|_| OPERATION)?;
            one(s.as_ref().to_vec())
        }
        "curve-verify" => {
            let (curve, h, p, s, data) = (a.text()?, a.text()?, a.bytes()?, a.bytes()?, a.bytes()?);
            if curve == "Ed25519" {
                return yes(UnparsedPublicKey::new(&signature::ED25519, p).verify(&data, &s).is_ok());
            }
            let kind = signing(&curve, &h)?.verification_algorithm();
            yes(UnparsedPublicKey::new(kind, p).verify(&data, &s).is_ok())
        }
        "curve-agree" => {
            let (curve, d, p) = (a.text()?, a.bytes()?, a.bytes()?);
            let kind = agreement_of(&curve)?;
            let k = PrivateKey::from_private_key(kind, &d).map_err(|_| OPERATION)?;
            let other = agreement::UnparsedPublicKey::new(kind, p);
            one(agree(&k, other, OPERATION, |s| Ok(s.to_vec()))?)
        }
        "rsa-make" => {
            let size = match a.number()? {
                2048 => KeySize::Rsa2048,
                3072 => KeySize::Rsa3072,
                4096 => KeySize::Rsa4096,
                _ => return Err(OPERATION),
            };
            let k = rsa::KeyPair::generate(size).map_err(|_| OPERATION)?;
            let der = k.as_der().map_err(|_| OPERATION)?;
            one(open_private(der.as_ref())?.key)
        }
        "rsa-public" => one(rsa_pair(&a.bytes()?)?.public_key().as_ref().to_vec()),
        // All numbers of a key. The private one starts with a version.
        "rsa-parts" => {
            let der = a.bytes()?;
            let mut inside = enter(&mut &der[..], 0x30).ok_or(DATA)?;
            let mut all = Vec::new();
            while !inside.is_empty() {
                let n = enter(&mut inside, 2).ok_or(DATA)?;
                let zeros = n.iter().take_while(|b| **b == 0).count();
                all.push(n[zeros..].to_vec());
            }
            if all.len() == 2 || all.len() == 9 { Ok(all) } else { Err(DATA) }
        }
        "rsa-join" => {
            let mut parts = Vec::new();
            while let Ok(b) = a.bytes() {
                parts.push(b);
            }
            if parts.len() == 8 {
                parts.insert(0, Vec::new());
            }
            let inside: Vec<u8> = parts.iter().flat_map(|p| integer(p)).collect();
            one(item(0x30, &inside))
        }
        "rsa-sign" => {
            let (scheme, h, salt, key, data) = (a.text()?, a.text()?, a.number()?, a.bytes()?, a.bytes()?);
            let k = rsa_pair(&key).map_err(|_| OPERATION)?;
            let e = RsaSignatureEncoding::get(padding(&scheme), hash(&h)?).ok_or(UNKNOWN)?;
            let salt = RsaPssSaltLength::Custom(u16::try_from(salt).map_err(|_| OPERATION)?);
            let e = if scheme == "RSA-PSS" { &e.copy_with_pss_salt_length(salt) } else { e };
            let mut out = vec![0; k.public_modulus_len()];
            k.sign(e, &SystemRandom::new(), &data, &mut out).map_err(|_| OPERATION)?;
            one(out)
        }
        "rsa-verify" => {
            let (scheme, h, salt, key) = (a.text()?, a.text()?, a.number()?, a.bytes()?);
            let (s, data) = (a.bytes()?, a.bytes()?);
            if h == "SHA-1" && scheme != "RSA-PSS" {
                let kind = &signature::RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY;
                return yes(UnparsedPublicKey::new(kind, key).verify(&data, &s).is_ok());
            }
            let p = RsaParameters::get(padding(&scheme), hash(&h)?, KeySize::Rsa2048).ok_or(UNKNOWN)?;
            let salt = RsaPssSaltLength::Custom(u16::try_from(salt).map_err(|_| OPERATION)?);
            if scheme != "RSA-PSS" {
                return yes(UnparsedPublicKey::new(p, &key).verify(&data, &s).is_ok());
            }
            let p = p.copy_with_pss_salt_length(salt);
            yes(p.verify_sig(&key, &data, &s).is_ok())
        }
        "rsa-seal" => {
            let (h, key, label, data) = (a.text()?, a.bytes()?, a.bytes()?, a.bytes()?);
            let spki = seal_public("RSA", &key)?;
            let k = PublicEncryptingKey::from_der(&spki).map_err(|_| OPERATION)?;
            let k = OaepPublicEncryptingKey::new(k).map_err(|_| OPERATION)?;
            let mut out = vec![0; k.ciphertext_size()];
            let n = k.encrypt(oaep(&h)?, &data, &mut out, Some(&label)).map_err(|_| OPERATION)?.len();
            out.truncate(n);
            one(out)
        }
        "rsa-open" => {
            let (h, key, label, data) = (a.text()?, a.bytes()?, a.bytes()?, a.bytes()?);
            let k = PrivateDecryptingKey::from_pkcs8(&seal_private("RSA", &key, &[])?).map_err(|_| OPERATION)?;
            let k = OaepPrivateDecryptingKey::new(k).map_err(|_| OPERATION)?;
            let mut out = vec![0; k.min_output_size()];
            let n = k.decrypt(oaep(&h)?, &data, &mut out, Some(&label)).map_err(|_| OPERATION)?.len();
            out.truncate(n);
            one(out)
        }
        "der-private" => one(seal_private(&a.text()?, &a.bytes()?, &a.bytes()?)?),
        "der-public" => one(seal_public(&a.text()?, &a.bytes()?)?),
        "open-private" => {
            let (kind, der) = (a.text()?, a.bytes()?);
            let k = open_private(&der)?;
            if k.kind != kind {
                return Err(DATA);
            }
            if kind == "RSA" {
                rsa_pair(&k.key)?;
                return one(k.key);
            }
            let own = public(&kind, &k.key)?;
            if k.public.is_some_and(|p| point(&kind, &p).is_ok_and(|p| p != own)) {
                return Err(DATA);
            }
            one(k.key)
        }
        "open-public" => {
            let (kind, der) = (a.text()?, a.bytes()?);
            let (own, key) = open_public(&der)?;
            if own != kind {
                return Err(DATA);
            }
            if kind == "RSA" {
                rsa::PublicKey::from_der(&key).map_err(|_| DATA)?;
                return one(key);
            }
            one(point(&kind, &key)?)
        }
        _ => Err(UNKNOWN),
    }
}

// ---- DER ----

const KINDS: &[(&str, &[u8])] = &[
    // The algorithm of a key, without the outer sequence.
    ("RSA", &[6, 9, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 1, 1, 5, 0]),
    ("P-256", &[6, 7, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 2, 1, 6, 8, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 3, 1, 7]),
    ("P-384", &[6, 7, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 2, 1, 6, 5, 0x2B, 0x81, 4, 0, 0x22]),
    ("P-521", &[6, 7, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 2, 1, 6, 5, 0x2B, 0x81, 4, 0, 0x23]),
    ("Ed25519", &[6, 3, 0x2B, 0x65, 0x70]),
    ("X25519", &[6, 3, 0x2B, 0x65, 0x6E]),
];

fn kind_of(algorithm: &[u8]) -> Result<&'static str, Failed> {
    KINDS.iter().find(|k| k.1 == algorithm).map(|k| k.0).ok_or(DATA)
}

fn algorithm(kind: &str) -> Result<Vec<u8>, Failed> {
    KINDS.iter().find(|k| k.0 == kind).map(|k| item(0x30, k.1)).ok_or(UNKNOWN)
}

pub(crate) fn item(tag: u8, inside: &[u8]) -> Vec<u8> {
    let n = inside.len();
    let mut out = vec![tag];
    if n < 128 {
        out.push(n as u8);
    } else {
        let b = n.to_be_bytes();
        let b = &b[b.iter().take_while(|b| **b == 0).count()..];
        out.push(0x80 | b.len() as u8);
        out.extend(b);
    }
    out.extend(inside);
    out
}

pub(crate) fn integer(n: &[u8]) -> Vec<u8> {
    let n = &n[n.iter().take_while(|b| **b == 0).count()..];
    let zero: &[u8] = if n.first().is_none_or(|b| *b >= 128) { &[0] } else { &[] };
    item(2, &[zero, n].concat())
}

/// What is inside of the next item, if it is of this kind.
pub(crate) fn enter<'a>(at: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    let (head, rest) = at.split_first_chunk::<2>()?;
    if head[0] != tag {
        return None;
    }
    let (n, rest) = match head[1] {
        n @ 0..128 => (usize::from(n), rest),
        n => {
            let (b, rest) = rest.split_at_checked(usize::from(n & 127)).filter(|(b, _)| (1..=4).contains(&b.len()))?;
            (b.iter().fold(0, |n, b| n << 8 | usize::from(*b)), rest)
        }
    };
    let (inside, rest) = rest.split_at_checked(n)?;
    *at = rest;
    Some(inside)
}

struct Opened {
    kind: &'static str,
    key: Vec<u8>,
    public: Option<Vec<u8>>,
}

fn open_private(mut der: &[u8]) -> Result<Opened, Failed> {
    let mut read = || {
        let mut a = enter(&mut der, 0x30).filter(|_| der.is_empty())?;
        enter(&mut a, 2)?;
        let kind = enter(&mut a, 0x30)?;
        let mut key = enter(&mut a, 4)?;
        let kind = kind_of(kind).ok()?;
        let mut public = None;
        let key = match kind {
            "RSA" => key.to_vec(),
            "Ed25519" | "X25519" => enter(&mut key, 4)?.to_vec(),
            _ => {
                let mut b = enter(&mut key, 0x30)?;
                enter(&mut b, 2)?;
                let d = enter(&mut b, 4)?.to_vec();
                enter(&mut b, 0xA0);
                if let Some(mut p) = enter(&mut b, 0xA1) {
                    public = Some(enter(&mut p, 3)?.get(1..)?.to_vec());
                }
                d
            }
        };
        Some(Opened { kind, key, public })
    };
    read().ok_or(DATA)
}

fn open_public(mut der: &[u8]) -> Result<(&'static str, Vec<u8>), Failed> {
    let mut read = || {
        let mut a = enter(&mut der, 0x30).filter(|_| der.is_empty())?;
        let kind = kind_of(enter(&mut a, 0x30)?).ok()?;
        let bits = enter(&mut a, 3)?;
        Some((kind, bits.strip_prefix(&[0])?.to_vec()))
    };
    read().ok_or(DATA)
}

fn seal_private(kind: &str, key: &[u8], public: &[u8]) -> Result<Vec<u8>, Failed> {
    let key = match kind {
        "RSA" => key.to_vec(),
        "Ed25519" | "X25519" => item(4, key),
        _ => {
            let bits = item(0xA1, &item(3, &[&[0], public].concat()));
            item(0x30, &[&[2, 1, 1][..], &item(4, key), &bits].concat())
        }
    };
    Ok(item(0x30, &[&[2, 1, 0][..], &algorithm(kind)?, &item(4, &key)].concat()))
}

pub(crate) fn seal_public(kind: &str, key: &[u8]) -> Result<Vec<u8>, Failed> {
    Ok(item(0x30, &[algorithm(kind)?, item(3, &[&[0], key].concat())].concat()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(16)).collect();
        digits.chunks(2).map(|d| (d[0] * 16 + d[1]) as u8).collect()
    }

    /// Our own way for unusual lengths against the library, and a known value.
    #[test]
    fn counting_with_a_checksum() {
        let (key, more) = ([7; 16], [1, 2, 3]);
        for n in [0, 1, 16, 100] {
            let data = vec![9; n];
            let usual = gcm(true, &key, &[3; 12], &more, 16, data.clone()).expect("sealed");
            let short = gcm(true, &key, &[3; 12], &more, 12, data.clone()).expect("sealed");
            assert_eq!(usual[..n + 12], short[..]);
            assert_eq!(gcm(false, &key, &[3; 12], &more, 12, short.clone()).expect("opened"), data);
            let mut bad = short;
            bad[n / 2] ^= 1;
            assert!(gcm(false, &key, &[3; 12], &more, 12, bad).is_err());
        }
        // Test case 5 of the original paper: a start of 8 bytes.
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let data =
            hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525
             b16aedf5aa0de657ba637b39");
        let more = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let sealed = gcm(true, &key, &hex("cafebabefacedbad"), &more, 16, data).expect("sealed");
        assert_eq!(sealed[60..], hex("3612d2e79e3b0785561be14aaca2fccb"));
    }

    #[test]
    fn wrapped_keys() {
        // RFC 3394, 4.1
        let (key, data) = (hex("000102030405060708090a0b0c0d0e0f"), hex("00112233445566778899aabbccddeeff"));
        let w = wrap_key(&key, &data).expect("wrapped");
        assert_eq!(w, hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"));
        assert_eq!(unwrap_key(&key, &w).expect("unwrapped"), data);
        assert!(unwrap_key(&key, &[0; 24]).is_err());
    }

    #[test]
    fn counters_start_again() {
        let (key, data) = ([1; 32], vec![0; 64]);
        let mut start = [0xFF; 16];
        let whole = ctr(&key, &start, 8, data.clone()).expect("done");
        assert_eq!(whole[..16], block(&key, start, true).expect("block"));
        start[15] = 0;
        assert_eq!(whole[16..32], block(&key, start, true).expect("block"));
        assert!(ctr(&key, &start, 1, data).is_err());
    }

    #[test]
    fn keys_as_files() {
        for kind in ["P-256", "P-384", "P-521", "Ed25519", "X25519"] {
            let [d, p] = generate(kind).expect("made").try_into().expect("two");
            let (private, public) = (seal_private(kind, &d, &p).expect("file"), seal_public(kind, &p).expect("file"));
            let k = open_private(&private).expect("read");
            assert_eq!((k.kind, &k.key), (kind, &d));
            assert_eq!(open_public(&public).expect("read"), (kind, p));
            for der in [private, public] {
                for i in 0..der.len() {
                    let _ = (open_private(&der[..i]), open_public(&der[..i]));
                    let mut bad = der.clone();
                    bad[i] ^= 0x81;
                    let _ = (open_private(&bad), open_public(&bad));
                    let text = || Arg::Text(kind.into());
                    let _ = call("open-private", vec![text(), Arg::Bytes(bad.clone())]);
                    let _ = call("open-public", vec![text(), Arg::Bytes(bad)]);
                }
            }
        }
    }
}
