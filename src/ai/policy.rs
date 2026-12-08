// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Natural-language guardrails: a sentence becomes a VeyronPolicy whose CEL
//! rules use the operator's variables, dry-run against the VMs that exist now.
//! Saving goes through a proposal. Policies audit and warn; they never block.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use axum::{Extension, Json, extract::State, response::IntoResponse, response::Response};
use k8s_openapi::api::core::v1::{ConfigMap, Service};
use kube::Api;
use kube::api::ListParams;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::err;
use super::cel::{Env, Program, Val};
use super::llm::OpenAiBackend;
use super::registry::{self, safe_name};
use crate::api::auth_context::{AuthContext, role_rank};
use crate::api::http_server::web::{ApiRole, SharedState};
use crate::kairon::Machine;
use crate::operator_crds::PolicyLabelSelector;

/// CEL variables a guardrail rule can read.
pub const VARIABLES: &[(&str, &str)] = &[
    ("cpu_cores", "uint: vCPU cores per socket"),
    ("cpu_sockets", "uint"),
    ("cpu_threads", "uint"),
    ("memory_size", "string, e.g. \"8Gi\""),
    ("memory_gib", "double: memory in GiB"),
    ("enable_tpm", "bool"),
    ("enable_rng", "bool"),
    ("has_cloud_init", "bool"),
    (
        "has_eviction_strategy",
        "bool: can live-migrate on node drain",
    ),
    ("has_firmware", "bool"),
    ("has_features", "bool"),
    ("num_disks", "uint"),
    ("num_interfaces", "uint"),
    ("template", "string: OS template name"),
    ("name", "string"),
    ("namespace", "string"),
    ("running", "bool"),
    ("rdp_exposed", "bool: a Service exposes RDP (3389)"),
    (
        "internet_egress",
        "bool: the Machine's egress policy lets the guest reach the internet",
    ),
    ("gpu_count", "int"),
    (
        "has_snapshot_schedule",
        "bool: an enabled snapshot schedule exists",
    ),
    ("labels", "map(string, string): VM labels"),
];

#[derive(Default)]
pub struct Facts {
    rdp: BTreeSet<(String, String)>,
    schedules: BTreeSet<(String, String)>,
}

pub async fn facts(client: &kube::Client) -> Facts {
    let mut f = Facts::default();
    if let Ok(l) = Api::<Service>::all(client.clone())
        .list(&ListParams::default())
        .await
    {
        for s in l.items {
            let ns = s.metadata.namespace.clone().unwrap_or_default();
            let Some(spec) = s.spec else { continue };
            // RDP exposure and create-time expose label their Service differently.
            let vm = s.metadata.labels.as_ref().and_then(|l| {
                l.get("veyron.io/vm-name")
                    .or_else(|| l.get("veyron.io/expose-for-vm"))
                    .cloned()
            });
            let rdp = spec.ports.unwrap_or_default().iter().any(|p| {
                p.port == 3389
                    || matches!(
                        &p.target_port,
                        Some(k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::Int(3389))
                    )
            });
            if let (Some(vm), true) = (vm, rdp) {
                f.rdp.insert((ns, vm));
            }
        }
    }
    let lp = ListParams::default().labels("veyron.io/type=snapshot-schedule");
    if let Ok(l) = Api::<ConfigMap>::all(client.clone()).list(&lp).await {
        for cm in l.items {
            let ns = cm.metadata.namespace.clone().unwrap_or_default();
            let rec: Value = cm
                .data
                .as_ref()
                .and_then(|d| d.get("schedule.json"))
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            if rec["enabled"].as_bool() == Some(true) {
                if let Some(vm) = rec["vm_name"].as_str() {
                    f.schedules.insert((ns, vm.to_string()));
                }
            }
        }
    }
    f
}

/// Variables a Kairon Machine has no equivalent for. A rule that reads one is reported as not
/// evaluated, never as passed.
const UNSUPPORTED: &[&str] = &[
    "enable_rng",
    "has_eviction_strategy",
    "has_features",
    "has_firmware",
    "num_disks",
];

fn is_private_cidr(cidr: &str) -> bool {
    let Ok((addr, len)) = crate::kairon::egress::parse_cidr(cidr) else {
        return false;
    };
    [
        (0x0a00_0000u32, 8u8),
        (0xac10_0000, 12),
        (0xc0a8_0000, 16),
        (0x7f00_0000, 8),
        (0xa9fe_0000, 16),
        (0x6440_0000, 10),
    ]
    .iter()
    .any(|(net, l)| len >= *l && addr >> (32 - l) == net >> (32 - l))
}

/// Whether the guest can reach the internet, or `None` when the Machine does not say: no
/// `spec.network.egress`, or a bridged mode where FluxVM does not enforce it.
fn internet_egress(m: &Machine) -> Option<bool> {
    use crate::kairon::egress::EgressMode;
    if !crate::api::kairon_ops::is_nat_machine(m) {
        return None;
    }
    let policy = m.spec.network.as_ref()?.egress.as_ref()?;
    Some(match policy.mode {
        EgressMode::Open | EgressMode::Audit => true,
        EgressMode::Loopback => false,
        EgressMode::Allowlist => policy.rules.iter().any(|r| !is_private_cidr(&r.cidr)),
    })
}

/// CEL variables for one Machine. Variables Veyron cannot determine are left out.
pub fn machine_env(m: &Machine, f: &Facts) -> Env {
    let name = m.name().to_string();
    let ns = m.namespace().to_string();
    let key = (ns.clone(), name.clone());
    let bytes = m.memory_bytes();
    let mem = if m.memory().is_empty() {
        format!("{}Mi", bytes / (1024 * 1024))
    } else {
        m.memory().to_string()
    };
    let labels = m.metadata.labels.clone().unwrap_or_default();
    let template = ["veyron.io/template", "veyron.io/os"]
        .iter()
        .find_map(|k| labels.get(*k))
        .or_else(|| {
            m.metadata
                .annotations
                .as_ref()
                .and_then(|a| a.get(crate::kairon::egress::ANN_TEMPLATE))
        })
        .cloned()
        .unwrap_or_default();
    let net = m.spec.network.as_ref();
    let rdp = f.rdp.contains(&key)
        || net.is_some_and(|n| n.forwards.iter().any(|p| p.guest_port == 3389));
    let num = |n: usize| Val::Num(n as f64);
    let mut env = Env::from([
        ("cpu_cores".into(), Val::Num(f64::from(m.vcpus().max(1)))),
        ("cpu_sockets".into(), Val::Num(1.0)),
        ("cpu_threads".into(), Val::Num(1.0)),
        (
            "memory_gib".into(),
            Val::Num(bytes as f64 / (1024.0 * 1024.0 * 1024.0)),
        ),
        ("memory_size".into(), Val::Str(mem)),
        (
            "enable_tpm".into(),
            Val::Bool(m.spec.security.as_ref().is_some_and(|s| s.tpm)),
        ),
        (
            "has_cloud_init".into(),
            Val::Bool(m.spec.cloud_init.is_some()),
        ),
        (
            "num_interfaces".into(),
            num(1 + net.map_or(0, |n| n.extra_interfaces.len())),
        ),
        ("template".into(), Val::Str(template)),
        ("name".into(), Val::Str(name)),
        ("namespace".into(), Val::Str(ns)),
        (
            "running".into(),
            Val::Bool(m.power_state() == crate::kairon::POWER_RUNNING),
        ),
        ("rdp_exposed".into(), Val::Bool(rdp)),
        ("gpu_count".into(), num(m.spec.device_claims.len())),
        (
            "has_snapshot_schedule".into(),
            Val::Bool(f.schedules.contains(&key)),
        ),
        (
            "labels".into(),
            Val::Map(labels.into_iter().map(|(k, v)| (k, Val::Str(v))).collect()),
        ),
    ]);
    if let Some(open) = internet_egress(m) {
        env.insert("internet_egress".into(), Val::Bool(open));
    }
    env
}

/// `Err` when the rule reads something this Machine cannot answer.
fn evaluate_rule(prog: &Program, env: &Env) -> Result<bool, String> {
    let missing: Vec<String> = prog
        .variables()
        .into_iter()
        .filter(|v| !env.contains_key(v.as_str()))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} is not available for this Kairon Machine",
            missing.join(", ")
        ));
    }
    prog.eval_bool(env).map_err(|e| e.to_string())
}

/// Check rules compile and only use known variables. Returns (good rules, errors).
pub fn check_rules(policy: &Value) -> (Vec<(String, Program, String)>, Vec<String>) {
    let known: BTreeSet<&str> = VARIABLES.iter().map(|(n, _)| *n).collect();
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for r in policy["rules"].as_array().cloned().unwrap_or_default() {
        let name = r["name"].as_str().unwrap_or("rule").to_string();
        let cond = r["condition"].as_str().unwrap_or_default();
        match Program::compile(cond) {
            Ok(p) => {
                let unknown: Vec<String> = p
                    .variables()
                    .into_iter()
                    .filter(|v| !known.contains(v.as_str()))
                    .collect();
                if unknown.is_empty() {
                    ok.push((
                        name,
                        p,
                        r["message"].as_str().unwrap_or_default().to_string(),
                    ));
                } else {
                    errors.push(format!(
                        "Rule {name}: unknown variable {}",
                        unknown.join(", ")
                    ));
                }
            }
            Err(e) => errors.push(format!("Rule {name}: {e}")),
        }
    }
    (ok, errors)
}

/// Evaluate the policy against every VM; an evaluation error counts as a violation, like the operator.
pub async fn dry_run(client: &kube::Client, policy: &Value) -> Value {
    let (rules, mut errors) = check_rules(policy);
    let selector: Option<PolicyLabelSelector> = policy
        .get("selector")
        .cloned()
        .and_then(|s| serde_json::from_value(s).ok());
    let vms = match Api::<Machine>::all(client.clone())
        .list(&ListParams::default())
        .await
    {
        Ok(l) => l.items,
        Err(e) => {
            errors.push(format!("Machines could not be listed: {e}"));
            Vec::new()
        }
    };
    let f = facts(client).await;
    let sandbox_ns = crate::sandbox::namespace();
    let mut checked = 0;
    let mut violations = Vec::new();
    let mut eval_errors = BTreeSet::new();
    for (name, prog, _) in &rules {
        for v in prog.variables() {
            if UNSUPPORTED.contains(&v.as_str()) {
                eval_errors.insert(format!("Rule {name}: {v} cannot be evaluated on Kairon"));
            }
        }
    }
    for vm in vms {
        if vm.metadata.namespace.as_deref() == Some(sandbox_ns.as_str()) {
            continue;
        }
        let labels = vm.metadata.labels.clone().unwrap_or_default();
        if selector.as_ref().is_some_and(|s| !s.matches(&labels)) {
            continue;
        }
        checked += 1;
        let env = machine_env(&vm, &f);
        let id = format!(
            "{}/{}",
            vm.metadata.namespace.clone().unwrap_or_default(),
            vm.metadata.name.clone().unwrap_or_default()
        );
        for (name, prog, msg) in &rules {
            match evaluate_rule(prog, &env) {
                Ok(true) => {}
                Ok(false) => violations.push(json!({"vm": id, "rule": name, "message": msg})),
                Err(e) => {
                    eval_errors.insert(format!("Rule {name}: {e}"));
                    violations.push(json!({"vm": id, "rule": name, "message": format!("{msg} (could not evaluate: {e})")}));
                }
            }
        }
    }
    errors.extend(eval_errors.into_iter().take(5));
    json!({"violations": violations, "checked": checked, "errors": errors})
}

// ── Drafting ─────────────────────────────────────────────────────

static RE_NUM_CPU: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(at most|no more than|max(?:imum)?|up to|at least|min(?:imum)?|more than|less than|fewer than)\s+(\d+)\s*(?:v?cpus?|cores?)").unwrap()
});
static RE_NUM_MEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(at most|no more than|max(?:imum)?|up to|at least|min(?:imum)?|more than|less than)\s+(\d+)\s*(?:gb|gib|g)\b").unwrap()
});
static RE_NUM_GPU: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(at most|no more than|max(?:imum)?|up to)\s+(\d+)\s*gpus?").unwrap()
});
static RE_LABEL_SEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:labell?ed|with label|label)\s+([a-z0-9./_-]+)\s*[=:]\s*([a-z0-9._-]+)").unwrap()
});
static RE_REQ_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:must|should|need to|require[sd]?)\s+(?:have|carry)\s+(?:an?\s+)?([a-z0-9./_-]+)\s+label").unwrap()
});

fn bound_op(word: &str) -> &'static str {
    match word {
        "at least" | "min" | "minimum" => ">=",
        "more than" => ">",
        "less than" | "fewer than" => "<",
        _ => "<=",
    }
}

fn rule(name: &str, condition: String, message: String) -> Value {
    json!({"name": name, "condition": condition, "message": message})
}

/// Turn common guardrail phrases into rules without a language model.
pub fn draft_rules(text: &str) -> Value {
    let t = text.to_lowercase();
    let neg = |w: &str| {
        t.split(['.', ';', ',']).any(|clause| {
            clause.contains(w)
                && [
                    "no ", "not ", "never", "without", "block", "disallow", "forbid", "public",
                ]
                .iter()
                .any(|n| clause.contains(n))
        })
    };
    let mut rules = Vec::new();
    if t.contains("snapshot") {
        rules.push(rule(
            "snapshot-schedule",
            "has_snapshot_schedule".into(),
            "VM has no enabled snapshot schedule".into(),
        ));
    }
    if t.contains("rdp") && neg("rdp") {
        rules.push(rule(
            "no-rdp-exposure",
            "!rdp_exposed".into(),
            "RDP (3389) is exposed through a Service".into(),
        ));
    }
    if (t.contains("internet") || t.contains("egress")) && (neg("internet") || neg("egress")) {
        rules.push(rule(
            "no-internet-egress",
            "!internet_egress".into(),
            "VM can reach the internet".into(),
        ));
    }
    if t.contains("tpm") {
        rules.push(rule(
            "tpm",
            "enable_tpm".into(),
            "TPM is not enabled".into(),
        ));
    }
    if t.contains("cloud-init") || t.contains("cloud init") {
        rules.push(rule(
            "cloud-init",
            "has_cloud_init".into(),
            "VM has no cloud-init".into(),
        ));
    }
    if t.contains("evict") || t.contains("live migrat") || t.contains("migratable") {
        rules.push(rule(
            "eviction-strategy",
            "has_eviction_strategy".into(),
            "VM cannot live-migrate on node drain".into(),
        ));
    }
    if let Some(c) = RE_NUM_CPU.captures(&t) {
        let op = bound_op(&c[1]);
        rules.push(rule(
            "cpu-limit",
            format!("cpu_cores {op} {}", &c[2]),
            format!("CPU cores must be {op} {}", &c[2]),
        ));
    }
    if let Some(c) = RE_NUM_MEM.captures(&t) {
        let op = bound_op(&c[1]);
        rules.push(rule(
            "memory-limit",
            format!("memory_gib {op} {}.0", &c[2]),
            format!("Memory must be {op} {} GiB", &c[2]),
        ));
    }
    if let Some(c) = RE_NUM_GPU.captures(&t) {
        rules.push(rule(
            "gpu-limit",
            format!("gpu_count <= {}", &c[2]),
            format!("At most {} GPUs per VM", &c[2]),
        ));
    } else if t.contains("gpu") && neg("gpu") {
        rules.push(rule(
            "no-gpu",
            "gpu_count == 0".into(),
            "GPUs are not allowed".into(),
        ));
    }
    if let Some(c) = RE_REQ_LABEL.captures(&t) {
        let k = &c[1];
        rules.push(rule(
            &format!("label-{}", k.replace(['/', '.', '_'], "-")),
            format!("'{k}' in labels"),
            format!("VM is missing the {k} label"),
        ));
    }

    let mut policy = json!({
        "description": text.trim(),
        "enabled": true,
        "enforcementAction": if t.contains("warn") { "Warn" } else { "Audit" },
        "severity": if t.contains("critical") || t.contains("never") { "High" } else { "Medium" },
        "rules": rules,
    });
    if let Some(c) = RE_LABEL_SEL.captures(&t) {
        policy["selector"] = json!({"matchLabels": {&c[1]: &c[2]}});
    }
    policy
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for ch in s.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// Clamp what the model or user sent to the fields the CRD accepts.
pub fn normalize(mut p: Value, default_ns: &str) -> Value {
    let rules: Vec<Value> = p["rules"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let cond = r["condition"].as_str()?.trim().to_string();
            (!cond.is_empty()).then(|| {
                let name = slug(r["name"].as_str().unwrap_or("rule"));
                json!({
                    "name": if name.is_empty() { "rule".to_string() } else { name },
                    "condition": cond,
                    "message": r["message"].as_str().unwrap_or("Policy rule violated"),
                })
            })
        })
        .collect();
    let action = match p["enforcementAction"].as_str() {
        Some("Warn" | "Deny") => "Warn",
        _ => "Audit",
    };
    let sev = match p["severity"].as_str().map(|s| s.to_lowercase()).as_deref() {
        Some("critical") => "Critical",
        Some("high") => "High",
        Some("low") => "Low",
        Some("info") => "Info",
        _ => "Medium",
    };
    let desc = p["description"].as_str().unwrap_or_default().to_string();
    let name = p["name"]
        .as_str()
        .map(slug)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let s = slug(&desc);
            if s.is_empty() {
                "ai-policy".into()
            } else {
                format!(
                    "ai-{}",
                    s.chars().take(30).collect::<String>().trim_end_matches('-')
                )
            }
        });
    let ns = p["namespace"]
        .as_str()
        .and_then(|n| safe_name(n).ok())
        .unwrap_or_else(|| default_ns.to_string());
    let mut out = json!({
        "name": name,
        "namespace": ns,
        "description": desc,
        "enabled": p["enabled"].as_bool().unwrap_or(true),
        "enforcementAction": action,
        "severity": sev,
        "rules": rules,
    });
    if let Some(sel) = p
        .get_mut("selector")
        .filter(|s| s.is_object())
        .map(|s| s.take())
    {
        if let Ok(s) = serde_json::from_value::<PolicyLabelSelector>(sel) {
            if s != PolicyLabelSelector::default() {
                out["selector"] = serde_json::to_value(s).unwrap_or_default();
            }
        }
    }
    if let Some(fw) = p["framework"].as_str() {
        out["framework"] = json!(fw);
    }
    out
}

async fn draft_llm(backend: &OpenAiBackend, text: &str) -> anyhow::Result<(Value, String)> {
    let vars: Vec<String> = VARIABLES
        .iter()
        .map(|(n, d)| format!("{n} ({d})"))
        .collect();
    let system = format!(
        "You write VeyronPolicy guardrails for virtual machines run by Kairon. Each rule is a CEL expression that is TRUE when \
         the VM is compliant. Use only these variables:\n{}\n\
         Numbers compare across int/uint/double. A missing map key is an error, so guard label lookups: \
         `'team' in labels && labels['team'] != ''`. Scope with a Kubernetes label selector when the sentence names \
         a group of VMs (e.g. production → {{\"matchLabels\": {{\"env\": \"production\"}}}}).\n\
         Return {{\"name\": dns-label, \"description\": text, \"severity\": Critical|High|Medium|Low, \
         \"enforcementAction\": Audit|Warn, \"selector\": {{..}} or null, \
         \"rules\": [{{\"name\": dns-label, \"condition\": CEL, \"message\": shown on violation}}], \
         \"explanation\": one or two sentences}}.",
        vars.join("\n")
    );
    let v = backend.complete_json(&system, text).await?;
    let explanation = v["explanation"].as_str().unwrap_or_default().to_string();
    Ok((v, explanation))
}

#[derive(Deserialize, Default)]
pub struct DraftReq {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub namespace: Option<String>,
}

async fn policy_ns(state: &SharedState, requested: Option<&str>) -> String {
    match requested.filter(|n| !n.is_empty() && *n != "all") {
        Some(n) => n.to_string(),
        None => state.read().await.namespace.clone(),
    }
}

fn scope_note(ns: &str) -> String {
    format!(
        "The dry run checks every VM the API can see. Saving in {ns} stores the policy but does not enforce these expressions: the operator that re-checked them was removed. VM create only checks the built-in conditions (max_cpu_cores, min_memory_gib, max_disk_gib, require_cloud_init, require_network and similar)."
    )
}

pub async fn draft_handler(
    State(state): State<SharedState>,
    Json(req): Json<DraftReq>,
) -> Response {
    let text = req.description.trim();
    if text.is_empty() {
        return err(400, "Describe the rule");
    }
    let ns = policy_ns(&state, req.namespace.as_deref()).await;
    let (raw, explanation, source) = match OpenAiBackend::from_env() {
        Some(b) => match draft_llm(&b, text).await {
            Ok((v, e)) => (v, e, "llm"),
            Err(_) => (draft_rules(text), String::new(), "rules"),
        },
        None => (draft_rules(text), String::new(), "rules"),
    };
    let mut policy = normalize(raw, &ns);
    if policy["description"].as_str().is_none_or(str::is_empty) {
        policy["description"] = json!(text);
    }
    if policy["rules"].as_array().is_none_or(|r| r.is_empty()) {
        return err(
            422,
            if source == "rules" {
                "No rule recognized. Without a language model, mention snapshots, RDP, internet egress, TPM, cloud-init, eviction, CPU/memory/GPU limits or a required label."
            } else {
                "The model returned no usable rules; try rephrasing."
            },
        );
    }
    let client = state.read().await.kube_client.client();
    let preview = dry_run(&client, &policy).await;
    let explanation = if explanation.is_empty() {
        format!(
            "{} rule{} drafted from your sentence. {}",
            policy["rules"].as_array().map(|r| r.len()).unwrap_or(0),
            if policy["rules"].as_array().map(|r| r.len()).unwrap_or(0) == 1 {
                ""
            } else {
                "s"
            },
            scope_note(&ns)
        )
    } else {
        format!("{explanation} {}", scope_note(&ns))
    };
    Json(json!({"success": true, "data": {"policy": policy, "preview": preview, "explanation": explanation, "source": source}}))
        .into_response()
}

#[derive(Deserialize, Default)]
pub struct PreviewReq {
    pub policy: Value,
    #[serde(default)]
    pub submit: bool,
}

pub async fn preview_handler(
    State(state): State<SharedState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PreviewReq>,
) -> Response {
    if !req.policy.is_object() {
        return err(400, "policy object is required");
    }
    let ns = policy_ns(&state, req.policy["namespace"].as_str()).await;
    let policy = normalize(req.policy, &ns);
    let (_, errors) = check_rules(&policy);
    if !req.submit {
        let client = state.read().await.kube_client.client();
        let preview = dry_run(&client, &policy).await;
        return Json(json!({"success": true, "data": {"policy": policy, "preview": preview}}))
            .into_response();
    }
    if role_rank(&auth.role) < role_rank(&ApiRole::Write) {
        return err(403, "Saving a policy needs the write role");
    }
    if !errors.is_empty() {
        return err(422, &errors.join("; "));
    }
    let ctx = super::tool_ctx(&state, &auth, "policy").await;
    let p = match registry::draft_change(&ctx, "create_policy", &json!({"policy": policy})).await {
        Ok(p) => p,
        Err(e) => return err(422, &e.to_string()),
    };
    let out = registry::submit_proposal(&ctx, p).await;
    match out.proposal {
        Some(p) => Json(json!({"success": true, "data": {"proposal": p}})).into_response(),
        None => err(500, &out.content.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_from_common_phrases() {
        let p = draft_rules(
            "Production VMs labeled env=production must have a snapshot schedule and no public RDP, at most 8 cores",
        );
        let conds: Vec<&str> = p["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["condition"].as_str().unwrap())
            .collect();
        assert!(conds.contains(&"has_snapshot_schedule"));
        assert!(conds.contains(&"!rdp_exposed"));
        assert!(conds.contains(&"cpu_cores <= 8"));
        assert_eq!(p["selector"]["matchLabels"]["env"], "production");
    }

    #[test]
    fn required_label_and_no_gpu() {
        let p = draft_rules("every vm must have an owner label; no GPUs");
        let conds: Vec<&str> = p["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["condition"].as_str().unwrap())
            .collect();
        assert!(conds.contains(&"'owner' in labels"));
        assert!(conds.contains(&"gpu_count == 0"));
    }

    #[test]
    fn normalize_clamps_to_audit_or_warn_and_names() {
        let p = normalize(
            json!({"description": "No RDP!", "enforcementAction": "Deny", "severity": "critical", "rules": [{"name": "No RDP", "condition": "!rdp_exposed"}, {"name": "x", "condition": ""}]}),
            "veyron-system",
        );
        assert_eq!(p["enforcementAction"], "Warn");
        assert_eq!(p["severity"], "Critical");
        assert_eq!(p["name"], "ai-no-rdp");
        assert_eq!(p["namespace"], "veyron-system");
        assert_eq!(p["rules"].as_array().unwrap().len(), 1);
        assert_eq!(p["rules"][0]["name"], "no-rdp");
    }

    #[test]
    fn check_rules_flags_unknown_variables_and_syntax() {
        let (ok, errs) = check_rules(&json!({"rules": [
            {"name": "a", "condition": "cpu_cores <= 8"},
            {"name": "b", "condition": "spec.cpu > 2"},
            {"name": "c", "condition": "cpu_cores <="}
        ]}));
        assert_eq!(ok.len(), 1);
        assert_eq!(errs.len(), 2);
    }

    fn machine(spec: serde_json::Value) -> Machine {
        serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "w", "namespace": "p", "labels": {"env": "prod"}},
            "spec": spec,
        }))
        .unwrap()
    }

    fn eval(expr: &str, env: &Env) -> Result<bool, String> {
        evaluate_rule(&Program::compile(expr).unwrap(), env)
    }

    #[test]
    fn machine_env_reads_the_machine_spec() {
        let m = machine(json!({
            "image": {}, "resources": {"cpu": "4", "memory": "8Gi"},
            "security": {"tpm": true}, "cloudInit": {"user": "a"},
            "network": {"mode": "user", "forwards": [{"hostPort": 13389, "guestPort": 3389}],
                        "egress": {"mode": "open", "rules": []}},
        }));
        let env = machine_env(&m, &Facts::default());
        for expr in [
            "cpu_cores == 4 && memory_gib == 8.0",
            "enable_tpm && has_cloud_init && running",
            "rdp_exposed && internet_egress && !has_snapshot_schedule",
            "labels['env'] == 'prod' && gpu_count == 0",
        ] {
            assert_eq!(eval(expr, &env), Ok(true), "{expr}");
        }
    }

    #[test]
    fn what_kairon_cannot_answer_is_never_compliant() {
        let m = machine(json!({"image": {}, "resources": {"cpu": "1", "memory": "1Gi"}}));
        let env = machine_env(&m, &Facts::default());
        for expr in [
            "!internet_egress",
            "has_eviction_strategy",
            "!enable_rng",
            "num_disks <= 4",
        ] {
            assert!(eval(expr, &env).is_err(), "{expr}");
        }
        let closed = machine(json!({
            "image": {}, "resources": {"cpu": "1", "memory": "1Gi"},
            "network": {"egress": {"mode": "allowlist", "rules": [{"cidr": "10.0.0.0/8"}]}},
        }));
        assert_eq!(internet_egress(&closed), Some(false));
    }
}
