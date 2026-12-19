// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Shipped cloud list prices: `src/finops/prices/{aws,gcp,azure}.json`, embedded in the binary.
//!
//! Each file is `list-price, on-demand, Linux, not live, may be stale` for the entries it lists,
//! with the vendor URL and retrieval date. A file may be empty (no region groups) when nothing
//! could be verified; an instance type or region that is not listed has **no** list price and the
//! caller falls back to the `VEYRON_PRICE_*` placeholders. Nothing here is estimated.

use crate::cloud_detect::Cloud;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const AWS: &str = include_str!("prices/aws.json");
const GCP: &str = include_str!("prices/gcp.json");
const AZURE: &str = include_str!("prices/azure.json");

#[derive(Debug, Clone, Deserialize)]
pub struct RegionGroup {
    pub regions: Vec<String>,
    pub hourly_usd: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PriceFile {
    pub schema: u32,
    pub cloud: String,
    pub currency: String,
    pub kind: String,
    pub source: String,
    pub source_url: String,
    pub retrieved: String,
    #[serde(default)]
    pub note: String,
    pub region_groups: BTreeMap<String, RegionGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListPrice {
    pub hourly_usd: f64,
    pub currency: String,
    pub kind: String,
    pub source_url: String,
    pub retrieved: String,
}

impl PriceFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        let f: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if f.schema != 1 {
            return Err(format!("unsupported price schema {}", f.schema));
        }
        for (g, rg) in &f.region_groups {
            if rg.hourly_usd.values().any(|v| !v.is_finite() || *v <= 0.0) {
                return Err(format!("region group {g}: prices must be positive numbers"));
            }
        }
        Ok(f)
    }

    pub fn lookup(&self, region: &str, instance_type: &str) -> Option<ListPrice> {
        let rg = self
            .region_groups
            .values()
            .find(|g| g.regions.iter().any(|r| r == region))?;
        let hourly = *rg.hourly_usd.get(instance_type)?;
        Some(ListPrice {
            hourly_usd: hourly,
            currency: self.currency.clone(),
            kind: self.kind.clone(),
            source_url: self.source_url.clone(),
            retrieved: self.retrieved.clone(),
        })
    }
}

/// The shipped file for a cloud, if it has one.
pub fn shipped(cloud: Cloud) -> Option<PriceFile> {
    let text = match cloud {
        Cloud::Aws => AWS,
        Cloud::Gcp => GCP,
        Cloud::Azure => AZURE,
        Cloud::Unknown => return None,
    };
    PriceFile::parse(text).ok()
}

pub fn lookup(cloud: Cloud, region: &str, instance_type: &str) -> Option<ListPrice> {
    shipped(cloud)?.lookup(region, instance_type)
}

/// Where a node's price comes from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodePrice {
    pub cloud: String,
    pub region: String,
    pub instance_type: String,
    pub nodes: u32,
    /// `list price` (from a shipped table) or `placeholder` (the `VEYRON_PRICE_*` unit rates apply).
    pub price_source: &'static str,
    pub hourly_usd: Option<f64>,
    pub monthly_usd: Option<f64>,
    pub source_url: Option<String>,
    pub retrieved: Option<String>,
    pub kind: Option<String>,
}

/// One row per (cloud, region, instance type) among `nodes`.
pub fn price_nodes(nodes: &[k8s_openapi::api::core::v1::Node]) -> Vec<NodePrice> {
    let mut groups: BTreeMap<(String, String, String), (Cloud, u32)> = BTreeMap::new();
    for n in nodes {
        let d = crate::cloud_detect::detect_node(n);
        let key = (
            d.cloud.as_str().to_string(),
            if d.region.is_empty() {
                "unknown".into()
            } else {
                d.region
            },
            if d.instance_type.is_empty() {
                "unknown".into()
            } else {
                d.instance_type
            },
        );
        groups.entry(key).or_insert((d.cloud, 0)).1 += 1;
    }
    groups
        .into_iter()
        .map(|((cloud_s, region, it), (cloud, count))| {
            let hit = lookup(cloud, &region, &it);
            NodePrice {
                cloud: cloud_s,
                region,
                instance_type: it,
                nodes: count,
                price_source: if hit.is_some() {
                    "list price"
                } else {
                    "placeholder"
                },
                hourly_usd: hit.as_ref().map(|h| h.hourly_usd),
                monthly_usd: hit.as_ref().map(|h| {
                    (h.hourly_usd * super::pricing::HOURS_PER_MONTH * 100.0).round() / 100.0
                }),
                source_url: hit.as_ref().map(|h| h.source_url.clone()),
                retrieved: hit.as_ref().map(|h| h.retrieved.clone()),
                kind: hit.map(|h| h.kind),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use k8s_openapi::api::core::v1::{Node, NodeSpec};
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

    fn node(pid: &str, region: &str, it: &str) -> Node {
        Node {
            metadata: ObjectMeta {
                labels: Some(
                    [
                        ("topology.kubernetes.io/region", region),
                        ("node.kubernetes.io/instance-type", it),
                    ]
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                ),
                ..Default::default()
            },
            spec: Some(NodeSpec {
                provider_id: Some(pid.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn every_shipped_file_parses_and_says_what_it_is() {
        for c in [Cloud::Aws, Cloud::Gcp, Cloud::Azure] {
            let f = shipped(c).unwrap_or_else(|| panic!("{c:?} file does not parse"));
            assert_eq!(f.cloud, c.as_str());
            assert_eq!(
                f.kind,
                "list-price, on-demand, Linux, not live, may be stale"
            );
            assert_eq!(f.retrieved, "2026-12-20");
            assert_eq!(f.currency, "USD");
            if !f.region_groups.is_empty() {
                assert!(
                    f.source_url.starts_with("https://"),
                    "{c:?} needs its vendor URL"
                );
            }
        }
        // No invented numbers: AWS and GCP ship no entries.
        assert!(shipped(Cloud::Aws).unwrap().region_groups.is_empty());
        assert!(shipped(Cloud::Gcp).unwrap().region_groups.is_empty());
    }

    #[test]
    fn lookup_hits_only_listed_region_and_type() {
        let p = lookup(Cloud::Azure, "eastus", "Standard_D4s_v5").unwrap();
        assert_eq!(p.hourly_usd, 0.192);
        assert!(p.source_url.contains("prices.azure.com"));
        assert!(lookup(Cloud::Azure, "westeurope", "Standard_D4s_v5").is_none());
        assert!(lookup(Cloud::Azure, "eastus", "Standard_D64s_v5").is_none());
        assert!(lookup(Cloud::Aws, "us-east-1", "c8i.large").is_none());
        assert!(lookup(Cloud::Unknown, "x", "y").is_none());
    }

    #[test]
    fn bad_files_are_rejected() {
        assert!(PriceFile::parse("{}").is_err());
        let bad = r#"{"schema":1,"cloud":"azure","currency":"USD","kind":"k","source":"s","source_url":"u","retrieved":"d",
          "region_groups":{"g":{"regions":["r"],"hourly_usd":{"t":-1}}}}"#;
        assert!(PriceFile::parse(bad).unwrap_err().contains("positive"));
    }

    #[test]
    fn nodes_get_list_price_or_placeholder() {
        let nodes = vec![
            node("azure:///x", "eastus", "Standard_D4s_v5"),
            node("azure:///y", "eastus", "Standard_D4s_v5"),
            node("aws:///us-east-1a/i-1", "us-east-1", "c8i.large"),
            node("k3s://a", "", ""),
        ];
        let rows = price_nodes(&nodes);
        let az = rows.iter().find(|r| r.cloud == "azure").unwrap();
        assert_eq!(
            (az.price_source, az.nodes, az.hourly_usd),
            ("list price", 2, Some(0.192))
        );
        assert_eq!(az.monthly_usd, Some(140.16));
        for r in rows.iter().filter(|r| r.cloud != "azure") {
            assert_eq!(r.price_source, "placeholder", "{r:?}");
            assert!(r.hourly_usd.is_none() && r.source_url.is_none());
        }
        assert_eq!(rows.len(), 3);
    }
}
