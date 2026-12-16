// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `budget-*`, `chargeback`, `cost-optimize` and `cost-waste`: thin clients of the Veyron API.
//!
//! The numbers come from the server (`/api/v1/costs/...`), so the CLI, the console and the AI
//! tools agree. Point it at the API with `VEYRON_URL` (default `https://127.0.0.1:5151`) and
//! `VEYRON_API_KEY`; set `VEYRON_INSECURE=1` to accept a self-signed certificate. Costs are
//! estimates from configured unit prices, never billing.

use anyhow::{Result, bail};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fmt {
    Table,
    Json,
    Yaml,
}

impl Fmt {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "table" => Ok(Self::Table),
            "json" => Ok(Self::Json),
            "yaml" => Ok(Self::Yaml),
            other => bail!("unknown output format '{other}' (use table, json or yaml)"),
        }
    }

    /// Print `v` for json/yaml; true when it did, so the caller skips the table.
    fn structured(self, v: &Value) -> Result<bool> {
        match self {
            Self::Json => println!("{}", serde_json::to_string_pretty(v)?),
            Self::Yaml => print!("{}", serde_yml::to_string(v)?),
            Self::Table => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(feature = "web")]
async fn call(method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
    use anyhow::Context;
    let base = std::env::var("VEYRON_URL").unwrap_or_else(|_| "https://127.0.0.1:5151".into());
    let url = format!("{}/api/v1{path}", base.trim_end_matches('/'));
    let insecure = std::env::var("VEYRON_INSECURE").is_ok_and(|v| !v.is_empty() && v != "0");
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(insecure)
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let mut req = client.request(method, &url);
    if let Some(key) = std::env::var("VEYRON_API_KEY")
        .ok()
        .filter(|k| !k.is_empty())
    {
        req = req.bearer_auth(key);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let res = req.send().await.with_context(|| {
        format!("cannot reach the Veyron API at {base} (set VEYRON_URL, VEYRON_API_KEY and, for a self-signed certificate, VEYRON_INSECURE=1)")
    })?;
    let status = res.status();
    let text = res.text().await?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = v
            .get("message")
            .or_else(|| v.get("error"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| text.chars().take(200).collect());
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            bail!("{msg} (HTTP {status}; budget changes need an Admin API key in VEYRON_API_KEY)");
        }
        bail!("{msg} (HTTP {status})");
    }
    Ok(v)
}

#[cfg(not(feature = "web"))]
async fn call(_m: (), _path: &str, _body: Option<Value>) -> Result<Value> {
    bail!("this build has no HTTP client (built without the `web` feature); use a full build")
}

#[cfg(feature = "web")]
use reqwest::Method;
#[cfg(not(feature = "web"))]
struct Method;
#[cfg(not(feature = "web"))]
impl Method {
    const GET: () = ();
    const POST: () = ();
    const DELETE: () = ();
}

fn table(headers: &[&str], rows: &[Vec<String>]) {
    let mut w: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            w[i] = w[i].max(c.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let s: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:<w$}", w = w[i]))
            .collect();
        println!("{}", s.join("  ").trim_end());
    };
    line(headers.to_vec());
    for r in rows {
        line(r.iter().map(String::as_str).collect());
    }
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => "-".into(),
        Some(o) => o.to_string(),
    }
}

fn n(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn budget_row(b: &Value, cur: &str) -> Vec<String> {
    vec![
        s(b, "name"),
        s(b, "scope"),
        format!("{:.2} {cur}", n(b, "current_spend")),
        format!("{:.2} {cur}", n(b, "monthly_limit")),
        format!("{:.0}%", n(b, "percent_used")),
        s(b, "status"),
    ]
}

const BUDGET_HEAD: [&str; 6] = ["NAME", "SCOPE", "RUN-RATE", "LIMIT", "USED", "STATUS"];
const BUDGET_NOTE: &str =
    "Run-rate is the projected monthly cost at configured sizes and unit prices, not spend so far.";

pub async fn handle_budget_list(output: String) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let v = call(Method::GET, "/costs/budgets", None).await?;
    if fmt.structured(&v)? {
        return Ok(());
    }
    let cur = s(&v, "currency");
    let rows: Vec<Vec<String>> = v["budgets"]
        .as_array()
        .map(|a| a.iter().map(|b| budget_row(b, &cur)).collect())
        .unwrap_or_default();
    if rows.is_empty() {
        println!(
            "No budgets. Create one with: veyron budget-create NAME --amount 1000 --scope namespace:dev"
        );
        return Ok(());
    }
    table(&BUDGET_HEAD, &rows);
    println!("\n{BUDGET_NOTE}");
    Ok(())
}

pub async fn handle_budget_status(name: String, output: String) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let v = call(Method::GET, &format!("/costs/budgets/{name}"), None).await?;
    if fmt.structured(&v)? {
        return Ok(());
    }
    let b = &v["budget"];
    table(&BUDGET_HEAD, &[budget_row(b, &s(&v, "currency"))]);
    println!(
        "Thresholds: {}   alerted this month: {}\n{BUDGET_NOTE}",
        b["thresholds"], b["alerted_this_month"]
    );
    Ok(())
}

pub async fn handle_budget_create(
    name: String,
    amount: f64,
    period: String,
    scope: String,
    thresholds: Vec<f64>,
) -> Result<()> {
    if period != "monthly" {
        bail!("unknown period '{period}' (budgets are monthly)");
    }
    let v = call(
        Method::POST,
        "/costs/budgets",
        Some(json!({"name": name, "scope": scope, "monthly_limit": amount, "thresholds": thresholds})),
    )
    .await?;
    println!(
        "Budget '{name}' created: {} limit {amount}, alerts at {}%.",
        s(&v["budget"], "scope"),
        v["budget"]["thresholds"]
    );
    Ok(())
}

pub async fn handle_budget_delete(name: String, yes: bool) -> Result<()> {
    if !yes {
        println!("Would delete budget '{name}'. Run again with --yes to delete it.");
        return Ok(());
    }
    call(Method::DELETE, &format!("/costs/budgets/{name}"), None).await?;
    println!("Budget '{name}' deleted.");
    Ok(())
}

pub async fn handle_budget_evaluate(output: String) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let v = call(Method::POST, "/costs/budgets/evaluate", Some(json!({}))).await?;
    if fmt.structured(&v)? {
        return Ok(());
    }
    let alerts = v["alerts"].as_array().cloned().unwrap_or_default();
    println!(
        "Evaluated {} budget(s) for {}.",
        v["evaluated"],
        s(&v, "month")
    );
    for a in &alerts {
        println!("  ALERT {}", s(a, "message"));
    }
    if alerts.is_empty() {
        println!("  No new thresholds crossed.");
    }
    println!("{}", s(&v, "note"));
    Ok(())
}

pub async fn handle_chargeback(
    group_by: String,
    namespace: Option<String>,
    output: String,
) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let mut path = format!("/costs/chargeback?group_by={}", urlenc(&group_by));
    if let Some(ns) = namespace {
        path.push_str(&format!("&namespace={}", urlenc(&ns)));
    }
    let v = call(Method::GET, &path, None).await?;
    if fmt.structured(&v)? {
        return Ok(());
    }
    let cur = s(&v, "currency");
    let rows: Vec<Vec<String>> = v["lines"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|l| {
                    vec![
                        s(l, "group"),
                        format!("{}/{}", n(l, "running"), n(l, "machines")),
                        format!("{:.2}", n(l, "cpu_cost")),
                        format!("{:.2}", n(l, "memory_cost")),
                        format!("{:.2}", n(l, "storage_cost")),
                        format!("{:.2}", n(l, "total_cost")),
                        format!("{:.0}%", n(l, "share_percent")),
                    ]
                })
                .collect()
        })
        .unwrap_or_default();
    println!(
        "Chargeback by {} (monthly run-rate, {cur}; estimate)",
        s(&v, "group_by")
    );
    if rows.is_empty() {
        println!("Nothing to charge: no priced machines or bound volumes in scope.");
    } else {
        table(
            &[
                "GROUP", "RUNNING", "CPU", "MEMORY", "STORAGE", "TOTAL", "SHARE",
            ],
            &rows,
        );
        println!("Total: {:.2} {cur}", n(&v, "total_cost"));
    }
    for note in v["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        println!("  note: {note}");
    }
    Ok(())
}

fn urlenc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Findings that pass the CLI filters, in the server's order (largest saving first).
fn pick<'a>(
    findings: &'a [Value],
    vm: Option<&str>,
    kind: Option<&str>,
    min_savings: f64,
    confident_only: bool,
) -> Vec<&'a Value> {
    findings
        .iter()
        .filter(|f| vm.is_none_or(|v| s(f, "name") == v))
        .filter(|f| kind.is_none_or(|k| s(f, "kind") == k))
        .filter(|f| n(f, "monthly_savings") >= min_savings)
        .filter(|f| !confident_only || s(f, "confidence") != "low")
        .collect()
}

fn print_findings(v: &Value, picked: &[&Value]) {
    let cur = s(v, "currency");
    if picked.is_empty() {
        println!("No findings.");
    } else {
        let rows: Vec<Vec<String>> = picked
            .iter()
            .map(|f| {
                vec![
                    s(f, "kind"),
                    format!("{}/{}", s(f, "namespace"), s(f, "name")),
                    s(f, "current"),
                    s(f, "suggested"),
                    format!("{:.2}", n(f, "monthly_savings")),
                    s(f, "confidence"),
                ]
            })
            .collect();
        table(
            &[
                "KIND",
                "RESOURCE",
                "NOW",
                "SUGGESTED",
                &format!("SAVES/MO ({cur})"),
                "CONFIDENCE",
            ],
            &rows,
        );
        let total: f64 = picked.iter().map(|f| n(f, "monthly_savings")).sum();
        println!("Estimated monthly savings: {total:.2} {cur}");
    }
    if v["utilisation"]["available"] == json!(false) {
        println!(
            "\nUtilisation unavailable: {}",
            s(&v["utilisation"], "reason")
        );
    }
    for note in v["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        println!("  note: {note}");
    }
}

pub async fn handle_cost_optimize(
    vm: Option<String>,
    high_priority_only: bool,
    window_hours: u32,
    output: String,
) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let v = call(
        Method::GET,
        &format!("/costs/rightsizing?window_hours={window_hours}"),
        None,
    )
    .await?;
    let findings = v["findings"].as_array().cloned().unwrap_or_default();
    let picked = pick(&findings, vm.as_deref(), None, 0.0, high_priority_only);
    if fmt != Fmt::Table {
        let out = json!({"currency": v["currency"], "window_hours": v["window_hours"], "findings": picked, "notes": v["notes"], "utilisation": v["utilisation"]});
        fmt.structured(&out)?;
        return Ok(());
    }
    print_findings(&v, &picked);
    Ok(())
}

pub async fn handle_cost_waste(
    waste_type: Option<String>,
    min_waste: f64,
    window_hours: u32,
    output: String,
) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    if let Some(t) = waste_type.as_deref() {
        if !matches!(t, "idle_vm" | "orphaned_volume") {
            bail!("unknown --waste-type '{t}' (use idle_vm or orphaned_volume)");
        }
    }
    let v = call(
        Method::GET,
        &format!("/costs/waste?window_hours={window_hours}"),
        None,
    )
    .await?;
    let findings = v["findings"].as_array().cloned().unwrap_or_default();
    let picked = pick(&findings, None, waste_type.as_deref(), min_waste, false);
    if fmt != Fmt::Table {
        let out = json!({"currency": v["currency"], "window_hours": v["window_hours"], "findings": picked, "notes": v["notes"], "utilisation": v["utilisation"]});
        fmt.structured(&out)?;
        return Ok(());
    }
    print_findings(&v, &picked);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings() -> Vec<Value> {
        vec![
            json!({"kind": "idle_vm", "namespace": "dev", "name": "a", "monthly_savings": 50.0, "confidence": "low"}),
            json!({"kind": "orphaned_volume", "namespace": "dev", "name": "v", "monthly_savings": 5.0, "confidence": "high"}),
            json!({"kind": "oversized_memory", "namespace": "ops", "name": "a", "monthly_savings": 12.0, "confidence": "medium"}),
        ]
    }

    #[test]
    fn filters_by_vm_kind_savings_and_confidence() {
        let f = findings();
        assert_eq!(pick(&f, None, None, 0.0, false).len(), 3);
        assert_eq!(pick(&f, Some("a"), None, 0.0, false).len(), 2);
        assert_eq!(pick(&f, None, Some("orphaned_volume"), 0.0, false).len(), 1);
        assert_eq!(pick(&f, None, None, 10.0, false).len(), 2);
        let sure = pick(&f, None, None, 0.0, true);
        assert!(sure.iter().all(|x| s(x, "confidence") != "low"));
        assert_eq!(sure.len(), 2);
    }

    #[test]
    fn output_and_query_helpers() {
        assert!(
            Fmt::parse("xml")
                .unwrap_err()
                .to_string()
                .contains("table, json or yaml")
        );
        assert_eq!(urlenc("label:team/x"), "label%3Ateam%2Fx");
        assert_eq!(s(&json!({"a": null}), "a"), "-");
    }

    #[tokio::test]
    async fn an_unreachable_api_names_what_to_set() {
        // Nothing listens on port 1.
        unsafe { std::env::set_var("VEYRON_URL", "http://127.0.0.1:1") };
        let e = handle_budget_list("table".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("VEYRON_URL") && e.contains("VEYRON_API_KEY"),
            "{e}"
        );
    }
}
