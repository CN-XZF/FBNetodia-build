//! Tests for where the output choice sends a shared stream, and at which rate, both of which differ
//! by platform.

use netodia_audio::player::source::audio::SampleRate;
use netodia_playback::player::playback::output::OutputRequest;

use super::OutputChoice;

/// Windows' endpoint ids are the ones a shared stream opens by, so the device picked on the Output
/// card is where shared output plays too, and none picked follows the system default.
#[cfg(target_os = "windows")]
#[test]
fn a_shared_stream_on_windows_plays_through_the_chosen_device() {
    const ENDPOINT: &str = "{0.0.0.00000000}.{a-test-endpoint}";
    for chosen in [Some(ENDPOINT), None] {
        let choice = OutputChoice { device: chosen.map(str::to_owned), ..OutputChoice::default() };

        let request = choice.shared_request(SampleRate::new(48_000));

        let wanted = OutputRequest::Shared {
            rate: SampleRate::new(48_000),
            device: chosen.map(str::to_owned),
        };
        assert_eq!(request, wanted, "{chosen:?} chosen");
    }
}

/// Windows shared mode converts every stream to the mix format, so asking for the file's rate
/// changes nothing the device runs at and costs a reopen at every track start. The engine keeps it
/// off whatever the settings file says.
#[cfg(target_os = "windows")]
#[tokio::test]
async fn a_shared_stream_on_windows_never_asks_for_the_files_rate()
-> Result<(), netodia_core::error::AppError> {
    use std::num::NonZero;

    use netodia_audio::player::source::audio::{Shape, SourceFormat};
    use netodia_playback::player::playback::decks::DECK_COUNT;
    use netodia_playback::player::playback::output::mixer;

    use super::PlaybackEngine;

    let hi_res = Shape {
        channels: NonZero::new(2).unwrap_or(NonZero::<u16>::MIN),
        rate: NonZero::new(96_000).unwrap_or(NonZero::<u32>::MIN),
    };
    let (mixer, _pull) = mixer::pair(DECK_COUNT, hi_res);
    let engine = PlaybackEngine::new(&mixer, tokio::runtime::Handle::current())?;
    engine.set_follow_rate(true);

    let request = engine.wanted_request(hi_res, SourceFormat::F32);

    assert_eq!(request, OutputRequest::Shared { rate: None, device: None });
    Ok(())
}

/// A card's `hw:` name would take a shared stream past the sound server, which routes shared
/// output itself, so the card picked for exclusive output never reaches a shared open.
#[cfg(target_os = "linux")]
#[test]
fn a_shared_stream_on_linux_never_names_the_exclusive_card() {
    for chosen in [Some("hw:CARD=CODEC,DEV=0"), None] {
        let choice = OutputChoice { device: chosen.map(str::to_owned), ..OutputChoice::default() };

        let request = choice.shared_request(SampleRate::new(48_000));

        let wanted = OutputRequest::Shared { rate: SampleRate::new(48_000), device: None };
        assert_eq!(request, wanted, "{chosen:?} chosen");
    }
}

/// The sound server runs the card at whatever rate a stream opens at, so on Linux following the
/// file's rate asks for it, and not following leaves the device's own config.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_shared_stream_on_linux_asks_for_the_files_rate_only_while_following_it()
-> Result<(), netodia_core::error::AppError> {
    use std::num::NonZero;

    use netodia_audio::player::source::audio::{Shape, SourceFormat};
    use netodia_playback::player::playback::decks::DECK_COUNT;
    use netodia_playback::player::playback::output::mixer;

    use super::PlaybackEngine;

    let hi_res = Shape {
        channels: NonZero::new(2).unwrap_or(NonZero::<u16>::MIN),
        rate: NonZero::new(96_000).unwrap_or(NonZero::<u32>::MIN),
    };
    let (mixer, _pull) = mixer::pair(DECK_COUNT, hi_res);
    let engine = PlaybackEngine::new(&mixer, tokio::runtime::Handle::current())?;
    for (following, rate) in [(true, SampleRate::new(96_000)), (false, None)] {
        engine.set_follow_rate(following);

        let request = engine.wanted_request(hi_res, SourceFormat::F32);

        assert_eq!(request, OutputRequest::Shared { rate, device: None }, "following: {following}");
    }
    Ok(())
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn asio_tracks_the_source_rate_even_when_shared_follow_is_off()
-> Result<(), netodia_core::error::AppError> {
    use std::num::NonZero;

    use netodia_audio::player::source::audio::{Shape, SourceFormat};
    use netodia_playback::player::playback::decks::DECK_COUNT;
    use netodia_playback::player::playback::output::mixer;

    use super::PlaybackEngine;

    let hi_res = Shape {
        channels: NonZero::new(2).unwrap_or(NonZero::<u16>::MIN),
        rate: NonZero::new(96_000).unwrap_or(NonZero::<u32>::MIN),
    };
    let (mixer, _pull) = mixer::pair(DECK_COUNT, hi_res);
    let engine = PlaybackEngine::new(&mixer, tokio::runtime::Handle::current())?;
    engine.set_output_choice(OutputChoice {
        mode: super::OutputMode::Asio,
        device: Some("Test ASIO".into()),
        ..OutputChoice::default()
    });
    for hz in [44_100, 96_000, 192_000, 48_000] {
        let rate = NonZero::new(hz).unwrap_or(NonZero::<u32>::MIN);
        assert_eq!(
            engine.wanted_request(Shape { rate, ..hi_res }, SourceFormat::F32),
            OutputRequest::Asio { driver: Some("Test ASIO".into()), rate }
        );
    }
    Ok(())
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn dac_direct_pins_the_endpoint_and_disables_processing()
-> Result<(), netodia_core::error::AppError> {
    use std::num::NonZero;

    use netodia_audio::player::source::audio::{Shape, SourceFormat};
    use netodia_playback::player::playback::decks::DECK_COUNT;
    use netodia_playback::player::playback::output::mixer;

    use super::PlaybackEngine;

    let hi_res = Shape {
        channels: NonZero::new(2).unwrap_or(NonZero::<u16>::MIN),
        rate: NonZero::new(96_000).unwrap_or(NonZero::<u32>::MIN),
    };
    let (mixer, _pull) = mixer::pair(DECK_COUNT, hi_res);
    let engine = PlaybackEngine::new(&mixer, tokio::runtime::Handle::current())?;
    engine.set_output_choice(OutputChoice {
        mode: super::OutputMode::Dac,
        device: Some("pinned-id".into()),
        ..OutputChoice::default()
    });
    engine.set_crossfade_enabled(true);
    assert!(!engine.crossfade_settings().enabled);
    let format = SourceFormat { bits: 24, float: false, lossy: false };
    for hz in [44_100, 48_000, 96_000, 192_000] {
        let rate = NonZero::new(hz).unwrap_or(NonZero::<u32>::MIN);
        let request = engine.wanted_request(Shape { rate, ..hi_res }, format);
        assert!(matches!(request, OutputRequest::Exclusive(ref r)
            if r.dac_direct && r.hardware_volume && r.shape.rate == rate
                && r.device.as_deref() == Some("pinned-id")
                && r.tuning.drive == super::output::Drive::Events
                && r.rate_fallback == super::RateFallback::Shared));
    }
    engine.set_output_choice(OutputChoice {
        mode: super::OutputMode::NativeUsb,
        ..OutputChoice::default()
    });
    assert!(engine.dac_direct() && engine.native_usb());
    engine.set_crossfade_enabled(true);
    assert!(!engine.crossfade_settings().enabled);
    assert!(!engine.supports_native_source(hi_res, SourceFormat { lossy: true, ..format }, None));
    assert!(!engine.supports_native_source(hi_res, SourceFormat { bits: 32, ..format }, None));
    for hz in [44_100, 48_000, 96_000, 192_000] {
        let shape = Shape { rate: NonZero::new(hz).unwrap_or(NonZero::<u32>::MIN), ..hi_res };
        assert!(engine.supports_native_source(shape, format, None));
        assert_eq!(
            engine.wanted_request(shape, format),
            OutputRequest::NativeUsb { shape, format }
        );
    }
    for mode in [super::OutputMode::NativeDsd, super::OutputMode::Dop] {
        engine.set_output_choice(OutputChoice { mode, ..OutputChoice::default() });
        let Some(wire) = mode.dsd() else {
            return Err(netodia_core::error::AppError::Player("Missing DSD wire".into()));
        };
        assert_eq!(engine.dsd_wire(), Some(wire));
        for hz in [2_822_400, 5_644_800, 11_289_600] {
            let shape = Shape {
                rate: NonZero::new(hz / wire.bits()).unwrap_or(NonZero::<u32>::MIN),
                ..hi_res
            };
            assert!(engine.supports_native_source(shape, SourceFormat::DSD, None));
            assert_eq!(
                engine.wanted_request(shape, SourceFormat::DSD),
                OutputRequest::UsbDsd { shape, wire }
            );
            assert_eq!(
                engine.wanted_request(shape, format),
                OutputRequest::NativeUsb { shape, format }
            );
        }
    }
    Ok(())
}
