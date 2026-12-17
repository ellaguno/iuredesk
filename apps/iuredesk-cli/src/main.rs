//! `iuredesk-cli`: IureDesk desde la terminal (ver `lib.rs`).

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = iuredesk_cli::run(&args, iuredesk_cli::Env::system());
    // Una tubería cerrada (`| head`) no es un fallo.
    let _ = std::io::stdout().write_all(out.out.as_bytes());
    let _ = std::io::stderr().write_all(out.err.as_bytes());
    ExitCode::from(out.code)
}
