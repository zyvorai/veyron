// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Which cloud, region, zone and instance type a cluster's nodes run on, read from what the
//! nodes already say about themselves: `spec.providerID`, the well-known topology and
//! instance-type labels, and the managed-Kubernetes labels of EKS, GKE and AKS. Nothing is
//! called out to a cloud API and nothing here needs credentials. A node that says nothing
//! useful (k3s on a lab VM, kind, bare metal) is `unknown`, never guessed.

use k8s_openapi::api::core::v1::Node;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const UNKNOWN: &str = "unknown";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cloud {
    Aws,
    Gcp,
    Azure,
    Unknown,
}

impl Cloud {
    pub fn as_str(self) -> &'static str {
        match self {
            Cloud::Aws => "aws",
            Cloud::Gcp => "gcp",
            Cloud::Azure => "azure",
            Cloud::Unknown => UNKNOWN,
        }
    }
}

/// What one node says about where it runs. Empty strings are `unknown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeCloud {
    pub cloud: Cloud,
    pub region: String,
    pub zone: String,
    pub instance_type: String,
}

fn label<'a>(n: &'a Node, keys: &[&str]) -> Option<&'a str> {
    let labels = n.metadata.labels.as_ref()?;
    keys.iter()
        .find_map(|k| labels.get(*k))
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
}

fn has_label_prefix(n: &Node, prefix: &str) -> bool {
    n.metadata
        .labels
        .as_ref()
        .is_some_and(|l| l.keys().any(|k| k.starts_with(prefix)))
}

fn cloud_of(n: &Node) -> Cloud {
    let pid = n
        .spec
        .as_ref()
        .and_then(|s| s.provider_id.as_deref())
        .unwrap_or("");
    if pid.starts_with("aws://") {
        return Cloud::Aws;
    }
    if pid.starts_with("gce://") {
        return Cloud::Gcp;
    }
    if pid.starts_with("azure://") {
        return Cloud::Azure;
    }
    // No provider ID (or a different one): the managed-Kubernetes labels still say which cloud.
    if has_label_prefix(n, "eks.amazonaws.com/") {
        Cloud::Aws
    } else if has_label_prefix(n, "cloud.google.com/gke-") {
        Cloud::Gcp
    } else if has_label_prefix(n, "kubernetes.azure.com/") {
        Cloud::Azure
    } else {
        Cloud::Unknown
    }
}

/// `us-east-1a` and `us-central1-a` end in a zone letter after a region; strip it.
fn region_from_zone(cloud: Cloud, zone: &str) -> Option<String> {
    let region = match cloud {
        Cloud::Aws => {
            let (head, last) = zone.split_at(zone.len().checked_sub(1)?);
            let parts: Vec<&str> = head.split('-').collect();
            let shape = (3..=4).contains(&parts.len())
                && parts
                    .last()
                    .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
                && parts[..parts.len() - 1]
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase()));
            (shape && last.chars().all(|c| c.is_ascii_lowercase())).then(|| head.to_string())?
        }
        Cloud::Gcp => {
            let (head, last) = zone.rsplit_once('-')?;
            (last.len() == 1 && last.chars().all(|c| c.is_ascii_lowercase()) && head.contains('-'))
                .then(|| head.to_string())?
        }
        _ => return None,
    };
    Some(region)
}

pub fn detect_node(n: &Node) -> NodeCloud {
    let cloud = cloud_of(n);
    let zone = label(
        n,
        &[
            "topology.kubernetes.io/zone",
            "failure-domain.beta.kubernetes.io/zone",
        ],
    )
    // Azure uses "0" for a region without zones.
    .filter(|z| *z != "0")
    .unwrap_or("")
    .to_string();
    let region = label(
        n,
        &[
            "topology.kubernetes.io/region",
            "failure-domain.beta.kubernetes.io/region",
        ],
    )
    .map(str::to_string)
    .or_else(|| region_from_zone(cloud, &zone))
    .unwrap_or_default();
    let instance_type = label(
        n,
        &[
            "node.kubernetes.io/instance-type",
            "beta.kubernetes.io/instance-type",
        ],
    )
    .unwrap_or("")
    .to_string();
    NodeCloud {
        cloud,
        region,
        zone,
        instance_type,
    }
}

/// One cluster's nodes rolled up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterCloud {
    /// `aws`, `gcp`, `azure`, `unknown`, or `mixed` when the nodes disagree.
    pub cloud: String,
    /// The one region, `multiple` when nodes span regions, `unknown` when none says.
    pub region: String,
    pub regions: Vec<String>,
    pub zones: Vec<String>,
    /// Instance type -> node count.
    pub instance_types: BTreeMap<String, u32>,
}

pub fn summarize(nodes: &[Node]) -> ClusterCloud {
    let detected: Vec<NodeCloud> = nodes.iter().map(detect_node).collect();
    let clouds: BTreeSet<&str> = detected
        .iter()
        .map(|d| d.cloud)
        .filter(|c| *c != Cloud::Unknown)
        .map(Cloud::as_str)
        .collect();
    let cloud = match clouds.len() {
        0 => UNKNOWN.to_string(),
        1 => clouds.iter().next().unwrap().to_string(),
        _ => "mixed".to_string(),
    };
    let regions: BTreeSet<String> = detected
        .iter()
        .filter(|d| !d.region.is_empty())
        .map(|d| d.region.clone())
        .collect();
    let zones: BTreeSet<String> = detected
        .iter()
        .filter(|d| !d.zone.is_empty())
        .map(|d| d.zone.clone())
        .collect();
    let mut instance_types = BTreeMap::new();
    for d in detected.iter().filter(|d| !d.instance_type.is_empty()) {
        *instance_types
            .entry(d.instance_type.clone())
            .or_insert(0u32) += 1;
    }
    let region = match regions.len() {
        0 => UNKNOWN.to_string(),
        1 => regions.iter().next().unwrap().clone(),
        _ => "multiple".to_string(),
    };
    ClusterCloud {
        cloud,
        region,
        regions: regions.into_iter().collect(),
        zones: zones.into_iter().collect(),
        instance_types,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(provider_id: Option<&str>, labels: &[(&str, &str)]) -> Node {
        Node {
            metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                labels: Some(
                    labels
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                ),
                ..Default::default()
            },
            spec: Some(k8s_openapi::api::core::v1::NodeSpec {
                provider_id: provider_id.map(str::to_string),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn eks_node() {
        let n = node(
            Some("aws:///us-east-1b/i-0123456789abcdef0"),
            &[
                ("eks.amazonaws.com/nodegroup", "ng1"),
                ("topology.kubernetes.io/region", "us-east-1"),
                ("topology.kubernetes.io/zone", "us-east-1b"),
                ("node.kubernetes.io/instance-type", "c8i.large"),
            ],
        );
        let d = detect_node(&n);
        assert_eq!(
            (
                d.cloud,
                d.region.as_str(),
                d.zone.as_str(),
                d.instance_type.as_str()
            ),
            (Cloud::Aws, "us-east-1", "us-east-1b", "c8i.large")
        );
    }

    #[test]
    fn gke_node_and_region_from_zone() {
        let n = node(
            Some("gce://my-project/us-central1-a/gke-node-1"),
            &[
                ("cloud.google.com/gke-nodepool", "default"),
                ("topology.kubernetes.io/zone", "us-central1-a"),
                ("beta.kubernetes.io/instance-type", "n2-standard-4"),
            ],
        );
        let d = detect_node(&n);
        assert_eq!(d.cloud, Cloud::Gcp);
        assert_eq!(d.region, "us-central1", "derived from the zone");
        assert_eq!(d.instance_type, "n2-standard-4");
    }

    #[test]
    fn aks_node_zone_zero_is_no_zone() {
        let n = node(
            Some(
                "azure:///subscriptions/s/resourceGroups/rg/providers/Microsoft.Compute/virtualMachineScaleSets/v/virtualMachines/0",
            ),
            &[
                ("kubernetes.azure.com/cluster", "rg"),
                ("topology.kubernetes.io/region", "eastus"),
                ("topology.kubernetes.io/zone", "0"),
                ("node.kubernetes.io/instance-type", "Standard_D4s_v5"),
            ],
        );
        let d = detect_node(&n);
        assert_eq!(d.cloud, Cloud::Azure);
        assert_eq!((d.region.as_str(), d.zone.as_str()), ("eastus", ""));
        // Azure zones are not parsed into regions.
        assert_eq!(region_from_zone(Cloud::Azure, "eastus-1"), None);
    }

    #[test]
    fn labels_alone_identify_the_cloud_without_a_provider_id() {
        assert_eq!(
            detect_node(&node(
                None,
                &[("eks.amazonaws.com/capacityType", "ON_DEMAND")]
            ))
            .cloud,
            Cloud::Aws
        );
        assert_eq!(
            detect_node(&node(Some(""), &[("cloud.google.com/gke-nodepool", "p")])).cloud,
            Cloud::Gcp
        );
    }

    #[test]
    fn unknown_when_the_node_says_nothing_useful() {
        for n in [
            node(Some("k3s://node1"), &[("kubernetes.io/os", "linux")]),
            node(Some("kind://docker/kind/kind-control-plane"), &[]),
            Node::default(),
        ] {
            let d = detect_node(&n);
            assert_eq!(d.cloud, Cloud::Unknown);
            assert!(d.region.is_empty() && d.zone.is_empty() && d.instance_type.is_empty());
        }
        // A zone that does not look like a cloud zone gives no invented region.
        assert_eq!(region_from_zone(Cloud::Aws, "zone-a"), None);
        assert_eq!(region_from_zone(Cloud::Gcp, "lab"), None);
        assert_eq!(region_from_zone(Cloud::Aws, ""), None);
    }

    #[test]
    fn legacy_labels_are_read() {
        let n = node(
            Some("aws:///eu-west-1a/i-1"),
            &[
                ("failure-domain.beta.kubernetes.io/region", "eu-west-1"),
                ("failure-domain.beta.kubernetes.io/zone", "eu-west-1a"),
                ("beta.kubernetes.io/instance-type", "m5.metal"),
            ],
        );
        let d = detect_node(&n);
        assert_eq!(
            (d.region.as_str(), d.zone.as_str(), d.instance_type.as_str()),
            ("eu-west-1", "eu-west-1a", "m5.metal")
        );
        // AWS zone without a region label.
        let n = node(
            Some("aws:///eu-west-1a/i-1"),
            &[("topology.kubernetes.io/zone", "eu-west-1a")],
        );
        assert_eq!(detect_node(&n).region, "eu-west-1");
    }

    #[test]
    fn summary_single_mixed_and_multiple() {
        let a = node(
            Some("aws:///us-east-1a/i-1"),
            &[
                ("topology.kubernetes.io/region", "us-east-1"),
                ("topology.kubernetes.io/zone", "us-east-1a"),
                ("node.kubernetes.io/instance-type", "c8i.large"),
            ],
        );
        let b = node(
            Some("aws:///us-east-1b/i-2"),
            &[
                ("topology.kubernetes.io/region", "us-east-1"),
                ("topology.kubernetes.io/zone", "us-east-1b"),
                ("node.kubernetes.io/instance-type", "c8i.large"),
            ],
        );
        let s = summarize(&[a.clone(), b.clone()]);
        assert_eq!((s.cloud.as_str(), s.region.as_str()), ("aws", "us-east-1"));
        assert_eq!(s.zones, vec!["us-east-1a", "us-east-1b"]);
        assert_eq!(s.instance_types.get("c8i.large"), Some(&2));

        let g = node(
            Some("gce://p/europe-west4-b/n"),
            &[("topology.kubernetes.io/zone", "europe-west4-b")],
        );
        let m = summarize(&[a.clone(), g]);
        assert_eq!((m.cloud.as_str(), m.region.as_str()), ("mixed", "multiple"));
        assert_eq!(m.regions, vec!["europe-west4", "us-east-1"]);

        let e = summarize(&[]);
        assert_eq!(
            (e.cloud.as_str(), e.region.as_str()),
            ("unknown", "unknown")
        );
        let k = summarize(&[node(Some("k3s://x"), &[])]);
        assert_eq!(k.cloud, "unknown");
        // One cloud node among nodes that say nothing is still that cloud.
        let some = summarize(&[a, node(None, &[])]);
        assert_eq!(some.cloud, "aws");
    }
}
