// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Drift of an app's Deployment from what Veyron applied.
//!
//! When Veyron creates an app it stamps the Deployment with two annotations: a hash of the fields Veyron owns and
//! a map of a short hash per field (so a later check can say WHICH field moved without keeping any value).
//! [`check`] projects the live object onto the same owned fields and compares. It is pure and read-only; nothing
//! here changes a cluster.
//!
//! Owned fields: replicas, image, command, args, each env entry (by name), ports, resource requests and limits, the
//! container security context and the pod security context, of the first container. Everything else (status,
//! resourceVersion, generation, managedFields, pod-template-hash, `restartedAt`, the rollout revision, the pull
//! policy that the update action sets, defaults the API server fills in) is not looked at.
//!
//! Values are never reported: a difference names the field (`env.LOG_LEVEL`), never what it was or became.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const ANNOTATION_HASH: &str = "veyron.io/applied-hash";
pub const ANNOTATION_FIELDS: &str = "veyron.io/applied-fields";
/// Bump when the owned fields or their normalisation change: an object stamped with another version is `unknown`.
const VERSION: &str = "v1";

/// Sort object keys so two equal values print the same bytes.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, String> =
                m.iter().map(|(k, v)| (k, canonical(v))).collect();
            let parts: Vec<String> = sorted
                .iter()
                .map(|(k, v)| format!("{}:{v}", Value::String((*k).clone())))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

fn sha_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// `500m`/`0.5`/`1` to millicores; `512Mi`/`1G`/`1024` to bytes. The API server rewrites quantities (`0.5` becomes
/// `500m`), so both sides are compared as numbers. Anything unparsable is kept as written.
fn quantity(resource: &str, q: &str) -> String {
    let parse = |s: &str| s.parse::<f64>().ok();
    if resource == "cpu" {
        let m = match q.strip_suffix('m') {
            Some(n) => parse(n),
            None => parse(q).map(|c| c * 1000.0),
        };
        return m.map_or_else(|| q.to_string(), |m| format!("{}m", m.round() as i64));
    }
    let units: [(&str, f64); 10] = [
        ("Ki", 1024.0),
        ("Mi", 1024.0 * 1024.0),
        ("Gi", 1024.0 * 1024.0 * 1024.0),
        ("Ti", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("K", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("k", 1e3),
        ("", 1.0),
    ];
    for (suffix, mult) in units {
        if let Some(n) = q.strip_suffix(suffix).and_then(parse) {
            return format!("{}", (n * mult).round() as i64);
        }
    }
    q.to_string()
}

fn sorted_strings(v: Option<&Value>) -> Value {
    let mut a: Vec<Value> = v.and_then(Value::as_array).cloned().unwrap_or_default();
    a.sort_by_key(canonical);
    Value::Array(a)
}

fn pod_security(v: Option<&Value>) -> Value {
    let mut out = v.cloned().unwrap_or(json!({}));
    if let Some(o) = out.as_object_mut() {
        if let Some(c) = o.get_mut("capabilities").and_then(Value::as_object_mut) {
            for k in ["add", "drop"] {
                if let Some(x) = c.get(k) {
                    let s = sorted_strings(Some(x));
                    c.insert(k.into(), s);
                }
            }
        }
        o.retain(|_, v| !v.is_null());
    }
    out
}

/// The owned fields of a Deployment (as JSON), by name. Missing and empty list fields are the same thing.
pub fn owned_fields(deployment: &Value) -> BTreeMap<String, Value> {
    let mut f = BTreeMap::new();
    let spec = &deployment["spec"];
    f.insert(
        "replicas".to_string(),
        json!(spec["replicas"].as_i64().unwrap_or(1)),
    );
    let pod = &spec["template"]["spec"];
    f.insert(
        "pod_security".into(),
        pod_security(pod.get("securityContext")),
    );
    let Some(c) = pod["containers"].as_array().and_then(|a| a.first()) else {
        return f;
    };
    f.insert("image".into(), c["image"].clone());
    for k in ["command", "args"] {
        if c[k].as_array().is_some_and(|a| !a.is_empty()) {
            f.insert(k.into(), c[k].clone());
        }
    }
    for e in c["env"].as_array().into_iter().flatten() {
        let Some(name) = e["name"].as_str() else {
            continue;
        };
        let v = match e["valueFrom"]["secretKeyRef"].as_object() {
            Some(r) => json!({"secret": r.get("name"), "key": r.get("key")}),
            None if e.get("valueFrom").is_some() => json!({"from": e["valueFrom"]}),
            None => json!({"value": e["value"].as_str().unwrap_or("")}),
        };
        f.insert(format!("env.{name}"), v);
    }
    let mut ports: Vec<Value> = c["ports"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            json!({"name": p["name"], "port": p["containerPort"],
                   "protocol": p["protocol"].as_str().unwrap_or("TCP")})
        })
        .collect();
    ports.sort_by_key(canonical);
    if !ports.is_empty() {
        f.insert("ports".into(), Value::Array(ports));
    }
    for kind in ["requests", "limits"] {
        for (res, q) in c["resources"][kind].as_object().into_iter().flatten() {
            if let Some(q) = q.as_str() {
                f.insert(format!("resources.{kind}.{res}"), json!(quantity(res, q)));
            }
        }
    }
    f.insert(
        "container_security".into(),
        pod_security(c.get("securityContext")),
    );
    f
}

fn field_hash(v: &Value) -> String {
    sha_hex(&canonical(v))[..12].to_string()
}

/// Per-field hashes of the owned fields.
fn field_hashes(deployment: &Value) -> BTreeMap<String, String> {
    owned_fields(deployment)
        .iter()
        .map(|(k, v)| (k.clone(), field_hash(v)))
        .collect()
}

fn overall(hashes: &BTreeMap<String, String>) -> String {
    let lines: Vec<String> = hashes.iter().map(|(k, h)| format!("{k}={h}")).collect();
    format!("{VERSION}:{}", sha_hex(&lines.join("\n")))
}

/// The hash of the owned fields: stable across key order and unaffected by anything not owned.
pub fn applied_hash(deployment: &Value) -> String {
    overall(&field_hashes(deployment))
}

/// Record what Veyron is applying, on the manifest about to be created.
pub fn stamp(deployment: &mut Value) {
    let hashes = field_hashes(deployment);
    let hash = overall(&hashes);
    deployment["metadata"]["annotations"] = json!({
        ANNOTATION_HASH: hash,
        ANNOTATION_FIELDS: serde_json::to_string(&hashes).unwrap_or_default(),
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    InSync,
    Drifted,
    /// No usable stored hash (deployed before drift detection, or by another version): nothing is claimed.
    Unknown,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::InSync => "in-sync",
            Status::Drifted => "drifted",
            Status::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub status: Status,
    /// `field` and `change` (`changed`, `added`, `removed`). Never a value.
    pub differences: Vec<(String, &'static str)>,
    pub note: Option<String>,
}

impl Report {
    pub fn to_json(&self) -> Value {
        json!({
            "status": self.status.as_str(),
            "differences": self.differences.iter()
                .map(|(f, c)| json!({"field": f, "change": c})).collect::<Vec<_>>(),
            "note": self.note,
        })
    }
}

/// Compare a live Deployment (as JSON) with what it says Veyron applied.
pub fn check(live: &Value) -> Report {
    let ann = &live["metadata"]["annotations"];
    let unknown = |note: &str| Report {
        status: Status::Unknown,
        differences: vec![],
        note: Some(note.to_string()),
    };
    let Some(stored) = ann[ANNOTATION_HASH].as_str() else {
        return unknown(
            "No applied hash is stored: deployed before drift detection. Nothing is claimed.",
        );
    };
    if !stored.starts_with(&format!("{VERSION}:")) {
        return unknown(
            "The stored hash is from another version of drift detection. Nothing is claimed.",
        );
    }
    let now = field_hashes(live);
    if overall(&now) == stored {
        return Report {
            status: Status::InSync,
            differences: vec![],
            note: None,
        };
    }
    let applied: Option<BTreeMap<String, String>> = ann[ANNOTATION_FIELDS]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok());
    let Some(applied) = applied else {
        return Report {
            status: Status::Drifted,
            differences: vec![],
            note: Some("The owned fields differ, but the per-field record is missing, so which ones is not known.".into()),
        };
    };
    let mut differences = Vec::new();
    for (k, h) in &now {
        match applied.get(k) {
            None => differences.push((k.clone(), "added")),
            Some(a) if a != h => differences.push((k.clone(), "changed")),
            _ => {}
        }
    }
    for k in applied.keys().filter(|k| !now.contains_key(*k)) {
        differences.push((k.clone(), "removed"));
    }
    Report {
        status: Status::Drifted,
        differences,
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{DeployRequest, manifests, plan};

    fn deployment(req: Value) -> Value {
        let r: DeployRequest = serde_json::from_value(req).unwrap();
        let p = plan(&r, &mut || "pw-fixture".into()).unwrap();
        let mut d = manifests(&p).deployment;
        stamp(&mut d);
        d
    }

    fn app() -> Value {
        deployment(
            json!({"name": "cache", "image": "redis:8.0", "port": 6379, "env": {"LOG_LEVEL": "info"},
                          "replicas": 2, "cpu": "500m", "memory": "256Mi"}),
        )
    }

    /// What the cluster adds or changes without anyone editing the app.
    fn with_cluster_noise(mut d: Value) -> Value {
        d["metadata"]["resourceVersion"] = json!("9912");
        d["metadata"]["generation"] = json!(7);
        d["metadata"]["creationTimestamp"] = json!("2026-01-01T00:00:00Z");
        d["metadata"]["managedFields"] = json!([{"manager": "kubectl"}]);
        d["metadata"]["annotations"]["deployment.kubernetes.io/revision"] = json!("4");
        d["spec"]["template"]["metadata"]["labels"]["pod-template-hash"] = json!("abc123");
        d["spec"]["template"]["metadata"]["annotations"] =
            json!({"kubectl.kubernetes.io/restartedAt": "2026-12-01T00:00:00Z"});
        d["spec"]["template"]["spec"]["containers"][0]["imagePullPolicy"] = json!("Always");
        d["spec"]["template"]["spec"]["containers"][0]["terminationMessagePath"] =
            json!("/dev/termination-log");
        d["status"] = json!({"readyReplicas": 2, "observedGeneration": 7});
        d
    }

    fn c0(d: &mut Value) -> &mut Value {
        &mut d["spec"]["template"]["spec"]["containers"][0]
    }

    #[test]
    fn a_fresh_deploy_is_in_sync_and_cluster_noise_changes_nothing() {
        let d = app();
        assert_eq!(check(&d).status, Status::InSync);
        let live = with_cluster_noise(d);
        let r = check(&live);
        assert_eq!(r.status, Status::InSync, "{r:?}");
    }

    #[test]
    fn the_hash_ignores_key_order_and_the_order_of_lists() {
        let d = app();
        let text = serde_json::to_string(&d).unwrap();
        let reparsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(applied_hash(&d), applied_hash(&reparsed));
        let mut shuffled = d.clone();
        let c = c0(&mut shuffled);
        c["env"].as_array_mut().unwrap().reverse();
        c["securityContext"]["capabilities"]["drop"] = json!(["ALL"]);
        assert_eq!(applied_hash(&d), applied_hash(&shuffled));
        // Rebuilding the object with keys inserted in another order.
        let mut other = json!({});
        for (k, v) in d.as_object().unwrap().iter().rev() {
            other[k] = v.clone();
        }
        assert_eq!(applied_hash(&d), applied_hash(&other));
    }

    #[test]
    fn the_api_server_rewriting_a_quantity_is_not_drift() {
        let mut live = app();
        c0(&mut live)["resources"]["limits"]["cpu"] = json!("0.5");
        c0(&mut live)["resources"]["limits"]["memory"] = json!("268435456");
        assert_eq!(check(&live).status, Status::InSync);
    }

    #[test]
    fn every_owned_field_change_is_drift_and_is_named() {
        type Edit = fn(&mut Value);
        let cases: Vec<(&str, Edit)> = vec![
            ("replicas", |d| d["spec"]["replicas"] = json!(5)),
            ("image", |d| c0(d)["image"] = json!("redis:latest")),
            ("args", |d| c0(d)["args"] = json!(["--save", ""])),
            ("command", |d| c0(d)["command"] = json!(["sh"])),
            ("env.LOG_LEVEL", |d| {
                c0(d)["env"][0]["value"] = json!("debug")
            }),
            ("env.EXTRA", |d| {
                c0(d)["env"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name": "EXTRA", "value": "x"}));
            }),
            ("ports", |d| {
                c0(d)["ports"][0]["containerPort"] = json!(7000)
            }),
            ("resources.limits.memory", |d| {
                c0(d)["resources"]["limits"]["memory"] = json!("1Gi");
            }),
            ("resources.requests.cpu", |d| {
                c0(d)["resources"]["requests"]["cpu"] = json!("2");
            }),
            ("container_security", |d| {
                c0(d)["securityContext"]["allowPrivilegeEscalation"] = json!(true);
            }),
            ("pod_security", |d| {
                d["spec"]["template"]["spec"]["securityContext"]["runAsUser"] = json!(0);
            }),
        ];
        for (field, edit) in cases {
            let mut live = with_cluster_noise(app());
            edit(&mut live);
            let r = check(&live);
            assert_eq!(r.status, Status::Drifted, "{field}");
            assert!(
                r.differences.iter().any(|(f, _)| f == field),
                "{field} not named in {:?}",
                r.differences
            );
        }
    }

    #[test]
    fn a_removed_env_var_is_reported_as_removed() {
        let mut live = app();
        c0(&mut live)["env"] = json!([]);
        let r = check(&live);
        assert_eq!(
            r.differences,
            vec![("env.LOG_LEVEL".to_string(), "removed")]
        );
    }

    #[test]
    fn env_values_never_appear_in_the_report() {
        let mut d = deployment(json!({"name": "web", "image": "nginx:1.30", "port": 80,
                                      "env": {"API_TOKEN": "hunter2-applied"}}));
        c0(&mut d)["env"][0]["value"] = json!("hunter2-edited");
        c0(&mut d)["env"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "NEW_PASSWORD", "value": "hunter2-new"}));
        let r = check(&d);
        assert_eq!(r.status, Status::Drifted);
        let out = r.to_json().to_string();
        assert!(!out.contains("hunter2"), "{out}");
        assert!(out.contains("env.API_TOKEN") && out.contains("env.NEW_PASSWORD"));
        // The stored annotations carry no value either.
        let stamped = deployment(json!({"name": "web", "image": "nginx:1.30", "port": 80,
                                        "env": {"API_TOKEN": "hunter2-applied"}}));
        assert!(
            !stamped["metadata"]["annotations"]
                .to_string()
                .contains("hunter2")
        );
    }

    #[test]
    fn a_generated_password_is_a_secret_reference_so_only_the_reference_is_compared() {
        let d = deployment(json!({"app": "redis"}));
        assert!(!d.to_string().contains("pw-fixture"));
        assert_eq!(check(&d).status, Status::InSync);
        let mut live = d;
        c0(&mut live)["env"][0] = json!({"name": "REDIS_PASSWORD", "value": "plain"});
        let r = check(&live);
        assert_eq!(r.status, Status::Drifted);
        assert!(!r.to_json().to_string().contains("plain"));
    }

    #[test]
    fn no_stored_hash_is_unknown_never_drift() {
        let mut live = app();
        live["metadata"]["annotations"] = json!({});
        c0(&mut live)["image"] = json!("anything:else");
        let r = check(&live);
        assert_eq!(r.status, Status::Unknown);
        assert!(r.differences.is_empty() && r.note.is_some());
        live["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("annotations");
        assert_eq!(check(&live).status, Status::Unknown);
        live["metadata"]["annotations"] = json!({ANNOTATION_HASH: "v9:abc"});
        assert_eq!(check(&live).status, Status::Unknown);
    }

    #[test]
    fn a_missing_field_record_still_reports_drift_without_guessing_fields() {
        let mut live = app();
        live["metadata"]["annotations"]
            .as_object_mut()
            .unwrap()
            .remove(ANNOTATION_FIELDS);
        c0(&mut live)["image"] = json!("x:1");
        let r = check(&live);
        assert_eq!(r.status, Status::Drifted);
        assert!(r.differences.is_empty() && r.note.is_some());
    }

    #[test]
    fn an_update_and_a_redeploy_are_in_sync() {
        // The update action only sets restartedAt and imagePullPolicy.
        let mut live = app();
        c0(&mut live)["imagePullPolicy"] = json!("Always");
        live["spec"]["template"]["metadata"]["annotations"] =
            json!({"kubectl.kubernetes.io/restartedAt": "2026-12-24T00:00:00Z"});
        assert_eq!(check(&live).status, Status::InSync);
        // Deploying again stamps the new manifest: the edited object drifts, a fresh stamp of the same request does not.
        let mut edited = app();
        c0(&mut edited)["image"] = json!("evil:1");
        assert_eq!(check(&edited).status, Status::Drifted);
        assert_eq!(check(&app()).status, Status::InSync);
    }

    #[test]
    fn a_typed_deployment_round_trip_stays_in_sync_for_every_catalog_app() {
        for a in crate::apps::CATALOG {
            let d = deployment(json!({"app": a.id}));
            let typed: k8s_openapi::api::apps::v1::Deployment =
                serde_json::from_value(d.clone()).unwrap();
            let back = serde_json::to_value(&typed).unwrap();
            assert_eq!(check(&back).status, Status::InSync, "{}", a.id);
        }
    }
}
