//! Host side of the isolated network: tools, addresses, routes and DNS.
//!
//! Only the user's own switch gives a program the host's network. A missing
//! tool or an unreadable address list refuses the launch.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::egress::{self, PolicyInput};
use crate::error::{Result, SandboxError};
use crate::profile::{Dns, Egress, Network};
use crate::{tool, trusted_bin};

/// Link-local address inside the namespace that pasta forwards to the resolver
/// of the host.
pub const DNS_FORWARD: &str = "169.254.1.1";

/// The ruleset that the launcher loads into the namespace of a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NftLoad {
    pub nft: PathBuf,
    pub nsenter: PathBuf,
    pub ruleset: String,
}

/// The first `nameserver` that pasta accepts: a literal without a zone.
pub fn parse_host_resolver(content: &str) -> Option<String> {
    content
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            (words.next() == Some("nameserver")).then(|| words.next())?
        })
        .find(|word| word.parse::<IpAddr>().is_ok())
        .map(str::to_string)
}

/// Where `/etc/resolv.conf` points, followed once. The generated file is bound
/// there, because the target of the link is empty inside the sandbox.
fn resolv_conf_target() -> PathBuf {
    let file = Path::new("/etc/resolv.conf");
    match std::fs::read_link(file) {
        Ok(link) => crate::game_dir::normalize(&Path::new("/etc").join(link)),
        Err(_) => file.into(),
    }
}

/// The file behind `/etc/resolv.conf` and its place, when it is outside `/etc`.
pub(crate) fn host_resolver_file() -> Option<(PathBuf, PathBuf)> {
    let place = resolv_conf_target();
    let file = place.canonicalize().ok()?;
    (!place.starts_with("/etc")).then_some((file, place))
}

fn ip_json(ip: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(ip);
    command.arg("-j").args(args).stdin(Stdio::null());
    let output = tool::run(command, None, Duration::from_secs(3)).ok()?;
    output.success.then_some(output.stdout)
}

/// `--keep-caps` came with util-linux 2.40. Without it nft has no rights inside
/// the namespace, and the `ip rule` policy applies.
fn keeps_caps(nsenter: &Path) -> bool {
    let mut command = Command::new(nsenter);
    command.arg("--help").stdin(Stdio::null());
    tool::run(command, None, Duration::from_secs(10)).is_ok_and(|output| {
        output
            .stdout
            .lines()
            .any(|line| line.trim_start().starts_with("--keep-caps"))
    })
}

/// The resolver of the host, or `None` when pasta must use its own handling.
pub fn host_resolver() -> Option<String> {
    parse_host_resolver(&std::fs::read_to_string("/etc/resolv.conf").ok()?)
}

/// Reads the addresses and routes of the host and builds the egress policy.
/// Also returns the `ip` tool, which the fallback policy needs.
pub fn read_policy(
    allow_local_network: bool,
    dns_forward: Option<&str>,
) -> Result<(PathBuf, egress::Policy)> {
    let no_ip = || {
        SandboxError::refused(
            "Network isolation needs the ip tool (iproute2) to read the host addresses and routes. Install iproute2 or explicitly disable network isolation for this game.",
        )
    };
    let ip = trusted_bin::resolve("ip").ok_or_else(no_ip)?;
    let read = |args: &[&str]| ip_json(&ip, args).ok_or_else(no_ip);
    let addresses = egress::parse_host_addresses(&read(&["addr", "show"])?).ok_or_else(no_ip)?;
    let mut routes = Vec::new();
    for family in ["-4", "-6"] {
        let json = read(&[family, "route", "show"])?;
        routes.extend(egress::parse_route_subnets(&json).ok_or_else(no_ip)?);
    }

    let policy = egress::build_policy(&PolicyInput {
        host_addresses: &addresses,
        routed_subnets: &routes,
        allow_local_network,
        dns_forward,
    });
    Ok((ip, policy))
}

/// Plans the isolated network. `resolv_conf` is the generated file, written by
/// the caller.
pub fn plan(allow_local_network: bool, resolv_conf: &Path) -> Result<(Network, Option<NftLoad>)> {
    let pasta = trusted_bin::resolve("pasta").ok_or_else(|| {
        SandboxError::refused(
            "Network isolation is enabled but a trusted pasta (passt) binary is unavailable. Install passt or explicitly disable network isolation for this game.",
        )
    })?;
    let resolver = host_resolver();
    let forward = resolver.as_ref().map(|_| DNS_FORWARD);
    let (ip, policy) = read_policy(allow_local_network, forward)?;

    let nft = trusted_bin::resolve("nft").and_then(|nft| {
        let nsenter = trusted_bin::resolve("nsenter").filter(|path| keeps_caps(path))?;
        Some(NftLoad {
            nft,
            nsenter,
            ruleset: policy.nft_ruleset,
        })
    });
    if nft.is_none() {
        log::warn!(
            "sandbox egress uses ip rules, which do not stop a socket bound to an interface: nft or nsenter --keep-caps (util-linux 2.40) is missing"
        );
    }
    let network = Network {
        pasta,
        dns: resolver.map(|host_resolver| Dns {
            forward: DNS_FORWARD.into(),
            host_resolver,
            resolv_conf: resolv_conf.into(),
            resolv_conf_target: resolv_conf_target(),
        }),
        ip,
        egress: match nft {
            Some(_) => Egress::Nft,
            None => Egress::IpRules(policy.ip_commands),
        },
    };
    Ok((network, nft))
}
