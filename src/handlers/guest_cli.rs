// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron guest-reboot`, `guest-filesystems` and `guest-status`: the console's guest-agent
//! operations that have a fixed, safe command behind them. Nothing here runs a command the caller
//! supplies inside a guest; that is deliberately left out (see docs/console-coverage.md).

use anyhow::{Result, bail};
use serde_json::Value;

use crate::api::kairon_ops;
use crate::kairon::relay::{RELAY_NOT_CONFIGURED, relay_configured};
use crate::kube::KubeClient;

/// Same wording the HTTP API answers with (409 GUEST_AGENT_NOT_CONNECTED), pointed at the CLI.
pub const AGENT_NOT_CONNECTED: &str = "The guest agent is not connected, so the guest cannot be asked to reboot itself. Use `veyron restart` instead (it power-cycles the machine).";

fn require_relay() -> Result<()> {
    if !relay_configured() {
        bail!("{RELAY_NOT_CONFIGURED}");
    }
    Ok(())
}

fn check_format(output: &str) -> Result<()> {
    match output {
        "table" | "json" | "yaml" => Ok(()),
        other => bail!("unknown output format '{other}': use table, json or yaml"),
    }
}

fn not_connected_message(reason: Option<&str>) -> String {
    match reason.filter(|r| !r.is_empty()) {
        Some(r) => format!("{AGENT_NOT_CONNECTED} ({r})"),
        None => AGENT_NOT_CONNECTED.to_string(),
    }
}

fn human_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn structured(value: &Value, output: &str) -> Result<String> {
    Ok(if output == "yaml" {
        serde_yml::to_string(value)?
    } else {
        serde_json::to_string_pretty(value)?
    })
}

/// Output for `guest-filesystems`. An empty list is an error the caller sees, not an empty table.
pub fn render_filesystems(rows: &[Value], output: &str) -> Result<String> {
    if output != "table" {
        return structured(&Value::Array(rows.to_vec()), output);
    }
    if rows.is_empty() {
        bail!(
            "Could not read the filesystems from the guest. Check `veyron guest-status` and that the guest agent is connected."
        );
    }
    let mut out = format!(
        "{:<24} {:<20} {:>10} {:>10} {:>6}\n",
        "MOUNT", "DEVICE", "SIZE", "USED", "USE%"
    );
    for r in rows {
        out.push_str(&format!(
            "{:<24} {:<20} {:>10} {:>10} {:>5.0}%\n",
            r["mountpoint"].as_str().unwrap_or("-"),
            r["device"].as_str().unwrap_or("-"),
            human_bytes(r["total_bytes"].as_u64().unwrap_or(0)),
            human_bytes(r["used_bytes"].as_u64().unwrap_or(0)),
            r["used_percent"].as_f64().unwrap_or(0.0),
        ));
    }
    Ok(out)
}

/// Output for `guest-status`.
pub fn render_status(status: &Value, output: &str) -> Result<String> {
    if output != "table" {
        return structured(status, output);
    }
    let text = |k: &str| match &status[k] {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Null => "-".to_string(),
        Value::String(_) => "-".to_string(),
        v => v.to_string(),
    };
    let yes_no = |k: &str| {
        if status[k].as_bool() == Some(true) {
            "yes"
        } else {
            "no"
        }
    };
    let mut out = String::new();
    out.push_str(&format!("Guest agent connected: {}\n", yes_no("connected")));
    out.push_str(&format!(
        "Guest agent enabled:   {}\n",
        yes_no("agent_enabled")
    ));
    out.push_str(&format!("Machine phase:         {}\n", text("phase")));
    out.push_str(&format!("Guest OS:              {}\n", text("guest_os")));
    out.push_str(&format!("Guest IP:              {}\n", text("guest_ip")));
    out.push_str(&format!("Node:                  {}\n", text("node")));
    if status["connected"].as_bool() != Some(true) {
        out.push_str(&format!("Reason:                {}\n", text("reason")));
    }
    Ok(out)
}

pub async fn handle_guest_status(name: String, output: String, namespace: &str) -> Result<()> {
    check_format(&output)?;
    let client = KubeClient::new().await?;
    let status = kairon_ops::guest_status(&client, namespace, &name).await?;
    print!("{}", render_status(&status, &output)?);
    if !relay_configured() && status["connected"].as_bool() != Some(true) {
        eprintln!(
            "Note: KAIRON_NODE_CONSOLE_TOKEN is not set, so the agent could not be probed (see `veyron doctor`)."
        );
    }
    Ok(())
}

pub async fn handle_guest_filesystems(name: String, output: String, namespace: &str) -> Result<()> {
    check_format(&output)?;
    require_relay()?;
    let client = KubeClient::new().await?;
    let rows = kairon_ops::guest_filesystem_rows(&client, namespace, &name).await;
    print!("{}", render_filesystems(&rows, &output)?);
    Ok(())
}

pub async fn handle_guest_reboot(name: String, yes: bool, namespace: &str) -> Result<()> {
    require_relay()?;
    let client = KubeClient::new().await?;
    let status = kairon_ops::guest_status(&client, namespace, &name).await?;
    if status["connected"].as_bool() != Some(true) {
        bail!("{}", not_connected_message(status["reason"].as_str()));
    }
    if !yes
        && !super::confirm(&format!(
            "Ask the guest OS of '{name}' to reboot? The machine keeps running and applications get a normal shutdown."
        ))?
    {
        println!("Cancelled");
        return Ok(());
    }
    let body = kairon_ops::soft_reboot_exec_body(status["guest_os"].as_str());
    let r = kairon_ops::guest_exec(&client, namespace, &name, &body).await?;
    if r["exit_code"].as_i64().unwrap_or(-1) != 0 {
        bail!(
            "The guest did not accept the reboot (exit {}): {}",
            r["exit_code"],
            r["stderr"].as_str().unwrap_or("no error output").trim()
        );
    }
    println!("Asked {name} to reboot. The machine stays running.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::{CommandFactory, Parser};
    use serde_json::json;

    fn rows() -> Vec<Value> {
        vec![
            json!({"mountpoint":"/","device":"/dev/vda1","total_bytes":26843545600u64,
            "used_bytes":1610612736u64,"used_percent":5.0}),
        ]
    }

    #[test]
    fn not_connected_text_points_at_restart() {
        assert!(AGENT_NOT_CONNECTED.contains("veyron restart"));
        let m = not_connected_message(Some("Machine is Stopped"));
        assert!(m.starts_with(AGENT_NOT_CONNECTED) && m.ends_with("(Machine is Stopped)"));
        assert_eq!(not_connected_message(None), AGENT_NOT_CONNECTED);
        assert_eq!(not_connected_message(Some("")), AGENT_NOT_CONNECTED);
    }

    #[test]
    fn filesystem_table_has_sizes_and_percent() {
        let t = render_filesystems(&rows(), "table").unwrap();
        assert!(t.starts_with("MOUNT"), "{t}");
        assert!(t.contains("/dev/vda1") && t.contains("25.0 GiB") && t.contains("1.5 GiB"));
        assert!(t.contains("5%"), "{t}");
    }

    #[test]
    fn filesystem_empty_table_is_an_error_but_json_is_an_empty_list() {
        assert!(render_filesystems(&[], "table").is_err());
        assert_eq!(render_filesystems(&[], "json").unwrap().trim(), "[]");
    }

    #[test]
    fn filesystem_json_and_yaml_keep_the_api_fields() {
        let j = render_filesystems(&rows(), "json").unwrap();
        assert!(j.contains("\"mountpoint\": \"/\""), "{j}");
        let y = render_filesystems(&rows(), "yaml").unwrap();
        assert!(y.contains("mountpoint: /"), "{y}");
    }

    #[test]
    fn status_table_explains_a_down_agent() {
        let s = json!({"connected": false, "agent_enabled": true, "phase": "Stopped",
            "guest_os": null, "guest_ip": null, "node": "n1", "reason": "Machine is Stopped"});
        let t = render_status(&s, "table").unwrap();
        assert!(t.contains("connected: no"), "{t}");
        assert!(
            t.contains("Reason:                Machine is Stopped"),
            "{t}"
        );
        assert!(t.contains("Guest OS:              -"), "{t}");
        let up = json!({"connected": true, "agent_enabled": true, "phase": "Running"});
        assert!(!render_status(&up, "table").unwrap().contains("Reason"));
    }

    #[test]
    fn bad_output_format_is_rejected() {
        assert!(check_format("table").is_ok());
        let e = check_format("xml").unwrap_err().to_string();
        assert!(e.contains("table, json or yaml"), "{e}");
    }

    #[test]
    fn human_bytes_picks_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
    }

    #[test]
    fn commands_parse_and_help_has_examples() {
        let cli = Cli::try_parse_from(["veyron", "guest-reboot", "vm1", "--yes"]).unwrap();
        assert!(matches!(
            *cli.command,
            crate::cli::Commands::GuestReboot { yes: true, .. }
        ));
        assert!(Cli::try_parse_from(["veyron", "guest-filesystems", "vm1", "-o", "json"]).is_ok());
        assert!(Cli::try_parse_from(["veyron", "guest-status"]).is_err());
        let cmd = Cli::command();
        for n in ["guest-reboot", "guest-filesystems", "guest-status"] {
            let h = cmd
                .find_subcommand(n)
                .unwrap()
                .clone()
                .render_long_help()
                .to_string();
            assert!(h.contains("Examples") && h.contains("veyron "), "{n}: {h}");
        }
        let h = cmd
            .find_subcommand("guest-reboot")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(h.contains("veyron restart"), "{h}");
    }
}
