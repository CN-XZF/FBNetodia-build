//! The LRC format, pure and IO-free.
//!
//! Hand-rolled rather than a crate, for `playlist_files::m3u`'s reason: the format is small and
//! settled, so a dependency would be carried forever against a parser that never needs to change.
//!
//! [`parse`] is total and tolerant. It takes a sidecar file, a lyrics tag or an API field without
//! being told which, and answers with a timed sheet, a plain one, or nothing. So no caller has to
//! ask whether some text "is LRC" before handing it over, and whether the answer came back timed
//! is [`Lyrics::is_synced`]'s question rather than a second one asked up front.

use std::borrow::Cow;

use netodia_core::entities::lyrics::{LyricLine, Lyrics, LyricsSource, WordCue, split_gloss};

/// The identification tags the format defines. A line that is nothing but one of these is
/// metadata, and is dropped rather than sung.
///
/// Matched only against a whole bracketed line, which is what lets a plain sheet keep its
/// `[Chorus]` and `[Verse 2]` markers: those carry no colon and no known key, and a reader wants
/// them on the page.
const ID_TAG_KEYS: [&str; 9] = ["al", "ar", "au", "by", "length", "offset", "re", "ti", "ve"];

/// Parses a sheet, or `None` where there is nothing to show.
///
/// Tolerant the way the M3U reader is: anything that does not parse as a timestamp is either
/// metadata to drop or text to keep, and no input is an error.
///
/// A sheet carrying any timed line at all keeps **only** its timed lines. That is what makes
/// "a sheet is timed or it is not" true for everything downstream, rather than a hope.
#[must_use]
pub fn parse(text: &str, source: LyricsSource) -> Option<Lyrics> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let offset = offset_ms(text);

    let mut timed: Vec<LyricLine> = Vec::new();
    let mut plain: Vec<LyricLine> = Vec::new();

    for line in text.lines() {
        let (stamps, rest) = split_stamps(line);
        if stamps.is_empty() {
            if !is_id_tag(line) {
                let (sung, gloss) = split_translation(line.trim_end());
                plain.push(LyricLine {
                    words: Vec::new(),
                    at_ms: None,
                    end_ms: None,
                    text: sung,
                    romanization: None,
                    translation: gloss,
                });
            }
            continue;
        }
        let (stripped, markers) = word_stamps(rest, offset);
        let (mut sung, mut gloss) = split_translation(stripped.trim());
        let leading = stripped.len() - stripped.trim_start().len();
        // Multiple chorus stamps cannot tell us the timing of each repetition.
        let mut words = if stamps.len() == 1 {
            word_ranges(&markers, leading, &sung, stamps[0].saturating_sub(offset).max(0))
        } else {
            Vec::new()
        };
        // **Moved into the last stamp rather than cloned for all of them.** Nearly every line of
        // nearly every sheet carries exactly one, where a clone-then-drop is the whole cost; the
        // several-stamps case is a chorus written once, and it still clones for the ones before.
        let last = stamps.len() - 1;
        for (index, at) in stamps.into_iter().enumerate() {
            let (text, translation) = if index == last {
                (std::mem::take(&mut sung), gloss.take())
            } else {
                (sung.clone(), gloss.clone())
            };
            timed.push(LyricLine {
                words: std::mem::take(&mut words),
                at_ms: Some(at.saturating_sub(offset).max(0)),
                end_ms: None,
                text,
                romanization: None,
                translation,
            });
        }
    }

    if timed.is_empty() {
        return Lyrics::new(plain, source);
    }
    // Stable, so a line written twice against one stamp keeps the order its author chose.
    timed.sort_by_key(|line| line.at_ms);
    Lyrics::new(close_at_blanks(timed), source)
}

/// Turns each blank stamp into the end of the line above it.
///
/// **A stamp with no words is how the format spells "stop showing the last line", so it is a line
/// ending rather than a line.** Drawn as one it is a row with nothing in it, which is what a panel
/// following the song then centres on for the length of the solo; folded in, the same stamp is the
/// only thing on a timed sheet that says a pause happened at all.
///
/// The first blank of a run wins, the ones after it re-closing a line that has already ended, and a
/// blank before any words is dropped, having nothing above it to end.
fn close_at_blanks(lines: Vec<LyricLine>) -> Vec<LyricLine> {
    let mut sung: Vec<LyricLine> = Vec::with_capacity(lines.len());
    for line in lines {
        if !line.text.trim().is_empty() {
            sung.push(line);
            continue;
        }
        if let Some(previous) = sung.last_mut()
            && previous.end_ms.is_none()
        {
            previous.end_ms = line.at_ms;
        }
    }
    sung
}

/// Whether `text` carries timings, without building the sheet to find out.
///
/// The same reading [`parse`] takes, stopping at the first stamped line: a caller choosing where
/// to write a sheet, or which of two homes to believe, is asking only this and would otherwise
/// allocate every line to learn it.
#[must_use]
pub(super) fn is_timed(text: &str) -> bool {
    text.lines().any(|line| !split_stamps(line).0.is_empty())
}

/// [`split_gloss`] with both halves owned, which is what the two builders above store.
fn split_translation(line: &str) -> (String, Option<String>) {
    let (sung, gloss) = split_gloss(line);
    (sung.to_owned(), gloss.map(str::to_owned))
}

/// The `[offset:±ms]` tag, or zero.
///
/// A **positive** offset means the sheet runs early, so it comes off the stamps rather than onto
/// them. It is the only correction a hand-timed sheet carries, so ignoring it would leave exactly
/// the sheets that needed a nudge running wrong.
fn offset_ms(text: &str) -> i64 {
    text.lines()
        .filter_map(bracketed)
        .filter_map(|inner| inner.split_once(':'))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case("offset"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0)
}

/// The inside of a line that is nothing but one bracketed tag.
fn bracketed(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

fn is_id_tag(line: &str) -> bool {
    let Some(inner) = bracketed(line) else {
        return false;
    };
    let Some((key, _)) = inner.split_once(':') else {
        return false;
    };
    ID_TAG_KEYS.iter().any(|known| known.eq_ignore_ascii_case(key.trim()))
}

/// Peels the leading `[mm:ss.xx]` stamps off a line, returning them and whatever follows.
///
/// A list rather than one stamp because that is how the format spells a repeated chorus, so a
/// parser taking only the first silently loses every repeat.
fn split_stamps(line: &str) -> (Vec<i64>, &str) {
    let mut rest = line.trim_start();
    let mut stamps = Vec::new();
    while let Some(body) = rest.strip_prefix('[')
        && let Some((inner, tail)) = body.split_once(']')
        && let Some(at) = stamp_ms(inner)
    {
        stamps.push(at);
        rest = tail.trim_start();
    }
    (stamps, rest)
}

/// `mm:ss`, `mm:ss.xx` or `mm:ss.xxx` in milliseconds, taking `,` and `:` as decimal points too.
///
/// `None` for anything else, which is what drops every identification tag without a second rule
/// to keep in step with this one: a key that is not a number is not a time.
fn stamp_ms(inner: &str) -> Option<i64> {
    let (minutes, rest) = inner.split_once(':')?;
    let (seconds, fraction) = rest.split_once(['.', ',', ':']).unwrap_or((rest, ""));
    digits(minutes)?
        .checked_mul(60)?
        .checked_add(digits(seconds)?)?
        .checked_mul(1000)?
        .checked_add(fraction_ms(fraction)?)
}

/// A field that is nothing but ASCII digits. Rejects the sign `i64::from_str` would take, a
/// negative minute being a stamp nothing could seek to.
fn digits(field: &str) -> Option<i64> {
    let field = field.trim();
    if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}

/// The fractional field in milliseconds, so `.5`, `.50` and `.500` agree.
fn fraction_ms(fraction: &str) -> Option<i64> {
    /// What the first digit after the point is worth.
    const FIRST_PLACE: i64 = 100;

    let mut ms = 0;
    let mut place = FIRST_PLACE;
    for byte in fraction.trim().bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        // Past milliseconds `place` is zero, so a fourth digit is dropped rather than refused.
        ms += i64::from(byte - b'0') * place;
        place /= 10;
    }
    Some(ms)
}

/// Keep real enhanced-LRC markers separate from the printable text. Invalid
/// brackets are literal text. Limit per-line metadata even on a malformed tag.
fn word_stamps(line: &str, offset: i64) -> (Cow<'_, str>, Vec<(i64, usize)>) {
    let mut markers = Vec::new();
    if !line.contains('<') {
        return (Cow::Borrowed(line), markers);
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.bytes().take(32).position(|b| b == b'>')
            && let Some(at) = stamp_ms(&after[..close])
        {
            if markers.len() <= 512 {
                markers.push((at.saturating_sub(offset).max(0), out.len()));
            }
            rest = &after[close + 1..];
        } else {
            out.push('<');
            rest = after;
        }
    }
    out.push_str(rest);
    (Cow::Owned(out), markers)
}

fn word_ranges(markers: &[(i64, usize)], leading: usize, text: &str, start: i64) -> Vec<WordCue> {
    if markers.len() > 512
        || markers.first().is_some_and(|m| m.0 < start)
        || markers.windows(2).any(|w| w[0].0 >= w[1].0)
    {
        return Vec::new();
    }
    let mut words = Vec::new();
    for (i, &(at_ms, byte)) in markers.iter().enumerate() {
        let next = markers.get(i + 1);
        let from = byte.saturating_sub(leading);
        let to = next.map_or(text.len(), |m| m.1.saturating_sub(leading).min(text.len()));
        let Some(part) = text.get(from..to) else { break };
        let word = part.trim();
        if !word.is_empty() {
            let lo = from + part.len() - part.trim_start().len();
            words.push(WordCue { at_ms, end_ms: next.map(|m| m.0), bytes: lo..lo + word.len() });
        }
    }
    words
}

#[cfg(test)]
#[path = "tests/lrc_tests.rs"]
mod tests;
