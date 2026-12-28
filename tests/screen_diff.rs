use termharness::{
    error::Error,
    report::{
        NotRunReason, ScenarioOutcome, StepFailure, StepOutcome,
        diff::{CellChange, CoordinateUnavailable, Coordinates, RowDiff, RowDiffKind, ScreenDiff},
    },
    scenario::{
        self,
        ast::{ActionAst, CursorAst, ScenarioAst, StepAst, TerminalAst},
    },
    screen::{CellSpan, Screen, ScreenSnapshot},
};

fn rows(text: &[&str]) -> Vec<String> {
    text.iter().map(|row| (*row).to_owned()).collect()
}

fn capture(cols: usize, input: &str) -> ScreenSnapshot {
    let mut screen = Screen::new(1, cols);
    screen.process(input.as_bytes());
    screen.snapshot_with_layout()
}

#[test]
fn groups_adjacent_cells_and_keeps_disjoint_cells_separate() {
    let actual = capture(8, "abcdef");
    let diff = ScreenDiff::between(&rows(&["aBCdeF  "]), &actual);
    assert_eq!(diff.first_difference(), Some((0, Some(1))));
    assert_eq!(
        diff.rows,
        [RowDiff {
            row: 0,
            kind: RowDiffKind::Changed,
            coordinates: Coordinates::Exact(vec![
                CellChange {
                    columns: 1..3,
                    expected_bytes: 1..3,
                    actual_bytes: 1..3,
                },
                CellChange {
                    columns: 5..6,
                    expected_bytes: 5..6,
                    actual_bytes: 5..6,
                },
            ]),
        }]
    );
}

#[test]
fn compares_trailing_spaces_and_columns_beyond_the_viewport() {
    let actual = capture(120, &"a".repeat(119));
    let prefix = "a".repeat(119);
    for (suffix, columns, expected_bytes, actual_bytes) in [
        ("", 119..120, 119..119, 119..120),
        ("  ", 120..121, 120..121, 120..120),
        ("x", 119..120, 119..120, 119..120),
    ] {
        let diff = ScreenDiff::between(&[format!("{prefix}{suffix}")], &actual);
        assert_eq!(diff.first_difference(), Some((0, Some(columns.start))));
        assert_eq!(
            diff.rows[0].coordinates,
            Coordinates::Exact(vec![CellChange {
                columns,
                expected_bytes,
                actual_bytes,
            }])
        );
    }
}

#[test]
fn distinguishes_empty_expected_rows_from_missing_and_extra_rows() {
    let screen = Screen::new(2, 2);
    let actual = screen.snapshot_with_layout();
    assert_eq!(actual.lines(), &["  ", "  "]);

    let empty = ScreenDiff::between(&rows(&["", "  "]), &actual);
    assert_eq!(empty.first_difference(), Some((0, Some(0))));
    assert_eq!(empty.rows[0].kind, RowDiffKind::Changed);
    assert_eq!(
        empty.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 0..2,
            expected_bytes: 0..0,
            actual_bytes: 0..2,
        }])
    );

    let extra = ScreenDiff::between(&rows(&["  "]), &actual);
    assert_eq!(extra.first_difference(), Some((1, Some(0))));
    assert_eq!(extra.rows[0].kind, RowDiffKind::Extra);
    assert_eq!(extra.rows[0].coordinates, empty.rows[0].coordinates);

    let missing = ScreenDiff::between(&rows(&["  ", "  ", ""]), &actual);
    assert_eq!(missing.first_difference(), Some((2, None)));
    assert_eq!(missing.rows[0].kind, RowDiffKind::Missing);
    assert_eq!(missing.rows[0].coordinates, Coordinates::Exact(vec![]));

    let missing_wide = ScreenDiff::between(&rows(&["  ", "  ", "あ"]), &actual);
    assert_eq!(
        missing_wide.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 0..2,
            expected_bytes: 0..3,
            actual_bytes: 0..0,
        }])
    );
}

#[test]
fn covers_wide_glyphs_and_the_cells_they_overlap() {
    let actual = capture(5, "あbq");
    let diff = ScreenDiff::between(&rows(&["aあq "]), &actual);
    assert_eq!(diff.first_difference(), Some((0, Some(0))));
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 0..3,
            expected_bytes: 0..4,
            actual_bytes: 0..4,
        }])
    );

    let emoji = capture(4, "👍x");
    let diff = ScreenDiff::between(&rows(&["🙂x "]), &emoji);
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 0..2,
            expected_bytes: 0..4,
            actual_bytes: 0..4,
        }])
    );
}

#[test]
fn reports_combining_text_as_whole_glyphs_without_normalizing() {
    let actual = capture(6, "Aあe\u{301}X");
    let spans = actual.row_spans(0).unwrap();
    assert_eq!(
        spans[1..4],
        [
            CellSpan {
                bytes: 1..4,
                columns: 1..3,
            },
            CellSpan {
                bytes: 4..7,
                columns: 3..4,
            },
            CellSpan {
                bytes: 7..8,
                columns: 4..5,
            },
        ]
    );
    let expected = rows(&["AあéX "]);
    let diff = ScreenDiff::between(&expected, &actual);
    assert_eq!(diff.first_difference(), Some((0, Some(3))));
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 3..4,
            expected_bytes: 4..6,
            actual_bytes: 4..7,
        }])
    );
    let Coordinates::Exact(changes) = &diff.rows[0].coordinates else {
        panic!("expected precise cell coordinates");
    };
    assert_eq!(&expected[0][changes[0].expected_bytes.clone()], "é");
    assert_eq!(
        &actual.lines()[0][changes[0].actual_bytes.clone()],
        "e\u{301}"
    );
}

#[test]
fn retains_model_columns_when_the_actual_string_width_disagrees() {
    for (prefix, col, bytes) in [
        ("👍🏻", 4, 8..9),
        ("👩\u{200d}💻", 4, 11..12),
        ("♥\u{fe0f}", 1, 6..7),
    ] {
        let actual = capture(8, &format!("{prefix}X"));
        let span = actual
            .row_spans(0)
            .unwrap()
            .iter()
            .find(|span| &actual.lines()[0][span.bytes.clone()] == "X")
            .unwrap();
        assert_eq!(
            span,
            &CellSpan {
                bytes,
                columns: col..col + 1,
            }
        );
        let equal = ScreenDiff::between(actual.lines(), &actual);
        assert!(equal.rows.is_empty());
        assert_eq!(equal.first_difference(), None);
    }
}

#[test]
fn keeps_rows_with_unmappable_expected_text() {
    let actual = capture(8, "X");
    for (expected, reason) in [
        ("👍🏻X", CoordinateUnavailable::ExpectedWidthMismatch),
        (
            "👩\u{200d}💻X",
            CoordinateUnavailable::ExpectedWidthMismatch,
        ),
        ("♥\u{fe0f}X", CoordinateUnavailable::ExpectedWidthMismatch),
        (
            "👩\u{200d}💻♥\u{fe0f}♥\u{fe0f}X",
            CoordinateUnavailable::ExpectedWidthMismatch,
        ),
        ("\u{17d8}X", CoordinateUnavailable::ExpectedWidthMismatch),
        ("\u{301}X", CoordinateUnavailable::ExpectedLeadingZeroWidth),
        ("\x1b[1GX", CoordinateUnavailable::ExpectedControl),
    ] {
        let diff = ScreenDiff::between(&rows(&[expected]), &actual);
        assert_eq!(diff.first_difference(), Some((0, None)), "{expected:?}");
        assert_eq!(diff.rows[0].kind, RowDiffKind::Changed);
        assert_eq!(
            diff.rows[0].coordinates,
            Coordinates::Unavailable(reason),
            "{expected:?}"
        );
    }
}

#[test]
fn uses_final_cells_after_ansi_overwrites() {
    let actual = capture(6, "あe\u{301}X\x1b[2GZ\x1b[3GQ");
    assert_eq!(actual.lines(), &[" ZQX  "]);
    let diff = ScreenDiff::between(&rows(&[" ZQY  "]), &actual);
    assert_eq!(diff.first_difference(), Some((0, Some(3))));
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 3..4,
            expected_bytes: 3..4,
            actual_bytes: 3..4,
        }])
    );
}

#[test]
fn keeps_the_row_when_ansi_erases_a_wide_continuation() {
    let actual = capture(5, "あX\x1b[2G\x1b[X");
    assert_eq!(actual.lines(), &["あ X  "]);
    assert!(actual.row_spans(0).is_none());
    let equal = ScreenDiff::between(actual.lines(), &actual);
    assert!(equal.rows.is_empty());
    let diff = ScreenDiff::between(&rows(&["あ Y  "]), &actual);
    assert_eq!(diff.first_difference(), Some((0, None)));
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Unavailable(CoordinateUnavailable::InconsistentActualLayout)
    );
}

#[test]
fn freezes_scrollback_coordinates_across_resize_and_redraw() {
    let mut screen = Screen::new(3, 6);
    screen.process("A\r\nあB\r\nC\r\nD\r\nE".as_bytes());
    screen.scroll_up(2);
    let scrolled = screen.snapshot_with_layout();
    assert_eq!(scrolled.lines(), screen.snapshot());
    assert_eq!(scrolled.lines(), &["A     ", "あB   ", "C     "]);

    screen.scroll_down(u16::MAX);
    screen.resize(3, 4);
    screen.process(b"\x1b[2;1HNEW");
    let resized = screen.snapshot_with_layout();
    assert_eq!((resized.rows(), resized.cols()), (3, 4));
    assert_eq!(resized.lines(), &["C   ", "NEW ", "E   "]);
    let diff = ScreenDiff::between(&rows(&["C   ", "NEZ ", "E   "]), &resized);
    assert_eq!(diff.first_difference(), Some((1, Some(2))));

    assert_eq!((scrolled.rows(), scrolled.cols()), (3, 6));
    let diff = ScreenDiff::between(&rows(&["A     ", "あZ   ", "C     "]), &scrolled);
    assert_eq!(diff.first_difference(), Some((1, Some(2))));
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 2..3,
            expected_bytes: 3..4,
            actual_bytes: 3..4,
        }])
    );
}

fn pty_scenario(output: &str, expected: &[&str]) -> ScenarioAst {
    ScenarioAst {
        name: "screen diff".into(),
        command: "/bin/sh".into(),
        args: rows(&["-c", "printf '%s' \"$1\"; read line", "screen-diff", output]),
        env: vec![],
        terminal: TerminalAst { rows: 2, cols: 8 },
        cursor: CursorAst { row: 1, col: 1 },
        steps: vec![StepAst {
            label: "verify the viewport".into(),
            actions: vec![ActionAst::WaitFrontendLineStartsWith {
                text: output.into(),
                timeout_ms: 2_000,
            }],
            settle_ms: 0,
            expect_timeout_ms: 0,
            expect: rows(expected),
        }],
    }
}

#[test]
fn pty_screen_mismatch_reports_cells_and_preserves_the_original_text() {
    let mut ast = pty_scenario("あe\u{301}X", &["あe\u{301}Y    ", "        "]);
    ast.steps.push(ast.steps[0].clone());
    let report = scenario::run_ast_report(&ast);
    assert_eq!(report.outcome(), ScenarioOutcome::Failed);
    let [step, skipped] = report.steps.as_slice() else {
        panic!("expected a failed step followed by a skipped step");
    };
    assert_eq!(
        step.outcome,
        StepOutcome::Failed(StepFailure::ScreenMismatch)
    );
    assert_eq!(
        skipped.outcome,
        StepOutcome::NotRun(NotRunReason::PreviousStep { index: 0 })
    );
    assert!(skipped.screen_diff().is_none());
    let Some(Error::ScreenMismatch {
        expected, actual, ..
    }) = report.execution_error()
    else {
        panic!("expected a screen mismatch");
    };
    assert_eq!(actual, &["あe\u{301}X    ", "        "]);
    assert_eq!(expected, &ast.steps[0].expect);
    assert_eq!(actual, &step.actual.as_ref().unwrap().lines);
    let diff = step.screen_diff().unwrap();
    assert_eq!(diff.first_difference(), Some((0, Some(3))));
    assert_eq!(
        diff.rows[0].coordinates,
        Coordinates::Exact(vec![CellChange {
            columns: 3..4,
            expected_bytes: 6..7,
            actual_bytes: 6..7,
        }])
    );
}

#[test]
fn pty_redraws_keep_the_diff_aligned_with_the_failing_observation() {
    let mut ast = pty_scenario("ready", &["  Y     ", "ready   "]);
    ast.args[1] = r"printf 'abX\033[2;1Hready'
while :; do
    printf '\033[1;1Hあ\033[1;1Hab'
done"
        .into();
    ast.steps[0].expect_timeout_ms = 10;
    let report = scenario::run_ast_report(&ast);
    let Some(Error::ScreenMismatch { actual, .. }) = report.execution_error() else {
        panic!("expected a mismatch during the redraws");
    };
    assert_eq!(actual[1], "ready   ");
    let step = &report.steps[0];
    assert_eq!(actual, &step.actual.as_ref().unwrap().lines);
    // A PTY read can end after either frame or between writing 'a' and 'b'.
    let changes = match actual[0].as_str() {
        "あX     " => vec![CellChange {
            columns: 0..3,
            expected_bytes: 0..3,
            actual_bytes: 0..4,
        }],
        "abX     " => vec![CellChange {
            columns: 0..3,
            expected_bytes: 0..3,
            actual_bytes: 0..3,
        }],
        "a X     " => vec![
            CellChange {
                columns: 0..1,
                expected_bytes: 0..1,
                actual_bytes: 0..1,
            },
            CellChange {
                columns: 2..3,
                expected_bytes: 2..3,
                actual_bytes: 2..3,
            },
        ],
        other => panic!("unexpected frame {other:?}"),
    };
    assert_eq!(
        step.screen_diff().unwrap().rows,
        [RowDiff {
            row: 0,
            kind: RowDiffKind::Changed,
            coordinates: Coordinates::Exact(changes),
        }]
    );
}

#[test]
fn pty_equal_ambiguous_text_and_unreached_expectations_have_no_diff() {
    let mut ast = pty_scenario("👍🏻X", &["👍🏻X   ", "        "]);
    let report = scenario::run_ast_report(&ast);
    assert_eq!(report.outcome(), ScenarioOutcome::Passed);
    assert_eq!(report.steps[0].outcome, StepOutcome::Passed);
    assert!(report.steps[0].screen_diff().is_none());
    assert!(scenario::run_ast(&ast).is_ok());

    for (action, failure) in [
        (
            ActionAst::WaitBackendLineStartsWith {
                text: "missing".into(),
                timeout_ms: 0,
            },
            StepFailure::BackendWaitTimeout,
        ),
        (
            ActionAst::WaitFrontendLineStartsWith {
                text: "missing".into(),
                timeout_ms: 0,
            },
            StepFailure::FrontendWaitTimeout,
        ),
    ] {
        ast.steps[0].actions.truncate(1);
        ast.steps[0].actions.push(action);
        ast.steps[0].expect = rows(&["wrong   ", "        "]);
        let report = scenario::run_ast_report(&ast);
        let step = &report.steps[0];
        assert_eq!(step.outcome, StepOutcome::Failed(failure));
        assert_ne!(step.expected, step.actual.as_ref().unwrap().lines);
        assert!(step.screen_diff().is_none());
    }
}
