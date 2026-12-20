//! The home snapshot is local. Cloud recommendations use the authenticated playlist route.
use netodia_app::library::{playlists, recently_played};
use netodia_app::services::view_state::OFFLINE_START_PAGE;
use netodia_app::state::AppState;
use netodia_ui::{AppWindow, HomeItem, Nav};
use slint::{ComponentHandle, ModelRc, VecModel};

fn rows(items: impl Iterator<Item = (i64, String)>) -> ModelRc<HomeItem> {
    ModelRc::new(VecModel::from(
        items
            .map(|(id, label)| HomeItem { original: id.to_string().into(), label: label.into() })
            .collect::<Vec<_>>(),
    ))
}

pub(super) fn wire(ui: &AppWindow, state: &AppState) {
    let nav = ui.global::<Nav>();
    nav.on_play_home_track(super::local_play_handler(state));
    let weak = ui.as_weak();
    let db = state.db.clone();
    let runtime = state.runtime.clone();
    nav.on_refresh_home(move || {
        let Some(ui) = weak.upgrade() else { return };
        let nav = ui.global::<Nav>();
        if nav.get_home_loading() {
            return;
        }
        nav.set_home_loading(true);
        nav.set_home_failed(false);
        let db = db.clone();
        let weak = weak.clone();
        runtime.spawn(async move {
            let recent = recently_played::home_recent(&db).await;
            let lists = playlists::home_playlists(&db).await;
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let nav = ui.global::<Nav>();
                nav.set_home_failed(recent.is_err() || lists.is_err());
                if let Ok(tracks) = recent {
                    nav.set_home_recent(rows(tracks.into_iter().map(|track| {
                        let label = match track.artist {
                            Some(artist) if !artist.is_empty() => {
                                format!("{} · {artist}", track.title)
                            }
                            _ => track.title,
                        };
                        (track.id, label)
                    })));
                }
                if let Ok(items) = lists {
                    nav.set_home_playlists(rows(items.into_iter()));
                }
                nav.set_home_loading(false);
            });
        });
    });
    if nav.get_selected_index() == OFFLINE_START_PAGE {
        nav.invoke_refresh_home();
    }
}
