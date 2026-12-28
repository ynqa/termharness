use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use portable_pty::CommandBuilder;

use crate::{
    error::{Error, Result},
    report::{
        ActionReport, Completion, NotRunReason, ReportOptions, ScenarioMetadata, ScenarioReport,
        ScreenObservation, StepFailure, StepOutcome, StepReport,
        diff::ScreenDiff,
        trace::{
            ActionOutcome, ExecutionTrace, TraceEventKind, TraceRecorder, TraceStep, WaitKind,
            WaitOutcome,
        },
    },
    scenario::ast::{
        ActionAst, InputAst, KeyAst, ScenarioAst, ScrollDirection, StepAst, TerminalAst,
    },
    screen::ScreenLayout,
    session::Session,
};

use self::parser::StepLocation;

pub mod ast;
pub mod formatter;
pub mod parser;

pub type ActionResult = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;
pub type Action = Arc<dyn Fn(&mut Session) -> ActionResult + Send + Sync>;

const SCREEN_POLL_INTERVAL: Duration = ExecutionTrace::SCREEN_SAMPLE_INTERVAL;
const OUTPUT_POLL_INTERVAL: Duration = ExecutionTrace::WAIT_SAMPLE_INTERVAL;
const OUTPUT_ERROR_TAIL_BYTES: usize = 500;

/// Represent a test scenario consisting of multiple steps,
/// where each step has a label, a settle duration,
/// and an action to perform on a session.
pub struct Scenario {
    pub name: String,
    pub steps: Vec<Step>,
}

/// Represent a single step in a scenario,
/// with a label, settle duration, and action.
pub struct Step {
    pub label: String,
    /// Duration to wait after performing the action
    /// before proceeding to the next step.
    pub settle: Duration,
    pub action: Action,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub records: Vec<Record>,
}

/// Represent a record of a scenario step execution,
/// including the step label and the captured screen state.
#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub label: String,
    pub screen: Vec<String>,
}

/// Parse and execute a scenario document.
pub fn run_document(document: &str) -> Result<Run> {
    let scenario = parser::parse(document)?;
    run_ast(&scenario)
}

/// Execute a parsed scenario and verify every expected screen snapshot.
pub fn run_ast(scenario: &ScenarioAst) -> Result<Run> {
    let mut records = Vec::new();
    execute(scenario, ExecutionOutput::Records(&mut records), None).into_legacy_result()?;
    Ok(Run { records })
}

/// Parse and execute a scenario document, retaining step results and errors.
pub fn run_document_report(document: &str) -> ScenarioReport {
    run_document_report_with_options(document, ReportOptions::default())
}

/// Parse and execute a scenario document with the selected report options.
pub fn run_document_report_with_options(document: &str, options: ReportOptions) -> ScenarioReport {
    run_document_report_from_source(document, None, options, ReportExecution::default())
}

/// Execute the supplied document and attach its source path to the report.
///
/// The path identifies the document. This function reads the document from the supplied string.
pub fn run_document_report_with_source(
    document: &str,
    source_path: impl AsRef<Path>,
) -> ScenarioReport {
    run_document_report_with_source_and_options(document, source_path, ReportOptions::default())
}

/// Execute the supplied document with a source path and report options.
pub fn run_document_report_with_source_and_options(
    document: &str,
    source_path: impl AsRef<Path>,
    options: ReportOptions,
) -> ScenarioReport {
    run_document_report_from_source(
        document,
        Some(source_path.as_ref()),
        options,
        ReportExecution::default(),
    )
}

/// Execute a parsed scenario and report its step results and errors.
pub fn run_ast_report(scenario: &ScenarioAst) -> ScenarioReport {
    run_ast_report_with_options(scenario, ReportOptions::default())
}

/// Execute a parsed scenario with the selected report options.
pub fn run_ast_report_with_options(
    scenario: &ScenarioAst,
    options: ReportOptions,
) -> ScenarioReport {
    execute_report(
        scenario,
        None,
        None,
        Instant::now(),
        options,
        ReportExecution::default(),
    )
}

#[cfg(feature = "cli")]
pub(crate) fn run_document_report_for_cli(
    document: &str,
    source_path: &Path,
    working_dir: &Path,
    options: ReportOptions,
    step_started: &mut dyn FnMut(usize, &str),
) -> ScenarioReport {
    run_document_report_from_source(
        document,
        Some(source_path),
        options,
        ReportExecution {
            working_dir: Some(working_dir),
            step_started: Some(step_started),
        },
    )
}

type StepStartedCallback<'a> = &'a mut dyn FnMut(usize, &str);

#[derive(Default)]
struct ReportExecution<'a> {
    working_dir: Option<&'a Path>,
    step_started: Option<StepStartedCallback<'a>>,
}

fn run_document_report_from_source(
    document: &str,
    source_path: Option<&Path>,
    options: ReportOptions,
    execution: ReportExecution<'_>,
) -> ScenarioReport {
    let started = Instant::now();
    match parser::parse_with_locations(document) {
        Ok((scenario, locations)) => execute_report(
            &scenario,
            source_path,
            Some(&locations),
            started,
            options,
            execution,
        ),
        Err(error) => ScenarioReport {
            source_path: source_path.map(Path::to_path_buf),
            scenario: None,
            steps: Vec::new(),
            elapsed: started.elapsed(),
            trace: options
                .trace
                .map(|options| TraceRecorder::new(started, options).finish()),
            completion: Completion {
                execution: Err(error),
                cleanup: Ok(()),
            },
        },
    }
}

fn execute_report(
    scenario: &ScenarioAst,
    source_path: Option<&Path>,
    locations: Option<&[StepLocation]>,
    started: Instant,
    options: ReportOptions,
    execution: ReportExecution<'_>,
) -> ScenarioReport {
    let mut trace = options
        .trace
        .map(|options| TraceRecorder::new(started, options));
    let mut steps = Vec::with_capacity(scenario.steps.len());
    let completion = execute(
        scenario,
        ExecutionOutput::Report {
            steps: &mut steps,
            locations,
            step_started: execution.step_started,
            trace: trace.as_mut(),
        },
        execution.working_dir,
    );
    ScenarioReport {
        source_path: source_path.map(Path::to_path_buf),
        scenario: Some(ScenarioMetadata {
            name: scenario.name.clone(),
            command: scenario.command.clone(),
            args: scenario.args.clone(),
            env: scenario.env.clone(),
            terminal: scenario.terminal,
            cursor: scenario.cursor,
        }),
        steps,
        elapsed: started.elapsed(),
        completion,
        trace: trace.map(TraceRecorder::finish),
    }
}

enum ExecutionOutput<'a, 'progress> {
    Records(&'a mut Vec<Record>),
    Report {
        steps: &'a mut Vec<StepReport>,
        locations: Option<&'a [StepLocation]>,
        step_started: Option<StepStartedCallback<'progress>>,
        trace: Option<&'a mut TraceRecorder>,
    },
}

impl ExecutionOutput<'_, '_> {
    fn skip_remaining(&mut self, scenario: &ScenarioAst, reason: NotRunReason) {
        if let Self::Report {
            steps, locations, ..
        } = self
        {
            let first_skipped = steps.len();
            steps.extend(scenario.steps.iter().enumerate().skip(first_skipped).map(
                |(index, step)| {
                    step_report(
                        index,
                        step,
                        locations.map(|locations| &locations[index]),
                        StepOutcome::NotRun(reason),
                    )
                },
            ));
        }
    }
}

fn start_session(scenario: &ScenarioAst, working_dir: Option<&Path>) -> Result<Session> {
    let command = scenario_command(scenario, working_dir)?;
    Session::spawn(
        command,
        scenario.terminal.rows,
        scenario.terminal.cols,
        scenario.cursor.col - 1,
        scenario.cursor.row - 1,
    )
}

fn execute(
    scenario: &ScenarioAst,
    mut output: ExecutionOutput<'_, '_>,
    working_dir: Option<&Path>,
) -> Completion {
    let mut session = match start_session(scenario, working_dir) {
        Ok(session) => session,
        Err(error) => {
            output.skip_remaining(scenario, NotRunReason::StartupError);
            return Completion {
                execution: Err(error),
                cleanup: Ok(()),
            };
        }
    };
    if let ExecutionOutput::Records(records) = &mut output {
        records.reserve(scenario.steps.len());
    }
    let execution = execute_steps(scenario, &mut session, &mut output);
    Completion {
        execution,
        cleanup: session.terminate(),
    }
}

fn execute_steps(
    scenario: &ScenarioAst,
    session: &mut Session,
    output: &mut ExecutionOutput<'_, '_>,
) -> Result<()> {
    for (index, step) in scenario.steps.iter().enumerate() {
        let (started, location, mut trace) = match output {
            ExecutionOutput::Records(_) => (None, None, None),
            ExecutionOutput::Report {
                steps,
                locations,
                step_started,
                trace,
            } => {
                if let Some(notify) = step_started {
                    notify(index, &step.label);
                }
                (
                    Some(Instant::now()),
                    locations.map(|locations| &locations[index]),
                    trace
                        .as_deref_mut()
                        .map(|trace| trace.step(index, steps.last())),
                )
            }
        };
        if let Some(trace) = trace.as_mut() {
            trace.event(TraceEventKind::StepStarted);
            session.observe_screen(|screen| trace.sample(screen, None));
        }

        let mut actions = Vec::new();
        let mut layout = None;
        let action_result =
            step.actions
                .iter()
                .enumerate()
                .try_for_each(|(action_index, action)| {
                    let action_started = started.map(|_| Instant::now());
                    if let Some(trace) = trace.as_mut() {
                        trace.action = Some(action_index);
                        trace.event(TraceEventKind::ActionAttempted);
                    }
                    let result = execute_action(
                        session,
                        action,
                        &scenario.name,
                        &step.label,
                        trace.as_mut(),
                        started.is_some(),
                        &mut layout,
                    );
                    if let Some(action_started) = action_started {
                        actions.push(ActionReport {
                            index: action_index,
                            source_line: location
                                .map(|location| location.action_lines[action_index]),
                            elapsed: action_started.elapsed(),
                            action: action.clone(),
                        });
                    }
                    if let Some(trace) = trace.as_mut() {
                        let outcome = match (&result, action) {
                            (Err(_), _) => ActionOutcome::Error,
                            (Ok(()), ActionAst::Input(_) | ActionAst::Paste(_)) => {
                                ActionOutcome::InputWritten
                            }
                            (Ok(()), _) => ActionOutcome::Applied,
                        };
                        trace.event(TraceEventKind::ActionFinished(outcome));
                        if result.is_ok() {
                            session.observe_screen(|screen| trace.sample(screen, None));
                            trace.action = None;
                        }
                    }
                    result
                });

        let result = match action_result {
            Ok(()) => verify_screen(
                session,
                &scenario.name,
                step,
                started.is_some(),
                &mut layout,
                trace.as_mut(),
            ),
            Err(error) => Err(error),
        };

        let Some(started) = started else {
            let ExecutionOutput::Records(records) = output else {
                unreachable!("legacy records do not have a report timer")
            };
            records.push(Record {
                label: step.label.clone(),
                screen: result?,
            });
            continue;
        };

        let (lines, outcome, error) = match result {
            Ok(lines) => (lines, StepOutcome::Passed, None),
            Err(error) => {
                let lines = match &error {
                    Error::ScreenMismatch { actual, .. }
                    | Error::FrontendLineStartsWithTimeout { actual, .. } => actual.clone(),
                    _ => session.observe_screen(|screen| {
                        let lines = screen.snapshot();
                        layout = Some(screen.layout_from_current_text(&lines));
                        lines
                    }),
                };
                let outcome =
                    StepFailure::from_error(&error).map_or(StepOutcome::Error, StepOutcome::Failed);
                (lines, outcome, Some(error))
            }
        };
        let elapsed = started.elapsed();
        let layout = layout.expect("executed report steps capture the final layout");
        if let Some(trace) = trace {
            trace.finish(&lines, &layout, outcome);
        }
        let screen_diff = (outcome == StepOutcome::Failed(StepFailure::ScreenMismatch))
            .then(|| ScreenDiff::between_layout(&step.expect, &lines, &layout));
        let mut report = step_report(index, step, location, outcome);
        report.actions = actions;
        report.actual = Some(ScreenObservation {
            terminal: TerminalAst {
                rows: lines.len(),
                cols: layout.cols(),
            },
            lines,
        });
        report.elapsed = Some(elapsed);
        report.screen_diff = screen_diff;
        report.actual_layout = Some(layout);
        let ExecutionOutput::Report { steps, .. } = output else {
            unreachable!("the step has a report timer")
        };
        steps.push(report);

        if let Some(error) = error {
            output.skip_remaining(scenario, NotRunReason::PreviousStep { index });
            return Err(error);
        }
    }

    Ok(())
}

fn step_report(
    index: usize,
    step: &StepAst,
    location: Option<&StepLocation>,
    outcome: StepOutcome,
) -> StepReport {
    StepReport {
        index,
        label: step.label.clone(),
        source_line: location.map(|location| location.step_line),
        expect_line: location.map(|location| location.expect_line),
        actions: Vec::new(),
        expected: step.expect.clone(),
        actual: None,
        elapsed: None,
        outcome,
        screen_diff: None,
        actual_layout: None,
    }
}

fn execute_action(
    session: &mut Session,
    action: &ActionAst,
    scenario: &str,
    step: &str,
    trace: Option<&mut TraceStep<'_>>,
    capture_layout: bool,
    layout: &mut Option<ScreenLayout>,
) -> Result<()> {
    let (kind, timeout, text) = match action {
        ActionAst::Input(input) => return write_input(session, input),
        ActionAst::Paste(text) => {
            return session.write_input(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        }
        ActionAst::WaitBackendLineStartsWith { text, timeout_ms } => (
            WaitKind::BackendOutput,
            Duration::from_millis(*timeout_ms),
            text,
        ),
        ActionAst::WaitFrontendLineStartsWith { text, timeout_ms } => (
            WaitKind::FrontendScreen,
            Duration::from_millis(*timeout_ms),
            text,
        ),
        ActionAst::Resize(size) => return session.resize(size.rows, size.cols),
        ActionAst::Scroll { direction, lines } => {
            match direction {
                ScrollDirection::Up => session.scroll_up(*lines),
                ScrollDirection::Down => session.scroll_down(*lines),
            }
            return Ok(());
        }
    };

    let mut wait = Wait::start(trace, kind, timeout);
    let result = if kind == WaitKind::BackendOutput {
        wait_for_backend_line_starts_with(session, text, scenario, step, &mut wait)
    } else {
        wait_for_frontend_line_starts_with(
            session,
            text,
            scenario,
            step,
            &mut wait,
            capture_layout,
            layout,
        )
    };
    wait.finish(if result.is_ok() {
        WaitOutcome::Satisfied
    } else {
        WaitOutcome::TimedOut
    });
    result
}

struct Wait<'a, 'step> {
    trace: Option<&'a mut TraceStep<'step>>,
    kind: WaitKind,
    duration: Duration,
    deadline: Instant,
}

impl<'a, 'step> Wait<'a, 'step> {
    fn start(trace: Option<&'a mut TraceStep<'step>>, kind: WaitKind, duration: Duration) -> Self {
        let deadline = Instant::now() + duration;
        let mut wait = Self {
            trace,
            kind,
            duration,
            deadline,
        };
        if let Some(trace) = wait.trace.as_mut() {
            trace.event(TraceEventKind::WaitStarted { kind, duration });
        }
        wait
    }

    fn finish(self, outcome: WaitOutcome) {
        if let Some(trace) = self.trace {
            trace.event(TraceEventKind::WaitFinished {
                kind: self.kind,
                outcome,
            });
        }
    }
}

fn settle(session: &Session, duration: Duration, trace: Option<&mut TraceStep<'_>>) {
    if trace.is_none() {
        std::thread::sleep(duration);
        return;
    }
    let mut wait = Wait::start(trace, WaitKind::Settle, duration);
    while let Some(trace) = wait.trace.as_mut() {
        let now = Instant::now();
        if now >= wait.deadline {
            break;
        }
        let next = (now + SCREEN_POLL_INTERVAL).min(wait.deadline);
        session.observe_screen(|screen| trace.sample(screen, None));
        sleep_until(next);
    }
    wait.finish(WaitOutcome::Elapsed);
}

fn sleep_until(deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        std::thread::sleep(remaining);
    }
}

fn verify_screen(
    session: &Session,
    scenario: &str,
    step: &StepAst,
    capture_layout: bool,
    layout: &mut Option<ScreenLayout>,
    mut trace: Option<&mut TraceStep<'_>>,
) -> Result<Vec<String>> {
    settle(
        session,
        Duration::from_millis(step.settle_ms),
        trace.as_deref_mut(),
    );

    let mut wait = Wait::start(
        trace,
        WaitKind::ScreenExpectation,
        Duration::from_millis(step.expect_timeout_ms),
    );
    let actual = wait_for_screen(session, &step.expect, capture_layout, layout, &mut wait);
    let matches = actual == step.expect;
    wait.finish(if matches {
        WaitOutcome::Satisfied
    } else {
        WaitOutcome::TimedOut
    });
    if matches {
        Ok(actual)
    } else {
        Err(Error::ScreenMismatch {
            scenario: scenario.to_string(),
            step: step.label.clone(),
            expected: step.expect.clone(),
            actual,
        })
    }
}

fn wait_for_screen(
    session: &Session,
    expected: &[String],
    capture_layout: bool,
    layout: &mut Option<ScreenLayout>,
    wait: &mut Wait<'_, '_>,
) -> Vec<String> {
    loop {
        let mut next = None;
        let observation = session.observe_screen(|screen| {
            let actual = screen.snapshot();
            if actual == expected || Instant::now() >= wait.deadline {
                if capture_layout {
                    *layout = Some(screen.layout_from_current_text(&actual));
                }
                Some(actual)
            } else {
                if let Some(trace) = wait.trace.as_mut() {
                    next = Some(Instant::now() + SCREEN_POLL_INTERVAL);
                    trace.sample(screen, Some(actual));
                }
                None
            }
        });
        if let Some(observation) = observation {
            return observation;
        }
        if let Some(next) = next {
            sleep_until(next);
        } else {
            std::thread::sleep(SCREEN_POLL_INTERVAL);
        }
    }
}

fn wait_for_backend_line_starts_with(
    session: &Session,
    expected: &str,
    scenario: &str,
    step: &str,
    wait: &mut Wait<'_, '_>,
) -> Result<()> {
    let expected_bytes = expected.as_bytes();

    loop {
        let output = session.output();
        if output
            .split(|byte| *byte == b'\n')
            .any(|line| line.starts_with(expected_bytes))
        {
            return Ok(());
        }
        if Instant::now() >= wait.deadline {
            let tail = &output[output.len().saturating_sub(OUTPUT_ERROR_TAIL_BYTES)..];
            return Err(Error::BackendLineStartsWithTimeout {
                scenario: scenario.to_string(),
                step: step.to_string(),
                expected: expected.to_string(),
                timeout_ms: wait.duration.as_millis() as u64,
                actual: String::from_utf8_lossy(tail).into_owned(),
            });
        }
        if let Some(trace) = wait.trace.as_mut() {
            let next = Instant::now() + OUTPUT_POLL_INTERVAL;
            session.observe_screen(|screen| trace.sample(screen, None));
            sleep_until(next);
        } else {
            std::thread::sleep(OUTPUT_POLL_INTERVAL);
        }
    }
}

fn wait_for_frontend_line_starts_with(
    session: &Session,
    expected: &str,
    scenario: &str,
    step: &str,
    wait: &mut Wait<'_, '_>,
    capture_layout: bool,
    layout: &mut Option<ScreenLayout>,
) -> Result<()> {
    loop {
        let mut next = None;
        let observation = session.observe_screen(|screen| {
            let lines = screen.snapshot();
            if lines.iter().any(|line| line.starts_with(expected)) {
                if let Some(trace) = wait.trace.as_mut() {
                    trace.sample(screen, Some(lines));
                }
                Some(Ok(()))
            } else if Instant::now() >= wait.deadline {
                if capture_layout {
                    *layout = Some(screen.layout_from_current_text(&lines));
                }
                Some(Err(lines))
            } else {
                if let Some(trace) = wait.trace.as_mut() {
                    next = Some(Instant::now() + OUTPUT_POLL_INTERVAL);
                    trace.sample(screen, Some(lines));
                }
                None
            }
        });
        match observation {
            Some(Ok(())) => return Ok(()),
            Some(Err(lines)) => {
                return Err(Error::FrontendLineStartsWithTimeout {
                    scenario: scenario.to_string(),
                    step: step.to_string(),
                    expected: expected.to_string(),
                    timeout_ms: wait.duration.as_millis() as u64,
                    actual: lines,
                });
            }
            None => match next {
                Some(next) => sleep_until(next),
                None => std::thread::sleep(OUTPUT_POLL_INTERVAL),
            },
        }
    }
}

fn scenario_command(scenario: &ScenarioAst, working_dir: Option<&Path>) -> Result<CommandBuilder> {
    let command = &scenario.command;
    let program = if working_dir.is_none() && command.starts_with("CARGO_BIN_EXE_") {
        resolve_cargo_binary(command)?
    } else {
        command.as_str().into()
    };

    let mut builder = CommandBuilder::new(program);
    if let Some(path) = working_dir {
        builder.cwd(path);
    }
    for arg in &scenario.args {
        builder.arg(arg);
    }
    for (name, value) in &scenario.env {
        builder.env(name, value);
    }
    Ok(builder)
}

fn resolve_cargo_binary(variable: &str) -> Result<std::ffi::OsString> {
    if let Some(path) = std::env::var_os(variable) {
        return Ok(path);
    }

    let binary_name = variable
        .strip_prefix("CARGO_BIN_EXE_")
        .expect("caller should pass a Cargo binary variable");
    if let Ok(test_executable) = std::env::current_exe()
        && let Some(test_directory) = test_executable.parent()
    {
        let profile_directory = if test_directory
            .file_name()
            .is_some_and(|name| name == "deps")
        {
            test_directory.parent()
        } else {
            Some(test_directory)
        };
        if let Some(profile_directory) = profile_directory {
            let candidate =
                profile_directory.join(format!("{binary_name}{}", std::env::consts::EXE_SUFFIX));
            if candidate.is_file() {
                return Ok(candidate.into_os_string());
            }
        }
    }

    Err(Error::CargoBinaryNotFound {
        name: variable.to_string(),
    })
}

fn write_input(session: &Session, input: &InputAst) -> Result<()> {
    match input {
        InputAst::Text(text) => session.write_input(text.as_bytes()),
        InputAst::Key { key, count } => {
            let sequence = key_sequence(*key);
            let mut input = Vec::with_capacity(sequence.len() * usize::from(*count));
            for _ in 0..*count {
                input.extend_from_slice(sequence);
            }
            session.write_input(&input)
        }
    }
}

fn key_sequence(key: KeyAst) -> &'static [u8] {
    match key {
        KeyAst::Left => b"\x1b[D",
        KeyAst::Right => b"\x1b[C",
        KeyAst::Up => b"\x1b[A",
        KeyAst::Down => b"\x1b[B",
        KeyAst::Enter => b"\r",
        KeyAst::Backspace => b"\x7f",
        KeyAst::Tab => b"\t",
        KeyAst::Escape => b"\x1b",
    }
}

impl Scenario {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            steps: Vec::new(),
        }
    }

    /// Add a step to the scenario with the given label, settle duration, and action.
    pub fn step<F, S>(mut self, label: S, settle: Duration, action: F) -> Self
    where
        F: Fn(&mut Session) -> ActionResult + Send + Sync + 'static,
        S: Into<String>,
    {
        self.steps.push(Step {
            label: label.into(),
            settle,
            action: Arc::new(action),
        });
        self
    }

    /// Run the scenario by executing each step's action on the provided session,
    /// waiting for the specified settle duration after each step, and recording the screen state.
    pub fn run(&self, session: &mut Session) -> Result<Run> {
        let mut records = Vec::with_capacity(self.steps.len());

        for step in &self.steps {
            (step.action)(session).map_err(|source| Error::ScenarioAction { source })?;
            std::thread::sleep(step.settle);

            records.push(Record {
                label: step.label.clone(),
                screen: session.screen_snapshot(),
            });
        }

        Ok(Run { records })
    }
}
