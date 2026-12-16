// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::Result;
use std::path::PathBuf;

use crate::tui::colors::cli as color;

pub fn handle_catalog_export(output: Option<String>) -> Result<()> {
    let out = output
        .map(PathBuf::from)
        .unwrap_or_else(crate::catalog::default_output_dir);
    let (templates, profiles) = crate::catalog::export_catalog(&out)?;
    println!(
        "{}",
        color::success(&format!(
            "Exported {templates} VMTemplate and {profiles} VMProfile manifests to {}",
            out.display()
        ))
    );
    Ok(())
}

pub async fn handle_catalog_list(templates: bool, profiles: bool) -> Result<()> {
    let show_templates = templates || !profiles;
    let show_profiles = profiles || !templates;

    if show_templates {
        match crate::catalog::list_cluster_templates().await {
            Ok(list) if list.is_empty() => {
                println!(
                    "{}",
                    color::info("No VMTemplate CRDs in cluster (run: veyron catalog sync)")
                );
            }
            Ok(list) => {
                println!("{}", color::header("Cluster VMTemplate catalog:"));
                for t in list {
                    let family = t.family.as_deref().unwrap_or("other");
                    let desc = t.description.as_deref().unwrap_or("");
                    if desc.is_empty() {
                        println!(
                            "  {} {} {}",
                            color::value("•"),
                            color::label(&t.name),
                            color::info(&format!("({family})"))
                        );
                    } else {
                        println!(
                            "  {} {} {} — {}",
                            color::value("•"),
                            color::label(&t.name),
                            color::info(&format!("({family})")),
                            desc
                        );
                    }
                }
            }
            Err(e) => {
                return Err(e.context(
                    "list VMTemplate CRDs (install operator CRDs and run veyron catalog sync)",
                ));
            }
        }
    }

    if show_profiles {
        if show_templates {
            println!();
        }
        match crate::catalog::list_cluster_profiles().await {
            Ok(list) if list.is_empty() => {
                println!(
                    "{}",
                    color::info("No VMProfile CRDs in cluster (run: veyron catalog sync)")
                );
            }
            Ok(list) => {
                println!("{}", color::header("Cluster VMProfile catalog:"));
                for p in list {
                    println!(
                        "  {} {} — {} CPU, {}, disk {}",
                        color::value("•"),
                        color::label(&p.name),
                        p.cores,
                        p.memory,
                        p.disk_size
                    );
                }
            }
            Err(e) => {
                return Err(
                    e.context("list VMProfile CRDs (install operator CRDs and catalog sync)")
                );
            }
        }
    }
    Ok(())
}

async fn upsert_template(
    api: &kube::Api<crate::operator_crds::VMTemplate>,
    tpl: crate::operator_crds::VMTemplate,
) -> Result<()> {
    crate::catalog::upsert_template(api, tpl).await
}

async fn upsert_profile(
    api: &kube::Api<crate::operator_crds::VMProfile>,
    prof: crate::operator_crds::VMProfile,
) -> Result<()> {
    crate::catalog::upsert_profile(api, prof).await
}

/// Read every `*.yaml` manifest in `dir` as `T`, in a stable order. Any unreadable or malformed
/// file fails the whole sync and is named in the error.
fn read_manifests<T: serde::de::DeserializeOwned>(dir: &std::path::Path) -> Result<Vec<T>> {
    use anyhow::Context;

    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read catalog directory '{}'", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let content = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read catalog manifest '{}'", path.display()))?;
            serde_yml::from_str::<T>(&content)
                .with_context(|| format!("malformed catalog manifest '{}'", path.display()))
        })
        .collect()
}

/// Load the exported catalog from `dir` (`templates/` and `profiles/`). Fails, instead of
/// reporting a successful sync of nothing, when the export is missing or has no manifests.
fn load_catalog(
    dir: &std::path::Path,
) -> Result<(
    Vec<crate::operator_crds::VMTemplate>,
    Vec<crate::operator_crds::VMProfile>,
)> {
    let templates_dir = dir.join("templates");
    let profiles_dir = dir.join("profiles");
    if !templates_dir.is_dir() || !profiles_dir.is_dir() {
        anyhow::bail!(
            "catalog not exported: '{}' and '{}' must both exist (they are relative to the current directory). \
Run `veyron catalog export` first, from the same directory",
            templates_dir.display(),
            profiles_dir.display()
        );
    }
    let templates = read_manifests(&templates_dir)?;
    let profiles = read_manifests(&profiles_dir)?;
    if templates.is_empty() && profiles.is_empty() {
        anyhow::bail!(
            "no catalog manifests (*.yaml) found under '{}'; nothing to sync. Run `veyron catalog export` to regenerate them",
            dir.display()
        );
    }
    Ok((templates, profiles))
}

pub async fn handle_catalog_sync(_namespace: String) -> Result<()> {
    use anyhow::Context;
    use kube::Api;

    // Read and validate everything before touching the cluster.
    let (templates, profiles) = load_catalog(&crate::catalog::default_output_dir())?;

    let client = crate::kube::get_client().await.context(
        "cannot connect to the Kubernetes cluster to sync the catalog (check your kubeconfig/context); nothing was synced",
    )?;
    let tpl_api: Api<crate::operator_crds::VMTemplate> = Api::all(client.clone());
    let prof_api: Api<crate::operator_crds::VMProfile> = Api::all(client);

    let mut synced = 0usize;
    for tpl in templates {
        let name = kube::ResourceExt::name_any(&tpl);
        upsert_template(&tpl_api, tpl).await.with_context(|| {
            format!(
                "sync VMTemplate '{name}' ({synced} synced before this; are the operator CRDs installed and do you have cluster-scoped write access?)"
            )
        })?;
        synced += 1;
    }
    for prof in profiles {
        let name = kube::ResourceExt::name_any(&prof);
        upsert_profile(&prof_api, prof).await.with_context(|| {
            format!(
                "sync VMProfile '{name}' ({synced} synced before this; are the operator CRDs installed and do you have cluster-scoped write access?)"
            )
        })?;
        synced += 1;
    }
    println!(
        "{}",
        color::success(&format!(
            "Synced {synced} catalog CRDs to cluster (create or replace)"
        ))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_dir(tpl: &[(&str, &str)], prof: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (sub, files) in [("templates", tpl), ("profiles", prof)] {
            std::fs::create_dir(d.path().join(sub)).unwrap();
            for (n, c) in files {
                std::fs::write(d.path().join(sub).join(n), c).unwrap();
            }
        }
        d
    }

    #[test]
    fn missing_export_is_an_actionable_error() {
        let d = tempfile::tempdir().unwrap();
        let e = load_catalog(d.path()).unwrap_err().to_string();
        assert!(
            e.contains("catalog not exported") && e.contains("veyron catalog export"),
            "{e}"
        );
    }

    #[test]
    fn empty_export_fails_instead_of_syncing_zero() {
        let d = catalog_dir(&[], &[]);
        let e = load_catalog(d.path()).unwrap_err().to_string();
        assert!(e.contains("nothing to sync"), "{e}");
    }

    #[test]
    fn malformed_manifest_names_the_file() {
        let d = catalog_dir(&[("bad.yaml", "not: [a template")], &[]);
        let e = format!("{:#}", load_catalog(d.path()).unwrap_err());
        assert!(e.contains("bad.yaml") && e.contains("malformed"), "{e}");
    }

    #[test]
    fn exported_catalog_loads_back() {
        let d = tempfile::tempdir().unwrap();
        let (t, p) = crate::catalog::export_catalog(d.path()).unwrap();
        let (templates, profiles) = load_catalog(d.path()).unwrap();
        assert_eq!((templates.len(), profiles.len()), (t, p));
        assert!(t + p > 0);
    }
}
