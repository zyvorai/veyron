// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Built-in VM sizes ("instance types") and validation for custom ones.
//!
//! A `MachineInstanceType` is namespaced and kairon-controller resolves a Machine's
//! `spec.instanceTypeName` against the Machine's own namespace, so the built-in series is
//! materialised per namespace on first use instead of living in one global place.
//! Everything here is pure so it can be unit tested without a cluster.

use super::{
    LABEL_MANAGED_BY, MachineInstanceType, MachineInstanceTypeSpec, MachineResources,
    parse_quantity_bytes,
};

/// Label on instance types Veyron seeded from [`BUILTIN`], so they can be told apart
/// from ones an admin wrote by hand.
pub const LABEL_BUILTIN: &str = "veyron.io/instance-type-builtin";
/// Annotation Veyron stamps on a Machine created from an instance type: the resolved
/// `MachineResources` as JSON, so tenant quota admission can count a size the controller
/// has not resolved yet.
pub const ANN_RESOLVED_SIZE: &str = "veyron.io/instance-type-size";
/// Hot-plug ceiling the built-in sizes advertise, as a multiple of the base size
/// (OpenShift Virtualization allows memory up to 4x the initial size).
pub const HOTPLUG_HEADROOM: u32 = 4;
/// Same ceiling as VM create.
pub const MAX_VCPUS: u32 = 256;

pub struct Builtin {
    pub name: &'static str,
    pub series: &'static str,
    pub cpus: u32,
    pub memory: &'static str,
}

/// `u1` is general purpose (1 vCPU : 4 GiB from `medium` up); `m1` is memory optimised
/// (1 vCPU : 8 GiB). Names follow the common-instancetypes convention `<series>.<size>`.
pub const BUILTIN: &[Builtin] = &[
    Builtin {
        name: "u1.nano",
        series: "u1",
        cpus: 1,
        memory: "512Mi",
    },
    Builtin {
        name: "u1.micro",
        series: "u1",
        cpus: 1,
        memory: "1Gi",
    },
    Builtin {
        name: "u1.small",
        series: "u1",
        cpus: 1,
        memory: "2Gi",
    },
    Builtin {
        name: "u1.medium",
        series: "u1",
        cpus: 1,
        memory: "4Gi",
    },
    Builtin {
        name: "u1.large",
        series: "u1",
        cpus: 2,
        memory: "8Gi",
    },
    Builtin {
        name: "u1.xlarge",
        series: "u1",
        cpus: 4,
        memory: "16Gi",
    },
    Builtin {
        name: "u1.2xlarge",
        series: "u1",
        cpus: 8,
        memory: "32Gi",
    },
    Builtin {
        name: "u1.4xlarge",
        series: "u1",
        cpus: 16,
        memory: "64Gi",
    },
    Builtin {
        name: "u1.8xlarge",
        series: "u1",
        cpus: 32,
        memory: "128Gi",
    },
    Builtin {
        name: "m1.large",
        series: "m1",
        cpus: 2,
        memory: "16Gi",
    },
    Builtin {
        name: "m1.xlarge",
        series: "m1",
        cpus: 4,
        memory: "32Gi",
    },
    Builtin {
        name: "m1.2xlarge",
        series: "m1",
        cpus: 8,
        memory: "64Gi",
    },
    Builtin {
        name: "m1.4xlarge",
        series: "m1",
        cpus: 16,
        memory: "128Gi",
    },
];

pub fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTIN.iter().find(|b| b.name == name)
}

/// Multiply a memory quantity expressed in Mi/Gi by `factor`, keeping the unit readable.
fn scale_memory(mem: &str, factor: u32) -> String {
    let bytes = parse_quantity_bytes(mem).unwrap_or(0) * u64::from(factor);
    const GI: u64 = 1 << 30;
    const MI: u64 = 1 << 20;
    if bytes % GI == 0 {
        format!("{}Gi", bytes / GI)
    } else {
        format!("{}Mi", bytes / MI)
    }
}

pub fn builtin_resources(b: &Builtin) -> MachineResources {
    MachineResources {
        cpu: b.cpus.to_string(),
        memory: b.memory.to_string(),
        max_cpu: Some((b.cpus * HOTPLUG_HEADROOM).min(MAX_VCPUS).to_string()),
        max_memory: Some(scale_memory(b.memory, HOTPLUG_HEADROOM)),
        ..Default::default()
    }
}

/// The `MachineInstanceType` object for a built-in size in `namespace`.
pub fn builtin_object(b: &Builtin, namespace: &str) -> MachineInstanceType {
    let mut o = MachineInstanceType::new(
        b.name,
        MachineInstanceTypeSpec {
            resources: builtin_resources(b),
        },
    );
    o.metadata.namespace = Some(namespace.to_string());
    let labels = o.metadata.labels.get_or_insert_with(Default::default);
    labels.insert(LABEL_MANAGED_BY.into(), "veyron".into());
    labels.insert(LABEL_BUILTIN.into(), "true".into());
    labels.insert("veyron.io/instance-type-series".into(), b.series.into());
    o
}

/// A user-defined size. `cpu` is whole vCPUs; `memory` a Kubernetes quantity.
pub fn custom_resources(
    cpu: u32,
    memory: &str,
    max_cpu: Option<u32>,
    max_memory: Option<&str>,
) -> Result<MachineResources, String> {
    if !(1..=MAX_VCPUS).contains(&cpu) {
        return Err(format!("cpu must be between 1 and {MAX_VCPUS}"));
    }
    let mem = parse_quantity_bytes(memory).filter(|b| *b >= 128 << 20);
    let Some(mem) = mem else {
        return Err("memory must be a quantity of at least 128Mi, e.g. 4Gi".into());
    };
    if let Some(m) = max_cpu {
        if m < cpu || m > MAX_VCPUS {
            return Err(format!(
                "maxCpu must be between cpu ({cpu}) and {MAX_VCPUS}"
            ));
        }
    }
    if let Some(mm) = max_memory {
        match parse_quantity_bytes(mm) {
            Some(b) if b >= mem => {}
            _ => return Err("maxMemory must be a quantity at least as large as memory".into()),
        }
    }
    Ok(MachineResources {
        cpu: cpu.to_string(),
        memory: memory.trim().to_string(),
        max_cpu: max_cpu.map(|m| m.to_string()),
        max_memory: max_memory.map(|m| m.trim().to_string()),
        ..Default::default()
    })
}

/// Instance type names are Kubernetes object names; the dots of `u1.large` are legal.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.ends_with(|c: char| c.is_ascii_alphanumeric())
}

/// RFC 1123 label, for namespaces and Machine names in request paths.
pub fn valid_dns_label(s: &str) -> bool {
    valid_name(s) && !s.contains('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_names_are_unique_valid_and_sized() {
        let mut seen = std::collections::HashSet::new();
        for b in BUILTIN {
            assert!(seen.insert(b.name), "duplicate {}", b.name);
            assert!(valid_name(b.name), "{}", b.name);
            assert!(b.name.starts_with(b.series));
            let r = builtin_resources(b);
            assert!(parse_quantity_bytes(&r.memory).unwrap() >= 512 << 20);
            assert!(
                parse_quantity_bytes(r.max_memory.as_ref().unwrap()).unwrap()
                    >= parse_quantity_bytes(&r.memory).unwrap()
            );
        }
    }

    #[test]
    fn builtin_expands_to_resources_with_hotplug_ceiling() {
        let r = builtin_resources(builtin("u1.large").unwrap());
        assert_eq!((r.cpu.as_str(), r.memory.as_str()), ("2", "8Gi"));
        assert_eq!(r.max_cpu.as_deref(), Some("8"));
        assert_eq!(r.max_memory.as_deref(), Some("32Gi"));
        let nano = builtin_resources(builtin("u1.nano").unwrap());
        assert_eq!(nano.max_memory.as_deref(), Some("2Gi"));
        assert!(builtin("nope").is_none());
    }

    #[test]
    fn builtin_object_is_namespaced_and_labelled() {
        let o = builtin_object(builtin("m1.large").unwrap(), "lab");
        assert_eq!(o.metadata.namespace.as_deref(), Some("lab"));
        let l = o.metadata.labels.unwrap();
        assert_eq!(l.get(LABEL_BUILTIN).map(String::as_str), Some("true"));
        assert_eq!(
            l.get("veyron.io/instance-type-series").map(String::as_str),
            Some("m1")
        );
    }

    #[test]
    fn custom_validation() {
        assert!(custom_resources(2, "4Gi", Some(8), Some("16Gi")).is_ok());
        assert!(custom_resources(0, "4Gi", None, None).is_err());
        assert!(custom_resources(2, "garbage", None, None).is_err());
        assert!(custom_resources(2, "64Mi", None, None).is_err());
        assert!(custom_resources(4, "4Gi", Some(2), None).is_err());
        assert!(custom_resources(2, "4Gi", None, Some("1Gi")).is_err());
    }

    #[test]
    fn name_validation() {
        assert!(valid_name("u1.2xlarge"));
        assert!(!valid_name("U1"));
        assert!(!valid_name(".x"));
        assert!(!valid_name(""));
        assert!(!valid_name("a_b"));
    }
}
