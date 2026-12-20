//! Lyrics returned by `NetEase` for cloud tracks.

use std::collections::HashMap;

use super::lrc;
use crate::state::AppState;
use netodia_core::entities::cloud::Lyrics as CloudLyrics;
use netodia_core::entities::lyrics::{LyricLine, Lyrics, LyricsOutcome, LyricsSource, WordCue};
use netodia_core::entities::track::TrackSummary;

pub(super) async fn look_up(state: &AppState, track: &TrackSummary) -> LyricsOutcome {
    let response = match state.cloud.lyrics(track.id).await {
        Ok(response) => response,
        Err(error) => {
            log::debug!(
                "netease lyrics for {}: {}",
                track.id,
                netodia_core::error::describe(&error)
            );
            return LyricsOutcome::Unavailable;
        }
    };

    parse_response(&response)
}

fn parse_response(response: &CloudLyrics) -> LyricsOutcome {
    let Some(mut sheet) = parse_yrc(&response.word_timed)
        .or_else(|| lrc::parse(&response.original, LyricsSource::Online))
    else {
        // Some songs have no original text but do have a translation. Showing that is still more
        // useful than an empty panel.
        return lrc::parse(&response.translation, LyricsSource::Online)
            .map_or(LyricsOutcome::Absent, LyricsOutcome::Sheet);
    };

    attach_parallel(&mut sheet.lines, &response.translation, |line, value| {
        line.translation = Some(value);
    });
    attach_parallel(&mut sheet.lines, &response.romanization, |line, value| {
        line.romanization = Some(value);
    });
    Lyrics::new(sheet.lines, LyricsSource::Online)
        .map_or(LyricsOutcome::Absent, LyricsOutcome::Sheet)
}

/// Accept YRC only when the entire timed body is usable. The same response's
/// ordinary LRC remains the fallback. No additional lyric request is issued.
fn parse_yrc(body: &str) -> Option<Lyrics> {
    let mut lines = Vec::new();
    for row in body.lines().map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('{')) {
        let (head, mut tail) = row.strip_prefix('[')?.split_once(']')?;
        let (start, duration) = head.split_once(',')?;
        let at = start.parse::<i64>().ok()?;
        let end = at.checked_add(duration.parse().ok()?)?;
        if at < 0 || end <= at {
            return None;
        }
        let mut text = String::new();
        let mut words = Vec::new();
        let mut previous = None;
        while !tail.is_empty() {
            let (stamp, rest) = tail.strip_prefix('(')?.split_once(')')?;
            let mut fields = stamp.split(',');
            let when = fields.next()?.parse::<i64>().ok()?;
            let until = when.checked_add(fields.next()?.parse().ok()?)?;
            fields.next()?.parse::<u32>().ok()?;
            if fields.next().is_some()
                || when < at
                || when >= end
                || until <= when
                || previous.is_some_and(|last| last >= when)
                || words.len() >= 512
            {
                return None;
            }
            previous = Some(when);
            let split = rest
                .match_indices('(')
                .find_map(|(i, _)| {
                    rest.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit).then_some(i)
                })
                .unwrap_or(rest.len());
            let start_byte = text.len();
            text.push_str(&rest[..split]);
            if !rest[..split].trim().is_empty() {
                words.push(WordCue {
                    at_ms: when,
                    end_ms: Some(until.min(end)),
                    bytes: start_byte..text.len(),
                });
            }
            tail = &rest[split..];
        }
        if words.is_empty() {
            return None;
        }
        lines.push(LyricLine {
            words,
            at_ms: Some(at),
            end_ms: Some(end),
            text,
            romanization: None,
            translation: None,
        });
    }
    lines.sort_by_key(|line| line.at_ms);
    Lyrics::new(lines, LyricsSource::Online)
}

/// Attach a parallel LRC by timestamp, falling back to row order for plain-text responses. Exact
/// timestamps are important: translations can omit instrumental gaps that remain in the original.
fn attach_parallel(
    target: &mut [LyricLine],
    parallel_text: &str,
    mut attach: impl FnMut(&mut LyricLine, String),
) {
    let Some(parallel) = lrc::parse(parallel_text, LyricsSource::Online) else { return };
    let by_time: HashMap<i64, &str> =
        parallel.lines.iter().filter_map(|line| Some((line.at_ms?, line.text.as_str()))).collect();
    let timed_parallel = !by_time.is_empty();
    let mut index = 0_usize;

    for line in target {
        let value = if timed_parallel {
            line.at_ms.and_then(|at| by_time.get(&at).copied())
        } else {
            let value = parallel.lines.get(index).map(|row| row.text.as_str());
            index = index.saturating_add(1);
            value
        };
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            attach(line, value.to_owned());
        }
    }
}

#[cfg(test)]
#[path = "tests/netease_tests.rs"]
mod tests;
