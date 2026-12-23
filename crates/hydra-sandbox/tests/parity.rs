//! Compares this crate with the Electron fork. `golden/generate.mjs` wrote the
//! fixtures. Every deliberate difference is one of the `EXCEPTION` comments.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use hydra_sandbox::profile::{
    self, Audio, Bind, Closed, Dns, Egress, Host, Interactive, NETWORK_SCRIPT, Network,
    START_SCRIPT, Session,
};
use hydra_sandbox::seccomp::{self, Level, Mode};
use hydra_sandbox::{egress, env, game_dir, network, paths};
use serde_json::Value;

fn golden(name: &str) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/{name}.json"));
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn texts(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| text(item).to_string())
        .collect()
}

fn path(value: &Value) -> Option<PathBuf> {
    value.as_str().map(PathBuf::from)
}

fn paths_of(value: &Value) -> Vec<PathBuf> {
    texts(value).into_iter().map(PathBuf::from).collect()
}

fn os(words: &[String]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

#[test]
fn seccomp_programs_are_identical() {
    let cases = golden("seccomp");
    assert_eq!(list(&cases).len(), 6);
    for case in list(&cases) {
        let level = Level::parse(text(&case["level"])).unwrap();
        let mode = match text(&case["mode"]) {
            "audit" => Mode::Audit,
            _ => Mode::Enforce,
        };
        let filter: String = seccomp::build(level, mode)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(filter, text(&case["filter"]), "{level:?} {mode:?}");
    }
}

#[test]
fn egress_policies_are_identical() {
    let golden = golden("egress");
    for case in list(&golden["cases"]) {
        let addresses = egress::parse_host_addresses(text(&case["addresses"])).unwrap();
        let routes: Vec<String> = list(&case["routes"])
            .iter()
            .flat_map(|json| egress::parse_route_subnets(text(json)).unwrap())
            .collect();
        let policy = egress::build_policy(&egress::PolicyInput {
            host_addresses: &addresses,
            routed_subnets: &routes,
            allow_local_network: case["allowLocalNetwork"].as_bool().unwrap(),
            dns_forward: case["dnsForwardAddress"].as_str(),
        });
        assert_eq!(policy.nft_ruleset, text(&case["policy"]["nftRuleset"]));
        let commands: Vec<Vec<String>> = list(&case["policy"]["ipCommands"])
            .iter()
            .map(texts)
            .collect();
        assert_eq!(policy.ip_commands, commands);
    }
    for case in list(&golden["malformed"]) {
        let input = text(&case["text"]);
        assert_eq!(
            egress::parse_host_addresses(input).is_none(),
            case["addresses"],
            "{input}"
        );
        assert_eq!(
            egress::parse_route_subnets(input).is_none(),
            case["routes"],
            "{input}"
        );
    }
    for case in list(&golden["resolvers"]) {
        let found = network::parse_host_resolver(text(&case["text"]));
        assert_eq!(found.as_deref(), case["resolver"].as_str());
    }
}

struct Recorded {
    exists: Vec<PathBuf>,
    lists: HashMap<PathBuf, Vec<String>>,
    controllers: Vec<PathBuf>,
}

impl Host for Recorded {
    fn exists(&self, path: &Path) -> bool {
        self.exists.iter().any(|known| known == path)
    }
    fn list(&self, dir: &Path) -> Vec<String> {
        self.lists.get(dir).cloned().unwrap_or_default()
    }
    fn controllers(&self) -> Vec<PathBuf> {
        self.controllers.clone()
    }
}

fn recorded(host: &Value) -> Recorded {
    Recorded {
        exists: paths_of(&host["exists"]),
        lists: host["lists"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(dir, names)| (dir.into(), texts(names)))
            .collect(),
        controllers: paths_of(&host["controllers"]),
    }
}

fn network_of(options: &Value) -> Option<Network> {
    let options = options.as_object()?;
    let egress = &options["egress"];
    Some(Network {
        pasta: path(&options["pastaPath"]).unwrap(),
        dns: options.get("dnsForwardAddress").map(|forward| Dns {
            forward: text(forward).into(),
            host_resolver: text(&options["hostResolver"]).into(),
            resolv_conf: path(&options["resolvConfSource"]).unwrap(),
            resolv_conf_target: path(&options["resolvConfDest"]).unwrap(),
        }),
        ip: path(&egress["ipPath"]).unwrap(),
        egress: match egress.get("nftPath") {
            Some(_) => Egress::Nft,
            None => Egress::IpRules(list(&egress["ipCommands"]).iter().map(texts).collect()),
        },
    })
}

fn split(args: &[OsString]) -> (&[OsString], &[OsString]) {
    let end = args.iter().position(|word| word == "--").unwrap();
    (&args[..end], &args[end + 1..])
}

/// Splits an argument list into its options with their values.
fn operations(args: &[OsString]) -> Vec<Vec<OsString>> {
    let mut operations: Vec<Vec<OsString>> = Vec::new();
    for word in args {
        match operations.last_mut() {
            Some(last) if !word.as_encoded_bytes().starts_with(b"--") => last.push(word.clone()),
            _ => operations.push(vec![word.clone()]),
        }
    }
    operations
}

fn script<'a>(script: &'a str, label: &'a str) -> [&'a OsStr; 6] {
    ["/usr/bin/bash", "--norc", "-p", "-c", script, label].map(OsStr::new)
}

/// The place of each mount that a program can move with a link: before the whole
/// system, or below a tree that is new.
fn check_order(name: &str, built: &[Vec<OsString>], movable: &dyn Fn(&Vec<OsString>) -> bool) {
    let place = |target: &str| {
        let mut found = built
            .iter()
            .enumerate()
            .filter(|(_, o)| o.last().unwrap() == target);
        let (place, _) = found.next().unwrap();
        assert!(found.next().is_none(), "{name}: {target} twice");
        place
    };
    for (number, operation) in built.iter().enumerate().filter(|(_, o)| movable(o)) {
        let target = Path::new(operation.last().unwrap());
        match ["/tmp", "/run"]
            .iter()
            .find(|tree| target.starts_with(tree))
        {
            Some(tree) => assert!(number > place(tree), "{name}: {operation:?} is hidden"),
            None => assert!(number < place("/usr"), "{name}: {operation:?} is late"),
        }
    }
    for system in ["/proc", "/dev", "/tmp", "/run"] {
        assert!(place(system) > place("/usr"), "{name}: {system}");
    }
}

#[test]
fn interactive_profiles_are_identical() {
    let golden = golden("profile");
    for case in list(&golden["interactive"]) {
        let name = text(&case["name"]);
        let options = &case["options"];
        let env = &options["env"];
        let variable = |key: &str| env[key].as_str().map(str::to_string);
        let command = text(&options["command"]).to_string();
        let audio = &options["audio"];
        let built = profile::interactive(
            &Interactive {
                payload: os(&[vec![command], texts(&options["args"])].concat()),
                session: Session {
                    home: variable("HOME").unwrap().into(),
                    runtime_dir: path(&env["XDG_RUNTIME_DIR"]),
                    xauthority: path(&env["XAUTHORITY"]),
                    wayland_display: variable("WAYLAND_DISPLAY"),
                    gamescope_display: variable("GAMESCOPE_WAYLAND_DISPLAY"),
                },
                read_write: [&options["gameDir"], &options["winePrefix"]]
                    .into_iter()
                    .filter_map(path)
                    .chain(paths_of(&options["extraBinds"]))
                    .collect(),
                read_only: path(&options["protonDir"])
                    .into_iter()
                    .chain(paths_of(&options["extraRoBinds"]))
                    .collect(),
                open: Vec::new(),
                home_fd: None,
                chdir: None,
                resolver: None,
                home: path(&options["homePersistDir"]),
                machine_id: path(&options["machineIdFile"]),
                share_ipc: options["shareIpc"] == true,
                hide_x11: options["hideX11"] == true,
                seccomp: options.get("seccompFd").is_some(),
                network: network_of(&options["networkIsolation"]),
                audio: match (audio["hostSockets"].as_str(), path(&audio["pulseSocket"])) {
                    (Some("all"), _) => Some(Audio::SessionAll),
                    (Some(_), _) => Some(Audio::SessionPulse),
                    (None, socket) => socket.map(Audio::Filtered),
                },
                cameras: paths_of(&options["cameraDevices"]),
                devices: true,
            },
            &recorded(&case["host"]),
        );

        let expected = os(&texts(&case["args"]));
        let ((built, payload), (expected, reference)) = (split(&built), split(&expected));
        // EXCEPTION resolver folders: only the generated file goes in, because
        // the folder of systemd-resolved holds the socket of that daemon.
        let mut expected = operations(expected);
        expected.retain(|operation| {
            !["/run/systemd/resolve", "/run/NetworkManager"]
                .iter()
                .any(|folder| operation.get(1).is_some_and(|source| *source == *folder))
        });
        // EXCEPTION order: everything that the program names or can write is
        // mounted before the system, which then covers it. Below `/run` and
        // `/tmp`, which are new, it comes after them.
        let named: Vec<OsString> = [&options["protonDir"], &options["homePersistDir"]]
            .into_iter()
            .chain([&options["gameDir"], &options["winePrefix"]])
            .filter_map(Value::as_str)
            .map(OsString::from)
            .chain(os(&texts(&options["extraBinds"])))
            .chain(os(&texts(&options["extraRoBinds"])))
            .collect();
        let built = operations(built);
        check_order(name, &built, &|operation| {
            let home = env["HOME"].as_str().unwrap();
            let kind = operation[0].to_str().unwrap();
            matches!(kind, "--bind" | "--ro-bind" | "--dir")
                && (named.contains(&operation[1])
                    || Path::new(operation.last().unwrap()).starts_with(home))
        });
        let first_mount = |operations: &[Vec<OsString>]| {
            let found = operations
                .iter()
                .position(|o| o[0] == "--tmpfs" || o[0] == "--ro-bind");
            operations[..found.unwrap()].to_vec()
        };
        assert_eq!(first_mount(&built), first_mount(&expected), "{name}");
        let sorted = |mut operations: Vec<Vec<OsString>>| {
            operations.sort();
            operations
        };
        assert_eq!(sorted(built), sorted(expected), "{name}");

        // EXCEPTION status channel: the start script reports `ready` and then
        // becomes the program, with and without network isolation.
        // EXCEPTION startup files: bash runs with `--norc -p`.
        let mut start = Vec::new();
        let mut program = reference;
        if !options["networkIsolation"].is_null() {
            let own = os(&["/usr/bin/bash", "-c"].map(String::from));
            assert_eq!(reference[..2], own, "{name}");
            assert_eq!(reference[3], "hydra-net-wrapper");
            start.extend(script(NETWORK_SCRIPT, "hydra-net-wrapper"));
            program = &reference[4..];
        }
        start.extend(script(START_SCRIPT, "hydra-start"));
        assert_eq!(payload[..start.len()], start, "{name}");
        assert_eq!(&payload[start.len()..], program, "{name}");
    }
}

#[test]
fn network_wrapper_differs_only_in_the_status_channel() {
    // EXCEPTION status channel: descriptor 2 carries the reason of a failure,
    // descriptor 5 is the real stderr, and helpers get only the second one.
    // EXCEPTION mandatory policy: the wrapper refuses to run without one.
    // The TypeScript string holds a real line break where this file has "\n".
    let changes = [
        ("printf 'netns %s\n'", "printf 'netns %s\\n'"),
        (
            r#"echo "[hydra-net] $1; refusing game launch" >&2"#,
            r#"echo "$1" >&2"#,
        ),
        ("sleep infinity 4>&- &", "sleep infinity 2>&5 4>&- 5>&- &"),
        (
            r#"--netns "$_netns" 4>&- &"#,
            r#"--netns "$_netns" 2>&5 4>&- 5>&- &"#,
        ),
        (
            "if [ \"${HYDRA_EGRESS:-}\" = 1 ]; then\n  _apply_egress || _fail_closed \"cannot apply the egress policy\"\nfi",
            "[ \"${HYDRA_EGRESS:-}\" = 1 ] || _fail_closed \"no egress policy was planned\"\n_apply_egress || _fail_closed \"cannot apply the egress policy\"",
        ),
    ];
    let golden = golden("profile");
    let mut reference = text(&golden["wrapper"]).to_string();
    for (from, to) in changes {
        assert_eq!(reference.matches(from).count(), 1, "{from}");
        reference = reference.replace(from, to);
    }
    let code = |script: &str| -> Vec<String> {
        script
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty() && !line.trim_start().starts_with('#'))
            .map(str::to_string)
            .collect()
    };
    // EXCEPTION route: the wrapper waits for the default route too.
    let (before, rest) = NETWORK_SCRIPT.split_once("_default_route=").unwrap();
    let (_, after) = rest.split_once("  done\nfi\n").unwrap();
    assert_eq!(code(&format!("{before}{after}")), code(&reference));
}

#[test]
fn closed_profiles_are_identical() {
    let golden = golden("profile");
    for case in list(&golden["closed"]) {
        let closed = Closed {
            payload: ["/opt/7zzs", "x", "a b"].map(OsString::from).into(),
            binds: list(&case["binds"])
                .iter()
                .map(|bind| Bind {
                    path: path(&bind["path"]).unwrap(),
                    writable: bind["writable"] == true,
                })
                .collect(),
            chdir: path(&case["chdir"]).unwrap(),
        };
        let built = profile::closed(&closed, &Vec::new());
        let expected = os(&texts(&case["args"]));
        let ((built, payload), (expected, reference)) = (split(&built), split(&expected));
        // EXCEPTION extraction filter: the reference has no seccomp filter here.
        assert_eq!(built[3..5], ["--seccomp", "3"]);
        // EXCEPTION order: as in the interactive profile. The program itself is
        // the last bind in both.
        let mut own = operations(&[&built[..3], &built[5..]].concat());
        let paths: Vec<OsString> = list(&case["binds"])
            .iter()
            .map(|bind| text(&bind["path"]).into())
            .collect();
        check_order("closed", &own, &|operation| {
            matches!(operation[0].to_str().unwrap(), "--bind" | "--ro-bind")
                && paths.contains(&operation[1])
        });
        // EXCEPTION `/run`: it is new here too, as `/tmp`.
        own.retain(|operation| operation.last().unwrap() != "/run");
        let mut reference_order = operations(expected);
        own.sort();
        reference_order.sort();
        assert_eq!(own, reference_order);
        // EXCEPTION status channel.
        assert_eq!(payload[..6], script(START_SCRIPT, "hydra-start"));
        assert_eq!(&payload[6..], reference);
    }
}

#[test]
fn environments_are_identical() {
    let golden = golden("env");
    for case in list(&golden["names"]) {
        let name = text(&case["name"]);
        assert_eq!(env::is_allowed(name), case["kept"], "{name}");
    }
    for case in list(&golden["payloads"]) {
        let variables: Vec<(String, String)> = list(&case["env"])
            .iter()
            .map(|pair| (text(&pair[0]).into(), text(&pair[1]).into()))
            .collect();
        let command = OsStr::new(text(&case["command"]));
        let argv = env::into_payload(&variables, command, &os(&texts(&case["args"])));
        match case["argv"].is_null() {
            true => assert!(argv.unwrap_err().is_refusal()),
            false => assert_eq!(argv.unwrap(), os(&texts(&case["argv"]))),
        }
    }
}

#[test]
fn path_verdicts_are_identical() {
    let golden = golden("paths");
    let root = std::env::temp_dir().join(format!("hydra-parity-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let at = |value: &str| match value.strip_prefix('@') {
        Some(rest) => format!("{}{rest}", root.display()),
        None => value.to_string(),
    };
    for dir in list(&golden["dirs"]) {
        std::fs::create_dir_all(root.join(text(dir))).unwrap();
    }
    for (link, target) in golden["links"].as_object().unwrap() {
        std::os::unix::fs::symlink(at(text(target)), root.join(link)).unwrap();
    }
    std::fs::write(root.join(text(&golden["file"])), "").unwrap();

    let dirs = paths::HostDirs {
        home: at("@/home").into(),
        user_data: vec![at("@/home/.config/data").into()],
        runtime: Some(at("@/run").into()),
        games: Vec::new(),
    };
    let mut different = Vec::new();
    for case in list(&golden["targets"]) {
        let target = text(&case["target"]);
        let refusal = paths::check(Path::new(&at(target)), &dirs)
            .err()
            .map(|error| error.to_string().replace(&*root.to_string_lossy(), "@"));
        // EXCEPTION parent components: always refused.
        if target.contains("..") {
            assert!(refusal.unwrap().contains("'..'"));
        } else if refusal.as_deref() != case["refusal"].as_str() {
            different.push(format!("{target}: {refusal:?} / {}", case["refusal"]));
        }
    }
    assert!(different.is_empty(), "{different:#?}");

    // An imported Electron profile adds a second state folder: its games stay
    // usable, its database stays out.
    let both = paths::HostDirs {
        user_data: vec![
            at("@/home/.config/data-native").into(),
            dirs.user_data[0].clone(),
        ],
        ..dirs
    };
    let check = |target: &str| paths::check(Path::new(&at(target)), &both);
    assert!(check("@/home/.config/data/sandbox-homes/g").is_ok());
    assert!(check("@/home/.config/data-native/Downloads/g").is_ok());
    assert!(check("@/home/.config/data/db").is_err());
    assert!(check("@/home/.config/data-native/db").is_err());
    assert!(check("@/home/.config/data/sandbox-homes").is_err());

    for case in list(&golden["gameDirs"]) {
        let download = case["downloadPath"].as_str().map(at);
        let found = game_dir::resolve(
            Path::new(&at(text(&case["executable"]))),
            download
                .as_deref()
                .map(Path::new)
                .zip(case["folderName"].as_str()),
        );
        assert_eq!(found, Path::new(&at(text(&case["dir"]))), "{case}");
    }
    std::fs::remove_dir_all(&root).unwrap();
}
