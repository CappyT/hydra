//! 7-Zip in the sandbox: no network, no home folder, the archive read-only and
//! only the destination writable. Without the sandbox nothing runs.

use std::ffi::OsString;
use std::io::{self, PipeReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hydra_sandbox::launch::{self, Output};
use hydra_sandbox::profile::{Bind, Closed};
use hydra_sandbox::registry::{self, Running};
use hydra_sandbox::{grants, links, paths};

use crate::seven_zip::{binary, failure_message, password_error};

const LIST_MAX_BYTES: u64 = 8 << 20;
/// Shorter in a debug build, so that the test of it does not take half a minute.
const CAPTURE_LIMIT: Duration = Duration::from_secs(if cfg!(debug_assertions) { 5 } else { 30 });
/// Text of 7-Zip that is kept for an error message.
const MAX_TEXT: u64 = 64 << 10;

fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The archive and the files beside it with the same name up to the first dot:
/// the other volumes of a set (`.7z.001`, `.part2.rar`, `.r00`). The rest of
/// the folder stays out, because it can be a folder of the user.
fn volumes(archive: &Path) -> Vec<Bind> {
    let mut paths = vec![archive.to_path_buf()];
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    if let Some(dot) = name.char_indices().skip(1).find(|(_, c)| *c == '.') {
        let stem = &name[..=dot.0];
        let folder = archive.parent().unwrap_or(Path::new("/"));
        let entries = folder.read_dir().into_iter().flatten().flatten();
        paths.extend(
            entries
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(stem))
                .map(|entry| entry.path())
                .filter(|path| path != archive),
        );
    }
    paths
        .into_iter()
        .map(|path| Bind {
            path,
            writable: false,
        })
        .collect()
}

struct Started {
    running: Arc<Running>,
    stdout: PipeReader,
    stderr: std::thread::JoinHandle<String>,
}

fn start(args: Vec<OsString>, binds: Vec<Bind>, chdir: &Path) -> Result<Started, String> {
    let program = binary();
    let program = program
        .canonicalize()
        .map_err(|error| format!("7-Zip is missing at {}: {error}", program.display()))?;
    let pipes = io::pipe().and_then(|out| Ok((out, io::pipe()?)));
    let ((stdout, out), (errors, err)) = pipes.map_err(|error| error.to_string())?;
    let running = launch::spawn_closed(
        Closed {
            payload: std::iter::once(program.into_os_string())
                .chain(args)
                .collect(),
            binds,
            chdir: chdir.to_path_buf(),
        },
        "7-zip".into(),
        Output::Streams {
            stdout: out.into(),
            stderr: err.into(),
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(Started {
        running,
        stdout,
        stderr: keep_text(errors),
    })
}

/// The start of what a program prints. The rest is read too, so that it never
/// blocks on a full pipe.
fn keep_text(mut from: PipeReader) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = from.by_ref().take(MAX_TEXT).read_to_end(&mut text);
        let _ = io::copy(&mut from, &mut io::sink());
        String::from_utf8_lossy(&text).into_owned()
    })
}

/// Ends the program when the caller returns early.
struct EndOnDrop(Arc<Running>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.kill();
    }
}

/// Runs a command that only reads the archive, with a limit on time and output.
/// `--` and the archive are added to `args`.
pub fn capture(
    args: &[&str],
    archive: &Path,
    max_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let archive = absolute(archive)?;
    let mut words: Vec<OsString> = args.iter().map(Into::into).collect();
    words.extend(["--".into(), archive.clone().into_os_string()]);
    let folder = archive.parent().unwrap_or(Path::new("/"));
    let started = start(words, volumes(&archive), folder)?;
    let _end = EndOnDrop(started.running.clone());

    let stdout = started.stdout;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let deadline = Instant::now() + CAPTURE_LIMIT;
    // The reader stops at the limit, and closes the pipe of an endless writer.
    let code = loop {
        if let Some(code) = started.running.wait_timeout(Duration::from_millis(20)) {
            break code;
        }
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return Err("cancelled".into());
        }
        if Instant::now() > deadline {
            return Err("7-Zip did not finish in time".into());
        }
    };
    let bytes = reader
        .join()
        .map_err(|_| "the reader stopped".to_string())?
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err("7-Zip printed more than the limit".into());
    }
    match code {
        0 => Ok(bytes),
        code => {
            let text = started.stderr.join().unwrap_or_default();
            Err(failure_message(&archive, Some(code), &text))
        }
    }
}

/// Every entry's path (folders included), as 7-Zip lists them.
pub fn list_files(archive: &Path) -> Result<Vec<String>, String> {
    let args = ["l", "-slt", "-ba", "-spd", "-p"];
    let bytes = capture(&args, archive, LIST_MAX_BYTES, None)?;
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| line.strip_prefix("Path = "))
        .map(str::to_string)
        .collect())
}

/// Zips everything in `source`, recursive.
pub fn create_zip(source: &Path, destination: &Path) -> Result<(), String> {
    let (source, destination) = (absolute(source)?, absolute(destination)?);
    let folder = destination.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let bind = |path: &Path, writable| Bind {
        path: path.to_path_buf(),
        writable,
    };
    let mut args: Vec<OsString> = vec!["a".into(), destination.clone().into()];
    args.extend([".", "-y", "-r", "-spd"].map(OsString::from));
    let mut started = start(
        args,
        vec![bind(folder, true), bind(&source, false)],
        &source,
    )?;
    let _ = io::copy(&mut started.stdout, &mut io::sink());
    match started.running.wait() {
        0 => Ok(()),
        _ => Err(format!(
            "7-Zip could not create {}: {}",
            destination.display(),
            started.stderr.join().unwrap_or_default().trim()
        )),
    }
}

/// Keeps programs of the user's games out of these folders: one could put a link
/// in the way between a sweep and the next step.
fn hold(folders: &[PathBuf]) -> Result<registry::Held, String> {
    registry::quiet(folders).ok_or_else(|| {
        let folder = folders.first().map(|folder| folder.display().to_string());
        format!(
            "A program uses {}. Close it first.",
            folder.unwrap_or_default()
        )
    })
}

/// Refuses folders that a link of a game leads out of its own folder, and keeps
/// every game out of the real ones.
pub(crate) fn enter(request: &crate::Request) -> Result<registry::Held, String> {
    let (file, output) = (absolute(request.file)?, absolute(request.output)?);
    let downloads = request
        .downloads
        .canonicalize()
        .map_err(|error| format!("{}: {error}", request.downloads.display()))?;
    let folders = [file.parent().unwrap_or(Path::new("/")), &output];
    let own = folders.iter().filter_map(|folder| {
        let inside = folder.strip_prefix(request.downloads).ok()?;
        Some(downloads.join(inside.components().next()?))
    });
    let limits: Vec<PathBuf> = own.chain([downloads.clone()]).collect();
    let real = || -> Result<Vec<PathBuf>, String> {
        let real = folders.map(|folder| paths::resolve(folder, &limits));
        let real: Result<Vec<_>, _> = real.into_iter().collect();
        real.map_err(|error| error.to_string())
    };
    let before = real()?;
    // the folder of the archive can be the one of all downloads
    let held = hold(&[before[1].clone(), file.clone()])?;
    // a link of a game could lead to an archive of the user
    let kind = file.symlink_metadata();
    if !kind.is_ok_and(|kind| kind.is_file()) {
        return Err(format!("{} is not a file", file.display()));
    }
    match real()? == before {
        true => Ok(held),
        false => Err(format!("{} changed", output.display())),
    }
}

fn sweep(output: &Path) -> Result<(), String> {
    links::remove_escaping(output)
        .map(drop)
        .map_err(|error| format!("cannot check the links in {}: {error}", output.display()))
}

/// Ok(true) when 7-Zip finished, Err after every password failed.
/// `on_progress` gets the percentage (0..100). No link that leaves `output`
/// exists before or after a step.
pub fn extract(
    file: &Path,
    output: &Path,
    passwords: &[String],
    on_progress: &dyn Fn(f64),
) -> Result<bool, String> {
    let (file, output) = (absolute(file)?, absolute(output)?);
    grants::check(&output)?;
    let _held = hold(std::slice::from_ref(&output))?;
    std::fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let empty = [String::new()];
    let attempts = if passwords.is_empty() {
        &empty[..]
    } else {
        passwords
    };
    let mut failure = String::new();
    for password in attempts {
        sweep(&output)?;
        let mut binds = volumes(&file);
        binds.push(Bind {
            path: output.clone(),
            writable: true,
        });
        let mut args: Vec<OsString> = vec!["x".into(), file.clone().into()];
        args.extend(["-o.", "-y", "-bsp1", "-bb3", "-spd"].map(OsString::from));
        // 7-Zip asks for a password otherwise; an empty -p never asks
        args.push(format!("-p{password}").into());
        let mut started = start(args, binds, &output)?;
        read_progress(&mut started.stdout, on_progress);
        let code = started.running.wait();
        sweep(&output)?;
        if code == 0 {
            log::info!("Successfully extracted {}", file.display());
            return Ok(true);
        }
        let text = started.stderr.join().unwrap_or_default();
        failure = failure_message(&file, Some(code), &text);
        log::error!("{failure}");
        if !password_error(&text) {
            break;
        }
    }
    Err(failure)
}

/// `-bsp1` prints "  42% 13 - path" between backspaces and carriage returns.
fn read_progress(stdout: &mut impl Read, on_progress: &dyn Fn(f64)) {
    let mut pending = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let read = match stdout.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        for byte in &buffer[..read] {
            if !matches!(byte, b'\r' | b'\n' | 8) {
                // a line that is longer is a file name, not a percentage
                if pending.len() < 64 {
                    pending.push(*byte);
                }
                continue;
            }
            let percent = std::str::from_utf8(&pending)
                .ok()
                .and_then(|line| line.trim().split_once('%'))
                .and_then(|(percent, _)| percent.trim().parse::<f64>().ok());
            if let Some(percent) = percent {
                on_progress(percent);
            }
            pending.clear();
        }
    }
}

#[derive(Debug, PartialEq)]
enum Report {
    Progress(f64),
    End(String, String),
}

/// One line of the helper. The message of the last line can be empty.
fn report_of(line: &str) -> Option<Report> {
    let line = line.trim_end_matches('\n');
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    match word {
        "progress" => {
            let fraction = rest.parse::<f64>().ok().filter(|value| value.is_finite())?;
            Some(Report::Progress(fraction.clamp(0.0, 1.0)))
        }
        "finished" | "failed" | "unavailable" => Some(Report::End(word.into(), rest.into())),
        _ => None,
    }
}

/// hatchzip and UnRAR in the helper. They cut the archive back while its files
/// come out, so the folder of the archive is writable. Returns the status and
/// its message.
pub fn extract_in_place(
    request: &crate::Request,
    passwords: &[String],
    allow_fresh: bool,
    on_progress: &dyn Fn(f64),
) -> Result<(String, String), String> {
    let (file, output) = (absolute(request.file)?, absolute(request.output)?);
    let folder = file.parent().ok_or("the archive has no folder")?;
    let _held = hold(&[output.clone(), folder.to_path_buf()])?;
    grants::check(folder)?;
    grants::check(&output)?;
    std::fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    sweep(folder)?;
    sweep(&output)?;
    let binds = [folder, &output].map(|path| Bind {
        path: path.to_path_buf(),
        writable: true,
    });
    let flag = |on: bool| if on { "1" } else { "0" }.to_string();
    let mut args: Vec<OsString> = vec!["extract".into(), (&file).into(), (&output).into()];
    args.extend([flag(allow_fresh), flag(request.resume)].map(OsString::from));
    args.extend(passwords.iter().map(OsString::from));

    let (stdout, writer) = io::pipe().map_err(|error| error.to_string())?;
    let (errors, error_writer) = io::pipe().map_err(|error| error.to_string())?;
    let running = hydra_sandbox::helper::start(
        args,
        binds.into(),
        None,
        Output::Streams {
            stdout: writer.into(),
            stderr: error_writer.into(),
        },
    );
    let running = match running {
        Ok(running) => running,
        // nothing touched the archive
        Err(error) => return Ok(("unavailable".into(), error.to_string())),
    };
    let _end = EndOnDrop(running.clone());
    let errors = keep_text(errors);
    // without a last line the archive can be half consumed: never "unavailable"
    let mut result = None;
    let mut lines = io::BufReader::new(stdout);
    loop {
        let mut line = Vec::new();
        let read = io::BufRead::read_until(&mut lines.by_ref().take(MAX_TEXT), b'\n', &mut line);
        if !read.is_ok_and(|count| count > 0) {
            break;
        }
        match report_of(&String::from_utf8_lossy(&line)) {
            Some(Report::Progress(fraction)) => on_progress(fraction),
            Some(Report::End(status, message)) => result = Some((status, message)),
            None => {}
        }
    }
    let code = running.wait();
    sweep(folder)?;
    sweep(&output)?;
    let errors = errors.join().unwrap_or_default();
    Ok(result.unwrap_or_else(|| {
        let reason = format!("the extractor ended with {code}. {}", errors.trim());
        ("failed".into(), reason)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_volumes_of_a_set_are_bound() {
        let dir = std::env::temp_dir().join(format!("hydra-volumes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("game.d")).unwrap();
        for name in [
            "game.part1.rar",
            "game.part2.rar",
            "gamer.rar",
            "notes.txt",
            "single",
        ] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        std::os::unix::fs::symlink("/etc/passwd", dir.join("game.r00")).unwrap();
        let names = |archive: &str| {
            let binds = volumes(&dir.join(archive));
            assert!(binds.iter().all(|bind| !bind.writable));
            let mut names: Vec<_> = binds
                .iter()
                .map(|bind| bind.path.file_name().unwrap().to_str().unwrap().to_string())
                .collect();
            names.sort();
            names
        };
        assert_eq!(
            names("game.part1.rar"),
            ["game.part1.rar", "game.part2.rar"]
        );
        assert_eq!(names("single"), ["single"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_helper_can_end_without_a_message() {
        let end = |status: &str, message: &str| Some(Report::End(status.into(), message.into()));
        assert_eq!(report_of("finished \n"), end("finished", ""));
        assert_eq!(report_of("finished"), end("finished", ""));
        assert_eq!(report_of("failed a b\n"), end("failed", "a b"));
        assert_eq!(report_of("progress 7\n"), Some(Report::Progress(1.0)));
        for noise in ["progress nan", "progress x", "", "finish"] {
            assert_eq!(report_of(noise), None, "{noise}");
        }
    }

    #[test]
    fn progress_is_read_between_separators() {
        let seen = std::cell::RefCell::new(Vec::new());
        let mut output: &[u8] = b"  0%\x08\x08 42% 13 - a/50% off\r- file\n100%\r";
        read_progress(&mut output, &|percent| seen.borrow_mut().push(percent));
        assert_eq!(*seen.borrow(), [0.0, 42.0, 100.0]);
    }
}
