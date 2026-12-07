// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

/// Compliance status
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceStatus {
    pub framework: String,
    pub compliant: bool,
    /// Score over the applicable controls only; meaningless (0) when `applicable` is false.
    pub score: u8,
    pub total_controls: u32,
    pub passing_controls: u32,
    pub failing_controls: u32,
    /// False when none of the framework's controls apply to this install (the UI shows
    /// "n/a" instead of a score).
    #[serde(default = "default_true")]
    pub applicable: bool,
    /// Controls of this framework that cannot apply to the active VM backend.
    #[serde(default)]
    pub not_applicable_controls: u32,
    /// Per-control breakdown, including the reason for every not-applicable control.
    #[serde(default)]
    pub controls: Vec<ControlResult>,
    pub last_checked: String,
    /// True if a control check below couldn't reach the Kubernetes API (as opposed
    /// to genuinely finding zero matching resources) — when true, `score` may be
    /// artificially low because a failed check is conservatively scored as failing.
    #[serde(default)]
    pub data_incomplete: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// Compliance report
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceReport {
    pub id: String,
    pub framework: String,
    pub generated_at: String,
    pub summary: ComplianceStatus,
    pub findings: Vec<ComplianceFinding>,
}

/// Compliance finding
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceFinding {
    pub control_id: String,
    pub title: String,
    pub status: String,
    pub severity: String,
    pub description: String,
}

/// Outcome of one control across the VMs (or Machines) it was evaluated for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlResult {
    pub id: String,
    pub title: String,
    pub severity: String,
    /// False when the control cannot apply on this backend; `reason` says why.
    pub applicable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub passing: u32,
    pub total: u32,
    /// One entry per failing instance, in order; `failing_subjects.len() == total - passing`.
    #[serde(default)]
    pub failing_subjects: Vec<String>,
}

impl ControlResult {
    pub fn not_applicable(
        id: &str,
        title: &str,
        severity: &str,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            severity: severity.into(),
            applicable: false,
            reason: Some(reason.into()),
            passing: 0,
            total: 0,
            failing_subjects: Vec::new(),
        }
    }

    /// Evaluate a control over `(subject, passed)` pairs. No subjects means there is
    /// nothing to evaluate, so the control is not applicable with `empty_reason`.
    pub fn over_subjects(
        id: &str,
        title: &str,
        severity: &str,
        subjects: Vec<(String, bool)>,
        empty_reason: &str,
    ) -> Self {
        if subjects.is_empty() {
            return Self::not_applicable(id, title, severity, empty_reason);
        }
        let total = subjects.len() as u32;
        let failing_subjects: Vec<String> = subjects
            .into_iter()
            .filter(|(_, ok)| !*ok)
            .map(|(name, _)| name)
            .collect();
        Self {
            id: id.into(),
            title: title.into(),
            severity: severity.into(),
            applicable: true,
            reason: None,
            passing: total - failing_subjects.len() as u32,
            total,
            failing_subjects,
        }
    }
}

/// Score one framework from the controls it includes. Not-applicable controls are listed
/// but excluded from every count; when nothing applies the framework itself is n/a.
pub fn score_framework(
    framework: &str,
    control_ids: &[&str],
    all: &[ControlResult],
    now: &str,
    warnings: &[String],
) -> ComplianceStatus {
    let controls: Vec<ControlResult> = control_ids
        .iter()
        .filter_map(|id| all.iter().find(|c| c.id == *id).cloned())
        .collect();
    let applicable: Vec<&ControlResult> = controls.iter().filter(|c| c.applicable).collect();
    let total: u32 = applicable.iter().map(|c| c.total).sum();
    let passing: u32 = applicable.iter().map(|c| c.passing).sum();
    let failing = total.saturating_sub(passing);
    let is_applicable = total > 0;
    let score = if is_applicable {
        ((passing as f64 / total as f64) * 100.0) as u8
    } else {
        0
    };
    ComplianceStatus {
        framework: framework.to_string(),
        compliant: is_applicable && failing == 0,
        score,
        total_controls: total,
        passing_controls: passing,
        failing_controls: failing,
        applicable: is_applicable,
        not_applicable_controls: (controls.len() - applicable.len()) as u32,
        controls,
        last_checked: now.to_string(),
        data_incomplete: !warnings.is_empty(),
        warnings: warnings.to_vec(),
    }
}

/// One finding per failing control instance, so the count equals `failing_controls`.
pub fn findings_for(status: &ComplianceStatus) -> Vec<ComplianceFinding> {
    status
        .controls
        .iter()
        .filter(|c| c.applicable)
        .flat_map(|c| {
            c.failing_subjects
                .iter()
                .map(move |subject| ComplianceFinding {
                    control_id: c.id.clone(),
                    title: c.title.clone(),
                    status: "failing".to_string(),
                    severity: c.severity.clone(),
                    description: format!("{} failed for {subject}", c.title),
                })
        })
        .collect()
}

pub const CIS_CONTROLS: &[&str] = &[
    "resource-limits",
    "eviction-strategy",
    "rng-device",
    "tpm-device",
    "no-host-network",
    "network-policies",
    "rbac-configured",
];
pub const NIST_CONTROLS: &[&str] = &[
    "resource-limits",
    "no-host-network",
    "network-policies",
    "rbac-configured",
];
/// Kairon Machine checks added on top of the shared ones.
pub const CIS_CONTROLS_KAIRON: &[&str] = &[
    "resource-limits",
    "eviction-strategy",
    "rng-device",
    "tpm-device",
    "secure-boot",
    "no-host-network",
    "egress-policy",
    "anti-spoof",
    "network-policies",
    "rbac-configured",
];
pub const NIST_CONTROLS_KAIRON: &[&str] = &[
    "resource-limits",
    "no-host-network",
    "egress-policy",
    "anti-spoof",
    "network-policies",
    "rbac-configured",
];

/// Cluster-wide controls (network policies, RBAC) are scored once per VM, as before.
fn cluster_control(
    id: &str,
    title: &str,
    severity: &str,
    names: &[String],
    present: bool,
    empty_reason: &str,
) -> ControlResult {
    ControlResult::over_subjects(
        id,
        title,
        severity,
        names.iter().map(|n| (n.clone(), present)).collect(),
        empty_reason,
    )
}

/// Controls for the KubeVirt backend. `(name, passed)` per VM. With no VMs the
/// historical behaviour is kept: each control counts as one failing instance.
#[allow(clippy::too_many_arguments)]
pub fn kubevirt_controls(
    resource_limits: Vec<(String, bool)>,
    eviction: Vec<(String, bool)>,
    rng: Vec<(String, bool)>,
    tpm: Vec<(String, bool)>,
    no_host_net: Vec<(String, bool)>,
    names: &[String],
    has_np: bool,
    has_rbac: bool,
) -> Vec<ControlResult> {
    let mk = |id: &str, title: &str, sev: &str, v: Vec<(String, bool)>| {
        let v = if v.is_empty() {
            vec![("no VirtualMachines in scope".to_string(), false)]
        } else {
            v
        };
        ControlResult::over_subjects(id, title, sev, v, "")
    };
    let cluster = |id: &str, title: &str, sev: &str, present: bool| {
        let v = if names.is_empty() {
            vec![("no VirtualMachines in scope".to_string(), false)]
        } else {
            names.iter().map(|n| (n.clone(), present)).collect()
        };
        ControlResult::over_subjects(id, title, sev, v, "")
    };
    vec![
        mk(
            "resource-limits",
            "Resource limits set",
            "medium",
            resource_limits,
        ),
        mk(
            "eviction-strategy",
            "Eviction strategy set",
            "low",
            eviction,
        ),
        mk("rng-device", "virtio-rng device present", "low", rng),
        mk("tpm-device", "vTPM device present", "medium", tpm),
        mk(
            "no-host-network",
            "Host networking not used",
            "high",
            no_host_net,
        ),
        cluster(
            "network-policies",
            "NetworkPolicies defined",
            "high",
            has_np,
        ),
        cluster(
            "rbac-configured",
            "RBAC role bindings configured",
            "high",
            has_rbac,
        ),
    ]
}

const NA_KUBEVIRT: &str = "KubeVirt-specific";

/// Controls for the Kairon backend, from `Machine` objects. `np_present` / `rbac_present`
/// are `false` when the cluster has none or the lookup failed (the caller warns).
#[cfg(feature = "kairon")]
pub fn kairon_controls(
    machines: &[crate::kairon::Machine],
    np_present: bool,
    rbac_present: bool,
) -> Vec<ControlResult> {
    use crate::kairon::egress::EgressMode;

    let none = "no Machines in scope";
    let name = |m: &crate::kairon::Machine| {
        format!(
            "{}/{}",
            m.metadata.namespace.as_deref().unwrap_or("-"),
            m.metadata.name.as_deref().unwrap_or("?")
        )
    };
    let names: Vec<String> = machines.iter().map(name).collect();
    // Guests on QEMU user-mode networking (the default) have no host-visible interface;
    // egress policy applies to them, and L2 anti-spoofing applies to the others.
    let user_mode = |m: &crate::kairon::Machine| {
        m.spec
            .network
            .as_ref()
            .and_then(|n| n.mode.as_deref())
            .map(|mode| mode.eq_ignore_ascii_case("user"))
            .unwrap_or(true)
    };

    let limits = machines
        .iter()
        .map(|m| {
            let r = &m.spec.resources;
            let sized =
                (!r.cpu.is_empty() && !r.memory.is_empty()) || m.spec.instance_type_name.is_some();
            (name(m), sized)
        })
        .collect();
    let tpm = machines
        .iter()
        .map(|m| (name(m), m.spec.security.as_ref().is_some_and(|s| s.tpm)))
        .collect();
    let secure_boot = machines
        .iter()
        .map(|m| {
            (
                name(m),
                m.spec.security.as_ref().is_some_and(|s| s.secure_boot),
            )
        })
        .collect();
    let egress = machines
        .iter()
        .filter(|m| user_mode(m))
        .map(|m| {
            let open = m
                .spec
                .network
                .as_ref()
                .and_then(|n| n.egress.as_ref())
                .is_some_and(|e| e.mode == EgressMode::Open);
            (name(m), !open)
        })
        .collect();
    let spoof = machines
        .iter()
        .filter(|m| !user_mode(m))
        .map(|m| {
            (
                name(m),
                m.spec.network.as_ref().is_some_and(|n| n.anti_spoof),
            )
        })
        .collect();

    vec![
        ControlResult::over_subjects(
            "resource-limits",
            "Resource limits set",
            "medium",
            limits,
            none,
        ),
        ControlResult::not_applicable(
            "eviction-strategy",
            "Eviction strategy set",
            "low",
            format!(
                "{NA_KUBEVIRT}: Kairon Machines have no evictionStrategy; the controller reschedules them"
            ),
        ),
        ControlResult::not_applicable(
            "rng-device",
            "virtio-rng device present",
            "low",
            format!("{NA_KUBEVIRT}: Kairon Machines expose no per-VM RNG device setting"),
        ),
        ControlResult::over_subjects("tpm-device", "vTPM device present", "medium", tpm, none),
        ControlResult::over_subjects(
            "secure-boot",
            "Secure Boot enabled",
            "medium",
            secure_boot,
            none,
        ),
        ControlResult::not_applicable(
            "no-host-network",
            "Host networking not used",
            "high",
            format!("{NA_KUBEVIRT}: there is no pod host-network mode for Machines"),
        ),
        ControlResult::over_subjects(
            "egress-policy",
            "Outbound policy is not open",
            "high",
            egress,
            "no user-mode Machines in scope (egress policy only governs user-mode guests)",
        ),
        ControlResult::over_subjects(
            "anti-spoof",
            "Anti-spoofing on bridged guests",
            "medium",
            spoof,
            "no tap/macvtap Machines in scope (user-mode guests have no L2 presence to spoof)",
        ),
        cluster_control(
            "network-policies",
            "NetworkPolicies defined",
            "high",
            &names,
            np_present,
            none,
        ),
        cluster_control(
            "rbac-configured",
            "RBAC role bindings configured",
            "high",
            &names,
            rbac_present,
            none,
        ),
    ]
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/compliance/status", get(get_compliance_status))
        .route("/compliance/reports", get(list_compliance_reports))
        .with_state(state)
}

#[cfg(feature = "web")]
async fn compute_compliance_statuses(
    client: &crate::kube::KubeClient,
    scope: &str,
) -> Vec<ComplianceStatus> {
    use k8s_openapi::api::networking::v1::NetworkPolicy;
    use k8s_openapi::api::rbac::v1::RoleBinding;

    let kube = client.client();
    let now = chrono::Utc::now().to_rfc3339();

    // Namespace-level checks. A list failure here (permissions, API hiccup) is NOT the
    // same as "genuinely zero policies/bindings" — track it separately so the score
    // doesn't silently masquerade a broken check as a real compliance finding.
    let mut warnings: Vec<String> = Vec::new();

    let np_result = if namespace_scope::is_all_namespaces(scope) {
        let np_api: kube::api::Api<NetworkPolicy> = kube::api::Api::all(kube.clone());
        np_api.list(&kube::api::ListParams::default()).await
    } else {
        let np_api: kube::api::Api<NetworkPolicy> = kube::api::Api::namespaced(kube.clone(), scope);
        np_api.list(&kube::api::ListParams::default()).await
    };
    let np_present = match np_result {
        Ok(l) => !l.items.is_empty(),
        Err(e) => {
            warnings.push(format!(
                "network-policies check could not reach the API: {e}"
            ));
            false
        }
    };

    let rb_result = if namespace_scope::is_all_namespaces(scope) {
        let rb_api: kube::api::Api<RoleBinding> = kube::api::Api::all(kube.clone());
        rb_api.list(&kube::api::ListParams::default()).await
    } else {
        let rb_api: kube::api::Api<RoleBinding> = kube::api::Api::namespaced(kube.clone(), scope);
        rb_api.list(&kube::api::ListParams::default()).await
    };
    let rbac_present = match rb_result {
        Ok(l) => !l.items.is_empty(),
        Err(e) => {
            warnings.push(format!(
                "rbac-configured check could not reach the API: {e}"
            ));
            false
        }
    };

    #[cfg(feature = "kairon")]
    if crate::api::vm_backend::selected() == crate::api::vm_backend::BackendKind::Kairon {
        let api: kube::api::Api<crate::kairon::Machine> =
            if namespace_scope::is_all_namespaces(scope) {
                kube::api::Api::all(kube.clone())
            } else {
                kube::api::Api::namespaced(kube.clone(), scope)
            };
        let machines = match api.list(&kube::api::ListParams::default()).await {
            Ok(l) => l.items,
            Err(e) => {
                warnings.push(format!("Machines could not be listed: {e}"));
                Vec::new()
            }
        };
        let controls = kairon_controls(&machines, np_present, rbac_present);
        return vec![
            score_framework(
                "CIS Benchmark",
                CIS_CONTROLS_KAIRON,
                &controls,
                &now,
                &warnings,
            ),
            score_framework(
                "NIST SP 800-190",
                NIST_CONTROLS_KAIRON,
                &controls,
                &now,
                &warnings,
            ),
        ];
    }

    let vms = client.list_vms_for_scope(scope).await;
    let names: Vec<String> = vms
        .iter()
        .map(|vm| {
            format!(
                "{}/{}",
                vm.metadata.namespace.as_deref().unwrap_or("-"),
                vm.metadata.name.as_deref().unwrap_or("?")
            )
        })
        .collect();
    let per_vm = |f: &dyn Fn(&crate::kube::types::VirtualMachine) -> bool| -> Vec<(String, bool)> {
        vms.iter()
            .zip(&names)
            .map(|(vm, n)| (n.clone(), f(vm)))
            .collect()
    };
    let resource_limits = per_vm(&|vm| {
        vm.spec
            .template
            .spec
            .domain
            .resources
            .limits
            .as_ref()
            .map(|m| !m.is_empty())
            .unwrap_or(false)
    });
    let eviction = per_vm(&|vm| vm.spec.template.spec.eviction_strategy.is_some());
    let rng = per_vm(&|vm| {
        vm.spec
            .template
            .spec
            .domain
            .devices
            .as_ref()
            .and_then(|d| d.rng.as_ref())
            .is_some()
    });
    let tpm = per_vm(&|vm| {
        vm.spec
            .template
            .spec
            .domain
            .devices
            .as_ref()
            .and_then(|d| d.tpm.as_ref())
            .is_some()
    });
    let no_host_net = per_vm(&|vm| {
        !vm.spec
            .template
            .spec
            .networks
            .as_ref()
            .map(|nets| nets.iter().any(|n| n.name == "host"))
            .unwrap_or(false)
    });
    let controls = kubevirt_controls(
        resource_limits,
        eviction,
        rng,
        tpm,
        no_host_net,
        &names,
        np_present,
        rbac_present,
    );
    vec![
        score_framework("CIS Benchmark", CIS_CONTROLS, &controls, &now, &warnings),
        score_framework("NIST SP 800-190", NIST_CONTROLS, &controls, &now, &warnings),
    ]
}

#[cfg(feature = "web")]
async fn get_compliance_status(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<ComplianceStatus>> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace);
    Json(compute_compliance_statuses(s.client(), &scope).await)
}

#[cfg(feature = "web")]
async fn list_compliance_reports(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Json<Vec<ComplianceReport>> {
    let s = state.read().await;
    let scope = namespace_scope::resolve_opt(q.namespace.clone(), &s.namespace);
    let statuses = compute_compliance_statuses(s.client(), &scope).await;
    let now = chrono::Utc::now().to_rfc3339();

    let reports: Vec<ComplianceReport> = statuses
        .into_iter()
        .map(|status| {
            let findings = findings_for(&status);
            ComplianceReport {
                id: format!(
                    "report-{}",
                    status.framework.to_lowercase().replace(' ', "-")
                ),
                framework: status.framework.clone(),
                generated_at: now.clone(),
                summary: status,
                findings,
            }
        })
        .collect();

    Json(reports)
}

#[cfg(all(test, feature = "kairon"))]
mod tests {
    use super::*;
    use crate::kairon::egress::{EgressMode, EgressPolicy};
    use crate::kairon::{Machine, MachineSpec, NetworkSpec, SecuritySpec};

    fn machine(name: &str, spec: MachineSpec) -> Machine {
        let mut m = Machine::new(name, spec);
        m.metadata.namespace = Some("default".into());
        m
    }

    fn by_id<'a>(c: &'a [ControlResult], id: &str) -> &'a ControlResult {
        c.iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn kubevirt_only_controls_are_not_applicable_on_kairon() {
        let c = kairon_controls(&[machine("a", MachineSpec::default())], true, true);
        for id in ["eviction-strategy", "rng-device", "no-host-network"] {
            let r = by_id(&c, id);
            assert!(!r.applicable, "{id}");
            assert!(r.reason.as_deref().unwrap().contains("KubeVirt"));
        }
    }

    #[test]
    fn no_machines_means_nothing_applies_and_score_is_na() {
        let c = kairon_controls(&[], false, false);
        assert!(c.iter().all(|c| !c.applicable));
        let s = score_framework("CIS Benchmark", CIS_CONTROLS_KAIRON, &c, "now", &[]);
        assert!(!s.applicable);
        assert!(!s.compliant);
        assert_eq!(s.total_controls, 0);
        assert_eq!(s.failing_controls, 0);
        assert_eq!(s.not_applicable_controls, CIS_CONTROLS_KAIRON.len() as u32);
        assert!(findings_for(&s).is_empty());
    }

    #[test]
    fn machine_fixtures_map_to_controls() {
        let good = machine(
            "good",
            MachineSpec {
                resources: crate::kairon::MachineResources {
                    cpu: "2".into(),
                    memory: "4Gi".into(),
                    ..Default::default()
                },
                security: Some(SecuritySpec {
                    secure_boot: true,
                    tpm: true,
                }),
                network: Some(NetworkSpec {
                    egress: Some(EgressPolicy {
                        mode: EgressMode::Allowlist,
                        rules: vec![],
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let bad = machine(
            "bad",
            MachineSpec {
                network: Some(NetworkSpec {
                    egress: Some(EgressPolicy {
                        mode: EgressMode::Open,
                        rules: vec![],
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let bridged = machine(
            "bridged",
            MachineSpec {
                network: Some(NetworkSpec {
                    mode: Some("tap".into()),
                    anti_spoof: false,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let c = kairon_controls(&[good, bad, bridged], true, false);
        assert_eq!(by_id(&c, "resource-limits").passing, 1);
        assert_eq!(by_id(&c, "resource-limits").total, 3);
        assert_eq!(by_id(&c, "tpm-device").passing, 1);
        // Egress policy only covers the two user-mode guests; `bad` is open.
        let egress = by_id(&c, "egress-policy");
        assert_eq!((egress.passing, egress.total), (1, 2));
        assert_eq!(egress.failing_subjects, vec!["default/bad".to_string()]);
        // Anti-spoof only covers the tap guest, which has it off.
        let spoof = by_id(&c, "anti-spoof");
        assert_eq!((spoof.passing, spoof.total), (0, 1));
        assert_eq!(by_id(&c, "network-policies").passing, 3);
        assert_eq!(by_id(&c, "rbac-configured").passing, 0);
    }

    #[test]
    fn score_counts_applicable_controls_only_and_findings_match_failures() {
        let c = kairon_controls(&[machine("a", MachineSpec::default())], true, true);
        let s = score_framework("NIST SP 800-190", NIST_CONTROLS_KAIRON, &c, "now", &[]);
        // no-host-network is n/a; anti-spoof is n/a (user-mode); resource-limits fails.
        assert_eq!(s.not_applicable_controls, 2);
        assert_eq!(s.total_controls, 4);
        assert_eq!(s.passing_controls, 3);
        assert_eq!(s.failing_controls, 1);
        assert_eq!(s.score, 75);
        let f = findings_for(&s);
        assert_eq!(f.len() as u32, s.failing_controls);
        assert_eq!(f[0].control_id, "resource-limits");
    }

    #[test]
    fn kubevirt_without_vms_keeps_historical_failing_count() {
        let c = kubevirt_controls(vec![], vec![], vec![], vec![], vec![], &[], true, true);
        let cis = score_framework("CIS Benchmark", CIS_CONTROLS, &c, "now", &[]);
        let nist = score_framework("NIST SP 800-190", NIST_CONTROLS, &c, "now", &[]);
        assert_eq!(
            (cis.total_controls, cis.failing_controls, cis.score),
            (7, 7, 0)
        );
        assert_eq!((nist.total_controls, nist.failing_controls), (4, 4));
        assert_eq!(findings_for(&cis).len(), 7);
        assert!(cis.applicable);
    }
}
