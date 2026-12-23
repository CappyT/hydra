//! Runs one job for the launcher inside the sandbox: see `hydra_media::isolated`
//! and `hydra_archive`. It trusts its arguments and nothing that it reads.

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../hydra-media/src/avif.rs"]
mod avif;
#[cfg(target_os = "linux")]
#[path = "../../hydra-downloads/src/hosters/gofile_script.rs"]
mod gofile_script;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../hydra-archive/src/in_place_extraction.rs"]
mod in_place_extraction;
#[cfg(target_os = "linux")]
mod media;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../hydra-media/src/isolated/wire.rs"]
mod wire;

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use std::io::Write;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let extraction = args.first() == Some(&"extract");
    if !extraction {
        // A picture that expands without end must not take the memory of the
        // machine. An archive needs its dictionary, up to 4 GiB. Each thread of
        // glibc would reserve 128 MiB of its own.
        // SAFETY: called before any other thread runs.
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
        limit_memory(3 << 30);
    }
    let result = match args.as_slice() {
        ["avif"] => media::images(),
        ["video", source, width, height, start, repeat, thin] => media::video(
            source,
            (number(width), number(height)),
            real(start),
            *repeat == "1",
            *thin == "1",
        ),
        ["sound", source, rate, start] => media::sound(source, number(rate), real(start)),
        ["gofile"] => {
            let script = std::io::read_to_string(std::io::stdin().lock());
            script
                .map_err(|error| error.to_string())
                .and_then(|script| gofile_script::extract_website_token_secret(&script))
                .map(|secret| print!("{secret}"))
        }
        ["extract", archive, output, fresh, resume, passwords @ ..] => {
            extract(archive, output, *fresh == "1", *resume == "1", passwords)
        }
        _ => Err("unknown job".into()),
    };
    if let Err(message) = result {
        let text = &message.as_bytes()[..message.len().min(1000)];
        let header = wire::Header {
            kind: wire::FAILURE,
            len: text.len() as u32,
            ..Default::default()
        };
        let mut out = std::io::stdout().lock();
        let _ = out
            .write_all(&header.encode())
            .and_then(|()| out.write_all(text));
        let _ = out.flush();
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
fn number(text: &str) -> u32 {
    text.parse().unwrap_or(1)
}

#[cfg(target_os = "linux")]
fn real(text: &str) -> f64 {
    text.parse().unwrap_or(0.0)
}

#[cfg(target_os = "linux")]
fn limit_memory(bytes: u64) {
    let limit = libc::rlimit {
        rlim_cur: bytes,
        rlim_max: bytes,
    };
    // SAFETY: passes a valid structure.
    unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) };
}

/// Prints `progress <fraction>` lines and one last line `<status> <message>`.
#[cfg(target_os = "linux")]
fn extract(
    archive: &str,
    output: &str,
    allow_fresh: bool,
    resume: bool,
    passwords: &[&str],
) -> Result<(), String> {
    use in_place_extraction::{InPlaceExtractionOptions, extract_in_place};
    let result = extract_in_place(
        InPlaceExtractionOptions {
            archive_path: archive.into(),
            output_path: output.into(),
            passwords: passwords.iter().map(|word| word.to_string()).collect(),
            allow_fresh,
            resume,
        },
        |fraction| println!("progress {fraction}"),
    );
    let message = result.message.unwrap_or_default().replace('\n', " ");
    println!("{} {message}", result.status);
    Ok(())
}
