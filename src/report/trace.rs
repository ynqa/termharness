//! Ordered operation events and sampled viewports from a scenario execution.

use std::{
    collections::{BTreeMap, VecDeque},
    mem::size_of,
    time::{Duration, Instant},
};

use crate::{
    report::{ScreenObservation, StepOutcome, StepReport},
    scenario::ast::TerminalAst,
    screen::{Screen, ScreenLayout},
};

/// Controls how much intermediate viewport history the trace retains per scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceOptions {
    pub max_intermediate_frames: usize,
    /// Limit for retained frame data, including text, model cell layouts, and
    /// each frame's event record. See [`ExecutionTrace::history_bytes`].
    pub max_history_bytes: usize,
}

impl Default for TraceOptions {
    fn default() -> Self {
        Self {
            max_intermediate_frames: 64,
            max_history_bytes: 8 * 1024 * 1024,
        }
    }
}

/// A timeline of operations and viewport observations made during one execution.
///
/// Intermediate observations can be omitted by the retention limits. A
/// viewport can change between samples. The trace does not establish that
/// the app is idle or that it has processed any particular input.
#[derive(Debug)]
pub struct ExecutionTrace {
    events: BTreeMap<usize, TraceEvent>,
    options: TraceOptions,
    intermediate_frames: usize,
    history_bytes: usize,
    dropped_frames: usize,
}

impl ExecutionTrace {
    /// Interval used during settling and screen expectation polling.
    pub const SCREEN_SAMPLE_INTERVAL: Duration = Duration::from_millis(10);
    /// Interval used during explicit PTY output and viewport waits.
    pub const WAIT_SAMPLE_INTERVAL: Duration = Duration::from_millis(1);

    /// Events in sequence order. Gaps identify discarded observations.
    pub fn events(&self) -> impl ExactSizeIterator<Item = &TraceEvent> + DoubleEndedIterator {
        self.events.values()
    }

    pub fn options(&self) -> TraceOptions {
        self.options
    }

    pub fn intermediate_frames(&self) -> usize {
        self.intermediate_frames
    }

    /// The charged bytes for retained intermediate observations.
    ///
    /// This counts frame and event values, event keys, and the capacities of
    /// owned line and layout allocations. It excludes allocator and collection
    /// overhead, temporary capture buffers, operation events, step results and
    /// the session's terminal model and output.
    pub fn history_bytes(&self) -> usize {
        self.history_bytes
    }

    /// Intermediate observations omitted because a retention limit was reached.
    pub fn dropped_frames(&self) -> usize {
        self.dropped_frames
    }
}

/// One operation or viewport observation, associated with its executing step.
#[derive(Debug)]
pub struct TraceEvent {
    /// Zero-based sequence in the execution, including discarded observations.
    pub sequence: usize,
    /// Time since the scenario report started, from a monotonic clock.
    pub elapsed: Duration,
    /// Zero-based scenario step index.
    pub step_index: usize,
    /// Zero-based index into the step's actions, for action events and samples.
    pub action_index: Option<usize>,
    pub kind: TraceEventKind,
}

#[derive(Debug)]
pub enum TraceEventKind {
    StepStarted,
    /// The action and its input are available at the event's step and action indices.
    ActionAttempted,
    ActionFinished(ActionOutcome),
    WaitStarted {
        kind: WaitKind,
        duration: Duration,
    },
    WaitFinished {
        kind: WaitKind,
        outcome: WaitOutcome,
    },
    ScreenObserved(FrameReference),
    /// The step's final viewport is available from its step report.
    StepFinished(StepOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionOutcome {
    /// The write and flush to the PTY succeeded.
    InputWritten,
    Applied,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    BackendOutput,
    FrontendScreen,
    Settle,
    ScreenExpectation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Satisfied,
    Elapsed,
    TimedOut,
}

/// A sampled viewport, or a reference to the same viewport in a step result.
#[derive(Debug)]
pub enum FrameReference {
    Intermediate(Box<ObservedFrame>),
    /// The final viewport of the step named by the observation event.
    StepResult,
}

#[derive(Debug)]
pub struct ObservedFrame {
    pub screen: ScreenObservation,
    pub layout: ScreenLayout,
}

impl ObservedFrame {
    fn history_bytes(&self) -> usize {
        size_of::<TraceEvent>()
            + size_of::<usize>()
            + size_of::<Self>()
            + self.screen.lines.capacity() * size_of::<String>()
            + self
                .screen
                .lines
                .iter()
                .map(String::capacity)
                .sum::<usize>()
            + self.layout.owned_bytes()
    }
}

pub(crate) struct TraceRecorder {
    started: Instant,
    trace: ExecutionTrace,
    history: VecDeque<usize>,
    sequence: usize,
    last: LastObservation,
    last_revision: Option<u64>,
}

enum LastObservation {
    None,
    Intermediate(usize),
    StepResult,
}

impl TraceRecorder {
    pub(crate) fn new(started: Instant, options: TraceOptions) -> Self {
        Self {
            started,
            trace: ExecutionTrace {
                options,
                events: BTreeMap::new(),
                intermediate_frames: 0,
                history_bytes: 0,
                dropped_frames: 0,
            },
            history: VecDeque::new(),
            sequence: 0,
            last: LastObservation::None,
            last_revision: None,
        }
    }

    pub(crate) fn finish(self) -> ExecutionTrace {
        self.trace
    }

    pub(crate) fn step<'a>(
        &'a mut self,
        index: usize,
        previous: Option<&'a StepReport>,
    ) -> TraceStep<'a> {
        TraceStep {
            recorder: self,
            index,
            action: None,
            previous,
        }
    }

    fn remove_frame(&mut self, sequence: usize) -> TraceEvent {
        let event = self.trace.events.remove(&sequence).expect("retained event");
        let TraceEventKind::ScreenObserved(FrameReference::Intermediate(frame)) = &event.kind
        else {
            unreachable!("history references intermediate frames");
        };
        self.trace.history_bytes -= frame.history_bytes();
        self.trace.intermediate_frames -= 1;
        event
    }
}

pub(crate) struct TraceStep<'a> {
    recorder: &'a mut TraceRecorder,
    index: usize,
    pub(crate) action: Option<usize>,
    previous: Option<&'a StepReport>,
}

impl TraceStep<'_> {
    pub(crate) fn event(&mut self, kind: TraceEventKind) {
        let sequence = self.recorder.sequence;
        self.recorder.sequence += 1;
        self.recorder.trace.events.insert(
            sequence,
            TraceEvent {
                sequence,
                elapsed: self.recorder.started.elapsed(),
                step_index: self.index,
                action_index: self.action,
                kind,
            },
        );
    }

    pub(crate) fn sample(&mut self, screen: &Screen, lines: Option<Vec<String>>) {
        let revision = screen.revision();
        if self.recorder.last_revision == Some(revision) {
            return;
        }
        self.recorder.last_revision = Some(revision);
        let lines = lines.unwrap_or_else(|| screen.snapshot());
        let layout = screen.layout_from_current_text(&lines);
        if self.matches_last(&lines, &layout) {
            return;
        }

        let frame = ObservedFrame {
            screen: ScreenObservation {
                terminal: TerminalAst {
                    rows: lines.len(),
                    cols: layout.cols(),
                },
                lines,
            },
            layout,
        };
        let bytes = frame.history_bytes();
        let recorder = &mut self.recorder;
        let limits = recorder.trace.options;
        if limits.max_intermediate_frames == 0 || bytes > limits.max_history_bytes {
            recorder.trace.dropped_frames += 1;
            recorder.sequence += 1;
            recorder.last = LastObservation::None;
            return;
        }

        while recorder.history.len() == limits.max_intermediate_frames
            || recorder.trace.history_bytes > limits.max_history_bytes - bytes
        {
            let oldest = recorder.history.pop_front().expect("nonempty history");
            recorder.remove_frame(oldest);
            recorder.trace.dropped_frames += 1;
        }

        let sequence = recorder.sequence;
        recorder.history.push_back(sequence);
        recorder.trace.intermediate_frames += 1;
        recorder.trace.history_bytes += bytes;
        recorder.last = LastObservation::Intermediate(sequence);
        self.event(TraceEventKind::ScreenObserved(
            FrameReference::Intermediate(Box::new(frame)),
        ));
    }

    fn matches_last(&self, lines: &[String], layout: &ScreenLayout) -> bool {
        match self.recorder.last {
            LastObservation::None => false,
            LastObservation::StepResult => self.previous.is_some_and(|step| {
                step.actual
                    .as_ref()
                    .is_some_and(|actual| actual.lines == lines)
                    && step.actual_layout() == Some(layout)
            }),
            LastObservation::Intermediate(sequence) => matches!(
                &self.recorder.trace.events[&sequence].kind,
                TraceEventKind::ScreenObserved(FrameReference::Intermediate(frame))
                    if frame.screen.lines == lines && &frame.layout == layout
            ),
        }
    }

    pub(crate) fn finish(mut self, lines: &[String], layout: &ScreenLayout, outcome: StepOutcome) {
        if self.matches_last(lines, layout) {
            if let LastObservation::Intermediate(sequence) = self.recorder.last {
                let latest = self.recorder.history.pop_back();
                debug_assert_eq!(latest, Some(sequence));
                let mut event = self.recorder.remove_frame(sequence);
                event.kind = TraceEventKind::ScreenObserved(FrameReference::StepResult);
                self.recorder.trace.events.insert(sequence, event);
            }
        } else {
            self.event(TraceEventKind::ScreenObserved(FrameReference::StepResult));
        }
        self.recorder.last = LastObservation::StepResult;
        self.recorder.last_revision = None;
        self.action = None;
        self.event(TraceEventKind::StepFinished(outcome));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescing_and_count_limit_keep_the_latest_distinct_intermediate() {
        let mut recorder = TraceRecorder::new(
            Instant::now(),
            TraceOptions {
                max_intermediate_frames: 1,
                ..TraceOptions::default()
            },
        );
        let mut screen = Screen::new(1, 4);
        let mut step = recorder.step(0, None);
        step.event(TraceEventKind::StepStarted);
        for text in [b"a", b"a", b"b", b"b", b"c"] {
            screen.process(b"\r");
            screen.process(text);
            step.sample(&screen, None);
        }
        let lines = screen.snapshot();
        let layout = screen.layout_from_current_text(&lines);
        step.finish(&lines, &layout, StepOutcome::Passed);
        let trace = recorder.finish();
        assert_eq!(trace.dropped_frames(), 2);
        assert_eq!(trace.intermediate_frames(), 0);
        assert_eq!(trace.history_bytes(), 0);
        assert_eq!(
            trace
                .events()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            [0, 3, 4]
        );
        assert!(matches!(
            trace.events().nth(1).unwrap().kind,
            TraceEventKind::ScreenObserved(FrameReference::StepResult)
        ));
    }

    #[test]
    fn byte_limit_keeps_recent_frames_and_skips_frames_that_cannot_fit() {
        let mut screen = Screen::new(2, 8);
        let budget = 500;
        let mut recorder = TraceRecorder::new(
            Instant::now(),
            TraceOptions {
                max_intermediate_frames: 64,
                max_history_bytes: budget,
            },
        );
        let mut step = recorder.step(0, None);
        for text in [b"a", b"b", b"c", b"d", b"e", b"f"] {
            screen.process(b"\r");
            screen.process(text);
            step.sample(&screen, None);
        }
        screen.resize(20, 100);
        step.sample(&screen, None);
        step.sample(&screen, None);
        let trace = recorder.finish();
        assert!(trace.history_bytes() <= budget);
        assert!(trace.intermediate_frames() > 0);
        assert_eq!(trace.dropped_frames() + trace.intermediate_frames(), 7);
        let last = trace.events().next_back().unwrap();
        assert_eq!(last.sequence, 5);
        let TraceEventKind::ScreenObserved(FrameReference::Intermediate(frame)) = &last.kind else {
            panic!("expected the last affordable viewport");
        };
        assert_eq!(frame.screen.lines[0], "f       ");
    }
}
