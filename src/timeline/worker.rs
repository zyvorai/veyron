// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The recorder loop. Only the replica holding the scheduler Lease records (the same lease the
//! snapshot scheduler uses), so two API pods do not write the same chunks.

use super::collect::observe;
use super::record::{Config, Outcome, record};
use super::store::KubeStore;

/// One pass: read the cluster, store a frame. Errors are logged; the frame is simply missing.
pub async fn tick(kube: &crate::kube::KubeClient, namespace: &str, cfg: &Config) {
    let obs = match observe(kube).await {
        Ok(o) => o,
        Err(e) => {
            log::warn!("timeline: no frame this time: {e}");
            return;
        }
    };
    let store = KubeStore::new(kube.client(), namespace);
    match record(&store, cfg, chrono::Utc::now(), obs).await {
        Ok(Outcome::Recorded {
            seq,
            bytes,
            full,
            dropped_chunks,
        }) => log::debug!(
            "timeline: frame stored (chunk {seq}, {bytes} bytes, full={full}, dropped {dropped_chunks} old chunk(s))"
        ),
        Ok(Outcome::Skipped(why)) => log::warn!("timeline: frame not stored: {why}"),
        Err(e) => log::warn!("timeline: {e}"),
    }
}

pub fn spawn(kube: crate::kube::KubeClient, namespace: String) {
    let cfg = Config::from_env();
    if !cfg.enabled() {
        log::info!("timeline recorder disabled (VEYRON_TIMELINE_INTERVAL_SECS=0)");
        return;
    }
    let lease_ns = std::env::var("VEYRON_SCHEDULER_LEASE_NAMESPACE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| namespace.clone());
    let lease_off = std::env::var("VEYRON_SCHEDULER_LEASE_DISABLED")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let holder = crate::snapshots::scheduler_lease::scheduler_holder_identity();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(cfg.interval_secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if !lease_off {
                match crate::snapshots::scheduler_lease::acquire_snapshot_scheduler_leader(
                    kube.client(),
                    &lease_ns,
                    &holder,
                )
                .await
                {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        log::warn!("timeline: lease (namespace={lease_ns}): {e}");
                        continue;
                    }
                }
            }
            tick(&kube, &namespace, &cfg).await;
        }
    });
}
