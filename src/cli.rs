use std::path::PathBuf;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use serde_json::{Map, Value, json};

use crate::output::{self, Ctx, Exit, TarnError};
use crate::{api, init};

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
    #[command(
        about = "Show the budget, accounted bytes and every worktree build-dir with its state"
    )]
    Status,
    #[command(about = "Explain why tarn keeps a path or would delete it")]
    Explain {
        #[arg(help = "A file or directory, usually inside a managed build-dir")]
        path: PathBuf,
    },
    #[command(
        subcommand,
        about = "Self-describing API: list methods, describe one, call one"
    )]
    Api(ApiCmd),
}

#[derive(Debug, Subcommand)]
enum ApiCmd {
    #[command(about = "List every method with a one-line description")]
    List,
    #[command(about = "Print a method's input and output schemas, examples and error codes")]
    Describe {
        #[arg(help = "Method name, such as units.list")]
        method: String,
    },
    #[command(
        about = "Call a method with a JSON object, name=value pairs, or - to read JSON from stdin"
    )]
    Call {
        #[arg(help = "Method name, such as units.list")]
        method: String,
        #[arg(help = "Input: one JSON object, name=value pairs, or -")]
        input: Vec<String>,
    },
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
        Command::Status => "status",
        Command::Explain { .. } => "explain",
        Command::Api(ApiCmd::List) => "api.list",
        Command::Api(ApiCmd::Describe { .. }) => "api.describe",
        Command::Api(ApiCmd::Call { method, .. }) => method.as_str(),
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
        Command::Doctor => api::invoke("doctor.run", Map::new()),
        Command::Config(ConfigCmd::Get { key }) => {
            api::invoke("config.get", object(json!({ "key": key })))
        }
        Command::Config(ConfigCmd::Set { key, value }) => {
            api::invoke("config.set", object(json!({ "key": key, "value": value })))
        }
        Command::Status => api::invoke("status", Map::new()),
        Command::Explain { path } => api::invoke(
            "explain.path",
            object(json!({ "path": path.display().to_string() })),
        ),
        Command::Api(ApiCmd::List) => api::list(),
        Command::Api(ApiCmd::Describe { method }) => api::describe(&method),
        Command::Api(ApiCmd::Call { method, input }) => api::call(&method, &input),
    };
    ExitCode::from(output::emit(&ctx, result) as u8)
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}
