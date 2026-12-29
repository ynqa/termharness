#![cfg(all(feature = "cli", unix))]

use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

use indoc::indoc;
use serde_json::Value;
use termharness::{
    report::{ReportOptions, ScenarioOutcome, export::ReportDestination, trace::TraceOptions},
    runner,
};

const READY: &str = indoc! {r#"
    Scenario "readiness"
    Command "/bin/echo"
    Arg "ready"
    Terminal rows 2 cols 8
    Cursor row 1 col 1

    Step "ready"
    WaitFrontendLineStartsWith "ready" timeout 2000ms
    Settle 0ms
    Expect timeout 0ms:
      r00 |ready···|
      r01 |········|
"#};

const MISMATCHING_STEP: &str = indoc! {r#"

    Step "mismatch"
    Settle 0ms
    Expect timeout 0ms:
      r00 |wrong···|
      r01 |········|

    Step "later"
    Settle 0ms
    Expect timeout 0ms:
      r00 |ready···|
      r01 |········|
"#};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "termharness-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_termharness"));
        command.current_dir(&self.0);
        command
    }

    fn run(&self, args: &[&str], code: i32) -> String {
        check_output(
            self.command()
                .args(args)
                .arg("--no-report")
                .output()
                .unwrap(),
            code,
        )
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check_output(output: Output, code: i32) -> String {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(code), "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    stdout
}

#[test]
fn discovers_sorted_unique_files_and_skips_symlinked_directories() {
    let workspace = Workspace::new();
    workspace.write("suite/z.th", READY);
    workspace.write("suite/a/deep.th", READY);
    workspace.write("suite/ignored.txt", "ignored");
    workspace.write("outside/a.th", "should never be parsed");
    symlink("../outside", workspace.0.join("suite/link.th")).unwrap();
    symlink("a/deep.th", workspace.0.join("suite/b-alias.th")).unwrap();
    symlink("..", workspace.0.join("suite/a/cycle")).unwrap();
    let output = workspace.run(
        &[
            "run",
            "suite/z.th",
            "suite",
            "./suite",
            "suite/a",
            "suite/link.th/",
        ],
        0,
    );
    assert!(output.find("suite/a/deep.th)").unwrap() < output.find("suite/z.th)").unwrap());
    assert!(output.contains("Cases: 2 passed, 0 failed, 0 errors"));
    assert!(!output.contains("alias"));
    assert!(!output.contains("outside"));

    let output = workspace.run(&["run", "suite", "--filter", "z.th"], 0);
    assert!(output.contains("Cases: 1 passed"));
    assert!(!output.contains("deep.th"));
    let output = workspace.run(&["run", "suite", "--filter", "Z.th"], 2);
    assert!(output.contains("ERROR no matching scenario files"));
    fs::create_dir(workspace.0.join("empty")).unwrap();
    let output = workspace.run(&["run", "empty"], 2);
    assert!(output.contains("ERROR no matching scenario files"));
}

#[test]
fn renders_pass_fail_not_run_and_failures_take_exit_status_one() {
    let workspace = Workspace::new();
    workspace.write("fail.th", format!("{READY}{MISMATCHING_STEP}"));
    let output = workspace.run(&["run", "fail.th", "--color", "never"], 1);
    assert!(output.contains("FAIL readiness (fail.th)"));
    assert!(output.contains("PASS step 1 ready (fail.th:7)"));
    assert!(output.contains("FAIL step 2 mismatch (fail.th:14)"));
    assert!(output.contains("Screen mismatch at expectation on line 16"));
    assert!(output.contains("r00 c00..05 — changed row"));
    assert!(output.contains("Expected |wrong   |"));
    assert!(output.contains("Actual   |ready   |"));
    assert!(output.contains("NOT RUN step 3 later (fail.th:20) — step 2 stopped execution"));
    assert!(output.contains("Cases: 0 passed, 1 failed, 0 errors"));
    assert!(output.contains("Steps: 1 passed, 1 failed, 0 errors, 1 not run"));
    assert!(!output.contains('\x1b'));
}

#[test]
fn reports_load_parse_and_launch_errors_and_continues_to_later_sources() {
    let workspace = Workspace::new();
    workspace.write("case-a-fail.th", format!("{READY}{MISMATCHING_STEP}"));
    workspace.write("case-b-utf8.th", [0xff]);
    workspace.write("case-c-parse.th", "Scenario \"invalid\"\nCommand true\n");
    workspace.write(
        "case-d-spawn.th",
        READY.replace("/bin/echo", "./missing-program"),
    );
    workspace.write("case-z-pass.th", READY);
    let output = check_output(
        workspace
            .command()
            .args(["run", ".", "case-e-missing.th"])
            .output()
            .unwrap(),
        2,
    );
    assert!(output.contains("FAIL readiness (./case-a-fail.th)"));
    assert!(output.contains("ERROR ./case-b-utf8.th: could not load scenario"));
    assert!(output.contains("ERROR ./case-c-parse.th"));
    assert!(output.contains("failed to parse scenario at line 2"));
    assert!(output.contains("ERROR readiness (./case-d-spawn.th)"));
    assert!(
        output.contains("NOT RUN step 1 ready (./case-d-spawn.th:7) — application could not start")
    );
    assert!(output.contains("failed to spawn command"));
    assert!(output.contains("ERROR case-e-missing.th: could not load scenario"));
    assert!(output.contains("PASS readiness (./case-z-pass.th)"));
    assert!(output.contains("Cases: 1 passed, 1 failed, 4 errors"));
    assert!(output.contains("Steps: 2 passed, 1 failed, 0 errors, 2 not run"));

    let report = report_at(&workspace.0.join("termharness-report"));
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["status"], "error");
    assert_eq!(report["exit_code"], 2);
    let cases = report["cases"].as_array().unwrap();
    assert_eq!(
        cases
            .iter()
            .map(|case| case["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fail", "error", "error", "error", "pass", "error"],
    );
    assert_eq!(
        cases
            .iter()
            .map(|case| case["diagnostics"][0]["phase"].as_str())
            .collect::<Vec<_>>(),
        [
            Some("execution"),
            Some("load"),
            Some("parse"),
            Some("startup"),
            None,
            Some("load")
        ],
    );
    assert_eq!(cases[0]["steps"][2]["not_run"]["reason"], "previous_step");
    assert_eq!(cases[2]["diagnostics"][0]["line"], 2);
    assert_eq!(cases[3]["steps"][0]["not_run"]["reason"], "startup_error");
    assert_eq!(
        report["counts"]["cases"],
        serde_json::json!({"passed": 1, "failed": 1, "errors": 4})
    );
    assert_eq!(
        report["counts"]["steps"],
        serde_json::json!({"passed": 2, "failed": 1, "errors": 0})
    );
    assert_eq!(report["counts"]["steps_not_run"], 2);
}

#[test]
fn passes_arguments_directly_and_keeps_the_invocation_directory() {
    let workspace = Workspace::new();
    // Some implementations of echo require the invoked basename to stay "echo".
    symlink("/bin/echo", workspace.0.join("echo")).unwrap();
    let document = READY
        .replace("/bin/echo", "./echo")
        .replace("Arg \"ready\"", "Arg \"ready;$x\"")
        .replace("ready···", "ready;$x");
    workspace.write("cases/explicit.scenario", &document);
    let output = workspace.run(&["run", "cases/explicit.scenario"], 0);
    assert!(output.contains("Cases: 1 passed, 0 failed, 0 errors"));

    let variable = "CARGO_BIN_EXE_no_cli_lookup";
    workspace.write("cargo.th", READY.replace("/bin/echo", variable));
    let output = check_output(
        workspace
            .command()
            .env(variable, "/bin/echo")
            .env("PATH", &workspace.0)
            .args(["run", "cargo.th"])
            .output()
            .unwrap(),
        2,
    );
    assert!(output.contains("failed to spawn command `CARGO_BIN_EXE_no_cli_lookup ready`"));
}

#[test]
fn handles_help_invalid_arguments_and_redirected_color_modes() {
    let workspace = Workspace::new();
    workspace.write("pass.th", READY);
    let help = workspace.run(&["run", "--help"], 0);
    assert!(help.contains("Usage: termharness run"));
    let output = workspace.run(&["run", "pass.th"], 0);
    assert!(!output.contains('\x1b'));
    assert!(!output.lines().any(|line| line.starts_with("RUN ")));
    let output = workspace.run(&["run", "pass.th", "--color", "always"], 0);
    assert!(output.contains("\x1b[32mPASS\x1b[0m"));
    assert!(!output.lines().any(|line| line.starts_with("RUN ")));

    for args in [
        &["run"][..],
        &["run", "pass.th", "--color", "red"][..],
        &["--\x1b[2J\r\nforged"][..],
    ] {
        let output = workspace.command().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
        assert!(!output.stderr.contains(&0x1b));
        assert!(!output.stderr.contains(&b'\r'));
    }
}

#[test]
fn escapes_controls_in_source_names_labels_and_pty_diagnostics() {
    let workspace = Workspace::new();
    let document = READY
        .replace("readiness", "case\x1b[2J\u{202e}")
        .replace("Step \"ready\"", "Step \"step\x07\"")
        .replace(
            "Command \"/bin/echo\"\nArg \"ready\"",
            "Command \"/bin/sh\"\nArg \"-c\"\nArg \"printf '\\033]0;untrusted\\007ready'\"",
        )
        .replace(
            "Settle 0ms",
            "WaitBackendLineStartsWith \"missing\" timeout 0ms\nSettle 0ms",
        );
    workspace.write("unsafe\nname.th", document);
    let output = workspace.run(&["run", "unsafe\nname.th", "--color", "never"], 1);
    assert!(output.contains("case\\u{1b}[2J\\u{202e}"));
    assert!(output.contains("unsafe\\nname.th"));
    assert!(output.contains("step\\u{7}"));
    assert!(output.contains("backend output did not include"));
    assert!(output.contains("untrusted"));
    assert!(
        !output
            .chars()
            .any(|character| character.is_control() && character != '\n')
    );
    assert!(!output.contains('\u{202e}'));
}

#[test]
fn suite_progress_only_covers_steps_that_begin_execution() {
    let workspace = Workspace::new();
    workspace.write("failed.th", format!("{READY}{MISMATCHING_STEP}"));
    workspace.write("invalid.th", "invalid document");
    workspace.write("load.th", [0xff]);
    workspace.write("passed.th", READY);
    let mut started = Vec::new();
    let suite = runner::run(std::slice::from_ref(&workspace.0), None, |event| {
        started.push((event.source.to_owned(), event.index, event.label.to_owned()));
    });
    assert_eq!(
        started
            .iter()
            .map(|(path, index, label)| {
                (
                    path.file_name().and_then(OsStr::to_str).unwrap(),
                    *index,
                    label.as_str(),
                )
            })
            .collect::<Vec<_>>(),
        [
            ("failed.th", 0, "ready"),
            ("failed.th", 1, "mismatch"),
            ("passed.th", 0, "ready")
        ],
    );
    let outcomes = suite
        .cases
        .iter()
        .map(|case| case.outcome())
        .collect::<Vec<_>>();
    assert_eq!(
        outcomes,
        [
            ScenarioOutcome::Failed,
            ScenarioOutcome::Error,
            ScenarioOutcome::Error,
            ScenarioOutcome::Passed
        ]
    );
    assert!(suite.cases[1].result.is_ok());
    assert!(suite.cases[2].result.is_err());
    assert_eq!(
        suite.cases[3].source_path.file_name(),
        Path::new("passed.th").file_name()
    );
    assert_eq!(suite.exit_code(), 2);
}

fn report_at(directory: &Path) -> Value {
    let json = fs::read(directory.join("report.json")).unwrap();
    let report: Value = serde_json::from_slice(&json).unwrap();
    let html = fs::read_to_string(directory.join("report.html")).unwrap();
    let embedded = html
        .split_once(r#"<script id="report-data" type="application/json">"#)
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    assert_eq!(report, serde_json::from_str::<Value>(embedded).unwrap());
    report
}

#[test]
fn report_destination_is_checked_before_launch_and_can_be_disabled() {
    let workspace = Workspace::new();
    let ready = READY.replace(
        "Command \"/bin/echo\"\nArg \"ready\"",
        "Command \"/bin/sh\"\nArg \"-c\"\nArg \"touch launched; printf 'ready\\n'; read unused\"",
    );
    workspace.write("pass.th", ready);
    workspace.write("termharness-report/report.html", "keep this");
    symlink("absent", workspace.0.join("dangling")).unwrap();

    for args in [
        &["run", "pass.th"][..],
        &[
            "run",
            "pass.th",
            "--report-dir",
            "missing/../termharness-report",
        ][..],
        &["run", "pass.th", "--report-dir", "dangling/"][..],
        &[
            "run",
            "pass.th",
            "--report-dir",
            "termharness-report/report.html/child",
        ][..],
    ] {
        let output = check_output(workspace.command().args(args).output().unwrap(), 2);
        assert!(output.contains("ERROR could not save report"));
        assert!(output.contains("Cases: 0 passed, 0 failed, 0 errors"));
        assert!(!workspace.0.join("launched").exists());
    }
    assert_eq!(
        fs::read_to_string(workspace.0.join("termharness-report/report.html")).unwrap(),
        "keep this"
    );

    let output = workspace.run(&["run", "pass.th"], 0);
    assert!(output.contains("Cases: 1 passed"));
    assert!(workspace.0.join("launched").is_file());
    assert!(!workspace.0.join("termharness-report/report.json").exists());

    let output = check_output(
        workspace
            .command()
            .args(["run", "pass.th", "--report-dir", "nested/custom"])
            .output()
            .unwrap(),
        0,
    );
    assert!(output.contains("Cases: 1 passed"));
    assert_eq!(
        report_at(&workspace.0.join("nested/custom"))["status"],
        "pass"
    );

    let conflict = workspace
        .command()
        .args(["run", "pass.th", "--no-report", "--report-dir", "another"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));
    assert!(!workspace.0.join("another").exists());
}

#[test]
fn save_conflict_keeps_completed_results_and_existing_files() {
    let workspace = Workspace::new();
    let ready = READY.replace(
        "Command \"/bin/echo\"\nArg \"ready\"",
        "Command \"/bin/sh\"\nArg \"-c\"\nArg \"mkdir report; printf existing > report/report.json; printf 'ready\\n'; read unused\"",
    );
    workspace.write("pass.th", ready);
    let output = check_output(
        workspace
            .command()
            .args(["run", "pass.th", "--report-dir", "report"])
            .output()
            .unwrap(),
        2,
    );
    assert!(output.contains("PASS readiness (pass.th)"));
    assert!(output.contains("ERROR could not save report to report"));
    assert!(output.contains("Cases: 1 passed, 0 failed, 0 errors"));
    assert!(output.contains("Suite errors: 1"));
    assert_eq!(
        fs::read_to_string(workspace.0.join("report/report.json")).unwrap(),
        "existing"
    );
    assert!(!workspace.0.join("report/report.html").exists());
    assert!(!fs::read_dir(&workspace.0).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with(".termharness-")
    }));
}

#[test]
fn wait_timeout_has_no_screen_diff_and_history_can_be_empty_or_omitted() {
    let workspace = Workspace::new();
    let timeout = READY.replace(
        "Settle 0ms",
        r#"WaitFrontendLineStartsWith "missing" timeout 0ms
Settle 0ms"#,
    );
    workspace.write("timeout.th", format!("{timeout}{MISMATCHING_STEP}"));

    let path = workspace.0.join("timeout.th");
    for (name, trace) in [
        ("no-trace", None),
        (
            "limited",
            Some(TraceOptions {
                max_intermediate_frames: 0,
                max_history_bytes: 0,
            }),
        ),
    ] {
        let suite = runner::run_with_options(
            std::slice::from_ref(&path),
            None,
            ReportOptions { trace },
            |_| {},
        );
        let target = workspace.0.join(name);
        ReportDestination::prepare(&target)
            .unwrap()
            .save(&suite)
            .unwrap();
        let report = report_at(&target);
        let case = &report["cases"][0];
        let step = &case["steps"][0];
        assert_eq!(case["status"], "fail");
        assert_eq!(step["failure"], "frontend_wait_timeout");
        assert_eq!(step["failed_action_index"], 1);
        assert!(step.get("differences").is_none());
        assert_eq!(step["expected"], step["actual"]);
        assert_eq!(case["steps"][1]["status"], "not_run");
        assert!(case["steps"][1]["elapsed_ms"].is_null());
        let events = step["events"].as_array().unwrap();
        if trace.is_some() {
            assert_eq!(case["trace"]["intermediate_frames"], 0);
            assert!(case["trace"]["dropped_frames"].as_u64().unwrap() > 0);
            assert!(
                events
                    .iter()
                    .any(|event| event["kind"] == "result_observed")
            );
            assert!(
                !events
                    .iter()
                    .any(|event| event["kind"] == "screen_observed")
            );
            assert!(
                events
                    .windows(2)
                    .all(|events| events[0]["sequence"].as_u64().unwrap()
                        < events[1]["sequence"].as_u64().unwrap())
            );
        } else {
            assert!(case["trace"].is_null());
            assert!(events.is_empty());
        }
    }
}
