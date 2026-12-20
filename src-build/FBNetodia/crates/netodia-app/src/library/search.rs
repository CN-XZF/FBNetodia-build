use crate::flagship::{
    SearchFailure, SearchGroup, SearchGroupState, SearchRequest, SearchTrack, SourceScope,
};
use crate::platforms::{Operation, Platform, TrackKey};
use crate::state::AppState;
use netodia_core::entities::cloud::SearchKind;
use netodia_core::entities::search::SearchResults;
use netodia_core::error::AppError;
use netodia_store::database::{DbPool, queries};

/// A blank query answers four empty lists, and the guard for that is
/// `queries::search::search_all`'s own: it trims and returns before it builds a MATCH, so a copy
/// here would be a second statement of one argument rather than a second layer of safety.
pub async fn search_all(db: &DbPool, query: String) -> Result<SearchResults, AppError> {
    queries::search::search_all(db, &query).await
}

/// Resolve one group at a time. The caller can run permitted groups concurrently,
/// present them as they arrive and retry only the group that failed.
pub async fn search_group(
    state: &AppState,
    request: &SearchRequest,
    source: &SourceScope,
    next_page: Option<&str>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> SearchGroup {
    let combined = request.sources.iter().any(|other| other.platform() != source.platform());
    let signed_in = matches!(source, SourceScope::NetEase { account: Some(_), .. });
    let fetch = async {
        if !request.sources.contains(source)
            || (combined && !source.platform().allows(Operation::AggregateSearch, signed_in, true))
        {
            SearchGroupState::Failed(SearchFailure::Denied)
        } else if request.keyword.trim().is_empty() {
            SearchGroupState::Ready { tracks: Vec::new(), next_page: None }
        } else {
            match source {
                SourceScope::Local if next_page.is_none() => local_group(state, request).await,
                SourceScope::Local => SearchGroupState::Failed(SearchFailure::Unavailable),
                SourceScope::NetEase { .. } => {
                    netease_group(state, request, source, next_page).await
                }
            }
        }
    };
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            log::debug!(target: "flagship_perf", "FBPERF search_cancelled");
            SearchGroupState::Failed(SearchFailure::Cancelled)
        }
        () = state.shutdown_token.cancelled() => SearchGroupState::Failed(SearchFailure::Cancelled),
        result = fetch => result,
    };
    SearchGroup { request_id: request.id, source: source.clone(), state: result }
}

async fn local_group(state: &AppState, request: &SearchRequest) -> SearchGroupState {
    if !Platform::Local.allows(Operation::Search, false, true) {
        return SearchGroupState::Failed(SearchFailure::Denied);
    }
    match search_all(&state.db, request.keyword.clone()).await {
        Ok(results) => SearchGroupState::Ready {
            tracks: results
                .tracks
                .into_iter()
                .map(|track| SearchTrack {
                    key: TrackKey { platform: Platform::Local, original: track.id.to_string() },
                    title: track.title,
                    artist: track.artist,
                })
                .collect(),
            next_page: None,
        },
        Err(_) => SearchGroupState::Failed(SearchFailure::Unavailable),
    }
}

async fn netease_group(
    state: &AppState,
    request: &SearchRequest,
    source: &SourceScope,
    next_page: Option<&str>,
) -> SearchGroupState {
    let session = state.cloud.status();
    if SourceScope::netease(&session) != *source {
        return SearchGroupState::Failed(SearchFailure::SessionChanged);
    }
    if !Platform::NetEase.allows(Operation::Search, session.account.is_some(), true) {
        return SearchGroupState::Failed(SearchFailure::Denied);
    }
    let Some(offset) = next_page
        .map_or(Some(0), |token| token.parse::<u64>().ok())
        .filter(|offset| offset % 30 == 0)
    else {
        return SearchGroupState::Failed(SearchFailure::Unavailable);
    };
    let cancellation = state.cloud.account_tasks_token();
    let result = tokio::select! {
        () = cancellation.cancelled() => return SearchGroupState::Failed(SearchFailure::SessionChanged),
        result = tokio::time::timeout(
            std::time::Duration::from_secs(12),
            state.cloud.search(&request.keyword, SearchKind::Songs, offset),
        ) => result,
    };
    if SourceScope::netease(&state.cloud.status()) != *source {
        return SearchGroupState::Failed(SearchFailure::SessionChanged);
    }
    let results = match result {
        Ok(Ok(results)) => results,
        Ok(Err(AppError::Network { .. })) | Err(_) => {
            return SearchGroupState::Failed(SearchFailure::Offline);
        }
        Ok(Err(_)) => return SearchGroupState::Failed(SearchFailure::Unavailable),
    };
    let next_page = offset
        .checked_add(30)
        .filter(|next| results.songs.len() == 30 && *next < results.song_count)
        .map(|next| next.to_string());
    let tracks = results
        .songs
        .into_iter()
        .filter(|song| song.id > 0)
        .map(|song| {
            let artist = song.artist_names();
            SearchTrack {
                key: TrackKey { platform: Platform::NetEase, original: song.id.to_string() },
                title: song.name,
                artist: (!artist.is_empty()).then_some(artist),
            }
        })
        .collect();
    SearchGroupState::Ready { tracks, next_page }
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
