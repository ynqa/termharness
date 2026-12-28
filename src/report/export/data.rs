use std::{borrow::Cow, collections::HashMap, ops::Range, time::Duration};

use serde::Serialize;
use unicode_width::UnicodeWidthStr;

use crate::{
    error::Error,
    report::{
        ActionReport, NotRunReason, ScenarioOutcome, ScreenObservation, StepFailure, StepOutcome,
        diff::{self, CoordinateUnavailable, Coordinates, RowDiff, RowDiffKind},
        suite::{CaseReport, OutcomeCounts, SuiteError, SuiteReport},
        trace::{ActionOutcome, FrameReference, TraceEvent, TraceEventKind, WaitKind, WaitOutcome},
    },
    scenario::{
        ast::{ActionAst, InputAst, KeyAst, ScrollDirection},
        parser,
    },
    screen::{CellSpan, ScreenLayout},
};

#[derive(Serialize)]
pub(super) struct Report<'a> {
    schema_version: u32,
    status: Status,
    exit_code: u8,
    counts: Counts,
    diagnostics: Vec<Diagnostic<'a>>,
    cases: Vec<Case<'a>>,
    screen_rows: Vec<ScreenRow<'a>>,
}

#[derive(Serialize)]
struct Counts {
    cases: OutcomeCountsDto,
    steps: OutcomeCountsDto,
    steps_not_run: usize,
}

#[derive(Serialize)]
struct OutcomeCountsDto {
    passed: usize,
    failed: usize,
    errors: usize,
}

impl From<OutcomeCounts> for OutcomeCountsDto {
    fn from(value: OutcomeCounts) -> Self {
        let OutcomeCounts {
            passed,
            failed,
            errors,
        } = value;
        Self {
            passed,
            failed,
            errors,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Pass,
    Fail,
    Error,
    NotRun,
}

impl From<ScenarioOutcome> for Status {
    fn from(outcome: ScenarioOutcome) -> Self {
        match outcome {
            ScenarioOutcome::Passed => Self::Pass,
            ScenarioOutcome::Failed => Self::Fail,
            ScenarioOutcome::Error => Self::Error,
        }
    }
}

impl From<StepOutcome> for Status {
    fn from(outcome: StepOutcome) -> Self {
        match outcome {
            StepOutcome::Passed => Self::Pass,
            StepOutcome::Failed(_) => Self::Fail,
            StepOutcome::Error => Self::Error,
            StepOutcome::NotRun(_) => Self::NotRun,
        }
    }
}

#[derive(Serialize)]
struct Diagnostic<'a> {
    phase: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<Cow<'a, str>>,
}

impl Diagnostic<'_> {
    fn new(phase: &'static str, message: String) -> Self {
        Self {
            phase,
            message,
            line: None,
            step_index: None,
            path: None,
        }
    }
}

#[derive(Serialize)]
struct Case<'a> {
    source: Cow<'a, str>,
    status: Status,
    scenario: Option<Scenario<'a>>,
    elapsed_ms: Option<f64>,
    diagnostics: Vec<Diagnostic<'a>>,
    steps: Vec<Step<'a>>,
    trace: Option<Trace>,
}

#[derive(Serialize)]
struct Scenario<'a> {
    name: &'a str,
    command: &'a str,
    args: &'a [String],
    env: &'a [(String, String)],
    rows: usize,
    columns: usize,
    cursor_row: usize,
    cursor_column: usize,
}

#[derive(Serialize)]
struct Step<'a> {
    index: usize,
    label: &'a str,
    source_line: Option<usize>,
    expect_line: Option<usize>,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_run: Option<Skip>,
    elapsed_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_action_index: Option<usize>,
    actions: Vec<Action<'a>>,
    expected: Screen,
    actual: Option<Screen>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    differences: Vec<Difference>,
    events: Vec<Event>,
}

#[derive(Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum Skip {
    StartupError,
    PreviousStep { step_index: usize },
}

#[derive(Serialize)]
struct Action<'a> {
    index: usize,
    source_line: Option<usize>,
    elapsed_ms: f64,
    operation: Operation<'a>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Operation<'a> {
    InputText { text: &'a str },
    InputKey { key: &'static str, count: u16 },
    Paste { text: &'a str },
    WaitForBackend { prefix: &'a str, timeout_ms: u64 },
    WaitForFrontend { prefix: &'a str, timeout_ms: u64 },
    Resize { rows: usize, columns: usize },
    Scroll { direction: &'static str, lines: u16 },
}

#[derive(Serialize)]
struct Screen {
    columns: usize,
    /// Indices into the report's shared screen_rows table, in viewport order.
    rows: Vec<usize>,
}

#[derive(PartialEq, Eq, Serialize)]
struct ScreenRow<'a> {
    text: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    glyphs: Vec<Glyph>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uncertainty: Option<&'static str>,
}

// [column, cell width, UTF-16 length]. Unlisted cells contain one ASCII character.
type Glyph = (usize, usize, usize);

#[derive(Default)]
struct ScreenRows<'a> {
    rows: Vec<ScreenRow<'a>>,
    by_text: HashMap<&'a str, Vec<usize>>,
}

#[derive(Serialize)]
struct Difference {
    row: usize,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    uncertainty: Option<&'static str>,
    changes: Vec<Change>,
}

#[derive(Serialize)]
struct Change {
    columns: Range<usize>,
    expected_bytes: Range<usize>,
    actual_bytes: Range<usize>,
}

#[derive(Serialize)]
struct Trace {
    screen_sample_interval_ms: f64,
    wait_sample_interval_ms: f64,
    max_intermediate_frames: usize,
    max_history_bytes: usize,
    intermediate_frames: usize,
    dropped_frames: usize,
}

#[derive(Serialize)]
struct Event {
    sequence: usize,
    elapsed_ms: f64,
    action_index: Option<usize>,
    #[serde(flatten)]
    event: EventKind,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EventKind {
    StepStarted,
    ActionAttempted,
    ActionFinished {
        outcome: &'static str,
    },
    WaitStarted {
        wait: &'static str,
        duration_ms: f64,
    },
    WaitFinished {
        wait: &'static str,
        outcome: &'static str,
    },
    ScreenObserved {
        screen: Screen,
    },
    ResultObserved,
    StepFinished {
        status: Status,
    },
}

impl<'a> Report<'a> {
    pub(super) fn new(suite: &'a SuiteReport) -> Self {
        let counts = suite.counts();
        let exit_code = suite.exit_code();
        let mut screen_rows = ScreenRows::default();
        let cases = suite
            .cases
            .iter()
            .map(|case| Case::new(case, &mut screen_rows))
            .collect();
        Self {
            schema_version: 1,
            status: match exit_code {
                0 => Status::Pass,
                1 => Status::Fail,
                _ => Status::Error,
            },
            exit_code,
            counts: Counts {
                cases: counts.cases.into(),
                steps: counts.steps.into(),
                steps_not_run: counts.steps_not_run,
            },
            diagnostics: suite
                .errors
                .iter()
                .map(|error| {
                    let (phase, path) = match error {
                        SuiteError::Discovery { path, .. } => ("discovery", Some(path)),
                        SuiteError::WorkingDirectory(_) | SuiteError::NoTargets => {
                            ("discovery", None)
                        }
                        SuiteError::Save { path, .. } => ("save", Some(path)),
                    };
                    let mut diagnostic = Diagnostic::new(phase, error.to_string());
                    diagnostic.path = path.map(|path| path.to_string_lossy());
                    diagnostic
                })
                .collect(),
            cases,
            screen_rows: screen_rows.rows,
        }
    }
}

impl<'a> Case<'a> {
    fn new(case: &'a CaseReport, rows: &mut ScreenRows<'a>) -> Self {
        let mut entry = Self {
            source: case.source_path.to_string_lossy(),
            status: case.outcome().into(),
            scenario: None,
            elapsed_ms: None,
            diagnostics: Vec::new(),
            steps: Vec::new(),
            trace: None,
        };
        let report = match &case.result {
            Ok(report) => report,
            Err(error) => {
                entry
                    .diagnostics
                    .push(Diagnostic::new("load", error.to_string()));
                return entry;
            }
        };
        entry.elapsed_ms = Some(millis(report.elapsed));
        entry.scenario = report.scenario.as_ref().map(|scenario| Scenario {
            name: &scenario.name,
            command: &scenario.command,
            args: &scenario.args,
            env: &scenario.env,
            rows: scenario.terminal.rows,
            columns: scenario.terminal.cols,
            cursor_row: scenario.cursor.row,
            cursor_column: scenario.cursor.col,
        });
        if let Some(error) = report.execution_error() {
            let stopped = report
                .steps
                .iter()
                .find(|step| matches!(step.outcome, StepOutcome::Failed(_) | StepOutcome::Error));
            let diagnostic = match error {
                Error::ScenarioParse(parser::Error::Parse { line, .. }) => {
                    let mut diagnostic = Diagnostic::new("parse", error.to_string());
                    diagnostic.line = Some(*line);
                    diagnostic
                }
                _ if stopped.is_none() => Diagnostic::new("startup", error.to_string()),
                _ => {
                    let message = match error {
                        Error::ScreenMismatch { .. } => {
                            "Screen did not match the expected viewport.".into()
                        }
                        _ => error.to_string(),
                    };
                    let mut diagnostic = Diagnostic::new("execution", message);
                    if let Some(step) = stopped {
                        diagnostic.step_index = Some(step.index);
                        diagnostic.line = step
                            .failed_action()
                            .and_then(|action| action.source_line)
                            .or(step.expect_line);
                    }
                    diagnostic
                }
            };
            entry.diagnostics.push(diagnostic);
        }
        if let Some(error) = report.cleanup_error() {
            entry
                .diagnostics
                .push(Diagnostic::new("cleanup", error.to_string()));
        }
        entry.steps = report
            .steps
            .iter()
            .map(|step| {
                let (failure, not_run) = match step.outcome {
                    StepOutcome::Failed(failure) => (
                        Some(match failure {
                            StepFailure::ScreenMismatch => "screen_mismatch",
                            StepFailure::BackendWaitTimeout => "backend_wait_timeout",
                            StepFailure::FrontendWaitTimeout => "frontend_wait_timeout",
                        }),
                        None,
                    ),
                    StepOutcome::NotRun(reason) => (
                        None,
                        Some(match reason {
                            NotRunReason::StartupError => Skip::StartupError,
                            NotRunReason::PreviousStep { index } => {
                                Skip::PreviousStep { step_index: index }
                            }
                        }),
                    ),
                    _ => (None, None),
                };
                Step {
                    index: step.index,
                    label: &step.label,
                    source_line: step.source_line,
                    expect_line: step.expect_line,
                    status: step.outcome.into(),
                    failure,
                    not_run,
                    elapsed_ms: step.elapsed.map(millis),
                    failed_action_index: step.failed_action().map(|action| action.index),
                    actions: step.actions.iter().map(Action::from).collect(),
                    expected: rows.expected(&step.expected),
                    actual: step
                        .actual
                        .as_ref()
                        .map(|screen| rows.actual(screen, step.actual_layout())),
                    differences: step
                        .screen_diff()
                        .into_iter()
                        .flat_map(|diff| &diff.rows)
                        .map(Difference::from)
                        .collect(),
                    events: Vec::new(),
                }
            })
            .collect();
        if let Some(trace) = report.trace() {
            let options = trace.options();
            entry.trace = Some(Trace {
                screen_sample_interval_ms: millis(
                    crate::report::trace::ExecutionTrace::SCREEN_SAMPLE_INTERVAL,
                ),
                wait_sample_interval_ms: millis(
                    crate::report::trace::ExecutionTrace::WAIT_SAMPLE_INTERVAL,
                ),
                max_intermediate_frames: options.max_intermediate_frames,
                max_history_bytes: options.max_history_bytes,
                intermediate_frames: trace.intermediate_frames(),
                dropped_frames: trace.dropped_frames(),
            });
            for event in trace.events() {
                entry.steps[event.step_index]
                    .events
                    .push(Event::new(event, rows));
            }
        }
        entry
    }
}

impl<'a> From<&'a ActionReport> for Action<'a> {
    fn from(action: &'a ActionReport) -> Self {
        let operation = match &action.action {
            ActionAst::Input(InputAst::Text(text)) => Operation::InputText { text },
            ActionAst::Input(InputAst::Key { key, count }) => Operation::InputKey {
                key: match key {
                    KeyAst::Left => "Left",
                    KeyAst::Right => "Right",
                    KeyAst::Up => "Up",
                    KeyAst::Down => "Down",
                    KeyAst::Enter => "Enter",
                    KeyAst::Backspace => "Backspace",
                    KeyAst::Tab => "Tab",
                    KeyAst::Escape => "Escape",
                },
                count: *count,
            },
            ActionAst::Paste(text) => Operation::Paste { text },
            ActionAst::WaitBackendLineStartsWith { text, timeout_ms } => {
                Operation::WaitForBackend {
                    prefix: text,
                    timeout_ms: *timeout_ms,
                }
            }
            ActionAst::WaitFrontendLineStartsWith { text, timeout_ms } => {
                Operation::WaitForFrontend {
                    prefix: text,
                    timeout_ms: *timeout_ms,
                }
            }
            ActionAst::Resize(size) => Operation::Resize {
                rows: size.rows,
                columns: size.cols,
            },
            ActionAst::Scroll { direction, lines } => Operation::Scroll {
                direction: match direction {
                    ScrollDirection::Up => "up",
                    ScrollDirection::Down => "down",
                },
                lines: *lines,
            },
        };
        Self {
            index: action.index,
            source_line: action.source_line,
            elapsed_ms: millis(action.elapsed),
            operation,
        }
    }
}

impl<'a> ScreenRows<'a> {
    fn expected(&mut self, lines: &'a [String]) -> Screen {
        Screen {
            columns: lines.first().map_or(0, |line| line.width()),
            rows: lines
                .iter()
                .map(|text| {
                    let (glyphs, uncertainty) =
                        if text.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
                            (Vec::new(), None)
                        } else {
                            match diff::literal_spans(text) {
                                Ok(spans) => (glyphs(text, spans.iter()), None),
                                Err(reason) => (Vec::new(), Some(coordinate_reason(reason))),
                            }
                        };
                    self.intern(ScreenRow {
                        text,
                        glyphs,
                        uncertainty,
                    })
                })
                .collect(),
        }
    }

    fn actual(&mut self, screen: &'a ScreenObservation, layout: Option<&ScreenLayout>) -> Screen {
        Screen {
            columns: screen.terminal.cols,
            rows: screen
                .lines
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    let (glyphs, uncertainty) =
                        match layout.and_then(|layout| layout.row_exceptions(index)) {
                            Some(spans) => (glyphs(text, spans.iter()), None),
                            None => (
                                Vec::new(),
                                Some(coordinate_reason(
                                    CoordinateUnavailable::InconsistentActualLayout,
                                )),
                            ),
                        };
                    self.intern(ScreenRow {
                        text,
                        glyphs,
                        uncertainty,
                    })
                })
                .collect(),
        }
    }

    fn intern(&mut self, row: ScreenRow<'a>) -> usize {
        let indices = self.by_text.entry(row.text).or_default();
        if let Some(&index) = indices.iter().find(|&&index| self.rows[index] == row) {
            return index;
        }
        let index = self.rows.len();
        self.rows.push(row);
        indices.push(index);
        index
    }
}

fn glyphs<'a>(text: &str, spans: impl Iterator<Item = &'a CellSpan>) -> Vec<Glyph> {
    spans
        .filter(|span| span.bytes.len() != 1 || span.columns.len() != 1)
        .map(|span| {
            (
                span.columns.start,
                span.columns.len(),
                text[span.bytes.clone()].encode_utf16().count(),
            )
        })
        .collect()
}

impl From<&RowDiff> for Difference {
    fn from(row: &RowDiff) -> Self {
        let (uncertainty, changes) = match &row.coordinates {
            Coordinates::Exact(changes) => (
                None,
                changes
                    .iter()
                    .map(|change| Change {
                        columns: change.columns.clone(),
                        expected_bytes: change.expected_bytes.clone(),
                        actual_bytes: change.actual_bytes.clone(),
                    })
                    .collect(),
            ),
            Coordinates::Unavailable(reason) => (Some(coordinate_reason(*reason)), Vec::new()),
        };
        Self {
            row: row.row,
            kind: match row.kind {
                RowDiffKind::Changed => "changed",
                RowDiffKind::Missing => "missing",
                RowDiffKind::Extra => "extra",
            },
            uncertainty,
            changes,
        }
    }
}

fn coordinate_reason(reason: CoordinateUnavailable) -> &'static str {
    match reason {
        CoordinateUnavailable::ExpectedControl => "expected_control",
        CoordinateUnavailable::ExpectedLeadingZeroWidth => "expected_leading_zero_width",
        CoordinateUnavailable::ExpectedWidthMismatch => "expected_width_mismatch",
        CoordinateUnavailable::InconsistentActualLayout => "inconsistent_actual_layout",
    }
}

impl Event {
    fn new<'a>(event: &'a TraceEvent, rows: &mut ScreenRows<'a>) -> Self {
        let kind = match &event.kind {
            TraceEventKind::StepStarted => EventKind::StepStarted,
            TraceEventKind::ActionAttempted => EventKind::ActionAttempted,
            TraceEventKind::ActionFinished(outcome) => EventKind::ActionFinished {
                outcome: match outcome {
                    ActionOutcome::InputWritten => "input_written",
                    ActionOutcome::Applied => "applied",
                    ActionOutcome::Error => "error",
                },
            },
            TraceEventKind::WaitStarted { kind, duration } => EventKind::WaitStarted {
                wait: wait_kind(*kind),
                duration_ms: millis(*duration),
            },
            TraceEventKind::WaitFinished { kind, outcome } => EventKind::WaitFinished {
                wait: wait_kind(*kind),
                outcome: match outcome {
                    WaitOutcome::Satisfied => "satisfied",
                    WaitOutcome::Elapsed => "elapsed",
                    WaitOutcome::TimedOut => "timed_out",
                },
            },
            TraceEventKind::ScreenObserved(FrameReference::Intermediate(frame)) => {
                EventKind::ScreenObserved {
                    screen: rows.actual(&frame.screen, Some(&frame.layout)),
                }
            }
            TraceEventKind::ScreenObserved(FrameReference::StepResult) => EventKind::ResultObserved,
            TraceEventKind::StepFinished(outcome) => EventKind::StepFinished {
                status: (*outcome).into(),
            },
        };
        Self {
            sequence: event.sequence,
            elapsed_ms: millis(event.elapsed),
            action_index: event.action_index,
            event: kind,
        }
    }
}

fn wait_kind(kind: WaitKind) -> &'static str {
    match kind {
        WaitKind::BackendOutput => "backend_output",
        WaitKind::FrontendScreen => "frontend_screen",
        WaitKind::Settle => "settle",
        WaitKind::ScreenExpectation => "screen_expectation",
    }
}

fn millis(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1_000.0
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{scenario::ast::TerminalAst, screen::Screen as TerminalScreen};

    #[test]
    fn model_spans_use_utf16_lengths_and_share_identical_literal_rows() {
        let mut terminal = TerminalScreen::new(1, 8);
        terminal.process("日🙂e\u{301}abc".as_bytes());
        let lines = terminal.snapshot();
        let layout = terminal.layout_from_current_text(&lines);
        let observation = ScreenObservation {
            terminal: TerminalAst { rows: 1, cols: 8 },
            lines,
        };
        let uncertain_expected = vec!["👍🏽".to_owned()];
        let mut rows = ScreenRows::default();

        assert_eq!(rows.actual(&observation, Some(&layout)).rows, [0]);
        assert_eq!(rows.expected(&observation.lines).rows, [0]);
        assert_eq!(rows.expected(&uncertain_expected).rows, [1]);
        assert_eq!(
            serde_json::to_value(&rows.rows[0]).unwrap(),
            json!({
                "text": "日🙂e\u{301}abc",
                "glyphs": [[0, 2, 1], [2, 2, 2], [4, 1, 2]],
            })
        );
        assert_eq!(rows.rows[1].uncertainty, Some("expected_width_mismatch"));
    }
}
