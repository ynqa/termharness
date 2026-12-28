use indoc::indoc;
use termharness::{
    error::Error,
    report::{
        ReportOptions, StepFailure, StepOutcome,
        trace::{
            ActionOutcome, FrameReference, TraceEventKind, TraceOptions, WaitKind, WaitOutcome,
        },
    },
    scenario::{
        ast::{ActionAst, InputAst, ScrollDirection, TerminalAst},
        run_document_report, run_document_report_with_options,
    },
};

fn traced() -> ReportOptions {
    ReportOptions {
        trace: Some(TraceOptions::default()),
    }
}

#[test]
fn records_real_input_paste_resize_scroll_and_a_frontend_timeout() {
    let report = run_document_report_with_options(
        indoc! {r#"
        Scenario "operation timeline"
        Command "/bin/sh"
        Arg "-c"
        Arg "stty -echo; printf 'one\ntwo\nthree\nready\n'; IFS= read -r line; test $line = $(printf 'typed:\033[200~é\033[201~') && printf 'payload-ok:界é'; read stop"
        Terminal rows 3 cols 24
        Cursor row 1 col 1

        Step "ready"
        WaitFrontendLineStartsWith "ready" timeout 2000ms
        Settle 0ms
        Expect timeout 2000ms:
          r00 |three···················|
          r01 |ready···················|
          r02 |························|

        Step "move and fail"
        Input "typed:"
        Paste "é"
        Input enter
        WaitBackendLineStartsWith "payload-ok:" timeout 2000ms
        WaitFrontendLineStartsWith "payload-ok:" timeout 2000ms
        Resize rows 4 cols 26
        Scroll up 1
        Scroll down 1
        WaitFrontendLineStartsWith "absent" timeout 30ms
        Settle 0ms
        Expect:
          r00 |··························|
          r01 |··························|
          r02 |··························|
          r03 |··························|

        Step "unreached"
        Settle 0ms
        Expect:
          r00 |··························|
          r01 |··························|
          r02 |··························|
          r03 |··························|
    "#},
        traced(),
    );
    assert_eq!(report.steps.len(), 3, "{report:#?}");
    assert_eq!(report.steps[0].outcome, StepOutcome::Passed, "{report:#?}");
    let step = &report.steps[1];
    assert_eq!(
        step.outcome,
        StepOutcome::Failed(StepFailure::FrontendWaitTimeout)
    );
    assert!(matches!(report.steps[2].outcome, StepOutcome::NotRun(_)));
    let trace = report.trace().unwrap();
    let events: Vec<_> = trace.events().collect();
    assert!(events.windows(2).all(|pair| {
        pair[0].sequence + 1 == pair[1].sequence && pair[0].elapsed <= pair[1].elapsed
    }));
    assert!(events.iter().all(|event| event.step_index < 2));
    let sends: Vec<_> = events
        .iter()
        .filter_map(|event| match event.kind {
            TraceEventKind::ActionFinished(ActionOutcome::InputWritten) => {
                Some(&report.steps[event.step_index].actions[event.action_index.unwrap()].action)
            }
            _ => None,
        })
        .collect();
    assert!(
        matches!(&sends[..], [ActionAst::Input(InputAst::Text(input)), ActionAst::Paste(paste), ActionAst::Input(InputAst::Key { .. })] if input == "typed:" && paste == "é")
    );
    let attempted: Vec<_> = events
        .iter()
        .filter(|event| {
            event.step_index == 1 && matches!(event.kind, TraceEventKind::ActionAttempted)
        })
        .map(|event| event.action_index.unwrap())
        .collect();
    assert_eq!(attempted, (0..9).collect::<Vec<_>>());
    assert!(matches!(
        step.actions[5].action,
        ActionAst::Resize(TerminalAst { rows: 4, cols: 26 })
    ));
    assert!(matches!(
        step.actions[6].action,
        ActionAst::Scroll {
            direction: ScrollDirection::Up,
            lines: 1
        }
    ));
    assert!(events.iter().any(|event| event.step_index == 1
        && event.action_index == Some(6)
        && matches!(&event.kind, TraceEventKind::ScreenObserved(FrameReference::Intermediate(frame))
            if frame.screen.lines.iter().any(|line| line.starts_with("one")))));
    for (action, kind, outcome) in [
        (3, WaitKind::BackendOutput, WaitOutcome::Satisfied),
        (4, WaitKind::FrontendScreen, WaitOutcome::Satisfied),
        (8, WaitKind::FrontendScreen, WaitOutcome::TimedOut),
    ] {
        let wait_events: Vec<_> = events
            .iter()
            .filter(|event| event.step_index == 1 && event.action_index == Some(action))
            .filter_map(|event| match event.kind {
                TraceEventKind::WaitStarted { kind, .. } => Some((kind, None)),
                TraceEventKind::WaitFinished { kind, outcome } => Some((kind, Some(outcome))),
                _ => None,
            })
            .collect();
        assert_eq!(wait_events, [(kind, None), (kind, Some(outcome))]);
    }
    assert!(
        matches!(events.last().unwrap().kind, TraceEventKind::StepFinished(outcome) if outcome == step.outcome)
    );
    let actual = step.actual.as_ref().unwrap();
    assert_eq!(actual.terminal, TerminalAst { rows: 4, cols: 26 });
    assert!(
        matches!(report.execution_error(), Some(Error::FrontendLineStartsWithTimeout { actual: error, .. }) if error == &actual.lines)
    );
    let row = actual
        .lines
        .iter()
        .position(|line| line.starts_with("payload-ok:"))
        .unwrap();
    let spans: Vec<_> = step
        .actual_layout()
        .unwrap()
        .row_spans(row)
        .unwrap()
        .collect();
    assert!(
        spans
            .iter()
            .any(|span| span.columns == (11..13) && &actual.lines[row][span.bytes.clone()] == "界")
    );
    assert!(
        spans
            .iter()
            .any(|span| span.columns == (13..14) && &actual.lines[row][span.bytes.clone()] == "é")
    );
}

#[test]
fn samples_redraws_during_settle_and_retains_results_when_history_rolls_over() {
    let mut document = indoc! {r#"
        Scenario "redraw timeline"
        Command "/bin/sh"
        Arg "-c"
        Arg "stty -echo; printf ready; read start; i=0; while [ $i -lt 8 ]; do printf '\rframe%d' $i; i=$((i+1)); sleep 0.03; done; read stop"
        Terminal rows 2 cols 8
        Cursor row 1 col 1

        Step "ready"
        WaitFrontendLineStartsWith "ready" timeout 2000ms
        Settle 0ms
        Expect timeout 0ms:
          r00 |ready···|
          r01 |········|

        Step "observe redraws"
        Input enter
        Settle 350ms
        Expect timeout 2000ms:
          r00 |frame7··|
          r01 |········|

        Step "resize repeatedly"
    "#}
    .to_string();
    for _ in 0..70 {
        document.push_str("Resize rows 2 cols 9\nResize rows 2 cols 8\n");
    }
    document.push_str("Settle 0ms\nExpect timeout 0ms:\n  r00 |frame7··|\n  r01 |········|\n");

    let legacy = run_document_report(&document);
    assert!(legacy.trace().is_none());
    assert!(
        legacy
            .steps
            .iter()
            .all(|step| step.outcome == StepOutcome::Passed),
        "{legacy:#?}"
    );

    let report = run_document_report_with_options(&document, traced());
    assert!(
        report
            .steps
            .iter()
            .all(|step| step.outcome == StepOutcome::Passed),
        "{report:#?}"
    );
    let trace = report.trace().unwrap();
    assert!(trace.dropped_frames() >= 70);
    assert!(trace.intermediate_frames() <= 64);
    assert!(trace.history_bytes() <= 8 * 1024 * 1024);
    assert!(
        trace
            .events()
            .filter(|event| matches!(
                event.kind,
                TraceEventKind::StepFinished(StepOutcome::Passed)
            ))
            .count()
            == 3
    );
    for (step, expected) in report.steps.iter().zip(&legacy.steps) {
        assert_eq!(
            step.actual.as_ref().unwrap().lines,
            expected.actual.as_ref().unwrap().lines
        );
        assert_eq!(step.actual_layout(), expected.actual_layout());
    }

    let report = run_document_report_with_options(
        document.split("Step \"resize repeatedly\"").next().unwrap(),
        traced(),
    );
    assert_eq!(report.steps[1].outcome, StepOutcome::Passed, "{report:#?}");
    let trace = report.trace().unwrap();
    let mut settling = false;
    let mut redraws = 0;
    for event in trace.events().filter(|event| event.step_index == 1) {
        match &event.kind {
            TraceEventKind::WaitStarted {
                kind: WaitKind::Settle,
                ..
            } => settling = true,
            TraceEventKind::WaitFinished {
                kind: WaitKind::Settle,
                ..
            } => settling = false,
            TraceEventKind::ScreenObserved(FrameReference::Intermediate(frame))
                if settling && frame.screen.lines[0].starts_with("frame") =>
            {
                redraws += 1
            }
            _ => {}
        }
    }
    assert!(
        redraws >= 2,
        "saw {redraws} intermediate redraws during settle"
    );
}

#[cfg(feature = "cli")]
#[test]
fn runner_collects_trace_by_default() {
    let fixture = std::path::PathBuf::from("tests/fixtures/report-partial.th");
    let suite = termharness::runner::run(&[fixture], None, |_| {});
    assert!(suite.cases[0].result.as_ref().unwrap().trace().is_some());
}
