// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use super::*;
use serde_json::{Value, json};

fn now() -> DateTime<Utc> {
    "2026-12-25T12:00:00Z".parse().unwrap()
}

fn pod(status: Value) -> Pod {
    serde_json::from_value(json!({
        "metadata": {"name": "web-1", "namespace": "shop", "uid": "u1",
            "creationTimestamp": "2026-12-25T11:00:00Z"},
        "spec": {"nodeName": "n1", "containers": [
            {"name": "app", "image": "ghcr.io/x/y:1", "resources": {"limits": {"memory": "64Mi"}}}]},
        "status": status,
    }))
    .unwrap()
}

fn event(reason: &str, message: &str) -> Event {
    serde_json::from_value(json!({
        "metadata": {"name": "e", "namespace": "shop"},
        "involvedObject": {"kind": "Pod", "name": "web-1", "uid": "u1"},
        "reason": reason, "message": message, "type": "Warning",
    }))
    .unwrap()
}

fn container(state: Value, last: Value, restarts: i32) -> Value {
    json!({"phase": "Running", "containerStatuses": [{
        "name": "app", "image": "ghcr.io/x/y:1", "imageID": "", "ready": false,
        "restartCount": restarts, "state": state, "lastState": last}]})
}

fn one(p: &Pod, events: &[Event]) -> Finding {
    let mut f = diagnose_pod(p, Some(events), Some(true), now());
    assert_eq!(f.len(), 1, "{f:?}");
    f.remove(0)
}

#[test]
fn an_unschedulable_pod_names_every_reason_the_scheduler_gave() {
    let p = pod(json!({"phase": "Pending", "conditions": [{
        "type": "PodScheduled", "status": "False", "reason": "Unschedulable",
        "message": "0/3 nodes are available: 1 node(s) had untolerated taint {a: b}, 2 Insufficient memory."}]}));
    let f = one(&p, &[]);
    assert!(f.cause_known);
    assert!(
        f.sentence.contains("memory") && f.sentence.contains("taint"),
        "{}",
        f.sentence
    );
    assert!(!f.sentence.contains("requested resource"), "{}", f.sentence);
    assert_eq!(f.evidence[0].source, "condition");
}

#[test]
fn an_unrecognised_scheduler_message_is_unknown_and_quoted() {
    let p = pod(json!({"phase": "Pending", "conditions": [{
        "type": "PodScheduled", "status": "False", "reason": "Unschedulable",
        "message": "0/1 nodes are available: 1 something new."}]}));
    let f = one(&p, &[]);
    assert!(!f.cause_known);
    assert!(f.evidence[0].text.contains("something new"));
}

#[test]
fn image_pull_causes_come_from_the_pull_event() {
    let p = pod(container(
        json!({"waiting": {"reason": "ImagePullBackOff", "message": "Back-off pulling image"}}),
        json!({}),
        0,
    ));
    let f = one(
        &p,
        &[event(
            "Failed",
            "Failed to pull image \"ghcr.io/x/y:1\": ghcr.io/x/y:1: not found",
        )],
    );
    assert!(f.cause_known);
    assert!(f.sentence.contains("not found"), "{}", f.sentence);
    let f = one(&p, &[]);
    assert!(!f.cause_known);
    assert!(f.sentence.contains("unknown"));
}

#[test]
fn a_crash_loop_is_explained_only_when_the_state_says_why() {
    let waiting = json!({"waiting": {"reason": "CrashLoopBackOff"}});
    let oom = pod(container(
        waiting.clone(),
        json!({"terminated": {"reason": "OOMKilled", "exitCode": 137}}),
        5,
    ));
    let f = one(&oom, &[]);
    assert!(
        f.cause_known && f.sentence.contains("memory (limit 64Mi)"),
        "{}",
        f.sentence
    );

    let plain = pod(container(
        waiting,
        json!({"terminated": {"reason": "Error", "exitCode": 1, "message": "token=abc"}}),
        5,
    ));
    let f = one(&plain, &[]);
    assert!(!f.cause_known);
    assert!(f.fix.contains("--previous"));
    // The termination message can be log output, which this route does not hand out.
    assert!(!format!("{f:?}").contains("token=abc"));
    let probe = one(
        &plain,
        &[event(
            "Killing",
            "Container app failed liveness probe, will be restarted",
        )],
    );
    assert!(probe.cause_known && probe.sentence.contains("probe"));
}

#[test]
fn terminating_is_only_stuck_after_the_deadline() {
    let mut p = pod(json!({"phase": "Running"}));
    p.metadata.deletion_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
        now() + chrono::Duration::seconds(10),
    ));
    assert!(diagnose_pod(&p, Some(&[]), Some(true), now()).is_empty());
    p.metadata.deletion_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
        now() - chrono::Duration::minutes(10),
    ));
    let f = one(&p, &[]);
    assert!(!f.cause_known && f.sentence.contains("unknown"));
    let f = diagnose_pod(&p, Some(&[]), Some(false), now()).remove(0);
    assert!(f.cause_known && f.sentence.contains("not ready"));
    p.metadata.finalizers = Some(vec!["example.com/hold".into()]);
    assert!(one(&p, &[]).sentence.contains("example.com/hold"));
}

#[test]
fn a_pod_that_exited_cleanly_but_is_not_gone_is_still_stuck() {
    let mut p = pod(json!({"phase": "Succeeded"}));
    p.metadata.deletion_timestamp = Some(k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(
        now() - chrono::Duration::minutes(10),
    ));
    p.metadata.finalizers = Some(vec!["example.com/hold".into()]);
    assert!(one(&p, &[]).sentence.contains("example.com/hold"));
}

#[test]
fn a_crash_looping_container_that_is_briefly_ready_is_not_called_healthy() {
    let ago = |secs: i64| (now() - chrono::Duration::seconds(secs)).to_rfc3339();
    let running = |since: i64| {
        let mut c = container(
            json!({"running": {"startedAt": ago(since)}}),
            json!({"terminated": {"exitCode": 3, "finishedAt": ago(since + 1)}}),
            3,
        );
        c["containerStatuses"][0]["ready"] = json!(true);
        pod(c)
    };
    assert_eq!(one(&running(5), &[]).problem, "crash_loop");
    assert!(diagnose_pod(&running(300), Some(&[]), Some(true), now()).is_empty());
}

#[test]
fn events_that_cannot_be_read_are_never_nothing_wrong() {
    let p = pod(json!({"phase": "Pending"}));
    let f = diagnose_pod(&p, None, Some(true), now());
    assert!(!f[0].cause_known);
    assert!(
        f[0].evidence
            .iter()
            .any(|e| e.text.contains("could not be read"))
    );
    assert_eq!(verdict_of(&[], &["events: forbidden".into()]).0, "unknown");
    assert_eq!(verdict_of(&[], &[]).0, "not_stuck");
}

#[test]
fn an_event_of_an_earlier_pod_with_the_same_name_is_ignored() {
    let mut old = event("FailedScheduling", "0/1 nodes: 1 Insufficient cpu");
    old.involved_object.uid = Some("u0".into());
    let p = pod(json!({"phase": "Pending"}));
    assert!(!one(&p, &[old]).cause_known);
}

fn workload(desired: i32, ready: i32, conditions: Vec<(&str, &str, &str, &str)>) -> Workload {
    Workload {
        uid: None,
        desired,
        ready,
        conditions: conditions
            .into_iter()
            .map(|(a, b, c, d)| (a.into(), b.into(), c.into(), d.into()))
            .collect(),
        selector: LabelSelector::default(),
    }
}

fn report(w: &Workload, pods: &[Pod], events: Option<&[Event]>, errors: Vec<String>) -> Report {
    workload_report(
        "shop",
        Kind::Deployment,
        "web",
        w,
        pods,
        events,
        &|_| Some(true),
        errors,
        now(),
    )
}

#[test]
fn a_workload_refused_by_quota_says_so() {
    let w = workload(
        2,
        0,
        vec![(
            "ReplicaFailure",
            "True",
            "FailedCreate",
            "pods \"web\" is forbidden: exceeded quota: q",
        )],
    );
    let r = report(&w, &[], Some(&[]), vec![]);
    assert_eq!(r.verdict, "stuck");
    assert!(r.summary.contains("quota"), "{}", r.summary);
}

#[test]
fn a_workload_short_of_pods_with_no_clue_is_unknown_not_fine() {
    let r = report(&workload(2, 0, vec![]), &[], Some(&[]), vec![]);
    assert_eq!(r.verdict, "stuck");
    assert!(!r.findings[0].cause_known);
    let r = report(&workload(0, 0, vec![]), &[], Some(&[]), vec![]);
    assert_eq!(r.verdict, "not_stuck");
    let r = report(
        &workload(1, 1, vec![]),
        &[],
        None,
        vec!["events: forbidden".into()],
    );
    assert_eq!(r.verdict, "unknown");
}

#[test]
fn pods_with_the_same_problem_share_one_finding() {
    let status = container(
        json!({"waiting": {"reason": "CrashLoopBackOff"}}),
        json!({"terminated": {"reason": "OOMKilled", "exitCode": 137}}),
        4,
    );
    let a = pod(status.clone());
    let mut b = pod(status);
    b.metadata.name = Some("web-2".into());
    let r = report(&workload(2, 0, vec![]), &[a, b], Some(&[]), vec![]);
    assert_eq!(r.findings.len(), 1);
    assert_eq!(r.findings[0].pods, ["web-1", "web-2"]);
}

#[test]
fn names_that_could_leave_the_api_path_are_refused() {
    assert!(valid_name("web-1.example"));
    for bad in ["", "..", "a/b", "A", "a?b", "-a"] {
        assert!(!valid_name(bad), "{bad}");
    }
}

#[test]
fn selectors_with_expressions_are_written_as_the_api_expects() {
    let s: LabelSelector = serde_json::from_value(json!({
        "matchLabels": {"app": "web"},
        "matchExpressions": [{"key": "tier", "operator": "In", "values": ["a", "b"]},
            {"key": "old", "operator": "DoesNotExist"}]}))
    .unwrap();
    assert_eq!(selector_string(&s).unwrap(), "app=web,tier in (a,b),!old");
    assert_eq!(selector_string(&LabelSelector::default()), None);
}
