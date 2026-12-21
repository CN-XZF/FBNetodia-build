"""Check desktop UI source and translation contracts without building the app."""

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATES = ROOT / "src-build/FBNetodia/crates"
UI = CRATES / "netodia-ui/ui"
TRANSLATIONS = UI.parent / "translations"


def read(path):
    return path.read_text(encoding="utf-8")


def keys(path):
    ids = re.findall(r'^msgid (".+")$', read(path), re.MULTILINE)
    assert len(ids) == len(set(ids)), f"Duplicate translation key in {path}"
    return {json.loads(key) for key in ids}


def check_catalogs(sources):
    master = keys(TRANSLATIONS / "netodia-ui.pot")
    used = {
        json.loads(key)
        for source in sources.values()
        for line in source.splitlines()
        if not line.lstrip().startswith("//")
        for key in re.findall(r'@tr\(("(?:[^"\\]|\\.)*")', line)
    }
    assert used == master, f"Template mismatch: {used ^ master}"
    locales = sorted(TRANSLATIONS.glob("*/LC_MESSAGES/netodia-ui.po"))
    assert len(locales) >= 16, "Missing translation catalogs"
    additions = (
        "Forward", "Search NetEase Music", "Local playlists", "NetEase Music",
        "Search unavailable. Check your connection and try again.",
        "Official websites", "Open in browser",
        "Immersive mode", "Lightweight mode",
        "Use a still background, clear lyrics and shorter transitions.",
    )
    for path in locales:
        assert keys(path) == master, f"Catalog mismatch: {path}"
        content = read(path)
        for key in additions:
            assert f'msgid "{key}"\nmsgstr ""' not in content, (path, key)
    print(f"{len(sources)} UI files, {len(master)} keys, {len(locales)} locales")


def check_navigation_and_scrollers(sources):
    # Mirror the Windows suite's nav_transition and scrollbars source checks.
    mark = "Nav.pending-enter-from = NavEnterFrom.above;"
    mounts = 0
    for path, source in sources.items():
        code = [line.split("//", 1)[0].strip() for line in source.splitlines()]
        code = [line for line in code if line]
        for i, line in enumerate(code):
            if re.match(r"Nav\.(?:selected-index|now-playing-open)\s*=(?!=|\s*true;)", line):
                assert mark in code[max(0, i - 3):i], (path, line)
                mounts += 1
        if path.name == "touch-scroll-view.slint":
            continue
        text = "\n".join(code)
        for match in re.finditer(r"\b(?:ListView|ScrollView)\s*\{", text):
            assert "touch-scroll-view.slint" in text, path
            depth = 1
            body = []
            for char in text[match.end():]:
                if char == "{":
                    depth += 1
                elif char == "}":
                    depth -= 1
                elif depth == 1:
                    body.append(char)
                if depth == 0:
                    break
            for axis in ("horizontal", "vertical"):
                assert re.search(rf"{axis}-scrollbar-policy:\s*always-off;", "".join(body)), (path, axis)
    assert mounts >= 9, mounts
    print(f"{mounts} navigation writes and shared scroller policies OK")


def check_shell():
    player = read(UI / "layout/now-playing-bar.slint")
    menu = read(UI / "components/now-playing/overflow-menu.slint")
    for name in ("quality", "repeat", "favorite", "pin"):
        rule = f"(Settings.overflow-{name} || root.bar-w < Theme.compact-player)"
        assert rule in player and menu.count(rule) == 2, rule
    assert "Nav.walk-history(true)" in read(UI / "layout/desktop-toolbar.slint")
    assert "Nav.walk-history(false)" in read(UI / "layout/desktop-toolbar.slint")
    assert "local-category: 4;" in read(UI / "globals/playlists.slint")
    assert "LOCAL_CATEGORY: i32 = 4;" in read(CRATES / "netodia-views/src/ui/playlists/mod.rs")
    assert "editable: Playlists.local;" in read(UI / "views/my-library/playlists-tab.slint")
    assert "if !PlaylistDetail.cloud-collection" in read(UI / "views/my-library/tab-pills.slint")
    print("Navigation, playlist sources and compact player rules OK")


def check_track_interaction():
    row = read(UI / "components/track-list/track-list-row.slint")
    assert "clicked => { root.body-click = true; }" in row
    assert "double-clicked => { root.body-click = false; }" in row
    assert row.count("root.finish-body-click();") == 1
    commit = row.split("function finish-body-click()", 1)[1].split("callback toggle-favorite", 1)[0]
    for guard in ("gesture.suppress-click", "root.pointer-moved", "root.drag-started", "root.press-select"):
        assert guard in commit, guard
    assert commit.count("root.activate-row();") == 1
    assert "cloud-single-click" not in "".join(read(path) for path in UI.rglob("*.slint"))
    for path in ("track-list.slint", "draggable-track-list.slint"):
        assert "play-row(id, i) => { root.play-row(id, i); }" in read(UI / "components/track-list" / path)

    shortcuts = read(UI / "layout/shortcut-scope.slint")
    escape = shortcuts.split("if (ev.text == Key.Escape)", 1)[1].split("if (Dialog.open ||", 1)[0]
    assert escape.index("Queue.dismiss()") < escape.index("CloudEntityDetail.close()")
    assert escape.index("CloudEntityDetail.close()") < escape.index("Nav.now-playing-open = false")
    shell = read(UI / "app-window.slint")
    assert "if Nav.selected-index == 0: ViewTransition" in shell
    assert "if !Nav.now-playing-open && Nav.selected-index == 0" not in shell

    views = CRATES / "netodia-views/src/ui"
    for path, function in (
        ("callbacks/track_list.rs", "player_play_tracks_reserved"),
        ("playlists/callbacks/detail.rs", "play_queue_tracks_reserved"),
    ):
        route = read(views / path)
        assert route.index("reserve_queue_selection()") < route.index(function), path
    groups = read(views / "search/callbacks/groups.rs")
    assert "flagship::play_once(&self.state, &live, &track.key)" in groups
    assert "flagship::play_search_group(" in groups
    core = read(CRATES / "netodia-app/src/flagship.rs")
    once = core.split("pub fn play_once(", 1)[1].split("pub fn play_search_group(", 1)[0]
    assert once.index("scoped_track(") < once.index("reserve_queue_selection()") < once.index("play_scoped(")
    print("Track activation, overlay priority and playback dispatch rules OK")


def check_now_playing():
    window = read(UI / "app-window.slint")
    bar = read(UI / "layout/now-playing-bar.slint")
    view = read(UI / "views/now-playing-view.slint")
    parts = UI / "components/now-playing"
    field = read(parts / "np-backdrop-stack.slint")
    panel = read(parts / "lyrics-panel.slint")
    assert window.count("NowPlayingView {") == 1
    assert window.count("animate detail-phase") == 1
    assert "Nav.now-playing-open || root.detail-phase > 0.0" in window
    for axis in ("x", "y"):
        assert f"origin.absolute-position.{axis}" in bar
        assert f"origin-{axis}: player-bar.cover-{axis}" in window
        assert f"cover-slot.absolute-position.{axis}" in view
    assert "Visualizer.window-shown && Nav.now-playing-open" in window
    assert "Player.vm-is-playing && !Theme.lightweight" in window
    assert "running: root.moving && Player.vm-is-playing;" in field
    assert "Visualizer.window-shown" in field and "!Theme.static-backdrop" in field
    assert "lightweight || root.motion-tier >= 3" in read(UI / "theme.slint")
    assert panel.count("Timer {") == panel.count("running: Visualizer.window-shown") >= 2
    assert "running: Visualizer.window-shown && !Theme.static-backdrop" in read(parts / "up-next-list.slint")
    strip = read(parts / "visualizer-strip.slint")
    assert "running: Visualizer.window-shown && (Player.vm.is_playing || !Visualizer.idle)" in strip
    assert "Nav.now-playing-open ? 320ms : 230ms" in window
    assert "if Visualizer.enabled && !Theme.lightweight" in view
    assert "up-next-list := ListView" in read(parts / "up-next-list.slint")
    assert "StyledText {" in panel and "Lyrics.word-active" in panel

    views = CRATES / "netodia-views/src/ui"
    np = views / "now_playing"
    follow = read(np / "lyrics/follow.rs")
    assert ".try_heard_position()" in follow and "Instant::now" not in follow
    assert "sheet_request.current(request)" in read(np / "lyrics/sheet.rs")
    art = read(np / "source_change.rs")
    assert art.index("artwork_request.current(request)") < art.index("write_crossfade_slot(")
    assert "invoke_surface_visible(visible)" in read(views / "shell/tray_bridge.rs")
    print("Now playing transition, visibility, clock and request guards OK")


if __name__ == "__main__":
    files = {path: read(path) for path in UI.rglob("*.slint")}
    for path, source in files.items():
        for name in re.findall(r'from "([^"]+\.slint)"', source):
            if name != "std-widgets.slint":
                assert (path.parent / name).is_file(), (path, name)
    check_catalogs(files)
    check_navigation_and_scrollers(files)
    check_shell()
    check_track_interaction()
    check_now_playing()
