// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Command handlers - extracted from lib.rs for maintainability
// Each submodule handles a group of related CLI commands.

pub mod api;
pub mod audit_verify;
pub mod automation;
pub mod autoscale;
pub mod backup;
#[cfg(feature = "web")]
pub mod balancer;
pub mod catalog;
pub mod change;
pub mod compliance_fw;
pub mod content_library;
pub mod copilot;
pub mod cost;
pub mod crds;
pub mod devexp;
pub mod discovery;
pub mod dr;
pub mod egress_cli;
pub mod failover;
pub mod fencing;
pub mod finops_cli;
pub mod gitops;
pub mod guest_cli;
pub mod identity;
pub mod infra;
pub mod lease;
pub mod local_state;
pub mod machine_sets;
pub mod machine_view;
pub mod mfa_cli;
pub mod mgroup;
pub mod migrate_batch;
pub mod multitenancy;
pub mod notify;
pub mod observability;
pub mod patch;
pub mod profiles;
pub mod remediation;
pub mod restore_guide;
pub mod security;
pub mod sla;
pub mod state_backup;
pub mod state_cli;
pub mod template_store;
#[cfg(feature = "web")]
pub mod timeline;
pub mod users;
pub mod vm;

/// Asks a yes/no question before a destructive action.
///
/// When stdin is not a terminal (a script, a pipe, CI) there is nobody to ask: the old code let the prompt fail,
/// treated that as "no", printed `Cancelled` and exited 0, so a scripted `veyron delete vm` silently did nothing.
/// Now that case is an error that names the flag to pass.
pub fn confirm(prompt: &str) -> anyhow::Result<bool> {
    use std::io::IsTerminal;
    confirm_on(std::io::stdin().is_terminal(), prompt)
}

fn confirm_on(interactive: bool, prompt: &str) -> anyhow::Result<bool> {
    if !interactive {
        anyhow::bail!(
            "confirmation needed but stdin is not a terminal; pass --yes to proceed without asking ({prompt})"
        );
    }
    Ok(dialoguer::Confirm::new()
        .with_prompt(prompt)
        .default(false)
        .interact()
        .unwrap_or(false))
}

/// `--dry-run` support: when set, prints `preview` (what would change) and returns true; the caller must then
/// return without touching the cluster.
pub fn dry_run_notice(dry_run: bool, preview: &str) -> bool {
    if dry_run {
        println!("Dry run: {preview}");
        println!("Nothing was changed.");
    }
    dry_run
}

/// `--yes` gate: true when the action may proceed (`--yes` given, or the user said yes). Without `--yes` it asks,
/// and refuses on a non-terminal stdin exactly like `veyron delete`.
pub fn proceed(yes: bool, prompt: &str) -> anyhow::Result<bool> {
    use std::io::IsTerminal;
    proceed_on(std::io::stdin().is_terminal(), yes, prompt)
}

fn proceed_on(interactive: bool, yes: bool, prompt: &str) -> anyhow::Result<bool> {
    if yes {
        return Ok(true);
    }
    if confirm_on(interactive, prompt)? {
        Ok(true)
    } else {
        println!("Cancelled");
        Ok(false)
    }
}

#[cfg(test)]
mod confirm_tests {
    use super::{confirm_on, proceed_on};

    #[test]
    fn proceed_refuses_without_yes_on_a_non_tty_and_passes_with_yes() {
        let e = proceed_on(false, false, "Remove volume?")
            .unwrap_err()
            .to_string();
        assert!(e.contains("pass --yes"), "{e}");
        assert!(proceed_on(false, true, "Remove volume?").unwrap());
    }

    #[test]
    fn without_a_terminal_the_answer_is_an_error_that_names_the_flag() {
        let e = confirm_on(false, "Delete VM 'a'?").unwrap_err().to_string();
        assert!(e.contains("--yes"), "{e}");
        assert!(e.contains("Delete VM 'a'?"), "{e}");
    }
}

#[cfg(test)]
mod dry_run_tests {
    //! A dry run must return Ok without connecting to a cluster: with no kubeconfig a real attempt would fail.
    use super::{backup, crds, infra, vm};

    #[tokio::test]
    async fn dry_run_applies_nothing_and_needs_no_cluster() {
        vm::handle_volume_add("a".into(), "v".into(), "p".into(), true, "ns")
            .await
            .unwrap();
        vm::handle_volume_remove("a".into(), "v".into(), false, true, "ns")
            .await
            .unwrap();
        vm::handle_resize("a".into(), Some(2), Some("4Gi".into()), true, "ns")
            .await
            .unwrap();
        vm::handle_hotplug("a".into(), Some(2), None, true, "ns")
            .await
            .unwrap();
        vm::handle_run_strategy("a".into(), crate::cli::RunStrategyArg::Manual, true, "ns")
            .await
            .unwrap();
        backup::handle_backup_restore("b".into(), None, false, false, true, "ns")
            .await
            .unwrap();
        infra::handle_snapshot_restore("s".into(), None, true, false, false, true, "ns")
            .await
            .unwrap();
        infra::handle_snapshot_restore("s".into(), None, false, false, false, true, "ns")
            .await
            .unwrap();
        crds::handle_vrbp_delete("ns", "x", false, true)
            .await
            .unwrap();
        crds::handle_vrpol_delete("ns", "x", false, true)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dry_run_still_validates_input() {
        assert!(
            vm::handle_resize("a".into(), None, None, true, "ns")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn destructive_commands_refuse_without_yes_when_stdin_is_not_a_terminal() {
        // cargo test runs with stdin that is not a terminal
        use std::io::IsTerminal;
        if std::io::stdin().is_terminal() {
            return;
        }
        let e = vm::handle_volume_remove("a".into(), "v".into(), false, false, "ns")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("pass --yes"), "{e}");
        let e = backup::handle_backup_restore("b".into(), None, false, false, false, "ns")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("pass --yes"), "{e}");
        let e = infra::handle_snapshot_restore("s".into(), None, true, false, false, false, "ns")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("pass --yes"), "{e}");
        let e = crds::handle_vrbp_delete("ns", "x", false, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("pass --yes"), "{e}");
        let e = crds::handle_vrpol_delete("ns", "x", false, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("pass --yes"), "{e}");
    }
}
