//! Playlists and downloads for the isolated decoder. The launcher does all
//! network access and gives the decoder only bytes.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::Url;

const MAX_PLAYLIST: u64 = 4 << 20;
const MAX_SEGMENT: u64 = 128 << 20;
const MAX_FILE: u64 = 1 << 30;

pub struct Variant {
    pub height: u32,
    pub url: Url,
}

pub enum Source {
    Playlist {
        /// By height, the smallest first. One entry without a height for a
        /// playlist that has no renditions.
        variants: Vec<Variant>,
        audio: Option<Url>,
    },
    File(File),
}

/// One rendition.
pub struct Media {
    init: Option<Url>,
    /// Start time, length and address.
    pub segments: Vec<(f64, f64, Url)>,
}

fn client() -> io::Result<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .ok()
    });
    client
        .as_ref()
        .ok_or_else(|| io::Error::other("no network client"))
}

fn request(url: &Url) -> io::Result<reqwest::blocking::Response> {
    let answer = client()?.get(url.clone()).send();
    answer
        .and_then(|answer| answer.error_for_status())
        .map_err(|error| io::Error::other(error.without_url()))
}

fn download(url: &Url, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    request(url)?.take(limit + 1).read_to_end(&mut bytes)?;
    match bytes.len() as u64 > limit {
        true => Err(io::Error::other("the download is too large")),
        false => Ok(bytes),
    }
}

/// The API gives some addresses as http.
fn https(mut url: Url) -> io::Result<Url> {
    if url.scheme() == "http" {
        let _ = url.set_scheme("https");
    }
    match url.scheme() {
        "https" => Ok(url),
        _ => Err(io::Error::other("not a web address")),
    }
}

fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.split_once(&format!("{name}="))?.1;
    match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next(),
        None => rest.split(',').next(),
    }
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

fn parse_master(base: &Url, text: &str) -> io::Result<(Vec<Variant>, Option<Url>)> {
    let join = |uri: &str| base.join(uri).map_err(io::Error::other).and_then(https);
    let (mut variants, mut audio, mut pending) = (Vec::new(), None, None);
    for line in lines(text) {
        if line.starts_with("#EXT-X-STREAM-INF") {
            let size = attribute(line, "RESOLUTION").and_then(|size| size.split_once('x'));
            pending = Some(
                size.and_then(|(_, height)| height.parse().ok())
                    .unwrap_or(0),
            );
        } else if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            if let Some(uri) = attribute(line, "URI") {
                audio = Some(join(uri)?);
            }
        } else if !line.starts_with('#')
            && let Some(height) = pending.take()
        {
            variants.push(Variant {
                height,
                url: join(line)?,
            });
        }
    }
    variants.sort_by_key(|variant| variant.height);
    Ok((variants, audio))
}

fn parse_media(base: &Url, text: &str) -> io::Result<Media> {
    let join = |uri: &str| base.join(uri).map_err(io::Error::other).and_then(https);
    let mut media = Media {
        init: None,
        segments: Vec::new(),
    };
    let (mut start, mut length) = (0.0, 0.0);
    for line in lines(text) {
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            let seconds = info.split(',').next().and_then(|text| text.parse().ok());
            length = seconds
                .filter(|time: &f64| time.is_finite() && *time >= 0.0)
                .unwrap_or(0.0);
        } else if line.starts_with("#EXT-X-MAP:") {
            media.init = attribute(line, "URI").map(join).transpose()?;
        } else if line.starts_with("#EXT-X-BYTERANGE")
            || (line.starts_with("#EXT-X-KEY") && !line.contains("METHOD=NONE"))
        {
            return Err(io::Error::other("this kind of playlist is not supported"));
        } else if !line.starts_with('#') {
            media.segments.push((start, length, join(line)?));
            start += length;
        }
    }
    match media.segments.is_empty() {
        true => Err(io::Error::other("the playlist has no segments")),
        false => Ok(media),
    }
}

fn is_playlist(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    path.ends_with(".m3u8") || path.ends_with(".m3u")
}

/// Opens an address or the path of a local file.
pub fn open(address: &str) -> io::Result<Source> {
    if !address.contains("://") {
        let file = hydra_sandbox::hostile_fs::open_path(address.as_ref())?;
        return Ok(Source::File(file));
    }
    let url = https(Url::parse(address).map_err(io::Error::other)?)?;
    if !is_playlist(&url) {
        return download_file(&url).map(Source::File);
    }
    let bytes = download(&url, MAX_PLAYLIST)?;
    let text = String::from_utf8_lossy(&bytes);
    let (mut variants, audio) = parse_master(&url, &text)?;
    if variants.is_empty() {
        variants.push(Variant { height: 0, url });
    }
    Ok(Source::Playlist { variants, audio })
}

/// A file without a name, so that nothing is left after a crash.
fn download_file(url: &Url) -> io::Result<File> {
    let folder = std::env::temp_dir();
    let flags =
        rustix::fs::OFlags::TMPFILE | rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC;
    let mode = rustix::fs::Mode::from_raw_mode(0o600);
    let mut file: File = rustix::fs::open(folder, flags, mode)?.into();
    let written = io::copy(&mut request(url)?.take(MAX_FILE + 1), &mut file)?;
    if written > MAX_FILE {
        return Err(io::Error::other("the video is too large"));
    }
    file.flush()?;
    file.rewind()?;
    Ok(file)
}

/// The same file with a position of its own.
pub fn reopen(file: &File) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

impl Media {
    pub fn fetch(url: &Url) -> io::Result<Media> {
        let bytes = download(url, MAX_PLAYLIST)?;
        parse_media(url, &String::from_utf8_lossy(&bytes))
    }

    pub fn duration(&self) -> f64 {
        let last = self.segments.last();
        last.map_or(0.0, |(start, length, _)| start + length)
    }

    /// The segment that holds `time`.
    pub fn index_at(&self, time: f64) -> usize {
        let found = self
            .segments
            .iter()
            .rposition(|(start, ..)| *start <= time + 1e-3);
        found.unwrap_or(0)
    }

    pub fn init(&self) -> io::Result<Vec<u8>> {
        match &self.init {
            Some(url) => download(url, MAX_SEGMENT),
            None => Ok(Vec::new()),
        }
    }

    pub fn segment(&self, index: usize) -> io::Result<Vec<u8>> {
        download(&self.segments[index].2, MAX_SEGMENT)
    }
}

/// The smallest rendition that is at least `wanted` high.
pub fn pick(variants: &[Variant], wanted: u32) -> &Variant {
    let found = variants.iter().find(|variant| variant.height >= wanted);
    found.unwrap_or_else(|| variants.last().expect("a playlist has a rendition"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_are_read() {
        let base = Url::parse("https://video.example/a/master.m3u8?t=1").unwrap();
        let text = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"audio.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=1920x1080,AUDIO=\"a\"\nbig.m3u8\n\
            #EXT-X-STREAM-INF:RESOLUTION=640x360\nhttp://cdn.example/small.m3u8\n";
        let (variants, audio) = parse_master(&base, text).unwrap();
        assert_eq!(
            audio.unwrap().as_str(),
            "https://video.example/a/audio.m3u8"
        );
        let found: Vec<_> = variants
            .iter()
            .map(|v| (v.height, v.url.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (360, "https://cdn.example/small.m3u8"),
                (1080, "https://video.example/a/big.m3u8")
            ]
        );
        assert_eq!(pick(&variants, 720).height, 1080);
        assert_eq!(pick(&variants, 4000).height, 1080);

        let text =
            "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4.0,\n1.m4s\n#EXTINF:2.5,\n2.m4s\n";
        let media = parse_media(&base, text).unwrap();
        assert_eq!(media.duration(), 6.5);
        assert_eq!(
            (
                media.index_at(3.9),
                media.index_at(4.0),
                media.index_at(99.0)
            ),
            (0, 1, 1)
        );
    }

    #[test]
    fn hostile_playlists_are_refused() {
        let base = Url::parse("https://video.example/a.m3u8").unwrap();
        for text in [
            "#EXTM3U\n",
            "#EXTINF:4,\nfile:///etc/passwd\n",
            "#EXTINF:4,\ndata:text/plain,x\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"file:///etc/passwd\"\n#EXTINF:4,\na.ts\n",
            "#EXTINF:4,\n#EXT-X-BYTERANGE:5@0\na.ts\n",
        ] {
            assert!(parse_media(&base, text).is_err(), "{text}");
        }
        let endless = parse_media(&base, "#EXTINF:inf,\na.ts\n#EXTINF:nan,\nb.ts\n").unwrap();
        assert_eq!(endless.duration(), 0.0);
        assert!(open("file:///etc/passwd").is_err());
        assert!(open("concat://a").is_err());
    }
}
