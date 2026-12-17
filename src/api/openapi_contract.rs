// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The OpenAPI 3.0 document `veyron api-spec` and `GET /api/openapi.json` serve.
//!
//! Machine, snapshot, node, network-attachment and health routes are described here, with
//! request and response schemas derived (schemars) from the very Rust types the handlers
//! deserialize and serialize. The older, hand-listed routes in [`crate::api::openapi`] (events,
//! RDP) are converted and merged in unless this module already documents the same method.
//!
//! Nothing here is trusted on its own: the tests in this file compare the document with the
//! mounted router (every path and method), with real serialized values, and with the checked-in
//! `integrations/spec/veyron-openapi.json` that the Python/Go SDKs and the Terraform provider
//! are built from. Regenerate that file with
//!
//! ```text
//! veyron api-spec --format json --output integrations/spec/veyron-openapi.json --force
//! python3 integrations/sdk/generate.py
//! ```

use schemars::JsonSchema;
use schemars::r#gen::{SchemaGenerator, SchemaSettings};
use serde_json::{Map, Value, json};

use crate::api::contract_types::{
    CreateSnapshotResult, CreateVmResult, DeleteSnapshotResult, HealthData, MessageResult,
    NadChange, RestartInProgress, RestoreResult,
};
use crate::api::handlers::multus::{CreateNadRequest, NadRecord};
use crate::api::handlers::snapshots::{
    CreateSnapshotRequest as CreateSnapshotWithVmRequest, SnapshotResponse,
};
use crate::api::http_server::web::resources::{
    CreateSnapshotRequest, NodeItem, RestoreSnapshotRequest,
};
use crate::api::http_server::web::vm::{CreateVmRequest, UpdateVmRequest};
use crate::api::kairon_ops::SnapshotRecord;
use crate::tui::state::VmInfo;

/// Tags whose operations the SDK generator turns into client methods.
pub const SDK_TAGS: [&str; 5] = ["health", "vms", "snapshots", "nodes", "network"];

struct Doc {
    generator: SchemaGenerator,
    paths: Map<String, Value>,
}

fn schema_of<T: JsonSchema>(generator: &mut SchemaGenerator) -> Value {
    serde_json::to_value(generator.subschema_for::<T>()).unwrap_or(Value::Null)
}

fn path_param(name: &str) -> Value {
    json!({"name": name, "in": "path", "required": true, "schema": {"type": "string"}})
}

fn query_param(name: &str, description: &str) -> Value {
    json!({"name": name, "in": "query", "description": description, "schema": {"type": "string"}})
}

fn array_of(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

fn free_object() -> Value {
    json!({"type": "object"})
}

fn response(description: &str, schema: Value) -> Value {
    json!({"description": description, "content": {"application/json": {"schema": schema}}})
}

/// One operation. `enveloped` is false for the few routes that answer a bare JSON body instead
/// of `{status, success, data, error, metadata}`.
struct Op<'a> {
    id: &'a str,
    summary: &'a str,
    tag: &'a str,
    params: Vec<Value>,
    body: Option<(Value, bool)>,
    responses: Vec<(u16, &'a str, Value)>,
    enveloped: bool,
}

impl Doc {
    fn add(&mut self, method: &str, path: &str, op: Op) {
        let mut o = Map::new();
        o.insert("operationId".into(), json!(op.id));
        o.insert("summary".into(), json!(op.summary));
        o.insert("tags".into(), json!([op.tag]));
        if !op.params.is_empty() {
            o.insert("parameters".into(), Value::Array(op.params));
        }
        if let Some((schema, required)) = op.body {
            o.insert(
                "requestBody".into(),
                json!({"required": required, "content": {"application/json": {"schema": schema}}}),
            );
        }
        let mut responses = Map::new();
        for (code, description, schema) in op.responses {
            responses.insert(code.to_string(), response(description, schema));
        }
        o.insert("responses".into(), Value::Object(responses));
        if !op.enveloped {
            o.insert("x-veyron-envelope".into(), json!(false));
        }
        self.insert_op(path, method, Value::Object(o));
    }

    fn insert_op(&mut self, path: &str, method: &str, op: Value) {
        self.paths
            .entry(path.to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .expect("path item is an object")
            .insert(method.to_string(), op);
    }
}

fn ns_name() -> Vec<Value> {
    vec![path_param("ns"), path_param("name")]
}

fn contract_paths(doc: &mut Doc) {
    let message = schema_of::<MessageResult>(&mut doc.generator);

    // ---- health ----
    let health = schema_of::<HealthData>(&mut doc.generator);
    doc.add(
        "get",
        "/api/v1/health",
        Op {
            id: "healthCheck",
            summary: "Health check",
            tag: "health",
            params: vec![],
            body: None,
            responses: vec![(200, "Health document", health)],
            enveloped: true,
        },
    );

    // ---- machines ----
    let vm_list = array_of(schema_of::<VmInfo>(&mut doc.generator));
    let create_req = schema_of::<CreateVmRequest>(&mut doc.generator);
    let create_res = schema_of::<CreateVmResult>(&mut doc.generator);
    doc.add(
        "get",
        "/api/v1/vms",
        Op {
            id: "listVMs",
            summary: "List machines",
            tag: "vms",
            params: vec![query_param(
                "namespace",
                "Namespace to list (the server default when omitted). `ns` is accepted as an alias.",
            )],
            body: None,
            responses: vec![(200, "Machines", vm_list)],
            enveloped: true,
        },
    );
    doc.add(
        "post",
        "/api/v1/vms",
        Op {
            id: "createVM",
            summary: "Create a machine",
            tag: "vms",
            params: vec![],
            body: Some((create_req, true)),
            responses: vec![(200, "Created; the guest boots asynchronously", create_res)],
            enveloped: true,
        },
    );
    doc.add(
        "get",
        "/api/v1/vms/{ns}/{name}",
        Op {
            id: "getVM",
            summary: "Get one machine",
            tag: "vms",
            params: ns_name(),
            body: None,
            responses: vec![(
                200,
                "The full Machine object as stored (free-form, not a stable schema)",
                free_object(),
            )],
            enveloped: true,
        },
    );
    let update_req = schema_of::<UpdateVmRequest>(&mut doc.generator);
    doc.add(
        "put",
        "/api/v1/vms/{ns}/{name}",
        Op {
            id: "updateVM",
            summary: "Hot-plug CPU and/or memory",
            tag: "vms",
            params: ns_name(),
            body: Some((update_req, true)),
            responses: vec![(200, "Updated", message.clone())],
            enveloped: true,
        },
    );
    doc.add(
        "delete",
        "/api/v1/vms/{ns}/{name}",
        Op {
            id: "deleteVM",
            summary: "Delete a machine",
            tag: "vms",
            params: ns_name(),
            body: None,
            responses: vec![(200, "Deleted", message.clone())],
            enveloped: true,
        },
    );
    for (action, id, summary, done) in [
        ("start", "startVM", "Start a machine", "Started"),
        ("stop", "stopVM", "Stop a machine", "Stopped"),
    ] {
        doc.add(
            "post",
            &format!("/api/v1/vms/{{ns}}/{{name}}/{action}"),
            Op {
                id,
                summary,
                tag: "vms",
                params: ns_name(),
                body: None,
                responses: vec![(200, done, message.clone())],
                enveloped: true,
            },
        );
    }
    let in_progress = schema_of::<RestartInProgress>(&mut doc.generator);
    doc.add(
        "post",
        "/api/v1/vms/{ns}/{name}/restart",
        Op {
            id: "restartVM",
            summary: "Restart a machine",
            tag: "vms",
            params: ns_name(),
            body: None,
            responses: vec![
                (200, "Restarted", message.clone()),
                (
                    202,
                    "Still restarting when the reply window closed",
                    in_progress,
                ),
            ],
            enveloped: true,
        },
    );

    // ---- snapshots ----
    let snap_list = array_of(schema_of::<SnapshotRecord>(&mut doc.generator));
    let snap_req = schema_of::<CreateSnapshotRequest>(&mut doc.generator);
    let snap_res = schema_of::<CreateSnapshotResult>(&mut doc.generator);
    let with_vm_req = schema_of::<CreateSnapshotWithVmRequest>(&mut doc.generator);
    let with_vm_res = schema_of::<SnapshotResponse>(&mut doc.generator);
    let delete_res = schema_of::<DeleteSnapshotResult>(&mut doc.generator);
    let restore_req = schema_of::<RestoreSnapshotRequest>(&mut doc.generator);
    let restore_res = schema_of::<RestoreResult>(&mut doc.generator);
    doc.add(
        "get",
        "/api/v1/snapshots",
        Op {
            id: "listSnapshots",
            summary: "List snapshots in a namespace",
            tag: "snapshots",
            params: vec![query_param(
                "namespace",
                "Namespace to list (the server default when omitted)",
            )],
            body: None,
            responses: vec![(200, "Snapshots", snap_list.clone())],
            enveloped: true,
        },
    );
    doc.add(
        "post",
        "/api/v1/snapshots",
        Op {
            id: "createSnapshotByBody",
            summary: "Snapshot a machine named in the body (bare response, no envelope)",
            tag: "snapshots",
            params: vec![query_param(
                "namespace",
                "Namespace of the machine when the body has none",
            )],
            body: Some((with_vm_req, true)),
            responses: vec![(200, "Created", with_vm_res)],
            enveloped: false,
        },
    );
    doc.add(
        "get",
        "/api/v1/snapshots/{ns}/{vm}",
        Op {
            id: "listVMSnapshots",
            summary: "List snapshots of one machine",
            tag: "snapshots",
            params: vec![path_param("ns"), path_param("vm")],
            body: None,
            responses: vec![(200, "Snapshots", snap_list)],
            enveloped: true,
        },
    );
    doc.add(
        "post",
        "/api/v1/snapshots/{ns}/{vm}/create",
        Op {
            id: "createSnapshot",
            summary: "Snapshot a machine",
            tag: "snapshots",
            params: vec![path_param("ns"), path_param("vm")],
            body: Some((snap_req, true)),
            responses: vec![(
                200,
                "Created (a checkpoint may still be saving: see status)",
                snap_res,
            )],
            enveloped: true,
        },
    );
    doc.add(
        "post",
        "/api/v1/snapshots/{ns}/{name}/delete",
        Op {
            id: "deleteSnapshot",
            summary: "Delete a snapshot",
            tag: "snapshots",
            params: ns_name(),
            body: None,
            responses: vec![(200, "Deleted", delete_res)],
            enveloped: true,
        },
    );
    doc.add(
        "post",
        "/api/v1/snapshots/{ns}/{name}/restore",
        Op {
            id: "restoreSnapshot",
            summary: "Restore a snapshot",
            tag: "snapshots",
            params: ns_name(),
            body: Some((restore_req, false)),
            responses: vec![(200, "Restored or restore started", restore_res)],
            enveloped: true,
        },
    );

    // ---- nodes ----
    let nodes = array_of(schema_of::<NodeItem>(&mut doc.generator));
    doc.add(
        "get",
        "/api/v1/nodes",
        Op {
            id: "listNodes",
            summary: "List cluster nodes",
            tag: "nodes",
            params: vec![],
            body: None,
            responses: vec![(200, "Nodes", nodes)],
            enveloped: true,
        },
    );

    // ---- network attachment definitions (bare JSON, no envelope) ----
    let nads = array_of(schema_of::<NadRecord>(&mut doc.generator));
    let nad_req = schema_of::<CreateNadRequest>(&mut doc.generator);
    let nad_change = schema_of::<NadChange>(&mut doc.generator);
    doc.add(
        "get",
        "/api/v1/network/nads",
        Op {
            id: "listNADs",
            summary: "List network attachment definitions (an empty list when Multus is absent)",
            tag: "network",
            params: vec![query_param(
                "namespace",
                "Namespace, or `all` (the default)",
            )],
            body: None,
            responses: vec![(200, "Network attachment definitions", nads)],
            enveloped: false,
        },
    );
    doc.add(
        "post",
        "/api/v1/network/nads",
        Op {
            id: "createNAD",
            summary: "Create a network attachment definition",
            tag: "network",
            params: vec![],
            body: Some((nad_req, true)),
            responses: vec![(201, "Created", nad_change.clone())],
            enveloped: false,
        },
    );
    doc.add(
        "delete",
        "/api/v1/network/nads/{ns}/{name}",
        Op {
            id: "deleteNAD",
            summary: "Delete a network attachment definition",
            tag: "network",
            params: ns_name(),
            body: None,
            responses: vec![(200, "Deleted", nad_change)],
            enveloped: false,
        },
    );
}

/// Convert the older struct-based document into OpenAPI path items and schemas.
fn legacy(doc: &mut Doc, schemas: &mut Map<String, Value>, tags: &mut Vec<Value>) {
    let old = crate::api::openapi::generate_default_spec();
    let mut keys: Vec<_> = old.paths.keys().cloned().collect();
    keys.sort();
    let mut used = std::collections::BTreeSet::new();
    for path in keys {
        let item = &old.paths[&path];
        let mut methods: Vec<_> = item.operations.keys().cloned().collect();
        methods.sort();
        for method in methods {
            if doc.paths.get(&path).and_then(|p| p.get(&method)).is_some() {
                continue;
            }
            let op = &item.operations[&method];
            let mut o = Map::new();
            o.insert("operationId".into(), json!(op.operation_id));
            o.insert("summary".into(), json!(op.summary));
            if let Some(d) = &op.description {
                o.insert("description".into(), json!(d));
            }
            o.insert("tags".into(), json!(op.tags));
            let params: Vec<Value> = op
                .parameters
                .iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "in": p.location.to_string(),
                        "required": p.required,
                        "description": p.description,
                        "schema": {"type": p.schema_type},
                    })
                })
                .collect();
            if !params.is_empty() {
                o.insert("parameters".into(), Value::Array(params));
            }
            let mut responses = Map::new();
            let mut codes: Vec<_> = op.responses.keys().cloned().collect();
            codes.sort();
            for code in codes {
                let r = &op.responses[&code];
                let mut v = json!({"description": r.description});
                if let Some(ct) = &r.content_type {
                    let schema = match &r.schema_ref {
                        Some(name) => {
                            if let Some(n) = name.rsplit('/').next() {
                                used.insert(n.to_string());
                            }
                            json!({"$ref": name})
                        }
                        None => free_object(),
                    };
                    let mut content = Map::new();
                    content.insert(ct.clone(), json!({"schema": schema}));
                    v["content"] = Value::Object(content);
                }
                responses.insert(code, v);
            }
            o.insert("responses".into(), Value::Object(responses));
            doc.insert_op(&path, &method, Value::Object(o));
        }
    }
    let mut names: Vec<_> = old.components.schemas.keys().cloned().collect();
    names.sort();
    for name in names {
        if !used.contains(&name) || schemas.contains_key(&name) {
            continue;
        }
        let s = &old.components.schemas[&name];
        let mut props = Map::new();
        for (p, d) in &s.properties {
            props.insert(
                p.clone(),
                json!({"type": d.prop_type, "description": d.description}),
            );
        }
        let mut required = s.required.clone();
        required.sort();
        schemas.insert(
            name,
            json!({
                "type": s.schema_type,
                "description": s.description,
                "required": required,
                "properties": props,
            }),
        );
    }
    let mut old_tags = old.tags.clone();
    old_tags.sort_by(|a, b| a.name.cmp(&b.name));
    for t in old_tags {
        if !tags.iter().any(|x| x["name"] == t.name) {
            tags.push(json!({"name": t.name, "description": t.description}));
        }
    }
}

/// The complete OpenAPI 3.0.3 document. Deterministic: keys are sorted, nothing is timestamped.
pub fn generate_openapi_document() -> Value {
    let mut doc = Doc {
        generator: SchemaGenerator::new(SchemaSettings::openapi3()),
        paths: Map::new(),
    };
    contract_paths(&mut doc);

    let mut schemas = Map::new();
    for (name, schema) in doc.generator.take_definitions() {
        schemas.insert(name, serde_json::to_value(schema).unwrap_or(Value::Null));
    }

    let mut tags = vec![
        json!({"name": "health", "description": "Health check"}),
        json!({"name": "network", "description": "Multus network attachment definitions"}),
        json!({"name": "nodes", "description": "Cluster nodes"}),
        json!({"name": "snapshots", "description": "Machine snapshots and checkpoints"}),
        json!({"name": "vms", "description": "Machines (Kairon virtual machines)"}),
    ];
    legacy(&mut doc, &mut schemas, &mut tags);

    json!({
        "openapi": "3.0.3",
        "info": {
            "title": "Veyron API",
            "version": "1.0.0",
            "description": "Generated by `veyron api-spec` from the server code; do not edit by hand. \
    Most responses are wrapped in the envelope {status, success, data, error, metadata} and the \
    response schemas below describe `data`; operations marked `x-veyron-envelope: false` answer a bare \
    body. Machine, snapshot, node, network-attachment and health schemas are derived from the Rust \
    types the handlers use; the events and RDP operations were listed by hand in src/api/openapi.rs."
        },
        "servers": [{"url": "http://localhost:8080", "description": "Local development server"}],
        "security": [{"bearerAuth": []}, {"apiKey": []}],
        "tags": tags,
        "paths": doc.paths,
        "components": {
            "securitySchemes": {
                "bearerAuth": {"type": "http", "scheme": "bearer", "bearerFormat": "JWT", "description": "Bearer token authentication"},
                "apiKey": {"type": "apiKey", "in": "header", "name": "X-API-Key", "description": "API key authentication via X-API-Key header"}
            },
            "schemas": schemas,
        },
    })
}

/// Pretty JSON with a trailing newline: the exact bytes of the checked-in spec file.
pub fn spec_json_text() -> String {
    let mut s = serde_json::to_string_pretty(&generate_openapi_document())
        .unwrap_or_else(|_| "{}".to_string());
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const METHODS: [&str; 5] = ["get", "post", "put", "delete", "patch"];

    fn doc() -> Value {
        generate_openapi_document()
    }

    /// Concrete request path for a documented one: every `{param}` becomes `x`.
    fn concrete(path: &str) -> String {
        path.split('/')
            .map(|seg| if seg.starts_with('{') { "x" } else { seg })
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Methods the mounted router (auth middleware included) allows on `path`, learned from the
    /// `Allow` header of the 405 it answers for a method no route uses. `None` when the router
    /// has no such path.
    async fn router_methods(path: &str) -> Option<Vec<String>> {
        use crate::api::http_server::web::{WebState, build_router};
        use axum::body::Body;
        use tower::ServiceExt;
        let mut st = WebState::for_router_test();
        st.api_key = Some("k-admin".into());
        let app = build_router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
        let req = axum::http::Request::builder()
            .method("PROPFIND")
            .uri(concrete(path))
            .header("x-api-key", "k-admin")
            .body(Body::empty())
            .expect("request");
        let resp = app.oneshot(req).await.expect("router never errors");
        if resp.status().as_u16() != 405 {
            return None;
        }
        let allow = resp.headers().get("allow")?.to_str().ok()?.to_string();
        let mut m: Vec<String> = allow
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "head" && s != "options")
            .collect();
        m.sort();
        Some(m)
    }

    #[tokio::test]
    async fn every_documented_path_is_mounted_with_the_same_methods() {
        let d = doc();
        let paths = d["paths"].as_object().expect("paths");
        assert!(paths.len() >= 15, "spec lost its paths: {}", paths.len());
        let mut problems = Vec::new();
        for (path, item) in paths {
            let mut documented: Vec<String> = item
                .as_object()
                .expect("path item")
                .keys()
                .filter(|k| METHODS.contains(&k.as_str()))
                .cloned()
                .collect();
            documented.sort();
            match router_methods(path).await {
                None => problems.push(format!("{path}: not mounted in the router")),
                Some(mounted) if mounted != documented => problems.push(format!(
                    "{path}: documented {documented:?}, router serves {mounted:?}"
                )),
                Some(_) => {}
            }
        }
        assert!(
            problems.is_empty(),
            "spec and router disagree:\n{}",
            problems.join("\n")
        );
    }

    #[test]
    fn checked_in_spec_equals_the_generated_one() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("integrations/spec/veyron-openapi.json");
        let on_disk =
            std::fs::read_to_string(&file).expect("integrations/spec/veyron-openapi.json");
        assert!(
            on_disk == spec_json_text(),
            "integrations/spec/veyron-openapi.json is stale. Regenerate it with:\n  \
             veyron api-spec --format json --output integrations/spec/veyron-openapi.json --force\n  \
             python3 integrations/sdk/generate.py"
        );
    }

    #[test]
    fn document_is_deterministic() {
        assert_eq!(spec_json_text(), spec_json_text());
    }

    #[test]
    fn every_ref_resolves_and_operation_ids_are_unique() {
        let d = doc();
        let schemas = d["components"]["schemas"].as_object().expect("schemas");
        let text = d.to_string();
        let mut rest = text.as_str();
        while let Some(i) = rest.find("#/components/schemas/") {
            rest = &rest[i + "#/components/schemas/".len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            assert!(schemas.contains_key(&name), "dangling $ref to {name}");
        }
        let mut ids = std::collections::BTreeSet::new();
        for item in d["paths"].as_object().expect("paths").values() {
            for (m, op) in item.as_object().expect("item") {
                if METHODS.contains(&m.as_str()) {
                    let id = op["operationId"].as_str().expect("operationId");
                    assert!(ids.insert(id.to_string()), "duplicate operationId {id}");
                }
            }
        }
    }

    /// Check `value` against the component schema `name`: required keys present, no keys the
    /// schema does not list, scalar types right. This is the check that a handler and its schema
    /// cannot drift: `value` comes from serializing the real Rust type.
    fn conforms(d: &Value, name: &str, value: &Value) {
        let schema = &d["components"]["schemas"][name];
        assert!(schema.is_object(), "no schema {name}");
        let props = schema["properties"].as_object().expect("properties");
        let obj = value
            .as_object()
            .unwrap_or_else(|| panic!("{name}: not an object"));
        for req in schema["required"].as_array().cloned().unwrap_or_default() {
            let k = req.as_str().expect("required name");
            assert!(
                obj.contains_key(k),
                "{name}: serialized value lacks required `{k}`"
            );
        }
        for (k, v) in obj {
            let p = props
                .get(k)
                .unwrap_or_else(|| panic!("{name}: serialized key `{k}` is not in the schema"));
            if v.is_null() {
                assert!(
                    p["nullable"] == json!(true),
                    "{name}.{k}: null but the schema is not nullable"
                );
                continue;
            }
            if let Some(t) = p["type"].as_str() {
                let ok = match t {
                    "string" => v.is_string(),
                    "integer" => v.is_i64() || v.is_u64(),
                    "number" => v.is_number(),
                    "boolean" => v.is_boolean(),
                    "array" => v.is_array(),
                    "object" => v.is_object(),
                    _ => true,
                };
                assert!(ok, "{name}.{k}: value {v} is not of type {t}");
            }
        }
    }

    #[test]
    fn real_serialized_values_match_their_schemas() {
        use crate::api::contract_types::*;
        let d = doc();
        fn ser<T: serde::Serialize>(v: &T) -> Value {
            serde_json::to_value(v).expect("serializes")
        }
        conforms(&d, "Message", &ser(&MessageResult::new("x")));
        conforms(
            &d,
            "RestartInProgress",
            &ser(&RestartInProgress {
                in_progress: true,
                vm: "v".into(),
                namespace: "n".into(),
                message: "m".into(),
            }),
        );
        conforms(
            &d,
            "CreateVmResult",
            &ser(&CreateVmResult {
                message: "m".into(),
                name: "v".into(),
                namespace: "n".into(),
                started: true,
                internet: InternetNote {
                    applied: false,
                    skipped: true,
                },
                ssh_port: None,
                ssh_user: None,
            }),
        );
        conforms(
            &d,
            "CreateSnapshotResult",
            &ser(&CreateSnapshotResult {
                message: "m".into(),
                status: "Ready".into(),
                name: "s".into(),
                vm_name: "v".into(),
                kind: "disk".into(),
                type_label: "Disk (CSI)".into(),
                consistency: None,
            }),
        );
        conforms(
            &d,
            "DeleteSnapshotResult",
            &ser(&DeleteSnapshotResult {
                message: "m".into(),
                note: None,
            }),
        );
        for r in [
            RestoreResult {
                name: "s".into(),
                vm_name: "v".into(),
                kind: "vm-state".into(),
                in_place: true,
                status: Some("Ready".into()),
                message: "m".into(),
                restored_vm: None,
                claims: None,
            },
            RestoreResult {
                name: "s".into(),
                vm_name: "v".into(),
                kind: "disk".into(),
                in_place: false,
                status: None,
                message: "m".into(),
                restored_vm: Some("v2".into()),
                claims: Some([("root".to_string(), "v2-root".to_string())].into()),
            },
        ] {
            conforms(&d, "RestoreResult", &ser(&r));
        }
        conforms(
            &d,
            "HealthData",
            &ser(&HealthData {
                status: "healthy".into(),
                version: "v1".into(),
                service: "veyron-api".into(),
                kubevirt_disk_image_registry: None,
                cluster_context: "c".into(),
            }),
        );
        conforms(
            &d,
            "NadChange",
            &ser(&NadChange {
                status: "created".into(),
                name: Some("n".into()),
                namespace: "default".into(),
            }),
        );
        conforms(
            &d,
            "NadRecord",
            &ser(&NadRecord {
                name: "n".into(),
                namespace: "default".into(),
                config: "{}".into(),
                scope: "namespace".into(),
            }),
        );
        let vm = VmInfo {
            name: "v".into(),
            namespace: "default".into(),
            status: "Running".into(),
            cpu: "2".into(),
            memory: "4Gi".into(),
            age: "1d".into(),
            ready: true,
            disk: "10Gi".into(),
            ip: "10.0.0.1".into(),
            node: "n1".into(),
            veyron_managed: None,
            drift_detected: None,
            drift_message: None,
            guest_agent_connected: Some(true),
            gpu_count: None,
            os: None,
            cdroms: vec![],
            access: None,
            backend: None,
            can_fork: None,
            fork_blocker: None,
            message: None,
            control: None,
            power_operation: None,
            lease_expires_at: None,
        };
        conforms(&d, "VmInfo", &ser(&vm));
        let snap = SnapshotRecord {
            name: "s".into(),
            vm_name: "v".into(),
            namespace: "default".into(),
            status: "Ready".into(),
            ready: true,
            reason: None,
            age: "1d".into(),
            kind: "disk",
            type_label: "Disk (CSI)",
            size: None,
            created: None,
            consistency: Some("quiesced"),
            require_quiesce: None,
        };
        conforms(&d, "SnapshotRecord", &ser(&snap));
    }

    #[test]
    fn deserializable_request_examples_match_the_request_schemas() {
        // Each body below is accepted by the handler's own Deserialize type and uses only
        // properties the schema lists (aliases such as `name` are documented by the canonical
        // property instead).
        let d = doc();
        let create: CreateVmRequest = serde_json::from_value(json!({
            "name": "vm1", "namespace": "ns", "template": "ubuntu", "profile": "small",
            "cpus": 2, "memory": "4Gi", "disk_size": "20Gi", "cloud_init": "#cloud-config",
            "start": false, "instance_type": "u1.large"
        }))
        .expect("create body");
        let _ = create;
        let props = d["components"]["schemas"]["CreateVmRequest"]["properties"]
            .as_object()
            .expect("props");
        for k in [
            "name",
            "namespace",
            "template",
            "profile",
            "cpus",
            "memory",
            "disk_size",
            "cloud_init",
            "start",
            "instance_type",
        ] {
            assert!(props.contains_key(k), "CreateVmRequest lacks {k}");
        }
        assert_eq!(
            d["components"]["schemas"]["CreateVmRequest"]["required"],
            json!(["name"])
        );
        let _: UpdateVmRequest =
            serde_json::from_value(json!({"cpus": 4, "memory": "8Gi"})).expect("update body");
        let _: RestoreSnapshotRequest =
            serde_json::from_value(json!({"new_name": "x"})).expect("restore body");
        let _: CreateSnapshotRequest =
            serde_json::from_value(json!({"snapshot_name": "x", "app_consistent": true}))
                .expect("snapshot body");
    }
}
