//! Exercise the production backend, scanner and on-disk migrations with a
//! device-free mixer and a cancelled cloud session. No audio driver or OS
//! credential store is required on the Windows runner.
use std::path::PathBuf;
use std::sync::Arc;

use super::AppState;
use super::fixtures::{TestPlayback, seeded_root};
use crate::library;
use crate::library::scan::{OnStop, ScanOutcome};
use crate::services::settings::read_settings;
use netodia_core::error::AppError;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headless_scan_persists_track() -> Result<(), AppError> {
    let (_root, paths) = seeded_root()?;
    let settings = read_settings(&paths)?;
    let audio = TestPlayback::empty().await?;
    let (state, _channels) = AppState::init_backend(
        paths,
        tokio::runtime::Handle::current(),
        settings,
        audio.ctx.engine.clone(),
        Arc::default(),
        Some(crate::cloud::tests::service_without_network_for_test()),
    )
    .await?;

    // Its own directory rather than the shared corpus, and that is the assertion below:
    // this scans a folder and counts what lands, so the fixture set has to be exactly one.
    let fixtures = PathBuf::from(env!("NETODIA_REPO_ROOT")).join("crates/netodia/tests/fixtures");
    assert!(fixtures.join("silence-1s.flac").exists(), "fixture missing — regenerate with ffmpeg");

    let folder =
        library::settings::add_folder(&state, fixtures.to_string_lossy().into_owned()).await?;

    let outcome = library::scan::scan_folder(&state, folder.id, OnStop::Keep).await?;
    assert_eq!(
        outcome,
        ScanOutcome::Completed { inserted: 1 },
        "expected exactly the silence fixture to ingest"
    );

    let tracks = library::tracks::get_tracks(&state.db).await?;
    assert_eq!(tracks.len(), 1, "exactly one track should be in DB");

    let row = &tracks[0];
    assert_eq!(row.title, "Silence Fixture");
    assert_eq!(row.artist.as_deref(), Some("Test Artist"));
    assert_eq!(row.album.as_deref(), Some("Test Album"));
    Ok(())
}
