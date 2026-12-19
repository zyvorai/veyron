// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Per-cluster kairon-node relay settings.
//!
//! One Veyron API has one URL template and one bearer token for the relay by default
//! (`VEYRON_KAIRON_NODE_URL`, `KAIRON_NODE_CONSOLE_TOKEN`). When the API is pointed at another
//! kubeconfig context, that other cluster's relay may use a different template, token, CA or TLS
//! mode. `VEYRON_KAIRON_RELAY_CLUSTERS_FILE` names a TOML (or JSON) file that maps the cluster
//! name (the kubeconfig context name) to overrides:
//!
//! ```toml
//! [clusters.prod-eks]
//! urlTemplate  = "https://{node_ip}:8090"
//! tokenFile    = "/etc/veyron/relay/prod-eks.token"   # mounted Secret key
//! caBundleFile = "/etc/veyron/relay/prod-eks.ca.pem"  # PEM, optional
//! tlsInsecure  = false                                # optional
//! ```
//!
//! Every field is optional and a missing one is inherited from the default settings. Tokens and
//! CA bundles are only ever read from files (never inline), so the file itself holds no secret.
//! With no file configured, or a cluster not listed in it, behaviour is exactly the single
//! default pair.
//!
//! A cluster that *is* listed never falls back to the default token when its own token cannot
//! be read, and an unreadable or invalid file fails every relay call: sending one cluster's
//! token to another cluster's relay is worse than an error. Token and CA contents are never
//! logged or put into error messages (paths are).

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const CLUSTERS_FILE_ENV: &str = "VEYRON_KAIRON_RELAY_CLUSTERS_FILE";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClusterRelayEntry {
    pub url_template: Option<String>,
    pub token_file: Option<String>,
    pub ca_bundle_file: Option<String>,
    pub tls_insecure: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterRelayFile {
    #[serde(default)]
    pub clusters: BTreeMap<String, ClusterRelayEntry>,
}

impl ClusterRelayFile {
    /// Parse TOML, or JSON when the text starts with `{`.
    pub fn parse(text: &str) -> Result<Self> {
        let f: Self = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).context("parse relay clusters file as JSON")?
        } else {
            toml::from_str(text).context("parse relay clusters file as TOML")?
        };
        for (name, e) in &f.clusters {
            if let Some(t) = &e.url_template {
                if !(t.starts_with("http://") || t.starts_with("https://")) {
                    bail!(
                        "relay cluster {name:?}: urlTemplate must start with http:// or https://"
                    );
                }
            }
        }
        Ok(f)
    }

    /// The file named by `VEYRON_KAIRON_RELAY_CLUSTERS_FILE`, if set. Read on every call so a
    /// rotated Secret or edited ConfigMap is picked up without a restart.
    pub fn from_env() -> Result<Option<Self>> {
        let Some(path) = std::env::var(CLUSTERS_FILE_ENV)
            .ok()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
        else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("read {CLUSTERS_FILE_ENV} ({path})"))?;
        Self::parse(&text)
            .with_context(|| format!("{CLUSTERS_FILE_ENV} ({path})"))
            .map(Some)
    }
}

/// How to verify the relay's certificate.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RelayTls {
    pub insecure: bool,
    /// PEM bundle that replaces the default trust store for this relay (added as extra roots
    /// for HTTP calls, and used as the only roots for the console WebSocket).
    pub ca_pem: Option<Vec<u8>>,
}

impl std::fmt::Debug for RelayTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayTls")
            .field("insecure", &self.insecure)
            .field("ca_pem", &self.ca_pem.as_ref().map(|c| c.len()))
            .finish()
    }
}

impl RelayTls {
    /// Apply to an HTTP client builder.
    pub fn apply(&self, mut b: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
        b = b.danger_accept_invalid_certs(self.insecure);
        if let Some(pem) = &self.ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(pem)
                .context("relay CA bundle is not valid PEM")?;
            for c in certs {
                b = b.add_root_certificate(c);
            }
        }
        Ok(b)
    }

    /// The CA bundle as DER certificates, for the rustls WebSocket connector.
    pub fn ca_der(&self) -> Option<Vec<Vec<u8>>> {
        let pem = self.ca_pem.as_ref()?;
        let ders: Vec<Vec<u8>> = rustls_pemfile::certs(&mut pem.as_slice())
            .filter_map(|c| c.ok())
            .map(|c| c.as_ref().to_vec())
            .collect();
        (!ders.is_empty()).then_some(ders)
    }
}

/// The settings to talk to one cluster's relay.
#[derive(Clone)]
pub struct RelayProfile {
    pub template: String,
    pub token: Option<String>,
    pub tls: RelayTls,
    /// The cluster the settings came from, `None` for the default pair.
    pub cluster: Option<String>,
}

impl std::fmt::Debug for RelayProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayProfile")
            .field("template", &self.template)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("tls", &self.tls)
            .field("cluster", &self.cluster)
            .finish()
    }
}

fn read_secret_file(path: &str, what: &str, cluster: &str) -> Result<Vec<u8>> {
    std::fs::read(Path::new(path))
        .with_context(|| format!("relay cluster {cluster:?}: read {what} file {path}"))
}

impl RelayProfile {
    /// The default pair, or the overrides for `cluster` laid over it.
    pub fn resolve(
        default: RelayProfile,
        file: Option<&ClusterRelayFile>,
        cluster: &str,
    ) -> Result<RelayProfile> {
        let Some(entry) = file.and_then(|f| f.clusters.get(cluster)) else {
            return Ok(default);
        };
        let mut p = default;
        p.cluster = Some(cluster.to_string());
        if let Some(t) = &entry.url_template {
            p.template = t.clone();
        }
        if let Some(path) = &entry.token_file {
            let raw = read_secret_file(path, "token", cluster)?;
            let tok = String::from_utf8(raw)
                .map_err(|_| anyhow!("relay cluster {cluster:?}: token file {path} is not UTF-8"))?
                .trim()
                .to_string();
            if tok.is_empty() {
                bail!("relay cluster {cluster:?}: token file {path} is empty");
            }
            p.token = Some(tok);
        }
        if let Some(path) = &entry.ca_bundle_file {
            let pem = read_secret_file(path, "CA bundle", cluster)?;
            if rustls_pemfile::certs(&mut pem.as_slice()).next().is_none() {
                bail!("relay cluster {cluster:?}: CA bundle {path} holds no PEM certificate");
            }
            p.tls.ca_pem = Some(pem);
        }
        if let Some(i) = entry.tls_insecure {
            p.tls.insecure = i;
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_profile() -> RelayProfile {
        RelayProfile {
            template: "http://{node_ip}:8090".into(),
            token: Some("default-token".into()),
            tls: RelayTls {
                insecure: true,
                ca_pem: None,
            },
            cluster: None,
        }
    }

    const CERT: &str = "-----BEGIN CERTIFICATE-----\nMIIB/DCCAaICCQDifzsr5z125jAKBggqhkjOPQQDAjAMMQowCAYDVQQDDAFhMB4X\nDTI2MTIwNzA0NTgzMloXDTM2MTIwNDA0NTgzMlowDDEKMAgGA1UEAwwBYTCCAUsw\nggEDBgcqhkjOPQIBMIH3AgEBMCwGByqGSM49AQECIQD/////AAAAAQAAAAAAAAAA\nAAAAAP///////////////zBbBCD/////AAAAAQAAAAAAAAAAAAAAAP//////////\n/////AQgWsY12Ko6k+ez671VdpiGvGUdBrDMU7D2O848PifSYEsDFQDEnTYIhucE\nk2pmeOETnSa3gZ9+kARBBGsX0fLhLEJH+Lzm5WOkQPJ3A32BLeszoPShOUXYmMKW\nT+NC4v4af5uO5+tKfA+eFivOM1drMV7Oy7ZAaDe/UfUCIQD/////AAAAAP//////\n////vOb6racXnoTzucrC/GMlUQIBAQNCAASAW3zV9vuF9mpDTsnXb4jXHww3kLgL\n6MAisZnknN+NeDRWAIk5lkDAqUIUrAGPSPiWUktD/JbNObuqVpsXiIvKMAoGCCqG\nSM49BAMCA0gAMEUCIQCURYh267fo6DeLeMredmH7WkTUcWTcOnQZPnRjyg2qBQIg\naIN0uW9qed9sv5CkiEhm7dpPVu6o6NP1HB/1y/6f6AU=\n-----END CERTIFICATE-----\n";

    #[test]
    fn unlisted_cluster_and_no_file_keep_the_default() {
        let p = RelayProfile::resolve(default_profile(), None, "prod").unwrap();
        assert_eq!(p.cluster, None);
        assert_eq!(p.token.as_deref(), Some("default-token"));
        let f = ClusterRelayFile::parse("[clusters.other]\nurlTemplate = \"https://x\"").unwrap();
        let p = RelayProfile::resolve(default_profile(), Some(&f), "prod").unwrap();
        assert_eq!(p.cluster, None);
        assert_eq!(p.template, "http://{node_ip}:8090");
    }

    #[test]
    fn listed_cluster_overrides_and_inherits_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let tok = d.path().join("t");
        std::fs::write(&tok, "  eks-token\n").unwrap();
        let ca = d.path().join("ca.pem");
        std::fs::write(&ca, CERT).unwrap();
        let toml = format!(
            "[clusters.prod-eks]\nurlTemplate = \"https://{{node_ip}}:8090\"\ntokenFile = {:?}\ncaBundleFile = {:?}\ntlsInsecure = false\n\n[clusters.url-only]\nurlTemplate = \"https://{{node}}.relay:8090\"\n",
            tok.to_str().unwrap(),
            ca.to_str().unwrap()
        );
        let f = ClusterRelayFile::parse(&toml).unwrap();
        let p = RelayProfile::resolve(default_profile(), Some(&f), "prod-eks").unwrap();
        assert_eq!(p.cluster.as_deref(), Some("prod-eks"));
        assert_eq!(p.template, "https://{node_ip}:8090");
        assert_eq!(p.token.as_deref(), Some("eks-token"));
        assert!(!p.tls.insecure);
        assert!(p.tls.ca_pem.is_some());
        assert_eq!(p.tls.ca_der().map(|v| v.len()), Some(1));
        p.tls
            .apply(reqwest::Client::builder())
            .unwrap()
            .build()
            .unwrap();
        // Fields not given are inherited.
        let p = RelayProfile::resolve(default_profile(), Some(&f), "url-only").unwrap();
        assert_eq!(p.template, "https://{node}.relay:8090");
        assert_eq!(p.token.as_deref(), Some("default-token"));
        assert!(p.tls.insecure);
    }

    #[test]
    fn json_form_parses_too() {
        let f =
            ClusterRelayFile::parse(r#"{"clusters":{"a":{"urlTemplate":"http://{node_ip}:1"}}}"#)
                .unwrap();
        assert_eq!(
            f.clusters["a"].url_template.as_deref(),
            Some("http://{node_ip}:1")
        );
    }

    #[test]
    fn a_listed_cluster_never_falls_back_to_the_default_token() {
        let f =
            ClusterRelayFile::parse("[clusters.a]\ntokenFile = \"/nonexistent/token\"").unwrap();
        let e = RelayProfile::resolve(default_profile(), Some(&f), "a").unwrap_err();
        assert!(format!("{e:#}").contains("/nonexistent/token"));
        let d = tempfile::tempdir().unwrap();
        let empty = d.path().join("empty");
        std::fs::write(&empty, " \n").unwrap();
        let f = ClusterRelayFile::parse(&format!(
            "[clusters.a]\ntokenFile = {:?}",
            empty.to_str().unwrap()
        ))
        .unwrap();
        assert!(RelayProfile::resolve(default_profile(), Some(&f), "a").is_err());
        // The default cluster is unaffected by a broken entry for another one.
        assert!(RelayProfile::resolve(default_profile(), Some(&f), "b").is_ok());
    }

    #[test]
    fn invalid_files_and_values_are_rejected() {
        assert!(ClusterRelayFile::parse("[clusters.a]\nurlTemplate = \"ftp://x\"").is_err());
        assert!(ClusterRelayFile::parse("[clusters.a]\ntoken = \"inline-secret\"").is_err());
        assert!(ClusterRelayFile::parse("not toml {{{").is_err());
        let d = tempfile::tempdir().unwrap();
        let bad = d.path().join("bad.pem");
        std::fs::write(&bad, "not a certificate").unwrap();
        let f = ClusterRelayFile::parse(&format!(
            "[clusters.a]\ncaBundleFile = {:?}",
            bad.to_str().unwrap()
        ))
        .unwrap();
        assert!(RelayProfile::resolve(default_profile(), Some(&f), "a").is_err());
    }

    #[test]
    fn debug_output_never_shows_the_token() {
        let s = format!("{:?}", default_profile());
        assert!(!s.contains("default-token"), "{s}");
        assert!(s.contains("redacted"));
    }

    #[test]
    fn secrets_are_not_in_error_text() {
        let d = tempfile::tempdir().unwrap();
        let tok = d.path().join("t");
        std::fs::write(&tok, "s3cret-value").unwrap();
        let f = ClusterRelayFile::parse(&format!(
            "[clusters.a]\ntokenFile = {:?}\ncaBundleFile = \"/nonexistent/ca\"",
            tok.to_str().unwrap()
        ))
        .unwrap();
        let e = format!(
            "{:#}",
            RelayProfile::resolve(default_profile(), Some(&f), "a").unwrap_err()
        );
        assert!(!e.contains("s3cret-value"));
    }
}
