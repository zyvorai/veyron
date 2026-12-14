// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Cost and budget commands.
//!
//! Workloads are priced from Kairon `Machine`s, the same objects and rate table the HTTP
//! `/costs` routes use. Budgets live in the same store as `/costs/budgets`: ConfigMaps labelled
//! `veyron.io/type=budget` in `veyron-system`. Costs are estimates from static reference rates
//! applied to configured sizes, not cloud billing and not measured usage.

use crate::api::handlers::costs::{
    CostEntry, budget_spend, cost_entries_from_machines, machine_size,
};
use crate::cost::{CostCalculator, VMCost};
use crate::kairon::{Machine, MachineInstanceType};
use crate::kube;
use crate::tui::colors::cli as color;
use anyhow::{Context, Result, bail};
use k8s_openapi::api::core::v1::ConfigMap;
use serde::Serialize;
use std::collections::BTreeMap;

/// Average hours in a month, matching the constant in crate::cost.
const COST_HOURS_PER_MONTH: f64 = 730.0;
const BUDGET_NS: &str = "veyron-system";
const BUDGET_LABEL: &str = "veyron.io/type";
const RATES_NOTE: &str =
    "estimated from static reference rates on configured sizes (not billing, not measured usage)";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fmt {
    Table,
    Json,
    Yaml,
}

impl Fmt {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "table" => Ok(Fmt::Table),
            "json" => Ok(Fmt::Json),
            "yaml" => Ok(Fmt::Yaml),
            other => bail!("unknown output format '{other}' (use table, json or yaml)"),
        }
    }

    fn structured(self) -> bool {
        self != Fmt::Table
    }

    /// Print a banner/chatter line: stdout for tables, stderr when stdout carries JSON/YAML.
    fn note(self, line: &str) {
        if self.structured() {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }

    fn emit<T: Serialize>(self, v: &T) -> Result<()> {
        match self {
            Fmt::Json => println!("{}", serde_json::to_string_pretty(v)?),
            Fmt::Yaml => print!("{}", serde_yml::to_string(v)?),
            Fmt::Table => {}
        }
        Ok(())
    }
}

/// Parse a period into hours. Accepts `daily|weekly|monthly|yearly`, `1y`, and `<N>d`.
fn parse_period_hours(period: &str) -> Result<f64> {
    match period {
        "daily" => Ok(24.0),
        "weekly" => Ok(168.0),
        "monthly" => Ok(COST_HOURS_PER_MONTH),
        "yearly" | "1y" => Ok(8760.0),
        p => {
            let days = p
                .strip_suffix('d')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=3650).contains(n));
            match days {
                Some(n) => Ok(f64::from(n) * 24.0),
                None => bail!(
                    "invalid period '{p}' (use <N>d such as 7d, 30d, 90d, 365d, or daily, weekly, monthly, yearly)"
                ),
            }
        }
    }
}

async fn connect() -> Result<kube::KubeClient> {
    kube::KubeClient::new()
        .await
        .map_err(|e| anyhow::anyhow!("Cannot connect to Kubernetes cluster: {e}"))
}

/// Machines in `scope` (a namespace or "all") and the instance types needed to size them.
async fn load_machines(
    client: &kube::KubeClient,
    scope: &str,
) -> Result<(Vec<Machine>, Vec<MachineInstanceType>)> {
    let machines = client
        .list_machines_strict(scope)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to list machines in '{scope}': {e}"))?;
    let types = ::kube::Api::<MachineInstanceType>::all(client.client())
        .list(&::kube::api::ListParams::default())
        .await
        .map(|l| l.items)
        .unwrap_or_default();
    Ok((machines, types))
}

/// Price machines for `period_hours` with the CLI calculator. Returns the costs and how many
/// machines were skipped because their size is not known yet.
fn price_machines(
    calculator: &CostCalculator,
    machines: &[Machine],
    types: &[MachineInstanceType],
    period_hours: f64,
) -> (Vec<VMCost>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for m in machines {
        match machine_size(m, types) {
            Some((cpu, mem_gib)) => out.push(calculator.calculate_vm_cost(
                m.name(),
                m.namespace(),
                cpu.round().max(1.0) as u32,
                mem_gib.ceil().min(f64::from(u32::MAX)) as u32,
                20, // same fixed disk estimate as the HTTP cost routes
                period_hours,
            )),
            None => skipped += 1,
        }
    }
    (out, skipped)
}

fn warn_skipped(skipped: usize) {
    if skipped > 0 {
        eprintln!(
            "{}",
            color::warning(&format!(
                "{skipped} machine(s) not priced: size not resolved yet"
            ))
        );
    }
}

/// Print a single VM cost breakdown to stdout.
fn print_vm_cost_breakdown(cost: &VMCost) {
    println!("Cost Breakdown:");
    println!("  CPU:      ${:.2}", cost.cpu_cost);
    println!("  Memory:   ${:.2}", cost.memory_cost);
    println!("  Storage:  ${:.2}", cost.storage_cost);
    println!("  Network:  ${:.2}", cost.network_cost);
    println!(
        "  Total:    {}",
        color::value(&format!("${:.2}", cost.total_cost))
    );
    println!();
    println!("  Runtime:  {:.1} hours", cost.runtime_hours);
    println!("  Cost/hr:  ${:.4}", cost.cost_per_hour());
}

pub async fn handle_cost_analyze(
    vm: Option<String>,
    period: String,
    output: String,
    namespace: &str,
) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let period_hours = parse_period_hours(&period)?;
    fmt.note(&color::header("Cost Analysis"));
    match &vm {
        Some(v) => fmt.note(&format!("  VM:      {}", color::value(v))),
        None => fmt.note(&format!("  Scope:   all VMs in namespace '{namespace}'")),
    }
    fmt.note(&format!("  Period:  {period}"));
    fmt.note(&format!("  Rates:   {RATES_NOTE}"));
    fmt.note("");

    let calculator = CostCalculator::default();
    let client = connect().await?;
    let (machines, types) = load_machines(&client, namespace).await?;

    if let Some(vm_name) = vm {
        let m: Vec<Machine> = machines
            .into_iter()
            .filter(|m| m.name() == vm_name)
            .collect();
        if m.is_empty() {
            bail!("VM '{vm_name}' not found in namespace '{namespace}'");
        }
        let (mut costs, skipped) = price_machines(&calculator, &m, &types, period_hours);
        let Some(cost) = costs.pop() else {
            warn_skipped(skipped);
            bail!("VM '{vm_name}' has no resolved size yet, cannot price it");
        };
        if fmt.structured() {
            return fmt.emit(&cost);
        }
        print_vm_cost_breakdown(&cost);
        return Ok(());
    }

    let (costs, skipped) = price_machines(&calculator, &machines, &types, period_hours);
    warn_skipped(skipped);
    if fmt.structured() {
        return fmt.emit(&costs);
    }
    if costs.is_empty() {
        println!(
            "{}",
            color::muted(&format!("No VMs found in namespace '{namespace}'."))
        );
        return Ok(());
    }
    let mut summary = crate::cost::CostSummary::new();
    println!(
        "{:<25} {:<12} {:<12} {:<12}",
        color::label("VM"),
        color::label("COST/HR"),
        color::label("RUNTIME(H)"),
        color::label("TOTAL"),
    );
    println!("{}", "-".repeat(64));
    for cost in &costs {
        summary.add_vm_cost(cost);
        println!(
            "{:<25} ${:<11.4} {:<12.0} {}",
            cost.vm_name,
            cost.cost_per_hour(),
            cost.runtime_hours,
            color::value(&format!("${:.2}", cost.total_cost)),
        );
    }
    println!("{}", "-".repeat(64));
    println!(
        "{:<25} {:<12} {:<12} {}",
        color::label(&format!("TOTAL ({} VMs)", summary.vm_count)),
        "",
        "",
        color::value(&format!("${:.2}", summary.total_cost)),
    );
    println!();
    println!("  Avg Cost/VM:  ${:.2}", summary.average_cost_per_vm());
    Ok(())
}

#[derive(Serialize)]
struct CostSummaryOut<'a> {
    #[serde(flatten)]
    summary: &'a crate::cost::CostSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    group_by: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    groups: Option<&'a BTreeMap<String, f64>>,
}

/// Total cost per namespace.
fn group_by_namespace(costs: &[VMCost]) -> BTreeMap<String, f64> {
    let mut g = BTreeMap::new();
    for c in costs {
        *g.entry(c.namespace.clone()).or_insert(0.0) += c.total_cost;
    }
    g
}

pub async fn handle_cost_summary(
    namespace: Option<String>,
    period: String,
    group_by: Option<String>,
    output: String,
) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let period_hours = parse_period_hours(&period)?;
    match group_by.as_deref() {
        None | Some("namespace") => {}
        Some(g @ ("team" | "project")) => bail!(
            "--group-by {g} is not implemented: machines carry no {g} attribution; use --group-by namespace"
        ),
        Some(other) => bail!("unknown --group-by '{other}' (only 'namespace' is implemented)"),
    }
    fmt.note(&color::header("Cost Summary"));
    fmt.note(&format!(
        "  Namespace: {}",
        color::value(namespace.as_deref().unwrap_or("(all)"))
    ));
    fmt.note(&format!("  Period:    {period}"));
    fmt.note(&format!("  Rates:     {RATES_NOTE}"));
    fmt.note("");

    let client = connect().await?;
    let scope = namespace.as_deref().unwrap_or("all");
    let (machines, types) = load_machines(&client, scope).await?;
    let calculator = CostCalculator::default();
    let (costs, skipped) = price_machines(&calculator, &machines, &types, period_hours);
    warn_skipped(skipped);

    let mut summary = crate::cost::CostSummary::new();
    for c in &costs {
        summary.add_vm_cost(c);
    }
    let groups = group_by.as_deref().map(|_| group_by_namespace(&costs));

    if fmt.structured() {
        return fmt.emit(&CostSummaryOut {
            summary: &summary,
            group_by: group_by.as_deref(),
            groups: groups.as_ref(),
        });
    }
    if costs.is_empty() {
        println!("{}", color::muted("No VMs found."));
        println!();
    }
    println!("Summary:");
    println!(
        "  Total Cost:       {}",
        color::value(&format!("${:.2}", summary.total_cost))
    );
    println!("  VM Count:         {}", summary.vm_count);
    println!("  Avg Cost/VM:      ${:.2}", summary.average_cost_per_vm());
    println!();
    println!("Resource Breakdown:");
    println!("  CPU:              ${:.2}", summary.cpu_cost);
    println!("  Memory:           ${:.2}", summary.memory_cost);
    println!("  Storage:          ${:.2}", summary.storage_cost);
    println!("  Network:          ${:.2}", summary.network_cost);
    if let Some(groups) = groups {
        println!();
        println!("By namespace:");
        for (ns, total) in groups {
            println!("  {:<20} ${:.2}", ns, total);
        }
    }
    Ok(())
}

/// Report type to (ReportType, days covered).
fn report_window(report_type: &str) -> Result<(crate::cost::reports::ReportType, i64)> {
    use crate::cost::reports::ReportType as T;
    match report_type {
        "daily" => Ok((T::Daily, 1)),
        "weekly" => Ok((T::Weekly, 7)),
        "monthly" => Ok((T::Monthly, 30)),
        "quarterly" => Ok((T::Quarterly, 90)),
        "yearly" => Ok((T::Yearly, 365)),
        other => {
            bail!("unknown report type '{other}' (use daily, weekly, monthly, quarterly or yearly)")
        }
    }
}

pub async fn handle_cost_report(
    report_type: String,
    format: String,
    file: Option<String>,
) -> Result<()> {
    use crate::cost::reports::{CostReport, ReportExporter};
    let (rtype, days) = report_window(&report_type)?;
    if !matches!(format.as_str(), "json" | "csv" | "yaml") {
        bail!("unknown format '{format}' (use json, csv or yaml)");
    }
    let end = chrono::Utc::now();
    let start = end - chrono::TimeDelta::days(days);

    let client = connect().await?;
    let (machines, types) = load_machines(&client, "all").await?;
    let calculator = CostCalculator::default();
    let (costs, skipped) = price_machines(&calculator, &machines, &types, days as f64 * 24.0);
    warn_skipped(skipped);

    let mut report = CostReport::new(rtype, start, end);
    for c in costs {
        report.add_vm_cost(c);
    }
    eprintln!("{}", color::header(&format!("{report_type} Cost Report")));
    eprintln!(
        "  Period: last {days} day(s), {} to {}",
        start.format("%Y-%m-%d"),
        end.format("%Y-%m-%d")
    );
    eprintln!(
        "  Basis:  current machine sizes held for the whole period; {RATES_NOTE}. No cost history is stored."
    );

    let content = match format.as_str() {
        "csv" => ReportExporter::to_csv(&report),
        "yaml" => serde_yml::to_string(&report)?,
        _ => ReportExporter::to_json(&report)?,
    };
    match file {
        Some(path) => {
            std::fs::write(&path, content).with_context(|| format!("writing {path}"))?;
            println!("Report saved to: {path}");
        }
        None => println!("{content}"),
    }
    Ok(())
}

// ---------------------------------------------------------------- budgets

/// One stored budget (same fields the HTTP API keeps in the ConfigMap).
#[derive(Debug, Clone, PartialEq, Serialize)]
struct BudgetRecord {
    name: String,
    namespace: String,
    monthly_limit: f64,
    alert_threshold_percent: f64,
}

#[derive(Debug, Serialize, PartialEq)]
struct BudgetView {
    name: String,
    namespace: String,
    monthly_limit: f64,
    current_spend: f64,
    remaining: f64,
    utilization_percent: f64,
    alert_threshold_percent: f64,
    status: &'static str,
}

fn budget_view(rec: &BudgetRecord, spend: f64) -> BudgetView {
    let utilization = if rec.monthly_limit > 0.0 {
        spend / rec.monthly_limit * 100.0
    } else {
        0.0
    };
    // Same thresholds as GET /costs/budgets.
    let status = if utilization >= 100.0 {
        "exceeded"
    } else if utilization >= rec.alert_threshold_percent {
        "warning"
    } else {
        "healthy"
    };
    let r2 = |v: f64| (v * 100.0).round() / 100.0;
    BudgetView {
        name: rec.name.clone(),
        namespace: rec.namespace.clone(),
        monthly_limit: r2(rec.monthly_limit),
        current_spend: r2(spend),
        remaining: r2(rec.monthly_limit - spend),
        utilization_percent: r2(utilization),
        alert_threshold_percent: rec.alert_threshold_percent,
        status,
    }
}

fn budget_from_configmap(cm: &ConfigMap) -> Option<BudgetRecord> {
    let d = cm.data.as_ref()?;
    Some(BudgetRecord {
        name: d.get("name")?.clone(),
        namespace: d.get("namespace")?.clone(),
        monthly_limit: d.get("monthly_limit")?.parse().ok()?,
        alert_threshold_percent: d
            .get("alert_threshold_percent")
            .and_then(|v| v.parse().ok())
            .unwrap_or(80.0),
    })
}

fn budget_configmap(rec: &BudgetRecord) -> ConfigMap {
    let data = BTreeMap::from([
        ("name".to_string(), rec.name.clone()),
        ("namespace".to_string(), rec.namespace.clone()),
        ("monthly_limit".to_string(), rec.monthly_limit.to_string()),
        (
            "alert_threshold_percent".to_string(),
            rec.alert_threshold_percent.to_string(),
        ),
    ]);
    let labels = BTreeMap::from([
        (BUDGET_LABEL.to_string(), "budget".to_string()),
        ("veyron.io/budget-name".to_string(), rec.name.clone()),
        (
            "veyron.io/budget-namespace".to_string(),
            rec.namespace.clone(),
        ),
    ]);
    ConfigMap {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(format!("veyron-budget-{}", rec.name)),
            namespace: Some(BUDGET_NS.to_string()),
            labels: Some(labels),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    }
}

/// Map a CLI scope to the namespace the stored budget covers ("all" for global).
fn parse_budget_scope(scope: &str) -> Result<String> {
    if scope == "global" {
        return Ok("all".to_string());
    }
    if let Some(ns) = scope.strip_prefix("namespace:") {
        if ns.is_empty() || ns == "all" {
            bail!("scope 'namespace:NAME' needs a real namespace name");
        }
        return Ok(ns.to_string());
    }
    if scope.starts_with("team:") || scope.starts_with("project:") {
        bail!(
            "scope '{scope}' is not supported: budgets are stored per namespace or globally (use global or namespace:NAME)"
        );
    }
    bail!("unknown scope '{scope}' (use global or namespace:NAME)")
}

fn validate_budget_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 48
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if !ok {
        bail!(
            "invalid budget name '{name}' (lowercase letters, digits and '-', at most 48 characters)"
        );
    }
    Ok(())
}

/// Validate create arguments and build the record to store.
fn build_budget(
    name: &str,
    amount: f64,
    period: &str,
    scope: &str,
    alert_threshold: Option<f64>,
) -> Result<BudgetRecord> {
    validate_budget_name(name)?;
    if !amount.is_finite() || amount <= 0.0 {
        bail!("--amount must be a positive number, got {amount}");
    }
    match period {
        "monthly" => {}
        "daily" | "weekly" | "quarterly" | "yearly" => bail!(
            "period '{period}' is not supported: stored budgets are monthly limits (use --period monthly)"
        ),
        other => bail!("unknown period '{other}' (stored budgets support monthly only)"),
    }
    let namespace = parse_budget_scope(scope)?;
    let threshold = match alert_threshold {
        None => 80.0,
        Some(t) if t.is_finite() && t > 0.0 && t <= 100.0 => t,
        Some(t) => bail!("--alert-threshold must be a percentage above 0 and at most 100, got {t}"),
    };
    Ok(BudgetRecord {
        name: name.to_string(),
        namespace,
        monthly_limit: amount,
        alert_threshold_percent: threshold,
    })
}

async fn current_entries(client: &kube::KubeClient) -> Result<Vec<CostEntry>> {
    let (machines, types) = load_machines(client, "all").await?;
    Ok(cost_entries_from_machines(&machines, &types))
}

fn budget_api(client: &kube::KubeClient) -> ::kube::Api<ConfigMap> {
    ::kube::Api::namespaced(client.client(), BUDGET_NS)
}

pub async fn handle_budget_list(output: String) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let client = connect().await?;
    let lp = ::kube::api::ListParams::default().labels("veyron.io/type=budget");
    let cms = budget_api(&client)
        .list(&lp)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to list budgets in {BUDGET_NS}: {e}"))?;
    let entries = current_entries(&client).await?;
    let mut views: Vec<BudgetView> = cms
        .items
        .iter()
        .filter_map(budget_from_configmap)
        .map(|r| budget_view(&r, budget_spend(&entries, &r.namespace)))
        .collect();
    views.sort_by(|a, b| a.name.cmp(&b.name));

    if fmt.structured() {
        return fmt.emit(&views);
    }
    if views.is_empty() {
        println!(
            "{}",
            color::muted("No budgets found. Create one with budget-create.")
        );
        return Ok(());
    }
    println!(
        "{:<20} {:<16} {:<12} {:<12} {:<8} {}",
        color::label("NAME"),
        color::label("SCOPE"),
        color::label("LIMIT/MO"),
        color::label("SPEND/MO"),
        color::label("USED"),
        color::label("STATUS")
    );
    println!("{}", "-".repeat(78));
    for v in &views {
        println!(
            "{:<20} {:<16} ${:<11.2} ${:<11.2} {:<8} {}",
            v.name,
            v.namespace,
            v.monthly_limit,
            v.current_spend,
            format!("{:.0}%", v.utilization_percent),
            v.status
        );
    }
    Ok(())
}

pub async fn handle_budget_create(
    name: String,
    amount: f64,
    period: String,
    scope: String,
    alert_threshold: Option<f64>,
) -> Result<()> {
    let rec = build_budget(&name, amount, &period, &scope, alert_threshold)?;
    let client = connect().await?;
    ensure_budget_namespace(&client).await?;
    let cm = budget_configmap(&rec);
    match budget_api(&client)
        .create(&::kube::api::PostParams::default(), &cm)
        .await
    {
        Ok(_) => {}
        Err(::kube::Error::Api(ae)) if ae.code == 409 => {
            bail!(
                "budget '{name}' already exists (delete it via DELETE /costs/budgets/{name} first)"
            )
        }
        Err(e) => bail!("Failed to create budget '{name}': {e}"),
    }
    println!("{}", color::header(&format!("Budget: {name}")));
    println!(
        "  Limit:      {}",
        color::value(&format!("${:.2}/month", rec.monthly_limit))
    );
    println!("  Scope:      {}", rec.namespace);
    println!("  Alert at:   {}%", rec.alert_threshold_percent);
    println!("{}", color::success("Budget created"));
    Ok(())
}

/// Create `veyron-system` when missing, as POST /costs/budgets does.
async fn ensure_budget_namespace(client: &kube::KubeClient) -> Result<()> {
    use k8s_openapi::api::core::v1::Namespace;
    let api: ::kube::Api<Namespace> = ::kube::Api::all(client.client());
    if api.get(BUDGET_NS).await.is_ok() {
        return Ok(());
    }
    let ns = Namespace {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(BUDGET_NS.to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    api.create(&::kube::api::PostParams::default(), &ns)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to create namespace {BUDGET_NS}: {e}"))?;
    Ok(())
}

pub async fn handle_budget_status(name: String, output: String) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let client = connect().await?;
    let cm = budget_api(&client)
        .get_opt(&format!("veyron-budget-{name}"))
        .await
        .map_err(|e| anyhow::anyhow!("Failed to read budget '{name}': {e}"))?
        .ok_or_else(|| anyhow::anyhow!("budget '{name}' not found (see budget-list)"))?;
    let rec = budget_from_configmap(&cm)
        .ok_or_else(|| anyhow::anyhow!("budget '{name}' is stored but malformed"))?;
    let entries = current_entries(&client).await?;
    let v = budget_view(&rec, budget_spend(&entries, &rec.namespace));
    if fmt.structured() {
        return fmt.emit(&v);
    }
    println!("{}", color::header(&format!("Budget Status: {}", v.name)));
    println!();
    println!("  Scope:        {}", v.namespace);
    println!(
        "  Limit:        {}",
        color::value(&format!("${:.2}/month", v.monthly_limit))
    );
    println!(
        "  Run-rate:     ${:.2}/month ({})",
        v.current_spend, RATES_NOTE
    );
    println!("  Remaining:    ${:.2}", v.remaining);
    println!("  Utilization:  {:.1}%", v.utilization_percent);
    println!(
        "  Status:       {}",
        match v.status {
            "healthy" => color::success("healthy"),
            "warning" => color::warning("warning"),
            _ => color::error(v.status),
        }
    );
    Ok(())
}

// ------------------------------------------------- not implemented / forecast

pub fn handle_cost_optimize(
    _vm: Option<String>,
    _high_priority_only: bool,
    _output: String,
) -> Result<()> {
    bail!(
        "cost-optimize is not implemented: recommendations need per-VM utilisation metrics that veyron does not collect. Use cost-analyze for current sizing costs."
    )
}

pub fn handle_cost_waste(
    _waste_type: Option<String>,
    _min_waste: f64,
    _output: String,
) -> Result<()> {
    bail!(
        "cost-waste is not implemented: waste detection needs utilisation and snapshot-age data that veyron does not collect. Use cost-analyze for current sizing costs."
    )
}

#[derive(Debug, Serialize, PartialEq)]
struct ForecastOut {
    period: String,
    period_hours: f64,
    current_monthly: f64,
    projected_spend: f64,
    method: &'static str,
    note: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    within_budget: Option<bool>,
}

fn build_forecast(
    current_monthly: f64,
    period: &str,
    period_hours: f64,
    budget: Option<f64>,
) -> ForecastOut {
    let projected = current_monthly * period_hours / COST_HOURS_PER_MONTH;
    let r2 = |v: f64| (v * 100.0).round() / 100.0;
    ForecastOut {
        period: period.to_string(),
        period_hours,
        current_monthly: r2(current_monthly),
        projected_spend: r2(projected),
        method: "flat run-rate",
        note: "no cost history is stored, so this holds today's configured machines constant; it is not a trend projection",
        budget,
        within_budget: budget.map(|b| projected <= b),
    }
}

pub async fn handle_cost_forecast(
    budget: Option<f64>,
    period: String,
    output: String,
) -> Result<()> {
    let fmt = Fmt::parse(&output)?;
    let period_hours = parse_period_hours(&period)?;
    if let Some(b) = budget {
        if !b.is_finite() || b <= 0.0 {
            bail!("--budget must be a positive number, got {b}");
        }
    }
    let client = connect().await?;
    let entries = current_entries(&client).await?;
    let current: f64 = entries.iter().map(|e| e.total_cost).sum();
    let f = build_forecast(current, &period, period_hours, budget);
    if fmt.structured() {
        return fmt.emit(&f);
    }
    println!("{}", color::header("Cost Forecast"));
    println!("  Period:           {} ({} h)", f.period, f.period_hours);
    println!("  Current run-rate: ${:.2}/month", f.current_monthly);
    println!(
        "  Over period:      {}",
        color::value(&format!("${:.2}", f.projected_spend))
    );
    println!("  Method:           {} ({})", f.method, f.note);
    if let (Some(b), Some(ok)) = (f.budget, f.within_budget) {
        println!();
        if ok {
            println!(
                "{}",
                color::success(&format!(
                    "Within budget (${:.2} remaining)",
                    b - f.projected_spend
                ))
            );
        } else {
            println!(
                "{}",
                color::error(&format!("Exceeds budget by ${:.2}", f.projected_spend - b))
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{MachineResources, MachineSpec};

    fn machine(name: &str, ns: &str, cpu: &str, mem: &str) -> Machine {
        let mut m = Machine::new(
            name,
            MachineSpec {
                resources: MachineResources {
                    cpu: cpu.into(),
                    memory: mem.into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        m.metadata.namespace = Some(ns.to_string());
        m
    }

    #[test]
    fn period_hours_are_exact_and_strict() {
        assert_eq!(parse_period_hours("7d").unwrap(), 168.0);
        assert_eq!(parse_period_hours("30d").unwrap(), 720.0);
        assert_eq!(parse_period_hours("90d").unwrap(), 2160.0);
        assert_eq!(parse_period_hours("365d").unwrap(), 8760.0);
        assert_eq!(parse_period_hours("monthly").unwrap(), 730.0);
        assert_eq!(parse_period_hours("daily").unwrap(), 24.0);
        for bad in ["", "0d", "d", "30", "fortnight", "-1d", "99999d"] {
            assert!(parse_period_hours(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn format_rejects_unknown() {
        assert_eq!(Fmt::parse("json").unwrap(), Fmt::Json);
        assert!(Fmt::parse("xml").is_err());
        assert!(!Fmt::Table.structured());
        assert!(Fmt::Yaml.structured());
    }

    #[test]
    fn budget_scope_maps_to_store_namespace() {
        assert_eq!(parse_budget_scope("global").unwrap(), "all");
        assert_eq!(parse_budget_scope("namespace:prod").unwrap(), "prod");
        assert!(parse_budget_scope("namespace:").is_err());
        let e = parse_budget_scope("project:x").unwrap_err().to_string();
        assert!(e.contains("not supported"), "{e}");
        assert!(parse_budget_scope("team:x").is_err());
        assert!(parse_budget_scope("bogus").is_err());
    }

    #[test]
    fn build_budget_validates_inputs() {
        let ok = build_budget("dev", 100.0, "monthly", "namespace:dev", Some(90.0)).unwrap();
        assert_eq!(ok.namespace, "dev");
        assert_eq!(ok.monthly_limit, 100.0);
        assert_eq!(ok.alert_threshold_percent, 90.0);
        assert_eq!(
            build_budget("g", 5.0, "monthly", "global", None)
                .unwrap()
                .alert_threshold_percent,
            80.0
        );
        for amt in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(build_budget("a", amt, "monthly", "global", None).is_err());
        }
        // Invalid or unstorable periods are rejected, not turned into monthly.
        assert!(build_budget("a", 1.0, "bogus", "global", None).is_err());
        assert!(build_budget("a", 1.0, "yearly", "global", None).is_err());
        assert!(build_budget("a", 1.0, "monthly", "global", Some(0.0)).is_err());
        assert!(build_budget("a", 1.0, "monthly", "global", Some(101.0)).is_err());
        assert!(build_budget("Bad_Name", 1.0, "monthly", "global", None).is_err());
        assert!(build_budget("", 1.0, "monthly", "global", None).is_err());
    }

    #[test]
    fn budget_configmap_round_trips_and_matches_api_shape() {
        let rec = build_budget("dev", 250.5, "monthly", "namespace:dev", Some(70.0)).unwrap();
        let cm = budget_configmap(&rec);
        assert_eq!(cm.metadata.name.as_deref(), Some("veyron-budget-dev"));
        assert_eq!(cm.metadata.namespace.as_deref(), Some("veyron-system"));
        assert_eq!(
            cm.metadata
                .labels
                .as_ref()
                .unwrap()
                .get("veyron.io/type")
                .map(String::as_str),
            Some("budget")
        );
        assert_eq!(budget_from_configmap(&cm), Some(rec));
        // A ConfigMap without required keys is skipped, as the API does.
        assert_eq!(budget_from_configmap(&ConfigMap::default()), None);
    }

    #[test]
    fn budget_view_status_levels() {
        let rec = BudgetRecord {
            name: "b".into(),
            namespace: "all".into(),
            monthly_limit: 1000.0,
            alert_threshold_percent: 80.0,
        };
        assert_eq!(budget_view(&rec, 100.0).status, "healthy");
        assert_eq!(budget_view(&rec, 800.0).status, "warning");
        let v = budget_view(&rec, 1200.0);
        assert_eq!(v.status, "exceeded");
        assert_eq!(v.remaining, -200.0);
        assert_eq!(v.utilization_percent, 120.0);
    }

    #[test]
    fn budget_spend_follows_scope() {
        let entries = cost_entries_from_machines(
            &[
                machine("a", "dev", "2", "4Gi"),
                machine("b", "prod", "2", "4Gi"),
            ],
            &[],
        );
        let one = entries[0].total_cost;
        assert_eq!(budget_spend(&entries, "dev"), one);
        assert_eq!(budget_spend(&entries, "all"), one + entries[1].total_cost);
        assert_eq!(budget_spend(&entries, "missing"), 0.0);
    }

    #[test]
    fn price_machines_scales_with_period_and_skips_unsized() {
        let calc = CostCalculator::default();
        let ms = vec![
            machine("a", "dev", "2", "4Gi"),
            machine("unsized", "dev", "", ""),
        ];
        let (c7, skipped) = price_machines(&calc, &ms, &[], 168.0);
        assert_eq!(skipped, 1);
        assert_eq!(c7.len(), 1);
        assert_eq!(c7[0].vm_name, "a");
        assert_eq!(c7[0].namespace, "dev");
        let (c30, _) = price_machines(&calc, &ms, &[], 720.0);
        // CPU cost is rate * cores * hours, so it scales linearly with the period.
        assert!((c30[0].cpu_cost / c7[0].cpu_cost - 720.0 / 168.0).abs() < 1e-9);
        assert_eq!(c7[0].runtime_hours, 168.0);
    }

    #[test]
    fn group_by_namespace_sums() {
        let calc = CostCalculator::default();
        let ms = vec![
            machine("a", "dev", "1", "1Gi"),
            machine("b", "dev", "1", "1Gi"),
            machine("c", "prod", "1", "1Gi"),
        ];
        let (costs, _) = price_machines(&calc, &ms, &[], 720.0);
        let g = group_by_namespace(&costs);
        assert_eq!(g.len(), 2);
        assert!((g["dev"] - 2.0 * g["prod"]).abs() < 1e-9);
    }

    #[test]
    fn report_window_is_strict() {
        assert_eq!(report_window("quarterly").unwrap().1, 90);
        assert_eq!(report_window("yearly").unwrap().1, 365);
        assert_eq!(report_window("monthly").unwrap().1, 30);
        assert!(report_window("custom").is_err());
        assert!(report_window("").is_err());
    }

    #[test]
    fn forecast_is_flat_run_rate_and_honours_period_and_budget() {
        let f = build_forecast(730.0, "7d", 168.0, Some(100.0));
        assert_eq!(f.projected_spend, 168.0);
        assert_eq!(f.within_budget, Some(false));
        let g = build_forecast(730.0, "30d", 720.0, Some(1000.0));
        assert_eq!(g.projected_spend, 720.0);
        assert_eq!(g.within_budget, Some(true));
        assert_eq!(build_forecast(0.0, "30d", 720.0, None).within_budget, None);
    }

    #[test]
    fn unimplemented_commands_fail() {
        let e = handle_cost_optimize(None, false, "table".into())
            .unwrap_err()
            .to_string();
        assert!(e.contains("not implemented"));
        assert!(handle_cost_waste(Some("idle".into()), 10.0, "json".into()).is_err());
    }
}
