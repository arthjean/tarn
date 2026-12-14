mod api;
mod cargo_config;
mod cli;
mod config;
mod doctor;
mod index;
mod init;
mod inventory;
mod managed;
mod output;
mod record;
mod schema;
mod size;
mod time;
mod toolchain;
mod toon;
mod volume;
mod wrapper;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(first) = args.get(1)
        && wrapper::is_wrapper_invocation(first)
    {
        return wrapper::run(first, &args[2..]);
    }
    cli::main(args)
}
