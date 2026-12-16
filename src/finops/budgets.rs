// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Budgets: a monthly limit over a scope, with alert thresholds, kept server-side in
//! ConfigMaps (`veyron-system`, label `veyron.io/type=budget`).
//!
//! Spend is the projected monthly run-rate from [`super::chargeback`] (configured size x
//! configured unit prices), not spend accrued so far: no cost history is recorded.
//!
//! Scopes: `all`, `namespace:NAME`, `label:KEY=VALUE` (a Machine label), `tenant:ID`.
//!
//! Alerts: each threshold fires at most once per calendar month (UTC). [`due`] says which
//! thresholds are newly crossed; the caller hands them to a [`BudgetAlertSink`] and records only
//! the delivered ones with [`BudgetState::after`], so a failed delivery is retried on the next
//! evaluation. There is no alert-rule API to hook into yet: the alerts slice implements
//! [`BudgetAlertSink`] to route these into notification channels. Until then the only sink is
//! [`LogSink`], and `POST /costs/budgets/evaluate` returns what fired.

use super::{
    chargeback::{ChargebackReport, GroupBy, valid_label_key},
    round2,
};
use k8s_openapi::api::core::v1::ConfigMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const BUDGET_NAMESPACE: &str = "veyron-system";
pub const BUDGET_LABEL: &str = "veyron.io/type";
pub const BUDGET_LABEL_VALUE: &str = "budget";
const SPEC_KEY: &str = "budget.json";
const STATE_KEY: &str = "state.json";
pub const DEFAULT_THRESHOLDS: [f64; 2] = [80.0, 100.0];

pub fn configmap_name(budget: &str) -> String {
    format!("veyron-budget-{budget}")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    All,
    Namespace(String),
    Label { key: String, value: String },
    Tenant(String),
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

impl Scope {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s == "all" || s == "global" {
            return Ok(Self::All);
        }
        if let Some(ns) = s.strip_prefix("namespace:") {
            return if is_name(ns) {
                Ok(Self::Namespace(ns.into()))
            } else {
                Err(format!(
                    "scope '{s}': namespace needs a real namespace name"
                ))
            };
        }
        if let Some(t) = s.strip_prefix("tenant:") {
            return if is_name(t) {
                Ok(Self::Tenant(t.into()))
            } else {
                Err(format!("scope '{s}': tenant needs a tenant id"))
            };
        }
        if let Some(kv) = s.strip_prefix("label:") {
            if let Some((k, v)) = kv.split_once('=') {
                if valid_label_key(k) && !v.is_empty() && v.len() <= 63 {
                    return Ok(Self::Label {
                        key: k.into(),
                        value: v.into(),
                    });
                }
            }
            return Err(format!("scope '{s}': use label:KEY=VALUE"));
        }
        Err(format!(
            "unknown scope '{s}' (use all, namespace:NAME, label:KEY=VALUE or tenant:ID)"
        ))
    }

    pub fn as_text(&self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Namespace(n) => format!("namespace:{n}"),
            Self::Label { key, value } => format!("label:{key}={value}"),
            Self::Tenant(t) => format!("tenant:{t}"),
        }
    }

    pub fn group_by(&self) -> GroupBy {
        match self {
            Self::All | Self::Namespace(_) => GroupBy::Namespace,
            Self::Label { key, .. } => GroupBy::Label(key.clone()),
            Self::Tenant(_) => GroupBy::Tenant,
        }
    }

    /// The scope's monthly run-rate in a report grouped by [`Scope::group_by`].
    pub fn spend(&self, report: &ChargebackReport) -> f64 {
        let line = |g: &str| {
            report
                .lines
                .iter()
                .find(|l| l.group == g)
                .map_or(0.0, |l| l.total_cost)
        };
        match self {
            Self::All => report.total_cost,
            Self::Namespace(n) => line(n),
            Self::Label { value, .. } => line(value),
            Self::Tenant(t) => line(t),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    pub name: String,
    /// See [`Scope::parse`].
    pub scope: String,
    pub monthly_limit: f64,
    /// Percent of the limit; each fires one alert per month.
    pub thresholds: Vec<f64>,
}

impl Budget {
    /// Checks and normalises (sorted, de-duplicated thresholds; default `[80, 100]`).
    pub fn validated(mut self) -> Result<Self, String> {
        if !is_name(&self.name) || self.name.len() > 40 {
            return Err(
                "budget name: lowercase letters, digits and '-', at most 40 characters".into(),
            );
        }
        Scope::parse(&self.scope)?;
        if !(self.monthly_limit.is_finite() && self.monthly_limit > 0.0) {
            return Err(format!(
                "monthly limit must be above 0, got {}",
                self.monthly_limit
            ));
        }
        if self.thresholds.is_empty() {
            self.thresholds = DEFAULT_THRESHOLDS.to_vec();
        }
        if self.thresholds.len() > 8 {
            return Err("at most 8 thresholds".into());
        }
        if let Some(bad) = self
            .thresholds
            .iter()
            .find(|t| !(t.is_finite() && **t > 0.0 && **t <= 200.0))
        {
            return Err(format!(
                "threshold {bad} must be above 0 and at most 200 (percent of the limit)"
            ));
        }
        self.thresholds.sort_by(f64::total_cmp);
        self.thresholds.dedup();
        Ok(self)
    }

    pub fn scope(&self) -> Result<Scope, String> {
        Scope::parse(&self.scope)
    }
}

/// A budget with where its run-rate stands now.
#[derive(Debug, Clone, Serialize)]
pub struct BudgetView {
    #[serde(flatten)]
    pub budget: Budget,
    pub current_spend: f64,
    pub percent_used: f64,
    /// `healthy`, `warning` (a threshold below 100 crossed) or `exceeded`.
    pub status: &'static str,
    pub thresholds_crossed: Vec<f64>,
    pub alerted_this_month: Vec<f64>,
    /// Legacy field: the first threshold, as the old API called it.
    pub alert_threshold_percent: f64,
    /// Legacy field: the namespace for `namespace:` scopes, `all` for `all`, else the scope text.
    pub namespace: String,
}

pub fn view(budget: &Budget, spend: f64, state: &BudgetState, month: &str) -> BudgetView {
    let pct = if budget.monthly_limit > 0.0 {
        spend / budget.monthly_limit * 100.0
    } else {
        0.0
    };
    let crossed: Vec<f64> = budget
        .thresholds
        .iter()
        .copied()
        .filter(|t| pct >= *t)
        .collect();
    let status = if pct >= 100.0 {
        "exceeded"
    } else if !crossed.is_empty() {
        "warning"
    } else {
        "healthy"
    };
    let scope = budget.scope().unwrap_or(Scope::All);
    BudgetView {
        current_spend: round2(spend),
        percent_used: round2(pct),
        status,
        thresholds_crossed: crossed,
        alerted_this_month: if state.month == month {
            state.fired.clone()
        } else {
            vec![]
        },
        alert_threshold_percent: budget.thresholds.first().copied().unwrap_or(80.0),
        namespace: match &scope {
            Scope::Namespace(n) => n.clone(),
            Scope::All => "all".into(),
            other => other.as_text(),
        },
        budget: budget.clone(),
    }
}

/// Which thresholds have already alerted, and in which month.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetState {
    pub month: String,
    pub fired: Vec<f64>,
}

impl BudgetState {
    /// The state once `delivered` thresholds have alerted in `month`. A new month starts clean.
    pub fn after(&self, month: &str, delivered: &[f64]) -> Self {
        let mut fired = if self.month == month {
            self.fired.clone()
        } else {
            vec![]
        };
        for d in delivered {
            if !fired.contains(d) {
                fired.push(*d);
            }
        }
        fired.sort_by(f64::total_cmp);
        Self {
            month: month.into(),
            fired,
        }
    }
}

pub fn month_of(now: chrono::DateTime<chrono::Utc>) -> String {
    now.format("%Y-%m").to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BudgetAlert {
    pub budget: String,
    pub scope: String,
    pub threshold_percent: f64,
    pub spend: f64,
    pub monthly_limit: f64,
    pub currency: String,
    pub month: String,
    pub message: String,
}

/// Where a due alert goes. The alerts slice implements this over notification channels.
pub trait BudgetAlertSink {
    /// `Err` leaves the threshold unrecorded so the next evaluation tries again.
    fn deliver(&self, alert: &BudgetAlert) -> Result<(), String>;
}

/// Writes to the server log. The default until a notification sink is wired in.
pub struct LogSink;

impl BudgetAlertSink for LogSink {
    fn deliver(&self, alert: &BudgetAlert) -> Result<(), String> {
        log::warn!("budget alert: {}", alert.message);
        Ok(())
    }
}

/// Thresholds crossed by `spend` that have not alerted yet this month.
pub fn due(
    budget: &Budget,
    spend: f64,
    state: &BudgetState,
    month: &str,
    currency: &str,
) -> Vec<BudgetAlert> {
    let pct = if budget.monthly_limit > 0.0 {
        spend / budget.monthly_limit * 100.0
    } else {
        0.0
    };
    let already: &[f64] = if state.month == month {
        &state.fired
    } else {
        &[]
    };
    budget
        .thresholds
        .iter()
        .copied()
        .filter(|t| pct >= *t && !already.contains(t))
        .map(|t| BudgetAlert {
            budget: budget.name.clone(),
            scope: budget.scope.clone(),
            threshold_percent: t,
            spend: round2(spend),
            monthly_limit: budget.monthly_limit,
            currency: currency.into(),
            month: month.into(),
            message: format!(
                "Budget '{}' ({}) projected run-rate {} {} is {:.0}% of its {} {} monthly limit (threshold {t}%).",
                budget.name,
                budget.scope,
                round2(spend),
                currency,
                pct,
                budget.monthly_limit,
                currency
            ),
        })
        .collect()
}

pub fn to_configmap(b: &Budget) -> ConfigMap {
    let labels = BTreeMap::from([
        (BUDGET_LABEL.to_string(), BUDGET_LABEL_VALUE.to_string()),
        ("veyron.io/budget-name".to_string(), b.name.clone()),
    ]);
    ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(configmap_name(&b.name)),
            namespace: Some(BUDGET_NAMESPACE.into()),
            labels: Some(labels),
            ..Default::default()
        },
        data: Some(BTreeMap::from([(
            SPEC_KEY.to_string(),
            serde_json::to_string(b).unwrap_or_default(),
        )])),
        ..Default::default()
    }
}

/// A budget from its ConfigMap: the current `budget.json` form, or the older flat keys
/// (`namespace`, `monthly_limit`, `alert_threshold_percent`) written by earlier versions.
pub fn from_configmap(cm: &ConfigMap) -> Option<Budget> {
    let data = cm.data.as_ref()?;
    if let Some(raw) = data.get(SPEC_KEY) {
        return serde_json::from_str(raw).ok();
    }
    let ns = data.get("namespace")?;
    let t: f64 = data
        .get("alert_threshold_percent")
        .and_then(|v| v.parse().ok())
        .unwrap_or(80.0);
    Some(Budget {
        name: data.get("name")?.clone(),
        scope: if ns == "all" {
            "all".into()
        } else {
            format!("namespace:{ns}")
        },
        monthly_limit: data.get("monthly_limit")?.parse().ok()?,
        thresholds: if t < 100.0 {
            vec![t, 100.0]
        } else {
            vec![100.0]
        },
    })
}

pub fn state_from_configmap(cm: &ConfigMap) -> BudgetState {
    cm.data
        .as_ref()
        .and_then(|d| d.get(STATE_KEY))
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}

/// Merge-patch body that records `state` without touching the budget itself.
pub fn state_patch(state: &BudgetState) -> serde_json::Value {
    serde_json::json!({"data": {STATE_KEY: serde_json::to_string(state).unwrap_or_default()}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(limit: f64, thresholds: &[f64]) -> Budget {
        Budget {
            name: "dev".into(),
            scope: "namespace:dev".into(),
            monthly_limit: limit,
            thresholds: thresholds.to_vec(),
        }
    }

    #[test]
    fn scopes_parse_round_trip_and_explain_errors() {
        for s in ["all", "namespace:dev", "label:team=red", "tenant:acme"] {
            assert_eq!(Scope::parse(s).unwrap().as_text(), s);
        }
        assert_eq!(Scope::parse("global").unwrap(), Scope::All);
        assert!(Scope::parse("namespace:").is_err());
        assert!(
            Scope::parse("label:team")
                .unwrap_err()
                .contains("KEY=VALUE")
        );
        assert!(
            Scope::parse("team:x")
                .unwrap_err()
                .contains("unknown scope")
        );
    }

    #[test]
    fn validation_normalises_thresholds_and_rejects_nonsense() {
        let b = budget(100.0, &[100.0, 50.0, 50.0]).validated().unwrap();
        assert_eq!(b.thresholds, vec![50.0, 100.0]);
        assert_eq!(
            budget(100.0, &[]).validated().unwrap().thresholds,
            vec![80.0, 100.0]
        );
        assert!(budget(0.0, &[]).validated().is_err());
        assert!(budget(f64::NAN, &[]).validated().is_err());
        assert!(budget(10.0, &[0.0]).validated().is_err());
        assert!(budget(10.0, &[500.0]).validated().is_err());
        let mut bad = budget(10.0, &[]);
        bad.name = "Bad_Name".into();
        assert!(bad.validated().is_err());
    }

    #[test]
    fn each_threshold_alerts_once_per_month() {
        let b = budget(100.0, &[50.0, 80.0, 100.0]);
        let mut st = BudgetState::default();
        // 60%: only the 50% threshold.
        let d = due(&b, 60.0, &st, "2026-12", "USD");
        assert_eq!(
            d.iter().map(|a| a.threshold_percent).collect::<Vec<_>>(),
            vec![50.0]
        );
        st = st.after("2026-12", &[50.0]);
        assert!(
            due(&b, 60.0, &st, "2026-12", "USD").is_empty(),
            "no repeat in the month"
        );
        // 120%: the two others, not 50 again.
        let d = due(&b, 120.0, &st, "2026-12", "USD");
        assert_eq!(
            d.iter().map(|a| a.threshold_percent).collect::<Vec<_>>(),
            vec![80.0, 100.0]
        );
        // A new month starts clean.
        let d = due(&b, 60.0, &st, "2027-01", "USD");
        assert_eq!(d.len(), 1);
        assert_eq!(st.after("2027-01", &[]).fired, Vec::<f64>::new());
    }

    #[test]
    fn a_failed_delivery_is_not_recorded() {
        let b = budget(100.0, &[80.0]);
        let st = BudgetState::default();
        let d = due(&b, 90.0, &st, "2026-12", "USD");
        // The caller records only delivered thresholds; nothing delivered keeps it due.
        let st = st.after("2026-12", &[]);
        assert_eq!(due(&b, 90.0, &st, "2026-12", "USD"), d);
    }

    #[test]
    fn status_follows_thresholds() {
        let b = budget(100.0, &[80.0, 100.0]);
        let st = BudgetState::default();
        assert_eq!(view(&b, 10.0, &st, "m").status, "healthy");
        assert_eq!(view(&b, 85.0, &st, "m").status, "warning");
        let v = view(&b, 100.0, &st, "m");
        assert_eq!(v.status, "exceeded");
        assert_eq!(v.namespace, "dev");
        assert_eq!(v.alert_threshold_percent, 80.0);
    }

    #[test]
    fn configmap_round_trip_and_legacy_keys() {
        let b = budget(250.0, &[70.0, 100.0]);
        assert_eq!(from_configmap(&to_configmap(&b)).unwrap(), b);
        let legacy = ConfigMap {
            data: Some(BTreeMap::from([
                ("name".to_string(), "old".to_string()),
                ("namespace".to_string(), "all".to_string()),
                ("monthly_limit".to_string(), "500".to_string()),
                ("alert_threshold_percent".to_string(), "90".to_string()),
            ])),
            ..Default::default()
        };
        let l = from_configmap(&legacy).unwrap();
        assert_eq!(
            (l.scope.as_str(), l.thresholds.clone()),
            ("all", vec![90.0, 100.0])
        );
        let st = BudgetState {
            month: "2026-12".into(),
            fired: vec![80.0],
        };
        let mut cm = to_configmap(&b);
        cm.data
            .as_mut()
            .unwrap()
            .insert(STATE_KEY.into(), serde_json::to_string(&st).unwrap());
        assert_eq!(state_from_configmap(&cm), st);
    }

    #[test]
    fn scope_spend_reads_the_matching_line() {
        use crate::finops::{chargeback::*, pricing::Pricing};
        let p = Pricing::default();
        let r = ChargebackReport {
            group_by: "namespace".into(),
            currency: "USD".into(),
            period: "monthly",
            basis: "",
            lines: vec![ChargebackLine {
                group: "dev".into(),
                total_cost: 30.0,
                ..Default::default()
            }],
            total_cost: 30.0,
            unpriced_machines: 0,
            pricing: p,
            notes: vec![],
        };
        assert_eq!(Scope::Namespace("dev".into()).spend(&r), 30.0);
        assert_eq!(Scope::Namespace("prod".into()).spend(&r), 0.0);
        assert_eq!(Scope::All.spend(&r), 30.0);
    }
}
