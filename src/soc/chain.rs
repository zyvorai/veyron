// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Tamper-evident hash chain over the stored SOC event log (the API audit trail).
//!
//! Every event appended by `store::append_events` is sealed: its `chain` link holds the hash of
//! the previous event and `SHA-256(domain | prev | event-without-link)`. [`verify`] recomputes
//! every hash and checks that each event points at the one before it, so an edited, inserted,
//! reordered or removed-from-the-middle event is detected.
//!
//! What this does not do: the log keeps only the newest events, so dropping the oldest ones is
//! normal and not an error, and a truncated tail cannot be seen from the log alone. The chain is
//! unkeyed, so someone who can rewrite the whole ConfigMap can also recompute it. The export to
//! a SIEM (Splunk, Elastic, Sentinel, QRadar, syslog) is the off-cluster copy to compare with.

use super::event::{ChainLink, SecurityEvent};
use serde::Serialize;
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"veyron-audit-chain-v1";

fn link_hash(prev: &str, ev: &SecurityEvent) -> String {
    let mut bare = ev.clone();
    bare.chain = None;
    let body = serde_json::to_vec(&bare).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(DOMAIN);
    h.update((prev.len() as u32).to_be_bytes());
    h.update(prev.as_bytes());
    h.update(&body);
    hex::encode(h.finalize())
}

/// Hash of the newest chained event, the `prev` for the next one (empty for a fresh log).
pub fn tail_hash(events: &[SecurityEvent]) -> String {
    events
        .last()
        .and_then(|e| e.chain.as_ref())
        .map(|c| c.hash.clone())
        .unwrap_or_default()
}

/// Seal `new` events onto `existing`, in order.
pub fn seal(existing: &[SecurityEvent], new: &mut [SecurityEvent]) {
    let mut prev = tail_hash(existing);
    for ev in new {
        let hash = link_hash(&prev, ev);
        ev.chain = Some(ChainLink {
            prev: prev.clone(),
            hash: hash.clone(),
        });
        prev = hash;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainReport {
    pub ok: bool,
    pub total: usize,
    pub chained: usize,
    /// Events written before the chain existed (only valid at the start of the log).
    pub unchained: usize,
    pub first_break: Option<ChainBreak>,
    pub note: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainBreak {
    pub index: usize,
    pub event_id: String,
    pub reason: String,
}

const NOTE: &str = "Checks that stored events were not edited, inserted or removed from the \
middle. Dropping the oldest events is normal retention; a removed tail and a fully recomputed \
chain cannot be seen from the log alone, so compare with your SIEM copy.";

pub fn verify(events: &[SecurityEvent]) -> ChainReport {
    let mut chained = 0;
    let mut unchained = 0;
    let mut prev_hash: Option<&str> = None;
    let mut first_break = None;
    for (i, ev) in events.iter().enumerate() {
        let broke = |reason: &str| ChainBreak {
            index: i,
            event_id: ev.id.clone(),
            reason: reason.to_string(),
        };
        match &ev.chain {
            None if prev_hash.is_none() => unchained += 1,
            None => {
                first_break = Some(broke("event has no chain link after chained events"));
                break;
            }
            Some(link) => {
                if let Some(p) = prev_hash
                    && link.prev != p
                {
                    first_break = Some(broke("event does not follow the previous event"));
                    break;
                }
                if link_hash(&link.prev, ev) != link.hash {
                    first_break = Some(broke("event content does not match its hash"));
                    break;
                }
                chained += 1;
                prev_hash = Some(&link.hash);
            }
        }
    }
    ChainReport {
        ok: first_break.is_none(),
        total: events.len(),
        chained,
        unchained,
        first_break,
        note: NOTE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(n: usize) -> Vec<SecurityEvent> {
        let mut out: Vec<SecurityEvent> = Vec::new();
        for i in 0..n {
            let mut e = vec![
                SecurityEvent::new("audit", "low", "veyron", format!("event {i}"))
                    .with_actor("alice"),
            ];
            seal(&out, &mut e);
            out.extend(e);
        }
        out
    }

    #[test]
    fn an_intact_log_verifies_and_empty_is_ok() {
        let r = verify(&log(5));
        assert!(r.ok && r.chained == 5 && r.unchained == 0 && r.first_break.is_none());
        assert!(verify(&[]).ok);
    }

    #[test]
    fn editing_an_event_is_detected_at_that_event() {
        let mut l = log(4);
        l[2].actor = "mallory".into();
        let b = verify(&l).first_break.unwrap();
        assert_eq!(b.index, 2);
        assert!(b.reason.contains("content"));
    }

    #[test]
    fn removing_or_reordering_the_middle_is_detected() {
        let mut l = log(5);
        l.remove(2);
        assert_eq!(verify(&l).first_break.unwrap().index, 2);
        let mut l = log(5);
        l.swap(1, 3);
        assert!(!verify(&l).ok);
    }

    #[test]
    fn dropping_the_oldest_events_is_normal_retention() {
        let l = log(6);
        assert!(verify(&l[3..]).ok);
    }

    #[test]
    fn stripping_a_link_after_chained_events_is_detected() {
        let mut l = log(3);
        l[1].chain = None;
        assert_eq!(verify(&l).first_break.unwrap().index, 1);
    }

    #[test]
    fn legacy_events_before_the_chain_are_counted_not_failed() {
        let mut l: Vec<SecurityEvent> = vec![SecurityEvent::new("audit", "low", "veyron", "old")];
        for i in 0..2 {
            let mut e = vec![SecurityEvent::new(
                "audit",
                "low",
                "veyron",
                format!("n{i}"),
            )];
            seal(&l, &mut e);
            l.extend(e);
        }
        let r = verify(&l);
        assert!(r.ok && r.unchained == 1 && r.chained == 2);
    }
}
