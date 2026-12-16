// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::api::handlers::alerts::valid_alert_id;
use crate::output::OutputFormat;
use crate::tui::colors::cli as color;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Help for `alerts-create` and `alerts-list`: what these rules are.
pub const ALERT_RULES_HELP: &str = "Rules are saved in a local file (alerts.json in Veyron's data directory) and are NOT evaluated: nothing watches metrics and fires them.\nExamples:\n  veyron alerts-create high-cpu --severity warning --metric cpu_usage --operator gt --threshold 90 --duration 5\n  veyron alerts-list --severity warning -o json";

pub const ALERTS_RESOLVE_HELP: &str = "Marks an alert resolved the way the console does (PUT /alerts/:id/resolve): a ConfigMap in --namespace. Use the alert ID from the console Alerts page. It stays resolved until the alert fires again.\nExample:\n  veyron alerts-resolve 3f2a9c1e-0000-4000-8000-000000000000";

pub const LOGS_HELP: &str = "Not implemented: Veyron has no log store the CLI can query, and the console route GET /logs/query is not built either. The command validates its flags and then exits non-zero. For one VM's logs use `veyron logs <vm>`.";

pub const METRICS_QUERY_HELP: &str = "Not implemented: Veyron keeps no metric history. Query Prometheus (kairon_machine_resource_usage) for a time series. The command validates its flags and then exits non-zero. For current readings use `veyron metrics-collect <vm>` or `veyron metrics-snapshot`.";

pub const METRICS_SNAPSHOT_HELP: &str = "Reads status.resourceUsage of every Machine in --namespace (or 'all'). CPU is Kairon's average since the VM started, not the load right now. Kairon does not report guest memory usage, so there is no memory percentage.\nExamples:\n  veyron metrics-snapshot\n  veyron --namespace all metrics-snapshot --cpu-threshold 70 -o json";

pub const METRICS_COLLECT_HELP: &str = "Reads status.resourceUsage of one Machine in --namespace.\nExamples:\n  veyron metrics-collect web-1\n  veyron --namespace dev metrics-collect web-1 -o json";

pub const INSIGHTS_HELP: &str = "Not implemented: insights need guest memory and CPU history, which Kairon does not report. The command validates its flags and then exits non-zero. Try `veyron recommendations` for advice derived from Machine specs.";

pub const RECOMMENDATIONS_HELP: &str = "Derived from Machine specs in --namespace (or 'all'); today the only advice is Machines that declare no CPU and memory (category ResourceOptimization). No saving is estimated, so --with-savings shows n/a.\nExamples:\n  veyron recommendations\n  veyron --namespace all recommendations --min-priority medium -o json";

pub const TRENDS_HELP: &str = "Not implemented: Veyron keeps no metric history to compute a trend from. Query Prometheus (kairon_machine_resource_usage) instead. The command validates its flags and then exits non-zero.";

pub const HEALTH_HELP: &str = "Checks: kairon-api (lists Machines in --namespace) and config-dir. Exits non-zero when the result is Degraded or Unhealthy.\nExamples:\n  veyron health-check\n  veyron health-check kairon-api -o json";

const HEALTH_COMPONENTS: [&str; 2] = ["kairon-api", "config-dir"];

fn parse_output(output: &str) -> Result<OutputFormat> {
    OutputFormat::parse_format(output)
        .with_context(|| format!("unknown output format '{output}'; use table, json or yaml"))
}

/// Print `value` as JSON or YAML; a no-op for the table format.
fn emit<T: Serialize>(format: &OutputFormat, value: &T) -> Result<()> {
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(value)?),
        OutputFormat::Yaml => print!("{}", serde_yml::to_string(value)?),
        OutputFormat::Table => {}
    }
    Ok(())
}

fn is_table(format: &OutputFormat) -> bool {
    matches!(format, OutputFormat::Table)
}

#[derive(Default, Serialize, Deserialize)]
struct AlertStore {
    rules: Vec<serde_json::Value>,
}

impl AlertStore {
    fn path() -> Result<std::path::PathBuf> {
        Ok(crate::utils::data_dir()?.join("alerts.json"))
    }

    fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    /// A missing file is an empty store; an unreadable or corrupt one is an error, so a
    /// following save cannot overwrite the rules in it.
    fn load_from(path: &std::path::Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        serde_json::from_str(&content).with_context(|| {
            format!(
                "{} is not a valid alert store; fix or remove it",
                path.display()
            )
        })
    }

    fn save_to(&self, path: &std::path::Path) -> Result<()> {
        crate::utils::atomic_write(path, self)
            .with_context(|| format!("cannot save alert rules to {}", path.display()))
    }

    fn has_rule(&self, name: &str) -> bool {
        self.rules
            .iter()
            .any(|r| r.get("name").and_then(|n| n.as_str()) == Some(name))
    }
}

/// Parse a log level string. Supported (case-insensitive): debug, info, warning, error, critical.
pub(crate) fn parse_log_level(level: &str) -> Result<crate::observability::logs::LogLevel> {
    use crate::observability::logs::LogLevel;

    match level.to_lowercase().as_str() {
        "debug" => Ok(LogLevel::Debug),
        "info" => Ok(LogLevel::Info),
        "warning" => Ok(LogLevel::Warning),
        "error" => Ok(LogLevel::Error),
        "critical" => Ok(LogLevel::Critical),
        _ => bail!("unknown log level '{level}'; use debug, info, warning, error or critical"),
    }
}

/// Parse an alert severity. Supported (case-insensitive): info, warning, critical.
pub(crate) fn parse_alert_severity(
    severity: &str,
) -> Result<crate::observability::alerts::AlertSeverity> {
    use crate::observability::alerts::AlertSeverity;

    match severity.to_lowercase().as_str() {
        "info" => Ok(AlertSeverity::Info),
        "warning" => Ok(AlertSeverity::Warning),
        "critical" => Ok(AlertSeverity::Critical),
        _ => bail!("unknown severity '{severity}'; use info, warning or critical"),
    }
}

/// Parse a threshold operator. Supported (case-insensitive): gt, lt, eq, gte, lte.
pub(crate) fn parse_threshold_operator(
    operator: &str,
) -> Result<crate::observability::alerts::ThresholdOperator> {
    use crate::observability::alerts::ThresholdOperator;

    match operator.to_lowercase().as_str() {
        "gt" => Ok(ThresholdOperator::GreaterThan),
        "lt" => Ok(ThresholdOperator::LessThan),
        "eq" => Ok(ThresholdOperator::Equal),
        "gte" => Ok(ThresholdOperator::GreaterThanOrEqual),
        "lte" => Ok(ThresholdOperator::LessThanOrEqual),
        _ => bail!("unknown operator '{operator}'; use gt, lt, eq, gte or lte"),
    }
}

fn parse_rfc3339(flag: &str, value: &str) -> Result<()> {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|_| ())
        .with_context(|| format!("--{flag} '{value}' is not an RFC3339 time"))
}

const LOGS_NOT_IMPLEMENTED: &str = "Veyron has no log store the CLI can query (the console route GET /logs/query is not built either); use `veyron logs <vm>` for one VM's logs";

pub fn handle_logs_query(
    start: Option<String>,
    end: Option<String>,
    level: Option<String>,
    _source: Option<String>,
    _search: Option<String>,
    limit: usize,
) -> Result<()> {
    if let Some(l) = &level {
        parse_log_level(l)?;
    }
    if let Some(s) = &start {
        parse_rfc3339("start", s)?;
    }
    if let Some(e) = &end {
        parse_rfc3339("end", e)?;
    }
    if limit == 0 {
        bail!("--limit must be at least 1");
    }
    bail!("logs-query is not implemented: {LOGS_NOT_IMPLEMENTED}")
}

pub fn handle_logs_stats(group_by: String) -> Result<()> {
    if !["level", "source"].contains(&group_by.to_lowercase().as_str()) {
        bail!("unknown --group-by '{group_by}'; use level or source");
    }
    bail!("logs-stats is not implemented: {LOGS_NOT_IMPLEMENTED}")
}

pub fn handle_logs_patterns(min_count: usize) -> Result<()> {
    if min_count == 0 {
        bail!("--min-count must be at least 1");
    }
    bail!("logs-patterns is not implemented: {LOGS_NOT_IMPLEMENTED}")
}

pub async fn handle_metrics_collect(vm: String, namespace: String, output: String) -> Result<()> {
    use crate::monitoring::{MetricsCollector, MonitoringReporter};

    let format = parse_output(&output)?;
    let collector = MetricsCollector::new(namespace);
    let metrics = collector.collect(&vm).await?;

    if is_table(&format) {
        println!("{}", color::header(&format!("Collecting Metrics: {}", vm)));
        println!();
        println!(
            "{}",
            MonitoringReporter::new().format_live_metrics(&vm, &metrics)
        );
    } else {
        emit(&format, &metrics)?;
    }
    Ok(())
}

pub fn handle_metrics_query(
    name: String,
    start: Option<String>,
    end: Option<String>,
    aggregation: String,
) -> Result<()> {
    if name.trim().is_empty() {
        bail!("metric name must not be empty");
    }
    if !["avg", "sum", "max", "min", "p50", "p95", "p99"]
        .contains(&aggregation.to_lowercase().as_str())
    {
        bail!("unknown --aggregation '{aggregation}'; use avg, sum, max, min, p50, p95 or p99");
    }
    if let Some(s) = &start {
        parse_rfc3339("start", s)?;
    }
    if let Some(e) = &end {
        parse_rfc3339("end", e)?;
    }
    bail!(
        "metrics-query is not implemented: Veyron keeps no metric history; query Prometheus \
         (kairon_machine_resource_usage), or use `veyron metrics-snapshot` for current readings"
    )
}

#[derive(Debug, Serialize)]
struct SnapshotVm {
    name: String,
    namespace: String,
    phase: String,
    cpu_percent: Option<f64>,
    memory_host_bytes: Option<u64>,
    unavailable: Option<String>,
    high_cpu: bool,
}

#[derive(Debug, Serialize)]
struct Snapshot {
    timestamp: chrono::DateTime<chrono::Utc>,
    scope: String,
    total_vms: usize,
    /// Machines that have a usage reading.
    sampled_vms: usize,
    /// Mean of the CPU readings that exist; null when no Machine has one.
    cluster_cpu_percent: Option<f64>,
    cpu_threshold: f64,
    vms: Vec<SnapshotVm>,
}

fn build_snapshot(
    machines: &[crate::kairon::Machine],
    scope: &str,
    vm: Option<&str>,
    cpu_threshold: f64,
) -> Snapshot {
    let vms: Vec<SnapshotVm> = machines
        .iter()
        .filter(|m| vm.is_none_or(|v| m.name() == v))
        .map(|m| {
            let metrics = crate::monitoring::metrics::metrics_from_machine(m);
            SnapshotVm {
                name: m.name().to_string(),
                namespace: m.namespace().to_string(),
                phase: m.phase().to_string(),
                cpu_percent: metrics.cpu.usage_percent,
                memory_host_bytes: metrics.memory.host_bytes,
                unavailable: metrics.unavailable,
                high_cpu: metrics.cpu.usage_percent.is_some_and(|c| c > cpu_threshold),
            }
        })
        .collect();
    let readings: Vec<f64> = vms.iter().filter_map(|v| v.cpu_percent).collect();
    Snapshot {
        timestamp: chrono::Utc::now(),
        scope: scope.to_string(),
        total_vms: vms.len(),
        sampled_vms: readings.len(),
        cluster_cpu_percent: (!readings.is_empty())
            .then(|| readings.iter().sum::<f64>() / readings.len() as f64),
        cpu_threshold,
        vms,
    }
}

pub async fn handle_metrics_snapshot(
    vm: Option<String>,
    cpu_threshold: f64,
    namespace: String,
    output: String,
) -> Result<()> {
    let format = parse_output(&output)?;
    if !(0.0..=100.0).contains(&cpu_threshold) {
        bail!("--cpu-threshold must be between 0 and 100");
    }
    let client = crate::kube::KubeClient::new().await?;
    let machines = client
        .list_machines_strict(&namespace)
        .await
        .with_context(|| format!("cannot list Machines in '{namespace}'"))?;
    let snapshot = build_snapshot(&machines, &namespace, vm.as_deref(), cpu_threshold);
    if let Some(v) = &vm
        && snapshot.vms.is_empty()
    {
        bail!("no Machine named '{v}' in '{namespace}'");
    }

    if !is_table(&format) {
        return emit(&format, &snapshot);
    }
    println!("{}", color::header("Metrics Snapshot"));
    println!();
    println!("  Scope:              {}", color::value(&snapshot.scope));
    println!("  Total VMs:          {}", snapshot.total_vms);
    println!("  With CPU reading:   {}", snapshot.sampled_vms);
    match snapshot.cluster_cpu_percent {
        Some(c) => println!("  Cluster CPU Avg:    {:.1}%", c),
        None => println!("  Cluster CPU Avg:    n/a (no Machine has a reading)"),
    }
    println!("  CPU Threshold:      {}%", cpu_threshold);
    println!();
    if !snapshot.vms.is_empty() {
        println!(
            "{:<30} {:<12} {:<8} {}",
            color::label("NAME"),
            color::label("PHASE"),
            color::label("CPU"),
            color::label("NOTE")
        );
        for v in &snapshot.vms {
            let cpu = v
                .cpu_percent
                .map(|c| format!("{c:.1}%"))
                .unwrap_or_else(|| "n/a".to_string());
            let note = if v.high_cpu {
                "above threshold".to_string()
            } else {
                v.unavailable.clone().unwrap_or_default()
            };
            println!("{:<30} {:<12} {:<8} {}", v.name, v.phase, cpu, note);
        }
        println!();
    }
    eprintln!("CPU is Kairon's average since the VM started; guest memory usage is not reported.");
    Ok(())
}

fn rule_condition(rule: &crate::observability::alerts::AlertRule) -> String {
    use crate::observability::alerts::{AlertCondition, ThresholdOperator};
    match &rule.condition {
        AlertCondition::MetricThreshold {
            metric_name,
            operator,
            threshold,
        } => {
            let op_str = match operator {
                ThresholdOperator::GreaterThan => ">",
                ThresholdOperator::LessThan => "<",
                ThresholdOperator::Equal => "==",
                ThresholdOperator::GreaterThanOrEqual => ">=",
                ThresholdOperator::LessThanOrEqual => "<=",
            };
            format!("{} {} {}", metric_name, op_str, threshold)
        }
        AlertCondition::VMState { vm_name, state } => {
            format!("vm:{} state:{}", vm_name, state)
        }
        AlertCondition::ResourceUsage {
            resource,
            percentage,
        } => format!("{} > {}%", resource, percentage),
        _ => "custom".to_string(),
    }
}

/// Rules from the store that pass the filters. Entries that are not valid rules are an error,
/// not silently dropped.
fn filter_rules(
    store: &AlertStore,
    enabled_only: bool,
    severity: Option<&str>,
) -> Result<Vec<crate::observability::alerts::AlertRule>> {
    use crate::observability::alerts::AlertRule;

    let wanted = severity.map(parse_alert_severity).transpose()?;
    let mut out = Vec::new();
    for (i, v) in store.rules.iter().enumerate() {
        let rule: AlertRule = serde_json::from_value(v.clone())
            .with_context(|| format!("alert store entry {} is not a valid rule", i + 1))?;
        if (!enabled_only || rule.enabled) && wanted.as_ref().is_none_or(|w| rule.severity == *w) {
            out.push(rule);
        }
    }
    Ok(out)
}

pub fn handle_alerts_list(
    enabled_only: bool,
    severity: Option<String>,
    output: String,
) -> Result<()> {
    let format = parse_output(&output)?;
    let store = AlertStore::load()?;
    let filtered = filter_rules(&store, enabled_only, severity.as_deref())?;

    if !is_table(&format) {
        return emit(&format, &filtered);
    }
    println!("{}", color::header("Alert Rules"));
    println!();
    if filtered.is_empty() {
        println!("  {}", color::muted("No alert rules found"));
        return Ok(());
    }
    println!(
        "{:<30} {:<12} {:<10} {}",
        color::label("NAME"),
        color::label("SEVERITY"),
        color::label("STATUS"),
        color::label("CONDITION")
    );
    println!("{}", "-".repeat(75));
    for rule in &filtered {
        let status = if rule.enabled {
            color::success("Enabled")
        } else {
            color::muted("Disabled")
        };
        println!(
            "{:<30} {:<12} {:<10} {}",
            rule.name,
            rule.severity.to_string(),
            status,
            rule_condition(rule)
        );
    }
    eprintln!(
        "These rules are local to this CLI host: not visible to the console or API, and not evaluated."
    );
    Ok(())
}

pub fn handle_alerts_create(
    name: String,
    severity: String,
    metric: String,
    operator: String,
    threshold: f64,
    duration: i64,
) -> Result<()> {
    let path = AlertStore::path()?;
    let rule = create_rule(
        &path, &name, &severity, &metric, &operator, threshold, duration,
    )?;
    println!("Saved alert rule '{}' to {}", rule.name, path.display());
    println!("  Severity:  {}", rule.severity);
    println!("  Condition: {}", rule_condition(&rule));
    println!("  Duration:  {} minutes", duration);
    eprintln!(
        "Note: the rule is local to this CLI host (not visible to the console or API); nothing evaluates it or fires it."
    );
    Ok(())
}

/// Validate, reject a duplicate name, and save. Nothing is written on any error.
fn create_rule(
    path: &std::path::Path,
    name: &str,
    severity: &str,
    metric: &str,
    operator: &str,
    threshold: f64,
    duration: i64,
) -> Result<crate::observability::alerts::AlertRule> {
    use crate::observability::alerts::{AlertCondition, AlertRule};

    if name.trim().is_empty() {
        bail!("rule name must not be empty");
    }
    if metric.trim().is_empty() {
        bail!("--metric must not be empty");
    }
    if !threshold.is_finite() {
        bail!("--threshold must be a finite number");
    }
    if duration < 1 {
        bail!("--duration must be at least 1 minute");
    }
    let alert_severity = parse_alert_severity(severity)?;
    let op = parse_threshold_operator(operator)?;

    let mut store = AlertStore::load_from(path)?;
    if store.has_rule(name) {
        bail!("an alert rule named '{name}' already exists");
    }
    let rule = AlertRule::new(
        name,
        alert_severity,
        AlertCondition::MetricThreshold {
            metric_name: metric.to_string(),
            operator: op,
            threshold,
        },
    )
    .with_duration(chrono::TimeDelta::minutes(duration));
    store.rules.push(serde_json::to_value(&rule)?);
    store.save_to(path)?;
    Ok(rule)
}

pub fn handle_alerts_active(severity: Option<String>, output: String) -> Result<()> {
    let _ = (severity, output);
    anyhow::bail!(
        "cannot list active alerts: the CLI has no alert state (alert rules saved by `alerts-create` are \
         stored locally and never evaluated). Open the console Alerts page or ask the API (GET /api/v1/alerts); \
         the raw source is `kubectl get events -A --field-selector type=Warning`."
    )
}

pub async fn handle_alerts_resolve(alert_id: String, namespace: String) -> Result<()> {
    if !valid_alert_id(&alert_id) {
        bail!("'{alert_id}' is not an alert id; use the ID from the console Alerts page");
    }
    let client = crate::kube::KubeClient::new().await?;
    let at = crate::api::handlers::alerts::mark_resolved(client.client(), &namespace, &alert_id)
        .await
        .with_context(|| format!("could not mark alert '{alert_id}' resolved in '{namespace}'"))?;
    println!("Alert {alert_id} marked resolved at {at}");
    Ok(())
}

pub fn handle_insights_generate(
    _vm: Option<String>,
    insight_type: Option<String>,
    min_severity: String,
) -> Result<()> {
    if let Some(t) = &insight_type
        && ![
            "performance",
            "cost",
            "security",
            "availability",
            "capacity",
        ]
        .contains(&t.to_lowercase().as_str())
    {
        bail!(
            "unknown --insight-type '{t}'; use performance, cost, security, availability or capacity"
        );
    }
    if !["low", "medium", "high"].contains(&min_severity.to_lowercase().as_str()) {
        bail!("unknown --min-severity '{min_severity}'; use low, medium or high");
    }
    bail!(
        "insights-generate is not implemented: Kairon does not report the guest memory and CPU \
         history insights need; see `veyron recommendations` for advice derived from Machine specs"
    )
}

const RECOMMENDATION_CATEGORIES: [&str; 1] = ["resourceoptimization"];

fn priority_rank(p: &str) -> Result<u8> {
    match p.to_lowercase().as_str() {
        "low" => Ok(0),
        "medium" => Ok(1),
        "high" => Ok(2),
        _ => bail!("unknown priority '{p}'; use low, medium or high"),
    }
}

fn filter_recommendations(
    recs: Vec<crate::api::handlers::recommendations::Recommendation>,
    category: Option<&str>,
    min_priority: &str,
) -> Result<Vec<crate::api::handlers::recommendations::Recommendation>> {
    let min = priority_rank(min_priority)?;
    if let Some(c) = category
        && !RECOMMENDATION_CATEGORIES.contains(&c.to_lowercase().as_str())
    {
        bail!("unknown --category '{c}'; the only category produced today is ResourceOptimization");
    }
    let mut out = Vec::new();
    for r in recs {
        if priority_rank(&r.priority)? >= min
            && category.is_none_or(|c| r.category.eq_ignore_ascii_case(c))
        {
            out.push(r);
        }
    }
    Ok(out)
}

pub async fn handle_recommendations(
    category: Option<String>,
    min_priority: String,
    with_savings: bool,
    output: String,
    namespace: String,
) -> Result<()> {
    let format = parse_output(&output)?;
    // Validate before touching the cluster.
    filter_recommendations(Vec::new(), category.as_deref(), &min_priority)?;
    let client = crate::kube::KubeClient::new().await?;
    let machines = client
        .list_machines_strict(&namespace)
        .await
        .with_context(|| format!("cannot list Machines in '{namespace}'"))?;
    let recs = filter_recommendations(
        crate::api::handlers::recommendations::recommend(&machines),
        category.as_deref(),
        &min_priority,
    )?;

    if !is_table(&format) {
        return emit(&format, &recs);
    }
    println!("{}", color::header("Recommendations"));
    println!();
    if recs.is_empty() {
        println!("  {}", color::muted("No recommendations"));
        return Ok(());
    }
    for r in &recs {
        let savings = if with_savings {
            format!(
                "  savings: {}",
                r.estimated_savings
                    .map(|s| format!("{s:.2}"))
                    .unwrap_or_else(|| "n/a".to_string())
            )
        } else {
            String::new()
        };
        println!(
            "{} [{}] {}: {} ({}){}",
            r.id, r.priority, r.title, r.description, r.resource, savings
        );
    }
    Ok(())
}

pub fn handle_trends_analyze(metric: String, window: i64, threshold: f64) -> Result<()> {
    if metric.trim().is_empty() {
        bail!("metric name must not be empty");
    }
    if window < 1 {
        bail!("--window must be at least 1 hour");
    }
    if !threshold.is_finite() || threshold < 0.0 {
        bail!("--threshold must be a non-negative number");
    }
    bail!(
        "trends-analyze is not implemented: Veyron keeps no metric history to compute a trend \
         from; query Prometheus (kairon_machine_resource_usage)"
    )
}

fn status_label(s: &crate::observability::HealthStatus) -> String {
    use crate::observability::HealthStatus;
    match s {
        HealthStatus::Healthy => color::success("Healthy"),
        HealthStatus::Degraded => color::warning("Degraded"),
        HealthStatus::Unhealthy => color::error("Unhealthy"),
        HealthStatus::Unknown => color::muted("Unknown"),
    }
}

/// Non-zero exit for anything but Healthy.
fn health_exit(status: &crate::observability::HealthStatus) -> Result<()> {
    use crate::observability::HealthStatus;
    match status {
        HealthStatus::Healthy => Ok(()),
        other => bail!("health check: {other:?}"),
    }
}

fn worse(
    a: crate::observability::HealthStatus,
    b: crate::observability::HealthStatus,
) -> crate::observability::HealthStatus {
    use crate::observability::HealthStatus::*;
    match (&a, &b) {
        (Unhealthy, _) | (_, Unhealthy) => Unhealthy,
        (Degraded, _) | (_, Degraded) => Degraded,
        (Unknown, _) | (_, Unknown) => Unknown,
        _ => Healthy,
    }
}

/// Keep only the checks for `component`; the overall status becomes theirs.
fn select_component(health: &mut crate::observability::SystemHealth, component: &str) {
    use crate::observability::HealthStatus;
    health.checks.retain(|c| c.component == component);
    health.overall_status = health
        .checks
        .iter()
        .map(|c| c.status.clone())
        .fold(HealthStatus::Healthy, worse);
}

pub async fn handle_health_check(
    component: Option<String>,
    output: String,
    namespace: String,
) -> Result<()> {
    use crate::observability::{HealthCheck, HealthStatus, SystemHealth};

    let format = parse_output(&output)?;
    if let Some(c) = &component
        && !HEALTH_COMPONENTS.contains(&c.as_str())
    {
        bail!(
            "unknown component '{c}'; use {}",
            HEALTH_COMPONENTS.join(" or ")
        );
    }

    let mut health = SystemHealth::new();

    let started = std::time::Instant::now();
    let api_status = match crate::kube::KubeClient::new().await {
        Ok(client) => match client.list_machines_strict(&namespace).await {
            Ok(_) => HealthStatus::Healthy,
            Err(_) => HealthStatus::Degraded,
        },
        Err(_) => HealthStatus::Unhealthy,
    };
    health.add_check(
        HealthCheck::new("kairon-api", api_status)
            .with_response_time(started.elapsed().as_millis() as u64),
    );

    let config_status = if dirs::config_dir()
        .map(|d| d.join("veyron").exists())
        .unwrap_or(false)
    {
        HealthStatus::Healthy
    } else {
        HealthStatus::Degraded
    };
    health.add_check(HealthCheck::new("config-dir", config_status));

    if let Some(comp) = &component {
        select_component(&mut health, comp);
    }

    if !is_table(&format) {
        emit(&format, &health)?;
    } else {
        println!("{}", color::header("System Health Check"));
        println!();
        println!("  Overall Status: {}", status_label(&health.overall_status));
        println!();
        for check in &health.checks {
            let rt = check
                .response_time_ms
                .map(|ms| format!(" ({}ms)", ms))
                .unwrap_or_default();
            println!(
                "  {:<20} {}{}",
                check.component,
                status_label(&check.status),
                rt
            );
        }
    }
    health_exit(&health.overall_status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observability::{HealthCheck, HealthStatus, SystemHealth};

    fn machine(name: &str, cpu: &str, status: serde_json::Value) -> crate::kairon::Machine {
        serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1",
            "kind": "Machine",
            "metadata": {"name": name, "namespace": "ns"},
            "spec": {"resources": {"cpu": cpu, "memory": "1Gi"}},
            "status": status,
        }))
        .expect("machine")
    }

    fn running(cpu_percent: f64) -> serde_json::Value {
        serde_json::json!({"phase": "Running", "resourceUsage": {"cpuPercent": cpu_percent, "memoryBytes": 1u64 << 30, "diskReadBytes": 1, "diskWriteBytes": 1}})
    }

    #[test]
    fn log_levels_parse_and_unknown_is_rejected() {
        for l in ["debug", "INFO", "Warning", "error", "critical"] {
            assert!(parse_log_level(l).is_ok(), "{l}");
        }
        for l in ["trace", "", "warn"] {
            assert!(parse_log_level(l).is_err(), "{l}");
        }
    }

    #[test]
    fn severities_parse_and_unknown_is_rejected() {
        use crate::observability::alerts::AlertSeverity;
        assert_eq!(
            parse_alert_severity("CRITICAL").unwrap(),
            AlertSeverity::Critical
        );
        assert_eq!(parse_alert_severity("info").unwrap(), AlertSeverity::Info);
        assert!(parse_alert_severity("fatal").is_err());
    }

    #[test]
    fn operators_parse_and_unknown_is_rejected() {
        use crate::observability::alerts::ThresholdOperator as T;
        assert_eq!(parse_threshold_operator("GT").unwrap(), T::GreaterThan);
        assert_eq!(parse_threshold_operator("lte").unwrap(), T::LessThanOrEqual);
        assert!(parse_threshold_operator("ne").is_err());
        assert!(parse_threshold_operator("").is_err());
    }

    #[test]
    fn logs_commands_fail_with_a_pointer_and_never_succeed() {
        let e = handle_logs_query(None, None, None, None, None, 10).unwrap_err();
        assert!(e.to_string().contains("not implemented"));
        assert!(e.to_string().contains("veyron logs"));
        assert!(
            handle_logs_stats("level".into())
                .unwrap_err()
                .to_string()
                .contains("not implemented")
        );
        assert!(
            handle_logs_patterns(2)
                .unwrap_err()
                .to_string()
                .contains("not implemented")
        );
    }

    #[test]
    fn logs_flags_are_validated_before_the_not_implemented_error() {
        let msg = |r: Result<()>| r.unwrap_err().to_string();
        assert!(
            msg(handle_logs_query(
                None,
                None,
                Some("loud".into()),
                None,
                None,
                1
            ))
            .contains("unknown log level")
        );
        assert!(
            msg(handle_logs_query(
                Some("yesterday".into()),
                None,
                None,
                None,
                None,
                1
            ))
            .contains("RFC3339")
        );
        assert!(msg(handle_logs_query(None, None, None, None, None, 0)).contains("--limit"));
        assert!(msg(handle_logs_stats("host".into())).contains("--group-by"));
        assert!(msg(handle_logs_patterns(0)).contains("--min-count"));
    }

    #[test]
    fn metrics_query_validates_then_fails() {
        let msg = |r: Result<()>| r.unwrap_err().to_string();
        assert!(
            msg(handle_metrics_query(
                "cpu".into(),
                None,
                None,
                "median".into()
            ))
            .contains("--aggregation")
        );
        assert!(msg(handle_metrics_query("".into(), None, None, "avg".into())).contains("empty"));
        assert!(
            msg(handle_metrics_query(
                "cpu".into(),
                Some("x".into()),
                None,
                "avg".into()
            ))
            .contains("RFC3339")
        );
        assert!(
            msg(handle_metrics_query("cpu".into(), None, None, "P95".into()))
                .contains("not implemented")
        );
    }

    #[test]
    fn insights_and_trends_validate_then_fail() {
        let msg = |r: Result<()>| r.unwrap_err().to_string();
        assert!(
            msg(handle_insights_generate(
                None,
                Some("mood".into()),
                "low".into()
            ))
            .contains("--insight-type")
        );
        assert!(
            msg(handle_insights_generate(None, None, "urgent".into())).contains("--min-severity")
        );
        assert!(
            msg(handle_insights_generate(None, None, "high".into())).contains("not implemented")
        );
        assert!(msg(handle_trends_analyze("cpu".into(), 0, 10.0)).contains("--window"));
        assert!(msg(handle_trends_analyze("cpu".into(), 24, -1.0)).contains("--threshold"));
        assert!(msg(handle_trends_analyze("cpu".into(), 24, 10.0)).contains("not implemented"));
    }

    #[test]
    fn snapshot_uses_real_readings_and_marks_missing_ones_null() {
        let machines = vec![
            machine("hot", "2", running(180.0)),
            machine("cool", "2", running(20.0)),
            machine("off", "2", serde_json::json!({"phase": "Stopped"})),
        ];
        let s = build_snapshot(&machines, "ns", None, 80.0);
        assert_eq!(s.total_vms, 3);
        assert_eq!(s.sampled_vms, 2);
        // 180% of 2 cores = 90%, 20% of 2 cores = 10%
        assert_eq!(s.cluster_cpu_percent, Some(50.0));
        let hot = s.vms.iter().find(|v| v.name == "hot").unwrap();
        assert!(hot.high_cpu);
        let off = s.vms.iter().find(|v| v.name == "off").unwrap();
        assert_eq!(off.cpu_percent, None);
        assert!(off.unavailable.is_some());
        assert!(!off.high_cpu);
    }

    #[test]
    fn snapshot_with_no_readings_has_no_average_and_filter_applies() {
        let machines = vec![machine("a", "1", serde_json::json!({"phase": "Stopped"}))];
        let s = build_snapshot(&machines, "ns", None, 80.0);
        assert_eq!(s.cluster_cpu_percent, None);
        assert!(
            build_snapshot(&machines, "ns", Some("zzz"), 80.0)
                .vms
                .is_empty()
        );
        assert_eq!(
            build_snapshot(&machines, "ns", Some("a"), 80.0).vms.len(),
            1
        );
    }

    fn store_path(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("alerts.json")
    }

    #[test]
    fn create_rule_persists_and_list_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(&dir);
        create_rule(&p, "hi-cpu", "critical", "cpu", "gte", 90.0, 5).unwrap();
        let store = AlertStore::load_from(&p).unwrap();
        let rules = filter_rules(&store, false, None).unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rule_condition(&rules[0]), "cpu >= 90");
        assert_eq!(
            filter_rules(&store, false, Some("warning")).unwrap().len(),
            0
        );
        assert_eq!(
            filter_rules(&store, true, Some("CRITICAL")).unwrap().len(),
            1
        );
        assert!(filter_rules(&store, false, Some("bad")).is_err());
    }

    #[test]
    fn create_rule_rejects_bad_values_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(&dir);
        assert!(create_rule(&p, "a", "fatal", "cpu", "gt", 1.0, 5).is_err());
        assert!(create_rule(&p, "a", "info", "cpu", "ne", 1.0, 5).is_err());
        assert!(create_rule(&p, "a", "info", "cpu", "gt", f64::NAN, 5).is_err());
        assert!(create_rule(&p, "a", "info", "cpu", "gt", 1.0, 0).is_err());
        assert!(create_rule(&p, " ", "info", "cpu", "gt", 1.0, 5).is_err());
        assert!(!p.exists());
    }

    #[test]
    fn create_rule_rejects_duplicate_names() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(&dir);
        create_rule(&p, "dup", "info", "cpu", "gt", 1.0, 5).unwrap();
        let e = create_rule(&p, "dup", "warning", "mem", "lt", 2.0, 5).unwrap_err();
        assert!(e.to_string().contains("already exists"));
        assert_eq!(AlertStore::load_from(&p).unwrap().rules.len(), 1);
    }

    #[test]
    fn corrupt_store_is_an_error_and_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(&dir);
        std::fs::write(&p, "{not json").unwrap();
        assert!(AlertStore::load_from(&p).is_err());
        assert!(create_rule(&p, "a", "info", "cpu", "gt", 1.0, 5).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{not json");
    }

    #[test]
    fn invalid_rule_entries_are_an_error_not_skipped() {
        let store = AlertStore {
            rules: vec![serde_json::json!({"name": "x"})],
        };
        assert!(filter_rules(&store, false, None).is_err());
    }

    #[test]
    fn save_failure_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        // The parent "directory" is a file, so the write must fail.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let p = blocker.join("alerts.json");
        assert!(create_rule(&p, "a", "info", "cpu", "gt", 1.0, 5).is_err());
    }

    #[test]
    fn alerts_active_fails_instead_of_printing_retrieved() {
        let msg = handle_alerts_active(None, "table".to_string())
            .unwrap_err()
            .to_string();
        assert!(msg.contains("cannot list active alerts"), "{msg}");
        assert!(msg.contains("/api/v1/alerts"), "{msg}");
    }

    #[tokio::test]
    async fn alerts_resolve_rejects_a_bad_id_without_touching_the_cluster() {
        let e = handle_alerts_resolve("../x".into(), "default".into())
            .await
            .unwrap_err();
        assert!(e.to_string().contains("not an alert id"));
    }

    fn rec(
        priority: &str,
        category: &str,
    ) -> crate::api::handlers::recommendations::Recommendation {
        crate::api::handlers::recommendations::Recommendation {
            id: "REC-1".into(),
            category: category.into(),
            priority: priority.into(),
            title: "t".into(),
            description: "d".into(),
            resource: "ns/a".into(),
            estimated_savings: None,
            impact: "Medium".into(),
            effort: "Low".into(),
        }
    }

    #[test]
    fn recommendations_filter_by_priority_and_category() {
        let recs = vec![
            rec("Low", "ResourceOptimization"),
            rec("High", "ResourceOptimization"),
        ];
        let n =
            |c: Option<&str>, p: &str| filter_recommendations(recs.clone(), c, p).unwrap().len();
        assert_eq!(n(None, "low"), 2);
        assert_eq!(n(None, "MEDIUM"), 1);
        assert_eq!(n(Some("resourceoptimization"), "high"), 1);
        assert!(filter_recommendations(recs.clone(), Some("cost"), "low").is_err());
        assert!(filter_recommendations(recs, None, "urgent").is_err());
    }

    #[test]
    fn recommendations_come_from_machine_specs() {
        let bare: crate::kairon::Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1", "kind": "Machine",
            "metadata": {"name": "bare", "namespace": "ns"}, "spec": {}
        }))
        .unwrap();
        let sized = machine("sized", "1", serde_json::json!({}));
        let recs = crate::api::handlers::recommendations::recommend(&[bare, sized]);
        assert_eq!(recs.len(), 1);
        assert!(recs[0].resource.ends_with("/bare"));
    }

    #[test]
    fn health_exit_is_non_zero_unless_healthy() {
        assert!(health_exit(&HealthStatus::Healthy).is_ok());
        assert!(health_exit(&HealthStatus::Degraded).is_err());
        assert!(health_exit(&HealthStatus::Unhealthy).is_err());
        assert!(health_exit(&HealthStatus::Unknown).is_err());
    }

    #[test]
    fn component_selection_scopes_the_overall_status() {
        let mut h = SystemHealth::new();
        h.add_check(HealthCheck::new("kairon-api", HealthStatus::Healthy));
        h.add_check(HealthCheck::new("config-dir", HealthStatus::Degraded));
        select_component(&mut h, "kairon-api");
        assert_eq!(h.checks.len(), 1);
        assert_eq!(h.overall_status, HealthStatus::Healthy);
    }

    #[tokio::test]
    async fn health_check_rejects_unknown_component_and_format() {
        let e = handle_health_check(
            Some("kubevirt-api".into()),
            "table".into(),
            "default".into(),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("unknown component"));
        let e = handle_health_check(None, "xml".into(), "default".into())
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown output format"));
    }
}
