use std::env;
use std::fs;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use mars_core::{DoctorReport, MarsApp};
use mars_protocol::{
    AssembleRequest, BreakpointTarget, DebugContinueRequest, DebugPauseRequest,
    DebugReadMemoryRequest, DebugReadOutputRequest, DebugReadRegistersRequest,
    DebugSetBreakpointsRequest, DebugStartRequest, DebugStepRequest, DebugStopRequest,
    DebugWriteStdinRequest, RunRequest, RunResponse, StopReason,
};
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
    json_output: Option<PathBuf>,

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
    DumpRegs(DumpRegsCommand),
    DumpMem(DumpMemCommand),
    Test(TestCommand),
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

    #[arg(long = "breakpoint-address", value_parser = parse_breakpoint_address)]
    breakpoint_addresses: Vec<u32>,

    #[arg(long = "breakpoint-source", value_parser = parse_breakpoint_source)]
    breakpoint_sources: Vec<SourceBreakpointInput>,

    #[arg(long)]
    stdin_text: Option<String>,

    #[arg(long)]
    delayed_branching: bool,

    #[arg(long)]
    no_delayed_branching: bool,
}

#[derive(Debug, Subcommand)]
enum DebugSubcommand {
    Start(DebugStartCommand),
    Continue(DebugContinueCommand),
    Step(DebugSessionCommand),
    Pause(DebugSessionCommand),
    SetBreakpoints(DebugSetBreakpointsCommand),
    Stdin(DebugStdinCommand),
    ReadRegisters(DebugSessionCommand),
    ReadMemory(DebugReadMemoryCommand),
    ReadOutput(DebugSessionCommand),
    Stop(DebugSessionCommand),
}

#[derive(Debug, Args)]
struct DebugCommand {
    #[command(subcommand)]
    command: DebugSubcommand,
}

#[derive(Debug, Args)]
struct DebugStartCommand {
    input: PathBuf,

    #[arg(long = "breakpoint-address", value_parser = parse_breakpoint_address)]
    breakpoint_addresses: Vec<u32>,

    #[arg(long = "breakpoint-source", value_parser = parse_breakpoint_source)]
    breakpoint_sources: Vec<SourceBreakpointInput>,

    #[arg(long)]
    stdin_text: Option<String>,

    #[arg(long)]
    delayed_branching: bool,

    #[arg(long)]
    no_delayed_branching: bool,
}

#[derive(Debug, Args)]
struct DebugContinueCommand {
    session_id: String,

    #[arg(long)]
    max_steps: Option<u64>,
}

#[derive(Debug, Args)]
struct DebugSessionCommand {
    session_id: String,
}

#[derive(Debug, Args)]
struct DebugSetBreakpointsCommand {
    session_id: String,

    #[arg(long = "breakpoint-address", value_parser = parse_breakpoint_address)]
    breakpoint_addresses: Vec<u32>,

    #[arg(long = "breakpoint-source", value_parser = parse_breakpoint_source)]
    breakpoint_sources: Vec<SourceBreakpointInput>,
}

#[derive(Debug, Args)]
struct DebugStdinCommand {
    session_id: String,
    data: String,
}

#[derive(Debug, Args)]
struct DebugReadMemoryCommand {
    session_id: String,

    #[arg(long, value_parser = parse_breakpoint_address)]
    start: u32,

    #[arg(long)]
    length: u32,
}

#[derive(Debug, Args)]
struct DumpRegsCommand {
    input: PathBuf,

    #[arg(long)]
    stdin_text: Option<String>,
}

#[derive(Debug, Args)]
struct DumpMemCommand {
    input: PathBuf,

    #[arg(long, value_parser = parse_breakpoint_address)]
    start: u32,

    #[arg(long)]
    length: u32,

    #[arg(long)]
    stdin_text: Option<String>,
}

#[derive(Debug, Args)]
struct TestCommand {
    input: PathBuf,

    #[arg(long)]
    max_steps: Option<u64>,

    #[arg(long)]
    stdin_text: Option<String>,
}

#[derive(Debug, Clone)]
struct SourceBreakpointInput {
    file: PathBuf,
    line: u32,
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
                emit_json(&report, cli.json_output.as_deref())?;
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
                    emit_json(&summary, cli.json_output.as_deref())?;
                } else {
                    emit_json(&response, cli.json_output.as_deref())?;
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
        Commands::Run(RunCommand {
            input,
            max_steps,
            breakpoint_addresses,
            breakpoint_sources,
            stdin_text,
            delayed_branching,
            no_delayed_branching,
        }) => {
            let response = app.run(RunRequest {
                input,
                max_steps,
                breakpoints: collect_breakpoints(breakpoint_addresses, breakpoint_sources),
                stdin: stdin_text,
                delayed_branching: delayed_branching_override(
                    delayed_branching,
                    no_delayed_branching,
                )?,
            })?;
            emit_run_response(&response, cli.json, cli.json_output.as_deref())?;
        }
        Commands::DumpRegs(DumpRegsCommand { input, stdin_text }) => {
            let response = app.run(RunRequest {
                input,
                max_steps: None,
                breakpoints: Vec::new(),
                stdin: stdin_text,
                delayed_branching: None,
            })?;
            let registers = response
                .snapshot
                .map(|snapshot| snapshot.registers)
                .unwrap_or_default();
            if cli.json {
                emit_json(&registers, cli.json_output.as_deref())?;
            } else {
                for (name, value) in registers {
                    println!("{name:>4}: {value}");
                }
            }
        }
        Commands::DumpMem(DumpMemCommand {
            input,
            start,
            length,
            stdin_text,
        }) => {
            let started = app.debug_start(DebugStartRequest {
                input,
                breakpoints: Vec::new(),
                stdin: stdin_text,
                delayed_branching: None,
            })?;
            let session_id = started.session_id.clone();
            let _ = app.debug_continue(DebugContinueRequest {
                session_id: session_id.clone(),
                max_steps: None,
            })?;
            let memory = app.debug_read_memory(DebugReadMemoryRequest {
                session_id: session_id.clone(),
                start,
                length,
            });
            let _ = app.debug_stop(DebugStopRequest { session_id });
            let memory = memory?;

            if cli.json {
                emit_json(&memory, cli.json_output.as_deref())?;
            } else {
                print_memory_window(&memory.window);
            }
        }
        Commands::Test(TestCommand {
            input,
            max_steps,
            stdin_text,
        }) => {
            let response = app.run(RunRequest {
                input,
                max_steps,
                breakpoints: Vec::new(),
                stdin: stdin_text,
                delayed_branching: None,
            })?;
            let passed = matches!(response.stop_reason, StopReason::Finished)
                && response.exit_code.unwrap_or(0) == 0
                && response.stderr.is_empty();
            let result = json!({
                "passed": passed,
                "stop_reason": response.stop_reason,
                "exit_code": response.exit_code,
                "stdout": response.stdout,
                "stderr": response.stderr,
                "snapshot": response.snapshot,
            });
            if cli.json {
                emit_json(&result, cli.json_output.as_deref())?;
            } else {
                println!("{}", if passed { "PASS" } else { "FAIL" });
                if let Some(exit_code) = response.exit_code {
                    println!("exit code: {exit_code}");
                }
                if !response.stdout.is_empty() {
                    print!("{}", response.stdout);
                }
                if !response.stderr.is_empty() {
                    eprintln!("{}", response.stderr);
                }
            }
        }
        Commands::Debug(DebugCommand { command }) => match command {
            DebugSubcommand::Start(DebugStartCommand {
                input,
                breakpoint_addresses,
                breakpoint_sources,
                stdin_text,
                delayed_branching,
                no_delayed_branching,
            }) => {
                let response = app.debug_start(DebugStartRequest {
                    input,
                    breakpoints: collect_breakpoints(breakpoint_addresses, breakpoint_sources),
                    stdin: stdin_text,
                    delayed_branching: delayed_branching_override(
                        delayed_branching,
                        no_delayed_branching,
                    )?,
                })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    println!("debug session started: {}", response.session_id);
                    if let Some(snapshot) = response.snapshot {
                        if let Some(pc) = snapshot.pc {
                            println!("initial pc: 0x{pc:08x}");
                        }
                        if let Some(location) = snapshot.current_location {
                            println!(
                                "initial source: {}:{}",
                                location.file.display(),
                                location.line
                            );
                        }
                    }
                }
            }
            DebugSubcommand::Continue(DebugContinueCommand {
                session_id,
                max_steps,
            }) => {
                let response = app.debug_continue(DebugContinueRequest {
                    session_id,
                    max_steps,
                })?;
                emit_run_response(&response, cli.json, cli.json_output.as_deref())?;
            }
            DebugSubcommand::Step(DebugSessionCommand { session_id }) => {
                let response = app.debug_step(DebugStepRequest { session_id })?;
                emit_run_response(&response, cli.json, cli.json_output.as_deref())?;
            }
            DebugSubcommand::Pause(DebugSessionCommand { session_id }) => {
                let response = app.debug_pause(DebugPauseRequest { session_id })?;
                emit_run_response(&response, cli.json, cli.json_output.as_deref())?;
            }
            DebugSubcommand::SetBreakpoints(DebugSetBreakpointsCommand {
                session_id,
                breakpoint_addresses,
                breakpoint_sources,
            }) => {
                let response = app.debug_set_breakpoints(DebugSetBreakpointsRequest {
                    session_id,
                    breakpoints: collect_breakpoints(breakpoint_addresses, breakpoint_sources),
                })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    println!("updated breakpoints: {}", response.resolved_addresses.len());
                    for address in response.resolved_addresses {
                        println!("0x{address:08x}");
                    }
                }
            }
            DebugSubcommand::Stdin(DebugStdinCommand { session_id, data }) => {
                let response = app.debug_write_stdin(DebugWriteStdinRequest { session_id, data })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    println!("buffered stdin bytes: {}", response.buffered_bytes);
                }
            }
            DebugSubcommand::ReadRegisters(DebugSessionCommand { session_id }) => {
                let response = app.debug_read_registers(DebugReadRegistersRequest { session_id })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    if let Some(pc) = response.pc {
                        println!("pc: 0x{pc:08x}");
                    }
                    if let Some(location) = response.current_location {
                        println!("source: {}:{}", location.file.display(), location.line);
                    }
                    for (name, value) in response.registers {
                        println!("{name:>4}: {value}");
                    }
                }
            }
            DebugSubcommand::ReadMemory(DebugReadMemoryCommand {
                session_id,
                start,
                length,
            }) => {
                let response = app.debug_read_memory(DebugReadMemoryRequest {
                    session_id,
                    start,
                    length,
                })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    print_memory_window(&response.window);
                }
            }
            DebugSubcommand::ReadOutput(DebugSessionCommand { session_id }) => {
                let response = app.debug_read_output(DebugReadOutputRequest { session_id })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    if !response.stdout.is_empty() {
                        print!("{}", response.stdout);
                    }
                    if !response.stderr.is_empty() {
                        eprintln!("{}", response.stderr);
                    }
                }
            }
            DebugSubcommand::Stop(DebugSessionCommand { session_id }) => {
                let response = app.debug_stop(DebugStopRequest { session_id })?;
                if cli.json {
                    emit_json(&response, cli.json_output.as_deref())?;
                } else {
                    println!("debug session stopped: {}", response.session_id);
                    println!("stop reason: {:?}", response.stop.reason);
                    println!("steps executed: {}", response.stop.steps_executed);
                    if let Some(message) = response.stop.message {
                        println!("message: {message}");
                    }
                    if let Some(snapshot) = response.snapshot {
                        if let Some(pc) = snapshot.pc {
                            println!("pc: 0x{pc:08x}");
                        }
                        if let Some(location) = snapshot.current_location {
                            println!("source: {}:{}", location.file.display(), location.line);
                        }
                    }
                }
            }
        },
    }

    Ok(())
}

fn emit_json(value: &impl serde::Serialize, output_path: Option<&std::path::Path>) -> miette::Result<()> {
    let json = serde_json::to_string_pretty(value).into_diagnostic()?;
    if let Some(path) = output_path {
        fs::write(path, json).into_diagnostic()?;
    } else {
        println!("{json}");
    }
    Ok(())
}

fn emit_run_response(
    response: &RunResponse,
    json: bool,
    output_path: Option<&std::path::Path>,
) -> miette::Result<()> {
    if json {
        emit_json(response, output_path)?;
    } else {
        println!("run finished with {:?}", response.stop_reason);
        println!("steps executed: {}", response.stop.steps_executed);
        if let Some(message) = &response.stop.message {
            println!("message: {message}");
        }
        if let Some(exit_code) = response.exit_code {
            println!("exit code: {exit_code}");
        }
        if let Some(snapshot) = &response.snapshot {
            if let Some(pc) = snapshot.pc {
                println!("pc: 0x{pc:08x}");
            }
            if let Some(location) = &snapshot.current_location {
                println!("source: {}:{}", location.file.display(), location.line);
            }
            println!("delayed branching: {}", snapshot.delayed_branching);
            if let Some(delay_slot) = &snapshot.delay_slot {
                println!("delay slot target: 0x{:08x}", delay_slot.target_address);
                if let Some(source) = &delay_slot.source {
                    println!(
                        "delay slot source: {}:{}",
                        source.file.display(),
                        source.line
                    );
                }
            }
        }
        if let Some(breakpoint) = &response.stop.breakpoint {
            println!("breakpoint address: 0x{:08x}", breakpoint.address);
            if let Some(location) = &breakpoint.location {
                println!(
                    "breakpoint source: {}:{}",
                    location.file.display(),
                    location.line
                );
            }
        }
        if let Some(exception) = &response.stop.exception {
            println!("exception: {}", exception.message);
        }
        if let Some(delay_slot) = &response.stop.delay_slot {
            println!("delay slot pending target: 0x{:08x}", delay_slot.target_address);
        }
        if !response.stdout.is_empty() {
            print!("{}", response.stdout);
        }
        if !response.stderr.is_empty() {
            eprintln!("{}", response.stderr);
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

fn collect_breakpoints(
    addresses: Vec<u32>,
    sources: Vec<SourceBreakpointInput>,
) -> Vec<BreakpointTarget> {
    let mut breakpoints = addresses
        .into_iter()
        .map(BreakpointTarget::Address)
        .collect::<Vec<_>>();
    breakpoints.extend(sources.into_iter().map(|source| BreakpointTarget::Source {
        file: source.file,
        line: source.line,
    }));
    breakpoints
}

fn print_memory_window(window: &mars_protocol::MemoryWindow) {
    println!(
        "memory @ 0x{:08x} ({} bytes):",
        window.start,
        window.bytes.len()
    );
    for (index, byte) in window.bytes.iter().enumerate() {
        println!("0x{:08x}: {}", window.start + index as u32, byte);
    }
}

fn parse_breakpoint_address(value: &str) -> Result<u32, String> {
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid hex breakpoint address: {value}"))
    } else {
        value
            .parse::<u32>()
            .map_err(|_| format!("invalid breakpoint address: {value}"))
    }
}

fn parse_breakpoint_source(value: &str) -> Result<SourceBreakpointInput, String> {
    let Some(split) = value.rfind(':') else {
        return Err(format!("invalid source breakpoint, expected <file>:<line>: {value}"));
    };

    let file = &value[..split];
    let line = &value[split + 1..];
    if file.is_empty() {
        return Err(format!("source breakpoint file is empty: {value}"));
    }

    let line = line
        .parse::<u32>()
        .map_err(|_| format!("invalid source breakpoint line: {value}"))?;

    Ok(SourceBreakpointInput {
        file: PathBuf::from(file),
        line,
    })
}

fn delayed_branching_override(
    enabled: bool,
    disabled: bool,
) -> Result<Option<bool>, miette::Report> {
    match (enabled, disabled) {
        (true, true) => Err(miette::miette!(
            "cannot pass both --delayed-branching and --no-delayed-branching"
        )),
        (true, false) => Ok(Some(true)),
        (false, true) => Ok(Some(false)),
        (false, false) => Ok(None),
    }
}
