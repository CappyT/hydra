//! A looping silent clip of a description, with the interface of upstream's
//! `clip` module. The decoder waits while nobody reads its output, so a clip
//! that is off screen costs nothing.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Input, Limits, STILL, Video, picture, start_video};

/// How long a clip plays on after the interface last drew it.
const SEEN_FOR: Duration = Duration::from_millis(400);
const POLL: Duration = Duration::from_millis(50);

/// An AVIF image sequence: the major brand of its `ftyp` box is `avis`.
pub fn is_avif_sequence(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && &bytes[8..12] == b"avis"
}

fn first(input: Input) -> Option<image::RgbaImage> {
    let decoded = super::video::picture_at(input, 0.0, STILL);
    let mut image = decoded
        .inspect_err(|error| log::info!("first frame: {error}"))
        .ok()?;
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(image)
}

/// The first frame of a clip (RGBA).
pub fn first_frame(bytes: &[u8]) -> Option<image::RgbaImage> {
    first(Input::Bytes(bytes.to_vec()))
}

/// The first frame of a video file (RGBA).
pub fn first_frame_of_file(path: &Path) -> Option<image::RgbaImage> {
    first(Input::File(
        hydra_sandbox::hostile_fs::open_path(path).ok()?,
    ))
}

struct Shared {
    stop: AtomicBool,
    started: Instant,
    /// Milliseconds after `started` when the clip was last drawn, plus 1.
    seen: AtomicU64,
    frame: Mutex<Option<image::RgbaImage>>,
}

impl Shared {
    fn visible(&self) -> bool {
        let seen = self.seen.load(Ordering::Acquire);
        seen > 0 && self.started.elapsed() < Duration::from_millis(seen - 1) + SEEN_FOR
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// A playing clip. Its decoder ends when it is dropped.
pub struct Clip {
    shared: Arc<Shared>,
}

impl Drop for Clip {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}

impl Clip {
    /// Plays `bytes` at most `max_width` pixels wide. `wake` runs when a new
    /// frame is ready.
    pub fn start(bytes: Vec<u8>, max_width: u32, wake: impl Fn() + Send + 'static) -> Clip {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            started: Instant::now(),
            seen: AtomicU64::new(0),
            frame: Mutex::new(None),
        });
        let thread = shared.clone();
        let work = move || {
            if let Err(error) = run(bytes, max_width, &thread, &wake) {
                log::warn!("description clip: {error}");
            }
        };
        let _ = std::thread::Builder::new()
            .name("description-clip".into())
            .spawn(work);
        Clip { shared }
    }

    /// The clip is on screen now.
    pub fn seen(&self) {
        let now = self.shared.started.elapsed().as_millis() as u64;
        self.shared.seen.store(now + 1, Ordering::Release);
    }

    /// The newest frame since the last call (BGRA).
    pub fn take_frame(&self) -> Option<image::RgbaImage> {
        self.shared.frame.lock().ok()?.take()
    }
}

fn run(bytes: Vec<u8>, max_width: u32, shared: &Shared, wake: &dyn Fn()) -> io::Result<()> {
    let limits = Limits {
        width: max_width.clamp(1, 4096),
        height: 4096,
    };
    let options = Video {
        limits,
        start: 0.0,
        repeat: true,
        thin: false,
    };
    let (mut helper, _) = start_video(Input::Bytes(bytes), options)?;
    let mut origin: Option<Instant> = None;
    while let Some((header, data)) = helper.next(limits)? {
        let Some(image) = picture(&header, data) else {
            continue;
        };
        // the first frame shows at once, the others at their time
        loop {
            if shared.stopped() {
                return Ok(());
            }
            if let Some(origin) = origin.as_mut()
                && !shared.visible()
            {
                let paused = Instant::now();
                // the interface says so only when it draws: ask for one frame
                wake();
                while !shared.visible() {
                    if shared.stopped() {
                        return Ok(());
                    }
                    std::thread::sleep(POLL);
                }
                *origin += paused.elapsed();
            }
            let start = *origin.get_or_insert_with(Instant::now);
            let due = start + Duration::from_secs_f64(header.time.clamp(0.0, 1e6));
            let now = Instant::now();
            if due <= now {
                break;
            }
            std::thread::sleep((due - now).min(POLL));
        }
        if let Ok(mut slot) = shared.frame.lock() {
            *slot = Some(image);
        }
        wake();
    }
    Ok(())
}
