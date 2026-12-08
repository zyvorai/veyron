// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

/// Dashboard passes `?namespace=all` or a specific namespace.
#[derive(Debug, Deserialize)]
pub struct RecommendationQuery {
    pub namespace: Option<String>,
}

/// Recommendation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recommendation {
    pub id: String,
    pub category: String,
    pub priority: String,
    pub title: String,
    pub description: String,
    pub resource: String,
    pub estimated_savings: Option<f64>,
    pub impact: String,
    pub effort: String,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/recommendations", get(list_recommendations))
        .with_state(state)
}

/// Advice from what Kairon Machines declare. Nothing here changes what is billed, so no saving is claimed,
/// and an empty list means there is nothing to recommend.
#[cfg(feature = "web")]
fn recommend(machines: &[crate::kairon::Machine]) -> Vec<Recommendation> {
    machines
        .iter()
        .filter(|m| !super::compliance::has_resource_limits(m))
        .enumerate()
        .map(|(i, m)| Recommendation {
            id: format!("REC-{:04}", i + 1),
            category: "ResourceOptimization".to_string(),
            priority: "Medium".to_string(),
            title: "Set CPU and memory".to_string(),
            description: format!(
                "Machine '{}' declares neither CPU and memory nor an instance type",
                m.name()
            ),
            resource: format!("{}/{}", m.namespace(), m.name()),
            estimated_savings: None,
            impact: "Medium".to_string(),
            effort: "Low".to_string(),
        })
        .collect()
}

#[cfg(feature = "web")]
async fn list_recommendations(
    State(state): State<SharedState>,
    Query(query): Query<RecommendationQuery>,
) -> Json<Vec<Recommendation>> {
    use kube::Api;
    let (client, scope) = {
        let s = state.read().await;
        (
            s.client().client(),
            query
                .namespace
                .clone()
                .unwrap_or_else(|| s.namespace.clone()),
        )
    };
    let api: Api<crate::kairon::Machine> = if scope == "all" {
        Api::all(client)
    } else {
        Api::namespaced(client, &scope)
    };
    let machines = api
        .list(&Default::default())
        .await
        .map(|l| l.items)
        .unwrap_or_default();
    Json(recommend(&machines))
}

#[cfg(all(test, feature = "web"))]
mod tests {
    use super::*;
    use crate::kairon::{Machine, MachineResources, MachineSpec};

    #[test]
    fn sized_machines_get_no_advice_and_no_saving_is_ever_claimed() {
        let sized = Machine::new(
            "ok",
            MachineSpec {
                resources: MachineResources {
                    cpu: "1".into(),
                    memory: "1Gi".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let typed = Machine::new(
            "typed",
            MachineSpec {
                instance_type_name: Some("u1.small".into()),
                ..Default::default()
            },
        );
        assert!(recommend(&[sized.clone(), typed]).is_empty());

        let recs = recommend(&[sized, Machine::new("bare", MachineSpec::default())]);
        assert_eq!(recs.len(), 1);
        assert!(recs[0].resource.ends_with("/bare"));
        assert!(recs[0].estimated_savings.is_none());
    }
}
