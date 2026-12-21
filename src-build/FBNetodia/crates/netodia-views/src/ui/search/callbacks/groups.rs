//! Search results are scoped to the current query and account. Only explicit
//! playback callbacks translate a displayed row or group into a queue command.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use netodia_app::flagship::{
    self, PlaybackRequestState, SearchFailure, SearchGroup, SearchGroupState, SearchRequest,
    SourceScope,
};
use netodia_app::library::search::{SearchDetails, search_group};
use netodia_app::state::AppState;
use netodia_core::entities::search::SearchResults;
use netodia_core::utils::toast::{self, ToastKind};
use netodia_ui::{AppWindow, Nav, Search, SourceSearchGroup, SourceSearchTrack};
use parking_lot::Mutex;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use tokio_util::sync::CancellationToken;

use super::super::{SearchUi, apply, fetch};

const LOCAL: i32 = 1;
const NETEASE: i32 = 2;
const MAX_LOADED_TRACKS: usize = 300;

fn source(state: &AppState, index: i32) -> Option<SourceScope> {
    match index {
        LOCAL => Some(SourceScope::Local),
        NETEASE => Some(SourceScope::netease(&state.cloud.status())),
        _ => None,
    }
}

fn index(scope: &SourceScope) -> i32 {
    match scope {
        SourceScope::Local => LOCAL,
        SourceScope::NetEase { .. } => NETEASE,
    }
}

fn page_results(page: SearchDetails, state: &AppState) -> SearchResults {
    match page {
        SearchDetails::Local(results) => results,
        SearchDetails::NetEase(songs) => SearchResults {
            tracks: songs
                .into_iter()
                .filter(|song| song.id > 0)
                .map(|song| fetch::cloud_song_row(song, state))
                .collect(),
            albums: Vec::new(),
            artists: Vec::new(),
            genres: Vec::new(),
        },
    }
}

struct Group {
    result: SearchGroup,
    pending: bool,
    error: Option<SearchFailure>,
    details: Option<SearchResults>,
}

impl Group {
    fn token(&self) -> Option<String> {
        match &self.result.state {
            SearchGroupState::Ready { next_page, .. } => next_page.clone(),
            _ => None,
        }
    }

    fn apply(&mut self, result: SearchGroup, details: Option<SearchResults>) {
        self.pending = false;
        match result.state {
            SearchGroupState::Ready { tracks, next_page } => {
                let mut previous = match &mut self.result.state {
                    SearchGroupState::Ready { tracks, .. } => std::mem::take(tracks),
                    _ => Vec::new(),
                };
                let mut seen: HashSet<_> = previous.iter().map(|track| track.key.clone()).collect();
                previous.extend(tracks.into_iter().filter(|track| seen.insert(track.key.clone())));
                previous.truncate(MAX_LOADED_TRACKS);
                self.result.state = SearchGroupState::Ready {
                    next_page: next_page.filter(|_| previous.len() < MAX_LOADED_TRACKS),
                    tracks: previous,
                };
                if let Some(mut details) = details {
                    if let Some(prior) = &mut self.details {
                        let mut seen: HashSet<_> =
                            prior.tracks.iter().map(|track| track.id).collect();
                        prior.tracks.extend(
                            details.tracks.into_iter().filter(|track| seen.insert(track.id)),
                        );
                        prior.tracks.truncate(MAX_LOADED_TRACKS);
                    } else {
                        let mut seen = HashSet::new();
                        details.tracks.retain(|track| seen.insert(track.id));
                        details.tracks.truncate(MAX_LOADED_TRACKS);
                        self.details = Some(details);
                    }
                }
            }
            SearchGroupState::Failed(error) => self.error = Some(error),
            SearchGroupState::Loading => {}
        }
    }

    fn row(&self, compact: bool) -> SourceSearchGroup {
        let tracks = match &self.result.state {
            SearchGroupState::Ready { tracks, .. } => tracks.as_slice(),
            _ => &[],
        };
        let status = match self.error {
            Some(SearchFailure::Denied) => 3,
            Some(SearchFailure::SessionChanged) => 4,
            Some(SearchFailure::Offline) => 5,
            Some(_) => 6,
            None if self.pending => 0,
            None if tracks.is_empty() => 1,
            None => 2,
        };
        SourceSearchGroup {
            source: index(&self.result.source),
            status,
            pending: self.pending,
            can_page: self.token().is_some(),
            can_play: !tracks.is_empty(),
            tracks: if compact {
                ModelRc::new(VecModel::from(
                    tracks
                        .iter()
                        .map(|track| SourceSearchTrack {
                            id: track.key.original.as_str().into(),
                            title: track.title.as_str().into(),
                            artist: track.artist.as_deref().unwrap_or_default().into(),
                        })
                        .collect::<Vec<_>>(),
                ))
            } else {
                ModelRc::default()
            },
        }
    }
}

struct Active {
    request: SearchRequest,
    cancellation: CancellationToken,
    groups: Vec<Group>,
}

#[derive(Clone)]
pub(super) struct Groups {
    active: Arc<Mutex<Option<Active>>>,
    state: AppState,
    search: Arc<SearchUi>,
    weak: Weak<AppWindow>,
}

impl Groups {
    pub(super) fn new(ui: &AppWindow, state: &AppState, search: &Arc<SearchUi>) -> Self {
        Self {
            active: Arc::default(),
            state: state.clone(),
            search: search.clone(),
            weak: ui.as_weak(),
        }
    }

    pub(super) fn clear(&self, ui: &AppWindow) {
        self.search.replace_fetch();
        self.active.lock().take();
        self.search.state().last_query.lock().clear();
        self.search.state().last_results.lock().take();
        ui.global::<Search>().set_source_groups(ModelRc::default());
    }

    pub(super) fn commit(&self, ui: &AppWindow, keyword: String) {
        let (id, cancellation) = self.search.replace_fetch();
        let filter = ui.global::<Search>().get_source_filter();
        let sources = if filter == 0 {
            [LOCAL, NETEASE].into_iter().filter_map(|i| source(&self.state, i)).collect()
        } else {
            source(&self.state, filter).into_iter().collect()
        };
        let request = SearchRequest { id, keyword, sources };
        let groups = request
            .sources
            .iter()
            .cloned()
            .map(|source| Group {
                result: SearchGroup { request_id: id, source, state: SearchGroupState::Loading },
                pending: false,
                error: None,
                details: None,
            })
            .collect();
        *self.active.lock() = Some(Active { request: request.clone(), cancellation, groups });
        for scope in &request.sources {
            self.fetch(ui, index(scope));
        }
        fetch::schedule_history_add(&self.state, &self.search, &self.weak, request.keyword);
    }

    fn paint(ui: &AppWindow, active: &Active) {
        let g = ui.global::<Search>();
        let compact = g.get_source_filter() == 0;
        g.set_source_groups(ModelRc::new(VecModel::from(
            active.groups.iter().map(|group| group.row(compact)).collect::<Vec<_>>(),
        )));
        if active.groups.iter().all(|group| {
            !group.pending
                && (group.error.is_some()
                    || matches!(group.result.state, SearchGroupState::Ready { .. }))
        }) && (compact || active.groups.iter().all(|group| group.details.is_none()))
        {
            g.set_loading(false);
            g.set_results_ready(true);
        }
    }

    fn fetch(&self, ui: &AppWindow, which: i32) {
        let Some(live) = source(&self.state, which) else { return };
        if ui.global::<Nav>().get_selected_index() != 0 {
            return;
        }
        let (request, cancellation, token) = {
            let mut guard = self.active.lock();
            let Some(active) = guard.as_mut() else { return };
            if ui.global::<Search>().get_query().trim() != active.request.keyword {
                return;
            }
            let Some(group) = active.groups.iter_mut().find(|g| index(&g.result.source) == which)
            else {
                return;
            };
            if group.pending || group.error == Some(SearchFailure::Denied) {
                return;
            }
            if group.result.source != live {
                group.result.source = live.clone();
                group.result.state = SearchGroupState::Loading;
                group.details = None;
                active
                    .request
                    .sources
                    .iter_mut()
                    .filter(|scope| index(scope) == which)
                    .for_each(|scope| *scope = live.clone());
            }
            let token = group.token();
            if token.is_none() && matches!(group.result.state, SearchGroupState::Ready { .. }) {
                return;
            }
            group.pending = true;
            group.error = None;
            Self::paint(ui, active);
            (active.request.clone(), active.cancellation.clone(), token)
        };
        let this = self.clone();
        let compact = ui.global::<Search>().get_source_filter() == 0;
        self.state.runtime.spawn(async move {
            let (result, details) =
                search_group(&this.state, &request, &live, token.as_deref(), &cancellation).await;
            let details = if compact || cancellation.is_cancelled() {
                None
            } else {
                details.map(|page| page_results(page, &this.state))
            };
            if let Some(details) = &details {
                fetch::prewarm_result_covers(&this.search, details).await;
            }
            let weak = this.weak.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let mut guard = this.active.lock();
                let Some(active) = guard.as_mut() else { return };
                let Some(live) = source(&this.state, which) else { return };
                if cancellation.is_cancelled()
                    || !result.belongs_to(&active.request, &live)
                    || ui.global::<Nav>().get_selected_index() != 0
                    || ui.global::<Search>().get_query().trim() != active.request.keyword
                {
                    return;
                }
                let Some(group) = active.groups.iter_mut().find(|g| g.result.source == live) else {
                    return;
                };
                let refresh_details = details.is_some();
                // Keep favorite/rating changes made while the new page was in flight.
                if token.is_some()
                    && refresh_details
                    && let Some(cached) = this.search.state().last_results.lock().clone()
                    && group.details.as_ref().is_some_and(|current| {
                        current.tracks.iter().map(|t| t.id).eq(cached.tracks.iter().map(|t| t.id))
                    })
                {
                    group.details = Some(cached);
                }
                group.apply(result, details);
                if refresh_details && let Some(details) = &group.details {
                    let (generation, token) = match live {
                        SourceScope::Local => (u64::MAX, CancellationToken::new()),
                        SourceScope::NetEase { generation, .. } => {
                            (generation, this.state.cloud.account_tasks_token())
                        }
                    };
                    if source(&this.state, which).as_ref() == Some(&live) {
                        apply::apply_results_to_slint(
                            &this.search,
                            &this.weak,
                            details,
                            &request.keyword,
                            Some((request.id, generation, token)),
                        );
                    }
                }
                Self::paint(&ui, active);
            });
        });
    }

    fn play(&self, ui: &AppWindow, which: i32, original: Option<&str>) {
        let Some(live) = source(&self.state, which) else { return };
        let guard = self.active.lock();
        let Some(active) = guard.as_ref() else { return };
        if ui.global::<Nav>().get_selected_index() != 0
            || ui.global::<Search>().get_query().trim() != active.request.keyword
        {
            return;
        }
        let Some(group) =
            active.groups.iter().find(|g| g.result.belongs_to(&active.request, &live))
        else {
            return;
        };
        if let Some(original) = original {
            if let SearchGroupState::Ready { tracks, .. } = &group.result.state
                && let Some(track) = tracks.iter().find(|track| track.key.original == original)
            {
                self.report(flagship::play_once(&self.state, &live, &track.key));
            }
        } else {
            let mut ordered = group.result.clone();
            if let Some(details) = &group.details
                && let SearchGroupState::Ready { tracks, .. } = &mut ordered.state
            {
                let sort = self.search.state().sort.lock().clone();
                let positions: std::collections::HashMap<_, _> =
                    apply::ordered_tracks(&details.tracks, &sort)
                        .into_iter()
                        .enumerate()
                        .map(|(index, row)| (row.id.to_string(), index))
                        .collect();
                tracks.sort_by_key(|track| {
                    positions.get(&track.key.original).copied().unwrap_or(usize::MAX)
                });
            }
            self.report(flagship::play_search_group(&self.state, &active.request, &ordered, None));
        }
    }

    fn report(&self, result: impl Future<Output = PlaybackRequestState> + Send + 'static) {
        self.state.runtime.spawn(async move {
            if let PlaybackRequestState::Failed(reason) = result.await {
                toast::notify(ToastKind::OperationFailed, format!("{reason:?}"));
            }
        });
    }

    pub(super) fn wire(&self, ui: &AppWindow) {
        let ui_search = ui.global::<Search>();
        let this = self.clone();
        ui_search.on_request_source_page(move |which| {
            if let Some(ui) = this.weak.upgrade() {
                this.fetch(&ui, which);
            }
        });
        let this = self.clone();
        ui_search.on_play_source_group(move |which| {
            if let Some(ui) = this.weak.upgrade() {
                this.play(&ui, which, None);
            }
        });
        let this = self.clone();
        ui_search.on_play_source_result(move |which, id| {
            if let Some(ui) = this.weak.upgrade() {
                this.play(&ui, which, Some(id.as_str()));
            }
        });
        let this = self.clone();
        ui_search.on_resume_source(move |which| {
            if this.weak.upgrade().is_some_and(|ui| ui.global::<Nav>().get_selected_index() == 0)
                && let Some(live) = source(&this.state, which)
            {
                this.report(flagship::continue_source(&this.state, &live));
            }
        });
        let this = self.clone();
        ui_search.on_play_local_result(move |id| {
            if let Some(ui) = this.weak.upgrade() {
                this.play(&ui, LOCAL, Some(id.as_str()));
            }
        });
        let this = self.clone();
        ui_search.on_play_cloud_row(move |id, _| {
            if let Some(ui) = this.weak.upgrade() {
                this.play(&ui, NETEASE, Some(id.as_str()));
            }
        });
        self.watch_account();
    }

    fn watch_account(&self) {
        let this = self.clone();
        let mut account = self.state.cloud.subscribe();
        let mut generation = account.borrow_and_update().generation;
        self.state.task_tracker.spawn(async move {
            loop {
                tokio::select! {
                    () = this.state.shutdown_token.cancelled() => return,
                    changed = account.changed() => if changed.is_err() { return },
                }
                let next = account.borrow_and_update().generation;
                if next == generation {
                    continue;
                }
                generation = next;
                let this = this.clone();
                let weak = this.weak.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let mut guard = this.active.lock();
                    let Some(active) = guard.as_mut() else { return };
                    let Some(group) =
                        active.groups.iter_mut().find(|g| index(&g.result.source) == NETEASE)
                    else {
                        return;
                    };
                    if group.error == Some(SearchFailure::Denied)
                        || source(&this.state, NETEASE).as_ref() == Some(&group.result.source)
                    {
                        return;
                    }
                    group.pending = false;
                    group.result.state = SearchGroupState::Loading;
                    group.details = None;
                    group.error = Some(SearchFailure::SessionChanged);
                    if ui.global::<Search>().get_source_filter() == NETEASE {
                        this.search.result_account.store(u64::MAX, Ordering::Release);
                        this.search.state().last_results.lock().take();
                        this.search.state().last_query.lock().clear();
                        apply::teardown_models_on_leave(&ui);
                        ui.global::<Search>().set_focused_track(SharedString::default());
                    }
                    Self::paint(&ui, active);
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netodia_app::flagship::SearchTrack;
    use netodia_app::platforms::{Platform, TrackKey};

    fn page(ids: &[&str], next: Option<&str>) -> SearchGroup {
        SearchGroup {
            request_id: 9,
            source: SourceScope::NetEase { account: Some("7".into()), generation: 2 },
            state: SearchGroupState::Ready {
                tracks: ids
                    .iter()
                    .map(|id| SearchTrack {
                        key: TrackKey { platform: Platform::NetEase, original: (*id).into() },
                        title: (*id).into(),
                        artist: None,
                    })
                    .collect(),
                next_page: next.map(str::to_owned),
            },
        }
    }

    #[test]
    fn failed_page_keeps_retry_token_and_overlapping_page_preserves_order()
    -> Result<(), &'static str> {
        let mut group = Group {
            result: page(&["42", "9223372036854775807"], Some("30")),
            pending: true,
            error: None,
            details: None,
        };
        group.apply(
            SearchGroup {
                state: SearchGroupState::Failed(SearchFailure::Offline),
                ..group.result.clone()
            },
            None,
        );
        assert_eq!(group.token().as_deref(), Some("30"));
        assert!(!group.pending);
        group.error = None; // A new page request clears the previous error.
        group.apply(page(&["42", "43"], None), None);
        let SearchGroupState::Ready { tracks, next_page } = group.result.state else {
            return Err("group must preserve the loaded page");
        };
        assert_eq!(
            tracks.iter().map(|track| track.key.original.as_str()).collect::<Vec<_>>(),
            ["42", "9223372036854775807", "43"]
        );
        assert!(next_page.is_none());
        Ok(())
    }
}
