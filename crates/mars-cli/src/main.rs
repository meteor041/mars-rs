use std::env;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use mars_core::{DoctorReport, MarsApp};
use mars_protocol::{AssembleRequest, DebugStartRequest, RunRequest};
use miette::IntoDiagnostic;
use serde_json::json;

#[derive(Debug, Parser)]
#[command(
    name = "mars-cli",
    about = "Rust-native MARS compatibility CLI skeleton",
    version
)]
struct Cli {
    #[arg(long, global = true)]
    json: bool,

    #[arg(long, global = true)]
    workspace: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    Doctor,
    Assemble(FileCommand),
    Run(RunCommand),
    Debug(DebugCommand),
}

#[derive(Debug, Args)]
struct FileCommand {
    input: PathBuf,

    #[arg(long)]
    summary_only: bool,
}

#[derive(Debug, Args)]
struct RunCommand {
    input: PathBuf,

    #[arg(long)]
    max_steps: Option<u64>,
}

#[derive(Debug, Subcommand)]
enum DebugSubcommand {
    Start(FileCommand),
}

#[derive(Debug, Args)]
struct DebugCommand {
    #[command(subcommand)]
    command: DebugSubcommand,
}

fn main() -> miette::Result<()> {
    let cli = Cli::parse();
    let workspace = match cli.workspace {
        Some(path) => path,
        None => env::current_dir().into_diagnostic()?,
    };

    let app = MarsApp::discover_from(workspace)?;

    match cli.command {
        Commands::Doctor => {
            let report = app.doctor_report()?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report).into_diagnostic()?);
            } else {
                print_doctor_report(&report);
            }
        }
        Commands::Assemble(FileCommand {
            input,
            summary_only,
        }) => {
            let response = app.assemble(AssembleRequest { input })?;
            if cli.json {
                if summary_only {
                    let summary = json!({
                        "source_lines": response.source_lines,
                        "token_lines": response.token_lines,
                        "token_count": response.token_count,
                        "parsed_statements": response.parsed_statements,
                        "binary_statements": response.binary_statements,
                        "diagnostics": response.diagnostics,
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&summary).into_diagnostic()?
                    );
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&response).into_diagnostic()?
                    );
                }
            } else {
                println!("source lines: {}", response.source_lines);
                println!("token lines: {}", response.token_lines);
                println!("tokens: {}", response.token_count);
                println!("parsed statements: {}", response.parsed_statements);
                println!("binary statements: {}", response.binary_statements);
                println!("diagnostics: {}", response.diagnostics.len());
            }
        }
        Commands::Run(RunCommand { input, max_steps }) => {
            let response = app.run(RunRequest {
                input,
                max_steps,
                breakpoints: Vec::new(),
            })?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&response).into_diagnostic()?
                );
            } else {
                println!("run finished with {:?}", response.stop_reason);
            }
        }
        Commands::Debug(DebugCommand {
            command: DebugSubcommand::Start(FileCommand { input, .. }),
        }) => {
            let response = app.debug_start(DebugStartRequest {
                input,
                breakpoints: Vec::new(),
            })?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&response).into_diagnostic()?
                );
            } else {
                println!("debug session started: {}", response.session_id);
            }
        }
    }

    Ok(())
}

fn print_doctor_report(report: &DoctorReport) {
    println!("workspace: {}", report.workspace_root.display());
    println!("mars root: {}", report.mars_root.display());
    println!();
    println!("resources:");
    for resource in &report.resources {
        let status = if resource.exists { "ok" } else { "missing" };
        println!("  - {:<18} {} ({})", resource.name, status, resource.path.display());
    }
    println!();
    println!("parsed data:");
    println!("  - pseudo ops: {}", report.pseudo_op_entries);
    println!("  - syscall properties: {}", report.syscall_entries);
    println!("  - settings properties: {}", report.settings_entries);
    println!("  - config properties: {}", report.config_entries);
}
