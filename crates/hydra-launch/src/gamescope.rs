//! gamescope around a game: its own X server, at the size of the display.

use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;

use hydra_sandbox::trusted_bin;

use crate::args::LaunchCommand;

/// The display that shows the launcher, in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    /// 0 when it is not known.
    pub refresh: u32,
}

static DISPLAY: Mutex<Option<Display>> = Mutex::new(None);

/// The app reports the display of its main window here.
pub fn set_display(display: Display) {
    *DISPLAY.lock().unwrap_or_else(|e| e.into_inner()) = Some(display);
}

/// A second gamescope inside a session (Steam Deck gaming mode) cannot open its
/// display.
pub fn session_active() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").as_deref() == Ok("gamescope")
}

/// With a Wayland session gamescope needs no X server of the session.
pub fn wayland_session() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()) {
        return true;
    }
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return false;
    };
    std::fs::read_dir(runtime).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            name.as_encoded_bytes().starts_with(b"wayland-")
        })
    })
}

/// The game's own choice, else on when gamescope is installed.
pub fn wanted(choice: Option<bool>) -> bool {
    choice.unwrap_or(true) && !session_active() && trusted_bin::resolve("gamescope").is_some()
}

/// The active mode of `xrandr --current`: "   3440x1440    119.98*+  59.97".
fn parse_xrandr(output: &str) -> Option<Display> {
    output.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (width, height) = words.next()?.split_once('x')?;
        let rate = words.find(|word| word.contains('*'))?;
        let rate: f64 = rate.split('*').next()?.parse().ok()?;
        Some(Display {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            refresh: rate.round() as u32,
        })
    })
}

fn xrandr() -> Option<Display> {
    let output = hydra_core::process::host_tool(hydra_core::process::Tool::Xrandr)
        .ok()?
        .arg("--current")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_xrandr(&String::from_utf8_lossy(&output.stdout))
}

/// The size comes from the app. xrandr knows the refresh rate that a Wayland
/// session does not tell.
fn combine(app: Option<Display>, xrandr: Option<Display>) -> Option<Display> {
    let mut display = app.filter(|d| d.width > 0 && d.height > 0).or(xrandr)?;
    if display.refresh == 0 {
        display.refresh = xrandr.map_or(0, |d| d.refresh);
    }
    Some(display)
}

fn arguments(binary: &Path, display: Option<Display>) -> Vec<String> {
    let mut words = vec![binary.to_string_lossy().into_owned(), "-f".into()];
    // Without a size gamescope renders at 1280x720.
    if let Some(display) = display {
        let (width, height) = (display.width.to_string(), display.height.to_string());
        for (flag, value) in [
            ("-W", &width),
            ("-H", &height),
            ("-w", &width),
            ("-h", &height),
        ] {
            words.extend([flag.to_string(), value.clone()]);
        }
        if display.refresh > 0 {
            words.extend(["-r".into(), display.refresh.to_string()]);
        }
    }
    words.push("--".into());
    words
}

pub fn wrapper() -> Option<Vec<String>> {
    let binary = trusted_bin::resolve("gamescope")?;
    let app = *DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    Some(arguments(&binary, combine(app, xrandr())))
}

/// `gamemoderun` stays outside, as it was. A command that is gamescope already
/// keeps the user's own arguments.
pub fn wrap(wrapper: Vec<String>, command: LaunchCommand) -> LaunchCommand {
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let mut words: Vec<String> = std::iter::once(command.command)
        .chain(command.args)
        .collect();
    let at = usize::from(name(&words[0]) == "gamemoderun" && words.len() > 1);
    if name(&words[at]) != "gamescope" {
        words.splice(at..at, wrapper);
    }
    LaunchCommand {
        command: words.remove(0),
        args: words,
        env: command.env,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XRANDR: &str = "Screen 0: minimum 16 x 16, current 3440 x 1440\nDP-1 connected primary 3440x1440+0+0\n   3440x1440    119.98*+\n   2560x1440    119.95\n";

    #[test]
    fn the_active_mode_is_read() {
        let mode = Display {
            width: 3440,
            height: 1440,
            refresh: 120,
        };
        assert_eq!(parse_xrandr(XRANDR), Some(mode));
        assert_eq!(parse_xrandr("nothing"), None);
        let app = Display {
            width: 3840,
            height: 2160,
            refresh: 0,
        };
        let both = combine(Some(app), Some(mode)).unwrap();
        assert_eq!((both.width, both.refresh), (3840, 120));
        assert_eq!(combine(Some(Display::default()), Some(mode)), Some(mode));
        assert_eq!(combine(None, None), None);
    }

    #[test]
    fn arguments_carry_the_native_size() {
        let line = |display| arguments(Path::new("/usr/bin/gamescope"), display).join(" ");
        assert_eq!(line(None), "/usr/bin/gamescope -f --");
        let display = Display {
            width: 1280,
            height: 800,
            refresh: 0,
        };
        assert_eq!(
            line(Some(display)),
            "/usr/bin/gamescope -f -W 1280 -H 800 -w 1280 -h 800 --"
        );
    }

    #[test]
    fn the_wrapper_goes_inside_gamemode_and_never_twice() {
        let command = |words: &[&str]| LaunchCommand {
            command: words[0].into(),
            args: words[1..].iter().map(|word| word.to_string()).collect(),
            env: Default::default(),
        };
        let line = |words: &[&str]| {
            let wrapped = wrap(
                vec!["/usr/bin/gamescope".into(), "--".into()],
                command(words),
            );
            [vec![wrapped.command], wrapped.args].concat().join(" ")
        };
        assert_eq!(line(&["game"]), "/usr/bin/gamescope -- game");
        assert_eq!(
            line(&["gamemoderun", "mangohud", "game"]),
            "gamemoderun /usr/bin/gamescope -- mangohud game"
        );
        assert_eq!(
            line(&["gamescope", "-w", "1", "--", "game"]),
            "gamescope -w 1 -- game"
        );
    }
}
