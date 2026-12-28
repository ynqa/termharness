use std::path::Path;

use indoc::indoc;
use termharness::{
    error::Error,
    report::{NotRunReason, ScenarioOutcome, StepFailure, StepOutcome},
    scenario::{
        self,
        ast::{ActionAst, CursorAst, ScenarioAst, StepAst, TerminalAst},
        parser,
    },
};

const PARTIAL: &str = include_str!("fixtures/report-partial.th");

#[test]
fn ast_reports_a_successful_pty_run_without_document_locations() {
    let ast = ScenarioAst {
        name: "success".into(),
        command: "/bin/sh".into(),
        args: vec!["-c".into(), "printf 'ready'; read line".into()],
        env: vec![],
        terminal: TerminalAst { rows: 2, cols: 8 },
        cursor: CursorAst { row: 1, col: 1 },
        steps: vec![StepAst {
            label: "show readiness".into(),
            actions: vec![ActionAst::WaitFrontendLineStartsWith {
                text: "ready".into(),
                timeout_ms: 2_000,
            }],
            settle_ms: 0,
            expect_timeout_ms: 0,
            expect: vec!["ready   ".into(), "        ".into()],
        }],
    };

    let report = scenario::run_ast_report(&ast);
    assert_eq!(report.outcome(), ScenarioOutcome::Passed);
    assert!(report.execution_error().is_none());
    assert!(report.cleanup_error().is_none());
    assert!(report.source_path.is_none());
    let [step] = report.steps.as_slice() else {
        panic!("expected one step");
    };
    assert_eq!(step.outcome, StepOutcome::Passed);
    assert_eq!(step.index, 0);
    assert_eq!(step.label, "show readiness");
    assert!(step.source_line.is_none());
    assert!(step.expect_line.is_none());
    assert_eq!(step.actions.len(), 1);
    assert!(step.actions[0].source_line.is_none());
    assert!(step.failed_action().is_none());
    let actual = step.actual.as_ref().unwrap();
    assert_eq!(actual.terminal, TerminalAst { rows: 2, cols: 8 });
    assert_eq!(actual.lines, ["ready   ", "        "]);
    assert_eq!(actual.lines, step.expected);
    assert!(step.actions[0].elapsed <= step.elapsed.unwrap());
    assert!(step.elapsed.unwrap() <= report.elapsed);

    let run = scenario::run_ast(&ast).unwrap();
    assert_eq!(run.records.len(), 1);
    assert_eq!(run.records[0].label, step.label);
    assert_eq!(run.records[0].screen, actual.lines);
}

#[test]
fn keeps_passed_failed_and_skipped_steps_with_source_lines_and_observed_size() {
    let source = Path::new("fixtures/report-partial.th");
    let report = scenario::run_document_report_with_source(PARTIAL, source);
    assert_eq!(report.source_path.as_deref(), Some(source));
    assert_eq!(report.outcome(), ScenarioOutcome::Failed);
    assert!(report.cleanup_error().is_none());
    let metadata = report.scenario.as_ref().unwrap();
    assert_eq!(metadata.name, "partial result");
    assert_eq!(metadata.command, "/bin/sh");
    assert_eq!(metadata.args, ["-c", "printf 'ready'; read line"]);
    assert_eq!(
        metadata.env,
        [("TERMHARNESS_REPORT_MODE".into(), "fixture".into())]
    );
    assert_eq!(metadata.terminal, TerminalAst { rows: 2, cols: 8 });
    assert_eq!(metadata.cursor, CursorAst { row: 1, col: 1 });

    let [passed, failed, skipped] = report.steps.as_slice() else {
        panic!("expected a result for every declared step");
    };
    assert_eq!(passed.outcome, StepOutcome::Passed);
    assert_eq!(
        failed.outcome,
        StepOutcome::Failed(StepFailure::ScreenMismatch)
    );
    assert_eq!(
        skipped.outcome,
        StepOutcome::NotRun(NotRunReason::PreviousStep { index: 1 })
    );
    assert_eq!(
        report
            .steps
            .iter()
            .map(|step| (
                step.index,
                step.label.as_str(),
                step.source_line,
                step.expect_line
            ))
            .collect::<Vec<_>>(),
        [
            (0, "repeat", Some(10), Some(14)),
            (1, "repeat", Some(18), Some(21)),
            (2, "repeat", Some(26), Some(29)),
        ]
    );
    assert_eq!(
        passed
            .actions
            .iter()
            .map(|action| (action.index, action.source_line))
            .collect::<Vec<_>>(),
        [(0, Some(11)), (1, Some(12))]
    );
    assert_eq!(
        passed.actual.as_ref().unwrap().terminal,
        TerminalAst { rows: 2, cols: 8 }
    );
    assert_eq!(passed.actual.as_ref().unwrap().lines, passed.expected);
    assert_eq!(failed.actions.len(), 1);
    assert_eq!(failed.actions[0].source_line, Some(19));
    assert_eq!(
        failed.actions[0].action,
        ActionAst::Resize(TerminalAst { rows: 3, cols: 9 })
    );
    assert!(failed.failed_action().is_none());
    let viewport = failed.actual.as_ref().unwrap();
    assert_eq!(viewport.terminal, TerminalAst { rows: 3, cols: 9 });
    assert_eq!(viewport.lines.len(), 3);
    assert!(viewport.lines.iter().any(|line| line == "ready    "));
    assert_eq!(failed.expected, ["wrong    ", "         ", "         "]);

    assert!(skipped.actions.is_empty());
    assert!(skipped.actual.is_none());
    assert!(skipped.elapsed.is_none());
    assert_eq!(skipped.expected, ["          "; 4]);

    let legacy_error = scenario::run_document(PARTIAL).unwrap_err();
    for error in [report.execution_error().unwrap(), &legacy_error] {
        let Error::ScreenMismatch {
            scenario,
            step,
            expected,
            actual,
        } = error
        else {
            panic!("expected the original screen mismatch, got {error:?}");
        };
        assert_eq!(scenario, "partial result");
        assert_eq!(step, "repeat");
        assert_eq!(expected, &failed.expected);
        assert_eq!(actual, &viewport.lines);
    }
}

#[test]
fn wait_timeouts_report_the_failed_action_and_the_last_successful_resize() {
    let template = indoc! {r#"
        Scenario "wait timeout"
        Command "/bin/sh"
        Arg "-c"
        Arg "printf 'ready'; read line"
        Terminal rows 2 cols 8
        Cursor row 1 col 1

        Step "wait for a missing line"
        WaitFrontendLineStartsWith "ready" timeout 2000ms
        Resize rows 2 cols 9
        WAIT_ACTION "missing" timeout 0ms
        Resize rows 3 cols 10
        Settle 0ms
        Expect timeout 0ms:
          r00 |··········|
          r01 |··········|
          r02 |··········|
    "#};
    for (action, failure) in [
        ("WaitBackendLineStartsWith", StepFailure::BackendWaitTimeout),
        (
            "WaitFrontendLineStartsWith",
            StepFailure::FrontendWaitTimeout,
        ),
    ] {
        let document = template.replace("WAIT_ACTION", action);
        let report = scenario::run_document_report(&document);
        assert_eq!(report.outcome(), ScenarioOutcome::Failed);
        assert!(report.source_path.is_none());
        assert!(report.cleanup_error().is_none());
        let [step] = report.steps.as_slice() else {
            panic!("expected one failed step");
        };
        assert_eq!(step.outcome, StepOutcome::Failed(failure));
        assert_eq!(step.actions.len(), 3);
        let failed_action = step.failed_action().unwrap();
        assert_eq!(failed_action.index, 2);
        assert_eq!(failed_action.source_line, Some(11));
        assert!(failed_action.elapsed <= step.elapsed.unwrap());
        let viewport = step.actual.as_ref().unwrap();
        assert_eq!(viewport.terminal, TerminalAst { rows: 2, cols: 9 });
        assert_eq!(viewport.lines, ["ready    ", "         "]);
        assert_eq!(step.expected, ["          "; 3]);

        let legacy_error = scenario::run_document(&document).unwrap_err();
        for error in [report.execution_error().unwrap(), &legacy_error] {
            match (failure, error) {
                (
                    StepFailure::BackendWaitTimeout,
                    Error::BackendLineStartsWithTimeout {
                        expected,
                        timeout_ms,
                        actual,
                        ..
                    },
                ) => {
                    assert_eq!(expected, "missing");
                    assert_eq!(*timeout_ms, 0);
                    assert_eq!(actual, "ready");
                }
                (
                    StepFailure::FrontendWaitTimeout,
                    Error::FrontendLineStartsWithTimeout {
                        expected,
                        timeout_ms,
                        actual,
                        ..
                    },
                ) => {
                    assert_eq!(expected, "missing");
                    assert_eq!(*timeout_ms, 0);
                    assert_eq!(actual, &viewport.lines);
                }
                _ => panic!("unexpected wait timeout error: {error:?}"),
            }
        }
    }
}

#[test]
fn preserves_the_backend_timeout_and_steps_when_the_reader_panics() {
    let report = scenario::run_document_report(indoc! {r#"
        Scenario "reader panic"
        Command "/bin/sh"
        Arg "-c"
        Arg "read line; printf '界'; read line"
        Terminal rows 1 cols 1

        Step "completed"
        Settle 0ms
        Expect timeout 0ms:
          r00 |·|

        Step "backend timeout"
        Input enter
        WaitBackendLineStartsWith "界" timeout 2000ms
        WaitBackendLineStartsWith "missing" timeout 100ms
        Settle 0ms
        Expect timeout 0ms:
          r00 |·|

        Step "skipped"
        Settle 0ms
        Expect timeout 0ms:
          r00 |·|
    "#});

    assert!(matches!(
        report.execution_error(),
        Some(Error::BackendLineStartsWithTimeout { expected, actual, .. })
            if expected == "missing" && actual.ends_with('界')
    ));
    assert!(matches!(
        report.cleanup_error(),
        Some(Error::ReaderThreadPanicked)
    ));
    assert_eq!(report.outcome(), ScenarioOutcome::Error);
    let [passed, failed, skipped] = report.steps.as_slice() else {
        panic!("expected three steps");
    };
    assert_eq!(passed.outcome, StepOutcome::Passed);
    assert_eq!(
        failed.outcome,
        StepOutcome::Failed(StepFailure::BackendWaitTimeout)
    );
    assert_eq!(failed.failed_action().unwrap().index, 2);
    assert!(failed.actual.is_none());
    assert_eq!(
        skipped.outcome,
        StepOutcome::NotRun(NotRunReason::PreviousStep { index: 1 })
    );
}

#[test]
fn reports_parse_errors_with_the_supplied_path() {
    let document = "Scenario \"invalid\"\nCommand \"true\"\nTerminal rows 0 cols 1\n";
    let source = Path::new("invalid.th");
    let report = scenario::run_document_report_with_source(document, source);
    assert_eq!(report.outcome(), ScenarioOutcome::Error);
    assert_eq!(report.source_path.as_deref(), Some(source));
    assert!(report.scenario.is_none());
    assert!(report.steps.is_empty());
    assert!(report.cleanup_error().is_none());

    let legacy_error = scenario::run_document(document).unwrap_err();
    for error in [report.execution_error().unwrap(), &legacy_error] {
        assert!(matches!(
            error,
            Error::ScenarioParse(parser::Error::Parse { line: 3, .. })
        ));
    }
}

#[test]
fn marks_all_steps_skipped_when_the_executable_cannot_start() {
    let missing = "/termharness-report-fixture/nonexistent-command";
    let document = PARTIAL.replace("/bin/sh", missing);
    let report = scenario::run_document_report(&document);
    assert_eq!(report.outcome(), ScenarioOutcome::Error);
    assert_eq!(report.scenario.as_ref().unwrap().command, missing);
    assert!(report.cleanup_error().is_none());
    assert_eq!(report.steps.len(), 3);
    assert_eq!(report.steps[0].source_line, Some(10));
    for step in &report.steps {
        assert_eq!(
            step.outcome,
            StepOutcome::NotRun(NotRunReason::StartupError)
        );
        assert!(step.actions.is_empty());
        assert!(step.actual.is_none());
        assert!(step.elapsed.is_none());
    }
    let legacy_error = scenario::run_document(&document).unwrap_err();
    for error in [report.execution_error().unwrap(), &legacy_error] {
        assert!(
            matches!(error, Error::SpawnCommand { command, .. } if command.starts_with(missing))
        );
    }
}

#[test]
fn distinguishes_blank_documents_from_valid_zero_step_scenarios() {
    for document in ["", "\n\n"] {
        let report = scenario::run_document_report(document);
        assert_eq!(report.outcome(), ScenarioOutcome::Error);
        assert!(report.steps.is_empty());
        assert!(matches!(
            report.execution_error(),
            Some(Error::ScenarioParse(_))
        ));
        assert!(matches!(
            scenario::run_document(document),
            Err(Error::ScenarioParse(_))
        ));
    }

    let document = "Scenario \"empty\"\nCommand \"true\"\nTerminal rows 2 cols 8\n\n\n";
    let report = scenario::run_document_report(document);
    assert_eq!(report.outcome(), ScenarioOutcome::Passed);
    assert!(report.steps.is_empty());
    assert!(report.execution_error().is_none());
    assert!(report.cleanup_error().is_none());
    assert!(scenario::run_document(document).unwrap().records.is_empty());
}
