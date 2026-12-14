// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Command handlers - extracted from lib.rs for maintainability
// Each submodule handles a group of related CLI commands.

pub mod api;
pub mod automation;
pub mod backup;
pub mod catalog;
pub mod copilot;
pub mod cost;
pub mod crds;
pub mod devexp;
pub mod egress_cli;
pub mod gitops;
pub mod guest_cli;
pub mod infra;
pub mod machine_sets;
pub mod multitenancy;
pub mod observability;
pub mod profiles;
pub mod security;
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

#[cfg(test)]
mod confirm_tests {
    use super::confirm_on;

    #[test]
    fn without_a_terminal_the_answer_is_an_error_that_names_the_flag() {
        let e = confirm_on(false, "Delete VM 'a'?").unwrap_err().to_string();
        assert!(e.contains("--yes"), "{e}");
        assert!(e.contains("Delete VM 'a'?"), "{e}");
    }
}
