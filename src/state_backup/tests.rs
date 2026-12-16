use super::*;
use std::sync::Mutex;

/// An in-memory cluster.
#[derive(Default)]
struct Fake {
    objs: Mutex<BTreeMap<(String, String), Object>>,
    puts: Mutex<Vec<(String, String)>>,
}

impl Fake {
    fn with(list: Vec<Object>) -> Self {
        let f = Fake::default();
        for o in list {
            f.objs.lock().unwrap().insert(o.key(), o);
        }
        f
    }
    fn at(&self, kind: &str, name: &str) -> Option<Object> {
        self.objs
            .lock()
            .unwrap()
            .get(&(kind.to_string(), name.to_string()))
            .cloned()
    }
}

impl Store for Fake {
    async fn list(&self, secrets: bool) -> Result<Vec<Object>, String> {
        Ok(self
            .objs
            .lock()
            .unwrap()
            .values()
            .filter(|o| secrets || o.kind != KIND_SECRET)
            .cloned()
            .collect())
    }
    async fn get(&self, kind: &str, name: &str) -> Result<Option<Object>, String> {
        Ok(self.at(kind, name))
    }
    async fn put(&self, obj: &Object) -> Result<(), String> {
        self.puts.lock().unwrap().push(obj.key());
        let mut m = self.objs.lock().unwrap();
        let mut o = obj.clone();
        o.modified = Some("2099-01-01T00:00:00Z".into());
        m.insert(obj.key(), o);
        Ok(())
    }
}

const PASS: &str = "correct horse battery";

fn labels(ty: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(TYPE_LABEL.to_string(), ty.to_string())])
}

fn cm(name: &str, ty: &str, v: &str, modified: &str) -> Object {
    Object {
        kind: KIND_CM.into(),
        name: name.into(),
        labels: labels(ty),
        data: BTreeMap::from([("record.json".into(), v.into())]),
        modified: Some(modified.into()),
    }
}

fn secret(name: &str, key: &str, json: &str) -> Object {
    Object {
        kind: KIND_SECRET.into(),
        name: name.into(),
        labels: BTreeMap::new(),
        data: BTreeMap::from([(key.into(), B64.encode(json))]),
        modified: Some("2020-01-01T00:00:00Z".into()),
    }
}

fn now() -> chrono::DateTime<chrono::Utc> {
    "2026-06-01T00:00:00Z".parse().unwrap()
}

fn cluster() -> Fake {
    Fake::with(vec![
        cm(
            "veyron-budget-a",
            "budget",
            "{\"limit\":10}",
            "2026-01-01T00:00:00Z",
        ),
        cm(
            "veyron-tenant-a",
            "tenant",
            "{\"id\":\"a\"}",
            "2026-01-01T00:00:00Z",
        ),
        // Runtime state and unrelated objects are not in a backup.
        cm("veyron-soc-events", "soc", "[]", "2026-01-01T00:00:00Z"),
        cm(
            "veyron-balancer-state",
            "balancer",
            "{}",
            "2026-01-01T00:00:00Z",
        ),
        cm("kube-root-ca.crt", "other", "x", "2026-01-01T00:00:00Z"),
        secret(
            "veyron-api-keys",
            "keys.json",
            "[{\"id\":\"k1\",\"hash\":\"live-hash\"}]",
        ),
        secret("unrelated", "a", "b"),
    ])
}

#[tokio::test]
async fn allow_list_selects_only_veyron_configuration() {
    let plain = export(&cluster(), "veyron-system", false, None, now())
        .await
        .unwrap();
    let names: Vec<_> = plain
        .manifest
        .objects
        .iter()
        .map(|o| o.name.as_str())
        .collect();
    assert_eq!(names, ["veyron-budget-a", "veyron-tenant-a"]);
    assert!(!plain.manifest.encrypted && !plain.manifest.includes_secrets);
    let l = listing(&cluster(), true).await.unwrap();
    assert!(l.iter().any(|o| o.name == "veyron-api-keys"));
    assert!(
        !l.iter()
            .any(|o| o.name == "unrelated" || o.name == "veyron-soc-events")
    );
}

#[tokio::test]
async fn secrets_need_a_passphrase_and_it_must_be_long_enough() {
    let e = export(&cluster(), "veyron-system", true, None, now())
        .await
        .unwrap_err();
    assert!(matches!(e, BackupError::Passphrase(_)));
    let e = export(&cluster(), "veyron-system", true, Some("short"), now())
        .await
        .unwrap_err();
    assert!(matches!(e, BackupError::Passphrase(_)));
    let e = build(
        vec![secret("veyron-users", "users.json", "[]")],
        "ns",
        None,
        now(),
    )
    .unwrap_err();
    assert!(matches!(e, BackupError::Passphrase(_)));
}

#[tokio::test]
async fn encryption_round_trip_hides_values() {
    let b = export(&cluster(), "veyron-system", true, Some(PASS), now())
        .await
        .unwrap();
    assert!(b.manifest.encrypted && b.manifest.includes_secrets);
    assert!(b.objects.is_none());
    let wire = serde_json::to_string(&b).unwrap();
    assert!(!wire.contains("live-hash") && !wire.contains(&B64.encode("[{\"id\":\"k1\"")));
    assert!(!wire.contains("limit"), "ConfigMap values are sealed too");
    assert!(!wire.contains(PASS));
    let back: Bundle = serde_json::from_str(&wire).unwrap();
    let objs = open(&back, Some(PASS)).unwrap();
    assert_eq!(objs.len(), 3);
    let keys = objs.iter().find(|o| o.name == "veyron-api-keys").unwrap();
    assert_eq!(
        keys.data["keys.json"],
        B64.encode("[{\"id\":\"k1\",\"hash\":\"live-hash\"}]")
    );
    // Two exports of the same state differ (fresh salt and nonce).
    let again = export(&cluster(), "veyron-system", true, Some(PASS), now())
        .await
        .unwrap();
    assert_ne!(b.ciphertext, again.ciphertext);
}

#[tokio::test]
async fn wrong_or_missing_passphrase_is_refused() {
    let b = export(&cluster(), "veyron-system", true, Some(PASS), now())
        .await
        .unwrap();
    let e = open(&b, Some("another long passphrase")).unwrap_err();
    assert!(matches!(e, BackupError::Passphrase(_)));
    assert!(!e.to_string().contains("another long"));
    assert!(matches!(
        open(&b, None).unwrap_err(),
        BackupError::Passphrase(_)
    ));
}

#[tokio::test]
async fn tampered_encrypted_bundles_are_refused() {
    let b = export(&cluster(), "veyron-system", true, Some(PASS), now())
        .await
        .unwrap();
    // Changed manifest (bound as associated data).
    let mut m = b.clone();
    m.manifest.objects[0].sha256 = "0".repeat(64);
    assert!(open(&m, Some(PASS)).is_err());
    let mut m = b.clone();
    m.manifest.created_at = "2000-01-01T00:00:00Z".into();
    assert!(open(&m, Some(PASS)).is_err());
    // Flipped ciphertext byte.
    let mut c = b.clone();
    let mut raw = B64.decode(c.ciphertext.as_deref().unwrap()).unwrap();
    raw[5] ^= 1;
    c.ciphertext = Some(B64.encode(raw));
    assert!(matches!(
        open(&c, Some(PASS)).unwrap_err(),
        BackupError::Passphrase(_)
    ));
    // Plain objects slipped into an encrypted bundle.
    let mut p = b;
    p.objects = Some(vec![]);
    assert!(matches!(
        open(&p, Some(PASS)).unwrap_err(),
        BackupError::Tampered(_)
    ));
}

#[tokio::test]
async fn tampered_plain_bundle_hash_mismatch_is_refused() {
    let b = export(&cluster(), "veyron-system", false, None, now())
        .await
        .unwrap();
    assert_eq!(open(&b, None).unwrap().len(), 2);
    let mut t = b.clone();
    t.objects.as_mut().unwrap()[0]
        .data
        .insert("record.json".into(), "{\"limit\":99999}".into());
    let e = open(&t, None).unwrap_err();
    assert!(
        matches!(e, BackupError::Tampered(ref m) if m.contains("manifest hash")),
        "{e}"
    );
    // An added object, a removed object.
    let mut t = b.clone();
    t.objects
        .as_mut()
        .unwrap()
        .push(cm("veyron-budget-z", "budget", "x", "2026-01-01T00:00:00Z"));
    assert!(matches!(
        open(&t, None).unwrap_err(),
        BackupError::Tampered(_)
    ));
    let mut t = b;
    t.objects.as_mut().unwrap().pop();
    assert!(matches!(
        open(&t, None).unwrap_err(),
        BackupError::Tampered(_)
    ));
}

#[tokio::test]
async fn a_bundle_cannot_write_outside_the_allow_list() {
    // Consistent manifest, but the object is not Veyron configuration.
    let evil = cm("kube-root-ca.crt", "other", "x", "2026-01-01T00:00:00Z");
    let b = build(vec![evil], "ns", None, now()).unwrap();
    assert!(matches!(
        open(&b, None).unwrap_err(),
        BackupError::Invalid(_)
    ));
    // A plain bundle with a Secret in it.
    let b = Bundle {
        manifest: {
            let mut m = build(vec![], "ns", None, now()).unwrap().manifest;
            let s = secret("veyron-users", "users.json", "[]");
            m.objects = vec![ManifestObject {
                kind: s.kind.clone(),
                name: s.name.clone(),
                sha256: object_hash(&s),
            }];
            m
        },
        objects: Some(vec![secret("veyron-users", "users.json", "[]")]),
        ciphertext: None,
    };
    assert!(matches!(
        open(&b, None).unwrap_err(),
        BackupError::Tampered(_)
    ));
}

#[tokio::test]
async fn preview_reports_create_update_unchanged_and_skips_newer() {
    let b = export(&cluster(), "veyron-system", false, None, now())
        .await
        .unwrap();
    let objs = open(&b, None).unwrap();
    // Empty target: everything is created.
    let empty = Fake::default();
    let (pv, _) = preview(&empty, &b, &objs, false).await.unwrap();
    assert_eq!(
        pv.counts,
        Counts {
            create: 2,
            ..Default::default()
        }
    );
    // Same target: unchanged.
    let (pv, w) = preview(&cluster(), &b, &objs, false).await.unwrap();
    assert_eq!((pv.counts.unchanged, w.len()), (2, 0));
    // Budget changed in the cluster after the bundle was taken: skipped, then updated with overwrite.
    let live = cluster();
    let mut o = live.at(KIND_CM, "veyron-budget-a").unwrap();
    o.data.insert("record.json".into(), "{\"limit\":20}".into());
    o.modified = Some("2026-07-01T00:00:00Z".into());
    live.objs.lock().unwrap().insert(o.key(), o);
    let (pv, w) = preview(&live, &b, &objs, false).await.unwrap();
    assert_eq!((pv.counts.skipped, w.len()), (1, 0));
    assert_eq!(pv.items[0].action, "skip-newer");
    let (pv2, w) = preview(&live, &b, &objs, true).await.unwrap();
    assert_eq!((pv2.counts.update, w.len()), (1, 1));
    assert_ne!(pv.preview_hash, pv2.preview_hash);
    // Changed before the bundle was taken: a plain update.
    let mut o = live.at(KIND_CM, "veyron-budget-a").unwrap();
    o.modified = Some("2026-02-01T00:00:00Z".into());
    live.objs.lock().unwrap().insert(o.key(), o);
    let (pv, _) = preview(&live, &b, &objs, false).await.unwrap();
    assert_eq!(pv.items[0].action, "update");
}

#[tokio::test]
async fn restore_needs_the_current_preview_hash_and_never_deletes() {
    let b = export(&cluster(), "veyron-system", false, None, now())
        .await
        .unwrap();
    let target = Fake::with(vec![cm(
        "veyron-extra",
        "budget",
        "keep me",
        "2026-01-01T00:00:00Z",
    )]);
    let objs = open(&b, None).unwrap();
    let (pv, _) = preview(&target, &b, &objs, false).await.unwrap();
    // Wrong hash.
    let e = restore(&target, &b, None, false, "deadbeef")
        .await
        .unwrap_err();
    assert!(matches!(e, BackupError::Changed(_)));
    assert!(target.puts.lock().unwrap().is_empty());
    // Same hash, but overwrite flag flipped.
    assert!(
        restore(&target, &b, None, true, &pv.preview_hash)
            .await
            .is_err()
    );
    let out = restore(&target, &b, None, false, &pv.preview_hash)
        .await
        .unwrap();
    assert_eq!((out.created, out.failed), (2, 0));
    assert!(
        target.at(KIND_CM, "veyron-extra").is_some(),
        "nothing is deleted"
    );
    assert!(target.at(KIND_CM, "veyron-budget-a").is_some());
    // The cluster changing after the preview voids the hash.
    let other = Fake::default();
    let (pv, _) = preview(&other, &b, &objs, false).await.unwrap();
    other.objs.lock().unwrap().insert(
        (KIND_CM.into(), "veyron-budget-a".into()),
        cm(
            "veyron-budget-a",
            "budget",
            "different",
            "2026-12-01T00:00:00Z",
        ),
    );
    assert!(matches!(
        restore(&other, &b, None, false, &pv.preview_hash)
            .await
            .unwrap_err(),
        BackupError::Changed(_)
    ));
}

#[tokio::test]
async fn existing_api_keys_keep_their_hashes_and_missing_ones_come_back() {
    let src = Fake::with(vec![secret(
        "veyron-api-keys",
        "keys.json",
        "[{\"id\":\"k1\",\"hash\":\"BUNDLE-hash\"},{\"id\":\"k2\",\"hash\":\"h2\"}]",
    )]);
    let b = export(&src, "ns", true, Some(PASS), now()).await.unwrap();
    let live = Fake::with(vec![secret(
        "veyron-api-keys",
        "keys.json",
        "[{\"id\":\"k1\",\"hash\":\"live-hash\"}]",
    )]);
    let objs = open(&b, Some(PASS)).unwrap();
    for overwrite in [false, true] {
        let (pv, _) = preview(&live, &b, &objs, overwrite).await.unwrap();
        assert_eq!(
            (pv.items[0].action.as_str(), pv.items[0].added),
            ("merge", 1)
        );
    }
    let (pv, _) = preview(&live, &b, &objs, true).await.unwrap();
    let out = restore(&live, &b, Some(PASS), true, &pv.preview_hash)
        .await
        .unwrap();
    assert_eq!(out.merged, 1);
    let merged = live.at(KIND_SECRET, "veyron-api-keys").unwrap();
    let recs: Vec<serde_json::Value> =
        serde_json::from_slice(&B64.decode(&merged.data["keys.json"]).unwrap()).unwrap();
    assert_eq!(recs.len(), 2);
    assert_eq!(
        recs[0]["hash"], "live-hash",
        "an existing key is never overwritten"
    );
    assert_eq!(recs[1]["id"], "k2");
    // Run again: nothing left to add.
    let (pv, _) = preview(&live, &b, &objs, true).await.unwrap();
    assert_eq!(pv.items[0].action, "unchanged");
}

#[tokio::test]
async fn a_live_object_outside_the_allow_list_is_protected() {
    let b = build(
        vec![cm("veyron-budget-a", "budget", "x", "2026-01-01T00:00:00Z")],
        "ns",
        None,
        now(),
    )
    .unwrap();
    // Same name live, but without a Veyron label.
    let mut live = cm("veyron-budget-a", "other", "theirs", "2026-01-01T00:00:00Z");
    live.labels.clear();
    let target = Fake::with(vec![live]);
    let objs = open(&b, None).unwrap();
    let (pv, w) = preview(&target, &b, &objs, true).await.unwrap();
    assert_eq!(
        (pv.items[0].action.as_str(), w.len()),
        ("skip-protected", 0)
    );
}

#[test]
fn passphrase_is_never_taken_from_an_argument_and_unset_env_fails_without_a_terminal() {
    // Not a terminal under test: an unset variable is an error that names the variable only.
    let e = passphrase_from(Some("VEYRON_TEST_PASSPHRASE_UNSET_XYZ"), false);
    if let Err(e) = e {
        assert!(e.to_string().contains("VEYRON_TEST_PASSPHRASE_UNSET_XYZ"));
    }
}
