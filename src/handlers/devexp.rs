// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::tui::colors::cli as color;
use anyhow::{Result, anyhow};
use std::path::PathBuf;

/// Validate that a template name is safe (no path traversal).
/// Returns `true` if the name is valid, `false` otherwise.
pub(crate) fn is_valid_template_name(name: &str) -> bool {
    !name.is_empty() && !name.contains("..") && !name.starts_with('/') && !name.starts_with('\\')
}

/// Build the list of candidate file paths to search for a template.
/// Returns paths for: exact name, .yaml, .yml, .json, .toml extensions.
pub(crate) fn build_template_candidates(
    templates_dir: &std::path::Path,
    name: &str,
) -> Vec<PathBuf> {
    vec![
        templates_dir.join(name),
        templates_dir.join(format!("{}.yaml", name)),
        templates_dir.join(format!("{}.yml", name)),
        templates_dir.join(format!("{}.json", name)),
        templates_dir.join(format!("{}.toml", name)),
    ]
}

/// Detect the shell type from a string, returning None if unsupported.
#[cfg(test)]
pub(crate) fn detect_shell(shell: &str) -> Option<crate::devexp::completions::CompletionShell> {
    crate::devexp::completions::CompletionShell::parse(shell)
}

pub fn handle_completions(shell: String, output: Option<String>, install: bool) -> Result<()> {
    use crate::devexp::completions::{CompletionGenerator, CompletionShell};

    let shell_type = CompletionShell::parse(&shell).ok_or_else(|| {
        anyhow!(
            "Unknown shell: {}. Supported: bash, zsh, fish, powershell, elvish",
            shell
        )
    })?;

    if install {
        if output.is_some() {
            return Err(anyhow!(
                "--install only prints instructions and cannot be combined with --output"
            ));
        }
        println!(
            "{}",
            color::header(&format!("Install Instructions for {}", shell_type))
        );
        println!();
        println!("{}", shell_type.install_instructions());
        return Ok(());
    }

    let generator = CompletionGenerator::new(shell_type.clone());
    let completions = generator.generate();

    if let Some(output_file) = output {
        std::fs::write(&output_file, &completions)
            .map_err(|e| anyhow!("Failed to write '{}': {}", output_file, e))?;
        println!(
            "{}",
            color::success(&format!("Shell completions written to {}", output_file))
        );
        println!();
        println!("Install instructions:");
        println!("{}", shell_type.install_instructions());
    } else {
        print!("{}", completions);
    }
    Ok(())
}

/// Directory holding saved configuration templates.
fn templates_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("veyron")
        .join("templates")
}

pub fn handle_config_save(
    name: String,
    file: String,
    description: Option<String>,
    category: String,
    tags: Option<String>,
) -> Result<()> {
    config_save_in(
        &crate::devexp::config_templates::TemplateStore::new(templates_dir()),
        &name,
        &file,
        description,
        &category,
        tags,
    )
}

fn config_save_in(
    store: &crate::devexp::config_templates::TemplateStore,
    name: &str,
    file: &str,
    description: Option<String>,
    category: &str,
    tags: Option<String>,
) -> Result<()> {
    use crate::devexp::config_templates::ConfigCategory;

    let cat = ConfigCategory::parse_strict(category).ok_or_else(|| {
        anyhow!(
            "Unknown category '{}'. Supported: dev, test, staging, prod, db, web, cicd, ml",
            category
        )
    })?;
    let config_data = std::fs::read_to_string(file)
        .map_err(|e| anyhow!("Failed to read file '{}': {}", file, e))?;
    serde_yml::from_str::<serde_yml::Value>(&config_data)
        .map_err(|e| anyhow!("'{}' is not valid YAML/JSON: {}", file, e))?;

    let desc = description.unwrap_or_else(|| format!("Configuration saved from {}", file));
    let tag_list: Vec<String> = tags
        .map(|t| {
            t.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let (path, replaced) = store.save(name, &config_data, &desc, &cat, &tag_list)?;
    println!(
        "{}",
        color::success(&format!(
            "Configuration {} as template '{}': {}",
            if replaced { "replaced" } else { "saved" },
            name,
            path.display()
        ))
    );
    Ok(())
}

pub fn handle_config_load(name: String, output: Option<String>, format: String) -> Result<()> {
    config_load_in(
        &crate::devexp::config_templates::TemplateStore::new(templates_dir()),
        &name,
        output,
        &format,
    )
}

fn config_load_in(
    store: &crate::devexp::config_templates::TemplateStore,
    name: &str,
    output: Option<String>,
    format: &str,
) -> Result<()> {
    if !is_valid_template_name(name) {
        return Err(anyhow!(
            "Invalid template name: must not contain path traversal components"
        ));
    }
    if !matches!(format, "yaml" | "json") {
        return Err(anyhow!(
            "Unknown format '{}'. Supported: yaml, json",
            format
        ));
    }

    let path = store.find(name).ok_or_else(|| {
        anyhow!(
            "Template '{}' not found in {}; run `veyron config-save {} --file <path>` first",
            name,
            store.dir().display(),
            name
        )
    })?;
    let content = std::fs::read_to_string(&path)
        .map_err(|e| anyhow!("Failed to read template file '{}': {}", path.display(), e))?;

    let output_content = if format == "json" {
        let value = serde_yml::from_str::<serde_json::Value>(&content).map_err(|e| {
            anyhow!(
                "Template '{}' cannot be converted to JSON: {}",
                path.display(),
                e
            )
        })?;
        serde_json::to_string_pretty(&value)?
    } else {
        content
    };

    if let Some(out_file) = output {
        std::fs::write(&out_file, &output_content)
            .map_err(|e| anyhow!("Failed to write output file '{}': {}", out_file, e))?;
        println!(
            "{}",
            color::success(&format!("Configuration written to {}", out_file))
        );
    } else {
        // Content only on stdout so `config-load x > file` is clean.
        println!("{}", output_content.trim_end_matches('\n'));
    }
    if let Err(e) = store.record_usage(&path) {
        eprintln!("warning: could not update usage count: {}", e);
    }
    Ok(())
}

pub fn handle_config_list(
    category: Option<String>,
    tag: Option<String>,
    sort_by: String,
    output: String,
) -> Result<()> {
    config_list_in(
        &crate::devexp::config_templates::TemplateStore::new(templates_dir()),
        category,
        tag,
        &sort_by,
        &output,
    )
}

fn config_list_in(
    store: &crate::devexp::config_templates::TemplateStore,
    category: Option<String>,
    tag: Option<String>,
    sort_by: &str,
    output: &str,
) -> Result<()> {
    use crate::devexp::config_templates::ConfigCategory;

    if !matches!(sort_by, "name" | "usage" | "created") {
        return Err(anyhow!(
            "Unknown --sort-by '{}'. Supported: name, usage, created",
            sort_by
        ));
    }
    if !matches!(output, "table" | "yaml" | "json") {
        return Err(anyhow!(
            "Unknown output format '{}'. Supported: table, yaml, json",
            output
        ));
    }
    let cat_filter = match category {
        Some(c) => Some(
            ConfigCategory::parse_strict(&c)
                .ok_or_else(|| {
                    anyhow!(
                        "Unknown category '{}'. Supported: dev, test, staging, prod, db, web, cicd, ml",
                        c
                    )
                })?
                .to_string(),
        ),
        None => None,
    };

    let mut templates = store.list()?;
    templates.retain(|t| {
        cat_filter.as_ref().is_none_or(|c| &t.category == c)
            && tag.as_ref().is_none_or(|g| t.tags.iter().any(|x| x == g))
    });
    match sort_by {
        "usage" => templates.sort_by(|a, b| {
            b.usage_count
                .cmp(&a.usage_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
        "created" => templates.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.name.cmp(&b.name))
        }),
        _ => templates.sort_by(|a, b| a.name.cmp(&b.name)),
    }

    match output {
        "json" => println!("{}", serde_json::to_string_pretty(&templates)?),
        "yaml" => print!("{}", serde_yml::to_string(&templates)?),
        _ => {
            if templates.is_empty() {
                println!("No saved configurations found in {}", store.dir().display());
            } else {
                println!(
                    "{:<24} {:<18} {:<20} {:>5}  TAGS",
                    "NAME", "CATEGORY", "CREATED", "USED"
                );
                for t in &templates {
                    println!(
                        "{:<24} {:<18} {:<20} {:>5}  {}",
                        t.name,
                        t.category,
                        t.created_at.format("%Y-%m-%d %H:%M:%S"),
                        t.usage_count,
                        t.tags.join(",")
                    );
                }
            }
        }
    }
    Ok(())
}

pub fn handle_config_delete(name: String, yes: bool) -> Result<()> {
    config_delete_in(
        &crate::devexp::config_templates::TemplateStore::new(templates_dir()),
        &name,
        yes,
    )
}

fn config_delete_in(
    store: &crate::devexp::config_templates::TemplateStore,
    name: &str,
    yes: bool,
) -> Result<()> {
    if !is_valid_template_name(name) {
        return Err(anyhow!(
            "Invalid template name: must not contain path traversal components"
        ));
    }
    if store.find(name).is_none() {
        return Err(anyhow!(
            "Template '{}' not found in {}",
            name,
            store.dir().display()
        ));
    }

    if !yes {
        let confirmed =
            super::confirm("This will permanently delete the saved configuration. Continue?")?;
        if !confirmed {
            println!("{}", color::muted("Cancelled"));
            return Ok(());
        }
    }

    let removed = store.delete(name)?;
    if removed.is_empty() {
        return Err(anyhow!("Template '{}' was not deleted", name));
    }
    println!(
        "{}",
        color::success(&format!("Configuration '{}' deleted", name))
    );
    Ok(())
}

/// Returns true when the two files differ.
pub fn handle_diff(
    source: String,
    target: String,
    show_unchanged: bool,
    output: String,
) -> Result<bool> {
    use crate::devexp::diff::ConfigDiffer;

    if !matches!(output.as_str(), "text" | "yaml" | "json") {
        return Err(anyhow!(
            "Unknown output format '{}'. Supported: text, yaml, json",
            output
        ));
    }
    // Banner on stderr so `-o json | jq` stays clean.
    eprintln!("{}", color::header("Configuration Diff"));

    let source_content = std::fs::read_to_string(&source)
        .map_err(|e| anyhow!("Failed to read source file '{}': {}", source, e))?;
    let target_content = std::fs::read_to_string(&target)
        .map_err(|e| anyhow!("Failed to read target file '{}': {}", target, e))?;

    let diff = ConfigDiffer::diff_yaml(&source, &source_content, &target, &target_content)?;

    match output.as_str() {
        "json" => {
            let json = serde_json::to_string_pretty(&diff)?;
            println!("{}", json);
        }
        "yaml" => {
            let yaml = serde_yml::to_string(&diff)?;
            println!("{}", yaml);
        }
        _ => {
            let formatted = ConfigDiffer::format_diff(&diff, show_unchanged);

            for line in formatted.lines() {
                if line.starts_with('+') {
                    println!("{}", color::success(line));
                } else if line.starts_with('-') {
                    println!("{}", color::error(line));
                } else if line.starts_with('~') {
                    println!("{}", color::warning(line));
                } else if line.starts_with("---") || line.starts_with("+++") {
                    println!("{}", color::header(line));
                } else if line.starts_with("Summary:") {
                    println!();
                    println!("{}", color::info(line));
                } else {
                    println!("{}", color::muted(line));
                }
            }
        }
    }
    Ok(diff.summary.has_changes())
}

#[allow(clippy::too_many_arguments)]
pub fn handle_init(
    name: String,
    project_type: String,
    directory: Option<String>,
    namespace: Option<String>,
    no_examples: bool,
    ci: bool,
    no_git: bool,
    force: bool,
) -> Result<()> {
    use crate::devexp::init::{ProjectInit, ProjectType, validate_project_name};

    validate_project_name(&name)?;
    let pt = ProjectType::parse(&project_type).ok_or_else(|| {
        anyhow!(
            "Unknown project type '{}'. Supported: basic, development (dev), production (prod), microservices (micro), data-pipeline",
            project_type
        )
    })?;
    if ci {
        return Err(anyhow!(
            "--ci is not implemented: no CI workflow template exists yet"
        ));
    }

    let mut init = ProjectInit::new(&name, pt.clone())
        .with_examples(!no_examples)
        .with_git(!no_git);

    if let Some(dir) = directory {
        init = init.with_directory(dir);
    }
    if let Some(ns) = namespace {
        init = init.with_namespace(ns);
    }

    let written = init.write_files(force)?;
    println!(
        "{}",
        color::success(&format!(
            "Project '{}' ({}) initialized in {} ({} files)",
            name,
            pt,
            init.directory,
            written.len()
        ))
    );
    for p in &written {
        println!("  {}", p.display());
    }
    if init.git_init {
        println!("  git repository initialized");
    }
    Ok(())
}

/// Group headings for `veyron commands`. Only the headings and ordering are curated here: which
/// commands exist comes from the clap definition, so a name that is not a real command is never
/// shown and a real command that is missing from this table lands under "Other".
const COMMAND_GROUPS: &[(&str, &[&str])] = &[
    (
        "VM Management",
        &[
            "create",
            "list",
            "get",
            "delete",
            "start",
            "stop",
            "restart",
            "pause",
            "unpause",
            "resize",
            "ssh",
            "logs",
            "status",
            "clone",
            "resources",
            "export",
            "wizard",
            "batch",
        ],
    ),
    (
        "Templates & Config",
        &["generate", "templates", "template", "validate"],
    ),
    (
        "Profiles & Blueprints",
        &[
            "profiles",
            "profile",
            "profile-create",
            "profile-edit",
            "profile-delete",
            "blueprints",
            "blueprint",
            "deploy",
            "blueprint-create",
            "blueprint-edit",
            "blueprint-delete",
            "blueprint-validate",
            "health",
            "recommend",
        ],
    ),
    (
        "Snapshots",
        &[
            "snapshot-create",
            "snapshot-list",
            "snapshot-get",
            "snapshot-delete",
            "snapshot-restore",
        ],
    ),
    (
        "Monitoring",
        &[
            "monitor-live",
            "monitor-stats",
            "monitor-compare",
            "monitor-top",
        ],
    ),
    (
        "Disk Management",
        &["disk-expand", "disk-health", "disk-script", "disk-usage"],
    ),
    (
        "Network",
        &[
            "network-list",
            "network-get",
            "network-bandwidth",
            "network-traffic",
            "network-policies",
            "network-policy",
        ],
    ),
    (
        "Migration",
        &[
            "migrate",
            "migration-status",
            "migration-list",
            "machineset-list",
            "machineset-get",
            "machineset-scale",
            "evacuate-node",
            "evacuation-status",
        ],
    ),
    (
        "Backup & Recovery",
        &[
            "backup-create",
            "backup-list",
            "backup-get",
            "backup-delete",
            "backup-restore",
            "backup-verify",
            "backup-schedules",
            "backup-schedule-create",
            "recovery-plan",
            "recovery-execute",
        ],
    ),
    (
        "Security & Compliance",
        &[
            "security-scan",
            "security-assess",
            "security-harden",
            "security-profiles",
            "compliance-check",
            "compliance-report",
            "audit-list",
            "audit-get",
            "audit-stats",
        ],
    ),
    (
        "Cost Management",
        &[
            "cost-analyze",
            "cost-summary",
            "cost-report",
            "budget-list",
            "budget-create",
            "budget-status",
            "cost-optimize",
            "cost-waste",
            "cost-forecast",
        ],
    ),
    (
        "Automation",
        &[
            "automation-list",
            "automation-create",
            "automation-get",
            "automation-run",
            "workflow-list",
            "workflow-create",
            "workflow-get",
            "workflow-run",
            "workflow-executions",
            "schedule-list",
            "schedule-create",
        ],
    ),
    (
        "Observability",
        &[
            "logs-query",
            "logs-stats",
            "logs-patterns",
            "metrics-collect",
            "metrics-query",
            "metrics-snapshot",
            "alerts-list",
            "alerts-create",
            "alerts-active",
            "alerts-resolve",
            "insights-generate",
            "recommendations",
            "trends-analyze",
            "health-check",
        ],
    ),
    (
        "Multi-Tenancy & RBAC",
        &[
            "tenants-list",
            "tenants-create",
            "tenants-show",
            "tenants-delete",
            "users-list",
            "users-create",
            "users-assign-role",
            "roles-list",
            "roles-show",
            "roles-create",
            "quotas-list",
            "quotas-create",
            "quotas-show",
            "groups-list",
            "groups-create",
            "groups-add-user",
        ],
    ),
    (
        "Developer Tools",
        &[
            "completions",
            "config-save",
            "config-load",
            "config-list",
            "config-delete",
            "diff",
            "init",
            "info",
        ],
    ),
    (
        "API & Interface",
        &[
            "api-serve",
            "api-status",
            "api-routes",
            "api-spec",
            "api-key-list",
            "api-key-create",
            "api-key-delete",
            "webhook-list",
            "webhook-create",
            "webhook-delete",
            "tui",
        ],
    ),
    (
        "Configuration",
        &["config-show", "config-init", "commands", "doctor"],
    ),
    (
        "Infrastructure",
        &[
            "events",
            "nodes",
            "pods",
            "import",
            "clusters-list",
            "clusters-discover",
        ],
    ),
    ("GitOps", &["gitops-export", "gitops-diff", "gitops-status"]),
];

/// Real top-level commands (name and one-line description), grouped. Hidden commands are skipped.
pub fn command_groups(root: &clap::Command) -> Vec<(String, Vec<(String, String)>)> {
    let real: Vec<(String, String)> = root
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(|c| {
            let about = c
                .get_about()
                .map(|a| a.to_string().lines().next().unwrap_or("").to_string())
                .unwrap_or_default();
            (c.get_name().to_string(), about)
        })
        .collect();
    let mut placed = std::collections::HashSet::new();
    let mut groups = Vec::new();
    for (heading, names) in COMMAND_GROUPS {
        let rows: Vec<(String, String)> = names
            .iter()
            .filter_map(|n| real.iter().find(|(r, _)| r.as_str() == *n).cloned())
            .filter(|(n, _)| placed.insert(n.clone()))
            .collect();
        if !rows.is_empty() {
            groups.push((heading.to_string(), rows));
        }
    }
    let rest: Vec<(String, String)> = real
        .into_iter()
        .filter(|(n, _)| !placed.contains(n))
        .collect();
    if !rest.is_empty() {
        groups.push(("Other".to_string(), rest));
    }
    groups
}

pub fn handle_commands(root: &clap::Command) {
    let groups = command_groups(root);
    let total: usize = groups.iter().map(|(_, c)| c.len()).sum();
    println!("{}", color::header("Veyron Commands"));
    println!();
    let width = groups
        .iter()
        .flat_map(|(_, c)| c.iter().map(|(n, _)| n.len()))
        .max()
        .unwrap_or(0);
    for (heading, cmds) in &groups {
        println!("  {}", color::header(heading));
        for (name, about) in cmds {
            println!(
                "    {}  {}",
                color::value(&format!("{name:<width$}")),
                color::muted(about)
            );
        }
        println!();
    }
    println!("{total} commands. Use 'veyron <command> --help' for details on a specific command");
}

pub fn handle_info(
    detailed: bool,
    diagnostics: bool,
    output: String,
    cli_namespace: &str,
) -> Result<()> {
    use crate::devexp::info::{DiagnosticStatus, EnvironmentInfo, run_diagnostics};

    if !matches!(output.as_str(), "text" | "yaml" | "json") {
        anyhow::bail!("unknown output format '{output}' (text, yaml, json)");
    }
    let info = EnvironmentInfo::collect(cli_namespace);

    match output.as_str() {
        "json" | "yaml" => {
            // Machine output always carries the full feature list (what --detailed adds to the
            // text view) and, with --diagnostics, the diagnostic results.
            let checks = diagnostics.then(run_diagnostics);
            let value = info_value(&info, checks.as_deref())?;
            if output == "json" {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print!("{}", serde_yml::to_string(&value)?);
            }
            if let Some(checks) = checks {
                diagnostics_outcome(&checks)?;
            }
        }
        _ => {
            println!("{}", color::header("Veyron Environment Info"));
            println!();
            println!("  Version:     {}", color::value(&info.veyron_version));
            println!("  Rust:        {}", info.rust_version);
            println!("  OS:          {}/{}", info.os, info.arch);
            println!("  Collected:   {}", info.collected_at);
            println!();

            println!("{}", color::label("Kubernetes:"));
            println!("  Kubeconfig:  {}", info.kubernetes.kubeconfig);
            println!("  Context:     {}", info.kubernetes.context);
            println!(
                "  Namespace:   {}",
                color::namespace(&info.kubernetes.namespace)
            );
            println!(
                "  Connected:   {}",
                if info.kubernetes.connected {
                    color::success("Yes")
                } else {
                    color::warning("No")
                }
            );
            println!();

            println!("{}", color::label("Paths:"));
            println!("  Config:      {}", info.config.config_dir);
            println!("  Templates:   {}", info.config.templates_dir);
            println!("  Cache:       {}", info.config.cache_dir);
            println!();

            if detailed {
                println!("{}", color::label("Features:"));
                for feature in &info.features {
                    println!("  {} {}", color::ok_mark(), feature);
                }
                println!();
            } else {
                println!("  Features:    {} enabled", info.feature_count());
                println!("  {}", color::muted("Use --detailed to see all features"));
                println!();
            }

            if diagnostics {
                println!("{}", color::header("Diagnostics"));
                println!();

                let checks = run_diagnostics();
                for check in &checks {
                    let status = match check.status {
                        DiagnosticStatus::Pass => color::success(&format!("[{}]", check.status)),
                        DiagnosticStatus::Warning => color::warning(&format!("[{}]", check.status)),
                        DiagnosticStatus::Fail => color::error(&format!("[{}]", check.status)),
                        DiagnosticStatus::Skip => color::muted(&format!("[{}]", check.status)),
                    };
                    println!("  {} {}: {}", status, check.name, check.message);

                    if let Some(ref details) = check.details {
                        println!("       {}", color::muted(details));
                    }
                }

                let passed = checks.iter().filter(|c| c.is_pass()).count();
                let failed = checks.iter().filter(|c| c.is_fail()).count();
                println!();
                println!(
                    "  {} passed, {} failed, {} total",
                    color::success(&passed.to_string()),
                    if failed > 0 {
                        color::error(&failed.to_string())
                    } else {
                        color::success("0")
                    },
                    checks.len()
                );
                diagnostics_outcome(&checks)?;
            }
        }
    }
    Ok(())
}

/// `info` as one JSON value: the environment, plus `diagnostics` when they were run.
fn info_value(
    info: &crate::devexp::info::EnvironmentInfo,
    checks: Option<&[crate::devexp::info::DiagnosticCheck]>,
) -> Result<serde_json::Value> {
    let mut value = serde_json::to_value(info)?;
    if let (Some(checks), Some(obj)) = (checks, value.as_object_mut()) {
        obj.insert("diagnostics".to_string(), serde_json::to_value(checks)?);
    }
    Ok(value)
}

/// `info --diagnostics` fails (non-zero) when any diagnostic failed.
fn diagnostics_outcome(checks: &[crate::devexp::info::DiagnosticCheck]) -> Result<()> {
    let failed = checks.iter().filter(|c| c.is_fail()).count();
    if failed > 0 {
        anyhow::bail!("{failed} diagnostic check(s) failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ===== commands =====

    fn real_cli() -> clap::Command {
        use clap::CommandFactory;
        crate::cli::Cli::command()
    }

    #[test]
    fn commands_lists_every_real_command_once_and_nothing_else() {
        let root = real_cli();
        let real: std::collections::BTreeSet<String> = root
            .get_subcommands()
            .filter(|c| !c.is_hide_set())
            .map(|c| c.get_name().to_string())
            .collect();
        let listed: Vec<String> = command_groups(&root)
            .into_iter()
            .flat_map(|(_, c)| c.into_iter().map(|(n, _)| n))
            .collect();
        assert_eq!(
            listed.len(),
            real.len(),
            "a command is listed twice or missing"
        );
        let listed_set: std::collections::BTreeSet<String> = listed.into_iter().collect();
        assert_eq!(listed_set, real);
        assert!(!listed_set.contains("import"), "`import` is not a command");
        for needed in ["doctor", "webhook-create", "auth-user", "event-list"] {
            assert!(listed_set.contains(needed), "{needed} missing");
        }
    }

    // ===== info =====

    fn check(
        status: crate::devexp::info::DiagnosticStatus,
    ) -> crate::devexp::info::DiagnosticCheck {
        crate::devexp::info::DiagnosticCheck {
            name: "c".into(),
            status,
            message: "m".into(),
            details: None,
        }
    }

    #[test]
    fn info_json_includes_diagnostics_only_when_asked() {
        let info = crate::devexp::info::EnvironmentInfo::collect("default");
        let without = info_value(&info, None).unwrap();
        assert!(without.get("diagnostics").is_none());
        assert!(without.get("features").is_some());
        let checks = [check(crate::devexp::info::DiagnosticStatus::Pass)];
        let with = info_value(&info, Some(&checks)).unwrap();
        assert_eq!(with["diagnostics"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_diagnostic_makes_info_fail() {
        use crate::devexp::info::DiagnosticStatus::*;
        assert!(diagnostics_outcome(&[check(Pass), check(Warning)]).is_ok());
        assert!(diagnostics_outcome(&[check(Pass), check(Fail)]).is_err());
    }

    #[test]
    fn info_rejects_unknown_output_formats() {
        let e = handle_info(false, false, "xml".into(), "default").unwrap_err();
        assert!(e.to_string().contains("unknown output format"));
    }

    // ===== is_valid_template_name tests =====

    #[test]
    fn test_valid_template_name_simple() {
        assert!(is_valid_template_name("my-template"));
    }

    #[test]
    fn test_valid_template_name_with_dots() {
        assert!(is_valid_template_name("config.yaml"));
    }

    #[test]
    fn test_invalid_template_name_dot_dot() {
        assert!(!is_valid_template_name("../etc/passwd"));
    }

    #[test]
    fn test_invalid_template_name_contains_dot_dot() {
        assert!(!is_valid_template_name("foo/../bar"));
    }

    #[test]
    fn test_invalid_template_name_starts_with_slash() {
        assert!(!is_valid_template_name("/etc/passwd"));
    }

    #[test]
    fn test_invalid_template_name_starts_with_backslash() {
        assert!(!is_valid_template_name("\\windows\\system32"));
    }

    #[test]
    fn test_valid_template_name_empty() {
        assert!(!is_valid_template_name(""));
    }

    // ===== build_template_candidates tests =====

    #[test]
    fn test_build_template_candidates_count() {
        let dir = std::path::Path::new("/tmp/templates");
        let candidates = build_template_candidates(dir, "myconfig");
        assert_eq!(candidates.len(), 5);
    }

    #[test]
    fn test_build_template_candidates_exact_match_first() {
        let dir = std::path::Path::new("/tmp/templates");
        let candidates = build_template_candidates(dir, "myconfig");
        assert_eq!(candidates[0], dir.join("myconfig"));
    }

    #[test]
    fn test_build_template_candidates_extensions() {
        let dir = std::path::Path::new("/home/user/.config/veyron/templates");
        let candidates = build_template_candidates(dir, "web-server");
        assert_eq!(candidates[1], dir.join("web-server.yaml"));
        assert_eq!(candidates[2], dir.join("web-server.yml"));
        assert_eq!(candidates[3], dir.join("web-server.json"));
        assert_eq!(candidates[4], dir.join("web-server.toml"));
    }

    #[test]
    fn test_build_template_candidates_name_with_extension() {
        let dir = std::path::Path::new("/tmp");
        let candidates = build_template_candidates(dir, "config.yaml");
        assert_eq!(candidates[0], dir.join("config.yaml"));
        assert_eq!(candidates[1], dir.join("config.yaml.yaml"));
    }

    // ===== detect_shell tests =====

    #[test]
    fn test_detect_shell_bash() {
        assert!(detect_shell("bash").is_some());
    }

    #[test]
    fn test_detect_shell_zsh() {
        assert!(detect_shell("zsh").is_some());
    }

    #[test]
    fn test_detect_shell_fish() {
        assert!(detect_shell("fish").is_some());
    }

    #[test]
    fn test_detect_shell_powershell() {
        assert!(detect_shell("powershell").is_some());
    }

    #[test]
    fn test_detect_shell_unknown() {
        assert!(detect_shell("csh").is_none());
    }

    #[test]
    fn test_detect_shell_empty() {
        assert!(detect_shell("").is_none());
    }

    // ===== config template command tests =====

    use crate::devexp::config_templates::TemplateStore;

    fn tmp_store(tmp: &tempfile::TempDir) -> TemplateStore {
        TemplateStore::new(tmp.path().join("templates"))
    }

    fn write_src(tmp: &tempfile::TempDir, body: &str) -> String {
        let p = tmp.path().join("src.yaml");
        std::fs::write(&p, body).unwrap();
        p.display().to_string()
    }

    #[test]
    fn test_config_save_load_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        let src = write_src(&tmp, "cpu:\n  cores: 2\n");
        config_save_in(&store, "web", &src, None, "web", Some("a, b".into())).unwrap();
        let out = tmp.path().join("out.yaml").display().to_string();
        config_load_in(&store, "web", Some(out.clone()), "yaml").unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "cpu:\n  cores: 2\n");
        let outj = tmp.path().join("out.json").display().to_string();
        config_load_in(&store, "web", Some(outj.clone()), "json").unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&outj).unwrap()).unwrap();
        assert_eq!(v["cpu"]["cores"], 2);
        assert_eq!(store.list().unwrap()[0].usage_count, 2);
    }

    #[test]
    fn test_config_save_rejects_bad_category_and_yaml() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        let good = write_src(&tmp, "a: 1\n");
        let e = config_save_in(&store, "x", &good, None, "bogus", None).unwrap_err();
        assert!(e.to_string().contains("category"));
        let bad = write_src(&tmp, "a: [1\n");
        assert!(config_save_in(&store, "x", &bad, None, "dev", None).is_err());
        assert!(config_save_in(&store, "x", "/nonexistent/f.yaml", None, "dev", None).is_err());
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn test_config_load_missing_is_error() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        let e = config_load_in(&store, "nope", None, "yaml")
            .unwrap_err()
            .to_string();
        assert!(e.contains("not found") && e.contains("config-save"));
    }

    #[test]
    fn test_config_load_rejects_format_and_bad_json() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        config_save_in(&store, "t", &write_src(&tmp, "a: 1\n"), None, "dev", None).unwrap();
        assert!(config_load_in(&store, "t", None, "toml").is_err());
        // Hand-placed non-YAML file: --format json must fail, not echo raw content.
        std::fs::write(store.dir().join("raw.yaml"), "a: [1\n").unwrap();
        assert!(config_load_in(&store, "raw", None, "json").is_err());
    }

    #[test]
    fn test_config_list_filters_and_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        let src = write_src(&tmp, "a: 1\n");
        config_save_in(&store, "one", &src, None, "prod", Some("x".into())).unwrap();
        config_save_in(&store, "two", &src, None, "db", None).unwrap();
        assert!(config_list_in(&store, Some("prod".into()), None, "name", "json").is_ok());
        assert!(config_list_in(&store, Some("zzz".into()), None, "name", "json").is_err());
        assert!(config_list_in(&store, None, None, "bogus", "json").is_err());
        assert!(config_list_in(&store, None, None, "name", "xml").is_err());
        assert!(config_list_in(&store, None, Some("x".into()), "usage", "table").is_ok());
        assert!(config_list_in(&store, None, None, "created", "yaml").is_ok());
    }

    #[test]
    fn test_config_delete_actually_removes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        config_save_in(&store, "d", &write_src(&tmp, "a: 1\n"), None, "dev", None).unwrap();
        config_delete_in(&store, "d", true).unwrap();
        assert!(store.find("d").is_none());
        assert!(store.list().unwrap().is_empty());
        assert!(config_load_in(&store, "d", None, "yaml").is_err());
    }

    #[test]
    fn test_config_delete_missing_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp_store(&tmp);
        assert!(config_delete_in(&store, "ghost", true).is_err());
        assert!(config_delete_in(&store, "../x", true).is_err());
    }

    #[test]
    fn test_diff_reports_changes_and_rejects_bad_output() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write_src(&tmp, "a:\n  x: 1\nb:\n  x: 2\n");
        let p = tmp.path().join("b.yaml");
        std::fs::write(&p, "a:\n  x: 1\nb:\n  x: 3\n").unwrap();
        let b = p.display().to_string();
        assert!(handle_diff(a.clone(), b.clone(), false, "json".into()).unwrap());
        assert!(!handle_diff(a.clone(), a.clone(), false, "json".into()).unwrap());
        assert!(handle_diff(a, b, false, "xml".into()).is_err());
    }

    #[test]
    fn test_init_rejects_unknown_type_ci_and_bad_name() {
        let tmp = tempfile::tempdir().unwrap();
        let d = Some(tmp.path().join("p").display().to_string());
        let f = |n: &str, t: &str, ci: bool| {
            handle_init(n.into(), t.into(), d.clone(), None, false, ci, true, false)
        };
        assert!(f("p", "bogus", false).is_err());
        assert!(f("p", "basic", true).is_err());
        assert!(f("Bad Name", "basic", false).is_err());
        assert!(!tmp.path().join("p").exists());
        f("p", "dev", false).unwrap();
        assert!(tmp.path().join("p/veyron.yaml").is_file());
        assert!(f("p", "dev", false).is_err());
    }
}
