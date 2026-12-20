use super::*;

#[test]
fn sustained_pressure_steps_down_then_recovers_more_slowly() {
    let mut load = Load::default();
    let budget = frame_budget(Some(60_000));
    for level in 1..=STATIC {
        for _ in 1..DROP_WINDOWS {
            load.observe(Some(22_000), budget);
            assert_eq!(load.tier, level - 1);
        }
        load.observe(Some(22_000), budget);
        assert_eq!(load.tier, level);
    }
    for _ in 0..100 {
        load.observe(None, budget);
    }
    assert_eq!(load.tier, STATIC);
    for level in (1..=STATIC).rev() {
        for _ in 1..RECOVER_WINDOWS {
            load.observe(Some(5_000), budget);
            assert_eq!(load.tier, level);
        }
        load.observe(Some(5_000), budget);
        assert_eq!(load.tier, level - 1);
    }
}

#[test]
fn isolated_stalls_and_dead_band_do_not_move_tiers() {
    let mut load = Load::default();
    for _ in 0..100 {
        load.observe(Some(35_000), 16_666);
        load.observe(Some(12_000), 16_666);
    }
    assert_eq!(load.tier, 0);
    assert_eq!(frame_budget(Some(0)), frame_budget(None));
    assert_eq!(frame_budget(Some(144_000)), 6_944);
    assert_eq!(frame_budget(Some(240_000)), 4_166);
}

#[test]
fn hiding_discards_partial_windows_without_assuming_recovery() {
    let mut sampler = Sampler::default();
    for _ in 0..(DROP_WINDOWS + 2) {
        sampler.load.observe(Some(24_000), 16_666);
    }
    sampler.stop();
    assert_eq!((sampler.load.tier, sampler.load.slow, sampler.load.fast), (1, 0, 0));
    assert!(sampler.previous.is_none());
}

#[test]
fn missing_art_has_neutral_bounded_fields() {
    let (fine, coarse) = fields(&BackdropSample::default());
    assert_eq!((fine.width(), coarse.width()), (96, 48));
    for texture in [fine, coarse] {
        for pixel in texture.as_slice() {
            assert_eq!(pixel.r, pixel.g);
            assert_eq!(pixel.g, pixel.b);
            assert!(pixel.a <= 43);
        }
    }
}
