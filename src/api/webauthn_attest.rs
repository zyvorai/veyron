// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! WebAuthn signature algorithms, a minimal X.509 reader and attestation statement checks.
//!
//! What is checked:
//! - `none`: accepted, recorded as `none` (no statement to check).
//! - `packed` with `x5c`: the signature over `authData || clientDataHash` is verified with the leaf
//!   certificate's public key and the statement's algorithm. Recorded as `packed-basic`.
//! - `packed` without `x5c` (self attestation): the signature is verified with the credential's own
//!   key, which must use the statement's algorithm. Recorded as `packed-self`; this only proves the
//!   authenticator holds the key, it says nothing about the device.
//! - `fido-u2f`: signature over `0x00 || rpIdHash || clientDataHash || credentialId || publicKey`
//!   with the (P-256) leaf certificate key. Recorded as `fido-u2f`.
//! - any other format (tpm, android-key, apple, ...): stored as `unverified:<fmt>`, never as
//!   verified.
//!
//! What is NOT checked, anywhere: the certificate chain is not validated to a vendor root, and the
//! certificate's validity period, extensions (packed AAGUID/OU requirements) and revocation are not
//! looked at. "Signature valid" therefore means "the statement is internally consistent", not "this is
//! a genuine device of that make". Veyron says so wherever it shows the status.
//!
//! Algorithms: ES256 (-7, ECDSA P-256), EdDSA (-8, Ed25519) and RS256 (-257, RSASSA-PKCS1-v1_5 with
//! SHA-256, keys of 2048 to 8192 bits).
//!
//! Tested against a software fake authenticator and fixed OpenSSL-made vectors only; not hardware.

use super::webauthn_core::{Cbor, WaError};
use ring::signature;

pub const ALG_ES256: i64 = -7;
pub const ALG_EDDSA: i64 = -8;
pub const ALG_RS256: i64 = -257;
/// Preference order sent to the browser.
pub const SUPPORTED_ALGS: [i64; 3] = [ALG_ES256, ALG_EDDSA, ALG_RS256];

pub fn alg_name(alg: i64) -> &'static str {
    match alg {
        ALG_ES256 => "ES256",
        ALG_EDDSA => "EdDSA",
        ALG_RS256 => "RS256",
        _ => "unsupported",
    }
}

/// Verifies `sig` over `msg` with the public key encoding used for `alg`: an uncompressed P-256
/// point, a raw 32-byte Ed25519 key, or a PKCS#1 `RSAPublicKey` DER.
pub fn verify_sig(alg: i64, key: &[u8], msg: &[u8], sig: &[u8]) -> Result<(), WaError> {
    let algo: &dyn signature::VerificationAlgorithm = match alg {
        ALG_ES256 => &signature::ECDSA_P256_SHA256_ASN1,
        ALG_EDDSA => &signature::ED25519,
        ALG_RS256 => &signature::RSA_PKCS1_2048_8192_SHA256,
        _ => return Err(WaError::Algorithm),
    };
    signature::UnparsedPublicKey::new(algo, key)
        .verify(msg, sig)
        .map_err(|_| WaError::Signature)
}

// ---------- DER ----------

fn der_len(n: usize) -> Vec<u8> {
    if n < 128 {
        vec![n as u8]
    } else {
        let b = n.to_be_bytes();
        let skip = b.iter().take_while(|x| **x == 0).count();
        let mut v = vec![0x80 | (b.len() - skip) as u8];
        v.extend_from_slice(&b[skip..]);
        v
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend(der_len(content.len()));
    v.extend_from_slice(content);
    v
}

/// DER `INTEGER` for an unsigned big-endian value.
fn der_uint(b: &[u8]) -> Vec<u8> {
    let b = match b.iter().position(|x| *x != 0) {
        Some(i) => &b[i..],
        None => &[0],
    };
    let mut c = Vec::with_capacity(b.len() + 1);
    if b[0] & 0x80 != 0 {
        c.push(0);
    }
    c.extend_from_slice(b);
    der_tlv(0x02, &c)
}

/// PKCS#1 `RSAPublicKey ::= SEQUENCE { modulus, publicExponent }`.
pub fn rsa_public_key_der(n: &[u8], e: &[u8]) -> Vec<u8> {
    der_tlv(0x30, &[der_uint(n), der_uint(e)].concat())
}

/// One DER element: `(tag, content, rest)`. Single-byte tags, lengths up to 4 bytes.
pub(crate) fn tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    if tag & 0x1f == 0x1f {
        return None;
    }
    let first = *b.get(1)?;
    let (len, hdr) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 {
            return None;
        }
        let bytes = b.get(2..2 + n)?;
        (
            bytes.iter().fold(0usize, |a, x| (a << 8) | usize::from(*x)),
            2 + n,
        )
    };
    let end = hdr.checked_add(len)?;
    Some((tag, b.get(hdr..end)?, b.get(end..)?))
}

const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    EcP256,
    Rsa,
    Ed25519,
}

impl KeyKind {
    fn alg(self) -> i64 {
        match self {
            KeyKind::EcP256 => ALG_ES256,
            KeyKind::Rsa => ALG_RS256,
            KeyKind::Ed25519 => ALG_EDDSA,
        }
    }
}

/// The subject public key of a DER X.509 certificate, in the encoding [`verify_sig`] takes. Only the
/// structure down to `SubjectPublicKeyInfo` is read; nothing about the certificate is trusted.
pub fn cert_public_key(der: &[u8]) -> Result<(KeyKind, Vec<u8>), &'static str> {
    let (t, cert, rest) = tlv(der).ok_or("certificate is not DER")?;
    if t != 0x30 || !rest.is_empty() {
        return Err("certificate is not a single SEQUENCE");
    }
    let (t, mut tbs, _) = tlv(cert).ok_or("certificate body is not DER")?;
    if t != 0x30 {
        return Err("tbsCertificate is not a SEQUENCE");
    }
    // optional [0] version, then serial, signature, issuer, validity, subject
    if tbs.first() == Some(&0xa0) {
        tbs = tlv(tbs).ok_or("bad version")?.2;
    }
    for _ in 0..5 {
        tbs = tlv(tbs).ok_or("tbsCertificate is truncated")?.2;
    }
    let (t, spki, _) = tlv(tbs).ok_or("no SubjectPublicKeyInfo")?;
    if t != 0x30 {
        return Err("SubjectPublicKeyInfo is not a SEQUENCE");
    }
    let (t, algid, rest) = tlv(spki).ok_or("bad key algorithm")?;
    if t != 0x30 {
        return Err("key algorithm is not a SEQUENCE");
    }
    let (t, oid, params) = tlv(algid).ok_or("bad key algorithm id")?;
    if t != 0x06 {
        return Err("key algorithm has no OID");
    }
    let (t, bits, _) = tlv(rest).ok_or("no subjectPublicKey")?;
    if t != 0x03 || bits.first() != Some(&0) {
        return Err("subjectPublicKey is not a whole-byte BIT STRING");
    }
    let key = bits[1..].to_vec();
    if oid == OID_EC_PUBLIC_KEY {
        let (t, curve, _) = tlv(params).ok_or("EC key has no curve")?;
        if t != 0x06 || curve != OID_P256 {
            return Err("only P-256 certificate keys are supported");
        }
        if key.len() != 65 || key[0] != 0x04 {
            return Err("EC point is not an uncompressed P-256 point");
        }
        Ok((KeyKind::EcP256, key))
    } else if oid == OID_RSA {
        Ok((KeyKind::Rsa, key))
    } else if oid == OID_ED25519 {
        if key.len() != 32 {
            return Err("Ed25519 key is not 32 bytes");
        }
        Ok((KeyKind::Ed25519, key))
    } else {
        Err("unsupported certificate key type")
    }
}

// ---------- attestation ----------

/// What the verifier needs from the registration to check a statement.
pub struct AttInput<'a> {
    pub auth_data: &'a [u8],
    pub client_data_hash: &'a [u8],
    pub rp_id_hash: &'a [u8],
    pub cred_id: &'a [u8],
    pub cred_alg: i64,
    /// The credential key in the encoding of `cred_alg`.
    pub cred_key: &'a [u8],
}

fn bad(m: &'static str) -> WaError {
    WaError::Attestation(m)
}

fn leaf_key(x5c: &Cbor) -> Result<(KeyKind, Vec<u8>), WaError> {
    let Cbor::Array(certs) = x5c else {
        return Err(bad("x5c is not an array"));
    };
    let Some(Cbor::Bytes(leaf)) = certs.first() else {
        return Err(bad("x5c is empty"));
    };
    cert_public_key(leaf).map_err(bad)
}

/// Checks the attestation statement of a registration and returns the status to store:
/// `none`, `packed-basic`, `packed-self`, `fido-u2f` or `unverified:<fmt>`. A statement that is
/// present, of a supported format and wrong is an error, not a downgrade.
pub fn verify_statement(fmt: &str, stmt: &Cbor, i: &AttInput<'_>) -> Result<String, WaError> {
    match fmt {
        "none" => Ok("none".into()),
        "packed" => {
            let (Some(Cbor::Int(alg)), Some(Cbor::Bytes(sig))) =
                (stmt.text_key("alg"), stmt.text_key("sig"))
            else {
                return Err(bad("packed statement needs alg and sig"));
            };
            if stmt.text_key("ecdaaKeyId").is_some() {
                // ECDAA was removed from WebAuthn 2; there is nothing to verify it with.
                return Ok("unverified:packed".into());
            }
            let msg = [i.auth_data, i.client_data_hash].concat();
            match stmt.text_key("x5c") {
                Some(x5c) => {
                    if !SUPPORTED_ALGS.contains(alg) {
                        return Ok("unverified:packed".into());
                    }
                    let (kind, key) = leaf_key(x5c)?;
                    if kind.alg() != *alg {
                        return Err(bad(
                            "certificate key does not match the statement algorithm",
                        ));
                    }
                    verify_sig(*alg, &key, &msg, sig)
                        .map_err(|_| bad("signature does not verify"))?;
                    Ok("packed-basic".into())
                }
                None => {
                    if *alg != i.cred_alg {
                        return Err(bad(
                            "self attestation algorithm differs from the credential's",
                        ));
                    }
                    verify_sig(*alg, i.cred_key, &msg, sig)
                        .map_err(|_| bad("self attestation signature does not verify"))?;
                    Ok("packed-self".into())
                }
            }
        }
        "fido-u2f" => {
            let (Some(Cbor::Bytes(sig)), Some(Cbor::Array(x5c))) =
                (stmt.text_key("sig"), stmt.text_key("x5c"))
            else {
                return Err(bad("fido-u2f statement needs sig and x5c"));
            };
            if x5c.len() != 1 {
                return Err(bad("fido-u2f takes exactly one certificate"));
            }
            if i.cred_alg != ALG_ES256 {
                return Err(bad("fido-u2f is only valid for ES256 credentials"));
            }
            let (kind, key) = leaf_key(&Cbor::Array(x5c.clone()))?;
            if kind != KeyKind::EcP256 {
                return Err(bad("fido-u2f certificate key must be P-256"));
            }
            let msg = [
                &[0u8][..],
                i.rp_id_hash,
                i.client_data_hash,
                i.cred_id,
                i.cred_key,
            ]
            .concat();
            verify_sig(ALG_ES256, &key, &msg, sig).map_err(|_| bad("signature does not verify"))?;
            Ok("fido-u2f".into())
        }
        other => {
            let clean: String = other
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(32)
                .collect();
            Ok(format!("unverified:{clean}"))
        }
    }
}

/// True for statuses that carry a checked attestation signature from a certificate (what the
/// `require_attestation` policy demands). Self attestation and `none` do not qualify.
pub fn has_attestation_signature(status: &str) -> bool {
    matches!(status, "packed-basic" | "fido-u2f")
}

/// Human wording for a stored status. Never says "verified" without the caveat.
pub fn status_label(status: &str) -> String {
    match status {
        "none" => {
            "none: the authenticator sent no attestation, so its make and model are not verified"
                .into()
        }
        "packed-basic" | "fido-u2f" => "attestation signature valid (chain not validated)".into(),
        "packed-self" => {
            "self attestation: signature valid, proves key possession only (no device identity)"
                .into()
        }
        "" | "unverified" => {
            "unverified: registered before attestation statements were checked".into()
        }
        s => match s.strip_prefix("unverified:") {
            Some(f) => format!(
                "unverified: the '{f}' attestation format is not supported, nothing was checked"
            ),
            None => "unverified".into(),
        },
    }
}
