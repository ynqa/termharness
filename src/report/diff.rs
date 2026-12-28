//! Cell and byte ranges for literal screen differences.

use std::{borrow::Cow, ops::Range};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::screen::{CellSpan, ScreenLayout, ScreenSnapshot};

/// Differences between expected text and an observed viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenDiff {
    /// Differing rows in viewport order.
    pub rows: Vec<RowDiff>,
}

/// One row whose text or presence differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowDiff {
    /// Zero-based row index from the top of the viewport.
    pub row: usize,
    pub kind: RowDiffKind,
    pub coordinates: Coordinates,
}

/// How the expected and observed rows differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowDiffKind {
    /// Both rows are present and their text differs.
    Changed,
    /// An expected row is absent from the viewport.
    Missing,
    /// A viewport row has no corresponding expected row.
    Extra,
}

/// The cell coordinates for a differing row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coordinates {
    /// Disjoint changes in column order. A missing or extra empty row has no changed cells.
    Exact(Vec<CellChange>),
    /// The row differs, but at least one side cannot be faithfully mapped to cells.
    Unavailable(CoordinateUnavailable),
}

/// Why a differing row has no precise cell coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinateUnavailable {
    /// A literal control character in the expected row has no cell width.
    ExpectedControl,
    /// The expected row starts with a zero-width character that has no base.
    ExpectedLeadingZeroWidth,
    /// The terminal's scalar placement and the expected text's string width disagree.
    ExpectedWidthMismatch,
    /// The observed model cells cannot be mapped to the observed row's text.
    InconsistentActualLayout,
}

/// One contiguous range of changed columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellChange {
    /// Half-open, zero-based column range across both rows, covering whole wide glyphs.
    pub columns: Range<usize>,
    /// Half-open UTF-8 byte range within the expected row.
    pub expected_bytes: Range<usize>,
    /// Half-open UTF-8 byte range within the observed row.
    pub actual_bytes: Range<usize>,
}

impl ScreenDiff {
    /// Compare literal expected rows with a captured viewport.
    ///
    /// Equal text yields no differences. For each differing row, compare cells
    /// at fixed columns and include the full span of each changed glyph.
    /// Expected text wider than the viewport can contribute columns beyond its edge.
    /// Byte ranges address the original row strings. A side with no text in a
    /// changed range has an empty byte range at the end of its row. An absent row
    /// uses `0..0`.
    pub fn between(expected: &[String], actual: &ScreenSnapshot) -> Self {
        Self::between_rows(expected, actual.lines(), |row| {
            actual.row_spans(row).map(Cow::Borrowed)
        })
    }

    pub(crate) fn between_layout(
        expected: &[String],
        actual: &[String],
        layout: &ScreenLayout,
    ) -> Self {
        Self::between_rows(expected, actual, |row| {
            layout
                .row_spans(row)
                .map(|spans| Cow::Owned(spans.collect()))
        })
    }

    fn between_rows<'a>(
        expected: &[String],
        actual: &[String],
        mut spans: impl FnMut(usize) -> Option<Cow<'a, [CellSpan]>>,
    ) -> Self {
        let mut rows = Vec::new();
        for row in 0..expected.len().max(actual.len()) {
            let expected_row = expected.get(row).map(String::as_str);
            let actual_row = actual.get(row).map(String::as_str);
            if expected_row == actual_row {
                continue;
            }
            let kind = match (expected_row, actual_row) {
                (Some(_), Some(_)) => RowDiffKind::Changed,
                (Some(_), None) => RowDiffKind::Missing,
                (None, _) => RowDiffKind::Extra,
            };
            let actual_spans = if actual_row.is_some() {
                spans(row)
            } else {
                Some(Cow::Borrowed(&[][..]))
            };
            let expected_text = expected_row.unwrap_or_default();
            let coordinates = match (literal_spans(expected_text), actual_spans) {
                (Ok(expected_spans), Some(actual_spans)) => Coordinates::Exact(compare_cells(
                    expected_text,
                    actual_row.unwrap_or_default(),
                    &expected_spans,
                    &actual_spans,
                )),
                (Err(reason), _) => Coordinates::Unavailable(reason),
                (_, None) => {
                    Coordinates::Unavailable(CoordinateUnavailable::InconsistentActualLayout)
                }
            };
            rows.push(RowDiff {
                row,
                kind,
                coordinates,
            });
        }
        Self { rows }
    }

    /// Return the first differing row and its first changed column, if known.
    pub fn first_difference(&self) -> Option<(usize, Option<usize>)> {
        let first = self.rows.first()?;
        let column = match &first.coordinates {
            Coordinates::Exact(changes) => changes.first().map(|change| change.columns.start),
            Coordinates::Unavailable(_) => None,
        };
        Some((first.row, column))
    }
}

pub(crate) fn literal_spans(text: &str) -> Result<Vec<CellSpan>, CoordinateUnavailable> {
    use CoordinateUnavailable::*;

    let mut spans: Vec<CellSpan> = Vec::new();
    let mut column = 0;
    for (byte, ch) in text.char_indices() {
        let end_byte = byte + ch.len_utf8();
        match ch.width().ok_or(ExpectedControl)? {
            0 => spans.last_mut().ok_or(ExpectedLeadingZeroWidth)?.bytes.end = end_byte,
            width => {
                // The terminal uses a two-cell glyph for scalar widths above one.
                let end_column = column + width.min(2);
                spans.push(CellSpan {
                    bytes: byte..end_byte,
                    columns: column..end_column,
                });
                column = end_column;
            }
        }
    }
    let expected_widths_match_model = text.width() == column
        && spans
            .iter()
            .all(|span| text[span.bytes.clone()].width() == span.columns.len());
    if !expected_widths_match_model {
        return Err(ExpectedWidthMismatch);
    }
    Ok(spans)
}

fn compare_cells(
    expected_text: &str,
    actual_text: &str,
    mut expected_spans: &[CellSpan],
    mut actual_spans: &[CellSpan],
) -> Vec<CellChange> {
    let mut changes: Vec<CellChange> = Vec::new();
    while let Some(column) = [expected_spans.first(), actual_spans.first()]
        .into_iter()
        .flatten()
        .map(|span| span.columns.start)
        .min()
    {
        let (expected_bytes, expected_end) =
            take_span(&mut expected_spans, column, expected_text.len());
        let (actual_bytes, actual_end) = take_span(&mut actual_spans, column, actual_text.len());
        if expected_end == actual_end
            && expected_text[expected_bytes.clone()] == actual_text[actual_bytes.clone()]
        {
            continue;
        }

        let end = expected_end.max(actual_end);
        if let Some(last) = changes.last_mut().filter(|last| last.columns.end >= column) {
            last.columns.end = last.columns.end.max(end);
            last.expected_bytes.end = expected_bytes.end;
            last.actual_bytes.end = actual_bytes.end;
        } else {
            changes.push(CellChange {
                columns: column..end,
                expected_bytes,
                actual_bytes,
            });
        }
    }
    changes
}

fn take_span(spans: &mut &[CellSpan], column: usize, text_len: usize) -> (Range<usize>, usize) {
    if let Some((span, rest)) = spans.split_first() {
        if span.columns.start == column {
            *spans = rest;
            (span.bytes.clone(), span.columns.end)
        } else {
            (span.bytes.start..span.bytes.start, column)
        }
    } else {
        (text_len..text_len, column)
    }
}
