//! What a device agreed to, beside what [`super::request`] asked it for.

use std::fmt;

use netodia_audio::player::source::audio::{Shape, SourceFormat};

use super::claim::Fallback;
use super::encode::DeviceFormat;
use super::rates::RateSet;

/// The ASIO buffer layout, including valid bits in a wider PCM container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsioFormat {
    Pcm { bits: u8, container: u8 },
    Float32,
    Mixed,
}

impl AsioFormat {
    fn carries(self, source: SourceFormat) -> bool {
        // Signed PCM up to 24 bits round-trips exactly through normalized f32.
        // Do not certify arbitrary float sources (clipping, denormals or NaNs).
        let capacity = match self {
            Self::Pcm { bits, .. } => bits,
            Self::Float32 => 24,
            Self::Mixed => return false,
        };
        !source.lossy
            && !source.float
            && source.fits_sample()
            && (1..=capacity).contains(&source.bits)
    }
}

impl fmt::Display for AsioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pcm { bits, container } if bits != container => write!(f, "i{bits}/{container}"),
            Self::Pcm { bits, .. } => write!(f, "i{bits}"),
            Self::Float32 => f.write_str("f32"),
            Self::Mixed => f.write_str("mixed"),
        }
    }
}

/// The sample format a stream was opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    /// cpal's, on a shared stream. The system mixer sits past it, so it proves nothing about what
    /// the card receives.
    Shared(cpal::SampleFormat),
    Exclusive(DeviceFormat),
    /// Precision is assessed at the driver boundary.
    Asio(AsioFormat),
    NativeUsb(DeviceFormat),
    UsbDsd(netodia_audio::player::source::dsd::Wire),
}

impl OutputFormat {
    /// Whether a source in `source` reaches the card unchanged through this format.
    pub fn carries(self, source: SourceFormat) -> bool {
        match self {
            Self::UsbDsd(_) => source == SourceFormat::DSD,
            Self::Shared(_) => false,
            Self::Asio(format) => format.carries(source),
            Self::Exclusive(format) | Self::NativeUsb(format) => format.carries(source),
        }
    }
}

impl fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shared(format) => format.fmt(f),
            Self::Exclusive(format) => format.fmt(f),
            Self::UsbDsd(netodia_audio::player::source::dsd::Wire::Native) => {
                f.write_str("Native DSD · RAW U32_BE")
            }
            Self::UsbDsd(netodia_audio::player::source::dsd::Wire::Dop) => {
                f.write_str("DoP · 24-bit")
            }
            Self::NativeUsb(format) => write!(f, "USB UAC2 {format}"),
            Self::Asio(format) => write!(f, "ASIO {format}"),
        }
    }
}

/// What the device actually agreed to, beside what it was asked for.
///
/// Reported rather than assumed because every part of it can differ from the request, and because a
/// bit-perfect mode is only checkable if the negotiated end of it is visible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    /// What the host calls the device, or `None` where it would not say. After a reopen this is
    /// the only thing telling a bug report which output the audio moved to.
    pub device_name: Option<String>,
    pub shape: Shape,
    /// Speaker positions in the channel order accepted by the endpoint, where available.
    pub channel_mask: Option<u32>,
    pub format: OutputFormat,
    /// Why an exclusive claim fell back to this shared stream, or `None` where none was refused.
    pub fallback: Option<Fallback>,
    /// Whether the device's own control carries the volume, so the voices hand it the samples at
    /// unity. Only an exclusive claim that asked for it, on a device with one in hardware.
    pub hardware_volume: bool,
    /// The device's own control, read at the claim. The samples reach the device untouched either
    /// way, but one the system left low or muted plays them quieter or not at all. Where the
    /// control carries the volume its level is Netodia's, and only the switch is the system's.
    /// `None` where the backend can't read one, and on every shared stream.
    pub device_level: Option<DeviceLevel>,
    /// The standard rates the device offered a claim allowed to resample, which is what says
    /// whether a track at another rate would land the device where it runs now. `None` where no
    /// claim asked.
    ///
    /// A backend filling it owes a superset of what its own fresh claim could see, whatever the
    /// next source's format: a narrower set keeps a track converted that a fresh claim would play
    /// at its own rate, where a wider one costs a reopen at most.
    pub offered: Option<RateSet>,
    /// The period that was asked for, or `None` where the host was left to name its own.
    ///
    /// Kept beside the answer because it is the one of the two that says which pass of the ladder
    /// won, which is the difference between a block this tree sized and one nobody did.
    pub requested_period: Option<cpal::FrameCount>,
    /// What the host says it will hand the callback at a time, or `None` where it cannot say.
    ///
    /// Asked rather than inferred: `StreamTrait::buffer_size` arrived in cpal 0.18, and before it
    /// the only place the real block appeared was `data.len()` inside the callback. cpal calls it
    /// advisory and the hosts that don't track one answer `UnsupportedOperation`, so this is where
    /// a bug report reads the block back, not a bound anything sizes against.
    pub period: Option<cpal::FrameCount>,
}

/// A device's own volume control, as the system left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLevel {
    /// The percentage the system's own slider shows for it.
    pub percent: u8,
    pub muted: bool,
}

impl DeviceLevel {
    /// `level`, the fraction the system's slider shows, held to `0..=1`.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a fraction held to 0..=1, scaled to 100 and rounded, fits a u8 exactly"
    )]
    pub fn new(level: f32, muted: bool) -> Self {
        let percent = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
        Self { percent, muted }
    }
}
