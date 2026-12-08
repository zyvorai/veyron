// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! View and edit a Kairon `Machine` as YAML, validated by the API server.
//!
//! * `GET /vms/:ns/:name/yaml` — the editable document (server-managed fields
//!   stripped, node pinning kept so an edit never silently drops it) plus the
//!   `resource_version` the edit is based on.
//! * `PUT /vms/:ns/:name/yaml` — `{yaml, dry_run, resource_version}`. The edit
//!   is checked for immutable fields, diffed against the live object, and
//!   submitted as a Kubernetes **server-side dry run** (`dryRun=All`) or applied.
//!   A stale `resource_version` is a 409 so nobody overwrites a concurrent change.

use serde_json::{Map, Value, json};

use super::vm_manifest::{ExportOptions, sanitize_machine};

/// One changed leaf between the live and the edited document.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub path: String,
    pub before: Value,
    pub after: Value,
}

impl Change {
    pub fn to_json(&self) -> Value {
        json!({ "path": self.path, "before": self.before, "after": self.after })
    }
}

/// Leaf-wise differences between two JSON documents. Objects recurse; arrays and
/// scalars are compared whole, so `spec.volumes` shows as one change.
pub fn changes(before: &Value, after: &Value) -> Vec<Change> {
    let mut out = Vec::new();
    walk("", before, after, &mut out);
    out
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn walk(path: &str, a: &Value, b: &Value, out: &mut Vec<Change>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                walk(
                    &join(path, k),
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        _ if a == b => {}
        _ => out.push(Change {
            path: path.to_string(),
            before: a.clone(),
            after: b.clone(),
        }),
    }
}

/// Paths that cannot change on an existing Machine, with the reason shown to the user.
const IMMUTABLE: &[(&str, &str)] = &[
    ("apiVersion", "apiVersion cannot be changed"),
    ("kind", "kind cannot be changed"),
    (
        "metadata.name",
        "a Machine cannot be renamed; clone it instead",
    ),
    (
        "metadata.namespace",
        "a Machine cannot move namespaces; clone it into the new namespace instead",
    ),
    (
        "spec.image",
        "the boot image is fixed once the Machine exists; recreate the Machine to change it",
    ),
];

/// Refuse edits to immutable fields. `edited_ns`/`edited_name` come from the document.
pub fn immutable_violations(live: &Value, edited: &Value) -> Vec<String> {
    let mut v = Vec::new();
    for ch in changes(live, edited) {
        for (p, why) in IMMUTABLE {
            if ch.path == *p || ch.path.starts_with(&format!("{p}.")) {
                let msg = format!("{p}: {why}");
                if !v.contains(&msg) {
                    v.push(msg);
                }
            }
        }
    }
    v
}

/// Parse and shape-check the user's YAML. Returns the document with a top-level
/// `status` removed, and whether it was present (reported as ignored).
pub fn parse_edit(text: &str) -> Result<(Value, bool), String> {
    if text.trim().is_empty() {
        return Err("the document is empty".into());
    }
    let v: Value = serde_yml::from_str(text).map_err(|e| format!("invalid YAML: {e}"))?;
    let Value::Object(mut m) = v else {
        return Err("the document must be a single YAML mapping (one Machine)".into());
    };
    for k in ["apiVersion", "kind", "metadata", "spec"] {
        if !m.contains_key(k) {
            return Err(format!("missing top-level field '{k}'"));
        }
    }
    if !m.get("metadata").is_some_and(Value::is_object)
        || !m.get("spec").is_some_and(Value::is_object)
    {
        return Err("metadata and spec must be mappings".into());
    }
    let had_status = m.remove("status").is_some();
    Ok((Value::Object(m), had_status))
}

/// Merge an edited document onto the live object: spec, labels and annotations come
/// from the edit; identity, uid, resourceVersion and controller-stamped labels stay.
pub fn merge_edit(live: &Value, edited: &Value) -> Value {
    let mut out = live.clone();
    out["spec"] = edited["spec"].clone();
    for field in ["labels", "annotations"] {
        let mut merged: Map<String, Value> = edited
            .pointer(&format!("/metadata/{field}"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        // Controller-owned keys the editor never shows must survive the write.
        if field == "labels" {
            if let Some(v) = live
                .pointer("/metadata/labels")
                .and_then(|l| l.get(crate::kairon::LABEL_ASSIGNED_NODE))
            {
                merged.insert(crate::kairon::LABEL_ASSIGNED_NODE.into(), v.clone());
            }
        }
        if field == "annotations" {
            if let Some(v) = live
                .pointer("/metadata/annotations")
                .and_then(|l| l.get("kubectl.kubernetes.io/last-applied-configuration"))
            {
                merged.insert(
                    "kubectl.kubernetes.io/last-applied-configuration".into(),
                    v.clone(),
                );
            }
        }
        if merged.is_empty() {
            if let Some(m) = out["metadata"].as_object_mut() {
                m.remove(field);
            }
        } else {
            out["metadata"][field] = Value::Object(merged);
        }
    }
    out
}

/// The editable form: like the export, but node pinning is kept.
pub fn editable(live: &Value) -> Value {
    sanitize_machine(live, ExportOptions { keep_node: true })
}

#[cfg(feature = "web")]
pub use routes::router;

#[cfg(feature = "web")]
mod routes {
    use super::*;
    use crate::api::handlers::vm_manifest::{to_yaml, valid_k8s_name};
    use crate::api::http_server::web::SharedState;
    use crate::kairon::Machine;
    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::get,
    };
    use kube::api::{Api, PostParams};
    use serde::Deserialize;

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/vms/:ns/:name/yaml", get(get_yaml).put(put_yaml))
            .with_state(state)
    }

    fn err(status: StatusCode, msg: impl Into<String>) -> Response {
        (status, Json(json!({ "error": msg.into() }))).into_response()
    }

    fn kube_err(e: kube::Error) -> Response {
        match &e {
            kube::Error::Api(ae) => {
                let code = match ae.code {
                    404 => StatusCode::NOT_FOUND,
                    409 => StatusCode::CONFLICT,
                    403 if !ae.message.contains("admission webhook") => StatusCode::FORBIDDEN,
                    400 | 403 | 422 => StatusCode::UNPROCESSABLE_ENTITY,
                    _ => StatusCode::BAD_GATEWAY,
                };
                err(code, ae.message.clone())
            }
            _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
        }
    }

    fn admission_err(e: &anyhow::Error) -> Response {
        let code = if e.is::<crate::api::tenant_admission::QuotaExceeded>() {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_GATEWAY
        };
        err(code, format!("{e:#}"))
    }

    // The Err is the ready-to-send HTTP response; boxing it would only add noise at the call sites.
    #[allow(clippy::result_large_err)]
    async fn api_for(state: &SharedState, ns: &str, name: &str) -> Result<Api<Machine>, Response> {
        if !valid_k8s_name(ns) || !valid_k8s_name(name) {
            return Err(err(StatusCode::BAD_REQUEST, "invalid namespace or name"));
        }
        let c = state.read().await.kube_client.client();
        Ok(Api::namespaced(c, ns))
    }

    async fn get_yaml(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
    ) -> Response {
        let api = match api_for(&state, &ns, &name).await {
            Ok(a) => a,
            Err(r) => return r,
        };
        let m = match api.get(&name).await {
            Ok(m) => m,
            Err(e) => return kube_err(e),
        };
        let live = serde_json::to_value(&m).unwrap_or_default();
        Json(json!({
            "name": name,
            "namespace": ns,
            "yaml": to_yaml(&editable(&live)),
            "resource_version": m.metadata.resource_version,
            "immutable": IMMUTABLE.iter().map(|(p, w)| json!({ "path": p, "reason": w })).collect::<Vec<_>>(),
        }))
        .into_response()
    }

    #[derive(Deserialize)]
    struct PutBody {
        yaml: String,
        /// Validate only (server-side dry run); nothing is written.
        #[serde(default)]
        dry_run: bool,
        /// The `resource_version` the editor loaded; a mismatch is a 409.
        #[serde(default)]
        resource_version: Option<String>,
    }

    async fn put_yaml(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
        Json(body): Json<PutBody>,
    ) -> Response {
        let api = match api_for(&state, &ns, &name).await {
            Ok(a) => a,
            Err(r) => return r,
        };
        let (edited, had_status) = match parse_edit(&body.yaml) {
            Ok(x) => x,
            Err(m) => return err(StatusCode::BAD_REQUEST, m),
        };
        let live = match api.get(&name).await {
            Ok(m) => m,
            Err(e) => return kube_err(e),
        };
        if let (Some(want), Some(have)) = (&body.resource_version, &live.metadata.resource_version)
        {
            if want != have {
                return err(
                    StatusCode::CONFLICT,
                    "the Machine changed since you opened it; reload the YAML and reapply your edit",
                );
            }
        }
        let live_v = serde_json::to_value(&live).unwrap_or_default();
        let before = editable(&live_v);
        let after = sanitize_machine(&edited, ExportOptions { keep_node: true });

        let violations = immutable_violations(&before, &after);
        if !violations.is_empty() {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "error": format!("immutable fields cannot be edited: {}", violations.join("; ")),
                    "violations": violations,
                })),
            )
                .into_response();
        }
        let diff = changes(&before, &after);
        let ignored: Vec<&str> = if had_status { vec!["status"] } else { vec![] };
        if diff.is_empty() {
            return Json(json!({
                "valid": true, "applied": false, "dry_run": body.dry_run,
                "changes": [], "ignored": ignored, "message": "no changes",
            }))
            .into_response();
        }

        let merged = merge_edit(&live_v, &after);
        let machine: Machine = match serde_json::from_value(merged) {
            Ok(m) => m,
            Err(e) => {
                return err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("not a valid Machine: {e}"),
                );
            }
        };
        // Always validate with a server-side dry run first, even for a real apply, so the
        // API server's schema/CEL/admission verdict is what the user sees.
        let dry = PostParams {
            dry_run: true,
            ..Default::default()
        };
        if let Err(e) = api.replace(&name, &dry, &machine).await {
            return kube_err(e);
        }
        let changes_json: Vec<Value> = diff.iter().map(Change::to_json).collect();
        // An edit that grows a tenant VM needs budget, like a resize.
        let kube = state.read().await.kube_client.clone();
        let mut target = machine.clone();
        target.metadata.namespace = Some(ns.clone());
        let mut current = live.clone();
        current.metadata.namespace = Some(ns.clone());
        if body.dry_run {
            if let Err(e) =
                crate::api::tenant_admission::check_resize(&kube, &current, &target).await
            {
                return admission_err(&e);
            }
            return Json(json!({
                "valid": true, "applied": false, "dry_run": true,
                "changes": changes_json, "ignored": ignored,
                "message": "accepted by the API server (dry run); nothing was written",
            }))
            .into_response();
        }
        let hold =
            match crate::api::tenant_admission::reserve_resize(&kube, &current, &target).await {
                Ok(hold) => hold,
                Err(e) => return admission_err(&e),
            };
        let replaced = api.replace(&name, &PostParams::default(), &machine).await;
        if let Some(hold) = hold {
            hold.release().await;
        }
        match replaced {
            Ok(m) => Json(json!({
                "valid": true, "applied": true, "dry_run": false,
                "changes": changes_json, "ignored": ignored,
                "resource_version": m.metadata.resource_version,
                "message": "applied",
            }))
            .into_response(),
            Err(e) => kube_err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Value {
        json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "w", "namespace": "prod", "uid": "u", "resourceVersion": "9",
                "labels": {"a": "b", "kairon.zyvor.dev/assigned-node": "n1"}},
            "spec": {"nodeName": "n1", "resources": {"cpu": "2", "memory": "4Gi"}, "image": {"imageRef": "ubuntu"}},
            "status": {"phase": "Running"}
        })
    }

    #[test]
    fn editable_keeps_node_pin_and_drops_status() {
        let e = editable(&live());
        assert_eq!(e["spec"]["nodeName"], "n1");
        assert!(e.get("status").is_none());
        assert!(e["metadata"].get("uid").is_none());
    }

    #[test]
    fn changes_lists_leaf_paths() {
        let a = editable(&live());
        let mut b = a.clone();
        b["spec"]["resources"]["cpu"] = json!("4");
        b["metadata"]["labels"]["env"] = json!("prod");
        let c = changes(&a, &b);
        let paths: Vec<_> = c.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["metadata.labels.env", "spec.resources.cpu"]);
        assert_eq!(c[1].before, json!("2"));
        assert_eq!(c[1].after, json!("4"));
        assert!(changes(&a, &a).is_empty());
    }

    #[test]
    fn immutable_fields_are_refused_with_a_reason() {
        let a = editable(&live());
        let mut b = a.clone();
        b["metadata"]["name"] = json!("other");
        b["spec"]["image"]["imageRef"] = json!("debian");
        let v = immutable_violations(&a, &b);
        assert_eq!(v.len(), 2);
        assert!(
            v.iter()
                .any(|m| m.starts_with("metadata.name") && m.contains("clone"))
        );
        assert!(
            v.iter()
                .any(|m| m.starts_with("spec.image") && m.contains("recreate"))
        );
        // Mutable edits are fine.
        let mut c = a.clone();
        c["spec"]["resources"]["cpu"] = json!("8");
        assert!(immutable_violations(&a, &c).is_empty());
    }

    #[test]
    fn removing_the_image_is_an_immutable_violation() {
        let a = editable(&live());
        let mut b = a.clone();
        b["spec"].as_object_mut().unwrap().remove("image");
        assert_eq!(immutable_violations(&a, &b).len(), 1);
    }

    #[test]
    fn parse_edit_rejects_bad_documents() {
        assert!(parse_edit("").unwrap_err().contains("empty"));
        assert!(parse_edit("- a\n- b").unwrap_err().contains("mapping"));
        assert!(
            parse_edit("kind: Machine")
                .unwrap_err()
                .contains("apiVersion")
        );
        assert!(parse_edit("a: [").unwrap_err().contains("invalid YAML"));
        let (v, st) = parse_edit(
            "apiVersion: kairon.zyvor.dev/v1beta1\nkind: Machine\nmetadata: {name: w}\nspec: {}\nstatus: {phase: x}\n",
        )
        .unwrap();
        assert!(st);
        assert!(v.get("status").is_none());
    }

    #[test]
    fn merge_keeps_identity_and_controller_labels() {
        let l = live();
        let mut edited = editable(&l);
        edited["spec"]["resources"]["cpu"] = json!("8");
        edited["metadata"]["labels"] = json!({"env": "prod"});
        let m = merge_edit(&l, &edited);
        assert_eq!(m["metadata"]["uid"], "u");
        assert_eq!(m["metadata"]["resourceVersion"], "9");
        assert_eq!(m["spec"]["resources"]["cpu"], "8");
        assert_eq!(m["metadata"]["labels"]["env"], "prod");
        assert_eq!(
            m["metadata"]["labels"]["kairon.zyvor.dev/assigned-node"],
            "n1"
        );
        assert!(m["metadata"]["labels"].get("a").is_none());
    }

    #[test]
    fn merged_document_deserialises_as_a_machine() {
        let l = live();
        let mut edited = editable(&l);
        edited["spec"]["resources"]["cpu"] = json!("8");
        let m: crate::kairon::Machine = serde_json::from_value(merge_edit(&l, &edited)).unwrap();
        assert_eq!(m.spec.resources.cpu, "8");
        assert_eq!(m.metadata.resource_version.as_deref(), Some("9"));
    }
}
