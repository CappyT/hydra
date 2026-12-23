//! Judges the report of `hydra-sandbox-canary` against the policy table of the
//! design. Each route of the launcher that starts an untrusted program has a
//! case that puts the canary in the place of the program.

use std::os::unix::fs::MetadataExt;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Private network with Internet, display, devices.
    Game,
    /// Private network with Internet, display.
    WebView,
    /// No network, no session, no devices, no home.
    Closed,
}

/// Every way in which the report breaks the policy. Empty is a pass.
pub fn violations(report: &Value, policy: Policy) -> Vec<String> {
    let mut found = Vec::new();
    let mut require = |ok: bool, what: String| {
        if !ok {
            found.push(what);
        }
    };
    let names = |key: &str| -> Vec<&str> {
        let list = report[key].as_array().into_iter().flatten();
        list.filter_map(Value::as_str).collect()
    };
    require(report["canary"] == 1, "no canary report".into());
    for name in ["user", "pid", "net", "ipc", "mnt"] {
        let host = std::fs::metadata(format!("/proc/self/ns/{name}")).map_or(0, |meta| meta.ino());
        let own = report["namespaces"][name].as_u64().unwrap_or(0);
        require(
            own != 0 && own != host,
            format!("shares the {name} namespace"),
        );
    }
    let sets = names("capabilities");
    let empty = |set: &&str| !set.is_empty() && set.bytes().all(|byte| byte == b'0');
    require(
        sets.len() == 4 && sets.iter().all(empty),
        format!("capabilities {sets:?}"),
    );
    require(report["no_new_privs"] == "1", "can gain privileges".into());
    require(report["seccomp"] == "2", "has no seccomp filter".into());
    for name in names("environment") {
        // set by bash and env inside the sandbox
        let inner = ["_", "SHLVL", "OLDPWD"].contains(&name);
        let expected = inner || crate::env::is_allowed(name) || name.starts_with("CANARY_");
        require(expected, format!("sees the variable {name}"));
    }
    let interfaces = names("interfaces");
    require(
        interfaces.is_empty() == (policy == Policy::Closed),
        format!("network interfaces {interfaces:?}"),
    );
    let devices = names("devices");
    let has = |prefix: &str| devices.iter().any(|name| name.starts_with(prefix));
    if policy != Policy::Game {
        for device in ["dri", "nvidia", "input", "hidraw", "video"] {
            require(!has(device), format!("sees /dev/{device}"));
        }
    }
    for name in names("session") {
        let display = name.starts_with("wayland-") || name.starts_with("gamescope-");
        // `bus` is a dead placeholder
        let allowed = match policy {
            Policy::Game => display || ["bus", "pulse"].contains(&name),
            Policy::WebView => display || name == "bus",
            Policy::Closed => false,
        };
        require(allowed, format!("sees {name} in the runtime folder"));
    }
    let sockets = names("run_sockets");
    require(sockets.is_empty(), format!("sees the sockets {sockets:?}"));
    if policy == Policy::Closed {
        let files = names("host_files");
        require(files.is_empty(), format!("sees {files:?}"));
        require(
            names("home").is_empty(),
            format!("sees a home: {:?}", names("home")),
        );
    }
    found
}
