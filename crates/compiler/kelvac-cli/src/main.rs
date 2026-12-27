use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
#[cfg(feature = "dev-server")]
use kelvac_cli::dev::{DevArgs, run_dev};
#[cfg(feature = "inspect")]
use kelvac_cli::inspect::{InspectArgs, run_inspect};
use kelvac_cli::scaffold::{NewArgs, run_new};
use kelvac_cli::{RunOptions, run_build, run_check};

#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const DEFAULT_CONFIG_PATH: &str = "kelva.toml";

#[derive(Debug, Parser)]
#[command(
    name = "kelvac",
    version,
    about = "Kelva compiler, dev server, and project scaffolder"
)]
struct Cli {
    /// Path to kelva.toml
    #[arg(short, long, global = true, default_value = DEFAULT_CONFIG_PATH)]
    config: PathBuf,

    /// Emit machine-readable JSON output for build, check, and inspect
    #[arg(long, global = true)]
    json: bool,

    /// Suppress informational output
    #[arg(short, long, global = true)]
    quiet: bool,

    /// Print verbose timing and generated file details
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: SubCommand,
}

#[derive(Debug, Subcommand)]
enum SubCommand {
    /// Compile TSX/TS sources, write manifest, and run configured plugins
    Build,
    /// Verify TSX/TS sources without writing output files
    Check,
    /// Watch sources, run dev proxy/SSE, and hot-reload SSR-IR
    #[cfg(feature = "dev-server")]
    Dev(DevArgs),
    /// Inspect runtime network, streaming, vitals, Kelva attribution, and CI budgets
    #[cfg(feature = "inspect")]
    Inspect(Box<InspectArgs>),
    /// Scaffold a new Kelva project (Layer 0, Layer 1, or Layer 2)
    New(NewArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let opts = RunOptions {
        quiet: cli.quiet,
        verbose: cli.verbose,
        json: cli.json,
    };

    match cli.command {
        SubCommand::Check => run_check(&cli.config, opts),
        SubCommand::Build => run_build(&cli.config, opts),
        #[cfg(feature = "dev-server")]
        SubCommand::Dev(args) => run_dev(&cli.config, &args, opts),
        #[cfg(feature = "inspect")]
        SubCommand::Inspect(args) => run_inspect(&cli.config, &args, opts),
        SubCommand::New(args) => run_new(&args, opts),
    }
}

#[cfg(all(test, feature = "inspect"))]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_inspect_check_and_repeatable_budget_flags() {
        let cli = Cli::try_parse_from([
            "kelvac",
            "--json",
            "inspect",
            "http://127.0.0.1:4173/",
            "--check",
            "--budget",
            "lcp_ms=1500",
            "--budget",
            "cls=0.05",
            "--do",
            r#"type ".card input" "hello world""#,
        ])
        .expect("parse inspect flags");

        assert!(cli.json);
        let SubCommand::Inspect(args) = cli.command else {
            panic!("expected Inspect subcommand");
        };
        assert_eq!(args.url.as_deref(), Some("http://127.0.0.1:4173/"));
        assert!(args.check);
        assert_eq!(args.budgets, vec!["lcp_ms=1500", "cls=0.05"]);
        assert_eq!(args.steps, vec![r#"type ".card input" "hello world""#]);
    }
}
