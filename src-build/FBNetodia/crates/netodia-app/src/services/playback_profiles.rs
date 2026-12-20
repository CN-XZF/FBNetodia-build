//! One versioned playback snapshot per verified source in the Feng Bro Music profile.
use std::path::{Path, PathBuf};

use netodia_core::config::Paths;
use netodia_core::entities::track::TrackSummary;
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

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProfilePlayback {
    version: u32,
    pub source: ResumeSource,
    pub volume: u32,
    pub muted: bool,
    pub playback: PersistedPlayback,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct TemporaryScope {
    origin: ResumeSource,
    owner: ResumeSource,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct TemporaryTrack {
    version: u32,
    scope: TemporaryScope,
    pub track: TrackSummary,
    pub position_ms: u64,
    pub volume: u32,
    pub muted: bool,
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

fn temporary_marker(paths: &Paths) -> PathBuf {
    paths.data_dir.join("playback-v1/temporary.json")
}

fn temporary_path(paths: &Paths, source: ResumeSource) -> Option<PathBuf> {
    source.path(paths).map(|path| path.with_extension("temporary.json"))
}

pub fn temporary_account(paths: &Paths) -> Option<i64> {
    let scope: TemporaryScope = load(&temporary_marker(paths))?;
    if scope.origin != startup_source(paths) {
        return None;
    }
    match scope.owner {
        ResumeSource::NetEase(id) if id > 0 => Some(id),
        _ => None,
    }
}

pub(crate) fn read_temporary(
    paths: &Paths,
    origin: ResumeSource,
    authorized_account: Option<i64>,
) -> Option<TemporaryTrack> {
    let scope: TemporaryScope = load(&temporary_marker(paths))?;
    if scope.origin != origin
        || scope.owner == ResumeSource::Unavailable
        || (matches!(origin, ResumeSource::NetEase(_))
            && !authorized_account.is_some_and(|id| origin == ResumeSource::NetEase(id)))
        || (matches!(scope.owner, ResumeSource::NetEase(_))
            && !authorized_account.is_some_and(|id| scope.owner == ResumeSource::NetEase(id)))
    {
        return None;
    }
    let saved: TemporaryTrack = load(&temporary_path(paths, scope.owner)?)?;
    (saved.version == VERSION
        && saved.scope == scope
        && saved.track.id > 0
        && (!saved.track.file_path.is_empty() || matches!(scope.owner, ResumeSource::NetEase(_))))
    .then_some(saved)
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
        && (snapshot.playback.playlist_current_index == -1
            || usize::try_from(snapshot.playback.playlist_current_index)
                .is_ok_and(|index| index < snapshot.playback.playlist_tracks.len()))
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
    let session = state.cloud.status();
    let live = session.account.map(|account| (account.id, session.generation));
    let temporary = {
        let player = lock_state(&state.player_state);
        player.temporary.as_ref().map(|temporary| {
            let track = player.current_track()?;
            // The origin was saved before the one-off was installed. A change
            // that lost its anchor cannot be resumed using the older disk queue.
            if !temporary
                .anchor
                .as_ref()
                .zip(player.queue.get_current())
                .is_some_and(|(anchor, current)| std::sync::Arc::ptr_eq(anchor, current))
            {
                return None;
            }
            let origin = if player.queue.tracks.iter().all(|track| !track.file_path.is_empty()) {
                ResumeSource::Local
            } else if live.is_some() && player.cloud_queue_owner == live {
                ResumeSource::NetEase(live?.0)
            } else {
                return None;
            };
            let owner = if track.file_path.is_empty() {
                if temporary.online_owner != live {
                    return None;
                }
                ResumeSource::NetEase(live?.0)
            } else {
                origin
            };
            (saved_source == origin).then(|| TemporaryTrack {
                version: VERSION,
                scope: TemporaryScope { origin, owner },
                track: track.as_ref().clone(),
                position_ms: player.position_ms,
                volume: player.volume.min(MAX_VOLUME),
                muted: player.is_muted,
            })
        })
    };
    match temporary {
        Some(Some(temporary)) => {
            if let Some(path) = temporary_path(&state.paths, temporary.scope.owner) {
                write_json_sync(&path, &temporary)?;
                return write_json_sync(&temporary_marker(&state.paths), &temporary.scope);
            }
            return Ok(());
        }
        Some(None) => return remove_temporary_marker(&state.paths),
        None => {}
    }
    let snapshot = {
        let player = lock_state(&state.player_state);
        if player.temporary.is_some() {
            return Ok(());
        }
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
    if load::<ResumeSource>(&active_path(&state.paths)) != Some(snapshot.source) {
        write_json_sync(&active_path(&state.paths), &snapshot.source)?;
    }
    remove_temporary_marker(&state.paths)
}

fn remove_temporary_marker(paths: &Paths) -> AppResult<()> {
    match std::fs::remove_file(temporary_marker(paths)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn write(paths: &Paths, snapshot: &ProfilePlayback) -> AppResult<()> {
    let Some(path) = snapshot.source.path(paths) else { return Ok(()) };
    if let Some(previous) = load::<ProfilePlayback>(&path).filter(|p| valid(p, snapshot.source)) {
        if &previous == snapshot {
            return Ok(());
        }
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
        snapshot.playback.playlist_current_index = 17;
        write_json_sync(&paths.data_dir.join("playback-v1/netease-42.json"), &snapshot)?;
        assert_eq!(read(&paths, account).map(|snapshot| snapshot.volume), Some(32));
        std::fs::write(paths.data_dir.join("playback-v1/netease-42.json"), b"corrupt")?;
        assert_eq!(read(&paths, account).map(|snapshot| snapshot.volume), Some(32));
        assert!(read(&paths, ResumeSource::NetEase(7)).is_none());
        assert!(read(&paths, ResumeSource::Local).is_none());
        Ok(())
    }

    #[test]
    fn a_remote_one_off_over_local_playback_requires_the_same_verified_account() -> AppResult<()> {
        let root = tempfile::tempdir()?;
        let paths = Paths::rooted_at(root.path().to_path_buf());
        let scope =
            TemporaryScope { origin: ResumeSource::Local, owner: ResumeSource::NetEase(42) };
        let track = serde_json::from_value(serde_json::json!({
            "id": 42, "file_path": "", "file_name": "", "title": "Synthetic",
            "duration_ms": 180_000
        }))
        .map_err(netodia_core::error::AppError::io_source)?;
        let saved = TemporaryTrack {
            version: VERSION,
            scope,
            track,
            position_ms: 133_000,
            volume: 40,
            muted: false,
        };
        let path = temporary_path(&paths, scope.owner)
            .ok_or_else(|| netodia_core::error::AppError::Validation("invalid scope".into()))?;
        write_json_sync(&path, &saved)?;
        write_json_sync(&temporary_marker(&paths), &scope)?;
        assert_eq!(temporary_account(&paths), Some(42));
        assert!(read_temporary(&paths, ResumeSource::Local, None).is_none());
        assert!(read_temporary(&paths, ResumeSource::Local, Some(7)).is_none());
        assert_eq!(
            read_temporary(&paths, ResumeSource::Local, Some(42)).map(|item| item.position_ms),
            Some(133_000)
        );
        Ok(())
    }
}
