// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Kairon sandboxes: QEMU Machines, forked from a running parent when
//! `VEYRON_SANDBOX_KAIRON_PARENT` (a Machine name in the sandbox namespace) is set,
//! which starts in well under a second. Exec goes through the kairon-node relay.

use std::collections::{BTreeMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use k8s_openapi::api::core::v1::Namespace;
use kube::api::{
    Api, ApiResource, DeleteParams, DynamicObject, ListParams, Patch, PatchParams, PostParams,
};
use kube::core::GroupVersionKind;

use super::{
    ANN_CREATED, ANN_EXPIRES, ANN_INTERNET, ANN_OWNER, ExecResult, LABEL_SANDBOX, LABEL_STATE,
    STATE_CLAIMED, Sandbox, namespace, new_id,
};
use crate::kairon::relay::{ExecRequest, RelayTarget};
use crate::kairon::{ANNOTATION_FORK_FROM, LABEL_MANAGED_BY, Machine, RuntimeSpec};

pub fn fork_parent() -> Option<String> {
    std::env::var("VEYRON_SANDBOX_KAIRON_PARENT")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// The sandbox namespace as Veyron creates it. Unlike the KubeVirt path
/// (`sandbox::kubevirt::ensure_namespace`) this has no ingress/egress
/// NetworkPolicy: Kairon sandboxes are governed by `spec.network.egress` on the Machine.
fn sandbox_namespace_object(ns: &str) -> Result<Namespace> {
    Ok(serde_json::from_value(serde_json::json!({
        "metadata": {"name": ns, "labels": {"veyron.io/sandbox-namespace": "true"}}
    }))?)
}

/// Create the sandbox namespace if it is missing; without it every Machine create fails.
async fn ensure_namespace(client: &kube::Client) -> Result<()> {
    let ns = namespace();
    let ns_api: Api<Namespace> = Api::all(client.clone());
    if ns_api.get_opt(&ns).await?.is_some() {
        return Ok(());
    }
    match ns_api
        .create(&PostParams::default(), &sandbox_namespace_object(&ns)?)
        .await
    {
        // Another request created it between the get and the create.
        Ok(_) | Err(kube::Error::Api(kube::core::ErrorResponse { code: 409, .. })) => Ok(()),
        Err(e) => Err(e).with_context(|| format!("create sandbox namespace '{ns}'")),
    }
}

fn api(client: &kube::Client) -> Api<Machine> {
    Api::namespaced(client.clone(), &namespace())
}

/// The runtime id whose guest agent has answered. Kairon reports a machine `Running` as
/// soon as it boots, minutes before cloud-init has installed the agent exec and files
/// use. The value is the runtime id, so a machine that gets a new runtime is asked again.
const ANN_AGENT_RUNTIME: &str = "veyron.io/sandbox-agent-runtime";

/// Seconds the guest gets to run the readiness command.
const PROBE_SECS: u64 = 5;
/// How long after an unanswered probe before the same sandbox is asked again.
const PROBE_GAP: Duration = Duration::from_secs(3);

/// Sandboxes with a probe in flight, so lists and the create loop do not pile them up.
static PROBING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// The runtime id of a booted machine whose agent has not answered yet.
fn unconfirmed_runtime(m: &Machine) -> Option<&str> {
    let id = m.runtime_id().filter(|_| m.phase() == "Running")?;
    let confirmed = m
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(ANN_AGENT_RUNTIME));
    (confirmed.map(String::as_str) != Some(id)).then_some(id)
}

async fn probe_agent(client: &kube::Client, m: &Machine) -> Result<()> {
    let target = RelayTarget::for_machine(client, m).await?;
    let r = if uses_vsock_agent(m) {
        target.agent_exec("true", PROBE_SECS).await?
    } else {
        target.exec(&ExecRequest::shell("true", PROBE_SECS)).await?
    };
    if r.exit_code != 0 {
        bail!("readiness command exited {}", r.exit_code);
    }
    Ok(())
}

/// Ask an unconfirmed sandbox's agent in the background and record the answer on the
/// Machine, so a list is never held up by a guest that is still booting.
fn confirm_agent(client: &kube::Client, m: &Machine) {
    let Some(id) = unconfirmed_runtime(m).map(str::to_string) else {
        return;
    };
    let name = m.name().to_string();
    if !PROBING.lock().is_ok_and(|mut p| p.insert(name.clone())) {
        return;
    }
    let (client, m) = (client.clone(), m.clone());
    tokio::spawn(async move {
        let patch = serde_json::json!({"metadata": {"annotations": {ANN_AGENT_RUNTIME: id}}});
        let done = match probe_agent(&client, &m).await {
            Ok(()) => api(&client)
                .patch(&name, &PatchParams::default(), &Patch::Merge(&patch))
                .await
                .map(drop)
                .map_err(anyhow::Error::from),
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            log::debug!("sandbox {name}: guest agent not ready: {e:#}");
            tokio::time::sleep(PROBE_GAP).await;
        }
        if let Ok(mut p) = PROBING.lock() {
            p.remove(&name);
        }
    });
}

fn to_sandbox(m: &Machine) -> Sandbox {
    let ann = |k: &str| {
        m.metadata
            .annotations
            .as_ref()
            .and_then(|a| a.get(k))
            .cloned()
            .unwrap_or_default()
    };
    let idle_suspended = !ann("kairon.zyvor.dev/idle-suspended").is_empty();
    let status = match m.phase() {
        "Running" if m.runtime_id().is_some() && unconfirmed_runtime(m).is_none() => "ready",
        // Kairon reports a create it cannot make as `Error` (and keeps retrying).
        "Failed" | "Error" | "Blocked" => "failed",
        _ if idle_suspended || m.power_state() == crate::kairon::POWER_PAUSED => "paused",
        _ => "starting",
    };
    Sandbox {
        id: m.name().to_string(),
        namespace: m.namespace().to_string(),
        owner: ann(ANN_OWNER),
        status: status.into(),
        message: if status == "ready" {
            String::new()
        } else if status == "starting" && unconfirmed_runtime(m).is_some() {
            "Booted; waiting for the guest agent to answer".into()
        } else {
            m.message().unwrap_or_default().to_string()
        },
        backend: if fork_parent().is_some() {
            "kairon-fork".into()
        } else {
            format!("kairon-{}", runtime_backend())
        },
        internet: ann(ANN_INTERNET) == "true",
        created_at: ann(ANN_CREATED),
        expires_at: ann(ANN_EXPIRES),
        vm: m.name().to_string(),
        isolated: true,
        parent: m
            .metadata
            .labels
            .as_ref()
            .and_then(|l| l.get(crate::kairon::LABEL_FORKED_FROM))
            .cloned()
            .unwrap_or_default(),
        idle_suspended,
        fork_blocker: m.fork_backend_check().err().unwrap_or_default(),
    }
}

pub async fn list(client: &kube::Client) -> Result<Vec<Sandbox>> {
    let lp = ListParams::default().labels(&format!("{LABEL_SANDBOX}=true"));
    match api(client).list(&lp).await {
        Ok(l) => Ok(l
            .items
            .iter()
            .map(|m| {
                confirm_agent(client, m);
                to_sandbox(m)
            })
            .collect()),
        Err(kube::Error::Api(ae)) if ae.code == 404 => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// `spec.lifecycle` for a new sandbox: enabled when `VEYRON_SANDBOX_IDLE_SECS` is set
/// (idle action from `VEYRON_SANDBOX_IDLE_ACTION`, default `Pause`). Wake-on-connect is
/// always on so a paused sandbox resumes on its next exec; the deadline mirrors the TTL.
pub(super) fn lifecycle_spec(ttl_minutes: u64) -> Option<crate::kairon::LifecycleSpec> {
    let idle = std::env::var("VEYRON_SANDBOX_IDLE_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n > 0)?;
    let action = std::env::var("VEYRON_SANDBOX_IDLE_ACTION")
        .ok()
        .filter(|a| {
            matches!(
                a.as_str(),
                "Pause" | "Hibernate" | "Halt" | "Stop" | "Delete"
            )
        })
        .unwrap_or_else(|| "Pause".into());
    Some(crate::kairon::LifecycleSpec {
        idle_timeout_seconds: Some(idle.max(60)),
        idle_action: Some(action),
        idle_cpu_millicores: None,
        max_lifetime_seconds: Some(ttl_minutes * 60),
        wake_on_connect: Some(true),
        wake_timeout_seconds: Some(60),
    })
}

/// Boot from a prebaked FluxVM template. FluxVM then forces its own `flux-vm` runtime with a
/// vsock guest agent and ignores `spec.image`/`resources` (the template carries its own), so
/// the vsock agent console is enabled for exec/files and the image digest is not needed.
pub(super) fn apply_template(m: &mut Machine, template: &str) {
    m.spec.sandbox = Some(crate::kairon::SandboxSpec {
        template_name: Some(template.to_string()),
        ..Default::default()
    });
    m.spec.runtime = Some(RuntimeSpec {
        backend: Some("flux-vm".into()),
        kernel: None,
    });
    m.spec.guest_agent = Some(crate::kairon::GuestAgentSpec {
        enabled: false,
        console: true,
    });
}

/// Whether commands should go over FluxVM's vsock agent rather than the QEMU guest agent.
fn uses_vsock_agent(m: &Machine) -> bool {
    m.spec
        .sandbox
        .as_ref()
        .is_some_and(|s| s.template_name.is_some())
        || m.spec
            .guest_agent
            .as_ref()
            .is_some_and(|g| g.console && !g.enabled)
}

/// FluxVM backend for sandbox Machines (`VEYRON_SANDBOX_KAIRON_BACKEND`, default
/// `qemu`, the backend that takes the default user-mode network and has a guest agent;
/// `cloud-hypervisor`, `firecracker` or `flux-vm` need their own node setup).
pub(super) fn runtime_backend() -> String {
    std::env::var("VEYRON_SANDBOX_KAIRON_BACKEND")
        .ok()
        .filter(|b| {
            matches!(
                b.as_str(),
                "firecracker" | "flux-vm" | "qemu" | "cloud-hypervisor"
            )
        })
        .unwrap_or_else(|| "qemu".into())
}

/// How long a sandbox may stay failed before its create gives up: Kairon retries, so one
/// error need not be the end.
const FAILED_GRACE: Duration = Duration::from_secs(20);

/// Whether the create stops waiting. `failed_for` is how long it has been failed.
fn give_up(status: &str, failed_for: Duration) -> bool {
    status == "failed" && failed_for >= FAILED_GRACE
}

/// Annotation recording the `MachineClaim` a pool-backed sandbox came from.
pub const ANN_CLAIM: &str = "veyron.io/sandbox-claim";

/// Kairon `MachinePool` to claim sandboxes from (paused warm members resume in
/// milliseconds). Unset keeps the create-a-Machine path.
fn pool_name() -> Option<String> {
    std::env::var("VEYRON_SANDBOX_KAIRON_POOL")
        .ok()
        .filter(|p| !p.is_empty())
}

fn claim_api(client: &kube::Client) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk("kairon.zyvor.dev", "v1beta1", "MachineClaim");
    Api::namespaced_with(
        client.clone(),
        &namespace(),
        &ApiResource::from_gvk_with_plural(&gvk, "machineclaims"),
    )
}

async fn claim_from_pool(
    client: &kube::Client,
    pool: &str,
    owner: &str,
    ttl_minutes: u64,
    internet: bool,
    wait: Duration,
) -> Result<Sandbox> {
    let claim_name = new_id();
    let obj: DynamicObject = serde_json::from_value(serde_json::json!({
        "apiVersion": "kairon.zyvor.dev/v1beta1",
        "kind": "MachineClaim",
        "metadata": {"name": claim_name, "namespace": namespace(),
                     "labels": {LABEL_MANAGED_BY: "veyron"}},
        "spec": {"poolName": pool, "ttlSeconds": ttl_minutes * 60},
    }))?;
    let claims = claim_api(client);
    claims
        .create(&PostParams::default(), &obj)
        .await
        .with_context(|| format!("create MachineClaim {claim_name} on pool {pool}"))?;

    let deadline = Instant::now() + wait.max(Duration::from_secs(5));
    let machine_name = loop {
        let cur = claims.get(&claim_name).await?;
        let st = cur.data.get("status");
        if let Some(m) = st
            .and_then(|s| s.get("machineName"))
            .and_then(|v| v.as_str())
            .filter(|m| !m.is_empty())
        {
            break m.to_string();
        }
        if Instant::now() >= deadline {
            let _ = claims
                .delete(&claim_name, &DeleteParams::background())
                .await;
            bail!("pool {pool} did not bind a Machine to claim {claim_name} in time");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };

    let now = chrono::Utc::now();
    let patch = serde_json::json!({"metadata": {
        "labels": {LABEL_SANDBOX: "true", LABEL_STATE: STATE_CLAIMED, LABEL_MANAGED_BY: "veyron"},
        "annotations": {
            ANN_OWNER: owner,
            ANN_EXPIRES: (now + chrono::Duration::minutes(ttl_minutes as i64)).to_rfc3339(),
            ANN_INTERNET: internet.to_string(),
            ANN_CREATED: now.to_rfc3339(),
            ANN_CLAIM: claim_name,
        }
    }});
    api(client)
        .patch(
            &machine_name,
            &PatchParams::default(),
            &Patch::Merge(&patch),
        )
        .await
        .with_context(|| format!("label claimed Machine {machine_name} as a sandbox"))?;
    wait_until_ready(
        client,
        &machine_name,
        deadline.saturating_duration_since(Instant::now()),
    )
    .await
}

/// Follow a new sandbox until it can run commands, has plainly failed, or `wait` is over.
async fn wait_until_ready(client: &kube::Client, name: &str, wait: Duration) -> Result<Sandbox> {
    let deadline = Instant::now() + wait;
    let mut failed_since = None;
    loop {
        let m = api(client).get(name).await?;
        confirm_agent(client, &m);
        let sb = to_sandbox(&m);
        let failed_for = if sb.status == "failed" {
            failed_since.get_or_insert_with(Instant::now).elapsed()
        } else {
            failed_since = None;
            Duration::ZERO
        };
        let timed_out = Instant::now() >= deadline;
        if give_up(&sb.status, failed_for) || (timed_out && sb.status == "failed") {
            bail!(
                "sandbox {name} failed to start: {}",
                if sb.message.is_empty() {
                    "unknown"
                } else {
                    &sb.message
                }
            );
        }
        if !matches!(sb.status.as_str(), "starting" | "failed") || timed_out {
            return Ok(sb);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

pub async fn claim(
    client: &kube::Client,
    owner: &str,
    ttl_minutes: u64,
    internet: bool,
    wait: Duration,
    template: Option<&str>,
) -> Result<Sandbox> {
    if template.is_some() && pool_name().is_some() {
        bail!(
            "a template cannot be combined with VEYRON_SANDBOX_KAIRON_POOL; the pool decides what it hands out"
        );
    }
    ensure_namespace(client).await?;
    if let Some(pool) = pool_name() {
        return claim_from_pool(client, &pool, owner, ttl_minutes, internet, wait).await;
    }
    let name = new_id();
    let tpl = std::env::var("VEYRON_SANDBOX_TEMPLATE").unwrap_or_else(|_| "ubuntu-24.04".into());
    let mut cfg = crate::templates::TEMPLATES
        .get(&tpl)
        .with_context(|| format!("sandbox template '{tpl}' not found"))?;
    cfg.name = name.clone();
    cfg.namespace = namespace();
    cfg.cpu.cores = 1;
    cfg.cpu.sockets = 1;
    cfg.cpu.threads = 1;
    cfg.memory.size = std::env::var("VEYRON_SANDBOX_MEMORY").unwrap_or_else(|_| "1Gi".into());
    let backend = runtime_backend();
    // FluxVM only offers a guest-agent channel on qemu (virtio-serial) and
    // cloud-hypervisor (serial socket); firecracker and flux-vm answer 400. Where there is
    // a channel the template's cloud-init stays: it installs the agent exec and files use.
    let has_agent_channel = matches!(backend.as_str(), "qemu" | "cloud-hypervisor");
    match cfg.cloud_init.as_mut() {
        Some(ci) if has_agent_channel => {
            ci.user_data = crate::templates::refresh_guestkit_cloud_init(&ci.user_data);
        }
        _ => cfg.cloud_init = None,
    }
    let mut m = crate::kairon::machine_from_config(&cfg)?;
    // Kairon requires spec.image.digest when an OCI source is set (it is the cache key).
    let unpinned_oci = m
        .spec
        .image
        .source
        .as_ref()
        .and_then(|s| s.oci.clone())
        .filter(|_| m.spec.image.digest.is_none());
    if let Some(oci) = unpinned_oci {
        let digest = crate::kairon::oci::resolve_digest(&oci)
            .await
            .with_context(|| format!("pinning sandbox image {oci} to a digest"))?;
        m.spec.image.digest = Some(digest);
    }
    if !has_agent_channel {
        m.spec.guest_agent = None;
    }
    m.spec.runtime = Some(RuntimeSpec {
        backend: Some(backend),
        kernel: None,
    });
    if let Some(t) = template {
        apply_template(&mut m, t);
    }
    m.spec.lifecycle = lifecycle_spec(ttl_minutes);
    // User-mode guests reach nothing unless the node is told what they may: without this the
    // agent never connects and exec/files fail. Sandboxes that asked for internet also get
    // package mirrors; the rest get Veyron only.
    {
        let preset = std::env::var("VEYRON_SANDBOX_EGRESS_PRESET")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                if internet {
                    "platform-packages"
                } else {
                    "platform"
                }
                .to_string()
            });
        if preset != "none" {
            let request = crate::kairon::egress::NetworkAccessRequest {
                preset: Some(preset),
                ..Default::default()
            };
            let user_mode = m
                .spec
                .network
                .as_ref()
                .and_then(|n| n.mode.as_deref())
                .is_none_or(|mode| mode == "user");
            if user_mode {
                match crate::kairon::egress::initial_policy(
                    true,
                    Some(&tpl),
                    Some(&request),
                    &BTreeMap::new(),
                    &|k| std::env::var(k).ok().filter(|v| !v.is_empty()),
                ) {
                    Ok(policy) => {
                        m.spec.network.get_or_insert_with(Default::default).egress = policy;
                    }
                    Err(e) => log::warn!("sandbox {name}: network access preset skipped: {e}"),
                }
            }
        }
    }
    let now = chrono::Utc::now();
    let mut annotations = BTreeMap::from([
        (ANN_OWNER.to_string(), owner.to_string()),
        (
            ANN_EXPIRES.to_string(),
            (now + chrono::Duration::minutes(ttl_minutes as i64)).to_rfc3339(),
        ),
        (ANN_INTERNET.to_string(), internet.to_string()),
        (ANN_CREATED.to_string(), now.to_rfc3339()),
    ]);
    if let Some(parent) = fork_parent() {
        annotations.insert(ANNOTATION_FORK_FROM.to_string(), parent);
    }
    m.metadata.namespace = Some(namespace());
    m.metadata.annotations = Some(annotations);
    m.metadata.labels = Some(BTreeMap::from([
        (LABEL_SANDBOX.to_string(), "true".to_string()),
        (LABEL_STATE.to_string(), STATE_CLAIMED.to_string()),
        (LABEL_MANAGED_BY.to_string(), "veyron".to_string()),
    ]));
    api(client)
        .create(&PostParams::default(), &m)
        .await
        .with_context(|| format!("create sandbox Machine {name}"))?;

    wait_until_ready(client, &name, wait).await
}

pub async fn destroy(client: &kube::Client, sb: &Sandbox) -> Result<()> {
    // A pool-claimed sandbox is released through its claim so the pool refills.
    if let Ok(Some(m)) = api(client).get_opt(&sb.vm).await {
        if let Some(claim) = m
            .metadata
            .annotations
            .as_ref()
            .and_then(|a| a.get(ANN_CLAIM))
        {
            let _ = claim_api(client)
                .delete(claim, &DeleteParams::background())
                .await;
        }
    }
    match api(client)
        .delete(&sb.vm, &DeleteParams::background())
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(ae)) if ae.code == 404 => Ok(()),
        Err(e) => Err(e.into()),
    }
}

async fn relay(client: &kube::Client, sb: &Sandbox) -> Result<RelayTarget> {
    let m = api(client).get(&sb.vm).await?;
    RelayTarget::for_machine(client, &m).await
}

pub async fn exec(
    client: &kube::Client,
    sb: &Sandbox,
    command: &str,
    timeout_secs: u64,
) -> Result<ExecResult> {
    let started = Instant::now();
    let machine = api(client).get(&sb.vm).await?;
    let target = RelayTarget::for_machine(client, &machine).await?;
    let script = format!("cd /workspace 2>/dev/null || cd /root; {command}");
    let r = if uses_vsock_agent(&machine) {
        target.agent_exec(&script, timeout_secs).await?
    } else {
        target
            .exec(&ExecRequest::shell(&script, timeout_secs))
            .await?
    };
    Ok(ExecResult {
        exit_code: r.exit_code,
        timed_out: r.exit_code == 124,
        stdout: r.stdout,
        stderr: r.stderr,
        truncated: false,
        duration_ms: started.elapsed().as_millis(),
    })
}

/// The command that sets a restored guest's clock to `unix_secs`.
fn set_clock_command(unix_secs: i64) -> String {
    format!("date -u -s @{unix_secs}")
}

/// Taking a checkpoint pauses the guest and its clock does not catch up; restoring one
/// brings back the old time. A sandbox without internet cannot correct either, so set the
/// clock from ours.
pub async fn sync_clock(client: &kube::Client, sb: &Sandbox) -> Result<()> {
    let mut tries = 1;
    loop {
        let set = set_clock_command(chrono::Utc::now().timestamp());
        let failed = match exec(client, sb, &set, 10).await {
            Ok(r) if r.exit_code == 0 => return Ok(()),
            Ok(r) => anyhow::anyhow!("date exited {}: {}", r.exit_code, r.stderr.trim()),
            Err(e) => e,
        };
        // The agent can take a moment to answer again after a restore.
        if tries == 3 {
            return Err(failed);
        }
        tries += 1;
        tokio::time::sleep(PROBE_GAP).await;
    }
}

pub async fn write_file(
    client: &kube::Client,
    sb: &Sandbox,
    path: &str,
    data: &[u8],
) -> Result<()> {
    relay(client, sb).await?.put_file(path, data, None).await
}

pub async fn read_file(
    client: &kube::Client,
    sb: &Sandbox,
    path: &str,
    max: usize,
) -> Result<Vec<u8>> {
    Ok(relay(client, sb).await?.get_file(path, max).await?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{GuestAgentSpec, MachineSpec};

    #[test]
    fn sandbox_namespace_is_labelled_and_has_no_network_policy_fields() {
        let ns = sandbox_namespace_object("veyron-sandboxes").unwrap();
        assert_eq!(ns.metadata.name.as_deref(), Some("veyron-sandboxes"));
        assert_eq!(
            ns.metadata
                .labels
                .as_ref()
                .and_then(|l| l.get("veyron.io/sandbox-namespace"))
                .map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn a_kairon_error_is_a_failed_sandbox_with_its_reason() {
        let m: Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1", "kind": "Machine",
            "metadata": {"name": "sbx-1", "namespace": "veyron-sandboxes"},
            "spec": {},
            "status": {"phase": "Error", "message": "backend firecracker needs a guest kernel"},
        }))
        .unwrap();
        let sb = to_sandbox(&m);
        assert_eq!(sb.status, "failed");
        assert_eq!(sb.message, "backend firecracker needs a guest kernel");
        assert!(!give_up(&sb.status, Duration::ZERO));
        assert!(give_up(&sb.status, FAILED_GRACE));
        assert!(!give_up("starting", FAILED_GRACE));
    }

    #[test]
    fn a_booted_machine_is_starting_until_its_agent_has_answered() {
        let booted = |confirmed: Option<&str>| -> Machine {
            let mut m: Machine = serde_json::from_value(serde_json::json!({
                "apiVersion": "kairon.zyvor.dev/v1",
                "kind": "Machine",
                "metadata": {"name": "sbx-a", "namespace": "veyron-sandboxes"},
                "spec": {},
                "status": {"phase": "Running", "runtimeID": "rt-1"},
            }))
            .unwrap();
            m.metadata.annotations = confirmed
                .map(|id| BTreeMap::from([(ANN_AGENT_RUNTIME.to_string(), id.to_string())]));
            m
        };
        let sb = to_sandbox(&booted(None));
        assert_eq!(sb.status, "starting");
        assert!(sb.message.contains("guest agent"));
        assert_eq!(to_sandbox(&booted(Some("rt-1"))).status, "ready");
        // A new runtime has to answer again.
        assert_eq!(to_sandbox(&booted(Some("rt-0"))).status, "starting");
    }

    #[test]
    fn the_restored_clock_is_set_in_utc_from_epoch_seconds() {
        assert_eq!(set_clock_command(1_798_459_000), "date -u -s @1798459000");
    }

    #[test]
    fn template_sandboxes_run_flux_vm_with_the_vsock_agent() {
        let mut m = Machine::new("sbx", MachineSpec::default());
        apply_template(&mut m, "alpine-agent");
        assert_eq!(
            m.spec.sandbox.as_ref().unwrap().template_name.as_deref(),
            Some("alpine-agent")
        );
        assert_eq!(
            m.spec.runtime.as_ref().unwrap().backend.as_deref(),
            Some("flux-vm")
        );
        let g = m.spec.guest_agent.as_ref().unwrap();
        assert!(g.console && !g.enabled);
        assert!(uses_vsock_agent(&m));
    }

    #[test]
    fn plain_machines_keep_the_qemu_guest_agent_path() {
        let mut m = Machine::new("vm", MachineSpec::default());
        assert!(!uses_vsock_agent(&m));
        m.spec.guest_agent = Some(GuestAgentSpec {
            enabled: true,
            console: false,
        });
        assert!(!uses_vsock_agent(&m));
        m.spec.guest_agent = Some(GuestAgentSpec {
            enabled: false,
            console: true,
        });
        assert!(uses_vsock_agent(&m));
    }

    #[test]
    fn only_fluxvm_sandboxes_can_be_forked() {
        let on = |backend: &str| -> String {
            let m: Machine = serde_json::from_value(serde_json::json!({
                "apiVersion": "kairon.zyvor.dev/v1alpha1",
                "kind": "Machine",
                "metadata": {"name": "sbx-1"},
                "spec": {"image": {}, "runtime": {"backend": backend}}
            }))
            .unwrap();
            to_sandbox(&m).fork_blocker
        };
        assert_eq!(on("flux-vm"), "");
        assert!(on("qemu").contains("runs on QEMU"));
        assert!(on("firecracker").contains("runs on firecracker"));
    }
}
