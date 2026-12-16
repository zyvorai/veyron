// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron audit-verify`: recompute the hash chain over the stored audit log.

use crate::tui::colors::cli as color;
use anyhow::{Context, Result};

/// Prints the report and fails (non-zero exit) when the chain is broken.
pub async fn handle_audit_verify(output: String, namespace: &str) -> Result<()> {
    let client = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    let events = crate::soc::store::load_events(&client.client(), namespace).await;
    let report = crate::soc::chain::verify(&events);
    if output == "json" {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Audit log: {} events, {} chained, {} written before the chain existed",
            report.total, report.chained, report.unchained
        );
        match &report.first_break {
            None => println!("{}", color::success("Hash chain intact")),
            Some(b) => println!(
                "{}",
                color::error(&format!(
                    "Hash chain broken at event {} ({}): {}",
                    b.index, b.event_id, b.reason
                ))
            ),
        }
        println!("{}", report.note);
    }
    if !report.ok {
        anyhow::bail!("audit log failed verification");
    }
    Ok(())
}
