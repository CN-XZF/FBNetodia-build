//! Product policy for the current distribution. Adding an official link never
//! grants access to a platform's catalog or to any user's account.
use netodia_core::error::{AppError, AppResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    Local,
    NetEase,
    QqMusic,
    Kugou,
    Spotify,
    Qishui,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Login,
    Search,
    ReadLibrary,
    FavoriteTrack,
    SubscribePlaylist,
    /// Legacy local editor. Never infer individual cloud grants from this flag.
    EditTracks,
    AddTrack,
    RemoveTrack,
    ReorderTracks,
    UnsubscribePlaylist,
    AggregateSearch,
    Preview,
    PremiumQuality,
    Lyrics,
    Play,
    Mix,
    Website,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Login {
    Device,
    QrPhoneOrEmail,
    ExternalOnly,
}

/// Fixed service order shared by the settings model and its click handler.
/// Only a platform index crosses the UI boundary when a link is activated.
pub struct Service {
    pub platform: Platform,
    url: &'static str,
}

pub const SERVICES: [Service; 4] = [
    Service { platform: Platform::QqMusic, url: "https://y.qq.com/" },
    Service { platform: Platform::Kugou, url: "https://www.kugou.com/" },
    Service { platform: Platform::Spotify, url: "https://open.spotify.com/" },
    Service { platform: Platform::Qishui, url: "https://www.douyin.com/qishui/" },
];

impl Service {
    pub fn domain(&self) -> &'static str {
        self.url.strip_prefix("https://").and_then(|s| s.split('/').next()).unwrap_or_default()
    }

    pub fn website(&self) -> Option<&'static str> {
        self.platform.allows(Operation::Website, false, true).then_some(self.url)
    }
}

impl Platform {
    pub fn website(index: i32) -> Option<&'static str> {
        SERVICES.get(usize::try_from(index).ok()?)?.website()
    }

    pub const fn login(self) -> Login {
        match self {
            Self::Local => Login::Device,
            Self::NetEase => Login::QrPhoneOrEmail,
            _ => Login::ExternalOnly,
        }
    }

    /// The connector is the upper bound. A verified session cannot extend it.
    /// Public catalog and stream requests still need a positive resource check
    /// from the provider before any result can be used.
    #[expect(clippy::match_same_arms, reason = "Keep permission groups explicit for policy review")]
    pub fn allows(self, op: Operation, signed_in: bool, resource: bool) -> bool {
        use Operation as Op;
        if !resource {
            return false;
        }
        match self.login() {
            Login::ExternalOnly => op == Op::Website,
            Login::Device => matches!(
                op,
                Op::Search
                    | Op::ReadLibrary
                    | Op::FavoriteTrack
                    | Op::EditTracks
                    | Op::AddTrack
                    | Op::RemoveTrack
                    | Op::ReorderTracks
                    | Op::AggregateSearch
                    | Op::Lyrics
                    | Op::Play
                    | Op::Mix
            ),
            Login::QrPhoneOrEmail => match op {
                Op::Login | Op::Search | Op::Lyrics | Op::Play => true,
                Op::ReadLibrary | Op::FavoriteTrack | Op::SubscribePlaylist => signed_in,
                Op::UnsubscribePlaylist => signed_in,
                Op::AddTrack
                | Op::RemoveTrack
                | Op::ReorderTracks
                | Op::AggregateSearch
                | Op::Preview
                | Op::PremiumQuality => false,
                Op::EditTracks | Op::Mix | Op::Website => false,
            },
        }
    }
}

/// The service and the original opaque ID travel together. Only the two
/// legacy, numeric adapters may project an ID into their existing i64 space.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrackKey {
    pub platform: Platform,
    pub original: String,
}

impl TrackKey {
    pub fn internal_id(&self, requested: Platform) -> AppResult<i64> {
        if self.platform == requested
            && matches!(requested, Platform::NetEase | Platform::Local)
            && let Ok(id) = self.original.parse::<i64>()
            && id > 0
            && id.to_string() == self.original
        {
            return Ok(id);
        }
        Err(AppError::Validation("曲目来源或编号无效".into()))
    }

    pub fn local_entry(&self) -> AppResult<i64> {
        if !self.platform.allows(Operation::Mix, false, true) {
            return Err(AppError::Validation("此来源未开放加入本地歌单".into()));
        }
        self.internal_id(Platform::Local)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PlaylistKey {
    pub platform: Platform,
    pub account: String,
    pub original: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_links_match_the_displayed_domains() {
        let domains = ["y.qq.com", "www.kugou.com", "open.spotify.com", "www.douyin.com"];
        for ((index, service), domain) in (0..).zip(&SERVICES).zip(domains) {
            assert_eq!(service.domain(), domain);
            assert_eq!(Platform::website(index), Some(service.url));
        }
    }

    #[test]
    fn external_connectors_cannot_gain_access_from_an_account_or_a_numeric_id() {
        for platform in [Platform::QqMusic, Platform::Kugou, Platform::Spotify, Platform::Qishui] {
            assert_eq!(platform.login(), Login::ExternalOnly);
            assert!(platform.allows(Operation::Website, false, true));
            assert!(!platform.allows(Operation::Website, true, false));
            for op in [
                Operation::Login,
                Operation::Search,
                Operation::ReadLibrary,
                Operation::FavoriteTrack,
                Operation::SubscribePlaylist,
                Operation::EditTracks,
                Operation::AddTrack,
                Operation::RemoveTrack,
                Operation::ReorderTracks,
                Operation::UnsubscribePlaylist,
                Operation::AggregateSearch,
                Operation::Preview,
                Operation::PremiumQuality,
                Operation::Lyrics,
                Operation::Play,
                Operation::Mix,
            ] {
                for signed_in in [false, true] {
                    for resource in [false, true] {
                        assert!(!platform.allows(op, signed_in, resource), "{platform:?} {op:?}");
                    }
                }
            }
            let key = TrackKey { platform, original: "12".into() };
            assert!(key.local_entry().is_err());
            assert!(key.internal_id(Platform::NetEase).is_err());
        }
        assert!(Platform::website(-1).is_none());
        assert!(Platform::website(4).is_none());
    }

    #[test]
    fn same_number_and_title_cannot_collapse_different_sources_or_accounts() {
        let key =
            PlaylistKey { platform: Platform::NetEase, account: "7".into(), original: "42".into() };
        let local = PlaylistKey { platform: Platform::Local, ..key.clone() };
        let other = PlaylistKey { account: "8".into(), ..key.clone() };
        let rows = std::collections::HashMap::from([(key, "mix"), (local, "mix"), (other, "mix")]);
        assert_eq!(rows.len(), 3);
        assert!(!Platform::NetEase.allows(Operation::EditTracks, true, true));
        assert!(!Platform::NetEase.allows(Operation::SubscribePlaylist, true, false));
        assert!(!Platform::NetEase.allows(Operation::SubscribePlaylist, false, true));
        let key = TrackKey { platform: Platform::NetEase, original: "4294967301".into() };
        assert_eq!(key.internal_id(Platform::NetEase).ok(), Some(4_294_967_301));
        assert!(key.local_entry().is_err());
    }
}
