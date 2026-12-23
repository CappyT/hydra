//! FFmpeg and dav1d.

use std::io::{self, Read, Write};

use ffmpeg_next as ff;

use crate::wire::{FRAME, Header, IMAGE, INFO, PROFILE, SOUND};

type Outcome = Result<(), String>;

const MAX_IMAGE: u32 = 256 << 20;
/// Samples per channel in one record.
const SOUND_CHUNK: usize = 1 << 14;
/// Room of a resampled buffer beyond its share of the input.
const ROOM: usize = 1024;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn send(out: &mut impl Write, header: Header, parts: &[&[u8]]) -> Outcome {
    out.write_all(&header.encode()).map_err(text)?;
    for part in parts {
        out.write_all(part).map_err(text)?;
    }
    out.flush().map_err(text)
}

/// Pictures until the end of the input: a length and the file of each.
pub fn images() -> Outcome {
    let (mut input, mut out) = (io::stdin().lock(), io::stdout().lock());
    loop {
        let mut len = [0; 4];
        if input.read_exact(&mut len).is_err() {
            return Ok(());
        }
        let len = u32::from_le_bytes(len);
        if len > MAX_IMAGE {
            return Err("the picture is too large".into());
        }
        let mut bytes = vec![0; len as usize];
        input.read_exact(&mut bytes).map_err(text)?;
        let decoded = crate::avif::decode(&bytes).ok_or("the picture cannot be decoded")?;
        let pixels = decoded.image.as_raw();
        let picture = Header {
            kind: IMAGE,
            width: decoded.image.width(),
            height: decoded.image.height(),
            len: pixels.len() as u32,
            ..Header::default()
        };
        send(&mut out, picture, &[pixels])?;
        let profile = decoded.icc.unwrap_or_default();
        let header = Header {
            kind: PROFILE,
            len: profile.len() as u32,
            ..Header::default()
        };
        send(&mut out, header, &[&profile])?;
    }
}

/// Opens the standard input: a file that can seek, or a stream.
fn open(source: &str) -> Result<ff::format::context::Input, String> {
    ff::init().map_err(text)?;
    ff::log::set_level(ff::log::Level::Quiet);
    let mut options = ff::Dictionary::new();
    // a container can name other files
    options.set("protocol_whitelist", "fd,pipe");
    let url = match source {
        "file" => "fd:",
        _ => "pipe:0",
    };
    ff::format::input_with_dictionary(&url, options).map_err(text)
}

fn rewind() -> Outcome {
    // SAFETY: plain system call on the standard input.
    match unsafe { libc::lseek(0, 0, libc::SEEK_SET) } {
        0 => Ok(()),
        _ => Err("the input cannot be read again".into()),
    }
}

fn seconds(time: Option<i64>, base: ff::Rational) -> Option<f64> {
    (base.denominator() != 0)
        .then(|| time.map(|time| time as f64 * f64::from(base.0) / f64::from(base.1)))?
}

/// The size of the output: inside the box, with the same proportions, never
/// larger than the picture.
fn fit(width: u32, height: u32, limits: (u32, u32)) -> (u32, u32) {
    let (width, height) = (width.max(1), height.max(1));
    let scale = (f64::from(limits.0) / f64::from(width))
        .min(f64::from(limits.1) / f64::from(height))
        .min(1.0);
    let side =
        |side: u32, limit: u32| ((f64::from(side) * scale).round() as u32).clamp(1, limit.max(1));
    (side(width, limits.0), side(height, limits.1))
}

/// Skips to `start` seconds in a file. A stream begins at the right segment.
fn skip_to(input: &mut ff::format::context::Input, source: &str, start: f64) {
    if source == "file" && start > 0.0 {
        let base = input.start_time_offset();
        let target = (start * f64::from(ff::ffi::AV_TIME_BASE)) as i64 + base;
        let _ = input.seek(target, ..target);
    }
}

trait StartTime {
    fn start_time_offset(&self) -> i64;
}

impl StartTime for ff::format::context::Input {
    fn start_time_offset(&self) -> i64 {
        // SAFETY: reads a field of the open context.
        match unsafe { (*self.as_ptr()).start_time } {
            ff::ffi::AV_NOPTS_VALUE => 0,
            time => time,
        }
    }
}

pub fn video(source: &str, limits: (u32, u32), start: f64, repeat: bool, thin: bool) -> Outcome {
    let mut out = io::BufWriter::with_capacity(1 << 20, io::stdout().lock());
    // time of the current pass of a repeated clip
    let mut offset = 0.0;
    let mut first_pass = true;
    loop {
        let mut input = open(source)?;
        skip_to(&mut input, source, start);
        let zero = input.start_time_offset() as f64 / f64::from(ff::ffi::AV_TIME_BASE);
        let duration = (input.duration() as f64 / f64::from(ff::ffi::AV_TIME_BASE)).max(0.0);
        let stream = input
            .streams()
            .best(ff::media::Type::Video)
            .ok_or("no video stream")?;
        let (index, base, rate) = (stream.index(), stream.time_base(), stream.avg_frame_rate());
        let rate = match rate.numerator() > 0 && rate.denominator() > 0 {
            true => f64::from(rate.numerator()) / f64::from(rate.denominator()),
            false => 30.0,
        };
        let mut context =
            ff::codec::context::Context::from_parameters(stream.parameters()).map_err(text)?;
        context.set_threading(ff::codec::threading::Config {
            // the default is no threads at all
            kind: ff::codec::threading::Type::Frame,
            count: std::thread::available_parallelism().map_or(2, |n| n.get().min(8)),
            ..Default::default()
        });
        let mut decoder = context.decoder().video().map_err(text)?;
        if thin {
            decoder.skip_frame(ff::Discard::NonReference);
        }
        if first_pass {
            let info = Header {
                kind: INFO,
                width: decoder.width(),
                height: decoder.height(),
                time: duration,
                rate,
                ..Header::default()
            };
            send(&mut out, info, &[])?;
        }
        first_pass = false;

        let mut origin = (source == "file").then_some(zero);
        let mut last = 0.0;
        let mut count = 0_u64;
        let mut scaler: Option<(ff::format::Pixel, u32, u32, ff::software::scaling::Context)> =
            None;
        let mut decoded = ff::frame::Video::empty();
        let mut drain = |decoder: &mut ff::decoder::Video| -> Outcome {
            while decoder.receive_frame(&mut decoded).is_ok() {
                let time = seconds(decoded.timestamp().or(decoded.pts()), base)
                    .unwrap_or(count as f64 / rate);
                count += 1;
                let time = time - *origin.get_or_insert(time);
                if !repeat && time + 1e-3 < start {
                    continue;
                }
                last = time;
                let (width, height) = (decoded.width(), decoded.height());
                let (w, h) = fit(width, height, limits);
                let known = scaler
                    .as_ref()
                    .is_some_and(|(f, a, b, _)| (*f, *a, *b) == (decoded.format(), width, height));
                if !known {
                    let context = ff::software::scaling::Context::get(
                        decoded.format(),
                        width,
                        height,
                        ff::format::Pixel::BGRA,
                        w,
                        h,
                        ff::software::scaling::Flags::BILINEAR,
                    );
                    scaler = Some((decoded.format(), width, height, context.map_err(text)?));
                }
                let mut picture = ff::frame::Video::empty();
                if let Some((.., scaler)) = &mut scaler {
                    scaler.run(&decoded, &mut picture).map_err(text)?;
                }
                let (row, stride) = (w as usize * 4, picture.stride(0));
                let data = picture.data(0);
                let rows: Vec<&[u8]> = (0..h as usize)
                    .map(|y| &data[y * stride..y * stride + row])
                    .collect();
                let header = Header {
                    kind: FRAME,
                    width: w,
                    height: h,
                    len: (row * h as usize) as u32,
                    time: offset + time,
                    rate,
                };
                send(&mut out, header, &rows)?;
            }
            Ok(())
        };
        for (stream, packet) in input.packets() {
            if stream.index() == index && decoder.send_packet(&packet).is_ok() {
                drain(&mut decoder)?;
            }
        }
        let _ = decoder.send_eof();
        drain(&mut decoder)?;
        if count == 0 {
            return Err("no frames".into());
        }
        if !repeat {
            return Ok(());
        }
        offset += last + 1.0 / rate;
        drop(input);
        rewind()?;
    }
}

pub fn sound(source: &str, rate: u32, start: f64) -> Outcome {
    let mut out = io::BufWriter::with_capacity(1 << 18, io::stdout().lock());
    let mut input = open(source)?;
    skip_to(&mut input, source, start);
    let zero = input.start_time_offset() as f64 / f64::from(ff::ffi::AV_TIME_BASE);
    let stream = input
        .streams()
        .best(ff::media::Type::Audio)
        .ok_or("no audio stream")?;
    let (index, base) = (stream.index(), stream.time_base());
    let mut decoder = ff::codec::context::Context::from_parameters(stream.parameters())
        .map_err(text)?
        .decoder()
        .audio()
        .map_err(text)?;
    let packed = ff::format::Sample::F32(ff::format::sample::Type::Packed);
    let layout = ff::ChannelLayout::STEREO;
    // a plain WAV gives the number of its channels and not their places, and
    // the resampler refuses that
    let places = ff::ChannelLayout::default(i32::from(decoder.channels()));
    let mut resampler = ff::software::resampling::Context::get(
        decoder.format(),
        places,
        decoder.rate(),
        packed,
        layout,
        rate,
    )
    .map_err(text)?;

    let mut origin = (source == "file").then_some(zero);
    let mut position: Option<f64> = None;
    let mut write = |frame: &ff::frame::Audio, time: Option<f64>| -> Outcome {
        let time = time.map(|time| time - *origin.get_or_insert(time));
        let mut at = time.or(position).unwrap_or(0.0);
        let bytes = &frame.data(0)[..frame.samples() * 8];
        for chunk in bytes.chunks(SOUND_CHUNK * 8) {
            let samples = chunk.len() / 8;
            let length = samples as f64 / f64::from(rate);
            if at + length > start {
                let header = Header {
                    kind: SOUND,
                    width: 2,
                    height: samples as u32,
                    len: chunk.len() as u32,
                    time: at,
                    rate: f64::from(rate),
                };
                send(&mut out, header, &[chunk])?;
            }
            at += length;
        }
        position = Some(at);
        Ok(())
    };
    let mut decoded = ff::frame::Audio::empty();
    let mut drain = |decoder: &mut ff::decoder::Audio,
                     resampler: &mut ff::software::resampling::Context|
     -> Outcome {
        while decoder.receive_frame(&mut decoded).is_ok() {
            decoded.set_channel_layout(places);
            // a new buffer each time: a reused one keeps the size of the first
            // frame, which the delay of an MP3 encoder leaves almost empty
            let room = decoded.samples() as u64 * u64::from(rate)
                / u64::from(decoded.rate().max(1))
                + ROOM as u64;
            let mut resampled = ff::frame::Audio::new(packed, room as usize, layout);
            resampler.run(&decoded, &mut resampled).map_err(text)?;
            let time = seconds(decoded.timestamp().or(decoded.pts()), base);
            write(&resampled, time)?;
        }
        Ok(())
    };
    for (stream, packet) in input.packets() {
        if stream.index() == index && decoder.send_packet(&packet).is_ok() {
            drain(&mut decoder, &mut resampler)?;
        }
    }
    let _ = decoder.send_eof();
    drain(&mut decoder, &mut resampler)?;
    loop {
        let mut rest = ff::frame::Audio::new(packed, ROOM, layout);
        if resampler.flush(&mut rest).is_err() || rest.samples() == 0 {
            return Ok(());
        }
        write(&rest, None)?;
    }
}
