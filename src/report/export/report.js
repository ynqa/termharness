"use strict";

const byId = id => document.getElementById(id);
const report = JSON.parse(byId("report-data").textContent);
const statusText = { pass: "PASS", fail: "FAIL", error: "ERROR", not_run: "NOT RUN" };
const phaseText = {
  discovery: "Discovery", load: "Load", parse: "Parse", startup: "Startup",
  execution: "Execution", cleanup: "Cleanup", save: "Save",
};
const uncertaintyText = {
  expected_control: "the expected row contains a control character",
  expected_leading_zero_width: "the expected row begins with a zero-width character",
  expected_width_mismatch: "the expected text width disagrees with terminal cell placement",
  inconsistent_actual_layout: "the terminal model could not map the observed row to cells",
};
const waitText = {
  backend_output: "Backend output",
  frontend_screen: "Frontend screen",
  settle: "Settle",
  screen_expectation: "Screen expectation",
};

let caseIndex = -1;
let stepIndex = -1;
let frameIndex = -1;

function add(parent, tag, text, className) {
  const element = document.createElement(tag);
  if (text !== undefined) element.textContent = text;
  if (className) element.className = className;
  parent.append(element);
  return element;
}

function badge(parent, status) {
  add(parent, "span", statusText[status], "status " + status);
}

function visibleText(value) {
  return value.replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu,
    character => "\\u{" + character.codePointAt(0).toString(16) + "}");
}

function screenText(text) {
  const textWithSpaces = byId("whitespace").checked ? text.replaceAll(" ", "·") : text;
  return visibleText(textWithSpaces);
}

function diagnostics(parent, entries) {
  for (const diagnostic of entries) {
    const block = add(parent, "div", undefined, "diagnostic");
    const location = diagnostic.line === undefined ? "" : " · Line " + diagnostic.line;
    add(block, "h4", phaseText[diagnostic.phase] + location);
    add(block, "p", diagnostic.message.split("\n").map(visibleText).join("\n"));
  }
}

function renderSummary() {
  const summary = byId("summary");
  const counts = report.counts;
  badge(summary, report.status);
  add(summary, "span",
    "Scenarios · " + counts.cases.passed + " passed, " + counts.cases.failed + " failed, " +
    counts.cases.errors + " errors");
  add(summary, "span",
    "Steps · " + counts.steps.passed + " passed, " + counts.steps.failed + " failed, " +
    counts.steps.errors + " errors, " + counts.steps_not_run + " not run");
  if (report.diagnostics.length) {
    const suite = byId("suite-diagnostics");
    suite.hidden = false;
    add(suite, "h2", "Suite errors (" + report.diagnostics.length + ")");
    diagnostics(suite, report.diagnostics);
  }
}

function currentFilter() {
  return byId("status-filter").value;
}

function matchesFilter(scenario, filter) {
  return filter === "all" || scenario.status === filter ||
    (filter === "not_run" && scenario.steps.some(step => step.status === "not_run"));
}

function choice(parent, label, status, selected, source, activate) {
  const control = add(parent, "button", undefined, "choice");
  control.type = "button";
  control.setAttribute("aria-pressed", selected);
  add(control, "span", visibleText(label));
  badge(control, status);
  if (source !== undefined) {
    const path = add(control, "span", visibleText(source), "source");
    path.setAttribute("aria-hidden", "true");
    control.title = visibleText(source);
  }
  control.addEventListener("click", activate);
  return control;
}

function renderCases(restoreFocus) {
  const list = byId("case-list");
  list.replaceChildren();
  report.cases.forEach((entry, index) => {
    if (!matchesFilter(entry, currentFilter())) return;
    const control = choice(list, entry.scenario?.name || entry.source, entry.status,
      index === caseIndex, entry.scenario ? entry.source : undefined,
      () => selectCase(index, true));
    if (restoreFocus && index === caseIndex) control.focus();
  });
  if (!list.firstChild) add(list, "p", "No scenarios match.", "muted");
}

function renderSteps(restoreFocus) {
  const list = byId("step-list");
  list.replaceChildren();
  const steps = report.cases[caseIndex]?.steps || [];
  steps.forEach((step, index) => {
    const control = choice(list, (index + 1) + ". " + step.label, step.status,
      index === stepIndex, undefined, () => {
        stepIndex = index;
        frameIndex = -1;
        renderSteps(true);
        renderDetail();
      });
    if (restoreFocus && index === stepIndex) control.focus();
  });
  if (!list.firstChild) add(list, "p", "No declared steps.", "muted");
}

function selectCase(index, restoreFocus = false) {
  caseIndex = index;
  const steps = report.cases[index]?.steps || [];
  stepIndex = steps.length ? 0 : -1;
  if (currentFilter() === "not_run") stepIndex = steps.findIndex(step => step.status === "not_run");
  frameIndex = -1;
  renderCases(restoreFocus);
  renderSteps(false);
  renderDetail();
}

function addListKeys(list) {
  list.addEventListener("keydown", event => {
    const direction = { ArrowUp: -1, ArrowDown: 1 }[event.key];
    if (!direction || event.target.tagName !== "BUTTON") return;
    event.preventDefault();
    const next = direction < 0 ? event.target.previousElementSibling : event.target.nextElementSibling;
    next?.focus();
  });
}

function renderDetail(restoreFocus) {
  const detail = byId("details");
  detail.replaceChildren();
  const entry = report.cases[caseIndex];
  if (!entry) {
    add(detail, "h2", "No scenario selected");
    return;
  }

  const step = entry.steps[stepIndex];
  const heading = add(detail, "div", undefined, "detail-heading");
  add(heading, "h2", visibleText(step?.label || entry.scenario?.name || entry.source));
  badge(heading, step?.status || entry.status);
  const line = step?.source_line == null ? "" : ":" + step.source_line;
  const elapsed = step ? step.elapsed_ms : entry.elapsed_ms;
  add(detail, "p", visibleText(entry.source) + line +
    (elapsed == null ? "" : " · " + elapsed.toFixed(1) + " ms"), "detail-meta source");

  const entries = entry.diagnostics.filter(diagnostic =>
    diagnostic.step_index === undefined || diagnostic.step_index === step?.index);
  if (entries.length) diagnostics(add(detail, "div"), entries);

  if (!step) {
    if (!entries.length) add(detail, "p", "This scenario declares no steps.");
    return;
  }
  if (step.not_run) {
    add(detail, "p", step.not_run.reason === "startup_error"
      ? "The application could not start."
      : "Step " + (step.not_run.step_index + 1) + " stopped execution.");
    return;
  }

  const frames = step.events.filter(event => event.kind === "screen_observed" || event.kind === "result_observed");
  const active = frames[frameIndex];
  if (entry.trace) {
    const bar = add(detail, "div", undefined, "history-toolbar");
    const selectFrame = (label, index, disabled) => {
      const control = add(bar, "button", label);
      control.type = "button";
      control.disabled = disabled;
      control.addEventListener("click", () => {
        frameIndex = index;
        renderDetail(label);
      });
      return control;
    };
    const result = selectFrame("Result", -1, false);
    result.setAttribute("aria-pressed", frameIndex === -1);
    const previous = selectFrame("Previous frame", frameIndex - 1, frameIndex <= 0);
    const next = selectFrame("Next frame", frameIndex + 1, frameIndex + 1 >= frames.length);
    add(bar, "span", active ? "Frame " + (frameIndex + 1) + " of " + frames.length :
      (frames.length ? frames.length + " recorded frame" + (frames.length === 1 ? "" : "s") :
        "No viewport observations."), "muted").setAttribute("role", "status");
    for (const control of [result, previous, next]) {
      if (control.textContent === restoreFocus) (control.disabled ? result : control).focus();
    }
    const dropped = entry.trace.dropped_frames;
    if (dropped) {
      add(detail, "p", dropped + " earlier observation" + (dropped === 1 ? "" : "s") +
        " omitted from this scenario.", "muted");
    }
  }
  if (!active) renderResult(detail, step);
  if (entry.trace && step.events.length) renderHistory(detail, step, active, entry.trace);
}

function describeAction({ operation }) {
  switch (operation.kind) {
    case "input_text": return "Input " + JSON.stringify(operation.text);
    case "input_key": return "Input " + operation.key + " × " + operation.count;
    case "paste": return "Paste " + JSON.stringify(operation.text);
    case "wait_for_backend": return "Wait for backend prefix " + JSON.stringify(operation.prefix) +
      " · " + operation.timeout_ms + " ms";
    case "wait_for_frontend": return "Wait for frontend prefix " + JSON.stringify(operation.prefix) +
      " · " + operation.timeout_ms + " ms";
    case "resize": return "Resize to " + operation.rows + " rows × " + operation.columns + " columns";
    case "scroll": return "Scroll " + operation.direction + " " + operation.lines + " lines";
  }
}

function renderResult(detail, step) {
  const result = add(detail, "div", undefined, "result");
  const conditions = add(result, "section");
  add(conditions, "h3", "Verification");
  const list = add(conditions, "ul", undefined, "conditions");
  for (const action of step.actions) {
    add(list, "li", visibleText(describeAction(action)) +
      (action.source_line == null ? "" : " · Line " + action.source_line));
  }
  for (const event of step.events) {
    if (event.kind !== "wait_started") continue;
    if (event.wait === "settle") add(list, "li", "Settle for " + event.duration_ms + " ms");
    if (event.wait === "screen_expectation") {
      add(list, "li", "Match the viewport text exactly · " + event.duration_ms + " ms" +
        (step.expect_line == null ? "" : " · Line " + step.expect_line));
    }
  }
  if (step.failed_action_index !== undefined) {
    add(list, "li", "Action " + (step.failed_action_index + 1) +
      " stopped execution before screen verification.");
  } else if (!list.firstChild) {
    add(list, "li", "Match the viewport text exactly.");
  }

  const screens = add(result, "div", undefined, "screens");
  const differences = step.differences || [];
  if (step.status !== "pass") {
    const rowCount = Math.max(step.expected.rows.length, step.actual?.rows.length || 0);
    renderScreen(screens, "Expected", step.expected, differences, rowCount);
    if (step.actual) renderScreen(screens, "Actual", step.actual, differences, rowCount);
  } else if (step.actual) {
    renderScreen(screens, "Actual", step.actual);
  }
  if (differences.length) renderDifferences(result, differences);
}

function rowName(row) {
  return "r" + String(row).padStart(2, "0");
}

function colName(column) {
  return "c" + String(column).padStart(2, "0");
}

function renderDifferences(parent, differences) {
  const details = add(parent, "section");
  add(details, "h3", "Cell differences");
  add(details, "p", "Rows and columns are zero-based. Each range excludes its end column.", "muted");
  const list = add(details, "ul", undefined, "diff-list");
  const kinds = { changed: "changed row", missing: "missing from actual", extra: "extra actual row" };
  for (const difference of differences) {
    const ranges = difference.changes.map(({ columns }) =>
      colName(columns.start) + ".." + colName(columns.end));
    let coordinate = ranges.length ? " " + ranges.join(", ") : "";
    if (difference.uncertainty) {
      coordinate = " · cell coordinates unavailable because " + uncertaintyText[difference.uncertainty];
    }
    add(list, "li", rowName(difference.row) + coordinate + " · " + kinds[difference.kind]);
  }
}

function renderScreen(parent, title, screen, differences = [], rowCount = screen.rows.length) {
  const viewport = add(parent, "section", undefined, "viewport");
  add(viewport, "h3", title + " · " + screen.rows.length + " × " + screen.columns);
  const grid = add(viewport, "div", undefined, "screen");
  grid.tabIndex = 0;
  grid.setAttribute("role", "region");
  grid.setAttribute("aria-label", title + " screen");
  const changedRows = new Map(differences.map(row => [row.row, row]));
  for (let index = 0; index < rowCount; index++) {
    const row = report.screen_rows[screen.rows[index]];
    const difference = changedRows.get(index);
    const line = add(grid, "div", undefined, "screen-row" + (difference ? " row-changed" : ""));
    add(line, "span", rowName(index), "row-number");
    if (!row) {
      add(line, "span", "(no row)");
      continue;
    }
    if (row.uncertainty) {
      add(line, "span", screenText(row.text), "uncertain");
      add(line, "span", "Cell coordinates unavailable · " + uncertaintyText[row.uncertainty], "uncertain-note");
      continue;
    }
    renderCells(line, row, index, difference?.changes || []);
  }
  const coordinates = add(viewport, "output", "Zero-based cell coordinates", "coordinates");
  grid.addEventListener("pointermove", event => {
    const cells = event.target.closest(".cells");
    if (!cells) {
      coordinates.textContent = "Zero-based cell coordinates";
      return;
    }
    const rect = cells.getBoundingClientRect();
    const column = Math.floor((event.clientX - rect.left) / rect.width * Number(cells.dataset.columns));
    coordinates.textContent = rowName(cells.dataset.row) + " " + colName(column);
  });
  grid.addEventListener("pointerleave", () => { coordinates.textContent = "Zero-based cell coordinates"; });
}

function renderCells(line, row, index, changes) {
  const glyphs = row.glyphs || [];
  const columns = row.text.length + glyphs.reduce((delta, [, width, units]) => delta + width - units, 0);
  if (!columns) return;
  const cells = add(line, "div", undefined, "cells");
  cells.dataset.row = index;
  cells.dataset.columns = columns;
  cells.style.setProperty("--columns", columns);
  let column = 0;
  let offset = 0;
  function segment(width, units, changed) {
    const span = add(cells, changed ? "mark" : "span", screenText(row.text.slice(offset, offset + units)));
    span.style.gridColumn = (column + 1) + " / span " + width;
    span.title = rowName(index) + " " + colName(column) +
      (width > 1 ? ".." + colName(column + width) + " (end exclusive)" : "");
    column += width;
    offset += units;
  }
  let changeIndex = 0;
  function asciiUntil(end) {
    while (column < end) {
      while (changes[changeIndex]?.columns.end <= column) changeIndex++;
      const range = changes[changeIndex]?.columns;
      const changed = range && range.start <= column;
      const boundary = Math.min(end, changed ? range.end : (range?.start ?? end));
      segment(boundary - column, boundary - column, changed);
    }
  }
  for (const [start, width, units] of glyphs) {
    asciiUntil(start);
    const changed = changes.some(({ columns }) => start < columns.end && columns.start < start + width);
    segment(width, units, changed);
  }
  asciiUntil(columns);
}

function describeEvent(event, step) {
  const action = step.actions[event.action_index];
  switch (event.kind) {
    case "step_started": return "Step started";
    case "action_attempted": return describeAction(action);
    case "action_finished": return {
      input_written: "Input written to PTY", applied: "Action completed", error: "Action stopped with an error",
    }[event.outcome];
    case "wait_started": return waitText[event.wait] + " started · " + event.duration_ms + " ms";
    case "wait_finished": return waitText[event.wait] + " · " + event.outcome.replaceAll("_", " ");
    case "screen_observed": return "Viewport observed";
    case "result_observed": return "Result viewport observed";
    case "step_finished": return "Step result · " + statusText[event.status];
  }
}

function renderHistory(detail, step, active, trace) {
  const section = add(detail, "section", undefined, "result");
  add(section, "h3", "Observed history");
  add(section, "p", "Sampled during waits (" + trace.wait_sample_interval_ms +
    " ms for output waits, " + trace.screen_sample_interval_ms +
    " ms for settling and verification). A viewport may change between observations.", "muted");
  if (active) {
    const screen = active.screen || step.actual;
    if (screen) renderScreen(section, "Observed", screen);
  }
  const timeline = add(section, "ol", undefined, "timeline");
  let selected;
  for (const event of step.events) {
    const item = add(timeline, "li", "#" + event.sequence + " · " + event.elapsed_ms.toFixed(1) + " ms · " +
      visibleText(describeEvent(event, step)));
    if (event === active) {
      item.setAttribute("aria-current", "true");
      selected = item;
    }
  }
  if (selected) timeline.scrollTop = selected.offsetTop - timeline.offsetTop;
}

byId("status-filter").addEventListener("change", () =>
  selectCase(report.cases.findIndex(entry => matchesFilter(entry, currentFilter()))));
byId("whitespace").addEventListener("change", () => renderDetail());
addListKeys(byId("case-list"));
addListKeys(byId("step-list"));
renderSummary();
selectCase(0);
