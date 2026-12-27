// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use std::process::ExitCode;

/// Debug builds overflow the main thread's stack while building the command tree
/// (`completions`, `commands`).
const MAIN_STACK: usize = 32 * 1024 * 1024;

fn main() -> ExitCode {
    exit_quietly_on_a_closed_pipe();
    let thread = std::thread::Builder::new()
        .name("veyron".into())
        .stack_size(MAIN_STACK)
        .spawn(run);
    match thread.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // The panic was already printed by the hook.
        Ok(Err(_)) => ExitCode::from(101),
        Err(e) => {
            eprintln!("Error: could not start: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `veyron doctor | head` closes stdout early; `println!` panics on that.
fn exit_quietly_on_a_closed_pipe() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let closed = info
            .payload()
            .downcast_ref::<String>()
            .is_some_and(|m| m.starts_with("failed printing to") && m.contains("Broken pipe"));
        if closed {
            std::process::exit(0);
        }
        report(info);
    }));
}

fn run() -> ExitCode {
    veyron::install_crypto_provider();
    let cli = veyron::cli::parse_args(std::env::args_os()).unwrap_or_else(|e| e.exit());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    let result = match runtime {
        Ok(runtime) => runtime.block_on(veyron::run(cli)),
        Err(e) => Err(e.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Not `fn main() -> Result`: that prints the error's Debug form, struct dump and all.
            eprintln!("Error: {}", veyron::error_render::render(&e));
            ExitCode::FAILURE
        }
    }
}
