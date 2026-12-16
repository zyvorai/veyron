// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Shared `-o table|json|yaml` support for read commands.
//!
//! Commands declare `-o/--output` as a `String` defaulting to `table` (exactly like `list`), and
//! resolve it here with [`parse`] into the existing [`OutputFormat`]. Structured output (json or
//! yaml) goes to stdout and nothing else does; anything meant for a human goes to stderr.

use super::{OutputFormat, to_json, to_yaml};
use anyhow::{Result, anyhow};
use serde::Serialize;

/// Resolve the `-o` value. Fails (exit 1) on an unknown format, before any cluster call is made.
pub fn parse(s: &str) -> Result<OutputFormat> {
    OutputFormat::parse_format(s)
        .ok_or_else(|| anyhow!("Invalid output format: {s} (use table, json or yaml)"))
}

/// True for json and yaml: the output is for a program, so stdout must carry only the document.
pub fn is_structured(f: OutputFormat) -> bool {
    matches!(f, OutputFormat::Json | OutputFormat::Yaml)
}

/// Render a value as json or yaml. `Table` is not a serialization: callers print their table.
pub fn render<T: Serialize>(value: &T, f: OutputFormat) -> Result<String> {
    match f {
        OutputFormat::Json => to_json(value),
        OutputFormat::Yaml => to_yaml(value).map(|s| s.trim_end().to_string()),
        OutputFormat::Table => Err(anyhow!("table output is not a structured format")),
    }
}

/// Print a value as json or yaml on stdout.
pub fn print<T: Serialize>(value: &T, f: OutputFormat) -> Result<()> {
    println!("{}", render(value, f)?);
    Ok(())
}

/// One line of `veyron doctor`.
#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    /// `ok`, `warn`, `fail` or `skipped`
    pub status: &'static str,
    pub detail: String,
}

/// `veyron doctor -o json|yaml`. The exit code of `doctor` is unchanged by the format: it is 0
/// whenever the checks ran, and `ok` / `issues` carry the verdict.
#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub issues: u32,
    /// Optional settings that are missing (not failures)
    pub notes: u32,
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    pub fn new(checks: Vec<DoctorCheck>, issues: u32, notes: u32) -> Self {
        Self {
            ok: issues == 0,
            issues,
            notes,
            checks,
        }
    }
}

/// One VM row of `veyron resources`.
#[derive(Debug, Clone, Serialize)]
pub struct ResourceRow {
    pub name: String,
    pub namespace: String,
    pub cpu: u32,
    pub memory: String,
}

/// `veyron resources -o json|yaml`: the summary block plus the per-VM rows, in `--sort-by` order.
#[derive(Debug, Serialize)]
pub struct ResourcesDoc<'a> {
    pub summary: &'a crate::kube::ResourceSummary,
    pub vms: Vec<ResourceRow>,
}

/// One row of `veyron profiles`.
#[derive(Debug, Serialize)]
pub struct ProfileRow<'a> {
    #[serde(flatten)]
    pub profile: &'a crate::profiles::Profile,
    pub builtin: bool,
}

/// One row of `veyron templates`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TemplateRow {
    pub name: String,
    pub family: Option<String>,
    /// `builtin`, `registry` or `cluster`
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Built-in templates with their OS family, sorted by name.
pub fn builtin_template_rows(
    names: &[String],
    by_family: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<TemplateRow> {
    names
        .iter()
        .map(|n| TemplateRow {
            name: n.clone(),
            family: by_family
                .iter()
                .find(|(_, v)| v.contains(n))
                .map(|(f, _)| f.clone()),
            source: "builtin",
            description: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};
    use clap::Parser;
    use serde_json::Value;

    fn parse_cli(args: &[&str]) -> Commands {
        let mut v = vec!["veyron"];
        v.extend_from_slice(args);
        *Cli::try_parse_from(v).expect("parses").command
    }

    #[test]
    fn parse_accepts_the_three_formats_and_rejects_others() {
        assert!(matches!(parse("table").unwrap(), OutputFormat::Table));
        assert!(matches!(parse("json").unwrap(), OutputFormat::Json));
        assert!(matches!(parse("yaml").unwrap(), OutputFormat::Yaml));
        let err = parse("xml").unwrap_err().to_string();
        assert!(err.contains("Invalid output format: xml"), "{err}");
    }

    #[test]
    fn table_is_not_structured_and_cannot_be_rendered() {
        assert!(!is_structured(OutputFormat::Table));
        assert!(is_structured(OutputFormat::Json));
        assert!(is_structured(OutputFormat::Yaml));
        assert!(render(&1, OutputFormat::Table).is_err());
    }

    #[test]
    fn every_covered_command_defaults_to_table_and_takes_o() {
        fn out(c: Commands) -> String {
            match c {
                Commands::Status { output, .. }
                | Commands::Doctor { output }
                | Commands::Templates { output, .. }
                | Commands::Profiles { output, .. }
                | Commands::Health { output, .. }
                | Commands::Resources { output, .. }
                | Commands::VrvmList { output }
                | Commands::VrvmGet { output, .. } => output,
                other => panic!("unexpected command {other:?}"),
            }
        }
        for args in [
            vec!["status", "x"],
            vec!["doctor"],
            vec!["templates"],
            vec!["profiles"],
            vec!["health", "x"],
            vec!["resources"],
            vec!["vrvm-list"],
            vec!["vrvm-get", "x"],
        ] {
            let default = out(parse_cli(&args));
            assert_eq!(default, "table", "{args:?}");
            assert!(!is_structured(parse(&default).unwrap()));
            let mut with_o = args.clone();
            with_o.extend(["-o", "json"]);
            assert_eq!(out(parse_cli(&with_o)), "json", "{with_o:?}");
            let mut long = args.clone();
            long.extend(["--output", "yaml"]);
            assert_eq!(out(parse_cli(&long)), "yaml", "{long:?}");
        }
    }

    #[test]
    fn doctor_report_json_shape() {
        let r = DoctorReport::new(
            vec![
                DoctorCheck {
                    name: "Kubeconfig".into(),
                    status: "ok",
                    detail: "~/.kube/config (default)".into(),
                },
                DoctorCheck {
                    name: "Cluster connection".into(),
                    status: "fail",
                    detail: "refused".into(),
                },
            ],
            1,
            0,
        );
        let v: Value = serde_json::from_str(&render(&r, OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["issues"], 1);
        assert_eq!(v["notes"], 0);
        assert_eq!(v["checks"][1]["status"], "fail");
        assert_eq!(v["checks"][0]["name"], "Kubeconfig");
        assert!(DoctorReport::new(vec![], 0, 2).ok);
    }

    #[test]
    fn vm_status_json_shape() {
        let s = crate::kube::VMStatus {
            name: "demo".into(),
            namespace: "default".into(),
            running: true,
            ready: false,
            phase: "Running".into(),
            cpu_cores: 2,
            memory: "4Gi".into(),
            node: None,
            ip_address: Some("10.0.0.5".into()),
            created_at: None,
            volumes: vec!["root".into()],
            networks: vec![],
            conditions: vec![crate::kube::status::StatusCondition {
                condition_type: "Ready".into(),
                status: "False".into(),
                reason: None,
                message: None,
            }],
            message: None,
            backend: None,
        };
        let v: Value = serde_json::from_str(&render(&s, OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(v["name"], "demo");
        assert_eq!(v["running"], true);
        assert_eq!(v["cpu_cores"], 2);
        assert_eq!(v["ip_address"], "10.0.0.5");
        assert_eq!(v["conditions"][0]["condition_type"], "Ready");
        let y = render(&s, OutputFormat::Yaml).unwrap();
        assert!(y.contains("name: demo") && !y.ends_with('\n'), "{y}");
    }

    #[test]
    fn resources_json_shape() {
        let summary = crate::kube::ResourceSummary {
            total_vms: 2,
            running_vms: 1,
            stopped_vms: 1,
            total_cpu_cores: 6,
            total_memory_gi: 12.0,
        };
        let doc = ResourcesDoc {
            summary: &summary,
            vms: vec![ResourceRow {
                name: "a".into(),
                namespace: "default".into(),
                cpu: 4,
                memory: "8Gi".into(),
            }],
        };
        let v: Value = serde_json::from_str(&render(&doc, OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(v["summary"]["total_vms"], 2);
        assert_eq!(v["summary"]["total_cpu_cores"], 6);
        assert_eq!(v["vms"][0]["memory"], "8Gi");
    }

    #[test]
    fn profile_rows_are_flat_with_a_builtin_flag() {
        let p = crate::profiles::Profile {
            name: "dev".into(),
            description: "d".into(),
            cpu_cores: 2,
            cpu_sockets: 1,
            cpu_threads: 1,
            memory: "4Gi".into(),
            disk_size: "20Gi".into(),
            use_cases: vec!["dev".into()],
            recommended_os: vec!["ubuntu".into()],
        };
        let rows = vec![ProfileRow {
            profile: &p,
            builtin: true,
        }];
        let v: Value = serde_json::from_str(&render(&rows, OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(v[0]["name"], "dev");
        assert_eq!(v[0]["cpu_cores"], 2);
        assert_eq!(v[0]["builtin"], true);
    }

    #[test]
    fn template_rows_carry_family_and_source() {
        let mut fam = std::collections::HashMap::new();
        fam.insert("Ubuntu".to_string(), vec!["ubuntu-22.04".to_string()]);
        let rows = builtin_template_rows(&["ubuntu-22.04".into(), "zzz".into()], &fam);
        assert_eq!(rows[0].family.as_deref(), Some("Ubuntu"));
        assert_eq!(rows[1].family, None);
        let v: Value = serde_json::from_str(&render(&rows, OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(v[0]["source"], "builtin");
        assert_eq!(v[0]["family"], "Ubuntu");
        assert!(v[0].get("description").is_none());
    }

    #[test]
    fn health_report_json_shape() {
        use crate::health::{HealthStatus, VMHealthReport};
        let r = VMHealthReport::new("demo".into());
        let v: Value = serde_json::from_str(&render(&r, OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(v["vm_name"], "demo");
        assert!(v["score"].is_number());
        assert_eq!(
            v["overall_status"],
            serde_json::to_value(HealthStatus::Unknown).unwrap()
        );
        assert!(v["checks"].is_array());
    }
}
