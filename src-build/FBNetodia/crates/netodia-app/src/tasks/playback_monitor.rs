use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::services::playback_profiles;
use crate::state::AppState;
use crate::tasks::TaskSpawner;
use netodia_core::error::describe;
use netodia_engine::player::engine::handlers::{PlaybackMonitorContext, spawn_playback_monitor};
use netodia_engine::player::engine::state::lock_state;
use netodia_engine::player::engine::types::PersistedPlayback;
use netodia_store::database::{DbPool, queries};
use tokio::sync::watch;

struct PlaybackSnapshot {
    track: Option<(i64, u64)>,
    playback: PersistedPlayback,
}

pub fn spawn(spawner: &TaskSpawner, state: &AppState) {
    let (save, mut pending) = watch::channel(());
    let worker_state = state.clone();
    spawner.spawn_cancellable(move |shutdown| async move {
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                result = pending.changed() => if result.is_err() { break },
            }
            // A pause or one-off transition can coincide with the periodic tick.
            tokio::time::sleep(Duration::from_millis(250)).await;
            drop(pending.borrow_and_update());
            let finished = worker_state.playback_save_finished.lock().await;
            if *finished || shutdown.is_cancelled() {
                break;
            }
            save_snapshot(&worker_state).await;
        }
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
            save: save.clone(),
        },
    );

    let mut player = state.sinks.view_model.subscribe();
    let mut was_temporary =
        netodia_engine::player::engine::state::lock_state(&state.player_state).temporary.is_some();
    let player_state = state.player_state.clone();
    spawner.spawn_cancellable(move |shutdown| async move {
        let mut paused = false;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                event = player.changed() => if event.is_err() { break },
            }
            let now_paused =
                player.borrow_and_update().as_ref().is_some_and(|vm| vm.status == "paused");
            let temporary = lock_state(&player_state).temporary.is_some();
            if (now_paused && !paused) || was_temporary != temporary {
                save.send_replace(());
            }
            paused = now_paused;
            was_temporary = temporary;
        }
    });
    log::info!("Playback monitor started");
}

/// Wait for an in-flight save, take a final snapshot, and reject any queued ticks.
pub async fn flush_on_exit(state: &AppState) {
    let mut finished = state.playback_save_finished.lock().await;
    if !*finished {
        *finished = true;
        save_snapshot(state).await;
    }
}

async fn save_snapshot(state: &AppState) {
    let snapshot = {
        let player = lock_state(&state.player_state);
        PlaybackSnapshot {
            track: player
                .current_track()
                .filter(|track| !track.file_path.is_empty())
                .map(|track| (track.id, player.position_ms)),
            playback: player.to_persisted(),
        }
    };
    persist(&state.db, &state.paths.queue_path, snapshot).await;
    let state = state.clone();
    match tokio::task::spawn_blocking(move || playback_profiles::save_current(&state)).await {
        Ok(Ok(())) => log::debug!(target: "flagship_perf", "FBPERF snapshot_saved"),
        Ok(Err(error)) => log::warn!("Playback profile: {}", describe(&error)),
        Err(error) => log::warn!("Playback profile task: {error}"),
    }
}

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
    if (playback.playlist_tracks.is_empty() && playback.queue.track_ids.is_empty())
        || playback.playlist_tracks.iter().any(|track| track.file_path.is_empty())
    {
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
