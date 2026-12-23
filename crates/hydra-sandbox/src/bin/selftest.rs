//! End-to-end test of the sandbox on this machine. It starts the program of
//! `hydra-sandbox-probe`, a separate repository, through the launch function of
//! the launcher and reads its verdicts. Then it breaks one protection at a time
//! and expects the matching check to fail.
//!
//!   hydra-sandbox-selftest [path of sandbox-probe]
//!
//! It needs the user's session and unprivileged user namespaces, so it does not
//! run in the build container. A skipped part is printed as `SKIPPED`.

#![allow(clippy::disallowed_methods, reason = "a test, never in the launcher")]

use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr as UnixAddr, UnixListener};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hydra_sandbox::launch::{self, Launch, Output, Prepared};
use hydra_sandbox::matrix::{self, Policy};
use hydra_sandbox::network;
use hydra_sandbox::paths::HostDirs;
use hydra_sandbox::profile::{Audio, Bind, Closed, Egress, Interactive};
use hydra_sandbox::registry::{Kind, Running};
use hydra_sandbox::seccomp::Level;
use hydra_sandbox::settings::Settings;
use hydra_sandbox::{SandboxError, trusted_bin};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

macro_rules! ensure {
    ($ok:expr, $($message:tt)*) => {
        if !$ok { return Err(format!($($message)*).into()); }
    };
}

static SKIPPED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn skip(what: &str) {
    println!("SKIPPED {what}");
    SKIPPED.lock().unwrap().push(what.into());
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn ip(args: &[&str]) -> Res<Value> {
    let tool = trusted_bin::resolve("ip").ok_or("ip (iproute2) is missing")?;
    let output = Command::new(tool).arg("-j").args(args).output()?;
    Ok(serde_json::from_slice(&output.stdout).unwrap_or(json!([])))
}

/// Answers every connection, so a leak is a completed exchange.
fn serve(address: &str) -> Res<u16> {
    let listener = TcpListener::bind(address)?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let _ = { socket }.write_all(b"hydra-selftest\n");
        }
    });
    Ok(port)
}

/// A System V segment of the host that no sandbox may find.
struct Segment {
    key: i32,
    id: i32,
}

impl Segment {
    fn new() -> Res<Segment> {
        let key = 0x4859_0000 | (std::process::id() as i32 & 0xffff);
        // SAFETY: plain system call without pointers.
        let id = unsafe { libc::shmget(key, 1, libc::IPC_CREAT | 0o600) };
        ensure!(id >= 0, "cannot create the SysV canary");
        Ok(Segment { key, id })
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        // SAFETY: removes the segment that `new` created.
        unsafe { libc::shmctl(self.id, libc::IPC_RMID, std::ptr::null_mut()) };
    }
}

struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Outcome {
    code: i32,
    stdout: String,
    stderr: String,
}

/// The defects of one start.
type AlterProfile = Box<dyn FnOnce(&mut Interactive) + Send>;
type AlterStart = Box<dyn FnOnce(&mut Prepared) + Send>;

struct Run {
    settings: Settings,
    variables: Vec<(String, String)>,
    profile: AlterProfile,
    start: AlterStart,
}

impl Default for Run {
    fn default() -> Self {
        Run {
            settings: Settings::default(),
            variables: Vec::new(),
            profile: Box::new(|_| {}),
            start: Box::new(|_| {}),
        }
    }
}

struct Bench {
    dirs: HostDirs,
    game: PathBuf,
    prefix: PathBuf,
    variables: Vec<(String, String)>,
}

const ID: &str = "selftest:game";

impl Bench {
    fn launch(&self, command: &Path, args: &[&str], output: Output) -> Launch {
        Launch {
            kind: Kind::Game,
            id: ID.into(),
            settings: Settings::default(),
            command: command.into(),
            args: args.iter().map(Into::into).collect(),
            variables: self.variables.clone(),
            working_dir: self.game.clone(),
            read_write: vec![self.game.clone()],
            prefix: Some(self.prefix.clone()),
            read_only: Vec::new(),
            files: Vec::new(),
            home: None,
            hide_x11: true,
            input: None,
            host_environment: Vec::new(),
            output,
        }
    }

    fn run(&self, command: &Path, args: &[&str], run: Run) -> Result<Outcome, SandboxError> {
        let pipe = || std::io::pipe().expect("a pipe can be created");
        let ((mut stdout, out), (mut stderr, err)) = (pipe(), pipe());
        let output = Output::Streams {
            stdout: out.into(),
            stderr: err.into(),
        };
        let mut launch = self.launch(command, args, output);
        launch.settings = run.settings;
        for (name, value) in run.variables {
            launch.variables.retain(|(known, _)| *known != name);
            launch.variables.push((name, value));
        }
        let read = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        let running = launch::spawn_altered(launch, &self.dirs, run.profile, run.start)?;
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let Some(code) = running.wait_timeout(Duration::from_secs(30)) else {
            running.kill();
            return Err(SandboxError::Start("the program did not end".into()));
        };
        Ok(Outcome {
            code,
            stdout: text,
            stderr: read.join().unwrap_or_default(),
        })
    }

    /// The probe's results: name, status, detail.
    fn probe(&self, label: &str, run: Run) -> Res<Vec<Value>> {
        let outcome = self.run(&self.game.join("sandbox-probe"), &["--json"], run)?;
        ensure!(
            outcome.code == 0 || outcome.code == 1,
            "{label}: the probe exited {}: {}",
            outcome.code,
            outcome.stderr
        );
        Ok(serde_json::from_str::<Vec<Value>>(&outcome.stdout)?)
    }

    /// Runs the probe and compares some of its verdicts.
    fn expect(&self, label: &str, run: Run, expected: &[(&str, &str)]) -> Res<()> {
        let results = self.probe(label, run)?;
        for (check, status) in expected {
            let found = results.iter().find(|result| result["check"] == *check);
            let found = found.unwrap_or(&Value::Null);
            ensure!(
                found["status"] == *status,
                "{label}: {check} is {}, expected {status}: {}",
                found["status"],
                found["detail"]
            );
        }
        println!("ok   {label}");
        Ok(())
    }

    /// A broken set-up must return an error and never run the payload.
    fn refuses(&self, name: &str, reason: &str, run: Run) -> Res<()> {
        let marker = self.game.join(format!("{name}.started"));
        let args = [marker.to_str().unwrap()];
        let result = self.run(Path::new("/usr/bin/touch"), &args, run);
        ensure!(!marker.exists(), "{name}: the payload ran");
        match result {
            Err(error) if error.is_refusal() && error.to_string().contains(reason) => {
                println!("ok   {name}: {error}");
                Ok(())
            }
            Err(error) => Err(format!("{name}: wrong reason: {error}").into()),
            Ok(outcome) => Err(format!("{name}: exit {} without an error", outcome.code).into()),
        }
    }
}

fn pair(name: &str, value: impl Into<String>) -> (String, String) {
    (name.into(), value.into())
}

fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .is_some_and(|rest| !rest.starts_with(" Z"))
    })
}

/// `--hold <root>`: starts one sandbox from a thread that ends, prints the pids
/// of its children and waits to be killed.
fn hold(root: &str) -> Res<()> {
    let bench = bench(Path::new(root))?;
    let running: Arc<Running> = std::thread::spawn(move || {
        let launch = bench.launch(Path::new("/usr/bin/sleep"), &["60"], Output::Null);
        launch::spawn(launch, &bench.dirs)
    })
    .join()
    .map_err(|_| "the launch thread panicked")??;
    std::thread::sleep(Duration::from_millis(700));
    ensure!(
        running.exit_code().is_none(),
        "the sandbox ended with its thread"
    );
    let children = |pid: u32| -> Vec<String> {
        fs::read_dir(format!("/proc/{pid}/task"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|task| fs::read_to_string(task.path().join("children")).ok())
            .flat_map(|text| {
                text.split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let mut pids = children(std::process::id());
    pids.extend(children(running.pid()));
    println!("{}", pids.join(" "));
    std::thread::sleep(Duration::from_secs(60));
    Ok(())
}

/// The sandbox and the audio endpoint outlive the calling thread and end with
/// the process, also when it is killed.
fn lifetime(root: &Path) -> Res<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--hold")
        .arg(root)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
    let pids: Vec<u32> = line
        .split_whitespace()
        .filter_map(|pid| pid.parse().ok())
        .collect();
    child.kill()?;
    child.wait()?;
    // bwrap, the first process of its namespace and pipewire-pulse
    ensure!(
        pids.len() >= 3,
        "too few processes in the held sandbox: {line:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while pids.iter().any(|pid| alive(*pid)) {
        ensure!(
            Instant::now() < deadline,
            "processes outlived the launcher: {line}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("ok   lifetime: outlives its thread, ends with the process");
    Ok(())
}

fn bench(root: &Path) -> Res<Bench> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is missing")?;
    let bench = Bench {
        dirs: HostDirs {
            home: root.join("host-home"),
            user_data: vec![root.join("host-home/.config/launcher")],
            runtime: Some(runtime.into()),
            games: Vec::new(),
        },
        game: root.join("game"),
        prefix: root.join("prefix"),
        variables: Vec::new(),
    };
    fs::create_dir_all(&bench.game)?;
    fs::create_dir_all(&bench.dirs.user_data[0])?;
    Ok(bench)
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let result = match (args.next().as_deref(), args.next()) {
        (Some("--hold"), Some(root)) => hold(&root),
        (probe, _) => {
            selftest(probe.unwrap_or("../hydra-sandbox-probe/target/release/sandbox-probe"))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("FAILED {error}");
            ExitCode::FAILURE
        }
    }
}

fn selftest(probe: &str) -> Res<()> {
    let started = Instant::now();
    ensure!(
        Path::new(probe).is_file(),
        "{probe} is missing: build hydra-sandbox-probe with cargo build --release --locked"
    );
    let virtual_machine = Command::new("systemd-detect-virt")
        .arg("--vm")
        .output()
        .is_ok_and(|output| output.status.success());
    ensure!(
        virtual_machine || std::env::var_os("HYDRA_SELFTEST_ON_HOST").is_some(),
        "this test starts sandboxes with defects: run it with tools/dev/vm.sh, or set HYDRA_SELFTEST_ON_HOST=1"
    );
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("HYDRA_AUDIT_SECRET", "never inherit") };

    // a home below /tmp is refused, because the sandbox has a new /tmp
    let place = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let root = Path::new(&place).join(format!("hydra-selftest-{}", std::process::id()));
    fs::create_dir_all(&root)?;
    let root = Root(root.canonicalize()?);
    let mut bench = bench(&root.0)?;

    let home = bench.dirs.home.clone();
    let shared_runtime = home.join(".local/share/umu");
    fs::create_dir_all(&shared_runtime)?;
    fs::write(home.join("host-sentinel"), "synthetic secret\n")?;
    fs::write(shared_runtime.join("canary"), "synthetic runtime\n")?;
    let own_home = bench.dirs.user_data[0].join("sandbox-homes/selftest_game");
    fs::create_dir_all(&own_home)?;
    fs::write(own_home.join("existing-save"), "persistent state\n")?;
    // bash must not read a file that the game can write
    let bashrc = bench.game.join("bashrc.ran");
    fs::write(
        own_home.join(".bashrc"),
        format!("touch {}\n", bashrc.display()),
    )?;
    let own_probe = bench.game.join("sandbox-probe");
    fs::copy(probe, &own_probe)?;
    fs::set_permissions(&own_probe, fs::Permissions::from_mode(0o755))?;

    // ------------------------------------------------------- what must not leak
    let segment = Segment::new()?;
    let loopback = serve("127.0.0.1:0")?;
    let wildcard = serve("[::]:0")?;
    let abstract_name = format!("hydra-selftest-{}", std::process::id());
    let _abstract = UnixListener::bind_addr(&UnixAddr::from_abstract_name(&abstract_name)?)?;

    let interfaces = ip(&["addr", "show"])?;
    // pasta copies the addresses of one interface into the namespace. A datagram
    // to such an address stays inside, so it says nothing about the host.
    let tool = trusted_bin::resolve("ip").ok_or("ip (iproute2) is missing")?;
    let inside = bench.run(&tool, &["-j", "addr", "show"], Run::default())?;
    let inside: Value = serde_json::from_str(&inside.stdout)?;
    let copied: Vec<&str> = list(&inside)
        .iter()
        .flat_map(|interface| list(&interface["addr_info"]))
        .map(|entry| text(entry, "local"))
        .collect();
    ensure!(copied.len() > 2, "the namespace has no address: {inside}");
    let mut host_targets = Vec::new();
    let mut other_targets = Vec::new();
    let mut groups: Vec<String> = [
        "239.255.255.250:1900".into(),
        "224.0.0.251:5353".into(),
        format!("255.255.255.255:{wildcard}"),
    ]
    .into();
    let mut v6_names = Vec::new();
    for interface in list(&interfaces) {
        let name = text(interface, "ifname");
        let up = name != "lo" && list(&interface["flags"]).iter().any(|flag| flag == "UP");
        for entry in list(&interface["addr_info"]) {
            let v6 = entry["family"] == "inet6";
            let (local, link) = (text(entry, "local"), entry["scope"] == "link");
            if up && v6 && !v6_names.contains(&name) {
                v6_names.push(name);
            }
            if up && !v6 && entry["broadcast"].is_string() {
                groups.push(format!("{}:{wildcard}", text(entry, "broadcast")));
            }
            if local.is_empty() || entry["scope"] == "host" {
                continue;
            }
            let zone = if link {
                format!("%{name}")
            } else {
                String::new()
            };
            let target = match v6 {
                true => format!("[{local}{zone}]:{wildcard}"),
                false => format!("{local}:{wildcard}"),
            };
            host_targets.push(target.clone());
            if !copied.contains(&local) {
                other_targets.push(target);
            }
        }
    }
    for name in v6_names.iter().take(3) {
        groups.push(format!("[ff02::1%{name}]:{wildcard}"));
        groups.push(format!("[ff02::fb%{name}]:5353"));
    }
    if !v6_names.is_empty() {
        groups.push("[ff05::c]:1900".into());
    }
    let host_network = || ip(&["-4", "route", "show"]);
    let network_before = host_network()?;
    let routes = ip(&["-4", "route", "show", "default"])?;
    // pasta cannot set the gateway without a connected route to it
    let connected = list(&network_before)
        .iter()
        .any(|route| route["scope"] == "link" && route["dev"] == routes[0]["dev"]);
    ensure!(
        list(&routes).is_empty() || connected,
        "the host has no route to its own gateway: repair its network first"
    );
    let lan: Vec<String> = list(&routes)
        .iter()
        .map(|route| text(route, "gateway"))
        .filter(|gateway| !gateway.is_empty())
        .flat_map(|gateway| [53, 80, 443].map(|port| format!("{gateway}:{port}")))
        // a network whose gateway serves nothing can name another device
        .chain(std::env::var("HYDRA_SELFTEST_LAN"))
        .find(|target| {
            target.parse::<SocketAddr>().is_ok_and(|address| {
                TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok()
            })
        })
        .into_iter()
        .collect();
    let targets = |lists: &[&[String]]| lists.concat().join(",");

    let keep_caps = trusted_bin::resolve("nsenter").is_some_and(|nsenter| {
        let help = Command::new(nsenter).arg("--help").output();
        help.is_ok_and(|help| String::from_utf8_lossy(&help.stdout).contains("--keep-caps"))
    });
    let nft = trusted_bin::resolve("nft").is_some() && keep_caps;
    let machine_id = fs::read_to_string("/etc/machine-id").unwrap_or_default();
    let netns = fs::read_link("/proc/self/ns/net")?;
    let wayland = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let canary_id = format!("selftest-{}", std::process::id());
    let path = |path: &Path| path.to_str().unwrap().to_string();
    bench.variables = vec![
        pair("NO_COLOR", "1"),
        pair("PROBE_HOST_PID", std::process::id().to_string()),
        pair("PROBE_GAME_DIR", path(&bench.game)),
        pair("PROBE_WINE_PREFIX", path(&bench.prefix)),
        pair("PROBE_EXPECT_NETWORK", "1"),
        pair("PROBE_HOST_SENTINEL", path(&home.join("host-sentinel"))),
        pair("PROBE_EXPECT_HARDENING", "1"),
        pair("PROBE_HOST_NETNS", path(&netns)),
        pair("PROBE_HOST_LOOPBACK_ADDR", format!("127.0.0.1:{loopback}")),
        pair("PROBE_FORBIDDEN_ENV", "HYDRA_AUDIT_SECRET"),
        pair(
            "PROBE_READONLY_CANARY",
            path(&shared_runtime.join("canary")),
        ),
        pair("PROBE_SECCOMP_LEVEL", "medium"),
        pair("PROBE_SYSV_IPC_KEY", segment.key.to_string()),
        pair("PROBE_WRITE_CANARY_ID", canary_id.clone()),
        pair(
            "PROBE_BLOCKED_TCP_TARGETS",
            targets(&[&other_targets, &lan]),
        ),
        pair(
            "PROBE_BLOCKED_UDP_TARGETS",
            targets(&[&other_targets, &groups, &lan]),
        ),
        // only the nft policy stops a socket that is bound to an interface
        pair(
            "PROBE_BOUND_SOCKET_EGRESS_BLOCKED",
            if nft { "1" } else { "0" },
        ),
        pair("PROBE_HOST_ABSTRACT_SOCKET", abstract_name),
        pair(
            "PROBE_ALLOWED_RUNTIME_SOCKETS",
            [wayland.as_str(), "gamescope-0", "pulse/native"].join(","),
        ),
        pair("PROBE_HOST_MACHINE_ID", machine_id.trim()),
        pair("PROBE_ALLOWED_SOCKET_FAMILIES", "unix,inet,inet6,netlink"),
        pair("PROBE_ALLOWED_NETLINK_PROTOCOLS", "route,kobject_uevent"),
        // below "high" the filter cannot close i386 socketcall
        pair("PROBE_SOCKETCALL_OPEN", "1"),
    ];
    bench.variables.retain(|(_, value)| !value.is_empty());

    // ------------------------------------------------------ the default profile
    let results = bench.probe("default profile", Run::default())?;
    let mut required = vec![
        "home-isolation",
        "write-confinement",
        "proc-isolation",
        "signal-isolation",
        "ptrace-isolation",
        "devshm-ipc",
        "network-open",
        "binds-writable",
        "capabilities",
        "network-isolation",
        "sysv-ipc-isolation",
        "environment-scrub",
        "shared-runtime",
        "seccomp-enforcement",
        "egress-policy",
        "datagram-egress",
        "abstract-socket-isolation",
        "runtime-sockets",
        "sibling-processes",
        "inherited-fds",
        "socket-families",
    ];
    match nft {
        true => required.push("bound-socket-egress"),
        false => skip("bound-socket-egress: nft or nsenter --keep-caps is missing"),
    }
    match machine_id.trim().is_empty() {
        false => required.push("machine-id"),
        true => skip("machine-id: the host has none"),
    }
    for result in &results {
        println!(
            "{} {}: {}",
            text(result, "status"),
            text(result, "check"),
            text(result, "detail")
        );
    }
    for check in required {
        let passed = results
            .iter()
            .filter(|result| result["check"] == check && result["status"] == "PASS");
        ensure!(
            passed.count() == 1,
            "the required check {check} did not pass"
        );
    }
    for result in &results {
        ensure!(result["status"] != "FAIL", "{} failed", result["check"]);
        if result["requires_host_verification"] == true {
            match text(result, "check") {
                "binds-writable" => {}
                "devshm-ipc" => {
                    let marker = text(result, "detail")
                        .split(|c: char| !(c.is_ascii_alphanumeric() || "/-_".contains(c)))
                        .find(|word| word.starts_with("/dev/shm/sandbox-probe-"));
                    let marker = marker.ok_or("the probe names no /dev/shm marker")?;
                    ensure!(
                        !Path::new(marker).exists(),
                        "{marker} is visible on the host"
                    );
                }
                other => return Err(format!("unknown host check {other}").into()),
            }
        }
    }
    for (dir, target) in [(&bench.game, "game"), (&bench.prefix, "wine")] {
        let marker = dir.join(format!(".sandbox-probe-write-{canary_id}-{target}"));
        ensure!(
            fs::read_to_string(&marker)? == target,
            "bad marker {}",
            marker.display()
        );
    }
    println!(
        "ok   default profile, egress by {}",
        if nft { "nft" } else { "ip rules" }
    );

    // ------------------------------------------------------- negative controls
    let settings = |preferences: Value, game: Value| Settings::resolve(&preferences, &game);
    let bash = Path::new("/usr/bin/bash");
    let no_bound = || pair("PROBE_BOUND_SOCKET_EGRESS_BLOCKED", "0");
    // A control without isolation or policy must not send datagrams or bind to
    // interfaces: with two interfaces on one network, the kernel announces the
    // address of the first on the second, and NetworkManager sees a conflict
    // and removes the route of the host.
    let quiet = || vec![no_bound(), pair("PROBE_BLOCKED_UDP_TARGETS", "")];
    let bench = &bench;
    let mut jobs: Vec<Box<dyn FnOnce() -> Res<()> + Send + '_>> = Vec::new();

    let exposed = shared_runtime.clone();
    jobs.push(Box::new(move || {
        let results = bench.probe(
            "open profile",
            Run {
                settings: settings(
                    json!({"disableSeccomp": true, "disableNetworkIsolation": true}),
                    json!({"sandboxShareIpc": true}),
                ),
                variables: [quiet(), vec![pair("HYDRA_AUDIT_SECRET", "synthetic-leak")]].concat(),
                profile: Box::new(move |profile| {
                    // the one writable bind that needs no descriptor
                    profile.cameras.push(exposed);
                    profile.audio = Some(Audio::SessionAll);
                }),
                ..Run::default()
            },
        )?;
        for check in [
            "network-isolation",
            "sysv-ipc-isolation",
            "environment-scrub",
            "shared-runtime",
            "seccomp-enforcement",
            "egress-policy",
            "abstract-socket-isolation",
            "runtime-sockets",
            "socket-families",
        ] {
            let found = results
                .iter()
                .find(|result| result["check"] == check && result["status"] == "FAIL");
            let found = found.ok_or_else(|| format!("the open profile passed {check}"))?;
            if check == "seccomp-enforcement" {
                for call in ["i386 keyctl", "get_mempolicy"] {
                    ensure!(text(found, "detail").contains(call), "no {call} in {found}");
                }
            }
        }
        println!("ok   open profile: nine defects detected");
        Ok(())
    }));

    if nft {
        jobs.push(Box::new(|| {
            let forward = network::host_resolver().map(|_| network::DNS_FORWARD);
            let (_, policy) = network::read_policy(false, forward)?;
            bench.expect(
                "ip rules: bound-socket gap detected",
                Run {
                    profile: Box::new(move |profile| {
                        let network = profile.network.as_mut().unwrap();
                        network.egress = Egress::IpRules(policy.ip_commands);
                    }),
                    start: Box::new(|start| start.nft = None),
                    ..Run::default()
                },
                &[
                    ("egress-policy", "PASS"),
                    ("network-open", "PASS"),
                    ("bound-socket-egress", "FAIL"),
                ],
            )
        }));
        let nft_failure = Run {
            start: Box::new(|start| {
                start.nft.as_mut().unwrap().nft = "/usr/bin/false".into();
            }),
            ..Run::default()
        };
        jobs.push(Box::new(|| {
            bench.refuses("nft-failure", "nft", nft_failure)
        }));
        let no_socket = Run {
            start: Box::new(|start| start.nft = None),
            ..Run::default()
        };
        jobs.push(Box::new(|| {
            bench.refuses("no-control-socket", "egress policy", no_socket)
        }));
    } else {
        skip("nft controls: nft or nsenter --keep-caps is missing");
    }

    let all = targets(&[&host_targets, &lan]);
    jobs.push(Box::new(move || {
        bench.expect(
            "every host address",
            Run {
                variables: vec![pair("PROBE_BLOCKED_TCP_TARGETS", all), no_bound()],
                ..Run::default()
            },
            &[("egress-policy", "PASS")],
        )
    }));
    let (host, other) = (targets(&[&host_targets]), targets(&[&other_targets]));
    jobs.push(Box::new(move || {
        bench.expect(
            "local network allowed",
            Run {
                settings: settings(json!({"allowLocalNetwork": true}), Value::Null),
                variables: vec![
                    pair("PROBE_BLOCKED_TCP_TARGETS", host),
                    pair("PROBE_BLOCKED_UDP_TARGETS", other),
                    no_bound(),
                ],
                ..Run::default()
            },
            &[("egress-policy", "PASS"), ("network-open", "PASS")],
        )
    }));
    jobs.push(Box::new(move || {
        bench.expect(
            "seccomp high",
            Run {
                settings: settings(json!({"seccompLevel": Level::High.name()}), Value::Null),
                variables: vec![
                    pair("PROBE_SECCOMP_LEVEL", "high"),
                    pair("PROBE_SOCKETCALL_OPEN", "0"),
                ],
                ..Run::default()
            },
            &[("socket-families", "PASS"), ("seccomp-enforcement", "PASS")],
        )
    }));
    jobs.push(Box::new(|| {
        bench.expect(
            "seccomp medium: socketcall gap detected",
            Run {
                variables: vec![pair("PROBE_SOCKETCALL_OPEN", "0")],
                ..Run::default()
            },
            &[("socket-families", "FAIL")],
        )
    }));
    jobs.push(Box::new(|| {
        bench.expect(
            "bwrap reaper in the host network detected",
            Run {
                start: Box::new(|start| start.args.retain(|arg| arg != "--as-pid-1")),
                ..Run::default()
            },
            &[("sibling-processes", "FAIL")],
        )
    }));
    // The policy rejects the gateway as a local address, so this control needs
    // an empty policy to see the remap that --no-map-gw removes.
    jobs.push(Box::new(|| {
        let results = bench.probe(
            "gateway remap",
            Run {
                variables: quiet(),
                start: Box::new(|start| {
                    if let Some(nft) = start.nft.as_mut() {
                        nft.ruleset = "table inet hydra_egress {}\n".into();
                    }
                    for arg in &mut start.args {
                        let script = arg.to_str().unwrap().replace("--no-map-gw", "");
                        *arg = script.into();
                    }
                }),
                ..Run::default()
            },
        )?;
        let found = results
            .iter()
            .find(|result| result["check"] == "network-isolation" && result["status"] == "FAIL");
        ensure!(
            found.is_some_and(|result| text(result, "detail").contains("through gateway")),
            "the gateway remap was not detected"
        );
        println!("ok   gateway remap detected");
        Ok(())
    }));

    if let Some(target) = lan.first() {
        let connect = format!("exec 3<>/dev/tcp/{}", target.replacen(':', "/", 1));
        jobs.push(Box::new(move || {
            let run = |allow: bool| {
                let settings = settings(json!({"allowLocalNetwork": allow}), Value::Null);
                bench.run(
                    bash,
                    &["-c", &connect],
                    Run {
                        settings,
                        ..Run::default()
                    },
                )
            };
            let (denied, allowed) = (run(false)?.code, run(true)?.code);
            ensure!(
                denied != 0 && allowed == 0,
                "LAN: denied {denied}, allowed {allowed}"
            );
            println!("ok   local network permission");
            Ok(())
        }));
    } else {
        skip("local network permission: no service on the gateway answers");
    }

    if ["pactl", "parecord"]
        .iter()
        .all(|tool| trusted_bin::resolve(tool).is_some())
    {
        jobs.push(Box::new(move || {
            let pactl = Path::new("/usr/bin/pactl");
            let record = "LC_ALL=C /usr/bin/parecord --raw /dev/null & sleep 1; kill $! 2>/dev/null; wait $!";
            let module = ["load-module", "module-null-sink", "sink_name=hydra_selftest"];
            let info = bench.run(pactl, &["info"], Run::default())?;
            let load = bench.run(pactl, &module, Run::default())?;
            let capture = bench.run(bash, &["-c", record], Run::default())?;
            let microphone = settings(json!({"allowMicrophone": true}), Value::Null);
            let permitted = Run { settings: microphone, ..Run::default() };
            let permitted = bench.run(bash, &["-c", record], permitted)?;
            let denied = |outcome: &Outcome| outcome.stderr.to_lowercase().contains("denied");
            ensure!(
                info.code == 0 && load.code != 0 && denied(&capture) && !denied(&permitted),
                "audio: info {}, load {}, capture {:?}, permitted {:?}",
                info.code,
                load.code,
                capture.stderr,
                permitted.stderr
            );
            println!("ok   audio endpoint plays, does not record or load modules");
            Ok(())
        }));
    } else {
        skip("audio endpoint: pactl or parecord is missing");
    }

    // ------------------------------------------------- profiles by the canary
    let canary = std::env::current_exe()?.with_file_name("hydra-sandbox-canary");
    ensure!(canary.is_file(), "{} is missing", canary.display());
    let own_canary = bench.game.join("canary");
    fs::copy(&canary, &own_canary)?;
    jobs.push(Box::new(move || {
        let report = |text: &str| -> Res<Value> { Ok(serde_json::from_str(text.trim())?) };
        let judge = |name: &str, text: &str, policy: Policy| -> Res<()> {
            let found = matrix::violations(&report(text)?, policy);
            ensure!(found.is_empty(), "{name}: {}", found.join(", "));
            println!("ok   {name} matches the policy table");
            Ok(())
        };

        let collect =
            |start: &dyn Fn(Output) -> Result<Arc<Running>, SandboxError>| -> Res<String> {
                let (mut stdout, writer) = std::io::pipe()?;
                let stderr = fs::File::options().write(true).open("/dev/null")?;
                let running = start(Output::Streams {
                    stdout: writer.into(),
                    stderr: stderr.into(),
                })?;
                let mut text = String::new();
                stdout.read_to_string(&mut text)?;
                running.wait();
                Ok(text)
            };
        // without the variables of the probe, which no game gets
        let launch = |output| Launch {
            variables: Vec::new(),
            ..bench.launch(&own_canary, &[], output)
        };
        let game = collect(&|output| launch::spawn(launch(output), &bench.dirs))?;
        judge("game profile", &game, Policy::Game)?;

        let view = collect(&|output| {
            let mut launch = launch(output);
            launch.kind = Kind::Helper;
            launch.id = "webview".into();
            launch.prefix = None;
            // a helper ignores the off switches
            launch.settings = settings(
                json!({"disableSandbox": true, "disableSeccomp": true, "allowCamera": true}),
                Value::Null,
            );
            launch::spawn(launch, &bench.dirs)
        })?;
        judge("webview profile", &view, Policy::WebView)?;

        // not below the home folder, which this profile must not show
        let name = format!("hydra-selftest-closed-{}", std::process::id());
        let place = Root(std::env::temp_dir().join(name));
        let out = place.0.join("out");
        fs::create_dir_all(&out)?;
        let closed_canary = place.0.join("canary");
        fs::copy(&own_canary, &closed_canary)?;
        let closed = collect(&|output| {
            let profile = Closed {
                payload: vec![closed_canary.clone().into()],
                binds: vec![Bind {
                    path: out.clone(),
                    writable: true,
                }],
                chdir: out.clone(),
            };
            launch::spawn_closed(profile, "canary".into(), output)
        })?;
        judge("closed profile", &closed, Policy::Closed)?;
        ensure!(
            fs::read_dir(&out)?.count() == 1,
            "the closed profile cannot write"
        );

        // the judge must see a program that runs on the host
        let host = Command::new(&own_canary).current_dir(&out).output()?;
        let host = report(&String::from_utf8(host.stdout)?)?;
        for policy in [Policy::Game, Policy::WebView, Policy::Closed] {
            let found = matrix::violations(&host, policy).join(", ");
            for defect in ["user", "pid", "net", "ipc", "mnt"] {
                let defect = format!("shares the {defect} namespace");
                ensure!(
                    found.contains(&defect),
                    "a canary on the host passed: {defect}"
                );
            }
            for defect in ["no seccomp", "gain privileges", "HYDRA_AUDIT_SECRET"] {
                ensure!(
                    found.contains(defect),
                    "a canary on the host passed: {defect}"
                );
            }
        }
        println!("ok   a canary outside the sandbox is detected");
        Ok(())
    }));

    // ------------------------------------------------------------- fail closed
    jobs.push(Box::new(|| {
        let marker = bench.game.join("valid.started");
        let outcome = bench.run(
            Path::new("/usr/bin/touch"),
            &[marker.to_str().unwrap()],
            Run::default(),
        )?;
        ensure!(
            outcome.code == 0 && marker.exists(),
            "a valid launch did not run"
        );
        println!("ok   valid launch");
        Ok(())
    }));
    for (name, reason, pasta) in [
        ("pasta-missing", "pasta failed", "/usr/bin/false"),
        ("pasta-ends-late", "pasta", "/usr/bin/sleep"),
    ] {
        jobs.push(Box::new(move || {
            let broken = Run {
                profile: Box::new(move |profile| {
                    profile.network.as_mut().unwrap().pasta = pasta.into();
                }),
                ..Run::default()
            };
            bench.refuses(name, reason, broken)
        }));
    }
    jobs.push(Box::new(|| {
        let truncated = Run {
            start: Box::new(|start| start.filter.as_mut().unwrap().truncate(7)),
            ..Run::default()
        };
        bench.refuses("seccomp-failure", "seccomp", truncated)
    }));
    jobs.push(Box::new(|| {
        let missing = Run {
            start: Box::new(|start| {
                let bind = ["--ro-bind", "/nonexistent-source", "/x"].map(Into::into);
                start.args.splice(0..0, bind);
            }),
            ..Run::default()
        };
        bench.refuses("bwrap-error", "nonexistent-source", missing)
    }));
    // A descriptor that bwrap does not use would stay open in the program.
    for (name, reason, option, count) in [
        ("folder-without-bind", "no bind of its own", "--bind-fd", 3),
        ("open-descriptor", "descriptor 3 is open", "--seccomp", 2),
    ] {
        jobs.push(Box::new(move || {
            let unused = Run {
                start: Box::new(move |start| {
                    let place = start.args.iter().position(|word| word == option).unwrap();
                    start.args.drain(place..place + count);
                }),
                ..Run::default()
            };
            bench.refuses(name, reason, unused)
        }));
    }
    // The program must not start before pasta has set the route.
    if list(&routes).is_empty() {
        skip("route at the start: the host has no default route");
    } else {
        jobs.push(Box::new(move || {
            let check = r#"while read -r _ to _; do [ "$to" = 00000000 ] && exit 0; done </proc/net/route; exit 9"#;
            let outcomes: Vec<String> = std::thread::scope(|scope| {
                let starts: Vec<_> = (0..24)
                    .map(|_| scope.spawn(|| bench.run(bash, &["-c", check], Run::default())))
                    .collect();
                let codes = starts.into_iter().map(|start| start.join().unwrap());
                codes
                    .filter_map(|run| match run {
                        Ok(run) if run.code == 0 => None,
                        Ok(run) if run.code == 9 => Some("no route".into()),
                        Ok(run) => Some(format!("code {}", run.code)),
                        Err(error) => Some(error.to_string()),
                    })
                    .collect()
            });
            ensure!(
                outcomes.is_empty(),
                "{} of 24 programs had no route at the start: {outcomes:?}",
                outcomes.len()
            );
            println!("ok   the route exists at every start");
            Ok(())
        }));
    }
    let root = root.0.join("held");
    jobs.push(Box::new(move || lifetime(&root)));

    // Independent sandboxes, a few at a time.
    let queue = Mutex::new(jobs);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let Some(job) = queue.lock().unwrap().pop() else {
                        break;
                    };
                    if let Err(error) = job() {
                        eprintln!("FAIL {error}");
                        failures.lock().unwrap().push(error.to_string());
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    ensure!(failures.is_empty(), "{} controls failed", failures.len());
    ensure!(
        host_network()? == network_before,
        "the routes of the host changed during the test"
    );
    ensure!(
        !bashrc.exists(),
        "a shell of the sandbox read ~/.bashrc of the game"
    );
    println!(
        "hydra-sandbox-selftest: passed in {:.0?}, {} skipped",
        started.elapsed(),
        SKIPPED.lock().unwrap().len()
    );
    Ok(())
}
