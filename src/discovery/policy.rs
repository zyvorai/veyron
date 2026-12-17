// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What a source may be: HTTPS only, no credentials in the URL, no private/loopback/link-local
//! targets unless an Admin allowed them for that source, and a checked CA bundle.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use super::model::{Kind, MAX_CA_BYTES, Record, Source, SourceInput, valid_source_name};
use crate::notifications::channels::{NetPolicy, guard_host, parse_target_url};

pub fn policy_for(source: &Source) -> NetPolicy {
    NetPolicy {
        allow_private: source.allow_private,
    }
}

/// Shape of the URL (no network). Always https, even for a lab source: only the address policy
/// is relaxed by `allow_private`. Returns the origin without a trailing slash, plus host and port.
pub fn check_url(raw: &str, allow_private: bool) -> Result<(String, String, u16), String> {
    let (url, host, port) = parse_target_url(raw, NetPolicy { allow_private })
        .map_err(|e| e.to_string().replace("the URL", "the source URL"))?;
    if url.scheme() != "https" {
        return Err(
            "the source URL must use https:// (plain http is never allowed for a source)".into(),
        );
    }
    if (!url.path().is_empty() && url.path() != "/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "the source URL must be just https://host[:port] (no path, query or fragment)".into(),
        );
    }
    let origin = match url.port() {
        Some(p) => format!("https://{host}:{p}"),
        None => format!("https://{host}"),
    };
    Ok((origin, host, port))
}

/// Resolve the host and refuse blocked addresses (unless allowed). Connect to the returned
/// address so a DNS answer that changes after the check cannot redirect the request.
pub async fn resolve(source: &Source) -> Result<(String, String, SocketAddr), String> {
    let (origin, host, port) = check_url(&source.url, source.allow_private)?;
    let addr = guard_host(&host, port, policy_for(source))
        .await
        .map_err(|e| e.to_string())?;
    Ok((origin, host, addr))
}

fn clean_secret(label: &str, v: &Option<String>) -> Result<String, String> {
    let v = v.as_deref().unwrap_or("").trim();
    if v.is_empty() {
        return Err(format!("{label} is required"));
    }
    if v.len() > 1024 || v.chars().any(|c| c.is_control()) {
        return Err(format!("{label} is too long or has control characters"));
    }
    Ok(v.to_string())
}

/// Validate CA PEM text: size cap and at least one parseable certificate.
pub fn check_ca(pem: &str) -> Result<(), String> {
    if pem.len() > MAX_CA_BYTES {
        return Err(format!("ca_pem is larger than {} KiB", MAX_CA_BYTES / 1024));
    }
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err("ca_pem must be a PEM bundle of CA certificates".into());
    }
    reqwest::Certificate::from_pem_bundle(pem.as_bytes())
        .map_err(|e| format!("ca_pem is not a valid PEM certificate bundle: {e}"))
        .and_then(|v| {
            if v.is_empty() {
                Err("ca_pem holds no certificate".to_string())
            } else {
                Ok(())
            }
        })
}

/// Turn a request into a record (checks everything that needs no network).
pub fn into_record(input: SourceInput, now: &str, by: &str) -> Result<Record, String> {
    if !valid_source_name(&input.name) {
        return Err("name must be 1 to 40 characters: lowercase letters, digits and '-'".into());
    }
    let kind = Kind::parse(&input.kind).ok_or("kind must be vcenter, hyperv or proxmox")?;
    let (origin, _, _) = check_url(&input.url, input.allow_private)?;
    let ca_pem = input
        .ca_pem
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(pem) = &ca_pem {
        check_ca(pem)?;
        if input.insecure_skip_tls_verify {
            return Err("give either ca_pem or insecure_skip_tls_verify, not both".into());
        }
    }
    let mut secrets = BTreeMap::new();
    match kind {
        Kind::Vcenter | Kind::Hyperv => {
            if input.token_id.is_some() || input.token_secret.is_some() {
                return Err(
                    "token_id/token_secret are for proxmox; use username and password".into(),
                );
            }
            secrets.insert(
                "username".to_string(),
                clean_secret("username", &input.username)?,
            );
            secrets.insert(
                "password".to_string(),
                clean_secret("password", &input.password)?,
            );
        }
        Kind::Proxmox => {
            if input.username.is_some() || input.password.is_some() {
                return Err("username/password are for vcenter and hyperv; proxmox uses an API token (token_id, token_secret)".into());
            }
            let id = clean_secret("token_id", &input.token_id)?;
            if !id.contains('@') || !id.contains('!') {
                return Err("token_id must look like user@realm!tokenname".into());
            }
            secrets.insert("token_id".to_string(), id);
            secrets.insert(
                "token_secret".to_string(),
                clean_secret("token_secret", &input.token_secret)?,
            );
        }
    }
    let secret_ref = Some(super::store::secret_name(&input.name));
    Ok(Record {
        source: Source {
            name: input.name,
            kind: kind.as_str().to_string(),
            url: origin,
            ca_pem,
            insecure: input.insecure_skip_tls_verify,
            allow_private: input.allow_private,
            secret_ref,
            created_at: now.to_string(),
            created_by: by.to_string(),
            ..Default::default()
        },
        secrets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: &str, url: &str) -> SourceInput {
        SourceInput {
            name: "lab".into(),
            kind: kind.into(),
            url: url.into(),
            username: Some("admin@vsphere.local".into()),
            password: Some("pw".into()),
            token_id: Some("root@pam!veyron".into()),
            token_secret: Some("tok".into()),
            ..Default::default()
        }
    }

    fn vc(url: &str) -> SourceInput {
        let mut i = input("vcenter", url);
        i.token_id = None;
        i.token_secret = None;
        i
    }

    #[test]
    fn plain_http_is_refused_even_when_private_is_allowed() {
        let mut i = vc("http://vc.example.com");
        i.allow_private = true;
        assert!(into_record(i, "t", "me").unwrap_err().contains("https"));
        assert!(check_url("http://10.0.0.5", true).is_err());
    }

    #[test]
    fn private_loopback_and_link_local_targets_are_refused_by_default() {
        for u in [
            "https://127.0.0.1",
            "https://10.1.2.3",
            "https://192.168.1.10:8006",
            "https://169.254.169.254",
            "https://localhost",
            "https://vc.internal",
            "https://[::1]",
        ] {
            let e = into_record(vc(u), "t", "me").unwrap_err();
            assert!(e.contains("private") || e.contains("internal"), "{u}: {e}");
        }
    }

    #[test]
    fn an_admin_can_allow_a_private_target_for_one_source() {
        let mut i = vc("https://10.1.2.3");
        i.allow_private = true;
        let r = into_record(i, "t", "me").unwrap();
        assert!(r.source.allow_private);
        assert!(r.view().warnings.iter().any(|w| w.contains("private")));
    }

    #[test]
    fn urls_with_credentials_paths_or_queries_are_refused() {
        assert!(check_url("https://user:pw@vc.example.com", false).is_err());
        assert!(check_url("https://vc.example.com/ui", false).is_err());
        assert!(check_url("https://vc.example.com/?x=1", false).is_err());
        assert_eq!(
            check_url("https://vc.example.com:8443/", false).unwrap().0,
            "https://vc.example.com:8443"
        );
    }

    #[test]
    fn credentials_must_match_the_kind() {
        assert!(
            into_record(input("proxmox", "https://pve.example.com:8006"), "t", "me")
                .unwrap_err()
                .contains("proxmox uses an API token")
        );
        let mut p = input("proxmox", "https://pve.example.com:8006");
        p.username = None;
        p.password = None;
        p.token_id = Some("root@pam".into());
        assert!(
            into_record(p, "t", "me")
                .unwrap_err()
                .contains("user@realm!tokenname")
        );
        let mut v = vc("https://vc.example.com");
        v.password = None;
        assert!(into_record(v, "t", "me").unwrap_err().contains("password"));
        let mut v = vc("https://vc.example.com");
        v.password = Some("a\nb".into());
        assert!(into_record(v, "t", "me").is_err());
    }

    #[test]
    fn insecure_and_ca_bundle_are_mutually_exclusive_and_shown() {
        let mut i = vc("https://vc.example.com");
        i.insecure_skip_tls_verify = true;
        let r = into_record(i, "t", "me").unwrap();
        let v = r.view();
        assert_eq!(v.tls, "INSECURE");
        assert!(v.warnings[0].contains("OFF"));
        let mut i = vc("https://vc.example.com");
        i.insecure_skip_tls_verify = true;
        i.ca_pem = Some("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".into());
        assert!(into_record(i, "t", "me").is_err());
        assert!(check_ca("not a pem").is_err());
        assert!(check_ca(&"x".repeat(MAX_CA_BYTES + 1)).is_err());
    }

    #[test]
    fn the_view_never_carries_credentials() {
        let r = into_record(vc("https://vc.example.com"), "t", "me").unwrap();
        let json = serde_json::to_string(&r.view()).unwrap();
        assert!(!json.contains("pw") && !json.contains("password"));
        assert!(!json.contains("admin@vsphere.local"));
        assert!(r.view().has_credentials);
        assert!(!format!("{r:?}").contains("admin@vsphere.local"));
    }

    #[test]
    fn names_are_dns_labels() {
        assert!(valid_source_name("dc1-vcenter"));
        assert!(!valid_source_name("Dc1"));
        assert!(!valid_source_name("-a"));
        assert!(!valid_source_name(&"a".repeat(41)));
    }

    #[test]
    fn hyperv_registers_and_says_it_is_fake_tested_over_winrm_basic() {
        let mut i = input("hyperv", "https://hv.example.com");
        i.token_id = None;
        i.token_secret = None;
        let r = into_record(i, "t", "me").unwrap();
        let v = r.view();
        assert!(v.implemented);
        assert!(
            v.warnings
                .iter()
                .any(|w| w.contains("WinRM") && w.contains("not verified against a real Hyper-V"))
        );
    }
}
