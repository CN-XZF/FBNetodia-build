//! `NetEase` account form and session status binding.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use netodia_app::cloud::QrStatus;
use netodia_app::state::AppState;
use netodia_core::error::describe;
use netodia_ui::{AppWindow, CloudAccount, Nav, SettingsPage};
use parking_lot::Mutex;
use qrcode::QrCode;
use qrcode::render::svg;
use slint::{ComponentHandle, Image, Weak};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct QrLoginController {
    generation: Arc<AtomicU64>,
    active: Arc<Mutex<Option<(u64, CancellationToken)>>>,
}

/// Seed the account card and wire password login and logout actions.
pub fn install(ui: &AppWindow, state: &AppState) {
    let weak = ui.as_weak();
    subscribe_status(weak, state);

    let account = ui.global::<CloudAccount>();
    let qr_login = QrLoginController::default();
    {
        let state = state.clone();
        let weak = ui.as_weak();
        let qr = qr_login.clone();
        account.on_login_phone(move |phone, country_code, password| {
            if !begin_form_request(&weak) {
                return;
            }
            cancel_qr_login(&weak, &qr);
            let state = state.clone();
            let weak = weak.clone();
            state.runtime.spawn(async move {
                if let Err(error) = state
                    .cloud_playback
                    .login_phone(phone.as_str(), country_code.as_str(), password.as_str())
                    .await
                {
                    log::warn!("NetEase phone sign-in failed");
                    finish_form_request(&weak, Some(describe(&error)));
                } else {
                    finish_form_request(&weak, None);
                }
            });
        });
    }

    {
        let state = state.clone();
        let weak = ui.as_weak();
        let qr = qr_login.clone();
        account.on_login_email(move |email, password| {
            if !begin_form_request(&weak) {
                return;
            }
            cancel_qr_login(&weak, &qr);
            let state = state.clone();
            let weak = weak.clone();
            state.runtime.spawn(async move {
                if let Err(error) =
                    state.cloud_playback.login_email(email.as_str(), password.as_str()).await
                {
                    log::warn!("NetEase email sign-in failed");
                    finish_form_request(&weak, Some(describe(&error)));
                } else {
                    finish_form_request(&weak, None);
                }
            });
        });
    }

    {
        let state = state.clone();
        let weak = ui.as_weak();
        let qr_login = qr_login.clone();
        account.on_start_qr_login(move || {
            start_qr_login(weak.clone(), state.clone(), qr_login.clone(), false);
        });
    }

    {
        let weak = ui.as_weak();
        let qr_login = qr_login.clone();
        account.on_cancel_qr_login(move || cancel_qr_login(&weak, &qr_login));
    }

    {
        let weak = ui.as_weak();
        let qr_login = qr_login.clone();
        let state = state.clone();
        account.on_qr_page_active_changed(move |active| {
            if active {
                start_qr_login(weak.clone(), state.clone(), qr_login.clone(), true);
            } else {
                cancel_qr_login(&weak, &qr_login);
            }
        });
    }

    {
        let state = state.clone();
        let weak = ui.as_weak();
        account.on_logout(move || {
            if !begin_form_request(&weak) {
                return;
            }
            let state = state.clone();
            let weak = weak.clone();
            let qr_login = qr_login.clone();
            cancel_qr_login(&weak, &qr_login);
            state.runtime.spawn(async move {
                if let Err(error) = state.cloud_playback.logout().await {
                    log::warn!("netease account logout: {}", describe(&error));
                    finish_form_request(&weak, Some(describe(&error)));
                } else {
                    finish_form_request(&weak, None);
                }
            });
        });
    }
}

/// Start the first QR code after persisted tabs have been hydrated. Slint initializes change
/// trackers silently, so a launch already on Services may not emit the page-active callback.
pub fn start_initial_qr_login_if_active(ui: &AppWindow) {
    if qr_page_is_active(ui) {
        ui.global::<CloudAccount>().invoke_qr_page_active_changed(true);
    }
}

/// Start QR sign-in when the optional welcome guide is opened, even if the underlying Settings tab
/// is not Services. The automatic path waits for session restoration before doing any login work.
pub fn start_onboarding_qr_login_if_needed(ui: &AppWindow) {
    let account = ui.global::<CloudAccount>();
    if !qr_page_is_active(ui) && !account.get_logged_in() && account.get_qr_status() == 0 {
        account.invoke_qr_page_active_changed(true);
    }
}

/// Keep QR polling alive after the guide closes only when the underlying Services page is active.
pub fn stop_onboarding_qr_login_if_page_inactive(ui: &AppWindow) {
    if !qr_page_is_active(ui) {
        ui.global::<CloudAccount>().invoke_qr_page_active_changed(false);
    }
}

fn qr_page_is_active(ui: &AppWindow) -> bool {
    const NAV_SETTINGS: i32 = 9;

    let nav = ui.global::<Nav>();
    let settings = ui.global::<SettingsPage>();
    nav.get_selected_index() == NAV_SETTINGS
        && !nav.get_qq_library()
        && !nav.get_now_playing_open()
        && settings.get_tab_idx() == settings.get_tab_services()
        && settings.get_search_query().is_empty()
        && ui.global::<CloudAccount>().get_qr_mode()
}

fn start_qr_login(
    weak: Weak<AppWindow>,
    state: AppState,
    controller: QrLoginController,
    automatic: bool,
) {
    let Some(ui) = weak.upgrade() else { return };
    let account = ui.global::<CloudAccount>();
    if account.get_logged_in()
        || account.get_busy()
        || (automatic && controller.active.lock().is_some())
    {
        return;
    }
    let generation = controller.generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let cancellation = CancellationToken::new();
    if let Some((_, previous)) =
        controller.active.lock().replace((generation, cancellation.clone()))
    {
        previous.cancel();
    }
    set_qr_state(&weak, &controller, generation, 1, true, None, None);

    state.runtime.clone().spawn(async move {
        let key = tokio::select! {
            () = cancellation.cancelled() => return,
            result = state.cloud_playback.begin_qr_login(automatic) => match result {
                Ok(Some(key)) => key,
                Ok(None) => {
                    set_qr_state(&weak, &controller, generation, 0, false, None, None);
                    controller.finish(generation);
                    return;
                }
                Err(error) => {
                    if controller.is_current(generation) {
                        set_qr_state(&weak, &controller, generation, 6, false, None, Some(describe(&error)));
                    }
                    controller.finish(generation);
                    return;
                }
            },
        };

        if !controller.is_current(generation) {
            return;
        }
        let svg = match login_qr_svg(&key) {
            Ok(svg) => svg,
            Err(error) => {
                set_qr_state(
                    &weak,
                    &controller,
                    generation,
                    6,
                    false,
                    None,
                    Some(error.to_string()),
                );
                controller.finish(generation);
                return;
            }
        };
        set_qr_state(&weak, &controller, generation, 2, false, Some(svg), None);

        poll_qr_login(weak, &state, &controller, generation, &key, &cancellation).await;
    });
}

async fn poll_qr_login(
    weak: Weak<AppWindow>,
    state: &AppState,
    controller: &QrLoginController,
    generation: u64,
    key: &str,
    cancellation: &CancellationToken,
) {
    let mut confirming = false;
    loop {
        tokio::select! {
            () = cancellation.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(3)) => {},
        }
        if !controller.is_current(generation) {
            return;
        }

        // The controller can cancel the HTTP poll. Let an in-progress
        // vault commit finish its cleanup instead of dropping its future.
        let status = state.cloud_playback.check_qr_login(key, cancellation).await;
        if !controller.is_current(generation) {
            return;
        }
        match status {
            Ok(phase @ (QrStatus::Waiting | QrStatus::Confirming)) => {
                let next = phase == QrStatus::Confirming;
                if next == confirming {
                    continue;
                }
                confirming = next;
                let phase = if confirming { 3 } else { 2 };
                set_qr_state(&weak, controller, generation, phase, false, None, None);
            }
            Ok(QrStatus::Expired) => {
                set_qr_state(&weak, controller, generation, 4, false, None, None);
                controller.finish(generation);
                return;
            }
            Ok(QrStatus::Authorized) => {
                set_qr_state(&weak, controller, generation, 5, false, None, None);
                controller.finish(generation);
                return;
            }
            Err(error) => {
                set_qr_state(&weak, controller, generation, 6, false, None, Some(describe(&error)));
                controller.finish(generation);
                return;
            }
        }
    }
}

fn cancel_qr_login(weak: &Weak<AppWindow>, controller: &QrLoginController) {
    let generation = controller.generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    if let Some((_, cancellation)) = controller.active.lock().take() {
        cancellation.cancel();
    }
    set_qr_state(weak, controller, generation, 0, false, None, None);
}

fn set_qr_state(
    weak: &Weak<AppWindow>,
    controller: &QrLoginController,
    generation: u64,
    status: i32,
    busy: bool,
    svg: Option<String>,
    notice: Option<String>,
) {
    let weak = weak.clone();
    let current_generation = controller.generation.clone();
    let notice = notice.unwrap_or_default();
    let _ = weak.upgrade_in_event_loop(move |ui| {
        if current_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let account = ui.global::<CloudAccount>();
        if let Some(svg) = svg {
            account.set_qr_image(Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default());
        } else if !matches!(status, 2 | 3) {
            account.set_qr_image(Image::default());
        }
        account.set_qr_status(status);
        account.set_qr_busy(busy);
        if !account.get_logged_in() && matches!(status, 1 | 6) {
            account.set_notice(notice.into());
        }
    });
}

fn login_qr_svg(key: &str) -> Result<String, qrcode::types::QrError> {
    let url = format!("https://music.163.com/login?codekey={key}");
    let code = QrCode::new(url.as_bytes())?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#11111b"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

fn subscribe_status(weak: Weak<AppWindow>, state: &AppState) {
    let mut status = state.cloud_playback.subscribe_account();
    let playback = state.cloud_playback.clone();
    let initial = status.borrow_and_update().clone();
    let mut connected = initial.account.is_some();
    paint_status(&weak, initial);
    state.runtime.spawn(async move {
        while status.changed().await.is_ok() {
            let current = status.borrow_and_update().clone();
            if connected && current.account.is_none() {
                playback.clear_expired_account(current.generation);
            }
            connected = current.account.is_some();
            paint_status(&weak, current);
        }
    });
}

fn paint_status(weak: &Weak<AppWindow>, status: netodia_app::cloud::SessionStatus) {
    let _ = weak.upgrade_in_event_loop(move |ui| {
        let account = ui.global::<CloudAccount>();
        let logged_in = status.account.is_some();
        let account_name = status.account.map_or_else(String::new, |account| account.nickname);
        account.set_logged_in(logged_in);
        account.set_account_name(account_name.into());
        account.set_remember_available(status.remember_available);
        // A sign-in transition briefly publishes a signed-out status before the request resolves.
        // Preserve the request error set by the form during that interval.
        if logged_in || status.notice.is_some() {
            account.set_notice(status.notice.unwrap_or_default().into());
        }
    });
}

// Mark the form busy synchronously so Enter and a click cannot submit twice in one frame.
fn begin_form_request(weak: &Weak<AppWindow>) -> bool {
    let Some(ui) = weak.upgrade() else { return false };
    let account = ui.global::<CloudAccount>();
    if account.get_busy() {
        return false;
    }
    account.set_busy(true);
    account.set_notice(slint::SharedString::default());
    true
}

fn finish_form_request(weak: &Weak<AppWindow>, notice: Option<String>) {
    let _ = weak.upgrade_in_event_loop(move |ui| {
        let account = ui.global::<CloudAccount>();
        account.set_busy(false);
        if let Some(notice) = notice {
            account.set_notice(notice.into());
        }
    });
}

impl QrLoginController {
    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }

    fn finish(&self, generation: u64) {
        let mut active = self.active.lock();
        if active.as_ref().is_some_and(|(current, _)| *current == generation) {
            active.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{QrLoginController, login_qr_svg};
    use std::sync::atomic::Ordering;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn a_replaced_qr_poll_cannot_finish_a_fresh_login() {
        let control = QrLoginController::default();
        let prior = control.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let current = control.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let token = CancellationToken::new();
        *control.active.lock() = Some((current, token));
        assert!(!control.is_current(prior));
        control.finish(prior);
        assert!(control.active.lock().is_some());
        control.finish(current);
        assert!(control.active.lock().is_none());
    }

    use slint::Image;

    #[test]
    fn login_qr_svg_can_be_loaded_by_slint() {
        let svg = login_qr_svg("netodia-test-key");
        assert!(svg.is_ok(), "QR generation should succeed");
        if let Ok(svg) = &svg {
            assert!(svg.contains("<svg"));
            assert!(svg.contains("#11111b"));
            assert!(svg.contains("#ffffff"));
            assert!(svg.contains("viewBox"));
            assert!(
                Image::load_from_svg_data(svg.as_bytes()).is_ok(),
                "generated QR SVG should be accepted by Slint"
            );
        }
    }
}
