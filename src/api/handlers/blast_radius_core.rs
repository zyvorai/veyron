// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What stopping, scaling, restarting or deleting something would affect. Pure: the caller reads
//! the cluster and hands over each result, failed reads included. A section whose reads did not all
//! succeed says so, and is never reported as "nothing affected".

use crate::kairon::Machine;
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, ReplicaSet, StatefulSet};
use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler;
use k8s_openapi::api::core::v1::{PersistentVolume, PersistentVolumeClaim, Pod, PodSpec, Service};
use k8s_openapi::api::discovery::v1::EndpointSlice;
use k8s_openapi::api::networking::v1::Ingress;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// A read: what came back, or why it could not be done.
pub type Read<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Stop,
    /// To this many replicas.
    Scale(i32),
    Restart,
    Delete,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    /// Something is lost or interrupted.
    pub warn: bool,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    /// What was looked at, so that an empty list is not read as more than it is.
    pub checked: String,
    pub items: Vec<Item>,
    /// Reads that failed. Not empty means the list may be incomplete.
    pub could_not_check: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub namespace: String,
    pub kind: String,
    pub name: String,
    pub sections: Vec<Section>,
}

const MAX_NAMES: usize = 5;

fn section(id: &'static str, title: &'static str, checked: impl Into<String>) -> Section {
    Section {
        id,
        title,
        checked: checked.into(),
        items: Vec::new(),
        could_not_check: Vec::new(),
    }
}

impl Section {
    fn warn(&mut self, text: impl Into<String>) {
        self.items.push(Item {
            warn: true,
            text: text.into(),
        });
    }
    fn info(&mut self, text: impl Into<String>) {
        self.items.push(Item {
            warn: false,
            text: text.into(),
        });
    }
    /// The value of a read, noting a failure.
    fn take<'a, T>(&mut self, what: &str, r: &'a Read<T>) -> Option<&'a T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                let line = format!("{what}: {e}");
                if !self.could_not_check.contains(&line) {
                    self.could_not_check.push(line);
                }
                None
            }
        }
    }
}

fn name_of(m: &ObjectMeta) -> &str {
    m.name.as_deref().unwrap_or_default()
}

fn list_names(names: &[String]) -> String {
    let shown = names[..names.len().min(MAX_NAMES)].join(", ");
    match names.len().saturating_sub(MAX_NAMES) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

fn controller(m: &ObjectMeta) -> Option<(&str, &str, &str)> {
    m.owner_references
        .iter()
        .flatten()
        .find(|o| o.controller == Some(true))
        .map(|o| (o.kind.as_str(), o.name.as_str(), o.uid.as_str()))
}

fn owned_by_uid(m: &ObjectMeta, uid: &str) -> bool {
    m.owner_references.iter().flatten().any(|o| o.uid == uid)
}

fn ready(p: &Pod) -> bool {
    p.metadata.deletion_timestamp.is_none()
        && p.status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .is_some_and(|c| c.iter().any(|c| c.type_ == "Ready" && c.status == "True"))
}

/// A Service selects these labels. A Service without a selector selects nothing.
fn selects(s: &Service, labels: &BTreeMap<String, String>) -> bool {
    s.spec
        .as_ref()
        .and_then(|s| s.selector.as_ref())
        .is_some_and(|sel| !sel.is_empty() && sel.iter().all(|(k, v)| labels.get(k) == Some(v)))
}

fn ingresses_of<'a>(ingresses: &'a [Ingress], service: &str) -> Vec<&'a str> {
    ingresses
        .iter()
        .filter(|i| {
            i.spec.as_ref().is_some_and(|spec| {
                spec.default_backend
                    .iter()
                    .chain(
                        spec.rules
                            .iter()
                            .flatten()
                            .filter_map(|r| r.http.as_ref())
                            .flat_map(|h| h.paths.iter().map(|p| &p.backend)),
                    )
                    .any(|b| b.service.as_ref().is_some_and(|s| s.name == service))
            })
        })
        .map(|i| name_of(&i.metadata))
        .collect()
}

/// How a Service is reached from outside: " (NodePort 30080; Ingress shop)", or nothing.
fn exposure(s: &Service, ingresses: Option<&Vec<Ingress>>) -> String {
    let mut parts = Vec::new();
    let spec = s.spec.as_ref();
    let kind = spec.and_then(|s| s.type_.as_deref()).unwrap_or("ClusterIP");
    let node_ports: Vec<String> = spec
        .and_then(|s| s.ports.as_ref())
        .into_iter()
        .flatten()
        .filter_map(|p| p.node_port.map(|n| n.to_string()))
        .collect();
    if !node_ports.is_empty() {
        parts.push(format!("{kind} node port {}", node_ports.join(", ")));
    } else if kind == "LoadBalancer" {
        parts.push(kind.to_string());
    }
    if let Some(all) = ingresses {
        let used = ingresses_of(all, name_of(&s.metadata));
        if !used.is_empty() {
            parts.push(format!("Ingress {}", used.join(", ")));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join("; "))
    }
}

/// The pods an action takes away and what else is in the namespace.
struct Behind<'a> {
    labels: &'a BTreeMap<String, String>,
    /// Is this pod one of those going away?
    going: &'a dyn Fn(&Pod) -> bool,
    pods: &'a Read<Vec<Pod>>,
    /// `Err` when it cannot be told which pods are going.
    membership: Read<()>,
}

enum Outage {
    /// The pods are gone and are not replaced by this action.
    Gone,
    /// They are replaced; how much overlap there is depends on `note`.
    Replaced(&'static str),
}

fn services_section(
    ns: &str,
    services: &Read<Vec<Service>>,
    ingresses: &Read<Vec<Ingress>>,
    behind: &Behind,
    outage: &Outage,
) -> Section {
    let mut s = section(
        "services",
        "Services",
        format!(
            "Services in {ns} whose selector matches these pods, and the Ingresses that use them"
        ),
    );
    let Some(all) = s.take("Services", services) else {
        return s;
    };
    let matched: Vec<&Service> = all.iter().filter(|x| selects(x, behind.labels)).collect();
    if matched.is_empty() {
        return s;
    }
    let ingresses = s.take("Ingresses", ingresses);
    let pods = s.take("pods", behind.pods);
    let membership = s.take("which pods belong to it", &behind.membership);
    for svc in matched {
        let name = name_of(&svc.metadata);
        let how = exposure(svc, ingresses);
        let (Some(pods), Some(())) = (pods, membership) else {
            s.warn(format!(
                "Service {name}{how} sends traffic to these pods. Whether other pods also serve it could not be checked."
            ));
            continue;
        };
        let others: Vec<String> = pods
            .iter()
            .filter(|p| ready(p) && !(behind.going)(p))
            .filter(|p| p.metadata.labels.as_ref().is_some_and(|l| selects(svc, l)))
            .map(|p| name_of(&p.metadata).to_string())
            .collect();
        if !others.is_empty() {
            s.info(format!(
                "Service {name}{how} keeps {} other ready pod{}, which share it: {}.",
                others.len(),
                if others.len() == 1 { "" } else { "s" },
                list_names(&others)
            ));
        } else {
            match outage {
                Outage::Gone => s.warn(format!(
                    "Service {name}{how} would have no ready endpoints."
                )),
                Outage::Replaced(note) => s.warn(format!(
                    "Service {name}{how} is served only by the pods being replaced. {note}"
                )),
            }
        }
    }
    s
}

/// Everything in a namespace that can use a claim.
pub struct Users {
    pub pods: Read<Vec<Pod>>,
    pub deployments: Read<Vec<Deployment>>,
    pub statefulsets: Read<Vec<StatefulSet>>,
    pub daemonsets: Read<Vec<DaemonSet>>,
    pub machines: Read<Vec<Machine>>,
}

fn claims_of(spec: Option<&PodSpec>) -> Vec<String> {
    spec.into_iter()
        .flat_map(|s| s.volumes.iter().flatten())
        .filter_map(|v| v.persistent_volume_claim.as_ref())
        .map(|c| c.claim_name.clone())
        .collect()
}

/// Who else uses `claim`: "pod x", "Deployment y", "VM z". `skip` is the target itself.
fn users_of(
    s: &mut Section,
    u: &Users,
    ns: &str,
    claim: &str,
    skip: &dyn Fn(&str, &ObjectMeta) -> bool,
) -> Vec<String> {
    let has = |spec: Option<&PodSpec>| claims_of(spec).iter().any(|c| c == claim);
    let mut out = Vec::new();
    let mut add = |kind: &str, m: &ObjectMeta| {
        if !skip(kind, m) {
            out.push(format!("{kind} {}", name_of(m)));
        }
    };
    if let Some(v) = s.take("pods", &u.pods) {
        for p in v.iter().filter(|p| has(p.spec.as_ref())) {
            add("pod", &p.metadata);
        }
    }
    if let Some(v) = s.take("Deployments", &u.deployments) {
        for d in v {
            if has(d.spec.as_ref().and_then(|s| s.template.spec.as_ref())) {
                add("Deployment", &d.metadata);
            }
        }
    }
    if let Some(v) = s.take("StatefulSets", &u.statefulsets) {
        for d in v {
            if has(d.spec.as_ref().and_then(|s| s.template.spec.as_ref())) {
                add("StatefulSet", &d.metadata);
            }
        }
    }
    if let Some(v) = s.take("DaemonSets", &u.daemonsets) {
        for d in v {
            if has(d.spec.as_ref().and_then(|s| s.template.spec.as_ref())) {
                add("DaemonSet", &d.metadata);
            }
        }
    }
    if let Some(v) = s.take("VMs", &u.machines) {
        for m in v
            .iter()
            .filter(|m| m.namespace() == ns && m.claim_names().iter().any(|c| c == claim))
        {
            add("VM", &m.metadata);
        }
    }
    out
}

fn also_used(users: &[String]) -> String {
    if users.is_empty() {
        String::new()
    } else {
        format!(" Also used by {}.", list_names(users))
    }
}

/// What deleting a bound claim does to its data.
fn data_fate(
    s: &mut Section,
    claim: &Read<Option<PersistentVolumeClaim>>,
    pvs: &BTreeMap<String, Read<PersistentVolume>>,
    name: &str,
) -> String {
    let Some(found) = s.take(&format!("volume claim {name}"), claim) else {
        return "What happens to its data could not be checked.".into();
    };
    let Some(pvc) = found else {
        return "The claim was not found.".into();
    };
    let Some(volume) = pvc.spec.as_ref().and_then(|s| s.volume_name.as_ref()) else {
        return "No volume is bound to it.".into();
    };
    let Some(read) = pvs.get(volume) else {
        s.could_not_check.push(format!("volume {volume}: not read"));
        return "What happens to its data could not be checked.".into();
    };
    let Some(pv) = s.take(&format!("volume {volume}"), read) else {
        return "What happens to its data could not be checked.".into();
    };
    match pv
        .spec
        .as_ref()
        .and_then(|s| s.persistent_volume_reclaim_policy.as_deref())
    {
        Some("Retain") => format!("Volume {volume} and its data are kept (reclaim policy Retain)."),
        Some("Delete") => {
            format!("Volume {volume} and its data are deleted (reclaim policy Delete).")
        }
        other => format!(
            "Volume {volume} has reclaim policy {}.",
            other.unwrap_or("unset")
        ),
    }
}

// ── Workloads ──────────────────────────────────────────────────────

pub enum Workload {
    Deployment(Box<Deployment>),
    StatefulSet(Box<StatefulSet>),
    DaemonSet(Box<DaemonSet>),
}

pub struct WorkloadFacts {
    pub workload: Workload,
    pub services: Read<Vec<Service>>,
    pub ingresses: Read<Vec<Ingress>>,
    /// Only read for a Deployment, to tell its pods from others with the same labels.
    pub replicasets: Read<Vec<ReplicaSet>>,
    pub hpas: Read<Vec<HorizontalPodAutoscaler>>,
    pub claims: Read<Vec<PersistentVolumeClaim>>,
    pub pvs: BTreeMap<String, Read<PersistentVolume>>,
    pub users: Users,
}

impl Workload {
    pub fn kind(&self) -> &'static str {
        match self {
            Workload::Deployment(_) => "Deployment",
            Workload::StatefulSet(_) => "StatefulSet",
            Workload::DaemonSet(_) => "DaemonSet",
        }
    }
    fn meta(&self) -> &ObjectMeta {
        match self {
            Workload::Deployment(d) => &d.metadata,
            Workload::StatefulSet(d) => &d.metadata,
            Workload::DaemonSet(d) => &d.metadata,
        }
    }
    fn template(&self) -> (BTreeMap<String, String>, Option<&PodSpec>) {
        let t = match self {
            Workload::Deployment(d) => d.spec.as_ref().map(|s| &s.template),
            Workload::StatefulSet(d) => d.spec.as_ref().map(|s| &s.template),
            Workload::DaemonSet(d) => d.spec.as_ref().map(|s| &s.template),
        };
        (
            t.and_then(|t| t.metadata.as_ref()?.labels.clone())
                .unwrap_or_default(),
            t.and_then(|t| t.spec.as_ref()),
        )
    }
    fn restart_note(&self) -> &'static str {
        match self {
            Workload::Deployment(d) => {
                let recreate = d
                    .spec
                    .as_ref()
                    .and_then(|s| s.strategy.as_ref()?.type_.as_deref())
                    == Some("Recreate");
                if recreate {
                    "Its strategy is Recreate: the old pods stop before new ones start."
                } else {
                    "It is replaced by a rolling update; whether there is a gap depends on the new pods becoming ready."
                }
            }
            Workload::StatefulSet(_) => {
                "A StatefulSet replaces a pod only after stopping it, so a single pod leaves a gap."
            }
            Workload::DaemonSet(_) => "Each node's pod is replaced in turn.",
        }
    }
}

/// `<template>-<set>-<ordinal>`.
fn ordinal(claim: &str, template: &str, set: &str) -> Option<i32> {
    claim
        .strip_prefix(&format!("{template}-{set}-"))?
        .parse()
        .ok()
}

fn ephemeral(s: &mut Section, spec: Option<&PodSpec>) {
    for v in spec.into_iter().flat_map(|s| s.volumes.iter().flatten()) {
        if v.empty_dir.is_some() {
            s.warn(format!(
                "Scratch volume {} (emptyDir) is deleted with each pod that goes away.",
                v.name
            ));
        }
        if v.ephemeral.is_some() {
            s.warn(format!(
                "Ephemeral volume {}: its claim is deleted with each pod that goes away.",
                v.name
            ));
        }
    }
}

pub fn workload(ns: &str, action: Action, f: &WorkloadFacts) -> Vec<Section> {
    let w = &f.workload;
    let kind = w.kind();
    let name = name_of(w.meta()).to_string();
    let uid = w.meta().uid.clone().unwrap_or_default();
    let (labels, spec) = w.template();
    // Every pod goes and none comes back.
    let to_zero = matches!(action, Action::Stop | Action::Scale(0) | Action::Delete);

    let sets: Read<BTreeSet<String>> = match w {
        Workload::Deployment(_) => f.replicasets.as_ref().map_err(Clone::clone).map(|v| {
            v.iter()
                .filter(|r| owned_by_uid(&r.metadata, &uid))
                .filter_map(|r| r.metadata.uid.clone())
                .collect()
        }),
        _ => Ok(BTreeSet::from([uid.clone()])),
    };
    let going = |p: &Pod| {
        sets.as_ref()
            .is_ok_and(|s| controller(&p.metadata).is_some_and(|(_, _, u)| s.contains(u)))
    };

    let mut out = Vec::new();
    if to_zero || action == Action::Restart {
        out.push(services_section(
            ns,
            &f.services,
            &f.ingresses,
            &Behind {
                labels: &labels,
                going: &going,
                pods: &f.users.pods,
                membership: sets.as_ref().map(|_| ()).map_err(Clone::clone),
            },
            &if to_zero {
                Outage::Gone
            } else {
                Outage::Replaced(w.restart_note())
            },
        ));
    }

    let mut vol = section(
        "volumes",
        "Volumes",
        format!("volumes of this {kind}, and what else in {ns} uses them"),
    );
    // Itself, and the pods and ReplicaSets it owns.
    let own = |k: &str, m: &ObjectMeta| {
        (k == kind && name_of(m) == name)
            || (k == "pod"
                && sets
                    .as_ref()
                    .is_ok_and(|s| controller(m).is_some_and(|(_, _, u)| s.contains(u))))
    };
    let claimed = claims_of(spec);
    if !claimed.is_empty() {
        // Without it, this workload's own pods could be listed as other users.
        vol.take("which pods belong to it", &sets);
    }
    for claim in claimed {
        let users = users_of(&mut vol, &f.users, ns, &claim, &own);
        vol.info(format!("Claim {claim} is kept.{}", also_used(&users)));
    }
    if let Workload::StatefulSet(set) = w {
        let spec = set.spec.as_ref();
        let templates: Vec<String> = spec
            .and_then(|s| s.volume_claim_templates.as_ref())
            .into_iter()
            .flatten()
            .filter_map(|c| c.metadata.name.clone())
            .collect();
        if !templates.is_empty() {
            let policy = spec.and_then(|s| s.persistent_volume_claim_retention_policy.as_ref());
            let below = match action {
                Action::Stop => Some(0),
                Action::Scale(n) => Some(n),
                _ => None,
            };
            let removes = |n: i32| {
                below.is_some_and(|keep| n >= keep)
                    && policy.and_then(|p| p.when_scaled.as_deref()) == Some("Delete")
            };
            if let Some(claims) = vol.take("volume claims", &f.claims) {
                for c in claims {
                    let claim = name_of(&c.metadata).to_string();
                    let Some(n) = templates.iter().find_map(|t| ordinal(&claim, t, &name)) else {
                        continue;
                    };
                    if removes(n) {
                        let read = Ok(Some(c.clone()));
                        let fate = data_fate(&mut vol, &read, &f.pvs, &claim);
                        vol.warn(format!(
                            "Claim {claim} is deleted (the set's whenScaled policy is Delete). {fate}"
                        ));
                    } else {
                        vol.info(format!("Claim {claim} is kept."));
                    }
                }
            }
        }
    }
    if to_zero || action == Action::Restart {
        ephemeral(&mut vol, spec);
    }
    out.push(vol);

    let mut ctl = section(
        "controller",
        "What may undo this",
        "owner references, GitOps annotations and autoscalers",
    );
    if let Some((k, n, _)) = controller(w.meta()) {
        ctl.warn(format!(
            "It is owned by {k} {n}, which may put it back the way it was."
        ));
    }
    let gitops = w
        .meta()
        .annotations
        .iter()
        .chain(w.meta().labels.iter())
        .flatten()
        .any(|(k, _)| {
            k.starts_with("argocd.argoproj.io/") || k.starts_with("kustomize.toolkit.fluxcd.io/")
        });
    if gitops {
        ctl.warn("It carries Argo CD or Flux markers; a sync may put it back the way it was.");
    }
    if matches!(action, Action::Scale(n) if n > 0)
        && let Some(hpas) = ctl.take("autoscalers", &f.hpas)
    {
        for h in hpas {
            if h.spec
                .as_ref()
                .is_some_and(|s| s.scale_target_ref.kind == kind && s.scale_target_ref.name == name)
            {
                ctl.warn(format!(
                    "Autoscaler {} targets it and may change the replica count.",
                    name_of(&h.metadata)
                ));
            }
        }
    }
    out.push(ctl);
    out
}

// ── Pods ───────────────────────────────────────────────────────────

pub struct PodFacts {
    pub pod: Pod,
    pub services: Read<Vec<Service>>,
    pub ingresses: Read<Vec<Ingress>>,
    pub users: Users,
}

pub fn pod(ns: &str, f: &PodFacts) -> Vec<Section> {
    let name = name_of(&f.pod.metadata).to_string();
    let labels = f.pod.metadata.labels.clone().unwrap_or_default();
    let owner = controller(&f.pod.metadata);
    let replaced = matches!(
        owner,
        Some((
            "ReplicaSet" | "ReplicationController" | "StatefulSet" | "DaemonSet",
            ..
        ))
    );
    let going = |p: &Pod| name_of(&p.metadata) == name;
    let services = services_section(
        ns,
        &f.services,
        &f.ingresses,
        &Behind {
            labels: &labels,
            going: &going,
            pods: &f.users.pods,
            membership: Ok(()),
        },
        &if replaced {
            Outage::Replaced("There is a gap until the replacement is ready.")
        } else {
            Outage::Gone
        },
    );

    let mut vol = section(
        "volumes",
        "Volumes",
        format!("volumes of this pod, and what else in {ns} uses them"),
    );
    let own = |k: &str, m: &ObjectMeta| {
        (k == "pod" && name_of(m) == name)
            // The controller's own template is this pod, not another user.
            || owner.is_some_and(|(ok, on, _)| {
                (k == ok && name_of(m) == on)
                    || (k == "Deployment"
                        && ok == "ReplicaSet"
                        && on.rsplit_once('-').is_some_and(|(d, _)| d == name_of(m)))
            })
    };
    for claim in claims_of(f.pod.spec.as_ref()) {
        let users = users_of(&mut vol, &f.users, ns, &claim, &own);
        vol.info(format!("Claim {claim} is kept.{}", also_used(&users)));
    }
    ephemeral(&mut vol, f.pod.spec.as_ref());

    let mut ctl = section(
        "controller",
        "Will it come back",
        "the pod's owner references",
    );
    match owner {
        Some(("Node", n, _)) => ctl.info(format!(
            "This is the mirror of a static pod on node {n}: the node recreates it, and the containers are not stopped by deleting it."
        )),
        Some(("Job", n, _)) => ctl.warn(format!(
            "It belongs to Job {n}. Whether another pod is started depends on the Job."
        )),
        Some((k, n, _)) if replaced => ctl.info(format!(
            "{k} {n} creates a replacement, unless it is itself being scaled down or deleted."
        )),
        Some((k, n, _)) => ctl.warn(format!(
            "It is owned by {k} {n}. Whether that recreates it is not known to Veyron."
        )),
        None => ctl.warn("No controller owns it: it is gone for good."),
    }
    vec![services, vol, ctl]
}

// ── VMs ────────────────────────────────────────────────────────────

pub struct VmFacts {
    pub machine: Machine,
    pub services: Read<Vec<Service>>,
    pub slices: Read<Vec<EndpointSlice>>,
    pub ingresses: Read<Vec<Ingress>>,
    pub claims: Read<Vec<PersistentVolumeClaim>>,
    pub users: Users,
    /// VMs that declare `veyron.io/depends-on` this one, from every namespace.
    pub dependents: Read<Vec<String>>,
}

pub fn vm(ns: &str, action: Action, f: &VmFacts) -> Vec<Section> {
    let m = &f.machine;
    let name = name_of(&m.metadata).to_string();
    let uid = m.metadata.uid.clone().unwrap_or_default();
    let comes_back = action == Action::Restart;

    let mut svc = section(
        "services",
        "Services",
        format!(
            "EndpointSlices in {ns} that point at this VM's address, and its exposed port forwards"
        ),
    );
    match m.guest_ip() {
        None => svc.info("The VM reports no address, so no Service was matched to it."),
        Some(ip) => {
            if let Some(slices) = svc.take("EndpointSlices", &f.slices) {
                let service_of = |e: &EndpointSlice| {
                    e.metadata
                        .labels
                        .as_ref()
                        .and_then(|l| l.get("kubernetes.io/service-name"))
                        .cloned()
                };
                let hit: BTreeSet<String> = slices
                    .iter()
                    .filter(|e| e.endpoints.iter().any(|p| p.addresses.contains(&ip)))
                    .filter_map(service_of)
                    .collect();
                for service in hit {
                    let others = slices
                        .iter()
                        .filter(|e| service_of(e).as_deref() == Some(service.as_str()))
                        .flat_map(|e| e.endpoints.iter())
                        .filter(|p| {
                            p.conditions.as_ref().and_then(|c| c.ready) != Some(false)
                                && !p.addresses.contains(&ip)
                        })
                        .count();
                    let found = svc
                        .take("Services", &f.services)
                        .and_then(|all| all.iter().find(|s| name_of(&s.metadata) == service));
                    let ingresses = svc.take("Ingresses", &f.ingresses);
                    let how = found.map(|s| exposure(s, ingresses)).unwrap_or_default();
                    if others > 0 {
                        svc.info(format!(
                            "Service {service}{how} keeps {others} other endpoint{}.",
                            if others == 1 { "" } else { "s" }
                        ));
                    } else if comes_back {
                        svc.warn(format!(
                            "Service {service}{how} has no other endpoint: it does not answer while the VM restarts."
                        ));
                    } else {
                        svc.warn(format!(
                            "Service {service}{how} would have no working endpoint."
                        ));
                    }
                }
            }
        }
    }
    let forwards = m
        .spec
        .network
        .iter()
        .flat_map(|n| n.forwards.iter())
        .collect::<Vec<_>>();
    for fw in &forwards {
        let node = m.node().unwrap_or("its node");
        svc.warn(format!(
            "Port {} on {node} (to guest port {}) stops answering{}.",
            fw.host_port,
            fw.guest_port,
            if comes_back {
                " while the VM restarts"
            } else {
                ""
            }
        ));
        let same: Vec<String> = match svc.take("VMs", &f.users.machines) {
            Some(all) => all
                .iter()
                .filter(|o| o.node().is_some() && o.node() == m.node())
                .filter(|o| !(o.namespace() == ns && o.name() == name))
                .filter(|o| {
                    o.spec
                        .network
                        .iter()
                        .flat_map(|n| n.forwards.iter())
                        .any(|x| x.host_port == fw.host_port)
                })
                .map(|o| format!("{}/{}", o.namespace(), o.name()))
                .collect(),
            None => Vec::new(),
        };
        if !same.is_empty() {
            svc.info(format!(
                "Port {} on {node} is also set on {}.",
                fw.host_port,
                list_names(&same)
            ));
        }
    }

    let mut vol = section(
        "volumes",
        "Volumes",
        format!("the VM's volume claims, and what else in {ns} uses them"),
    );
    let claims = m.claim_names();
    if claims.is_empty() {
        vol.info("It uses no volume claims.");
    }
    let own = |k: &str, o: &ObjectMeta| k == "VM" && name_of(o) == name;
    for claim in claims {
        let users = users_of(&mut vol, &f.users, ns, &claim, &own);
        let owned = match (action, vol.take("volume claims", &f.claims)) {
            (Action::Delete, Some(all)) => all
                .iter()
                .find(|c| name_of(&c.metadata) == claim)
                .map(|c| owned_by_uid(&c.metadata, &uid)),
            (Action::Delete, None) => None,
            _ => Some(false),
        };
        match owned {
            Some(true) => vol.warn(format!(
                "Claim {claim} is owned by the VM and is deleted with it.{}",
                also_used(&users)
            )),
            Some(false) => vol.info(format!("Claim {claim} is kept.{}", also_used(&users))),
            None => vol.warn(format!(
                "Claim {claim}: whether it is kept could not be checked.{}",
                also_used(&users)
            )),
        }
    }

    let mut dep = section(
        "dependents",
        "VMs that depend on it",
        "VMs labelled or annotated veyron.io/depends-on; other dependencies are not recorded",
    );
    if let Some(d) = dep.take("VMs", &f.dependents) {
        for other in d {
            dep.warn(format!("{other} declares that it depends on this VM."));
        }
    }

    let mut ctl = section(
        "controller",
        "Will it come back",
        "the VM's owner references",
    );
    match controller(&m.metadata) {
        Some((k, n, _)) if action == Action::Delete => ctl.warn(format!(
            "It is owned by {k} {n}, which may create a replacement."
        )),
        Some((k, n, _)) => ctl.info(format!("It is owned by {k} {n}, which may change it.")),
        None => ctl.info("No controller owns it."),
    }
    vec![svc, vol, dep, ctl]
}

// ── Volume claims ──────────────────────────────────────────────────

pub struct VolumeFacts {
    pub claim: PersistentVolumeClaim,
    pub pvs: BTreeMap<String, Read<PersistentVolume>>,
    pub users: Users,
}

pub fn volume(ns: &str, f: &VolumeFacts) -> Vec<Section> {
    let name = name_of(&f.claim.metadata).to_string();
    let mut used = section(
        "users",
        "What uses it",
        format!("pods, Deployments, StatefulSets, DaemonSets and VMs in {ns}"),
    );
    for user in users_of(&mut used, &f.users, ns, &name, &|_, _| false) {
        used.warn(format!("{user} uses it."));
    }
    let protected = f
        .claim
        .metadata
        .finalizers
        .iter()
        .flatten()
        .any(|x| x == "kubernetes.io/pvc-protection");
    if protected && used.items.iter().any(|i| i.text.starts_with("pod ")) {
        used.info("Kubernetes does not remove the claim until no pod uses it.");
    }
    let mut vol = section("volumes", "Data", "the bound volume's reclaim policy");
    let fate = data_fate(&mut vol, &Ok(Some(f.claim.clone())), &f.pvs, &name);
    if fate.contains("kept") {
        vol.info(fate);
    } else {
        vol.warn(fate);
    }
    vec![used, vol]
}

// ── Catalog apps ───────────────────────────────────────────────────

pub struct AppFacts {
    pub service: Read<Option<Service>>,
    pub ingresses: Read<Vec<Ingress>>,
    pub claim: Read<Option<PersistentVolumeClaim>>,
    pub pvs: BTreeMap<String, Read<PersistentVolume>>,
    pub users: Users,
}

/// Remove of a catalog app: its Deployment, Service and credentials Secret go; `<name>-data` only if asked.
pub fn app(ns: &str, name: &str, delete_data: bool, f: &AppFacts) -> Vec<Section> {
    let mut svc = section(
        "services",
        "Services",
        format!("Service {name} and the Ingresses in {ns} that use it"),
    );
    if let Some(Some(s)) = svc.take("Service", &f.service) {
        let ingresses = svc.take("Ingresses", &f.ingresses);
        let how = exposure(s, ingresses);
        svc.warn(format!("Service {name}{how} is deleted."));
    }
    let claim = format!("{name}-data");
    let mut vol = section(
        "volumes",
        "Volumes",
        format!("the claim {claim}, and what else in {ns} uses it"),
    );
    if !matches!(f.claim, Ok(None)) {
        let own = |k: &str, m: &ObjectMeta| {
            (k == "Deployment" && name_of(m) == name)
                || (k == "pod"
                    && controller(m).is_some_and(|(k, n, _)| {
                        k == "ReplicaSet" && n.rsplit_once('-').is_some_and(|(d, _)| d == name)
                    }))
        };
        let users = users_of(&mut vol, &f.users, ns, &claim, &own);
        let found = vol.take("volume claim", &f.claim).is_some();
        if delete_data {
            let fate = data_fate(&mut vol, &f.claim, &f.pvs, &claim);
            vol.warn(format!(
                "Claim {claim} is deleted. {fate}{}",
                also_used(&users)
            ));
        } else if found {
            vol.info(format!("Claim {claim} is kept.{}", also_used(&users)));
        }
    }
    let mut ctl = section("controller", "Also removed", "what Remove deletes");
    ctl.info(format!(
        "The Deployment, and the Secret {name}-credentials if there is one (Secrets are not read)."
    ));
    vec![svc, vol, ctl]
}

#[cfg(test)]
#[path = "blast_radius_tests.rs"]
mod tests;
