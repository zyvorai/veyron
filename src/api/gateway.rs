// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Opt-in Gateway API integration for the SSH / RDP expose features.
//!
//! Off by default (`gateway.enabled` in the chart, `VEYRON_GATEWAY_ENABLED` in the
//! environment). When on, an expose can be published through a Gateway API route that
//! attaches to one operator-chosen parent Gateway:
//!
//! - **KubeVirt**: the expose `Service` already exists; a `TCPRoute` (or, on request, a
//!   `TLSRoute` matching SNI `<vm>.<ns>.<suffix>`) with a backendRef to that Service is
//!   created, owned by the Service so deleting the expose removes it.
//! - **Kairon**: Veyron sets `spec.access.gateway` on the Machine and reads
//!   `status.access`; the Kairon controller owns the route.
//!
//! VNC / serial console deliberately never gets a route: those streams go through
//! Veyron's authenticated API (console ticket + audit trail), and a raw route would
//! bypass both.
//!
//! Everything that builds or interprets JSON is a pure function so it is unit-tested
//! without a cluster; only the `*_api` helpers at the bottom touch Kubernetes.

use serde_json::{Value, json};

pub const GW_GROUP: &str = "gateway.networking.k8s.io";
const GW_VERSION: &str = "v1";
const ROUTE_VERSION: &str = "v1alpha2";
const LABEL_MANAGED: &str = "veyron.io/managed-by";
const LABEL_VM: &str = "veyron.io/expose-for-vm";
const LABEL_PROTO: &str = "veyron.io/gateway-proto";

pub const DISABLED_MSG: &str = "Gateway API integration is disabled. Enable it with gateway.enabled=true (and gateway.parentRef.name) in the Veyron chart values, or VEYRON_GATEWAY_ENABLED=true.";
pub const CRDS_MISSING_MSG: &str = "Gateway API CRDs are not installed (gateway.networking.k8s.io TCPRoute/TLSRoute v1alpha2 and Gateway v1). Install the experimental channel CRDs, for example: kubectl apply --server-side -f https://github.com/kubernetes-sigs/gateway-api/releases/latest/download/experimental-install.yaml";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GatewayConfig {
    pub enabled: bool,
    pub parent_name: String,
    pub parent_namespace: Option<String>,
    pub section_name: Option<String>,
    pub hostname_suffix: Option<String>,
}

impl GatewayConfig {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let non_empty = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let enabled = non_empty("VEYRON_GATEWAY_ENABLED")
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        Self {
            enabled,
            parent_name: non_empty("VEYRON_GATEWAY_PARENT_NAME").unwrap_or_default(),
            parent_namespace: non_empty("VEYRON_GATEWAY_PARENT_NAMESPACE"),
            section_name: non_empty("VEYRON_GATEWAY_PARENT_SECTION"),
            hostname_suffix: non_empty("VEYRON_GATEWAY_HOSTNAME_SUFFIX")
                .map(|s| s.trim_matches('.').to_string()),
        }
    }

    /// `[namespace/]name` for display.
    pub fn parent_display(&self) -> String {
        match &self.parent_namespace {
            Some(ns) => format!("{ns}/{}", self.parent_name),
            None => self.parent_name.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    Ssh,
    Rdp,
}

impl Proto {
    pub fn role(self) -> &'static str {
        match self {
            Proto::Ssh => "ssh",
            Proto::Rdp => "rdp",
        }
    }
    pub fn guest_port(self) -> i32 {
        match self {
            Proto::Ssh => 22,
            Proto::Rdp => 3389,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    Tcp,
    Tls,
}

impl RouteKind {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.map(|s| s.to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("tcp") => Ok(RouteKind::Tcp),
            Some("tls") => Ok(RouteKind::Tls),
            Some(o) => Err(format!("unknown gateway route kind '{o}' (use tcp or tls)")),
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            RouteKind::Tcp => "TCPRoute",
            RouteKind::Tls => "TLSRoute",
        }
    }
    pub fn plural(self) -> &'static str {
        match self {
            RouteKind::Tcp => "tcproutes",
            RouteKind::Tls => "tlsroutes",
        }
    }
}

/// Route object name: `<vm>-veyron-gw-<ssh|rdp>`, truncated to 63 characters.
pub fn route_name(vm: &str, proto: Proto) -> String {
    let suffix = format!("-veyron-gw-{}", proto.role());
    let mut base = vm.to_string();
    base.truncate(63 - suffix.len());
    format!("{base}{suffix}")
}

/// SNI / DNS name `<vm>.<ns>.<suffix>`; `None` without a configured suffix.
pub fn hostname(vm: &str, ns: &str, cfg: &GatewayConfig) -> Option<String> {
    cfg.hostname_suffix
        .as_ref()
        .map(|s| format!("{vm}.{ns}.{s}"))
}

pub fn parent_ref_json(cfg: &GatewayConfig) -> Value {
    let mut p = json!({
        "group": GW_GROUP,
        "kind": "Gateway",
        "name": cfg.parent_name,
    });
    if let Some(ns) = &cfg.parent_namespace {
        p["namespace"] = json!(ns);
    }
    if let Some(s) = &cfg.section_name {
        p["sectionName"] = json!(s);
    }
    p
}

/// Owner reference pointing at the expose Service (garbage-collects the route).
pub fn service_owner_ref(svc_name: &str, svc_uid: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Service",
        "name": svc_name,
        "uid": svc_uid,
    })
}

/// Build the TCPRoute / TLSRoute for one expose. Pure.
// Flat inputs of one small builder; a params struct would only move the same eight fields.
#[allow(clippy::too_many_arguments)]
pub fn build_route(
    kind: RouteKind,
    ns: &str,
    vm: &str,
    proto: Proto,
    svc_name: &str,
    svc_port: i32,
    cfg: &GatewayConfig,
    owner: Option<Value>,
) -> Result<Value, String> {
    let mut rule = json!({
        "backendRefs": [{ "name": svc_name, "port": svc_port }],
    });
    let mut spec = json!({ "parentRefs": [parent_ref_json(cfg)] });
    if kind == RouteKind::Tls {
        let host = hostname(vm, ns, cfg).ok_or_else(|| {
            "a TLS route needs gateway.hostnameSuffix (SNI <vm>.<ns>.<suffix>); set it in the chart values".to_string()
        })?;
        spec["hostnames"] = json!([host]);
    }
    rule["name"] = json!(proto.role());
    spec["rules"] = json!([rule]);
    let mut meta = json!({
        "name": route_name(vm, proto),
        "namespace": ns,
        "labels": {
            LABEL_MANAGED: "veyron",
            LABEL_VM: vm,
            LABEL_PROTO: proto.role(),
        },
    });
    if let Some(o) = owner {
        meta["ownerReferences"] = json!([o]);
    }
    Ok(json!({
        "apiVersion": format!("{GW_GROUP}/{ROUTE_VERSION}"),
        "kind": kind.kind(),
        "metadata": meta,
        "spec": spec,
    }))
}

/// Result of probing the cluster for the configured parent Gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Disabled,
    NoCrds,
    GatewayMissing(String),
    NotAccepted(String),
    Available { listener_port: Option<i64> },
}

fn condition<'a>(conds: &'a Value, ty: &str) -> Option<&'a Value> {
    conds
        .as_array()?
        .iter()
        .find(|c| c.get("type").and_then(Value::as_str) == Some(ty))
}

fn cond_true(c: Option<&Value>) -> bool {
    c.and_then(|c| c.get("status")).and_then(Value::as_str) == Some("True")
}

/// Port of the listener selected by `sectionName` (or the first TCP/TLS listener).
pub fn listener_port(gw: &Value, section: Option<&str>) -> Option<i64> {
    let ls = gw.pointer("/spec/listeners")?.as_array()?;
    let l = match section {
        Some(s) => ls
            .iter()
            .find(|l| l.get("name").and_then(Value::as_str) == Some(s))?,
        None => ls.iter().find(|l| {
            matches!(
                l.get("protocol").and_then(Value::as_str),
                Some("TCP") | Some("TLS")
            )
        })?,
    };
    l.get("port").and_then(Value::as_i64)
}

/// Decide availability from the three observable facts. Pure.
pub fn evaluate(cfg: &GatewayConfig, crds_present: bool, gateway: Option<&Value>) -> Availability {
    if !cfg.enabled {
        return Availability::Disabled;
    }
    if !crds_present {
        return Availability::NoCrds;
    }
    let Some(gw) = gateway else {
        return Availability::GatewayMissing(cfg.parent_display());
    };
    let conds = gw.pointer("/status/conditions").unwrap_or(&Value::Null);
    let accepted = condition(conds, "Accepted");
    if !cond_true(accepted) {
        let why = accepted
            .and_then(|c| c.get("message").and_then(Value::as_str))
            .unwrap_or("no Accepted condition reported yet (is a Gateway controller running for its GatewayClass?)");
        return Availability::NotAccepted(why.to_string());
    }
    Availability::Available {
        listener_port: listener_port(gw, cfg.section_name.as_deref()),
    }
}

impl Availability {
    pub fn is_available(&self) -> bool {
        matches!(self, Availability::Available { .. })
    }

    /// `(http status, error code, fix text)` when not usable.
    pub fn problem(&self, cfg: &GatewayConfig) -> Option<(u16, &'static str, String)> {
        match self {
            Availability::Available { .. } => None,
            Availability::Disabled => Some((501, "GATEWAY_DISABLED", DISABLED_MSG.to_string())),
            Availability::NoCrds => {
                Some((501, "GATEWAY_CRDS_MISSING", CRDS_MISSING_MSG.to_string()))
            }
            Availability::GatewayMissing(p) => Some((
                409,
                "GATEWAY_NOT_FOUND",
                format!(
                    "Parent Gateway '{p}' was not found. Create it, or point gateway.parentRef.name/namespace at an existing Gateway."
                ),
            )),
            Availability::NotAccepted(why) => Some((
                409,
                "GATEWAY_NOT_ACCEPTED",
                format!(
                    "Parent Gateway '{}' is not Accepted: {why}. Check its GatewayClass and controller, then retry.",
                    cfg.parent_display()
                ),
            )),
        }
    }

    /// The `gateway` object added to the capabilities / expose GET.
    pub fn json(&self, cfg: &GatewayConfig) -> Value {
        let mut v = json!({
            "available": self.is_available(),
            "enabled": cfg.enabled,
            "parent": if cfg.enabled { Value::String(cfg.parent_display()) } else { Value::Null },
        });
        if let Some((_, _, reason)) = self.problem(cfg) {
            v["reason"] = json!(reason);
        }
        v
    }
}

fn condition_summary(c: &Value) -> Value {
    json!({
        "type": c.get("type"),
        "status": c.get("status"),
        "reason": c.get("reason"),
        "message": c.get("message"),
    })
}

/// Conditions the controller reported for our parent, from `status.parents[]`.
pub fn route_conditions(route: &Value, cfg: &GatewayConfig) -> Vec<Value> {
    let Some(parents) = route.pointer("/status/parents").and_then(Value::as_array) else {
        return vec![];
    };
    let mine = parents.iter().find(|p| {
        p.pointer("/parentRef/name").and_then(Value::as_str) == Some(cfg.parent_name.as_str())
    });
    mine.and_then(|p| p.get("conditions"))
        .and_then(Value::as_array)
        .map(|cs| cs.iter().map(condition_summary).collect())
        .unwrap_or_default()
}

/// Gateway expose JSON for a KubeVirt route: same shape as the Service expose plus
/// `type: "Gateway"`, the hostname/port and the route's Accepted / ResolvedRefs.
pub fn gateway_expose_json(
    base: Value,
    route: &Value,
    vm: &str,
    ns: &str,
    cfg: &GatewayConfig,
    avail: &Availability,
) -> Value {
    let conds = route_conditions(route, cfg);
    let status_of = |ty: &str| -> Value {
        conds
            .iter()
            .find(|c| c.get("type").and_then(Value::as_str) == Some(ty))
            .and_then(|c| c.get("status").cloned())
            .unwrap_or(Value::Null)
    };
    let port = match avail {
        Availability::Available { listener_port } => *listener_port,
        _ => None,
    };
    let mut out = base;
    out["type"] = json!("Gateway");
    out["hostname"] = json!(hostname(vm, ns, cfg));
    out["port"] = json!(port);
    out["route"] = json!({
        "kind": route.get("kind"),
        "name": route.pointer("/metadata/name"),
        "accepted": status_of("Accepted"),
        "resolved_refs": status_of("ResolvedRefs"),
        "conditions": conds,
    });
    out["gateway"] = avail.json(cfg);
    out
}

// ---------------------------------------------------------------------------
// Kairon: Machine spec.access.gateway / status.access (controller owns the route)
// ---------------------------------------------------------------------------

/// JSON merge patch that turns one protocol on or off. Only the named protocol (and,
/// when enabling, hostname / listener / autoForward) is touched, so the sibling
/// protocol is preserved. Shape per Kairon's machine-gateway-access guide.
pub fn kairon_access_patch(
    proto: Proto,
    on: bool,
    host: Option<&str>,
    listener: Option<&str>,
    auto_forward: bool,
) -> Value {
    let mut gw = json!({ proto.role(): on });
    if on {
        if let Some(h) = host {
            gw["hostname"] = json!(h);
        }
        if let Some(l) = listener {
            gw[format!("{}Listener", proto.role())] = json!(l);
        }
        if auto_forward {
            gw["autoForward"] = json!(true);
        }
    }
    json!({ "spec": { "access": { "gateway": gw } } })
}

/// Does the Machine already forward `guest_port` (`spec.network.forwards`)?
pub fn machine_has_forward(machine: &Value, guest_port: i32) -> bool {
    machine
        .pointer("/spec/network/forwards")
        .and_then(Value::as_array)
        .is_some_and(|fs| {
            fs.iter().any(|f| {
                f.get("guestPort")
                    .or_else(|| f.get("guest_port"))
                    .and_then(Value::as_i64)
                    == Some(guest_port as i64)
            })
        })
}

/// True when the (re-read) Machine still carries `spec.access.gateway`; a CRD without
/// the field prunes it, which is how an older Kairon is detected after the patch.
pub fn kairon_supports_gateway(machine: &Value) -> bool {
    machine.pointer("/spec/access/gateway").is_some()
}

pub const KAIRON_UNSUPPORTED_MSG: &str = "The installed Kairon Machine CRD has no spec.access.gateway field, so Gateway access cannot be configured. Upgrade Kairon to a release that includes Machine gateway access (docs/guides/machine-gateway-access.md) and re-apply its CRDs.";

/// Map a Machine into the expose JSON, or `None` when `proto` is not gateway-enabled.
/// `status.access.gateway[]` entries carry `protocol`, `hostname`, `address`, `port`;
/// the `GatewayReady` and `ForwardsPending` conditions are passed through.
pub fn kairon_gateway_json(machine: &Value, proto: Proto, cfg: &GatewayConfig) -> Option<Value> {
    let on = machine
        .pointer(&format!("/spec/access/gateway/{}", proto.role()))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !on {
        return None;
    }
    let entry = machine
        .pointer("/status/access/gateway")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|e| e.get("protocol").and_then(Value::as_str) == Some(proto.role()))
        })
        .unwrap_or(&Value::Null);
    let host = entry
        .get("hostname")
        .filter(|h| h.as_str().is_some_and(|s| !s.is_empty()))
        .or_else(|| entry.get("address"))
        .or_else(|| machine.pointer("/spec/access/gateway/hostname"))
        .cloned()
        .unwrap_or(Value::Null);
    let conds = machine
        .pointer("/status/conditions")
        .unwrap_or(&Value::Null);
    let ready = condition(conds, "GatewayReady");
    let mut summary: Vec<Value> = ready.map(condition_summary).into_iter().collect();
    if let Some(fp) = condition(conds, "ForwardsPending").filter(|c| cond_true(Some(c))) {
        summary.push(condition_summary(fp));
    }
    Some(json!({
        "enabled": true,
        "service_name": entry.get("service").cloned().unwrap_or(Value::Null),
        "service_type": "Gateway",
        "type": "Gateway",
        "hostname": host,
        "port": entry.get("port").cloned().unwrap_or(Value::Null),
        "ports": [],
        "route": {
            "kind": entry.get("routeKind").cloned().unwrap_or_else(|| json!("Kairon")),
            "name": entry.get("route").cloned().unwrap_or(Value::Null),
            "accepted": ready.and_then(|c| c.get("status")).cloned().unwrap_or(Value::Null),
            // Kairon folds ResolvedRefs into GatewayReady (RouteNotAccepted).
            "resolved_refs": ready.and_then(|c| c.get("status")).cloned().unwrap_or(Value::Null),
            "conditions": summary,
        },
        "gateway": json!({"available": true, "parent": cfg.parent_display()}),
    }))
}

// ---------------------------------------------------------------------------
// Cluster access
// ---------------------------------------------------------------------------

use kube::api::{Api, ApiResource, DeleteParams, DynamicObject, Patch, PatchParams};
use kube::core::GroupVersionKind;

fn route_api(client: &kube::Client, ns: &str, kind: RouteKind) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk(GW_GROUP, ROUTE_VERSION, kind.kind());
    let ar = ApiResource::from_gvk_with_plural(&gvk, kind.plural());
    Api::namespaced_with(client.clone(), ns, &ar)
}

fn gateway_api(client: &kube::Client, ns: &str) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk(GW_GROUP, GW_VERSION, "Gateway");
    let ar = ApiResource::from_gvk_with_plural(&gvk, "gateways");
    Api::namespaced_with(client.clone(), ns, &ar)
}

/// Probe discovery (no RBAC needed) and the parent Gateway, then `evaluate`.
pub async fn availability(
    client: &kube::Client,
    cfg: &GatewayConfig,
    default_ns: &str,
) -> Availability {
    if !cfg.enabled {
        return Availability::Disabled;
    }
    let has = |list: &k8s_openapi::apimachinery::pkg::apis::meta::v1::APIResourceList,
               kinds: &[&str]| {
        kinds
            .iter()
            .all(|k| list.resources.iter().any(|r| r.kind == *k))
    };
    let v1 = client
        .list_api_group_resources(&format!("{GW_GROUP}/{GW_VERSION}"))
        .await;
    let alpha = client
        .list_api_group_resources(&format!("{GW_GROUP}/{ROUTE_VERSION}"))
        .await;
    let crds = matches!((&v1, &alpha), (Ok(a), Ok(b)) if has(a, &["Gateway"]) && has(b, &["TCPRoute", "TLSRoute"]));
    if !crds {
        return evaluate(cfg, false, None);
    }
    let ns = cfg.parent_namespace.as_deref().unwrap_or(default_ns);
    let gw = gateway_api(client, ns).get_opt(&cfg.parent_name).await;
    match gw {
        Ok(Some(o)) => {
            let v = serde_json::to_value(&o).unwrap_or(Value::Null);
            evaluate(cfg, true, Some(&v))
        }
        Ok(None) => evaluate(cfg, true, None),
        // RBAC or transient errors must not be reported as "missing".
        Err(e) => Availability::NotAccepted(format!("could not read the Gateway: {e}")),
    }
}

/// Create or update the route (server-side apply, owned by the expose Service).
pub async fn apply_route(
    client: &kube::Client,
    ns: &str,
    kind: RouteKind,
    route: &Value,
) -> anyhow::Result<()> {
    let name = route
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("route has no name"))?;
    route_api(client, ns, kind)
        .patch(
            name,
            &PatchParams::apply("veyron").force(),
            &Patch::Apply(route),
        )
        .await?;
    Ok(())
}

/// Fetch whichever route kind exists for this VM/protocol.
pub async fn get_route(
    client: &kube::Client,
    ns: &str,
    vm: &str,
    proto: Proto,
) -> anyhow::Result<Option<Value>> {
    for kind in [RouteKind::Tcp, RouteKind::Tls] {
        match route_api(client, ns, kind)
            .get_opt(&route_name(vm, proto))
            .await
        {
            Ok(Some(o)) => return Ok(Some(serde_json::to_value(&o)?)),
            Ok(None) => {}
            // CRD not installed: there is no route to report.
            Err(kube::Error::Api(ae)) if ae.code == 404 => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// Delete our routes for this VM/protocol (idempotent; absent CRDs are not an error).
pub async fn delete_routes(
    client: &kube::Client,
    ns: &str,
    vm: &str,
    proto: Proto,
) -> anyhow::Result<()> {
    for kind in [RouteKind::Tcp, RouteKind::Tls] {
        match route_api(client, ns, kind)
            .delete(&route_name(vm, proto), &DeleteParams::default())
            .await
        {
            Ok(_) => {}
            Err(kube::Error::Api(ae)) if ae.code == 404 => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GatewayConfig {
        GatewayConfig {
            enabled: true,
            parent_name: "edge".into(),
            parent_namespace: Some("gw".into()),
            section_name: Some("ssh".into()),
            hostname_suffix: Some("vm.example.com".into()),
        }
    }

    fn gw(accepted: &str) -> Value {
        json!({
            "spec": {"listeners": [
                {"name": "http", "port": 80, "protocol": "HTTP"},
                {"name": "ssh", "port": 2222, "protocol": "TCP"}]},
            "status": {"conditions": [{"type": "Accepted", "status": accepted, "message": "no class"}]},
        })
    }

    #[test]
    fn env_defaults_off_and_parses() {
        assert!(!GatewayConfig::from_lookup(|_| None).enabled);
        let c = GatewayConfig::from_lookup(|k| {
            match k {
                "VEYRON_GATEWAY_ENABLED" => Some("true"),
                "VEYRON_GATEWAY_PARENT_NAME" => Some("edge"),
                "VEYRON_GATEWAY_PARENT_NAMESPACE" => Some("gw"),
                "VEYRON_GATEWAY_HOSTNAME_SUFFIX" => Some(".vm.example.com."),
                "VEYRON_GATEWAY_PARENT_SECTION" => Some(" "),
                _ => None,
            }
            .map(String::from)
        });
        assert!(c.enabled);
        assert_eq!(c.parent_display(), "gw/edge");
        assert_eq!(c.hostname_suffix.as_deref(), Some("vm.example.com"));
        assert_eq!(c.section_name, None);
    }

    #[test]
    fn route_name_is_bounded() {
        assert_eq!(route_name("web", Proto::Ssh), "web-veyron-gw-ssh");
        assert!(route_name(&"a".repeat(80), Proto::Rdp).len() <= 63);
    }

    #[test]
    fn tcp_route_shape() {
        let owner = service_owner_ref("web-veyron-xp", "u1");
        let r = build_route(
            RouteKind::Tcp,
            "ns",
            "web",
            Proto::Ssh,
            "web-veyron-xp",
            22,
            &cfg(),
            Some(owner),
        )
        .unwrap();
        assert_eq!(r["kind"], "TCPRoute");
        assert_eq!(r["apiVersion"], "gateway.networking.k8s.io/v1alpha2");
        assert_eq!(r["spec"]["parentRefs"][0]["name"], "edge");
        assert_eq!(r["spec"]["parentRefs"][0]["namespace"], "gw");
        assert_eq!(r["spec"]["parentRefs"][0]["sectionName"], "ssh");
        assert_eq!(r["spec"]["rules"][0]["backendRefs"][0]["port"], 22);
        assert_eq!(r["metadata"]["ownerReferences"][0]["kind"], "Service");
        assert!(r["spec"].get("hostnames").is_none());
    }

    #[test]
    fn tls_route_needs_suffix_and_sets_sni() {
        let r = build_route(
            RouteKind::Tls,
            "ns",
            "web",
            Proto::Rdp,
            "s",
            3389,
            &cfg(),
            None,
        )
        .unwrap();
        assert_eq!(r["kind"], "TLSRoute");
        assert_eq!(r["spec"]["hostnames"][0], "web.ns.vm.example.com");
        let mut c = cfg();
        c.hostname_suffix = None;
        assert!(build_route(RouteKind::Tls, "ns", "web", Proto::Rdp, "s", 3389, &c, None).is_err());
    }

    #[test]
    fn route_kind_parse() {
        assert_eq!(RouteKind::parse(None).unwrap(), RouteKind::Tcp);
        assert_eq!(RouteKind::parse(Some("TLS")).unwrap(), RouteKind::Tls);
        assert!(RouteKind::parse(Some("http")).is_err());
    }

    #[test]
    fn availability_paths() {
        let mut off = cfg();
        off.enabled = false;
        let a = evaluate(&off, true, None);
        assert_eq!(a.problem(&off).unwrap().0, 501);
        assert_eq!(a.json(&off)["available"], false);

        let a = evaluate(&cfg(), false, None);
        let (st, code, msg) = a.problem(&cfg()).unwrap();
        assert_eq!((st, code), (501, "GATEWAY_CRDS_MISSING"));
        assert!(msg.contains("kubectl apply"));

        assert_eq!(evaluate(&cfg(), true, None).problem(&cfg()).unwrap().0, 409);

        let a = evaluate(&cfg(), true, Some(&gw("False")));
        let (st, code, msg) = a.problem(&cfg()).unwrap();
        assert_eq!((st, code), (409, "GATEWAY_NOT_ACCEPTED"));
        assert!(msg.contains("no class"));

        let a = evaluate(&cfg(), true, Some(&gw("True")));
        assert_eq!(
            a,
            Availability::Available {
                listener_port: Some(2222)
            }
        );
        let j = a.json(&cfg());
        assert_eq!(j["available"], true);
        assert_eq!(j["parent"], "gw/edge");
    }

    #[test]
    fn expose_json_carries_conditions() {
        let route = json!({
            "kind": "TCPRoute",
            "metadata": {"name": "web-veyron-gw-ssh"},
            "status": {"parents": [{
                "parentRef": {"name": "edge"},
                "conditions": [
                    {"type": "Accepted", "status": "True", "reason": "Accepted"},
                    {"type": "ResolvedRefs", "status": "False", "reason": "BackendNotFound"}]}]},
        });
        let avail = Availability::Available {
            listener_port: Some(2222),
        };
        let j = gateway_expose_json(
            json!({"enabled": true, "service_type": "ClusterIP"}),
            &route,
            "web",
            "ns",
            &cfg(),
            &avail,
        );
        assert_eq!(j["type"], "Gateway");
        assert_eq!(j["hostname"], "web.ns.vm.example.com");
        assert_eq!(j["port"], 2222);
        assert_eq!(j["route"]["accepted"], "True");
        assert_eq!(j["route"]["resolved_refs"], "False");
        assert_eq!(j["service_type"], "ClusterIP");
    }

    #[test]
    fn kairon_patch_and_mapping() {
        let p = kairon_access_patch(
            Proto::Ssh,
            true,
            Some("vm1.ns.example.com"),
            Some("ssh-vm1"),
            true,
        );
        let g = &p["spec"]["access"]["gateway"];
        assert_eq!(g["ssh"], true);
        assert_eq!(g["sshListener"], "ssh-vm1");
        assert_eq!(g["autoForward"], true);
        assert!(g.get("rdp").is_none());
        let off = kairon_access_patch(Proto::Rdp, false, Some("x"), Some("l"), true);
        assert_eq!(off["spec"]["access"]["gateway"], json!({"rdp": false}));

        assert!(!kairon_supports_gateway(&json!({"spec": {}})));
        assert!(machine_has_forward(
            &json!({"spec": {"network": {"forwards": [{"hostPort": 20022, "guestPort": 22}]}}}),
            22
        ));
        assert!(!machine_has_forward(&json!({"spec": {}}), 22));
        let m = json!({
            "spec": {"access": {"gateway": {"ssh": true}}},
            "status": {
                "access": {"gateway": [
                    {"protocol": "rdp", "port": 3390},
                    {"protocol": "ssh", "hostname": "vm1.ns.example.com", "port": 2222, "routeKind": "TCPRoute", "route": "vm1-gw-ssh"}]},
                "conditions": [
                    {"type": "GatewayReady", "status": "True", "reason": "Ready"},
                    {"type": "ForwardsPending", "status": "True", "reason": "ForwardsDiffer"}]},
        });
        assert!(kairon_supports_gateway(&m));
        let j = kairon_gateway_json(&m, Proto::Ssh, &cfg()).unwrap();
        assert_eq!(j["type"], "Gateway");
        assert_eq!(j["hostname"], "vm1.ns.example.com");
        assert_eq!(j["port"], 2222);
        assert_eq!(j["route"]["kind"], "TCPRoute");
        assert_eq!(j["route"]["accepted"], "True");
        assert_eq!(j["route"]["conditions"].as_array().unwrap().len(), 2);
        assert!(kairon_gateway_json(&m, Proto::Rdp, &cfg()).is_none());
    }

    #[test]
    fn kairon_not_ready_is_reported_not_faked() {
        let m = json!({
            "spec": {"access": {"gateway": {"rdp": true}}},
            "status": {"conditions": [{"type": "GatewayReady", "status": "False", "reason": "ForwardMissing", "message": "add forward"}]},
        });
        let j = kairon_gateway_json(&m, Proto::Rdp, &cfg()).unwrap();
        assert_eq!(j["route"]["accepted"], "False");
        assert_eq!(j["route"]["conditions"][0]["reason"], "ForwardMissing");
    }
}
