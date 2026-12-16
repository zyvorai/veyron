// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Node fencing against a fake cluster: fixtures with several nodes, since the demo cluster has one.

use std::sync::Mutex;

use chrono::{Duration, TimeZone};

use super::*;
use crate::api::handlers::failover_headroom::LocalVolume;

const G: u64 = 1024 * 1024 * 1024;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap()
}

fn node(name: &str, ready: bool) -> (NodeIn, NodeFacts) {
    (
        NodeIn {
            name: name.into(),
            ready,
            schedulable: true,
            cpu_milli: 16_000,
            mem_bytes: 64 * G,
            ..Default::default()
        },
        NodeFacts {
            name: name.into(),
            uid: format!("uid-{name}"),
            ready_status: if ready { "True" } else { "Unknown" }.into(),
            ready_since: (!ready).then(|| t0() - Duration::minutes(7)),
            ..Default::default()
        },
    )
}

fn machine(name: &str, on: &str, priority: Option<&str>) -> (VmIn, MachineFacts) {
    (
        VmIn {
            namespace: "prod".into(),
            name: name.into(),
            running: true,
            node: on.into(),
            cpu_milli: 2_000,
            mem_bytes: 4 * G,
            ..Default::default()
        },
        MachineFacts {
            namespace: "prod".into(),
            name: name.into(),
            uid: format!("uid-{name}"),
            phase: "Running".into(),
            node: on.into(),
            priority_raw: priority.map(String::from),
            unreachable: true,
            ..Default::default()
        },
    )
}

fn snapshot(nodes: &[(&str, bool)], machines: Vec<(VmIn, MachineFacts)>) -> Snapshot {
    let mut s = Snapshot::default();
    for (n, r) in nodes {
        let (a, b) = node(n, *r);
        s.nodes.push(a);
        s.node_facts.push(b);
    }
    for (v, f) in machines {
        s.vms.push(v);
        s.facts.push(f);
    }
    s
}

/// n1 is dead; n2 and n3 are fine.
fn three(machines: Vec<(VmIn, MachineFacts)>) -> Snapshot {
    snapshot(&[("n1", false), ("n2", true), ("n3", true)], machines)
}

fn names(p: &Plan) -> Vec<&str> {
    p.items.iter().map(|i| i.name.as_str()).collect()
}

// ── Fake environment ───────────────────────────────────────────────

#[derive(Default)]
struct State {
    snap: Snapshot,
    records: HashMap<String, Record>,
    version: u64,
    releases: Vec<String>,
    events: Vec<FenceEvent>,
    fail_release: Option<String>,
}

struct Fake(Mutex<State>);

impl Fake {
    fn new(snap: Snapshot) -> Self {
        Fake(Mutex::new(State {
            snap,
            ..Default::default()
        }))
    }

    /// kairon-controller places a released machine on `on`.
    fn place(&self, name: &str, on: &str) {
        let mut s = self.0.lock().unwrap();
        let f = s.snap.facts.iter_mut().find(|f| f.name == name).unwrap();
        f.node = on.into();
        f.phase = "Running".into();
        f.unreachable = false;
    }

    fn released(&self) -> Vec<String> {
        self.0.lock().unwrap().releases.clone()
    }

    fn actions(&self) -> Vec<&'static str> {
        self.0
            .lock()
            .unwrap()
            .events
            .iter()
            .map(|e| e.action)
            .collect()
    }

    fn set_ready(&self, node: &str, ready: bool) {
        let mut s = self.0.lock().unwrap();
        s.snap
            .nodes
            .iter_mut()
            .find(|n| n.name == node)
            .unwrap()
            .ready = ready;
    }

    fn node(&self, node: &str) -> (bool, Option<String>) {
        let s = self.0.lock().unwrap();
        (
            s.snap
                .nodes
                .iter()
                .find(|n| n.name == node)
                .unwrap()
                .schedulable,
            s.snap
                .node_facts
                .iter()
                .find(|n| n.name == node)
                .unwrap()
                .fenced_at
                .clone(),
        )
    }
}

impl Env for Fake {
    async fn snapshot(&self) -> Result<Snapshot, String> {
        Ok(self.0.lock().unwrap().snap.clone())
    }

    async fn cordon(&self, node: &str, cordon: bool) -> Result<(), String> {
        let mut s = self.0.lock().unwrap();
        s.snap
            .nodes
            .iter_mut()
            .find(|n| n.name == node)
            .unwrap()
            .schedulable = !cordon;
        Ok(())
    }

    async fn set_mark(&self, node: &str, mark: Option<(&str, &str)>) -> Result<(), String> {
        let mut s = self.0.lock().unwrap();
        let f = s
            .snap
            .node_facts
            .iter_mut()
            .find(|n| n.name == node)
            .unwrap();
        f.fenced_at = mark.map(|m| m.0.to_string());
        f.fenced_by = mark.map(|m| m.1.to_string());
        Ok(())
    }

    async fn release(
        &self,
        namespace: &str,
        name: &str,
        _uid: &str,
        node: &str,
        _message: &str,
    ) -> Result<(), ReleaseError> {
        let mut s = self.0.lock().unwrap();
        if let Some(e) = s.fail_release.clone() {
            return Err(ReleaseError::Failed(e));
        }
        let f = s
            .snap
            .facts
            .iter_mut()
            .find(|f| f.namespace == namespace && f.name == name)
            .ok_or(ReleaseError::Gone("gone".into()))?;
        assert_eq!(f.node, node);
        f.node = String::new();
        f.phase = String::new();
        s.releases.push(name.to_string());
        Ok(())
    }

    async fn get(&self, node: &str) -> Result<Option<Record>, StoreError> {
        Ok(self.0.lock().unwrap().records.get(node).cloned())
    }

    async fn list(&self) -> Result<Vec<Record>, StoreError> {
        Ok(self.0.lock().unwrap().records.values().cloned().collect())
    }

    async fn put(&self, rec: &Record) -> Result<(), StoreError> {
        let mut s = self.0.lock().unwrap();
        let cur = s.records.get(&rec.node).and_then(|r| r.version.clone());
        if cur != rec.version {
            return Err(StoreError::Conflict("changed".into()));
        }
        s.version += 1;
        let mut r = rec.clone();
        r.version = Some(s.version.to_string());
        s.records.insert(r.node.clone(), r);
        Ok(())
    }

    async fn emit(&self, ev: FenceEvent) {
        self.0.lock().unwrap().events.push(ev);
    }
}

fn request(plan: &Plan) -> FenceRequest {
    FenceRequest {
        plan_hash: Some(plan.plan_hash.clone()),
        confirm: Some("FENCE n1".into()),
        node_is_powered_off: true,
        exclude_protected: plan.exclude_protected,
        reason: Some("ticket OPS-1".into()),
    }
}

async fn plan_of(env: &Fake) -> Plan {
    plan(env, "n1", &PlanOptions::default(), t0())
        .await
        .unwrap()
}

// ── Priority and ordering ──────────────────────────────────────────

#[test]
fn priority_defaults_to_100_and_bad_values_fall_back_with_a_note() {
    assert_eq!(parse_priority(None), (100, None));
    assert_eq!(parse_priority(Some("  ")), (100, None));
    assert_eq!(parse_priority(Some("5")), (5, None));
    assert_eq!(parse_priority(Some(" -3 ")), (-3, None));
    let (p, note) = parse_priority(Some("high"));
    assert_eq!(p, 100);
    assert!(note.unwrap().contains("restart-priority"));
    assert_eq!(parse_priority(Some("99999999999")).0, 100);
}

#[test]
fn plan_orders_by_priority_lowest_first_then_name() {
    let s = three(vec![
        machine("web", "n1", None),
        machine("db", "n1", Some("10")),
        machine("cache", "n1", Some("10")),
        machine("batch", "n1", Some("500")),
        machine("dns", "n1", Some("-1")),
        machine("elsewhere", "n2", Some("1")),
    ]);
    let p = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    assert_eq!(names(&p), ["dns", "cache", "db", "web", "batch"]);
    let groups: Vec<usize> = p.items.iter().map(|i| i.group).collect();
    assert_eq!(
        groups,
        [0, 1, 1, 2, 3],
        "same priority is released together"
    );
    assert_eq!(p.items[0].order, 1);
    assert_eq!(p.not_ready_seconds, Some(420));
    assert_eq!(p.other_nodes, 2);
    assert_eq!(p.verified, "mock-only");
}

#[test]
fn protected_machines_go_last_or_are_excluded() {
    let mut prot = machine("vault", "n1", Some("1"));
    prot.1.protected = true;
    let s = three(vec![prot, machine("web", "n1", Some("50"))]);
    let p = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    assert_eq!(
        names(&p),
        ["web", "vault"],
        "protected last despite priority 1"
    );
    let p2 = build_plan(
        &s,
        "n1",
        &PlanOptions {
            exclude_protected: true,
        },
        t0(),
    )
    .unwrap();
    assert_eq!(names(&p2), ["web"]);
    assert_eq!(p2.skipped[0].reason_code, "protected");
    assert_ne!(p.plan_hash, p2.plan_hash);
}

#[test]
fn local_storage_machines_are_not_restartable_and_not_planned() {
    let mut local = machine("pg", "n1", None);
    local.0.local_volumes = vec![LocalVolume {
        claim: "pg-data".into(),
        nodes: vec!["n1".into()],
    }];
    let s = three(vec![local, machine("web", "n1", None)]);
    let p = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    assert_eq!(names(&p), ["web"]);
    assert_eq!(p.skipped.len(), 1);
    assert_eq!(p.skipped[0].name, "pg");
    assert_eq!(p.skipped[0].reason_code, "local_storage");
    let o = overview(&s, &[], t0());
    let row = o.nodes.iter().find(|n| n.node == "n1").unwrap();
    let pg = row.machines.iter().find(|m| m.name == "pg").unwrap();
    assert!(pg.local_storage);
    assert_eq!(pg.verdict, "blocked");
    assert_eq!((row.restartable, row.blocked), (1, 1));
}

#[test]
fn stopped_and_pinned_machines_are_listed_but_not_restarted() {
    let mut stopped = machine("old", "n1", None);
    stopped.0.running = false;
    stopped.1.phase = "Stopped".into();
    let mut pinned = machine("pin", "n1", None);
    pinned.0.pinned = true;
    let s = three(vec![stopped, pinned, machine("web", "n1", None)]);
    let p = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    assert_eq!(names(&p), ["web"]);
    let codes: Vec<(&str, &str)> = p
        .skipped
        .iter()
        .map(|s| (s.name.as_str(), s.reason_code.as_str()))
        .collect();
    assert_eq!(codes, [("old", "not_running"), ("pin", "pinned")]);
}

#[test]
fn an_unreadable_priority_is_a_note_not_a_failure() {
    let s = three(vec![machine("web", "n1", Some("soon"))]);
    let p = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    assert_eq!(p.items[0].priority, 100);
    assert!(
        p.items[0]
            .notes
            .iter()
            .any(|n| n.contains("not an integer"))
    );
}

#[test]
fn the_hash_ignores_elapsed_time_but_not_the_machines() {
    let s = three(vec![machine("web", "n1", None)]);
    let a = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    let b = build_plan(
        &s,
        "n1",
        &PlanOptions::default(),
        t0() + Duration::minutes(5),
    )
    .unwrap();
    assert_eq!(a.plan_hash, b.plan_hash);
    let s2 = three(vec![machine("web", "n1", None), machine("db", "n1", None)]);
    let c = build_plan(&s2, "n1", &PlanOptions::default(), t0()).unwrap();
    assert_ne!(a.plan_hash, c.plan_hash);
}

// ── Refusals ───────────────────────────────────────────────────────

#[test]
fn fencing_the_only_node_is_refused() {
    let s = snapshot(&[("only", true)], vec![machine("web", "only", None)]);
    let e = build_plan(&s, "only", &PlanOptions::default(), t0()).unwrap_err();
    assert!(matches!(e, FenceError::NoOtherNode(_)));
    assert!(e.to_string().contains("no other node to restart onto"));
    // Still refused when that one node is NotReady.
    let s = snapshot(&[("only", false)], vec![machine("web", "only", None)]);
    assert!(matches!(
        build_plan(&s, "only", &PlanOptions::default(), t0()),
        Err(FenceError::NoOtherNode(_))
    ));
    let o = overview(&s, &[], t0());
    assert!(!o.nodes[0].can_plan);
    assert!(
        o.nodes[0]
            .refusal
            .as_deref()
            .unwrap()
            .contains("no other node to restart onto")
    );
}

#[test]
fn other_nodes_that_are_not_ready_or_cordoned_do_not_count() {
    let mut s = snapshot(
        &[("n1", false), ("n2", false), ("n3", true)],
        vec![machine("web", "n1", None)],
    );
    assert!(build_plan(&s, "n1", &PlanOptions::default(), t0()).is_ok());
    s.nodes[2].schedulable = false;
    assert!(matches!(
        build_plan(&s, "n1", &PlanOptions::default(), t0()),
        Err(FenceError::NoOtherNode(_))
    ));
}

#[test]
fn a_ready_node_is_never_fenced() {
    let s = snapshot(
        &[("n1", true), ("n2", true)],
        vec![machine("web", "n1", None)],
    );
    assert!(matches!(
        build_plan(&s, "n1", &PlanOptions::default(), t0()),
        Err(FenceError::NodeReady(_))
    ));
    assert!(matches!(
        build_plan(&s, "nope", &PlanOptions::default(), t0()),
        Err(FenceError::NoSuchNode(_))
    ));
}

#[tokio::test]
async fn fence_needs_attestation_typed_confirmation_and_hash() {
    let env = Fake::new(three(vec![machine("web", "n1", None)]));
    let p = plan_of(&env).await;
    let go = |req: FenceRequest| {
        let env = &env;
        async move { start(env, "n1", &req, "alice", t0()).await.unwrap_err() }
    };
    let mut r = request(&p);
    r.node_is_powered_off = false;
    assert!(matches!(
        go(r).await,
        FenceError::Invalid("ATTESTATION_REQUIRED", _)
    ));
    let mut r = request(&p);
    r.confirm = Some("fence n1".into());
    assert!(matches!(
        go(r).await,
        FenceError::Invalid("CONFIRMATION_MISMATCH", _)
    ));
    let mut r = request(&p);
    r.confirm = None;
    assert!(matches!(
        go(r).await,
        FenceError::Invalid("CONFIRMATION_MISMATCH", _)
    ));
    let mut r = request(&p);
    r.plan_hash = None;
    assert!(matches!(
        go(r).await,
        FenceError::Invalid("PLAN_HASH_REQUIRED", _)
    ));
    let mut r = request(&p);
    r.plan_hash = Some("deadbeef".into());
    let FenceError::Stale(new) = go(r).await else {
        panic!("not stale");
    };
    assert_eq!(
        new.plan_hash, p.plan_hash,
        "the stale answer carries the current plan"
    );
    // Nothing happened.
    assert!(env.released().is_empty());
    assert_eq!(env.node("n1"), (true, None));
    assert!(env.actions().is_empty());
}

#[tokio::test]
async fn a_plan_that_changed_since_the_dry_run_is_stale() {
    let env = Fake::new(three(vec![machine("web", "n1", None)]));
    let p = plan_of(&env).await;
    {
        let (v, f) = machine("late", "n1", None);
        let mut s = env.0.lock().unwrap();
        s.snap.vms.push(v);
        s.snap.facts.push(f);
    }
    let e = start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap_err();
    assert!(matches!(e, FenceError::Stale(_)));
    assert_eq!(failure(&e).0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_only_node_cannot_be_fenced_even_with_everything_typed() {
    let env = Fake::new(snapshot(&[("n1", false)], vec![machine("web", "n1", None)]));
    let req = FenceRequest {
        plan_hash: Some("x".into()),
        confirm: Some("FENCE n1".into()),
        node_is_powered_off: true,
        ..Default::default()
    };
    let e = start(&env, "n1", &req, "alice", t0()).await.unwrap_err();
    assert!(matches!(e, FenceError::NoOtherNode(_)));
    assert_eq!(failure(&e).1, "NO_OTHER_NODE");
    assert_eq!(env.node("n1"), (true, None), "not cordoned, not marked");
    assert!(env.released().is_empty());
}

// ── The fence itself ───────────────────────────────────────────────

#[tokio::test]
async fn fence_cordons_marks_and_releases_group_by_group_in_priority_order() {
    let env = Fake::new(three(vec![
        machine("web", "n1", None),
        machine("db", "n1", Some("10")),
        machine("cache", "n1", Some("10")),
        machine("batch", "n1", Some("500")),
    ]));
    let p = plan_of(&env).await;
    let rec = start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();

    // Cordoned and marked first; only the lowest-priority group is released.
    assert!(!env.node("n1").0);
    assert!(env.node("n1").1.is_some());
    assert!(rec.we_cordoned && rec.marked);
    let mut first = env.released();
    first.sort();
    assert_eq!(first, ["cache", "db"]);
    assert_eq!(rec.status, FenceStatus::Fencing);
    assert_eq!(rec.attestation.by, "alice");
    assert_eq!(rec.reason, "ticket OPS-1");

    // Nothing more while they are not running elsewhere.
    advance(&env, "n1", t0() + Duration::seconds(10))
        .await
        .unwrap();
    assert_eq!(env.released().len(), 2);

    // Placed: the next group goes.
    env.place("db", "n2");
    env.place("cache", "n3");
    advance(&env, "n1", t0() + Duration::seconds(20))
        .await
        .unwrap();
    assert_eq!(env.released().last().map(String::as_str), Some("web"));
    assert_eq!(env.released().len(), 3);

    env.place("web", "n2");
    advance(&env, "n1", t0() + Duration::seconds(30))
        .await
        .unwrap();
    assert_eq!(env.released().last().map(String::as_str), Some("batch"));
    env.place("batch", "n3");
    advance(&env, "n1", t0() + Duration::seconds(40))
        .await
        .unwrap();

    let rec = env.get("n1").await.unwrap().unwrap();
    assert_eq!(rec.status, FenceStatus::Fenced);
    assert_eq!(rec.count(StepState::Placed), 4);
    assert!(rec.finished_at.is_some());
    assert_eq!(
        rec.steps
            .iter()
            .find(|s| s.name == "db")
            .unwrap()
            .placed_on
            .as_deref(),
        Some("n2")
    );

    // Every step is an audit event; the start and the end also notify.
    let s = env.0.lock().unwrap();
    let acts: Vec<&str> = s.events.iter().map(|e| e.action).collect();
    assert_eq!(acts[0], "fence-started");
    for a in [
        "node-cordoned",
        "node-marked",
        "machine-released",
        "machine-placed",
        "fence-complete",
    ] {
        assert!(acts.contains(&a), "missing {a}: {acts:?}");
    }
    assert_eq!(acts.iter().filter(|a| **a == "machine-released").count(), 4);
    assert!(
        s.events
            .iter()
            .all(|e| e.actor == "alice" && e.node == "n1")
    );
    let notified: Vec<&str> = s
        .events
        .iter()
        .filter(|e| e.notify)
        .map(|e| e.action)
        .collect();
    assert_eq!(notified, ["fence-started", "fence-complete"]);
}

#[tokio::test]
async fn a_fence_with_nothing_to_restart_still_cordons_and_marks() {
    let env = Fake::new(three(vec![]));
    let p = plan_of(&env).await;
    let rec = start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    assert_eq!(rec.status, FenceStatus::Fenced);
    assert!(!env.node("n1").0);
    assert!(env.node("n1").1.is_some());
}

#[tokio::test]
async fn an_unplaced_machine_goes_stuck_after_the_settle_time_and_the_next_group_proceeds() {
    let env = Fake::new(three(vec![
        machine("db", "n1", Some("1")),
        machine("web", "n1", Some("2")),
    ]));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    assert_eq!(env.released(), ["db"]);
    advance(&env, "n1", t0() + Duration::seconds(299))
        .await
        .unwrap();
    assert_eq!(env.released(), ["db"]);
    advance(&env, "n1", t0() + Duration::seconds(301))
        .await
        .unwrap();
    let rec = env.get("n1").await.unwrap().unwrap();
    assert_eq!(rec.steps[0].state, StepState::Stuck);
    assert_eq!(env.released(), ["db", "web"]);
    assert!(
        env.0
            .lock()
            .unwrap()
            .events
            .iter()
            .any(|e| e.action == "machine-stuck" && e.notify)
    );
}

#[tokio::test]
async fn a_machine_waits_for_node_unreachable_and_fails_after_ten_minutes() {
    let mut m = machine("web", "n1", None);
    m.1.unreachable = false;
    let env = Fake::new(three(vec![m]));
    let p = plan_of(&env).await;
    assert!(
        p.items[0]
            .notes
            .iter()
            .any(|n| n.contains("NodeUnreachable"))
    );
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    assert!(env.released().is_empty());
    advance(&env, "n1", t0() + Duration::seconds(120))
        .await
        .unwrap();
    assert!(env.released().is_empty());
    // The controller catches up: released.
    env.0.lock().unwrap().snap.facts[0].unreachable = true;
    advance(&env, "n1", t0() + Duration::seconds(130))
        .await
        .unwrap();
    assert_eq!(env.released(), ["web"]);

    // A machine the controller never marks fails, and the fence still finishes.
    let mut m = machine("web", "n1", None);
    m.1.unreachable = false;
    let env = Fake::new(three(vec![m]));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    advance(&env, "n1", t0() + Duration::seconds(601))
        .await
        .unwrap();
    let rec = env.get("n1").await.unwrap().unwrap();
    assert_eq!(rec.steps[0].state, StepState::Failed);
    assert_eq!(rec.status, FenceStatus::Fenced);
    assert!(env.released().is_empty());
}

#[tokio::test]
async fn failed_releases_retry_then_fail_and_are_audited() {
    let env = Fake::new(three(vec![machine("web", "n1", None)]));
    env.0.lock().unwrap().fail_release = Some("api down".into());
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    for i in 1..MAX_ATTEMPTS {
        advance(&env, "n1", t0() + Duration::seconds(i as i64 * 5))
            .await
            .unwrap();
    }
    let rec = env.get("n1").await.unwrap().unwrap();
    assert_eq!(rec.steps[0].state, StepState::Failed);
    assert_eq!(rec.status, FenceStatus::Fenced);
    assert!(env.actions().contains(&"machine-failed"));
}

#[tokio::test]
async fn a_node_that_comes_back_ready_halts_the_fence() {
    let env = Fake::new(three(vec![
        machine("db", "n1", Some("1")),
        machine("web", "n1", Some("2")),
    ]));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    assert_eq!(env.released(), ["db"]);
    env.set_ready("n1", true);
    env.place("db", "n2");
    advance(&env, "n1", t0() + Duration::seconds(10))
        .await
        .unwrap();
    let rec = env.get("n1").await.unwrap().unwrap();
    assert_eq!(rec.status, FenceStatus::Halted);
    assert_eq!(env.released(), ["db"], "web is not released");
    assert_eq!(rec.steps[1].state, StepState::Cancelled);
    assert!(env.actions().contains(&"fence-halted"));
}

#[tokio::test]
async fn a_restarted_api_resumes_and_adopts_a_release_it_did_not_record() {
    let env = Fake::new(three(vec![
        machine("db", "n1", Some("1")),
        machine("web", "n1", Some("2")),
    ]));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    // The record says db is Released. Simulate a crash before that was saved: put it back to Pending.
    {
        let mut s = env.0.lock().unwrap();
        let r = s.records.get_mut("n1").unwrap();
        r.steps[0].state = StepState::Pending;
        r.steps[0].released_at = None;
    }
    env.place("db", "n2");
    advance(&env, "n1", t0() + Duration::seconds(10))
        .await
        .unwrap();
    assert_eq!(env.released(), ["db"], "db is not released a second time");
    let rec = env.get("n1").await.unwrap().unwrap();
    assert_ne!(rec.steps[0].state, StepState::Pending);
    advance(&env, "n1", t0() + Duration::seconds(20))
        .await
        .unwrap();
    assert_eq!(env.released(), ["db", "web"]);
}

#[tokio::test]
async fn a_recreated_machine_is_not_touched() {
    let env = Fake::new(three(vec![machine("web", "n1", None)]));
    let p = plan_of(&env).await;
    // Created with the plan, then replaced by a new object of the same name before the release.
    let env2 = Fake::new(three(vec![]));
    {
        let mut s = env2.0.lock().unwrap();
        let (v, mut f) = machine("web", "n1", None);
        f.uid = "someone-else".into();
        s.snap.vms.push(v);
        s.snap.facts.push(f);
    }
    // Plan on env, replay the record against env2's cluster.
    let rec = start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    let mut rec = rec;
    rec.steps[0].state = StepState::Pending;
    rec.version = None;
    env2.put(&rec).await.unwrap();
    advance(&env2, "n1", t0() + Duration::seconds(5))
        .await
        .unwrap();
    assert!(env2.released().is_empty());
    let r = env2.get("n1").await.unwrap().unwrap();
    assert_eq!(r.steps[0].state, StepState::Cancelled);
}

#[tokio::test]
async fn a_node_that_is_already_fenced_or_being_fenced_cannot_be_fenced_again() {
    let env = Fake::new(three(vec![machine("web", "n1", None)]));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    let e = start(&env, "n1", &request(&p), "bob", t0())
        .await
        .unwrap_err();
    assert!(matches!(e, FenceError::Active(_)), "{e:?}");
    env.place("web", "n2");
    advance(&env, "n1", t0() + Duration::seconds(5))
        .await
        .unwrap();
    let e = start(&env, "n1", &request(&p), "bob", t0())
        .await
        .unwrap_err();
    assert!(matches!(e, FenceError::AlreadyFenced(_)), "{e:?}");
}

// ── Unfence ────────────────────────────────────────────────────────

#[tokio::test]
async fn unfence_needs_the_typed_confirmation_and_a_fenced_node() {
    let env = Fake::new(three(vec![machine("web", "n1", None)]));
    let ask = |c: &str| UnfenceRequest {
        confirm: Some(c.into()),
    };
    let e = unfence(&env, "n1", &ask("UNFENCE n1"), "alice", t0())
        .await
        .unwrap_err();
    assert!(matches!(e, FenceError::NotFenced(_)));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    let e = unfence(&env, "n1", &ask("unfence n1"), "alice", t0())
        .await
        .unwrap_err();
    assert!(matches!(e, FenceError::Invalid("CONFIRMATION_MISMATCH", _)));
    assert!(!env.node("n1").0, "still cordoned after a refused unfence");
}

#[tokio::test]
async fn unfence_clears_the_mark_uncordons_and_cancels_what_is_pending() {
    let env = Fake::new(three(vec![
        machine("db", "n1", Some("1")),
        machine("web", "n1", Some("2")),
    ]));
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    let out = unfence(
        &env,
        "n1",
        &UnfenceRequest {
            confirm: Some("UNFENCE n1".into()),
        },
        "bob",
        t0() + Duration::minutes(1),
    )
    .await
    .unwrap();
    assert!(out.uncordoned);
    assert_eq!(env.node("n1"), (true, None));
    let rec = env.get("n1").await.unwrap().unwrap();
    assert_eq!(rec.status, FenceStatus::Unfenced);
    assert_eq!(rec.steps[1].state, StepState::Cancelled);
    assert_eq!(env.actions().last(), Some(&"unfence"));
    // The worker leaves it alone, and it can be fenced again.
    advance(&env, "n1", t0() + Duration::minutes(2))
        .await
        .unwrap();
    assert_eq!(env.released(), ["db"]);
    let p = plan_of(&env).await;
    assert!(
        start(
            &env,
            "n1",
            &request(&p),
            "alice",
            t0() + Duration::minutes(3)
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn unfence_leaves_a_node_cordoned_by_someone_else_cordoned() {
    let env = Fake::new(three(vec![]));
    env.0.lock().unwrap().snap.nodes[0].schedulable = false;
    let p = plan_of(&env).await;
    start(&env, "n1", &request(&p), "alice", t0())
        .await
        .unwrap();
    let out = unfence(
        &env,
        "n1",
        &UnfenceRequest {
            confirm: Some("UNFENCE n1".into()),
        },
        "alice",
        t0(),
    )
    .await
    .unwrap();
    assert!(!out.uncordoned);
    assert_eq!(env.node("n1"), (false, None));
}

// ── HTTP mapping and records ───────────────────────────────────────

#[test]
fn errors_map_to_clear_statuses() {
    let code = |e: FenceError| failure(&e).0;
    assert_eq!(
        code(FenceError::Invalid("X", "m".into())),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        code(FenceError::NoSuchNode("m".into())),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        code(FenceError::NodeReady("m".into())),
        StatusCode::CONFLICT
    );
    assert_eq!(
        code(FenceError::NoOtherNode("m".into())),
        StatusCode::CONFLICT
    );
    assert_eq!(
        code(FenceError::Cluster("m".into())),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        failure(&FenceError::Store(StoreError::Conflict("c".into()))).1,
        "FENCE_CHANGED"
    );
}

#[test]
fn a_record_round_trips_without_its_version() {
    let s = three(vec![machine("web", "n1", None)]);
    let p = build_plan(&s, "n1", &PlanOptions::default(), t0()).unwrap();
    let mut rec = Record {
        node: "n1".into(),
        node_uid: p.node_uid.clone(),
        status: FenceStatus::Fencing,
        requested_by: "a".into(),
        requested_at: stamp(t0()),
        reason: String::new(),
        plan_hash: p.plan_hash.clone(),
        attestation: Attestation {
            node_is_powered_off: true,
            by: "a".into(),
            at: stamp(t0()),
        },
        we_cordoned: true,
        marked: true,
        steps: vec![],
        skipped: p.skipped.clone(),
        log: vec![],
        finished_at: None,
        verified: VERIFIED.into(),
        note: NOTE.into(),
        version: Some("42".into()),
    };
    rec.log(t0(), "x", "y");
    let json = serde_json::to_string(&rec).unwrap();
    assert!(!json.contains("\"version\""));
    let back: Record = serde_json::from_str(&json).unwrap();
    assert_eq!(back.version, None);
    assert_eq!(back.log.len(), 1);
}

#[test]
fn the_confirmation_texts_name_the_node() {
    assert_eq!(confirm_text("worker-3"), "FENCE worker-3");
    assert_eq!(unconfirm_text("worker-3"), "UNFENCE worker-3");
}
