//! Windows ASIO playback. A single STA owns the driver until all callbacks have stopped.
//! Request the source clock before reading buffer sizes. Only the driver readback sizes the mixer.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use maolan_asio::{Driver, SampleType, StreamConfig, stream::event};
use netodia_audio::player::source::audio::{ChannelCount, SampleRate, Shape};

use netodia_core::error::{AppError, describe};

use super::{AsioFormat, Feed, Negotiated, OutputDevice, OutputFormat};

pub(super) fn devices() -> Vec<OutputDevice> {
    maolan_asio::drivers()
        .unwrap_or_else(|error| {
            log::warn!("Cannot list ASIO drivers: {}", describe(&error));
            Vec::new()
        })
        .into_iter()
        .map(|driver| OutputDevice { id: driver.name.clone(), name: driver.name })
        .collect()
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
            // The next open may need the very same driver and callback slot.
            let _ = worker.join();
        }
    }
}

pub(super) fn open(driver: &str, rate: SampleRate, feed: &Feed) -> Result<Session, AppError> {
    let (stop, done) = mpsc::sync_channel(1);
    let (ready, answer) = mpsc::sync_channel(1);
    let driver = driver.to_owned();
    let feed = feed.clone();
    let worker = thread::Builder::new()
        .name("asio-out".into())
        .spawn(move || {
            if let Err(error) = run(&driver, rate, &feed, &ready, &done) {
                let _ = ready.send(Err(AppError::io("Failed to start ASIO playback", error)));
            }
        })
        .map_err(|e| AppError::io("Failed to start the ASIO thread", e))?;
    match answer
        .recv()
        .unwrap_or_else(|e| Err(AppError::io("ASIO thread exited before startup", e)))
    {
        Ok(negotiated) => Ok(Session { stop, worker: Some(worker), negotiated }),
        Err(reason) => {
            let _ = worker.join();
            Err(reason)
        }
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;

fn run(
    name: &str,
    rate: SampleRate,
    feed: &Feed,
    ready: &SyncSender<Result<Negotiated, AppError>>,
    stop: &Receiver<()>,
) -> Result<(), Error> {
    let info = maolan_asio::drivers()?
        .into_iter()
        .find(|d| d.name == name)
        .ok_or("ASIO driver missing")?;
    let com = maolan_asio::com::initialize().map_err(windows::core::Error::from_hresult)?;
    let mut driver = Driver::open(&info, &com)?;
    let actual = driver.follow_sample_rate(f64::from(rate.get()))?;
    let (shape, config) = configuration(&driver, actual)?;
    if shape.rate != rate {
        log::info!("ASIO {name}: requested {rate} Hz, resampling to {} Hz", shape.rate);
    }
    let mut format = sample_format(driver.channel_info(0, false)?.sample_type);
    if config.num_outputs == 2
        && sample_format(driver.channel_info(1, false)?.sample_type) != format
    {
        format = AsioFormat::Mixed;
    }
    let mut samples = vec![0.0; config.buffer_size * config.num_outputs];
    let callback = feed.clone();
    let mut stream = driver.stream(&config, move |mut ctx| {
        let channels = ctx.num_outputs();
        let Some(block) = samples.get_mut(..ctx.frames() * channels) else {
            for ch in 0..channels {
                ctx.output(ch).fill(0.0);
            }
            callback.health.report_device_lost();
            return;
        };
        callback.fill(block);
        for ch in 0..channels {
            copy_channel(block, channels, ch, ctx.output(ch));
        }
    })?;
    let period = u32::try_from(stream.buffer_size)?;
    feed.pull.lock().reshape(shape);
    feed.report_lead(Duration::from_secs_f64(2.0 * f64::from(period) / config.sample_rate));
    let previous = feed.health.blocks();
    stream.start()?;
    let start = Instant::now();
    while feed.health.blocks() == previous {
        if start.elapsed() > Duration::from_secs(2) {
            return Err("ASIO driver did not start delivering buffers".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    // Some drivers finalize the clock only when streaming starts.
    if (stream.driver_sample_rate()? - config.sample_rate).abs() > f64::EPSILON {
        return Err("ASIO clock changed during startup".into());
    }
    let negotiated = Negotiated {
        device_name: Some(name.to_owned()),
        shape,
        channel_mask: None,
        format: OutputFormat::Asio(format),
        fallback: None,
        hardware_volume: false,
        device_level: None,
        offered: None,
        requested_period: None,
        period: Some(period),
    };
    if ready.send(Ok(negotiated)).is_ok() {
        while let Err(mpsc::RecvTimeoutError::Timeout) =
            stop.recv_timeout(Duration::from_millis(100))
        {
            let flags = stream.take_events();
            if flags & event::OVERLOAD != 0 {
                feed.health.record_xrun();
            }
            let reset =
                event::RESET_REQUESTED | event::BUFFER_SIZE_CHANGED | event::RESYNC_REQUESTED;
            if flags & reset != 0
                || (flags & event::SAMPLE_RATE_CHANGED != 0
                    && (stream.current_sample_rate() - config.sample_rate).abs() >= 0.5)
            {
                feed.health.report_device_lost();
                break;
            }
        }
    }
    Ok(())
}

fn configuration(driver: &Driver, hz: f64) -> Result<(Shape, StreamConfig), Error> {
    let outputs = driver.channels()?.1.min(2);
    let channels = ChannelCount::new(u16::try_from(outputs)?).ok_or("No ASIO outputs")?;
    if !(8000.0..=1_536_000.0).contains(&hz) || hz.fract().abs() > f64::EPSILON {
        return Err("Invalid ASIO sample rate".into());
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked integral rate in range"
    )]
    let rate = SampleRate::new(hz as u32).ok_or("No ASIO clock")?;
    let sizes = driver.buffer_sizes()?;
    if !(1..=65_536).contains(&sizes.preferred)
        || !(sizes.min..=sizes.max).contains(&sizes.preferred)
    {
        return Err("Invalid ASIO buffer size".into());
    }
    Ok((
        Shape { channels, rate },
        StreamConfig {
            sample_rate: hz,
            buffer_size: usize::try_from(sizes.preferred)?,
            num_inputs: 0,
            num_outputs: usize::from(channels.get()),
        },
    ))
}

fn sample_format(format: SampleType) -> AsioFormat {
    let (bits, container) = match format {
        SampleType::Int16Lsb => (16, 16),
        SampleType::Int24Lsb => (24, 24),
        SampleType::Int32Lsb => (32, 32),
        SampleType::Int32Lsb16 => (16, 32),
        SampleType::Int32Lsb18 => (18, 32),
        SampleType::Int32Lsb20 => (20, 32),
        SampleType::Int32Lsb24 => (24, 32),
        SampleType::Float32Lsb => return AsioFormat::Float32,
        _ => return AsioFormat::Mixed,
    };
    AsioFormat::Pcm { bits, container }
}

fn copy_channel(block: &[f32], channels: usize, ch: usize, dst: &mut [f32]) {
    for (frame, sample) in block.chunks_exact(channels).zip(dst) {
        *sample = frame[ch];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asio_boot_requires_no_default_endpoint_or_driver() {
        let health = std::sync::Arc::default();
        let output = super::super::AudioOutput::parked_for_asio(2, health);
        assert!(output.is_parked());
        assert!(output.negotiated().is_none());
    }

    #[test]
    fn channel_order_and_mono_are_preserved() {
        let data = [0.25, -0.5, 0.75, -1.0];
        let mut out = [0.0; 2];
        for (channels, channel, expected) in
            [(2, 0, [0.25, 0.75]), (2, 1, [-0.5, -1.0]), (1, 0, [0.25, -0.5])]
        {
            copy_channel(&data, channels, channel, &mut out);
            assert_eq!(out.map(f32::to_bits), expected.map(f32::to_bits));
        }
    }
}
