// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The CLI must not report results for something it did not scan or do.

use std::process::{Command, Output};

fn veyron(args: &[&str], trivy_url: Option<&str>) -> (Output, String) {
    let home = std::env::temp_dir().join(format!("veyron-honesty-{}", std::process::id()));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_veyron"));
    cmd.args(args)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        // No cluster, whatever the machine running the test has configured.
        .env("KUBECONFIG", home.join("no-kubeconfig"))
        .env_remove("KUBERNETES_SERVICE_HOST")
        .env_remove("VEYRON_TRIVY_URL");
    if let Some(url) = trivy_url {
        cmd.env("VEYRON_TRIVY_URL", url);
    }
    let out = cmd.output().expect("run veyron");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out, text)
}

/// A port nothing listens on.
const DEAD_SCANNER: &str = "http://127.0.0.1:9";

fn assert_nothing_invented(text: &str) {
    for invented in ["CVE-2024-0001", "VULN-OS-001", "SSH permits root login"] {
        assert!(!text.contains(invented), "invented finding in:\n{text}");
    }
    assert!(!text.contains("panicked"), "{text}");
}

#[test]
fn scan_without_a_scanner_says_so_and_fails() {
    let (out, text) = veyron(&["security-scan", "vm-a", "-o", "json"], None);
    assert_nothing_invented(&text);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("VEYRON_TRIVY_URL is not set"), "{text}");
}

#[test]
fn scan_with_an_unreachable_scanner_says_why_and_fails() {
    let (out, text) = veyron(&["security-scan", "vm-a", "-o", "json"], Some(DEAD_SCANNER));
    assert_nothing_invented(&text);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("could not connect to the scanner"), "{text}");
}

#[test]
fn assess_does_not_score_an_unscanned_vm() {
    for url in [None, Some(DEAD_SCANNER)] {
        let (out, text) = veyron(&["security-assess", "vm-a"], url);
        assert_nothing_invented(&text);
        assert!(!out.status.success(), "{text}");
        assert!(!text.contains("Score:"), "{text}");
        assert!(text.contains("not assessed"), "{text}");
    }
}

/// `security-harden` prints a checklist. It contacts no VM, so it must say nothing was applied or
/// checked, and it must not offer a verification mode it does not have.
#[test]
fn harden_does_not_claim_to_have_applied_or_verified_anything() {
    let (out, text) = veyron(&["security-harden", "vm-a"], None);
    assert!(out.status.success(), "{text}");
    assert!(!text.contains("Success:"), "{text}");
    assert!(text.contains("nothing is applied or checked"), "{text}");

    // The old `--verify-only` flag was removed in #266: it is rejected, not silently "verified".
    let (out, text) = veyron(&["security-harden", "vm-a", "--verify-only"], None);
    assert!(!out.status.success(), "{text}");
    assert!(!text.contains("Success:"), "{text}");
    assert!(text.contains("--verify-only"), "{text}");
}

/// `event-list` and `event-recent` read the cluster's Events. With no cluster they must say so and
/// fail, not print a table of made-up ones.
#[test]
fn event_commands_do_not_invent_events() {
    for args in [
        &["event-list"][..],
        &["event-recent"][..],
        &["event-list", "--vm", "vm-a", "-o", "json"][..],
    ] {
        let (out, text) = veyron(args, None);
        assert!(!out.status.success(), "{text}");
        assert!(!text.contains("backup.completed"), "{text}");
        assert!(!text.contains("PhaseRunning"), "{text}");
        assert!(!text.contains("TIME\t"), "{text}");
        assert!(text.contains("Failed to connect to Kubernetes"), "{text}");
    }
}

#[test]
fn workflow_run_does_not_claim_execution() {
    let (out, text) = veyron(&["workflow-run", "disaster-recovery"], None);
    assert!(!out.status.success(), "{text}");
    assert!(!text.contains("Success Rate"), "{text}");
    assert!(text.contains("no step was run"), "{text}");
}
