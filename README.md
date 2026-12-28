# termharness

Terminal application test harness backed by a pseudo-terminal and an ANSI screen model.

Screen contents, scrollback, and resize reflow follow `alacritty_terminal`.
This is not an exact model of every terminal emulator: terminal-specific extensions
and GUI behavior require separate validation against the target terminal.
Sessions return the model's direct terminal replies, including cursor position
reports, in parser order. A report describes the cursor when the query is parsed,
even when subsequent output in the same read moves it again. Queries requiring
external state, such as color and pixel-size requests, are not handled by this path.

## Example

```text
Scenario "typing"
Command "cat"
Terminal rows 2 cols 8

Step "type text"
Input "hello"
Settle 100ms
Expect:
  r00 |········|
  r01 |hello···|
```

## Command-line runner

Install the optional CLI from this checkout and pass it a scenario file or directory.

```sh
cargo install --path . --locked --features cli
termharness run typing.th
termharness run scenarios/ --filter typing --color never --report-dir typing-report
```

The runner searches directories recursively for `.th` files, skips symlinked
directories, and runs matching paths sequentially in sorted order. An explicitly
named file can use any extension. Each canonical file path runs once.
`--filter` matches a case-sensitive substring of the source path.

The CLI launches the program named by `Command` with its `Arg` values and uses
the working directory from which you ran `termharness`. Shell or Cargo commands
run only when explicitly requested by the scenario. Use an executable name on
`PATH` or a path to a built executable.

The console shows each case and step verdict, source locations, and expected
and observed rows for screen mismatches. `--color auto` colors verdicts on an
interactive terminal. Use `always` or `never` to override that behavior.
Exit status is `0` when every case passes, `1` for a verification failure, and
`2` for any CLI, load, parse, execution, or report-save error, including an empty selection.
An error takes precedence if another case fails verification.

By default, the CLI writes `report.html` and `report.json` to a new
`termharness-report` directory. Use `--report-dir <dir>` to choose a new
destination or `--no-report` to skip both files. The CLI checks the destination
before launching any application and refuses to overwrite an existing directory
or file. If saving fails after execution, the console still shows the completed
results and the save error.

Open `report.html` directly in a browser, or copy it by itself. The scenarios,
steps, screen differences, and retained viewport observations are all available
offline. Screen-difference coordinates are zero-based and column ranges exclude
the end column. The separate, versioned `report.json` contains the same results
for automated processing.

## Execution reports

Use `scenario::run_document_report` to keep step results when a scenario fails.
Use `scenario::run_document_report_with_source` to attach a source path to
the supplied document, or `scenario::run_ast_report` to execute an AST.
Save the example above as `typing.th` alongside this Rust code.

```rust
use termharness::{report::ScenarioOutcome, scenario};

let report = scenario::run_document_report_with_source(
    include_str!("typing.th"),
    "typing.th",
);
assert_eq!(report.outcome(), ScenarioOutcome::Passed, "{report:#?}");
```

Each executed step includes its expected screen, captured viewport, terminal
dimensions, and attempted actions. Document locations use one-based line
numbers. Step and action indexes start at zero. A failed assertion or action
stops the scenario and marks the later steps as skipped. Use
`execution_error()` and `cleanup_error()` to inspect the original errors.
Screen expectations compare viewport text exactly, including trailing spaces
and combining characters.

When a screen expectation fails, use `step.screen_diff()` to inspect the
differences in the viewport that caused the failure. `first_difference()`
returns the first differing row and the first changed column when available.
Each differing row distinguishes changed text from a missing or extra row.
Cell ranges start at zero and exclude the end column. The corresponding byte
ranges address the expected and captured row strings. If the text cannot be
mapped reliably to cells, the row records why its coordinates are unavailable.

To compare expected rows with a standalone `Screen`, pass
`Screen::snapshot_with_layout()` to `report::diff::ScreenDiff::between`.

## Syntax

### Scenario header

| Syntax | Purpose | Requirement / default |
| --- | --- | --- |
| `Scenario "name"` | Name the scenario. | Required; the first declaration in the document. |
| `Command "program"` | Choose the executable to run. | Required after `Scenario`; pass arguments separately with `Arg`. |
| `Arg "value"` | Append one command-line argument. | Optional between `Command` and `Terminal`; may be repeated and interleaved with `Env`. |
| `Env NAME "value"` | Set an environment variable for the process. | Optional between `Command` and `Terminal`; may be repeated and interleaved with `Arg`. |
| `Terminal rows <rows> cols <cols>` | Set the initial terminal dimensions. | Required after `Command` and any `Arg` / `Env` declarations; each dimension is 1–65535. |
| `Cursor row <row> col <col>` | Set the initial cursor position. | Optional immediately after `Terminal`; defaults to the last row, column 1. Coordinates are 1-based and must be inside the terminal. |

### Steps and actions

| Syntax | Purpose | Notes |
| --- | --- | --- |
| `Step "label"` | Start a step. | Follow with zero or more actions, then `Settle` and `Expect`. Actions run in the order written without implicit waits. |
| `Input "text"` | Send text to the application. | Does not append Enter. |
| `Paste "text"` | Send a bracketed paste, for example `Paste "echo one\necho two"`. | Decodes `\n` (LF), `\r` (CR), `\t` (tab), `\\` (backslash), and `\"` (double quote). Other escapes are errors. Preserves decoded line endings and supports empty text and Unicode. Always wraps the UTF-8 text in `ESC[200~` and `ESC[201~`, without appending Enter. The application should enable bracketed-paste mode; this action does not enable or detect that mode or use the OS clipboard. |
| `Input <key> [count]` | Send a special key one or more times. | Keys: `left`, `right`, `up`, `down`, `enter`, `backspace`, `tab`, `escape`. Count defaults to 1; range: 1–65535. |
| `WaitBackendLineStartsWith "text" timeout <ms>ms` | Wait until a Backend line (raw PTY output split at LF bytes) starts with the text. | Text must be nonempty; timeout is required. Includes the unfinished last line; preserves control sequences. Polls every millisecond and fails when the timeout expires. |
| `WaitFrontendLineStartsWith "text" timeout <ms>ms` | Wait until a visible Frontend line (the emulated terminal screen) starts with the text. | Text must be nonempty; timeout is required. Inspects the current viewport, polling every millisecond; fails when the timeout expires. |
| `Resize rows <rows> cols <cols>` | Resize the terminal. | Each dimension is 1–65535. Subsequent expectations use the new dimensions. |
| `Scroll up <lines>` | Move the viewport toward older output. | Line count is required; range: 1–65535. Stops at the oldest retained line. |
| `Scroll down <lines>` | Move the viewport toward the live screen. | Line count is required; range: 1–65535. Stops at the live screen. |
| `Settle <ms>ms` | Wait unconditionally after the step's actions. | Required; use `Settle 0ms` for no delay. |

### Expected screen

| Syntax | Purpose | Notes |
| --- | --- | --- |
| `Expect:` | Wait for the visible screen to match the following rows. | Required after `Settle`; defaults to a 2000 ms timeout. |
| `Expect timeout <ms>ms:` | Set an explicit timeout for the screen match. | Alternative to `Expect:`; `0ms` checks immediately. |
| `  r00 \|content\|` | Declare one expected screen row. | Indent with exactly two spaces. Include every row in order, starting at `r00`; each row's display width must equal the terminal's column count. |
| `·` | Represent a space inside an expected row. | Literal spaces are also accepted. |

### Notation

| Notation | Meaning |
| --- | --- |
| `.th` | Plain-text scenario file defining the command, terminal dimensions, actions, and expected screen contents. |
| `<value>` | A placeholder to replace; do not write the angle brackets. |
| `[count]` | An optional argument; do not write the square brackets. |
| `"text"` | A double-quoted string written on one physical line. Except in `Paste`, escape sequences are not interpreted and embedded double quotes are unsupported. See the `Paste` row for its supported escapes. |
| `<ms>ms` | A nonnegative integer duration in milliseconds, such as `100ms`. |
| Blank lines | Allowed before and between steps, and after the final step. Do not insert them within the header or a step. |
