use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use portable_pty::CommandBuilder;

use crate::{
    error::{Error, Result},
    report::{
        ActionReport, Completion, NotRunReason, ScenarioMetadata, ScenarioReport,
        ScreenObservation, StepFailure, StepOutcome, StepReport, diff::ScreenDiff,
    },
    scenario::ast::{ActionAst, InputAst, KeyAst, ScenarioAst, ScrollDirection, StepAst},
    screen::ScreenSnapshot,
    session::Session,
};

use self::parser::StepLocation;

pub mod ast;
pub mod formatter;
pub mod parser;

pub type ActionResult = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;
pub type Action = Arc<dyn Fn(&mut Session) -> ActionResult + Send + Sync>;

const SCREEN_POLL_INTERVAL: Duration = Duration::from_millis(10);
const OUTPUT_POLL_INTERVAL: Duration = Duration::from_millis(1);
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
    run_document_report_from_source(document, None, ReportOptions::default())
}

/// Execute the supplied document and attach its source path to the report.
///
/// The path identifies the document. This function reads the document from the supplied string.
pub fn run_document_report_with_source(
    document: &str,
    source_path: impl AsRef<Path>,
) -> ScenarioReport {
    run_document_report_from_source(
        document,
        Some(source_path.as_ref()),
        ReportOptions::default(),
    )
}

/// Execute a parsed scenario and report its step results and errors.
pub fn run_ast_report(scenario: &ScenarioAst) -> ScenarioReport {
    execute_report(
        scenario,
        None,
        None,
        Instant::now(),
        ReportOptions::default(),
    )
}

#[cfg(feature = "cli")]
pub(crate) fn run_document_report_for_cli(
    document: &str,
    source_path: &Path,
    working_dir: &Path,
    step_started: &mut dyn FnMut(usize, &str),
) -> ScenarioReport {
    run_document_report_from_source(
        document,
        Some(source_path),
        ReportOptions {
            working_dir: Some(working_dir),
            step_started: Some(step_started),
        },
    )
}

type StepStartedCallback<'a> = &'a mut dyn FnMut(usize, &str);

#[derive(Default)]
struct ReportOptions<'a> {
    working_dir: Option<&'a Path>,
    step_started: Option<StepStartedCallback<'a>>,
}

fn run_document_report_from_source(
    document: &str,
    source_path: Option<&Path>,
    options: ReportOptions<'_>,
) -> ScenarioReport {
    let started = Instant::now();
    match parser::parse_with_locations(document) {
        Ok((scenario, locations)) => {
            execute_report(&scenario, source_path, Some(&locations), started, options)
        }
        Err(error) => ScenarioReport {
            source_path: source_path.map(Path::to_path_buf),
            scenario: None,
            steps: Vec::new(),
            elapsed: started.elapsed(),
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
    options: ReportOptions<'_>,
) -> ScenarioReport {
    let mut steps = Vec::with_capacity(scenario.steps.len());
    let completion = execute(
        scenario,
        ExecutionOutput::Report {
            steps: &mut steps,
            locations,
            step_started: options.step_started,
        },
        options.working_dir,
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
    }
}

enum ExecutionOutput<'a, 'progress> {
    Records(&'a mut Vec<Record>),
    Report {
        steps: &'a mut Vec<StepReport>,
        locations: Option<&'a [StepLocation]>,
        step_started: Option<StepStartedCallback<'progress>>,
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
    let mut terminal = scenario.terminal;

    for (index, step) in scenario.steps.iter().enumerate() {
        let (started, location) = match output {
            ExecutionOutput::Records(_) => (None, None),
            ExecutionOutput::Report {
                locations,
                step_started,
                ..
            } => {
                if let Some(notify) = step_started {
                    notify(index, &step.label);
                }
                (
                    Some(Instant::now()),
                    locations.map(|locations| &locations[index]),
                )
            }
        };
        let mut actions = Vec::new();
        let action_result =
            step.actions
                .iter()
                .enumerate()
                .try_for_each(|(action_index, action)| {
                    let action_started = started.map(|_| Instant::now());
                    let result = execute_action(session, action, &scenario.name, &step.label);
                    if let Some(action_started) = action_started {
                        actions.push(ActionReport {
                            index: action_index,
                            source_line: location
                                .map(|location| location.action_lines[action_index]),
                            elapsed: action_started.elapsed(),
                            action: action.clone(),
                        });
                        if let (ActionAst::Resize(size), Ok(())) = (action, &result) {
                            terminal = *size;
                        }
                    }
                    result
                });
        let (result, screen_diff) = match action_result {
            Ok(()) => verify_screen(session, &scenario.name, step, started.is_some()),
            Err(error) => (Err(error), None),
        };

        match output {
            ExecutionOutput::Records(records) => {
                let screen = result?;
                records.push(Record {
                    label: step.label.clone(),
                    screen,
                });
            }
            ExecutionOutput::Report { steps, .. } => {
                let (lines, outcome, error) = match result {
                    Ok(lines) => (lines, StepOutcome::Passed, None),
                    Err(error) => {
                        let lines = match &error {
                            Error::ScreenMismatch { actual, .. }
                            | Error::FrontendLineStartsWithTimeout { actual, .. } => actual.clone(),
                            _ => session.screen_snapshot(),
                        };
                        let outcome = StepFailure::from_error(&error)
                            .map_or(StepOutcome::Error, StepOutcome::Failed);
                        (lines, outcome, Some(error))
                    }
                };
                let elapsed = started.expect("report timing should be enabled").elapsed();
                let mut report = step_report(index, step, location, outcome);
                report.actions = actions;
                report.actual = Some(ScreenObservation { terminal, lines });
                report.elapsed = Some(elapsed);
                report.screen_diff = screen_diff;
                steps.push(report);

                if let Some(error) = error {
                    output.skip_remaining(scenario, NotRunReason::PreviousStep { index });
                    return Err(error);
                }
            }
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
    }
}

fn execute_action(
    session: &mut Session,
    action: &ActionAst,
    scenario: &str,
    step: &str,
) -> Result<()> {
    match action {
        ActionAst::Input(input) => write_input(session, input),
        ActionAst::Paste(text) => {
            session.write_input(format!("\x1b[200~{text}\x1b[201~").as_bytes())
        }
        ActionAst::WaitBackendLineStartsWith { text, timeout_ms } => {
            wait_for_backend_line_starts_with(
                session,
                text,
                Duration::from_millis(*timeout_ms),
                scenario,
                step,
            )
        }
        ActionAst::WaitFrontendLineStartsWith { text, timeout_ms } => {
            wait_for_frontend_line_starts_with(
                session,
                text,
                Duration::from_millis(*timeout_ms),
                scenario,
                step,
            )
        }
        ActionAst::Resize(size) => session.resize(size.rows, size.cols),
        ActionAst::Scroll { direction, lines } => {
            match direction {
                ScrollDirection::Up => session.scroll_up(*lines),
                ScrollDirection::Down => session.scroll_down(*lines),
            }
            Ok(())
        }
    }
}

fn verify_screen(
    session: &Session,
    scenario: &str,
    step: &StepAst,
    report_diff: bool,
) -> (Result<Vec<String>>, Option<ScreenDiff>) {
    std::thread::sleep(Duration::from_millis(step.settle_ms));

    let observation = wait_for_screen(
        session,
        &step.expect,
        Duration::from_millis(step.expect_timeout_ms),
        report_diff,
    );
    let (actual, screen_diff) = match observation {
        ExpectationObservation::Text(actual) => (actual, None),
        ExpectationObservation::MismatchWithLayout(snapshot) => {
            let diff = ScreenDiff::between(&step.expect, &snapshot);
            (snapshot.into_lines(), Some(diff))
        }
    };
    let result = if actual == step.expect {
        Ok(actual)
    } else {
        Err(Error::ScreenMismatch {
            scenario: scenario.to_string(),
            step: step.label.clone(),
            expected: step.expect.clone(),
            actual,
        })
    };

    (result, screen_diff)
}

enum ExpectationObservation {
    Text(Vec<String>),
    MismatchWithLayout(ScreenSnapshot),
}

fn wait_for_screen(
    session: &Session,
    expected: &[String],
    timeout: Duration,
    report_diff: bool,
) -> ExpectationObservation {
    let deadline = Instant::now() + timeout;
    loop {
        let observation = session.observe_screen(|screen| {
            let actual = screen.snapshot();
            if actual == expected {
                Some(ExpectationObservation::Text(actual))
            } else if Instant::now() < deadline {
                None
            } else if report_diff {
                Some(ExpectationObservation::MismatchWithLayout(
                    screen.snapshot_with_layout_from_current_text(actual),
                ))
            } else {
                Some(ExpectationObservation::Text(actual))
            }
        });
        if let Some(observation) = observation {
            return observation;
        }
        std::thread::sleep(SCREEN_POLL_INTERVAL);
    }
}

fn wait_for_backend_line_starts_with(
    session: &Session,
    expected: &str,
    timeout: Duration,
    scenario: &str,
    step: &str,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let expected_bytes = expected.as_bytes();

    loop {
        let output = session.output();
        if output
            .split(|byte| *byte == b'\n')
            .any(|line| line.starts_with(expected_bytes))
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let tail = &output[output.len().saturating_sub(OUTPUT_ERROR_TAIL_BYTES)..];
            return Err(Error::BackendLineStartsWithTimeout {
                scenario: scenario.to_string(),
                step: step.to_string(),
                expected: expected.to_string(),
                timeout_ms: timeout.as_millis() as u64,
                actual: String::from_utf8_lossy(tail).into_owned(),
            });
        }
        std::thread::sleep(OUTPUT_POLL_INTERVAL);
    }
}

fn wait_for_frontend_line_starts_with(
    session: &Session,
    expected: &str,
    timeout: Duration,
    scenario: &str,
    step: &str,
) -> Result<()> {
    let deadline = Instant::now() + timeout;

    loop {
        let screen = session.screen_snapshot();
        if screen.iter().any(|line| line.starts_with(expected)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::FrontendLineStartsWithTimeout {
                scenario: scenario.to_string(),
                step: step.to_string(),
                expected: expected.to_string(),
                timeout_ms: timeout.as_millis() as u64,
                actual: screen,
            });
        }
        std::thread::sleep(OUTPUT_POLL_INTERVAL);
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
