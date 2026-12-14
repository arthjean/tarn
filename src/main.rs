//! tarn: bounded, isolated Rust build artifacts for agent workloads.
//!
//! One binary, two faces: Cargo's `build.rustc-wrapper`, and a CLI.

mod cargo_config;
mod cli;
mod config;
mod doctor;
mod init;
mod output;
mod size;
mod toolchain;
mod toon;
mod volume;
mod wrapper;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // The wrapper path comes first and does no other work, to keep the
    // per-compilation overhead minimal.
    if let Some(first) = args.get(1)
        && wrapper::is_wrapper_invocation(first)
    {
        return wrapper::run(first, &args[2..]);
    }
    cli::main(args)
}
