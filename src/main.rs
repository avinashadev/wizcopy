#[cfg(not(target_os = "macos"))]
compile_error!("wizcopy uses macOS-only file APIs");

mod app;
mod cli;
mod engine;
mod plan;
mod progress;
mod sys;

use clap::Parser;
use std::process::ExitCode;

fn main() -> ExitCode {
    app::run(&cli::Cli::parse())
}
