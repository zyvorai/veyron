// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Second factor for console sign-in: the pure logic.
//!
//! TOTP (RFC 6238, HMAC-SHA1, 6 digits, 30 s), single-use recovery codes, attempt lockout, the
//! signed challenge that carries a half-finished sign-in, and the "which roles must use MFA"
//! policy. Nothing here touches Kubernetes or the clock on its own (callers pass `now`), so
//! every rule is unit-tested with known vectors.
//!
//! WebAuthn / passkeys: see [`crate::api::webauthn_core`] (not verified on hardware).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TOTP_STEP_SECS: i64 = 30;
pub const TOTP_DIGITS: u32 = 6;
/// Failed code attempts before the account is locked for [`LOCKOUT_SECS`].
pub const MAX_FAILURES: u32 = 5;
pub const LOCKOUT_SECS: i64 = 15 * 60;
pub const RECOVERY_CODE_COUNT: usize = 10;
/// How long a password-verified sign-in may wait for its second factor.
pub const CHALLENGE_TTL_SECS: i64 = 5 * 60;
pub const ROLES: [&str; 3] = ["readonly", "write", "admin"];

/// Everything Veyron stores about MFA: one document in the `veyron-mfa` Secret.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MfaDoc {
    #[serde(default)]
    pub policy: Policy,
    #[serde(default)]
    pub users: BTreeMap<String, UserMfa>,
    /// Pending WebAuthn challenges (single use, short lived).
    #[serde(default)]
    pub challenges: Vec<crate::api::webauthn_core::WaChallenge>,
}

/// Roles that must use a second factor at password sign-in. Default: none (nobody is locked out).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Policy {
    #[serde(default)]
    pub require_roles: Vec<String>,
    /// Registering a passkey needs an attestation statement with a checked certificate signature
    /// (`packed` with x5c, or `fido-u2f`). Default off. The chain is still not validated to a vendor
    /// root, so this is a consistency check, not proof of a genuine device.
    #[serde(default)]
    pub require_attestation: bool,
    #[serde(default)]
    pub updated_by: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UserMfa {
    /// Base32 TOTP seed. Lives only in the Secret; never logged, never returned after enrolment.
    pub totp_secret: String,
    /// False while enrolment is pending (seed shown, first code not yet confirmed).
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub enrolled_at: String,
    /// Last accepted TOTP time step; codes at or before it are refused (replay protection).
    #[serde(default)]
    pub last_step: i64,
    /// Salted SHA-256 of each unused recovery code (`salt$hash`, hex).
    #[serde(default)]
    pub recovery: Vec<String>,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub locked_until: i64,
    /// Registered passkeys / security keys (public keys only). Not verified on hardware.
    #[serde(default)]
    pub webauthn: Vec<crate::api::webauthn_core::WaCred>,
}

/// Never prints the seed or the recovery hashes, so a stray `{:?}` cannot leak them.
impl std::fmt::Debug for UserMfa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserMfa")
            .field("totp_secret", &"<redacted>")
            .field("enabled", &self.enabled)
            .field("recovery_codes", &self.recovery.len())
            .field("passkeys", &self.webauthn.len())
            .field("failures", &self.failures)
            .field("locked_until", &self.locked_until)
            .finish()
    }
}

impl UserMfa {
    pub fn locked(&self, now: i64) -> bool {
        self.locked_until > now
    }
}

// ---------- TOTP ----------

/// RFC 4226 HOTP with HMAC-SHA1.
pub fn hotp(key: &[u8], counter: u64, digits: u32) -> u32 {
    let k = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    let tag = hmac::sign(&k, &counter.to_be_bytes());
    let h = tag.as_ref();
    let off = (h[h.len() - 1] & 0x0f) as usize;
    let bin = ((u32::from(h[off]) & 0x7f) << 24)
        | (u32::from(h[off + 1]) << 16)
        | (u32::from(h[off + 2]) << 8)
        | u32::from(h[off + 3]);
    bin % 10u32.pow(digits)
}

pub fn totp_code(key: &[u8], unix: i64) -> String {
    let step = (unix / TOTP_STEP_SECS) as u64;
    format!(
        "{:0width$}",
        hotp(key, step, TOTP_DIGITS),
        width = TOTP_DIGITS as usize
    )
}

/// Equality that does not stop at the first differing byte.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    // Length is not secret (codes and hashes have fixed length); content is folded without early exit.
    a.len() == b.len()
        && std::hint::black_box(a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y))) == 0
}

/// Checks `code` against the steps `now-1 .. now+1` (clock skew of one step) and returns the
/// matching step, but only if it is newer than `last_step` (a code is accepted once). Every
/// candidate is compared in constant time, with no early exit.
pub fn verify_totp(key: &[u8], code: &str, now: i64, last_step: i64) -> Option<i64> {
    let code = code.trim().as_bytes();
    if code.len() != TOTP_DIGITS as usize || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let cur = now / TOTP_STEP_SECS;
    let mut hit = None;
    for step in (cur - 1)..=(cur + 1) {
        let expect = format!(
            "{:0width$}",
            hotp(key, step.max(0) as u64, TOTP_DIGITS),
            width = TOTP_DIGITS as usize
        );
        if ct_eq(expect.as_bytes(), code) && step > last_step {
            hit = Some(step);
        }
    }
    hit
}

fn random_bytes<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .expect("system RNG");
    b
}

/// A fresh 160-bit seed, base32 (no padding), as authenticator apps expect.
pub fn generate_secret() -> String {
    data_encoding::BASE32_NOPAD.encode(&random_bytes::<20>())
}

pub fn decode_secret(b32: &str) -> Option<Vec<u8>> {
    data_encoding::BASE32_NOPAD
        .decode(b32.trim().to_ascii_uppercase().as_bytes())
        .ok()
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn otpauth_uri(issuer: &str, account: &str, secret_b32: &str) -> String {
    format!(
        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits={}&period={}",
        pct(issuer),
        pct(account),
        secret_b32,
        pct(issuer),
        TOTP_DIGITS,
        TOTP_STEP_SECS
    )
}

/// The otpauth URI as an SVG QR code.
pub fn qr_svg(uri: &str) -> Option<String> {
    let code = qrcode::QrCode::new(uri.as_bytes()).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color>()
            .min_dimensions(200, 200)
            .quiet_zone(true)
            .build(),
    )
}

/// A fresh 256-bit key for sealing seeds.
pub fn random_key() -> [u8; 32] {
    random_bytes::<32>()
}

// ---------- seed encryption at rest ----------

/// Prefix of a sealed seed. A value without it is a legacy plaintext seed (read, then re-sealed
/// on the next write).
pub const SEALED_PREFIX: &str = "enc1:";

/// AES-256-GCM seal of a TOTP seed. `aad` (the username) binds the ciphertext to its owner so a
/// seed cannot be moved to another account by editing the Secret. Output: `enc1:` + base64url
/// of `nonce(12) || ciphertext || tag`.
pub fn seal_seed(key: &[u8; 32], aad: &str, plain: &str) -> Option<String> {
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let nonce_bytes = random_bytes::<12>();
    let mut buf = plain.as_bytes().to_vec();
    k.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad.as_bytes()),
        &mut buf,
    )
    .ok()?;
    let mut out = nonce_bytes.to_vec();
    out.extend_from_slice(&buf);
    Some(format!("{SEALED_PREFIX}{}", URL_SAFE_NO_PAD.encode(out)))
}

/// Reverse of [`seal_seed`]. `None` for a wrong key, wrong owner or tampered value.
pub fn open_seed(key: &[u8; 32], aad: &str, sealed: &str) -> Option<String> {
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let raw = URL_SAFE_NO_PAD
        .decode(sealed.strip_prefix(SEALED_PREFIX)?)
        .ok()?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let (n, ct) = raw.split_at(12);
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let mut buf = ct.to_vec();
    let plain = k
        .open_in_place(
            Nonce::try_assume_unique_for_key(n).ok()?,
            Aad::from(aad.as_bytes()),
            &mut buf,
        )
        .ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

// ---------- recovery codes ----------

const RECOVERY_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// Normal form of a typed recovery code: lowercase, no dashes or spaces.
pub fn normalize_recovery(code: &str) -> String {
    code.chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Characters in a recovery code (without dashes): 16 of 31 symbols, about 79 bits.
const RECOVERY_LEN: usize = 16;

/// One code, `xxxx-xxxx-xxxx-xxxx`. Rejection sampling keeps every symbol equally likely.
fn new_recovery_code() -> String {
    let mut s = String::new();
    let mut n = 0;
    while n < RECOVERY_LEN {
        for b in random_bytes::<32>() {
            // 31 * 8 = 248: bytes 248..=255 would favour the first symbols, so they are skipped.
            if b >= 248 || n == RECOVERY_LEN {
                continue;
            }
            if n > 0 && n % 4 == 0 {
                s.push('-');
            }
            s.push(RECOVERY_ALPHABET[(b as usize) % RECOVERY_ALPHABET.len()] as char);
            n += 1;
        }
    }
    s
}

fn recovery_hash(salt: &[u8], normalized: &str) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(salt);
    ctx.update(normalized.as_bytes());
    format!("{}${}", hex::encode(salt), hex::encode(ctx.finish()))
}

/// Ten new codes: the plaintext (shown once) and the salted hashes (stored).
pub fn new_recovery_set() -> (Vec<String>, Vec<String>) {
    let codes: Vec<String> = (0..RECOVERY_CODE_COUNT)
        .map(|_| new_recovery_code())
        .collect();
    let hashes = codes
        .iter()
        .map(|c| recovery_hash(&random_bytes::<16>(), &normalize_recovery(c)))
        .collect();
    (codes, hashes)
}

/// Removes and returns true for the stored hash that matches `code`. Single use.
pub fn consume_recovery(hashes: &mut Vec<String>, code: &str) -> bool {
    let norm = normalize_recovery(code);
    if norm.len() != RECOVERY_LEN {
        return false;
    }
    let mut found = None;
    for (i, h) in hashes.iter().enumerate() {
        let Some((salt_hex, _)) = h.split_once('$') else {
            continue;
        };
        let Ok(salt) = hex::decode(salt_hex) else {
            continue;
        };
        if ct_eq(recovery_hash(&salt, &norm).as_bytes(), h.as_bytes()) {
            found = Some(i);
        }
    }
    match found {
        Some(i) => {
            hashes.remove(i);
            true
        }
        None => false,
    }
}

// ---------- attempts, lockout ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// Accepted. `recovery` is true when a recovery code (not the app code) was used.
    Ok {
        recovery: bool,
    },
    Bad {
        locked_now: bool,
    },
    /// Already locked; the code was not even checked.
    Locked {
        until: i64,
    },
}

/// Counts one failed second-factor attempt (TOTP, recovery code or passkey); returns true when
/// it locks the account.
pub fn register_failure(u: &mut UserMfa, now: i64) -> bool {
    u.failures += 1;
    let locked_now = u.failures >= MAX_FAILURES;
    if locked_now {
        u.failures = 0;
        u.locked_until = now + LOCKOUT_SECS;
    }
    locked_now
}

/// Checks one code attempt against `u` and updates its counters. A TOTP code is accepted once
/// (replay); a recovery code is consumed; [`MAX_FAILURES`] consecutive failures lock the account
/// for [`LOCKOUT_SECS`] (a locked account refuses even a correct code).
pub fn attempt(u: &mut UserMfa, code: &str, now: i64, allow_recovery: bool) -> Attempt {
    if u.locked(now) {
        return Attempt::Locked {
            until: u.locked_until,
        };
    }
    let code = code.trim();
    let mut ok = None;
    let is_totp_shape =
        code.len() == TOTP_DIGITS as usize && code.bytes().all(|b| b.is_ascii_digit());
    if is_totp_shape {
        if let Some(key) = decode_secret(&u.totp_secret) {
            if let Some(step) = verify_totp(&key, code, now, u.last_step) {
                u.last_step = step;
                ok = Some(false);
            }
        }
    } else if allow_recovery && u.enabled && consume_recovery(&mut u.recovery, code) {
        ok = Some(true);
    }
    match ok {
        Some(recovery) => {
            u.failures = 0;
            Attempt::Ok { recovery }
        }
        None => Attempt::Bad {
            locked_now: register_failure(u, now),
        },
    }
}

// ---------- policy ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    /// No second factor needed: issue the session.
    Proceed,
    /// MFA is enabled: a code is required.
    Verify,
    /// Policy requires MFA and the user has none: they must enrol before the session is issued.
    Enrol,
}

pub fn gate(doc: &MfaDoc, username: &str, role: &str) -> Gate {
    if doc.users.get(username).is_some_and(|u| u.enabled) {
        Gate::Verify
    } else if doc.policy.require_roles.iter().any(|r| r == role) {
        Gate::Enrol
    } else {
        Gate::Proceed
    }
}

/// Normalises a requested role list (lowercase, deduplicated, known roles only) and refuses a
/// change that could lock the admin out: when `admin` becomes required, the admin making the
/// change must already have MFA enabled.
pub fn validate_policy(roles: &[String], caller_enrolled: bool) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for r in roles {
        let r = r.trim().to_lowercase();
        if !ROLES.contains(&r.as_str()) {
            return Err(format!(
                "unknown role '{r}' (expected readonly, write, admin)"
            ));
        }
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out.sort();
    if out.iter().any(|r| r == "admin") && !caller_enrolled {
        return Err(
            "refusing to require MFA for admins while your own account has none: \
enable MFA on your account first, so the change cannot lock out the last admin"
                .into(),
        );
    }
    Ok(out)
}

// ---------- sign-in challenge ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Challenge {
    pub sub: String,
    /// `verify` or `enrol`.
    pub kind: String,
    /// The account's session `token_version` when the password was checked; a password reset
    /// afterwards voids the challenge.
    pub tv: u64,
    pub exp: i64,
}

const CHALLENGE_CTX: &[u8] = b"veyron-mfa-challenge-v1\n";

/// `base64url(json).base64url(hmac-sha256)`. Not a JWT, so no auth path can mistake it for a
/// session token.
pub fn sign_challenge(secret: &[u8], c: &Challenge) -> String {
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(c).unwrap_or_default());
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut msg = CHALLENGE_CTX.to_vec();
    msg.extend_from_slice(payload.as_bytes());
    let tag = hmac::sign(&key, &msg);
    format!("{payload}.{}", URL_SAFE_NO_PAD.encode(tag.as_ref()))
}

pub fn verify_challenge(secret: &[u8], token: &str, now: i64) -> Option<Challenge> {
    let (payload, sig) = token.split_once('.')?;
    let sig = URL_SAFE_NO_PAD.decode(sig).ok()?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut msg = CHALLENGE_CTX.to_vec();
    msg.extend_from_slice(payload.as_bytes());
    hmac::verify(&key, &msg, &sig).ok()?;
    let c: Challenge = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    (c.exp > now).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_KEY: &[u8] = b"12345678901234567890";

    #[test]
    fn rfc6238_sha1_vectors() {
        // RFC 6238 appendix B (8 digits); the 6-digit code is the last six.
        for (t, eight) in [
            (59i64, 94287082u32),
            (1111111109, 7081804),
            (1111111111, 14050471),
            (1234567890, 89005924),
            (2000000000, 69279037),
            (20000000000, 65353130),
        ] {
            assert_eq!(hotp(RFC_KEY, (t / 30) as u64, 8), eight, "t={t}");
            assert_eq!(totp_code(RFC_KEY, t), format!("{:06}", eight % 1_000_000));
        }
    }

    #[test]
    fn rfc4226_hotp_vectors() {
        let want = [
            755224, 287082, 359152, 969429, 338314, 254676, 287922, 162583, 399871, 520489,
        ];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(hotp(RFC_KEY, i as u64, 6), *w);
        }
    }

    #[test]
    fn totp_window_and_replay() {
        let now = 1_111_111_109;
        let cur = totp_code(RFC_KEY, now);
        let step = now / 30;
        assert_eq!(verify_totp(RFC_KEY, &cur, now, 0), Some(step));
        // replay: the same code is refused once its step was used
        assert_eq!(verify_totp(RFC_KEY, &cur, now, step), None);
        // one step of skew either way is accepted, two are not
        let prev = totp_code(RFC_KEY, now - 30);
        assert_eq!(verify_totp(RFC_KEY, &prev, now, 0), Some(step - 1));
        let old = totp_code(RFC_KEY, now - 90);
        assert_eq!(verify_totp(RFC_KEY, &old, now, 0), None);
        let next = totp_code(RFC_KEY, now + 30);
        assert_eq!(verify_totp(RFC_KEY, &next, now, 0), Some(step + 1));
    }

    #[test]
    fn totp_rejects_malformed_codes() {
        for bad in ["", "12345", "1234567", "abcdef", "12 456", "٣٣٣٣٣٣"] {
            assert_eq!(verify_totp(RFC_KEY, bad, 59, 0), None, "{bad:?}");
        }
    }

    #[test]
    fn base32_roundtrip_and_uri() {
        let s = generate_secret();
        assert_eq!(s.len(), 32);
        assert_eq!(decode_secret(&s).unwrap().len(), 20);
        assert_eq!(decode_secret(&s.to_lowercase()).unwrap().len(), 20);
        assert_ne!(s, generate_secret());
        // RFC 4648 vector
        assert_eq!(
            data_encoding::BASE32_NOPAD.encode(RFC_KEY),
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        );
        let u = otpauth_uri("Veyron", "a lice@x", "ABC");
        assert!(u.starts_with("otpauth://totp/Veyron:a%20lice%40x?secret=ABC&issuer=Veyron"));
        assert!(u.contains("digits=6") && u.contains("period=30"));
    }

    #[test]
    fn qr_is_svg() {
        let svg = qr_svg(&otpauth_uri("Veyron", "alice", &generate_secret())).unwrap();
        assert!(svg.contains("<svg"));
    }

    #[test]
    fn recovery_codes_are_single_use_and_hashed() {
        let (codes, mut hashes) = new_recovery_set();
        assert_eq!(codes.len(), 10);
        assert_eq!(hashes.len(), 10);
        for (c, h) in codes.iter().zip(&hashes) {
            assert_eq!(c.len(), 19);
            assert!(!h.contains(&normalize_recovery(c)));
        }
        let c = codes[3].clone();
        // typed with different case / no dash still matches
        let typed = c.to_uppercase().replace('-', " ");
        assert!(consume_recovery(&mut hashes, &typed));
        assert_eq!(hashes.len(), 9);
        assert!(!consume_recovery(&mut hashes, &c), "second use refused");
        assert!(!consume_recovery(&mut hashes, "aaaa-bbbb-cccc-dddd"));
        assert!(!consume_recovery(&mut hashes, ""));
        assert_eq!(hashes.len(), 9);
    }

    fn enrolled(now: i64) -> UserMfa {
        let _ = now;
        UserMfa {
            totp_secret: data_encoding::BASE32_NOPAD.encode(RFC_KEY),
            enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn lockout_after_repeated_failures_and_expires() {
        let now = 1_000_000;
        let mut u = enrolled(now);
        for i in 1..MAX_FAILURES {
            assert_eq!(
                attempt(&mut u, "000000", now, true),
                Attempt::Bad { locked_now: false },
                "attempt {i}"
            );
        }
        assert_eq!(
            attempt(&mut u, "000000", now, true),
            Attempt::Bad { locked_now: true }
        );
        // a correct code is refused while locked
        let good = totp_code(RFC_KEY, now);
        assert!(matches!(
            attempt(&mut u, &good, now + 1, true),
            Attempt::Locked { .. }
        ));
        // after the lockout it works again
        let later = now + LOCKOUT_SECS + 1;
        let good = totp_code(RFC_KEY, later);
        assert_eq!(
            attempt(&mut u, &good, later, true),
            Attempt::Ok { recovery: false }
        );
        assert_eq!(u.failures, 0);
    }

    #[test]
    fn success_resets_failures_and_blocks_replay() {
        let now = 2_000_000;
        let mut u = enrolled(now);
        attempt(&mut u, "111111", now, true);
        assert_eq!(u.failures, 1);
        let good = totp_code(RFC_KEY, now);
        assert_eq!(
            attempt(&mut u, &good, now, true),
            Attempt::Ok { recovery: false }
        );
        assert_eq!(u.failures, 0);
        assert_eq!(
            attempt(&mut u, &good, now, true),
            Attempt::Bad { locked_now: false }
        );
    }

    #[test]
    fn recovery_via_attempt_and_pending_user_cannot_use_it() {
        let now = 3_000_000;
        let (codes, hashes) = new_recovery_set();
        let mut u = enrolled(now);
        u.recovery = hashes.clone();
        assert_eq!(
            attempt(&mut u, &codes[0], now, true),
            Attempt::Ok { recovery: true }
        );
        assert_eq!(u.recovery.len(), 9);
        // recovery codes are not accepted when disallowed (enrolment confirmation)
        assert!(matches!(
            attempt(&mut u, &codes[1], now, false),
            Attempt::Bad { .. }
        ));
        // a pending (not enabled) enrolment never accepts a recovery code
        let mut p = enrolled(now);
        p.enabled = false;
        p.recovery = hashes;
        assert!(matches!(
            attempt(&mut p, &codes[2], now, true),
            Attempt::Bad { .. }
        ));
    }

    #[test]
    fn policy_default_off_and_gating() {
        let mut doc = MfaDoc::default();
        assert_eq!(gate(&doc, "alice", "admin"), Gate::Proceed);
        doc.policy.require_roles = vec!["admin".into()];
        assert_eq!(gate(&doc, "alice", "admin"), Gate::Enrol);
        assert_eq!(gate(&doc, "bob", "write"), Gate::Proceed);
        doc.users.insert("alice".into(), enrolled(0));
        assert_eq!(gate(&doc, "alice", "admin"), Gate::Verify);
        // enabled MFA applies even when the role is not required
        doc.users.insert("bob".into(), enrolled(0));
        assert_eq!(gate(&doc, "bob", "write"), Gate::Verify);
        // pending enrolment does not count
        doc.users.get_mut("bob").unwrap().enabled = false;
        assert_eq!(gate(&doc, "bob", "write"), Gate::Proceed);
    }

    #[test]
    fn policy_validation_protects_the_admin() {
        assert_eq!(validate_policy(&[], false).unwrap(), Vec::<String>::new());
        assert_eq!(
            validate_policy(&["Write".into(), "write".into()], false).unwrap(),
            vec!["write".to_string()]
        );
        assert!(validate_policy(&["admin".into()], false).is_err());
        assert_eq!(
            validate_policy(&["admin".into(), "write".into()], true).unwrap(),
            vec!["admin".to_string(), "write".to_string()]
        );
        assert!(validate_policy(&["root".into()], true).is_err());
    }

    #[test]
    fn challenge_signed_expiring_and_tamper_proof() {
        let secret = b"s3cret-signing-key";
        let c = Challenge {
            sub: "alice".into(),
            kind: "verify".into(),
            tv: 4,
            exp: 1000,
        };
        let t = sign_challenge(secret, &c);
        assert_eq!(verify_challenge(secret, &t, 999), Some(c.clone()));
        assert_eq!(verify_challenge(secret, &t, 1000), None, "expired");
        assert_eq!(verify_challenge(b"other", &t, 999), None, "wrong key");
        let (p, s) = t.split_once('.').unwrap();
        let forged = Challenge {
            sub: "admin".into(),
            ..c
        };
        let fp = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
        assert_eq!(verify_challenge(secret, &format!("{fp}.{s}"), 999), None);
        assert_eq!(verify_challenge(secret, p, 999), None);
        assert_eq!(verify_challenge(secret, "", 999), None);
    }

    #[test]
    fn ct_eq_basics() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }

    #[test]
    fn sealed_seed_roundtrips_and_is_bound_to_owner_and_key() {
        let key = random_key();
        let seed = generate_secret();
        let sealed = seal_seed(&key, "alice", &seed).unwrap();
        assert!(sealed.starts_with(SEALED_PREFIX));
        assert!(!sealed.contains(&seed));
        assert_eq!(open_seed(&key, "alice", &sealed).as_deref(), Some(&*seed));
        // a different nonce each time
        assert_ne!(sealed, seal_seed(&key, "alice", &seed).unwrap());
        // moved to another account, wrong key, tampered: all refused
        assert_eq!(open_seed(&key, "bob", &sealed), None);
        assert_eq!(open_seed(&random_key(), "alice", &sealed), None);
        let mut t = sealed.clone();
        t.pop();
        t.push(if sealed.ends_with('A') { 'B' } else { 'A' });
        assert_eq!(open_seed(&key, "alice", &t), None);
        assert_eq!(open_seed(&key, "alice", "enc1:AAAA"), None);
        assert_eq!(open_seed(&key, "alice", &seed), None);
    }

    #[test]
    fn debug_output_never_shows_the_seed_or_hashes() {
        let u = UserMfa {
            totp_secret: "JBSWY3DPEHPK3PXP".into(),
            recovery: vec!["aa$bb".into()],
            ..Default::default()
        };
        let d = format!("{u:?}");
        assert!(
            !d.contains("JBSWY3DPEHPK3PXP") && !d.contains("aa$bb"),
            "{d}"
        );
    }

    #[test]
    fn recovery_codes_are_long_single_use_and_stored_hashed() {
        let (codes, mut hashes) = new_recovery_set();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        for c in &codes {
            assert_eq!(c.len(), 19, "{c}");
            assert_eq!(c.matches('-').count(), 3);
        }
        assert!(
            hashes
                .iter()
                .all(|h| !codes.iter().any(|c| h.contains(&normalize_recovery(c))))
        );
        let first = codes[0].to_uppercase();
        assert!(consume_recovery(&mut hashes, &first));
        assert!(!consume_recovery(&mut hashes, &first), "single use");
        assert_eq!(hashes.len(), RECOVERY_CODE_COUNT - 1);
        // the old 10-character shape no longer matches anything
        assert!(!consume_recovery(&mut hashes, "abcde-fghjk"));
    }

    #[test]
    fn pending_seed_cannot_sign_in_but_can_confirm() {
        // attempt() itself accepts a pending seed (that is how enrolment is confirmed); the
        // handler layer refuses it for sign-in. Here: a correct code on a pending seed works
        // once only.
        let seed = generate_secret();
        let key = decode_secret(&seed).unwrap();
        let now = 1_700_000_000;
        let mut u = UserMfa {
            totp_secret: seed,
            ..Default::default()
        };
        let code = totp_code(&key, now);
        assert_eq!(
            attempt(&mut u, &code, now, false),
            Attempt::Ok { recovery: false }
        );
        assert_eq!(
            attempt(&mut u, &code, now, false),
            Attempt::Bad { locked_now: false }
        );
    }
}
