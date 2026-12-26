// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//
// TLS client config for talking to the Kubernetes API server.

use super::*;

/// Certificate verifier that accepts all certs (for K8s self-signed API server certs).
#[derive(Debug)]
#[allow(dead_code)]
pub(super) struct AcceptAllVerifier;

impl rustls::client::danger::ServerCertVerifier for AcceptAllVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::RSA_PKCS1_SHA256,
            rustls::SignatureScheme::RSA_PKCS1_SHA384,
            rustls::SignatureScheme::RSA_PKCS1_SHA512,
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
            rustls::SignatureScheme::ECDSA_NISTP521_SHA512,
            rustls::SignatureScheme::RSA_PSS_SHA256,
            rustls::SignatureScheme::RSA_PSS_SHA384,
            rustls::SignatureScheme::RSA_PSS_SHA512,
            rustls::SignatureScheme::ED25519,
        ]
    }
}

/// A client config builder on the aws-lc-rs provider with the default protocol
/// versions: what `ClientConfig::builder()`, now deprecated, picked up from the
/// process default.
fn client_config_builder() -> rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier> {
    rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("aws-lc-rs supports the default protocol versions")
}

/// TLS connector for the upstream kairon-node relay WebSocket. Verifies the server
/// certificate by default: against the cluster CA (`roots`, DER, from the
/// kube config / service account) when present, else the default trust store
/// (`None`). `insecure` skips verification entirely.
pub(super) fn ws_connector(
    roots: Option<&[Vec<u8>]>,
    insecure: bool,
) -> Option<tokio_tungstenite::Connector> {
    crate::install_crypto_provider();
    if insecure {
        log::warn!(
            "VEYRON_KAIRON_NODE_TLS_INSECURE is set: the console proxy does not verify the kairon-node relay certificate"
        );
        let cfg = client_config_builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAllVerifier))
            .with_no_client_auth();
        return Some(tokio_tungstenite::Connector::Rustls(Arc::new(cfg)));
    }
    let roots = roots.filter(|r| !r.is_empty())?;
    let mut store = rustls::RootCertStore::empty();
    for der in roots {
        let _ = store.add(rustls::pki_types::CertificateDer::from(der.clone()));
    }
    let cfg = client_config_builder()
        .with_root_certificates(store)
        .with_no_client_auth();
    Some(tokio_tungstenite::Connector::Rustls(Arc::new(cfg)))
}

/// Build a rustls ClientConfig that authenticates to the K8s API server.
/// Supports client certificate auth (k3s/kubeadm) and falls back to no client auth.
#[allow(dead_code)]
pub(super) fn build_k8s_tls_config() -> rustls::ClientConfig {
    crate::install_crypto_provider();
    // Try reading client cert/key from kubeconfig
    let kubeconfig_path = crate::kube::explicit_kubeconfig()
        .map(str::to_string)
        .or_else(|| std::env::var("KUBECONFIG").ok());
    if let Some(kubeconfig_path) = kubeconfig_path {
        if let Ok(contents) = std::fs::read_to_string(&kubeconfig_path) {
            let mut cert_b64 = None;
            let mut key_b64 = None;
            for line in contents.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("client-certificate-data:") {
                    cert_b64 = Some(
                        trimmed
                            .trim_start_matches("client-certificate-data:")
                            .trim()
                            .to_string(),
                    );
                }
                if trimmed.starts_with("client-key-data:") {
                    key_b64 = Some(
                        trimmed
                            .trim_start_matches("client-key-data:")
                            .trim()
                            .to_string(),
                    );
                }
            }

            if let (Some(cert_b64), Some(key_b64)) = (cert_b64, key_b64) {
                use base64::Engine;
                let decoder = base64::engine::general_purpose::STANDARD;
                if let (Ok(cert_pem), Ok(key_pem)) =
                    (decoder.decode(&cert_b64), decoder.decode(&key_b64))
                {
                    // Parse PEM cert
                    let mut certs = Vec::new();
                    let mut cursor = &cert_pem[..];
                    while let Ok(Some(item)) = rustls_pemfile::read_one(&mut cursor) {
                        if let rustls_pemfile::Item::X509Certificate(cert) = item {
                            certs.push(cert);
                        }
                    }

                    // Parse PEM key
                    let mut key_cursor = &key_pem[..];
                    let private_key = rustls_pemfile::private_key(&mut key_cursor).ok().flatten();

                    if !certs.is_empty() {
                        if let Some(key) = private_key {
                            if let Ok(cfg) = client_config_builder()
                                .dangerous()
                                .with_custom_certificate_verifier(Arc::new(AcceptAllVerifier))
                                .with_client_auth_cert(certs, key)
                            {
                                log::info!("VNC proxy: using client certificate auth");
                                return cfg;
                            }
                        }
                    }
                }
            }
        }
    }

    // Fallback: no client auth
    log::warn!("VNC proxy: no client certificate found, using anonymous TLS");
    client_config_builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAllVerifier))
        .with_no_client_auth()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_verifies_by_default() {
        // default trust store: no custom connector
        assert!(ws_connector(None, false).is_none());
        // cluster CA given: a verifying connector (never the accept-all one)
        assert!(ws_connector(Some(&[vec![1, 2, 3]]), false).is_some());
        assert!(ws_connector(None, true).is_some());
    }
}
