//! Video playback on Linux, with the interface of upstream's `video` module.
//!
//! A control thread downloads and starts one decoder for the picture and one for
//! the sound. A seek or a change of quality ends them and starts new ones, so
//! the decoder never sends a request to the launcher.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hydra_sandbox::registry::Running;

use super::hls::{self, Media, Source};
use super::wire::{FRAME, INFO, SOUND};
use super::{Helper, Input, Limits, Video, picture, start_sound, start_video};

/// Decoded frames ahead of the one on screen.
const MAX_FRAMES: usize = 4;
/// A video of a high frame rate queues more, until the queue has this length.
const MIN_AHEAD_SECONDS: f64 = 0.075;
const MAX_FAST_FRAMES: usize = 20;
const SOUND_AHEAD_SECONDS: f64 = 1.0;
/// Sound this far from the clock is dropped (late) or held back (early).
const SYNC_TOLERANCE: f64 = 0.06;
/// Segments that wait for the decoder.
const SEGMENTS_AHEAD: usize = 3;
const FULL_SIZE: Limits = Limits {
    width: 3840,
    height: 2160,
};
const POLL: Duration = Duration::from_millis(5);

pub struct Frame {
    pub pts: f64,
    generation: u64,
    pub picture: Picture,
}

/// A decoded frame, BGRA and opaque.
#[derive(Clone)]
pub enum Picture {
    Pixels(image::RgbaImage),
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        let Picture::Pixels(pixels) = self;
        pixels.dimensions()
    }
}

/// Advances only while the video plays and is not stalled.
#[derive(Default)]
struct Clock {
    pts: f64,
    since: Option<Instant>,
}

impl Clock {
    fn now(&self) -> f64 {
        self.pts
            + self
                .since
                .map_or(0.0, |since| since.elapsed().as_secs_f64())
    }

    fn stop(&mut self) {
        self.pts = self.now();
        self.since = None;
    }

    fn start(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    fn set(&mut self, pts: f64) {
        self.pts = pts;
        self.since = self.since.map(|_| Instant::now());
    }
}

#[derive(Default)]
struct SoundQueue {
    /// Interleaved stereo.
    samples: VecDeque<f32>,
    /// Time of the first sample.
    front: f64,
    generation: u64,
}

struct Shared {
    frames: Mutex<VecDeque<Frame>>,
    sound: Mutex<SoundQueue>,
    clock: Mutex<Clock>,
    generation: AtomicU64,
    stop: AtomicBool,
    /// Generation whose stream reached its end (`u64::MAX`: none).
    eof: AtomicU64,
    duration: Mutex<f64>,
    buffered_to: Mutex<f64>,
    active_height: AtomicU32,
    /// f32 bits.
    volume: AtomicU32,
    /// Samples per second of the output, 0 without one.
    rate: u32,
    failed: AtomicBool,
    levels: Mutex<Vec<u32>>,
    /// The box that the frames are drawn in: width << 32 | height, 0 = any.
    fit: AtomicU64,
    /// The width of the frames that the decoder makes now.
    frame_width: AtomicU32,
    thin: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn new(rate: u32, volume: f32, thin: bool) -> Shared {
        Shared {
            frames: Mutex::default(),
            sound: Mutex::default(),
            clock: Mutex::default(),
            generation: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            eof: AtomicU64::new(u64::MAX),
            duration: Mutex::default(),
            buffered_to: Mutex::default(),
            active_height: AtomicU32::new(0),
            volume: AtomicU32::new(volume.to_bits()),
            rate,
            failed: AtomicBool::new(false),
            levels: Mutex::default(),
            fit: AtomicU64::new(0),
            frame_width: AtomicU32::new(0),
            thin,
        }
    }

    fn is_current(&self, generation: u64) -> bool {
        !self.stop.load(Ordering::SeqCst) && self.generation.load(Ordering::SeqCst) == generation
    }

    fn limits(&self) -> Limits {
        let fit = self.fit.load(Ordering::Relaxed);
        match ((fit >> 32) as u32, fit as u32) {
            (0, _) | (_, 0) => FULL_SIZE,
            (width, height) => Limits {
                width: width.min(FULL_SIZE.width),
                height: height.min(FULL_SIZE.height),
            },
        }
    }

    fn picture_queue_is_full(&self) -> bool {
        let frames = lock(&self.frames);
        match (frames.front(), frames.back()) {
            _ if frames.len() < MAX_FRAMES => false,
            _ if frames.len() >= MAX_FAST_FRAMES => true,
            (Some(first), Some(last)) => last.pts - first.pts >= MIN_AHEAD_SECONDS,
            _ => true,
        }
    }

    /// Drops the samples that the clock has passed, and tells whether enough
    /// others wait.
    fn sound_queue_is_full(&self) -> bool {
        let now = lock(&self.clock).now();
        let mut queue = lock(&self.sound);
        queue.drop_late(now, self.rate);
        let length = queue.samples.len() as f64 / 2.0 / f64::from(self.rate.max(1));
        // whatever times the decoder gives, the memory has a limit
        let limit = (SOUND_AHEAD_SECONDS * 3.0 * f64::from(self.rate.max(1))) as usize * 2;
        queue.samples.len() >= limit
            || !queue.samples.is_empty() && queue.front + length - now >= SOUND_AHEAD_SECONDS
    }
}

impl SoundQueue {
    fn drop_late(&mut self, now: f64, rate: u32) {
        if self.front < now - SYNC_TOLERANCE {
            let behind = ((now - self.front) * f64::from(rate)) as usize * 2;
            let late = behind.min(self.samples.len());
            self.samples.drain(..late);
            self.front += late as f64 / 2.0 / f64::from(rate.max(1));
        }
    }
}

enum Command {
    Seek(f64),
    Quality(u32),
    /// The box changed: the same place at another size.
    Refit(f64),
}

/// One open video. Dropping it ends the decoders and the sound.
pub struct Session {
    pub index: i32,
    shared: Arc<Shared>,
    commands: Sender<Command>,
    _output: Option<cpal::Stream>,
    playing: bool,
    stalled: bool,
    needs_first_frame: bool,
    seek_target: f64,
}

pub struct Status {
    pub time: f64,
    pub duration: f64,
    pub buffered_to: f64,
    pub waiting: bool,
    pub ended: bool,
    pub active_height: u32,
    pub frame: Option<Picture>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

impl Session {
    /// `quality`: 0 = automatic (by `auto_height`), else a rendition height.
    pub fn open(index: i32, url: String, quality: u32, auto_height: u32, volume: f32) -> Session {
        Self::start(index, url, quality, auto_height, volume, true, false)
    }

    /// Without sound. `thin` decodes only the reference frames.
    pub fn open_silent(url: String, thin: bool) -> Session {
        Self::start(0, url, 0, 0, 0.0, false, thin)
    }

    pub fn thinned(&self) -> bool {
        self.shared.thin
    }

    fn start(
        index: i32,
        url: String,
        quality: u32,
        auto_height: u32,
        volume: f32,
        sound: bool,
        thin: bool,
    ) -> Session {
        let output = sound
            .then(|| {
                let device = cpal::default_host().default_output_device()?;
                let config = device.default_output_config().ok()?;
                Some((device, config))
            })
            .flatten();
        let rate = output
            .as_ref()
            .map_or(0, |(_, config)| config.sample_rate());
        let shared = Arc::new(Shared::new(rate, volume, thin));
        let output =
            output.and_then(|(device, config)| play_sound(&device, &config.into(), &shared));

        let (commands, received) = mpsc::channel();
        let control = shared.clone();
        spawn("video-control", move || {
            let wanted = if quality == 0 { auto_height } else { quality };
            if let Err(error) = control_loop(&url, &control, &received, wanted, auto_height) {
                log::info!("video: {error}");
                control.failed.store(true, Ordering::SeqCst);
            }
        });
        Session {
            index,
            shared,
            commands,
            _output: output,
            playing: false,
            stalled: true,
            needs_first_frame: true,
            seek_target: 0.0,
        }
    }

    pub fn play(&mut self) {
        self.playing = true;
        if !self.stalled {
            lock(&self.shared.clock).start();
        }
    }

    pub fn pause(&mut self) {
        self.playing = false;
        lock(&self.shared.clock).stop();
    }

    pub fn seek(&mut self, seconds: f64) {
        let duration = *lock(&self.shared.duration);
        let target = match duration > 0.0 {
            true => seconds.clamp(0.0, (duration - 0.1).max(0.0)),
            false => seconds.max(0.0),
        };
        self.reposition(target);
        let _ = self.commands.send(Command::Seek(target));
    }

    pub fn set_quality(&mut self, height: u32) {
        let now = lock(&self.shared.clock).now();
        self.reposition(now);
        let _ = self.commands.send(Command::Quality(height));
    }

    pub fn decoder(&self) -> String {
        "software, isolated".into()
    }

    /// The heights of the renditions, the largest first. Empty for a file.
    pub fn levels(&self) -> Vec<u32> {
        lock(&self.shared.levels).clone()
    }

    /// The largest box that the frames are drawn in, in device pixels. (0, 0):
    /// full size. A large change starts the decoder again at the new size.
    pub fn set_fit(&self, width: u32, height: u32) {
        let packed = (u64::from(width) << 32) | u64::from(height);
        let new = u64::from(width);
        let old = match self.shared.fit.swap(packed, Ordering::Relaxed) >> 32 {
            // The box is not known before the first frame is on the screen, so
            // the first decoder makes full pictures. They cannot get larger.
            0 => u64::from(self.shared.frame_width.load(Ordering::Relaxed)).max(new),
            old => old,
        };
        if old != 0 && new != 0 && (new * 4 > old * 5 || new * 2 < old) {
            let now = lock(&self.shared.clock).now();
            let _ = self.commands.send(Command::Refit(now));
        }
    }

    pub fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0).to_bits();
        self.shared.volume.store(volume, Ordering::Relaxed);
    }

    fn reposition(&mut self, target: f64) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        lock(&self.shared.frames).clear();
        let mut clock = lock(&self.shared.clock);
        clock.stop();
        clock.set(target);
        self.stalled = true;
        self.needs_first_frame = true;
        self.seek_target = target;
    }

    /// Called from a timer of the interface: the frame that is due, and the
    /// state.
    pub fn tick(&mut self) -> Status {
        let shared = &self.shared;
        let generation = shared.generation.load(Ordering::SeqCst);
        let eof = shared.eof.load(Ordering::SeqCst) == generation;
        let mut frames = lock(&shared.frames);
        frames.retain(|frame| frame.generation == generation);

        // the clock stands still while the queue is empty
        if self.playing {
            if !self.stalled && frames.is_empty() && !eof {
                self.stalled = true;
                lock(&shared.clock).stop();
            } else if self.stalled
                && (frames.len() >= 3 || (eof && (!frames.is_empty() || !self.needs_first_frame)))
            {
                self.stalled = false;
                lock(&shared.clock).start();
            }
        } else if self.stalled && !frames.is_empty() {
            self.stalled = false;
        }

        let mut shown = None;
        if self.needs_first_frame {
            // at once after an open or a seek, also while paused
            if let Some(first) = frames.pop_front() {
                lock(&shared.clock).set(first.pts.max(self.seek_target));
                shown = Some(first.picture);
                self.needs_first_frame = false;
            }
        } else {
            let now = lock(&shared.clock).now();
            while frames.front().is_some_and(|frame| frame.pts <= now) {
                shown = frames.pop_front().map(|frame| frame.picture);
            }
        }
        let drained = eof && frames.is_empty();
        drop(frames);

        let duration = *lock(&shared.duration);
        let time = lock(&shared.clock).now();
        let ended =
            drained && (self.needs_first_frame || duration <= 0.0 || time >= duration - 0.25);
        if ended {
            self.needs_first_frame = false;
            lock(&shared.clock).stop();
        }
        let failed = shared.failed.load(Ordering::SeqCst);
        Status {
            time: if duration > 0.0 {
                time.min(duration)
            } else {
                time
            },
            duration,
            buffered_to: *lock(&shared.buffered_to),
            waiting: !failed
                && ((self.playing && self.stalled && !ended)
                    || (self.needs_first_frame && !drained)),
            ended,
            active_height: shared.active_height.load(Ordering::Relaxed),
            frame: shown,
        }
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().name(name.into()).spawn(work);
    if let Err(error) = thread {
        log::error!("{name}: {error}");
    }
}

fn play_sound(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: &Arc<Shared>,
) -> Option<cpal::Stream> {
    let channels = usize::from(config.channels.max(1));
    let shared = shared.clone();
    let stream = device.build_output_stream(
        *config,
        move |out: &mut [f32], _| {
            out.fill(0.0);
            let now = {
                let clock = lock(&shared.clock);
                if clock.since.is_none() {
                    return;
                }
                clock.now()
            };
            let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed));
            let mut queue = lock(&shared.sound);
            if queue.generation != shared.generation.load(Ordering::SeqCst) {
                return;
            }
            queue.drop_late(now, shared.rate);
            if queue.front > now + SYNC_TOLERANCE {
                return;
            }
            let mut played = 0;
            for frame in out.chunks_exact_mut(channels) {
                let (Some(left), Some(right)) =
                    (queue.samples.pop_front(), queue.samples.pop_front())
                else {
                    break;
                };
                played += 1;
                match frame {
                    [mono] => *mono = (left + right) / 2.0 * volume,
                    _ => {
                        frame[0] = left * volume;
                        frame[1] = right * volume;
                    }
                }
            }
            queue.front += f64::from(played) / f64::from(shared.rate.max(1));
        },
        |error| log::info!("video sound: {error}"),
        None,
    );
    let stream = stream.ok()?;
    stream.play().ok()?;
    Some(stream)
}

/// The decoders of one generation. They end when this is dropped.
#[derive(Default)]
struct Decoders(Vec<Arc<Running>>);

impl Drop for Decoders {
    fn drop(&mut self) {
        for running in &self.0 {
            running.kill();
        }
    }
}

fn control_loop(
    url: &str,
    shared: &Arc<Shared>,
    commands: &Receiver<Command>,
    mut wanted: u32,
    auto_height: u32,
) -> io::Result<()> {
    let source = hls::open(url)?;
    if let Source::Playlist { variants, .. } = &source {
        let mut heights: Vec<u32> = variants
            .iter()
            .map(|v| v.height)
            .filter(|h| *h > 0)
            .collect();
        heights.dedup();
        heights.reverse();
        *lock(&shared.levels) = heights;
    }
    let mut target = 0.0;
    loop {
        // a command that waits makes the older ones useless
        while let Ok(command) = commands.try_recv() {
            apply(command, &mut target, &mut wanted, auto_height, shared);
        }
        let generation = shared.generation.load(Ordering::SeqCst);
        let decoders = play_from(&source, target, wanted, generation, shared)?;
        loop {
            if shared.stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            match commands.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => {
                    apply(command, &mut target, &mut wanted, auto_height, shared);
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        drop(decoders);
    }
}

fn apply(command: Command, target: &mut f64, wanted: &mut u32, auto_height: u32, shared: &Shared) {
    match command {
        Command::Seek(time) => *target = time,
        Command::Quality(height) => {
            *wanted = if height == 0 { auto_height } else { height };
            *target = lock(&shared.clock).now();
        }
        Command::Refit(time) => {
            *target = time;
            shared.generation.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn play_from(
    source: &Source,
    target: f64,
    wanted: u32,
    generation: u64,
    shared: &Arc<Shared>,
) -> io::Result<Decoders> {
    let mut decoders = Decoders::default();
    {
        let mut queue = lock(&shared.sound);
        queue.samples.clear();
        queue.generation = generation;
    }
    let video = |start| Video {
        limits: shared.limits(),
        start,
        repeat: false,
        thin: shared.thin,
    };
    match source {
        Source::File(file) => {
            let options = video(target);
            let (helper, _) = start_video(Input::File(hls::reopen(file)?), options)?;
            decoders.0.push(helper.handle());
            read_pictures(helper, options.limits, None, generation, shared);
            if shared.rate > 0 {
                let input = Input::File(hls::reopen(file)?);
                let (helper, _) = start_sound(input, shared.rate, target)?;
                decoders.0.push(helper.handle());
                read_samples(helper, 0.0, generation, shared);
            }
        }
        Source::Playlist { variants, audio } => {
            let variant = hls::pick(variants, wanted);
            let media = Arc::new(Media::fetch(&variant.url)?);
            *lock(&shared.duration) = media.duration();
            shared
                .active_height
                .store(variant.height, Ordering::Relaxed);

            let index = media.index_at(target);
            let begin = media.segments[index].0;
            let options = video(target - begin);
            let (helper, input) = start_video(Input::Stream, options)?;
            decoders.0.push(helper.handle());
            read_pictures(helper, options.limits, Some(begin), generation, shared);
            feed(media.clone(), index, input, true, generation, shared);
            if shared.rate > 0 {
                let media = match audio {
                    Some(url) => Arc::new(Media::fetch(url)?),
                    None => media,
                };
                let index = media.index_at(target);
                let begin = media.segments[index].0;
                let (helper, input) = start_sound(Input::Stream, shared.rate, target - begin)?;
                decoders.0.push(helper.handle());
                read_samples(helper, begin, generation, shared);
                feed(media, index, input, false, generation, shared);
            }
        }
    }
    Ok(decoders)
}

/// Downloads the segments and writes them to the decoder.
fn feed(
    media: Arc<Media>,
    first: usize,
    input: Option<io::PipeWriter>,
    is_picture: bool,
    generation: u64,
    shared: &Arc<Shared>,
) {
    let Some(mut input) = input else { return };
    let (sender, received) = sync_channel::<Vec<u8>>(SEGMENTS_AHEAD);
    let shared = shared.clone();
    spawn("video-download", move || {
        let parts = std::iter::once(None).chain((first..media.segments.len()).map(Some));
        for part in parts {
            if !shared.is_current(generation) {
                return;
            }
            let bytes = match part {
                None => media.init(),
                Some(index) => media.segment(index),
            };
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(error) => {
                    log::info!("video download: {error}");
                    return;
                }
            };
            if sender.send(bytes).is_err() {
                return;
            }
            if let Some((start, length, _)) = part.map(|index| &media.segments[index])
                && is_picture
                && shared.is_current(generation)
            {
                *lock(&shared.buffered_to) = start + length;
            }
        }
    });
    // the end of the decoder closes the pipe, and the write fails
    spawn("video-feed", move || {
        for bytes in received {
            if input.write_all(&bytes).is_err() {
                return;
            }
        }
    });
}

/// `segment`: the start time of the first segment of a playlist.
fn read_pictures(
    mut helper: Helper,
    limits: Limits,
    segment: Option<f64>,
    generation: u64,
    shared: &Arc<Shared>,
) {
    let (is_file, begin) = (segment.is_none(), segment.unwrap_or(0.0));
    let shared = shared.clone();
    spawn("video-pictures", move || {
        loop {
            while shared.picture_queue_is_full() && shared.is_current(generation) {
                std::thread::sleep(POLL);
            }
            // before the read: a frame that arrives late belongs to nobody
            let record = helper.next(limits);
            if !shared.is_current(generation) {
                return;
            }
            match record {
                Ok(Some((header, _))) if header.kind == INFO => {
                    shared.active_height.store(header.height, Ordering::Relaxed);
                    // a stream tells the length of its first segment
                    if is_file && header.time > 0.0 {
                        *lock(&shared.duration) = header.time;
                        *lock(&shared.buffered_to) = header.time;
                    }
                }
                Ok(Some((header, data))) if header.kind == FRAME => {
                    if let Some(pixels) = picture(&header, data) {
                        shared.frame_width.store(header.width, Ordering::Relaxed);
                        lock(&shared.frames).push_back(Frame {
                            pts: begin + header.time,
                            generation,
                            picture: Picture::Pixels(pixels),
                        });
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => return shared.eof.store(generation, Ordering::SeqCst),
                Err(error) => {
                    log::info!("video decoder: {error}");
                    shared.eof.store(generation, Ordering::SeqCst);
                    return;
                }
            }
        }
    });
}

fn read_samples(mut helper: Helper, begin: f64, generation: u64, shared: &Arc<Shared>) {
    let shared = shared.clone();
    spawn("video-sound", move || {
        loop {
            while shared.sound_queue_is_full() && shared.is_current(generation) {
                std::thread::sleep(POLL);
            }
            let record = helper.next(FULL_SIZE);
            if !shared.is_current(generation) {
                return;
            }
            // a video without sound is not an error
            let Ok(Some((header, data))) = record else {
                return;
            };
            if header.kind != SOUND {
                continue;
            }
            let mut queue = lock(&shared.sound);
            if queue.generation != generation {
                return;
            }
            if queue.samples.is_empty() {
                queue.front = begin + header.time;
            }
            let samples = data.chunks_exact(4).map(|bytes| {
                let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                if value.is_finite() {
                    value.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            });
            queue.samples.extend(samples);
        }
    });
}

// ---- seek preview ----------------------------------------------------------

/// Frames of the seek preview across the video.
pub const STORYBOARD_FRAMES: usize = 50;
pub const STORYBOARD_FRAME_WIDTH: u32 = 400;
const STORYBOARD_LIMIT: Duration = Duration::from_secs(6);

/// One small picture for each part of a video, the part under the pointer first.
/// Dropping it ends the work.
pub struct Storyboard {
    stop: Arc<AtomicBool>,
    /// The part under the pointer (-1: none).
    requested: Arc<AtomicI64>,
    ready: Arc<Mutex<Vec<(usize, image::RgbaImage)>>>,
}

impl Drop for Storyboard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Storyboard {
    pub fn open(url: String) -> Storyboard {
        let board = Storyboard {
            stop: Arc::default(),
            requested: Arc::new(AtomicI64::new(-1)),
            ready: Arc::default(),
        };
        let (stop, requested) = (board.stop.clone(), board.requested.clone());
        let ready = board.ready.clone();
        spawn("video-storyboard", move || {
            if let Err(error) = storyboard_loop(&url, &stop, &requested, &ready) {
                log::info!("video storyboard: {error}");
            }
        });
        board
    }

    /// The part at `ratio` (0..1) of the video is captured next.
    pub fn request(&self, ratio: f64) {
        let index = storyboard_index(ratio) as i64;
        self.requested.store(index, Ordering::SeqCst);
    }

    /// Pictures since the last call: the part and BGRA pixels.
    pub fn take_ready(&self) -> Vec<(usize, image::RgbaImage)> {
        std::mem::take(&mut *lock(&self.ready))
    }
}

/// The part that holds `ratio` (0..1) of the video.
pub fn storyboard_index(ratio: f64) -> usize {
    ((ratio.max(0.0) * STORYBOARD_FRAMES as f64).floor() as usize).min(STORYBOARD_FRAMES - 1)
}

/// The captured part closest to `ratio`, the earlier one first at the same
/// distance.
pub fn storyboard_nearest(ratio: f64, captured: &[bool]) -> Option<usize> {
    let index = storyboard_index(ratio);
    (0..STORYBOARD_FRAMES).find_map(|distance| {
        [index.checked_sub(distance), Some(index + distance)]
            .into_iter()
            .flatten()
            .find(|&part| captured.get(part).copied().unwrap_or(false))
    })
}

enum Board {
    File(File),
    Playlist(Media, Vec<u8>),
}

/// The first picture at or after `start` seconds of the data.
pub(super) fn picture_at(input: Input, start: f64, limits: Limits) -> io::Result<image::RgbaImage> {
    let options = Video {
        limits,
        start,
        repeat: false,
        thin: false,
    };
    let (mut helper, _) = start_video(input, options)?;
    let handle = helper.handle();
    super::with_deadline(&handle, STORYBOARD_LIMIT, || {
        while let Some((header, data)) = helper.next(limits)? {
            if let Some(pixels) = picture(&header, data) {
                return Ok(pixels);
            }
        }
        Err(io::Error::other("no picture"))
    })
}

fn storyboard_loop(
    url: &str,
    stop: &AtomicBool,
    requested: &AtomicI64,
    ready: &Mutex<Vec<(usize, image::RgbaImage)>>,
) -> io::Result<()> {
    let limits = Limits {
        width: STORYBOARD_FRAME_WIDTH,
        height: STORYBOARD_FRAME_WIDTH * 2,
    };
    let (board, duration) = match hls::open(url)? {
        Source::File(file) => {
            let options = Video {
                limits,
                start: 0.0,
                repeat: false,
                thin: false,
            };
            let (mut helper, _) = start_video(Input::File(hls::reopen(&file)?), options)?;
            let duration = helper.next(limits)?.map_or(0.0, |(info, _)| info.time);
            (Board::File(file), duration)
        }
        Source::Playlist { variants, .. } => {
            let media = Media::fetch(&hls::pick(&variants, 240).url)?;
            let duration = media.duration();
            let init = media.init()?;
            (Board::Playlist(media, init), duration)
        }
    };
    if duration <= 0.0 {
        return Err(io::Error::other("no duration"));
    }
    let mut done = [false; STORYBOARD_FRAMES];
    let mut cursor = 0;
    while !stop.load(Ordering::SeqCst) {
        let wanted = usize::try_from(requested.load(Ordering::SeqCst)).ok();
        let next = (0..STORYBOARD_FRAMES)
            .map(|step| (cursor + step) % STORYBOARD_FRAMES)
            .find(|part| !done[*part]);
        let wanted = wanted.filter(|part| !done.get(*part).copied().unwrap_or(true));
        let Some(part) = wanted.or(next) else {
            return Ok(());
        };
        done[part] = true;
        cursor = part + 1;
        let time = (part as f64 + 0.5) / STORYBOARD_FRAMES as f64 * duration;
        let captured = match &board {
            Board::File(file) => {
                hls::reopen(file).and_then(|file| picture_at(Input::File(file), time, limits))
            }
            Board::Playlist(media, init) => {
                let index = media.index_at(time);
                media.segment(index).and_then(|segment| {
                    let bytes = [init.as_slice(), &segment].concat();
                    picture_at(Input::Bytes(bytes), time - media.segments[index].0, limits)
                })
            }
        };
        match captured {
            Ok(pixels) => lock(ready).push((part, pixels)),
            Err(error) => log::debug!("storyboard part {part}: {error}"),
        }
    }
    Ok(())
}

/// The decoder uses no TLS of its own.
pub fn prepare_tls(_cache_dir: &std::path::Path) {}
