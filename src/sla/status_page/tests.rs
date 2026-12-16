use super::*;
use crate::timeline::testutil::{m, state};
use crate::timeline::{Body, Chunk, Entry};

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn machine(ns: &str, name: &str) -> Source {
    Source {
        kind: "machine".into(),
        namespace: ns.into(),
        name: name.into(),
    }
}

fn comp(name: &str, source: Source) -> ComponentInput {
    ComponentInput {
        id: String::new(),
        name: name.into(),
        source,
        expose_source: false,
    }
}

fn input() -> EditInput {
    EditInput {
        title: "Acme status".into(),
        description: "Live status of Acme services".into(),
        components: vec![
            comp("Website", machine("prod-internal", "web-7f3a")),
            comp(
                "Database",
                Source {
                    kind: "group".into(),
                    namespace: String::new(),
                    name: "dbs".into(),
                },
            ),
        ],
        incidents: vec![],
    }
}

fn page() -> StatusPage {
    apply_edit(&StatusPage::default(), input(), "alice", now()).unwrap()
}

fn err(r: Result<StatusPage, PageError>) -> String {
    r.unwrap_err().to_string()
}

#[test]
fn a_new_page_is_off_and_ids_come_from_names() {
    let p = page();
    assert!(!p.enabled);
    assert_eq!(p.revision, 1);
    assert_eq!(p.components[0].id, "website");
    assert_eq!(p.components[1].id, "database");
    assert_eq!(p.updated_by, "alice");
}

#[test]
fn bad_input_is_refused() {
    let base = || input();
    let mut i = base();
    i.title = "  ".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("title"));
    let mut i = base();
    i.title = "a\u{0}b".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("control"));
    let mut i = base();
    i.description = "x\u{202e}y".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("hidden"));
    let mut i = base();
    i.components[1].name = "website".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("Two components"));
    let mut i = base();
    i.components[0].source.kind = "url".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("source"));
    let mut i = base();
    i.components[0].source.name = "Bad Name".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("not a valid"));
    let mut i = base();
    i.components[1].source.namespace = "ns".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("namespace"));
    let mut i = base();
    i.components[0].source.namespace = String::new();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("namespace"));
    let mut i = base();
    i.components[0].id = "Bad Id".into();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("component id"));
    let mut i = base();
    i.title = "x".repeat(81);
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("at most 80"));
    let mut i = base();
    i.components = (0..51)
        .map(|n| comp(&format!("c{n}"), machine("p", "w")))
        .collect();
    assert!(err(apply_edit(&StatusPage::default(), i, "a", now())).contains("At most 50"));
}

#[test]
fn incidents_are_validated_and_stamped_by_the_server() {
    let mut i = input();
    i.incidents = vec![IncidentInput {
        id: String::new(),
        title: "Slow site".into(),
        body: "We are looking into it.\nMore soon.".into(),
        status: "investigating".into(),
        component_ids: vec!["website".into()],
    }];
    let p = apply_edit(&StatusPage::default(), i.clone(), "alice", now()).unwrap();
    let inc = &p.incidents[0];
    assert_eq!(inc.created_by, "alice");
    assert_eq!(inc.updated_by, "alice");
    assert!(inc.id.starts_with("inc-"));

    // Saving it again unchanged keeps the stamps; changing it re-stamps updated, not created.
    let mut again = i.clone();
    again.incidents[0].id = inc.id.clone();
    let later = now() + Duration::hours(1);
    let p2 = apply_edit(&p, again.clone(), "bob", later).unwrap();
    assert_eq!(p2.incidents[0].updated_by, "alice");
    assert_eq!(p2.incidents[0].updated_at, inc.updated_at);
    again.incidents[0].status = "resolved".into();
    let p3 = apply_edit(&p2, again, "bob", later).unwrap();
    assert_eq!(p3.incidents[0].created_by, "alice");
    assert_eq!(p3.incidents[0].updated_by, "bob");
    assert_ne!(p3.incidents[0].updated_at, inc.updated_at);

    let mut bad = i.clone();
    bad.incidents[0].status = "fine".into();
    assert!(err(apply_edit(&StatusPage::default(), bad, "a", now())).contains("status"));
    let mut bad = i.clone();
    bad.incidents[0].component_ids = vec!["nope".into()];
    assert!(err(apply_edit(&StatusPage::default(), bad, "a", now())).contains("unknown component"));
    let mut bad = i;
    bad.incidents[0].title = String::new();
    assert!(err(apply_edit(&StatusPage::default(), bad, "a", now())).contains("title"));
}

#[test]
fn an_edit_keeps_overrides_and_publication_and_cannot_forge_them() {
    let mut p = page();
    p = set_override(
        &p,
        "website",
        "maintenance",
        "planned",
        None,
        "alice",
        now(),
    )
    .unwrap();
    p.enabled = true;
    p.published_by = "root".into();
    let q = apply_edit(&p, input(), "bob", now() + Duration::minutes(5)).unwrap();
    assert!(q.enabled);
    assert_eq!(q.published_by, "root");
    let o = q.components[0].manual.as_ref().unwrap();
    assert_eq!((o.by.as_str(), o.status.as_str()), ("alice", "maintenance"));
    // The input type has no override or enabled field at all; JSON that carries them is ignored.
    let i: EditInput = serde_json::from_value(serde_json::json!({
        "title": "T", "enabled": true,
        "components": [{"name": "W", "source": {"kind":"machine","namespace":"p","name":"w"},
            "override": {"status":"operational","reason":"x","by":"mallory","at":"2020-01-01T00:00:00Z"}}]
    }))
    .unwrap();
    let forged = apply_edit(&StatusPage::default(), i, "bob", now()).unwrap();
    assert!(!forged.enabled);
    assert!(forged.components[0].manual.is_none());
    // Removing a component drops its override with it.
    let mut one = input();
    one.components.remove(0);
    let r = apply_edit(&p, one, "bob", now()).unwrap();
    assert_eq!(r.components.len(), 1);
}

#[test]
fn overrides_record_who_and_when_and_expire() {
    let p = page();
    let o = set_override(
        &p,
        "website",
        "major_outage",
        "DB failed over",
        Some(30),
        "alice",
        now(),
    )
    .unwrap();
    let ov = o.components[0].manual.as_ref().unwrap();
    assert_eq!(ov.by, "alice");
    assert_eq!(ov.at, "2026-12-20T10:00:00Z");
    assert_eq!(ov.expires_at.as_deref(), Some("2026-12-20T10:30:00Z"));
    assert_eq!(o.revision, p.revision + 1);

    let derived = BTreeMap::from([(
        "website".to_string(),
        Derived {
            status: "operational",
            since: Some(1),
        },
    )]);
    let (s, at) = effective(
        &o.components[0],
        derived.get("website"),
        now() + Duration::minutes(10),
    );
    assert_eq!(
        (s.as_str(), at.as_deref()),
        ("major_outage", Some("2026-12-20T10:00:00Z"))
    );
    let (s, _) = effective(
        &o.components[0],
        derived.get("website"),
        now() + Duration::minutes(31),
    );
    assert_eq!(s, "operational", "an expired override no longer applies");

    assert!(err(set_override(&p, "website", "great", "x", None, "a", now())).contains("status"));
    assert!(
        err(set_override(
            &p,
            "website",
            "maintenance",
            " ",
            None,
            "a",
            now()
        ))
        .contains("why")
    );
    assert!(
        err(set_override(
            &p,
            "nope",
            "maintenance",
            "x",
            None,
            "a",
            now()
        ))
        .contains("No component")
    );
    assert!(
        err(set_override(
            &p,
            "website",
            "maintenance",
            "x",
            Some(0),
            "a",
            now()
        ))
        .contains("minutes")
    );
    assert!(
        err(set_override(
            &p,
            "website",
            "maintenance",
            "x",
            Some(1_000_000),
            "a",
            now()
        ))
        .contains("minutes")
    );

    let c = clear_override(&o, "website", "bob", now()).unwrap();
    assert!(c.components[0].manual.is_none());
    assert!(err(clear_override(&c, "website", "bob", now())).contains("no manual override"));
}

#[test]
fn publishing_needs_the_hash_the_title_and_a_component() {
    let p = page();
    let h = config_hash(&p);
    assert!(err(publish(&p, &h, "wrong", "root", now())).contains("Type the page title"));
    assert!(err(publish(&p, "deadbeef", "Acme status", "root", now())).contains("preview"));
    let empty = apply_edit(
        &StatusPage::default(),
        EditInput {
            title: "T".into(),
            ..Default::default()
        },
        "a",
        now(),
    )
    .unwrap();
    assert!(
        err(publish(&empty, &config_hash(&empty), "T", "root", now())).contains("at least one")
    );

    let live = publish(&p, &h, "Acme status", "root", now()).unwrap();
    assert!(live.enabled);
    assert_eq!(live.published_by, "root");
    assert_eq!(live.published_at, "2026-12-20T10:00:00Z");
    // The hash covers what is published, not who published it.
    assert_eq!(config_hash(&live), h);
    assert!(matches!(
        publish(&live, &h, "Acme status", "root", now()),
        Err(PageError::Conflict(_))
    ));
    // An edit after the preview changes the hash, so the old one no longer publishes.
    let mut i = input();
    i.description = "changed".into();
    let edited = apply_edit(&p, i, "alice", now()).unwrap();
    assert_ne!(config_hash(&edited), h);
    assert!(matches!(
        publish(&edited, &h, "Acme status", "root", now()),
        Err(PageError::Conflict(_))
    ));
    let off = unpublish(&live, "root", now()).unwrap();
    assert!(!off.enabled);
    assert!(matches!(
        unpublish(&off, "root", now()),
        Err(PageError::Conflict(_))
    ));
}

fn derived_all(status: &'static str) -> BTreeMap<String, Derived> {
    ["website", "database"]
        .into_iter()
        .map(|id| {
            (
                id.to_string(),
                Derived {
                    status,
                    since: Some(now().timestamp() - 600),
                },
            )
        })
        .collect()
}

#[test]
fn the_public_page_holds_only_what_the_admin_published() {
    let mut i = input();
    i.incidents = vec![IncidentInput {
        id: String::new(),
        title: "Slow site".into(),
        body: "Looking into it".into(),
        status: "investigating".into(),
        component_ids: vec!["website".into()],
    }];
    let mut p = apply_edit(&StatusPage::default(), i, "alice-admin", now()).unwrap();
    p = set_override(
        &p,
        "database",
        "degraded",
        "secret-reason-xyz",
        None,
        "carol-admin",
        now(),
    )
    .unwrap();
    let json =
        serde_json::to_string(&build_public(&p, &derived_all("operational"), now())).unwrap();
    for secret in [
        "prod-internal",
        "web-7f3a",
        "dbs",
        "alice-admin",
        "carol-admin",
        "secret-reason-xyz",
        "machine",
        "group",
        "namespace",
        "reason",
        "expiresAt",
        "componentIds",
        "revision",
    ] {
        assert!(!json.contains(secret), "{secret} leaked: {json}");
    }
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    let keys = |x: &serde_json::Value| -> Vec<String> {
        let mut k: Vec<String> = x.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(&v),
        [
            "components",
            "description",
            "generatedAt",
            "incidents",
            "overall",
            "title"
        ]
    );
    assert_eq!(keys(&v["components"][0]), ["lastUpdate", "name", "status"]);
    assert_eq!(
        keys(&v["incidents"][0]),
        ["components", "status", "text", "title", "updatedAt"]
    );
    // The override shows as the database's status; the website follows the recording.
    assert_eq!(v["components"][1]["status"], "degraded");
    assert_eq!(v["components"][0]["status"], "operational");
    assert_eq!(v["incidents"][0]["components"][0], "Website");
    assert_eq!(v["overall"], "degraded");
}

#[test]
fn a_source_is_shown_only_when_chosen_and_never_with_its_namespace() {
    let mut i = input();
    i.components[0].expose_source = true;
    let p = apply_edit(&StatusPage::default(), i, "a", now()).unwrap();
    let json =
        serde_json::to_string(&build_public(&p, &derived_all("operational"), now())).unwrap();
    assert!(json.contains("machine web-7f3a"), "{json}");
    assert!(!json.contains("prod-internal"), "{json}");
    assert!(!json.contains("dbs"), "{json}");
}

#[test]
fn nothing_the_admin_types_can_inject_html() {
    let evil = "<script>alert(1)</script>\"><img src=x onerror=alert(2)>'`&";
    let mut i = input();
    i.title = "T<script>alert(1)</script>".into();
    i.description = evil.into();
    i.components[0].name = "<b onmouseover=x>Site</b>".into();
    i.components[0].id = "website".into();
    i.components[0].expose_source = true;
    i.incidents = vec![IncidentInput {
        id: String::new(),
        title: evil.into(),
        body: format!("line1\n{evil}"),
        status: "identified".into(),
        component_ids: vec!["website".into()],
    }];
    let p = apply_edit(&StatusPage::default(), i, "a", now()).unwrap();
    let html = render_html(&build_public(&p, &derived_all("major_outage"), now()));
    // Only the page's own <style> and structural tags exist: no <script>, no <img>, no <b>.
    assert!(!html.contains("<script"));
    assert!(!html.contains("<img"));
    assert!(!html.contains("<b "));
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(html.contains("&quot;&gt;&lt;img src=x onerror=alert(2)&gt;&#39;&#96;&amp;"));
    assert_eq!(html.matches("<style>").count(), 1);
    assert!(!html.contains("<a "), "no links are ever produced");
    assert!(!html.contains("http"), "no URL is produced");
}

#[test]
fn escape_covers_every_html_special() {
    assert_eq!(escape("<>&\"'`"), "&lt;&gt;&amp;&quot;&#39;&#96;");
    assert_eq!(escape("plain é 日本"), "plain é 日本");
}

#[test]
fn resolved_incidents_leave_the_page_after_a_week() {
    let mut i = input();
    i.incidents = vec![
        IncidentInput {
            title: "Old".into(),
            status: "resolved".into(),
            ..Default::default()
        },
        IncidentInput {
            title: "Open".into(),
            status: "monitoring".into(),
            ..Default::default()
        },
    ];
    let p = apply_edit(&StatusPage::default(), i, "a", now()).unwrap();
    let soon = build_public(&p, &derived_all("operational"), now() + Duration::days(1));
    assert_eq!(soon.incidents.len(), 2);
    let late = build_public(&p, &derived_all("operational"), now() + Duration::days(8));
    assert_eq!(late.incidents.len(), 1);
    assert_eq!(late.incidents[0].title, "Open");
}

fn frames(entries: Vec<(i64, Vec<crate::timeline::MachineRec>)>) -> Vec<Chunk> {
    vec![Chunk {
        seq: 1,
        entries: entries
            .into_iter()
            .map(|(t, ms)| Entry {
                t,
                iv: 300,
                body: Body::Full(state(ms, vec![])),
                events: vec![],
                events_ok: true,
            })
            .collect(),
    }]
}

#[test]
fn status_follows_the_latest_frame_and_remembers_when_it_changed() {
    let now_t = 10_000;
    let members = BTreeMap::from([
        ("one".to_string(), BTreeSet::from(["prod/a".to_string()])),
        (
            "many".to_string(),
            BTreeSet::from(["prod/a".to_string(), "prod/b".to_string()]),
        ),
        (
            "none".to_string(),
            BTreeSet::from(["prod/gone".to_string()]),
        ),
    ]);
    let chunks = frames(vec![
        (9_000, vec![m("a", "Running", "n"), m("b", "Running", "n")]),
        (9_300, vec![m("a", "Running", "n"), m("b", "Running", "n")]),
        (9_600, vec![m("a", "Running", "n"), m("b", "Failed", "n")]),
        (9_900, vec![m("a", "Running", "n"), m("b", "Failed", "n")]),
    ]);
    let d = derive(&chunks, now_t, &members);
    assert_eq!(
        d["one"],
        Derived {
            status: "operational",
            since: Some(9_000)
        }
    );
    assert_eq!(
        d["many"],
        Derived {
            status: "partial_outage",
            since: Some(9_600)
        }
    );
    assert_eq!(d["none"].status, "unknown");
}

#[test]
fn a_stale_or_missing_recording_is_unknown_never_operational() {
    let members = BTreeMap::from([("c".to_string(), BTreeSet::from(["prod/a".to_string()]))]);
    let chunks = frames(vec![(1_000, vec![m("a", "Running", "n")])]);
    let d = derive(&chunks, 1_000 + 601, &members);
    assert_eq!(d["c"].status, "unknown");
    assert_eq!(d["c"].since, Some(1_000));
    let d = derive(&chunks, 1_000 + 600, &members);
    assert_eq!(d["c"].status, "operational");
    let d = derive(&[], 5_000, &members);
    assert_eq!(
        d["c"],
        Derived {
            status: "unknown",
            since: None
        }
    );
    // A component with no derived entry at all is unknown on the public page too.
    let p = page();
    let public = build_public(&p, &BTreeMap::new(), now());
    assert!(public.components.iter().all(|c| c.status == "unknown"));
    assert_eq!(public.overall, "unknown");
}

#[test]
fn status_of_thresholds() {
    use Class::*;
    assert_eq!(status_of(&[]), "unknown");
    assert_eq!(status_of(&[Excluded]), "unknown");
    assert_eq!(status_of(&[Up, Excluded]), "operational");
    assert_eq!(status_of(&[Down]), "major_outage");
    assert_eq!(status_of(&[Up, Up, Up, Up, Down]), "degraded");
    assert_eq!(status_of(&[Up, Up, Down]), "partial_outage");
}

#[test]
fn the_throttle_caps_a_window_and_resets() {
    let t = Throttle::new(3, 10);
    assert!(t.check_at(100).is_ok());
    assert!(t.check_at(101).is_ok());
    assert!(t.check_at(102).is_ok());
    assert_eq!(t.check_at(103), Err(7));
    assert!(t.check_at(110).is_ok());
    assert!(t.check_at(0).is_ok(), "a clock that went back starts over");
}

#[test]
fn warnings_flag_addresses_and_internal_names_in_public_text() {
    let mut i = input();
    i.description = "Hosted on 10.1.2.3 in prod-internal".into();
    i.incidents = vec![IncidentInput {
        title: "web-7f3a is down".into(),
        body: "see db.default.svc".into(),
        status: "investigating".into(),
        ..Default::default()
    }];
    let p = apply_edit(&StatusPage::default(), i, "a", now()).unwrap();
    let w = leak_warnings(&p).join("\n");
    assert!(w.contains("IP address"), "{w}");
    assert!(w.contains("prod-internal"), "{w}");
    assert!(w.contains("web-7f3a"), "{w}");
    assert!(w.contains("internal cluster host"), "{w}");
    assert!(leak_warnings(&page()).is_empty());
    assert!(!has_ipv4("version 1.2.3"));
    assert!(has_ipv4("at 192.168.0.1."));
    assert!(!has_ipv4("999.1.1.1"));
}

#[test]
fn the_page_round_trips_through_its_configmap() {
    let p = page();
    assert_eq!(from_data(&to_data(&p)), Some(p));
    assert_eq!(from_data(&BTreeMap::new()), None);
}
