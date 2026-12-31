//! A dedicated UAC2 worker; no Windows audio endpoint or shared recovery.
mod profile;
mod transport;

use super::{
    Feed, Negotiated, OutputFormat,
    encode::{self, DeviceFormat},
    mmcss,
};
use netodia_audio::player::source::audio::{Shape, SourceFormat};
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
    format: DeviceFormat,
    feed: &Feed,
    ready: &SyncSender<Result<Negotiated>>,
    stop: &Receiver<()>,
) -> Result<()> {
    let device = Device::open()?;
    let hz = shape.rate.get();
    configure(&device, hz, alt)?;
    let mut clock = Clock::new(hz, 2 * format.bytes_per_sample() as u64);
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
        data.resize(frames * 2 * format.bytes_per_sample(), 0);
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
            let samples = &mut block[..2 * frames];
            feed.fill(samples);
            encode::encode(samples, format, &mut data);
            out.output(&sizes, &data)?;
            if first {
                let negotiated = Negotiated {
                    device_name: Some("TANCHJIM SPACE PRO AT · Native USB".to_owned()),
                    shape,
                    channel_mask: Some(3),
                    format: OutputFormat::NativeUsb(format),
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

#[cfg(test)]
mod tests {
    use super::*;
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
