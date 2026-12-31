//! Joins typed `NetEase` stream tickets to the native decoder and output engine.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use netodia_audio::player::source::audio::{AudioSource, Shape, SourceFormat};
use netodia_audio::player::source::buffered::BufferedAudioSource;
use netodia_audio::player::source::file_decode::FileDecoder;
use netodia_core::entities::cloud::{Account, Quality, Song, StreamTicket};
use netodia_core::entities::track::TrackSummary;
use netodia_core::error::{AppError, AppResult};
use netodia_core::utils::toast::{self, ToastKind};
use netodia_engine::player::engine::backend::PlaybackEngine;
use netodia_engine::player::engine::event_sink::{ExternalTrackPlayback, PlayerSinks};
use netodia_engine::player::engine::queue::QueueState;
use netodia_engine::player::engine::state::{PlayerStateHandle, lock_state, with_state_emit};
use netodia_engine::player::engine::types::{PlaybackStatus, RepeatMode};
use netodia_net::services::net::range_reader::RangeReader;
use netodia_playback::player::playback::output::OutputFormat;
use netodia_playback::player::playback::replaygain::TrackReplayGain;
use parking_lot::RwLock;

use crate::cloud::{CloudService, QrStatus, SessionStatus};
use crate::library::{playback::ResumeAudio, queue::SavedQueue};
use tokio::sync::watch;

/// A row activation keeps the transport preference; an explicit order choice replaces it.
#[derive(Clone, Copy)]
pub enum CloudQueueShuffle {
    Preserve,
    Ordered,
    Shuffle,
}

impl CloudQueueShuffle {
    fn enabled(self, current: bool) -> bool {
        match self {
            Self::Preserve => current,
            Self::Ordered => false,
            Self::Shuffle => true,
        }
    }
}

#[derive(Clone)]
struct CloudQueuePlan {
    tracks: Vec<Arc<TrackSummary>>,
    start_index: usize,
    shuffle: CloudQueueShuffle,
    session_generation: u64,
    audio: Option<ResumeAudio>,
}

impl CloudQueuePlan {
    fn apply(self, queue: &mut QueueState, rng: &mut impl rand::Rng) {
        let shuffle = self.shuffle.enabled(queue.shuffle_enabled);
        queue.clear();
        queue.add_tracks(self.tracks);
        let _ = queue.skip_to_index(self.start_index);
        if self.audio.is_some() {
            // A saved queue already stores the actual playback order.
            queue.shuffle_enabled = shuffle;
        } else if shuffle {
            queue.shuffle_play_order_in_place(rng, true);
        } else {
            queue.unshuffle();
        }
    }
}

enum QueueUpdate {
    Clear,
    Preserve,
    Replace(CloudQueuePlan),
    Temporary(u64),
}

struct ReservedPlayback {
    song_id: i64,
    quality: Quality,
    volume: f64,
    speed: f64,
    start_position: Option<Duration>,
    generation: u64,
    keep_paused: bool,
    queue_update: QueueUpdate,
}

struct ActiveStreamTicket {
    ticket: StreamTicket,
    quality: Quality,
    expires_at: Instant,
    reader: Option<RangeReader>,
}

impl Clone for ActiveStreamTicket {
    fn clone(&self) -> Self {
        Self {
            ticket: self.ticket.clone(),
            quality: self.quality,
            expires_at: self.expires_at,
            reader: self.reader.as_ref().map(RangeReader::reopen),
        }
    }
}

struct ResolvedCloudTrack {
    active_ticket: ActiveStreamTicket,
    source: BufferedAudioSource,
    summary: Arc<TrackSummary>,
    cover_url: Option<String>,
    reused: bool,
}

impl ActiveStreamTicket {
    fn is_valid_for(&self, song_id: i64, quality: Quality) -> bool {
        self.ticket.song_id == song_id
            && self.quality == quality
            && self.expires_at > Instant::now()
    }
}

/// Result of resolving and handing a cloud track to the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudPlaybackResult {
    /// False when a newer play, pause, stop, or account transition superseded this request.
    pub started: bool,
    /// The server marked the track as a limited trial.
    pub trial: bool,
}

/// Application-level orchestration for direct, buffered `NetEase` playback.
#[derive(Clone)]
pub struct CloudPlayback {
    cloud: CloudService,
    http: reqwest::Client,
    artwork_dir: PathBuf,
    engine: Arc<PlaybackEngine>,
    player_state: Arc<PlayerStateHandle>,
    sinks: Arc<PlayerSinks>,
    quality: Arc<RwLock<Quality>>,
    highest_source: Arc<AtomicBool>,
    queue_generation: Arc<AtomicU64>,
    pending_queue_playback_generation: Arc<AtomicU64>,
    listening_generation: Arc<AtomicU64>,
    decoder_generation: Arc<AtomicU64>,
    active_stream_ticket: Arc<RwLock<Option<ActiveStreamTicket>>>,
    cover_task: Arc<RwLock<tokio_util::sync::CancellationToken>>,
}

impl CloudPlayback {
    /// Builds the shared API and playback handles using the application's data paths.
    pub async fn initialize(
        http: reqwest::Client,
        paths: &netodia_core::config::Paths,
        engine: Arc<PlaybackEngine>,
        player_state: Arc<PlayerStateHandle>,
        sinks: Arc<PlayerSinks>,
    ) -> (CloudService, Self) {
        let cloud =
            CloudService::new(http.clone(), paths.data_dir.join("netease-favorites.json")).await;
        let playback = Self::new(
            cloud.clone(),
            http,
            paths.data_dir.join("netease-artwork"),
            engine,
            player_state,
            sinks,
        );
        (cloud, playback)
    }

    pub fn new(
        cloud: CloudService,
        http: reqwest::Client,
        artwork_dir: PathBuf,
        engine: Arc<PlaybackEngine>,
        player_state: Arc<PlayerStateHandle>,
        sinks: Arc<PlayerSinks>,
    ) -> Self {
        Self {
            cloud,
            http,
            artwork_dir,
            engine,
            player_state,
            sinks,
            quality: Arc::new(RwLock::new(Quality::default())),
            highest_source: Arc::new(AtomicBool::new(false)),
            queue_generation: Arc::new(AtomicU64::new(0)),
            pending_queue_playback_generation: Arc::new(AtomicU64::new(0)),
            listening_generation: Arc::new(AtomicU64::new(0)),
            decoder_generation: Arc::new(AtomicU64::new(0)),
            active_stream_ticket: Arc::new(RwLock::new(None)),
            cover_task: Arc::default(),
        }
    }

    pub fn quality(&self) -> Quality {
        *self.quality.read()
    }

    /// Identifies real cloud-track starts, including a repeat of the same song. Seeking and
    /// quality changes reopen the decoder with a start position and preserve this identity.
    pub fn listening_generation(&self) -> u64 {
        self.listening_generation.load(Ordering::Acquire)
    }

    /// Changes on every installed cloud decoder, allowing observers to discard seek jumps.
    pub fn decoder_generation(&self) -> u64 {
        self.decoder_generation.load(Ordering::Acquire)
    }

    pub fn set_quality(&self, quality: Quality) {
        *self.quality.write() = quality;
    }

    pub fn highest_source(&self) -> bool {
        self.highest_source.load(Ordering::Acquire)
    }

    pub fn set_highest_source(&self, enabled: bool) {
        self.highest_source.store(enabled, Ordering::Release);
    }

    pub fn change_highest_source(
        &self,
        enabled: bool,
    ) -> impl Future<Output = AppResult<CloudPlaybackResult>> + Send + 'static {
        let changed = self.highest_source.swap(enabled, Ordering::AcqRel) != enabled;
        self.reload_current_source(changed)
    }

    /// Reapply surround selection after an output change while retaining the transport position.
    pub fn reselect_surround(
        &self,
    ) -> impl Future<Output = AppResult<CloudPlaybackResult>> + Send + 'static {
        self.reload_current_source(self.quality() == Quality::Surround)
    }

    fn valid_stream_ticket(&self, song_id: i64, quality: Quality) -> Option<ActiveStreamTicket> {
        self.active_stream_ticket
            .read()
            .as_ref()
            .filter(|active| active.is_valid_for(song_id, quality))
            .cloned()
    }

    fn clear_stream_ticket_if_matches(&self, failed: &ActiveStreamTicket) {
        let mut active = self.active_stream_ticket.write();
        if active.as_ref().is_some_and(|current| current.ticket.url == failed.ticket.url) {
            *active = None;
        }
    }

    /// Apply a quality choice immediately and prepare the current cloud track for a source swap.
    /// The current deck is paused synchronously before the returned future starts resolving the
    /// replacement stream, so the old quality cannot continue playing during the request.
    pub fn change_quality(
        &self,
        quality: Quality,
    ) -> impl Future<Output = AppResult<CloudPlaybackResult>> + Send + 'static {
        let changed = self.quality() != quality;
        self.set_quality(quality);
        self.reload_current_source(changed)
    }

    fn reload_current_source(
        &self,
        changed: bool,
    ) -> impl Future<Output = AppResult<CloudPlaybackResult>> + Send + 'static {
        let request = if changed {
            *self.active_stream_ticket.write() = None;
            self.pause_for_quality_change()
        } else {
            None
        };
        let playback = self.clone();
        async move {
            let Some(request) = request else {
                return Ok(CloudPlaybackResult { started: false, trial: false });
            };
            let generation = request.generation;
            let result = playback.play_reserved(request).await;
            if result.is_err() {
                let _exec = playback.player_state.lock_exec();
                if !playback.engine.is_playback_request_current(generation) {
                    return Ok(CloudPlaybackResult { started: false, trial: false });
                }
                with_state_emit(&playback.player_state, &playback.sinks, |state| {
                    state.status = PlaybackStatus::Paused;
                });
            }
            result
        }
    }

    /// Pause the active cloud source and capture its exact heard position before any await. A
    /// paused player remains paused after the replacement loads; a playing player resumes on it.
    fn pause_for_quality_change(&self) -> Option<ReservedPlayback> {
        let _exec = self.player_state.lock_exec();
        let state = lock_state(&self.player_state);
        let track = state.current_track()?;
        if !track.file_path.is_empty()
            || !matches!(state.status, PlaybackStatus::Playing | PlaybackStatus::Paused)
        {
            return None;
        }

        let song_id = track.id;
        let volume = state.effective_volume();
        let speed = state.playback_speed;
        let was_paused = state.status == PlaybackStatus::Paused;
        let position_ms = if self.engine.holds_source() && !self.engine.is_paused() {
            self.engine.query_heard_position()
        } else {
            state.position_ms
        }
        .min(state.duration_ms.saturating_sub(500));
        drop(state);

        self.engine.pause();
        let generation = self.engine.reserve_playback_request();
        with_state_emit(&self.player_state, &self.sinks, |state| {
            state.position_ms = position_ms;
        });

        Some(ReservedPlayback {
            song_id,
            quality: self.quality(),
            volume,
            speed,
            start_position: Some(Duration::from_millis(position_ms)),
            generation,
            keep_paused: was_paused,
            queue_update: QueueUpdate::Preserve,
        })
    }

    pub fn subscribe_account(&self) -> watch::Receiver<SessionStatus> {
        self.cloud.subscribe()
    }

    /// Queue cloud songs without querying the local library or narrowing their IDs.
    pub async fn enqueue(
        &self,
        song_ids: &[i64],
        play_next: bool,
        queue_generation: u64,
    ) -> AppResult<()> {
        self.enqueue_in_generation(song_ids, play_next, queue_generation, false).await
    }

    pub fn queue_generation(&self) -> u64 {
        self.queue_generation.load(Ordering::Acquire)
    }

    /// Reserve at click dispatch, before database or network work can reorder requests.
    pub fn reserve_queue_selection(&self) -> u64 {
        self.queue_generation.fetch_add(1, Ordering::AcqRel);
        self.engine.reserve_selection()
    }

    /// Stop the outgoing mode and reserve its replacement before any async work is spawned.
    /// Updating player state prevents the EOS monitor from advancing the old queue mid-switch.
    pub fn reserve_roaming_playback(&self) -> (u64, u64) {
        let _exec = self.player_state.lock_exec();
        self.engine.stop();
        with_state_emit(&self.player_state, &self.sinks, |state| {
            state.status = PlaybackStatus::Stopped;
            state.position_ms = 0;
        });
        let queue = self.queue_generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        (queue, self.engine.reserve_playback_request())
    }

    /// Start a roaming batch using the reservation made at the user's click, never a new one.
    pub(crate) async fn play_roaming_queue(
        &self,
        songs: Vec<Song>,
        queue_generation: u64,
        playback_generation: u64,
    ) -> AppResult<CloudPlaybackResult> {
        if self.queue_generation() != queue_generation
            || !self.engine.is_playback_request_current(playback_generation)
        {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        let selected_id =
            songs.first().ok_or_else(|| AppError::Queue("暂时没有可播放的漫游歌曲".to_owned()))?.id;
        // Like ordinary cloud playlists, warm membership before building player/queue hearts.
        // A failed lookup must not prevent playback; a newer transport action must still win.
        if self.cloud.cached_is_liked(selected_id).is_none() {
            let _ = self.cloud.liked_ids().await;
        }
        if self.queue_generation() != queue_generation
            || !self.engine.is_playback_request_current(playback_generation)
        {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        let tracks = songs
            .into_iter()
            .map(|song| {
                let liked = self.cloud.cached_is_liked(song.id).unwrap_or(false);
                Arc::new(track_summary(song, None, liked))
            })
            .collect();
        let (volume, speed) = {
            let state = lock_state(&self.player_state);
            (state.effective_volume(), state.playback_speed)
        };
        self.start_cloud_queue(
            (playback_generation, self.cloud.status().generation),
            tracks,
            selected_id,
            CloudQueueShuffle::Ordered,
            volume,
            speed,
        )
        .await
    }

    /// Reports whether the stopped player is waiting for a queued cloud track to load.
    pub fn is_queue_track_loading(&self) -> bool {
        let generation = self.pending_queue_playback_generation.load(Ordering::Acquire);
        generation != 0 && self.engine.is_playback_request_current(generation)
    }

    /// A second play/pause click while a cloud track loads cancels the pending request.
    pub fn cancel_queue_track_loading(&self) -> bool {
        let _exec = self.player_state.lock_exec();
        if !self.is_queue_track_loading() {
            return false;
        }
        self.engine.stop();
        with_state_emit(&self.player_state, &self.sinks, |state| {
            state.status = PlaybackStatus::Stopped;
            state.position_ms = 0;
        });
        true
    }

    /// A delayed roaming refill must not append to a playlist selected in the meantime.
    pub async fn enqueue_roaming(&self, song_ids: &[i64], generation: u64) -> AppResult<()> {
        self.enqueue_in_generation(song_ids, false, generation, true).await
    }

    async fn enqueue_in_generation(
        &self,
        song_ids: &[i64],
        play_next: bool,
        queue_generation: u64,
        roaming: bool,
    ) -> AppResult<()> {
        if song_ids.is_empty() {
            return Ok(());
        }
        let generation = self.cloud.status().generation;
        let cancellation = self.cloud.account_tasks_token();
        let songs = self.cloud.songs(song_ids).await?;
        if cancellation.is_cancelled() || self.cloud.status().generation != generation {
            return Err(AppError::network_msg("网易云排队请求已取消"));
        }
        let by_id: HashMap<i64, Song> = songs.into_iter().map(|song| (song.id, song)).collect();
        let tracks: Vec<Arc<TrackSummary>> = song_ids
            .iter()
            .filter_map(|id| by_id.get(id).cloned())
            .map(|song| {
                let liked = self.cloud.cached_is_liked(song.id).unwrap_or(false);
                Arc::new(track_summary(song, None, liked))
            })
            .collect();
        let _exec = self.player_state.lock_exec();
        let session = self.cloud.status();
        let owner = session.account.map(|account| (account.id, session.generation));
        with_state_emit(&self.player_state, &self.sinks, |state| {
            if self.queue_generation() != queue_generation
                || cancellation.is_cancelled()
                || session.generation != generation
            {
                return Ok(());
            }
            if roaming
                && ((state.status == PlaybackStatus::Stopped && !self.is_queue_track_loading())
                    || state.source.as_ref().is_none_or(|track| !track.file_path.is_empty()))
            {
                return Ok(());
            }
            if !state.accepts_queue_source(true) {
                return Err(AppError::Queue("请先切换到网易云队列，或使用点播".into()));
            }
            if state.cloud_queue_owner != owner
                && (state.cloud_queue_owner.is_some() || !state.queue.is_empty())
            {
                return Err(AppError::Queue("账号已变更，请重新加载队列".into()));
            }
            if !tracks.is_empty() {
                state.cloud_queue_owner = owner;
                queue_cloud_tracks(&mut state.queue, tracks, play_next);
            }
            Ok(())
        })
    }

    /// Build the cloud queue in the supplied list order and start the selected song. Existing
    /// repeat and shuffle preferences are retained; `shuffle` forces shuffle on for Shuffle All.
    pub async fn play_queue_reserved(
        &self,
        generation: u64,
        song_ids: &[i64],
        selected_song_id: i64,
        shuffle: bool,
        volume: f64,
        speed: f64,
    ) -> AppResult<CloudPlaybackResult> {
        self.play_queue_with_session(
            (generation, self.cloud.status().generation),
            song_ids,
            selected_song_id,
            shuffle,
            (volume, speed),
        )
        .await
    }

    pub(crate) async fn play_flagship_group(
        &self,
        reservation: (u64, u64),
        song_ids: &[i64],
        selected_song_id: i64,
    ) -> AppResult<CloudPlaybackResult> {
        let transport = {
            let state = lock_state(&self.player_state);
            (state.effective_volume(), state.playback_speed)
        };
        self.play_queue_with_session(reservation, song_ids, selected_song_id, false, transport)
            .await
    }

    async fn play_queue_with_session(
        &self,
        reservation: (u64, u64),
        song_ids: &[i64],
        selected_song_id: i64,
        shuffle: bool,
        (volume, speed): (f64, f64),
    ) -> AppResult<CloudPlaybackResult> {
        let (generation, session_generation) = reservation;
        if song_ids.is_empty() {
            return Err(AppError::Queue("云端播放列表没有歌曲".to_owned()));
        }
        if !self.engine.is_playback_request_current(generation)
            || self.cloud.status().generation != session_generation
        {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        let songs = self.cloud.songs(song_ids).await?;
        if !self.engine.is_playback_request_current(generation) {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        // Warm liked membership once so cloud queue/player hearts also reflect the account when
        // the Favorites page has not been visited in this process. A lookup failure must not make
        // an otherwise playable playlist fail.
        if self.cloud.cached_is_liked(selected_song_id).is_none() {
            let _ = self.cloud.liked_ids().await;
        }
        let by_id: HashMap<i64, Song> = songs.into_iter().map(|song| (song.id, song)).collect();
        let tracks: Vec<Arc<TrackSummary>> = song_ids
            .iter()
            .filter_map(|id| by_id.get(id).cloned())
            .map(|song| {
                let liked = self.cloud.cached_is_liked(song.id).unwrap_or(false);
                Arc::new(track_summary(song, None, liked))
            })
            .collect();
        let shuffle =
            if shuffle { CloudQueueShuffle::Shuffle } else { CloudQueueShuffle::Preserve };
        self.start_cloud_queue(reservation, tracks, selected_song_id, shuffle, volume, speed).await
    }

    /// [`Self::play_queue_reserved`] for a caller that already holds the track list. The playlist detail
    /// does — its rows are the same songs, title through artwork — so a click there costs a stream
    /// ticket instead of a whole `song/detail` round trip for a list the screen is showing.
    /// `shuffle` distinguishes a row activation from an explicit order selection.
    pub async fn play_queue_tracks_reserved(
        &self,
        generation: u64,
        tracks: Vec<TrackSummary>,
        selected_song_id: i64,
        shuffle: CloudQueueShuffle,
        volume: f64,
        speed: f64,
    ) -> AppResult<CloudPlaybackResult> {
        if tracks.is_empty() {
            return Err(AppError::Queue("云端播放列表没有歌曲".to_owned()));
        }
        if !self.engine.is_playback_request_current(generation) {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        let tracks: Vec<Arc<TrackSummary>> = tracks.into_iter().map(Arc::new).collect();
        self.start_cloud_queue(
            (generation, self.cloud.status().generation),
            tracks,
            selected_song_id,
            shuffle,
            volume,
            speed,
        )
        .await
    }

    /// Seat the queue and start `selected_song_id`, walking the candidates a repeat or shuffle
    /// preference allows until one of them actually starts.
    async fn start_cloud_queue(
        &self,
        reservation: (u64, u64),
        tracks: Vec<Arc<TrackSummary>>,
        selected_song_id: i64,
        shuffle: CloudQueueShuffle,
        volume: f64,
        speed: f64,
    ) -> AppResult<CloudPlaybackResult> {
        let (generation, session_generation) = reservation;
        let start_index = tracks
            .iter()
            .position(|track| track.id == selected_song_id)
            .ok_or_else(|| AppError::Queue("所选歌曲不在当前播放列表中".to_owned()))?;
        let (repeat_mode, shuffle_enabled, from_local) = {
            let state = lock_state(&self.player_state);
            let from_local = state
                .source
                .as_ref()
                .or_else(|| state.queue.get_current())
                .is_some_and(|track| !track.file_path.is_empty());
            (state.queue.repeat_mode, state.queue.shuffle_enabled, from_local)
        };
        let candidates = playback_candidates(
            tracks.len(),
            start_index,
            repeat_mode,
            shuffle.enabled(shuffle_enabled),
            from_local,
        );
        let quality = self.quality();
        let mut last_error = None;
        for candidate in candidates {
            if !self.engine.is_playback_request_current(generation) {
                return Ok(CloudPlaybackResult { started: false, trial: false });
            }
            let song_id = tracks[candidate].id;
            match self
                .play_reserved(ReservedPlayback {
                    song_id,
                    quality,
                    volume,
                    speed,
                    start_position: None,
                    generation,
                    keep_paused: false,
                    queue_update: QueueUpdate::Replace(CloudQueuePlan {
                        tracks: tracks.clone(),
                        start_index: candidate,
                        shuffle,
                        session_generation,
                        audio: None,
                    }),
                })
                .await
            {
                Ok(result) if result.started => return Ok(result),
                Ok(result) => return Ok(result), // A newer selection superseded this request.
                Err(error) => {
                    if !self.engine.is_playback_request_current(generation) {
                        return Ok(CloudPlaybackResult { started: false, trial: false });
                    }
                    if !self.should_skip_playback_error(&error, generation).await {
                        if !self.engine.is_playback_request_current(generation) {
                            return Ok(CloudPlaybackResult { started: false, trial: false });
                        }
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
        }
        Err(last_error
            .unwrap_or_else(|| AppError::Queue("云端播放列表没有可播放的歌曲".to_owned())))
    }

    /// True when a cloud track was restored from disk and has no decoded source on the engine.
    /// A normal pause with an active deck must continue through the ordinary transport path.
    pub fn restored_cloud_track_waiting(&self) -> bool {
        let paused_cloud_track = {
            let state = lock_state(&self.player_state);
            state.status == PlaybackStatus::Paused
                && state.source.as_ref().is_some_and(|track| track.file_path.is_empty())
        };
        paused_cloud_track && !self.engine.holds_source()
    }

    /// Resolve and play the restored cloud queue from its saved track and position. The queue
    /// itself was loaded synchronously from `queue.json`, so this only fetches a fresh stream.
    pub async fn resume_restored_queue(&self) -> AppResult<()> {
        let (song_id, position_ms, volume, speed) = {
            let state = lock_state(&self.player_state);
            let Some(track) = state.current_track().filter(|track| track.file_path.is_empty())
            else {
                return Ok(());
            };
            (track.id, state.position_ms, state.effective_volume(), state.playback_speed)
        };
        if !self.restored_cloud_track_waiting() {
            return Ok(());
        }

        self.engine.stop();
        with_state_emit(&self.player_state, &self.sinks, |state| {
            state.status = PlaybackStatus::Stopped;
        });
        let generation = self.engine.reserve_playback_request();
        self.pending_queue_playback_generation.store(generation, Ordering::Release);
        let result = self
            .play_queued_track(
                song_id,
                volume,
                speed,
                generation,
                false,
                Some(Duration::from_millis(position_ms)),
            )
            .await;
        let _ = self.pending_queue_playback_generation.compare_exchange(
            generation,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        result
    }

    /// Install the app-side resolver used when normal queue behavior selects a cloud track.
    pub fn external_track_handler(
        &self,
        runtime: tokio::runtime::Handle,
    ) -> Arc<dyn ExternalTrackPlayback> {
        Arc::new(CloudQueuePlaybackHandler { playback: self.clone(), runtime })
    }

    /// A provider transition must leave local music playing.
    pub async fn login_phone(
        &self,
        phone: &str,
        country_code: &str,
        password: &str,
    ) -> AppResult<Account> {
        self.stop_for_logout();
        self.cloud.login_phone(phone, country_code, password).await
    }

    pub async fn login_email(&self, email: &str, password: &str) -> AppResult<Account> {
        self.stop_for_logout();
        self.cloud.login_email(email, password).await
    }

    pub async fn begin_qr_login(&self, automatic: bool) -> AppResult<Option<String>> {
        self.cloud.begin_qr_login(automatic).await
    }

    pub async fn check_qr_login(
        &self,
        key: &str,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> AppResult<QrStatus> {
        self.cloud.check_qr_login(key, cancel).await
    }

    pub async fn logout(&self) -> AppResult<()> {
        self.stop_for_logout();
        self.cloud.logout().await
    }

    pub fn clear_expired_account(&self, generation: u64) {
        let status = self.cloud.status();
        if status.account.is_none() && status.generation == generation {
            self.stop_for_logout();
        }
    }

    /// Also used before the settings view is installed, when a restore or
    /// account change invalidates an already seated remote queue.
    pub fn clear_foreign_queue(&self) {
        let _exec = self.player_state.lock_exec();
        let status = self.cloud.status();
        let live = status.account.map(|account| (account.id, status.generation));
        let foreign = {
            let state = lock_state(&self.player_state);
            [state.cloud_queue_owner, state.temporary.as_ref().and_then(|temp| temp.online_owner)]
                .into_iter()
                .flatten()
                .any(|owner| Some(owner) != live)
        };
        if foreign {
            self.clear_remote_playback();
        }
    }

    fn stop_for_logout(&self) {
        let _exec = self.player_state.lock_exec();
        self.clear_remote_playback();
    }

    /// Caller holds the playback execution lock.
    fn clear_remote_playback(&self) {
        self.cover_task.read().cancel();
        self.queue_generation.fetch_add(1, Ordering::AcqRel);
        let cloud_active =
            lock_state(&self.player_state).source.as_ref().is_some_and(|t| t.file_path.is_empty());
        if cloud_active {
            self.engine.stop();
        }
        *self.active_stream_ticket.write() = None;
        with_state_emit(&self.player_state, &self.sinks, |state| {
            let indices: Vec<_> = state
                .queue
                .play_order
                .iter()
                .enumerate()
                .filter_map(|(row, index)| {
                    state.queue.tracks.get(*index).filter(|t| t.file_path.is_empty()).map(|_| row)
                })
                .collect();
            state.queue.remove_batch(&indices);
            state.standalone_cloud = false;
            if !indices.is_empty()
                || state.temporary.as_ref().is_some_and(|temp| {
                    temp.anchor.as_ref().is_some_and(|track| track.file_path.is_empty())
                })
            {
                // A local one-off may still hold a foreign anchor and successors.
                state.temporary = None;
            }
            state.cloud_queue_owner = None;
            state.cloud_stream = None;
            if cloud_active {
                state.temporary = None;
                state.source = None;
                state.status = PlaybackStatus::Stopped;
                state.position_ms = 0;
                state.duration_ms = 0;
            }
        });
    }

    /// Resolve a short-lived ticket, open and seek the media source off the async executor, then
    /// hand the buffered decoder to the engine if the request is still current.
    pub async fn play(
        &self,
        song_id: i64,
        quality: Quality,
        volume: f64,
        speed: f64,
        start_position: Option<Duration>,
    ) -> AppResult<CloudPlaybackResult> {
        self.queue_generation.fetch_add(1, Ordering::AcqRel);
        let generation = self.engine.reserve_playback_request();
        self.play_reserved(ReservedPlayback {
            song_id,
            quality,
            volume,
            speed,
            start_position,
            generation,
            keep_paused: false,
            queue_update: QueueUpdate::Clear,
        })
        .await
    }

    pub(crate) async fn play_flagship_once(
        &self,
        song_id: i64,
        generation: u64,
        session_generation: u64,
    ) -> AppResult<CloudPlaybackResult> {
        let (volume, speed) = {
            let state = lock_state(&self.player_state);
            (state.effective_volume(), state.playback_speed)
        };
        self.play_reserved(ReservedPlayback {
            song_id,
            quality: self.quality(),
            volume,
            speed,
            start_position: None,
            generation,
            keep_paused: false,
            queue_update: QueueUpdate::Temporary(session_generation),
        })
        .await
    }

    pub(crate) async fn play_flagship_saved(
        &self,
        generation: u64,
        session_generation: u64,
        saved: SavedQueue,
    ) -> AppResult<CloudPlaybackResult> {
        let Some(track) = saved.tracks.get(saved.index) else {
            return Err(AppError::Queue("上次播放的歌曲已不可用".into()));
        };
        let speed = lock_state(&self.player_state).playback_speed;
        let audio = saved.audio;
        self.play_reserved(ReservedPlayback {
            song_id: track.id,
            quality: self.quality(),
            volume: netodia_engine::player::engine::state::volume_to_amplitude(
                audio.volume,
                audio.muted,
            ),
            speed,
            start_position: Some(Duration::from_millis(audio.position_ms)),
            generation,
            keep_paused: false,
            queue_update: QueueUpdate::Replace(CloudQueuePlan {
                tracks: saved.tracks,
                start_index: saved.index,
                shuffle: CloudQueueShuffle::Preserve,
                session_generation,
                audio: Some(audio),
            }),
        })
        .await
    }

    /// Silence the old source before resolving a seek, retaining the transport's play/pause
    /// intent so another seek or a user pause can supersede this request while it loads.
    pub fn seek(
        &self,
        song_id: i64,
        position: Duration,
    ) -> impl Future<Output = AppResult<CloudPlaybackResult>> + Send + 'static {
        let request = self.reserve_seek(song_id, position);
        let playback = self.clone();
        async move {
            let Some(request) = request else {
                return Ok(CloudPlaybackResult { started: false, trial: false });
            };
            let generation = request.generation;
            if !playback.engine.is_playback_request_current(generation) {
                return Ok(CloudPlaybackResult { started: false, trial: false });
            }
            let cached_ticket = playback.valid_stream_ticket(song_id, request.quality);
            let result = playback.play_reserved_with_ticket(request, cached_ticket).await;
            if result.is_err() {
                let _exec = playback.player_state.lock_exec();
                // An older failure must not pause a newer seek or a newly selected track.
                if !playback.engine.is_playback_request_current(generation) {
                    return Ok(CloudPlaybackResult { started: false, trial: false });
                }
                playback.engine.pause();
                with_state_emit(&playback.player_state, &playback.sinks, |state| {
                    state.status = PlaybackStatus::Paused;
                });
            }
            result
        }
    }

    fn reserve_seek(&self, song_id: i64, position: Duration) -> Option<ReservedPlayback> {
        let _exec = self.player_state.lock_exec();
        let state = lock_state(&self.player_state);
        let track = state.source.as_ref()?;
        if track.id != song_id
            || !track.file_path.is_empty()
            || !matches!(state.status, PlaybackStatus::Playing | PlaybackStatus::Paused)
        {
            return None;
        }
        let volume = state.effective_volume();
        let speed = state.playback_speed;
        let was_paused = state.status == PlaybackStatus::Paused;
        let requested_ms = u64::try_from(position.as_millis()).unwrap_or(u64::MAX);
        let position =
            Duration::from_millis(requested_ms.min(state.duration_ms.saturating_sub(500)));
        drop(state);

        // Pause invalidates older requests, so reserve this one afterwards. Keep the logical
        // status as the user's intent; the monitor skips the suspended deck while it loads.
        self.engine.pause();
        let generation = self.engine.reserve_playback_request();
        Some(ReservedPlayback {
            song_id,
            quality: self.quality(),
            volume,
            speed,
            start_position: Some(position),
            generation,
            keep_paused: was_paused,
            queue_update: QueueUpdate::Preserve,
        })
    }

    async fn play_reserved(&self, request: ReservedPlayback) -> AppResult<CloudPlaybackResult> {
        self.play_reserved_with_ticket(request, None).await
    }

    async fn resolve_playback_track(
        &self,
        request: &ReservedPlayback,
        cached_ticket: Option<ActiveStreamTicket>,
        known_summary: Option<Arc<TrackSummary>>,
        stereo_only: bool,
    ) -> AppResult<ResolvedCloudTrack> {
        let song_id = request.song_id;
        let cached_ticket =
            cached_ticket.filter(|ticket| ticket.is_valid_for(song_id, request.quality));
        let cached_summary = cached_ticket.as_ref().and_then(|_| {
            lock_state(&self.player_state)
                .source
                .as_ref()
                .filter(|current| current.id == song_id && current.file_path.is_empty())
                .cloned()
        });

        let media = self.select_source(request, cached_ticket, stereo_only);
        let metadata = async {
            match cached_summary {
                Some(summary) => Ok((summary, None)),
                None => resolve_track_metadata(&self.cloud, song_id, known_summary).await,
            }
        };
        let ((active_ticket, source, reused), (mut summary, cover_url)) =
            tokio::try_join!(media, metadata)?;
        let cached_artwork = lock_state(&self.player_state)
            .source
            .as_ref()
            .filter(|current| current.id == song_id && current.file_path.is_empty())
            .and_then(|current| current.artwork_path.clone())
            .filter(|path| netodia_net::services::net::http_url(path).is_none());
        if let Some(path) = cached_artwork {
            Arc::make_mut(&mut summary).artwork_path = Some(path);
        }
        if let Some(liked) = self.cloud.cached_is_liked(song_id)
            && summary.is_favorite != liked
        {
            Arc::make_mut(&mut summary).is_favorite = liked;
        }
        Ok(ResolvedCloudTrack { active_ticket, source, summary, cover_url, reused })
    }

    async fn select_source(
        &self,
        request: &ReservedPlayback,
        cached: Option<ActiveStreamTicket>,
        stereo_only: bool,
    ) -> AppResult<(ActiveStreamTicket, BufferedAudioSource, bool)> {
        use netodia_net::netease::Error;
        let cancellation = self.cloud.account_tasks_token();
        let start = request.start_position.unwrap_or_default();
        // An ASIO stream is reopened at the next track's rate. Do not prefer a lower
        // quality candidate just because it matches the previous track's clock.
        let highest_source = self.highest_source() || self.engine.asio_selected();
        if let Some(mut cached) = cached {
            if let Ok(source) = self.open_ticket(&mut cached, start, &cancellation).await
                && self
                    .source_fit(
                        request.quality,
                        source.shape(),
                        source.format(),
                        source.channel_mask(),
                        highest_source,
                    )
                    .await
                    .is_some()
            {
                if let Some(reader) = cached.reader.as_mut() {
                    reader.buffer_track(self.http.clone());
                }
                return Ok((cached, source, true));
            }
            self.clear_stream_ticket_if_matches(&cached);
        }
        let mut fallback = None;
        let mut seen = std::collections::HashSet::new();
        let surround = (request.quality == Quality::Surround && !stereo_only)
            .then_some((Quality::Surround, false));
        let candidates = surround.into_iter().chain(
            request.quality.candidates().map(|quality| (quality, quality == Quality::Surround)),
        );
        for (candidate, surround_stereo) in candidates {
            if cancellation.is_cancelled()
                || !self.engine.is_playback_request_current(request.generation)
            {
                return Err(Error::Cancelled.into());
            }
            let ticket =
                match self.cloud.stream_ticket(request.song_id, candidate, surround_stereo).await {
                    Ok(ticket) => ticket,
                    Err(error) if playback_failure(&error, true) == PlaybackFailure::Skip => {
                        continue;
                    }
                    Err(error) if fallback.is_none() => return Err(error),
                    Err(_) => break,
                };
            if ticket.trial || !seen.insert(ticket.url.clone()) {
                continue;
            }
            let issued_at = Instant::now();
            let expires_at = issued_at
                .checked_add(Duration::from_secs(ticket.expires_after_seconds))
                .unwrap_or(issued_at);
            let mut active =
                ActiveStreamTicket { ticket, quality: request.quality, expires_at, reader: None };
            let source = match self.open_ticket(&mut active, start, &cancellation).await {
                Ok(source) => source,
                Err(error) => {
                    log::debug!(
                        "Cloud source could not be decoded: {}",
                        netodia_core::error::describe(&error)
                    );
                    continue;
                }
            };
            if stereo_only && source.channels().get() != 2 {
                continue;
            }
            let Some(native) = self
                .source_fit(
                    request.quality,
                    source.shape(),
                    source.format(),
                    source.channel_mask(),
                    highest_source,
                )
                .await
            else {
                continue;
            };
            let rank = source_rank(highest_source, native, active.ticket.level);
            if fallback.as_ref().is_none_or(|(_, _, previous_rank)| rank > *previous_rank) {
                fallback = Some((active, source, rank));
            }
            if active_rank_satisfies_request(
                fallback.as_ref().map(|(_, _, rank)| *rank),
                highest_source,
                candidate,
            ) {
                break;
            }
        }
        let (mut ticket, source, _) = fallback.ok_or(Error::Unavailable)?;
        if let Some(reader) = ticket.reader.as_mut() {
            reader.buffer_track(self.http.clone());
        }
        Ok((ticket, source, false))
    }

    /// Returns whether the candidate can keep its format, or None for an unsafe channel mapping.
    async fn source_fit(
        &self,
        selected: Quality,
        shape: Shape,
        format: SourceFormat,
        mask: Option<u32>,
        highest: bool,
    ) -> Option<bool> {
        let engine = self.engine.clone();
        match shape.channels.get() {
            1 if selected == Quality::Surround => None,
            1 | 2 if highest => Some(false),
            1 | 2 => tokio::task::spawn_blocking(move || {
                engine.supports_native_source(shape, format, mask)
                    || format.fits_sample()
                        && engine.negotiated().is_some_and(|running| {
                            running.shape == shape
                                && matches!(running.format, OutputFormat::Shared(_))
                        })
            })
            .await
            .ok(),
            6 => tokio::task::spawn_blocking(move || {
                engine.supports_surround_source(shape, format, mask).then_some(true)
            })
            .await
            .ok()
            .flatten(),
            _ => None,
        }
    }

    async fn open_ticket(
        &self,
        active: &mut ActiveStreamTicket,
        start: Duration,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> AppResult<BufferedAudioSource> {
        let url = active.ticket.url.clone();
        let extension = decoder_extension(&active.ticket.format).to_owned();
        let reported_size = active.ticket.size;
        let reader = active.reader.as_ref().map(RangeReader::reopen);
        let source_task = tokio::task::spawn_blocking(move || {
            open_buffered_source(&url, &extension, reported_size, start, reader, None)
        });
        let (source, reader) = tokio::select! {
            () = cancellation.cancelled() => return Err(netodia_net::netease::Error::Cancelled.into()),
            result = source_task => result.map_err(|error| AppError::io("在线播放解码任务失败", error))??,
        };
        active.reader = Some(reader);
        Ok(source)
    }

    fn queued_cloud_summary(
        &self,
        queue_update: &QueueUpdate,
        song_id: i64,
    ) -> Option<Arc<TrackSummary>> {
        match queue_update {
            QueueUpdate::Replace(plan) => {
                plan.tracks.iter().find(|track| track.id == song_id).cloned()
            }
            QueueUpdate::Preserve => {
                let state = lock_state(&self.player_state);
                state
                    .queue
                    .get_current()
                    .filter(|track| track.id == song_id && track.file_path.is_empty())
                    .cloned()
                    .or_else(|| {
                        state
                            .source
                            .as_ref()
                            .filter(|track| track.id == song_id && track.file_path.is_empty())
                            .cloned()
                    })
            }
            QueueUpdate::Clear | QueueUpdate::Temporary(_) => None,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "The handoff keeps session validation and decoder installation together"
    )]
    async fn play_reserved_with_ticket(
        &self,
        request: ReservedPlayback,
        cached_ticket: Option<ActiveStreamTicket>,
    ) -> AppResult<CloudPlaybackResult> {
        let ReservedPlayback {
            song_id,
            quality,
            volume,
            speed,
            start_position,
            generation,
            keep_paused,
            ref queue_update,
        } = request;
        let cancellation = self.cloud.account_tasks_token();
        let session = self.cloud.status();
        let owner = session.account.map(|account| (account.id, session.generation));
        let expected_session = match queue_update {
            QueueUpdate::Temporary(expected) => Some(*expected),
            QueueUpdate::Replace(plan) => Some(plan.session_generation),
            QueueUpdate::Clear | QueueUpdate::Preserve => None,
        };
        if expected_session.is_some_and(|expected| session.generation != expected) {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        if matches!(queue_update, QueueUpdate::Preserve)
            && lock_state(&self.player_state)
                .cloud_queue_owner
                .is_some_and(|known| Some(known) != owner)
        {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        let known_summary = self.queued_cloud_summary(queue_update, song_id);
        let mut cached_ticket = cached_ticket;
        let mut stereo_only = false;
        let (resolved, _exec) = loop {
            let resolved = self
                .resolve_playback_track(
                    &request,
                    cached_ticket.take(),
                    known_summary.clone(),
                    stereo_only,
                )
                .await?;

            // Serialize output negotiation, the deck handoff and publication with local transport.
            let exec = self.player_state.lock_exec();
            if cancellation.is_cancelled()
                || self.cloud.status().generation != session.generation
                || !self.engine.is_playback_request_current(generation)
            {
                return Ok(CloudPlaybackResult { started: false, trial: false });
            }
            if resolved.source.channels().get() != 6
                || self.engine.prepare_surround_output(generation, &resolved.source, volume)
            {
                break (resolved, exec);
            }
            self.clear_stream_ticket_if_matches(&resolved.active_ticket);
            stereo_only = true;
        };
        let ResolvedCloudTrack { active_ticket, source, summary, cover_url, reused } = resolved;
        let should_fetch_cover = summary.artwork_path.is_none() && cover_url.is_some();
        let start = start_position.unwrap_or_default();
        let trial = active_ticket.ticket.trial;
        let shape = source.shape();
        let level = active_ticket.ticket.level;
        let started = self.engine.play_prepared_source(
            generation,
            source,
            volume,
            speed,
            start_position,
            TrackReplayGain::default(),
        );
        if started && !self.engine.is_playback_request_current(generation) {
            return Ok(CloudPlaybackResult { started: false, trial: false });
        }
        if started {
            if keep_paused {
                self.engine.pause();
            }
            *self.active_stream_ticket.write() = Some(active_ticket);
            notify_quality_change(reused, quality, level, shape);
            let duration_ms = u64::try_from(summary.duration_ms.max(0)).unwrap_or(0);
            let position_ms = u64::try_from(start.as_millis()).unwrap_or(u64::MAX);
            with_state_emit(&self.player_state, &self.sinks, |state| {
                self.decoder_generation.fetch_add(1, Ordering::AcqRel);
                if start_position.is_none() {
                    self.listening_generation.fetch_add(1, Ordering::AcqRel);
                }
                // A cloud queue replaces the prior queue only once its selected stream is ready,
                // so an unavailable song cannot destroy a working queue.
                match request.queue_update {
                    QueueUpdate::Clear => {
                        state.queue.clear();
                        state.standalone_cloud = true;
                        state.cloud_queue_owner = owner;
                        state.temporary = None;
                    }
                    QueueUpdate::Preserve => {}
                    QueueUpdate::Replace(plan) => {
                        if let Some(audio) = plan.audio {
                            state.volume = audio.volume;
                            state.pre_mute_volume = audio.volume;
                            state.is_muted = audio.muted;
                        }
                        plan.apply(&mut state.queue, &mut rand::rng());
                        state.cloud_queue_owner = owner;
                        state.temporary = None;
                    }
                    QueueUpdate::Temporary(_) => state.mark_temporary(owner),
                }
                state.cloud_stream = Some((song_id, level));
                state.source = Some(summary);
                state.status =
                    if keep_paused { PlaybackStatus::Paused } else { PlaybackStatus::Playing };
                state.duration_ms = duration_ms;
                state.position_ms = position_ms.min(duration_ms.saturating_sub(500));
            });
        }
        if started {
            self.cover_task.read().cancel();
        }
        if started
            && should_fetch_cover
            && let Some(url) = cover_url
        {
            self.cache_cover_after_start(song_id, url, generation);
        }
        Ok(CloudPlaybackResult { started, trial })
    }

    /// Cover traffic is detached from the audio handoff, so a slow image CDN cannot delay the
    /// first PCM samples. The updated summary is emitted after caching and decoded by the normal
    /// Now Playing artwork pipeline.
    fn cache_cover_after_start(&self, song_id: i64, url: String, generation: u64) {
        let http = self.http.clone();
        let artwork_dir = self.artwork_dir.clone();
        let engine = self.engine.clone();
        let player_state = self.player_state.clone();
        let sinks = self.sinks.clone();
        let cancel = self.cloud.account_tasks_token().child_token();
        *self.cover_task.write() = cancel.clone();
        let mut updates = sinks.view_model.subscribe();
        tokio::spawn(async move {
            if !engine.is_playback_request_current(generation) {
                return;
            }
            // A local handoff does not go through CloudPlayback. Observe its
            // publication too, without restarting the download on position ticks.
            let download = download_cover(&http, &url, &artwork_dir, &engine, generation);
            tokio::pin!(download);
            let path = loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    changed = updates.changed() => {
                        if changed.is_err() || !engine.is_playback_request_current(generation) {
                            return;
                        }
                    }
                    result = &mut download => break result,
                }
            };
            let Some(path) = path else { return };
            let _exec = player_state.lock_exec();
            if cancel.is_cancelled() || !engine.is_playback_request_current(generation) {
                return;
            }
            with_state_emit(&player_state, &sinks, |state| {
                let Some(current) = state.source.as_ref() else { return };
                if current.id != song_id
                    || !current.file_path.is_empty()
                    || current.artwork_path.is_some()
                {
                    return;
                }
                let mut updated = (**current).clone();
                updated.artwork_path = Some(path);
                state.source = Some(Arc::new(updated));
            });
        });
    }
}

/// Routes normal queue transitions into the app's async cloud resolver. The queue has already
/// advanced before the engine calls this adapter, so it only needs the selected song identity.
struct CloudQueuePlaybackHandler {
    playback: CloudPlayback,
    runtime: tokio::runtime::Handle,
}

impl ExternalTrackPlayback for CloudQueuePlaybackHandler {
    fn play(&self, track: Arc<TrackSummary>) {
        let song_id = track.id;
        let (volume, speed, keep_paused) = {
            let state = lock_state(&self.playback.player_state);
            (state.effective_volume(), state.playback_speed, state.status == PlaybackStatus::Paused)
        };

        // Clear the drained/outgoing deck and mark the transition as waiting before any network
        // work begins. Otherwise the playback monitor can see the old deck at EOS and advance
        // the cloud queue again while the first ticket is still being resolved.
        self.playback.engine.stop();
        with_state_emit(&self.playback.player_state, &self.playback.sinks, |state| {
            state.status = PlaybackStatus::Stopped;
        });
        let generation = self.playback.engine.reserve_playback_request();
        self.playback.pending_queue_playback_generation.store(generation, Ordering::Release);
        let playback = self.playback.clone();
        self.runtime.spawn(async move {
            let result = playback
                .play_queued_track(song_id, volume, speed, generation, keep_paused, None)
                .await;
            let _ = playback.pending_queue_playback_generation.compare_exchange(
                generation,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            if let Err(error) = result {
                log::warn!(
                    "cloud queue track {song_id}: {}",
                    netodia_core::error::describe(&error)
                );
            }
        });
    }

    fn play_from(&self, track: Arc<TrackSummary>, position_ms: u64) {
        let song_id = track.id;
        let quality = self.playback.quality();
        let cached_ticket = self.playback.valid_stream_ticket(song_id, quality);
        let (volume, speed, position_ms) = {
            let state = lock_state(&self.playback.player_state);
            if state
                .source
                .as_ref()
                .is_none_or(|current| current.id != song_id || !current.file_path.is_empty())
            {
                return;
            }
            (
                state.effective_volume(),
                state.playback_speed,
                position_ms.min(state.duration_ms.saturating_sub(500)),
            )
        };

        // The engine released this source during a long pause. Keep the selected cloud track
        // seated but stopped while its decoder is prepared; a still-valid ticket can be reused.
        self.playback.engine.stop();
        let generation = self.playback.engine.reserve_playback_request();
        with_state_emit(&self.playback.player_state, &self.playback.sinks, |state| {
            state.status = PlaybackStatus::Stopped;
            state.position_ms = position_ms;
        });
        self.spawn_resume(song_id, quality, volume, speed, position_ms, generation, cached_ticket);
    }

    fn resume(&self, track: Arc<TrackSummary>) {
        let song_id = track.id;
        let quality = self.playback.quality();
        let (volume, speed, position_ms) = {
            let state = lock_state(&self.playback.player_state);
            if state
                .source
                .as_ref()
                .is_none_or(|current| current.id != song_id || !current.file_path.is_empty())
            {
                return;
            }
            let position_ms = if self.playback.engine.holds_source() {
                self.playback.engine.query_heard_position()
            } else {
                state.position_ms
            }
            .min(state.duration_ms.saturating_sub(500));
            (state.effective_volume(), state.playback_speed, position_ms)
        };

        let cached_ticket = self.playback.valid_stream_ticket(song_id, quality);
        if cached_ticket.is_some() && self.playback.engine.holds_source() {
            // A manual resume supersedes a seek that was requested while paused.
            self.playback.engine.reserve_playback_request();
            self.playback.engine.resume();
            return;
        }

        // The saved ticket has expired, does not match this source, or the decoder was released.
        // Keep any old decoder paused while a replacement is prepared.
        self.playback.engine.pause();
        let generation = self.playback.engine.reserve_playback_request();
        with_state_emit(&self.playback.player_state, &self.playback.sinks, |state| {
            state.status = PlaybackStatus::Paused;
            state.position_ms = position_ms;
        });
        self.spawn_resume(song_id, quality, volume, speed, position_ms, generation, cached_ticket);
    }
}

impl CloudQueuePlaybackHandler {
    fn spawn_resume(
        &self,
        song_id: i64,
        quality: Quality,
        volume: f64,
        speed: f64,
        position_ms: u64,
        generation: u64,
        cached_ticket: Option<ActiveStreamTicket>,
    ) {
        let playback = self.playback.clone();
        self.runtime.spawn(async move {
            let result = playback
                .play_reserved_with_ticket(
                    ReservedPlayback {
                        song_id,
                        quality,
                        volume,
                        speed,
                        start_position: Some(Duration::from_millis(position_ms)),
                        generation,
                        keep_paused: false,
                        queue_update: QueueUpdate::Preserve,
                    },
                    cached_ticket,
                )
                .await;
            if let Err(error) = result {
                if playback.engine.is_playback_request_current(generation) {
                    playback.should_skip_playback_error(&error, generation).await;
                }
                log::warn!(
                    "cloud track resume {song_id}: {}",
                    netodia_core::error::describe(&error)
                );
            }
        });
    }
}

impl CloudPlayback {
    /// Try each queue entry at most once if a selected stream is unavailable. This shares the
    /// engine's repeat and shuffle order and stops rather than wrapping forever through a broken
    /// playlist.
    async fn play_queued_track(
        &self,
        first_song_id: i64,
        volume: f64,
        speed: f64,
        generation: u64,
        keep_paused: bool,
        start_position: Option<Duration>,
    ) -> AppResult<()> {
        let attempts = {
            let player = lock_state(&self.player_state);
            if player.temporary.is_some() { 1 } else { player.queue.len().max(1) }
        };
        let mut song_id = first_song_id;
        let mut last_error = None;
        for attempt in 0..attempts {
            match self
                .play_reserved(ReservedPlayback {
                    song_id,
                    quality: self.quality(),
                    volume,
                    speed,
                    start_position: if attempt == 0 { start_position } else { None },
                    generation,
                    keep_paused,
                    queue_update: QueueUpdate::Preserve,
                })
                .await
            {
                Ok(result) if result.started => return Ok(()),
                Ok(_) => return Ok(()), // A newer selection superseded this request.
                Err(error) => {
                    if !self.engine.is_playback_request_current(generation) {
                        return Ok(());
                    }
                    let skip = self.should_skip_playback_error(&error, generation).await;
                    last_error = Some(error);
                    if !skip {
                        break;
                    }
                }
            }
            if attempt + 1 == attempts {
                break;
            }
            let Some(next_id) = self.advance_cloud_queue_after_failure(song_id, generation) else {
                break;
            };
            song_id = next_id;
        }

        let _exec = self.player_state.lock_exec();
        if !self.engine.is_playback_request_current(generation)
            || !self.current_cloud_track_is(song_id)
        {
            return Ok(());
        }
        self.engine.stop();
        with_state_emit(&self.player_state, &self.sinks, |state| {
            state.status = PlaybackStatus::Stopped;
            state.position_ms = 0;
        });
        Err(last_error.unwrap_or_else(|| AppError::network_msg("播放列表中没有可播放的歌曲")))
    }

    fn current_cloud_track_is(&self, song_id: i64) -> bool {
        lock_state(&self.player_state)
            .source
            .as_ref()
            .is_some_and(|track| track.id == song_id && track.file_path.is_empty())
    }

    /// Advance after a failure only while the failed song still owns the waiting player state.
    fn advance_cloud_queue_after_failure(
        &self,
        failed_song_id: i64,
        generation: u64,
    ) -> Option<i64> {
        let _exec = self.player_state.lock_exec();
        if !self.engine.is_playback_request_current(generation) {
            return None;
        }
        let mut next_id = None;
        with_state_emit(&self.player_state, &self.sinks, |state| {
            if state
                .source
                .as_ref()
                .is_none_or(|track| track.id != failed_song_id || !track.file_path.is_empty())
                || state.status != PlaybackStatus::Stopped
            {
                return;
            }
            if let Some(track) = state.queue.advance_after_failure().cloned() {
                next_id = Some(track.id);
                state.duration_ms = u64::try_from(track.duration_ms.max(0)).unwrap_or(0);
                state.position_ms = 0;
                state.source = Some(track);
            }
        });
        next_id
    }

    /// Only a track-specific failure warrants trying another song. In guest mode a missing URL
    /// may mean login is required, so keep the current song and offer a sign-in hint instead.
    async fn should_skip_playback_error(&self, error: &AppError, generation: u64) -> bool {
        let mut failure = playback_failure(error, self.cloud.status().account.is_some());
        if failure == PlaybackFailure::Skip {
            failure = match self.cloud.verify_session().await {
                Ok(()) => PlaybackFailure::Skip,
                Err(error) => match playback_failure(&error, true) {
                    PlaybackFailure::SignIn => PlaybackFailure::SignIn,
                    _ => PlaybackFailure::Stop,
                },
            };
        }
        if !self.engine.is_playback_request_current(generation) {
            return false;
        }
        match failure {
            PlaybackFailure::SignIn => {
                toast::notify(ToastKind::PlaybackFailed, "歌曲无法播放，请登录网易云音乐后重试。");
                false
            }
            PlaybackFailure::Skip => true,
            PlaybackFailure::Stop => false,
        }
    }
}

fn notify_quality_change(reused: bool, quality: Quality, level: Option<Quality>, shape: Shape) {
    if !reused
        && (level.is_some_and(|level| level != quality)
            || quality == Quality::Surround && shape.channels.get() == 2)
    {
        let level = level.map_or("档位未知", Quality::label);
        let rate = f64::from(shape.rate.get()) / 1_000.0;
        let channels = shape.channels.get();
        toast::notify(
            ToastKind::CloudQuality,
            format!("已改用{level} · {rate} kHz · {channels} 声道（所选：{}）", quality.label()),
        );
    }
}

fn quality_rank(level: Option<Quality>) -> usize {
    Quality::DESCENDING
        .into_iter()
        .rev()
        .position(|quality| Some(quality) == level)
        .map_or(0, |index| index + 1)
}

fn source_rank(highest_source: bool, native: bool, level: Option<Quality>) -> (bool, usize) {
    (!highest_source && native, quality_rank(level))
}

fn active_rank_satisfies_request(
    rank: Option<(bool, usize)>,
    highest_source: bool,
    candidate: Quality,
) -> bool {
    rank.is_some_and(|(native, quality)| {
        (highest_source || native) && quality >= quality_rank(Some(candidate))
    })
}

#[derive(Debug, PartialEq, Eq)]
enum PlaybackFailure {
    SignIn,
    Skip,
    Stop,
}

fn playback_failure(error: &AppError, signed_in: bool) -> PlaybackFailure {
    use netodia_net::netease::Error;
    let cause = match error {
        AppError::Network { source: Some(source), .. } => source.downcast_ref::<Error>(),
        _ => None,
    };
    match cause {
        Some(Error::Authentication) => PlaybackFailure::SignIn,
        Some(Error::Unavailable | Error::Permission) if !signed_in => PlaybackFailure::SignIn,
        Some(Error::Unavailable | Error::Permission) => PlaybackFailure::Skip,
        _ => PlaybackFailure::Stop,
    }
}

async fn download_cover(
    http: &reqwest::Client,
    url: &str,
    dir: &std::path::Path,
    engine: &PlaybackEngine,
    generation: u64,
) -> Option<String> {
    let bytes = tokio::time::timeout(
        Duration::from_secs(30),
        crate::cloud::fetch_cover_bytes(http, url, 1_048_576),
    )
    .await
    .ok()??;
    if !engine.is_playback_request_current(generation) {
        return None;
    }
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        netodia_artwork::media::image::artwork::store_image(&bytes, "jpg", &dir)
    })
    .await
    .ok()
    .flatten()
}

/// Candidate order for a newly selected cloud queue item. Repeat-off respects the tail the user
/// selected from; looping modes wrap once. Shuffle anchors the requested item and randomizes the
/// remaining candidates before any network resolution begins.
fn playback_candidates(
    track_count: usize,
    start_index: usize,
    repeat_mode: RepeatMode,
    shuffle: bool,
    from_local: bool,
) -> Vec<usize> {
    if start_index >= track_count {
        return Vec::new();
    }
    // An explicit switch must never replace a local queue with a different song.
    if from_local {
        return vec![start_index];
    }
    let mut candidates = vec![start_index];
    let mut remaining: Vec<usize> = if shuffle {
        (0..track_count).filter(|&index| index != start_index).collect()
    } else {
        let mut after: Vec<_> = (start_index + 1..track_count).collect();
        if repeat_mode.wraps() {
            after.extend(0..start_index);
        }
        after
    };
    if shuffle {
        use rand::seq::SliceRandom;
        remaining.shuffle(&mut rand::rng());
    }
    candidates.extend(remaining);
    candidates
}

// Browsing rows carry an image URL; the player stores downloaded artwork paths instead.
// Keep cover downloads behind the audio handoff even when no song-detail request is needed.
fn queue_track_metadata(mut summary: Arc<TrackSummary>) -> (Arc<TrackSummary>, Option<String>) {
    let cover_url = summary
        .artwork_path
        .as_ref()
        .filter(|path| netodia_net::services::net::http_url(path).is_some())
        .cloned();
    if cover_url.is_some() {
        Arc::make_mut(&mut summary).artwork_path = None;
    }
    (summary, cover_url)
}

async fn resolve_track_metadata(
    cloud: &CloudService,
    song_id: i64,
    known_summary: Option<Arc<TrackSummary>>,
) -> AppResult<(Arc<TrackSummary>, Option<String>)> {
    if let Some(summary) = known_summary {
        return Ok(queue_track_metadata(summary));
    }
    let songs = cloud.songs(&[song_id]).await?;
    let song = songs
        .into_iter()
        .find(|song| song.id == song_id)
        .ok_or_else(|| AppError::network_msg("网易云未返回歌曲信息"))?;
    let is_favorite = cloud.cached_is_liked(song_id).unwrap_or(false);
    Ok(queue_track_metadata(Arc::new(track_summary(song, None, is_favorite))))
}

fn track_summary(song: Song, artwork_path: Option<String>, is_favorite: bool) -> TrackSummary {
    let artist = song.artist_names();
    // ID-based queues must retain the URL until queue_track_metadata defers its download.
    let artwork_path = artwork_path.or(song.album.cover_url);
    TrackSummary {
        id: song.id,
        file_path: String::new(),
        file_name: song.name.clone(),
        title: song.name,
        artist: (!artist.is_empty()).then_some(artist),
        album: (!song.album.name.is_empty()).then_some(song.album.name),
        duration_ms: i64::try_from(song.duration_ms).unwrap_or(i64::MAX),
        artwork_path,
        track_number: None,
        disc_number: None,
        last_position: 0,
        is_favorite,
        rating: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        replaygain_album_gain: None,
        replaygain_album_peak: None,
    }
}

fn open_buffered_source(
    url: &str,
    extension: &str,
    reported_size: Option<u64>,
    start: Duration,
    reader: Option<RangeReader>,
    http: Option<reqwest::Client>,
) -> AppResult<(BufferedAudioSource, RangeReader)> {
    let mut reader = match reader {
        Some(reader) => reader,
        None => RangeReader::open(url)
            .map_err(|error| AppError::network("在线播放源加载失败", error))?,
    };
    if let Some(http) = http {
        reader.buffer_track(http);
    }
    let reusable = reader.reopen();
    let byte_len = reader.byte_len().or(reported_size);
    let extension = extension.to_owned();
    let ready = Arc::new(AtomicBool::new(false));
    let retry_ready = Arc::clone(&ready);
    let source = BufferedAudioSource::open_cancellable(move |cancelled| {
        // Opening, seeking and the first PCM block must still report failures to the caller.
        // Only a source the caller can retire may wait indefinitely for a route to recover.
        reader.retry_interrupted_reads(move || {
            retry_ready.load(Ordering::Acquire) && !cancelled.load(Ordering::Acquire)
        });
        let mut decoder = FileDecoder::open_reader(reader, &extension, byte_len)?;
        if !start.is_zero() {
            decoder
                .try_seek(start)
                .map_err(|error| AppError::Player(format!("在线播放定位失败：{error}")))?;
        }
        Ok(decoder)
    })?;
    ready.store(true, Ordering::Release);
    Ok((source, reusable))
}

fn queue_cloud_tracks(
    queue: &mut netodia_engine::player::engine::queue::QueueState,
    tracks: Vec<Arc<TrackSummary>>,
    play_next: bool,
) {
    if play_next {
        queue.insert_next_many(tracks.into_iter());
    } else {
        queue.add_tracks(tracks);
    }
}

#[cfg(test)]
#[path = "tests/cloud_queue_tests.rs"]
mod queue_tests;

fn decoder_extension(format: &str) -> &'static str {
    match format.to_ascii_lowercase().as_str() {
        "flac" => "flac",
        "aac" => "aac",
        "m4a" => "m4a",
        "wav" => "wav",
        "opus" => "opus",
        "ogg" => "ogg",
        "mp4" => "mp4",
        _ => "mp3",
    }
}

#[cfg(test)]
#[path = "tests/cloud_seek_tests.rs"]
mod seek_tests;

#[cfg(test)]
mod tests {
    use super::{decoder_extension, open_buffered_source, playback_candidates, track_summary};
    use netodia_audio::player::source::audio::AudioSource;
    use netodia_core::entities::cloud::{Album, Artist, Song};
    use netodia_engine::player::engine::types::RepeatMode;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    pub(super) fn serve_media(
        listener: TcpListener,
        bytes: Vec<u8>,
    ) -> thread::JoinHandle<std::io::Result<()>> {
        thread::spawn(move || {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut request = Vec::new();
            let mut chunk = [0; 512];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk)?;
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )?;
            stream.write_all(&bytes)
        })
    }

    #[test]
    fn native_policy_prefers_a_supported_source_while_highest_keeps_master() {
        use super::{active_rank_satisfies_request, source_rank};
        use netodia_core::entities::cloud::Quality::{Master, Spatial};

        assert!(source_rank(false, true, Some(Spatial)) > source_rank(false, false, Some(Master)));
        assert!(source_rank(true, false, Some(Master)) > source_rank(true, true, Some(Spatial)));
        let master = source_rank(false, false, Some(Master));
        assert!(!active_rank_satisfies_request(Some(master), false, Master));
        assert!(active_rank_satisfies_request(Some(master), true, Master));
    }

    #[test]
    fn decoder_hint_accepts_known_formats_and_defaults_unknown_values() {
        for (input, expected) in
            [("mp3", "mp3"), ("FLAC", "flac"), ("aac", "aac"), ("m4a", "m4a"), ("unknown", "mp3")]
        {
            assert_eq!(decoder_extension(input), expected);
        }
    }

    #[test]
    fn a_source_switch_never_falls_back_to_another_song() {
        assert_eq!(playback_candidates(4, 2, RepeatMode::All, false, true), vec![2]);
        assert_eq!(playback_candidates(4, 0, RepeatMode::All, true, true), vec![0]);
    }

    #[test]
    fn unavailable_queue_candidates_follow_repeat_and_shuffle_rules() {
        assert_eq!(
            playback_candidates(4, 2, RepeatMode::Off, false, false),
            vec![2, 3],
            "repeat-off must not wrap before the selected queue position"
        );
        assert_eq!(playback_candidates(4, 2, RepeatMode::All, false, false), vec![2, 3, 0, 1]);
        assert_eq!(playback_candidates(4, 2, RepeatMode::One, false, false), vec![2, 3, 0, 1]);

        let shuffled = playback_candidates(8, 5, RepeatMode::Off, true, false);
        assert_eq!(shuffled.first(), Some(&5), "shuffle keeps the requested song first");
        let mut sorted = shuffled;
        sorted.sort_unstable();
        assert_eq!(sorted, (0..8).collect::<Vec<_>>(), "shuffle tries each queue row once");
    }

    #[test]
    fn cloud_track_summary_keeps_the_metadata_the_player_bar_renders() {
        let summary = track_summary(
            Song {
                id: 812,
                name: "Cloud song".to_owned(),
                artists: vec![Artist {
                    id: 91,
                    name: "Cloud artist".to_owned(),
                    ..Artist::default()
                }],
                album: Album {
                    id: 77,
                    name: "Cloud album".to_owned(),
                    cover_url: Some("https://p1.music.126.net/cover.jpg".to_owned()),
                    ..Album::default()
                },
                duration_ms: 181_000,
                ..Song::default()
            },
            Some("/cache/cover.jpg".to_owned()),
            true,
        );

        assert_eq!(summary.id, 812);
        assert_eq!(summary.title, "Cloud song");
        assert_eq!(summary.artist.as_deref(), Some("Cloud artist"));
        assert_eq!(summary.album.as_deref(), Some("Cloud album"));
        assert_eq!(summary.duration_ms, 181_000);
        assert_eq!(summary.artwork_path.as_deref(), Some("/cache/cover.jpg"));
        assert!(summary.file_path.is_empty());
        assert!(summary.is_favorite);
    }

    #[test]
    fn a_non_range_cdn_response_reaches_the_buffered_decoder()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes =
            std::fs::read(std::path::Path::new(netodia_testkit::ASSETS_DIR).join("silence.wav"))?;
        let length = u64::try_from(bytes.len())?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/track.wav", listener.local_addr()?);
        let server = serve_media(listener, bytes);

        let (mut source, reader) =
            open_buffered_source(&url, "wav", Some(length), Duration::ZERO, None, None)?;

        assert_eq!(source.sample_rate().get(), 44_100);
        assert_eq!(source.channels().get(), 1);
        assert_eq!(source.total_duration(), Some(Duration::from_secs(1)));
        assert!(source.next().is_some());
        server.join().map_err(|_| std::io::Error::other("media server panicked"))??;

        // A non-range host used to download the whole track again for every slider release.
        // Its server is now gone, but both decoders can still read independent positions.
        let (mut sought, _) = open_buffered_source(
            &url,
            "wav",
            Some(length),
            Duration::from_millis(500),
            Some(reader),
            None,
        )?;
        assert!(sought.next().is_some());
        assert!(source.next().is_some());
        Ok(())
    }

    #[tokio::test]
    async fn an_active_ticket_resolves_without_an_api_request()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{ActiveStreamTicket, CloudPlayback, QueueUpdate, ReservedPlayback};
        use crate::state::fixtures::TestPlayback;
        use netodia_core::entities::cloud::{Quality, StreamTicket};
        use netodia_engine::player::engine::state::lock_state;
        use std::sync::Arc;
        use std::time::Instant;

        let fixture = TestPlayback::empty().await?;
        let (cloud, calls) = crate::cloud::tests::service_for_cached_media_test();
        let playback = CloudPlayback::new(
            cloud,
            reqwest::Client::new(),
            fixture.tmp.path().join("artwork"),
            fixture.ctx.engine.clone(),
            fixture.ctx.player_state.clone(),
            fixture.ctx.sinks.clone(),
        );
        let summary = Arc::new(track_summary(
            Song { id: 812, name: "Cloud song".into(), ..Song::default() },
            None,
            false,
        ));
        lock_state(&fixture.ctx.player_state).source = Some(summary.clone());
        let bytes =
            std::fs::read(std::path::Path::new(netodia_testkit::ASSETS_DIR).join("silence.wav"))?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/track.wav", listener.local_addr()?);
        let server = serve_media(listener, bytes);
        let ticket = ActiveStreamTicket {
            ticket: StreamTicket {
                song_id: 812,
                url,
                format: "wav".into(),
                expires_after_seconds: 3600,
                trial: false,
                size: None,
                level: None,
                bitrate: None,
            },
            quality: Quality::default(),
            expires_at: Instant::now() + Duration::from_hours(1),
            reader: None,
        };
        *playback.active_stream_ticket.write() = Some(ticket.clone());
        let cached = playback.valid_stream_ticket(812, Quality::default());

        let request = ReservedPlayback {
            song_id: 812,
            quality: Quality::default(),
            volume: 1.0,
            speed: 1.0,
            start_position: None,
            generation: fixture.ctx.engine.reserve_playback_request(),
            keep_paused: false,
            queue_update: QueueUpdate::Preserve,
        };
        let resolved = playback.resolve_playback_track(&request, cached, None, false).await?;

        assert!(resolved.reused);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(Arc::ptr_eq(&resolved.summary, &summary));
        assert!(playback.valid_stream_ticket(813, Quality::default()).is_none());
        assert!(playback.valid_stream_ticket(812, Quality::Lossless).is_none());

        let mut expired = ticket;
        expired.expires_at = Instant::now();
        *playback.active_stream_ticket.write() = Some(expired);
        assert!(playback.valid_stream_ticket(812, Quality::default()).is_none());
        assert!(playback.resolve_playback_track(&request, None, None, false).await.is_err());
        assert!(calls.load(std::sync::atomic::Ordering::Relaxed) > 0);
        server.join().map_err(|_| std::io::Error::other("media server panicked"))??;
        Ok(())
    }
}
