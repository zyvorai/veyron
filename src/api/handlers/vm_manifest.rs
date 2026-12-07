// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Git-ready export of Kairon `Machine` definitions.
//!
//! `GET /vms/:ns/:name/manifest` returns one Machine as a clean manifest, and
//! `GET /gitops/export` returns every Machine of a namespace as a Kustomize
//! tree (JSON file list, or a tar stream). Server-managed fields are stripped
//! so `kubectl apply -f` / Argo CD / Flux recreate the Machine from the file.
//!
//! The sanitiser is pure (`sanitize_machine`) and shared with the console's
//! YAML editor, which diffs a user's edit against the same canonical form.

use serde_json::{Map, Value, json};

/// Annotations the API server or kubectl add; never part of desired state.
const STRIPPED_ANNOTATIONS: &[&str] = &["kubectl.kubernetes.io/last-applied-configuration"];
/// Labels stamped by kairon-controller (placement result), not desired state.
const STRIPPED_LABELS: &[&str] = &[crate::kairon::LABEL_ASSIGNED_NODE];
/// `metadata` keys kept in an export. Everything else is server-managed.
const KEPT_METADATA: &[&str] = &["name", "namespace", "labels", "annotations"];

#[derive(Debug, Clone, Copy, Default)]
pub struct ExportOptions {
    /// Keep `spec.nodeName` (hard node pinning). Off by default: a pin copied
    /// into Git silently blocks the scheduler and DR to another cluster.
    pub keep_node: bool,
}

/// Canonical, apply-able form of a live Machine object.
pub fn sanitize_machine(live: &Value, opts: ExportOptions) -> Value {
    let mut out = Map::new();
    out.insert("apiVersion".into(), json!("kairon.zyvor.dev/v1beta1"));
    out.insert("kind".into(), json!("Machine"));

    let mut meta = Map::new();
    if let Some(m) = live.get("metadata").and_then(Value::as_object) {
        for k in KEPT_METADATA {
            if let Some(v) = m.get(*k) {
                meta.insert((*k).into(), v.clone());
            }
        }
    }
    prune_map(&mut meta, "annotations", STRIPPED_ANNOTATIONS);
    prune_map(&mut meta, "labels", STRIPPED_LABELS);
    out.insert("metadata".into(), Value::Object(meta));

    let mut spec = live.get("spec").cloned().unwrap_or_else(|| json!({}));
    if let Some(s) = spec.as_object_mut() {
        if !opts.keep_node {
            s.remove("nodeName");
        }
        strip_nulls(s);
    }
    out.insert("spec".into(), spec);
    Value::Object(out)
}

/// Remove `keys` from the object under `field`, and the field itself when empty.
fn prune_map(meta: &mut Map<String, Value>, field: &str, keys: &[&str]) {
    let empty = match meta.get_mut(field).and_then(Value::as_object_mut) {
        Some(m) => {
            for k in keys {
                m.remove(*k);
            }
            m.is_empty()
        }
        None => false,
    };
    if empty {
        meta.remove(field);
    }
}

fn strip_nulls(m: &mut Map<String, Value>) {
    m.retain(|_, v| !v.is_null());
    for v in m.values_mut() {
        match v {
            Value::Object(o) => strip_nulls(o),
            Value::Array(a) => {
                for e in a {
                    if let Value::Object(o) = e {
                        strip_nulls(o);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Things a reviewer should know before committing the manifest to Git.
pub fn export_warnings(manifest: &Value) -> Vec<String> {
    let mut w = Vec::new();
    let ci = manifest.pointer("/spec/cloudInit");
    if ci
        .and_then(|c| c.get("writeFiles"))
        .and_then(Value::as_array)
        .is_some_and(|f| !f.is_empty())
    {
        w.push("cloud-init writeFiles content is exported inline; review it for secrets before committing".into());
    }
    if let Some(c) = ci {
        let text = c.to_string().to_ascii_lowercase();
        if ["password", "passwd", "secret", "token", "api_key", "apikey"]
            .iter()
            .any(|k| text.contains(k))
        {
            w.push("cloud-init mentions a password, token or secret; do not commit plaintext credentials to Git".into());
        }
    }
    if manifest.pointer("/spec/nodeName").is_some() {
        w.push(
            "spec.nodeName pins the Machine to one node; applying elsewhere will not schedule"
                .into(),
        );
    }
    w
}

/// Machines an owner (MachineSet, sandbox session) recreates on its own, or that
/// are being deleted, are not exported: committing them would fight the owner.
pub fn skip_reason(live: &Value) -> Option<&'static str> {
    let m = live.get("metadata")?;
    if m.get("deletionTimestamp").is_some() {
        return Some("being deleted");
    }
    if m.get("ownerReferences")
        .and_then(Value::as_array)
        .is_some_and(|o| !o.is_empty())
    {
        return Some("owned by another resource");
    }
    None
}

pub fn to_yaml(v: &Value) -> String {
    serde_yml::to_string(v).unwrap_or_default()
}

/// `(path, content)` files of a Kustomize tree for the given sanitised Machines.
pub fn kustomize_tree(manifests: &[Value]) -> Vec<(String, String)> {
    let mut named: Vec<(String, &Value)> = manifests
        .iter()
        .filter_map(|m| {
            let name = m.pointer("/metadata/name")?.as_str()?;
            Some((format!("machines/{name}.yaml"), m))
        })
        .collect();
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let mut files = Vec::with_capacity(named.len() + 1);
    let mut k = String::from(
        "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources:\n",
    );
    if named.is_empty() {
        k = "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources: []\n"
            .into();
    }
    for (path, _) in &named {
        k.push_str(&format!("  - {path}\n"));
    }
    files.push(("kustomization.yaml".to_string(), k));
    for (path, m) in named {
        files.push((path, to_yaml(m)));
    }
    files
}

/// Minimal POSIX ustar writer (regular files only); avoids a tar dependency.
pub fn tar_bytes(files: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, content) in files {
        let data = content.as_bytes();
        let mut h = [0u8; 512];
        let pb = path.as_bytes();
        h[..pb.len().min(100)].copy_from_slice(&pb[..pb.len().min(100)]);
        h[100..108].copy_from_slice(b"0000644\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[148..156].copy_from_slice(b"        ");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend_from_slice(&[0u8; 1024]);
    out
}

/// RFC 1123 label/subdomain check for path parameters.
pub fn valid_k8s_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

#[cfg(feature = "web")]
pub use routes::router;

#[cfg(feature = "web")]
mod routes {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use crate::kairon::Machine;
    use axum::{
        Json, Router,
        extract::{Path, Query, State},
        http::{StatusCode, header},
        response::{IntoResponse, Response},
        routing::get,
    };
    use kube::api::{Api, ListParams};
    use serde::Deserialize;

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/vms/:ns/:name/manifest", get(get_manifest))
            .route("/gitops/export", get(export_namespace))
            .with_state(state)
    }

    fn err(status: StatusCode, msg: impl Into<String>) -> Response {
        (status, Json(json!({ "error": msg.into() }))).into_response()
    }

    fn kube_err(e: kube::Error) -> Response {
        match &e {
            kube::Error::Api(ae) if ae.code == 404 => {
                err(StatusCode::NOT_FOUND, ae.message.clone())
            }
            kube::Error::Api(ae) if ae.code == 403 => {
                err(StatusCode::FORBIDDEN, ae.message.clone())
            }
            _ => err(StatusCode::BAD_GATEWAY, e.to_string()),
        }
    }

    /// The Machine CRD is the only exportable VM shape; KubeVirt exports stay on `/dr/export`.
    async fn kairon_client(state: &SharedState) -> Result<kube::Client, Response> {
        if !crate::api::vm_backend::is_kairon() {
            return Err(err(
                StatusCode::NOT_IMPLEMENTED,
                "manifest export is implemented for Kairon Machines only; on the KubeVirt backend use GET /dr/export",
            ));
        }
        Ok(state.read().await.kube_client.client())
    }

    #[derive(Deserialize)]
    struct ManifestQuery {
        /// `yaml` (default, raw text) or `json` (envelope with warnings).
        format: Option<String>,
        #[serde(default)]
        keep_node: bool,
    }

    async fn get_manifest(
        State(state): State<SharedState>,
        Path((ns, name)): Path<(String, String)>,
        Query(q): Query<ManifestQuery>,
    ) -> Response {
        if !valid_k8s_name(&ns) || !valid_k8s_name(&name) {
            return err(StatusCode::BAD_REQUEST, "invalid namespace or name");
        }
        let c = match kairon_client(&state).await {
            Ok(c) => c,
            Err(r) => return r,
        };
        let m = match Api::<Machine>::namespaced(c, &ns).get(&name).await {
            Ok(m) => m,
            Err(e) => return kube_err(e),
        };
        let live = serde_json::to_value(&m).unwrap_or_default();
        let manifest = sanitize_machine(
            &live,
            ExportOptions {
                keep_node: q.keep_node,
            },
        );
        let yaml = to_yaml(&manifest);
        match q.format.as_deref().unwrap_or("yaml") {
            "yaml" => ([(header::CONTENT_TYPE, "application/yaml")], yaml).into_response(),
            "json" => Json(json!({
                "name": name,
                "namespace": ns,
                "yaml": yaml,
                "manifest": manifest,
                "warnings": export_warnings(&manifest),
            }))
            .into_response(),
            other => err(
                StatusCode::BAD_REQUEST,
                format!("unknown format '{other}'; use yaml or json"),
            ),
        }
    }

    #[derive(Deserialize)]
    struct ExportQuery {
        namespace: String,
        /// `json` (default, file list) or `tar`.
        format: Option<String>,
        #[serde(default)]
        keep_node: bool,
    }

    async fn export_namespace(
        State(state): State<SharedState>,
        Query(q): Query<ExportQuery>,
    ) -> Response {
        if !valid_k8s_name(&q.namespace) {
            return err(StatusCode::BAD_REQUEST, "invalid namespace");
        }
        let c = match kairon_client(&state).await {
            Ok(c) => c,
            Err(r) => return r,
        };
        let list = match Api::<Machine>::namespaced(c, &q.namespace)
            .list(&ListParams::default())
            .await
        {
            Ok(l) => l,
            Err(e) => return kube_err(e),
        };
        let opts = ExportOptions {
            keep_node: q.keep_node,
        };
        let mut manifests = Vec::new();
        let mut skipped = Vec::new();
        for m in &list.items {
            let live = serde_json::to_value(m).unwrap_or_default();
            match skip_reason(&live) {
                Some(why) => skipped.push(json!({ "name": m.name(), "reason": why })),
                None => manifests.push(sanitize_machine(&live, opts)),
            }
        }
        let files = kustomize_tree(&manifests);
        match q.format.as_deref().unwrap_or("json") {
            "tar" => (
                [
                    (header::CONTENT_TYPE, "application/x-tar".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{}-machines.tar\"", q.namespace),
                    ),
                ],
                tar_bytes(&files),
            )
                .into_response(),
            "json" => {
                let warnings: Vec<Value> = manifests
                    .iter()
                    .flat_map(|m| {
                        let n = m
                            .pointer("/metadata/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        export_warnings(m)
                            .into_iter()
                            .map(move |w| json!({ "name": n, "warning": w }))
                    })
                    .collect();
                Json(json!({
                    "namespace": q.namespace,
                    "count": manifests.len(),
                    "files": files.iter().map(|(p, c)| json!({ "path": p, "content": c })).collect::<Vec<_>>(),
                    "skipped": skipped,
                    "warnings": warnings,
                }))
                .into_response()
            }
            other => err(
                StatusCode::BAD_REQUEST,
                format!("unknown format '{other}'; use json or tar"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Value {
        json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1",
            "kind": "Machine",
            "metadata": {
                "name": "web-1", "namespace": "prod",
                "uid": "abc", "resourceVersion": "12", "generation": 3,
                "creationTimestamp": "2026-01-01T00:00:00Z",
                "managedFields": [{"manager": "veyron"}],
                "ownerReferences": [{"name": "x"}],
                "finalizers": ["kairon.zyvor.dev/f"],
                "labels": {"app.kubernetes.io/managed-by": "veyron", "kairon.zyvor.dev/assigned-node": "n1"},
                "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}", "team": "a"}
            },
            "spec": {"nodeName": "n1", "resources": {"cpu": "2", "memory": "4Gi"}, "network": null,
                     "image": {"imageRef": "ubuntu"}},
            "status": {"phase": "Running", "nodeName": "n1"}
        })
    }

    #[test]
    fn strips_server_managed_fields() {
        let out = sanitize_machine(&live(), ExportOptions::default());
        let meta = out["metadata"].as_object().unwrap();
        let mut keys: Vec<_> = meta.keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["annotations", "labels", "name", "namespace"]);
        assert!(out.get("status").is_none());
        assert!(out["spec"].get("nodeName").is_none());
        assert!(out["spec"].get("network").is_none());
        assert_eq!(out["metadata"]["labels"].as_object().unwrap().len(), 1);
        assert_eq!(out["metadata"]["annotations"]["team"], "a");
        assert!(
            out["metadata"]["annotations"]
                .get("kubectl.kubernetes.io/last-applied-configuration")
                .is_none()
        );
        assert_eq!(out["spec"]["resources"]["cpu"], "2");
    }

    #[test]
    fn keep_node_preserves_pin_and_warns() {
        let out = sanitize_machine(&live(), ExportOptions { keep_node: true });
        assert_eq!(out["spec"]["nodeName"], "n1");
        assert!(export_warnings(&out).iter().any(|w| w.contains("nodeName")));
    }

    #[test]
    fn export_is_idempotent_and_round_trips_through_machine() {
        let once = sanitize_machine(&live(), ExportOptions::default());
        let twice = sanitize_machine(&once, ExportOptions::default());
        assert_eq!(once, twice);
        assert_eq!(to_yaml(&once), to_yaml(&twice));
        // The exported YAML parses back into a typed Machine with the same spec.
        let back: Value = serde_yml::from_str(&to_yaml(&once)).unwrap();
        let m: crate::kairon::Machine = serde_json::from_value(back).unwrap();
        assert_eq!(m.name(), "web-1");
        assert_eq!(m.spec.resources.cpu, "2");
        assert!(m.status.is_none());
    }

    #[test]
    fn empty_labels_map_is_dropped() {
        let mut l = live();
        l["metadata"]["labels"] = json!({"kairon.zyvor.dev/assigned-node": "n1"});
        let out = sanitize_machine(&l, ExportOptions::default());
        assert!(out["metadata"].get("labels").is_none());
    }

    #[test]
    fn owned_and_deleting_machines_are_skipped() {
        assert_eq!(skip_reason(&live()), Some("owned by another resource"));
        let mut l = live();
        l["metadata"]["ownerReferences"] = json!([]);
        assert_eq!(skip_reason(&l), None);
        l["metadata"]["deletionTimestamp"] = json!("2026-01-01T00:00:00Z");
        assert_eq!(skip_reason(&l), Some("being deleted"));
    }

    #[test]
    fn cloud_init_secrets_warn() {
        let m = json!({"spec": {"cloudInit": {"writeFiles": [{"path": "/etc/x", "content": "password=hunter2"}]}}});
        assert_eq!(export_warnings(&m).len(), 2);
        assert!(export_warnings(&json!({"spec": {}})).is_empty());
    }

    #[test]
    fn kustomize_tree_lists_sorted_resources() {
        let a = json!({"metadata": {"name": "b"}});
        let b = json!({"metadata": {"name": "a"}});
        let files = kustomize_tree(&[a, b]);
        assert_eq!(files[0].0, "kustomization.yaml");
        assert!(
            files[0]
                .1
                .contains("  - machines/a.yaml\n  - machines/b.yaml\n")
        );
        assert_eq!(files[1].0, "machines/a.yaml");
        assert!(kustomize_tree(&[])[0].1.contains("resources: []"));
    }

    #[test]
    fn tar_has_valid_headers_and_padding() {
        let t = tar_bytes(&[("a.yaml".into(), "x: 1\n".into())]);
        assert_eq!(t.len(), 512 + 512 + 1024);
        assert_eq!(&t[257..262], b"ustar");
        assert_eq!(&t[512..517], b"x: 1\n");
        // checksum field verifies
        let mut h = t[..512].to_vec();
        let stored = u32::from_str_radix(std::str::from_utf8(&h[148..154]).unwrap(), 8).unwrap();
        h[148..156].copy_from_slice(b"        ");
        assert_eq!(h.iter().map(|b| *b as u32).sum::<u32>(), stored);
    }

    #[test]
    fn name_validation() {
        assert!(valid_k8s_name("web-1"));
        assert!(!valid_k8s_name("../x"));
        assert!(!valid_k8s_name("Web"));
        assert!(!valid_k8s_name(""));
    }
}
