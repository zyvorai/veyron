// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Chargeback, rightsizing, waste and server-side budgets (see `crate::finops`).
//!
//! | route | |
//! |---|---|
//! | `GET /costs/pricing` | configured unit prices and where they came from |
//! | `GET /costs/chargeback?group_by=namespace\|tenant\|label:KEY` | run-rate by group |
//! | `GET /costs/rightsizing?window_hours=168` | idle and oversized machines; 503 naming what is missing when no utilisation source exists |
//! | `GET /costs/waste?window_hours=168` | idle machines plus orphaned volumes; orphans work without utilisation |
//! | `GET/POST /costs/budgets`, `GET/PUT/DELETE /costs/budgets/:name` | budgets (writes are Admin) |
//! | `POST /costs/budgets/evaluate` | fire due threshold alerts (Admin) |

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use k8s_openapi::api::core::v1::{ConfigMap, PersistentVolumeClaim};
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::api::http_server::web::SharedState;
use crate::finops::{
    budgets::{self, Budget, BudgetAlertSink, BudgetState},
    chargeback::{self, ChargebackReport, GroupBy, Inputs, TenantMap},
    pricing::Pricing,
    rightsizing::{self, Finding, Kind, Thresholds},
    round2,
    utilisation::{PrometheusSource, UtilisationSource},
};
use crate::kairon::{Machine, MachineInstanceType};

type ApiErr = (StatusCode, Json<Value>);

const DEFAULT_WINDOW_HOURS: u32 = 168;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/costs/pricing", get(get_pricing))
        .route("/costs/chargeback", get(get_chargeback))
        .route("/costs/rightsizing", get(get_rightsizing))
        .route("/costs/waste", get(get_waste))
        .route("/costs/budgets", get(list_budgets).post(create_budget))
        .route("/costs/budgets/evaluate", post(evaluate_budgets))
        .route(
            "/costs/budgets/:name",
            get(get_budget).put(update_budget).delete(delete_budget),
        )
        .with_state(state)
}

fn err(status: StatusCode, code: &str, message: impl std::fmt::Display) -> ApiErr {
    (
        status,
        Json(json!({"error": code, "message": message.to_string()})),
    )
}

fn pricing() -> Result<Pricing, ApiErr> {
    Pricing::from_env().map_err(|e| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PRICING_CONFIG_INVALID",
            e,
        )
    })
}

fn upstream(what: &str, e: impl std::fmt::Display) -> ApiErr {
    err(
        StatusCode::BAD_GATEWAY,
        "UPSTREAM_QUERY_FAILED",
        format!("failed to read {what}: {e}"),
    )
}

#[derive(Debug, Deserialize)]
pub struct ReportQuery {
    pub namespace: Option<String>,
    pub group_by: Option<String>,
    pub window_hours: Option<u32>,
}

impl ReportQuery {
    fn scope(&self) -> String {
        self.namespace
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "all".into())
    }

    fn window(&self) -> Result<u32, ApiErr> {
        let w = self.window_hours.unwrap_or(DEFAULT_WINDOW_HOURS);
        if (1..=24 * 90).contains(&w) {
            Ok(w)
        } else {
            Err(err(
                StatusCode::BAD_REQUEST,
                "BAD_WINDOW",
                "window_hours must be between 1 and 2160",
            ))
        }
    }
}

struct Loaded {
    machines: Vec<Machine>,
    types: Vec<MachineInstanceType>,
    pvcs: Vec<PersistentVolumeClaim>,
    tenants: TenantMap,
}

async fn load(state: &SharedState, scope: &str) -> Result<Loaded, ApiErr> {
    let s = state.read().await;
    let kube = s.client();
    let machines = kube
        .list_machines_strict(scope)
        .await
        .map_err(|e| upstream("machines", e))?;
    let types = Api::<MachineInstanceType>::all(kube.client())
        .list(&ListParams::default())
        .await
        .map_err(|e| upstream("instance types", e))?
        .items;
    let pvcs = if scope == "all" {
        kube.list_all_pvcs().await
    } else {
        kube.list_pvcs(scope).await
    }
    .map_err(|e| upstream("volume claims", e))?;
    let mut tenants = TenantMap::new();
    for cm in super::tenants::list_tenant_cms(kube.client())
        .await
        .map_err(|e| upstream("tenants", e))?
    {
        if let Some(t) = super::tenants::cm_to_tenant(&cm) {
            for ns in t.namespaces {
                tenants.insert(ns, t.id.clone());
            }
        }
    }
    Ok(Loaded {
        machines,
        types,
        pvcs,
        tenants,
    })
}

fn report(l: &Loaded, p: &Pricing, by: &GroupBy) -> ChargebackReport {
    chargeback::chargeback(
        &Inputs {
            machines: &l.machines,
            types: &l.types,
            pvcs: &l.pvcs,
            pricing: p,
            tenants: &l.tenants,
        },
        by,
    )
}

async fn get_pricing(State(state): State<SharedState>) -> Result<Json<Value>, ApiErr> {
    let p = pricing()?;
    // Per node type: a shipped list price where one is verified, else the placeholder rates above.
    let client = state.read().await.kube_client.client();
    let node_prices = match kube::Api::<k8s_openapi::api::core::v1::Node>::all(client)
        .list(&kube::api::ListParams::default().limit(500))
        .await
    {
        Ok(l) => json!(crate::finops::price_table::price_nodes(&l.items)),
        Err(e) => json!({"error": format!("could not list nodes: {e}")}),
    };
    Ok(Json(json!({
        "pricing": p,
        "node_prices": node_prices,
        "node_price_note": "`list price` rows come from the tables shipped in src/finops/prices (vendor URL and retrieval date per row: list price, on-demand, Linux, not live, may be stale). `placeholder` rows have no shipped price for that cloud, region and instance type; the unit rates above apply. Chargeback and findings still use the unit rates.",
        "hours_per_month": crate::finops::pricing::HOURS_PER_MONTH,
        "note": "Unit prices come from VEYRON_PRICE_CPU_HOUR, VEYRON_PRICE_MEMORY_GIB_HOUR, VEYRON_PRICE_STORAGE_GIB_MONTH and VEYRON_PRICE_CURRENCY. All costs are estimates from these prices, not billing.",
    })))
}

async fn get_chargeback(
    State(state): State<SharedState>,
    Query(q): Query<ReportQuery>,
) -> Result<Json<ChargebackReport>, ApiErr> {
    let by = GroupBy::parse(q.group_by.as_deref().unwrap_or("namespace"))
        .map_err(|e| err(StatusCode::BAD_REQUEST, "BAD_GROUP_BY", e))?;
    let p = pricing()?;
    let l = load(&state, &q.scope()).await?;
    Ok(Json(report(&l, &p, &by)))
}

#[derive(Serialize)]
struct FindingsReport {
    estimate: bool,
    currency: String,
    window_hours: u32,
    utilisation: Value,
    findings: Vec<Finding>,
    total_monthly_savings: f64,
    thresholds: Thresholds,
    pricing: Pricing,
    notes: Vec<String>,
}

fn savings(f: &[Finding]) -> f64 {
    round2(f.iter().map(|f| f.monthly_savings).sum())
}

fn unavailable(u: &crate::finops::utilisation::Unavailable) -> ApiErr {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(
            json!({"error": "UTILISATION_UNAVAILABLE", "message": u.reason, "missing": u.missing}),
        ),
    )
}

async fn get_rightsizing(
    State(state): State<SharedState>,
    Query(q): Query<ReportQuery>,
) -> Result<Json<FindingsReport>, ApiErr> {
    let window = q.window()?;
    let p = pricing()?;
    let src = PrometheusSource::from_env().map_err(|u| unavailable(&u))?;
    let l = load(&state, &q.scope()).await?;
    let t = Thresholds::default();
    let findings = rightsizing::utilisation_findings(&src, window, &l.machines, &l.types, &p, &t)
        .await
        .map_err(|u| unavailable(&u))?;
    Ok(Json(FindingsReport {
        estimate: true,
        currency: p.currency.clone(),
        window_hours: window,
        utilisation: json!({"available": true, "source": src.name()}),
        total_monthly_savings: savings(&findings),
        findings,
        thresholds: t,
        pricing: p,
        notes: notes(),
    }))
}

fn notes() -> Vec<String> {
    vec![
        "Savings are configured unit prices applied to the capacity that would be released: estimates, not billing.".into(),
        "CPU is the average since the machine started, so bursts are invisible: CPU findings are low confidence. Memory is host memory held, which over-states guest use.".into(),
    ]
}

async fn get_waste(
    State(state): State<SharedState>,
    Query(q): Query<ReportQuery>,
) -> Result<Json<FindingsReport>, ApiErr> {
    let window = q.window()?;
    let p = pricing()?;
    let scope = q.scope();
    let l = load(&state, &scope).await?;
    let t = Thresholds::default();
    let orphans = {
        let s = state.read().await;
        super::storage::find_orphan_pvcs(s.client(), &scope)
            .await
            .map_err(|e| upstream("which volumes are in use", format!("{e:#}")))?
    };
    let mut findings = rightsizing::orphaned_volumes(&orphans, &p);
    let (utilisation, name) = match PrometheusSource::from_env() {
        Err(u) => (
            json!({"available": false, "reason": u.reason, "missing": u.missing}),
            None,
        ),
        Ok(src) => {
            match rightsizing::utilisation_findings(&src, window, &l.machines, &l.types, &p, &t)
                .await
            {
                Ok(found) => {
                    findings.extend(found.into_iter().filter(|f| f.kind == Kind::IdleVm));
                    (
                        json!({"available": true, "source": src.name()}),
                        Some(src.name().to_string()),
                    )
                }
                Err(u) => (
                    json!({"available": false, "reason": u.reason, "missing": u.missing}),
                    None,
                ),
            }
        }
    };
    let mut notes = notes();
    if name.is_none() {
        notes.push("Idle machines are not listed: there is no utilisation to judge them by (see `utilisation`). Orphaned volumes need none.".into());
    }
    findings.sort_by(|a, b| b.monthly_savings.total_cmp(&a.monthly_savings));
    Ok(Json(FindingsReport {
        estimate: true,
        currency: p.currency.clone(),
        window_hours: window,
        utilisation,
        total_monthly_savings: savings(&findings),
        findings,
        thresholds: t,
        pricing: p,
        notes,
    }))
}

// ------------------------------------------------------------------ budgets

#[derive(Debug, Deserialize)]
pub struct BudgetBody {
    pub name: Option<String>,
    pub scope: Option<String>,
    pub monthly_limit: f64,
    pub thresholds: Option<Vec<f64>>,
    /// Older clients: a namespace (or `all`) and one alert percent.
    pub namespace: Option<String>,
    pub alert_threshold_percent: Option<f64>,
}

fn budget_from_body(body: BudgetBody, name: Option<String>) -> Result<Budget, ApiErr> {
    let bad = |m: String| err(StatusCode::BAD_REQUEST, "BAD_BUDGET", m);
    let name = name
        .or(body.name)
        .ok_or_else(|| bad("name is required".into()))?;
    if name == "evaluate" {
        return Err(bad("'evaluate' is reserved".into()));
    }
    let scope = match (body.scope, body.namespace) {
        (Some(s), _) => s,
        (None, Some(ns)) if ns == "all" => "all".into(),
        (None, Some(ns)) => format!("namespace:{ns}"),
        (None, None) => "all".into(),
    };
    let thresholds = match (body.thresholds, body.alert_threshold_percent) {
        (Some(t), _) => t,
        (None, Some(a)) if a < 100.0 => vec![a, 100.0],
        (None, Some(a)) => vec![a],
        (None, None) => vec![],
    };
    Budget {
        name,
        scope,
        monthly_limit: body.monthly_limit,
        thresholds,
    }
    .validated()
    .map_err(bad)
}

fn cms(state: &crate::api::http_server::web::WebState) -> Api<ConfigMap> {
    Api::namespaced(state.client().client(), budgets::BUDGET_NAMESPACE)
}

async fn stored(api: &Api<ConfigMap>) -> Result<Vec<ConfigMap>, ApiErr> {
    let lp = ListParams::default().labels(&format!(
        "{}={}",
        budgets::BUDGET_LABEL,
        budgets::BUDGET_LABEL_VALUE
    ));
    api.list(&lp)
        .await
        .map(|l| l.items)
        .map_err(|e| upstream("budgets", e))
}

/// Chargeback reports for the group-bys the budgets need, built once.
struct Spend {
    loaded: Loaded,
    pricing: Pricing,
    reports: HashMap<String, ChargebackReport>,
}

impl Spend {
    fn of(&mut self, b: &Budget) -> f64 {
        let Ok(scope) = b.scope() else { return 0.0 };
        let by = scope.group_by();
        let r = self
            .reports
            .entry(by.as_text())
            .or_insert_with(|| report(&self.loaded, &self.pricing, &by));
        scope.spend(r)
    }
}

async fn spend_for(state: &SharedState) -> Result<Spend, ApiErr> {
    let pricing = pricing()?;
    Ok(Spend {
        loaded: load(state, "all").await?,
        pricing,
        reports: HashMap::new(),
    })
}

fn envelope(views: Vec<budgets::BudgetView>, p: &Pricing) -> Value {
    json!({
        "budgets": views,
        "currency": p.currency,
        "spend_basis": "projected monthly run-rate (configured size x configured unit prices), not spend so far",
        "pricing_source": p.source,
    })
}

async fn list_budgets(State(state): State<SharedState>) -> Result<Json<Value>, ApiErr> {
    let items = {
        let s = state.read().await;
        stored(&cms(&s)).await?
    };
    let mut spend = spend_for(&state).await?;
    let month = budgets::month_of(chrono::Utc::now());
    let mut views: Vec<_> = items
        .iter()
        .filter_map(|cm| {
            let b = budgets::from_configmap(cm)?;
            let st = budgets::state_from_configmap(cm);
            let amount = spend.of(&b);
            Some(budgets::view(&b, amount, &st, &month))
        })
        .collect();
    views.sort_by(|a, b| a.budget.name.cmp(&b.budget.name));
    Ok(Json(envelope(views, &spend.pricing)))
}

async fn get_budget(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiErr> {
    let cm = {
        let s = state.read().await;
        cms(&s)
            .get_opt(&budgets::configmap_name(&name))
            .await
            .map_err(|e| upstream("the budget", e))?
    };
    let cm = cm.ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "BUDGET_NOT_FOUND",
            format!("no budget named '{name}'"),
        )
    })?;
    let b = budgets::from_configmap(&cm).ok_or_else(|| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "BUDGET_UNREADABLE",
            "the stored budget cannot be parsed",
        )
    })?;
    let mut spend = spend_for(&state).await?;
    let amount = spend.of(&b);
    let v = budgets::view(
        &b,
        amount,
        &budgets::state_from_configmap(&cm),
        &budgets::month_of(chrono::Utc::now()),
    );
    Ok(Json(
        json!({"budget": v, "currency": spend.pricing.currency}),
    ))
}

async fn create_budget(
    State(state): State<SharedState>,
    Json(body): Json<BudgetBody>,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let b = budget_from_body(body, None)?;
    let s = state.read().await;
    ensure_namespace(&s).await;
    match cms(&s)
        .create(&PostParams::default(), &budgets::to_configmap(&b))
        .await
    {
        Ok(_) => Ok((
            StatusCode::CREATED,
            Json(json!({"status": "created", "budget": b})),
        )),
        Err(kube::Error::Api(e)) if e.code == 409 => Err(err(
            StatusCode::CONFLICT,
            "BUDGET_EXISTS",
            format!(
                "budget '{}' already exists; PUT /costs/budgets/{} to change it",
                b.name, b.name
            ),
        )),
        Err(e) => Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "BUDGET_CREATE_FAILED",
            e,
        )),
    }
}

async fn ensure_namespace(s: &crate::api::http_server::web::WebState) {
    use k8s_openapi::api::core::v1::Namespace;
    let api: Api<Namespace> = Api::all(s.client().client());
    if api
        .get_opt(budgets::BUDGET_NAMESPACE)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        let ns = Namespace {
            metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                name: Some(budgets::BUDGET_NAMESPACE.into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = api.create(&PostParams::default(), &ns).await;
    }
}

async fn update_budget(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<BudgetBody>,
) -> Result<Json<Value>, ApiErr> {
    let b = budget_from_body(body, Some(name.clone()))?;
    let s = state.read().await;
    let cm = budgets::to_configmap(&b);
    let patch = json!({"data": cm.data});
    match cms(&s)
        .patch(
            &budgets::configmap_name(&name),
            &PatchParams::default(),
            &Patch::Merge(&patch),
        )
        .await
    {
        Ok(_) => Ok(Json(json!({"status": "updated", "budget": b}))),
        Err(kube::Error::Api(e)) if e.code == 404 => Err(err(
            StatusCode::NOT_FOUND,
            "BUDGET_NOT_FOUND",
            format!("no budget named '{name}'"),
        )),
        Err(e) => Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "BUDGET_UPDATE_FAILED",
            e,
        )),
    }
}

async fn delete_budget(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiErr> {
    let s = state.read().await;
    match cms(&s)
        .delete(&budgets::configmap_name(&name), &DeleteParams::default())
        .await
    {
        Ok(_) => Ok(Json(json!({"status": "deleted", "name": name}))),
        Err(kube::Error::Api(e)) if e.code == 404 => Err(err(
            StatusCode::NOT_FOUND,
            "BUDGET_NOT_FOUND",
            format!("no budget named '{name}'"),
        )),
        Err(e) => Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "BUDGET_DELETE_FAILED",
            e,
        )),
    }
}

/// Fire the thresholds each budget has newly crossed this month, once each.
async fn evaluate_budgets(State(state): State<SharedState>) -> Result<Json<Value>, ApiErr> {
    let items = {
        let s = state.read().await;
        stored(&cms(&s)).await?
    };
    let mut spend = spend_for(&state).await?;
    let month = budgets::month_of(chrono::Utc::now());
    let sink = budgets::LogSink;
    let (mut fired, mut failed) = (Vec::new(), Vec::new());
    for cm in &items {
        let (Some(b), Some(cm_name)) = (budgets::from_configmap(cm), cm.metadata.name.clone())
        else {
            continue;
        };
        let prior: BudgetState = budgets::state_from_configmap(cm);
        let amount = spend.of(&b);
        let mut delivered = Vec::new();
        for alert in budgets::due(&b, amount, &prior, &month, &spend.pricing.currency) {
            match sink.deliver(&alert) {
                Ok(()) => {
                    delivered.push(alert.threshold_percent);
                    fired.push(alert);
                }
                Err(e) => failed.push(json!({"alert": alert, "error": e})),
            }
        }
        if !delivered.is_empty() {
            let s = state.read().await;
            let next = prior.after(&month, &delivered);
            cms(&s)
                .patch(
                    &cm_name,
                    &PatchParams::default(),
                    &Patch::Merge(&budgets::state_patch(&next)),
                )
                .await
                .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, "BUDGET_STATE_FAILED", e))?;
        }
    }
    Ok(Json(json!({
        "month": month,
        "evaluated": items.len(),
        "alerts": fired,
        "undelivered": failed,
        "sink": "log",
        "note": "Alerts go to the server log until the alerts slice implements BudgetAlertSink over notification channels. Nothing runs this on a timer yet: call it from a scheduler.",
    })))
}
