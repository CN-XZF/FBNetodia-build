//! Strict local DSF and uncompressed DSDIFF. Never expose one-bit data as PCM.
use super::audio::{AudioSource, ChannelCount, SampleRate, SeekError, SourceFormat, frames_in};
use std::fs::File;
use std::io::{Error, Read, Result, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    Native,
    Dop,
}
impl Wire {
    pub const fn bits(self) -> u32 {
        match self {
            Self::Native => 32,
            Self::Dop => 16,
        }
    }
    pub const fn valid_clock(self, hz: u32) -> bool {
        matches!(hz.checked_mul(self.bits()), Some(2_822_400 | 5_644_800 | 11_289_600))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub hz: u32,
    samples: u64,
    start: u64,
    planar: bool,
    reverse: bool,
}
impl Info {
    pub fn duration(self) -> Duration {
        let hz = u64::from(self.hz);
        Duration::from_secs(self.samples / hz)
            + Duration::from_nanos(self.samples % hz * 1_000_000_000 / hz)
    }
}
pub fn is_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("dsf") || s.eq_ignore_ascii_case("dff"))
}

fn check(valid: bool) -> Result<()> {
    if valid {
        Ok(())
    } else {
        Err(Error::other("Expected stereo DSD64/128/256 in DSF or uncompressed DFF"))
    }
}
fn bytes<const N: usize>(f: &mut File) -> Result<[u8; N]> {
    let mut b = [0; N];
    f.read_exact(&mut b)?;
    Ok(b)
}
fn le32(f: &mut File) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(f)?))
}
fn le64(f: &mut File) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes(f)?))
}
fn be64(f: &mut File) -> Result<u64> {
    Ok(u64::from_be_bytes(bytes(f)?))
}

pub fn probe(path: &Path) -> Result<Info> {
    parse(&mut File::open(path)?)
}
fn parse(f: &mut File) -> Result<Info> {
    let len = f.metadata()?.len();
    let info = match &bytes::<4>(f)? {
        b"DSD " => {
            check(le64(f)? == 28 && le64(f)? == len)?;
            let _tags = le64(f)?;
            check(
                bytes::<4>(f)? == *b"fmt "
                    && le64(f)? == 52
                    && le32(f)? == 1
                    && le32(f)? == 0
                    && le32(f)? == 2
                    && le32(f)? == 2,
            )?;
            let hz = le32(f)?;
            let bit_order = le32(f)?;
            let samples = le64(f)?;
            check(
                matches!(bit_order, 1 | 8)
                    && samples > 0
                    && samples.is_multiple_of(8)
                    && le32(f)? == 4096,
            )?;
            let _reserved = le32(f)?;
            check(bytes::<4>(f)? == *b"data")?;
            let size = le64(f)?;
            let start = f.stream_position()?;
            check(size == 12 + samples.div_ceil(32768) * 8192 && size - 12 <= len - start)?;
            Info { hz, samples, start, planar: true, reverse: bit_order == 1 }
        }
        b"FRM8" => dff(f, len)?,
        _ => return Err(Error::other("Missing DSF or DSDIFF header")),
    };
    check(matches!(info.hz, 2_822_400 | 5_644_800 | 11_289_600))?;
    Ok(info)
}

fn dff(f: &mut File, len: u64) -> Result<Info> {
    check(be64(f)? == len - 12 && bytes::<4>(f)? == *b"DSD ")?;
    let (mut hz, mut stereo, mut raw, mut data) = (0, false, false, None);
    // Flatten the single level of PROP/SND subchunks. Validate every enclosing
    // length before seeking, including the optional even-byte pad.
    let mut prop_end = None;
    let mut properties = false;
    for _ in 0..4096 {
        let pos = f.stream_position()?;
        if prop_end == Some(pos) {
            prop_end = None;
        }
        if pos == len {
            break;
        }
        let limit = prop_end.unwrap_or(len);
        check(limit.saturating_sub(pos) >= 12)?;
        let id = bytes::<4>(f)?;
        let size = be64(f)?;
        let start = f.stream_position()?;
        check(size <= limit - start && size % 2 <= limit - start - size)?;
        let end = start + size + size % 2;
        match (prop_end.is_some(), &id) {
            (false, b"PROP") => {
                check(!properties && size >= 4 && size % 2 == 0 && bytes::<4>(f)? == *b"SND ")?;
                properties = true;
                prop_end = Some(end);
                continue;
            }
            (true, b"FS  ") => {
                check(hz == 0 && size == 4)?;
                hz = u32::from_be_bytes(bytes(f)?);
            }
            (true, b"CHNL") => {
                check(
                    !stereo
                        && size == 10
                        && bytes::<2>(f)? == [0, 2]
                        && bytes::<8>(f)? == *b"SLFTSRGT",
                )?;
                stereo = true;
            }
            (true, b"CMPR") => {
                check(!raw && size >= 5 && bytes::<4>(f)? == *b"DSD ")?;
                raw = true;
            }
            (false, b"DSD ") => {
                check(data.is_none() && size > 0 && size % 2 == 0 && size <= u64::MAX / 4)?;
                data = Some((start, size * 4));
            }
            (_, b"DST ") => return Err(Error::other("DST compression unsupported")),
            _ => {}
        }
        f.seek(SeekFrom::Start(end))?;
    }
    check(f.stream_position()? == len && stereo && raw)?;
    let (start, samples) = data.ok_or_else(|| Error::other("Missing DFF data"))?;
    Ok(Info { hz, samples, start, planar: false, reverse: false })
}

const BLOCK: usize = 8192;
type Packet = Result<Vec<u8>>;
pub struct Source {
    info: Info,
    rate: SampleRate,
    rx: Receiver<Packet>,
    current: Vec<u8>,
    offset: usize,
    buffering: bool,
}

impl Source {
    pub fn open(path: &Path, wire: Wire, pos: Duration) -> Result<Self> {
        let mut f = File::open(path)?;
        let info = parse(&mut f)?;
        let rate =
            SampleRate::new(info.hz / wire.bits()).ok_or_else(|| Error::other("Zero clock"))?;
        let width = u64::from(wire.bits() / 4);
        let total = info.samples / 4;
        let at = frames_in(pos, rate).saturating_mul(width);
        check(at < total)?;
        let first = at / (BLOCK as u64) * (BLOCK as u64);
        f.seek(SeekFrom::Start(info.start + first))?;
        let (tx, rx) = mpsc::sync_channel(16);
        std::thread::Builder::new().name("dsd-read".into()).spawn(move || {
            let mut base = first;
            let mut input = [0; BLOCK];
            while base < total {
                let count = usize::try_from((total - base).min(BLOCK as u64)).unwrap_or(BLOCK);
                let len = if info.planar { BLOCK } else { count };
                if let Err(e) = f.read_exact(&mut input[..len]) {
                    let _ = tx.send(Err(e));
                    return;
                }
                let mut out = vec![0x69; count.next_multiple_of(wire.bits() as usize / 4)];
                if info.planar {
                    for (i, pair) in out[..count].chunks_exact_mut(2).enumerate() {
                        pair[0] = input[i];
                        pair[1] = input[4096 + i];
                        if info.reverse {
                            pair[0] = pair[0].reverse_bits();
                            pair[1] = pair[1].reverse_bits();
                        }
                    }
                } else {
                    out[..count].copy_from_slice(&input[..count]);
                }
                if tx.send(Ok(out)).is_err() {
                    return;
                }
                base += count as u64;
            }
            let _ = tx.send(Ok(Vec::new()));
        })?;
        let current = rx.recv().map_err(Error::other)??;
        Ok(Self {
            info,
            rate,
            rx,
            current,
            offset: usize::try_from(at - first).map_err(Error::other)?,
            buffering: false,
        })
    }
}
impl Iterator for Source {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        None
    }
}
impl AudioSource for Source {
    fn sample_rate(&self) -> SampleRate {
        self.rate
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(2).unwrap_or(ChannelCount::MIN)
    }
    fn format(&self) -> SourceFormat {
        SourceFormat::DSD
    }
    fn total_duration(&self) -> Option<Duration> {
        Some(self.info.duration())
    }
    fn dsp_engaged(&self) -> bool {
        false
    }
    fn is_buffering(&self) -> bool {
        self.buffering
    }
    fn try_seek(&mut self, _: Duration) -> std::result::Result<(), SeekError> {
        Err(SeekError::NotSupported { underlying_source: "reopen DSD reader on seek" })
    }
    fn read_dsd(&mut self, mut out: &mut [u8]) -> Result<usize> {
        self.buffering = false;
        let mut written = 0;
        while !out.is_empty() {
            if self.offset == self.current.len() {
                match self.rx.try_recv() {
                    Ok(next) => {
                        self.current = next?;
                        self.offset = 0;
                        if self.current.is_empty() {
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => {
                        self.buffering = true;
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        return Err(Error::other("DSD reader disconnected"));
                    }
                }
            }
            let n = out.len().min(self.current.len() - self.offset);
            out[..n].copy_from_slice(&self.current[self.offset..self.offset + n]);
            written += n;
            self.offset += n;
            out = &mut out[n..];
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn dsf(hz: u32, order: u32) -> Result<NamedTempFile> {
        let mut f = NamedTempFile::new()?;
        f.write_all(b"DSD ")?;
        for x in [28_u64, 92 + 8192, 0] {
            f.write_all(&x.to_le_bytes())?;
        }
        f.write_all(b"fmt ")?;
        f.write_all(&52_u64.to_le_bytes())?;
        for x in [1, 0, 2, 2, hz, order] {
            f.write_all(&x.to_le_bytes())?;
        }
        f.write_all(&64_u64.to_le_bytes())?;
        f.write_all(&4096_u32.to_le_bytes())?;
        f.write_all(&[0; 4])?;
        f.write_all(b"data")?;
        f.write_all(&8204_u64.to_le_bytes())?;
        for x in [1, 2] {
            let mut channel = [0; 4096];
            channel[..8].copy_from_slice(&[x, 3, 4, 5, 6, 7, 8, 9]);
            f.write_all(&channel)?;
        }
        Ok(f)
    }

    #[test]
    fn dsd_clocks_and_byte_order() -> Result<()> {
        for (n, hz) in [(64, 2_822_400), (128, 5_644_800), (256, 11_289_600)] {
            let f = dsf(hz, 1)?;
            for wire in [Wire::Native, Wire::Dop] {
                let mut src = Source::open(f.path(), wire, Duration::ZERO)?;
                assert_eq!(src.sample_rate().get() * wire.bits(), 44_100 * n);
                assert!(wire.valid_clock(src.sample_rate().get()));
                assert_eq!(src.next(), None);
                let mut sample = [0; 8];
                assert_eq!(src.read_dsd(&mut sample)?, 8);
                assert_eq!(sample, [128, 64, 192, 192, 32, 32, 160, 160]);
            }
        }
        let f = dsf(2_822_400, 8)?;
        let mut src = Source::open(f.path(), Wire::Native, Duration::from_micros(12))?;
        let mut sample = [0; 8];
        assert_eq!(src.read_dsd(&mut sample)?, 8);
        assert_eq!(sample, [6, 6, 7, 7, 8, 8, 9, 9]);
        assert!(Source::open(f.path(), Wire::Dop, Duration::from_secs(1)).is_err());
        assert!(probe(dsf(22_579_200, 1)?.path()).is_err());
        assert!(probe(dsf(2_822_400, 4)?.path()).is_err());
        Ok(())
    }

    fn chunk(name: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = name.to_vec();
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        out.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            out.push(0);
        }
        out
    }
    #[test]
    fn dsdiff_stereo_passthrough_refuses_dst_and_truncated_data() -> Result<()> {
        for compression in [b"DSD ", b"DST "] {
            let mut props = b"SND ".to_vec();
            props.extend(chunk(*b"FS  ", &2_822_400_u32.to_be_bytes()));
            props.extend(chunk(*b"CHNL", b"\x00\x02SLFTSRGT"));
            let mut typ = compression.to_vec();
            typ.push(0);
            props.extend(chunk(*b"CMPR", &typ));
            let mut body = b"DSD ".to_vec();
            body.extend(chunk(*b"PROP", &props));
            body.extend(chunk(*b"DSD ", &[1, 2, 3, 4, 5, 6, 7, 8]));
            let mut f = NamedTempFile::new()?;
            f.write_all(&chunk(*b"FRM8", &body))?;
            if compression == b"DST " {
                assert!(probe(f.path()).is_err());
                continue;
            }
            let mut src = Source::open(f.path(), Wire::Native, Duration::ZERO)?;
            let mut sample = [0; 8];
            assert_eq!(src.read_dsd(&mut sample)?, 8);
            assert_eq!(sample, [1, 2, 3, 4, 5, 6, 7, 8]);
            f.as_file().set_len(36)?;
            assert!(probe(f.path()).is_err());
        }
        Ok(())
    }
}
