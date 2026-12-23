//! Loads the nft ruleset into the network namespace of a game, from outside.
//!
//! seccomp denies netfilter sockets inside the sandbox. The network wrapper
//! sends the identity of its namespace over a socket. The launcher finds a
//! process of that namespace in the tree of the sandbox, pins its user and
//! network namespaces as open files and runs nft there through nsenter. The
//! ruleset never enters the sandbox.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::network::NftLoad;
use crate::tool;

const REQUEST_LIMIT: Duration = Duration::from_secs(15);
const TOOL_LIMIT: Duration = Duration::from_secs(10);
const MAX_REQUEST: usize = 128;
const MAX_DEPTH: usize = 32;

/// `netns net:[<inode>]`, and nothing else.
fn parse_request(line: &str) -> Option<u64> {
    let digits = line.strip_prefix("netns net:[")?.strip_suffix(']')?;
    let valid = (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    digits.parse().ok().filter(|_| valid)
}

/// Parent out of `/proc/<pid>/stat`. The command name can hold spaces and
/// parentheses, so the fields start after the last ")".
fn parse_parent(stat: &str) -> Option<u32> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace()
        .nth(1)?
        .parse()
        .ok()
        .filter(|pid| *pid > 0)
}

trait Proc {
    fn pids(&self) -> Vec<u32>;
    fn netns(&self, pid: u32) -> Option<u64>;
    fn parent(&self, pid: u32) -> Option<u32>;
}

struct RealProc;

impl Proc for RealProc {
    fn pids(&self) -> Vec<u32> {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect()
    }
    fn netns(&self, pid: u32) -> Option<u64> {
        Some(fs::metadata(format!("/proc/{pid}/ns/net")).ok()?.ino())
    }
    fn parent(&self, pid: u32) -> Option<u32> {
        parse_parent(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }
}

/// The lowest pid in the namespace that descends from `root`: the placeholder,
/// which starts first.
fn select_pid(namespace: u64, root: u32, proc: &dyn Proc) -> Option<u32> {
    let descends = |pid: u32| {
        std::iter::successors(Some(pid), |pid| proc.parent(*pid))
            .take(MAX_DEPTH + 1)
            .skip(1)
            .any(|parent| parent == root)
    };
    let mut pids = proc.pids();
    pids.sort_unstable();
    pids.into_iter()
        .find(|pid| *pid != root && proc.netns(*pid) == Some(namespace) && descends(*pid))
}

/// Opens the user and network namespaces of `pid`. A pid can be reused between
/// two opens, so the open file must show the namespace, and the pid must still
/// show it after the second open.
fn pin(pid: u32, namespace: u64, proc: &dyn Proc) -> io::Result<(File, File)> {
    let net = File::open(format!("/proc/{pid}/ns/net"))?;
    if net.metadata()?.ino() != namespace {
        return Err(io::Error::other(
            "the process is not in the requested namespace",
        ));
    }
    let user = File::open(format!("/proc/{pid}/ns/user"))?;
    if proc.netns(pid) != Some(namespace) {
        return Err(io::Error::other(
            "the pid changed while its namespaces were opened",
        ));
    }
    Ok((user, net))
}

fn load(root: u32, namespace: u64, load: &NftLoad) -> Result<(), String> {
    if RealProc.netns(std::process::id()) == Some(namespace) {
        return Err("the request names the launcher's own network namespace".into());
    }
    let pid = select_pid(namespace, root, &RealProc)
        .ok_or_else(|| format!("no process found in net:[{namespace}]"))?;
    let (user, net) = pin(pid, namespace, &RealProc)
        .map_err(|error| format!("cannot pin the namespaces of pid {pid}: {error}"))?;
    let nft = |args: &[&str], input: Option<String>| {
        let fds = [user.as_raw_fd(), net.as_raw_fd()];
        let mut command = Command::new(&load.nsenter);
        command
            .arg(format!("--user=/proc/self/fd/{}", fds[0]))
            .arg(format!("--net=/proc/self/fd/{}", fds[1]))
            .args(["--preserve-credentials", "--keep-caps", "--"])
            .arg(&load.nft)
            .args(args)
            .stdin(Stdio::null());
        // SAFETY: fcntl is async-signal-safe; both files outlive the spawn.
        unsafe {
            command.pre_exec(move || {
                for fd in fds {
                    if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let output = tool::run(command, input, TOOL_LIMIT)
            .map_err(|error| format!("nsenter could not run: {error}"))?;
        match output.success {
            true => Ok(output.stdout),
            false => Err(format!(
                "nft failed: {}",
                output.stderr.trim().chars().take(300).collect::<String>()
            )),
        }
    };
    nft(&["-f", "-"], Some(load.ruleset.clone()))?;
    let listed = nft(&["list", "table", "inet", "hydra_egress"], None)?;
    match listed.contains("hydra_egress") {
        true => Ok(()),
        false => Err("the loaded nft table is not there".into()),
    }
}

fn read_request(socket: &mut UnixStream, limit: Duration) -> Result<u64, String> {
    let deadline = Instant::now() + limit;
    let mut data = Vec::new();
    loop {
        if let Some(end) = data.iter().position(|byte| *byte == b'\n') {
            return std::str::from_utf8(&data[..end])
                .ok()
                .and_then(parse_request)
                .ok_or_else(|| "malformed egress request".into());
        }
        if data.len() > MAX_REQUEST {
            return Err("the egress request is too long".into());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || socket.set_read_timeout(Some(left)).is_err() {
            return Err("no egress request in time".into());
        }
        let mut chunk = [0; MAX_REQUEST];
        match socket.read(&mut chunk) {
            Ok(0) => return Err("the sandbox closed its control socket".into()),
            Ok(count) => data.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err("no egress request in time".into()),
        }
    }
}

/// Serves the one request of the wrapper of the sandbox `root`. The wrapper
/// starts the program only on `nft-ok`.
pub fn serve(mut socket: UnixStream, root: u32, nft: &NftLoad) -> Result<(), String> {
    let result =
        read_request(&mut socket, REQUEST_LIMIT).and_then(|namespace| load(root, namespace, nft));
    let reply: &[u8] = if result.is_ok() {
        b"nft-ok\n"
    } else {
        b"fail\n"
    };
    let _ = socket.write_all(reply);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn requests_have_one_shape() {
        assert_eq!(parse_request("netns net:[4026531840]"), Some(4_026_531_840));
        for bad in [
            "",
            "netns net:[]",
            "netns net:[+5]",
            "netns net:[ 5]",
            "netns net:[5] ",
            "netns net:[5]x",
            "netns user:[5]",
            "netns  net:[5]",
            "netns net:[123456789012345678901]",
        ] {
            assert_eq!(parse_request(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_request_is_bounded() {
        let ask = |bytes: &[u8]| {
            let (mut ours, theirs) = UnixStream::pair().unwrap();
            ours.write_all(bytes).unwrap();
            let mut theirs = theirs;
            read_request(&mut theirs, Duration::from_millis(50))
        };
        assert_eq!(ask(b"netns net:[7]\nmore"), Ok(7));
        assert!(ask(&[b'x'; 200]).unwrap_err().contains("long"));
        assert!(ask(b"netns").unwrap_err().contains("time"));
        assert!(ask(b"\xff\n").unwrap_err().contains("malformed"));
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        drop(ours);
        assert!(
            read_request(&mut theirs, REQUEST_LIMIT)
                .unwrap_err()
                .contains("closed")
        );
    }

    #[test]
    fn the_parent_is_after_the_command_name() {
        assert_eq!(parse_parent("5 (a) S 1 (x) R 42 5 5"), Some(42));
        assert_eq!(parse_parent("5 (bash) S 7 5"), Some(7));
        assert_eq!(parse_parent("5 (bash) S 0 5"), None);
        assert_eq!(parse_parent("5"), None);
    }

    struct Fake(HashMap<u32, (u32, u64)>);

    impl Proc for Fake {
        fn pids(&self) -> Vec<u32> {
            self.0.keys().copied().collect()
        }
        fn netns(&self, pid: u32) -> Option<u64> {
            Some(self.0.get(&pid)?.1)
        }
        fn parent(&self, pid: u32) -> Option<u32> {
            Some(self.0.get(&pid)?.0)
        }
    }

    #[test]
    fn only_the_own_tree_is_searched() {
        // pid: (parent, namespace)
        let proc = Fake(HashMap::from([
            (10, (1, 1)),
            (11, (10, 1)),
            (12, (11, 9)),
            (13, (11, 9)),
            (5, (1, 9)),
            (20, (21, 7)),
            (21, (20, 7)),
        ]));
        assert_eq!(select_pid(9, 10, &proc), Some(12));
        assert_eq!(select_pid(9, 12, &proc), None);
        assert_eq!(select_pid(8, 10, &proc), None);
        assert_eq!(select_pid(7, 10, &proc), None, "a loop of parents ends");
    }

    #[test]
    fn a_pin_needs_the_right_namespace() {
        let own = std::process::id();
        let namespace = RealProc.netns(own).unwrap();
        assert!(pin(own, namespace, &RealProc).is_ok());
        assert!(pin(own, namespace + 1, &RealProc).is_err());
        // the pid shows another namespace after the open: it was reused
        let changed = Fake(HashMap::from([(own, (1, namespace + 1))]));
        let error = pin(own, namespace, &changed).unwrap_err().to_string();
        assert!(error.contains("changed"), "{error}");
    }

    #[test]
    fn the_own_namespace_is_refused() {
        let own = std::process::id();
        let nft = NftLoad {
            nft: "/nonexistent".into(),
            nsenter: "/nonexistent".into(),
            ruleset: String::new(),
        };
        let error = load(own, RealProc.netns(own).unwrap(), &nft).unwrap_err();
        assert!(error.contains("own network namespace"), "{error}");
    }
}
