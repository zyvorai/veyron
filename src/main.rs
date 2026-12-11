// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use clap::Parser;
use veyron::cli::Cli;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    veyron::install_crypto_provider();
    let cli = Cli::parse();
    veyron::run(cli).await
}
