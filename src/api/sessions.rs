// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Console sessions: who is signed in, from where, and the means to end it.
//!
//! Every session token Veyron mints (password login and SSO) carries a session id (`sid`). The
//! id's record lives in one ConfigMap (`veyron-sessions`). A token whose record is revoked,
//! expired or missing is rejected by the auth layer, so revoking takes effect on the next
//! request. The record holds who, when and from where; it never holds the token itself.
//!
//! Read path: a short cache (3 s) fronts the ConfigMap. A revoke clears the cache of the replica
//! that handled it at once; other replicas see it within the TTL.

use crate::api::identity_store::{ModifyError, modify_doc, read_doc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SESSIONS_CM: &str = "veyron-sessions";
/// Oldest records are dropped past this many, so the ConfigMap stays well under its 1 MiB limit.
pub const MAX_SESSIONS: usize = 1000;
const CACHE_TTL: Duration = Duration::from_secs(3);
/// How long a stale copy may stand in when the ConfigMap cannot be read.
const STALE_GRACE: Duration = Duration::from_secs(60);
const MAX_UA: usize = 160;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionRecord {
    pub sid: String,
    pub subject: String,
    pub role: String,
    /// `password` or `sso`.
    pub source: String,
    pub issued_at: i64,
    pub expires_at: i64,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default)]
    pub revoked_at: Option<i64>,
    #[serde(default)]
    pub revoked_by: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionDoc {
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
}

/// A new session to record.
pub struct NewSession<'a> {
    pub subject: &'a str,
    pub role: &'a str,
    pub source: &'a str,
    pub ttl_secs: i64,
    pub ip: &'a str,
    pub user_agent: &'a str,
}

pub fn new_sid() -> String {
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

fn clean_ua(ua: &str) -> String {
    ua.chars()
        .filter(|c| !c.is_control())
        .take(MAX_UA)
        .collect()
}

impl SessionRecord {
    pub fn is_active(&self, now: i64) -> bool {
        self.revoked_at.is_none() && self.expires_at > now
    }
}

impl SessionDoc {
    /// Drops records that can no longer matter (expired) and trims to [`MAX_SESSIONS`], revoked
    /// records first, then the oldest.
    pub fn prune(&mut self, now: i64) {
        self.sessions.retain(|s| s.expires_at + 60 > now);
        if self.sessions.len() > MAX_SESSIONS {
            self.sessions
                .sort_by_key(|s| (s.revoked_at.is_none(), s.issued_at));
            let excess = self.sessions.len() - MAX_SESSIONS;
            self.sessions.drain(..excess);
        }
        self.sessions
            .sort_by_key(|s| std::cmp::Reverse(s.issued_at));
    }

    /// Whether a token carrying `sid` may still be used.
    pub fn is_valid(&self, sid: &str, now: i64) -> bool {
        self.sessions
            .iter()
            .any(|s| s.sid == sid && s.is_active(now))
    }

    pub fn active(&self, now: i64) -> Vec<&SessionRecord> {
        self.sessions.iter().filter(|s| s.is_active(now)).collect()
    }

    /// Revokes records matching `pick`; returns the sids that were active until now.
    fn revoke_where(
        &mut self,
        now: i64,
        by: &str,
        pick: impl Fn(&SessionRecord) -> bool,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for s in self.sessions.iter_mut().filter(|s| pick(s)) {
            if s.is_active(now) {
                s.revoked_at = Some(now);
                s.revoked_by = Some(by.to_string());
                out.push(s.sid.clone());
            }
        }
        out
    }

    pub fn revoke_sid(&mut self, sid: &str, now: i64, by: &str) -> Vec<String> {
        self.revoke_where(now, by, |s| s.sid == sid)
    }

    /// Subjects compare case-insensitively: an IdP may change the case of a user name.
    pub fn revoke_subject(&mut self, subject: &str, now: i64, by: &str) -> Vec<String> {
        self.revoke_where(now, by, |s| s.subject.eq_ignore_ascii_case(subject))
    }

    pub fn revoke_all(&mut self, now: i64, by: &str) -> Vec<String> {
        self.revoke_where(now, by, |_| true)
    }

    /// Hash of the set of active sessions, for the emergency revoke-all confirmation. It changes
    /// when anyone signs in or out, so a confirmation only covers what the admin was shown.
    pub fn plan_hash(&self, now: i64) -> String {
        let mut sids: Vec<&str> = self.active(now).iter().map(|s| s.sid.as_str()).collect();
        sids.sort_unstable();
        let mut h = Sha256::new();
        h.update(b"veyron-revoke-all/v1\n");
        for s in sids {
            h.update(s.as_bytes());
            h.update(b"\n");
        }
        hex::encode(&h.finalize()[..8])
    }
}

/// The API's view of a session. Never carries a token.
pub fn view(s: &SessionRecord, now: i64) -> serde_json::Value {
    let ts = |t: i64| {
        chrono::DateTime::from_timestamp(t, 0)
            .map(|d| d.to_rfc3339())
            .unwrap_or_default()
    };
    serde_json::json!({
        "id": s.sid,
        "user": s.subject,
        "role": s.role,
        "source": s.source,
        "issued_at": ts(s.issued_at),
        "expires_at": ts(s.expires_at),
        "ip": s.ip,
        "user_agent": s.user_agent,
        "active": s.is_active(now),
        "revoked_at": s.revoked_at.map(ts),
        "revoked_by": s.revoked_by,
    })
}

static CACHE: Mutex<Option<(Instant, SessionDoc)>> = Mutex::new(None);

fn clear_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[derive(Debug)]
pub struct SessionError(pub String);

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn store_err(e: ModifyError<std::convert::Infallible>) -> SessionError {
    match e {
        ModifyError::Store(m) => SessionError(m),
        ModifyError::Edit(never) => match never {},
    }
}

/// Records a new session and returns its id.
pub async fn record_session(
    client: &kube::Client,
    ns: &str,
    n: NewSession<'_>,
) -> Result<String, SessionError> {
    let now = chrono::Utc::now().timestamp();
    let sid = new_sid();
    let rec = SessionRecord {
        sid: sid.clone(),
        subject: n.subject.to_string(),
        role: n.role.to_string(),
        source: n.source.to_string(),
        issued_at: now,
        expires_at: now + n.ttl_secs,
        ip: n.ip.chars().take(64).collect(),
        user_agent: clean_ua(n.user_agent),
        revoked_at: None,
        revoked_by: None,
    };
    let result = modify_doc(client, ns, SESSIONS_CM, |d: &mut SessionDoc| {
        d.sessions.push(rec.clone());
        d.prune(now);
        Ok::<(), std::convert::Infallible>(())
    })
    .await;
    clear_cache();
    result.map_err(store_err)?;
    Ok(sid)
}

/// All records (active and recently revoked), newest first. Uncached: this is for the admin view.
pub async fn list_sessions(client: &kube::Client, ns: &str) -> Result<SessionDoc, SessionError> {
    let mut doc: SessionDoc = read_doc(client, ns, SESSIONS_CM)
        .await
        .map_err(SessionError)?;
    doc.prune(chrono::Utc::now().timestamp());
    Ok(doc)
}

/// Revokes by `pick` and returns the revoked sids.
async fn revoke(
    client: &kube::Client,
    ns: &str,
    f: impl Fn(&mut SessionDoc, i64) -> Vec<String>,
) -> Result<Vec<String>, SessionError> {
    let now = chrono::Utc::now().timestamp();
    let result = modify_doc(client, ns, SESSIONS_CM, |d: &mut SessionDoc| {
        d.prune(now);
        Ok::<_, std::convert::Infallible>(f(d, now))
    })
    .await;
    clear_cache();
    result.map_err(store_err)
}

pub async fn revoke_one(
    client: &kube::Client,
    ns: &str,
    sid: &str,
    by: &str,
) -> Result<Vec<String>, SessionError> {
    revoke(client, ns, |d, now| d.revoke_sid(sid, now, by)).await
}

pub async fn revoke_user(
    client: &kube::Client,
    ns: &str,
    subject: &str,
    by: &str,
) -> Result<Vec<String>, SessionError> {
    revoke(client, ns, |d, now| d.revoke_subject(subject, now, by)).await
}

/// Revokes every active session, but only if the active set is still the one `expect_hash`
/// covers. `Ok(None)` means the set changed since the plan was made.
pub async fn revoke_all_if(
    client: &kube::Client,
    ns: &str,
    by: &str,
    expect_hash: &str,
) -> Result<Option<Vec<String>>, SessionError> {
    let now = chrono::Utc::now().timestamp();
    let result = modify_doc(client, ns, SESSIONS_CM, |d: &mut SessionDoc| {
        d.prune(now);
        if d.plan_hash(now) != expect_hash {
            return Ok::<_, std::convert::Infallible>(None);
        }
        Ok(Some(d.revoke_all(now, by)))
    })
    .await;
    clear_cache();
    result.map_err(store_err)
}

/// The verdict from the short-lived cache alone, so the per-request check needs no cluster client
/// when the answer is fresh. `None`: the cache is cold or stale, or does not know this session
/// (it may have been created on another replica), so the store must be read.
pub fn cached_verdict(sid: &str) -> Option<bool> {
    let now = chrono::Utc::now().timestamp();
    let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (at, doc) = c.as_ref()?;
    if at.elapsed() >= CACHE_TTL {
        return None;
    }
    doc.sessions
        .iter()
        .find(|s| s.sid == sid)
        .map(|s| s.is_active(now))
}

/// Whether the token's session is still live. Fails closed when the store cannot be read and
/// no recent copy exists.
pub async fn session_is_valid(client: &kube::Client, ns: &str, sid: &str) -> bool {
    if let Some(v) = cached_verdict(sid) {
        return v;
    }
    let now = chrono::Utc::now().timestamp();
    let stale = {
        let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match c.as_ref() {
            Some((at, doc)) if at.elapsed() < STALE_GRACE => Some(doc.clone()),
            _ => None,
        }
    };
    match read_doc::<SessionDoc>(client, ns, SESSIONS_CM).await {
        Ok(doc) => {
            let ok = doc.is_valid(sid, now);
            *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), doc));
            ok
        }
        Err(e) => {
            log::warn!("session check: {e}");
            stale.is_some_and(|d| d.is_valid(sid, now))
        }
    }
}

/// Audit event for an identity change. Names the session id, user and actor, never a token.
pub async fn audit_identity(
    client: &kube::Client,
    ns: &str,
    actor: &str,
    action: &str,
    target: &str,
    outcome: &str,
    detail: &str,
) {
    log::info!("audit: {actor} {action} {target} ({outcome})");
    let mut ev = crate::soc::event::SecurityEvent::new(
        "audit",
        "medium",
        "veyron",
        format!("{action} {target}: {detail}"),
    )
    .with_actor(actor)
    .with_action(action)
    .with_target(target.to_string())
    .with_outcome(outcome);
    ev.labels.insert("area".into(), "identity".into());
    crate::soc::store::append_events(client, ns, vec![ev]).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(sid: &str, who: &str, issued: i64, exp: i64) -> SessionRecord {
        SessionRecord {
            sid: sid.into(),
            subject: who.into(),
            role: "write".into(),
            source: "password".into(),
            issued_at: issued,
            expires_at: exp,
            ip: "10.0.0.1".into(),
            user_agent: "ua".into(),
            revoked_at: None,
            revoked_by: None,
        }
    }

    fn doc() -> SessionDoc {
        SessionDoc {
            sessions: vec![
                rec("a", "alice", 100, 1000),
                rec("b", "alice", 110, 1000),
                rec("c", "bob", 120, 1000),
                rec("old", "carol", 1, 50),
            ],
        }
    }

    #[test]
    fn valid_until_revoked_or_expired() {
        let mut d = doc();
        assert!(d.is_valid("a", 500));
        assert!(!d.is_valid("old", 500), "expired");
        assert!(!d.is_valid("nope", 500), "unknown sid is rejected");
        d.revoke_sid("a", 500, "root");
        assert!(!d.is_valid("a", 500));
        assert!(d.is_valid("b", 500));
    }

    #[test]
    fn revoke_user_hits_only_that_user_case_insensitively() {
        let mut d = doc();
        let r = d.revoke_subject("ALICE", 500, "root");
        assert_eq!(r, vec!["a".to_string(), "b".to_string()]);
        assert!(d.is_valid("c", 500));
        assert_eq!(d.sessions[0].revoked_by.as_deref(), Some("root"));
        assert!(
            d.revoke_subject("alice", 501, "root").is_empty(),
            "already revoked"
        );
    }

    #[test]
    fn revoke_all_and_plan_hash() {
        let mut d = doc();
        let h = d.plan_hash(500);
        assert_eq!(h, doc().plan_hash(500), "stable");
        let mut changed = doc();
        changed.sessions.push(rec("z", "dave", 130, 1000));
        assert_ne!(
            h,
            changed.plan_hash(500),
            "a new sign-in invalidates the plan"
        );
        assert_eq!(d.revoke_all(500, "root").len(), 3);
        assert!(d.active(500).is_empty());
    }

    #[test]
    fn prune_drops_expired_and_caps() {
        let mut d = doc();
        d.prune(500);
        assert!(d.sessions.iter().all(|s| s.sid != "old"));
        let mut big = SessionDoc::default();
        for i in 0..(MAX_SESSIONS + 5) {
            big.sessions
                .push(rec(&format!("s{i}"), "u", i as i64, 100_000));
        }
        big.prune(10);
        assert_eq!(big.sessions.len(), MAX_SESSIONS);
        assert_eq!(
            big.sessions[0].sid,
            format!("s{}", MAX_SESSIONS + 4),
            "newest first"
        );
    }

    #[test]
    fn view_has_no_token_field() {
        let v = view(&doc().sessions[0], 500);
        let text = v.to_string();
        assert!(!text.contains("token"));
        assert_eq!(v["user"], "alice");
        assert_eq!(v["active"], true);
    }

    #[test]
    fn sids_are_random_and_long() {
        assert_ne!(new_sid(), new_sid());
        assert_eq!(new_sid().len(), 32);
        assert_eq!(clean_ua("a\nb\u{7}c"), "abc");
    }
}
