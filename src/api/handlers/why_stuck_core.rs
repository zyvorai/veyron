// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! "Why is it stuck?": one sentence about a Pod that is Pending, Terminating, crash-looping or unable to pull
//! its image, with the condition, event or container state it rests on.
//!
//! Pure: it only reads the objects it is given. When they do not say why, the finding says the cause is unknown
//! and carries the raw evidence. Container logs and termination messages are not used: they are log content.

use super::show_command::sh_quote;
use chrono::{DateTime, Utc};
use k8s_openapi::api::core::v1::{ContainerStatus, Event, Pod};
use serde::Serialize;

/// A pod younger than this with nothing to report is just starting.
const STARTING_SECS: i64 = 60;
/// Slack after the deletion deadline before a shutdown counts as stuck.
const SHUTDOWN_SLACK_SECS: i64 = 30;
/// Restarts after which a container that keeps exiting is called a crash loop between back-offs.
const CRASH_RESTARTS: i32 = 3;
/// How long a restarted container must stay up before its earlier crashes stop counting.
const SETTLED_SECS: i64 = 120;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evidence {
    /// `condition`, `event`, `container`, `metadata` or `node`.
    pub source: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    /// `pending`, `terminating`, `crash_loop`, `image_pull`, `config`, `not_ready`, `failed` or `replicas`.
    pub problem: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// The pods this applies to (empty for a finding about the workload itself).
    pub pods: Vec<String>,
    pub cause_known: bool,
    pub sentence: String,
    pub evidence: Vec<Evidence>,
    pub fix: String,
}

fn ev(source: &'static str, text: impl Into<String>) -> Evidence {
    Evidence {
        source,
        text: text.into(),
    }
}

fn event_time(e: &Event) -> Option<DateTime<Utc>> {
    e.last_timestamp
        .as_ref()
        .map(|t| t.0)
        .or_else(|| e.event_time.as_ref().map(|t| t.0))
        .or_else(|| e.metadata.creation_timestamp.as_ref().map(|t| t.0))
}

/// The events about one object, newest first. An event naming another uid belongs to an earlier object of the
/// same name.
pub fn events_for<'a>(
    events: &'a [Event],
    kind: &str,
    name: &str,
    uid: Option<&str>,
) -> Vec<&'a Event> {
    let mut v: Vec<&Event> = events
        .iter()
        .filter(|e| {
            let o = &e.involved_object;
            o.kind.as_deref() == Some(kind)
                && o.name.as_deref() == Some(name)
                && match (o.uid.as_deref(), uid) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                }
        })
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(event_time(e)));
    v
}

fn event_text(e: &Event) -> String {
    format!(
        "{}: {}",
        e.reason.as_deref().unwrap_or("Event"),
        e.message.as_deref().unwrap_or("")
    )
}

fn event_evidence(e: &Event) -> Evidence {
    ev("event", event_text(e))
}

/// The newest event with this reason.
fn with_reason<'a>(events: &[&'a Event], reason: &str) -> Option<&'a Event> {
    events
        .iter()
        .find(|e| e.reason.as_deref() == Some(reason))
        .copied()
}

/// Everything the objects say about the pod, for a cause that cannot be named.
fn raw_evidence(pod: &Pod, events: &[&Event]) -> Vec<Evidence> {
    let mut out = Vec::new();
    let status = pod.status.as_ref();
    if let Some(phase) = status.and_then(|s| s.phase.as_deref()) {
        out.push(ev("condition", format!("phase {phase}")));
    }
    for c in status
        .and_then(|s| s.conditions.as_ref())
        .into_iter()
        .flatten()
    {
        if c.status != "True" {
            out.push(ev(
                "condition",
                format!(
                    "{}={} {} {}",
                    c.type_,
                    c.status,
                    c.reason.as_deref().unwrap_or(""),
                    c.message.as_deref().unwrap_or("")
                )
                .trim()
                .to_string(),
            ));
        }
    }
    for s in statuses(pod) {
        if let Some(text) = state_text(s) {
            out.push(ev("container", format!("{}: {text}", s.name)));
        }
    }
    out.extend(
        events
            .iter()
            .filter(|e| e.type_.as_deref() == Some("Warning"))
            .take(5)
            .map(|e| event_evidence(e)),
    );
    out
}

fn statuses(pod: &Pod) -> impl Iterator<Item = &ContainerStatus> {
    let s = pod.status.as_ref();
    s.and_then(|s| s.init_container_statuses.as_ref())
        .into_iter()
        .flatten()
        .chain(
            s.and_then(|s| s.container_statuses.as_ref())
                .into_iter()
                .flatten(),
        )
}

fn state_text(s: &ContainerStatus) -> Option<String> {
    let st = s.state.as_ref()?;
    if let Some(w) = &st.waiting {
        return Some(format!(
            "waiting, {}{}, {} restarts",
            w.reason.as_deref().unwrap_or("no reason"),
            w.message
                .as_deref()
                .map(|m| format!(" ({m})"))
                .unwrap_or_default(),
            s.restart_count
        ));
    }
    if let Some(t) = &st.terminated {
        return Some(format!(
            "terminated, {} exit code {}, {} restarts",
            t.reason.as_deref().unwrap_or("no reason"),
            t.exit_code,
            s.restart_count
        ));
    }
    (!s.ready).then(|| format!("running, not ready, {} restarts", s.restart_count))
}

struct Ctx<'a> {
    ns: String,
    name: String,
    pod: &'a Pod,
    events: Vec<&'a Event>,
}

impl Ctx<'_> {
    fn describe(&self) -> String {
        format!(
            "kubectl describe pod {} -n {}",
            sh_quote(&self.name),
            sh_quote(&self.ns)
        )
    }

    fn finding(
        &self,
        problem: &'static str,
        container: Option<&str>,
        cause_known: bool,
        sentence: String,
        evidence: Vec<Evidence>,
        fix: String,
    ) -> Finding {
        Finding {
            problem,
            container: container.map(String::from),
            pods: vec![self.name.clone()],
            cause_known,
            sentence,
            evidence,
            fix,
        }
    }

    fn unknown(&self, problem: &'static str, container: Option<&str>, sentence: String) -> Finding {
        self.finding(
            problem,
            container,
            false,
            sentence,
            raw_evidence(self.pod, &self.events),
            format!("Look at the full description: {}", self.describe()),
        )
    }
}

/// The findings for one pod; empty when nothing is stuck. `events` is `None` when they could not be read, and
/// `node_ready` is `None` when the pod's node was not or could not be read.
pub fn diagnose_pod(
    pod: &Pod,
    events: Option<&[Event]>,
    node_ready: Option<bool>,
    now: DateTime<Utc>,
) -> Vec<Finding> {
    let name = pod.metadata.name.clone().unwrap_or_default();
    let ctx = Ctx {
        ns: pod.metadata.namespace.clone().unwrap_or_default(),
        events: events_for(
            events.unwrap_or_default(),
            "Pod",
            &name,
            pod.metadata.uid.as_deref(),
        ),
        name,
        pod,
    };
    let mut found = diagnose(&ctx, node_ready, now);
    if events.is_none() {
        for f in &mut found {
            f.evidence.push(ev(
                "event",
                "Events could not be read, so they were not considered.",
            ));
        }
    }
    found
}

fn diagnose(ctx: &Ctx, node_ready: Option<bool>, now: DateTime<Utc>) -> Vec<Finding> {
    let pod = ctx.pod;
    let status = pod.status.as_ref();
    let phase = status.and_then(|s| s.phase.as_deref()).unwrap_or("");
    let age = pod
        .metadata
        .creation_timestamp
        .as_ref()
        .map(|t| (now - t.0).num_seconds());
    // Before the phase: a container that exits cleanly on shutdown leaves a pod being deleted in `Succeeded`.
    if let Some(deadline) = &pod.metadata.deletion_timestamp {
        if (now - deadline.0).num_seconds() <= SHUTDOWN_SLACK_SECS {
            return vec![];
        }
        return vec![terminating(ctx, deadline.0, node_ready)];
    }
    if phase == "Succeeded" {
        return vec![];
    }
    if phase == "Failed" {
        return vec![failed(ctx)];
    }

    let restarts_forever =
        pod.spec.as_ref().and_then(|s| s.restart_policy.as_deref()) != Some("Never");
    let mut out = Vec::new();
    for s in statuses(pod) {
        let state = s.state.as_ref();
        let last = s.last_state.as_ref().and_then(|l| l.terminated.as_ref());
        if let Some(w) = state.and_then(|st| st.waiting.as_ref()) {
            let reason = w.reason.as_deref().unwrap_or("");
            let message = w.message.as_deref().unwrap_or("");
            match reason {
                "ImagePullBackOff"
                | "ErrImagePull"
                | "InvalidImageName"
                | "ErrImageNeverPull"
                | "RegistryUnavailable" => out.push(image_pull(ctx, s, reason, message)),
                "CrashLoopBackOff" => out.push(crash_loop(ctx, s)),
                "CreateContainerConfigError" | "CreateContainerError" | "RunContainerError" => {
                    out.push(config_error(ctx, s, reason, message))
                }
                "" | "ContainerCreating" | "PodInitializing" => {}
                other => out.push(ctx.unknown(
                    "pending",
                    Some(&s.name),
                    format!(
                        "Container {} is waiting with reason {other}; why is unknown.",
                        s.name
                    ),
                )),
            }
            continue;
        }
        // Without a readiness probe a container that is about to crash again counts as ready, so only one that
        // has stayed up is called recovered.
        let settled = s.ready
            && state
                .and_then(|st| st.running.as_ref())
                .and_then(|r| r.started_at.as_ref())
                .is_none_or(|t| (now - t.0).num_seconds() >= SETTLED_SECS);
        if !restarts_forever || settled || s.restart_count < CRASH_RESTARTS {
            continue;
        }
        // Between two back-offs the container is briefly terminated or running again.
        let exited = state
            .and_then(|st| st.terminated.as_ref())
            .is_some_and(|t| t.exit_code != 0);
        let recent = last.is_some_and(|t| {
            t.exit_code != 0
                && t.finished_at
                    .as_ref()
                    .is_some_and(|f| (now - f.0).num_seconds() < 600)
        });
        if exited || recent {
            out.push(crash_loop(ctx, s));
        }
    }
    if !out.is_empty() {
        return out;
    }

    match phase {
        "Pending" => pending(ctx, age).into_iter().collect(),
        "Running" => {
            let not_ready = statuses(pod)
                .any(|s| !s.ready && s.state.as_ref().is_some_and(|st| st.terminated.is_none()));
            if !not_ready || age.is_some_and(|a| a < STARTING_SECS) {
                vec![]
            } else {
                vec![not_ready_finding(ctx)]
            }
        }
        _ => vec![ctx.unknown(
            "pending",
            None,
            format!(
                "Pod {} is in phase {}; why is unknown.",
                ctx.name,
                if phase.is_empty() { "(none)" } else { phase }
            ),
        )],
    }
}

fn terminating(ctx: &Ctx, deadline: DateTime<Utc>, node_ready: Option<bool>) -> Finding {
    let meta = &ctx.pod.metadata;
    let node = ctx.pod.spec.as_ref().and_then(|s| s.node_name.as_deref());
    let overdue = ev(
        "metadata",
        format!(
            "deletionTimestamp {} has passed and the pod still exists",
            deadline.to_rfc3339()
        ),
    );
    let finalizers = meta.finalizers.clone().unwrap_or_default();
    if !finalizers.is_empty() {
        let list = finalizers.join(", ");
        return ctx.finding(
            "terminating",
            None,
            true,
            format!("The pod cannot be removed until the finalizer {list} is cleared."),
            vec![overdue, ev("metadata", format!("finalizers: {list}"))],
            "Check that the controller that owns the finalizer is running. Removing the finalizer by hand skips its cleanup.".into(),
        );
    }
    if let (Some(node), Some(false)) = (node, node_ready) {
        return ctx.finding(
            "terminating",
            None,
            true,
            format!("Node {node} is not ready, so it cannot confirm the pod has stopped."),
            vec![overdue, ev("node", format!("node {node}: Ready is not True"))],
            format!(
                "Bring the node back: kubectl describe node {}. Force-deleting the pod can leave it running on the node.",
                sh_quote(node)
            ),
        );
    }
    if let Some(e) = with_reason(&ctx.events, "FailedKillPod") {
        return ctx.finding(
            "terminating",
            None,
            true,
            "The node is failing to stop the pod's containers.".into(),
            vec![overdue, event_evidence(e)],
            format!(
                "Check the container runtime on the node. {}",
                ctx.describe()
            ),
        );
    }
    let mut evidence = vec![overdue];
    evidence.extend(raw_evidence(ctx.pod, &ctx.events));
    ctx.finding(
        "terminating",
        None,
        false,
        "The pod is past its shutdown deadline; why it has not gone is unknown.".into(),
        evidence,
        format!("Look at the full description: {}", ctx.describe()),
    )
}

fn failed(ctx: &Ctx) -> Finding {
    let s = ctx.pod.status.as_ref();
    let reason = s.and_then(|s| s.reason.as_deref()).unwrap_or("");
    let message = s.and_then(|s| s.message.as_deref()).unwrap_or("");
    if reason == "Evicted" && !message.is_empty() {
        return ctx.finding(
            "failed",
            None,
            true,
            format!("The node evicted the pod: {message}"),
            vec![ev("condition", format!("phase Failed, reason {reason}: {message}"))],
            "Free the resource the message names, or give the pod a request that reflects its use. The evicted pod object can be deleted.".into(),
        );
    }
    ctx.unknown("failed", None, "The pod has failed; why is unknown.".into())
}

/// What the scheduler's message says, in plain words, with what to do about it.
const SCHEDULER: &[(&str, &str, &str)] = &[
    (
        "Insufficient cpu",
        "not enough unreserved CPU",
        "lower the CPU request or add capacity",
    ),
    (
        "Insufficient memory",
        "not enough unreserved memory",
        "lower the memory request or add capacity",
    ),
    (
        "Insufficient ",
        "not enough of a requested resource",
        "lower that request or add a node that has the resource",
    ),
    (
        "Too many pods",
        "the node's pod limit is reached",
        "add a node or remove pods",
    ),
    (
        "untolerated taint",
        "a taint the pod does not tolerate",
        "add a toleration or remove the taint",
    ),
    (
        "node affinity/selector",
        "no match for its node selector or affinity",
        "label a node to match, or loosen the selector",
    ),
    (
        "volume node affinity conflict",
        "its volume lives on another node",
        "make that node schedulable, or move the data",
    ),
    (
        "unbound immediate PersistentVolumeClaims",
        "a volume claim that is not bound",
        "check the claim and its storage class with kubectl get pvc",
    ),
    (
        "anti-affinity",
        "its anti-affinity rule",
        "add a node or relax the rule",
    ),
    (
        "free ports",
        "its host port is already taken",
        "use another port or add a node",
    ),
    ("were unschedulable", "cordoned nodes", "uncordon a node"),
];

fn unschedulable(ctx: &Ctx, message: &str, evidence: Evidence) -> Finding {
    let mut causes = Vec::new();
    let mut fixes = Vec::new();
    for (needle, cause, fix) in SCHEDULER {
        // "Insufficient " is the catch-all: skip it when CPU or memory already explain every case.
        let generic = *needle == "Insufficient ";
        let other_resource = message
            .split("Insufficient ")
            .skip(1)
            .any(|r| !r.starts_with("cpu") && !r.starts_with("memory"));
        if message.contains(needle) && (!generic || other_resource) {
            causes.push(*cause);
            fixes.push(*fix);
        }
    }
    let claim_missing = message.contains("persistentvolumeclaim") && message.contains("not found");
    if claim_missing {
        causes.push("a volume claim that does not exist");
        fixes.push("create the claim the message names");
    }
    if causes.is_empty() {
        return ctx.finding(
            "pending",
            None,
            false,
            "The pod cannot be scheduled; the reason the scheduler gives is not one Veyron knows."
                .into(),
            vec![evidence],
            format!("Read the scheduler's message. {}", ctx.describe()),
        );
    }
    ctx.finding(
        "pending",
        None,
        true,
        format!("No node can take this pod: {}.", causes.join("; ")),
        vec![evidence],
        format!("Any one of these may be enough: {}.", fixes.join("; ")),
    )
}

fn pending(ctx: &Ctx, age: Option<i64>) -> Option<Finding> {
    let conditions = ctx.pod.status.as_ref().and_then(|s| s.conditions.as_ref());
    if let Some(c) = conditions
        .into_iter()
        .flatten()
        .find(|c| c.type_ == "PodScheduled" && c.status == "False")
    {
        let message = c.message.as_deref().unwrap_or("");
        let reason = c.reason.as_deref().unwrap_or("");
        let evidence = ev(
            "condition",
            format!("PodScheduled=False {reason}: {message}"),
        );
        return Some(match reason {
            "SchedulingGated" => ctx.finding(
                "pending",
                None,
                true,
                "A scheduling gate is holding the pod back.".into(),
                vec![evidence],
                "Whatever added the gate has to remove it.".into(),
            ),
            _ => unschedulable(ctx, message, evidence),
        });
    }
    if let Some(e) = with_reason(&ctx.events, "FailedScheduling") {
        let unscheduled = ctx.pod.spec.as_ref().is_none_or(|s| s.node_name.is_none());
        if unscheduled {
            return Some(unschedulable(
                ctx,
                e.message.as_deref().unwrap_or(""),
                event_evidence(e),
            ));
        }
    }
    for (reason, sentence, fix) in [
        (
            "FailedMount",
            "A volume cannot be mounted on the node.",
            "Check that the claim, Secret or ConfigMap the event names exists and can be attached.",
        ),
        (
            "FailedAttachVolume",
            "A volume cannot be attached to the node.",
            "Check whether the volume is still attached to another node.",
        ),
        (
            "FailedCreatePodSandBox",
            "The node cannot set up the pod's sandbox (usually its network).",
            "Check the network plugin on the node the pod is on.",
        ),
    ] {
        if let Some(e) = with_reason(&ctx.events, reason) {
            return Some(ctx.finding(
                "pending",
                None,
                true,
                sentence.into(),
                vec![event_evidence(e)],
                fix.into(),
            ));
        }
    }
    if age.is_some_and(|a| a < STARTING_SECS) {
        return None;
    }
    if let Some(s) = statuses(ctx.pod).find(|s| {
        s.state.as_ref().is_some_and(|st| st.running.is_some())
            && ctx
                .pod
                .status
                .as_ref()
                .and_then(|st| st.init_container_statuses.as_ref())
                .is_some_and(|init| init.iter().any(|i| i.name == s.name))
    }) {
        return Some(ctx.finding(
            "pending",
            Some(&s.name),
            true,
            format!("Init container {} is still running.", s.name),
            vec![ev("container", format!("{}: running", s.name))],
            format!(
                "Read its log: kubectl logs {} -n {} -c {}",
                sh_quote(&ctx.name),
                sh_quote(&ctx.ns),
                sh_quote(&s.name)
            ),
        ));
    }
    Some(ctx.unknown(
        "pending",
        None,
        "The pod is Pending; why is unknown.".into(),
    ))
}

fn image_pull(ctx: &Ctx, s: &ContainerStatus, reason: &str, message: &str) -> Finding {
    // Events quote the image as the pod spec writes it; the status may hold the expanded form.
    let written = ctx.pod.spec.as_ref().and_then(|sp| {
        sp.containers
            .iter()
            .chain(sp.init_containers.iter().flatten())
            .find(|c| c.name == s.name)?
            .image
            .as_deref()
    });
    let image = written.unwrap_or(&s.image);
    let pull_events: Vec<&&Event> = ctx
        .events
        .iter()
        .filter(|e| {
            e.reason.as_deref() == Some("Failed")
                && e.message
                    .as_deref()
                    .is_some_and(|m| m.contains("pull") && m.contains(image))
        })
        .take(2)
        .collect();
    let mut evidence = vec![ev(
        "container",
        format!("{}: waiting, {reason} {message}", s.name),
    )];
    evidence.extend(pull_events.iter().map(|e| event_evidence(e)));
    let said = pull_events
        .iter()
        .filter_map(|e| e.message.as_deref())
        .chain([message])
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| said.contains(n));
    let cause: Option<(String, &str)> = if reason == "InvalidImageName" {
        Some((
            format!("The image name {image} is not valid."),
            "Correct the image reference.",
        ))
    } else if reason == "ErrImageNeverPull" {
        Some((
            format!("Image {image} is not on the node and the pull policy is Never."),
            "Load the image onto the node, or change imagePullPolicy.",
        ))
    } else if has(&["toomanyrequests", "429 too many"]) {
        Some((
            format!("The registry is rate-limiting pulls of {image}."),
            "Wait, or sign in to the registry with a pull secret.",
        ))
    } else if has(&[
        "no such host",
        "i/o timeout",
        "connection refused",
        "tls handshake",
        "x509:",
    ]) {
        Some((
            format!("The node cannot reach the registry for {image}."),
            "Check DNS, the network, proxy and registry certificate from the node.",
        ))
    } else if has(&["may require authorization", "repository does not exist"]) {
        Some((
            format!("The registry will not serve {image}: it does not exist, or it needs a login."),
            "Check the name; for a private image add an imagePullSecret.",
        ))
    } else if has(&[
        "unauthorized",
        "authentication required",
        "403 forbidden",
        "no basic auth",
    ]) {
        Some((
            format!(
                "The registry refused access to {image}: it may not exist, or the login is missing or wrong."
            ),
            "Check the name and tag; for a private image add or correct the imagePullSecret.",
        ))
    } else if has(&["no match for platform"]) {
        Some((
            format!("Image {image} has no build for this node's architecture."),
            "Use a multi-architecture image, or schedule onto a matching node.",
        ))
    } else if has(&["manifest unknown", ": not found"]) {
        Some((
            format!("Image {image} was not found in the registry."),
            "Check the image name and tag.",
        ))
    } else {
        None
    };
    match cause {
        Some((sentence, fix)) => ctx.finding(
            "image_pull",
            Some(&s.name),
            true,
            sentence,
            evidence,
            fix.into(),
        ),
        None => ctx.finding(
            "image_pull",
            Some(&s.name),
            false,
            format!("Image {image} cannot be pulled; why is unknown."),
            evidence,
            format!("Look at the pull events: {}", ctx.describe()),
        ),
    }
}

fn crash_loop(ctx: &Ctx, s: &ContainerStatus) -> Finding {
    let name = &s.name;
    let ended = s
        .state
        .as_ref()
        .and_then(|st| st.terminated.as_ref())
        .or_else(|| s.last_state.as_ref().and_then(|l| l.terminated.as_ref()));
    let mut evidence = Vec::new();
    if let Some(text) = state_text(s) {
        evidence.push(ev("container", format!("{name}: {text}")));
    }
    if let Some(t) = ended {
        evidence.push(ev(
            "container",
            format!(
                "{name}: last run ended, {} exit code {}",
                t.reason.as_deref().unwrap_or("no reason"),
                t.exit_code
            ),
        ));
    }
    let logs = format!(
        "kubectl logs {} -n {} -c {} --previous",
        sh_quote(&ctx.name),
        sh_quote(&ctx.ns),
        sh_quote(name)
    );
    let found = |sentence: String, evidence: Vec<Evidence>, fix: String| {
        ctx.finding("crash_loop", Some(name), true, sentence, evidence, fix)
    };
    if let Some(t) = ended {
        let reason = t.reason.as_deref().unwrap_or("");
        if reason == "OOMKilled" {
            let limit = ctx
                .pod
                .spec
                .as_ref()
                .into_iter()
                .flat_map(|sp| {
                    sp.containers
                        .iter()
                        .chain(sp.init_containers.iter().flatten())
                })
                .find(|c| &c.name == name)
                .and_then(|c| c.resources.as_ref()?.limits.as_ref()?.get("memory"))
                .map(|q| format!(" (limit {})", q.0))
                .unwrap_or_default();
            return found(
                format!("Container {name} keeps being killed for running out of memory{limit}."),
                evidence,
                "Raise the memory limit, or make the program use less.".into(),
            );
        }
        if reason == "StartError" || reason == "ContainerCannotRun" {
            if let Some(m) = &t.message {
                evidence.push(ev("container", m.clone()));
            }
            return found(
                format!("Container {name} cannot be started: the runtime cannot run its command."),
                evidence,
                "Check the command and args against what the image contains.".into(),
            );
        }
    }
    // A probe is only named when the kubelet says it restarted the container for it.
    let killed_by = ctx.events.iter().find(|e| {
        e.reason.as_deref() == Some("Killing")
            && e.message.as_deref().is_some_and(|m| {
                (m.contains("failed liveness probe") || m.contains("failed startup probe"))
                    && m.contains(&format!("Container {name} "))
            })
    });
    if let Some(e) = killed_by {
        evidence.push(event_evidence(e));
        if let Some(u) = with_reason(&ctx.events, "Unhealthy") {
            evidence.push(event_evidence(u));
        }
        return found(
            format!("Container {name} keeps being restarted because a health probe fails."),
            evidence,
            "Check the probe's port and path, and give a slow start more time (startupProbe or initialDelaySeconds).".into(),
        );
    }
    if ended.is_some_and(|t| t.exit_code == 0) {
        return found(
            format!("Container {name} finishes successfully and is started again each time."),
            evidence,
            "Give it a long-running command, or run it as a Job.".into(),
        );
    }
    let exit = ended
        .map(|t| format!(" (exit code {})", t.exit_code))
        .unwrap_or_default();
    ctx.finding(
        "crash_loop",
        Some(name),
        false,
        format!("Container {name} keeps crashing{exit}; why it exits is unknown from what Kubernetes reports."),
        {
            evidence.extend(
                ctx.events
                    .iter()
                    .filter(|e| e.type_.as_deref() == Some("Warning"))
                    .take(3)
                    .map(|e| event_evidence(e)),
            );
            evidence
        },
        format!("Read the log of the crashed run: {logs}"),
    )
}

fn config_error(ctx: &Ctx, s: &ContainerStatus, reason: &str, message: &str) -> Finding {
    let name = &s.name;
    let evidence = vec![ev(
        "container",
        format!("{name}: waiting, {reason}: {message}"),
    )];
    let missing = message.contains("not found") || message.contains("couldn't find key");
    let lower = message.to_lowercase();
    let cause = if missing && lower.contains("secret") {
        Some((
            "a Secret or key it needs is missing",
            "Create the Secret or key named in the message.",
        ))
    } else if missing && lower.contains("configmap") {
        Some((
            "a ConfigMap or key it needs is missing",
            "Create the ConfigMap or key named in the message.",
        ))
    } else if message.contains("runAsNonRoot") {
        Some((
            "it must run as non-root but the image runs as root or by user name",
            "Set securityContext.runAsUser to a non-zero id the image works with.",
        ))
    } else {
        None
    };
    match cause {
        Some((why, fix)) => ctx.finding(
            "config",
            Some(name),
            true,
            format!("Container {name} cannot be created: {why}."),
            evidence,
            fix.into(),
        ),
        None => ctx.finding(
            "config",
            Some(name),
            false,
            format!("Container {name} cannot be created ({reason}); why is unknown."),
            evidence,
            format!("Look at the full description: {}", ctx.describe()),
        ),
    }
}

fn not_ready_finding(ctx: &Ctx) -> Finding {
    let probe = ctx.events.iter().find(|e| {
        e.reason.as_deref() == Some("Unhealthy")
            && e.message
                .as_deref()
                .is_some_and(|m| m.starts_with("Readiness probe") || m.starts_with("Startup probe"))
    });
    match probe {
        Some(e) => ctx.finding(
            "not_ready",
            None,
            true,
            "The pod is running but its readiness or startup probe is failing, so it gets no traffic."
                .into(),
            vec![event_evidence(e)],
            "Check the probe's port and path against what the program serves.".into(),
        ),
        None => ctx.unknown(
            "not_ready",
            None,
            "The pod is running but not ready; why is unknown.".into(),
        ),
    }
}
