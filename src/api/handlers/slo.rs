// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! VM availability objectives, measured from what the cluster reports **right now**.
//!
//! Veyron records no availability history, so nothing here describes a window of time: there is
//! no 30-day budget, no 1h/24h burn rate and no projected exhaustion. Only machines that are
//! meant to be running count. Budget figures are percentages of the error budget (the
//! unavailability the target allows), and the burn rate is `unavailability / (1 - target)`.

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;
use crate::kairon::{Machine, POWER_PAUSED, POWER_RUNNING};

/// Availability target, in percent.
pub const TARGET: f64 = 99.9;
const SERVICE: &str = "kairon-machines";
/// The only window that can be reported without history.
const WINDOW: &str = "now";
/// Set while an idle sandbox is suspended on purpose.
const ANN_IDLE_SUSPENDED: &str = "kairon.zyvor.dev/idle-suspended";

/// Machines left out of the measurement because nobody expects them to be running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SloExcluded {
    /// `spec.powerState` is `Stopped` or `Halted`.
    pub stopped: usize,
    /// `spec.powerState` is `Paused`, or an idle sandbox was suspended.
    pub paused: usize,
    /// Being deleted.
    pub deleting: usize,
}

/// One point-in-time measurement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Machines meant to be running.
    pub eligible: usize,
    /// Eligible machines whose phase is `Running`.
    pub available: usize,
    pub excluded: SloExcluded,
}

impl Snapshot {
    pub fn of(machines: &[Machine]) -> Self {
        let mut snap = Snapshot::default();
        for m in machines {
            let idle_suspended = m
                .metadata
                .annotations
                .as_ref()
                .and_then(|a| a.get(ANN_IDLE_SUSPENDED))
                .is_some_and(|v| !v.is_empty());
            if m.metadata.deletion_timestamp.is_some() {
                snap.excluded.deleting += 1;
            } else if m.power_state() == POWER_PAUSED || idle_suspended {
                snap.excluded.paused += 1;
            } else if m.power_state() != POWER_RUNNING {
                snap.excluded.stopped += 1;
            } else {
                snap.eligible += 1;
                snap.available += usize::from(m.is_running());
            }
        }
        snap
    }

    /// Percent of eligible machines that are running; `None` when none are eligible.
    pub fn availability(&self) -> Option<f64> {
        (self.eligible > 0).then_some(self.available as f64 / self.eligible as f64 * 100.0)
    }

    /// `unavailability / (1 - target)`: 1.0 is exactly what the target allows.
    pub fn burn_rate(&self, target: f64) -> Option<f64> {
        self.availability().map(|a| (100.0 - a) / (100.0 - target))
    }

    /// Percent of the error budget in use (0-100) and whether it is overspent.
    pub fn budget_used(&self, target: f64) -> Option<(f64, bool)> {
        self.burn_rate(target)
            // Tolerance: exactly on target must not read as overspent through float error.
            .map(|burn| ((burn * 100.0).min(100.0), burn > 1.0 + 1e-9))
    }

    /// `met`, `at_risk` (below target, at least 99%), `breached`, or `no_data`.
    pub fn status(&self, target: f64) -> &'static str {
        match (self.availability(), self.budget_used(target)) {
            (Some(_), Some((_, false))) => "met",
            (Some(a), _) if a >= 99.0 => "at_risk",
            (Some(_), _) => "breached",
            _ => "no_data",
        }
    }
}

/// SLO objective
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SloObjective {
    pub name: String,
    pub service: String,
    pub sli_type: String,
    pub target: f64,
    /// Availability in percent; `null` when no machine is meant to be running.
    pub current: Option<f64>,
    /// Percent of the error budget left (0-100).
    pub error_budget_remaining: Option<f64>,
    /// Unavailability is above what the target allows.
    pub budget_overspent: bool,
    pub window: String,
    pub status: String,
    pub eligible_machines: usize,
    pub available_machines: usize,
    pub excluded: SloExcluded,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SloQuery {
    pub namespace: Option<String>,
}

/// Error budget burn rate for an SLO
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SloErrorBudget {
    pub slo_name: String,
    pub service: String,
    pub target: f64,
    pub current_availability: Option<f64>,
    /// The error budget itself: allowed unavailability, in availability percentage points.
    pub budget_total_percent: f64,
    /// Percent of the error budget in use (0-100).
    pub budget_consumed_percent: Option<f64>,
    /// Percent of the error budget left (0-100).
    pub budget_remaining_percent: Option<f64>,
    pub budget_overspent: bool,
    /// Burn rate of the current snapshot.
    pub burn_rate: Option<f64>,
    /// Always `null`: needs history, which Veyron does not record.
    pub burn_rate_1h: Option<f64>,
    /// Always `null`: needs history.
    pub burn_rate_24h: Option<f64>,
    /// Always `null`: needs history.
    pub projected_exhaustion_hours: Option<f64>,
    pub status: String,
    pub eligible_machines: usize,
    pub available_machines: usize,
    pub excluded: SloExcluded,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BurnRateQuery {
    pub namespace: Option<String>,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Two decimals, rounded down so a miss is never displayed as 100% or as the target.
fn floor2(v: f64) -> f64 {
    (v * 100.0 + 1e-6).floor() / 100.0
}

fn objective(namespace: &str, snap: Snapshot) -> SloObjective {
    let used = snap.budget_used(TARGET);
    SloObjective {
        name: format!("{namespace}-vm-availability"),
        service: SERVICE.to_string(),
        sli_type: "availability".to_string(),
        target: TARGET,
        current: snap.availability().map(floor2),
        error_budget_remaining: used.map(|(u, _)| floor2(100.0 - u)),
        budget_overspent: used.is_some_and(|(_, over)| over),
        window: WINDOW.to_string(),
        status: snap.status(TARGET).to_string(),
        eligible_machines: snap.eligible,
        available_machines: snap.available,
        excluded: snap.excluded,
    }
}

fn error_budget(namespace: &str, snap: Snapshot) -> SloErrorBudget {
    let o = objective(namespace, snap);
    SloErrorBudget {
        slo_name: o.name,
        service: o.service,
        target: o.target,
        current_availability: o.current,
        budget_total_percent: round2(100.0 - TARGET),
        budget_consumed_percent: o.error_budget_remaining.map(|left| round2(100.0 - left)),
        budget_remaining_percent: o.error_budget_remaining,
        budget_overspent: o.budget_overspent,
        burn_rate: snap.burn_rate(TARGET).map(round2),
        burn_rate_1h: None,
        burn_rate_24h: None,
        projected_exhaustion_hours: None,
        status: o.status,
        eligible_machines: o.eligible_machines,
        available_machines: o.available_machines,
        excluded: o.excluded,
    }
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/slo/objectives", get(list_slo_objectives))
        .route("/slo/burn-rate", get(list_slo_burn_rates))
        .with_state(state)
}

#[cfg(feature = "web")]
type SloError = (StatusCode, Json<serde_json::Value>);

/// The namespace's machines measured now; `None` when it has no machines at all.
#[cfg(feature = "web")]
async fn measure(
    state: &SharedState,
    namespace: Option<String>,
) -> Result<Option<(String, Snapshot)>, SloError> {
    let (client, namespace) = {
        let s = state.read().await;
        let namespace = namespace.unwrap_or_else(|| s.namespace.clone());
        (s.kube_client.clone(), namespace)
    };
    let machines = crate::api::vm_backend::list_machines(&client, &namespace)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": format!("Could not list machines: {e}") })),
            )
        })?;
    Ok((!machines.is_empty()).then(|| (namespace, Snapshot::of(&machines))))
}

/// VM availability objective for the namespace, as of now.
#[cfg(feature = "web")]
async fn list_slo_objectives(
    State(state): State<SharedState>,
    Query(query): Query<SloQuery>,
) -> Result<Json<Vec<SloObjective>>, SloError> {
    let measured = measure(&state, query.namespace).await?;
    Ok(Json(
        measured
            .map(|(ns, snap)| objective(&ns, snap))
            .into_iter()
            .collect(),
    ))
}

/// Error budget use and burn rate of the current snapshot.
#[cfg(feature = "web")]
async fn list_slo_burn_rates(
    State(state): State<SharedState>,
    Query(query): Query<BurnRateQuery>,
) -> Result<Json<Vec<SloErrorBudget>>, SloError> {
    let measured = measure(&state, query.namespace).await?;
    Ok(Json(
        measured
            .map(|(ns, snap)| error_budget(&ns, snap))
            .into_iter()
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn machine(power: Option<&str>, phase: &str) -> Machine {
        let mut m: Machine = serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "m", "namespace": "default"},
            "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"}},
            "status": {"phase": phase},
        }))
        .unwrap();
        m.spec.power_state = power.map(String::from);
        m
    }

    fn snap(available: usize, eligible: usize) -> Snapshot {
        Snapshot {
            eligible,
            available,
            ..Default::default()
        }
    }

    #[test]
    fn machines_not_meant_to_run_are_excluded() {
        let mut suspended = machine(None, "Paused");
        suspended
            .metadata
            .annotations
            .get_or_insert_default()
            .insert(ANN_IDLE_SUSPENDED.into(), "true".into());
        let s = Snapshot::of(&[
            machine(None, "Running"),
            machine(Some("Running"), "Running"),
            machine(Some("Stopped"), "Stopped"),
            machine(Some("Halted"), "Halted"),
            machine(Some("Paused"), "Paused"),
            suspended,
        ]);
        assert_eq!((s.available, s.eligible), (2, 2));
        assert_eq!((s.excluded.stopped, s.excluded.paused), (2, 2));
        assert_eq!(s.status(TARGET), "met");
    }

    #[test]
    fn a_machine_meant_to_run_but_down_counts() {
        let s = Snapshot::of(&[
            machine(Some("Running"), "Running"),
            machine(Some("Running"), "Failed"),
            machine(None, "Pending"),
        ]);
        assert_eq!((s.available, s.eligible), (1, 3));
        assert_eq!(s.status(TARGET), "breached");
    }

    #[test]
    fn healthy_objective_has_the_whole_budget_left() {
        let o = objective("all", snap(3, 3));
        assert_eq!(o.current, Some(100.0));
        assert_eq!(o.error_budget_remaining, Some(100.0));
        assert!(!o.budget_overspent);
        assert_eq!(o.window, "now");
        assert_eq!(error_budget("all", snap(3, 3)).burn_rate, Some(0.0));
    }

    #[test]
    fn overspent_budget_is_capped_and_flagged() {
        let b = error_budget("all", snap(2, 3));
        assert_eq!(b.current_availability, Some(66.66));
        assert_eq!(b.budget_consumed_percent, Some(100.0));
        assert_eq!(b.budget_remaining_percent, Some(0.0));
        assert!(b.budget_overspent);
        assert_eq!(b.burn_rate, Some(333.33));
        assert_eq!(b.status, "breached");
        assert_eq!(
            (
                b.burn_rate_1h,
                b.burn_rate_24h,
                b.projected_exhaustion_hours
            ),
            (None, None, None)
        );
    }

    #[test]
    fn partial_budget_use_and_exactly_on_target() {
        let half = error_budget("a", snap(1999, 2000));
        assert_eq!(half.budget_consumed_percent, Some(50.0));
        assert_eq!(half.burn_rate, Some(0.5));
        assert_eq!(half.status, "met");

        let edge = error_budget("a", snap(999, 1000));
        assert_eq!(edge.budget_consumed_percent, Some(100.0));
        assert!(!edge.budget_overspent);
        assert_eq!(edge.status, "met");

        assert_eq!(snap(995, 1000).status(TARGET), "at_risk");
    }

    #[test]
    fn nothing_eligible_reports_no_numbers() {
        let s = Snapshot::of(&[machine(Some("Stopped"), "Stopped")]);
        let b = error_budget("a", s);
        assert_eq!(b.status, "no_data");
        assert_eq!(b.current_availability, None);
        assert_eq!(b.budget_consumed_percent, None);
        assert_eq!(b.budget_remaining_percent, None);
        assert_eq!(b.burn_rate, None);
        assert_eq!(b.excluded.stopped, 1);
    }
}
