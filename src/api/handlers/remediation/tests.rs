// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The remediation engine against a fake cluster and a fake clock. Mock-only.

use std::sync::Mutex;

use chrono::TimeZone;

use super::super::maintenance_windows as mw;

use super::*;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap()
}

fn mins(n: i64) -> DateTime<Utc> {
    t0() + Duration::minutes(n)
}

#[derive(Default)]
struct World {
    cfg: Config,
    rules: Vec<Rule>,
    state: EngineState,
    signals: Vec<Signal>,
    history: Vec<Decision>,
    soc: Vec<String>,
    audits: Vec<(String, String)>,
    executed: Vec<String>,
    proposals: Vec<String>,
    fail_execute: bool,
    signals_error: bool,
    /// Flip the kill switch while the first action runs (an Admin pressing it mid-pass).
    kill_during_execute: bool,
    /// The maintenance-window policy the fake cluster holds.
    windows: Vec<mw::Window>,
    window_mode: mw::Mode,
    /// The windows cannot be read (in advisory mode that never blocks, as on the real cluster).
    window_error: bool,
    window_calls: Vec<String>,
}

#[derive(Default)]
struct Fake(Mutex<World>);

impl Fake {
    fn with<R>(&self, f: impl FnOnce(&mut World) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
}

impl Env for Fake {
    async fn config(&self) -> Result<Config, String> {
        Ok(self.with(|w| w.cfg.clone()))
    }
    async fn save_config(&self, c: &Config) -> Result<(), String> {
        self.with(|w| w.cfg = c.clone());
        Ok(())
    }
    async fn rules(&self) -> Result<Vec<Rule>, String> {
        Ok(self.with(|w| w.rules.clone()))
    }
    async fn put_rule(&self, r: &Rule) -> Result<(), String> {
        self.with(|w| {
            w.rules.retain(|x| x.name != r.name);
            w.rules.push(r.clone());
        });
        Ok(())
    }
    async fn delete_rule(&self, name: &str) -> Result<bool, String> {
        Ok(self.with(|w| {
            let n = w.rules.len();
            w.rules.retain(|x| x.name != name);
            w.rules.len() != n
        }))
    }
    async fn load_state(&self) -> Result<EngineState, String> {
        Ok(self.with(|w| w.state.clone()))
    }
    async fn save_state(&self, s: &EngineState) -> Result<(), String> {
        self.with(|w| w.state = s.clone());
        Ok(())
    }
    async fn signals(&self) -> Result<Vec<Signal>, String> {
        self.with(|w| {
            if w.signals_error {
                Err("cluster unreachable".into())
            } else {
                Ok(w.signals.clone())
            }
        })
    }
    async fn execute(&self, a: &Action, s: &Signal, _r: &Rule) -> Result<String, String> {
        self.with(|w| {
            if w.kill_during_execute {
                w.cfg.enabled = false;
            }
            w.executed
                .push(format!("{} {}/{}", a.word(), s.namespace, s.name));
            if w.fail_execute {
                Err("power operation refused".into())
            } else {
                Ok(format!(
                    "{} of {}/{} started",
                    a.word(),
                    s.namespace,
                    s.name
                ))
            }
        })
    }
    async fn propose(&self, a: &Action, s: &Signal, _r: &Rule) -> Result<String, String> {
        self.with(|w| {
            w.proposals
                .push(format!("{} {}/{}", a.word(), s.namespace, s.name));
            Ok(format!("p{}", w.proposals.len()))
        })
    }
    async fn window_check(
        &self,
        s: &Signal,
        action: &str,
        now: DateTime<Utc>,
    ) -> Result<WindowCheck, String> {
        self.with(|w| {
            w.window_calls
                .push(format!("{action} {}/{}", s.namespace, s.name));
            if w.window_error {
                return if w.window_mode == mw::Mode::Enforce {
                    Err("windows unreadable".into())
                } else {
                    Ok(WindowCheck::Allowed)
                };
            }
            Ok(check_windows(&w.windows, w.window_mode, s, now))
        })
    }
    async fn history(&self) -> Result<Vec<Decision>, String> {
        Ok(self.with(|w| w.history.clone()))
    }
    async fn record(&self, d: &[Decision]) {
        self.with(|w| {
            w.history = merge_history(d, std::mem::take(&mut w.history));
            for x in d {
                w.soc.push(format!("{}:{}", x.outcome_word(), x.code));
            }
        });
    }
    async fn audit(&self, actor: &str, action: &str, _o: &str, _d: &str) {
        self.with(|w| w.audits.push((actor.into(), action.into())));
    }
}

fn sig(ns: &str, name: &str, phase: &str, score: i32) -> Signal {
    Signal {
        namespace: ns.into(),
        name: name.into(),
        phase: phase.into(),
        wants_running: true,
        score,
        ..Default::default()
    }
}

fn rule(name: &str, action: Action) -> Rule {
    Rule {
        name: name.into(),
        description: String::new(),
        enabled: true,
        trigger: Trigger::HealthBelow {
            score: 50,
            for_minutes: 5,
        },
        action,
        approval_required: false,
        namespaces: vec![],
        cooldown_secs: None,
        max_per_hour: None,
        breaker_failures: None,
        updated_by: String::new(),
        updated_at: String::new(),
    }
}

fn live() -> Config {
    Config {
        enabled: true,
        dry_run: false,
        ..Default::default()
    }
}

async fn run(f: &Fake, at: i64) -> Report {
    tick(f, mins(at), Mode::Live).await.unwrap()
}

fn codes(r: &Report) -> Vec<String> {
    r.decisions
        .iter()
        .map(|d| format!("{}:{}", d.outcome_word(), d.code))
        .collect()
}

fn fixture(cfg: Config) -> Fake {
    let f = Fake::default();
    f.with(|w| {
        w.cfg = cfg;
        w.rules = vec![rule("heal", Action::Restart)];
        w.signals = vec![sig("dev", "web", "Running", 20)];
    });
    f
}

#[test]
fn defaults_are_off_and_dry_run_even_from_an_empty_object() {
    let c: Config = serde_json::from_str("{}").unwrap();
    assert!(!c.enabled);
    assert!(c.dry_run);
    assert_eq!(c.state(), "off");
    assert!(c.protected_namespaces.contains(&"kube-system".to_string()));
}

#[tokio::test]
async fn while_the_kill_switch_is_off_nothing_is_read_written_or_recorded() {
    let f = fixture(Config::default());
    f.with(|w| w.signals_error = true); // would error if the engine looked
    let r = run(&f, 0).await;
    assert_eq!(r.engine, "off");
    assert!(r.decisions.is_empty());
    f.with(|w| {
        assert!(w.history.is_empty() && w.executed.is_empty());
        assert_eq!(w.state, EngineState::default());
    });
}

#[tokio::test]
async fn dry_run_records_would_do_once_and_never_acts() {
    let f = fixture(Config {
        enabled: true,
        ..Default::default()
    });
    assert_eq!(run(&f, 0).await.decisions.len(), 0); // waiting
    assert_eq!(codes(&run(&f, 6).await), vec!["would_do:dry_run"]);
    assert_eq!(run(&f, 7).await.decisions.len(), 0); // same episode: not again
    f.with(|w| {
        assert!(w.executed.is_empty());
        assert_eq!(w.history.len(), 1);
        assert!(w.history[0].dry_run);
    });
}

#[tokio::test]
async fn a_rule_waits_for_its_minutes_and_a_blip_resets_the_clock() {
    let f = fixture(live());
    let r = run(&f, 0).await;
    assert!(r.decisions.is_empty());
    assert_eq!(r.waiting.len(), 1);
    f.with(|w| w.signals[0].score = 90); // recovers
    run(&f, 3).await;
    f.with(|w| w.signals[0].score = 20); // breaks again: clock restarts
    run(&f, 4).await;
    assert!(run(&f, 8).await.decisions.is_empty());
    assert_eq!(codes(&run(&f, 10).await), vec!["taken:acted"]);
}

#[tokio::test]
async fn live_acts_once_and_a_restarted_api_does_not_repeat_it() {
    let f = fixture(live());
    run(&f, 0).await;
    assert_eq!(codes(&run(&f, 6).await), vec!["taken:acted"]);
    // "Restart" the API: a new tick sees the persisted state.
    run(&f, 7).await;
    run(&f, 8).await;
    f.with(|w| assert_eq!(w.executed, vec!["restart dev/web"]));
}

#[tokio::test]
async fn the_idempotency_key_is_written_before_the_action_runs() {
    let f = fixture(live());
    run(&f, 0).await;
    // A crash after the key was stored but before the action finished: the key is already done.
    let key = format!("heal|dev/web|{}|0", stamp(mins(0)));
    f.with(|w| w.state.done.push(key));
    assert!(run(&f, 6).await.decisions.is_empty());
    f.with(|w| assert!(w.executed.is_empty()));
}

#[tokio::test]
async fn protected_machines_and_namespaces_are_never_touched_and_the_skip_is_recorded_once() {
    let f = fixture(live());
    f.with(|w| {
        w.signals = vec![
            Signal {
                protected: true,
                ..sig("dev", "db", "Running", 10)
            },
            sig("kube-system", "dns", "Running", 10),
        ];
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["skipped:protected", "skipped:protected"]);
    assert!(run(&f, 8).await.decisions.is_empty()); // deduplicated
    assert_eq!(run(&f, 40).await.decisions.len(), 2); // reminded after 30 minutes
    f.with(|w| assert!(w.executed.is_empty()));
}

#[tokio::test]
async fn a_rule_scoped_to_namespaces_ignores_the_others() {
    let f = fixture(live());
    f.with(|w| {
        w.rules[0].namespaces = vec!["prod".into()];
        w.signals = vec![
            sig("dev", "a", "Running", 5),
            sig("prod", "b", "Running", 5),
        ];
    });
    run(&f, 0).await;
    run(&f, 6).await;
    f.with(|w| assert_eq!(w.executed, vec!["restart prod/b"]));
}

#[tokio::test]
async fn cooldown_and_per_machine_rate_limit_block_a_second_action() {
    let f = fixture(Config {
        cooldown_secs: 600,
        ..live()
    });
    f.with(|w| w.rules.push(rule("heal2", Action::Restart)));
    run(&f, 0).await;
    let r = run(&f, 6).await;
    // Two rules, one machine: the second is held by the cooldown.
    assert_eq!(codes(&r), vec!["taken:acted", "skipped:cooldown"]);
    let f = fixture(Config {
        cooldown_secs: 0,
        max_actions_per_machine_per_hour: 1,
        ..live()
    });
    f.with(|w| w.rules.push(rule("heal2", Action::Restart)));
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["taken:acted", "skipped:rate_machine"]);
}

#[tokio::test]
async fn the_global_hourly_limit_and_max_concurrent_hold_back_the_rest() {
    let f = fixture(Config {
        max_actions_per_hour: 2,
        max_concurrent: 10,
        ..live()
    });
    f.with(|w| {
        w.signals = (0..4)
            .map(|i| sig("dev", &format!("m{i}"), "Running", 5))
            .collect()
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(
        codes(&r),
        vec![
            "taken:acted",
            "taken:acted",
            "skipped:rate_global",
            "skipped:rate_global"
        ]
    );
    let f = fixture(Config {
        max_concurrent: 1,
        ..live()
    });
    f.with(|w| {
        w.signals = (0..3)
            .map(|i| sig("dev", &format!("m{i}"), "Running", 5))
            .collect()
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r)[0], "taken:acted");
    assert_eq!(codes(&r)[1], "skipped:max_concurrent");
    // Once the first has settled the next goes.
    let r = run(&f, 12).await;
    assert!(codes(&r).contains(&"taken:acted".to_string()));
}

#[tokio::test]
async fn failing_actions_trip_the_breaker_which_switches_the_engine_off() {
    let f = fixture(Config {
        breaker_failures: 2,
        max_concurrent: 10,
        ..live()
    });
    f.with(|w| {
        w.fail_execute = true;
        w.signals = (0..5)
            .map(|i| sig("dev", &format!("m{i}"), "Running", 5))
            .collect()
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(
        codes(&r),
        vec![
            "failed:action_failed",
            "failed:action_failed",
            "engine:breaker"
        ]
    );
    f.with(|w| {
        assert_eq!(w.executed.len(), 2); // the pass stopped
        assert!(!w.cfg.enabled);
        assert_eq!(w.cfg.state(), "tripped");
        assert_eq!(w.cfg.tripped.as_ref().unwrap().failures, 2);
    });
    assert_eq!(run(&f, 7).await.engine, "tripped");
    f.with(|w| assert_eq!(w.executed.len(), 2));
}

#[tokio::test]
async fn an_action_that_did_not_improve_the_signal_counts_as_a_failure_and_trips_the_breaker() {
    let f = fixture(Config {
        breaker_failures: 1,
        verify_after_secs: 300,
        ..live()
    });
    run(&f, 0).await;
    assert_eq!(codes(&run(&f, 6).await), vec!["taken:acted"]);
    assert_eq!(codes(&run(&f, 8).await), vec!["skipped:cooldown"]); // not time to judge yet
    let r = run(&f, 12).await; // still unhealthy five minutes later
    assert_eq!(codes(&r), vec!["failed:no_improvement", "engine:breaker"]);
    f.with(|w| assert!(!w.cfg.enabled && w.cfg.tripped.is_some()));
}

#[tokio::test]
async fn an_action_that_helped_is_verified_and_resets_the_failure_count() {
    let f = fixture(Config {
        breaker_failures: 2,
        verify_after_secs: 300,
        ..live()
    });
    f.with(|w| w.state.consecutive_failures = 1);
    run(&f, 0).await;
    run(&f, 6).await;
    f.with(|w| w.signals[0].score = 95);
    let r = run(&f, 12).await;
    assert_eq!(codes(&r), vec!["verified:improved"]);
    f.with(|w| {
        assert_eq!(w.state.consecutive_failures, 0);
        assert!(w.cfg.enabled);
    });
}

#[tokio::test]
async fn pressing_the_kill_switch_mid_pass_stops_the_remaining_actions() {
    let f = fixture(Config {
        max_concurrent: 10,
        ..live()
    });
    f.with(|w| {
        w.kill_during_execute = true;
        w.signals = (0..3)
            .map(|i| sig("dev", &format!("m{i}"), "Running", 5))
            .collect()
    });
    run(&f, 0).await;
    run(&f, 6).await;
    f.with(|w| assert_eq!(w.executed.len(), 1));
}

#[tokio::test]
async fn approval_mode_creates_a_proposal_instead_of_acting() {
    let f = fixture(live());
    f.with(|w| w.rules[0].approval_required = true);
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["proposed:approval"]);
    assert_eq!(r.decisions[0].proposal_id.as_deref(), Some("p1"));
    run(&f, 9).await; // one proposal per episode
    f.with(|w| {
        assert!(w.executed.is_empty());
        assert_eq!(w.proposals, vec!["restart dev/web"]);
    });
}

#[tokio::test]
async fn actions_that_do_not_apply_are_skipped_with_the_reason() {
    let f = fixture(live());
    f.with(|w| {
        w.rules = vec![rule("r", Action::Restart), rule("s", Action::Start)];
        w.signals = vec![
            sig("dev", "stopped", "Stopped", 10),
            sig("dev", "running", "Running", 10),
            Signal {
                wants_running: false,
                ..sig("dev", "off", "Stopped", 10)
            },
        ];
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    let by: Vec<String> = r
        .decisions
        .iter()
        .map(|d| format!("{}:{}:{}", d.rule, d.name, d.code))
        .collect();
    assert!(by.contains(&"r:stopped:not_applicable".to_string()));
    assert!(by.contains(&"s:running:not_applicable".to_string()));
    assert!(by.contains(&"r:off:not_applicable".to_string()));
    f.with(|w| {
        assert!(w.executed.contains(&"restart dev/running".to_string()));
        assert!(w.executed.contains(&"start dev/stopped".to_string()));
        assert_eq!(w.executed.len(), 2);
    });
}

#[tokio::test]
async fn repair_follows_the_guided_repair_step() {
    let f = fixture(live());
    f.with(|w| {
        w.rules = vec![rule("fix", Action::Repair)];
        w.signals = vec![
            Signal {
                repair: Some("start".into()),
                ..sig("dev", "a", "Stopped", 10)
            },
            Signal {
                repair: Some("restart".into()),
                ..sig("dev", "b", "Failed", 10)
            },
            sig("dev", "c", "Running", 10),
        ];
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert!(codes(&r).contains(&"skipped:not_applicable".to_string()));
    f.with(|w| assert_eq!(w.executed, vec!["start dev/a", "restart dev/b"]));
}

#[tokio::test]
async fn phase_and_alert_triggers_fire() {
    let f = fixture(live());
    f.with(|w| {
        let mut p = rule("p", Action::Restart);
        p.trigger = Trigger::PhaseIs {
            phases: vec!["Failed".into()],
            for_minutes: 1,
        };
        let mut a = rule("a", Action::Notify { message: None });
        a.trigger = Trigger::Alert {
            reason: "ControlLost".into(),
            for_minutes: 1,
        };
        w.rules = vec![p, a];
        w.signals = vec![
            sig("dev", "x", "Failed", 90),
            Signal {
                alerts: vec!["ControlLost".into()],
                ..sig("dev", "y", "Running", 90)
            },
        ];
    });
    run(&f, 0).await;
    run(&f, 2).await;
    f.with(|w| assert_eq!(w.executed, vec!["restart dev/x", "notify dev/y"]));
}

#[tokio::test]
async fn a_cluster_that_cannot_be_read_means_nothing_happens() {
    let f = fixture(live());
    f.with(|w| w.signals_error = true);
    assert!(tick(&f, mins(0), Mode::Live).await.is_err());
    f.with(|w| assert!(w.history.is_empty() && w.executed.is_empty()));
}

#[tokio::test]
async fn disabled_rules_do_not_run_but_the_preview_shows_them() {
    let f = fixture(live());
    f.with(|w| w.rules[0].enabled = false);
    run(&f, 0).await;
    assert!(run(&f, 6).await.decisions.is_empty());
    f.with(|w| {
        w.state
            .first_seen
            .insert("heal|dev/web".to_string(), stamp(mins(-30)))
    });
    let p = tick(&f, mins(6), Mode::Preview).await.unwrap();
    assert_eq!(p.engine, "preview");
    assert_eq!(codes(&p), vec!["would_do:preview"]);
}

#[tokio::test]
async fn the_preview_changes_nothing_even_with_the_engine_off() {
    let f = fixture(Config::default());
    f.with(|w| {
        w.state
            .first_seen
            .insert("heal|dev/web".to_string(), stamp(mins(-30)))
    });
    let before = f.with(|w| w.state.clone());
    let p = tick(&f, mins(0), Mode::Preview).await.unwrap();
    assert_eq!(codes(&p), vec!["would_do:preview"]);
    f.with(|w| {
        assert_eq!(w.state, before);
        assert!(w.history.is_empty() && w.executed.is_empty() && w.soc.is_empty());
    });
}

#[tokio::test]
async fn every_decision_lands_in_the_audit_trail_and_the_history_is_bounded() {
    let f = fixture(live());
    run(&f, 0).await;
    run(&f, 6).await;
    f.with(|w| {
        assert_eq!(w.soc, vec!["taken:acted"]);
        assert_eq!(w.history.len(), 1);
    });
    let many: Vec<Decision> = (0..HISTORY_MAX + 50)
        .map(|i| Decision {
            id: format!("d{i}"),
            ..f.with(|w| w.history[0].clone())
        })
        .collect();
    let merged = merge_history(&many, f.with(|w| w.history.clone()));
    assert_eq!(merged.len(), HISTORY_MAX);
    assert_eq!(merged[0].id, format!("d{}", HISTORY_MAX + 49)); // newest first
}

// ── Rules ──────────────────────────────────────────────────────────

fn parse(v: serde_json::Value) -> Result<Rule, serde_json::Error> {
    serde_json::from_value(v)
}

#[test]
fn destructive_actions_are_not_in_the_allow_list() {
    for kind in [
        "delete",
        "fence",
        "migrate",
        "drain",
        "stop",
        "delete_machine",
    ] {
        let r = parse(json!({
            "name": "x",
            "trigger": {"kind": "health_below", "score": 40, "for_minutes": 5},
            "action": {"kind": kind}
        }));
        assert!(r.is_err(), "{kind} must not parse");
    }
    let ok = parse(json!({
        "name": "x",
        "trigger": {"kind": "health_below", "score": 40, "for_minutes": 5},
        "action": {"kind": "restart"}
    }))
    .unwrap();
    assert!(!ok.enabled, "a new rule is off");
    assert!(ok.validate().is_ok());
}

#[test]
fn rule_validation_catches_bad_input() {
    let base = rule("good", Action::Restart);
    assert!(base.validate().is_ok());
    let mut r = base.clone();
    r.name = "Bad Name".into();
    assert!(r.validate().is_err());
    let mut r = base.clone();
    r.trigger = Trigger::HealthBelow {
        score: 0,
        for_minutes: 5,
    };
    assert!(r.validate().is_err());
    let mut r = base.clone();
    r.trigger = Trigger::HealthBelow {
        score: 40,
        for_minutes: 0,
    };
    assert!(r.validate().is_err());
    let mut r = base.clone();
    r.trigger = Trigger::PhaseIs {
        phases: vec!["Melting".into()],
        for_minutes: 1,
    };
    assert!(r.validate().is_err());
    let mut r = base.clone();
    r.action = Action::Scale {
        policy: "Not Valid".into(),
    };
    assert!(r.validate().is_err());
    let mut r = base.clone();
    r.action = Action::Notify { message: None };
    r.approval_required = true;
    assert!(r.validate().unwrap_err().contains("approval_required"));
    let mut r = base;
    r.cooldown_secs = Some(5);
    assert!(r.validate().is_err());
}

#[test]
fn unknown_fields_in_a_rule_are_rejected() {
    let r = parse(json!({
        "name": "x", "force": true,
        "trigger": {"kind": "health_below", "score": 40, "for_minutes": 5},
        "action": {"kind": "restart"}
    }));
    assert!(r.is_err());
}

// ── Changes by a person ────────────────────────────────────────────

#[tokio::test]
async fn kill_switches_off_and_is_audited() {
    let f = fixture(live());
    let c = kill(&f, "alice", "storm", mins(0)).await.unwrap();
    assert!(!c.enabled);
    assert_eq!(c.state(), "off");
    f.with(|w| {
        assert_eq!(
            w.audits,
            vec![("alice".to_string(), "remediation-kill".to_string())]
        )
    });
    assert!(run(&f, 10).await.decisions.is_empty());
}

#[tokio::test]
async fn going_live_needs_the_typed_confirmation_and_clears_the_breaker() {
    let f = fixture(Config::default());
    f.with(|w| {
        w.cfg.tripped = Some(Tripped {
            at: stamp(mins(0)),
            reason: "x".into(),
            failures: 3,
        })
    });
    assert!(matches!(
        enable(&f, "bob", "live", None, mins(1)).await,
        Err(ControlError::Invalid(_))
    ));
    assert!(matches!(
        enable(&f, "bob", "live", Some("yes"), mins(1)).await,
        Err(ControlError::Invalid(_))
    ));
    assert!(enable(&f, "bob", "bogus", None, mins(1)).await.is_err());
    let c = enable(&f, "bob", "dry-run", None, mins(1)).await.unwrap();
    assert_eq!(c.state(), "dry-run");
    assert!(c.tripped.is_none());
    let c = enable(&f, "bob", "live", Some(TYPED_CONFIRM), mins(2))
        .await
        .unwrap();
    assert_eq!(c.state(), "live");
    f.with(|w| assert_eq!(w.audits.len(), 2));
}

#[tokio::test]
async fn limits_are_validated_and_rules_can_be_saved_and_deleted() {
    let f = Fake::default();
    let bad = ConfigPatch {
        max_concurrent: Some(0),
        ..Default::default()
    };
    assert!(matches!(
        set_limits(&f, "a", &bad, mins(0)).await,
        Err(ControlError::Invalid(_))
    ));
    let good = ConfigPatch {
        max_actions_per_hour: Some(3),
        cooldown_secs: Some(120),
        ..Default::default()
    };
    let c = set_limits(&f, "a", &good, mins(0)).await.unwrap();
    assert_eq!((c.max_actions_per_hour, c.cooldown_secs), (3, 120));
    assert!(!c.enabled, "changing limits never turns the engine on");

    let r = put_rule(&f, "a", rule("one", Action::Start), mins(0))
        .await
        .unwrap();
    assert_eq!(r.updated_by, "a");
    let mut invalid = rule("two", Action::Start);
    invalid.name = "NO".into();
    assert!(put_rule(&f, "a", invalid, mins(0)).await.is_err());
    delete_rule(&f, "a", "one").await.unwrap();
    assert!(matches!(
        delete_rule(&f, "a", "one").await,
        Err(ControlError::NotFound(_))
    ));
    f.with(|w| assert_eq!(w.audits.len(), 3));
}

#[tokio::test]
async fn status_reports_state_limits_decisions_and_the_mock_only_label() {
    let f = fixture(live());
    run(&f, 0).await;
    run(&f, 6).await;
    let v = status(&f, mins(7)).await.unwrap();
    assert_eq!(v["mock_only"], true);
    assert!(
        v["label"]
            .as_str()
            .unwrap()
            .contains("Not verified on hardware")
    );
    assert_eq!(v["engine"]["state"], "live");
    assert_eq!(v["engine"]["actions_last_hour"], 1);
    assert_eq!(v["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(v["rules"].as_array().unwrap().len(), 1);
    assert_eq!(v["never"], json!(["delete", "fence", "migrate"]));
    assert!(
        v["maintenance_windows"]
            .as_str()
            .unwrap()
            .contains("maintenance-window policy")
    );
}

// ── Maintenance windows ────────────────────────────────────────────

/// A UTC window on Sunday (the fake clock starts Sunday 10:00).
fn window(name: &str, start: &str, minutes: u32, scope: mw::Scope) -> mw::Window {
    mw::validate(
        &mw::WindowInput {
            name: name.into(),
            kind: "recurring".into(),
            start_time: start.into(),
            duration_minutes: minutes,
            days: vec!["sun".into()],
            scope,
            ..Default::default()
        },
        "test",
        t0(),
    )
    .unwrap()
}

fn with_window(f: &Fake, mode: mw::Mode, start: &str, minutes: u32) {
    f.with(|w| {
        w.window_mode = mode;
        w.windows = vec![window("sun", start, minutes, mw::Scope::default())];
    });
}

#[tokio::test]
async fn advisory_mode_acts_outside_a_window_and_records_a_warning() {
    let f = fixture(live());
    with_window(&f, mw::Mode::Advisory, "11:00", 60);
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["taken:acted"]);
    assert!(
        r.decisions[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("Outside its maintenance window")
    );
    f.with(|w| {
        assert_eq!(w.executed, vec!["restart dev/web"]);
        assert_eq!(w.window_calls, vec!["remediation.restart dev/web"]);
    });
}

#[tokio::test]
async fn enforce_mode_defers_outside_a_window_and_acts_once_it_opens() {
    let f = fixture(Config {
        breaker_failures: 1,
        ..live()
    });
    with_window(&f, mw::Mode::Enforce, "10:30", 60);
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["deferred:outside_window"]);
    assert!(
        r.decisions[0]
            .detail
            .starts_with("deferred: outside maintenance window")
    );
    f.with(|w| {
        // Not a failure, not an action, no key used: the breaker (set to 1) is untouched.
        assert!(w.executed.is_empty());
        assert_eq!(w.state.consecutive_failures, 0);
        assert!(w.state.actions.is_empty() && w.state.done.is_empty());
        assert!(w.state.attempts.is_empty());
        assert!(w.cfg.enabled);
    });
    // The same deferral is not recorded again on the next minute.
    assert!(run(&f, 7).await.decisions.is_empty());
    f.with(|w| assert!(w.executed.is_empty()));
    // 10:40: the window is open, the signal persisted, the engine acts.
    let r = run(&f, 40).await;
    assert_eq!(codes(&r), vec!["taken:acted"]);
    assert!(r.decisions[0].warning.is_none());
    f.with(|w| assert_eq!(w.executed, vec!["restart dev/web"]));
}

#[tokio::test]
async fn enforce_mode_acts_inside_an_open_window() {
    let f = fixture(live());
    with_window(&f, mw::Mode::Enforce, "09:00", 180);
    run(&f, 0).await;
    assert_eq!(codes(&run(&f, 6).await), vec!["taken:acted"]);
}

#[tokio::test]
async fn a_window_scoped_elsewhere_does_not_hold_the_action() {
    let f = fixture(live());
    f.with(|w| {
        w.window_mode = mw::Mode::Enforce;
        w.windows = vec![window(
            "prod-only",
            "23:00",
            30,
            mw::Scope {
                namespaces: vec!["prod".into()],
                ..Default::default()
            },
        )];
    });
    run(&f, 0).await;
    assert_eq!(codes(&run(&f, 6).await), vec!["taken:acted"]);
}

#[tokio::test]
async fn a_window_scoped_by_label_holds_only_machines_with_that_label() {
    let f = fixture(live());
    f.with(|w| {
        w.window_mode = mw::Mode::Enforce;
        w.windows = vec![window(
            "db",
            "23:00",
            30,
            mw::Scope {
                labels: [("tier".to_string(), "db".to_string())].into(),
                ..Default::default()
            },
        )];
        let mut db = sig("dev", "db1", "Running", 20);
        db.labels = [("tier".to_string(), "db".to_string())].into();
        w.signals.push(db);
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["taken:acted", "deferred:outside_window"]);
    f.with(|w| assert_eq!(w.executed, vec!["restart dev/web"]));
}

#[tokio::test]
async fn dry_run_and_preview_record_what_they_would_defer() {
    let f = fixture(Config {
        dry_run: true,
        ..live()
    });
    with_window(&f, mw::Mode::Enforce, "11:00", 60);
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["deferred:outside_window"]);
    assert!(r.decisions[0].dry_run);
    assert!(r.decisions[0].detail.starts_with("Would be deferred"));
    f.with(|w| assert!(w.state.done.is_empty() && w.executed.is_empty()));
    // Preview, even with the engine off.
    let f = fixture(Config::default());
    with_window(&f, mw::Mode::Enforce, "11:00", 60);
    f.with(|w| {
        w.state
            .first_seen
            .insert("heal|dev/web".into(), stamp(t0()))
    });
    let r = tick(&f, mins(6), Mode::Preview).await.unwrap();
    assert_eq!(codes(&r), vec!["deferred:outside_window"]);
    f.with(|w| assert!(w.executed.is_empty()));
}

#[tokio::test]
async fn unreadable_windows_defer_in_enforce_mode_and_never_block_in_advisory_mode() {
    let f = fixture(live());
    with_window(&f, mw::Mode::Enforce, "09:00", 180);
    f.with(|w| w.window_error = true);
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(codes(&r), vec!["deferred:window_unreadable"]);
    f.with(|w| assert_eq!(w.state.consecutive_failures, 0));
    f.with(|w| w.window_mode = mw::Mode::Advisory);
    assert_eq!(codes(&run(&f, 40).await), vec!["taken:acted"]);
}

#[tokio::test]
async fn notify_and_approval_proposals_are_not_held_back_by_a_window() {
    let f = fixture(live());
    with_window(&f, mw::Mode::Enforce, "11:00", 60);
    f.with(|w| {
        w.rules = vec![rule("tell", Action::Notify { message: None })];
    });
    run(&f, 0).await;
    assert_eq!(codes(&run(&f, 6).await), vec!["taken:acted"]);
    let f = fixture(live());
    with_window(&f, mw::Mode::Enforce, "11:00", 60);
    f.with(|w| w.rules[0].approval_required = true);
    run(&f, 0).await;
    assert_eq!(codes(&run(&f, 6).await), vec!["proposed:approval"]);
    f.with(|w| assert!(w.window_calls.is_empty()));
}

#[test]
fn check_windows_uses_the_shared_evaluation() {
    let s = sig("dev", "web", "Running", 20);
    let w = window("sun", "11:00", 60, mw::Scope::default());
    assert_eq!(
        check_windows(&[], mw::Mode::Enforce, &s, t0()),
        WindowCheck::Allowed
    );
    assert_eq!(
        check_windows(std::slice::from_ref(&w), mw::Mode::Enforce, &s, mins(70)),
        WindowCheck::Allowed
    );
    assert!(matches!(
        check_windows(std::slice::from_ref(&w), mw::Mode::Enforce, &s, t0()),
        WindowCheck::Outside { enforce: true, .. }
    ));
    assert!(matches!(
        check_windows(&[w], mw::Mode::Advisory, &s, t0()),
        WindowCheck::Outside { enforce: false, .. }
    ));
}

// ── Per-rule limits ────────────────────────────────────────────────

#[tokio::test]
async fn a_rule_can_cap_its_own_actions_per_hour() {
    let f = fixture(Config {
        max_concurrent: 10,
        ..live()
    });
    f.with(|w| {
        w.rules[0].max_per_hour = Some(1);
        w.rules.push(rule("other", Action::Restart));
        w.signals.push(sig("dev", "api", "Running", 20));
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    // heal: web acts, api is held by heal's cap. other: web is in cooldown, api acts.
    assert_eq!(
        codes(&r),
        vec![
            "taken:acted",
            "skipped:rate_rule",
            "skipped:cooldown",
            "taken:acted"
        ]
    );
    // An hour later the cap is free again.
    let r = run(&f, 70).await;
    assert!(codes(&r).contains(&"taken:acted".to_string()));
}

#[tokio::test]
async fn a_rule_cooldown_overrides_the_global_one() {
    let f = fixture(Config {
        cooldown_secs: 600,
        breaker_failures: 10,
        ..live()
    });
    f.with(|w| w.rules[0].cooldown_secs = Some(7200));
    run(&f, 0).await;
    run(&f, 6).await;
    let r = run(&f, 30).await; // past the global 600 s, inside the rule's 7200 s
    assert!(codes(&r).contains(&"skipped:cooldown".to_string()));
    f.with(|w| assert_eq!(w.executed.len(), 1));
}

#[tokio::test]
async fn a_rule_breaker_switches_only_that_rule_off() {
    let f = fixture(Config {
        breaker_failures: 5,
        max_concurrent: 10,
        cooldown_secs: 60,
        ..live()
    });
    f.with(|w| {
        w.rules[0].breaker_failures = Some(1);
        w.fail_execute = true;
        w.signals.push(sig("dev", "api", "Running", 20));
    });
    run(&f, 0).await;
    let r = run(&f, 6).await;
    assert_eq!(
        codes(&r),
        vec!["failed:action_failed", "engine:rule_breaker"]
    );
    f.with(|w| {
        assert_eq!(w.executed.len(), 1); // the rule did not go on to the second machine
        assert!(w.cfg.enabled, "the engine keeps running");
        assert!(!w.rules[0].enabled);
        assert_eq!(
            w.state.consecutive_failures, 1,
            "the global count still counts it"
        );
        assert!(w.state.rule_failures.is_empty());
    });
    // Off rules do not run.
    assert!(run(&f, 20).await.decisions.is_empty());
}

#[tokio::test]
async fn a_rule_breaker_also_counts_an_action_that_did_not_help() {
    let f = fixture(Config {
        breaker_failures: 5,
        ..live()
    });
    f.with(|w| w.rules[0].breaker_failures = Some(1));
    run(&f, 0).await;
    run(&f, 6).await;
    // verify_after_secs is 600: the signal is still there at 17 minutes.
    let r = run(&f, 17).await;
    assert_eq!(
        codes(&r),
        vec!["failed:no_improvement", "engine:rule_breaker"]
    );
    f.with(|w| {
        assert!(w.cfg.enabled);
        assert!(!w.rules[0].enabled);
    });
}

#[test]
fn the_per_rule_limits_are_validated_and_optional() {
    let base = rule("good", Action::Restart);
    assert!(base.validate().is_ok());
    for bad in [0, 101] {
        let mut r = base.clone();
        r.max_per_hour = Some(bad);
        assert!(r.validate().unwrap_err().contains("max_per_hour"));
        let mut r = base.clone();
        r.breaker_failures = Some(bad);
        assert!(r.validate().unwrap_err().contains("breaker_failures"));
    }
    let mut r = base;
    r.max_per_hour = Some(3);
    r.breaker_failures = Some(2);
    r.cooldown_secs = Some(60);
    assert!(r.validate().is_ok());
}

#[test]
fn a_stored_rule_without_the_new_fields_still_parses_with_unchanged_behaviour() {
    let r = parse(json!({
        "name": "old", "trigger": {"kind": "health_below", "score": 40, "for_minutes": 10},
        "action": {"kind": "restart"}
    }))
    .unwrap();
    assert_eq!((r.max_per_hour, r.breaker_failures), (None, None));
    let v = serde_json::to_value(&r).unwrap();
    assert!(v.get("max_per_hour").is_none() && v.get("breaker_failures").is_none());
}

#[tokio::test]
async fn status_shows_the_per_rule_fields() {
    let f = fixture(live());
    f.with(|w| {
        w.rules[0].max_per_hour = Some(2);
        w.rules[0].breaker_failures = Some(3);
    });
    let v = status(&f, mins(1)).await.unwrap();
    assert_eq!(v["rules"][0]["max_per_hour"], 2);
    assert_eq!(v["rules"][0]["breaker_failures"], 3);
    assert_eq!(v["rules"][0]["failures_in_a_row"], 0);
}
