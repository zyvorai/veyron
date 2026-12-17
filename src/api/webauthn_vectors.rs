// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Tests for WebAuthn algorithms (ES256, EdDSA, RS256) and attestation statements, using a software
//! fake authenticator that builds attestation objects of each format, plus fixed vectors made with
//! OpenSSL (`webauthn_vectors_data.rs`). NOT a real device: nothing here is verified on hardware.

use super::webauthn_attest::*;
use super::webauthn_core::fake::{bytes, cbor_head, int, text};
use super::webauthn_core::*;
use super::webauthn_vectors_data as vd;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64};
use ring::digest;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair};

const RP: &str = "veyron.example.com";
const ORIGIN: &str = "https://veyron.example.com";

fn sha(b: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, b).as_ref().to_vec()
}

fn cfg() -> WaConfig {
    WaConfig::parse(RP, ORIGIN).unwrap()
}

fn std_b64(s: &str) -> Vec<u8> {
    STANDARD.decode(s).unwrap()
}

/// A software key of one of the supported kinds.
enum Key {
    Es(EcdsaKeyPair),
    Ed(Ed25519KeyPair),
}

impl Key {
    fn es() -> Key {
        let rng = SystemRandom::new();
        let p8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        Key::Es(
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, p8.as_ref(), &rng).unwrap(),
        )
    }
    fn ed(seed: u8) -> Key {
        Key::Ed(Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap())
    }
    fn alg(&self) -> i64 {
        match self {
            Key::Es(_) => ALG_ES256,
            Key::Ed(_) => ALG_EDDSA,
        }
    }
    /// The stored public key encoding.
    fn public(&self) -> Vec<u8> {
        match self {
            Key::Es(k) => k.public_key().as_ref().to_vec(),
            Key::Ed(k) => k.public_key().as_ref().to_vec(),
        }
    }
    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        match self {
            Key::Es(k) => k.sign(&SystemRandom::new(), msg).unwrap().as_ref().to_vec(),
            Key::Ed(k) => k.sign(msg).as_ref().to_vec(),
        }
    }
    fn cose(&self) -> Vec<u8> {
        let p = self.public();
        let mut v;
        match self {
            Key::Es(_) => {
                v = cbor_head(5, 5);
                for part in [
                    int(1),
                    int(2),
                    int(3),
                    int(-7),
                    int(-1),
                    int(1),
                    int(-2),
                    bytes(&p[1..33]),
                    int(-3),
                    bytes(&p[33..65]),
                ] {
                    v.extend(part);
                }
            }
            Key::Ed(_) => {
                v = cbor_head(5, 4);
                for part in [
                    int(1),
                    int(1),
                    int(3),
                    int(-8),
                    int(-1),
                    int(6),
                    int(-2),
                    bytes(&p),
                ] {
                    v.extend(part);
                }
            }
        }
        v
    }
    /// A minimal X.509 certificate around this key. Structure only (the signature is a dummy):
    /// the verifier reads the subject key and checks nothing else.
    fn cert(&self) -> Vec<u8> {
        let p = self.public();
        let bits = |k: &[u8]| der_tlv(0x03, &[&[0u8][..], k].concat());
        let seq = |parts: &[Vec<u8>]| der_tlv(0x30, &parts.concat());
        let oid = |o: &[u8]| der_tlv(0x06, o);
        let spki = match self {
            Key::Es(_) => seq(&[
                seq(&[
                    oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
                    oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]),
                ]),
                bits(&p),
            ]),
            Key::Ed(_) => seq(&[seq(&[oid(&[0x2b, 0x65, 0x70])]), bits(&p)]),
        };
        let tbs = seq(&[
            der_tlv(0xa0, &der_tlv(0x02, &[2])),
            der_tlv(0x02, &[1]),
            seq(&[oid(&[0x2b, 0x65, 0x70])]),
            seq(&[]),
            seq(&[]),
            seq(&[]),
            spki,
        ]);
        seq(&[tbs, seq(&[oid(&[0x2b, 0x65, 0x70])]), bits(&[0u8; 64])])
    }
}

fn der_tlv(tag: u8, c: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    if c.len() < 128 {
        v.push(c.len() as u8);
    } else {
        v.extend([0x82, (c.len() >> 8) as u8, c.len() as u8]);
    }
    v.extend_from_slice(c);
    v
}

enum Att<'a> {
    None,
    PackedSelf,
    PackedBasic(&'a Key),
    U2f(&'a Key),
    Other(&'static str),
}

struct Dev {
    key: Key,
    cred_id: Vec<u8>,
}

impl Dev {
    fn new(key: Key) -> Self {
        let cred_id = sha(&key_tag(&key))[..20].to_vec();
        Dev { key, cred_id }
    }
    fn auth_data(&self, rp: &str, flags: u8, counter: u32, attested: bool) -> Vec<u8> {
        let mut d = sha(rp.as_bytes());
        d.push(flags);
        d.extend(counter.to_be_bytes());
        if attested {
            d.extend([0u8; 16]);
            d.extend((self.cred_id.len() as u16).to_be_bytes());
            d.extend(&self.cred_id);
            d.extend(self.key.cose());
        }
        d
    }
    fn client_data(kind: &str, challenge: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"type": kind, "challenge": challenge, "origin": ORIGIN, "crossOrigin": false})).unwrap()
    }
    /// `tamper` flips one bit of the attestation signature.
    fn attestation_object(&self, rp: &str, cd: &[u8], att: Att<'_>, tamper: bool) -> Vec<u8> {
        let ad = self.auth_data(rp, 0x41, 0, true);
        let msg = [ad.clone(), sha(cd)].concat();
        let flip = |mut s: Vec<u8>| {
            if tamper {
                let n = s.len() - 1;
                s[n] ^= 1;
            }
            s
        };
        let (fmt, stmt) = match att {
            Att::None => ("none", cbor_head(5, 0)),
            Att::PackedSelf => (
                "packed",
                [
                    cbor_head(5, 2),
                    text("alg"),
                    int(self.key.alg()),
                    text("sig"),
                    bytes(&flip(self.key.sign(&msg))),
                ]
                .concat(),
            ),
            Att::PackedBasic(k) => (
                "packed",
                [
                    cbor_head(5, 3),
                    text("alg"),
                    int(k.alg()),
                    text("sig"),
                    bytes(&flip(k.sign(&msg))),
                    text("x5c"),
                    cbor_head(4, 1),
                    bytes(&k.cert()),
                ]
                .concat(),
            ),
            Att::U2f(k) => {
                let data = [
                    &[0u8][..],
                    &sha(rp.as_bytes()),
                    &sha(cd),
                    &self.cred_id,
                    &self.key.public(),
                ]
                .concat();
                (
                    "fido-u2f",
                    [
                        cbor_head(5, 2),
                        text("sig"),
                        bytes(&flip(k.sign(&data))),
                        text("x5c"),
                        cbor_head(4, 1),
                        bytes(&k.cert()),
                    ]
                    .concat(),
                )
            }
            Att::Other(f) => (f, cbor_head(5, 0)),
        };
        [
            cbor_head(5, 3),
            text("fmt"),
            text(fmt),
            text("attStmt"),
            stmt,
            text("authData"),
            bytes(&ad),
        ]
        .concat()
    }
    fn stored(&self) -> WaCred {
        WaCred {
            id: B64.encode(&self.cred_id),
            alg: self.key.alg(),
            public_key: B64.encode(self.key.public()),
            ..Default::default()
        }
    }
    fn assert(&self, rp: &str, flags: u8, cd: &[u8], counter: u32) -> (Vec<u8>, Vec<u8>) {
        let ad = self.auth_data(rp, flags, counter, false);
        let sig = self.key.sign(&[ad.clone(), sha(cd)].concat());
        (ad, sig)
    }
}

fn key_tag(k: &Key) -> Vec<u8> {
    [b"cred".to_vec(), k.public()].concat()
}

fn register(d: &Dev, att: Att<'_>, tamper: bool, require: bool) -> Result<NewCred, WaError> {
    let cd = Dev::client_data("webauthn.create", "reg-chal");
    verify_registration_with(
        &cfg(),
        "reg-chal",
        &cd,
        &d.attestation_object(RP, &cd, att, tamper),
        require,
    )
}

#[test]
fn registration_and_assertion_work_for_es256_and_eddsa() {
    for (key, alg) in [(Key::es(), ALG_ES256), (Key::ed(7), ALG_EDDSA)] {
        let d = Dev::new(key);
        let n = register(&d, Att::None, false, false).unwrap();
        assert_eq!((n.alg, n.attestation.as_str()), (alg, "none"));
        assert_eq!(n.public_key, B64.encode(d.key.public()));
        let cred = WaCred {
            alg: n.alg,
            public_key: n.public_key,
            ..d.stored()
        };
        let cd = Dev::client_data("webauthn.get", "ch1");
        let (ad, sig) = d.assert(RP, 0x01, &cd, 3);
        assert_eq!(
            verify_assertion(&cfg(), "ch1", &cred, &cd, &ad, &sig),
            Ok(3)
        );
        // a bad signature
        let mut bad = sig.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(
            verify_assertion(&cfg(), "ch1", &cred, &cd, &ad, &bad),
            Err(WaError::Signature)
        );
        // wrong rp hash, wrong challenge
        let (ad2, sig2) = d.assert("evil.example", 0x01, &cd, 3);
        assert_eq!(
            verify_assertion(&cfg(), "ch1", &cred, &cd, &ad2, &sig2),
            Err(WaError::RpId)
        );
        assert!(verify_assertion(&cfg(), "other", &cred, &cd, &ad, &sig).is_err());
    }
}

#[test]
fn a_credential_does_not_verify_under_another_algorithm() {
    let (es, ed) = (Dev::new(Key::es()), Dev::new(Key::ed(9)));
    let cd = Dev::client_data("webauthn.get", "c");
    let (ad, sig) = es.assert(RP, 0x01, &cd, 1);
    // an ES256 signature checked as EdDSA or RS256, and with the other key's algorithm
    for alg in [ALG_EDDSA, ALG_RS256, 12345] {
        let cred = WaCred { alg, ..es.stored() };
        let want = if alg == 12345 {
            WaError::Algorithm
        } else {
            WaError::Signature
        };
        assert_eq!(
            verify_assertion(&cfg(), "c", &cred, &cd, &ad, &sig),
            Err(want)
        );
    }
    let cred = WaCred {
        alg: ALG_ES256,
        ..ed.stored()
    };
    let (ad, sig) = ed.assert(RP, 0x01, &cd, 1);
    assert_eq!(
        verify_assertion(&cfg(), "c", &cred, &cd, &ad, &sig),
        Err(WaError::Signature)
    );
}

#[test]
fn rs256_fixed_vector_assertion() {
    let pubkey = std_b64(vd::RSA_RSAPUBLICKEY_B64);
    let cred = WaCred {
        id: "rsa".into(),
        alg: ALG_RS256,
        public_key: B64.encode(&pubkey),
        ..Default::default()
    };
    let (cd, ad, sig) = (
        vd::RSA_CD.as_bytes(),
        std_b64(vd::RSA_AD_B64),
        std_b64(vd::RSA_SIG_B64),
    );
    assert_eq!(
        verify_assertion(&cfg(), "rs256-fixed-challenge", &cred, cd, &ad, &sig),
        Ok(5)
    );
    // negative: flipped signature, other client data, wrong algorithm label, wrong rp
    let mut bad = sig.clone();
    bad[10] ^= 0x40;
    assert_eq!(
        verify_assertion(&cfg(), "rs256-fixed-challenge", &cred, cd, &ad, &bad),
        Err(WaError::Signature)
    );
    let other_cd = vd::RSA_CD.replace("false", "false ");
    assert_eq!(
        verify_assertion(
            &cfg(),
            "rs256-fixed-challenge",
            &cred,
            other_cd.as_bytes(),
            &ad,
            &sig
        ),
        Err(WaError::Signature)
    );
    for alg in [ALG_ES256, ALG_EDDSA] {
        let wrong = WaCred {
            alg,
            ..cred.clone()
        };
        assert_eq!(
            verify_assertion(&cfg(), "rs256-fixed-challenge", &wrong, cd, &ad, &sig),
            Err(WaError::Signature)
        );
    }
    let other_rp = WaConfig::parse("other.example.com", "https://other.example.com").unwrap();
    let cd2 = vd::RSA_CD.replace(ORIGIN, "https://other.example.com");
    assert_eq!(
        verify_assertion(
            &other_rp,
            "rs256-fixed-challenge",
            &cred,
            cd2.as_bytes(),
            &ad,
            &sig
        ),
        Err(WaError::RpId)
    );
}

#[test]
fn rs256_known_answer_and_registration_from_a_cose_key() {
    let pubkey = std_b64(vd::RSA_RSAPUBLICKEY_B64);
    assert_eq!(
        verify_sig(
            ALG_RS256,
            &pubkey,
            vd::RSA_MSG,
            &std_b64(vd::RSA_MSG_SIG_B64)
        ),
        Ok(())
    );
    assert_eq!(
        verify_sig(
            ALG_RS256,
            &pubkey,
            b"another message",
            &std_b64(vd::RSA_MSG_SIG_B64)
        ),
        Err(WaError::Signature)
    );
    // RSAPublicKey -> (n, e) -> COSE key -> parsed back to the same RSAPublicKey
    let (_, seq, _) = tlv(&pubkey).unwrap();
    let (_, n, rest) = tlv(seq).unwrap();
    let (_, e, _) = tlv(rest).unwrap();
    assert_eq!((n.len(), n[0], e), (257, 0, &[1u8, 0, 1][..]));
    assert_eq!(rsa_public_key_der(&n[1..], e), pubkey);
    let cose = |n: &[u8]| {
        [
            cbor_head(5, 4),
            int(1),
            int(3),
            int(3),
            int(-257),
            int(-1),
            bytes(n),
            int(-2),
            bytes(e),
        ]
        .concat()
    };
    let make = |cose: Vec<u8>| {
        let (cred_id, cd) = (
            vec![5u8; 16],
            Dev::client_data("webauthn.create", "reg-chal"),
        );
        let mut ad = sha(RP.as_bytes());
        ad.push(0x41);
        ad.extend(0u32.to_be_bytes());
        ad.extend([0u8; 16]);
        ad.extend((cred_id.len() as u16).to_be_bytes());
        ad.extend(&cred_id);
        ad.extend(cose);
        let obj = [
            cbor_head(5, 3),
            text("fmt"),
            text("none"),
            text("attStmt"),
            cbor_head(5, 0),
            text("authData"),
            bytes(&ad),
        ]
        .concat();
        verify_registration(&cfg(), "reg-chal", &cd, &obj)
    };
    let new = make(cose(&n[1..])).unwrap();
    assert_eq!((new.alg, new.public_key), (ALG_RS256, B64.encode(&pubkey)));
    // a 1024-bit modulus is refused, not stored
    assert!(matches!(make(cose(&n[1..129])), Err(WaError::Malformed(_))));
}

#[test]
fn eddsa_rfc8032_vector() {
    // RFC 8032 section 7.1, TEST 2 (message 0x72).
    let key =
        hex::decode("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c").unwrap();
    let sig = hex::decode("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00").unwrap();
    assert_eq!(verify_sig(ALG_EDDSA, &key, &[0x72], &sig), Ok(()));
    assert_eq!(
        verify_sig(ALG_EDDSA, &key, &[0x73], &sig),
        Err(WaError::Signature)
    );
    assert_eq!(
        verify_sig(ALG_EDDSA, &key[..31], &[0x72], &sig),
        Err(WaError::Signature)
    );
}

#[test]
fn attestation_formats_are_checked_and_recorded_honestly() {
    for key in [Key::es(), Key::ed(1)] {
        let d = Dev::new(key);
        let att_es = Key::es();
        let att_ed = Key::ed(2);
        assert_eq!(
            register(&d, Att::None, false, false).unwrap().attestation,
            "none"
        );
        assert_eq!(
            register(&d, Att::PackedSelf, false, false)
                .unwrap()
                .attestation,
            "packed-self"
        );
        for k in [&att_es, &att_ed] {
            // packed with a certificate: the statement algorithm follows the certificate key
            assert_eq!(
                register(&d, Att::PackedBasic(k), false, false)
                    .unwrap()
                    .attestation,
                "packed-basic"
            );
        }
        // unknown format: stored as unverified, with the format name, never as verified
        assert_eq!(
            register(&d, Att::Other("tpm"), false, false)
                .unwrap()
                .attestation,
            "unverified:tpm"
        );
        // a tampered signature is refused for every supported format
        for att in [
            Att::PackedSelf,
            Att::PackedBasic(&att_es),
            Att::PackedBasic(&att_ed),
        ] {
            assert!(
                matches!(register(&d, att, true, false), Err(WaError::Attestation(_))),
                "tampered packed"
            );
        }
    }
    // fido-u2f needs an ES256 credential
    let d = Dev::new(Key::es());
    let att = Key::es();
    assert_eq!(
        register(&d, Att::U2f(&att), false, false)
            .unwrap()
            .attestation,
        "fido-u2f"
    );
    assert!(matches!(
        register(&d, Att::U2f(&att), true, false),
        Err(WaError::Attestation(_))
    ));
    assert!(matches!(
        register(&Dev::new(Key::ed(3)), Att::U2f(&att), false, false),
        Err(WaError::Attestation(_))
    ));
    // a certificate key that is not P-256 is refused for fido-u2f
    assert!(matches!(
        register(&d, Att::U2f(&Key::ed(4)), false, false),
        Err(WaError::Attestation(_))
    ));
}

#[test]
fn attestation_is_checked_against_the_right_data() {
    let d = Dev::new(Key::es());
    let att = Key::es();
    // signed for another rp: the rp id hash check fires first
    let cd = Dev::client_data("webauthn.create", "reg-chal");
    let obj = d.attestation_object("evil.example", &cd, Att::PackedBasic(&att), false);
    assert_eq!(
        verify_registration(&cfg(), "reg-chal", &cd, &obj),
        Err(WaError::RpId)
    );
    // a statement signed over other client data does not verify (signature binds the challenge)
    let other = Dev::client_data("webauthn.create", "different");
    let obj = d.attestation_object(RP, &other, Att::PackedBasic(&att), false);
    assert!(matches!(
        verify_registration(&cfg(), "reg-chal", &cd, &obj),
        Err(WaError::Attestation(_))
    ));
    // a basic statement whose certificate key does not match its declared algorithm
    let ad = d.auth_data(RP, 0x41, 0, true);
    let sig = Key::ed(2).sign(&[ad.clone(), sha(&cd)].concat());
    let obj = [
        cbor_head(5, 3),
        text("fmt"),
        text("packed"),
        text("attStmt"),
        cbor_head(5, 3),
        text("alg"),
        int(ALG_ES256),
        text("sig"),
        bytes(&sig),
        text("x5c"),
        cbor_head(4, 1),
        bytes(&Key::ed(2).cert()),
        text("authData"),
        bytes(&ad),
    ]
    .concat();
    assert!(matches!(
        verify_registration(&cfg(), "reg-chal", &cd, &obj),
        Err(WaError::Attestation(_))
    ));
}

#[test]
fn require_attestation_demands_a_checked_certificate_signature() {
    let d = Dev::new(Key::es());
    let att = Key::es();
    for refused in [Att::None, Att::PackedSelf, Att::Other("tpm")] {
        assert_eq!(
            register(&d, refused, false, true),
            Err(WaError::AttestationRequired)
        );
    }
    assert!(register(&d, Att::PackedBasic(&att), false, true).is_ok());
    assert!(register(&d, Att::U2f(&att), false, true).is_ok());
    assert!(has_attestation_signature("packed-basic") && !has_attestation_signature("packed-self"));
    assert!(!has_attestation_signature("none") && !has_attestation_signature("unverified:tpm"));
}

#[test]
fn cose_with_an_unsupported_algorithm_or_key_type_is_refused() {
    let d = Dev::new(Key::es());
    let cd = Dev::client_data("webauthn.create", "reg-chal");
    let good = d.attestation_object(RP, &cd, Att::None, false);
    let swap = |from: &[u8], to: &[u8]| {
        let mut o = good.clone();
        let at = o.windows(from.len()).position(|w| w == from).unwrap();
        o[at..at + from.len()].copy_from_slice(to);
        o
    };
    // alg -7 (0x26) becomes -6 (0x25): not a supported algorithm
    let cose_alg = [int(3), int(-7)].concat();
    let obj = swap(&cose_alg, &[int(3), int(-6)].concat());
    assert_eq!(
        verify_registration(&cfg(), "reg-chal", &cd, &obj),
        Err(WaError::Algorithm)
    );
    // ES256 label with an OKP key type
    let kty = [int(1), int(2), int(3), int(-7)].concat();
    let obj = swap(&kty, &[int(1), int(1), int(3), int(-7)].concat());
    assert_eq!(
        verify_registration(&cfg(), "reg-chal", &cd, &obj),
        Err(WaError::Algorithm)
    );
}

#[test]
fn certificate_reader_on_real_openssl_certificates() {
    let (kind, key) = cert_public_key(&std_b64(vd::EC_CERT_B64)).unwrap();
    let spki = std_b64(vd::EC_SPKI_B64);
    assert_eq!(kind, KeyKind::EcP256);
    assert_eq!(key, spki[spki.len() - 65..]);
    let (kind, key) = cert_public_key(&std_b64(vd::RSA_CERT_B64)).unwrap();
    assert_eq!(kind, KeyKind::Rsa);
    assert_eq!(key[0], 0x30);
    // truncations, trailing bytes and garbage are errors, never panics
    let der = std_b64(vd::EC_CERT_B64);
    for n in 0..der.len() {
        assert!(cert_public_key(&der[..n]).is_err(), "prefix {n}");
    }
    let mut trailing = der.clone();
    trailing.push(0);
    assert!(cert_public_key(&trailing).is_err());
    assert!(cert_public_key(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]).is_err());
    assert!(cert_public_key(&[0x1f, 0x00]).is_err());
}

#[test]
fn status_labels_never_overstate() {
    assert!(status_label("packed-basic").contains("chain not validated"));
    assert!(status_label("fido-u2f").contains("chain not validated"));
    assert!(status_label("packed-self").contains("no device identity"));
    assert!(status_label("none").contains("not verified"));
    assert!(status_label("unverified:tpm").starts_with("unverified"));
    assert!(status_label("").starts_with("unverified"));
    assert!(!status_label("unverified:tpm").contains("valid"));
}
