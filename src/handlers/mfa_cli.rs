// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron mfa-status` and `veyron mfa-reset`: the same `veyron-mfa` Secret the API uses.
//! `mfa-reset` is the break-glass for a lost authenticator when no admin can sign in; it needs
//! cluster access (the Secret), which is the trust boundary, and writes a SOC audit event.
//! TOTP, recovery codes and WebAuthn (not verified on hardware).

use anyhow::{Context, Result, bail};

use crate::api::mfa_core::UserMfa;
use crate::api::webauthn_core::WEBAUTHN_NOTE;
use crate::kube::KubeClient;
use crate::output::table::CliTable;

/// One user's MFA state as the CLI and API describe it. Never carries a seed or a code.
pub fn describe(u: &UserMfa, now: i64) -> (&'static str, usize, bool) {
    (
        if u.enabled { "enabled" } else { "pending" },
        u.recovery.len(),
        u.locked(now),
    )
}

pub async fn status(namespace: &str) -> Result<()> {
    let client = KubeClient::new().await.context("connect to cluster")?;
    let doc = client.mfa_load(namespace).await?;
    let users = client.list_users(namespace).await?;
    let now = chrono::Utc::now().timestamp();
    println!(
        "MFA policy: {}",
        if doc.policy.require_roles.is_empty() {
            "off (no role is required to use MFA)".to_string()
        } else {
            format!(
                "required for roles: {}",
                doc.policy.require_roles.join(", ")
            )
        }
    );
    println!(
        "Applies to username+password sign-in only; API keys, SCIM/automation tokens and SSO are not affected."
    );
    let mut t = CliTable::new(vec!["USER", "ROLE", "MFA", "RECOVERY CODES", "LOCKED"]);
    for u in &users {
        let (state, left, locked) = doc
            .users
            .get(&u.username)
            .map(|m| describe(m, now))
            .unwrap_or(("off", 0, false));
        t.add_row(vec![
            u.username.clone(),
            u.role.clone(),
            state.into(),
            left.to_string(),
            if locked { "yes" } else { "no" }.into(),
        ]);
    }
    t.print();
    println!("WebAuthn/passkeys: {WEBAUTHN_NOTE}");
    Ok(())
}

pub async fn reset(
    user: &str,
    apply: bool,
    confirm: Option<String>,
    namespace: &str,
) -> Result<()> {
    let client = KubeClient::new().await.context("connect to cluster")?;
    let doc = client.mfa_load(namespace).await?;
    let Some(m) = doc.users.get(user) else {
        bail!("'{user}' has no MFA enrolment");
    };
    println!(
        "{user}: MFA {} ({} recovery codes left)",
        if m.enabled {
            "enabled"
        } else {
            "pending enrolment"
        },
        m.recovery.len()
    );
    if !apply {
        println!("Dry run: would remove the TOTP seed, recovery codes and lockout for '{user}'.");
        println!("To apply: veyron mfa-reset {user} --apply --confirm {user}");
        println!("Nothing was changed.");
        return Ok(());
    }
    if confirm.as_deref() != Some(user) {
        bail!("refusing to reset: pass --confirm {user} to apply");
    }
    let name = user.to_string();
    client
        .mfa_update(namespace, move |d| d.users.remove(&name).is_some())
        .await?;
    let ev = crate::soc::event::SecurityEvent::new(
        "audit",
        "high",
        "veyron",
        format!("mfa reset success: {user} (CLI)"),
    )
    .with_actor("cli")
    .with_action("mfa.reset")
    .with_target(format!("user/{user}"))
    .with_outcome("success");
    crate::soc::store::append_events(&client.client(), namespace, vec![ev]).await;
    println!(
        "MFA removed for '{user}'. If policy requires MFA for their role they enrol again at next sign-in."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_never_exposes_secrets() {
        let u = UserMfa {
            totp_secret: "SECRETSEED".into(),
            enabled: true,
            recovery: vec!["a$b".into(); 3],
            locked_until: 100,
            ..Default::default()
        };
        assert_eq!(describe(&u, 50), ("enabled", 3, true));
        assert_eq!(describe(&u, 200), ("enabled", 3, false));
    }
}
