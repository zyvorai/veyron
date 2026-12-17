// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! WebAuthn (passkey / security key) relying-party logic: the pure part.
//!
//! What this implements, from the W3C WebAuthn Level 2 verification procedures:
//! - registration: client data (`webauthn.create`, challenge, origin), `rpIdHash`, the
//!   user-present flag, the attested credential data and its COSE key (ES256 -7, EdDSA -8,
//!   RS256 -257), and the attestation statement (see [`super::webauthn_attest`]: `none`, `packed`
//!   self and basic, `fido-u2f`; other formats are stored `unverified:<fmt>`);
//! - assertion: client data (`webauthn.get`, challenge, origin), `rpIdHash`, user-present flag,
//!   the signature over `authData || SHA-256(clientDataJSON)` with the credential's algorithm, and
//!   the signature counter (a counter that does not move forward is refused as a possible cloned key).
//!
//! What it does NOT do:
//! - validate the attestation certificate chain to a vendor root, check certificate validity,
//!   extensions or revocation. "Attestation signature valid" is recorded as "(chain not validated)".
//!   Veyron does not establish authenticator make or model.
//!
//! STATUS: tested against a software fake authenticator (tests/webauthn_flow.rs) that follows the
//! specification byte for byte. It has NOT been verified with a real authenticator or browser.

use super::mfa_core::ct_eq;
use super::webauthn_attest::{self as att, ALG_EDDSA, ALG_ES256, ALG_RS256};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Said wherever the API, console, CLI or docs mention WebAuthn.
pub const WEBAUTHN_NOTE: &str = "Not verified on hardware: implemented from the W3C WebAuthn \
specification and tested only against a software fake authenticator and fixed test vectors, not \
with a real security key, passkey or browser. Attestation signatures (none, packed, fido-u2f) are \
checked but the certificate chain is not validated to a vendor root; other formats are stored as \
unverified. Algorithms: ES256, EdDSA, RS256.";

pub const CHALLENGE_TTL_SECS: i64 = 5 * 60;
pub const MAX_CREDENTIALS: usize = 10;
const MAX_CHALLENGES_PER_USER: usize = 5;

/// A stored passkey. The public key is public information; nothing here is a secret.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WaCred {
    /// Credential id, base64url.
    pub id: String,
    pub name: String,
    /// The public key, base64url: an uncompressed P-256 point (`0x04 || x || y`) for ES256, the raw
    /// 32 bytes for EdDSA, a PKCS#1 `RSAPublicKey` DER for RS256.
    pub public_key: String,
    /// COSE algorithm of the key. 0 (absent) is a credential stored before algorithms were recorded:
    /// ES256.
    #[serde(default)]
    pub alg: i64,
    #[serde(default)]
    pub sign_count: u32,
    /// AAGUID, hex (all zero for "none" attestation).
    #[serde(default)]
    pub aaguid: String,
    /// The user-verified flag was set at registration.
    #[serde(default)]
    pub uv: bool,
    /// `none`, `packed-basic`, `packed-self`, `fido-u2f`, `unverified:<fmt>`, or `unverified` /
    /// empty for credentials registered before statements were checked. Chain never validated.
    #[serde(default)]
    pub attestation: String,
    #[serde(default)]
    pub added_at: String,
    #[serde(default)]
    pub last_used: String,
}

/// A server-side challenge: single use, short lived.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WaChallenge {
    pub id: String,
    pub user: String,
    /// `register` or `assert`.
    pub kind: String,
    /// The random challenge, base64url.
    pub challenge: String,
    pub exp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaError {
    /// No such challenge, wrong owner or kind, already used or expired.
    Challenge,
    Malformed(String),
    ClientData(&'static str),
    Origin,
    RpId,
    UserPresence,
    Algorithm,
    Signature,
    /// The signature counter did not advance: the key may have been cloned.
    Counter,
    UnknownCredential,
    DuplicateCredential,
    /// The attestation statement is of a supported format and does not verify.
    Attestation(&'static str),
    /// Policy `require_attestation` is on and the statement carries no checked signature.
    AttestationRequired,
}

impl WaCred {
    pub fn algorithm(&self) -> i64 {
        if self.alg == 0 { ALG_ES256 } else { self.alg }
    }
}

impl WaError {
    pub fn code(&self) -> &'static str {
        match self {
            WaError::Challenge => "WEBAUTHN_CHALLENGE_INVALID",
            WaError::Malformed(_) => "WEBAUTHN_MALFORMED",
            WaError::ClientData(_) => "WEBAUTHN_CLIENT_DATA_INVALID",
            WaError::Origin => "WEBAUTHN_ORIGIN_MISMATCH",
            WaError::RpId => "WEBAUTHN_RPID_MISMATCH",
            WaError::UserPresence => "WEBAUTHN_USER_NOT_PRESENT",
            WaError::Algorithm => "WEBAUTHN_ALGORITHM_UNSUPPORTED",
            WaError::Signature => "WEBAUTHN_SIGNATURE_INVALID",
            WaError::Counter => "WEBAUTHN_COUNTER_REGRESSION",
            WaError::UnknownCredential => "WEBAUTHN_UNKNOWN_CREDENTIAL",
            WaError::DuplicateCredential => "WEBAUTHN_DUPLICATE_CREDENTIAL",
            WaError::Attestation(_) => "WEBAUTHN_ATTESTATION_INVALID",
            WaError::AttestationRequired => "WEBAUTHN_ATTESTATION_REQUIRED",
        }
    }
    pub fn message(&self) -> String {
        match self {
            WaError::Challenge => "The challenge is unknown, expired or was already used".into(),
            WaError::Malformed(m) => format!("Malformed WebAuthn response: {m}"),
            WaError::ClientData(m) => format!("Client data refused: {m}"),
            WaError::Origin => "The origin is not one Veyron accepts for WebAuthn".into(),
            WaError::RpId => "The response is for a different relying party id".into(),
            WaError::UserPresence => "The authenticator did not report user presence".into(),
            WaError::Algorithm => "Only ES256, EdDSA and RS256 (2048-bit or larger) credentials are supported".into(),
            WaError::Signature => "The signature did not verify".into(),
            WaError::Counter => "The authenticator's signature counter did not advance; the credential may be cloned, so it was refused".into(),
            WaError::UnknownCredential => "That credential is not registered for this account".into(),
            WaError::DuplicateCredential => "That credential is already registered".into(),
            WaError::Attestation(m) => format!("The attestation statement is invalid: {m}"),
            WaError::AttestationRequired => "Policy requires an attestation signature (packed with a certificate, or fido-u2f); this authenticator sent none, self attestation or a format Veyron cannot check".into(),
        }
    }
}

// ---------- configuration ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaConfig {
    pub rp_id: String,
    pub rp_name: String,
    pub origins: Vec<String>,
}

fn origin_host(origin: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = origin.split_once("://")?;
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return None;
    }
    let host = rest.rsplit_once(':').map(|(h, _)| h).unwrap_or(rest);
    Some((scheme, host))
}

impl WaConfig {
    /// Validates an rp id and a comma-separated origin list: each origin is `https://host[:port]`
    /// (or `http://localhost`) whose host is the rp id or a subdomain of it.
    pub fn parse(rp_id: &str, origins: &str) -> Result<Self, String> {
        let rp_id = rp_id.trim().to_ascii_lowercase();
        if rp_id.is_empty() || rp_id.contains(['/', ':', ' ']) {
            return Err(
                "VEYRON_WEBAUTHN_RP_ID must be a bare domain such as veyron.example.com".into(),
            );
        }
        let mut list = Vec::new();
        for o in origins.split(',').map(str::trim).filter(|o| !o.is_empty()) {
            let o = o.trim_end_matches('/').to_ascii_lowercase();
            let (scheme, host) = origin_host(&o)
                .ok_or_else(|| format!("origin '{o}' must look like https://host[:port]"))?;
            let tls_ok = scheme == "https" || (scheme == "http" && host == "localhost");
            if !tls_ok {
                return Err(format!(
                    "origin '{o}' must use https (http only for localhost)"
                ));
            }
            if host != rp_id && !host.ends_with(&format!(".{rp_id}")) {
                return Err(format!("origin '{o}' is not under the rp id '{rp_id}'"));
            }
            if !list.contains(&o) {
                list.push(o);
            }
        }
        if list.is_empty() {
            return Err("VEYRON_WEBAUTHN_ORIGINS must list at least one origin".into());
        }
        Ok(Self {
            rp_id,
            rp_name: "Veyron".into(),
            origins: list,
        })
    }

    /// `Ok(None)` when WebAuthn is not configured (both variables unset), which is the default.
    pub fn from_env() -> Result<Option<Self>, String> {
        let rp = std::env::var("VEYRON_WEBAUTHN_RP_ID").unwrap_or_default();
        let origins = std::env::var("VEYRON_WEBAUTHN_ORIGINS").unwrap_or_default();
        if rp.trim().is_empty() && origins.trim().is_empty() {
            return Ok(None);
        }
        Self::parse(&rp, &origins).map(Some)
    }
}

// ---------- challenges ----------

pub fn new_challenge() -> String {
    URL_SAFE_NO_PAD.encode(super::mfa_core::random_key())
}

pub fn new_challenge_id() -> String {
    URL_SAFE_NO_PAD.encode(&super::mfa_core::random_key()[..16])
}

/// Adds a challenge to `list`, dropping expired ones and the oldest of this user's past the cap.
pub fn store_challenge(list: &mut Vec<WaChallenge>, c: WaChallenge, now: i64) {
    list.retain(|x| x.exp > now);
    let mine: Vec<usize> = list
        .iter()
        .enumerate()
        .filter(|(_, x)| x.user == c.user)
        .map(|(i, _)| i)
        .collect();
    if mine.len() >= MAX_CHALLENGES_PER_USER {
        list.remove(mine[0]);
    }
    list.push(c);
}

/// Removes and returns the challenge `id`, but only for the right user and kind and only while
/// it is fresh. A challenge of the right id but the wrong owner or kind is also removed (it is
/// burned), so a stolen id cannot be probed repeatedly.
pub fn take_challenge(
    list: &mut Vec<WaChallenge>,
    id: &str,
    user: &str,
    kind: &str,
    now: i64,
) -> Option<WaChallenge> {
    list.retain(|x| x.exp > now);
    let pos = list
        .iter()
        .position(|x| ct_eq(x.id.as_bytes(), id.as_bytes()))?;
    let c = list.remove(pos);
    (c.user == user && c.kind == kind).then_some(c)
}

// ---------- options sent to the browser ----------

fn user_handle(username: &str) -> String {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(b"veyron-webauthn-user:");
    ctx.update(username.as_bytes());
    URL_SAFE_NO_PAD.encode(ctx.finish())
}

/// `PublicKeyCredentialCreationOptions` (binary fields base64url). `direct` asks the authenticator
/// for its attestation statement (policy `require_attestation`); otherwise `none`, which keeps the
/// browser from showing an attestation prompt.
pub fn registration_options(
    cfg: &WaConfig,
    username: &str,
    display_name: &str,
    existing: &[WaCred],
    challenge: &str,
    direct: bool,
) -> Value {
    json!({
        "challenge": challenge,
        "rp": { "id": cfg.rp_id, "name": cfg.rp_name },
        "user": { "id": user_handle(username), "name": username, "displayName": display_name },
        "pubKeyCredParams": att::SUPPORTED_ALGS.iter().map(|a| json!({ "type": "public-key", "alg": a })).collect::<Vec<_>>(),
        "timeout": CHALLENGE_TTL_SECS * 1000,
        "attestation": if direct { "direct" } else { "none" },
        "authenticatorSelection": { "residentKey": "discouraged", "userVerification": "preferred" },
        "excludeCredentials": existing.iter().map(|c| json!({ "type": "public-key", "id": c.id })).collect::<Vec<_>>(),
    })
}

/// `PublicKeyCredentialRequestOptions`.
pub fn assertion_options(cfg: &WaConfig, creds: &[WaCred], challenge: &str) -> Value {
    json!({
        "challenge": challenge,
        "rpId": cfg.rp_id,
        "timeout": CHALLENGE_TTL_SECS * 1000,
        "userVerification": "preferred",
        "allowCredentials": creds.iter().map(|c| json!({ "type": "public-key", "id": c.id })).collect::<Vec<_>>(),
    })
}

// ---------- minimal CBOR (definite lengths only) ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Cbor {
    Int(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
}

impl Cbor {
    pub fn get(&self, key: &Cbor) -> Option<&Cbor> {
        match self {
            Cbor::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn text_key(&self, k: &str) -> Option<&Cbor> {
        self.get(&Cbor::Text(k.to_string()))
    }
}

const MAX_DEPTH: usize = 8;

/// Decodes one item from the front of `b`; returns it and the number of bytes consumed.
pub fn cbor_decode(b: &[u8]) -> Result<(Cbor, usize), String> {
    fn arg(b: &[u8], pos: &mut usize, info: u8) -> Result<u64, String> {
        let n = match info {
            0..=23 => return Ok(u64::from(info)),
            24 => 1,
            25 => 2,
            26 => 4,
            27 => 8,
            _ => return Err("indefinite or reserved length is not supported".into()),
        };
        let s = b.get(*pos..*pos + n).ok_or("truncated")?;
        *pos += n;
        Ok(s.iter().fold(0u64, |a, x| (a << 8) | u64::from(*x)))
    }
    fn item(b: &[u8], pos: &mut usize, depth: usize) -> Result<Cbor, String> {
        if depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        let head = *b.get(*pos).ok_or("truncated")?;
        *pos += 1;
        let (major, info) = (head >> 5, head & 0x1f);
        match major {
            0 => {
                let v = arg(b, pos, info)?;
                i64::try_from(v)
                    .map(Cbor::Int)
                    .map_err(|_| "integer too large".into())
            }
            1 => {
                let v = arg(b, pos, info)?;
                let v = i64::try_from(v).map_err(|_| "integer too large")?;
                Ok(Cbor::Int(-1 - v))
            }
            2 | 3 => {
                let n = usize::try_from(arg(b, pos, info)?).map_err(|_| "length")?;
                let end = pos.checked_add(n).ok_or("length")?;
                let s = b.get(*pos..end).ok_or("truncated")?;
                *pos = end;
                if major == 2 {
                    Ok(Cbor::Bytes(s.to_vec()))
                } else {
                    String::from_utf8(s.to_vec())
                        .map(Cbor::Text)
                        .map_err(|_| "text is not utf-8".into())
                }
            }
            4 => {
                let n = usize::try_from(arg(b, pos, info)?).map_err(|_| "length")?;
                if n > b.len() {
                    return Err("array longer than the input".into());
                }
                (0..n)
                    .map(|_| item(b, pos, depth + 1))
                    .collect::<Result<_, _>>()
                    .map(Cbor::Array)
            }
            5 => {
                let n = usize::try_from(arg(b, pos, info)?).map_err(|_| "length")?;
                if n > b.len() {
                    return Err("map longer than the input".into());
                }
                let mut m = Vec::new();
                for _ in 0..n {
                    let k = item(b, pos, depth + 1)?;
                    let v = item(b, pos, depth + 1)?;
                    m.push((k, v));
                }
                Ok(Cbor::Map(m))
            }
            7 => match info {
                20 => Ok(Cbor::Bool(false)),
                21 => Ok(Cbor::Bool(true)),
                22 | 23 => Ok(Cbor::Null),
                _ => Err("unsupported simple value or float".into()),
            },
            _ => Err("unsupported CBOR type".into()),
        }
    }
    let mut pos = 0;
    let v = item(b, &mut pos, 0)?;
    Ok((v, pos))
}

// ---------- authenticator data ----------

const FLAG_UP: u8 = 0x01;
const FLAG_UV: u8 = 0x04;
const FLAG_AT: u8 = 0x40;

struct AuthData<'a> {
    rp_id_hash: &'a [u8],
    flags: u8,
    counter: u32,
    rest: &'a [u8],
}

fn parse_auth_data(d: &[u8]) -> Result<AuthData<'_>, WaError> {
    if d.len() < 37 {
        return Err(WaError::Malformed("authenticator data is too short".into()));
    }
    Ok(AuthData {
        rp_id_hash: &d[..32],
        flags: d[32],
        counter: u32::from_be_bytes([d[33], d[34], d[35], d[36]]),
        rest: &d[37..],
    })
}

fn sha256(b: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, b).as_ref().to_vec()
}

/// Checks `clientDataJSON` against the expected type, challenge and origin list.
fn check_client_data(
    cfg: &WaConfig,
    raw: &[u8],
    want_type: &'static str,
    challenge: &str,
) -> Result<(), WaError> {
    let v: Value = serde_json::from_slice(raw)
        .map_err(|_| WaError::Malformed("clientDataJSON is not JSON".into()))?;
    if v["type"].as_str() != Some(want_type) {
        return Err(WaError::ClientData("wrong type"));
    }
    let got = v["challenge"].as_str().unwrap_or_default();
    if got.is_empty() || !ct_eq(got.as_bytes(), challenge.as_bytes()) {
        return Err(WaError::ClientData("challenge does not match"));
    }
    if v["crossOrigin"].as_bool() == Some(true) {
        return Err(WaError::ClientData("cross-origin requests are refused"));
    }
    let origin = v["origin"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !cfg.origins.contains(&origin) {
        return Err(WaError::Origin);
    }
    Ok(())
}

fn check_rp_and_presence(cfg: &WaConfig, ad: &AuthData<'_>) -> Result<(), WaError> {
    if !ct_eq(ad.rp_id_hash, &sha256(cfg.rp_id.as_bytes())) {
        return Err(WaError::RpId);
    }
    if ad.flags & FLAG_UP == 0 {
        return Err(WaError::UserPresence);
    }
    Ok(())
}

// ---------- registration ----------

/// The result of a verified registration, ready to store.
#[derive(Debug, Clone, PartialEq)]
pub struct NewCred {
    pub id: String,
    pub public_key: String,
    pub alg: i64,
    pub sign_count: u32,
    pub aaguid: String,
    pub uv: bool,
    /// See [`WaCred::attestation`].
    pub attestation: String,
}

/// Reads a COSE_Key and returns `(alg, key in the stored encoding)`.
fn parse_cose(cose: &Cbor) -> Result<(i64, Vec<u8>), WaError> {
    let int = |k: i64| cose.get(&Cbor::Int(k));
    let Some(Cbor::Int(alg)) = int(3) else {
        return Err(WaError::Algorithm);
    };
    let (kty, bytes) = (int(1), |k: i64| match int(k) {
        Some(Cbor::Bytes(b)) => Some(b.as_slice()),
        _ => None,
    });
    let malformed = |m: &str| WaError::Malformed(m.into());
    match *alg {
        ALG_ES256 => {
            if kty != Some(&Cbor::Int(2)) || int(-1) != Some(&Cbor::Int(1)) {
                return Err(WaError::Algorithm);
            }
            let (Some(x), Some(y)) = (bytes(-2), bytes(-3)) else {
                return Err(malformed("COSE key has no x/y"));
            };
            if x.len() != 32 || y.len() != 32 {
                return Err(malformed("COSE key coordinates must be 32 bytes"));
            }
            Ok((*alg, [&[0x04][..], x, y].concat()))
        }
        ALG_EDDSA => {
            if kty != Some(&Cbor::Int(1)) || int(-1) != Some(&Cbor::Int(6)) {
                return Err(WaError::Algorithm);
            }
            let Some(x) = bytes(-2) else {
                return Err(malformed("COSE key has no x"));
            };
            if x.len() != 32 {
                return Err(malformed("Ed25519 key must be 32 bytes"));
            }
            Ok((*alg, x.to_vec()))
        }
        ALG_RS256 => {
            if kty != Some(&Cbor::Int(3)) {
                return Err(WaError::Algorithm);
            }
            let (Some(n), Some(e)) = (bytes(-1), bytes(-2)) else {
                return Err(malformed("COSE key has no n/e"));
            };
            let n = &n[n.iter().position(|b| *b != 0).unwrap_or(n.len())..];
            if !(256..=1024).contains(&n.len()) || e.is_empty() || e.len() > 8 {
                return Err(malformed(
                    "RSA key must be 2048 to 8192 bits with a small exponent",
                ));
            }
            Ok((*alg, att::rsa_public_key_der(n, e)))
        }
        _ => Err(WaError::Algorithm),
    }
}

/// Verifies a `navigator.credentials.create()` response against the challenge issued for it.
/// Attestation is not required (see [`verify_registration_with`]).
pub fn verify_registration(
    cfg: &WaConfig,
    challenge: &str,
    client_data_json: &[u8],
    attestation_object: &[u8],
) -> Result<NewCred, WaError> {
    verify_registration_with(cfg, challenge, client_data_json, attestation_object, false)
}

/// As [`verify_registration`]; with `require_attestation` a credential whose statement carries no
/// checked certificate signature is refused ([`WaError::AttestationRequired`]).
pub fn verify_registration_with(
    cfg: &WaConfig,
    challenge: &str,
    client_data_json: &[u8],
    attestation_object: &[u8],
    require_attestation: bool,
) -> Result<NewCred, WaError> {
    check_client_data(cfg, client_data_json, "webauthn.create", challenge)?;
    let (att_obj, used) = cbor_decode(attestation_object).map_err(WaError::Malformed)?;
    if used != attestation_object.len() {
        return Err(WaError::Malformed(
            "trailing bytes after the attestation object".into(),
        ));
    }
    let Some(Cbor::Bytes(auth)) = att_obj.text_key("authData") else {
        return Err(WaError::Malformed(
            "attestation object has no authData".into(),
        ));
    };
    let ad = parse_auth_data(auth)?;
    check_rp_and_presence(cfg, &ad)?;
    if ad.flags & FLAG_AT == 0 {
        return Err(WaError::Malformed("no attested credential data".into()));
    }
    let r = ad.rest;
    if r.len() < 18 {
        return Err(WaError::Malformed(
            "attested credential data is truncated".into(),
        ));
    }
    let aaguid = &r[..16];
    let id_len = usize::from(u16::from_be_bytes([r[16], r[17]]));
    if id_len == 0 || id_len > 1023 || r.len() < 18 + id_len {
        return Err(WaError::Malformed("credential id length is invalid".into()));
    }
    let cred_id = &r[18..18 + id_len];
    let (cose, _) = cbor_decode(&r[18 + id_len..]).map_err(WaError::Malformed)?;
    let (alg, key) = parse_cose(&cose)?;
    let fmt = match att_obj.text_key("fmt") {
        Some(Cbor::Text(f)) => f.as_str(),
        _ => "none",
    };
    let empty = Cbor::Map(Vec::new());
    let status = att::verify_statement(
        fmt,
        att_obj.text_key("attStmt").unwrap_or(&empty),
        &att::AttInput {
            auth_data: auth,
            client_data_hash: &sha256(client_data_json),
            rp_id_hash: ad.rp_id_hash,
            cred_id,
            cred_alg: alg,
            cred_key: &key,
        },
    )?;
    if require_attestation && !att::has_attestation_signature(&status) {
        return Err(WaError::AttestationRequired);
    }
    Ok(NewCred {
        id: URL_SAFE_NO_PAD.encode(cred_id),
        public_key: URL_SAFE_NO_PAD.encode(&key),
        alg,
        sign_count: ad.counter,
        aaguid: hex::encode(aaguid),
        uv: ad.flags & FLAG_UV != 0,
        attestation: status,
    })
}

// ---------- assertion ----------

/// Verifies a `navigator.credentials.get()` response for `cred` and returns the new counter.
/// The caller stores it (and refuses the sign-in on error).
pub fn verify_assertion(
    cfg: &WaConfig,
    challenge: &str,
    cred: &WaCred,
    client_data_json: &[u8],
    authenticator_data: &[u8],
    signature: &[u8],
) -> Result<u32, WaError> {
    check_client_data(cfg, client_data_json, "webauthn.get", challenge)?;
    let ad = parse_auth_data(authenticator_data)?;
    check_rp_and_presence(cfg, &ad)?;
    let point = URL_SAFE_NO_PAD
        .decode(&cred.public_key)
        .map_err(|_| WaError::Malformed("stored public key is unreadable".into()))?;
    let mut msg = authenticator_data.to_vec();
    msg.extend_from_slice(&sha256(client_data_json));
    att::verify_sig(cred.algorithm(), &point, &msg, signature)?;
    // Counter: both zero means the authenticator has no counter. Otherwise it must advance.
    if !(ad.counter == 0 && cred.sign_count == 0) && ad.counter <= cred.sign_count {
        return Err(WaError::Counter);
    }
    Ok(ad.counter)
}

pub fn b64(s: &str) -> Result<Vec<u8>, WaError> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|_| WaError::Malformed("not base64url".into()))
}

#[cfg(test)]
pub mod fake {
    //! A software authenticator that follows the WebAuthn byte layouts. It is what the unit and
    //! flow tests use: it proves the verifier agrees with the specification's formats, nothing
    //! more. It is not a real device.
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    pub fn cbor_head(major: u8, n: u64) -> Vec<u8> {
        let m = major << 5;
        if n < 24 {
            vec![m | n as u8]
        } else if n < 256 {
            vec![m | 24, n as u8]
        } else {
            vec![m | 25, (n >> 8) as u8, n as u8]
        }
    }
    pub fn text(s: &str) -> Vec<u8> {
        let mut v = cbor_head(3, s.len() as u64);
        v.extend_from_slice(s.as_bytes());
        v
    }
    pub fn bytes(b: &[u8]) -> Vec<u8> {
        let mut v = cbor_head(2, b.len() as u64);
        v.extend_from_slice(b);
        v
    }
    pub fn int(i: i64) -> Vec<u8> {
        if i >= 0 {
            cbor_head(0, i as u64)
        } else {
            cbor_head(1, (-1 - i) as u64)
        }
    }

    pub struct Fake {
        pub pair: EcdsaKeyPair,
        pub cred_id: Vec<u8>,
        pub counter: u32,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Fake {
        pub fn new() -> Self {
            let rng = SystemRandom::new();
            let pkcs8 =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            let pair =
                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                    .unwrap();
            Self {
                pair,
                cred_id: super::super::mfa_core::random_key()[..20].to_vec(),
                counter: 0,
            }
        }

        pub fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
            serde_json::to_vec(&json!({"type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false})).unwrap()
        }

        fn cose(&self) -> Vec<u8> {
            let p = self.pair.public_key().as_ref();
            let mut v = cbor_head(5, 5);
            v.extend(int(1));
            v.extend(int(2));
            v.extend(int(3));
            v.extend(int(-7));
            v.extend(int(-1));
            v.extend(int(1));
            v.extend(int(-2));
            v.extend(bytes(&p[1..33]));
            v.extend(int(-3));
            v.extend(bytes(&p[33..65]));
            v
        }

        pub fn auth_data(&self, rp_id: &str, flags: u8, counter: u32, attested: bool) -> Vec<u8> {
            let mut d = sha256(rp_id.as_bytes());
            d.push(flags);
            d.extend_from_slice(&counter.to_be_bytes());
            if attested {
                d.extend_from_slice(&[0u8; 16]);
                d.extend_from_slice(&(self.cred_id.len() as u16).to_be_bytes());
                d.extend_from_slice(&self.cred_id);
                d.extend(self.cose());
            }
            d
        }

        /// `fmt: "none"` attestation object.
        pub fn attestation_object(&self, rp_id: &str, flags: u8) -> Vec<u8> {
            let auth = self.auth_data(rp_id, flags, self.counter, true);
            let mut v = cbor_head(5, 3);
            v.extend(text("fmt"));
            v.extend(text("none"));
            v.extend(text("attStmt"));
            v.extend(cbor_head(5, 0));
            v.extend(text("authData"));
            v.extend(bytes(&auth));
            v
        }

        /// Returns `(authenticatorData, signature)` over the given client data.
        pub fn assert(
            &mut self,
            rp_id: &str,
            flags: u8,
            client_data: &[u8],
            counter: u32,
        ) -> (Vec<u8>, Vec<u8>) {
            self.counter = counter;
            let ad = self.auth_data(rp_id, flags, counter, false);
            let mut msg = ad.clone();
            msg.extend(sha256(client_data));
            let sig = self.pair.sign(&SystemRandom::new(), &msg).unwrap();
            (ad, sig.as_ref().to_vec())
        }

        pub fn stored(&self, name: &str) -> WaCred {
            WaCred {
                id: URL_SAFE_NO_PAD.encode(&self.cred_id),
                name: name.into(),
                public_key: URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref()),
                ..Default::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use ring::signature::KeyPair;

    fn cfg() -> WaConfig {
        WaConfig::parse("veyron.example.com", "https://veyron.example.com").unwrap()
    }

    #[test]
    fn config_validation() {
        assert!(WaConfig::parse("veyron.example.com", "https://veyron.example.com:8443/").is_ok());
        assert!(WaConfig::parse("example.com", "https://app.example.com").is_ok());
        assert!(WaConfig::parse("localhost", "http://localhost:3000").is_ok());
        for (rp, o) in [
            ("", "https://a.com"),
            ("a.com", ""),
            ("a.com", "http://a.com"),
            ("a.com", "https://evil.com"),
            ("a.com", "https://nota.com"),
            ("a.com", "https://a.com/path"),
            ("https://a.com", "https://a.com"),
        ] {
            assert!(WaConfig::parse(rp, o).is_err(), "{rp} {o}");
        }
    }

    #[test]
    fn cbor_decodes_and_refuses_hostile_input() {
        let (v, n) = cbor_decode(&[0xa1, 0x01, 0x02]).unwrap();
        assert_eq!((v, n), (Cbor::Map(vec![(Cbor::Int(1), Cbor::Int(2))]), 3));
        assert_eq!(cbor_decode(&[0x26]).unwrap().0, Cbor::Int(-7));
        for bad in [
            &[][..],
            &[0x5f],
            &[0x59, 0xff, 0xff],
            &[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            &[0xf9, 0, 0],
        ] {
            assert!(cbor_decode(bad).is_err(), "{bad:?}");
        }
        // deep nesting is refused, not a stack overflow
        assert!(cbor_decode(&[0x81; 200]).is_err());
    }

    fn register(f: &Fake, c: &WaConfig, ch: &str) -> Result<NewCred, WaError> {
        verify_registration(
            c,
            ch,
            &Fake::client_data("webauthn.create", ch, &c.origins[0]),
            &f.attestation_object(&c.rp_id, 0x41),
        )
    }

    #[test]
    fn registration_accepts_a_spec_shaped_response() {
        let (f, c) = (Fake::new(), cfg());
        let n = register(&f, &c, "abc").unwrap();
        assert_eq!(n.id, URL_SAFE_NO_PAD.encode(&f.cred_id));
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&n.public_key).unwrap(),
            f.pair.public_key().as_ref()
        );
        assert!(!n.uv);
        let uv = verify_registration(
            &c,
            "abc",
            &Fake::client_data("webauthn.create", "abc", &c.origins[0]),
            &f.attestation_object(&c.rp_id, 0x45),
        )
        .unwrap();
        assert!(uv.uv);
    }

    #[test]
    fn registration_refuses_every_wrong_field() {
        let (f, c) = (Fake::new(), cfg());
        let good = f.attestation_object(&c.rp_id, 0x41);
        let cd = |t: &str, ch: &str, o: &str| Fake::client_data(t, ch, o);
        let o = c.origins[0].clone();
        assert_eq!(
            verify_registration(&c, "abc", &cd("webauthn.create", "other", &o), &good),
            Err(WaError::ClientData("challenge does not match"))
        );
        assert_eq!(
            verify_registration(&c, "abc", &cd("webauthn.get", "abc", &o), &good),
            Err(WaError::ClientData("wrong type"))
        );
        assert_eq!(
            verify_registration(
                &c,
                "abc",
                &cd("webauthn.create", "abc", "https://evil.example"),
                &good
            ),
            Err(WaError::Origin)
        );
        assert_eq!(
            verify_registration(
                &c,
                "abc",
                &cd("webauthn.create", "abc", &o),
                &f.attestation_object("evil.example", 0x41)
            ),
            Err(WaError::RpId)
        );
        assert_eq!(
            verify_registration(
                &c,
                "abc",
                &cd("webauthn.create", "abc", &o),
                &f.attestation_object(&c.rp_id, 0x40)
            ),
            Err(WaError::UserPresence)
        );
        assert!(matches!(
            verify_registration(
                &c,
                "abc",
                &cd("webauthn.create", "abc", &o),
                &f.attestation_object(&c.rp_id, 0x01)
            ),
            Err(WaError::Malformed(_))
        ));
        assert!(matches!(
            verify_registration(&c, "abc", b"{", &good),
            Err(WaError::Malformed(_))
        ));
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(matches!(
            verify_registration(&c, "abc", &cd("webauthn.create", "abc", &o), &trailing),
            Err(WaError::Malformed(_))
        ));
        // cross-origin iframes
        let cross = serde_json::to_vec(
            &json!({"type":"webauthn.create","challenge":"abc","origin":o,"crossOrigin":true}),
        )
        .unwrap();
        assert!(verify_registration(&c, "abc", &cross, &good).is_err());
    }

    #[test]
    fn assertion_verifies_signature_counter_origin_and_rp() {
        let (mut f, c) = (Fake::new(), cfg());
        let mut cred = f.stored("key");
        let o = c.origins[0].clone();
        let cd = Fake::client_data("webauthn.get", "ch1", &o);
        let (ad, sig) = f.assert(&c.rp_id, 0x01, &cd, 5);
        assert_eq!(verify_assertion(&c, "ch1", &cred, &cd, &ad, &sig), Ok(5));
        cred.sign_count = 5;
        // the same response again: counter has not advanced
        assert_eq!(
            verify_assertion(&c, "ch1", &cred, &cd, &ad, &sig),
            Err(WaError::Counter)
        );
        // a bad signature, a signature over other client data, another key
        let mut bad = sig.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        cred.sign_count = 0;
        assert_eq!(
            verify_assertion(&c, "ch1", &cred, &cd, &ad, &bad),
            Err(WaError::Signature)
        );
        let cd2 = Fake::client_data("webauthn.get", "ch1", &o);
        let cd2 = [cd2.as_slice(), b" "].concat();
        assert_eq!(
            verify_assertion(&c, "ch1", &cred, &cd2, &ad, &sig),
            Err(WaError::Signature)
        );
        let other = Fake::new().stored("x");
        assert_eq!(
            verify_assertion(&c, "ch1", &other, &cd, &ad, &sig),
            Err(WaError::Signature)
        );
        // wrong challenge / origin / rp / presence
        assert!(verify_assertion(&c, "zzz", &cred, &cd, &ad, &sig).is_err());
        let evil = Fake::client_data("webauthn.get", "ch1", "https://evil.example");
        let (ad2, sig2) = f.assert(&c.rp_id, 0x01, &evil, 6);
        assert_eq!(
            verify_assertion(&c, "ch1", &cred, &evil, &ad2, &sig2),
            Err(WaError::Origin)
        );
        let (ad3, sig3) = f.assert("evil.example", 0x01, &cd, 6);
        assert_eq!(
            verify_assertion(&c, "ch1", &cred, &cd, &ad3, &sig3),
            Err(WaError::RpId)
        );
        let (ad4, sig4) = f.assert(&c.rp_id, 0x00, &cd, 6);
        assert_eq!(
            verify_assertion(&c, "ch1", &cred, &cd, &ad4, &sig4),
            Err(WaError::UserPresence)
        );
        assert!(matches!(
            verify_assertion(&c, "ch1", &cred, &cd, &[0; 10], &sig),
            Err(WaError::Malformed(_))
        ));
    }

    #[test]
    fn counter_zero_authenticators_work_but_a_regression_does_not() {
        let (mut f, c) = (Fake::new(), cfg());
        let mut cred = f.stored("k");
        let cd = Fake::client_data("webauthn.get", "c", &c.origins[0]);
        let (ad, sig) = f.assert(&c.rp_id, 0x01, &cd, 0);
        assert_eq!(verify_assertion(&c, "c", &cred, &cd, &ad, &sig), Ok(0));
        cred.sign_count = 9;
        let (ad, sig) = f.assert(&c.rp_id, 0x01, &cd, 3);
        assert_eq!(
            verify_assertion(&c, "c", &cred, &cd, &ad, &sig),
            Err(WaError::Counter)
        );
        let (ad, sig) = f.assert(&c.rp_id, 0x01, &cd, 0);
        assert_eq!(
            verify_assertion(&c, "c", &cred, &cd, &ad, &sig),
            Err(WaError::Counter)
        );
    }

    #[test]
    fn challenges_are_single_use_owned_and_expire() {
        let mut list = Vec::new();
        let mk = |id: &str, user: &str, kind: &str, exp: i64| WaChallenge {
            id: id.into(),
            user: user.into(),
            kind: kind.into(),
            challenge: "c".into(),
            exp,
        };
        store_challenge(&mut list, mk("a", "ann", "assert", 100), 0);
        assert!(take_challenge(&mut list, "a", "ann", "assert", 50).is_some());
        assert!(
            take_challenge(&mut list, "a", "ann", "assert", 50).is_none(),
            "single use"
        );
        // wrong owner or kind burns it
        store_challenge(&mut list, mk("b", "ann", "assert", 100), 0);
        assert!(take_challenge(&mut list, "b", "bob", "assert", 50).is_none());
        assert!(take_challenge(&mut list, "b", "ann", "assert", 50).is_none());
        store_challenge(&mut list, mk("c", "ann", "register", 100), 0);
        assert!(take_challenge(&mut list, "c", "ann", "assert", 50).is_none());
        // expired
        store_challenge(&mut list, mk("d", "ann", "assert", 100), 0);
        assert!(take_challenge(&mut list, "d", "ann", "assert", 100).is_none());
        // per-user cap and pruning of expired entries
        for i in 0..8 {
            store_challenge(&mut list, mk(&format!("x{i}"), "ann", "assert", 1000), 0);
        }
        assert_eq!(list.len(), MAX_CHALLENGES_PER_USER);
        store_challenge(&mut list, mk("late", "bob", "assert", 5000), 2000);
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn options_name_rp_and_credentials() {
        let (f, c) = (Fake::new(), cfg());
        let creds = vec![f.stored("k")];
        let r = registration_options(&c, "ann", "Ann", &creds, "chal", false);
        assert_eq!(r["rp"]["id"], "veyron.example.com");
        assert_eq!(r["attestation"], "none");
        assert_eq!(r["pubKeyCredParams"][0]["alg"], -7);
        assert_eq!(r["excludeCredentials"][0]["id"], creds[0].id);
        let a = assertion_options(&c, &creds, "chal");
        assert_eq!(a["rpId"], "veyron.example.com");
        assert_eq!(a["allowCredentials"][0]["id"], creds[0].id);
        assert!(WEBAUTHN_NOTE.contains("Not verified on hardware"));
    }
}
