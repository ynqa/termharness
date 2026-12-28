//! Outcomes for an ordered set of scenario sources.

use std::{io, path::PathBuf};

use thiserror::Error;

use super::{ScenarioOutcome, ScenarioReport, StepOutcome};

/// The results of a suite run, in source path order.
#[derive(Debug, Default)]
pub struct SuiteReport {
    pub cases: Vec<CaseReport>,
    pub errors: Vec<SuiteError>,
}

/// A source and either its scenario report or the error that prevented loading it.
#[derive(Debug)]
pub struct CaseReport {
    pub source_path: PathBuf,
    pub result: Result<ScenarioReport, io::Error>,
}

impl CaseReport {
    /// Derive the verdict from the load result or scenario report.
    pub fn outcome(&self) -> ScenarioOutcome {
        self.result
            .as_ref()
            .map_or(ScenarioOutcome::Error, ScenarioReport::outcome)
    }
}

/// An error that applies to discovery or the suite as a whole.
#[derive(Debug, Error)]
pub enum SuiteError {
    #[error("could not determine the working directory: {0}")]
    WorkingDirectory(#[source] io::Error),
    #[error("could not discover scenarios in {}: {error}", path.display())]
    Discovery {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("no matching scenario files")]
    NoTargets,
    #[error("could not save report to {}: {error}", path.display())]
    Save {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
}

/// Counts derived from the recorded results of a suite.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SuiteCounts {
    pub cases: OutcomeCounts,
    pub steps: OutcomeCounts,
    pub steps_not_run: usize,
}

/// Counts for the three verdicts shared by cases and executed steps.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OutcomeCounts {
    pub passed: usize,
    pub failed: usize,
    pub errors: usize,
}

impl SuiteReport {
    /// Count each case and declared step by its recorded outcome.
    pub fn counts(&self) -> SuiteCounts {
        let mut counts = SuiteCounts::default();
        for case in &self.cases {
            match case.outcome() {
                ScenarioOutcome::Passed => counts.cases.passed += 1,
                ScenarioOutcome::Failed => counts.cases.failed += 1,
                ScenarioOutcome::Error => counts.cases.errors += 1,
            }
            if let Ok(report) = &case.result {
                for step in &report.steps {
                    match step.outcome {
                        StepOutcome::Passed => counts.steps.passed += 1,
                        StepOutcome::Failed(_) => counts.steps.failed += 1,
                        StepOutcome::Error => counts.steps.errors += 1,
                        StepOutcome::NotRun(_) => counts.steps_not_run += 1,
                    }
                }
            }
        }
        counts
    }

    /// Return 0 for success, 1 for verification failures, or 2 for any error.
    pub fn exit_code(&self) -> u8 {
        let counts = self.counts();
        if self.cases.is_empty() || !self.errors.is_empty() || counts.cases.errors > 0 {
            2
        } else if counts.cases.failed > 0 {
            1
        } else {
            0
        }
    }
}
