// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `GET /api/v1/fleet/clusters`: every cluster this API can reach, side by side.
//!
//! First version. The clusters are the contexts of the mounted kubeconfig (or the single
//! in-cluster account when there is none). Each one gets two cheap, time-limited reads: the
//! apiserver version and the node list. Cloud, region, zone and instance types come from the
//! node labels and `providerID` ([`crate::cloud_detect`]). Results are cached for 30 seconds.
//! It does not merge VM lists and it does not switch which cluster a user sees.
//!
//! Probing a context uses that context's credentials, so a kubeconfig whose contexts use an
//! exec credential plugin runs that plugin once per refresh per context.

use crate::cloud_detect::{self, ClusterCloud};
use k8s_openapi::api::core::v1::Node;
use kube::Client;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const CACHE_TTL: Duration = Duration::from_secs(30);
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_CLUSTERS: usize = 50;
const NODE_LIMIT: u32 = 500;
const PARALLEL: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetCluster {
    pub name: String,
    pub context: String,
    /// The cluster every page of this API currently shows. Computed per request, not cached.
    pub active: bool,
    pub reachable: bool,
    pub version: Option<String>,
    pub node_count: Option<u32>,
    /// More nodes than were counted (the read is capped).
    pub nodes_truncated: bool,
    /// `aws`, `gcp`, `azure`, `mixed` or `unknown`.
    pub cloud: String,
    pub region: String,
    pub regions: Vec<String>,
    pub zones: Vec<String>,
    pub instance_types: std::collections::BTreeMap<String, u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetResponse {
    pub generated_at: String,
    pub cached: bool,
    pub cache_ttl_secs: u64,
    pub active_context: String,
    /// More contexts exist than the first `MAX_CLUSTERS` that were probed.
    pub truncated: bool,
    pub clusters: Vec<FleetCluster>,
}

/// One thing to probe: its names and a client, or why no client could be made.
pub struct Target {
    pub name: String,
    pub context: String,
    pub client: Result<Client, String>,
}

pub struct Probed {
    pub version: String,
    pub nodes: Vec<Node>,
    pub truncated: bool,
}

/// Version and node list of one cluster, within `timeout` as a whole.
pub async fn probe(client: Client, timeout: Duration) -> Result<Probed, String> {
    let work = async {
        let version = client
            .apiserver_version()
            .await
            .map_err(|e| short(&e.to_string()))?;
        let api: kube::Api<Node> = kube::Api::all(client);
        let list = api
            .list(&kube::api::ListParams::default().limit(NODE_LIMIT))
            .await
            .map_err(|e| short(&e.to_string()))?;
        Ok(Probed {
            version: version.git_version,
            truncated: list
                .metadata
                .continue_
                .as_deref()
                .is_some_and(|c| !c.is_empty()),
            nodes: list.items,
        })
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(r) => r,
        Err(_) => Err(format!("no answer within {}s", timeout.as_secs().max(1))),
    }
}

fn short(s: &str) -> String {
    let s = s.lines().next().unwrap_or("").trim();
    let mut out: String = s.chars().take(200).collect();
    if s.chars().count() > 200 {
        out.push('…');
    }
    out
}

fn row(t: &Target, p: Result<Probed, String>) -> FleetCluster {
    let base = |reachable, error: Option<String>| FleetCluster {
        name: t.name.clone(),
        context: t.context.clone(),
        active: false,
        reachable,
        version: None,
        node_count: None,
        nodes_truncated: false,
        cloud: cloud_detect::UNKNOWN.into(),
        region: cloud_detect::UNKNOWN.into(),
        regions: vec![],
        zones: vec![],
        instance_types: Default::default(),
        error,
    };
    match p {
        Err(e) => base(false, Some(e)),
        Ok(p) => {
            let ClusterCloud {
                cloud,
                region,
                regions,
                zones,
                instance_types,
            } = cloud_detect::summarize(&p.nodes);
            FleetCluster {
                version: Some(p.version),
                node_count: Some(p.nodes.len() as u32),
                nodes_truncated: p.truncated,
                cloud,
                region,
                regions,
                zones,
                instance_types,
                ..base(true, None)
            }
        }
    }
}

/// Probe every target (a few at a time), keeping their order.
pub async fn collect(targets: Vec<Target>, timeout: Duration) -> Vec<FleetCluster> {
    use futures_util::StreamExt;
    let mut rows: Vec<(usize, FleetCluster)> =
        futures_util::stream::iter(targets.into_iter().enumerate())
            .map(|(i, t)| async move {
                let p = match &t.client {
                    Ok(c) => probe(c.clone(), timeout).await,
                    Err(e) => Err(short(e)),
                };
                (i, row(&t, p))
            })
            .buffer_unordered(PARALLEL)
            .collect()
            .await;
    rows.sort_by_key(|(i, _)| *i);
    rows.into_iter().map(|(_, r)| r).collect()
}

/// A single cached value, refreshed under the lock so concurrent callers share one refresh.
pub struct Cache<T> {
    slot: tokio::sync::Mutex<Option<(Instant, Arc<T>)>>,
}

impl<T> Cache<T> {
    pub const fn new() -> Self {
        Self {
            slot: tokio::sync::Mutex::const_new(None),
        }
    }

    /// The cached value younger than `ttl` (and `true`), or the result of `refresh` (and `false`).
    pub async fn get_or_refresh<F: Future<Output = T>>(
        &self,
        ttl: Duration,
        refresh: F,
    ) -> (Arc<T>, bool) {
        let mut g = self.slot.lock().await;
        if let Some((at, v)) = g.as_ref() {
            if at.elapsed() < ttl {
                return (v.clone(), true);
            }
        }
        let v = Arc::new(refresh.await);
        *g = Some((Instant::now(), v.clone()));
        (v, false)
    }
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "web")]
pub use web::router;

#[cfg(feature = "web")]
mod web {
    use super::*;
    use crate::api::handlers::clusters::effective_current_context;
    use crate::api::http_server::web::SharedState;
    use axum::{Json, Router, extract::State, routing::get};

    static CACHE: Cache<(Vec<FleetCluster>, bool)> = Cache::new();

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/fleet/clusters", get(fleet_clusters))
            .with_state(state)
    }

    async fn targets(state: &SharedState) -> (Vec<Target>, bool) {
        let mut mgr = crate::multi_cluster::MultiClusterManager::new();
        let _ = mgr.discover_from_kubeconfig().await;
        let truncated = mgr.clusters.len() > MAX_CLUSTERS;
        if mgr.clusters.is_empty() {
            // Only the account the API runs with: one cluster, the local one.
            let c = state.read().await.kube_client.client();
            return (
                vec![Target {
                    name: "in-cluster".into(),
                    context: String::new(),
                    client: Ok(c),
                }],
                false,
            );
        }
        let mut out = Vec::new();
        for c in mgr.clusters.iter().take(MAX_CLUSTERS) {
            let client = match crate::kube::config_for_context(&c.context).await {
                Ok(mut cfg) => {
                    cfg.connect_timeout = Some(Duration::from_secs(3));
                    cfg.read_timeout = Some(PROBE_TIMEOUT);
                    crate::install_crypto_provider();
                    Client::try_from(cfg).map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            };
            out.push(Target {
                name: c.name.clone(),
                context: c.context.clone(),
                client,
            });
        }
        (out, truncated)
    }

    async fn fleet_clusters(State(state): State<SharedState>) -> Json<FleetResponse> {
        let (snap, cached) = CACHE
            .get_or_refresh(CACHE_TTL, async {
                let (t, truncated) = targets(&state).await;
                (collect(t, PROBE_TIMEOUT).await, truncated)
            })
            .await;
        let active = effective_current_context(crate::kube::active_kube_context().as_deref());
        let mut clusters = snap.0.clone();
        for c in &mut clusters {
            // The in-cluster entry has no context and is the active one by definition.
            c.active = if c.context.is_empty() {
                active.is_empty()
            } else {
                c.context == active
            };
        }
        Json(FleetResponse {
            generated_at: chrono::Utc::now().to_rfc3339(),
            cached,
            cache_ttl_secs: CACHE_TTL.as_secs(),
            active_context: active,
            truncated: snap.1,
            clusters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::get};
    use serde_json::{Value, json};

    fn node(name: &str, pid: &str, labels: Value) -> Value {
        json!({"metadata": {"name": name, "labels": labels}, "spec": {"providerID": pid}})
    }

    /// A fake kube API on loopback: `/version` and `/api/v1/nodes`. `delay` makes it slow.
    async fn fake_kube(nodes: Vec<Value>, delay: Duration) -> Client {
        let list = json!({"apiVersion": "v1", "kind": "NodeList", "metadata": {}, "items": nodes});
        let ver = json!({"major": "1", "minor": "30", "gitVersion": "v1.30.4-eks-1", "gitCommit": "x",
            "gitTreeState": "clean", "buildDate": "2026-01-01T00:00:00Z", "goVersion": "go1.22",
            "compiler": "gc", "platform": "linux/amd64"});
        let app = Router::new()
            .route(
                "/version",
                get(move || {
                    let v = ver.clone();
                    async move {
                        tokio::time::sleep(delay).await;
                        Json(v)
                    }
                }),
            )
            .route(
                "/api/v1/nodes",
                get(move || {
                    let l = list.clone();
                    async move { Json(l) }
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        crate::install_crypto_provider();
        let cfg = kube::Config::new(format!("http://{addr}").parse().unwrap());
        Client::try_from(cfg).unwrap()
    }

    fn eks_nodes() -> Vec<Value> {
        (0..3)
            .map(|i| {
                node(
                    &format!("n{i}"),
                    &format!("aws:///us-east-1a/i-{i}"),
                    json!({"topology.kubernetes.io/region": "us-east-1",
                           "topology.kubernetes.io/zone": "us-east-1a",
                           "node.kubernetes.io/instance-type": "c8i.large"}),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn reachable_cluster_reports_version_nodes_and_cloud() {
        let c = fake_kube(eks_nodes(), Duration::ZERO).await;
        let p = probe(c, Duration::from_secs(5)).await.unwrap();
        let r = row(
            &Target {
                name: "prod".into(),
                context: "prod".into(),
                client: Err(String::new()),
            },
            Ok(p),
        );
        assert!(r.reachable);
        assert_eq!(r.version.as_deref(), Some("v1.30.4-eks-1"));
        assert_eq!(r.node_count, Some(3));
        assert_eq!((r.cloud.as_str(), r.region.as_str()), ("aws", "us-east-1"));
        assert_eq!(r.instance_types.get("c8i.large"), Some(&3));
        assert!(r.error.is_none());
    }

    #[tokio::test]
    async fn unreachable_slow_and_unconfigured_clusters_say_so_and_unknown_cloud() {
        // Nothing listens on port 1.
        crate::install_crypto_provider();
        let dead =
            Client::try_from(kube::Config::new("http://127.0.0.1:1".parse().unwrap())).unwrap();
        let slow = fake_kube(eks_nodes(), Duration::from_secs(3)).await;
        let lab = fake_kube(
            vec![node(
                "k3s",
                "k3s://k3s",
                json!({"kubernetes.io/os": "linux"}),
            )],
            Duration::ZERO,
        )
        .await;
        let t = |n: &str, c: Result<Client, String>| Target {
            name: n.into(),
            context: n.into(),
            client: c,
        };
        let rows = collect(
            vec![
                t("dead", Ok(dead)),
                t("slow", Ok(slow)),
                t("nocfg", Err("no such context\nsecond line".into())),
                t("lab", Ok(lab)),
            ],
            Duration::from_millis(500),
        )
        .await;
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["dead", "slow", "nocfg", "lab"]
        );
        for r in &rows[..3] {
            assert!(!r.reachable, "{}", r.name);
            assert_eq!(
                (r.cloud.as_str(), r.region.as_str()),
                ("unknown", "unknown")
            );
            assert!(r.node_count.is_none() && r.version.is_none());
        }
        assert!(
            rows[1]
                .error
                .as_deref()
                .unwrap()
                .contains("no answer within")
        );
        assert_eq!(rows[2].error.as_deref(), Some("no such context"));
        assert!(rows[3].reachable);
        assert_eq!(rows[3].cloud, "unknown");
        assert_eq!(rows[3].node_count, Some(1));
    }

    #[tokio::test]
    async fn cache_serves_within_ttl_and_refreshes_after() {
        let cache: Cache<u32> = Cache::new();
        let calls = std::sync::atomic::AtomicU32::new(0);
        let next = || async { calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 };
        let (v, cached) = cache.get_or_refresh(Duration::from_secs(30), next()).await;
        assert_eq!((*v, cached), (1, false));
        let (v, cached) = cache.get_or_refresh(Duration::from_secs(30), next()).await;
        assert_eq!((*v, cached), (1, true));
        let (v, cached) = cache.get_or_refresh(Duration::ZERO, next()).await;
        assert_eq!((*v, cached), (2, false));
    }

    #[test]
    fn viewers_may_read_the_fleet() {
        use crate::api::auth_context::min_role_for_route;
        use crate::api::http_server::web::ApiRole;
        use axum::http::Method;
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/fleet/clusters"),
            ApiRole::ReadOnly
        );
        assert_eq!(
            min_role_for_route(&Method::GET, "/api/v1/veyron/fleet/clusters"),
            ApiRole::ReadOnly
        );
    }

    #[test]
    fn error_text_is_one_short_line() {
        assert_eq!(short("a\nb"), "a");
        assert!(short(&"x".repeat(500)).chars().count() <= 201);
    }
}
