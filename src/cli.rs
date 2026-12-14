use std::path::PathBuf;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};

use crate::output::{self, Ctx, Exit, TarnError};
use crate::{config, doctor, init};

#[derive(Debug, Parser)]
#[command(
    name = "tarn",
    version,
    about = "Keep Rust build artifacts correct and bounded across many worktrees",
    long_about = "Keep Rust build artifacts correct and bounded across many worktrees.\n\n\
        tarn is also Cargo's build.rustc-wrapper: `tarn <rustc> <args>` runs rustc unchanged.\n\n\
        Exit codes: 0 success, 1 failure, 2 usage error.",
    after_help = "Start with `tarn doctor`, then `tarn init --check`."
)]
struct Cli {
    #[arg(
        long,
        global = true,
        help = "Print one JSON object on stdout, for programs"
    )]
    json: bool,

    #[arg(
        long,
        global = true,
        help = "Print every line of text output (default cap: 200 lines)"
    )]
    all: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(about = "Configure Cargo to build each worktree in its own build-dir through tarn")]
    Init(InitCmd),
    #[command(about = "Report every configuration problem with a severity")]
    Doctor,
    #[command(
        subcommand,
        about = "Read or change tarn settings (keys: root, budget)"
    )]
    Config(ConfigCmd),
}

#[derive(Debug, Args)]
struct InitCmd {
    #[arg(
        long,
        conflicts_with = "yes",
        help = "Print the Cargo config that would be written, and change nothing"
    )]
    check: bool,
    #[arg(long, help = "Apply without asking (required without a terminal)")]
    yes: bool,
    #[arg(
        long,
        value_name = "PATH",
        help = "Use PATH as the tarn root instead of the platform default"
    )]
    root: Option<PathBuf>,
    #[arg(long, help = "Do not write `trim-paths` into [profile.dev]")]
    no_trim_paths: bool,
    #[arg(long, help = "Do not write the debuginfo reduction settings")]
    keep_debuginfo: bool,
}

#[derive(Debug, Subcommand)]
enum ConfigCmd {
    #[command(about = "Print a setting's value")]
    Get {
        #[arg(help = "Setting name: root or budget")]
        key: String,
    },
    #[command(about = "Change a setting")]
    Set {
        #[arg(help = "Setting name: budget")]
        key: String,
        #[arg(help = "New value, such as 80GiB")]
        value: String,
    },
}

pub fn main(args: Vec<std::ffi::OsString>) -> ExitCode {
    let invocation: Vec<String> = args
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let wants_json = invocation.iter().any(|a| a == "--json");
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                let _ = err.print();
                return ExitCode::SUCCESS;
            }
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) && invocation.is_empty()
            {
                let _ = err.print();
                return ExitCode::from(Exit::Usage as u8);
            }
            if wants_json {
                let e = TarnError::new("usage", err.kind().to_string()).next("tarn --help");
                print!("{}", output::render_error_json("usage", &e));
            } else {
                let _ = err.print();
            }
            return ExitCode::from(Exit::Usage as u8);
        }
    };

    let command = match &cli.command {
        Command::Init(_) => "init",
        Command::Doctor => "doctor",
        Command::Config(ConfigCmd::Get { .. }) => "config.get",
        Command::Config(ConfigCmd::Set { .. }) => "config.set",
    };
    let ctx = Ctx {
        json: cli.json,
        all: cli.all,
        command: command.to_owned(),
        invocation,
    };
    let result = match cli.command {
        Command::Init(a) => init::run(&init::InitArgs {
            check: a.check,
            yes: a.yes,
            root: a.root,
            no_trim_paths: a.no_trim_paths,
            keep_debuginfo: a.keep_debuginfo,
        }),
        Command::Doctor => doctor::run(),
        Command::Config(ConfigCmd::Get { key }) => config::get(&key),
        Command::Config(ConfigCmd::Set { key, value }) => config::set(&key, &value),
    };
    ExitCode::from(output::emit(&ctx, result) as u8)
}
