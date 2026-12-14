// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! How the CLI prints a failed command.
//!
//! `main` used to return the `anyhow::Error`, so Rust printed its Debug form: for a missing VM that was
//! `ApiError: machines.kairon.zyvor.dev "nope" not found: NotFound (ErrorResponse { status: "Failure", ... })`
//! followed by a `Caused by:` block repeating it. This keeps the Kubernetes API server's own message, adds what to
//! do next for the common codes, and prints the rest of the chain on one line.

use kube::core::ErrorResponse;

/// The message printed after `Error: ` for a failed command.
pub fn render(err: &anyhow::Error) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut hint: Option<&'static str> = None;
    for cause in err.chain() {
        if let Some(kube::Error::Api(resp)) = cause.downcast_ref::<kube::Error>() {
            parts.push(api_message(resp));
            hint = hint.or_else(|| api_hint(resp));
            // the API error is the root cause; anything below it just repeats it
            break;
        }
        let text = cause.to_string();
        // contexts that already embed their source ("a: b") would print it twice
        if parts.last().is_some_and(|prev| prev.ends_with(&text)) {
            continue;
        }
        parts.push(text);
    }
    let mut out = parts.join(": ");
    if let Some(h) = hint {
        out.push_str("\n  ");
        out.push_str(h);
    }
    out
}

/// The name in `machinesnapshots.kairon.zyvor.dev "x" not found`, when that is what the server said.
fn missing_snapshot(resp: &ErrorResponse) -> Option<&str> {
    if resp.code != 404 || !resp.message.starts_with("machinesnapshots") {
        return None;
    }
    let rest = resp.message.split_once('"')?.1;
    Some(rest.split_once('"')?.0)
}

fn api_message(resp: &ErrorResponse) -> String {
    if let Some(name) = missing_snapshot(resp) {
        return format!("snapshot '{name}' was not found");
    }
    if resp.message.is_empty() {
        format!(
            "the Kubernetes API server answered {} {}",
            resp.code, resp.reason
        )
    } else {
        resp.message.clone()
    }
}

fn api_hint(resp: &ErrorResponse) -> Option<&'static str> {
    if missing_snapshot(resp).is_some() {
        return Some(
            "Run `veyron snapshot-list` to see the snapshots that exist (for another namespace: `veyron --namespace NS snapshot-list`).",
        );
    }
    match resp.code {
        401 => Some(
            "The cluster rejected your credentials. Check your kubeconfig (KUBECONFIG, or --kubeconfig).",
        ),
        403 => Some(
            "Your kubeconfig user is not allowed to do that. Ask a cluster admin for access, or check which user you are with `kubectl auth whoami`.",
        ),
        404 => Some(
            "Run `veyron ls` to see the names that exist (for another namespace: `veyron --namespace NS ls`).",
        ),
        409 if resp.reason == "AlreadyExists" => {
            Some("Pick another name, or delete the existing one with `veyron delete NAME`.")
        }
        409 => Some("The object changed while the command ran. Run it again."),
        422 => Some("The cluster refused the request as invalid. Check the values you passed."),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::render;
    use kube::core::ErrorResponse;

    fn api(code: u16, reason: &str, message: &str) -> anyhow::Error {
        anyhow::Error::new(kube::Error::Api(ErrorResponse {
            status: "Failure".into(),
            message: message.into(),
            reason: reason.into(),
            code,
        }))
    }

    #[test]
    fn a_missing_machine_prints_the_servers_message_and_a_next_step_without_the_struct_dump() {
        let e = api(
            404,
            "NotFound",
            "machines.kairon.zyvor.dev \"nope\" not found",
        );
        let out = render(&e);
        assert!(
            out.starts_with("machines.kairon.zyvor.dev \"nope\" not found"),
            "{out}"
        );
        assert!(out.contains("veyron ls"), "{out}");
        for raw in [
            "ErrorResponse",
            "ApiError",
            "Caused by",
            "status: \"Failure\"",
        ] {
            assert!(!out.contains(raw), "{raw} leaked: {out}");
        }
    }

    #[test]
    fn a_context_keeps_the_cause_so_a_duplicate_create_says_already_exists() {
        let e = api(
            409,
            "AlreadyExists",
            "machines.kairon.zyvor.dev \"fresh-1\" already exists",
        )
        .context("creating Machine default/fresh-1")
        .context("Failed to create VM");
        let out = render(&e);
        assert!(out.starts_with("Failed to create VM: creating Machine default/fresh-1: machines.kairon.zyvor.dev \"fresh-1\" already exists"), "{out}");
        assert!(out.contains("Pick another name"), "{out}");
    }

    #[test]
    fn a_missing_snapshot_says_so_and_points_to_snapshot_list() {
        let e = api(
            404,
            "NotFound",
            "machinesnapshots.kairon.zyvor.dev \"x\" not found",
        )
        .context("Failed to restore");
        let out = render(&e);
        assert!(
            out.starts_with("Failed to restore: snapshot 'x' was not found"),
            "{out}"
        );
        assert!(out.contains("veyron snapshot-list"), "{out}");
        assert!(!out.contains("veyron ls"), "{out}");
        assert!(!out.contains("ApiError"), "{out}");
    }

    #[test]
    fn forbidden_and_unauthorized_say_what_to_check() {
        assert!(render(&api(403, "Forbidden", "machines is forbidden")).contains("not allowed"));
        assert!(render(&api(401, "Unauthorized", "Unauthorized")).contains("kubeconfig"));
    }

    #[test]
    fn a_plain_error_chain_is_one_line_without_repeating_itself() {
        let e = anyhow::anyhow!("connection refused").context("connecting to the cluster");
        assert_eq!(render(&e), "connecting to the cluster: connection refused");
        let twice = anyhow::anyhow!("boom").context("step failed: boom");
        assert_eq!(render(&twice), "step failed: boom");
    }
}
