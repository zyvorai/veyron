// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use clap::Parser;
use veyron::cli::Cli;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    veyron::install_crypto_provider();
    let cli = Cli::parse();
    match veyron::run(cli).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            // Not `fn main() -> Result`: that prints the error's Debug form, struct dump and all.
            eprintln!("Error: {}", veyron::error_render::render(&e));
            std::process::ExitCode::FAILURE
        }
    }
}
