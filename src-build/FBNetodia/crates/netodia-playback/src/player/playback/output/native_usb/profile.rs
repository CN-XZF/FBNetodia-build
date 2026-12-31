//! SPACE PRO AT, high speed UAC2, bcdDevice 0x0001.
//! Captured standard configuration descriptor only (no serial strings).
//! AC 1, clock 1, feature 10; AS 2 alt 1/2 PCM16/24, alt 4 RAW. OUT 07 is
//! asynchronous every 125 us (776 bytes); IN 83 carries 16.16 feedback every ms.
//! Reject unknown firmware layouts before changing any device state.
use std::io::{Error, Result};

const CONFIG: &[u8] = &[
    9, 2, 87, 1, 3, 1, 0, 128, 50, 9, 4, 0, 0, 2, 3, 0, 0, 0, 9, 33, 0, 1, 0, 1, 34, 74, 0, 7, 5,
    134, 3, 64, 0, 8, 7, 5, 5, 3, 64, 0, 8, 8, 11, 1, 2, 1, 0, 32, 0, 9, 4, 1, 0, 0, 1, 1, 32, 0,
    9, 36, 1, 0, 2, 10, 64, 0, 0, 8, 36, 10, 1, 7, 7, 0, 0, 17, 36, 2, 3, 1, 1, 0, 1, 2, 3, 0, 0,
    0, 0, 0, 0, 0, 12, 36, 3, 4, 2, 3, 0, 10, 1, 0, 0, 0, 18, 36, 6, 10, 3, 0, 0, 0, 0, 12, 0, 0,
    0, 12, 0, 0, 0, 0, 9, 4, 2, 0, 0, 1, 2, 32, 0, 9, 4, 2, 1, 2, 1, 2, 32, 0, 16, 36, 1, 3, 0, 1,
    1, 0, 0, 0, 2, 3, 0, 0, 0, 0, 6, 36, 2, 1, 2, 16, 7, 5, 7, 5, 8, 3, 1, 8, 37, 1, 0, 0, 2, 2, 0,
    7, 5, 131, 17, 4, 0, 4, 9, 4, 2, 2, 2, 1, 2, 32, 0, 16, 36, 1, 3, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0,
    0, 0, 6, 36, 2, 1, 3, 24, 7, 5, 7, 5, 8, 3, 1, 8, 37, 1, 0, 0, 2, 2, 0, 7, 5, 131, 17, 4, 0, 4,
    9, 4, 2, 3, 2, 1, 2, 32, 0, 16, 36, 1, 3, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0, 6, 36, 2, 1, 4,
    32, 7, 5, 7, 5, 8, 3, 1, 8, 37, 1, 0, 0, 2, 2, 0, 7, 5, 131, 17, 4, 0, 4, 9, 4, 2, 4, 2, 1, 2,
    32, 0, 16, 36, 1, 3, 0, 1, 0, 0, 0, 128, 2, 0, 0, 0, 0, 0, 6, 36, 2, 1, 4, 32, 7, 5, 7, 5, 8,
    3, 1, 8, 37, 1, 0, 0, 2, 2, 0, 7, 5, 131, 17, 4, 0, 4,
];

pub(super) fn matches_config(bytes: &[u8]) -> bool {
    bytes == CONFIG
}

pub(super) const MICROFRAMES: usize = 64;
pub(super) const CAPACITY: usize = 776 * MICROFRAMES;
const ONE: u64 = 1 << 16;

pub(super) struct Clock {
    nominal: u64,
    step: u64,
    phase: u64,
    frame_bytes: u64,
}
impl Clock {
    pub(super) fn new(hz: u32, bytes: u64) -> Self {
        let nominal = (u64::from(hz) * ONE + 4000) / 8000;
        Self { nominal, step: nominal, phase: 0, frame_bytes: bytes }
    }
    pub(super) fn feedback(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() != 32 {
            return Err(Error::other("Missing UAC2 feedback"));
        }
        let mut sum = 0;
        for word in bytes.chunks_exact(4) {
            let measured = u64::from(u32::from_le_bytes(word.try_into().map_err(Error::other)?));
            if measured.abs_diff(self.nominal) * 100 > self.nominal {
                return Err(Error::other("UAC2 feedback differs from the requested clock"));
            }
            sum += measured;
        }
        self.step = (sum + 4) / 8;
        Ok(())
    }
    /// Change packet boundaries, never the samples or their sequence.
    pub(super) fn schedule(&mut self, sizes: &mut [u64]) -> Result<usize> {
        let mut frames = 0;
        for size in sizes {
            self.phase += self.step;
            let n = self.phase / ONE;
            self.phase %= ONE;
            *size = n * self.frame_bytes;
            if *size > 776 || *size == 0 {
                return Err(Error::other("Audio packet exceeds endpoint limit"));
            }
            frames += n;
        }
        usize::try_from(frames).map_err(Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_usb_rejects_descriptor_changes() {
        assert!(matches_config(CONFIG));
        let mut altered = CONFIG.to_vec();
        altered[6] ^= 1;
        assert!(!matches_config(&altered));
        assert!(!matches_config(&CONFIG[..342]));
    }

    #[test]
    fn native_usb_packet_phase_survives_44100_and_192000_boundaries() -> Result<()> {
        for hz in [44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000, 384_000, 768_000] {
            let mut clock = Clock::new(hz, 6);
            let mut frames = 0;
            let mut sizes = [0; MICROFRAMES];
            for _ in 0..125 {
                frames += clock.schedule(&mut sizes)?;
                assert!(sizes.iter().all(|n| n % 6 == 0 && *n <= 776));
            }
            assert!(frames.abs_diff(hz as usize) <= 1);
        }
        Ok(())
    }
    #[test]
    fn native_usb_feedback_tracks_drift_and_refuses_invalid_clocks() -> Result<()> {
        let mut clock = Clock::new(48_000, 4);
        assert!(clock.feedback(&[0; 32]).is_err());
        assert!(clock.feedback(&[255; 32]).is_err());
        assert!(clock.feedback(&[0; 31]).is_err());
        let tick = (6_u32 * 65536 + 64).to_le_bytes();
        clock.feedback(&tick.repeat(8))?;
        assert_eq!(clock.schedule(&mut [0; 1024])?, 6145);
        Ok(())
    }
}
