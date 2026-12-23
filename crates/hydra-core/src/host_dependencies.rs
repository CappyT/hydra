//! The programs of the host that the launch protections need. A launch without a
//! required one fails closed, so the start of the launcher names what is
//! missing.

use hydra_sandbox::trusted_bin;

use crate::process::{Tool, host_tool};

const TOOLS: [&str; 7] = [
    "bwrap",
    "pasta",
    "ip",
    "nft",
    "nsenter",
    "gamescope",
    "pipewire-pulse",
];
const USER_NAMESPACES: &str = "user-namespaces";
/// bwrap is there, but a game could leave a sandbox of this version.
const OLD_BWRAP: &str = "bwrap-version";

/// Whether bubblewrap can make a user namespace. A distribution forbids it with
/// a sysctl or an AppArmor profile, so only a try gives the answer.
fn user_namespaces_work() -> bool {
    let Some(bwrap) = trusted_bin::resolve("bwrap") else {
        return true;
    };
    host_tool(Tool::Bwrap)
        .and_then(|mut tool| {
            tool.args(["--unshare-user", "--ro-bind", "/", "/", "--"])
                .arg(bwrap)
                .arg("--version")
                .output()
        })
        .map_or(true, |output| output.status.success())
}

/// The ids of what is missing. The text of an id is `app.host_tool_missing_<id>`.
/// It starts a program, so not for the UI thread.
pub fn missing() -> Vec<&'static str> {
    list(
        |name| trusted_bin::resolve(name).is_some(),
        || hydra_sandbox::launch::bubblewrap().is_ok(),
        user_namespaces_work,
    )
}

fn list(
    found: impl Fn(&str) -> bool,
    is_new: impl Fn() -> bool,
    namespaces: impl Fn() -> bool,
) -> Vec<&'static str> {
    let mut missing: Vec<&str> = TOOLS.into_iter().filter(|name| !found(name)).collect();
    // without bwrap there is nothing to try
    if found("bwrap") {
        if !is_new() {
            missing.push(OLD_BWRAP);
        }
        if !namespaces() {
            missing.push(USER_NAMESPACES);
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_is_missing() {
        assert!(list(|_| true, || true, || true).is_empty());
        assert_eq!(list(|name| name != "nft", || true, || true), ["nft"]);
        assert_eq!(list(|_| true, || true, || false), [USER_NAMESPACES]);
        assert_eq!(list(|_| true, || false, || true), [OLD_BWRAP]);
        assert_eq!(
            list(|name| name != "bwrap", || false, || false),
            ["bwrap"]
        );
    }

    #[test]
    fn every_id_has_a_text() {
        for language in ["en", "it"] {
            let path = format!("../../assets/locales/{language}/translation.json");
            let texts: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            for id in TOOLS.into_iter().chain([USER_NAMESPACES, OLD_BWRAP]) {
                let key = format!("host_tool_missing_{id}");
                assert!(texts["app"][&key].is_string(), "{language}: {key}");
            }
        }
    }
}
