// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Machine compare: two to four Machines side by side (status, size, disks, networks, labels, conditions),
//! with the rows that differ marked. Read only; it reports what the Machine objects say and nothing more.

use crate::kairon::Machine;
use serde::Serialize;
use std::collections::BTreeSet;

pub const MIN_MACHINES: usize = 2;
pub const MAX_MACHINES: usize = 4;
const ABSENT: &str = "-";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MachineRef {
    pub namespace: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Row {
    pub field: String,
    /// One per machine, in the order asked for; `-` where the machine has no such thing.
    pub values: Vec<String>,
    pub same: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Comparison {
    pub machines: Vec<MachineRef>,
    pub sections: Vec<Section>,
    /// Rows whose values are not all the same.
    pub differences: usize,
}

fn row(field: impl Into<String>, values: Vec<String>) -> Row {
    let same = values.windows(2).all(|w| w[0] == w[1]);
    Row {
        field: field.into(),
        values,
        same,
    }
}

fn or_dash(s: Option<String>) -> String {
    s.filter(|v| !v.is_empty()).unwrap_or_else(|| ABSENT.into())
}

fn list(mut items: Vec<String>) -> String {
    items.sort();
    if items.is_empty() {
        ABSENT.into()
    } else {
        items.join(", ")
    }
}

fn simple(machines: &[Machine], field: &str, f: impl Fn(&Machine) -> String) -> Row {
    row(field, machines.iter().map(f).collect())
}

/// Rows for each key any machine has, sorted by key.
fn keyed(
    machines: &[Machine],
    keys: BTreeSet<String>,
    f: impl Fn(&Machine, &str) -> Option<String>,
) -> Vec<Row> {
    keys.into_iter()
        .map(|k| {
            row(
                k.clone(),
                machines.iter().map(|m| or_dash(f(m, &k))).collect(),
            )
        })
        .collect()
}

pub fn compare(machines: &[Machine]) -> Comparison {
    let status = Section {
        title: "Status".into(),
        rows: vec![
            simple(machines, "Phase", |m| m.printable_status()),
            simple(machines, "Power state", |m| m.power_state().to_string()),
            simple(machines, "Node", |m| or_dash(m.node().map(String::from))),
            simple(machines, "Guest IPs", |m| list(m.guest_ips())),
            simple(machines, "Message", |m| {
                or_dash(m.message().map(String::from))
            }),
        ],
    };
    let spec = Section {
        title: "Spec".into(),
        rows: vec![
            simple(machines, "CPU", |m| m.vcpus().to_string()),
            simple(machines, "Memory", |m| {
                or_dash(Some(m.memory().to_string()))
            }),
            simple(machines, "Max CPU", |m| {
                or_dash(m.spec.resources.max_cpu.clone())
            }),
            simple(machines, "Max memory", |m| {
                or_dash(m.spec.resources.max_memory.clone())
            }),
            simple(machines, "Backend", |m| {
                or_dash(m.backend().map(String::from))
            }),
            simple(machines, "Image", |m| or_dash(m.image_ref())),
            simple(machines, "Instance type", |m| {
                or_dash(m.spec.instance_type_name.clone())
            }),
            simple(machines, "Guest agent", |m| {
                match m.spec.guest_agent.as_ref() {
                    Some(g) if g.enabled => "enabled",
                    _ => "off",
                }
                .into()
            }),
            simple(machines, "Secure boot", |m| {
                m.spec
                    .security
                    .as_ref()
                    .is_some_and(|s| s.secure_boot)
                    .to_string()
            }),
            simple(machines, "TPM", |m| {
                m.spec.security.as_ref().is_some_and(|s| s.tpm).to_string()
            }),
        ],
    };
    let disks = Section {
        title: "Disks".into(),
        rows: vec![
            simple(machines, "Boot volumes", |m| {
                list(
                    m.spec
                        .volumes
                        .iter()
                        .map(|v| format!("{}={}", v.name, v.claim_name))
                        .collect(),
                )
            }),
            simple(machines, "Data disks", |m| {
                list(
                    m.spec
                        .disks
                        .iter()
                        .map(|d| format!("{}={}", d.name, d.claim_name))
                        .collect(),
                )
            }),
            simple(machines, "Boot disk size", |m| {
                or_dash(m.spec.image.disk_size.clone())
            }),
        ],
    };
    let networks = Section {
        title: "Networks".into(),
        rows: vec![
            simple(machines, "Mode", |m| {
                or_dash(m.spec.network.as_ref().and_then(|n| n.mode.clone()))
            }),
            simple(machines, "Bridge", |m| {
                or_dash(m.spec.network.as_ref().and_then(|n| n.bridge.clone()))
            }),
            simple(machines, "Extra interfaces", |m| {
                list(
                    m.spec
                        .network
                        .iter()
                        .flat_map(|n| &n.extra_interfaces)
                        .map(|i| format!("{}@{}", i.name, i.bridge))
                        .collect(),
                )
            }),
            simple(machines, "Port forwards", |m| {
                list(
                    m.spec
                        .network
                        .iter()
                        .flat_map(|n| &n.forwards)
                        .map(|f| format!("{}->{}", f.host_port, f.guest_port))
                        .collect(),
                )
            }),
        ],
    };
    let label_keys = machines
        .iter()
        .flat_map(|m| m.metadata.labels.iter().flat_map(|l| l.keys().cloned()))
        .collect();
    let labels = Section {
        title: "Labels".into(),
        rows: keyed(machines, label_keys, |m, k| {
            m.metadata.labels.as_ref().and_then(|l| l.get(k).cloned())
        }),
    };
    let cond_keys = machines
        .iter()
        .flat_map(|m| {
            m.status
                .iter()
                .flat_map(|s| s.conditions.iter().map(|c| c.type_.clone()))
        })
        .collect();
    let conditions = Section {
        title: "Conditions".into(),
        rows: keyed(machines, cond_keys, |m, k| {
            m.condition(k).map(|c| match c.reason.as_deref() {
                Some(r) if !r.is_empty() => format!("{} ({r})", c.status),
                _ => c.status.clone(),
            })
        }),
    };
    let sections: Vec<Section> = [status, spec, disks, networks, labels, conditions]
        .into_iter()
        .filter(|s| !s.rows.is_empty())
        .collect();
    Comparison {
        machines: machines
            .iter()
            .map(|m| MachineRef {
                namespace: m.namespace().into(),
                name: m.name().into(),
            })
            .collect(),
        differences: sections
            .iter()
            .flat_map(|s| &s.rows)
            .filter(|r| !r.same)
            .count(),
        sections,
    }
}

/// Splits `a,ns/b,c` into `(namespace, name)` pairs, using `default_ns` for bare names.
pub fn parse_names(raw: &str, default_ns: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (ns, name) = part.split_once('/').unwrap_or((default_ns, part));
        if !crate::api::handlers::machine_groups::is_dns_name(name)
            || !crate::api::handlers::machine_groups::is_dns_name(ns)
        {
            return Err(format!(
                "'{part}' is not a machine name (name or namespace/name)"
            ));
        }
        let pair = (ns.to_string(), name.to_string());
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    if !(MIN_MACHINES..=MAX_MACHINES).contains(&out.len()) {
        return Err(format!(
            "Compare {MIN_MACHINES} to {MAX_MACHINES} different machines"
        ));
    }
    Ok(out)
}

#[cfg(feature = "web")]
pub use http::{fetch, router};

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::handlers::namespace_scope;
    use crate::api::http_server::web::SharedState;
    use axum::{
        Json, Router,
        extract::{Query, State},
        http::StatusCode,
        routing::get,
    };
    use kube::api::Api;
    use serde::Deserialize;
    use serde_json::{Value, json};

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/machines/compare", get(compare_route))
            .with_state(state)
    }

    #[derive(Deserialize)]
    struct Q {
        names: Option<String>,
        namespace: Option<String>,
    }

    /// Reads the named machines and compares them. `Err` is (status, message).
    pub async fn fetch(
        client: kube::Client,
        pairs: &[(String, String)],
    ) -> Result<Comparison, (StatusCode, String)> {
        let mut machines = Vec::new();
        for (ns, name) in pairs {
            let api: Api<Machine> = Api::namespaced(client.clone(), ns);
            match api.get_opt(name).await {
                Ok(Some(m)) => machines.push(m),
                Ok(None) => {
                    return Err((StatusCode::NOT_FOUND, format!("No machine {ns}/{name}")));
                }
                Err(e) => return Err((StatusCode::BAD_GATEWAY, e.to_string())),
            }
        }
        Ok(compare(&machines))
    }

    async fn compare_route(
        State(state): State<SharedState>,
        Query(q): Query<Q>,
    ) -> (StatusCode, Json<Value>) {
        let (client, default_ns) = {
            let s = state.read().await;
            (s.kube_client.client(), s.namespace.clone())
        };
        let ns = namespace_scope::resolve_opt(q.namespace, &default_ns);
        if namespace_scope::is_all_namespaces(&ns) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Give one namespace, or write names as namespace/name" })),
            );
        }
        let pairs = match parse_names(q.names.as_deref().unwrap_or(""), &ns) {
            Ok(p) => p,
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
        };
        match fetch(client, &pairs).await {
            Ok(c) => (StatusCode::OK, Json(json!(c))),
            Err((code, e)) => (code, Json(json!({ "error": e }))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{MachineCondition, MachineDisk, MachineSpec, MachineStatus, MachineVolume};

    fn machine(name: &str, cpu: &str, labels: &[(&str, &str)], phase: &str) -> Machine {
        let mut spec = MachineSpec::default();
        spec.resources.cpu = cpu.into();
        spec.resources.memory = "4Gi".into();
        spec.volumes.push(MachineVolume {
            name: "root".into(),
            claim_name: format!("{name}-root"),
            ..Default::default()
        });
        let mut m = Machine::new(name, spec);
        m.metadata.namespace = Some("prod".into());
        m.metadata.labels = Some(
            labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        m.status = Some(MachineStatus {
            phase: Some(phase.into()),
            conditions: vec![MachineCondition {
                type_: "Ready".into(),
                status: if phase == "Running" { "True" } else { "False" }.into(),
                reason: Some("Probe".into()),
                ..Default::default()
            }],
            ..Default::default()
        });
        m
    }

    fn find<'a>(c: &'a Comparison, section: &str, field: &str) -> &'a Row {
        c.sections
            .iter()
            .find(|s| s.title == section)
            .unwrap()
            .rows
            .iter()
            .find(|r| r.field == field)
            .unwrap_or_else(|| panic!("no row {section}/{field}"))
    }

    #[test]
    fn rows_that_differ_are_marked_and_counted() {
        let a = machine("a", "2", &[("tier", "web")], "Running");
        let mut b = machine("b", "4", &[("tier", "web"), ("env", "dev")], "Stopped");
        b.spec.disks.push(MachineDisk {
            name: "data".into(),
            claim_name: "b-data".into(),
            extra: Default::default(),
        });
        let c = compare(&[a, b]);
        assert_eq!(find(&c, "Spec", "CPU").values, ["2", "4"]);
        assert!(!find(&c, "Spec", "CPU").same);
        assert!(find(&c, "Spec", "Memory").same);
        assert_eq!(find(&c, "Status", "Phase").values, ["Running", "Stopped"]);
        assert_eq!(find(&c, "Disks", "Data disks").values, ["-", "data=b-data"]);
        assert_eq!(find(&c, "Labels", "env").values, ["-", "dev"]);
        assert!(find(&c, "Labels", "tier").same);
        assert_eq!(
            find(&c, "Conditions", "Ready").values,
            ["True (Probe)", "False (Probe)"]
        );
        // CPU, phase (and node-less rows are the same), boot volume names, data disks, env label, Ready...
        let differing: Vec<_> = c
            .sections
            .iter()
            .flat_map(|s| s.rows.iter().filter(|r| !r.same).map(|r| r.field.as_str()))
            .collect();
        assert_eq!(c.differences, differing.len());
        assert!(differing.contains(&"CPU") && differing.contains(&"env"));
        assert!(!differing.contains(&"Memory"));
        assert_eq!(c.machines[1].name, "b");
    }

    #[test]
    fn identical_machines_have_no_differences_in_what_they_share() {
        let a = machine("a", "2", &[], "Running");
        let mut b = a.clone();
        b.metadata.name = Some("b".into());
        let c = compare(&[a, b]);
        // Only the boot volume claim differs, because it is named after the machine.
        let differing: Vec<_> = c
            .sections
            .iter()
            .flat_map(|s| s.rows.iter().filter(|r| !r.same).map(|r| r.field.as_str()))
            .collect();
        assert_eq!(differing, ["Boot volumes"]);
        assert!(
            c.sections.iter().all(|s| s.title != "Labels"),
            "empty sections are left out"
        );
    }

    #[test]
    fn names_are_parsed_with_a_default_namespace() {
        assert_eq!(
            parse_names("a, other/b ,a", "prod").unwrap(),
            [("prod".into(), "a".into()), ("other".into(), "b".into())]
        );
        assert!(parse_names("a", "prod").is_err(), "one is not a comparison");
        assert!(parse_names("a,b,c,d,e", "prod").is_err());
        assert!(parse_names("a,B x", "prod").is_err());
        assert!(parse_names("", "prod").is_err());
        assert_eq!(parse_names("a,b,c,d", "p").unwrap().len(), 4);
    }
}
