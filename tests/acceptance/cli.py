"""Run the documented examples and check the CLI and report files."""

import argparse
import json
import re
import shutil
import subprocess
from pathlib import Path

EXAMPLES = Path(__file__).resolve().parents[2] / "examples/testing"
DATA_START = '<script id="report-data" type="application/json">'
STATUS = {"pass": "PASS", "fail": "FAIL", "error": "ERROR", "not_run": "NOT RUN"}


def embedded_report(html):
    start = html.index(DATA_START) + len(DATA_START)
    data = html[start:html.index("</script>", start)]
    assert "<" not in data
    return json.loads(data)


def check_report(directory, console, exit_code):
    report = json.loads((directory / "report.json").read_text(encoding="utf-8"))
    html = (directory / "report.html").read_text(encoding="utf-8")
    assert embedded_report(html) == report
    assert report["schema_version"] == 1
    assert report["exit_code"] == exit_code
    assert report["status"] == ("pass", "fail", "error")[exit_code]

    cases = report["cases"]
    assert re.findall(r"^(PASS|FAIL|ERROR) ", console, re.MULTILINE) == [
        STATUS[case["status"]] for case in cases
    ] + ["ERROR"] * len(report["diagnostics"])
    assert re.findall(r"^  (PASS|FAIL|ERROR|NOT RUN) step ", console, re.MULTILINE) == [
        STATUS[step["status"]] for case in cases for step in case["steps"]
    ]
    counts = report["counts"]
    assert "Cases: {passed} passed, {failed} failed, {errors} errors".format(
        **counts["cases"]
    ) in console
    assert (
        "Steps: {passed} passed, {failed} failed, {errors} errors, {not_run} not run".format(
            **counts["steps"], not_run=counts["steps_not_run"]
        )
    ) in console
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to the termharness executable")
    parser.add_argument("output", type=Path, help="new directory for reports and logs")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True)
    workspace = output / "workspace"
    shutil.copytree(EXAMPLES, workspace / "examples/testing")
    logs = output / "logs"
    logs.mkdir()
    reports = output / "reports"
    reports.mkdir()

    def run(name, exit_code, *arguments):
        result = subprocess.run(
            [binary, "run", "--color", "never", *arguments],
            cwd=workspace,
            capture_output=True,
            timeout=30,
        )
        (logs / f"{name}.stdout").write_bytes(result.stdout)
        (logs / f"{name}.stderr").write_bytes(result.stderr)
        (logs / f"{name}.exit").write_text(f"{result.returncode}\n", encoding="utf-8")
        console = result.stdout.decode("utf-8")
        assert (result.returncode, result.stderr) == (exit_code, b""), (
            name, result.returncode, console, result.stderr
        )
        assert "\x1b" not in console
        print(f"{name}: exit {result.returncode}", flush=True)
        return console

    def saved(name, exit_code, *arguments):
        directory = reports / name
        console = run(name, exit_code, *arguments, "--report-dir", directory)
        return check_report(directory, console, exit_code)

    passing = "examples/testing/pass.th"
    failing = "examples/testing/fail.th"
    console = run("pass", 0, passing)
    default = workspace / "termharness-report"
    assert "PASS step 2 Show the greeting" in console
    check_report(default, console, 0)
    before = (default / "report.json").read_bytes()
    console = run("existing", 2, passing)
    assert "destination already exists" in console
    assert "Cases: 0 passed, 0 failed, 0 errors" in console
    assert (default / "report.json").read_bytes() == before
    default.rename(reports / "pass")

    report = saved("fail", 1, failing)
    steps = report["cases"][0]["steps"]
    assert [step["status"] for step in steps] == ["pass", "fail", "not_run"]
    difference, = steps[1]["differences"]
    assert difference["row"] == 1
    assert [change["columns"] for change in difference["changes"]] == [
        {"start": 3, "end": 6}
    ]
    expected, actual = (steps[1][key]["rows"][1] for key in ("expected", "actual"))
    assert report["screen_rows"][expected]["text"] == "Hi Lin  "
    assert report["screen_rows"][actual]["text"] == "Hi Ada  "
    assert steps[2]["actual"] is None and steps[2]["elapsed_ms"] is None
    alone = output / "standalone"
    alone.mkdir()
    copied = shutil.copyfile(reports / "fail/report.html", alone / "report.html")
    assert embedded_report(copied.read_text(encoding="utf-8")) == report

    document = (workspace / passing).read_text(encoding="utf-8")
    suite = workspace / "suite"
    (suite / "deep").mkdir(parents=True)

    def fixture(name, content):
        (suite / name).write_text(content, encoding="utf-8")

    fixture("a-invalid.th", "Scenario \"Invalid\"\nCommand true\n")
    fixture(
        "b-startup.th",
        document.replace('Command "/bin/sh"', 'Command "./missing-executable"'),
    )
    fixture(
        "c-timeout.th",
        document.replace(
            "Settle 0ms", 'WaitFrontendLineStartsWith "missing" timeout 30ms\nSettle 0ms', 1
        ),
    )
    hostile = "</script><img src=x onerror=alert(1)>\x1b[2J"
    fixture(
        "deep/direct.th",
        document.replace('Scenario "Greet Ada"', f'Scenario "{hostile}"')
        .replace('Arg "Ada"', 'Arg "$PWD"')
        .replace("Hi Ada··", "Hi $PWD·"),
    )

    report = saved("mixed", 2, "suite", "suite/deep/direct.th", "suite/deep")
    invalid, startup, timeout, direct = report["cases"]
    assert [case["status"] for case in report["cases"]] == ["error", "error", "fail", "pass"]
    assert invalid["diagnostics"][0]["phase"] == "parse" and not invalid["steps"]
    assert startup["diagnostics"][0]["phase"] == "startup"
    assert all(step["not_run"]["reason"] == "startup_error" for step in startup["steps"])
    wait = timeout["steps"][0]
    assert wait["failure"] == "frontend_wait_timeout" and "differences" not in wait
    assert wait["expected"] == wait["actual"]
    assert timeout["steps"][1]["status"] == "not_run"
    assert direct["scenario"]["name"] == hostile
    assert direct["scenario"]["args"][-1] == "$PWD"
    assert r"\u{1b}[2J" in (logs / "mixed.stdout").read_text(encoding="utf-8")

    console = run("filtered", 0, "suite", "--filter", "direct.th", "--no-report")
    assert "Cases: 1 passed, 0 failed, 0 errors" in console
    assert not default.exists()
    assert "no matching scenario files" in run(
        "empty", 2, "suite", "--filter", "DIRECT.th", "--no-report"
    )

    fixture(
        "save-conflict.th",
        document.replace(
            'Arg "examples/testing/greet.sh"\nArg "Ada"',
            'Arg "-c"\n'
            'Arg "mkdir blocked && printf existing > blocked/report.json; '
            'exec /bin/sh examples/testing/greet.sh Ada"',
        ),
    )
    console = run("save-conflict", 2, "suite/save-conflict.th", "--report-dir", "blocked")
    assert "ERROR could not save report to blocked" in console
    assert "Cases: 1 passed, 0 failed, 0 errors" in console
    assert "Steps: 2 passed, 0 failed, 0 errors, 0 not run | Suite errors: 1" in console
    assert (workspace / "blocked/report.json").read_bytes() == b"existing"
    assert not (workspace / "blocked/report.html").exists()


if __name__ == "__main__":
    main()
