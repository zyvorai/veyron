// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Snapshot schedules persisted as labeled ConfigMaps (`veyron.io/type=snapshot-schedule`).
//! Evaluated periodically by the web API while the process runs (UTC cron).

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use cron::Schedule;
use k8s_openapi::api::core::v1::ConfigMap;
use kube::{
    Api, Client,
    api::{DeleteParams, ListParams, PostParams},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::str::FromStr;

/// Payload stored in ConfigMap `data["schedule.json"]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotScheduleRecord {
    pub vm_name: String,
    #[serde(default)]
    pub enabled: bool,
    /// Cron in UTC: standard 5-field, or 6-field with leading seconds.
    pub cron: String,
    #[serde(default)]
    pub snapshot_prefix: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run: Option<DateTime<Utc>>,
    /// After each scheduled snapshot, prune older snapshots beyond this count (0 = disabled).
    #[serde(default)]
    pub max_snapshots: u32,
}

pub const SCHEDULE_CM_LABEL_TYPE: &str = "snapshot-schedule";
pub const SCHEDULE_CM_DATA_KEY: &str = "schedule.json";

fn store_schedule_json(rec: &SnapshotScheduleRecord) -> Result<BTreeMap<String, String>> {
    let mut data = BTreeMap::new();
    let s = serde_json::to_string_pretty(rec)?;
    data.insert(SCHEDULE_CM_DATA_KEY.to_string(), s);
    Ok(data)
}

/// List snapshot schedules across the cluster.
pub async fn list_schedule_configmaps(client: Client) -> Result<Vec<ConfigMap>> {
    let cms: Api<ConfigMap> = Api::all(client.clone());
    let lp = ListParams::default().labels("veyron.io/type=snapshot-schedule");
    Ok(cms.list(&lp).await?.items)
}

pub async fn delete_schedule_cm(client: Client, namespace: &str, name: &str) -> Result<()> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    cms.delete(name, &DeleteParams::default()).await?;
    Ok(())
}

/// The `cron` crate requires a leading seconds field; accept standard 5-field
/// cron by running it at second 0.
pub fn normalize_cron(expr: &str) -> String {
    let expr = expr.trim();
    if expr.split_whitespace().count() == 5 {
        format!("0 {expr}")
    } else {
        expr.to_string()
    }
}

/// Create a snapshot schedule ConfigMap.
pub async fn upsert_schedule_cm(
    client: Client,
    namespace: &str,
    vm_name: &str,
    cron_expr: &str,
    snapshot_prefix: Option<&str>,
    enabled: bool,
    max_snapshots: u32,
) -> Result<String> {
    let cron_expr = normalize_cron(cron_expr);
    Schedule::from_str(&cron_expr).context("invalid cron expression")?;

    let id: u64 = rand::random();
    let cm_name = format!("veyron-sschedule-{id:x}");

    let rec = SnapshotScheduleRecord {
        vm_name: vm_name.to_string(),
        enabled,
        cron: cron_expr,
        snapshot_prefix: snapshot_prefix.unwrap_or("sched").to_string(),
        last_run: None,
        max_snapshots,
    };

    let data = store_schedule_json(&rec)?;

    let mut labels = BTreeMap::new();
    labels.insert(
        "veyron.io/type".to_string(),
        SCHEDULE_CM_LABEL_TYPE.to_string(),
    );
    labels.insert("veyron.io/vm".to_string(), vm_name.to_string());

    let cm = ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(cm_name.clone()),
            namespace: Some(namespace.to_string()),
            labels: Some(labels),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    cms.create(&PostParams::default(), &cm).await?;
    Ok(cm_name)
}

/// Periodically invoked from the HTTP server to create snapshots when cron matches (UTC).
pub async fn snapshot_schedule_tick(_client: Client) -> Result<()> {
    // On Kairon, kairon-controller runs native MachineSnapshotSchedules itself; creating
    // KubeVirt VirtualMachineSnapshots here would fail on a cluster without that CRD.
    return Ok(());
}

#[cfg(test)]
mod cron_tests {
    use super::*;

    #[test]
    fn five_field_cron_is_accepted() {
        assert_eq!(normalize_cron(" 0 2 * * * "), "0 0 2 * * *");
        assert!(Schedule::from_str(&normalize_cron("0 2 * * *")).is_ok());
    }

    #[test]
    fn six_field_cron_is_unchanged() {
        assert_eq!(normalize_cron("0 0 3 * * *"), "0 0 3 * * *");
        assert!(Schedule::from_str(&normalize_cron("*/30 * * * * *")).is_ok());
    }
}
