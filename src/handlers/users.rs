// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron auth-user {create,list,delete,set-password}` — dashboard login
//! accounts, backed by the `veyron-users` Secret (`src/kube/user_store.rs`).
//! This bootstraps the very first admin account without already holding one.

use anyhow::{Context, Result};

use crate::cli::AuthUserCommands;
use crate::kube::KubeClient;
use crate::kube::user_store;
use crate::tui::colors::cli as color;

/// One account as `auth-user list` shows it (never the password hash).
#[derive(Debug, serde::Serialize)]
struct UserRow {
    username: String,
    role: String,
    display_name: String,
    created_at: String,
}

impl From<user_store::UserAccount> for UserRow {
    fn from(u: user_store::UserAccount) -> Self {
        Self {
            username: u.username,
            role: u.role,
            display_name: u.display_name,
            created_at: u.created_at,
        }
    }
}

pub async fn handle_auth_user(command: AuthUserCommands, namespace: &str) -> Result<()> {
    let client = KubeClient::new().await.context("connect to cluster")?;

    match command {
        AuthUserCommands::Create {
            username,
            role,
            display_name,
        } => {
            if !user_store::validate_username(&username) {
                anyhow::bail!("invalid username '{username}'");
            }
            if !user_store::validate_role(&role) {
                anyhow::bail!("invalid role '{role}' (expected admin, write, or readonly)");
            }
            let password = dialoguer::Password::new()
                .with_prompt(format!("Password for '{username}'"))
                .with_confirmation("Confirm password", "Passwords didn't match")
                .interact()
                .context("read password")?;

            client
                .create_user(
                    namespace,
                    &username,
                    &password,
                    &role,
                    display_name.as_deref().unwrap_or(""),
                )
                .await?;
            println!(
                "{}",
                color::success(&format!(
                    "Dashboard login account '{username}' created ({role})"
                ))
            );
        }
        AuthUserCommands::List { output } => {
            let users = client.list_users(namespace).await?;
            let rows: Vec<UserRow> = users.into_iter().map(UserRow::from).collect();
            match output.as_str() {
                "json" => println!("{}", serde_json::to_string_pretty(&rows)?),
                "yaml" => print!("{}", serde_yml::to_string(&rows)?),
                "table" if rows.is_empty() => {
                    println!("No dashboard login accounts yet.");
                    println!("Create one with: veyron auth-user create <username>");
                }
                "table" => {
                    println!("{}", color::header("Dashboard login accounts"));
                    for u in rows {
                        println!(
                            "  {}  {}  {}  {}",
                            color::value(&u.username),
                            color::resource(&u.role, "cpu"),
                            color::muted(&u.display_name),
                            color::muted(&u.created_at)
                        );
                    }
                }
                other => anyhow::bail!("unknown output format '{other}' (table, yaml, json)"),
            }
        }
        AuthUserCommands::Delete { username, yes } => {
            // Fail on a missing user or the last admin before asking anything.
            let users = client.list_users(namespace).await?;
            user_store::users_after_delete(&users, &username)?;
            if !yes
                && !super::confirm(&format!(
                    "Delete dashboard login account '{username}'? This cannot be undone."
                ))?
            {
                println!("Cancelled; '{username}' was not deleted");
                return Ok(());
            }
            client.delete_user(namespace, &username).await?;
            println!(
                "{}",
                color::success(&format!("Dashboard login account '{username}' deleted"))
            );
        }
        AuthUserCommands::SetPassword { username } => {
            if client.get_user(namespace, &username).await?.is_none() {
                anyhow::bail!("user '{username}' not found");
            }
            let password = dialoguer::Password::new()
                .with_prompt(format!("New password for '{username}'"))
                .with_confirmation("Confirm password", "Passwords didn't match")
                .interact()
                .context("read password")?;
            client
                .set_user_password(namespace, &username, &password)
                .await?;
            println!(
                "{}",
                color::success(&format!("Password updated for '{username}'"))
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_rows_never_carry_the_password_hash() {
        let row = UserRow::from(user_store::UserAccount {
            username: "a".into(),
            password_hash: "$argon2id$secret".into(),
            role: "admin".into(),
            display_name: "A".into(),
            created_at: "now".into(),
            token_version: 3,
        });
        let json = serde_json::to_string(&row).unwrap();
        assert!(
            !json.contains("argon2") && !json.contains("password"),
            "{json}"
        );
    }
}
