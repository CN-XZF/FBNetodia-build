//! Each switch writes its own field.
//!
//! The sheet and reading switches ship on, while directory lookup is opt-in.

use super::{set_lyrics_enabled, set_lyrics_online_enabled, set_lyrics_romanization_shown};
use crate::services;
use crate::state::fixtures::seeded_root;
use netodia_core::error::AppError;

/// The three switches as they sit on disk, in declaration order.
fn stored(paths: &netodia_core::config::Paths) -> Result<(bool, bool, bool), AppError> {
    let lyrics = services::settings::read_settings(paths)?.lyrics;
    Ok((lyrics.lyrics_enabled, lyrics.lyrics_online_enabled, lyrics.lyrics_romanization_shown))
}

#[test]
fn disabling_lyrics_leaves_the_other_two_alone() -> Result<(), AppError> {
    let (_tmp, paths) = seeded_root()?;

    set_lyrics_enabled(&paths, false)?;

    assert_eq!(stored(&paths)?, (false, false, true));
    Ok(())
}

#[test]
fn enabling_the_lookup_leaves_the_other_two_alone() -> Result<(), AppError> {
    let (_tmp, paths) = seeded_root()?;

    set_lyrics_online_enabled(&paths, true)?;

    assert_eq!(stored(&paths)?, (true, true, true));
    Ok(())
}

#[test]
fn hiding_the_romanization_leaves_the_other_two_alone() -> Result<(), AppError> {
    let (_tmp, paths) = seeded_root()?;

    set_lyrics_romanization_shown(&paths, false)?;

    assert_eq!(stored(&paths)?, (true, false, false));
    Ok(())
}

#[test]
fn a_switch_written_twice_keeps_the_second_answer() -> Result<(), AppError> {
    let (_tmp, paths) = seeded_root()?;

    set_lyrics_online_enabled(&paths, true)?;
    set_lyrics_online_enabled(&paths, false)?;

    assert_eq!(stored(&paths)?, (true, false, true));
    Ok(())
}
