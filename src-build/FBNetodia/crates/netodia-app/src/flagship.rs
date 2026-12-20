//! Versioned interface between the flagship shell and the existing app services.

use std::future::Future;
use std::sync::Arc;

use netodia_core::entities::track::TrackSummary;
use netodia_engine::player::engine::state::{PlayerState, lock_state, play_track_inner};
use netodia_engine::player::engine::types::{PlaybackStatus, RepeatMode};
use netodia_store::database::queries;

use crate::cloud::SessionStatus;
use crate::library::playback::switch_to_local;
use crate::platforms::{Operation, Platform, PlaylistKey, TrackKey};
use crate::state::PlaybackContext;

pub const CONTRACT_VERSION: u32 = 1;

/// A NetEase guest still has a session generation. Never use an account copied
/// from a browse row to decide whether a response belongs to the live session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceScope {
    Local,
    NetEase { account: Option<String>, generation: u64 },
}

impl SourceScope {
    pub fn netease(session: &SessionStatus) -> Self {
        Self::NetEase {
            account: session.account.as_ref().map(|account| account.id.to_string()),
            generation: session.generation,
        }
    }

    pub const fn platform(&self) -> Platform {
        match self {
            Self::Local => Platform::Local,
            Self::NetEase { .. } => Platform::NetEase,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRequest {
    pub id: u64,
    pub keyword: String,
    pub sources: Vec<SourceScope>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchGroup {
    pub request_id: u64,
    pub source: SourceScope,
    pub state: SearchGroupState,
}

impl SearchGroup {
    /// Match the current query and the live scope separately. A query can still
    /// be active while the account that supplied its data has signed out.
    pub fn belongs_to(&self, request: &SearchRequest, live_scope: &SourceScope) -> bool {
        self.request_id == request.id
            && self.source == *live_scope
            && request.sources.contains(&self.source)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchGroupState {
    Loading,
    Ready { tracks: Vec<SearchTrack>, next_page: Option<String> },
    Failed(SearchFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchTrack {
    pub key: TrackKey,
    pub title: String,
    pub artist: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFailure {
    Offline,
    SessionChanged,
    Denied,
    Unavailable,
}

/// The occurrence is scoped to this source and queue revision. A repeated
/// track has one TrackKey and a distinct occurrence for each queue entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueEntry {
    pub occurrence: usize,
    pub track: TrackKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueRef {
    pub source: SourceScope,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueSnapshot {
    pub queue: QueueRef,
    pub playlist: Option<PlaylistKey>,
    pub entries: Vec<QueueEntry>,
    pub current_occurrence: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReturnPoint {
    pub queue: QueueRef,
    pub occurrence: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackCommand {
    StartLocal { track: TrackKey },
    PlayOnce { source: SourceScope, track: TrackKey },
    PlayGroup { request_id: u64, source: SourceScope, start: Option<TrackKey> },
    ContinueSource(SourceScope),
    Resume,
    Previous,
    Next,
    Pause,
    Seek { position_ms: u64 },
    Cancel { request_id: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackFailure {
    Denied,
    InvalidTrack,
    TrackMissing,
    LibraryUnavailable,
    AudioUnavailable,
    SessionChanged,
}

/// Pending operations belong to a request. A preparation or failure can be
/// displayed alongside the transport state of a track already on the deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackRequestState {
    Preparing,
    Started,
    Superseded,
    Failed(PlaybackFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaybackSnapshot {
    pub actual_track: Option<TrackKey>,
    pub active_queue: Option<QueueRef>,
    pub status: PlaybackStatus,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: u32,
    pub is_muted: bool,
    pub repeat_mode: RepeatMode,
    pub shuffle_enabled: bool,
    pub return_point: Option<ReturnPoint>,
}

/// Read transport state from the same player used by the bottom bar.
pub fn playback_snapshot(ctx: &PlaybackContext) -> PlaybackSnapshot {
    let state = lock_state(&ctx.player_state);
    PlaybackSnapshot {
        actual_track: state.current_track().map(|track| track_key(track)),
        active_queue: local_queue_ref(&state),
        status: state.status,
        position_ms: state.position_ms,
        duration_ms: state.duration_ms,
        volume: state.volume,
        is_muted: state.is_muted,
        repeat_mode: state.queue.repeat_mode,
        shuffle_enabled: state.queue.shuffle_enabled,
        return_point: None,
    }
}

/// Read the active local queue separately so position ticks never copy the list.
pub fn local_queue_snapshot(ctx: &PlaybackContext) -> Option<QueueSnapshot> {
    let state = lock_state(&ctx.player_state);
    let order = &state.queue.play_order;
    Some(QueueSnapshot {
        queue: local_queue_ref(&state)?,
        playlist: None,
        entries: order
            .iter()
            .filter_map(|&occurrence| {
                let track = state.queue.tracks.get(occurrence)?;
                Some(QueueEntry { occurrence, track: track_key(track) })
            })
            .collect(),
        current_occurrence: state.queue.current_index.and_then(|i| order.get(i).copied()),
    })
}

/// The legacy engine recognizes cloud rows by the empty local path.
pub fn track_key(track: &TrackSummary) -> TrackKey {
    let platform = if track.file_path.is_empty() { Platform::NetEase } else { Platform::Local };
    TrackKey { platform, original: track.id.to_string() }
}

fn local_queue_ref(state: &PlayerState) -> Option<QueueRef> {
    // A legacy remote queue doesn't retain a verified account scope.
    let queue = &state.queue;
    (!queue.is_empty() && queue.tracks.iter().all(|track| !track.file_path.is_empty()))
        .then_some(QueueRef { source: SourceScope::Local, revision: queue.version })
}

/// Start an explicitly selected local song as a one-track queue. Reserve at
/// click dispatch before the caller spawns the returned future.
pub fn start_local_track(
    ctx: &PlaybackContext,
    key: &TrackKey,
) -> impl Future<Output = PlaybackRequestState> + Send + use<> {
    let request = local_request(ctx, key);
    let ctx = ctx.clone();
    async move {
        match request {
            Ok((id, generation)) => start_local_reserved(&ctx, id, generation).await,
            Err(failure) => PlaybackRequestState::Failed(failure),
        }
    }
}

fn local_request(ctx: &PlaybackContext, key: &TrackKey) -> Result<(i64, u64), PlaybackFailure> {
    if key.platform != Platform::Local || !key.platform.allows(Operation::Play, false, true) {
        return Err(PlaybackFailure::Denied);
    }
    let id = key.internal_id(Platform::Local).map_err(|_| PlaybackFailure::InvalidTrack)?;
    Ok((id, ctx.engine.reserve_selection()))
}

async fn start_local_reserved(
    ctx: &PlaybackContext,
    id: i64,
    generation: u64,
) -> PlaybackRequestState {
    use PlaybackRequestState::{Failed, Started, Superseded};

    let rows = queries::track::get_track_summaries_by_ids(&ctx.db, &[id]).await;
    if !ctx.engine.is_playback_request_current(generation) {
        return Superseded;
    }
    let Ok(rows) = rows else {
        return Failed(PlaybackFailure::LibraryUnavailable);
    };
    let Some(track) = rows.into_iter().next().filter(|track| !track.file_path.is_empty()) else {
        return Failed(PlaybackFailure::TrackMissing);
    };
    let track = Arc::new(track);
    let result = switch_to_local(ctx, generation, track.clone(), move |state| {
        state.cloud_stream = None;
        state.cloud_queue_owner = None;
        state.queue.clear();
        state.queue.add_tracks(vec![track.clone()]);
        state.queue.current_index = Some(0);
        play_track_inner(state, track, None)
    })
    .await;
    match result {
        Ok(true) => Started,
        Ok(false) => Superseded,
        Err(_) if !ctx.engine.is_playback_request_current(generation) => Superseded,
        Err(_) => Failed(PlaybackFailure::AudioUnavailable),
    }
}

#[cfg(test)]
#[path = "flagship_tests.rs"]
mod tests;
