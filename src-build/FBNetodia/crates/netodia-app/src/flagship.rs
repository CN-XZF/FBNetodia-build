//! Versioned interface between the flagship shell and the existing app services.

use std::future::Future;
use std::sync::Arc;

use netodia_core::entities::track::TrackSummary;
use netodia_engine::player::engine::state::{PlayerState, lock_state, play_track_inner};
use netodia_engine::player::engine::types::{PlaybackStatus, RepeatMode};
use netodia_store::database::queries;

use crate::cloud::SessionStatus;
use crate::library::playback::switch_to_local;
use crate::library::queue::load_saved_queue;
use crate::platforms::{Operation, Platform, PlaylistKey, TrackKey};
use crate::services::playback_profiles::{self, ResumeSource};
use crate::state::{AppState, PlaybackContext};

pub const CONTRACT_VERSION: u32 = 1;

/// A `NetEase` guest still has a session generation. Never use an account copied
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
    Cancelled,
    Offline,
    SessionChanged,
    Denied,
    Unavailable,
}

/// The occurrence is scoped to this source and queue revision. A repeated
/// track has one `TrackKey` and a distinct occurrence for each queue entry.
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
    let active_queue = queue_ref(&state);
    let return_point = state.temporary.as_ref().and_then(|temporary| {
        let index = state.queue.current_index?;
        let occurrence = *state.queue.play_order.get(index)?;
        let current = state.queue.get_current()?;
        Arc::ptr_eq(temporary.anchor.as_ref()?, current)
            .then(|| active_queue.clone().map(|queue| ReturnPoint { queue, occurrence }))
            .flatten()
    });
    PlaybackSnapshot {
        actual_track: state.current_track().map(|track| track_key(track)),
        active_queue,
        status: state.status,
        position_ms: state.position_ms,
        duration_ms: state.duration_ms,
        volume: state.volume,
        is_muted: state.is_muted,
        repeat_mode: state.queue.repeat_mode,
        shuffle_enabled: state.queue.shuffle_enabled,
        return_point,
    }
}

/// Read the active local queue separately so position ticks never copy the list.
pub fn local_queue_snapshot(ctx: &PlaybackContext) -> Option<QueueSnapshot> {
    let state = lock_state(&ctx.player_state);
    let queue = queue_ref(&state).filter(|queue| queue.source == SourceScope::Local)?;
    let order = &state.queue.play_order;
    Some(QueueSnapshot {
        queue,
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

fn queue_ref(state: &PlayerState) -> Option<QueueRef> {
    let queue = &state.queue;
    if queue.is_empty() {
        return None;
    }
    let source = if queue.tracks.iter().all(|track| !track.file_path.is_empty()) {
        SourceScope::Local
    } else if queue.tracks.iter().all(|track| track.file_path.is_empty()) {
        let (id, generation) = state.cloud_queue_owner?;
        SourceScope::NetEase { account: Some(id.to_string()), generation }
    } else {
        return None;
    };
    Some(QueueRef { source, revision: queue.version })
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
            Ok((id, generation)) => start_local_reserved(&ctx, &[id], id, generation, false).await,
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
    ids: &[i64],
    id: i64,
    generation: u64,
    temporary: bool,
) -> PlaybackRequestState {
    use PlaybackRequestState::{Failed, Started, Superseded};

    let rows = queries::track::get_track_summaries_by_ids(&ctx.db, ids).await;
    if !ctx.engine.is_playback_request_current(generation) {
        return Superseded;
    }
    let Ok(rows) = rows else {
        return Failed(PlaybackFailure::LibraryUnavailable);
    };
    let tracks: Vec<_> =
        rows.into_iter().filter(|track| !track.file_path.is_empty()).map(Arc::new).collect();
    let Some((index, track)) = tracks.iter().enumerate().find(|(_, track)| track.id == id) else {
        return Failed(PlaybackFailure::TrackMissing);
    };
    let track = track.clone();
    let result = switch_to_local(ctx, generation, track.clone(), None, move |state| {
        state.cloud_stream = None;
        if temporary {
            state.mark_temporary(None);
        } else {
            state.cloud_queue_owner = None;
            state.temporary = None;
            state.queue.clear();
            state.queue.add_tracks(tracks);
            state.queue.current_index = Some(index);
            if state.queue.shuffle_enabled {
                state.queue.shuffle_play_order_in_place(&mut rand::rng(), true);
            }
        }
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

/// Play one result without replacing either source's regular queue.
pub fn play_once(
    state: &AppState,
    source: &SourceScope,
    track: &TrackKey,
) -> impl Future<Output = PlaybackRequestState> + Send + use<> {
    let selected = scoped_track(state, source, track)
        .map(|id| (vec![id], id, state.cloud_playback.reserve_queue_selection()));
    play_scoped(state.clone(), source.clone(), selected, true)
}

/// Replace only the selected source with the currently loaded group. Other
/// sources keep their last saved queue and progress.
pub fn play_search_group(
    state: &AppState,
    request: &SearchRequest,
    group: &SearchGroup,
    start: Option<&TrackKey>,
) -> impl Future<Output = PlaybackRequestState> + Send + use<> {
    let selected = (|| {
        if !group.belongs_to(request, &live_scope(state, &group.source)) {
            return Err(PlaybackFailure::SessionChanged);
        }
        let SearchGroupState::Ready { tracks, .. } = &group.state else {
            return Err(PlaybackFailure::TrackMissing);
        };
        let start = start
            .or_else(|| tracks.first().map(|track| &track.key))
            .ok_or(PlaybackFailure::TrackMissing)?;
        if !tracks.iter().any(|track| &track.key == start) {
            return Err(PlaybackFailure::TrackMissing);
        }
        let id = scoped_track(state, &group.source, start)?;
        let ids = tracks
            .iter()
            .map(|track| scoped_track(state, &group.source, &track.key))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((ids, id, state.cloud_playback.reserve_queue_selection()))
    })();
    play_scoped(state.clone(), group.source.clone(), selected, false)
}

fn live_scope(state: &AppState, source: &SourceScope) -> SourceScope {
    match source {
        SourceScope::Local => SourceScope::Local,
        SourceScope::NetEase { .. } => SourceScope::netease(&state.cloud.status()),
    }
}

fn scoped_track(
    state: &AppState,
    source: &SourceScope,
    track: &TrackKey,
) -> Result<i64, PlaybackFailure> {
    if live_scope(state, source) != *source {
        return Err(PlaybackFailure::SessionChanged);
    }
    let signed_in = matches!(source, SourceScope::NetEase { account: Some(_), .. });
    if track.platform != source.platform()
        || !track.platform.allows(Operation::Play, signed_in, true)
    {
        return Err(PlaybackFailure::Denied);
    }
    track.internal_id(source.platform()).map_err(|_| PlaybackFailure::InvalidTrack)
}

/// Resume a remembered source without clearing the currently playing queue on failure.
pub fn continue_source(
    state: &AppState,
    scope: &SourceScope,
) -> impl Future<Output = PlaybackRequestState> + Send + use<> {
    let scope = scope.clone();
    let generation = (live_scope(state, &scope) == scope)
        .then(|| state.cloud_playback.reserve_queue_selection());
    let state = state.clone();
    async move {
        use PlaybackRequestState::{Failed, Started, Superseded};
        let Some(generation) = generation else { return Failed(PlaybackFailure::SessionChanged) };
        let source = match &scope {
            SourceScope::Local => ResumeSource::Local,
            SourceScope::NetEase { account: Some(id), .. } => {
                let Ok(id) = id.parse() else { return Failed(PlaybackFailure::Denied) };
                ResumeSource::NetEase(id)
            }
            SourceScope::NetEase { account: None, .. } => return Failed(PlaybackFailure::Denied),
        };
        let wanted = state.clone();
        let save =
            tokio::task::spawn_blocking(move || playback_profiles::save_current(&wanted)).await;
        if !state.engine.is_playback_request_current(generation) {
            return Superseded;
        }
        if !matches!(save, Ok(Ok(()))) {
            return Failed(PlaybackFailure::LibraryUnavailable);
        }
        let saved = load_saved_queue(&state, source).await;
        if !state.engine.is_playback_request_current(generation) {
            return Superseded;
        }
        if live_scope(&state, &scope) != scope {
            return Failed(PlaybackFailure::SessionChanged);
        }
        let saved = match saved {
            Ok(Some(saved)) => saved,
            Ok(None) => return Failed(PlaybackFailure::TrackMissing),
            Err(_) => return Failed(PlaybackFailure::LibraryUnavailable),
        };
        let result = match scope {
            SourceScope::Local => {
                let audio = saved.audio;
                let track = saved.tracks[saved.index].clone();
                switch_to_local(
                    &state.playback_ctx(),
                    generation,
                    track.clone(),
                    Some(&audio),
                    |player| {
                        player.cloud_stream = None;
                        player.cloud_queue_owner = None;
                        player.temporary = None;
                        player.volume = audio.volume;
                        player.pre_mute_volume = audio.volume;
                        player.is_muted = audio.muted;
                        player.queue.clear();
                        player.queue.add_tracks(saved.tracks);
                        player.queue.current_index = Some(saved.index);
                        play_track_inner(player, track, Some(audio.position_ms))
                    },
                )
                .await
            }
            SourceScope::NetEase { generation: session, .. } => state
                .cloud_playback
                .play_flagship_saved(generation, session, saved)
                .await
                .map(|result| result.started),
        };
        match result {
            Ok(true) => Started,
            Ok(false) => Superseded,
            Err(_) if !state.engine.is_playback_request_current(generation) => Superseded,
            Err(_) => Failed(PlaybackFailure::AudioUnavailable),
        }
    }
}

async fn play_scoped(
    state: AppState,
    source: SourceScope,
    selected: Result<(Vec<i64>, i64, u64), PlaybackFailure>,
    temporary: bool,
) -> PlaybackRequestState {
    use PlaybackRequestState::{Failed, Started, Superseded};
    let (ids, id, generation) = match selected {
        Ok(selection) => selection,
        Err(error) => return Failed(error),
    };
    let outgoing = state.clone();
    let saved =
        tokio::task::spawn_blocking(move || playback_profiles::save_current(&outgoing)).await;
    if !state.engine.is_playback_request_current(generation) {
        return Superseded;
    }
    if !matches!(saved, Ok(Ok(()))) {
        return Failed(PlaybackFailure::LibraryUnavailable);
    }
    if live_scope(&state, &source) != source {
        return Failed(PlaybackFailure::SessionChanged);
    }
    let SourceScope::NetEase { generation: session, .. } = source else {
        return start_local_reserved(&state.playback_ctx(), &ids, id, generation, temporary).await;
    };
    let result = if temporary {
        state.cloud_playback.play_flagship_once(id, generation, session).await
    } else {
        state.cloud_playback.play_flagship_group((generation, session), &ids, id).await
    };
    match result {
        Ok(result) if result.started => Started,
        Ok(_) => Superseded,
        Err(_) if !state.engine.is_playback_request_current(generation) => Superseded,
        Err(_) => Failed(PlaybackFailure::AudioUnavailable),
    }
}

#[cfg(test)]
#[path = "flagship_tests.rs"]
mod tests;
