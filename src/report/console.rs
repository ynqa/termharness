//! Plain-text and color terminal output for suite reports.

use std::{
    borrow::Cow,
    io::{self, Write},
    path::Path,
};

use crate::{error::Error, runner::StepStarted};

use super::{
    NotRunReason, ScenarioOutcome, StepOutcome, StepReport,
    diff::{CoordinateUnavailable, Coordinates, RowDiffKind},
    suite::SuiteReport,
};

/// Print a step start notification and flush it before execution continues.
pub fn write_progress(mut output: impl Write, step: StepStarted<'_>) -> io::Result<()> {
    writeln!(
        output,
        "RUN {} step {} {}",
        escaped(&step.source.to_string_lossy()),
        step.index + 1,
        escaped(step.label),
    )?;
    output.flush()
}

/// Write the verdicts, diagnostics, and derived counts for a completed suite.
pub fn write_report(mut output: impl Write, suite: &SuiteReport, color: bool) -> io::Result<()> {
    for case in &suite.cases {
        let status = match case.outcome() {
            ScenarioOutcome::Passed => Status::Pass,
            ScenarioOutcome::Failed => Status::Fail,
            ScenarioOutcome::Error => Status::Error,
        };
        let source = case.source_path.to_string_lossy();
        let source = escaped(&source);
        match &case.result {
            Ok(report) => {
                if let Some(scenario) = &report.scenario {
                    writeln!(
                        output,
                        "{} {} ({source})",
                        status.text(color),
                        escaped(&scenario.name)
                    )?;
                } else {
                    writeln!(output, "{} {source}", status.text(color))?;
                }
                for step in &report.steps {
                    write_step(&mut output, &case.source_path, step, color)?;
                }
                if let Some(error) = report.execution_error()
                    && !matches!(error, Error::ScreenMismatch { .. })
                {
                    writeln!(output, "    {}", escaped(&error.to_string()))?;
                }
                if let Some(error) = report.cleanup_error() {
                    writeln!(output, "    Cleanup error: {}", escaped(&error.to_string()))?;
                }
            }
            Err(error) => writeln!(
                output,
                "{} {source}: could not load scenario: {}",
                status.text(color),
                escaped(&error.to_string()),
            )?,
        }
    }
    for error in &suite.errors {
        writeln!(
            output,
            "{} {}",
            Status::Error.text(color),
            escaped(&error.to_string()),
        )?;
    }
    let counts = suite.counts();
    writeln!(
        output,
        "Screen verification compares viewport text exactly.",
    )?;
    writeln!(
        output,
        "Cases: {} passed, {} failed, {} errors",
        counts.cases.passed, counts.cases.failed, counts.cases.errors,
    )?;
    write!(
        output,
        "Steps: {} passed, {} failed, {} errors, {} not run",
        counts.steps.passed, counts.steps.failed, counts.steps.errors, counts.steps_not_run,
    )?;
    if !suite.errors.is_empty() {
        write!(output, " | Suite errors: {}", suite.errors.len())?;
    }
    writeln!(output)
}

fn write_step(
    output: &mut impl Write,
    source: &Path,
    step: &StepReport,
    color: bool,
) -> io::Result<()> {
    let status = match step.outcome {
        StepOutcome::Passed => Status::Pass,
        StepOutcome::Failed(_) => Status::Fail,
        StepOutcome::Error => Status::Error,
        StepOutcome::NotRun(_) => Status::NotRun,
    };
    write!(
        output,
        "  {} step {} {}",
        status.text(color),
        step.index + 1,
        escaped(&step.label)
    )?;
    if let Some(line) = step.source_line {
        write!(output, " ({}:{line})", escaped(&source.to_string_lossy()))?;
    }
    match step.outcome {
        StepOutcome::NotRun(NotRunReason::StartupError) => {
            write!(output, " — application could not start")?
        }
        StepOutcome::NotRun(NotRunReason::PreviousStep { index }) => {
            write!(output, " — step {} stopped execution", index + 1)?
        }
        _ => {}
    }
    writeln!(output)?;
    if let Some(line) = step.failed_action().and_then(|action| action.source_line) {
        writeln!(output, "    Action failed at line {line}")?;
    }
    if let (Some(diff), Some(actual)) = (step.screen_diff(), &step.actual) {
        write!(output, "    Screen mismatch")?;
        if let Some(line) = step.expect_line {
            write!(output, " at expectation on line {line}")?;
        }
        writeln!(output, " (zero-based rows, end-exclusive column ranges)")?;
        for row in &diff.rows {
            write!(output, "    r{:02}", row.row)?;
            match &row.coordinates {
                Coordinates::Exact(changes) => {
                    for change in changes {
                        write!(
                            output,
                            " c{:02}..{:02}",
                            change.columns.start, change.columns.end
                        )?;
                    }
                }
                Coordinates::Unavailable(reason) => {
                    write!(
                        output,
                        " (cell coordinates unavailable: {})",
                        coordinate_reason(*reason)
                    )?;
                }
            }
            writeln!(
                output,
                " — {}",
                match row.kind {
                    RowDiffKind::Changed => "changed row",
                    RowDiffKind::Missing => "missing row",
                    RowDiffKind::Extra => "extra row",
                }
            )?;
            write_row(output, "Expected", step.expected.get(row.row))?;
            write_row(output, "Actual  ", actual.lines.get(row.row))?;
        }
    }
    Ok(())
}

fn write_row(output: &mut impl Write, side: &str, row: Option<&String>) -> io::Result<()> {
    match row {
        Some(text) => writeln!(output, "      {side} |{}|", escaped(text)),
        None => writeln!(output, "      {side} (no row)"),
    }
}

fn coordinate_reason(reason: CoordinateUnavailable) -> &'static str {
    match reason {
        CoordinateUnavailable::ExpectedControl => "control character in expected text",
        CoordinateUnavailable::ExpectedLeadingZeroWidth => {
            "expected text starts with a zero-width character"
        }
        CoordinateUnavailable::ExpectedWidthMismatch => "ambiguous display width of expected text",
        CoordinateUnavailable::InconsistentActualLayout => {
            "observed text could not be mapped to cells"
        }
    }
}

enum Status {
    Pass,
    Fail,
    Error,
    NotRun,
}

impl Status {
    fn text(self, color: bool) -> &'static str {
        match (self, color) {
            (Self::Pass, false) => "PASS",
            (Self::Fail, false) => "FAIL",
            (Self::Error, false) => "ERROR",
            (Self::NotRun, false) => "NOT RUN",
            (Self::Pass, true) => "\x1b[32mPASS\x1b[0m",
            (Self::Fail, true) => "\x1b[31mFAIL\x1b[0m",
            (Self::Error, true) => "\x1b[31mERROR\x1b[0m",
            (Self::NotRun, true) => "\x1b[33mNOT RUN\x1b[0m",
        }
    }
}

/// Escape terminal controls and Unicode characters that can reorder or break lines.
pub fn escaped(text: &str) -> Cow<'_, str> {
    let dangerous = |character: char| {
        character.is_control()
            || matches!(character, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let Some(offset) = text.find(dangerous) else {
        return Cow::Borrowed(text);
    };
    let mut safe = text[..offset].to_owned();
    for character in text[offset..].chars() {
        if dangerous(character) {
            safe.extend(character.escape_debug());
        } else {
            safe.push(character);
        }
    }
    Cow::Owned(safe)
}
