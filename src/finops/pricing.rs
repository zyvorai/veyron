// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Unit prices, read from configuration.
//!
//! | variable | meaning | default |
//! |---|---|---|
//! | `VEYRON_PRICE_CPU_HOUR` | per vCPU-hour | `0.048` |
//! | `VEYRON_PRICE_MEMORY_GIB_HOUR` | per GiB-hour of memory | `0.006` |
//! | `VEYRON_PRICE_STORAGE_GIB_MONTH` | per GiB-month of provisioned volume | `0.073` |
//! | `VEYRON_PRICE_CURRENCY` | currency label (no conversion is done) | `USD` |
//!
//! The defaults are the reference rates the cost estimates have always used; `source` says
//! whether any variable overrode them. A value that is set but is not a non-negative number is an
//! error, never silently replaced by a default.

use super::round2;
use serde::Serialize;

pub const HOURS_PER_MONTH: f64 = 730.0;

const DEFAULT_CPU_HOUR: f64 = 0.048;
const DEFAULT_MEMORY_GIB_HOUR: f64 = 0.006;
const DEFAULT_STORAGE_GIB_MONTH: f64 = 0.073;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pricing {
    pub currency: String,
    pub cpu_hour: f64,
    pub memory_gib_hour: f64,
    pub storage_gib_month: f64,
    /// `configured` when any `VEYRON_PRICE_*` variable is set, else `reference_defaults`.
    pub source: String,
}

impl Default for Pricing {
    fn default() -> Self {
        Self {
            currency: "USD".into(),
            cpu_hour: DEFAULT_CPU_HOUR,
            memory_gib_hour: DEFAULT_MEMORY_GIB_HOUR,
            storage_gib_month: DEFAULT_STORAGE_GIB_MONTH,
            source: "reference_defaults".into(),
        }
    }
}

impl Pricing {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut p = Self::default();
        let mut any = false;
        let mut price = |key: &str, slot: &mut f64| -> Result<(), String> {
            if let Some(raw) = get(key).filter(|v| !v.trim().is_empty()) {
                let v: f64 = raw
                    .trim()
                    .parse()
                    .ok()
                    .filter(|v: &f64| v.is_finite() && *v >= 0.0)
                    .ok_or_else(|| format!("{key}={raw:?} is not a non-negative number"))?;
                *slot = v;
                any = true;
            }
            Ok(())
        };
        price("VEYRON_PRICE_CPU_HOUR", &mut p.cpu_hour)?;
        price("VEYRON_PRICE_MEMORY_GIB_HOUR", &mut p.memory_gib_hour)?;
        price("VEYRON_PRICE_STORAGE_GIB_MONTH", &mut p.storage_gib_month)?;
        if let Some(c) = get("VEYRON_PRICE_CURRENCY").filter(|v| !v.trim().is_empty()) {
            let c = c.trim().to_string();
            if c.len() > 8 || !c.chars().all(|ch| ch.is_ascii_alphanumeric()) {
                return Err(format!(
                    "VEYRON_PRICE_CURRENCY={c:?} must be a short alphanumeric label such as USD"
                ));
            }
            p.currency = c;
            any = true;
        }
        if any {
            p.source = "configured".into();
        }
        Ok(p)
    }

    pub fn cpu_month(&self, vcpus: f64) -> f64 {
        vcpus * self.cpu_hour * HOURS_PER_MONTH
    }

    pub fn memory_month(&self, gib: f64) -> f64 {
        gib * self.memory_gib_hour * HOURS_PER_MONTH
    }

    pub fn storage_month(&self, gib: f64) -> f64 {
        gib * self.storage_gib_month
    }

    pub fn money(&self, v: f64) -> f64 {
        round2(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn defaults_when_nothing_is_set() {
        let p = Pricing::from_lookup(lookup(&[])).unwrap();
        assert_eq!(p, Pricing::default());
        assert_eq!(p.source, "reference_defaults");
    }

    #[test]
    fn configured_values_win_and_are_labelled() {
        let p = Pricing::from_lookup(lookup(&[
            ("VEYRON_PRICE_CPU_HOUR", "0.1"),
            ("VEYRON_PRICE_CURRENCY", "EUR"),
        ]))
        .unwrap();
        assert_eq!(p.cpu_hour, 0.1);
        assert_eq!(p.currency, "EUR");
        assert_eq!(p.memory_gib_hour, DEFAULT_MEMORY_GIB_HOUR);
        assert_eq!(p.source, "configured");
        assert_eq!(p.cpu_month(2.0), 2.0 * 0.1 * 730.0);
    }

    #[test]
    fn bad_values_are_errors_not_defaults() {
        for bad in ["abc", "-1", "NaN", "inf"] {
            let e =
                Pricing::from_lookup(lookup(&[("VEYRON_PRICE_MEMORY_GIB_HOUR", bad)])).unwrap_err();
            assert!(e.contains("VEYRON_PRICE_MEMORY_GIB_HOUR"), "{e}");
        }
        assert!(Pricing::from_lookup(lookup(&[("VEYRON_PRICE_CURRENCY", "US D!")])).is_err());
    }
}
