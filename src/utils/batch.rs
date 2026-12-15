// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::config::VMConfig;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Batch VM creation configuration
#[derive(Debug, Serialize, Deserialize)]
pub struct BatchConfig {
    /// Default namespace for all VMs
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,

    /// List of VMs to create
    pub vms: Vec<VMConfig>,
}

impl BatchConfig {
    pub fn from_file(path: &str) -> Result<Self> {
        let content = std::fs::read_to_string(path)?;

        let file_path = std::path::Path::new(path);
        let ext = file_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let config: BatchConfig = match ext.as_str() {
            "json" => serde_json::from_str(&content)
                .map_err(|e| anyhow::anyhow!("Invalid JSON: {}", e))?,
            "yaml" | "yml" => {
                serde_yml::from_str(&content).map_err(|e| anyhow::anyhow!("Invalid YAML: {}", e))?
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "Unsupported file format '{}'. Use .json, .yaml, or .yml",
                    ext
                ));
            }
        };

        if config.vms.is_empty() {
            return Err(anyhow::anyhow!("'{}' lists no VMs under `vms:`", path));
        }
        let mut seen = std::collections::HashSet::new();
        for vm in &config.vms {
            if !seen.insert((vm.name.as_str(), vm.namespace.as_str())) {
                return Err(anyhow::anyhow!(
                    "VM '{}' is listed twice in '{}'",
                    vm.name,
                    path
                ));
            }
        }

        Ok(config)
    }

    /// Settle every VM's namespace. `cli` (the `--namespace` flag) overrides all of them; else a
    /// VM keeps its own, else it takes the file-level `namespace:`, else `default`.
    pub fn resolve_namespaces(&mut self, cli: Option<&str>, default: &str) {
        let fallback = self
            .namespace
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| default.to_string());
        for vm in &mut self.vms {
            match cli {
                Some(ns) => vm.namespace = ns.to_string(),
                None if vm.namespace.is_empty() => vm.namespace = fallback.clone(),
                None => {}
            }
        }
        if let Some(ns) = cli {
            self.namespace = Some(ns.to_string());
        } else if self.namespace.is_none() {
            self.namespace = Some(default.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_batch_config() {
        let yaml = r#"
namespace: production
vms:
  - name: web-1
    namespace: production
    cpu:
      cores: 2
      sockets: 1
      threads: 1
    memory:
      size: 4Gi
    disks:
      - name: rootdisk
        size: 20Gi
        boot_order: 1
        source:
          type: blank
    interfaces:
      - name: default
        network: default
        model: virtio
        network_type: pod
  - name: web-2
    namespace: production
    cpu:
      cores: 2
      sockets: 1
      threads: 1
    memory:
      size: 4Gi
    disks:
      - name: rootdisk
        size: 20Gi
        boot_order: 1
        source:
          type: blank
    interfaces:
      - name: default
        network: default
        model: virtio
        network_type: pod
"#;

        let config: BatchConfig = serde_yml::from_str(yaml).unwrap();
        assert_eq!(config.namespace, Some("production".to_string()));
        assert_eq!(config.vms.len(), 2);
        assert_eq!(config.vms[0].name, "web-1");
        assert_eq!(config.vms[1].name, "web-2");
    }

    fn two_vm_yaml(second_ns: &str) -> String {
        let vm = |name: &str, ns: &str| {
            format!(
                "  - name: {name}\n{ns}    cpu: {{cores: 1, sockets: 1, threads: 1}}\n    memory: {{size: 1Gi}}\n    disks: []\n    interfaces: []\n"
            )
        };
        format!(
            "namespace: filens\nvms:\n{}{}",
            vm("a", ""),
            vm("b", second_ns)
        )
    }

    #[test]
    fn vm_without_namespace_takes_file_namespace_then_flag_overrides_all() {
        let yaml = two_vm_yaml("    namespace: own\n");
        let mut cfg: BatchConfig = serde_yml::from_str(&yaml).unwrap();
        cfg.resolve_namespaces(None, "global");
        assert_eq!(cfg.vms[0].namespace, "filens");
        assert_eq!(cfg.vms[1].namespace, "own");

        let mut cfg: BatchConfig = serde_yml::from_str(&yaml).unwrap();
        cfg.resolve_namespaces(Some("forced"), "global");
        assert!(cfg.vms.iter().all(|v| v.namespace == "forced"));

        let mut cfg: BatchConfig = serde_yml::from_str(&yaml).unwrap();
        cfg.namespace = None;
        cfg.resolve_namespaces(None, "global");
        assert_eq!(cfg.vms[0].namespace, "global");
    }

    #[test]
    fn from_file_accepts_uppercase_extension_and_rejects_empty_or_duplicate() {
        let dir = std::env::temp_dir().join(format!("veyron-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("ok.YAML");
        std::fs::write(&ok, two_vm_yaml("")).unwrap();
        assert_eq!(
            BatchConfig::from_file(ok.to_str().unwrap())
                .unwrap()
                .vms
                .len(),
            2
        );

        let empty = dir.join("empty.yaml");
        std::fs::write(&empty, "vms: []\n").unwrap();
        let err = BatchConfig::from_file(empty.to_str().unwrap()).unwrap_err();
        assert!(err.to_string().contains("no VMs"), "{err}");

        let dup = dir.join("dup.yaml");
        let one = two_vm_yaml("").replace("name: b", "name: a");
        std::fs::write(&dup, one).unwrap();
        let err = BatchConfig::from_file(dup.to_str().unwrap()).unwrap_err();
        assert!(err.to_string().contains("twice"), "{err}");

        let txt = dir.join("x.txt");
        std::fs::write(&txt, "").unwrap();
        assert!(BatchConfig::from_file(txt.to_str().unwrap()).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
