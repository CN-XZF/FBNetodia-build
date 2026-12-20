use super::*;
use crate::state::fixtures::TestPlayback;
use netodia_core::error::{AppError, AppResult};

fn key(platform: Platform, id: i64) -> TrackKey {
    TrackKey { platform, original: id.to_string() }
}

#[test]
fn same_original_id_keeps_its_source_and_session() {
    let local = key(Platform::Local, 42);
    let netease = key(Platform::NetEase, 42);
    assert_ne!(local, netease);
    assert!(netease.internal_id(Platform::Local).is_err());

    let scope = SourceScope::NetEase { account: Some("7".into()), generation: 9 };
    let request = SearchRequest {
        id: 3,
        keyword: "合成曲目".into(),
        sources: vec![SourceScope::Local, scope.clone()],
    };
    let group = SearchGroup {
        request_id: request.id,
        source: scope.clone(),
        state: SearchGroupState::Ready {
            tracks: vec![SearchTrack {
                key: netease,
                title: request.keyword.clone(),
                artist: None,
            }],
            next_page: None,
        },
    };
    assert!(group.belongs_to(&request, &scope));
    let newer_session = SourceScope::NetEase { account: Some("7".into()), generation: 10 };
    assert!(!group.belongs_to(&request, &newer_session));
    let newer_query = SearchRequest { id: 4, ..request };
    assert!(!group.belongs_to(&newer_query, &scope));
}

#[tokio::test]
async fn local_selection_publishes_to_the_existing_bottom_bar_channel() -> AppResult<()> {
    let fx = TestPlayback::empty().await?;
    let ids = fx.stage_playable(1).await?;
    let id = *ids.first().ok_or_else(|| AppError::not_found("test track", 1))?;
    let local = key(Platform::Local, id);
    let netease = key(Platform::NetEase, id);
    let mut player = fx.ctx.sinks.view_model.subscribe();

    assert_eq!(start_local_track(&fx.ctx, &local).await, PlaybackRequestState::Started);
    let published = player.borrow_and_update().clone();
    assert_eq!(
        published.and_then(|vm| vm.current_track).as_deref().map(track_key),
        Some(local.clone())
    );
    let before = playback_snapshot(&fx.ctx);
    assert_eq!(before.status, PlaybackStatus::Playing);
    assert_eq!(before.actual_track, Some(local.clone()));
    let queue = local_queue_snapshot(&fx.ctx);
    assert_eq!(queue.as_ref().map(|snapshot| &snapshot.queue), before.active_queue.as_ref());
    assert_eq!(
        queue.and_then(|snapshot| snapshot.entries.into_iter().next().map(|entry| entry.track)),
        Some(local)
    );

    // A cloud key with the same raw ID cannot reach the local playback adapter.
    assert_eq!(
        start_local_track(&fx.ctx, &netease).await,
        PlaybackRequestState::Failed(PlaybackFailure::Denied)
    );
    assert_eq!(playback_snapshot(&fx.ctx), before);
    assert!(!player.has_changed().map_err(|err| AppError::io("player test channel", err))?);
    Ok(())
}

#[tokio::test]
async fn stale_or_unavailable_local_selection_keeps_the_current_queue() -> AppResult<()> {
    let fx = TestPlayback::empty().await?;
    let ids = fx.stage_playable(2).await?;
    let [first, second] = ids.as_slice() else {
        return Err(AppError::Queue("expected two test tracks".into()));
    };
    let first = key(Platform::Local, *first);
    let second_key = key(Platform::Local, *second);
    let older = start_local_track(&fx.ctx, &second_key);
    assert_eq!(start_local_track(&fx.ctx, &first).await, PlaybackRequestState::Started);
    let before = playback_snapshot(&fx.ctx);
    assert_eq!(older.await, PlaybackRequestState::Superseded);

    let path = queries::track::get_track_file_path(&fx.ctx.db, *second)
        .await?
        .ok_or_else(|| AppError::not_found("test track", *second))?;
    std::fs::remove_file(path)?;
    assert_eq!(
        start_local_track(&fx.ctx, &second_key).await,
        PlaybackRequestState::Failed(PlaybackFailure::AudioUnavailable)
    );
    assert_eq!(playback_snapshot(&fx.ctx), before);
    Ok(())
}

#[tokio::test]
async fn finishing_a_temporary_track_consumes_exactly_one_regular_successor() -> AppResult<()> {
    let fx = TestPlayback::empty().await?;
    let ids = fx.stage_playable(4).await?;
    let [first, second, third, temporary] = ids.as_slice() else {
        return Err(AppError::Queue("expected four test tracks".into()));
    };
    assert_eq!(
        start_local_reserved(
            &fx.ctx,
            &[*first, *second, *third],
            *first,
            fx.ctx.engine.reserve_selection(),
            false
        )
        .await,
        PlaybackRequestState::Started,
    );
    let playlist = local_queue_snapshot(&fx.ctx);
    assert_eq!(
        start_local_reserved(
            &fx.ctx,
            &[*temporary],
            *temporary,
            fx.ctx.engine.reserve_selection(),
            true
        )
        .await,
        PlaybackRequestState::Started,
    );
    assert_eq!(local_queue_snapshot(&fx.ctx), playlist);
    assert!(playback_snapshot(&fx.ctx).return_point.is_some());
    let mut player = lock_state(&fx.ctx.player_state);
    assert_eq!(
        player.to_view_model_light().upcoming_track.as_ref().map(|track| track.id),
        Some(*second)
    );
    drop(player.build_end_of_stream_actions());
    assert_eq!(player.current_track().map(|track| track.id), Some(*second));
    assert!(player.temporary.is_none());
    drop(player.build_next_actions());
    assert_eq!(player.current_track().map(|track| track.id), Some(*third));
    Ok(())
}
