// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{Json, Router, extract::State, routing::get};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;
#[cfg(feature = "web")]
use k8s_openapi::api::core::v1::Secret;

/// Helm release response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelmReleaseResponse {
    pub name: String,
    pub namespace: String,
    pub chart: String,
    pub chart_version: String,
    pub app_version: String,
    pub status: String,
    pub revision: u32,
    pub updated_at: String,
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/helm/releases", get(list_helm_releases))
        .with_state(state)
}

/// Discover Helm releases by listing Secrets labeled with `owner=helm`.
#[cfg(feature = "web")]
async fn list_helm_releases(State(state): State<SharedState>) -> Json<Vec<HelmReleaseResponse>> {
    let s = state.read().await;
    let api: kube::api::Api<Secret> = kube::api::Api::all(s.client().client());
    let params = kube::api::ListParams::default().labels("owner=helm");
    let secrets = match api.list(&params).await {
        Ok(list) => list,
        Err(_) => return Json(vec![]),
    };

    let mut releases: std::collections::HashMap<(String, String), (HelmReleaseResponse, &Secret)> =
        std::collections::HashMap::new();

    for secret in &secrets.items {
        let labels = secret.metadata.labels.as_ref();
        let annotations = secret.metadata.annotations.as_ref();
        let name = labels
            .and_then(|l| l.get("name"))
            .cloned()
            .or_else(|| {
                annotations
                    .and_then(|a| a.get("meta.helm.sh/release-name"))
                    .cloned()
            })
            .or_else(|| secret.metadata.name.as_deref().and_then(parse_release_name))
            .unwrap_or_default();
        let status = labels
            .and_then(|l| l.get("status"))
            .cloned()
            .unwrap_or_else(|| "unknown".to_string());
        let version: u32 = labels
            .and_then(|l| l.get("version"))
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);

        // Keep only the latest revision per release; releases are named per namespace.
        let namespace = secret.metadata.namespace.clone().unwrap_or_default();
        if releases
            .get(&(namespace.clone(), name.clone()))
            .is_some_and(|(r, _)| r.revision >= version)
        {
            continue;
        }
        releases.insert(
            (namespace.clone(), name.clone()),
            (
                HelmReleaseResponse {
                    name,
                    namespace,
                    chart: String::new(),
                    chart_version: String::new(),
                    app_version: String::new(),
                    status,
                    revision: version,
                    updated_at: secret
                        .metadata
                        .creation_timestamp
                        .as_ref()
                        .map(|t| t.0.to_rfc3339())
                        .unwrap_or_default(),
                },
                secret,
            ),
        );
    }

    // Only the latest revision of each release is decoded.
    let mut out: Vec<HelmReleaseResponse> = releases
        .into_values()
        .map(|(mut r, secret)| {
            if let Some(chart) = secret
                .data
                .as_ref()
                .and_then(|d| d.get("release"))
                .and_then(|v| chart_metadata(&v.0))
            {
                r.chart = chart.name;
                r.chart_version = chart.version;
                r.app_version = chart.app_version;
            }
            r
        })
        .collect();
    out.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));

    Json(out)
}

#[cfg(feature = "web")]
fn parse_release_name(secret_name: &str) -> Option<String> {
    let remainder = secret_name.strip_prefix("sh.helm.release.v1.")?;
    let (name, _) = remainder.rsplit_once(".v")?;
    Some(name.to_string())
}

/// `chart.metadata` of a release record. The rest of the record (values, manifests) is never kept.
#[cfg(feature = "web")]
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ChartMetadata {
    name: String,
    version: String,
    #[serde(rename = "appVersion")]
    app_version: String,
}

/// Largest release record that will be unpacked.
#[cfg(feature = "web")]
const MAX_RELEASE_BYTES: u64 = 16 * 1024 * 1024;

/// A Helm 3 release Secret holds base64 of gzipped JSON under `release`.
#[cfg(feature = "web")]
fn chart_metadata(release: &[u8]) -> Option<ChartMetadata> {
    use base64::Engine;
    use std::io::Read;

    #[derive(Deserialize)]
    struct Release {
        chart: Chart,
    }
    #[derive(Deserialize)]
    struct Chart {
        metadata: ChartMetadata,
    }

    let packed = base64::engine::general_purpose::STANDARD
        .decode(release)
        .ok()?;
    let reader = flate2::read::GzDecoder::new(packed.as_slice()).take(MAX_RELEASE_BYTES);
    let record: Release = serde_json::from_reader(std::io::BufReader::new(reader)).ok()?;
    Some(record.chart.metadata)
}

#[cfg(all(test, feature = "web"))]
mod tests {
    use super::*;

    #[test]
    fn parse_release_name_from_helm_secret() {
        assert_eq!(
            parse_release_name("sh.helm.release.v1.veyron.v3"),
            Some("veyron".to_string())
        );
    }

    #[test]
    fn chart_metadata_is_read_from_a_release_record() {
        use base64::Engine;
        use std::io::Write;

        let json = br#"{"name":"kairon","chart":{"metadata":{"name":"kairon","version":"0.10.11","appVersion":"0.10.11"}},"config":{"token":"x"}}"#;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(json).unwrap();
        let record = base64::engine::general_purpose::STANDARD.encode(gz.finish().unwrap());

        let m = chart_metadata(record.as_bytes()).unwrap();
        assert_eq!(
            (m.name.as_str(), m.version.as_str(), m.app_version.as_str()),
            ("kairon", "0.10.11", "0.10.11")
        );
        assert!(chart_metadata(b"not a release").is_none());
    }
}
