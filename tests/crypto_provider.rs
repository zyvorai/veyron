// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Both rustls crypto providers (aws-lc-rs and ring) are compiled in, so rustls cannot choose one by
//! itself: building any TLS client config panics until a default is installed. Every entry point
//! calls `install_crypto_provider`; this guards the helper itself.
#![cfg(feature = "web")]

#[tokio::test]
async fn an_https_kube_client_builds_once_the_provider_is_installed() {
    veyron::install_crypto_provider();
    // Idempotent: a second call must not panic or change anything.
    veyron::install_crypto_provider();
    let cfg = kube::Config::new("https://127.0.0.1:1".parse().expect("static uri"));
    kube::Client::try_from(cfg).expect("an https client config builds with the provider installed");
}
