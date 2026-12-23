//! The isolated decoder with the real sandbox. See `tools/dev/matrix.sh`.

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use hydra_media::isolated::{Input, Limits, STILL, Video, decode_avif, start_video, wire};
use hydra_media::{clip, sound, strips, video};

fn asset(name: &str) -> Option<PathBuf> {
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return None;
    }
    let exe = std::env::current_exe().unwrap();
    Some(exe.with_file_name(name))
}

#[test]
fn a_video_plays_seeks_and_ends() {
    let Some(path) = asset("video.mp4") else {
        return;
    };
    let mut session = video::Session::open_silent(path.to_string_lossy().into_owned(), false);
    session.set_fit(160, 160);
    session.play();
    let started = Instant::now();
    let wait = |session: &mut video::Session, done: &dyn Fn(&video::Status) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = session.tick();
            if done(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "time {}", status.time);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let first = wait(&mut session, &|status| status.frame.is_some());
    println!("measure: first frame after {:?}", started.elapsed());
    let (width, height) = first.frame.unwrap().size();
    assert!(
        width <= 160 && height <= 160 && width.max(height) == 160,
        "{width}x{height}"
    );
    assert!(first.duration > 1.0);
    let target = first.duration - 0.5;
    session.seek(target);
    let after = wait(&mut session, &|status| status.frame.is_some());
    assert!(
        after.time >= target - 0.1,
        "{} after a seek to {target}",
        after.time
    );
    wait(&mut session, &|status| status.ended);
}

/// The kernel gives a user 64 MB for pipes. Proton and a desktop can use that up,
/// and each new pipe has 8 KB then.
fn use_up_pipes() -> Vec<(std::io::PipeReader, std::io::PipeWriter)> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let maximum = getrlimit(Resource::Nofile).maximum;
    let all = Rlimit {
        current: maximum,
        maximum,
    };
    setrlimit(Resource::Nofile, all).unwrap();
    let mut pipes = Vec::new();
    while pipes.len() < 1500 {
        let pipe = std::io::pipe().unwrap();
        let size = rustix::pipe::fcntl_getpipe_size(&pipe.0).unwrap();
        pipes.push(pipe);
        if size < 65536 {
            println!("measure: a new pipe has {size} bytes after {}", pipes.len());
            return pipes;
        }
    }
    panic!("the limit for pipes was not reached");
}

/// A trailer of a shop has 60 pictures of 8 MB in a second.
#[test]
fn a_full_hd_video_plays_without_a_stop() {
    let Some(path) = asset("smooth.mp4") else {
        return;
    };
    let _pipes = use_up_pipes();
    let mut session = video::Session::open_silent(path.to_string_lossy().into_owned(), false);
    session.play();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut started = None;
    let (mut shown, mut stopped) = (0, 0);
    loop {
        let status = session.tick();
        if let Some(frame) = &status.frame {
            assert_eq!(frame.size(), (1920, 1080));
            shown += 1;
        }
        if !status.waiting {
            started.get_or_insert_with(Instant::now);
        }
        if status.ended {
            break;
        }
        stopped += u32::from(status.waiting && started.is_some());
        assert!(Instant::now() < deadline, "time {}", status.time);
        std::thread::sleep(Duration::from_millis(4));
    }
    let time = started.unwrap().elapsed().as_secs_f64();
    println!("measure: {shown} pictures in {time:.1} s, {stopped} ticks without one");
    // 4 seconds of video. The machine can have other work, so the exact check is
    // the unit test of the channel.
    assert!(time < 8.0 && shown > 150, "{shown} pictures in {time} s");
}

#[test]
fn a_storyboard_and_a_first_frame() {
    let Some(path) = asset("video.mp4") else {
        return;
    };
    let board = video::Storyboard::open(path.to_string_lossy().into_owned());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut parts = 0;
    while parts < 5 {
        assert!(Instant::now() < deadline, "{parts} parts");
        for (_, picture) in board.take_ready() {
            assert!(picture.width() <= video::STORYBOARD_FRAME_WIDTH);
            parts += 1;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(clip::first_frame_of_file(&path).is_some());
}

#[test]
fn clips_strips_sounds_and_stills() {
    let Some(path) = asset("video.mp4") else {
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    let clip = clip::Clip::start(bytes, 100, || {});
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut frames = 0;
    while frames < 3 {
        assert!(Instant::now() < deadline);
        clip.seen();
        frames += u32::from(clip.take_frame().is_some_and(|frame| frame.width() <= 100));
        std::thread::sleep(Duration::from_millis(5));
    }
    let specs = |w: u32, h: u32| vec![strips::StripSpec::cover(w, h, 200.0, 20.0, 1.0)];
    assert!(strips::decode(&path, specs).unwrap().frames[0].len() > 10);
    let loaded = sound::load(&path.with_file_name("sound.wav")).unwrap();
    assert!(
        (loaded.duration().as_secs_f64() - 1.0).abs() < 0.1,
        "{:?}",
        loaded.duration()
    );

    let picture = std::fs::read(path.with_file_name("picture.avif")).unwrap();
    let started = Instant::now();
    let (image, _) = decode_avif(&picture).unwrap();
    println!("measure: first avif {:?}", started.elapsed());
    let expected = std::fs::read(path.with_file_name("picture.rgba")).unwrap();
    assert_eq!(image.dimensions(), (64, 48));
    assert_eq!(
        image.as_raw(),
        &expected,
        "the same pixels as upstream's decoder"
    );
    let started = Instant::now();
    for _ in 0..20 {
        decode_avif(&picture).unwrap();
    }
    println!("measure: 20 more avif {:?}", started.elapsed());
    // a broken picture ends its process, and the next one works
    assert!(decode_avif(&picture[..picture.len() / 2]).is_err());
    assert!(decode_avif(&picture).is_ok());
}

/// Fragments through a pipe, as the segments of a playlist arrive.
#[test]
fn a_stream_starts_in_the_middle() {
    use std::io::Write;
    let Some(path) = asset("stream.mp4") else {
        return;
    };
    let options = Video {
        limits: STILL,
        start: 1.5,
        repeat: false,
        thin: false,
    };
    let (mut helper, input) = start_video(Input::Stream, options).unwrap();
    let bytes = std::fs::read(path).unwrap();
    std::thread::spawn(move || {
        for part in bytes.chunks(1000) {
            if input.as_ref().unwrap().write_all(part).is_err() {
                return;
            }
        }
    });
    let mut times = Vec::new();
    while let Some((header, _)) = helper.next(STILL).unwrap() {
        if header.kind == wire::FRAME {
            times.push(header.time);
        }
    }
    assert!((times[0] - 1.5).abs() < 0.05, "{}", times[0]);
    assert!(times.len() > 30 && times.is_sorted(), "{}", times.len());
}

#[test]
fn hostile_data_ends_without_a_frame() {
    let Some(path) = asset("video.mp4") else {
        return;
    };
    let options = Video {
        limits: Limits {
            width: 64,
            height: 64,
        },
        start: 0.0,
        repeat: false,
        thin: false,
    };
    // a playlist that names a file of the machine
    let playlist = b"#EXTM3U\n#EXTINF:4,\nfile:///etc/passwd\n#EXT-X-ENDLIST\n".to_vec();
    let concat = b"ffconcat version 1.0\nfile /etc/passwd\n".to_vec();
    let mut half = std::fs::read(&path).unwrap();
    half.truncate(half.len() / 3);
    for data in [playlist, concat, half, vec![0; 4096]] {
        let (mut helper, _) = start_video(Input::Bytes(data), options).unwrap();
        while let Ok(Some((header, _))) = helper.next(STILL) {
            assert!(header.width <= 64 || header.kind != wire::FRAME);
        }
    }
}
