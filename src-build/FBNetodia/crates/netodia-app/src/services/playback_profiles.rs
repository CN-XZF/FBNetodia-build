//! One versioned playback snapshot per verified source in the Feng Bro Music profile.
use std::path::{Path, PathBuf};

use netodia_core::config::Paths;
use netodia_core::error::AppResult;
use netodia_core::utils::atomic_file::write_json_sync;
use netodia_engine::player::engine::state::{MAX_VOLUME, lock_state};
use netodia_engine::player::engine::types::PersistedPlayback;
use serde::{Deserialize, Serialize};

use crate::state::AppState;

const VERSION: u32 = 1;
static SAVE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeSource {
    #[default]
    Local,
    NetEase(i64),
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProfilePlayback {
    version: u32,
    pub source: ResumeSource,
    pub volume: u32,
    pub muted: bool,
    pub playback: PersistedPlayback,
}

impl ResumeSource {
    fn path(self, paths: &Paths) -> Option<PathBuf> {
        let filename = match self {
            Self::Local => "local.json".to_owned(),
            Self::NetEase(id) if id > 0 => format!("netease-{id}.json"),
            Self::NetEase(_) | Self::Unavailable => return None,
        };
        Some(paths.data_dir.join("playback-v1").join(filename))
    }
}

fn active_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join("playback-v1").join("active.json")
}

fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn startup_source(paths: &Paths) -> ResumeSource {
    load(&active_path(paths)).unwrap_or_default()
}

fn valid(snapshot: &ProfilePlayback, source: ResumeSource) -> bool {
    snapshot.version == VERSION
        && snapshot.source == source
        && snapshot.playback.playlist_tracks.iter().all(|track| {
            track.id > 0 && track.file_path.is_empty() == matches!(source, ResumeSource::NetEase(_))
        })
        && (!matches!(source, ResumeSource::NetEase(_))
            || snapshot.playback.queue.track_ids.is_empty())
}

pub fn read(paths: &Paths, source: ResumeSource) -> Option<ProfilePlayback> {
    let path = source.path(paths)?;
    [&path, &path.with_extension("prev.json")]
        .into_iter()
        .filter_map(|path| load::<ProfilePlayback>(path))
        .find(|snapshot| valid(snapshot, source))
}

/// The disk lock covers capture and write, including exit, so a delayed periodic
/// writer cannot replace the final snapshot with an earlier position.
pub fn save_current(state: &AppState) -> AppResult<()> {
    let _save = SAVE_LOCK.lock();
    let saved_source = startup_source(&state.paths);
    let snapshot = {
        let player = lock_state(&state.player_state);
        let online = player.queue.tracks.iter().any(|track| track.file_path.is_empty())
            || player.source.as_ref().is_some_and(|track| track.file_path.is_empty());
        let local = player.queue.tracks.iter().any(|track| !track.file_path.is_empty())
            || player.source.as_ref().is_some_and(|track| !track.file_path.is_empty());
        if online && local {
            return Ok(());
        }
        let source = if online {
            let session = state.cloud.status();
            match (player.cloud_queue_owner, session.account) {
                (Some((id, generation)), Some(account))
                    if id == account.id && generation == session.generation =>
                {
                    ResumeSource::NetEase(id)
                }
                _ => ResumeSource::Unavailable,
            }
        } else if local || saved_source == ResumeSource::Local {
            ResumeSource::Local
        } else {
            // While a saved online session is awaiting verification, there may
            // be no live queue at all. Keep the last valid snapshot in that case.
            return Ok(());
        };
        let mut playback = player.to_persisted();
        if playback.playlist_tracks.is_empty()
            && let Some(track) = player.current_track()
        {
            playback.playlist_tracks.push(track.as_ref().clone());
            playback.playlist_current_index = 0;
            playback.current_position_ms = Some(player.position_ms);
        }
        ProfilePlayback {
            version: VERSION,
            source,
            volume: player.volume.min(MAX_VOLUME),
            muted: player.is_muted,
            playback,
        }
    };
    write(&state.paths, &snapshot)?;
    write_json_sync(&active_path(&state.paths), &snapshot.source)
}

fn write(paths: &Paths, snapshot: &ProfilePlayback) -> AppResult<()> {
    let Some(path) = snapshot.source.path(paths) else { return Ok(()) };
    if let Some(previous) = load::<ProfilePlayback>(&path).filter(|p| valid(p, snapshot.source)) {
        write_json_sync(&path.with_extension("prev.json"), &previous)?;
    }
    write_json_sync(&path, snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use netodia_engine::player::engine::types::PersistableQueue;

    #[test]
    fn a_damaged_account_file_recovers_only_its_own_previous_snapshot() -> AppResult<()> {
        let root = tempfile::tempdir()?;
        let paths = Paths::rooted_at(root.path().to_path_buf());
        let account = ResumeSource::NetEase(42);
        let mut snapshot = ProfilePlayback {
            version: VERSION,
            source: account,
            volume: 32,
            muted: true,
            playback: PersistedPlayback {
                queue: PersistableQueue { track_ids: vec![], current_index: -1 },
                playlist_tracks: vec![],
                playlist_current_index: -1,
                current_position_ms: None,
            },
        };
        write(&paths, &snapshot)?;
        snapshot.volume = 63;
        write(&paths, &snapshot)?;
        std::fs::write(paths.data_dir.join("playback-v1/netease-42.json"), b"corrupt")?;
        assert_eq!(read(&paths, account).map(|snapshot| snapshot.volume), Some(32));
        assert!(read(&paths, ResumeSource::NetEase(7)).is_none());
        assert!(read(&paths, ResumeSource::Local).is_none());
        Ok(())
    }
}
