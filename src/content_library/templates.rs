// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Custom templates: the cluster's own VM size presets, stored in the `veyron-templates` ConfigMap next to
//! the custom blueprints and profiles. The built-in templates stay in the binary and cannot be shadowed:
//! a custom template may not use a built-in name, and lookups try the built-ins first.
//!
//! A custom template has the same fields as a template file in a content bundle (the same validation, no
//! unknown fields): description, os_type, cpus, memory, disk_size, tags. It carries NO boot image. A VM made
//! from it gets the stated vCPUs and memory and one blank disk of `disk_size`, the same as a VM made from no
//! template, so installation media or an image must be attached afterwards.
//!
//! Tested with fakes, not verified on a live cluster.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::{Item, StoreError, list_custom, valid_name};
use super::{Kind, validate_content};
use crate::compliance_fw::store::Backend;
use crate::config::{VMConfig, VMConfigBuilder};

/// Label stamped on a VM made from a custom template (the value is the template's name).
pub const LABEL_CUSTOM_TEMPLATE: &str = "veyron.io/custom-template";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomTemplate {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_type: Option<String>,
    pub cpus: u32,
    pub memory: String,
    pub disk_size: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// A container disk to boot from (`quay.io/containerdisks/fedora:45`). Without one the VM gets a blank disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

impl CustomTemplate {
    /// The VM configuration a VM made from this template starts from: its boot image (or a blank root disk), a
    /// data disk of `disk_size` when there is an image, and the pod network.
    pub fn to_config(&self) -> VMConfig {
        let builder = VMConfigBuilder::new(&self.name);
        let builder = match self.image.as_deref() {
            Some(image) => builder
                .add_container_disk("rootdisk", image, 1)
                .add_blank_disk("datadisk", &self.disk_size, 2),
            None => builder.add_blank_disk("rootdisk", &self.disk_size, 1),
        };
        let mut builder = builder
            .add_pod_network("default")
            .cpu(self.cpus, 1, 1)
            .memory(&self.memory);
        if self.image.is_some() && self.os_type.as_deref() != Some("windows") {
            builder = builder.cloud_init(crate::templates::default_cloud_init());
        }
        let mut c = builder.build();
        c.labels
            .insert(LABEL_CUSTOM_TEMPLATE.to_string(), self.name.clone());
        if self.os_type.as_deref() == Some("windows") {
            c.labels.insert("os".to_string(), "windows".to_string());
        }
        c
    }
}

/// Parse and validate a template object with exactly the checks a bundle's `templates/<name>.json` gets.
pub fn parse_template(v: Value) -> Result<CustomTemplate, String> {
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .ok_or("the template needs a name")?
        .to_string();
    if !valid_name(&name) {
        return Err("template name must be 1-63 lowercase letters, digits and '-'".into());
    }
    let text = serde_json::to_string(&v).map_err(|e| e.to_string())?;
    let checked = validate_content(Kind::Template, &name, &text)?;
    serde_json::from_value(checked).map_err(|e| format!("not a template: {e}"))
}

impl Item for CustomTemplate {
    const CM: &'static str = "veyron-templates";
    const LABEL: &'static str = "templates";
    const NOUN: &'static str = "template";
    fn name(&self) -> &str {
        &self.name
    }
    fn builtin_names() -> Vec<String> {
        crate::templates::TEMPLATES.list()
    }
    fn check(&self) -> Result<(), String> {
        parse_template(serde_json::to_value(self).map_err(|e| e.to_string())?).map(|_| ())
    }
}

/// Resolve a template name: built-ins first (they cannot be shadowed), then the custom ones.
pub fn resolve(name: &str, custom: &[CustomTemplate]) -> Option<VMConfig> {
    crate::templates::TEMPLATES.get(name).or_else(|| {
        custom
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.to_config())
    })
}

/// The cluster's custom templates. A cluster that cannot be read is an error, never "no templates".
pub async fn list<B: Backend>(b: &B) -> Result<Vec<CustomTemplate>, StoreError> {
    list_custom::<_, CustomTemplate>(b).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_library::store;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Mem {
        pub cms: Mutex<HashMap<(String, String), String>>,
        pub events: Mutex<Vec<String>>,
    }
    impl Backend for Mem {
        async fn get(&self, name: &str, key: &str) -> Result<Option<String>, String> {
            Ok(self
                .cms
                .lock()
                .unwrap()
                .get(&(name.into(), key.into()))
                .cloned())
        }
        async fn put(&self, name: &str, _l: &str, key: &str, value: &str) -> Result<(), String> {
            self.cms
                .lock()
                .unwrap()
                .insert((name.into(), key.into()), value.into());
            Ok(())
        }
        async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{actor} {action} {outcome} {detail}"));
        }
    }

    fn tpl(name: &str) -> Value {
        json!({"name": name, "description": "small web", "os_type": "linux", "cpus": 2,
               "memory": "4Gi", "disk_size": "40Gi", "tags": ["web"]})
    }

    #[test]
    fn validation_is_as_strict_as_bundle_import() {
        assert!(parse_template(tpl("web-small")).is_ok());
        let mut extra = tpl("web-small");
        extra["flavor"] = json!("quay.io/x");
        assert!(parse_template(extra).unwrap_err().contains("unknown field"));
        let mut bad = tpl("web-small");
        bad["cpus"] = json!(0);
        assert!(parse_template(bad).is_err());
        let mut bad = tpl("web-small");
        bad["memory"] = json!("lots");
        assert!(parse_template(bad).is_err());
        assert!(parse_template(tpl("Web_Small")).is_err());
        assert!(parse_template(json!({"description": "x"})).is_err());
    }

    #[tokio::test]
    async fn create_list_delete_are_audited_and_built_ins_cannot_be_shadowed() {
        let b = Mem::default();
        let t = parse_template(tpl("web-small")).unwrap();
        store::create_item(&b, t.clone(), "admin").await.unwrap();
        assert_eq!(list(&b).await.unwrap(), vec![t.clone()]);
        assert!(matches!(
            store::create_item(&b, t, "admin").await,
            Err(StoreError::Conflict(_))
        ));
        let builtin = crate::templates::TEMPLATES.list()[0].clone();
        let shadow = parse_template(tpl(&builtin)).unwrap();
        let e = store::create_item(&b, shadow, "admin").await.unwrap_err();
        assert!(e.to_string().contains("built-in"), "{e}");
        store::delete_item::<_, CustomTemplate>(&b, "web-small", "admin")
            .await
            .unwrap();
        assert!(list(&b).await.unwrap().is_empty());
        assert!(
            store::delete_item::<_, CustomTemplate>(&b, &builtin, "admin")
                .await
                .is_err()
        );
        let ev = b.events.lock().unwrap().join("\n");
        assert!(ev.contains("template.create success"), "{ev}");
        assert!(ev.contains("template.delete success"), "{ev}");
    }

    #[test]
    fn a_template_can_name_a_boot_image_and_only_a_registry_reference() {
        let mut t = tpl("arch");
        t["image"] = json!("quay.io/containerdisks/fedora:45");
        let parsed = parse_template(t).unwrap();
        let c = resolve("arch", std::slice::from_ref(&parsed)).unwrap();
        assert_eq!(c.disks.len(), 2, "boot image + data disk");
        assert_eq!(c.disks[0].name, "rootdisk");
        assert!(c.cloud_init.is_some());
        // a digest-pinned reference and a registry with a port are fine
        for ok in [
            "registry.example.com:5000/os/arch:2026.12",
            "ghcr.io/acme/alpine@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            let mut t = tpl("x");
            t["image"] = json!(ok);
            assert!(parse_template(t).is_ok(), "{ok}");
        }
        // schemes, local paths, a missing tag, spaces and a short digest are refused
        for bad in [
            "https://example.com/arch.qcow2",
            "/var/lib/images/arch.img",
            "quay.io/containerdisks/fedora",
            "fedora:45",
            "quay.io/a b:1",
            "quay.io/a/b@sha256:abc",
            "",
        ] {
            let mut t = tpl("x");
            t["image"] = json!(bad);
            let e = parse_template(t).unwrap_err();
            assert!(e.contains("image must be"), "{bad}: {e}");
        }
        // without an image it is still the blank sized VM
        assert_eq!(
            resolve("web", &[parse_template(tpl("web")).unwrap()])
                .unwrap()
                .disks
                .len(),
            1
        );
    }

    #[test]
    fn a_custom_template_makes_a_sized_blank_vm_and_builtins_win_lookups() {
        let t = parse_template(tpl("web-small")).unwrap();
        let c = resolve("web-small", std::slice::from_ref(&t)).unwrap();
        assert_eq!(c.cpu.cores, 2);
        assert_eq!(c.memory.size, "4Gi");
        assert_eq!(c.default_disk_size_label(), "40Gi");
        assert_eq!(c.labels[LABEL_CUSTOM_TEMPLATE], "web-small");
        assert!(resolve("nope", std::slice::from_ref(&t)).is_none());
        // Even a stored record that carries a built-in name (written by hand) never wins.
        let builtin = crate::templates::TEMPLATES.list()[0].clone();
        let mut sneaky = t;
        sneaky.name = builtin.clone();
        sneaky.cpus = 99;
        let c = resolve(&builtin, &[sneaky]).unwrap();
        assert_ne!(c.cpu.cores, 99);
    }

    #[tokio::test]
    async fn promoting_a_template_draft_stores_a_custom_template() {
        use crate::content_library::Draft;
        let b = Mem::default();
        let d = Draft {
            id: "dft-1".into(),
            kind: Kind::Template,
            name: "web-small".into(),
            path: "templates/web-small.json".into(),
            sha256: "0".repeat(64),
            trust: "unsigned".into(),
            signed: false,
            source: "bundle:x@1".into(),
            publisher: None,
            imported_by: "a".into(),
            imported_at: "t".into(),
            content: tpl("web-small"),
        };
        b.put(
            "veyron-content-drafts",
            "x",
            "drafts.json",
            &serde_json::to_string(&vec![d]).unwrap(),
        )
        .await
        .unwrap();
        let (kind, name) = store::promote(&b, "dft-1", "admin").await.unwrap();
        assert_eq!((kind, name.as_str()), (Kind::Template, "web-small"));
        assert_eq!(list(&b).await.unwrap().len(), 1);
        assert!(store::list_drafts(&b).await.unwrap().is_empty());
    }
}
