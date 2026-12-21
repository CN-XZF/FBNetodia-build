use super::*;

fn item(id: i64, name: &str) -> CloudPlaylist {
    CloudPlaylist { id, name: name.into(), ..CloudPlaylist::default() }
}

#[test]
fn filtered_empty_pages_can_continue_and_refresh_replaces_deleted_rows() {
    let empty = merge_page(&[], Vec::new(), 7, 0, true, |_| None);
    assert_eq!(empty.next_offset, Some(30));
    let a = merge_page(&[], vec![item(1, "Same"), item(2, "Same")], 7, 30, true, |_| None);
    let b =
        merge_page(&a.playlists, vec![item(2, "Same"), item(3, "Third")], 7, 60, false, |_| None);
    assert_eq!(b.next_offset, None);
    assert_eq!(b.playlists.iter().map(|p| p.id).collect::<Vec<_>>(), [1, 2, 3]);
    let changed = merge_page(&[], vec![item(2, "Mobile edit")], 7, 0, false, |_| None);
    assert_eq!(changed.playlists.len(), 1);
    assert_eq!(changed.playlists[0].name, "Mobile edit");
}

#[test]
fn page_work_deduplicates_and_cancels_on_account_change() {
    let pu = PlaylistsUi::new(Arc::new(super::super::CoverThumbs::new()), None);
    let Some(first) = Page::start(&pu, 7, false) else { unreachable!() };
    assert!(Page::start(&pu, 7, false).is_none());
    assert!(Page::start(&pu, 7, true).is_none());
    let Some(other) = Page::start(&pu, 8, false) else { unreachable!() };
    assert!(first.token.is_cancelled());
    pu.clear_account_data();
    assert!(other.token.is_cancelled());
    assert!(!pu.grid_request_current(other.request));
}
