// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A fake API server holding one Machine, with a controller that takes a while to stop it.

use crate::kube::KubeClient;
use axum::http::{Method, Request, Response};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

pub(crate) struct Fake {
    pub machine: Value,
    rv: u64,
    /// How long the guest takes to power off.
    stop_after: Duration,
    off_since: Option<Instant>,
    /// Every `spec.powerState` written, in order.
    pub power_writes: Vec<String>,
    /// Bodies of ConfigMap writes (the SOC audit log lives in one).
    pub configmaps: Vec<String>,
    /// Refuse a `spec.resources` patch with this message.
    pub refuse_resources: Option<String>,
}

impl Fake {
    pub fn power(&self) -> &str {
        self.machine["spec"]["powerState"]
            .as_str()
            .unwrap_or("Running")
    }

    /// The guest finished powering off before anyone looked.
    pub fn stopped_already(&mut self) {
        self.off_since = Some(Instant::now());
    }

    fn view(&mut self) -> Value {
        let off = matches!(self.power(), "Halted" | "Stopped");
        let stopped = off
            && self
                .off_since
                .is_some_and(|since| since.elapsed() >= self.stop_after);
        let phase = if stopped { "Halted" } else { "Running" };
        let mut m = self.machine.clone();
        m["metadata"]["resourceVersion"] = json!(self.rv.to_string());
        m["status"] = json!({"phase": phase, "runtimeID": "r1", "nodeName": "n1"});
        m
    }
}

fn merge(into: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *into = patch.clone();
        return;
    };
    if !into.is_object() {
        *into = json!({});
    }
    let into = into.as_object_mut().expect("object");
    for (k, v) in patch {
        if v.is_null() {
            into.remove(k);
        } else {
            merge(into.entry(k.clone()).or_insert(Value::Null), v);
        }
    }
}

fn status(code: u16, message: &str) -> (u16, Value) {
    let reason = if code == 404 { "NotFound" } else { "Conflict" };
    (
        code,
        json!({"kind": "Status", "apiVersion": "v1", "status": "Failure",
               "reason": reason, "message": message, "code": code}),
    )
}

pub(crate) fn fake(name: &str, stop_after: Duration) -> (KubeClient, Arc<Mutex<Fake>>) {
    let state = Arc::new(Mutex::new(Fake {
        machine: json!({
            "apiVersion": "kairon.zyvor.dev/v1alpha1", "kind": "Machine",
            "metadata": {"name": name, "namespace": "default", "uid": name},
            "spec": {"image": {}, "resources": {"cpu": "2", "memory": "4Gi"},
                     "powerState": "Running"},
        }),
        rv: 1,
        stop_after,
        off_since: None,
        power_writes: Vec::new(),
        configmaps: Vec::new(),
        refuse_resources: None,
    }));
    let seen = state.clone();
    let name = name.to_string();
    let svc = tower::service_fn(move |req: Request<kube::client::Body>| {
        let seen = seen.clone();
        let name = name.clone();
        async move {
            let method = req.method().clone();
            let path = req.uri().path().to_string();
            let body = req.into_body().collect_bytes().await.expect("body");
            let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let mut f = seen.lock().unwrap();
            let (code, reply) = if path.ends_with(&format!("/machines/{name}")) {
                if method == Method::PATCH {
                    let rv = sent["metadata"]["resourceVersion"].as_str();
                    if rv.is_some_and(|rv| rv != f.rv.to_string()) {
                        status(409, "the object has been modified")
                    } else if let (Some(why), false) =
                        (&f.refuse_resources, sent["spec"]["resources"].is_null())
                    {
                        status(409, why)
                    } else {
                        if let Some(p) = sent["spec"]["powerState"].as_str() {
                            f.power_writes.push(p.to_string());
                            if p == "Running" {
                                f.off_since = None;
                            } else {
                                f.off_since.get_or_insert_with(Instant::now);
                            }
                        }
                        let mut patch = sent.clone();
                        if let Some(m) = patch["metadata"].as_object_mut() {
                            m.remove("resourceVersion");
                        }
                        merge(&mut f.machine, &patch);
                        f.rv += 1;
                        (200, f.view())
                    }
                } else {
                    (200, f.view())
                }
            } else if path.ends_with("/machines") {
                (
                    200,
                    json!({"apiVersion": "kairon.zyvor.dev/v1alpha1", "kind": "MachineList",
                             "metadata": {}, "items": [f.view()]}),
                )
            } else if path == "/api/v1/namespaces/default" {
                (
                    200,
                    json!({"apiVersion": "v1", "kind": "Namespace",
                             "metadata": {"name": "default"}}),
                )
            } else if path.contains("/configmaps") && method != Method::GET {
                f.configmaps
                    .push(String::from_utf8_lossy(&body).into_owned());
                (200, sent)
            } else {
                status(404, "not found")
            };
            Ok::<_, std::convert::Infallible>(
                Response::builder()
                    .status(code)
                    .body(kube::client::Body::from(
                        serde_json::to_vec(&reply).unwrap(),
                    ))
                    .unwrap(),
            )
        }
    });
    (
        KubeClient::from_client(kube::Client::new(svc, "default")),
        state,
    )
}
