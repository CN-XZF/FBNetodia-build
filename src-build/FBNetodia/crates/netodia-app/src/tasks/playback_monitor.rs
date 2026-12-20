use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::services::playback_profiles;
use crate::state::AppState;
use crate::tasks::TaskSpawner;
use netodia_core::error::describe;
use netodia_engine::player::engine::handlers::{
    PlaybackMonitorContext, PlaybackSnapshot, SnapshotSink, spawn_playback_monitor,
};
use netodia_store::database::{DbPool, queries};

pub fn spawn(spawner: &TaskSpawner, state: &AppState) {
    let db = state.db.clone();
    let queue_path = state.paths.queue_path.clone();
    let saved_state = state.clone();
    let save: SnapshotSink = Arc::new(move |snapshot| {
        let db = db.clone();
        let queue_path = queue_path.clone();
        let state = saved_state.clone();
        Box::pin(async move {
            persist(&db, &queue_path, snapshot).await;
            save_profile(state).await;
        })
    });

    spawn_playback_monitor(
        &spawner.tracker,
        PlaybackMonitorContext {
            shutdown_token: spawner.shutdown.clone(),
            player_state: state.player_state.clone(),
            engine: state.engine.clone(),
            sinks: state.sinks.clone(),
            position_tx: state.position_tx.clone(),
            signal_path_tx: state.signal_path_tx.clone(),
            save,
        },
    );

    let mut player = state.sinks.view_model.subscribe();
    let mut was_temporary =
        netodia_engine::player::engine::state::lock_state(&state.player_state).temporary.is_some();
    let state = state.clone();
    spawner.spawn_cancellable(move |shutdown| async move {
        let mut paused = false;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                event = player.changed() => if event.is_err() { break },
            }
            let now_paused =
                player.borrow_and_update().as_ref().is_some_and(|vm| vm.status == "paused");
            let temporary = netodia_engine::player::engine::state::lock_state(&state.player_state)
                .temporary
                .is_some();
            if (now_paused && !paused) || was_temporary != temporary {
                save_profile(state.clone()).await;
            }
            paused = now_paused;
            was_temporary = temporary;
        }
    });
    log::info!("Playback monitor started");
}

async fn save_profile(state: AppState) {
    match tokio::task::spawn_blocking(move || playback_profiles::save_current(&state)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => log::warn!("Playback profile: {}", describe(&error)),
        Err(error) => log::warn!("Playback profile task: {error}"),
    }
}

/// Write one periodic snapshot down: the resume position into the database and the queue into
/// `queue.json`.
///
/// Survives SIGKILL and a crash; the authoritative final snapshot is still `shutdown`'s on a
/// clean exit. Both failures are warnings — the next tick writes the same thing 30 s later.
async fn persist(db: &DbPool, queue_path: &Path, snapshot: PlaybackSnapshot) {
    if let Some((track_id, position_ms)) = snapshot.track
        && let Err(e) = queries::track::update_last_position(
            db,
            track_id,
            i64::try_from(position_ms).unwrap_or(i64::MAX),
        )
        .await
    {
        log::warn!("periodic save: update_last_position {track_id}: {}", describe(&e));
    }

    let path: PathBuf = queue_path.to_path_buf();
    let playback = snapshot.playback;
    // Keep the legacy fallback exclusively local for rollback to an earlier build.
    if playback.playlist_tracks.iter().any(|track| track.file_path.is_empty()) {
        return;
    }
    let join = tokio::task::spawn_blocking(move || {
        netodia_core::utils::atomic_file::write_json_sync(&path, &playback)
    })
    .await;
    match join {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log::warn!("periodic save: write queue.json: {}", describe(&e)),
        Err(e) => log::warn!("periodic save: spawn_blocking: {}", describe(&e)),
    }
}

#[cfg(test)]
#[path = "tests/playback_monitor_tests.rs"]
mod tests;
