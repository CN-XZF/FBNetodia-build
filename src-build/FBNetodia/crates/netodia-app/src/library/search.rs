use crate::flagship::{
    SearchFailure, SearchGroup, SearchGroupState, SearchRequest, SearchTrack, SourceScope,
};
use crate::platforms::{Operation, Platform, TrackKey};
use crate::state::AppState;
use netodia_core::entities::cloud::{SearchKind, Song};
use netodia_core::entities::search::SearchResults;
use netodia_core::error::AppError;
use netodia_store::database::{DbPool, queries};

/// A blank query answers four empty lists, and the guard for that is
/// `queries::search::search_all`'s own: it trims and returns before it builds a MATCH, so a copy
/// here would be a second statement of one argument rather than a second layer of safety.
pub async fn search_all(db: &DbPool, query: String) -> Result<SearchResults, AppError> {
    queries::search::search_all(db, &query).await
}

/// Rich rows for the single-source view. The group remains the authority
/// for playback keys and the next-page token.
pub enum SearchDetails {
    Local(SearchResults),
    NetEase(Vec<Song>),
}

/// Resolve one group at a time so permitted sources can appear independently.
pub async fn search_group(
    state: &AppState,
    request: &SearchRequest,
    source: &SourceScope,
    next_page: Option<&str>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> (SearchGroup, Option<SearchDetails>) {
    let combined = request.sources.iter().any(|other| other.platform() != source.platform());
    let signed_in = matches!(source, SourceScope::NetEase { account: Some(_), .. });
    let fetch = async {
        if !request.sources.contains(source)
            || (combined && !source.platform().allows(Operation::AggregateSearch, signed_in, true))
        {
            (SearchGroupState::Failed(SearchFailure::Denied), None)
        } else if request.keyword.trim().is_empty() {
            (SearchGroupState::Ready { tracks: Vec::new(), next_page: None }, None)
        } else {
            match source {
                SourceScope::Local if next_page.is_none() => local_group(state, request).await,
                SourceScope::Local => (SearchGroupState::Failed(SearchFailure::Unavailable), None),
                SourceScope::NetEase { .. } => {
                    netease_group(state, request, source, next_page).await
                }
            }
        }
    };
    let (result, details) = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            log::debug!(target: "flagship_perf", "FBPERF search_cancelled");
            (SearchGroupState::Failed(SearchFailure::Cancelled), None)
        }
        () = state.shutdown_token.cancelled() => (SearchGroupState::Failed(SearchFailure::Cancelled), None),
        result = fetch => result,
    };
    (SearchGroup { request_id: request.id, source: source.clone(), state: result }, details)
}

async fn local_group(
    state: &AppState,
    request: &SearchRequest,
) -> (SearchGroupState, Option<SearchDetails>) {
    if !Platform::Local.allows(Operation::Search, false, true) {
        return (SearchGroupState::Failed(SearchFailure::Denied), None);
    }
    match search_all(&state.db, request.keyword.clone()).await {
        Ok(results) => (
            SearchGroupState::Ready {
                tracks: results
                    .tracks
                    .iter()
                    .map(|track| SearchTrack {
                        key: TrackKey { platform: Platform::Local, original: track.id.to_string() },
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                    })
                    .collect(),
                next_page: None,
            },
            Some(SearchDetails::Local(results)),
        ),
        Err(_) => (SearchGroupState::Failed(SearchFailure::Unavailable), None),
    }
}

async fn netease_group(
    state: &AppState,
    request: &SearchRequest,
    source: &SourceScope,
    next_page: Option<&str>,
) -> (SearchGroupState, Option<SearchDetails>) {
    let session = state.cloud.status();
    if SourceScope::netease(&session) != *source {
        return (SearchGroupState::Failed(SearchFailure::SessionChanged), None);
    }
    if !Platform::NetEase.allows(Operation::Search, session.account.is_some(), true) {
        return (SearchGroupState::Failed(SearchFailure::Denied), None);
    }
    let Some(offset) = next_page
        .map_or(Some(0), |token| token.parse::<u64>().ok())
        .filter(|offset| offset % 30 == 0)
    else {
        return (SearchGroupState::Failed(SearchFailure::Unavailable), None);
    };
    let cancellation = state.cloud.account_tasks_token();
    let result = tokio::select! {
        () = cancellation.cancelled() => return (SearchGroupState::Failed(SearchFailure::SessionChanged), None),
        result = tokio::time::timeout(
            std::time::Duration::from_secs(12),
            state.cloud.search(&request.keyword, SearchKind::Songs, offset),
        ) => result,
    };
    if SourceScope::netease(&state.cloud.status()) != *source {
        return (SearchGroupState::Failed(SearchFailure::SessionChanged), None);
    }
    let results = match result {
        Ok(Ok(results)) => results,
        Ok(Err(AppError::Network { .. })) | Err(_) => {
            return (SearchGroupState::Failed(SearchFailure::Offline), None);
        }
        Ok(Err(_)) => return (SearchGroupState::Failed(SearchFailure::Unavailable), None),
    };
    let next_page = offset
        .checked_add(30)
        .filter(|next| results.songs.len() == 30 && *next < results.song_count && *next < 10_000)
        .map(|next| next.to_string());
    let tracks = results
        .songs
        .iter()
        .filter(|song| song.id > 0)
        .map(|song| {
            let artist = song.artist_names();
            SearchTrack {
                key: TrackKey { platform: Platform::NetEase, original: song.id.to_string() },
                title: song.name.clone(),
                artist: (!artist.is_empty()).then_some(artist),
            }
        })
        .collect();
    (SearchGroupState::Ready { tracks, next_page }, Some(SearchDetails::NetEase(results.songs)))
}

pub fn get_search_history(state: &AppState) -> Result<Vec<String>, AppError> {
    Ok(state.search_history.get())
}

pub async fn add_search_history(state: &AppState, query: String) -> Result<Vec<String>, AppError> {
    state.search_history.add(&query).await
}

pub async fn remove_search_history(
    state: &AppState,
    query: String,
) -> Result<Vec<String>, AppError> {
    state.search_history.remove(&query).await
}

pub async fn clear_search_history(state: &AppState) -> Result<Vec<String>, AppError> {
    state.search_history.clear().await
}
