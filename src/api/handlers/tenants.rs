// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Multi-tenant workspace API — cluster-backed ConfigMaps + namespace bootstrap.

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

pub const TENANT_CM_LABEL: &str = "veyron.io/type=tenant";
pub const TENANT_NS_LABEL: &str = "veyron.io/tenant";
const TENANT_DATA_KEY: &str = "tenant.json";
const TENANT_NS: &str = "veyron-system";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantRecord {
    pub id: String,
    pub display_name: String,
    pub owner_email: String,
    /// Who owns the tenant (a user name); empty for tenants created before this field existed.
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub description: String,
    pub status: String,
    pub namespaces: Vec<String>,
    pub billing_tags: std::collections::BTreeMap<String, String>,
    pub cpu_quota: String,
    pub memory_quota: String,
    pub max_vms: u32,
    #[serde(default)]
    pub gpu_quota: u32,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateTenantRequest {
    pub id: String,
    pub display_name: String,
    pub owner_email: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub billing_tags: std::collections::BTreeMap<String, String>,
    #[serde(default = "default_cpu")]
    pub cpu_quota: String,
    #[serde(default = "default_mem")]
    pub memory_quota: String,
    #[serde(default = "default_max_vms")]
    pub max_vms: u32,
    #[serde(default)]
    pub gpu_quota: u32,
    #[serde(default = "default_true")]
    pub bootstrap_namespace: bool,
}

fn default_cpu() -> String {
    "20".to_string()
}
fn default_mem() -> String {
    "64Gi".to_string()
}
fn default_max_vms() -> u32 {
    50
}
fn default_true() -> bool {
    true
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/tenants", get(list_tenants).post(create_tenant))
        .route("/tenants/:id", get(get_tenant).delete(delete_tenant))
        .with_state(state)
}

#[cfg(feature = "web")]
pub async fn list_tenant_cms(
    client: kube::Client,
) -> Result<Vec<k8s_openapi::api::core::v1::ConfigMap>, kube::Error> {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams};
    let api: Api<ConfigMap> = Api::namespaced(client, TENANT_NS);
    let lp = ListParams::default().labels(TENANT_CM_LABEL);
    api.list(&lp).await.map(|l| l.items)
}

#[cfg(feature = "web")]
pub fn cm_to_tenant(cm: &k8s_openapi::api::core::v1::ConfigMap) -> Option<TenantRecord> {
    let raw = cm.data.as_ref()?.get(TENANT_DATA_KEY)?;
    serde_json::from_str(raw).ok()
}

async fn bootstrap_tenant_namespace(
    client: kube::Client,
    tenant_id: &str,
    cpu: &str,
    memory: &str,
    max_vms: u32,
    gpu_quota: u32,
) -> Result<String, String> {
    use k8s_openapi::api::core::v1::{Namespace, ResourceQuota};
    use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
    use kube::api::{Api, PostParams};
    use std::collections::BTreeMap;

    let ns_name = format!("tenant-{tenant_id}");
    let ns_api: Api<Namespace> = Api::all(client.clone());
    match ns_api.get_opt(&ns_name).await.map_err(|e| e.to_string())? {
        Some(ns) => {
            if ns
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get("veyron.io/vm-backend"))
                .map(String::as_str)
                != Some(crate::api::vm_backend::BACKEND)
            {
                return Err("existing namespace needs an explicit matching veyron.io/vm-backend label; inspect inventory before adopting".into());
            }
            if ns
                .metadata
                .labels
                .as_ref()
                .and_then(|l| l.get(TENANT_NS_LABEL))
                .map(String::as_str)
                != Some(tenant_id)
            {
                return Err("existing namespace is not owned by this tenant".into());
            }
        }
        None => {
            let mut labels = BTreeMap::new();
            labels.insert(TENANT_NS_LABEL.to_string(), tenant_id.to_string());
            labels.insert(
                "veyron.io/vm-backend".into(),
                crate::api::vm_backend::BACKEND.into(),
            );
            labels.insert("veyron.io/managed-by".to_string(), "veyron".to_string());
            let ns = Namespace {
                metadata: kube::api::ObjectMeta {
                    name: Some(ns_name.clone()),
                    labels: Some(labels),
                    ..Default::default()
                },
                ..Default::default()
            };
            ns_api
                .create(&PostParams::default(), &ns)
                .await
                .map_err(|e| e.to_string())?;
        }
    }

    let rq_api: Api<ResourceQuota> = Api::namespaced(client, &ns_name);
    let rq_name = "tenant-quota";
    let existing = rq_api.get_opt(rq_name).await.map_err(|e| e.to_string())?;
    {
        let mut hard = BTreeMap::new();
        hard.insert("limits.cpu".to_string(), Quantity(cpu.to_string()));
        hard.insert("limits.memory".to_string(), Quantity(memory.to_string()));
        hard.insert(
            "count/machines.kairon.zyvor.dev".to_string(),
            Quantity(max_vms.to_string()),
        );
        hard.insert(
            "requests.nvidia.com/gpu".into(),
            Quantity(gpu_quota.to_string()),
        );
        let mut rq = ResourceQuota {
            metadata: kube::api::ObjectMeta {
                name: Some(rq_name.to_string()),
                namespace: Some(ns_name.clone()),
                ..Default::default()
            },
            spec: Some(k8s_openapi::api::core::v1::ResourceQuotaSpec {
                hard: Some(hard),
                ..Default::default()
            }),
            ..Default::default()
        };
        if let Some(existing) = existing {
            rq.metadata = existing.metadata;
            rq_api
                .replace(rq_name, &PostParams::default(), &rq)
                .await
                .map_err(|e| e.to_string())?;
        } else {
            rq_api
                .create(&PostParams::default(), &rq)
                .await
                .map_err(|e| e.to_string())?;
        }
    }

    Ok(ns_name)
}

/// Why a tenant call failed. The API maps these to 400, 404, 409 and 500; the CLI prints them.
#[derive(Debug)]
pub enum TenantError {
    Invalid(String),
    NotFound(String),
    Conflict(String),
    Upstream(String),
}

impl std::fmt::Display for TenantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TenantError::Invalid(m)
            | TenantError::NotFound(m)
            | TenantError::Conflict(m)
            | TenantError::Upstream(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for TenantError {}

pub async fn list_tenants_core(client: kube::Client) -> Result<Vec<TenantRecord>, TenantError> {
    let cms = list_tenant_cms(client)
        .await
        .map_err(|e| TenantError::Upstream(format!("failed to list tenants: {e}")))?;
    let mut rows: Vec<TenantRecord> = cms.iter().filter_map(cm_to_tenant).collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rows)
}

pub async fn get_tenant_core(client: kube::Client, id: &str) -> Result<TenantRecord, TenantError> {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::Api;
    let api: Api<ConfigMap> = Api::namespaced(client, TENANT_NS);
    let missing = || TenantError::NotFound(format!("tenant '{id}' not found"));
    let cm = api
        .get_opt(&format!("tenant-{id}"))
        .await
        .map_err(|e| TenantError::Upstream(format!("could not read tenant: {e}")))?
        .ok_or_else(missing)?;
    cm_to_tenant(&cm).ok_or_else(|| TenantError::Upstream("invalid tenant record".into()))
}

/// Validates, optionally bootstraps `tenant-<id>` with its ResourceQuota, and stores the record.
pub async fn create_tenant_core(
    client: kube::Client,
    req: CreateTenantRequest,
) -> Result<TenantRecord, TenantError> {
    if !crate::enterprise::planning::dns_label(&req.id)
        || req.id.len() > 56
        || req.max_vms == 0
        || !crate::enterprise::planning::quantity(&req.cpu_quota, true).is_ok_and(|n| n > 0)
        || !crate::enterprise::planning::quantity(&req.memory_quota, false).is_ok_and(|n| n > 0)
    {
        return Err(TenantError::Invalid(
            "tenant needs lowercase DNS id <=56 characters, positive max_vms and integer resource quantities".into(),
        ));
    }

    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, PostParams};
    use std::collections::BTreeMap;

    let api: Api<ConfigMap> = Api::namespaced(client.clone(), TENANT_NS);
    // Refuse a duplicate before touching the namespace or quota.
    if api
        .get_opt(&format!("tenant-{}", req.id))
        .await
        .map_err(|e| TenantError::Upstream(format!("could not check for an existing tenant: {e}")))?
        .is_some()
    {
        return Err(TenantError::Conflict(format!(
            "tenant '{}' already exists",
            req.id
        )));
    }

    let mut namespaces = Vec::new();
    if req.bootstrap_namespace {
        let ns = bootstrap_tenant_namespace(
            client.clone(),
            &req.id,
            &req.cpu_quota,
            &req.memory_quota,
            req.max_vms,
            req.gpu_quota,
        )
        .await
        .map_err(TenantError::Upstream)?;
        namespaces.push(ns);
    }

    let record = TenantRecord {
        id: req.id.clone(),
        display_name: req.display_name,
        owner_email: req.owner_email,
        owner: req.owner,
        description: req.description,
        status: "active".to_string(),
        namespaces,
        billing_tags: req.billing_tags,
        cpu_quota: req.cpu_quota,
        memory_quota: req.memory_quota,
        max_vms: req.max_vms,
        gpu_quota: req.gpu_quota,
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    let mut labels = BTreeMap::new();
    labels.insert("veyron.io/type".to_string(), "tenant".to_string());
    labels.insert(TENANT_NS_LABEL.to_string(), req.id.clone());

    let mut data = BTreeMap::new();
    data.insert(
        TENANT_DATA_KEY.to_string(),
        serde_json::to_string_pretty(&record).unwrap_or_default(),
    );

    let cm = ConfigMap {
        metadata: kube::api::ObjectMeta {
            name: Some(format!("tenant-{}", req.id)),
            namespace: Some(TENANT_NS.to_string()),
            labels: Some(labels),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    };

    api.create(&PostParams::default(), &cm)
        .await
        .map_err(|e| match e {
            kube::Error::Api(ref ae) if ae.code == 409 => {
                TenantError::Conflict(format!("tenant '{}' already exists", record.id))
            }
            e => TenantError::Upstream(e.to_string()),
        })?;
    Ok(record)
}

/// Removes the tenant record. Its namespace and ResourceQuota are left in place.
pub async fn delete_tenant_core(client: kube::Client, id: &str) -> Result<(), TenantError> {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, DeleteParams};
    get_tenant_core(client.clone(), id).await?;
    let api: Api<ConfigMap> = Api::namespaced(client, TENANT_NS);
    api.delete(&format!("tenant-{id}"), &DeleteParams::default())
        .await
        .map_err(|e| TenantError::Upstream(format!("could not delete tenant: {e}")))?;
    Ok(())
}

#[cfg(feature = "web")]
type ApiError = (StatusCode, Json<serde_json::Value>);

#[cfg(feature = "web")]
fn api_error(e: TenantError) -> ApiError {
    let status = match &e {
        TenantError::Invalid(_) => StatusCode::BAD_REQUEST,
        TenantError::NotFound(_) => StatusCode::NOT_FOUND,
        TenantError::Conflict(_) => StatusCode::CONFLICT,
        TenantError::Upstream(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(serde_json::json!({ "error": e.to_string() })))
}

#[cfg(feature = "web")]
async fn list_tenants(
    State(state): State<SharedState>,
) -> Result<Json<Vec<TenantRecord>>, ApiError> {
    let client = state.read().await.client().client();
    list_tenants_core(client).await.map(Json).map_err(api_error)
}

#[cfg(feature = "web")]
async fn get_tenant(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<TenantRecord>, ApiError> {
    let client = state.read().await.client().client();
    get_tenant_core(client, &id)
        .await
        .map(Json)
        .map_err(api_error)
}

#[cfg(feature = "web")]
async fn create_tenant(
    State(state): State<SharedState>,
    Json(req): Json<CreateTenantRequest>,
) -> Result<Json<TenantRecord>, ApiError> {
    let client = state.read().await.client().client();
    create_tenant_core(client, req)
        .await
        .map(Json)
        .map_err(api_error)
}

#[cfg(feature = "web")]
async fn delete_tenant(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let client = state.read().await.client().client();
    delete_tenant_core(client, &id).await.map_err(api_error)?;
    Ok(Json(
        serde_json::json!({ "message": "tenant deleted", "id": id }),
    ))
}
