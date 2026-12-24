//! QQ Music sign-in and session-local, read-only playlist catalog.
//! The caller must use a fresh thread. No COM reference crosses that thread boundary.
#![allow(unsafe_code, reason = "Win32 window and WebView2 COM calls, confined to one STA")]

use std::collections::HashSet;
use std::sync::mpsc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_STATE_DENY, CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2,
    ICoreWebView2_4, ICoreWebView2_8, ICoreWebView2_18, ICoreWebView2Controller,
    ICoreWebView2Environment10, ICoreWebView2Settings4,
};
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DownloadStartingEventHandler,
    ExecuteScriptCompletedHandler, LaunchingExternalUriSchemeEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, wait_with_pump,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE, SW_SHOW, SetTimer,
    ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_SIZE, WM_TIMER, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Rows = Vec<(String, String)>;
const PROFILE: &str = "https://y.qq.com/n/ryqq/profile";
const FAVORITES: &str = "https://y.qq.com/n/ryqq_v2/profile/like/playlist";
const CREATED: &str = "https://y.qq.com/n/ryqq_v2/profile/create";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Collected,
    Created,
}

impl Tab {
    fn url(self) -> &'static str {
        match self {
            Self::Collected => FAVORITES,
            Self::Created => CREATED,
        }
    }
    fn matches(self, url: &str) -> bool {
        personal_page(url)
            && url.trim_end_matches('/').ends_with(match self {
                Self::Collected => "/like/playlist",
                Self::Created => "/create",
            })
    }
}

fn landing(url: &str) -> bool {
    personal_page(url)
        || matches!(
            url.strip_suffix('/').unwrap_or(url),
            "https://y.qq.com/n/ryqq_v2/profile/like/song"
                | "https://y.qq.com/n/ryqq/profile/like/song"
        )
}

const RESIZE: u32 = WM_APP + 11;

fn allowed_navigation(candidate: &str) -> bool {
    url::Url::parse(candidate).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed.host_str() == Some("y.qq.com")
            && parsed.port().is_none()
            && parsed.username().is_empty()
            && parsed.password().is_none()
    })
}

fn personal_page(url: &str) -> bool {
    matches!(
        url.strip_suffix('/').unwrap_or(url),
        FAVORITES
            | CREATED
            | "https://y.qq.com/n/ryqq/profile/like/playlist"
            | "https://y.qq.com/n/ryqq/profile/create"
    )
}

fn snapshot(json: &str) -> Rows {
    if json.len() > 300_000 {
        return Vec::new();
    }
    let Ok(rows) = serde_json::from_str::<Rows>(json) else { return Vec::new() };
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter(|(id, title)| {
            (1..=20).contains(&id.len())
                && !id.starts_with('0')
                && id.bytes().all(|b| b.is_ascii_digit())
                && !title.trim().is_empty()
                && title.chars().count() <= 200
                && !title.chars().any(|ch| {
                    ch.is_control()
                        || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
                && seen.insert(id.clone())
        })
        .take(200)
        .collect()
}

fn source(view: &ICoreWebView2) -> Result<String> {
    let mut url = PWSTR::null();
    // SAFETY: WebView2 allocates this string with the COM task allocator.
    unsafe { view.Source(&raw mut url)? };
    Ok(CoTaskMemPWSTR::from(url).to_string())
}

fn read_page(view: &ICoreWebView2, tab: Tab) -> Result<Option<Rows>> {
    let before = source(view)?;
    if !personal_page(&before) || !tab.matches(&before) {
        return Ok(None);
    }
    let (tx, rx) = mpsc::channel();
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
        let _ = tx.send(status.map(|()| json));
        Ok(())
    }));
    // SAFETY: only a constant script, on the owning STA. The script checks its own origin too.
    unsafe { view.ExecuteScript(&HSTRING::from(include_str!("qq_profile.js")), &handler)? };
    let json = wait_with_pump(rx)??;
    if source(view)? != before {
        return Ok(None);
    }
    let rows = snapshot(&json);
    Ok((!rows.is_empty() || json == "[]").then_some(rows))
}

fn configure(view: &ICoreWebView2) -> Result<()> {
    // SAFETY: all callbacks are held by the view until Close. No host objects, web messages,
    // external apps, file downloads or permission prompts are needed for a QR sign-in.
    unsafe {
        let settings = view.Settings()?.cast::<ICoreWebView2Settings4>()?;
        settings.SetIsPasswordAutosaveEnabled(false)?;
        settings.SetIsGeneralAutofillEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        view.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
        let mut token = 0;
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&raw mut uri)?;
                    let url = CoTaskMemPWSTR::from(uri).to_string();
                    if !allowed_navigation(&url) {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        view.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        view.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        view.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        view.cast::<ICoreWebView2_18>()?.add_LaunchingExternalUriScheme(
            &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
    }
    Ok(())
}

fn browser(hwnd: HWND, directory: &std::path::Path) -> Result<ICoreWebView2Controller> {
    let (tx, rx) = mpsc::channel();
    let ready =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
            let _ = tx.send(status.map(|()| env));
            Ok(())
        }));
    // SAFETY: temporary directory and HWND outlive both async calls. Pump only this STA.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(directory.as_os_str()),
            None,
            &ready,
        )?;
        let env = wait_with_pump(rx)??
            .ok_or("missing environment")?
            .cast::<ICoreWebView2Environment10>()?;
        let options = env.CreateCoreWebView2ControllerOptions()?;
        options.SetIsInPrivateModeEnabled(true)?;
        let (tx, rx) = mpsc::channel();
        let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |status, controller| {
                let _ = tx.send(status.map(|()| controller));
                Ok(())
            },
        ));
        env.CreateCoreWebView2ControllerWithOptions(hwnd, &options, &ready)?;
        Ok(wait_with_pump(rx)??.ok_or("missing controller")?)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: no retained pointers. Defer work until the WebView2 callback stack has unwound.
    unsafe {
        match msg {
            WM_CLOSE => PostQuitMessage(0),
            WM_SIZE => {
                let _ = PostMessageW(Some(hwnd), RESIZE, WPARAM(0), LPARAM(0));
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the owning thread destroys the window after closing the controller.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

fn window() -> Result<Window> {
    // SAFETY: class name and window procedure have static lifetime. Reusing the class is fine.
    unsafe {
        let class = WNDCLASSW {
            hInstance: HINSTANCE(GetModuleHandleW(None)?.0),
            lpszClassName: w!("FengBroMusic.QQProfile"),
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        RegisterClassW(&raw const class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            w!("Feng Bro Music · 在 y.qq.com 登录 QQ 音乐，完成后自动返回歌单"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1120,
            760,
            None,
            None,
            Some(class.hInstance),
            None,
        );
        Ok(Window(hwnd?))
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Login,
    Loading(Tab),
    Idle,
}

// The native session owns the sender. Dropping it signs out of this isolated view.
// While idle there are no network polls or script evaluations.
fn run(
    hwnd: HWND,
    controller: &ICoreWebView2Controller,
    commands: &mpsc::Receiver<Tab>,
    publish: &mut impl FnMut(Tab, Rows),
) -> Result<()> {
    use std::time::{Duration, Instant};
    let mut phase = Phase::Login;
    let mut deadline = Instant::now() + Duration::from_mins(5);
    let mut candidate = None;
    // SAFETY: this thread owns all windows and COM interfaces. The timer belongs to hwnd.
    unsafe {
        let view = controller.CoreWebView2()?;
        configure(&view)?;
        view.Navigate(&HSTRING::from(PROFILE))?;
        controller.SetIsVisible(true)?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        if SetTimer(Some(hwnd), 1, 500, None) == 0 {
            return Err("timer unavailable".into());
        }
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&raw mut msg, None, 0, 0).0 {
                -1 => return Err("window message failure".into()),
                0 => return Ok(()),
                _ => {}
            }
            if msg.hwnd == hwnd && msg.message == RESIZE {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &raw mut rect)?;
                controller.SetBounds(rect)?;
                continue;
            }
            if msg.hwnd != hwnd || msg.message != WM_TIMER || msg.wParam.0 != 1 {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
                continue;
            }
            let request = match commands.try_recv() {
                Ok(tab) => Some(tab),
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if !matches!(phase, Phase::Idle) && Instant::now() >= deadline {
                return Err("sign-in or playlist request timed out".into());
            }
            let tab = match phase {
                Phase::Login if landing(&source(&view)?) => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    controller.SetIsVisible(false)?;
                    Tab::Collected
                }
                Phase::Login => continue,
                Phase::Idle => {
                    let Some(tab) = request else { continue };
                    tab
                }
                Phase::Loading(tab) => {
                    let Some(rows) = read_page(&view, tab)? else {
                        candidate = None;
                        continue;
                    };
                    // A partially rendered list can change between animation frames.
                    if candidate.as_ref() == Some(&rows) {
                        candidate = None;
                        phase = Phase::Idle;
                        publish(tab, rows);
                    } else {
                        candidate = Some(rows);
                    }
                    continue;
                }
            };
            deadline = Instant::now() + Duration::from_secs(25);
            phase = Phase::Loading(tab);
            view.Navigate(&HSTRING::from(tab.url()))?;
        }
    }
}

/// Run on a fresh STA. Only the selected tab and plain playlist data cross the boundary.
pub fn session(commands: &mpsc::Receiver<Tab>, mut publish: impl FnMut(Tab, Rows)) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("fbm-qq-").tempdir()?;
    // SAFETY: COM is initialized and uninitialized on the same thread. Drop all COM objects first.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let frame = window()?;
            let controller = browser(frame.0, dir.path())?;
            let result = run(frame.0, &controller, commands, &mut publish);
            controller.Close()?;
            result
        })();
        CoUninitialize();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_landing_and_tabs_are_distinct() {
        assert!(!landing(PROFILE));
        assert!(landing("https://y.qq.com/n/ryqq_v2/profile/like/song"));
        assert!(Tab::Created.matches(CREATED));
        assert!(Tab::Collected.matches(FAVORITES));
        assert!(!Tab::Collected.matches(CREATED));
        assert!(!Tab::Created.matches(FAVORITES));
        assert!(!landing("https://y.qq.com/n/ryqq_v2/playlist/123"));
    }

    #[test]
    fn navigation_requires_the_exact_music_origin() {
        assert!(allowed_navigation(PROFILE));
        assert!(allowed_navigation(FAVORITES));
        assert!(allowed_navigation(CREATED));
        for invalid in [
            "http://y.qq.com/",
            "https://y.qq.com.example.org/",
            "https://y.qq.com@other.example/",
            "https://other.example@y.qq.com/",
            "https://y.qq.com:8443/",
            "https://",
            "about:blank",
        ] {
            assert!(!allowed_navigation(invalid));
        }
    }

    #[test]
    fn strict_personal_route() {
        assert!(!personal_page(PROFILE));
        assert!(!personal_page("https://y.qq.com/n/ryqq_v2/profile/"));
        for url in [
            "https://y.qq.com.evil.test/n/ryqq/profile",
            "http://y.qq.com/n/ryqq/profile",
            "https://y.qq.com/n/ryqq/profile?uin=42",
            "https://y.qq.com/n/ryqq/profile/123",
            "https://y.qq.com/n/ryqq/profile#other",
            "https://y.qq.com/n/ryqq_v2/profile/like/song",
            "https://y.qq.com/n/ryqq_v2/playlist/123",
            "https://y.qq.com/n/ryqq_v2/profile/like/playlist?uin=42",
            "https://y.qq.com/n/ryqq_v2/profile/create#other",
            "https://y.qq.com/n/ryqq_v2/profile/create/123",
            "https://y.qq.com.evil.test/n/ryqq_v2/profile/like/playlist",
        ] {
            assert!(!personal_page(url));
        }
    }

    #[test]
    fn logged_in_playlist_tabs_are_readable() {
        for version in ["ryqq", "ryqq_v2"] {
            for tab in ["like/playlist", "create"] {
                let page = format!("https://y.qq.com/n/{version}/profile/{tab}");
                assert!(personal_page(&page));
                assert!(personal_page(&format!("{page}/")));
            }
        }
    }

    #[test]
    fn validate_and_deduplicate_without_merging_by_name() {
        let rows = snapshot(
            r#"[["4","雨"],["4","重复"],["5","雨"],["0","x"],["07","x"],["-1","x"],["8"," "],["9","x\nx"],["10","a\u202eb"],["11?","x"]]"#,
        );
        assert_eq!(rows, [("4".into(), "雨".into()), ("5".into(), "雨".into())]);
    }

    #[test]
    fn bounded_and_fail_closed() {
        assert!(snapshot("null").is_empty());
        assert!(snapshot(r#"[["1","name","extra"]]"#).is_empty());
        assert!(snapshot(&" ".repeat(300_001)).is_empty());
        let input: Vec<_> = (1..=250).map(|i| (i.to_string(), "a")).collect();
        assert_eq!(snapshot(&serde_json::json!(input).to_string()).len(), 200);
    }
}
