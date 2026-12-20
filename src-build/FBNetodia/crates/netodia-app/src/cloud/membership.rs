//! Confirm membership against the current account. No write retry on an
//! ambiguous transport result. Reading again is safe after a lost response.
use std::future::Future;

use super::{CloudService, validate_id};
use crate::platforms::{Operation, Platform, PlaylistKey};
use netodia_core::entities::cloud::{Playlist, PlaylistSubscription};
use netodia_core::error::{AppError, AppResult};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct SubscriptionTarget {
    key: PlaylistKey,
    generation: u64,
    expected: PlaylistSubscription,
}

impl SubscriptionTarget {
    pub fn subscribed(&self) -> bool {
        self.expected.subscribed
    }

    pub fn is_current(&self, service: &CloudService, id: i64) -> bool {
        let status = service.status();
        status.generation == self.generation
            && self.key.platform == Platform::NetEase
            && self.key.original == id.to_string()
            && status.account.is_some_and(|a| a.id.to_string() == self.key.account)
    }
}

fn permitted(account: i64, owner: i64, wanted: bool) -> bool {
    Platform::NetEase.allows(
        if wanted { Operation::SubscribePlaylist } else { Operation::UnsubscribePlaylist },
        account > 0,
        owner > 0 && owner != account,
    )
}

fn stale() -> AppError {
    AppError::network_msg("网易云账号或歌单权限已变更，请刷新后重新确认")
}

fn uncertain() -> AppError {
    AppError::network_msg("未能确认网易云收藏状态，请刷新核对。操作没有自动重试")
}

async fn reconcile(
    current: bool,
    wanted: bool,
    send: impl Future<Output = AppResult<()>>,
    read: impl Future<Output = AppResult<bool>>,
) -> AppResult<()> {
    if current == wanted {
        return Ok(());
    }
    let sent = send.await;
    match read.await {
        Ok(actual) if actual == wanted => Ok(()),
        Ok(_) => Err(sent.err().unwrap_or_else(uncertain)),
        Err(AppError::PlaylistConflict) => Err(AppError::PlaylistConflict),
        Err(_) => Err(uncertain()),
    }
}

impl CloudService {
    pub fn subscription_target(
        &self,
        list: &Playlist,
        generation: u64,
    ) -> Option<SubscriptionTarget> {
        let status = self.status();
        let account = status.account?.id;
        let expected = list.subscription.clone()?;
        if generation != status.generation
            || list.id <= 0
            || !permitted(account, expected.owner, !expected.subscribed)
        {
            return None;
        }
        Some(SubscriptionTarget {
            key: PlaylistKey {
                platform: Platform::NetEase,
                account: account.to_string(),
                original: list.id.to_string(),
            },
            generation,
            expected,
        })
    }

    /// Bind to the generation seen by the input handler, before its task was scheduled.
    async fn verified_writer(&self, generation: u64) -> AppResult<(i64, CancellationToken)> {
        let (account, token) = self.account_snapshot()?;
        if self.status().generation != generation || account.id <= 0 {
            return Err(stale());
        }
        let verified =
            self.account_request_in_generation(self.client.account(), token.clone()).await?;
        if verified.id != account.id || token.is_cancelled() {
            return Err(stale());
        }
        Ok((account.id, token))
    }

    pub async fn set_playlist_subscription(
        &self,
        target: &SubscriptionTarget,
    ) -> AppResult<SubscriptionTarget> {
        let _permit = self.membership_write.try_lock().map_err(|_| busy())?;
        let id = target.key.original.parse::<i64>().map_err(|_| stale())?;
        validate_id("歌单", id)?;
        if !target.is_current(self, id) {
            return Err(stale());
        }
        let (uid, token) = self.verified_writer(target.generation).await?;
        let wanted = !target.expected.subscribed;
        let read = || async {
            let info = self
                .account_request_in_generation(self.client.playlist_subscription(id), token.clone())
                .await?;
            if info.owner != target.expected.owner {
                return Err(AppError::PlaylistConflict);
            }
            if !permitted(uid, info.owner, wanted) {
                return Err(stale());
            }
            Ok(info.subscribed)
        };
        let current = read().await?;
        let send = self.account_request_in_generation(
            self.client.subscribe_playlist(id, wanted),
            token.clone(),
        );
        let result = reconcile(current, wanted, send, read()).await;
        self.playlist_cache.lock().pop(&(uid, target.generation, id));
        if token.is_cancelled() || !target.is_current(self, id) {
            return Err(stale());
        }
        result?;
        let mut updated = target.clone();
        updated.expected.subscribed = wanted;
        Ok(updated)
    }

    pub async fn like(&self, song_id: i64, liked: bool, generation: u64) -> AppResult<()> {
        validate_id("歌曲", song_id)?;
        let _permit = self.membership_write.try_lock().map_err(|_| busy())?;
        let (uid, token) = self.verified_writer(generation).await?;
        if !Platform::NetEase.allows(Operation::FavoriteTrack, true, song_id > 0) {
            return Err(stale());
        }
        let read = || async {
            let ids = self
                .account_request_in_generation(self.client.liked_ids(uid), token.clone())
                .await?;
            Ok(ids.contains(&song_id))
        };
        let current = read().await?;
        let send =
            self.account_request_in_generation(self.client.like(song_id, liked), token.clone());
        let result = reconcile(current, liked, send, read()).await;
        if token.is_cancelled() || self.status().generation != generation {
            return Err(stale());
        }
        self.liked_ids_revision.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        {
            let mut cache = self.liked_ids_cache.write();
            if let Some((owner, epoch, ids)) = cache.as_mut()
                && *owner == uid
                && *epoch == generation
            {
                if result.is_err() {
                    *cache = None;
                } else if liked {
                    ids.insert(song_id);
                } else {
                    ids.remove(&song_id);
                }
            }
        }
        self.clear_liked_songs_cache(generation).await;
        result
    }

    pub async fn subscribe_album(
        &self,
        id: i64,
        subscribe: bool,
        generation: u64,
    ) -> AppResult<()> {
        validate_id("专辑", id)?;
        let _permit = self.membership_write.try_lock().map_err(|_| busy())?;
        let (_, token) = self.verified_writer(generation).await?;
        let read = || async {
            let mut seen = std::collections::HashSet::new();
            for offset in (0..30_000).step_by(30) {
                let (page, more) = self
                    .account_request_in_generation(
                        self.client.saved_albums_page(offset),
                        token.clone(),
                    )
                    .await?;
                if page.iter().any(|album| album.id == id) {
                    return Ok(true);
                }
                if !more {
                    return Ok(false);
                }
                // A partial or looping response cannot establish absence.
                if page.len() != 30 || page.iter().any(|album| !seen.insert(album.id)) {
                    return Err(uncertain());
                }
            }
            Err(uncertain())
        };
        let current = read().await?;
        let send = self.account_request_in_generation(
            self.client.subscribe_album(id, subscribe),
            token.clone(),
        );
        let result = reconcile(current, subscribe, send, read()).await;
        if token.is_cancelled() {
            return Err(stale());
        }
        result
    }
}

fn busy() -> AppError {
    AppError::network_msg("正在核对网易云收藏状态，请稍后再试")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn lost_acknowledgement_and_duplicate_click_only_write_once() {
        let writes = Cell::new(0);
        let send = || async {
            writes.set(writes.get() + 1);
            Err(uncertain())
        };
        assert!(reconcile(false, true, send(), async { Ok(true) }).await.is_ok());
        assert!(reconcile(true, true, send(), async { Ok(true) }).await.is_ok());
        assert_eq!(writes.get(), 1);
        assert!(reconcile(true, false, send(), async { Ok(true) }).await.is_err());
        assert_eq!(writes.get(), 2);
        assert!(reconcile(false, true, async { Ok(()) }, async { Err(stale()) }).await.is_err());
    }

    #[tokio::test]
    async fn a_remote_ownership_change_survives_read_back() {
        let result =
            reconcile(false, true, async { Ok(()) }, async { Err(AppError::PlaylistConflict) })
                .await;
        assert!(matches!(result, Err(AppError::PlaylistConflict)));
    }

    #[test]
    fn missing_authority_and_own_playlists_stay_read_only() {
        assert!(!permitted(10, 10, true));
        assert!(!permitted(10, 0, true));
        assert!(!permitted(0, 10, true));
        assert!(permitted(10, 11, true));
        assert!(permitted(10, 11, false));
        assert!(!permitted(10, 10, false));
    }
}
