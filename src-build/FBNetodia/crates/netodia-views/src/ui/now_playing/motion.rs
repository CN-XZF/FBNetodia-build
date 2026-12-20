//! The foreground follows the monitor. The slowly moving artwork wash has
//! its own cadence, reduced only by sustained renderer work.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use i_slint_renderer_femtovg::FrameCounter;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use super::NowPlayingState;
use crate::ui::backdrop::BackdropSample;
use netodia_app::state::AppState;
use netodia_ui::{AppWindow, Lyrics, Player, Theme};

const DROP_WINDOWS: u8 = 4;
const RECOVER_WINDOWS: u8 = 16;
const STATIC: u8 = 3;

#[derive(Default)]
struct Load {
    tier: u8,
    slow: u8,
    fast: u8,
}

impl Load {
    /// Each sample covers 250 ms of visible playback. An empty window
    /// provides no evidence of recovery. It may simply be occluded.
    fn observe(&mut self, cost_us: Option<u64>, budget_us: u64) {
        let Some(cost) = cost_us else { return };
        self.slow = if cost > budget_us { self.slow.saturating_add(1) } else { 0 };
        self.fast = if cost < budget_us * 3 / 5 { self.fast.saturating_add(1) } else { 0 };
        if self.slow >= DROP_WINDOWS {
            self.tier = self.tier.saturating_add(1).min(STATIC);
            self.slow = 0;
        } else if self.fast >= RECOVER_WINDOWS {
            self.tier = self.tier.saturating_sub(1);
            self.fast = 0;
        }
    }
}

fn frame_budget(refresh_millihertz: Option<u32>) -> u64 {
    let hz = refresh_millihertz.filter(|v| *v > 0).unwrap_or(60_000);
    1_000_000_000 / u64::from(hz.clamp(30_000, 240_000))
}

fn monitor_budget(ui: &AppWindow) -> u64 {
    frame_budget(
        ui.window().with_winit_window(|w| w.current_monitor()?.refresh_rate_millihertz()).flatten(),
    )
}

#[derive(Default)]
struct Sampler {
    frames: Option<FrameCounter>,
    load: Load,
    budget: u64,
    previous: Option<Instant>,
    polls: u8,
}

impl Sampler {
    fn refresh(&mut self, ui: &AppWindow) {
        self.budget = monitor_budget(ui);
        let interval = i64::try_from((self.budget + 500) / 1000).unwrap_or(16);
        ui.global::<Theme>().set_frame_step(interval);
    }

    fn start(&mut self, ui: &AppWindow) {
        self.refresh(ui);
        self.previous = Some(Instant::now());
        self.frames = i_slint_renderer_femtovg::frame_counter(ui.window());
        if let Some(counter) = &self.frames {
            counter.take_render_samples();
        }
    }

    fn stop(&mut self) {
        if let Some(counter) = self.frames.take() {
            counter.stop_render_samples();
        }
        self.load.slow = 0;
        self.load.fast = 0;
        self.previous = None;
    }

    fn sample(&mut self, ui: &AppWindow) {
        if self.previous.is_none() {
            self.start(ui);
            return;
        }
        self.polls = (self.polls + 1) % 8;
        if self.polls == 0 {
            self.refresh(ui);
        }
        let elapsed = self.previous.replace(Instant::now()).map(|t| t.elapsed());
        let cost = self.frames.as_ref().and_then(|counter| {
            let (draws, total) = counter.take_render_samples();
            total.checked_div(draws)
        });
        // On other renderers only sustained event-loop stalls are observable.
        let stalled = elapsed.is_some_and(|d| d.as_millis() > 300);
        let cost = if stalled {
            Some(self.budget + 1)
        } else if self.frames.is_none() {
            // Without a passive counter, recover only after sustained timely callbacks.
            Some(0)
        } else {
            cost
        };
        self.load.observe(cost, self.budget);
        let theme = ui.global::<Theme>();
        if theme.get_motion_tier() != i32::from(self.load.tier) {
            log::debug!(
                "now playing render tier {} (budget {} us, mean {:?} us)",
                self.load.tier,
                self.budget,
                cost
            );
            theme.set_motion_tier(i32::from(self.load.tier));
        }
    }
}

pub(super) fn install(ui: &AppWindow, state: &AppState, np: &Rc<NowPlayingState>) {
    let theme = ui.global::<Theme>();
    let sampler = Rc::new(RefCell::new(Sampler::default()));
    let watch = sampler.clone();
    let weak = ui.as_weak();
    theme.on_watch_motion(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        if on {
            watch.borrow_mut().start(&ui);
        } else {
            watch.borrow_mut().stop();
        }
    });
    let weak = ui.as_weak();
    theme.on_measure_motion(move || {
        if let Some(ui) = weak.upgrade() {
            sampler.borrow_mut().sample(&ui);
        }
    });
    wire_preference(ui, state, np);

    let weak = ui.as_weak();
    let np = np.clone();
    theme.on_surface_visible(move |visible| {
        let Some(ui) = weak.upgrade() else { return };
        if visible {
            if np.renders_artwork() {
                np.kick_artwork();
            }
            if np.renders_panel() {
                np.kick_up_next();
                np.kick_lyrics();
                ui.global::<Lyrics>().invoke_realign();
            }
        } else {
            np.release_artwork();
            super::lyrics::release(&ui, &np.lyrics);
        }
    });
}

fn wire_preference(ui: &AppWindow, state: &AppState, np: &Rc<NowPlayingState>) {
    let weak = ui.as_weak();
    let state = state.clone();
    let np = np.clone();
    let latest = Arc::new(AtomicBool::new(ui.global::<Theme>().get_lightweight()));
    ui.global::<Theme>().on_prefer_lightweight(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        ui.global::<Theme>().set_lightweight(on);
        if on {
            let player = ui.global::<Player>();
            player.set_field_fine(Image::default());
            player.set_field_coarse(Image::default());
        } else {
            // Rebuild the two fields even if the same song reopens mid-fade.
            np.applied_source.borrow_mut().take();
            if np.renders_artwork() {
                np.kick_artwork();
            }
        }
        // Read under the settings lock so delayed workers cannot undo a later click.
        latest.store(on, Ordering::Release);
        let latest = latest.clone();
        state.persist_blocking("lightweight motion", move |paths| {
            netodia_app::services::settings::mutate_settings_if(paths, move |settings| {
                let wanted = latest.load(Ordering::Acquire);
                let previous = std::mem::replace(&mut settings.backdrop.lightweight_motion, wanted);
                previous != wanted
            })
        });
    });
}

type Field = SharedPixelBuffer<Rgba8Pixel>;

/// One immutable texture at each resolution. Only the crop changes over time.
/// Soft bounded color lobes use the cover's already-quantized palette.
pub(super) fn fields(sample: &BackdropSample) -> (Field, Field) {
    let [a, b, c, _] = sample.seeds;
    let a = a.unwrap_or(0xff80_8080);
    let colors = [a, b.unwrap_or(a), c.unwrap_or(a)].map(u32::to_be_bytes);
    (field(colors, 96), field(colors, 48))
}

fn field(colors: [[u8; 4]; 3], edge: u32) -> Field {
    let mut out = Field::new(edge, edge);
    let n = i32::try_from(edge).unwrap_or(96);
    for (i, pixel) in out.make_mut_slice().iter_mut().enumerate() {
        let i = i32::try_from(i).unwrap_or(0);
        let x = (i % n) * 100 / n;
        let y = (i / n) * 100 / n;
        let weight = |cx: i32, cy: i32| (4200 - (x - cx) * (x - cx) - (y - cy) * (y - cy)).max(0);
        let weights = [weight(20, 26), weight(75, 42), weight(44, 86)];
        let total = weights.iter().sum::<i32>().max(1);
        let channel = |k: usize| {
            let sum = colors.iter().zip(weights).map(|(rgb, w)| i32::from(rgb[k]) * w).sum::<i32>();
            u8::try_from(sum / total).unwrap_or_default()
        };
        *pixel = Rgba8Pixel {
            r: channel(1),
            g: channel(2),
            b: channel(3),
            a: u8::try_from((total / 100).min(43)).unwrap_or_default(),
        };
    }
    out
}

#[cfg(test)]
#[path = "tests/motion_tests.rs"]
mod tests;
