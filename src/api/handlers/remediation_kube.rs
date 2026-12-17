// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The real [`Env`] behind the remediation engine: ConfigMaps in the veyron-api namespace for the
//! config, the rules, the state and the bounded decision history; the Machine health score,
//! alerts, power operations, autoscaler policies, AI proposals and notification channels that
//! Veyron already has. Mock-only: only the logic in `remediation` is tested (fake cluster).

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, ListParams, Patch, PatchParams};

use super::remediation::{
    Action, Config, Decision, EngineState, Env, MOCK_ONLY, Mode, OPT_OUT_LABEL, Outcome,
    PROTECTED_LABEL, Rule, Signal, WindowCheck, check_windows, merge_history, tick,
};
use crate::kube::KubeClient;

const TYPE_LABEL: &str = "veyron.io/type";
pub const CONFIG_CM: &str = "veyron-remediation-config";
pub const STATE_CM: &str = "veyron-remediation-state";
pub const HISTORY_CM: &str = "veyron-remediation-history";
const RULE_PREFIX: &str = "veyron-remediation-rule-";
const RULE_TYPE: &str = "remediation-rule";
const ACTOR: &str = "remediation-engine";

pub struct KubeEnv {
    kube: KubeClient,
    namespace: String,
}

impl KubeEnv {
    pub fn new(kube: KubeClient, namespace: String) -> Self {
        KubeEnv { kube, namespace }
    }

    fn cms(&self) -> Api<ConfigMap> {
        Api::namespaced(self.kube.client(), &self.namespace)
    }

    async fn read<T: serde::de::DeserializeOwned + Default>(
        &self,
        name: &str,
        key: &str,
    ) -> Result<T, String> {
        match self.cms().get_opt(name).await.map_err(|e| e.to_string())? {
            None => Ok(T::default()),
            Some(cm) => match cm.data.as_ref().and_then(|d| d.get(key)) {
                None => Ok(T::default()),
                Some(raw) => serde_json::from_str(raw)
                    .map_err(|e| format!("{name} is unreadable ({e}); fix or delete it")),
            },
        }
    }

    async fn write<T: serde::Serialize>(
        &self,
        name: &str,
        key: &str,
        kind: &str,
        v: &T,
    ) -> Result<(), String> {
        let raw = serde_json::to_string(v).map_err(|e| e.to_string())?;
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(name.to_string()),
                namespace: Some(self.namespace.clone()),
                labels: Some(BTreeMap::from([(TYPE_LABEL.to_string(), kind.to_string())])),
                ..Default::default()
            },
            data: Some(BTreeMap::from([(key.to_string(), raw)])),
            ..Default::default()
        };
        self.cms()
            .patch(
                name,
                &PatchParams::apply("veyron-remediation").force(),
                &Patch::Apply(&cm),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

impl Env for KubeEnv {
    async fn config(&self) -> Result<Config, String> {
        self.read(CONFIG_CM, "config").await
    }

    async fn save_config(&self, c: &Config) -> Result<(), String> {
        self.write(CONFIG_CM, "config", "remediation-config", c)
            .await
    }

    async fn rules(&self) -> Result<Vec<Rule>, String> {
        let list = self
            .cms()
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={RULE_TYPE}")))
            .await
            .map_err(|e| e.to_string())?;
        let mut out: Vec<Rule> = list
            .items
            .iter()
            .filter_map(|cm| serde_json::from_str(cm.data.as_ref()?.get("rule")?).ok())
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn put_rule(&self, r: &Rule) -> Result<(), String> {
        self.write(&format!("{RULE_PREFIX}{}", r.name), "rule", RULE_TYPE, r)
            .await
    }

    async fn delete_rule(&self, name: &str) -> Result<bool, String> {
        match self
            .cms()
            .delete(&format!("{RULE_PREFIX}{name}"), &Default::default())
            .await
        {
            Ok(_) => Ok(true),
            Err(kube::Error::Api(r)) if r.code == 404 => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn load_state(&self) -> Result<EngineState, String> {
        self.read(STATE_CM, "state").await
    }

    async fn save_state(&self, s: &EngineState) -> Result<(), String> {
        self.write(STATE_CM, "state", "remediation-state", s).await
    }

    async fn signals(&self) -> Result<Vec<Signal>, String> {
        use super::machine_health;
        let rows = machine_health::gather(&self.kube, "all", None)
            .await
            .map_err(|e| format!("could not read machine health: {e:#}"))?;
        let machines = crate::api::vm_backend::list_machines(&self.kube, "all")
            .await
            .map_err(|e| format!("could not list machines: {e:#}"))?;
        // Alerts are optional input: without them only alert triggers cannot fire.
        let alerts = super::alerts::collect_alerts(&self.kube, &self.namespace, "all").await;
        Ok(rows
            .iter()
            .filter_map(|h| {
                let m = machines
                    .iter()
                    .find(|m| m.namespace() == h.namespace && m.name() == h.name)?;
                let labels = m.metadata.labels.as_ref();
                let protected = labels
                    .and_then(|l| l.get(PROTECTED_LABEL))
                    .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                    || labels
                        .and_then(|l| l.get(OPT_OUT_LABEL))
                        .is_some_and(|v| v.eq_ignore_ascii_case("off"))
                    || m.metadata.deletion_timestamp.is_some();
                let wants_running = m.power_state() == crate::kairon::POWER_RUNNING;
                let repair = machine_health::repairs_for(
                    &h.namespace,
                    &h.name,
                    &h.reasons,
                    wants_running && matches!(m.phase(), "Stopped" | "Halted"),
                )
                .into_iter()
                .map(|r| r.kind)
                .find(|k| k == "start" || k == "restart");
                let facts = serde_json::to_value(m)
                    .map(|v| super::window_guard::machine_facts(&v))
                    .unwrap_or_default();
                Some(Signal {
                    labels: facts.labels,
                    node: facts.node,
                    namespace: h.namespace.clone(),
                    name: h.name.clone(),
                    phase: h.phase.clone(),
                    wants_running,
                    score: h.score,
                    protected,
                    alerts: alerts
                        .iter()
                        .filter(|a| {
                            a.object_kind == "Machine"
                                && a.object_name == h.name
                                && a.namespace == h.namespace
                                && a.status == "firing"
                        })
                        .map(|a| a.name.clone())
                        .collect(),
                    repair,
                })
            })
            .collect())
    }

    async fn window_check(
        &self,
        s: &Signal,
        action: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<WindowCheck, String> {
        use super::maintenance_windows as mw;
        let client = self.kube.client();
        // Same rules as the API guard: an unreadable policy never blocks in advisory mode, and in
        // enforce mode an unreadable window list fails closed.
        let mode = match mw::get_mode(client.clone(), &self.namespace).await {
            Ok((m, _)) => m,
            Err(e) => {
                log::warn!("maintenance windows: policy unreadable, not checking {action}: {e}");
                return Ok(WindowCheck::Allowed);
            }
        };
        match mw::list_windows(client, &self.namespace).await {
            Ok(windows) => Ok(check_windows(&windows, mode, s, now)),
            Err(e) if mode == mw::Mode::Enforce => Err(e.to_string()),
            Err(e) => {
                log::warn!("maintenance windows: not checking {action}: {e}");
                Ok(WindowCheck::Allowed)
            }
        }
    }

    async fn execute(&self, action: &Action, s: &Signal, rule: &Rule) -> Result<String, String> {
        use crate::api::power::{self, Work};
        let (ns, name) = (s.namespace.as_str(), s.name.as_str());
        match action {
            Action::Restart => {
                power::begin(&self.kube, ns, name, Work::Restart)
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                Ok(format!("Restart of {ns}/{name} started"))
            }
            Action::Start => match power::start(&self.kube, ns, name).await {
                Ok(true) => Ok(format!("Start of {ns}/{name} requested")),
                Ok(false) => Ok(format!(
                    "{ns}/{name} is being restarted and will start by itself"
                )),
                Err(e) => Err(format!("{e:#}")),
            },
            Action::Scale { policy } => {
                let policies = crate::autoscaler::store::list(self.kube.client(), &self.namespace)
                    .await
                    .map_err(|e| e.to_string())?;
                let p = policies
                    .iter()
                    .find(|p| &p.name == policy)
                    .ok_or_else(|| format!("no autoscaler policy named {policy}"))?;
                let mut cache = crate::autoscaler::worker::UsageCache::new();
                let out = crate::autoscaler::worker::run_policy(
                    &self.kube,
                    &self.namespace,
                    p,
                    &mut cache,
                    crate::notifications::channels::NetPolicy::from_env(),
                )
                .await;
                Ok(format!("Autoscaler policy {policy} evaluated: {out:?}"))
            }
            Action::Notify { message } => {
                use crate::notifications::{channels, worker};
                let now = chrono::Utc::now();
                let text = message.clone().unwrap_or_else(|| {
                    format!(
                        "{} matched {ns}/{name}: {}",
                        rule.name,
                        rule.trigger.summary()
                    )
                });
                let event = channels::Event {
                    id: format!(
                        "remediation/{}/{ns}/{name}/{}",
                        rule.name,
                        now.timestamp_millis()
                    ),
                    name: format!("Remediation rule {}", rule.name),
                    severity: "warning".into(),
                    message: text,
                    object_kind: "Machine".into(),
                    object_name: name.to_string(),
                    namespace: ns.to_string(),
                    source: "veyron-remediation".into(),
                    fired_at: now.to_rfc3339(),
                };
                let client = self.kube.client();
                let records = worker::recipients(&client, &self.namespace).await;
                let n = worker::dispatch(
                    &client,
                    &self.namespace,
                    &records,
                    &worker::Transition::Triggered(event),
                    channels::NetPolicy::from_env(),
                )
                .await;
                Ok(format!("Notification sent to {n} channel(s)"))
            }
            Action::Repair => Err("repair is resolved to start or restart before it runs".into()),
        }
    }

    async fn propose(&self, action: &Action, s: &Signal, rule: &Rule) -> Result<String, String> {
        use crate::ai::proposals::{self, Proposal, ProposalStep};
        let verb = match action {
            Action::Restart => "restart",
            Action::Start => "start",
            _ => return Err("only restart and start can be proposed".into()),
        };
        let mut p = Proposal::new(
            format!("{} {}/{}", verb, s.namespace, s.name),
            "policy",
            ACTOR,
        );
        p.rationale = format!(
            "Remediation rule '{}' fired: {}. Machine {}/{} is {} with health {}. {MOCK_ONLY}",
            rule.name,
            rule.trigger.summary(),
            s.namespace,
            s.name,
            s.phase,
            s.score
        );
        p.steps.push(ProposalStep {
            method: "POST".into(),
            path: format!("/api/v1/vms/{}/{}/{verb}", s.namespace, s.name),
            body: None,
            summary: format!("{verb} {}/{}", s.namespace, s.name),
            min_role: "write".into(),
        });
        p.blast_radius.vms = vec![format!("{}/{}", s.namespace, s.name)];
        p.blast_radius.namespaces = vec![s.namespace.clone()];
        proposals::save(&self.kube.client(), &self.namespace, &p)
            .await
            .map_err(|e| format!("{e:#}"))?;
        Ok(p.id)
    }

    async fn history(&self) -> Result<Vec<Decision>, String> {
        self.read(HISTORY_CM, "decisions").await
    }

    async fn record(&self, d: &[Decision]) {
        let old = self.history().await.unwrap_or_else(|e| {
            log::warn!("remediation history: {e}");
            Vec::new()
        });
        let all = merge_history(d, old);
        if let Err(e) = self
            .write(HISTORY_CM, "decisions", "remediation-history", &all)
            .await
        {
            log::warn!("remediation history: {e}");
        }
        let events: Vec<crate::soc::SecurityEvent> = d.iter().map(soc_event).collect();
        crate::soc::store::append_events(&self.kube.client(), &self.namespace, events).await;
    }

    async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: &str) {
        let actor = if actor.is_empty() { "unknown" } else { actor };
        let ev = crate::soc::SecurityEvent::new(
            "audit",
            "medium",
            "veyron",
            format!("{action}: {detail}"),
        )
        .with_actor(actor.to_string())
        .with_action(action.to_string())
        .with_target("remediation-engine")
        .with_outcome(outcome.to_string());
        crate::soc::store::append_events(&self.kube.client(), &self.namespace, vec![ev]).await;
    }
}

fn soc_event(d: &Decision) -> crate::soc::SecurityEvent {
    let severity = match d.outcome {
        Outcome::Failed | Outcome::Engine => "high",
        Outcome::Taken => "medium",
        _ => "low",
    };
    let outcome = match d.outcome {
        Outcome::Failed | Outcome::Engine => "failure",
        Outcome::Skipped => "skipped",
        _ => "success",
    };
    let target = if d.name.is_empty() {
        "remediation-engine".to_string()
    } else {
        format!("machine/{}/{}", d.namespace, d.name)
    };
    crate::soc::SecurityEvent::new(
        "audit",
        severity,
        "veyron",
        format!(
            "remediation {} ({}): {}",
            d.outcome_word(),
            d.code,
            d.detail
        ),
    )
    .with_actor(ACTOR)
    .with_action(format!(
        "remediation-{}",
        d.outcome_word().replace('_', "-")
    ))
    .with_target(target)
    .with_outcome(outcome)
}

/// One leader pass. Called from the lease-guarded scheduler loop in `http_server`.
pub async fn leader_tick(kube: KubeClient, namespace: String) {
    let env = KubeEnv::new(kube, namespace);
    if let Err(e) = tick(&env, chrono::Utc::now(), Mode::Live).await {
        log::warn!("remediation tick: {e}");
    }
}
