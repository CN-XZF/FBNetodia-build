//! A dedicated UAC2 worker; no Windows audio endpoint or shared recovery.
mod profile;
mod transport;

use super::{
    Feed, Negotiated, OutputFormat,
    encode::{self, DeviceFormat},
    mmcss,
};
use netodia_audio::player::source::audio::{Shape, SourceFormat};
use netodia_audio::player::source::dsd::Wire;
use netodia_core::error::{AppError, describe};
use profile::{CAPACITY, Clock, MICROFRAMES};
use std::io::{Error, Result};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use transport::{Device, Transfer};

pub(super) fn installed() -> bool {
    cfg!(target_arch = "x86_64") && std::path::Path::new(transport::DLL).is_file()
}

pub(super) struct Session {
    stop: SyncSender<()>,
    worker: Option<JoinHandle<()>>,
    pub(super) negotiated: Negotiated,
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn pcm(shape: Shape, format: SourceFormat) -> Result<(u8, DeviceFormat)> {
    if format.lossy
        || format.float
        || shape.channels.get() != 2
        || !(8000..=768_000).contains(&shape.rate.get())
    {
        return Err(Error::other("Native USB requires lossless stereo integer PCM"));
    }
    match format.bits {
        16 => Ok((1, DeviceFormat::S16)),
        24 => Ok((2, DeviceFormat::S24Packed)),
        _ => Err(Error::other("Native USB requires PCM16 or PCM24")),
    }
}

pub(super) fn open(
    shape: Shape,
    format: SourceFormat,
    feed: &Feed,
) -> std::result::Result<Session, AppError> {
    let (alt, wire) =
        pcm(shape, format).map_err(|e| AppError::io("Unsupported native USB source", e))?;
    start(shape, alt, OutputFormat::NativeUsb(wire), feed)
}

pub(super) fn open_dsd(
    shape: Shape,
    wire: Wire,
    feed: &Feed,
) -> std::result::Result<Session, AppError> {
    if shape.channels.get() != 2 || !wire.valid_clock(shape.rate.get()) {
        return Err(AppError::Player("Invalid DSD carrier clock".into()));
    }
    let alt = match wire {
        Wire::Native => 4,
        Wire::Dop => 2,
    };
    start(shape, alt, OutputFormat::UsbDsd(wire), feed)
}

fn start(
    shape: Shape,
    alt: u8,
    wire: OutputFormat,
    feed: &Feed,
) -> std::result::Result<Session, AppError> {
    if !installed() {
        return Err(AppError::Player("UsbDk x64 runtime not installed".into()));
    }
    let (stop, done) = mpsc::sync_channel(1);
    // Rendezvous prevents a late failure from masquerading as another startup reply.
    let (ready, answer) = mpsc::sync_channel(0);
    let feed = feed.clone();
    let worker = thread::Builder::new()
        .name("space-uac2".into())
        .spawn(move || {
            if let Err(error) = run(shape, alt, wire, &feed, &ready, &done) {
                log::warn!("Native USB: {}", describe(&error));
                if ready.send(Err(error)).is_err() {
                    feed.health.report_device_lost();
                }
            }
        })
        .map_err(|e| AppError::io("USB worker startup", e))?;
    match answer.recv().unwrap_or_else(|_| Err(Error::other("USB worker disconnected"))) {
        Ok(negotiated) => Ok(Session { stop, worker: Some(worker), negotiated }),
        Err(error) => {
            let _ = worker.join();
            Err(AppError::io("Native USB startup", error))
        }
    }
}

// UAC2 CUR controls. Redirecting USB can reset the DAC's mixer. Never raise either
// channel; require a verified startup attenuation before sending non-silent data.
fn configure(device: &Device, hz: u32, alt: u8) -> Result<()> {
    const LIMIT: i16 = -40 * 256;
    device.alt(0)?;
    device.control(false, 0x100, 1, hz.to_le_bytes())?;
    if u32::from_le_bytes(device.control(true, 0x100, 1, [0; 4])?) != hz {
        return Err(Error::other("DAC did not accept the original clock"));
    }
    device.alt(alt)?;
    for _ in 0..25 {
        if device.control(true, 0x200, 1, [0])? == [1] {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if device.control(true, 0x200, 1, [0])? != [1] {
        return Err(Error::other("USB clock not locked"));
    }
    for selector in [0x201, 0x202] {
        let current = i16::from_le_bytes(device.control(true, selector, 10, [0; 2])?);
        if current > LIMIT {
            device.control(false, selector, 10, LIMIT.to_le_bytes())?;
        }
        if i16::from_le_bytes(device.control(true, selector, 10, [0; 2])?) > current.min(LIMIT) {
            return Err(Error::other("USB hardware attenuation not confirmed"));
        }
    }
    Ok(())
}

fn run(
    shape: Shape,
    alt: u8,
    format: OutputFormat,
    feed: &Feed,
    ready: &SyncSender<Result<Negotiated>>,
    stop: &Receiver<()>,
) -> Result<()> {
    let device = Device::open()?;
    let hz = shape.rate.get();
    configure(&device, hz, alt)?;
    if matches!(format, OutputFormat::UsbDsd(_)) {
        device.verify_streaming_interface(alt)?;
        if u32::from_le_bytes(device.control(true, 0x100, 1, [0; 4])?) != hz {
            return Err(Error::other("Unexpected DSD carrier rate"));
        }
    }
    let frame_bytes = match format {
        OutputFormat::UsbDsd(Wire::Native) => 8,
        OutputFormat::UsbDsd(Wire::Dop) => 6,
        OutputFormat::NativeUsb(pcm) => 2 * pcm.bytes_per_sample(),
        _ => return Err(Error::other("Invalid USB route")),
    };
    let mut marker = 0x05;
    let mut raw = vec![0x69; CAPACITY];
    let mut clock = Clock::new(hz, frame_bytes as u64);
    let mut data = Vec::with_capacity(CAPACITY);
    let mut block = vec![0.0; CAPACITY / 2];
    let mut sizes = [0; MICROFRAMES];
    let mut writes = (0..3)
        .map(|_| Transfer::new(&device, 7, CAPACITY, MICROFRAMES))
        .collect::<Result<Vec<_>>>()?;
    let mut reads =
        (0..3).map(|_| Transfer::new(&device, 0x83, 32, 8)).collect::<Result<Vec<_>>>()?;
    feed.pull.lock().reshape(shape);
    feed.report_lead(Duration::from_millis(24));
    let _registration = mmcss::register_current_thread();
    // Prime three 8 ms URBs in each direction with silence. An armed mode is not
    // reported as active until both the first write and feedback have completed.
    for (out, input) in writes.iter_mut().zip(&mut reads) {
        let frames = clock.schedule(&mut sizes)?;
        data.resize(frames * frame_bytes, 0);
        if let OutputFormat::UsbDsd(wire) = format {
            pack(wire, &raw[..frames * (wire.bits() as usize / 4)], &mut data, &mut marker);
        }
        out.output(&sizes, &data)?;
        input.feedback()?;
    }
    let mut first = true;
    while stop.try_recv() == Err(mpsc::TryRecvError::Empty) {
        for (out, input) in writes.iter_mut().zip(&mut reads) {
            if stop.try_recv() != Err(mpsc::TryRecvError::Empty) {
                return Ok(());
            }
            out.complete()?;
            clock.feedback(input.complete()?)?;
            input.feedback()?;
            let frames = clock.schedule(&mut sizes)?;
            match format {
                OutputFormat::NativeUsb(pcm) => {
                    let samples = &mut block[..2 * frames];
                    feed.fill(samples);
                    encode::encode(samples, pcm, &mut data);
                }
                OutputFormat::UsbDsd(wire) => {
                    let width = wire.bits() as usize / 4;
                    let source = &mut raw[..frames * width];
                    feed.health.beat();
                    if let Some(mut pull) = feed.pull.try_lock() {
                        pull.raw_dsd(source, width)?;
                    } else {
                        source.fill(0x69);
                    }
                    data.resize(frames * frame_bytes, 0);
                    pack(wire, source, &mut data, &mut marker);
                }
                _ => return Err(Error::other("Invalid USB route")),
            }
            out.output(&sizes, &data)?;
            if first {
                let negotiated = Negotiated {
                    device_name: Some("TANCHJIM SPACE PRO AT · Native USB".to_owned()),
                    shape,
                    channel_mask: Some(3),
                    format,
                    fallback: None,
                    hardware_volume: false,
                    device_level: None,
                    offered: None,
                    requested_period: None,
                    period: Some(hz / 125),
                };
                if ready.send(Ok(negotiated)).is_err() {
                    return Ok(());
                }
                first = false;
            }
        }
    }
    Ok(())
}

// Canonical input is L0,R0,L1,R1,... in chronological MSB-first order.
// RAW uses the separate UAC2 alt 4. DoP's little-endian 24-bit subslots carry
// the oldest byte at bit 15, and both channels share a single alternating marker.
fn pack(wire: Wire, src: &[u8], out: &mut [u8], marker: &mut u8) {
    match wire {
        Wire::Native => {
            for (s, d) in src.chunks_exact(8).zip(out.chunks_exact_mut(8)) {
                d.copy_from_slice(&[s[0], s[2], s[4], s[6], s[1], s[3], s[5], s[7]]);
            }
        }
        Wire::Dop => {
            for (s, d) in src.chunks_exact(4).zip(out.chunks_exact_mut(6)) {
                d.copy_from_slice(&[s[2], s[0], *marker, s[3], s[1], *marker]);
                *marker = !*marker;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_dsd_and_dop_are_distinct_and_preserve_channel_bits() {
        let mut marker = 5;
        let mut raw = [0; 8];
        pack(Wire::Native, &[1, 2, 3, 4, 5, 6, 7, 8], &mut raw, &mut marker);
        assert_eq!(raw, [1, 3, 5, 7, 2, 4, 6, 8]);
        let mut dop = [0; 6];
        pack(Wire::Dop, &[1, 2, 3, 4], &mut dop, &mut marker);
        assert_eq!(dop, [3, 1, 5, 4, 2, 5]);
        pack(Wire::Dop, &[5, 6, 7, 8], &mut dop, &mut marker);
        assert_eq!(dop, [7, 5, 250, 8, 6, 250]);
        assert_eq!(marker, 5);
    }
    use crate::player::playback::output::OutputRequest;
    use crate::player::playback::tests::helpers::shape;

    #[test]
    fn native_usb_rejects_incompatible_sources_before_open() -> Result<()> {
        let stereo = shape(2, 96_000);
        let source = SourceFormat { bits: 24, float: false, lossy: false };
        assert_eq!(pcm(stereo, source)?, (2, DeviceFormat::S24Packed));
        assert_eq!(pcm(stereo, SourceFormat { bits: 16, ..source })?, (1, DeviceFormat::S16));
        for format in [
            SourceFormat { bits: 32, ..source },
            SourceFormat { float: true, ..source },
            SourceFormat { lossy: true, ..source },
            SourceFormat { bits: 0, ..source },
        ] {
            assert!(pcm(stereo, format).is_err());
        }
        assert!(pcm(shape(1, 48_000), source).is_err());
        assert!(pcm(shape(6, 48_000), source).is_err());
        assert!(OutputRequest::NativeUsb { shape: stereo, format: source }.direct());
        Ok(())
    }

    #[test]
    fn native_usb_preserves_pcm_little_endian_boundaries() {
        let mut data = Vec::new();
        encode::encode(
            &[-1.0, -1.0 / 32768.0, 0.0, 32767.0 / 32768.0],
            DeviceFormat::S16,
            &mut data,
        );
        assert_eq!(data, [0, 128, 255, 255, 0, 0, 255, 127]);
        encode::encode(
            &[-1.0, -1.0 / 8_388_608.0, 0.0, 8_388_607.0 / 8_388_608.0],
            DeviceFormat::S24Packed,
            &mut data,
        );
        assert_eq!(data, [0, 0, 128, 255, 255, 255, 0, 0, 0, 255, 255, 127]);
    }
}
