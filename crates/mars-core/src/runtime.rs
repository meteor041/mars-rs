use std::collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mars_protocol::{
    BreakpointHit, BreakpointTarget, DebugContinueRequest, DebugPauseRequest,
    DebugReadMemoryRequest, DebugReadMemoryResponse, DebugReadOutputRequest,
    DebugReadOutputResponse, DebugReadRegistersRequest, DebugReadRegistersResponse,
    DebugSetBreakpointsRequest, DebugSetBreakpointsResponse, DebugStartRequest,
    DebugStartResponse, DebugStepRequest, DebugStopRequest, DebugStopResponse,
    DebugWriteStdinRequest, DebugWriteStdinResponse, DelaySlotMetadata, DiagnosticSummary,
    ExceptionMetadata, ExecutionSnapshot, MemoryWindow, RunRequest, RunResponse, SourceLocation,
    StopMetadata, StopReason,
};
use serde::{Deserialize, Serialize};

use crate::assembler::{
    Assembler, LoadableProgram, ProgramImage, DEFAULT_KERNEL_DATA_BASE, DEFAULT_KERNEL_TEXT_BASE,
    DEFAULT_TEXT_BASE,
};
use crate::error::{MarsError, MarsResult};
use crate::properties::PropertyFile;
use crate::pseudo_ops::PseudoOpTable;
use crate::resources::MarsResourceManifest;

const DEFAULT_DATA_SEGMENT_BASE: u32 = 0x1000_0000;
const DEFAULT_DATA_SEGMENT_LIMIT: u32 = DEFAULT_DATA_SEGMENT_BASE + 0x0040_0000;
const DEFAULT_TEXT_LIMIT: u32 = DEFAULT_TEXT_BASE + 0x0040_0000;
const DEFAULT_KERNEL_TEXT_LIMIT: u32 = DEFAULT_KERNEL_TEXT_BASE + 0x0040_0000;
const DEFAULT_KERNEL_DATA_LIMIT: u32 = DEFAULT_KERNEL_DATA_BASE + 0x0040_0000;
const DEFAULT_EXCEPTION_HANDLER_ADDRESS: u32 = 0x8000_0180;
const DEFAULT_HEAP_BASE: u32 = 0x1004_0000;
const DEFAULT_GLOBAL_POINTER: u32 = 0x1000_8000;
const DEFAULT_STACK_POINTER: u32 = 0x7fff_effc;
const DEFAULT_STACK_BASE: u32 = 0x7fff_fffc;
const DEFAULT_STACK_LIMIT: u32 = DEFAULT_STACK_BASE - 0x0040_0000;
const DEFAULT_MMIO_BASE: u32 = 0xffff_0000;
const DEFAULT_MMIO_LIMIT: u32 = DEFAULT_MMIO_BASE + 0x10;

const COP0_VADDR: usize = 8;
const COP0_STATUS: usize = 12;
const COP0_CAUSE: usize = 13;
const COP0_EPC: usize = 14;
const COP0_EXL_BIT: u32 = 1;
const COP0_DEFAULT_STATUS: u32 = 0x0000_ff11;

const EXC_ADDR_LOAD: u32 = 4;
const EXC_ADDR_STORE: u32 = 5;
const EXC_SYSCALL: u32 = 8;
const EXC_BREAKPOINT: u32 = 9;
const EXC_RESERVED_INSTRUCTION: u32 = 10;
const EXC_OVERFLOW: u32 = 12;

const MMIO_RECEIVER_CONTROL: u32 = DEFAULT_MMIO_BASE;
const MMIO_RECEIVER_DATA: u32 = DEFAULT_MMIO_BASE + 4;
const MMIO_TRANSMITTER_CONTROL: u32 = DEFAULT_MMIO_BASE + 8;
const MMIO_TRANSMITTER_DATA: u32 = DEFAULT_MMIO_BASE + 12;
const MMIO_READY_BIT: u32 = 0x1;
const MMIO_INTERRUPT_ENABLE_BIT: u32 = 0x2;

const REG_V0: usize = 2;
const REG_A0: usize = 4;
const REG_A1: usize = 5;
const REG_GP: usize = 28;
const REG_SP: usize = 29;
const REG_RA: usize = 31;

const REGISTER_NAMES: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5",
    "t6", "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp",
    "sp", "fp", "ra",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeConfig {
    delayed_branching: bool,
    start_at_main: bool,
    syscalls: SyscallNumbers,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            delayed_branching: false,
            start_at_main: false,
            syscalls: SyscallNumbers::default(),
        }
    }
}

impl RuntimeConfig {
    fn from_resources(resources: &MarsResourceManifest) -> MarsResult<Self> {
        let syscall_properties = PropertyFile::load(&resources.syscall_properties)?;
        let settings_properties = PropertyFile::load(&resources.settings_properties)?;

        Ok(Self {
            delayed_branching: settings_properties
                .entries
                .get("DelayedBranching")
                .and_then(|value| parse_bool_property(value))
                .unwrap_or(false),
            start_at_main: settings_properties
                .entries
                .get("StartAtMain")
                .and_then(|value| parse_bool_property(value))
                .unwrap_or(false),
            syscalls: SyscallNumbers::from_properties(&syscall_properties),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyscallNumbers {
    print_int: u32,
    print_string: u32,
    sbrk: u32,
    exit: u32,
    print_char: u32,
    read_int: u32,
    read_string: u32,
    read_char: u32,
    exit2: u32,
}

impl Default for SyscallNumbers {
    fn default() -> Self {
        Self {
            print_int: 1,
            print_string: 4,
            sbrk: 9,
            exit: 10,
            print_char: 11,
            read_int: 5,
            read_string: 8,
            read_char: 12,
            exit2: 17,
        }
    }
}

impl SyscallNumbers {
    fn from_properties(properties: &PropertyFile) -> Self {
        let mut defaults = Self::default();
        defaults.print_int = property_u32(properties, "PrintInt", defaults.print_int);
        defaults.print_string = property_u32(properties, "PrintString", defaults.print_string);
        defaults.sbrk = property_u32(properties, "Sbrk", defaults.sbrk);
        defaults.exit = property_u32(properties, "Exit", defaults.exit);
        defaults.print_char = property_u32(properties, "PrintChar", defaults.print_char);
        defaults.read_int = property_u32(properties, "ReadInt", defaults.read_int);
        defaults.read_string = property_u32(properties, "ReadString", defaults.read_string);
        defaults.read_char = property_u32(properties, "ReadChar", defaults.read_char);
        defaults.exit2 = property_u32(properties, "Exit2", defaults.exit2);
        defaults
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeState {
    registers: [u32; 32],
    cp0: [u32; 32],
    pc: Option<u32>,
    hi: u32,
    lo: u32,
    memory: BTreeMap<u32, u8>,
    mmio: MmioState,
    heap_top: u32,
    stdout: String,
    stderr: String,
    stdin: Vec<u8>,
    stdin_cursor: usize,
    exit_code: Option<i32>,
    pending_branch: Option<u32>,
    delay_slot_of: Option<u32>,
    dirty_windows: BTreeSet<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MmioState {
    receiver_control: u32,
    receiver_data: u32,
    transmitter_control: u32,
    transmitter_data: u32,
}

#[derive(Debug, Clone)]
struct RuntimeFault {
    message: String,
    cause: u32,
    bad_vaddr: Option<u32>,
}

impl RuntimeFault {
    fn new(message: String, cause: u32, bad_vaddr: Option<u32>) -> Self {
        Self {
            message,
            cause,
            bad_vaddr,
        }
    }

    fn with_context(mut self, pc: u32) -> Self {
        if !self.message.starts_with("runtime exception") {
            self.message = format!("runtime exception at 0x{pc:08x}: {}", self.message);
        }
        self
    }

    fn reserved(message: String) -> Self {
        Self::new(message, EXC_RESERVED_INSTRUCTION, None)
    }

    fn breakpoint(pc: u32) -> Self {
        Self::new(
            format!("runtime exception at 0x{pc:08x}: break instruction executed"),
            EXC_BREAKPOINT,
            None,
        )
    }

    fn arithmetic(pc: u32, message: &'static str) -> Self {
        Self::new(
            format!("runtime exception at 0x{pc:08x}: {message}"),
            EXC_OVERFLOW,
            None,
        )
    }

    fn address_load(address: u32, message: String) -> Self {
        Self::new(message, EXC_ADDR_LOAD, Some(address))
    }

    fn address_store(address: u32, message: String) -> Self {
        Self::new(message, EXC_ADDR_STORE, Some(address))
    }

    fn syscall(pc: u32, message: String) -> Self {
        Self::new(
            format!("runtime exception at 0x{pc:08x}: {message}"),
            EXC_SYSCALL,
            None,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DebugSession {
    session_id: String,
    input: PathBuf,
    state: RuntimeState,
    breakpoints: BTreeSet<u32>,
    config: RuntimeConfig,
    source_line_addresses: Vec<SourceLocation>,
    default_data_window_start: Option<u32>,
    last_stop_reason: StopReason,
}

#[derive(Debug, Clone)]
struct Executor {
    state: RuntimeState,
    breakpoints: BTreeSet<u32>,
    config: RuntimeConfig,
    address_locations: BTreeMap<u32, SourceLocation>,
    default_data_window_start: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepControl {
    Continue,
    Finished,
}

pub(crate) fn run(resources: &MarsResourceManifest, request: RunRequest) -> MarsResult<RunResponse> {
    let input = request.input.clone();
    let (config, loadable) =
        load_runnable_program(resources, &input, request.delayed_branching)?;
    let breakpoints = resolve_breakpoints(&request.breakpoints, &input, &loadable.image)?;
    let mut executor = Executor::new(loadable.image, breakpoints, config);
    if let Some(stdin) = request.stdin {
        executor.write_stdin(&stdin);
    }
    Ok(executor.run(request.max_steps, false))
}

pub(crate) fn debug_start(
    resources: &MarsResourceManifest,
    request: DebugStartRequest,
) -> MarsResult<DebugStartResponse> {
    let input = request.input.clone();
    let (config, loadable) =
        load_runnable_program(resources, &input, request.delayed_branching)?;
    let breakpoints = resolve_breakpoints(&request.breakpoints, &input, &loadable.image)?;
    let mut executor = Executor::new(loadable.image.clone(), breakpoints.clone(), config);
    if let Some(stdin) = request.stdin {
        executor.write_stdin(&stdin);
    }
    let session_id = build_session_id(&input, &breakpoints, executor.state.pc);
    let session = DebugSession::from_executor(
        &session_id,
        &input,
        &loadable.image,
        &executor,
        StopReason::Paused,
    );
    save_session(&session)?;

    Ok(DebugStartResponse {
        session_id,
        snapshot: Some(executor.snapshot()),
    })
}

pub(crate) fn debug_continue(request: DebugContinueRequest) -> MarsResult<RunResponse> {
    let mut session = load_session(&request.session_id)?;
    let mut executor = session.to_executor();

    let response = if matches!(
        session.last_stop_reason,
        StopReason::Finished | StopReason::Exception | StopReason::Stopped
    ) {
        executor.response(session.last_stop_reason, 0, None, None, None)
    } else {
        let skip_initial_breakpoint = matches!(session.last_stop_reason, StopReason::Breakpoint);
        executor.run(request.max_steps, skip_initial_breakpoint)
    };

    session.refresh_from_executor(&executor, response.stop_reason);
    save_session(&session)?;
    Ok(response)
}

pub(crate) fn debug_step(request: DebugStepRequest) -> MarsResult<RunResponse> {
    let mut session = load_session(&request.session_id)?;
    let mut executor = session.to_executor();

    let response = if matches!(
        session.last_stop_reason,
        StopReason::Finished | StopReason::Exception | StopReason::Stopped
    ) {
        executor.response(session.last_stop_reason, 0, None, None, None)
    } else {
        executor.step()
    };

    session.refresh_from_executor(&executor, response.stop_reason);
    save_session(&session)?;
    Ok(response)
}

pub(crate) fn debug_pause(request: DebugPauseRequest) -> MarsResult<RunResponse> {
    let mut session = load_session(&request.session_id)?;
    let executor = session.to_executor();

    let response = if matches!(
        session.last_stop_reason,
        StopReason::Finished | StopReason::Exception | StopReason::Stopped
    ) {
        executor.response(session.last_stop_reason, 0, None, None, None)
    } else {
        executor.response(
            StopReason::Paused,
            0,
            Some("debug session paused".to_string()),
            None,
            None,
        )
    };

    session.last_stop_reason = response.stop.reason;
    save_session(&session)?;
    Ok(response)
}

pub(crate) fn debug_read_registers(
    request: DebugReadRegistersRequest,
) -> MarsResult<DebugReadRegistersResponse> {
    let session = load_session(&request.session_id)?;
    let executor = session.to_executor();
    Ok(executor.read_registers())
}

pub(crate) fn debug_read_memory(
    request: DebugReadMemoryRequest,
) -> MarsResult<DebugReadMemoryResponse> {
    let session = load_session(&request.session_id)?;
    let executor = session.to_executor();
    let window = executor.read_memory(request.start, request.length)?;
    Ok(DebugReadMemoryResponse { window })
}

pub(crate) fn debug_set_breakpoints(
    request: DebugSetBreakpointsRequest,
) -> MarsResult<DebugSetBreakpointsResponse> {
    let mut session = load_session(&request.session_id)?;
    let resolved = resolve_breakpoints_from_entries(
        &request.breakpoints,
        &session.input,
        &session.source_line_addresses,
    )?;
    session.breakpoints = resolved.clone();
    save_session(&session)?;
    let executor = session.to_executor();

    Ok(DebugSetBreakpointsResponse {
        session_id: request.session_id,
        resolved_addresses: resolved.into_iter().collect(),
        snapshot: Some(executor.snapshot()),
    })
}

pub(crate) fn debug_write_stdin(
    request: DebugWriteStdinRequest,
) -> MarsResult<DebugWriteStdinResponse> {
    let mut session = load_session(&request.session_id)?;
    session.state.stdin.extend(request.data.into_bytes());
    let buffered_bytes = session
        .state
        .stdin
        .len()
        .saturating_sub(session.state.stdin_cursor);
    save_session(&session)?;

    Ok(DebugWriteStdinResponse {
        session_id: request.session_id,
        buffered_bytes,
    })
}

pub(crate) fn debug_read_output(
    request: DebugReadOutputRequest,
) -> MarsResult<DebugReadOutputResponse> {
    let session = load_session(&request.session_id)?;
    Ok(DebugReadOutputResponse {
        session_id: request.session_id,
        stdout: session.state.stdout,
        stderr: session.state.stderr,
    })
}

pub(crate) fn debug_stop(request: DebugStopRequest) -> MarsResult<DebugStopResponse> {
    let session = load_session(&request.session_id)?;
    let executor = session.to_executor();
    let stop = executor.stop_metadata(
        StopReason::Stopped,
        0,
        Some("debug session stopped".to_string()),
        None,
        None,
    );
    delete_session(&request.session_id)?;
    Ok(DebugStopResponse {
        session_id: request.session_id,
        stopped: true,
        stop,
        snapshot: Some(executor.snapshot()),
    })
}

fn load_runnable_program(
    resources: &MarsResourceManifest,
    input: &Path,
    delayed_branching_override: Option<bool>,
) -> MarsResult<(RuntimeConfig, LoadableProgram)> {
    let pseudo_ops = PseudoOpTable::load(&resources.pseudo_ops)?;
    let assembler = Assembler::with_pseudo_ops(pseudo_ops);
    let loadable = assembler.assemble_loadable_path(input)?;

    ensure_program_is_runnable(&loadable.report.diagnostics)?;

    let mut config = RuntimeConfig::from_resources(resources)?;
    if let Some(override_value) = delayed_branching_override {
        config.delayed_branching = override_value;
    }
    if config.start_at_main && loadable.image.symbols.contains_key("main") {
        let mut image = loadable.image.clone();
        image.entry_pc = image.symbols.get("main").copied();
        return Ok((
            config,
            LoadableProgram {
                report: loadable.report,
                image,
            },
        ));
    }

    Ok((config, loadable))
}

fn ensure_program_is_runnable(diagnostics: &[DiagnosticSummary]) -> MarsResult<()> {
    if diagnostics.is_empty() {
        return Ok(());
    }

    let message = diagnostics
        .iter()
        .take(5)
        .map(format_diagnostic)
        .collect::<Vec<_>>()
        .join("; ");

    Err(MarsError::InvalidProgram {
        message: if diagnostics.len() > 5 {
            format!("{message}; and {} more diagnostics", diagnostics.len() - 5)
        } else {
            message
        },
    })
}

impl DebugSession {
    fn from_executor(
        session_id: &str,
        input: &Path,
        image: &ProgramImage,
        executor: &Executor,
        last_stop_reason: StopReason,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            input: input.to_path_buf(),
            state: executor.state.clone(),
            breakpoints: executor.breakpoints.clone(),
            config: executor.config.clone(),
            source_line_addresses: image
                .address_locations
                .iter()
                .map(|(_, location)| location.clone())
                .collect(),
            default_data_window_start: executor.default_data_window_start,
            last_stop_reason,
        }
    }

    fn to_executor(&self) -> Executor {
        Executor {
            state: self.state.clone(),
            breakpoints: self.breakpoints.clone(),
            config: self.config.clone(),
            address_locations: self
                .source_line_addresses
                .iter()
                .cloned()
                .map(|location| (location.address, location))
                .collect(),
            default_data_window_start: self.default_data_window_start,
        }
    }

    fn refresh_from_executor(&mut self, executor: &Executor, last_stop_reason: StopReason) {
        self.state = executor.state.clone();
        self.breakpoints = executor.breakpoints.clone();
        self.config = executor.config.clone();
        self.default_data_window_start = executor.default_data_window_start;
        self.last_stop_reason = last_stop_reason;
    }
}

impl Executor {
    fn new(image: ProgramImage, breakpoints: BTreeSet<u32>, config: RuntimeConfig) -> Self {
        let mut registers = [0_u32; 32];
        let mut cp0 = [0_u32; 32];
        registers[REG_GP] = DEFAULT_GLOBAL_POINTER;
        registers[REG_SP] = DEFAULT_STACK_POINTER;
        cp0[COP0_STATUS] = COP0_DEFAULT_STATUS;
        let default_data_window_start = image
            .bytes
            .keys()
            .copied()
            .find(|address| in_range(*address, DEFAULT_DATA_SEGMENT_BASE, DEFAULT_DATA_SEGMENT_LIMIT))
            .map(|address| address & !0xF);

        let heap_top = image
            .bytes
            .keys()
            .copied()
            .filter(|address| *address >= DEFAULT_HEAP_BASE && *address < DEFAULT_DATA_SEGMENT_LIMIT)
            .max()
            .map(|address| align_up(address.wrapping_add(1), 4))
            .unwrap_or(DEFAULT_HEAP_BASE);

        let state = RuntimeState {
            registers,
            cp0,
            pc: image.entry_pc,
            hi: 0,
            lo: 0,
            memory: image.bytes.clone(),
            mmio: MmioState {
                receiver_control: 0,
                receiver_data: 0,
                transmitter_control: MMIO_READY_BIT,
                transmitter_data: 0,
            },
            heap_top,
            stdout: String::new(),
            stderr: String::new(),
            stdin: Vec::new(),
            stdin_cursor: 0,
            exit_code: None,
            pending_branch: None,
            delay_slot_of: None,
            dirty_windows: BTreeSet::new(),
        };

        Self {
            state,
            breakpoints,
            config,
            address_locations: image.address_locations.clone(),
            default_data_window_start,
        }
    }

    fn write_stdin(&mut self, data: &str) {
        self.state.stdin.extend(data.as_bytes());
    }

    fn run(&mut self, max_steps: Option<u64>, skip_initial_breakpoint: bool) -> RunResponse {
        let mut steps = 0_u64;
        let mut ignore_breakpoint_at = if skip_initial_breakpoint {
            self.state.pc.filter(|pc| self.breakpoints.contains(pc))
        } else {
            None
        };

        loop {
            let Some(pc) = self.state.pc else {
                return self.response(StopReason::Finished, steps, None, None, None);
            };

            if self.breakpoints.contains(&pc) && ignore_breakpoint_at != Some(pc) {
                return self.response(
                    StopReason::Breakpoint,
                    steps,
                    Some("execution paused at a breakpoint".to_string()),
                    Some(pc),
                    None,
                );
            }
            ignore_breakpoint_at = None;

            if max_steps.is_some_and(|limit| steps >= limit) {
                return self.response(
                    StopReason::MaxSteps,
                    steps,
                    Some("execution stopped after reaching the configured max step count".to_string()),
                    None,
                    None,
                );
            }

            match self.step_once() {
                Ok(StepControl::Continue) => {
                    steps = steps.saturating_add(1);
                }
                Ok(StepControl::Finished) => {
                    steps = steps.saturating_add(1);
                    return self.response(StopReason::Finished, steps, None, None, None);
                }
                Err(fault) => {
                    steps = steps.saturating_add(1);
                    let message = fault.message.clone();
                    self.install_exception(&fault);
                    if self.has_exception_handler() {
                        continue;
                    }
                    self.record_stderr(&message);
                    return self.response(
                        StopReason::Exception,
                        steps,
                        Some(message.clone()),
                        None,
                        Some(message),
                    );
                }
            }
        }
    }

    fn step(&mut self) -> RunResponse {
        match self.step_once() {
            Ok(StepControl::Continue) => self.response(
                StopReason::Paused,
                1,
                Some("single-step completed; execution is paused".to_string()),
                None,
                None,
            ),
            Ok(StepControl::Finished) => self.response(StopReason::Finished, 1, None, None, None),
            Err(fault) => {
                let message = fault.message.clone();
                self.install_exception(&fault);
                if self.has_exception_handler() {
                    return self.response(
                        StopReason::Paused,
                        1,
                        Some("exception handled; execution is paused at the handler entry".to_string()),
                        None,
                        Some(message),
                    );
                }
                self.record_stderr(&message);
                self.response(
                    StopReason::Exception,
                    1,
                    Some(message.clone()),
                    None,
                    Some(message),
                )
            }
        }
    }

    fn response(
        &self,
        stop_reason: StopReason,
        steps_executed: u64,
        message: Option<String>,
        breakpoint_address: Option<u32>,
        exception_message: Option<String>,
    ) -> RunResponse {
        let stop = self.stop_metadata(
            stop_reason,
            steps_executed,
            message,
            breakpoint_address,
            exception_message,
        );
        RunResponse {
            stop_reason,
            stop,
            exit_code: self.state.exit_code,
            stdout: self.state.stdout.clone(),
            stderr: self.state.stderr.clone(),
            snapshot: Some(self.snapshot()),
        }
    }

    fn snapshot(&self) -> ExecutionSnapshot {
        ExecutionSnapshot {
            pc: self.state.pc,
            current_location: self.current_location(),
            delayed_branching: self.config.delayed_branching,
            delay_slot: self.current_delay_slot(),
            registers: self.register_snapshot(),
            memory_windows: self.memory_windows(),
        }
    }

    fn register_snapshot(&self) -> BTreeMap<String, i64> {
        let mut registers = BTreeMap::new();
        for (index, name) in REGISTER_NAMES.iter().enumerate() {
            registers.insert((*name).to_string(), self.state.registers[index] as i64);
        }
        registers.insert("hi".to_string(), self.state.hi as i64);
        registers.insert("lo".to_string(), self.state.lo as i64);
        registers.insert("c0_vaddr".to_string(), self.state.cp0[COP0_VADDR] as i64);
        registers.insert("c0_status".to_string(), self.state.cp0[COP0_STATUS] as i64);
        registers.insert("c0_cause".to_string(), self.state.cp0[COP0_CAUSE] as i64);
        registers.insert("c0_epc".to_string(), self.state.cp0[COP0_EPC] as i64);
        registers.insert("mmio_rc".to_string(), self.mmio_control_value(true) as i64);
        registers.insert("mmio_rd".to_string(), self.state.mmio.receiver_data as i64);
        registers.insert(
            "mmio_tc".to_string(),
            self.mmio_control_value(false) as i64,
        );
        registers.insert("mmio_td".to_string(), self.state.mmio.transmitter_data as i64);
        registers
    }

    fn memory_windows(&self) -> Vec<MemoryWindow> {
        let mut starts = BTreeSet::new();

        if let Some(pc) = self.state.pc {
            starts.insert(pc & !0xF);
        }

        if let Some(first_data) = self.default_data_window_start {
            starts.insert(first_data);
        }

        starts.extend(self.state.dirty_windows.iter().copied().take(4));

        starts
            .into_iter()
            .filter_map(|start| self.read_window(start, 16))
            .collect()
    }

    fn read_registers(&self) -> DebugReadRegistersResponse {
        DebugReadRegistersResponse {
            pc: self.state.pc,
            current_location: self.current_location(),
            delayed_branching: self.config.delayed_branching,
            delay_slot: self.current_delay_slot(),
            registers: self.register_snapshot(),
        }
    }

    fn current_location(&self) -> Option<SourceLocation> {
        self.state
            .pc
            .and_then(|pc| self.address_locations.get(&pc).cloned())
    }

    fn current_delay_slot(&self) -> Option<DelaySlotMetadata> {
        match (self.state.delay_slot_of, self.state.pending_branch) {
            (Some(source), Some(target_address)) => Some(DelaySlotMetadata {
                source: self.address_locations.get(&source).cloned(),
                target_address,
            }),
            _ => None,
        }
    }

    fn stop_metadata(
        &self,
        reason: StopReason,
        steps_executed: u64,
        message: Option<String>,
        breakpoint_address: Option<u32>,
        exception_message: Option<String>,
    ) -> StopMetadata {
        let breakpoint = breakpoint_address.map(|address| BreakpointHit {
            address,
            location: self.address_locations.get(&address).cloned(),
        });
        let exception = exception_message.map(|message| ExceptionMetadata {
            message,
            address: self.state.pc,
            location: self.current_location(),
        });

        StopMetadata {
            reason,
            message,
            steps_executed,
            breakpoint,
            exception,
            delay_slot: self.current_delay_slot(),
        }
    }

    fn read_memory(&self, start: u32, length: u32) -> MarsResult<MemoryWindow> {
        if length == 0 {
            return Err(MarsError::InvalidRequest {
                message: "memory read length must be greater than zero".to_string(),
            });
        }

        let length = usize::try_from(length).map_err(|_| MarsError::InvalidRequest {
            message: "memory read length does not fit on this platform".to_string(),
        })?;

        self.read_window(start, length).ok_or_else(|| MarsError::InvalidRequest {
            message: format!(
                "memory range 0x{start:08x}..0x{:08x} is outside the supported memory map",
                start.wrapping_add(length as u32)
            ),
        })
    }

    fn step_once(&mut self) -> Result<StepControl, RuntimeFault> {
        let pc = self
            .state
            .pc
            .ok_or_else(|| RuntimeFault::reserved("program counter is not initialized".to_string()))?;
        let word = self
            .read_word(pc)
            .map_err(|fault| fault.with_context(pc))?;
        let previous_pending_branch = if self.config.delayed_branching {
            self.state.pending_branch.take()
        } else {
            None
        };
        let _previous_delay_slot_of = if self.config.delayed_branching {
            self.state.delay_slot_of.take()
        } else {
            None
        };
        let mut next_pc = pc.wrapping_add(4);
        let mut delayed_target = None;
        let mut delayed_from = None;
        let control =
            self.execute_instruction(word, pc, &mut next_pc, &mut delayed_target, &mut delayed_from)?;
        self.state.registers[0] = 0;

        match control {
            StepControl::Continue => {
                self.state.pc = Some(previous_pending_branch.unwrap_or(next_pc));
                self.state.pending_branch = delayed_target;
                self.state.delay_slot_of = delayed_from;
                Ok(StepControl::Continue)
            }
            StepControl::Finished => {
                self.state.pc = Some(next_pc);
                self.state.pending_branch = None;
                self.state.delay_slot_of = None;
                Ok(StepControl::Finished)
            }
        }
    }

    fn execute_instruction(
        &mut self,
        word: u32,
        pc: u32,
        next_pc: &mut u32,
        delayed_target: &mut Option<u32>,
        delayed_from: &mut Option<u32>,
    ) -> Result<StepControl, RuntimeFault> {
        let opcode = opcode(word);

        match opcode {
            0x00 => self.execute_special(word, pc, next_pc, delayed_target, delayed_from),
            0x10 => self.execute_cop0(word, pc, next_pc, delayed_target, delayed_from),
            0x01 => self.execute_regimm(word, pc, next_pc, delayed_target, delayed_from),
            0x02 => {
                self.jump_to(jump_target(pc, word), pc, next_pc, delayed_target, delayed_from);
                Ok(StepControl::Continue)
            }
            0x03 => {
                self.link_register(REG_RA, pc);
                self.jump_to(jump_target(pc, word), pc, next_pc, delayed_target, delayed_from);
                Ok(StepControl::Continue)
            }
            0x04 => {
                if self.reg(rs(word)) == self.reg(rt(word)) {
                    self.branch_to(
                        branch_target(pc, imm(word)),
                        pc,
                        next_pc,
                        delayed_target,
                        delayed_from,
                    );
                }
                Ok(StepControl::Continue)
            }
            0x05 => {
                if self.reg(rs(word)) != self.reg(rt(word)) {
                    self.branch_to(
                        branch_target(pc, imm(word)),
                        pc,
                        next_pc,
                        delayed_target,
                        delayed_from,
                    );
                }
                Ok(StepControl::Continue)
            }
            0x06 => {
                if (self.reg(rs(word)) as i32) <= 0 {
                    self.branch_to(
                        branch_target(pc, imm(word)),
                        pc,
                        next_pc,
                        delayed_target,
                        delayed_from,
                    );
                }
                Ok(StepControl::Continue)
            }
            0x07 => {
                if (self.reg(rs(word)) as i32) > 0 {
                    self.branch_to(
                        branch_target(pc, imm(word)),
                        pc,
                        next_pc,
                        delayed_target,
                        delayed_from,
                    );
                }
                Ok(StepControl::Continue)
            }
            0x08 => {
                let value = checked_add_i32(self.reg(rs(word)) as i32, imm(word) as i32)
                    .map_err(|message| RuntimeFault::arithmetic(pc, message))?;
                self.set_reg(rt(word), value as u32);
                Ok(StepControl::Continue)
            }
            0x09 => {
                self.set_reg(
                    rt(word),
                    self.reg(rs(word)).wrapping_add((imm(word) as i32) as u32),
                );
                Ok(StepControl::Continue)
            }
            0x0A => {
                self.set_reg(
                    rt(word),
                    ((self.reg(rs(word)) as i32) < (imm(word) as i32)) as u32,
                );
                Ok(StepControl::Continue)
            }
            0x0B => {
                self.set_reg(rt(word), (self.reg(rs(word)) < sign_extend_u16(word)) as u32);
                Ok(StepControl::Continue)
            }
            0x0C => {
                self.set_reg(rt(word), self.reg(rs(word)) & uimm(word) as u32);
                Ok(StepControl::Continue)
            }
            0x0D => {
                self.set_reg(rt(word), self.reg(rs(word)) | uimm(word) as u32);
                Ok(StepControl::Continue)
            }
            0x0E => {
                self.set_reg(rt(word), self.reg(rs(word)) ^ uimm(word) as u32);
                Ok(StepControl::Continue)
            }
            0x0F => {
                self.set_reg(rt(word), (uimm(word) as u32) << 16);
                Ok(StepControl::Continue)
            }
            0x1C => self.execute_special2(word),
            0x1F => self.execute_special3(word),
            0x20 => {
                let address = self.effective_address(rs(word), imm(word));
                let value = self.read_byte(address)? as i8 as i32 as u32;
                self.set_reg(rt(word), value);
                Ok(StepControl::Continue)
            }
            0x21 => {
                let address = self.effective_address(rs(word), imm(word));
                let value = self.read_half(address)? as i16 as i32 as u32;
                self.set_reg(rt(word), value);
                Ok(StepControl::Continue)
            }
            0x23 => {
                let address = self.effective_address(rs(word), imm(word));
                let value = self.read_word(address)?;
                self.set_reg(rt(word), value);
                Ok(StepControl::Continue)
            }
            0x24 => {
                let address = self.effective_address(rs(word), imm(word));
                let value = self.read_byte(address)? as u32;
                self.set_reg(rt(word), value);
                Ok(StepControl::Continue)
            }
            0x25 => {
                let address = self.effective_address(rs(word), imm(word));
                let value = self.read_half(address)? as u32;
                self.set_reg(rt(word), value);
                Ok(StepControl::Continue)
            }
            0x28 => {
                let address = self.effective_address(rs(word), imm(word));
                self.write_byte(address, self.reg(rt(word)) as u8)?;
                Ok(StepControl::Continue)
            }
            0x29 => {
                let address = self.effective_address(rs(word), imm(word));
                self.write_half(address, self.reg(rt(word)) as u16)?;
                Ok(StepControl::Continue)
            }
            0x2B => {
                let address = self.effective_address(rs(word), imm(word));
                self.write_word(address, self.reg(rt(word)))?;
                Ok(StepControl::Continue)
            }
            0x2F | 0x33 => Ok(StepControl::Continue),
            0x30 => {
                let address = self.effective_address(rs(word), imm(word));
                let value = self.read_word(address)?;
                self.set_reg(rt(word), value);
                Ok(StepControl::Continue)
            }
            0x38 => {
                let address = self.effective_address(rs(word), imm(word));
                self.write_word(address, self.reg(rt(word)))?;
                self.set_reg(rt(word), 1);
                Ok(StepControl::Continue)
            }
            _ => Err(RuntimeFault::reserved(format!(
                "runtime exception at 0x{pc:08x}: opcode 0x{opcode:02x} is not implemented"
            ))),
        }
    }

    fn execute_cop0(
        &mut self,
        word: u32,
        pc: u32,
        next_pc: &mut u32,
        delayed_target: &mut Option<u32>,
        delayed_from: &mut Option<u32>,
    ) -> Result<StepControl, RuntimeFault> {
        let rs_field = rs(word);
        match rs_field {
            0x00 => {
                self.set_reg(rt(word), self.cp0_get(rd(word)));
                Ok(StepControl::Continue)
            }
            0x04 => {
                self.cp0_set(rd(word), self.reg(rt(word)));
                Ok(StepControl::Continue)
            }
            0x10 if word == 0x4200_0018 => {
                self.clear_exl();
                self.jump_to(
                    self.cp0_get(COP0_EPC),
                    pc,
                    next_pc,
                    delayed_target,
                    delayed_from,
                );
                Ok(StepControl::Continue)
            }
            0x10 => Ok(StepControl::Continue),
            _ => Err(RuntimeFault::reserved(format!(
                "runtime exception at 0x{pc:08x}: coprocessor 0 operation rs=0x{rs_field:02x} is not implemented"
            ))),
        }
    }

    fn execute_special(
        &mut self,
        word: u32,
        pc: u32,
        next_pc: &mut u32,
        delayed_target: &mut Option<u32>,
        delayed_from: &mut Option<u32>,
    ) -> Result<StepControl, RuntimeFault> {
        let funct = funct(word);

        match funct {
            0x00 => {
                self.set_reg(rd(word), self.reg(rt(word)) << shamt(word));
                Ok(StepControl::Continue)
            }
            0x02 => {
                if rs(word) == 1 {
                    self.set_reg(rd(word), self.reg(rt(word)).rotate_right(shamt(word)));
                } else {
                    self.set_reg(rd(word), self.reg(rt(word)) >> shamt(word));
                }
                Ok(StepControl::Continue)
            }
            0x03 => {
                self.set_reg(rd(word), ((self.reg(rt(word)) as i32) >> shamt(word)) as u32);
                Ok(StepControl::Continue)
            }
            0x04 => {
                let shift = self.reg(rs(word)) & 0x1F;
                self.set_reg(rd(word), self.reg(rt(word)) << shift);
                Ok(StepControl::Continue)
            }
            0x06 => {
                let shift = self.reg(rs(word)) & 0x1F;
                if shamt(word) == 1 {
                    self.set_reg(rd(word), self.reg(rt(word)).rotate_right(shift));
                } else {
                    self.set_reg(rd(word), self.reg(rt(word)) >> shift);
                }
                Ok(StepControl::Continue)
            }
            0x07 => {
                let shift = self.reg(rs(word)) & 0x1F;
                self.set_reg(rd(word), ((self.reg(rt(word)) as i32) >> shift) as u32);
                Ok(StepControl::Continue)
            }
            0x08 => {
                self.jump_to(self.reg(rs(word)), pc, next_pc, delayed_target, delayed_from);
                Ok(StepControl::Continue)
            }
            0x09 => {
                let link = if rd(word) == 0 { REG_RA } else { rd(word) };
                self.link_register(link, pc);
                self.jump_to(self.reg(rs(word)), pc, next_pc, delayed_target, delayed_from);
                Ok(StepControl::Continue)
            }
            0x0C => self.execute_syscall(pc, next_pc),
            0x0D => Err(RuntimeFault::breakpoint(pc)),
            0x10 => {
                self.set_reg(rd(word), self.state.hi);
                Ok(StepControl::Continue)
            }
            0x11 => {
                self.state.hi = self.reg(rs(word));
                Ok(StepControl::Continue)
            }
            0x12 => {
                self.set_reg(rd(word), self.state.lo);
                Ok(StepControl::Continue)
            }
            0x13 => {
                self.state.lo = self.reg(rs(word));
                Ok(StepControl::Continue)
            }
            0x18 => {
                let product = (self.reg(rs(word)) as i32 as i64)
                    .wrapping_mul(self.reg(rt(word)) as i32 as i64);
                self.state.hi = (product >> 32) as u32;
                self.state.lo = product as u32;
                Ok(StepControl::Continue)
            }
            0x19 => {
                let product = (self.reg(rs(word)) as u64).wrapping_mul(self.reg(rt(word)) as u64);
                self.state.hi = (product >> 32) as u32;
                self.state.lo = product as u32;
                Ok(StepControl::Continue)
            }
            0x1A => {
                let divisor = self.reg(rt(word)) as i32;
                if divisor != 0 {
                    let dividend = self.reg(rs(word)) as i32;
                    self.state.hi = dividend.wrapping_rem(divisor) as u32;
                    self.state.lo = dividend.wrapping_div(divisor) as u32;
                }
                Ok(StepControl::Continue)
            }
            0x1B => {
                let divisor = self.reg(rt(word));
                if divisor != 0 {
                    let dividend = self.reg(rs(word));
                    self.state.hi = dividend % divisor;
                    self.state.lo = dividend / divisor;
                }
                Ok(StepControl::Continue)
            }
            0x20 => {
                let value = checked_add_i32(self.reg(rs(word)) as i32, self.reg(rt(word)) as i32)
                    .map_err(|message| RuntimeFault::arithmetic(pc, message))?;
                self.set_reg(rd(word), value as u32);
                Ok(StepControl::Continue)
            }
            0x21 => {
                self.set_reg(rd(word), self.reg(rs(word)).wrapping_add(self.reg(rt(word))));
                Ok(StepControl::Continue)
            }
            0x22 => {
                let value = checked_sub_i32(self.reg(rs(word)) as i32, self.reg(rt(word)) as i32)
                    .map_err(|message| RuntimeFault::arithmetic(pc, message))?;
                self.set_reg(rd(word), value as u32);
                Ok(StepControl::Continue)
            }
            0x23 => {
                self.set_reg(rd(word), self.reg(rs(word)).wrapping_sub(self.reg(rt(word))));
                Ok(StepControl::Continue)
            }
            0x24 => {
                self.set_reg(rd(word), self.reg(rs(word)) & self.reg(rt(word)));
                Ok(StepControl::Continue)
            }
            0x25 => {
                self.set_reg(rd(word), self.reg(rs(word)) | self.reg(rt(word)));
                Ok(StepControl::Continue)
            }
            0x26 => {
                self.set_reg(rd(word), self.reg(rs(word)) ^ self.reg(rt(word)));
                Ok(StepControl::Continue)
            }
            0x27 => {
                self.set_reg(rd(word), !(self.reg(rs(word)) | self.reg(rt(word))));
                Ok(StepControl::Continue)
            }
            0x2A => {
                self.set_reg(
                    rd(word),
                    ((self.reg(rs(word)) as i32) < (self.reg(rt(word)) as i32)) as u32,
                );
                Ok(StepControl::Continue)
            }
            0x2B => {
                self.set_reg(rd(word), (self.reg(rs(word)) < self.reg(rt(word))) as u32);
                Ok(StepControl::Continue)
            }
            _ => Err(RuntimeFault::reserved(format!(
                "runtime exception at 0x{pc:08x}: special funct 0x{funct:02x} is not implemented"
            ))),
        }
    }

    fn execute_special2(&mut self, word: u32) -> Result<StepControl, RuntimeFault> {
        match funct(word) {
            0x00 => {
                let product = (self.reg(rs(word)) as i32 as i64)
                    .wrapping_mul(self.reg(rt(word)) as i32 as i64);
                let accum = hilo_as_i64(self.state.hi, self.state.lo).wrapping_add(product);
                self.set_hilo_from_i64(accum);
                Ok(StepControl::Continue)
            }
            0x01 => {
                let product = (self.reg(rs(word)) as u64).wrapping_mul(self.reg(rt(word)) as u64);
                let accum = hilo_as_u64(self.state.hi, self.state.lo).wrapping_add(product);
                self.set_hilo_from_u64(accum);
                Ok(StepControl::Continue)
            }
            0x04 => {
                let product = (self.reg(rs(word)) as i32 as i64)
                    .wrapping_mul(self.reg(rt(word)) as i32 as i64);
                let accum = hilo_as_i64(self.state.hi, self.state.lo).wrapping_sub(product);
                self.set_hilo_from_i64(accum);
                Ok(StepControl::Continue)
            }
            0x05 => {
                let product = (self.reg(rs(word)) as u64).wrapping_mul(self.reg(rt(word)) as u64);
                let accum = hilo_as_u64(self.state.hi, self.state.lo).wrapping_sub(product);
                self.set_hilo_from_u64(accum);
                Ok(StepControl::Continue)
            }
            0x20 => {
                self.set_reg(rd(word), self.reg(rs(word)).leading_zeros());
                Ok(StepControl::Continue)
            }
            0x21 => {
                self.set_reg(rd(word), (!self.reg(rs(word))).leading_zeros());
                Ok(StepControl::Continue)
            }
            funct => Err(RuntimeFault::reserved(format!(
                "runtime exception: special2 funct 0x{funct:02x} is not implemented"
            ))),
        }
    }

    fn execute_special3(&mut self, word: u32) -> Result<StepControl, RuntimeFault> {
        match funct(word) {
            0x00 => {
                let size = rd(word) as u32 + 1;
                let mask = if size >= 32 {
                    u32::MAX
                } else {
                    (1_u32 << size) - 1
                };
                self.set_reg(rt(word), (self.reg(rs(word)) >> shamt(word)) & mask);
                Ok(StepControl::Continue)
            }
            0x04 => {
                let pos = shamt(word);
                let msb = rd(word) as u32;
                let size = msb.saturating_sub(pos).saturating_add(1);
                let mask = if size >= 32 {
                    u32::MAX
                } else {
                    (1_u32 << size) - 1
                };
                let cleared = self.reg(rt(word)) & !(mask << pos);
                let inserted = (self.reg(rs(word)) & mask) << pos;
                self.set_reg(rt(word), cleared | inserted);
                Ok(StepControl::Continue)
            }
            0x20 => {
                let value = self.reg(rt(word));
                let result = match shamt(word) {
                    0x02 => ((value & 0x00FF_00FF) << 8) | ((value & 0xFF00_FF00) >> 8),
                    0x10 => (value as u8 as i8 as i32) as u32,
                    0x18 => (value as u16 as i16 as i32) as u32,
                    other => {
                        return Err(RuntimeFault::reserved(format!(
                            "runtime exception: special3 shift 0x{other:02x} is not implemented"
                        )));
                    }
                };
                self.set_reg(rd(word), result);
                Ok(StepControl::Continue)
            }
            funct => Err(RuntimeFault::reserved(format!(
                "runtime exception: special3 funct 0x{funct:02x} is not implemented"
            ))),
        }
    }

    fn execute_regimm(
        &mut self,
        word: u32,
        pc: u32,
        next_pc: &mut u32,
        delayed_target: &mut Option<u32>,
        delayed_from: &mut Option<u32>,
    ) -> Result<StepControl, RuntimeFault> {
        let source = self.reg(rs(word)) as i32;
        let target = branch_target(pc, imm(word));

        match rt(word) {
            0x00 => {
                if source < 0 {
                    self.branch_to(target, pc, next_pc, delayed_target, delayed_from);
                }
            }
            0x01 => {
                if source >= 0 {
                    self.branch_to(target, pc, next_pc, delayed_target, delayed_from);
                }
            }
            0x10 => {
                if source < 0 {
                    self.link_register(REG_RA, pc);
                    self.branch_to(target, pc, next_pc, delayed_target, delayed_from);
                }
            }
            0x11 => {
                if source >= 0 {
                    self.link_register(REG_RA, pc);
                    self.branch_to(target, pc, next_pc, delayed_target, delayed_from);
                }
            }
            branch => {
                return Err(RuntimeFault::reserved(format!(
                    "runtime exception at 0x{pc:08x}: regimm branch 0x{branch:02x} is not implemented"
                )));
            }
        }

        Ok(StepControl::Continue)
    }

    fn execute_syscall(&mut self, pc: u32, next_pc: &mut u32) -> Result<StepControl, RuntimeFault> {
        match self.reg(REG_V0) {
            number if number == self.config.syscalls.print_int => {
                self.state.stdout.push_str(&(self.reg(REG_A0) as i32).to_string());
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.print_string => {
                let bytes = self.read_c_string(self.reg(REG_A0))?;
                self.state
                    .stdout
                    .push_str(String::from_utf8_lossy(&bytes).as_ref());
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.sbrk => {
                let delta = self.reg(REG_A0) as i32;
                if delta < 0 {
                    return Err(RuntimeFault::syscall(
                        pc,
                        "sbrk does not accept a negative size".to_string(),
                    ));
                }
                let old_heap = self.state.heap_top;
                let new_heap = align_up(old_heap.wrapping_add(delta as u32), 4);
                if new_heap > DEFAULT_DATA_SEGMENT_LIMIT {
                    return Err(RuntimeFault::syscall(
                        pc,
                        "heap allocation exceeds configured data segment limit".to_string(),
                    ));
                }
                self.state.heap_top = new_heap;
                self.set_reg(REG_V0, old_heap);
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.exit => {
                self.state.exit_code = Some(0);
                *next_pc = pc.wrapping_add(4);
                Ok(StepControl::Finished)
            }
            number if number == self.config.syscalls.print_char => {
                self.state.stdout.push((self.reg(REG_A0) as u8) as char);
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.read_int => {
                let value = self
                    .read_int_from_stdin()
                    .map_err(|fault| fault.with_context(pc))?;
                self.set_reg(REG_V0, value as u32);
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.read_string => {
                self.read_string_into_memory(self.reg(REG_A0), self.reg(REG_A1))
                    .map_err(|fault| fault.with_context(pc))?;
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.read_char => {
                let value = self
                    .read_char_from_stdin()
                    .map_err(|fault| fault.with_context(pc))?;
                self.set_reg(REG_V0, value as u32);
                Ok(StepControl::Continue)
            }
            number if number == self.config.syscalls.exit2 => {
                self.state.exit_code = Some(self.reg(REG_A0) as i32);
                *next_pc = pc.wrapping_add(4);
                Ok(StepControl::Finished)
            }
            number => Err(RuntimeFault::syscall(
                pc,
                format!("syscall {number} is not implemented"),
            )),
        }
    }

    fn read_int_from_stdin(&mut self) -> Result<i32, RuntimeFault> {
        self.skip_stdin_whitespace();

        let start = self.state.stdin_cursor;
        if start >= self.state.stdin.len() {
            return Err(RuntimeFault::syscall(
                self.state.pc.unwrap_or(0),
                "stdin is empty; read_int requires buffered input".to_string(),
            ));
        }

        let mut end = start;
        if matches!(self.state.stdin.get(end), Some(b'+') | Some(b'-')) {
            end += 1;
        }
        while self
            .state
            .stdin
            .get(end)
            .is_some_and(|byte| byte.is_ascii_digit())
        {
            end += 1;
        }
        if end == start || (end == start + 1 && matches!(self.state.stdin.get(start), Some(b'+') | Some(b'-'))) {
            return Err(RuntimeFault::syscall(
                self.state.pc.unwrap_or(0),
                "stdin does not contain a valid integer token".to_string(),
            ));
        }

        let token = std::str::from_utf8(&self.state.stdin[start..end])
            .map_err(|_| {
                RuntimeFault::syscall(
                    self.state.pc.unwrap_or(0),
                    "stdin integer token is not valid UTF-8".to_string(),
                )
            })?;
        let value = token
            .parse::<i32>()
            .map_err(|_| {
                RuntimeFault::syscall(
                    self.state.pc.unwrap_or(0),
                    format!("failed to parse integer token {token}"),
                )
            })?;
        self.state.stdin_cursor = end;
        Ok(value)
    }

    fn read_string_into_memory(&mut self, address: u32, max_length: u32) -> Result<(), RuntimeFault> {
        if max_length == 0 {
            return Ok(());
        }

        if max_length == 1 {
            self.write_byte(address, 0)?;
            return Ok(());
        }

        let mut bytes = Vec::new();
        while bytes.len() < max_length.saturating_sub(1) as usize {
            match self.peek_stdin_byte() {
                Some(byte) => {
                    self.state.stdin_cursor += 1;
                    bytes.push(byte);
                    if byte == b'\n' {
                        break;
                    }
                }
                None => break,
            }
        }

        for (offset, byte) in bytes.iter().copied().enumerate() {
            self.write_byte(address.wrapping_add(offset as u32), byte)?;
        }
        self.write_byte(address.wrapping_add(bytes.len() as u32), 0)?;
        Ok(())
    }

    fn read_char_from_stdin(&mut self) -> Result<u8, RuntimeFault> {
        let Some(byte) = self.peek_stdin_byte() else {
            return Err(RuntimeFault::syscall(
                self.state.pc.unwrap_or(0),
                "stdin is empty; read_char requires buffered input".to_string(),
            ));
        };
        self.state.stdin_cursor += 1;
        Ok(byte)
    }

    fn effective_address(&self, base: usize, offset: i16) -> u32 {
        self.reg(base).wrapping_add((offset as i32) as u32)
    }

    fn reg(&self, index: usize) -> u32 {
        self.state.registers[index]
    }

    fn set_reg(&mut self, index: usize, value: u32) {
        if index != 0 {
            self.state.registers[index] = value;
        }
    }

    fn cp0_get(&self, index: usize) -> u32 {
        self.state.cp0[index]
    }

    fn cp0_set(&mut self, index: usize, value: u32) {
        self.state.cp0[index] = value;
    }

    fn set_exl(&mut self) {
        self.state.cp0[COP0_STATUS] |= 1 << COP0_EXL_BIT;
    }

    fn clear_exl(&mut self) {
        self.state.cp0[COP0_STATUS] &= !(1 << COP0_EXL_BIT);
    }

    fn has_exception_handler(&self) -> bool {
        self.state.memory.contains_key(&DEFAULT_EXCEPTION_HANDLER_ADDRESS)
    }

    fn install_exception(&mut self, fault: &RuntimeFault) {
        if let Some(address) = fault.bad_vaddr {
            self.cp0_set(COP0_VADDR, address);
        }
        let cause = (self.cp0_get(COP0_CAUSE) & 0xFFFF_FC83) | (fault.cause << 2);
        self.cp0_set(COP0_CAUSE, cause);
        self.cp0_set(COP0_EPC, self.state.pc.unwrap_or(0));
        self.set_exl();
        self.state.pending_branch = None;
        self.state.delay_slot_of = None;
        if self.has_exception_handler() {
            self.state.pc = Some(DEFAULT_EXCEPTION_HANDLER_ADDRESS);
        }
    }

    fn record_stderr(&mut self, message: &str) {
        if !self.state.stderr.is_empty() {
            self.state.stderr.push('\n');
        }
        self.state.stderr.push_str(message);
    }

    fn skip_stdin_whitespace(&mut self) {
        while self
            .peek_stdin_byte()
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            self.state.stdin_cursor += 1;
        }
    }

    fn peek_stdin_byte(&self) -> Option<u8> {
        self.state.stdin.get(self.state.stdin_cursor).copied()
    }

    fn set_hilo_from_i64(&mut self, value: i64) {
        self.state.hi = (value >> 32) as u32;
        self.state.lo = value as u32;
    }

    fn set_hilo_from_u64(&mut self, value: u64) {
        self.state.hi = (value >> 32) as u32;
        self.state.lo = value as u32;
    }

    fn branch_to(
        &self,
        target: u32,
        source_pc: u32,
        next_pc: &mut u32,
        delayed_target: &mut Option<u32>,
        delayed_from: &mut Option<u32>,
    ) {
        if self.config.delayed_branching {
            *delayed_target = Some(target);
            *delayed_from = Some(source_pc);
        } else {
            *next_pc = target;
        }
    }

    fn jump_to(
        &self,
        target: u32,
        source_pc: u32,
        next_pc: &mut u32,
        delayed_target: &mut Option<u32>,
        delayed_from: &mut Option<u32>,
    ) {
        self.branch_to(target, source_pc, next_pc, delayed_target, delayed_from);
    }

    fn link_register(&mut self, index: usize, pc: u32) {
        let advance = if self.config.delayed_branching { 8 } else { 4 };
        self.set_reg(index, pc.wrapping_add(advance));
    }

    fn read_byte(&mut self, address: u32) -> Result<u8, RuntimeFault> {
        self.ensure_range(address, 1, false)?;
        if self.is_mmio_address(address) {
            let word = self.mmio_read_word(address & !0x3)?;
            return Ok(word.to_le_bytes()[(address & 0x3) as usize]);
        }
        Ok(*self.state.memory.get(&address).unwrap_or(&0))
    }

    fn read_half(&mut self, address: u32) -> Result<u16, RuntimeFault> {
        if address & 1 != 0 {
            return Err(RuntimeFault::address_load(
                address,
                format!("unaligned halfword access at 0x{address:08x}"),
            ));
        }
        self.ensure_range(address, 2, false)?;
        if self.is_mmio_address(address) {
            let word = self.mmio_read_word(address & !0x3)?;
            let bytes = word.to_le_bytes();
            let offset = (address & 0x3) as usize;
            return Ok(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
        }
        Ok(u16::from_le_bytes([
            *self.state.memory.get(&address).unwrap_or(&0),
            *self
                .state
                .memory
                .get(&address.wrapping_add(1))
                .unwrap_or(&0),
        ]))
    }

    fn read_word(&mut self, address: u32) -> Result<u32, RuntimeFault> {
        if address & 3 != 0 {
            return Err(RuntimeFault::address_load(
                address,
                format!("unaligned word access at 0x{address:08x}"),
            ));
        }
        self.ensure_range(address, 4, false)?;
        if self.is_mmio_address(address) {
            return self.mmio_read_word(address);
        }
        Ok(u32::from_le_bytes([
            *self.state.memory.get(&address).unwrap_or(&0),
            *self
                .state
                .memory
                .get(&address.wrapping_add(1))
                .unwrap_or(&0),
            *self
                .state
                .memory
                .get(&address.wrapping_add(2))
                .unwrap_or(&0),
            *self
                .state
                .memory
                .get(&address.wrapping_add(3))
                .unwrap_or(&0),
        ]))
    }

    fn write_byte(&mut self, address: u32, value: u8) -> Result<(), RuntimeFault> {
        self.ensure_range(address, 1, true)?;
        if self.is_mmio_address(address) {
            let base = address & !0x3;
            let mut bytes = self.mmio_peek_word(base).to_le_bytes();
            bytes[(address & 0x3) as usize] = value;
            self.mmio_write_word(base, u32::from_le_bytes(bytes))?;
            return Ok(());
        }
        self.state.memory.insert(address, value);
        self.mark_dirty(address, 1);
        Ok(())
    }

    fn write_half(&mut self, address: u32, value: u16) -> Result<(), RuntimeFault> {
        if address & 1 != 0 {
            return Err(RuntimeFault::address_store(
                address,
                format!("unaligned halfword access at 0x{address:08x}"),
            ));
        }
        self.ensure_range(address, 2, true)?;
        if self.is_mmio_address(address) {
            let base = address & !0x3;
            let mut bytes = self.mmio_peek_word(base).to_le_bytes();
            let offset = (address & 0x3) as usize;
            let patch = value.to_le_bytes();
            bytes[offset] = patch[0];
            bytes[offset + 1] = patch[1];
            self.mmio_write_word(base, u32::from_le_bytes(bytes))?;
            return Ok(());
        }
        for (offset, byte) in value.to_le_bytes().into_iter().enumerate() {
            self.state
                .memory
                .insert(address.wrapping_add(offset as u32), byte);
        }
        self.mark_dirty(address, 2);
        Ok(())
    }

    fn write_word(&mut self, address: u32, value: u32) -> Result<(), RuntimeFault> {
        if address & 3 != 0 {
            return Err(RuntimeFault::address_store(
                address,
                format!("unaligned word access at 0x{address:08x}"),
            ));
        }
        self.ensure_range(address, 4, true)?;
        if self.is_mmio_address(address) {
            return self.mmio_write_word(address, value);
        }
        for (offset, byte) in value.to_le_bytes().into_iter().enumerate() {
            self.state
                .memory
                .insert(address.wrapping_add(offset as u32), byte);
        }
        self.mark_dirty(address, 4);
        Ok(())
    }

    fn read_c_string(&mut self, start: u32) -> Result<Vec<u8>, RuntimeFault> {
        let mut bytes = Vec::new();
        let mut address = start;

        loop {
            let byte = self.read_byte(address)?;
            if byte == 0 {
                return Ok(bytes);
            }
            bytes.push(byte);
            address = address.wrapping_add(1);
            if bytes.len() > 1_048_576 {
                return Err(RuntimeFault::syscall(
                    self.state.pc.unwrap_or(0),
                    "string read exceeded 1 MiB without a terminator".to_string(),
                ));
            }
        }
    }

    fn mark_dirty(&mut self, address: u32, length: u32) {
        let start = address & !0xF;
        let end = address.wrapping_add(length.saturating_sub(1)) & !0xF;
        let mut current = start;
        loop {
            self.state.dirty_windows.insert(current);
            if current == end {
                break;
            }
            current = current.wrapping_add(16);
        }
    }

    fn read_window(&self, start: u32, length: usize) -> Option<MemoryWindow> {
        if !self.range_is_valid(start, length as u32) {
            return None;
        }

        let bytes = (0..length)
            .map(|offset| {
                self.state
                    .memory
                    .get(&start.wrapping_add(offset as u32))
                    .copied()
                    .unwrap_or(0)
            })
            .collect();

        Some(MemoryWindow { start, bytes })
    }

    fn ensure_range(&self, address: u32, length: u32, store: bool) -> Result<(), RuntimeFault> {
        if self.range_is_valid(address, length) {
            Ok(())
        } else {
            Err(if store {
                RuntimeFault::address_store(
                    address,
                    format!("address 0x{address:08x} is outside the supported memory map"),
                )
            } else {
                RuntimeFault::address_load(
                    address,
                    format!("address 0x{address:08x} is outside the supported memory map"),
                )
            })
        }
    }

    fn range_is_valid(&self, address: u32, length: u32) -> bool {
        let Some(end) = address.checked_add(length.saturating_sub(1)) else {
            return false;
        };

        in_range(address, DEFAULT_TEXT_BASE, DEFAULT_TEXT_LIMIT)
            && in_range(end, DEFAULT_TEXT_BASE, DEFAULT_TEXT_LIMIT)
            || in_range(address, DEFAULT_DATA_SEGMENT_BASE, DEFAULT_DATA_SEGMENT_LIMIT)
                && in_range(end, DEFAULT_DATA_SEGMENT_BASE, DEFAULT_DATA_SEGMENT_LIMIT)
            || in_range(address, DEFAULT_KERNEL_TEXT_BASE, DEFAULT_KERNEL_TEXT_LIMIT)
                && in_range(end, DEFAULT_KERNEL_TEXT_BASE, DEFAULT_KERNEL_TEXT_LIMIT)
            || in_range(address, DEFAULT_KERNEL_DATA_BASE, DEFAULT_KERNEL_DATA_LIMIT)
                && in_range(end, DEFAULT_KERNEL_DATA_BASE, DEFAULT_KERNEL_DATA_LIMIT)
            || in_range(address, DEFAULT_STACK_LIMIT + 1, DEFAULT_STACK_BASE + 1)
                && in_range(end, DEFAULT_STACK_LIMIT + 1, DEFAULT_STACK_BASE + 1)
            || in_range(address, DEFAULT_MMIO_BASE, DEFAULT_MMIO_LIMIT)
                && in_range(end, DEFAULT_MMIO_BASE, DEFAULT_MMIO_LIMIT)
    }

    fn is_mmio_address(&self, address: u32) -> bool {
        in_range(address, DEFAULT_MMIO_BASE, DEFAULT_MMIO_LIMIT)
    }

    fn mmio_control_value(&self, receiver: bool) -> u32 {
        if receiver {
            let mut value = self.state.mmio.receiver_control & MMIO_INTERRUPT_ENABLE_BIT;
            if self.state.stdin_cursor < self.state.stdin.len() {
                value |= MMIO_READY_BIT;
            }
            value
        } else {
            (self.state.mmio.transmitter_control & MMIO_INTERRUPT_ENABLE_BIT) | MMIO_READY_BIT
        }
    }

    fn mmio_peek_word(&self, address: u32) -> u32 {
        match address {
            MMIO_RECEIVER_CONTROL => self.mmio_control_value(true),
            MMIO_RECEIVER_DATA => self.state.mmio.receiver_data,
            MMIO_TRANSMITTER_CONTROL => self.mmio_control_value(false),
            MMIO_TRANSMITTER_DATA => self.state.mmio.transmitter_data,
            _ => 0,
        }
    }

    fn mmio_read_word(&mut self, address: u32) -> Result<u32, RuntimeFault> {
        match address {
            MMIO_RECEIVER_CONTROL => Ok(self.mmio_control_value(true)),
            MMIO_RECEIVER_DATA => {
                let byte = if let Some(byte) = self.peek_stdin_byte() {
                    self.state.stdin_cursor += 1;
                    byte
                } else {
                    0
                };
                self.state.mmio.receiver_data = byte as u32;
                Ok(self.state.mmio.receiver_data)
            }
            MMIO_TRANSMITTER_CONTROL => Ok(self.mmio_control_value(false)),
            MMIO_TRANSMITTER_DATA => Ok(self.state.mmio.transmitter_data),
            _ => Err(RuntimeFault::address_load(
                address,
                format!("unsupported MMIO read at 0x{address:08x}"),
            )),
        }
    }

    fn mmio_write_word(&mut self, address: u32, value: u32) -> Result<(), RuntimeFault> {
        match address {
            MMIO_RECEIVER_CONTROL => {
                self.state.mmio.receiver_control = value & MMIO_INTERRUPT_ENABLE_BIT;
                Ok(())
            }
            MMIO_RECEIVER_DATA => {
                self.state.mmio.receiver_data = value & 0xFF;
                Ok(())
            }
            MMIO_TRANSMITTER_CONTROL => {
                self.state.mmio.transmitter_control = value & MMIO_INTERRUPT_ENABLE_BIT;
                Ok(())
            }
            MMIO_TRANSMITTER_DATA => {
                self.state.mmio.transmitter_data = value & 0xFF;
                self.state.stdout.push((value as u8) as char);
                Ok(())
            }
            _ => Err(RuntimeFault::address_store(
                address,
                format!("unsupported MMIO write at 0x{address:08x}"),
            )),
        }
    }
}

fn resolve_breakpoints(
    breakpoints: &[BreakpointTarget],
    input: &Path,
    image: &ProgramImage,
) -> MarsResult<BTreeSet<u32>> {
    resolve_breakpoints_from_mapping(breakpoints, input, &image.source_line_addresses)
}

fn resolve_breakpoints_from_mapping(
    breakpoints: &[BreakpointTarget],
    input: &Path,
    source_line_addresses: &BTreeMap<(PathBuf, u32), u32>,
) -> MarsResult<BTreeSet<u32>> {
    let mut resolved = BTreeSet::new();
    let input_dir = input.parent().unwrap_or_else(|| Path::new("."));

    for breakpoint in breakpoints {
        match breakpoint {
            BreakpointTarget::Address(address) => {
                resolved.insert(*address);
            }
            BreakpointTarget::Source { file, line } => {
                let mut candidates = Vec::new();
                if file.is_absolute() {
                    candidates.push(file.clone());
                } else {
                    candidates.push(input_dir.join(file));
                    candidates.push(file.clone());
                }

                let address = candidates
                    .into_iter()
                    .find_map(|candidate| source_line_addresses.get(&(candidate, *line)).copied())
                    .ok_or_else(|| MarsError::InvalidRequest {
                        message: format!(
                            "breakpoint {}:{} could not be resolved to an instruction address",
                            file.display(),
                            line
                        ),
                    })?;
                resolved.insert(address);
            }
        }
    }

    Ok(resolved)
}

fn resolve_breakpoints_from_entries(
    breakpoints: &[BreakpointTarget],
    input: &Path,
    source_line_addresses: &[SourceLocation],
) -> MarsResult<BTreeSet<u32>> {
    let mut resolved = BTreeSet::new();
    let input_dir = input.parent().unwrap_or_else(|| Path::new("."));

    for breakpoint in breakpoints {
        match breakpoint {
            BreakpointTarget::Address(address) => {
                resolved.insert(*address);
            }
            BreakpointTarget::Source { file, line } => {
                let mut candidates = Vec::new();
                if file.is_absolute() {
                    candidates.push(file.clone());
                } else {
                    candidates.push(input_dir.join(file));
                    candidates.push(file.clone());
                }

                let address = candidates
                    .into_iter()
                    .find_map(|candidate| {
                        source_line_addresses
                            .iter()
                            .find(|entry| entry.file == candidate && entry.line == *line)
                            .map(|entry| entry.address)
                    })
                    .ok_or_else(|| MarsError::InvalidRequest {
                        message: format!(
                            "breakpoint {}:{} could not be resolved to an instruction address",
                            file.display(),
                            line
                        ),
                    })?;
                resolved.insert(address);
            }
        }
    }

    Ok(resolved)
}

fn load_session(session_id: &str) -> MarsResult<DebugSession> {
    let path = session_path(session_id);
    let content = fs::read_to_string(&path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            MarsError::SessionNotFound {
                session_id: session_id.to_string(),
            }
        } else {
            MarsError::PersistSession {
                path: path.clone(),
                source,
            }
        }
    })?;

    serde_json::from_str(&content).map_err(|source| MarsError::InvalidSession {
        path,
        message: source.to_string(),
    })
}

fn save_session(session: &DebugSession) -> MarsResult<()> {
    let path = session_path(&session.session_id);
    let parent = path
        .parent()
        .ok_or_else(|| MarsError::InvalidRequest {
            message: format!("debug session path {} has no parent directory", path.display()),
        })?
        .to_path_buf();

    fs::create_dir_all(&parent).map_err(|source| MarsError::PersistSession {
        path: parent.clone(),
        source,
    })?;

    let json = serde_json::to_string_pretty(session).map_err(|source| MarsError::InvalidSession {
        path: path.clone(),
        message: source.to_string(),
    })?;

    fs::write(&path, json).map_err(|source| MarsError::PersistSession { path, source })
}

fn delete_session(session_id: &str) -> MarsResult<()> {
    let path = session_path(session_id);
    fs::remove_file(&path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            MarsError::SessionNotFound {
                session_id: session_id.to_string(),
            }
        } else {
            MarsError::PersistSession { path, source }
        }
    })
}

fn session_path(session_id: &str) -> PathBuf {
    session_root().join(format!("{session_id}.json"))
}

fn session_root() -> PathBuf {
    std::env::temp_dir().join("mars-rust-debug-sessions")
}

fn property_u32(properties: &PropertyFile, key: &str, default: u32) -> u32 {
    properties
        .entries
        .get(key)
        .and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

fn parse_bool_property(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn format_diagnostic(diagnostic: &DiagnosticSummary) -> String {
    match (&diagnostic.file, diagnostic.line) {
        (Some(file), Some(line)) => format!("{}:{} {}", file.display(), line, diagnostic.message),
        (Some(file), None) => format!("{} {}", file.display(), diagnostic.message),
        _ => diagnostic.message.clone(),
    }
}

fn build_session_id(input: &Path, breakpoints: &BTreeSet<u32>, pc: Option<u32>) -> String {
    let mut hasher = DefaultHasher::new();
    input.hash(&mut hasher);
    pc.hash(&mut hasher);
    for breakpoint in breakpoints {
        breakpoint.hash(&mut hasher);
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    nonce.hash(&mut hasher);
    format!("debug-{:016x}", hasher.finish())
}

fn opcode(word: u32) -> u8 {
    ((word >> 26) & 0x3F) as u8
}

fn rs(word: u32) -> usize {
    ((word >> 21) & 0x1F) as usize
}

fn rt(word: u32) -> usize {
    ((word >> 16) & 0x1F) as usize
}

fn rd(word: u32) -> usize {
    ((word >> 11) & 0x1F) as usize
}

fn shamt(word: u32) -> u32 {
    (word >> 6) & 0x1F
}

fn funct(word: u32) -> u8 {
    (word & 0x3F) as u8
}

fn imm(word: u32) -> i16 {
    word as u16 as i16
}

fn uimm(word: u32) -> u16 {
    word as u16
}

fn sign_extend_u16(word: u32) -> u32 {
    (imm(word) as i32) as u32
}

fn branch_target(pc: u32, displacement: i16) -> u32 {
    pc.wrapping_add(4)
        .wrapping_add(((displacement as i32) << 2) as u32)
}

fn jump_target(pc: u32, word: u32) -> u32 {
    (pc.wrapping_add(4) & 0xF000_0000) | ((word & 0x03FF_FFFF) << 2)
}

fn checked_add_i32(lhs: i32, rhs: i32) -> Result<i32, &'static str> {
    lhs.checked_add(rhs)
        .ok_or("integer addition overflow")
}

fn checked_sub_i32(lhs: i32, rhs: i32) -> Result<i32, &'static str> {
    lhs.checked_sub(rhs)
        .ok_or("integer subtraction overflow")
}

fn hilo_as_i64(hi: u32, lo: u32) -> i64 {
    (((hi as u64) << 32) | lo as u64) as i64
}

fn hilo_as_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn in_range(address: u32, start: u32, end_exclusive: u32) -> bool {
    address >= start && address < end_exclusive
}

fn align_up(value: u32, alignment: u32) -> u32 {
    if alignment <= 1 {
        value
    } else {
        value.next_multiple_of(alignment)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use mars_protocol::StopReason;

    use crate::assembler::{Assembler, DEFAULT_DATA_BASE, DEFAULT_TEXT_BASE};
    use crate::source::{SourceLine, SourceProgram};

    use super::{Executor, RuntimeConfig};

    fn program(lines: &[&str]) -> SourceProgram {
        SourceProgram {
            path: PathBuf::from("test.asm"),
            lines: lines
                .iter()
                .enumerate()
                .map(|(index, text)| SourceLine {
                    file: PathBuf::from("test.asm"),
                    line_number: index as u32 + 1,
                    text: (*text).to_string(),
                })
                .collect(),
        }
    }

    fn executor(lines: &[&str]) -> Executor {
        let loadable = Assembler::default().assemble_loadable_source(program(lines));
        assert!(
            loadable.report.diagnostics.is_empty(),
            "{:?}",
            loadable.report.diagnostics
        );
        Executor::new(loadable.image, BTreeSet::new(), RuntimeConfig::default())
    }

    fn executor_with_delayed_branching(lines: &[&str], delayed_branching: bool) -> Executor {
        let mut executor = executor(lines);
        executor.config.delayed_branching = delayed_branching;
        executor
    }

    #[test]
    fn runs_minimal_exit_program() {
        let mut executor = executor(&[
            "main:",
            "addi $t0, $zero, 1",
            "li $v0, 10",
            "syscall",
        ]);

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        assert_eq!(response.exit_code, Some(0));
        assert_eq!(
            response
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.registers.get("t0"))
                .copied(),
            Some(1)
        );
    }

    #[test]
    fn runs_branch_and_memory_updates() {
        let mut executor = executor(&[
            ".data",
            "value: .word 1",
            ".text",
            "lui $t1, 0x1001",
            "ori $t1, $t1, 0",
            "lw $t0, 0($t1)",
            "addiu $t0, $t0, 2",
            "sw $t0, 0($t1)",
            "li $v0, 10",
            "syscall",
        ]);

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        let snapshot = response.snapshot.expect("snapshot");
        let data_window = snapshot
            .memory_windows
            .into_iter()
            .find(|window| window.start == DEFAULT_DATA_BASE)
            .expect("data window");
        assert_eq!(&data_window.bytes[..4], &[3, 0, 0, 0]);
    }

    #[test]
    fn prints_string_and_exit2() {
        let mut executor = executor(&[
            ".data",
            "msg: .asciiz \"Hi\"",
            ".text",
            "lui $a0, 0x1001",
            "ori $a0, $a0, 0",
            "li $v0, 4",
            "syscall",
            "li $a0, 7",
            "li $v0, 17",
            "syscall",
        ]);

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        assert_eq!(response.stdout, "Hi");
        assert_eq!(response.exit_code, Some(7));
    }

    #[test]
    fn stops_before_breakpoint_instruction() {
        let loadable = Assembler::default().assemble_loadable_source(program(&[
            "addi $t0, $zero, 1",
            "addi $t0, $t0, 1",
            "li $v0, 10",
            "syscall",
        ]));
        assert!(loadable.report.diagnostics.is_empty());

        let mut breakpoints = BTreeSet::new();
        breakpoints.insert(DEFAULT_TEXT_BASE + 4);
        let mut executor = Executor::new(loadable.image, breakpoints, RuntimeConfig::default());

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Breakpoint));
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(snapshot.pc, Some(DEFAULT_TEXT_BASE + 4));
        assert_eq!(snapshot.registers.get("t0").copied(), Some(1));
    }

    #[test]
    fn max_steps_stops_after_requested_instruction_count() {
        let mut executor = executor(&[
            "addi $t0, $zero, 1",
            "addi $t1, $zero, 2",
            "li $v0, 10",
            "syscall",
        ]);

        let response = executor.run(Some(2), false);

        assert!(matches!(response.stop_reason, StopReason::MaxSteps));
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(snapshot.pc, Some(DEFAULT_TEXT_BASE + 8));
        assert_eq!(snapshot.registers.get("t0").copied(), Some(1));
        assert_eq!(snapshot.registers.get("t1").copied(), Some(2));
    }

    #[test]
    fn step_executes_single_instruction_and_pauses() {
        let mut executor = executor(&[
            "addi $t0, $zero, 1",
            "addi $t0, $t0, 1",
            "li $v0, 10",
            "syscall",
        ]);

        let response = executor.step();

        assert!(matches!(response.stop_reason, StopReason::Paused));
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(snapshot.pc, Some(DEFAULT_TEXT_BASE + 4));
        assert_eq!(
            snapshot.current_location.as_ref().map(|location| location.line),
            Some(2)
        );
        assert_eq!(snapshot.registers.get("t0").copied(), Some(1));
    }

    #[test]
    fn read_memory_returns_requested_range() {
        let executor = executor(&[
            ".data",
            "value: .word 0x11223344",
            ".text",
            "li $v0, 10",
            "syscall",
        ]);

        let window = executor.read_memory(DEFAULT_DATA_BASE, 4).expect("window");

        assert_eq!(window.start, DEFAULT_DATA_BASE);
        assert_eq!(window.bytes, vec![0x44, 0x33, 0x22, 0x11]);
    }

    #[test]
    fn continue_skips_breakpoint_at_current_pc_once() {
        let loadable = Assembler::default().assemble_loadable_source(program(&[
            "addi $t0, $zero, 1",
            "addi $t0, $t0, 1",
            "li $v0, 10",
            "syscall",
        ]));
        assert!(loadable.report.diagnostics.is_empty());

        let mut breakpoints = BTreeSet::new();
        breakpoints.insert(DEFAULT_TEXT_BASE + 4);
        let mut executor = Executor::new(loadable.image, breakpoints, RuntimeConfig::default());

        let first = executor.run(None, false);
        assert!(matches!(first.stop_reason, StopReason::Breakpoint));
        assert_eq!(
            first.stop.breakpoint.as_ref().map(|breakpoint| breakpoint.address),
            Some(DEFAULT_TEXT_BASE + 4)
        );
        assert_eq!(
            first.stop
                .breakpoint
                .as_ref()
                .and_then(|breakpoint| breakpoint.location.as_ref())
                .map(|location| location.line),
            Some(2)
        );

        let second = executor.run(Some(1), true);
        assert!(matches!(second.stop_reason, StopReason::MaxSteps));
        let snapshot = second.snapshot.expect("snapshot");
        assert_eq!(snapshot.pc, Some(DEFAULT_TEXT_BASE + 8));
        assert_eq!(snapshot.registers.get("t0").copied(), Some(2));
    }

    #[test]
    fn delayed_branching_controls_whether_delay_slot_executes() {
        let lines = [
            "beq $zero, $zero, target",
            "addi $t0, $zero, 1",
            "target: li $v0, 10",
            "syscall",
        ];

        let response_without = executor_with_delayed_branching(&lines, false).run(None, false);
        let response_with = executor_with_delayed_branching(&lines, true).run(None, false);

        assert_eq!(
            response_without
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.registers.get("t0"))
                .copied(),
            Some(0)
        );
        assert_eq!(
            response_with
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.registers.get("t0"))
                .copied(),
            Some(1)
        );
    }

    #[test]
    fn breakpoint_on_delay_slot_reports_branch_metadata() {
        let loadable = Assembler::default().assemble_loadable_source(program(&[
            "beq $zero, $zero, target",
            "addi $t0, $zero, 1",
            "target: li $v0, 10",
            "syscall",
        ]));
        assert!(loadable.report.diagnostics.is_empty());

        let mut breakpoints = BTreeSet::new();
        breakpoints.insert(DEFAULT_TEXT_BASE + 4);
        let mut executor = Executor::new(loadable.image, breakpoints, RuntimeConfig {
            delayed_branching: true,
            ..RuntimeConfig::default()
        });

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Breakpoint));
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(snapshot.pc, Some(DEFAULT_TEXT_BASE + 4));
        assert_eq!(
            snapshot
                .delay_slot
                .as_ref()
                .and_then(|slot| slot.source.as_ref())
                .map(|location| location.line),
            Some(1)
        );
        assert_eq!(
            snapshot.delay_slot.as_ref().map(|slot| slot.target_address),
            Some(DEFAULT_TEXT_BASE + 8)
        );
        assert_eq!(
            response
                .stop
                .delay_slot
                .as_ref()
                .and_then(|slot| slot.source.as_ref())
                .map(|location| location.line),
            Some(1)
        );
    }

    #[test]
    fn reads_integer_from_buffered_stdin() {
        let mut executor = executor(&[
            "li $v0, 5",
            "syscall",
            "addu $t0, $v0, $zero",
            "li $v0, 10",
            "syscall",
        ]);
        executor.write_stdin("   -42\n");

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(snapshot.registers.get("t0").copied(), Some(u32::MAX as i64 - 41));
    }

    #[test]
    fn reads_string_from_buffered_stdin_into_memory() {
        let mut executor = executor(&[
            ".data",
            "buffer: .space 8",
            ".text",
            "lui $a0, 0x1001",
            "ori $a0, $a0, 0",
            "li $a1, 8",
            "li $v0, 8",
            "syscall",
            "li $v0, 10",
            "syscall",
        ]);
        executor.write_stdin("abc\nrest");

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        let window = executor.read_memory(DEFAULT_DATA_BASE, 5).expect("window");
        assert_eq!(window.bytes, vec![b'a', b'b', b'c', b'\n', 0]);
    }

    #[test]
    fn exceptions_include_structured_stop_metadata() {
        let mut executor = executor(&[
            "top:",
            "break",
            "li $v0, 10",
            "syscall",
        ]);

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Exception));
        assert_eq!(response.stop.steps_executed, 1);
        assert!(response
            .stop
            .exception
            .as_ref()
            .is_some_and(|exception| exception.message.contains("break instruction executed")));
        assert_eq!(
            response
                .stop
                .exception
                .as_ref()
                .and_then(|exception| exception.location.as_ref())
            .map(|location| location.line),
            Some(2)
        );
    }

    #[test]
    fn mmio_keyboard_and_display_round_trip() {
        let mut executor = executor(&[
            "lui $t0, 0xffff",
            "lw $t1, 0($t0)",
            "lw $t2, 4($t0)",
            "sw $t2, 12($t0)",
            "li $v0, 10",
            "syscall",
        ]);
        executor.write_stdin("A");

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(snapshot.registers.get("t1").copied(), Some(1));
        assert_eq!(snapshot.registers.get("t2").copied(), Some(65));
        assert_eq!(response.stdout, "A");
    }

    #[test]
    fn exception_handler_can_observe_cp0_and_eret() {
        let mut executor = executor(&[
            "addi $t0, $zero, 7",
            "break",
            "li $v0, 10",
            "syscall",
            ".ktext 0x80000180",
            "mfc0 $s0, $13",
            "mfc0 $s1, $14",
            "addiu $s1, $s1, 4",
            "mtc0 $s1, $14",
            "eret",
        ]);

        let response = executor.run(None, false);

        assert!(matches!(response.stop_reason, StopReason::Finished));
        assert!(response.stderr.is_empty(), "{}", response.stderr);
        let snapshot = response.snapshot.expect("snapshot");
        assert_eq!(
            snapshot.registers.get("s0").copied(),
            Some((super::EXC_BREAKPOINT << 2) as i64)
        );
        assert_eq!(snapshot.registers.get("s1").copied(), Some((DEFAULT_TEXT_BASE + 8) as i64));
        assert_eq!(
            snapshot.registers.get("c0_epc").copied(),
            Some((DEFAULT_TEXT_BASE + 8) as i64)
        );
        assert_eq!(
            snapshot.registers.get("c0_status").copied(),
            Some((super::COP0_DEFAULT_STATUS & !(1 << super::COP0_EXL_BIT)) as i64)
        );
    }
}
