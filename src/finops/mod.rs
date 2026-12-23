// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Cost operations on real inputs: configured unit prices, a utilisation source, chargeback,
//! rightsizing and waste findings, and server-side budgets.
//!
//! Every figure here is an estimate: configured unit prices times what Machines are sized at
//! (and, for findings, what Prometheus measured). Nothing is billing data, and nothing is
//! invented when an input is missing: the caller gets an explicit error or an empty finding list
//! with the reason.

pub mod budgets;
pub mod chargeback;
pub mod price_table;
pub mod pricing;
pub mod rightsizing;
pub mod utilisation;

pub(crate) fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
