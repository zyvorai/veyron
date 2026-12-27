// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron egress-*`: inspect and change the egress policy of an existing Kairon VM.
//!
//! The policy lives in the Machine's `spec.network.egress`; kairon-node reconciles it onto the
//! running guest, so these commands read and patch the Machine through the kubeconfig, exactly
//! as the HTTP API does, and need no API login and no node relay. Policy building and
//! validation are the API's own ([`crate::kairon::egress`]); this file only adds the CLI
//! plumbing, the change preview and the output formats.

use anyhow::{Context, Result, bail};
use kube::api::{Api, Patch, PatchParams};
use serde::Serialize;
use serde_json::json;

use crate::kairon::Machine;
use crate::kairon::egress::{
    ANN_TEMPLATE, BUILTIN_DEFAULT_PRESET, EgressMode, EgressPolicy, EgressProto, EgressRule,
    NetworkAccessRequest, PlatformEndpoints, Preset, describe_rule, presets, validate,
};
use crate::output::OutputFormat;

/// One line on what a VM without its own rules gets, shown by `egress-show`.
pub const DEFAULT_ALLOWLIST_NOTE: &str = "New Linux VMs on user-mode networking start with the \
'platform-packages' allow-list (Veyron API, cluster DNS and the OS package mirrors); everything \
else is dropped. Override per namespace with the veyron.io/default-egress-preset annotation.";

/// Help text for `egress-add --proto`, kept here so a test can pin it.
pub const ADD_AFTER_HELP: &str = "Examples:\n  veyron egress-add demo --cidr 203.0.113.0/24 --port 443 --note \"partner API\" --dry-run\n  veyron egress-add demo --cidr 10.1.0.5/32 --port 5432 --yes\n  Adds one rule to the VM's own allow-list. Takes effect on the running guest; asks first unless --yes.";

pub const APPLY_AFTER_HELP: &str = "Examples:\n  veyron egress-presets\n  veyron egress-apply demo --preset platform --dry-run\n  veyron egress-apply demo --preset web --yes\n  REPLACES the VM's policy with the preset. Takes effect on the running guest; asks first unless --yes.\n  Presets resolve Veyron's own addresses from this shell's environment (VEYRON_POD_CIDR, VEYRON_API_CLUSTER_IP, ...); check the rules in the preview.";

fn parse_output(output: &str) -> Result<OutputFormat> {
    OutputFormat::parse_format(output)
        .with_context(|| format!("unknown output format '{output}'; use table, json or yaml"))
}

fn mode_name(m: EgressMode) -> &'static str {
    match m {
        EgressMode::Loopback => "loopback",
        EgressMode::Allowlist => "allowlist",
        EgressMode::Audit => "audit",
        EgressMode::Open => "open",
    }
}

fn proto_str(p: EgressProto) -> &'static str {
    match p {
        EgressProto::Any => "any",
        EgressProto::Tcp => "tcp",
        EgressProto::Udp => "udp",
    }
}

/// `tcp`, `udp` (or `any`) as written on the command line.
pub fn parse_proto(s: &str) -> Result<EgressProto, String> {
    match s.to_ascii_lowercase().as_str() {
        "tcp" => Ok(EgressProto::Tcp),
        "udp" => Ok(EgressProto::Udp),
        "any" => Ok(EgressProto::Any),
        other => Err(format!("unknown protocol '{other}'; use tcp or udp")),
    }
}

/// What `egress-show` reports.
#[derive(Debug, Serialize, PartialEq)]
pub struct EgressView {
    pub namespace: String,
    pub name: String,
    /// `vm` when the Machine carries its own policy, `inherited` when it follows the node default.
    pub source: &'static str,
    pub mode: Option<EgressMode>,
    pub rules: Vec<EgressRule>,
    pub default_allowlist: &'static str,
}

pub fn view_of(ns: &str, name: &str, policy: Option<&EgressPolicy>) -> EgressView {
    EgressView {
        namespace: ns.into(),
        name: name.into(),
        source: if policy.is_some() { "vm" } else { "inherited" },
        mode: policy.map(|p| p.mode),
        rules: policy.map(|p| p.rules.clone()).unwrap_or_default(),
        default_allowlist: DEFAULT_ALLOWLIST_NOTE,
    }
}

fn rule_row(r: &EgressRule) -> String {
    format!(
        "{:<20} {:<6} {:<6} {}",
        r.cidr,
        proto_str(r.proto),
        r.port
            .map(|p| p.to_string())
            .unwrap_or_else(|| "all".into()),
        r.note.as_deref().unwrap_or("")
    )
}

pub fn render_view(v: &EgressView) -> String {
    let mut out = String::new();
    out.push_str(&format!("VM:   {}/{}\n", v.namespace, v.name));
    match v.mode {
        Some(m) => out.push_str(&format!("Mode: {}\n", mode_name(m))),
        None => out.push_str(
            "Mode: inherited (the VM has no policy of its own; the node default applies)\n",
        ),
    }
    if !v.rules.is_empty() {
        out.push_str(&format!(
            "\n{:<20} {:<6} {:<6} {}\n",
            "CIDR", "PROTO", "PORT", "NOTE"
        ));
        for r in &v.rules {
            out.push_str(&rule_row(r));
            out.push('\n');
        }
    } else if v.mode == Some(EgressMode::Allowlist) {
        out.push_str("\nAllow-list is empty: nothing is reachable.\n");
    }
    out.push_str(&format!("\n{}\n", v.default_allowlist));
    out
}

pub fn render_presets(list: &[Preset]) -> String {
    let mut out = format!(
        "{:<18} {:<10} {:<7} {:<6} {}\n",
        "ID", "MODE", "RISK", "RULES", "DESCRIPTION"
    );
    for p in list {
        out.push_str(&format!(
            "{:<18} {:<10} {:<7} {:<6} {}\n",
            p.id,
            mode_name(p.mode),
            p.risk,
            p.rules.len(),
            p.description
        ));
    }
    out
}

/// Replace the policy with a preset, validated like `PUT /vms/:ns/:name/egress`.
pub fn build_apply(
    preset_id: &str,
    ep: &PlatformEndpoints,
    template: Option<&str>,
) -> Result<EgressPolicy, String> {
    NetworkAccessRequest {
        preset: Some(preset_id.to_string()),
        mode: None,
        rules: vec![],
    }
    .resolve(ep, template)
}

/// Append one rule to the VM's own policy. A VM without a policy, or in `open`/`audit` mode,
/// is refused: adding a rule there would silently turn it into a different policy.
pub fn build_add(current: Option<&EgressPolicy>, rule: EgressRule) -> Result<EgressPolicy, String> {
    let Some(cur) = current else {
        return Err(
            "the VM has no egress policy of its own (it follows the node default); \
                    start from a preset with `veyron egress-apply VM --preset NAME`"
                .into(),
        );
    };
    if matches!(cur.mode, EgressMode::Open | EgressMode::Audit) {
        return Err(format!(
            "the VM is in {} mode, which allows everything; adding a rule would not restrict \
             it. Pick a preset with `veyron egress-apply VM --preset NAME` first",
            mode_name(cur.mode)
        ));
    }
    let mut next = cur.clone();
    if !next.rules.contains(&rule) {
        next.rules.push(rule);
    }
    // A loopback policy with a rule means an allow-list.
    next.mode = EgressMode::Allowlist;
    validate(&next)?;
    Ok(next)
}

/// Human-readable difference, empty when nothing changes.
pub fn diff(old: Option<&EgressPolicy>, new: &EgressPolicy) -> Vec<String> {
    let mut out = Vec::new();
    let old_mode = old.map(|p| mode_name(p.mode)).unwrap_or("inherited");
    if old_mode != mode_name(new.mode) {
        out.push(format!("mode: {old_mode} -> {}", mode_name(new.mode)));
    }
    let empty = Vec::new();
    let old_rules = old.map(|p| &p.rules).unwrap_or(&empty);
    for r in old_rules.iter().filter(|r| !new.rules.contains(r)) {
        out.push(format!("- {}", describe_rule(r)));
    }
    for r in new.rules.iter().filter(|r| !old_rules.contains(r)) {
        out.push(format!("+ {}", describe_rule(r)));
    }
    out
}

/// Merge patch pinned to the `resourceVersion` it was computed from, so a concurrent edit
/// fails with 409 instead of being overwritten (same shape as the API's).
pub fn egress_patch(resource_version: Option<&str>, policy: &EgressPolicy) -> serde_json::Value {
    json!({
        "metadata": {"resourceVersion": resource_version},
        "spec": {"network": {"egress": policy}},
    })
}

fn print_plan(
    ns: &str,
    name: &str,
    old: Option<&EgressPolicy>,
    new: &EgressPolicy,
    ep: &PlatformEndpoints,
    preset: bool,
) {
    println!("Egress policy for VM {ns}/{name}:");
    for line in diff(old, new) {
        println!("  {line}");
    }
    if preset {
        let unset: Vec<&str> = [
            (ep.cluster_ip.is_none(), "VEYRON_API_CLUSTER_IP"),
            (ep.node_ip.is_none(), "VEYRON_API_NODE_HOST"),
            (ep.pod_cidr_source.starts_with("default"), "VEYRON_POD_CIDR"),
        ]
        .iter()
        .filter(|(missing, _)| *missing)
        .map(|(_, n)| *n)
        .collect();
        if !unset.is_empty() {
            println!(
                "  note: Veyron's own addresses come from this shell's environment; {} not set, so those rules use defaults or are omitted. Check the list above lets the guest agent reach Veyron.",
                unset.join(", ")
            );
        }
    }
}

async fn fetch_machine(ns: &str, name: &str) -> Result<(Api<Machine>, Machine)> {
    let client = crate::kube::KubeClient::new().await?;
    // The rules built next name the cluster DNS, which a shell outside the cluster has to ask for.
    crate::kairon::egress::discover_cluster_dns(&client.client()).await;
    let api: Api<Machine> = Api::namespaced(client.client(), ns);
    let m = api
        .get_opt(name)
        .await
        .with_context(|| format!("reading VM {ns}/{name}"))?
        .with_context(|| format!("VM {ns}/{name} not found"))?;
    Ok((api, m))
}

fn policy_of(m: &Machine) -> Option<EgressPolicy> {
    m.spec.network.as_ref().and_then(|n| n.egress.clone())
}

fn template_of(m: &Machine) -> Option<String> {
    m.metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(ANN_TEMPLATE))
        .cloned()
}

fn platform_endpoints() -> PlatformEndpoints {
    PlatformEndpoints::from_env(&|k| std::env::var(k).ok())
}

pub async fn handle_egress_show(vm: String, output: String, namespace: &str) -> Result<()> {
    let fmt = parse_output(&output)?;
    let (_, m) = fetch_machine(namespace, &vm).await?;
    let view = view_of(namespace, &vm, policy_of(&m).as_ref());
    match fmt {
        OutputFormat::Table => print!("{}", render_view(&view)),
        other => println!("{}", crate::output::format_output(&view, other)?),
    }
    Ok(())
}

pub fn handle_egress_presets(output: String) -> Result<()> {
    let fmt = parse_output(&output)?;
    let list = presets(&platform_endpoints(), None);
    match fmt {
        OutputFormat::Table => {
            print!("{}", render_presets(&list));
            println!(
                "\nDefault for new Linux VMs: {BUILTIN_DEFAULT_PRESET}. Apply with `veyron egress-apply VM --preset ID`."
            );
        }
        other => println!("{}", crate::output::format_output(&list, other)?),
    }
    Ok(())
}

/// Shared tail of apply/add: preview, honour `--dry-run`, confirm, patch.
async fn commit(
    api: &Api<Machine>,
    m: &Machine,
    new: EgressPolicy,
    dry_run: bool,
    yes: bool,
    ep: &PlatformEndpoints,
    preset: bool,
) -> Result<()> {
    let ns = m.metadata.namespace.as_deref().unwrap_or("default");
    let name = m.metadata.name.as_deref().unwrap_or_default();
    let old = policy_of(m);
    if old.as_ref() == Some(&new) {
        println!("VM {ns}/{name} already has this policy; nothing to change.");
        return Ok(());
    }
    print_plan(ns, name, old.as_ref(), &new, ep, preset);
    if dry_run {
        println!("Dry run: nothing was changed.");
        return Ok(());
    }
    if !yes {
        let prompt =
            format!("Change egress policy of VM '{name}'? It takes effect on the running guest");
        if !super::confirm(&prompt)? {
            println!("Cancelled");
            return Ok(());
        }
    }
    let patch = egress_patch(m.metadata.resource_version.as_deref(), &new);
    api.patch(name, &PatchParams::default(), &Patch::Merge(&patch))
        .await
        .map_err(|e| match &e {
            kube::Error::Api(ae) if ae.code == 409 => {
                anyhow::anyhow!("the VM changed while saving; retry: {}", ae.message)
            }
            _ => anyhow::Error::from(e),
        })?;
    println!("Egress policy of VM {ns}/{name} updated.");
    Ok(())
}

pub async fn handle_egress_apply(
    vm: String,
    preset: String,
    dry_run: bool,
    yes: bool,
    namespace: &str,
) -> Result<()> {
    let (api, m) = fetch_machine(namespace, &vm).await?;
    let ep = platform_endpoints();
    let new = match build_apply(&preset, &ep, template_of(&m).as_deref()) {
        Ok(p) => p,
        Err(e) => bail!("{e}"),
    };
    commit(&api, &m, new, dry_run, yes, &ep, true).await
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_egress_add(
    vm: String,
    cidr: String,
    port: u16,
    proto: String,
    note: Option<String>,
    dry_run: bool,
    yes: bool,
    namespace: &str,
) -> Result<()> {
    let proto = parse_proto(&proto).map_err(anyhow::Error::msg)?;
    let rule = EgressRule::new(&cidr, proto, Some(port), note.as_deref().unwrap_or(""));
    let (api, m) = fetch_machine(namespace, &vm).await?;
    let new = build_add(policy_of(&m).as_ref(), rule).map_err(anyhow::Error::msg)?;
    commit(&api, &m, new, dry_run, yes, &platform_endpoints(), false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep() -> PlatformEndpoints {
        PlatformEndpoints::from_env(&|_| None)
    }

    fn allow(rules: Vec<EgressRule>) -> EgressPolicy {
        EgressPolicy {
            mode: EgressMode::Allowlist,
            rules,
        }
    }

    fn rule(cidr: &str, port: u16) -> EgressRule {
        EgressRule::new(cidr, EgressProto::Tcp, Some(port), "")
    }

    #[test]
    fn proto_parsing() {
        assert_eq!(parse_proto("TCP").unwrap(), EgressProto::Tcp);
        assert_eq!(parse_proto("udp").unwrap(), EgressProto::Udp);
        assert!(parse_proto("icmp").unwrap_err().contains("tcp or udp"));
    }

    #[test]
    fn add_appends_and_keeps_existing() {
        let cur = allow(vec![rule("10.0.0.0/8", 443)]);
        let next = build_add(Some(&cur), rule("203.0.113.0/24", 443)).unwrap();
        assert_eq!(next.rules.len(), 2);
        assert_eq!(next.mode, EgressMode::Allowlist);
    }

    #[test]
    fn add_is_idempotent() {
        let cur = allow(vec![rule("10.0.0.0/8", 443)]);
        assert_eq!(build_add(Some(&cur), rule("10.0.0.0/8", 443)).unwrap(), cur);
    }

    #[test]
    fn add_rejects_bad_cidr_with_the_api_error() {
        let cur = allow(vec![]);
        let e = build_add(Some(&cur), rule("not-a-cidr", 443)).unwrap_err();
        assert!(!e.is_empty());
        assert!(build_add(Some(&cur), rule("10.0.0.0/33", 443)).is_err());
    }

    #[test]
    fn add_rejects_long_note() {
        let r = EgressRule::new("10.0.0.0/8", EgressProto::Tcp, Some(1), &"x".repeat(201));
        assert!(
            build_add(Some(&allow(vec![])), r)
                .unwrap_err()
                .contains("200")
        );
    }

    #[test]
    fn add_refuses_inherited_and_open() {
        let e = build_add(None, rule("10.0.0.0/8", 1)).unwrap_err();
        assert!(e.contains("egress-apply"), "{e}");
        let open = EgressPolicy {
            mode: EgressMode::Open,
            rules: vec![],
        };
        assert!(
            build_add(Some(&open), rule("10.0.0.0/8", 1))
                .unwrap_err()
                .contains("open mode")
        );
    }

    #[test]
    fn add_to_loopback_becomes_allowlist() {
        let lo = EgressPolicy::default();
        let next = build_add(Some(&lo), rule("10.0.0.0/8", 1)).unwrap();
        assert_eq!(next.mode, EgressMode::Allowlist);
        assert_eq!(diff(Some(&lo), &next)[0], "mode: loopback -> allowlist");
    }

    #[test]
    fn apply_unknown_preset_lists_valid_ids() {
        let e = build_apply("nope", &ep(), None).unwrap_err();
        assert!(e.contains("unknown egress preset"), "{e}");
        assert!(e.contains("platform-packages"), "{e}");
    }

    #[test]
    fn apply_known_preset_validates() {
        let p = build_apply("platform", &ep(), None).unwrap();
        assert_eq!(p.mode, EgressMode::Allowlist);
        assert!(!p.rules.is_empty());
    }

    #[test]
    fn diff_shows_adds_removes_and_mode() {
        let old = allow(vec![rule("10.0.0.0/8", 1), rule("10.1.0.0/16", 2)]);
        let new = EgressPolicy {
            mode: EgressMode::Open,
            rules: vec![rule("10.0.0.0/8", 1), rule("192.168.0.0/16", 3)],
        };
        let d = diff(Some(&old), &new);
        assert_eq!(d[0], "mode: allowlist -> open");
        assert!(d.contains(&"- 10.1.0.0/16 tcp/2".to_string()), "{d:?}");
        assert!(d.contains(&"+ 192.168.0.0/16 tcp/3".to_string()), "{d:?}");
        assert_eq!(d.len(), 3);
        assert!(diff(Some(&old), &old).is_empty());
    }

    #[test]
    fn diff_from_inherited() {
        let d = diff(None, &allow(vec![rule("10.0.0.0/8", 1)]));
        assert_eq!(d[0], "mode: inherited -> allowlist");
    }

    #[test]
    fn patch_is_pinned_to_resource_version() {
        let p = egress_patch(Some("42"), &allow(vec![rule("10.0.0.0/8", 1)]));
        assert_eq!(p["metadata"]["resourceVersion"], "42");
        assert_eq!(p["spec"]["network"]["egress"]["mode"], "allowlist");
        assert_eq!(
            p["spec"]["network"]["egress"]["rules"][0]["cidr"],
            "10.0.0.0/8"
        );
    }

    #[test]
    fn show_renders_rules_and_default_note() {
        let pol = allow(vec![EgressRule::new(
            "10.0.0.0/8",
            EgressProto::Tcp,
            Some(443),
            "api",
        )]);
        let s = render_view(&view_of("default", "demo", Some(&pol)));
        assert!(s.contains("Mode: allowlist"), "{s}");
        assert!(s.contains("10.0.0.0/8"), "{s}");
        assert!(s.contains("platform-packages"), "{s}");
        let inh = render_view(&view_of("default", "demo", None));
        assert!(inh.contains("inherited"), "{inh}");
        assert!(render_view(&view_of("d", "x", Some(&allow(vec![])))).contains("empty"));
    }

    #[test]
    fn show_json_has_source_and_mode() {
        let v = serde_json::to_value(view_of("d", "x", None)).unwrap();
        assert_eq!(v["source"], "inherited");
        assert!(v["mode"].is_null());
    }

    #[test]
    fn presets_table_lists_every_preset() {
        let s = render_presets(&presets(&ep(), None));
        for id in [
            "isolated",
            "platform",
            "platform-packages",
            "web",
            "private",
            "learn",
            "open",
        ] {
            assert!(s.contains(id), "{id} missing: {s}");
        }
    }

    #[test]
    fn output_format_is_validated() {
        assert!(parse_output("json").is_ok());
        assert!(
            parse_output("xml")
                .unwrap_err()
                .to_string()
                .contains("table, json or yaml")
        );
    }

    #[test]
    fn help_text_names_dry_run_and_yes() {
        assert!(ADD_AFTER_HELP.contains("--dry-run") && ADD_AFTER_HELP.contains("--yes"));
        assert!(APPLY_AFTER_HELP.contains("REPLACES"));
    }
}
