//! Following the song down the sheet: which line is being sung, and where it sits.
//!
//! **The panel owns no state of its own beyond its scroll position.** The sung index and the
//! offset it sits at are written from here, because following the song needs a cumulative offset
//! table and Slint cannot hand one back: a `for` loop exposes no per-item element whose `y` could
//! be read. So this decides how tall each row is drawn and the panel obeys, which is what makes
//! the table and the layout agree by construction rather than by luck.
//!
//! **The panel does not virtualize, and a `ListView` is what it cannot use rather than what it has
//! not got around to.** Slint's listview repeater does measure real per-row heights, so uneven
//! rows are not the objection they read as — but it *owns* the scroller's geometry: it writes
//! `viewport-y` itself on every layout pass, and publishes `viewport-height` as an average row
//! height times the row count, re-derived from whichever rows happen to be mounted. This panel's
//! whole design is the opposite of that: it centres the sung line by writing `viewport-y` from an
//! exact offset table, and the overlay scrollbar gauges extent off `viewport-height`. Under a
//! `ListView` the first would be overwritten every frame and the second would drift as the sheet
//! scrolled through rows a gloss makes nearly twice as tall. What makes the plain `for` right
//! instead is that a sheet is small and, via [`super::rows::MAX_ROWS`], bounded.

use std::rc::Rc;

use slint::{ComponentHandle, Model};

use super::{LyricsUi, Metrics, Row, RowKind};
use netodia_ui::{AppWindow, LyricRow, Lyrics, Player};

/// Reflow the sheet against the current width.
///
/// Resizing only publishes rows whose wrap buckets changed. Every other row keeps its bindings
/// and geometry, and the offsets only need rebuilding when a height changes.
///
/// **Ends by restating the sung line**, which is an offset into the table this just moved, and
/// which on a fresh sheet has not been answered at all. The panel's tick is the other caller of
/// [`follow`] and it cannot cover either case: a sheet is fetched again on every mount of that
/// branch, so a paused panel would sit on a `-1` until the transport moved.
pub(super) fn republish(ui: &AppWindow, ly: &Rc<LyricsUi>) {
    let width = ly.width.get();
    let metrics = ly.metrics;
    // **Read here rather than filtered at the source**, so the toggle and the offset table are one
    // answer: a row whose romanization is suppressed has to be shorter by exactly what the panel
    // stops drawing, and both halves read this same pass's decision.
    let romanization_shown = ui.global::<Lyrics>().get_romanization_shown();
    let mut rows = ly.rows.borrow_mut();
    // A length the model does not share is a different sheet, and every fetch empties the model
    // first (`sheet::mark_loading`), so a fresh sheet takes this arm rather than hoping its
    // measured counts differ from the ones `Row::words` seeds.
    let replace = ly.model.row_count() != rows.len();
    let mut heights_moved = replace;
    let mut updates = Vec::new();

    for (index, row) in rows.iter_mut().enumerate() {
        let lines = row.text.wrapped_lines(width, metrics.font_size);
        // Neither of these goes through `wrapped_lines`' floor of one, which is for a blank line a
        // plain sheet spaces its verses with. A row without one has no slot for it at all.
        let romanization_lines = row
            .romanization
            .as_ref()
            .filter(|_| romanization_shown)
            .map_or(0, |sound| sound.wrapped_lines(width, metrics.romanization_font_size));
        let translation_lines = row
            .translation
            .as_ref()
            .map_or(0, |gloss| gloss.wrapped_lines(width, metrics.translation_font_size));

        let changed = (lines, romanization_lines, translation_lines)
            != (row.lines, row.romanization_lines, row.translation_lines);
        heights_moved |= changed;
        row.lines = lines;
        row.romanization_lines = romanization_lines;
        row.translation_lines = translation_lines;
        if !replace && (changed || (romanization_shown && row.reading_changed)) {
            updates.push((index, published_row(row, romanization_shown)));
        }
        row.reading_changed = false;
    }

    if heights_moved {
        let mut offsets = ly.offsets.borrow_mut();
        offsets.clear();
        offsets.reserve(rows.len());
        let mut top = 0.0_f32;
        for row in rows.iter() {
            offsets.push(top);
            // The layout's own `spacing`, which sits between rows rather than inside one.
            top += metrics.row_height(row) + metrics.row_gap;
        }
    }

    let replacement: Option<Vec<LyricRow>> =
        replace.then(|| rows.iter().map(|row| published_row(row, romanization_shown)).collect());
    drop(rows);

    if let Some(published) = replacement {
        ly.model.set_vec(published);
    } else {
        for (index, row) in updates {
            ly.model.set_row_data(index, row);
        }
    }
    follow(ui, ly);
}

/// A row as the panel draws it, with the romanization suppressed where the toggle says so.
pub(super) fn published_row(row: &Row, romanization_shown: bool) -> LyricRow {
    LyricRow {
        text: row.text.value.clone(),
        romanization: row
            .romanization
            .as_ref()
            .filter(|_| romanization_shown)
            .map(|text| text.value.clone())
            .unwrap_or_default(),
        translation: row.translation.as_ref().map(|text| text.value.clone()).unwrap_or_default(),
        at_ms: row.at_ms.unwrap_or(-1),
        is_interlude: matches!(row.kind, RowKind::Interlude { .. }),
        line_count: i32::from(row.lines),
        romanization_line_count: i32::from(row.romanization_lines),
        translation_line_count: i32::from(row.translation_lines),
    }
}

/// Sample the same media clock as the monitor. A stalled decoder must not
/// advance the lyrics. Never wait for a transport operation on the UI thread.
pub(super) fn follow(ui: &AppWindow, ly: &Rc<LyricsUi>) {
    let player = ui.global::<Player>();
    let preview = ui.global::<Lyrics>().get_preview_ms();
    let pending = player.get_seek_pending_ms();
    let position = if preview >= 0 {
        preview
    } else if pending >= 0 {
        pending
    } else if player.get_vm_is_playing() {
        ly.engine
            .try_heard_position()
            .map_or_else(|| player.get_position_ms(), |ms| i32::try_from(ms).unwrap_or(i32::MAX))
    } else {
        player.get_position_ms()
    };
    let position = f64::from(position);
    let sung = sung_at(&ly.rows.borrow(), position);
    write_active(ui, ly, sung, position);
}

/// Seek to the timestamp of the clicked row. A plain sheet has no targets.
pub(super) fn seek_at(ui: &AppWindow, ly: &Rc<LyricsUi>, y: f32) {
    let rows = ly.rows.borrow();
    let Some(index) = row_at(&ly.offsets.borrow(), &rows, ly.metrics, y) else {
        return;
    };
    let Some(at_ms) = rows.get(index).and_then(|row| row.at_ms) else {
        return;
    };
    drop(rows);

    // The seek's own instant, so a click landing on a gap starts its notes empty rather than
    // wherever the song happened to be when the pointer went down.
    write_active(ui, ly, Some(index), f64::from(at_ms));
    ui.global::<Player>().invoke_seek(at_ms);
}

/// The row drawn at a point down the sheet.
///
/// Binary search over the same offsets the follow uses, so a click and the highlight cannot
/// disagree about where a line sits.
pub(super) fn row_at(offsets: &[f32], rows: &[Row], metrics: Metrics, y: f32) -> Option<usize> {
    if y < 0.0 {
        return None;
    }
    let index = offsets.partition_point(|top| *top <= y).checked_sub(1)?;
    let row = rows.get(index)?;

    // **The gap between two rows belongs to the one above**, so a click landing a few pixels wide
    // of a line still seeks it — the gaps are wide enough to be missed into. Below the *last* row
    // there is no line to have meant, and the panel's trailing whitespace is most of what gets
    // clicked by accident.
    let past_the_sheet =
        index + 1 == rows.len() && y > offsets.get(index)? + metrics.row_height(row);
    (!past_the_sheet).then_some(index)
}

/// The last row whose stamp has passed, by binary search over the rows.
///
/// **A sheet is timed or it is not**, which the parser guarantees and the first row is enough to
/// ask: on a timed one every row carries a stamp, so the search is the whole slice and needs no
/// index of the stamped ones to walk. Worth the ask rather than the allocation, the panel calling
/// this on a 33 ms tick.
pub(super) fn sung_at(rows: &[Row], position_ms: f64) -> Option<usize> {
    if rows.first().is_none_or(|row| row.at_ms.is_none()) {
        return None;
    }
    let passed =
        rows.partition_point(|row| row.at_ms.is_some_and(|at| f64::from(at) <= position_ms));
    passed.checked_sub(1)
}

/// The last cue that has started, excluding explicit pauses between cues.
pub(super) fn word_at(row: &Row, position_ms: f64) -> Option<usize> {
    let i = row
        .words
        .partition_point(|w| f64::from(super::rows::millis(w.at_ms)) <= position_ms)
        .checked_sub(1)?;
    let end = row.words.get(i)?.end_ms;
    end.is_none_or(|ms| position_ms < f64::from(super::rows::millis(ms))).then_some(i)
}

/// Only the active word needs styled runs. Re-slice on cue boundaries, never
/// on every animation frame, and interpolate the runs as literal text.
fn publish_word(global: &Lyrics, ly: &LyricsUi, index: Option<usize>, position_ms: f64) {
    let rows = ly.rows.borrow();
    let current = index.and_then(|i| word_at(rows.get(i)?, position_ms).map(|j| (i, j)));
    if ly.active_word.replace(current) == current {
        return;
    }
    let Some((i, j)) = current else {
        global.set_word_active(slint::SharedString::default());
        return;
    };
    let row = &rows[i];
    let text = row.text.value.as_str();
    let range = row.words[j].bytes.clone();
    if let Some(word) = text.get(range.clone()) {
        global.set_word_before(text[..range.start].into());
        global.set_word_active(word.into());
        global.set_word_after(text[range.end..].into());
    } else {
        global.set_word_active(slint::SharedString::default());
    }
}

fn write_active(ui: &AppWindow, ly: &Rc<LyricsUi>, index: Option<usize>, position_ms: f64) {
    let global = ui.global::<Lyrics>();
    publish_word(&global, ly, index, position_ms);
    let Some(index) = index else {
        global.set_active_index(-1);
        return;
    };
    let offsets = ly.offsets.borrow();
    let rows = ly.rows.borrow();
    let (Some(top), Some(row)) = (offsets.get(index), rows.get(index)) else {
        return;
    };

    global.set_active_index(i32::try_from(index).unwrap_or(i32::MAX));
    global.set_active_offset(*top);
    // The whole row, gloss included, so the pair is centred together rather than the words alone.
    global.set_active_height(ly.metrics.row_height(row));
    global.set_interlude_progress(interlude_progress(row, position_ms));
}

/// How far through a gap the song is, for the notes to fill against. Zero on a row of words, which
/// have nothing to fill.
pub(super) fn interlude_progress(row: &Row, position_ms: f64) -> f32 {
    let RowKind::Interlude { until_ms } = row.kind else {
        return 0.0;
    };
    let from = f64::from(row.at_ms.unwrap_or(0));
    let span = f64::from(until_ms) - from;
    // A gap that ends where it starts is one the stamps disagree about; full is the answer that
    // leaves nothing filling on screen.
    if span <= 0.0 {
        return 1.0;
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the clamp puts the ratio inside f32's range"
    )]
    let progress = ((position_ms - from) / span).clamp(0.0, 1.0) as f32;
    progress
}
