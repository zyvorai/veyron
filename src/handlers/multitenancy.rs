// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::cli::{ListFormat, RecordFormat};
use crate::tui::colors::cli as color;
use anyhow::Result;

pub(crate) fn text<'a>(v: &'a serde_json::Value, field: &str) -> &'a str {
    v.get(field).and_then(|x| x.as_str()).unwrap_or("-")
}

pub(crate) fn count(v: &serde_json::Value, field: &str) -> usize {
    v.get(field)
        .and_then(|x| x.as_array())
        .map_or(0, |a| a.len())
}

/// Plain left-aligned table, columns sized to their content.
pub(crate) fn format_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{:<w$}", c, w = widths[i]))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut out = line(headers.to_vec());
    for row in rows {
        out.push('\n');
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    out
}

/// Renders a list as json, yaml or a table. An empty list says so (`[]` for json/yaml) instead of
/// printing a count or a success line. Headers go only in the table form so json/yaml stay parseable.
pub(crate) fn render_list(
    title: &str,
    none_text: &str,
    items: &[serde_json::Value],
    output: ListFormat,
    headers: &[&str],
    row: impl Fn(&serde_json::Value) -> Vec<String>,
    footer: &str,
) -> Result<String> {
    match output {
        ListFormat::Json => return Ok(serde_json::to_string_pretty(items)?),
        ListFormat::Yaml => return Ok(serde_yml::to_string(items)?),
        ListFormat::Table => {}
    }
    let mut out = format!("{}\n\n", color::header(title));
    if items.is_empty() {
        out.push_str(none_text);
    } else {
        let rows: Vec<Vec<String>> = items.iter().map(row).collect();
        out.push_str(&format_table(headers, &rows));
    }
    out.push_str(&format!("\n\n{}", color::muted(footer)));
    Ok(out)
}

/// Parse a quota preset: small, medium, large or unlimited; anything else is an error.
pub(crate) fn parse_quota_preset(
    preset: &str,
) -> Result<crate::multitenancy::quotas::ResourceLimits> {
    use crate::multitenancy::quotas::ResourceLimits;

    match preset {
        "small" => Ok(ResourceLimits::small()),
        "medium" => Ok(ResourceLimits::medium()),
        "large" => Ok(ResourceLimits::large()),
        "unlimited" => Ok(ResourceLimits::unlimited()),
        other => anyhow::bail!("unknown preset '{}' (use small, medium or large)", other),
    }
}

/// The ResourceQuota `hard` map for a preset: only limits Kubernetes enforces. `max_vms` becomes the
/// Machine object count; snapshot and backup limits have no ResourceQuota equivalent and are not applied.
pub(crate) fn quota_hard(
    limits: &crate::multitenancy::quotas::ResourceLimits,
) -> std::collections::BTreeMap<String, String> {
    [
        ("requests.cpu", limits.max_cpu_cores.to_string()),
        ("requests.memory", format!("{}Gi", limits.max_memory_gi)),
        ("requests.storage", format!("{}Gi", limits.max_storage_gi)),
        (
            "count/machines.kairon.zyvor.dev",
            limits.max_vms.to_string(),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

pub(crate) fn print_record(value: &serde_json::Value, output: RecordFormat) -> Result<()> {
    match output {
        RecordFormat::Json => println!("{}", serde_json::to_string_pretty(value)?),
        RecordFormat::Yaml => println!("{}", serde_yml::to_string(value)?),
    }
    Ok(())
}

/// One ResourceQuota as listed: where it lives, its limits and what is in use.
pub(crate) fn quota_row(q: &serde_json::Value) -> Vec<String> {
    let pairs = |field: &str| -> String {
        let m = q.get(field).and_then(|x| x.as_object());
        match m {
            Some(m) if !m.is_empty() => m
                .iter()
                .map(|(k, v)| format!("{}={}", k, v.as_str().unwrap_or("?")))
                .collect::<Vec<_>>()
                .join(","),
            _ => "-".to_string(),
        }
    };
    vec![
        text(q, "namespace").to_string(),
        text(q, "name").to_string(),
        pairs("hard"),
        pairs("used"),
    ]
}

pub async fn handle_quotas_list(
    namespace: Option<String>,
    exceeded: bool,
    output: ListFormat,
) -> Result<()> {
    use k8s_openapi::api::core::v1::ResourceQuota;

    if exceeded {
        anyhow::bail!(
            "--exceeded is not supported: Veyron does not compare used against hard limits here. \
             List with `--output yaml` and compare `used` with `hard`."
        );
    }
    let client = crate::kube::get_client().await?;
    let api: kube::api::Api<ResourceQuota> = match &namespace {
        Some(ns) => kube::api::Api::namespaced(client, ns),
        None => kube::api::Api::all(client),
    };
    let mut quotas = api
        .list(&kube::api::ListParams::default())
        .await
        .map_err(|e| anyhow::anyhow!("Failed to list ResourceQuotas: {}", e))?
        .items;
    quotas.sort_by(|a, b| {
        (&a.metadata.namespace, &a.metadata.name).cmp(&(&b.metadata.namespace, &b.metadata.name))
    });
    let items: Vec<serde_json::Value> = quotas.iter().map(|q| quota_view(q, true)).collect();
    let none = match &namespace {
        Some(ns) => format!("No ResourceQuotas in namespace '{}'.", ns),
        None => "No ResourceQuotas in the cluster.".to_string(),
    };
    println!(
        "{}",
        render_list(
            "Resource Quotas",
            &none,
            &items,
            output,
            &["NAMESPACE", "NAME", "HARD", "USED"],
            quota_row,
            "Kubernetes ResourceQuotas read from the cluster.",
        )?
    );
    Ok(())
}

pub async fn handle_quotas_create(name: String, namespace: String, preset: String) -> Result<()> {
    let limits = parse_quota_preset(&preset)?;
    if preset == "unlimited" {
        anyhow::bail!(
            "preset 'unlimited' means no quota: nothing was created (use small, medium or large)"
        );
    }
    let hard = quota_hard(&limits);

    use k8s_openapi::api::core::v1::ResourceQuota;
    use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
    let k8s_quota = ResourceQuota {
        metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
            name: Some(name.clone()),
            namespace: Some(namespace.clone()),
            ..Default::default()
        },
        spec: Some(k8s_openapi::api::core::v1::ResourceQuotaSpec {
            hard: Some(
                hard.iter()
                    .map(|(k, v)| (k.clone(), Quantity(v.clone())))
                    .collect(),
            ),
            ..Default::default()
        }),
        status: None,
    };

    let client = crate::kube::get_client().await?;
    let quotas_api: kube::api::Api<ResourceQuota> = kube::api::Api::namespaced(client, &namespace);
    quotas_api
        .create(&kube::api::PostParams::default(), &k8s_quota)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to create ResourceQuota: {}", e))?;

    println!("  Name:      {}", color::value(&name));
    println!("  Namespace: {}", namespace);
    println!("  Preset:    {}", preset);
    for (k, v) in &hard {
        println!("  {:<32} {}", k, v);
    }
    println!(
        "{}",
        color::success("ResourceQuota created in Kubernetes with the limits above")
    );
    Ok(())
}

/// Reduces a ResourceQuota to what an operator reads: its hard limits and, optionally, current use.
pub(crate) fn quota_view(
    q: &k8s_openapi::api::core::v1::ResourceQuota,
    utilization: bool,
) -> serde_json::Value {
    let mut v = serde_json::json!({
        "name": q.metadata.name,
        "namespace": q.metadata.namespace,
        "hard": q.spec.as_ref().and_then(|s| s.hard.clone()),
    });
    if utilization {
        v["used"] = serde_json::to_value(q.status.as_ref().and_then(|s| s.used.clone()))
            .unwrap_or(serde_json::Value::Null);
    }
    v
}

pub async fn handle_quotas_show(
    quota: String,
    utilization: bool,
    output: RecordFormat,
    namespace: &str,
) -> Result<()> {
    use k8s_openapi::api::core::v1::ResourceQuota;

    let client = crate::kube::get_client().await?;
    let found = if namespace == "all" {
        let api: kube::api::Api<ResourceQuota> = kube::api::Api::all(client);
        api.list(&kube::api::ListParams::default())
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list ResourceQuotas: {}", e))?
            .items
            .into_iter()
            .find(|q| q.metadata.name.as_deref() == Some(quota.as_str()))
    } else {
        let api: kube::api::Api<ResourceQuota> = kube::api::Api::namespaced(client, namespace);
        api.get_opt(&quota)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read ResourceQuota: {}", e))?
    };
    let q = found.ok_or_else(|| {
        anyhow::anyhow!("quota '{}' not found in namespace '{}'", quota, namespace)
    })?;
    print_record(&quota_view(&q, utilization), output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn render_list_empty_says_none_and_never_counts() {
        let out = render_list(
            "Tenants",
            "No tenants here.",
            &[],
            ListFormat::Table,
            &["NAME"],
            |_| vec![],
            "note",
        )
        .unwrap();
        assert!(out.contains("No tenants here."), "{out}");
        assert!(!out.contains("Total"), "{out}");
        assert_eq!(
            render_list("T", "n", &[], ListFormat::Json, &["A"], |_| vec![], "f").unwrap(),
            "[]"
        );
    }

    #[test]
    fn render_list_prints_every_item_and_keeps_json_clean() {
        let items = vec![
            serde_json::json!({"name": "acme"}),
            serde_json::json!({"name": "globex"}),
        ];
        let t = render_list(
            "T",
            "n",
            &items,
            ListFormat::Table,
            &["NAME"],
            |v| vec![text(v, "name").to_string()],
            "f",
        )
        .unwrap();
        assert!(t.contains("acme") && t.contains("globex"), "{t}");
        let j = render_list(
            "T",
            "n",
            &items,
            ListFormat::Json,
            &["NAME"],
            |_| vec![],
            "f",
        )
        .unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&j).is_ok(), "{j}");
    }

    #[test]
    fn format_table_aligns_columns() {
        let t = format_table(&["A", "BB"], &[vec!["xxx".into(), "y".into()]]);
        assert_eq!(t, "A    BB\nxxx  y");
    }

    #[test]
    fn quota_row_shows_hard_and_used() {
        let q = serde_json::json!({"name": "q", "namespace": "ns", "hard": {"pods": "10"}, "used": null});
        assert_eq!(quota_row(&q), vec!["ns", "q", "pods=10", "-"]);
    }

    #[tokio::test]
    async fn quotas_list_exceeded_is_refused_not_ignored() {
        let e = handle_quotas_list(None, true, ListFormat::Table)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("--exceeded is not supported"), "{e}");
    }

    #[test]
    fn quota_view_includes_used_only_when_asked() {
        let q = k8s_openapi::api::core::v1::ResourceQuota::default();
        assert!(quota_view(&q, false).get("used").is_none());
        assert!(quota_view(&q, true).get("used").is_some());
    }

    use super::*;

    // ===== parse_quota_preset / quota_hard tests =====

    #[test]
    fn preset_parses_known_names_and_rejects_unknown() {
        assert_eq!(parse_quota_preset("small").unwrap().max_vms, 5);
        assert_eq!(parse_quota_preset("large").unwrap().max_vms, 50);
        assert_eq!(parse_quota_preset("unlimited").unwrap().max_vms, u32::MAX);
        let e = parse_quota_preset("extra-large").unwrap_err().to_string();
        assert!(e.contains("unknown preset 'extra-large'"), "{e}");
    }

    #[test]
    fn quota_hard_is_derived_from_the_preset_that_is_printed() {
        use crate::multitenancy::quotas::ResourceLimits;
        let small = quota_hard(&ResourceLimits::small());
        assert_eq!(small["requests.cpu"], "20");
        assert_eq!(small["requests.memory"], "64Gi");
        assert_eq!(small["requests.storage"], "500Gi");
        assert_eq!(small["count/machines.kairon.zyvor.dev"], "5");
        assert!(!small.contains_key("pods"));
        let large = quota_hard(&ResourceLimits::large());
        assert_eq!(large["requests.cpu"], "200");
        assert_ne!(small, large);
    }

    #[tokio::test]
    async fn quotas_create_refuses_unknown_and_unlimited_before_touching_the_cluster() {
        let e = handle_quotas_create("q".into(), "ns".into(), "huge".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown preset 'huge'"), "{e}");
        let e = handle_quotas_create("q".into(), "ns".into(), "unlimited".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("'unlimited' means no quota"), "{e}");
    }

    // ===== store load / validation tests =====

    #[test]
    fn output_formats_are_a_closed_set() {
        use clap::ValueEnum;
        let names: Vec<_> = ListFormat::value_variants()
            .iter()
            .filter_map(|v| v.to_possible_value())
            .map(|v| v.get_name().to_string())
            .collect();
        assert_eq!(names, ["table", "json", "yaml"]);
        assert!(ListFormat::from_str("xml", true).is_err());
        assert!(RecordFormat::from_str("table", true).is_err());
    }
}
