//! The launcher's side of `hydra-helper`, which holds FFmpeg and dav1d.
//!
//! The helper runs in the closed sandbox profile: no network, no home, no
//! session, no devices. It gets compressed data on its input and writes records
//! ([`wire`]) to its output. It never learns a file name or an address.

pub mod clip;
mod hls;
pub mod video;
pub mod wire;

use std::fs::File;
use std::io::{self, PipeWriter, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hydra_sandbox::helper;
use hydra_sandbox::launch::Output;
use hydra_sandbox::registry::Running;

use wire::{FAILURE, FRAME, HEADER, Header, IMAGE, INFO, PROFILE, SOUND};

const MAX_SOUND: u32 = 1 << 18;
const MAX_PROFILE: u32 = 4 << 20;
const MAX_TEXT: u32 = 4096;
/// Seconds. A repeated clip counts on for days.
const MAX_TIME: f64 = 1e7;
/// A sound or a strip of the interface takes less.
pub(crate) const ASSET_LIMIT: Duration = Duration::from_secs(60);
/// An AVIF picture that takes longer is not shown.
const IMAGE_LIMIT: Duration = Duration::from_secs(10);
/// A new process after this many pictures, so that a compromised one ends.
const IMAGES_PER_PROCESS: u32 = 64;

/// The largest picture that the caller accepts.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub width: u32,
    pub height: u32,
}

/// Stills and posters: more than any screen, less than the memory.
pub const STILL: Limits = Limits {
    width: 16_384,
    height: 16_384,
};
const MAX_PIXELS: u64 = 100_000_000;

pub enum Input {
    Bytes(Vec<u8>),
    File(File),
    /// The caller writes the data.
    Stream,
}

pub struct Helper {
    running: Arc<Running>,
    output: UnixStream,
    has_answered: bool,
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.running.kill();
    }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the decoder sent {what}"),
    )
}

/// Checks a header against the limits of the launcher.
fn check(header: &Header, limits: Limits) -> io::Result<()> {
    let Header {
        kind,
        width,
        height,
        len,
        ..
    } = *header;
    let pixels = u64::from(width) * u64::from(height);
    let picture = width > 0
        && height > 0
        && width <= limits.width
        && height <= limits.height
        && pixels <= MAX_PIXELS
        && u64::from(len) == pixels * 4;
    let valid = match kind {
        INFO => len == 0,
        FRAME | IMAGE => picture,
        SOUND => width == 2 && height <= MAX_SOUND && len == height * 8,
        PROFILE => len <= MAX_PROFILE,
        FAILURE => len <= MAX_TEXT,
        _ => false,
    };
    // also false for NaN
    let plausible = (0.0..=MAX_TIME).contains(&header.time) && (0.0..=1e6).contains(&header.rate);
    match valid && plausible {
        true => Ok(()),
        false => Err(invalid("a record outside the limits")),
    }
}

/// The next record, or `None` at the end of the output.
pub fn read_record(from: &mut impl Read, limits: Limits) -> io::Result<Option<(Header, Vec<u8>)>> {
    let mut head = [0; HEADER];
    let mut filled = 0;
    while filled < HEADER {
        match from.read(&mut head[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(invalid("a part of a header")),
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let header = Header::decode(&head);
    check(&header, limits)?;
    let mut data = vec![0; header.len as usize];
    from.read_exact(&mut data)?;
    if header.kind == FAILURE {
        let text = String::from_utf8_lossy(&data);
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        return Err(io::Error::other(text));
    }
    Ok(Some((header, data)))
}

fn anonymous(bytes: &[u8]) -> io::Result<File> {
    // SAFETY: a name with a terminator; the call returns a new descriptor.
    let fd = unsafe { libc::memfd_create(c"hydra-media".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: nothing else owns the descriptor.
    let mut file: File = unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) };
    file.write_all(bytes)?;
    io::Seek::rewind(&mut file)?;
    Ok(file)
}

/// Carries the pictures. Not a pipe: the kernel limits the memory of all pipes of
/// a user, and Proton alone can use it up. A new pipe then has 8 KB, and a picture
/// of a full screen has 8 MB.
fn picture_channel() -> io::Result<(UnixStream, UnixStream)> {
    const SIZE: usize = 1 << 20;
    let (reader, writer) = UnixStream::pair()?;
    // the kernel cuts the size to its own maximum
    rustix::net::sockopt::set_socket_send_buffer_size(&writer, SIZE)?;
    // the helper only writes
    reader.shutdown(std::net::Shutdown::Write)?;
    Ok((reader, writer))
}

/// Starts the helper with `args`. The writer is there for [`Input::Stream`].
pub fn start(args: &[String], input: Input) -> io::Result<(Helper, Option<PipeWriter>)> {
    let (stdin, writer): (OwnedFd, _) = match input {
        Input::Bytes(bytes) => (anonymous(&bytes)?.into(), None),
        Input::File(file) => (file.into(), None),
        Input::Stream => {
            let (reader, writer) = io::pipe()?;
            (reader.into(), Some(writer))
        }
    };
    let (output, stdout) = picture_channel()?;
    let null = File::options().write(true).open("/dev/null")?;
    let running = helper::start(
        args.iter().map(Into::into),
        Vec::new(),
        Some(stdin),
        Output::Streams {
            stdout: stdout.into(),
            stderr: null.into(),
        },
    )?;
    let helper = Helper {
        running,
        output,
        has_answered: false,
    };
    Ok((helper, writer))
}

impl Helper {
    /// The next record that is inside the limits.
    pub fn next(&mut self, limits: Limits) -> io::Result<Option<(Header, Vec<u8>)>> {
        let record = read_record(&mut self.output, limits)?;
        // for example a library that the program loader did not find
        if record.is_none() && !self.has_answered {
            let code = self.running.wait();
            return Err(io::Error::other(format!(
                "it ended with {code} and no data"
            )));
        }
        self.has_answered = true;
        Ok(record)
    }

    /// Ends the helper from another thread.
    pub fn handle(&self) -> Arc<Running> {
        self.running.clone()
    }
}

/// Runs `work` and ends the helper when it takes too long.
pub(crate) fn with_deadline<T>(
    helper: &Arc<Running>,
    limit: Duration,
    work: impl FnOnce() -> T,
) -> T {
    let (done, waiting) = channel::<()>();
    let helper = helper.clone();
    std::thread::spawn(move || {
        if waiting.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            helper.kill();
        }
    });
    let result = work();
    drop(done);
    result
}

struct ImageProcess {
    helper: Helper,
    input: PipeWriter,
    used: u32,
}

/// An AVIF still: its pixels and its colour profile.
pub fn decode_avif(bytes: &[u8]) -> io::Result<(image::RgbaImage, Option<Vec<u8>>)> {
    static PROCESS: Mutex<Option<ImageProcess>> = Mutex::new(None);
    let mut slot = PROCESS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut process = match slot.take() {
        Some(process) => process,
        None => {
            let (helper, input) = start(&["avif".into()], Input::Stream)?;
            ImageProcess {
                helper,
                input: input.ok_or_else(|| io::Error::other("no input"))?,
                used: 0,
            }
        }
    };
    let handle = process.helper.handle();
    let result = with_deadline(&handle, IMAGE_LIMIT, || {
        let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        process.input.write_all(&len.to_le_bytes())?;
        process.input.write_all(bytes)?;
        let ended = || invalid("nothing");
        let (head, pixels) = process.helper.next(STILL)?.ok_or_else(ended)?;
        let (profile_head, profile) = process.helper.next(STILL)?.ok_or_else(ended)?;
        if head.kind != IMAGE || profile_head.kind != PROFILE {
            return Err(invalid("a wrong record"));
        }
        let image = image::RgbaImage::from_raw(head.width, head.height, pixels);
        let image = image.ok_or_else(|| invalid("a wrong size"))?;
        Ok((image, (!profile.is_empty()).then_some(profile)))
    });
    process.used += 1;
    // after an error the state of the process is not known
    if result.is_ok() && process.used < IMAGES_PER_PROCESS {
        *slot = Some(process);
    }
    result
}

/// The arguments of `hydra-helper video`.
#[derive(Clone, Copy, Debug)]
pub struct Video {
    pub limits: Limits,
    /// Seconds to skip from the start of the data.
    pub start: f64,
    pub repeat: bool,
    /// Only reference frames.
    pub thin: bool,
}

pub fn start_video(input: Input, video: Video) -> io::Result<(Helper, Option<PipeWriter>)> {
    let args = [
        "video".to_string(),
        source(&input).into(),
        video.limits.width.to_string(),
        video.limits.height.to_string(),
        video.start.to_string(),
        u8::from(video.repeat).to_string(),
        u8::from(video.thin).to_string(),
    ];
    start(&args, input)
}

pub fn start_sound(input: Input, rate: u32, from: f64) -> io::Result<(Helper, Option<PipeWriter>)> {
    let args = [
        "sound".to_string(),
        source(&input).into(),
        rate.to_string(),
        from.to_string(),
    ];
    start(&args, input)
}

fn source(input: &Input) -> &'static str {
    match input {
        Input::Stream => "stream",
        _ => "file",
    }
}

/// A picture of a video as an image of the `image` crate.
pub fn picture(header: &Header, data: Vec<u8>) -> Option<image::RgbaImage> {
    (header.kind == FRAME).then(|| image::RgbaImage::from_raw(header.width, header.height, data))?
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        width: 64,
        height: 64,
    };

    fn record(header: Header, data: &[u8]) -> Vec<u8> {
        [header.encode().as_slice(), data].concat()
    }

    /// A new pipe of a user with many pipes has only 8 KB.
    #[test]
    fn the_picture_channel_is_not_a_small_pipe() {
        let (_reader, mut writer) = picture_channel().unwrap();
        writer.set_nonblocking(true).unwrap();
        let mut held = 0;
        while let Ok(size) = writer.write(&[0; 4096]) {
            held += size;
        }
        assert!(held >= 128 << 10, "{held} bytes");
    }

    #[test]
    fn a_frame_must_fit_the_limits() {
        let frame = |width, height, len| Header {
            kind: FRAME,
            width,
            height,
            len,
            ..Header::default()
        };
        let read = |header: Header| {
            let bytes = record(header, &vec![7; 64 * 64 * 4]);
            read_record(&mut bytes.as_slice(), LIMITS)
        };
        assert_eq!(read(frame(2, 2, 16)).unwrap().unwrap().1, [7; 16]);
        for bad in [
            frame(65, 1, 260),
            frame(1, 65, 260),
            frame(0, 4, 0),
            frame(2, 2, 15),
            frame(2, 2, 17),
            frame(u32::MAX, u32::MAX, 4),
            frame(1 << 31, 2, 0),
            Header {
                kind: 99,
                ..Header::default()
            },
            Header {
                time: -1.92e14,
                ..frame(2, 2, 16)
            },
            Header {
                time: f64::NAN,
                ..frame(2, 2, 16)
            },
            Header {
                kind: SOUND,
                width: 2,
                height: MAX_SOUND + 1,
                len: 0,
                ..Header::default()
            },
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
        assert!(read_record(&mut [].as_slice(), LIMITS).unwrap().is_none());
        let failure = Header {
            kind: FAILURE,
            len: 3,
            ..Header::default()
        };
        let error = read_record(&mut record(failure, b"a\x1bb").as_slice(), LIMITS).unwrap_err();
        assert_eq!(error.to_string(), "ab");
    }

    /// One million hostile messages: random bytes, and valid headers with one
    /// changed byte. The reader must return, stay inside the limits and never
    /// panic.
    #[test]
    fn hostile_messages() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let body = vec![1u8; 64 * 64 * 4];
        let kinds = [INFO, FRAME, SOUND, IMAGE, PROFILE, FAILURE];
        for round in 0..1_000_000_u32 {
            let mut head = [0u8; HEADER];
            if round % 4 == 0 {
                for part in head.chunks_mut(8) {
                    part.copy_from_slice(&random().to_le_bytes());
                }
            } else {
                let (width, height) = ((random() % 70) as u32, (random() % 70) as u32);
                head = Header {
                    kind: kinds[(random() % 6) as usize],
                    width,
                    height,
                    len: width * height * 4,
                    ..Header::default()
                }
                .encode();
                head[(random() % 32) as usize] ^= random() as u8;
            }
            let size = (random() % body.len() as u64) as usize;
            let mut input = head.chain(&body[..size]);
            if let Ok(Some((header, data))) = read_record(&mut input, LIMITS) {
                assert_eq!(data.len(), header.len as usize);
                if matches!(header.kind, FRAME | IMAGE) {
                    assert!(header.width <= 64 && header.height <= 64);
                }
            }
        }
    }
}
