// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `sessions`, `session-revoke` and `scim-token`: identity administration from the CLI.
//!
//! These read and write the same cluster state as the console and the API (ConfigMap
//! `veyron-sessions`, Secret `veyron-scim-token`), so they need cluster access like
//! `api-key-create` does. Nothing is kept on this host.

use crate::api::{scim_token, sessions};
use crate::tui::colors::cli as color;
use anyhow::{Context, Result};

async fn store(namespace: &str) -> Result<(kube::Client, String)> {
    let kc = crate::kube::KubeClient::new()
        .await
        .context("connect to cluster")?;
    Ok((kc.home_or_self().await.client(), namespace.to_string()))
}

fn actor() -> String {
    format!(
        "cli:{}",
        std::env::var("USER").unwrap_or_else(|_| "unknown".into())
    )
}

/// `sessions`: who is signed in. Never prints a token.
pub async fn handle_sessions(output: String, namespace: &str) -> Result<()> {
    let (client, ns) = store(namespace).await?;
    let doc = sessions::list_sessions(&client, &ns)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let now = chrono::Utc::now().timestamp();
    let rows: Vec<serde_json::Value> = doc
        .active(now)
        .into_iter()
        .map(|s| sessions::view(s, now))
        .collect();
    match output.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&rows)?),
        _ => {
            println!("{}", color::header("Active sessions"));
            println!();
            if rows.is_empty() {
                println!("  {}", color::muted("No active sessions"));
            } else {
                println!(
                    "  {:<34} {:<24} {:<9} {:<7} {:<26} FROM",
                    "ID", "USER", "ROLE", "VIA", "SIGNED IN"
                );
                for r in &rows {
                    let g = |k: &str| r[k].as_str().unwrap_or("-");
                    println!(
                        "  {:<34} {:<24} {:<9} {:<7} {:<26} {}",
                        g("id"),
                        g("user"),
                        g("role"),
                        g("source"),
                        g("issued_at"),
                        g("ip")
                    );
                }
            }
            println!();
            println!(
                "  {}",
                color::muted(
                    "Sessions are the tokens Veyron issued at sign-in; API keys are not listed."
                )
            );
        }
    }
    Ok(())
}

/// `session-revoke`: one session, one user's sessions, or all (dry run unless `confirm`).
pub async fn handle_session_revoke(
    id: Option<String>,
    user: Option<String>,
    all: bool,
    confirm: Option<String>,
    namespace: &str,
) -> Result<()> {
    let chosen = [id.is_some(), user.is_some(), all]
        .iter()
        .filter(|b| **b)
        .count();
    if chosen != 1 {
        anyhow::bail!("give exactly one of: a session id, --user <name>, or --all");
    }
    let (client, ns) = store(namespace).await?;
    let me = actor();
    if let Some(id) = id {
        let r = sessions::revoke_one(&client, &ns, &id, &me)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        if r.is_empty() {
            anyhow::bail!("no active session with id {id}");
        }
        sessions::audit_identity(
            &client,
            &ns,
            &me,
            "session.revoke",
            &format!("session/{id}"),
            "success",
            "revoked one session",
        )
        .await;
        println!("Revoked session {id}. It is rejected from its next request.");
    } else if let Some(user) = user {
        let r = sessions::revoke_user(&client, &ns, &user, &me)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        sessions::audit_identity(
            &client,
            &ns,
            &me,
            "session.revoke-user",
            &format!("user/{user}"),
            "success",
            &format!("revoked {} session(s)", r.len()),
        )
        .await;
        println!("Revoked {} session(s) of {user}.", r.len());
    } else {
        let doc = sessions::list_sessions(&client, &ns)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let now = chrono::Utc::now().timestamp();
        let hash = doc.plan_hash(now);
        match confirm {
            None => {
                println!(
                    "Dry run: {} active session(s) would be revoked. Nothing was changed.",
                    doc.active(now).len()
                );
                println!("Plan hash: {hash}");
                println!("To revoke them all: veyron session-revoke --all --confirm {hash}");
            }
            Some(c) => match sessions::revoke_all_if(&client, &ns, &me, c.trim())
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?
            {
                Some(r) => {
                    sessions::audit_identity(
                        &client,
                        &ns,
                        &me,
                        "session.revoke-all",
                        "sessions",
                        "success",
                        &format!("revoked {} session(s)", r.len()),
                    )
                    .await;
                    println!("Revoked {} session(s).", r.len());
                }
                None => anyhow::bail!(
                    "the set of active sessions changed since the plan; run --all again for a new plan hash"
                ),
            },
        }
    }
    Ok(())
}

/// `scim-token status|rotate|revoke`.
pub async fn handle_scim_token(action: &str, yes: bool, namespace: &str) -> Result<()> {
    let (client, ns) = store(namespace).await?;
    let me = actor();
    match action {
        "status" => match scim_token::status(&client, &ns)
            .await
            .map_err(|e| anyhow::anyhow!(e))?
        {
            Some(t) => println!(
                "SCIM token {} created {} by {}. The token itself cannot be shown again.",
                t.id(),
                t.created_at,
                t.created_by
            ),
            None => {
                println!("No SCIM token is configured. Create one with: veyron scim-token rotate")
            }
        },
        "rotate" => {
            let had = scim_token::status(&client, &ns)
                .await
                .map_err(|e| anyhow::anyhow!(e))?
                .is_some();
            if had && !yes {
                anyhow::bail!(
                    "this replaces the current SCIM token: the identity provider stops working until it is given the new one. Re-run with --yes"
                );
            }
            let (token, meta) = scim_token::rotate(&client, &ns, &me)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            sessions::audit_identity(
                &client,
                &ns,
                &me,
                if had {
                    "scim-token.rotate"
                } else {
                    "scim-token.create"
                },
                &format!("scim-token/{}", meta.id()),
                "success",
                "token created",
            )
            .await;
            println!(
                "SCIM token {} created. Copy it now; it is stored hashed and is not shown again:",
                meta.id()
            );
            println!("{token}");
        }
        "revoke" => {
            if !yes {
                anyhow::bail!(
                    "this stops the identity provider's provisioning until a new token is created. Re-run with --yes"
                );
            }
            if scim_token::revoke(&client, &ns)
                .await
                .map_err(|e| anyhow::anyhow!(e))?
            {
                sessions::audit_identity(
                    &client,
                    &ns,
                    &me,
                    "scim-token.revoke",
                    "scim-token",
                    "success",
                    "SCIM token revoked",
                )
                .await;
                println!("SCIM token revoked.");
            } else {
                println!("No SCIM token was configured.");
            }
        }
        other => anyhow::bail!("unknown action '{other}' (status, rotate, revoke)"),
    }
    Ok(())
}
