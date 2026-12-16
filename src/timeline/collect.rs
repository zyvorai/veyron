// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Reading the cluster into an [`Observation`]. Read-only: lists Machines, Nodes and Events (and
//! scores machine health with the same function the health page uses). If Machines or Nodes
//! cannot be read there is no frame at all (it shows as a gap); a failed events read is recorded
//! as "events not read" on an otherwise good frame.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::{Event, Node};

use super::record::Observation;
use super::{EventRec, MachineRec, NodeRec, State};
use crate::kairon::Machine;
use crate::kube::KubeClient;

fn mem_text(mib: u64) -> String {
    format!("{mib}Mi")
}

/// One machine as the timeline keeps it.
pub fn machine_rec(m: &Machine, health: Option<i32>) -> MachineRec {
    let st = m.status.as_ref();
    let node = st
        .and_then(|s| s.node_name.clone())
        .or_else(|| m.spec.node_name.clone())
        .filter(|n| !n.is_empty());
    let cpu = st
        .and_then(|s| s.applied_vcpus)
        .map(|n| n.to_string())
        .unwrap_or_else(|| m.spec.resources.cpu.clone());
    let mem = st
        .and_then(|s| s.applied_memory_mib)
        .map(mem_text)
        .unwrap_or_else(|| m.spec.resources.memory.clone());
    let mut conds: Vec<String> = st
        .map(|s| {
            s.conditions
                .iter()
                .map(|c| format!("{}={}", c.type_, c.status))
                .collect()
        })
        .unwrap_or_default();
    conds.sort();
    let mut conds = conds.join(",");
    conds.truncate(
        conds
            .char_indices()
            .nth(200)
            .map_or(conds.len(), |(i, _)| i),
    );
    MachineRec {
        ns: m.namespace().to_string(),
        name: m.name().to_string(),
        phase: m.phase().to_string(),
        node,
        cpu,
        mem,
        conds,
        restarts: st
            .and_then(|s| s.container.as_ref())
            .and_then(|c| c.restarts)
            .unwrap_or(0),
        health,
    }
}

pub fn node_ready(n: &Node) -> bool {
    n.status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .is_some_and(|cs| cs.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
}

/// The recorder keeps events about machines and nodes, and every warning.
pub fn event_rec(e: &Event) -> Option<EventRec> {
    let at = e
        .last_timestamp
        .as_ref()
        .map(|t| t.0)
        .or_else(|| e.event_time.as_ref().map(|t| t.0))
        .or_else(|| e.metadata.creation_timestamp.as_ref().map(|t| t.0))?
        .timestamp();
    let kind = e.involved_object.kind.clone().unwrap_or_default();
    let warning = e.type_.as_deref() == Some("Warning");
    if !warning && kind != "Machine" && kind != "Node" {
        return None;
    }
    Some(EventRec {
        at,
        ns: e.involved_object.namespace.clone().unwrap_or_default(),
        kind,
        name: e.involved_object.name.clone().unwrap_or_default(),
        type_: e.type_.clone().unwrap_or_else(|| "Normal".into()),
        reason: e.reason.clone().unwrap_or_default(),
        message: e.message.clone().unwrap_or_default(),
        count: e.count.unwrap_or(1),
    })
}

pub fn build_state(
    machines: &[Machine],
    nodes: &[Node],
    health: &BTreeMap<(String, String), i32>,
) -> State {
    let mut st = State::default();
    let mut per_node: BTreeMap<String, u32> = BTreeMap::new();
    for m in machines {
        let rec = machine_rec(
            m,
            health
                .get(&(m.namespace().to_string(), m.name().to_string()))
                .copied(),
        );
        if let Some(n) = &rec.node {
            *per_node.entry(n.clone()).or_default() += 1;
        }
        st.machines.insert(rec.key(), rec);
    }
    for n in nodes {
        let name = n.metadata.name.clone().unwrap_or_default();
        st.nodes.insert(
            name.clone(),
            NodeRec {
                ready: node_ready(n),
                machines: per_node.get(&name).copied().unwrap_or(0),
                name,
            },
        );
    }
    st
}

/// Err is why there is no frame.
pub async fn observe(kube: &KubeClient) -> Result<Observation, String> {
    let machines = crate::api::vm_backend::list_machines(kube, "all")
        .await
        .map_err(|e| format!("could not list machines: {e:#}"))?;
    let nodes = kube
        .list_nodes()
        .await
        .map_err(|e| format!("could not list nodes: {e:#}"))?;
    let health: BTreeMap<(String, String), i32> =
        match crate::api::handlers::machine_health::gather(kube, "all", None).await {
            Ok(rows) => rows
                .into_iter()
                .map(|h| ((h.namespace, h.name), h.score))
                .collect(),
            Err(e) => {
                log::debug!("timeline: no health scores this frame: {e:#}");
                BTreeMap::new()
            }
        };
    let (events, events_ok) = match kube.try_list_events_for_scope("all").await {
        Ok(list) => (list.iter().filter_map(event_rec).collect(), true),
        Err(_) => (Vec::new(), false),
    };
    Ok(Observation {
        state: build_state(&machines, &nodes, &health),
        events,
        events_ok,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{MachineCondition, MachineSpec, MachineStatus};

    #[test]
    fn a_machine_is_recorded_compactly_and_applied_size_wins() {
        let mut spec = MachineSpec::default();
        spec.resources.cpu = "2".into();
        spec.resources.memory = "4Gi".into();
        let mut m = Machine::new("web", spec);
        m.metadata.namespace = Some("prod".into());
        m.status = Some(MachineStatus {
            phase: Some("Running".into()),
            node_name: Some("n1".into()),
            applied_vcpus: Some(4),
            applied_memory_mib: Some(8192),
            conditions: vec![
                MachineCondition {
                    type_: "Ready".into(),
                    status: "True".into(),
                    reason: None,
                    message: None,
                    last_transition_time: None,
                },
                MachineCondition {
                    type_: "AgentConnected".into(),
                    status: "False".into(),
                    reason: None,
                    message: None,
                    last_transition_time: None,
                },
            ],
            ..Default::default()
        });
        let r = machine_rec(&m, Some(90));
        assert_eq!(r.key(), "prod/web");
        assert_eq!(r.cpu, "4");
        assert_eq!(r.mem, "8192Mi");
        assert_eq!(r.node.as_deref(), Some("n1"));
        assert_eq!(r.conds, "AgentConnected=False,Ready=True");
        let st = build_state(&[m], &[], &BTreeMap::new());
        assert_eq!(st.machines.len(), 1);
    }

    #[test]
    fn plain_normal_events_about_other_things_are_not_kept() {
        let mut e = Event::default();
        e.involved_object.kind = Some("Pod".into());
        e.type_ = Some("Normal".into());
        e.metadata.creation_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
            chrono::Utc::now(),
        ));
        assert!(event_rec(&e).is_none());
        e.type_ = Some("Warning".into());
        assert!(event_rec(&e).is_some());
        e.type_ = Some("Normal".into());
        e.involved_object.kind = Some("Machine".into());
        assert!(event_rec(&e).is_some());
    }
}
