// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `GET /api/v1/notification-channels/digest` previews the daily digest as it would read now.
//! `POST /api/v1/notification-channels/digest/send` sends it to the notification channels right away.
//! Both are Admin only, with the rest of `/notification-channels`. The schedule itself is
//! `VEYRON_DIGEST_ENABLED=1` (see `notifications::digest`).

use crate::api::http_server::web::SharedState;
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde_json::{Value, json};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/notification-channels/digest", get(preview))
        .route("/notification-channels/digest/send", post(send))
        .with_state(state)
}

async fn ctx(state: &SharedState) -> (crate::kube::KubeClient, String) {
    let s = state.read().await;
    (s.kube_client.clone(), s.namespace.clone())
}

async fn preview(State(state): State<SharedState>) -> Json<Value> {
    let (kube, ns) = ctx(&state).await;
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let d = crate::notifications::digest::build(
        &crate::notifications::digest::gather(&kube, &ns).await,
        &date,
    );
    Json(json!({
        "digest": d,
        "scheduled": std::env::var("VEYRON_DIGEST_ENABLED").as_deref() == Ok("1"),
    }))
}

async fn send(State(state): State<SharedState>) -> Json<Value> {
    let (kube, ns) = ctx(&state).await;
    let (d, channels) = crate::notifications::digest::send_now(&kube, &ns).await;
    Json(json!({ "digest": d, "sent_to": channels }))
}
