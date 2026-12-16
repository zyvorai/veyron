use super::*;
use crate::timeline::testutil::{m, state};
use crate::timeline::{Body, Entry};

const NOW: i64 = 1_800_000_000;
const IV: u32 = 300;

fn frame(t: i64, ms: Vec<MachineRec>) -> Entry {
    Entry {
        t,
        iv: IV,
        body: Body::Full(state(ms, vec![])),
        events: vec![],
        events_ok: true,
    }
}

/// One chunk with a frame every interval from `from` up to (not past) `to`.
fn chunk(from: i64, to: i64, f: impl Fn(i64) -> Vec<MachineRec>) -> Chunk {
    let mut entries = Vec::new();
    let mut t = from;
    while t <= to {
        entries.push(frame(t, f(t)));
        t += i64::from(IV);
    }
    Chunk { seq: 1, entries }
}

fn cfg() -> Config {
    Config::default()
}

fn report(chunks: &[Chunk], groups: &[GroupDef], tenants: &[TenantDef]) -> Report {
    build_report(
        chunks,
        &cfg(),
        NOW,
        groups,
        tenants,
        &Targets::default(),
        100,
    )
}

fn win<'a>(r: &'a Row, w: &str) -> &'a Score {
    &r.windows[w]
}

#[test]
fn an_always_running_machine_is_fully_available_with_full_coverage() {
    let c = chunk(NOW - 40 * 86_400, NOW, |_| vec![m("a", "Running", "n1")]);
    let r = report(&[c], &[], &[]);
    let s = win(&r.machines[0], "24h");
    assert_eq!(s.availability_pct, Some(100.0));
    assert_eq!(s.coverage_pct, 100.0);
    assert_eq!(s.status, "met");
    assert_eq!(s.down_seconds, 0);
    assert!(r.breaches.is_empty());
    // 30d is fully recorded here, so it carries no limitation note.
    assert!(!r.windows[2].history_limited);
}

#[test]
fn downtime_is_counted_from_frames_and_burns_the_error_budget() {
    // Down for exactly one hour (12 frames of 300 s) inside the last 24 hours.
    let down_from = NOW - 6 * 3600;
    let down_to = down_from + 3600;
    let c = chunk(NOW - 3 * 86_400, NOW, |t| {
        let phase = if (down_from..down_to).contains(&t) {
            "Failed"
        } else {
            "Running"
        };
        vec![m("a", phase, "n1")]
    });
    let r = report(&[c], &[], &[]);
    let s = win(&r.machines[0], "24h");
    assert_eq!(s.down_seconds, 3600);
    let a = s.availability_pct.unwrap();
    assert!((a - (100.0 - 100.0 / 24.0)).abs() < 0.01, "{a}");
    assert_eq!(s.status, "breached");
    // 99.9% of 24h allows 86.4 s down; 3600 s is 41.7x the budget.
    assert_eq!(s.allowed_down_seconds, Some(86));
    assert!(s.burn_rate.unwrap() > 40.0);
    assert!(s.error_budget_used_pct.unwrap() > 4000.0);
    assert_eq!(r.breaches.iter().filter(|b| b.window == "24h").count(), 1);
    // The same hour in 7 days of frames is a smaller share.
    assert!(win(&r.machines[0], "7d").availability_pct.unwrap() > a);
}

#[test]
fn a_gap_in_recording_is_no_data_not_up_and_not_down() {
    // Frames for the first 12 hours of the 24h window, then silence until now.
    let start = NOW - 86_400;
    let c = chunk(start, start + 12 * 3600, |_| vec![m("a", "Running", "n1")]);
    let r = report(&[c], &[], &[]);
    let s = win(&r.machines[0], "24h");
    assert!((s.coverage_pct - 50.0).abs() < 1.0, "{}", s.coverage_pct);
    assert_eq!(s.down_seconds, 0, "the silence must not count as down");
    assert!(s.up_seconds <= 12 * 3600 + 2 * 300, "{}", s.up_seconds);
    assert_eq!(s.availability_pct, Some(100.0));
    assert!(r.recorder.summary.contains("No frame for"));
}

#[test]
fn a_gap_in_the_middle_is_not_filled_in() {
    let start = NOW - 86_400;
    let mut entries = chunk(start, start + 6 * 3600, |_| vec![m("a", "Running", "n1")]).entries;
    // Recorder down for 12 hours, back for the last 6 (the machine is Failed when it returns).
    entries.extend(chunk(NOW - 6 * 3600, NOW, |_| vec![m("a", "Failed", "n1")]).entries);
    let r = report(&[Chunk { seq: 1, entries }], &[], &[]);
    let s = win(&r.machines[0], "24h");
    assert!(
        s.coverage_pct > 45.0 && s.coverage_pct < 55.0,
        "{}",
        s.coverage_pct
    );
    assert!(s.up_seconds <= 6 * 3600 + 600 && s.up_seconds >= 6 * 3600 - 600);
    assert!(s.down_seconds <= 6 * 3600 + 600 && s.down_seconds >= 6 * 3600 - 600);
    assert_eq!(r.windows[0].gap_count, 1);
}

#[test]
fn a_window_longer_than_the_recording_says_so() {
    // Two days recorded: 24h is complete, 7d and 30d are not.
    let c = chunk(NOW - 2 * 86_400, NOW, |_| vec![m("a", "Running", "n1")]);
    let r = report(&[c], &[], &[]);
    assert!(!r.windows[0].history_limited);
    assert!(r.windows[0].note.is_none());
    assert!(r.windows[1].history_limited);
    assert!(r.windows[2].history_limited);
    let n = r.windows[2].note.as_deref().unwrap();
    assert!(n.contains("30 days") && n.contains("2 days"), "{n}");
    // 30d coverage is about 2/30.
    let s = win(&r.machines[0], "30d");
    assert!(
        s.coverage_pct > 6.0 && s.coverage_pct < 7.5,
        "{}",
        s.coverage_pct
    );
    assert_eq!(s.status, "low_coverage");
    assert!(r.notes.iter().any(|n| n.starts_with("30d:")));
}

#[test]
fn low_coverage_is_never_judged() {
    // Down the whole time recorded, but only 6 hours of 24 are covered.
    let c = chunk(NOW - 6 * 3600, NOW, |_| vec![m("a", "Failed", "n1")]);
    let r = report(&[c], &[], &[]);
    let s = win(&r.machines[0], "24h");
    assert_eq!(s.availability_pct, Some(0.0));
    assert_eq!(s.status, "low_coverage");
    assert!(
        r.breaches.is_empty(),
        "a low-coverage figure is not a breach"
    );
}

#[test]
fn nothing_recorded_is_no_data() {
    let r = report(&[], &[], &[]);
    assert!(r.machines.is_empty());
    assert!(
        r.windows
            .iter()
            .all(|w| w.coverage_pct == 0.0 && w.history_limited)
    );
    assert!(
        r.windows[0]
            .note
            .as_deref()
            .unwrap()
            .contains("Nothing has been recorded")
    );
    let s = score(&Acc::default(), 0, 86_400, 99.9);
    assert_eq!(s.status, "no_data");
    assert_eq!(s.availability_pct, None);
}

#[test]
fn stopped_machines_are_excluded_and_a_failed_condition_is_down() {
    let mut sick = m("sick", "Running", "n1");
    sick.conds = "Available=True,Ready=False".into();
    let c = chunk(NOW - 2 * 86_400, NOW, |_| {
        vec![
            m("off", "Stopped", "n1"),
            m("paused", "Paused", "n1"),
            sick.clone(),
        ]
    });
    let r = report(&[c], &[], &[]);
    let by = |n: &str| r.machines.iter().find(|x| x.name == n).unwrap();
    let off = win(by("off"), "24h");
    assert_eq!(off.availability_pct, None);
    assert_eq!(off.status, "no_data");
    assert!(off.excluded_seconds > 80_000);
    assert_eq!(win(by("paused"), "24h").availability_pct, None);
    assert_eq!(win(by("sick"), "24h").availability_pct, Some(0.0));
    assert_eq!(win(by("sick"), "24h").status, "breached");
}

#[test]
fn conditions_are_matched_whole() {
    assert!(condition_failed("Available=True,Ready=False"));
    assert!(condition_failed("Available=False"));
    assert!(!condition_failed("Ready=True,NotReady=False"));
    assert!(!condition_failed(""));
}

#[test]
fn groups_and_tenants_add_up_their_machines_and_use_their_own_target() {
    let c = chunk(NOW - 3 * 86_400, NOW, |t| {
        let b_phase = if t >= NOW - 4 * 3600 {
            "Failed"
        } else {
            "Running"
        };
        vec![
            MachineRec {
                ns: "prod".into(),
                ..m("a", "Running", "n1")
            },
            MachineRec {
                ns: "prod".into(),
                ..m("b", b_phase, "n1")
            },
            MachineRec {
                ns: "dev".into(),
                ..m("c", "Running", "n1")
            },
        ]
    });
    let groups = [GroupDef {
        name: "web".into(),
        members: ["prod/a".to_string(), "prod/b".to_string()].into(),
    }];
    let tenants = [
        TenantDef {
            id: "acme".into(),
            namespaces: vec!["prod".into()],
        },
        TenantDef {
            id: "lab".into(),
            namespaces: vec!["dev".into()],
        },
    ];
    let mut targets = Targets::default();
    targets.groups.insert("web".into(), 99.0);
    let r = build_report(&[c], &cfg(), NOW, &groups, &tenants, &targets, 100);
    let g = win(&r.groups[0], "24h");
    assert_eq!(r.groups[0].machines, 2);
    assert_eq!(g.target_pct, 99.0);
    // One of two machines down 4h of 24: 2h-equivalent down in 48 machine-hours.
    let expect = 100.0 - (4.0 / 48.0 * 100.0);
    assert!(
        (g.availability_pct.unwrap() - expect).abs() < 0.1,
        "{:?}",
        g.availability_pct
    );
    assert_eq!(g.status, "breached");
    let acme = r.tenants.iter().find(|t| t.name == "acme").unwrap();
    let lab = r.tenants.iter().find(|t| t.name == "lab").unwrap();
    assert_eq!(acme.machines, 2);
    assert_eq!(win(lab, "24h").availability_pct, Some(100.0));
    assert_eq!(win(lab, "24h").status, "met");
    // Breach list: the group, the tenant and machine b, worst burn first.
    let names: Vec<_> = r
        .breaches
        .iter()
        .filter(|b| b.window == "24h")
        .map(|b| b.name.as_str())
        .collect();
    assert!(
        names.contains(&"web") && names.contains(&"acme") && names.contains(&"prod/b"),
        "{names:?}"
    );
    assert!(!names.contains(&"lab"));
    let burns: Vec<_> = r.breaches.iter().map(|b| b.burn_rate.unwrap()).collect();
    assert!(burns.windows(2).all(|w| w[0] >= w[1]));
}

#[test]
fn status_follows_the_slo_page_thresholds() {
    let up = |up, down| Acc {
        up,
        down,
        excluded: 0,
    };
    // Exactly on target is met.
    assert_eq!(score(&up(999, 1), 86_400, 86_400, 99.9).status, "met");
    // Below target but at least 99%: at risk.
    assert_eq!(score(&up(995, 5), 86_400, 86_400, 99.9).status, "at_risk");
    // Below 99%: breached.
    assert_eq!(score(&up(90, 10), 86_400, 86_400, 99.9).status, "breached");
}

#[test]
fn the_machine_list_is_capped_and_worst_first() {
    let c = chunk(NOW - 2 * 86_400, NOW, |_| {
        vec![
            m("good", "Running", "n1"),
            m("bad", "Failed", "n1"),
            m("ok", "Running", "n1"),
        ]
    });
    let r = build_report(&[c], &cfg(), NOW, &[], &[], &Targets::default(), 2);
    assert_eq!(r.machines_total, 3);
    assert!(r.machines_truncated);
    assert_eq!(r.machines.len(), 2);
    assert_eq!(r.machines[0].name, "bad");
}

#[test]
fn targets_are_validated_and_round_trip() {
    let mut t = Targets::default();
    assert!(t.validate().is_ok());
    t.groups.insert("web".into(), 99.95);
    t.tenants.insert("acme".into(), 99.5);
    assert!(t.validate().is_ok());
    assert_eq!(targets_from_data(&targets_to_data(&t)), Some(t.clone()));
    assert_eq!(t.for_group("web"), 99.95);
    assert_eq!(t.for_group("other"), DEFAULT_TARGET);
    for bad in [100.0, 50.0, 0.0, -1.0, f64::NAN, f64::INFINITY] {
        let x = Targets {
            default: bad,
            ..Targets::default()
        };
        assert!(x.validate().is_err(), "{bad}");
    }
    let mut x = Targets::default();
    x.groups.insert("Bad Name".into(), 99.0);
    assert!(x.validate().is_err());
    let mut x = Targets::default();
    x.groups.insert("web".into(), 100.0);
    assert!(x.validate().is_err());
    assert_eq!(targets_from_data(&BTreeMap::new()), None);
}
