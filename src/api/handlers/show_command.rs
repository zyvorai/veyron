// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! "Show the command": the kubectl equivalent of what a console action does.
//!
//! The text is built from the same patches and objects the handlers send, so it cannot drift from them. `exact`
//! is false whenever kubectl would not do the same thing, and a note says why. Secret values are never written:
//! Secret objects are replaced with placeholders and credential-looking env values and arguments are hidden.

use serde::Serialize;
use serde_json::{Value, json};

/// What a user can copy instead of clicking.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Shown {
    pub commands: Vec<String>,
    /// A manifest the first command reads, saved as `app.yaml`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yaml: Option<String>,
    pub exact: bool,
    pub notes: Vec<String>,
}

/// True of every command here: it bypasses Veyron.
pub const AUDIT_NOTE: &str =
    "kubectl uses your own cluster permissions, and Veyron's audit log will not record the change.";

/// One shell word. Anything outside a small safe set is single-quoted.
pub fn sh_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@,".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn exact(commands: Vec<String>, notes: Vec<&str>) -> Shown {
    let mut notes: Vec<String> = notes.into_iter().map(String::from).collect();
    notes.push(AUDIT_NOTE.into());
    Shown {
        commands,
        yaml: None,
        exact: true,
        notes,
    }
}

/// `kubectl patch` with the body the server sends.
pub fn patch_command(resource: &str, ns: &str, name: &str, kind: &str, body: &Value) -> String {
    format!(
        "kubectl patch {resource} {} -n {} --type={kind} -p {}",
        sh_quote(name),
        sh_quote(ns),
        sh_quote(&body.to_string())
    )
}

/// The command for a workload action, from the patch the action applies. `resource` is `deployment`,
/// `statefulset` or `daemonset`.
pub fn workload(verb: &str, resource: &str, ns: &str, name: &str, patch: &Value) -> Shown {
    if verb == "restart" {
        return exact(
            vec![format!(
                "kubectl rollout restart {resource}/{} -n {}",
                sh_quote(name),
                sh_quote(ns)
            )],
            vec![],
        );
    }
    let note = match verb {
        "stop" => {
            "The patch also remembers the replica count in the veyron.io/stopped-replicas annotation, which Start reads. `kubectl scale` would lose it."
        }
        "start" => {
            "The replica count is the one Stop remembered (1 if none). The patch also clears that annotation."
        }
        "undo" => {
            "This puts back the count recorded by the last change. Veyron refuses it if the count has changed since; kubectl does not check."
        }
        _ => {
            "The patch also writes the veyron.io/last-change annotation that Undo reads. `kubectl scale` would not."
        }
    };
    exact(
        vec![patch_command(resource, ns, name, "merge", patch)],
        vec![
            note,
            "It reflects the workload as it was when this was shown.",
        ],
    )
}

/// Restarting a pod deletes it.
pub fn pod_restart(ns: &str, name: &str) -> Shown {
    exact(
        vec![format!(
            "kubectl delete pod {} -n {}",
            sh_quote(name),
            sh_quote(ns)
        )],
        vec![
            "Veyron first checks that a controller will replace the pod; kubectl deletes it either way.",
        ],
    )
}

pub fn app_update(ns: &str, name: &str, patch: &Value) -> Shown {
    exact(
        vec![patch_command("deployment", ns, name, "strategic", patch)],
        vec!["The restart time in the patch is when this was shown."],
    )
}

pub fn app_expiry(ns: &str, name: &str, patch: &Value) -> Shown {
    exact(
        vec![patch_command("deployment", ns, name, "merge", patch)],
        vec!["Veyron reads these annotations to decide when an app expires."],
    )
}

/// `kinds` are the object kinds the removal deletes, as `apps::remove` reports them.
pub fn app_remove(ns: &str, name: &str, kinds: &[String], data_kept: Option<&str>) -> Shown {
    let commands = kinds
        .iter()
        .map(|kind| {
            let (resource, object) = match kind.as_str() {
                "Deployment" => ("deployment", name.to_string()),
                "Service" => ("service", name.to_string()),
                "Secret" => ("secret", format!("{name}-credentials")),
                _ => ("persistentvolumeclaim", format!("{name}-data")),
            };
            let tolerate = if resource == "deployment" {
                ""
            } else {
                " --ignore-not-found"
            };
            format!(
                "kubectl delete {resource} {} -n {}{tolerate}",
                sh_quote(&object),
                sh_quote(ns)
            )
        })
        .collect();
    let mut shown = exact(commands, vec![]);
    if let Some(pvc) = data_kept {
        shown.notes.insert(0, format!("The volume {pvc} is kept."));
    }
    shown
}

const CREDENTIAL_WORDS: &[&str] = &[
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "PASSWD",
    "PWD",
    "PASS",
    "KEY",
    "CREDENTIAL",
    "PRIVATE",
    "AUTH",
    "DSN",
];
const HIDDEN: &str = "<hidden>";

fn credential_name(s: &str) -> bool {
    let up = s.to_ascii_uppercase();
    CREDENTIAL_WORDS.iter().any(|w| up.contains(w))
}

/// `scheme://user:password@host`.
fn url_with_login(s: &str) -> bool {
    s.split("://")
        .skip(1)
        .any(|rest| rest.split('/').next().is_some_and(|a| a.contains('@')))
}

/// Hide what looks like a credential in a container's env, command and args. Returns whether anything was hidden.
fn hide_in_container(c: &mut Value) -> bool {
    let mut hidden = false;
    if let Some(env) = c.get_mut("env").and_then(Value::as_array_mut) {
        for e in env {
            let by_name = e["name"].as_str().is_some_and(credential_name);
            let Some(v) = e["value"].as_str() else {
                continue;
            };
            if by_name || url_with_login(v) {
                e["value"] = json!(HIDDEN);
                hidden = true;
            }
        }
    }
    for field in ["command", "args"] {
        let Some(words) = c.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        let mut next_is_secret = false;
        for w in words {
            let Some(s) = w.as_str().map(str::to_string) else {
                continue;
            };
            // `$(NAME)` is a reference the kubelet fills in from the env, not the value.
            let reference = s.starts_with("$(") && s.ends_with(')');
            let assigns = s
                .split_once('=')
                .is_some_and(|(k, v)| credential_name(k) && !v.starts_with("$("));
            // A `sh -c "..."` script or any word with spaces can carry a secret anywhere in it.
            let script = s.contains(' ') && credential_name(&s);
            if !reference && (next_is_secret || assigns || script || url_with_login(&s)) {
                *w = json!(HIDDEN);
                hidden = true;
            }
            next_is_secret = s.starts_with('-') && !s.contains('=') && credential_name(&s);
        }
    }
    hidden
}

/// The YAML and commands for a deploy. `secret_name` and `secret_keys` describe the Secret without its values;
/// the other objects are the ones the server creates.
pub fn app_deploy(
    ns: &str,
    secret: Option<(&str, Vec<&String>)>,
    pvc: Option<&Value>,
    deployment: &Value,
    service: Option<&Value>,
) -> Shown {
    let mut commands = Vec::new();
    let mut notes = Vec::new();
    let mut is_exact = true;
    if let Some((name, keys)) = secret {
        let literals: String = keys
            .iter()
            .map(|k| format!(" --from-literal={}", sh_quote(&format!("{k}=REPLACE_ME"))))
            .collect();
        commands.push(format!(
            "kubectl create secret generic {} -n {}{literals}",
            sh_quote(name),
            sh_quote(ns)
        ));
        is_exact = false;
        notes.push("The Secret's values are never shown. Put your own in place of REPLACE_ME; the Secret made here also lacks Veyron's labels.".to_string());
    }
    let mut deployment = deployment.clone();
    let mut hidden = false;
    if let Some(cs) = deployment["spec"]["template"]["spec"]["containers"].as_array_mut() {
        for c in cs {
            hidden |= hide_in_container(c);
        }
    }
    if hidden {
        is_exact = false;
        notes.push("Values that look like credentials are shown as <hidden>; fill them in before applying. The drift check will not match until you do.".to_string());
    }
    let docs: Vec<String> = [pvc, Some(&deployment), service]
        .into_iter()
        .flatten()
        .filter_map(|o| serde_yml::to_string(o).ok())
        .collect();
    commands.push("kubectl create -f app.yaml".to_string());
    notes.push("Save the YAML as app.yaml. The namespace must already exist.".to_string());
    notes.push(AUDIT_NOTE.to_string());
    Shown {
        commands,
        yaml: Some(docs.join("---\n")),
        exact: is_exact,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_quoted_so_the_shell_reads_them_literally() {
        assert_eq!(sh_quote("web-1"), "web-1");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a b;rm"), "'a b;rm'");
        assert_eq!(sh_quote("it's $(x)"), r"'it'\''s $(x)'");
        let c = patch_command("deployment", "n s", "x;y", "merge", &json!({"a": "o'hara"}));
        assert_eq!(
            c,
            r#"kubectl patch deployment 'x;y' -n 'n s' --type=merge -p '{"a":"o'\''hara"}'"#
        );
    }

    #[test]
    fn remove_lists_each_object_and_says_the_volume_stays() {
        let s = app_remove(
            "shop",
            "db",
            &["Deployment".into(), "Secret".into()],
            Some("db-data"),
        );
        assert_eq!(
            s.commands,
            [
                "kubectl delete deployment db -n shop",
                "kubectl delete secret db-credentials -n shop --ignore-not-found"
            ]
        );
        assert!(s.notes[0].contains("db-data is kept"));
        assert!(s.exact);
    }

    #[test]
    fn a_deploy_never_shows_a_secret_value() {
        let dep = json!({"kind": "Deployment", "spec": {"template": {"spec": {"containers": [{
            "env": [
                {"name": "API_TOKEN", "value": "s3cr3t-a"},
                {"name": "DATABASE_URL", "value": "postgres://u:s3cr3t-b@db/x"},
                {"name": "LOG_LEVEL", "value": "debug"},
            ],
            "command": ["sh", "-c", "PASSWORD=s3cr3t-c run"],
            "args": ["--password", "s3cr3t-d", "--api-key=s3cr3t-e", "--requirepass", "$(REDIS_PASSWORD)"],
        }]}}}});
        let key = "POSTGRES_PASSWORD".to_string();
        let s = app_deploy(
            "shop",
            Some(("db-credentials", vec![&key])),
            None,
            &dep,
            None,
        );
        let all = format!("{:?}", s);
        assert!(!all.contains("s3cr3t"), "{all}");
        let yaml = s.yaml.unwrap();
        assert!(yaml.contains("debug"));
        assert!(yaml.contains("$(REDIS_PASSWORD)"));
        assert!(!s.exact);
        assert!(s.commands[0].contains("--from-literal=POSTGRES_PASSWORD=REPLACE_ME"));
    }

    #[test]
    fn a_deploy_without_secrets_is_exact() {
        let s = app_deploy("web", None, None, &json!({"kind": "Deployment"}), None);
        assert!(s.exact);
        assert_eq!(s.commands, ["kubectl create -f app.yaml"]);
    }
}
