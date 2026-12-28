//! Results of executing a scenario with screen expectations.

use std::{path::PathBuf, time::Duration};

use crate::{
    error::{Error, Result},
    scenario::ast::{ActionAst, CursorAst, TerminalAst},
    screen::ScreenLayout,
};

#[cfg(feature = "cli")]
pub mod console;
pub mod diff;
#[cfg(feature = "cli")]
pub mod export;
#[cfg(feature = "cli")]
pub mod suite;
pub mod trace;

/// Options for executing a scenario report.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReportOptions {
    /// Collect operation events and sampled viewports when enabled.
    pub trace: Option<trace::TraceOptions>,
}

/// The result of executing a scenario, with a result for each declared step.
#[derive(Debug)]
pub struct ScenarioReport {
    /// The caller-supplied path for the scenario document.
    pub source_path: Option<PathBuf>,
    /// The scenario header, available after a successful parse or when run from an AST.
    pub scenario: Option<ScenarioMetadata>,
    pub steps: Vec<StepReport>,
    /// Total elapsed time, including parsing for documents, startup, and cleanup.
    pub elapsed: Duration,
    pub(crate) completion: Completion,
    pub(crate) trace: Option<trace::ExecutionTrace>,
}

/// The command, arguments, environment overrides, and terminal settings from the scenario.
#[derive(Debug)]
pub struct ScenarioMetadata {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub terminal: TerminalAst,
    pub cursor: CursorAst,
}

/// The overall result of a scenario, including cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioOutcome {
    Passed,
    Failed,
    Error,
}

impl ScenarioReport {
    /// The operation and viewport trace, if requested.
    pub fn trace(&self) -> Option<&trace::ExecutionTrace> {
        self.trace.as_ref()
    }

    /// Derive the scenario result. A cleanup error takes precedence over a failed assertion.
    pub fn outcome(&self) -> ScenarioOutcome {
        if self.cleanup_error().is_some() {
            return ScenarioOutcome::Error;
        }
        match self.execution_error() {
            None => ScenarioOutcome::Passed,
            Some(error) if StepFailure::from_error(error).is_some() => ScenarioOutcome::Failed,
            Some(_) => ScenarioOutcome::Error,
        }
    }

    /// The original parse, startup, action, or screen comparison error.
    pub fn execution_error(&self) -> Option<&Error> {
        self.completion.execution.as_ref().err()
    }

    /// The original error from terminating the session, if any.
    pub fn cleanup_error(&self) -> Option<&Error> {
        self.completion.cleanup.as_ref().err()
    }
}

/// The actions, expectation, and viewport for one declared step.
#[derive(Debug)]
pub struct StepReport {
    /// Zero-based position in the scenario.
    pub index: usize,
    pub label: String,
    /// One-based source line of the `Step` declaration for a parsed document.
    pub source_line: Option<usize>,
    /// One-based source line of the `Expect` declaration for a parsed document.
    pub expect_line: Option<usize>,
    /// Actions attempted in order, including the action that stopped the step.
    pub actions: Vec<ActionReport>,
    /// The full viewport expected by the step.
    pub expected: Vec<String>,
    /// The viewport captured for an executed step.
    pub actual: Option<ScreenObservation>,
    /// Time spent on actions, settling, and screen comparison. Present for executed steps.
    pub elapsed: Option<Duration>,
    pub outcome: StepOutcome,
    pub(crate) screen_diff: Option<diff::ScreenDiff>,
    pub(crate) actual_layout: Option<ScreenLayout>,
}

impl StepReport {
    /// The cell layout captured with the step's actual viewport.
    pub fn actual_layout(&self) -> Option<&ScreenLayout> {
        self.actual_layout.as_ref()
    }

    /// Differences from the viewport observation that failed the screen expectation.
    pub fn screen_diff(&self) -> Option<&diff::ScreenDiff> {
        self.screen_diff.as_ref()
    }

    /// Return the attempted action that stopped this step, if an action failed.
    pub fn failed_action(&self) -> Option<&ActionReport> {
        match self.outcome {
            StepOutcome::Error
            | StepOutcome::Failed(
                StepFailure::BackendWaitTimeout | StepFailure::FrontendWaitTimeout,
            ) => self.actions.last(),
            _ => None,
        }
    }
}

/// A viewport captured at the step's result, with its dimensions at capture time.
#[derive(Debug)]
pub struct ScreenObservation {
    pub terminal: TerminalAst,
    pub lines: Vec<String>,
}

/// One action attempt in an executed step.
#[derive(Debug)]
pub struct ActionReport {
    /// Zero-based position within the step.
    pub index: usize,
    /// One-based source line of the action declaration for a parsed document.
    pub source_line: Option<usize>,
    pub action: ActionAst,
    pub elapsed: Duration,
}

/// The result of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    Passed,
    Failed(StepFailure),
    /// An action stopped execution. See [`ScenarioReport::execution_error`].
    Error,
    NotRun(NotRunReason),
}

/// A verification failure that stops the scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepFailure {
    ScreenMismatch,
    BackendWaitTimeout,
    FrontendWaitTimeout,
}

impl StepFailure {
    pub(crate) fn from_error(error: &Error) -> Option<Self> {
        match error {
            Error::ScreenMismatch { .. } => Some(Self::ScreenMismatch),
            Error::BackendLineStartsWithTimeout { .. } => Some(Self::BackendWaitTimeout),
            Error::FrontendLineStartsWithTimeout { .. } => Some(Self::FrontendWaitTimeout),
            _ => None,
        }
    }
}

/// Why a declared step did not execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRunReason {
    /// The session could not start.
    StartupError,
    /// A previous step stopped execution.
    PreviousStep {
        /// Zero-based index of the step that stopped execution.
        index: usize,
    },
}

#[derive(Debug)]
pub(crate) struct Completion {
    pub(crate) execution: Result<()>,
    pub(crate) cleanup: Result<()>,
}

impl Completion {
    pub(crate) fn into_legacy_result(self) -> Result<()> {
        self.execution.and(self.cleanup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_error_changes_the_outcome_and_preserves_the_execution_error() {
        let report = ScenarioReport {
            source_path: None,
            scenario: None,
            steps: Vec::new(),
            elapsed: Duration::ZERO,
            trace: None,
            completion: Completion {
                execution: Err(Error::ScreenMismatch {
                    scenario: "scenario".into(),
                    step: "step".into(),
                    expected: vec!["expected".into()],
                    actual: vec!["actual".into()],
                }),
                cleanup: Err(Error::ReaderThreadPanicked),
            },
        };

        assert_eq!(report.outcome(), ScenarioOutcome::Error);
        assert!(matches!(
            report.execution_error(),
            Some(Error::ScreenMismatch { expected, actual, .. })
                if expected == &["expected"] && actual == &["actual"]
        ));
        assert!(matches!(
            report.cleanup_error(),
            Some(Error::ReaderThreadPanicked)
        ));
        assert!(matches!(
            report.completion.into_legacy_result(),
            Err(Error::ScreenMismatch { expected, actual, .. })
                if expected == ["expected"] && actual == ["actual"]
        ));
        assert!(matches!(
            Completion {
                execution: Ok(()),
                cleanup: Err(Error::ReaderThreadPanicked),
            }
            .into_legacy_result(),
            Err(Error::ReaderThreadPanicked)
        ));
    }
}
