//! Egress policy of the isolated network namespace.
//!
//! pasta forwards every connection from the host's namespace, so an address of
//! the host (a container bridge, a VPN interface) reaches host services, and
//! every device of the local network is one hop away. The policy always rejects
//! the host's own addresses. Without the local-network permission it also
//! rejects private, link-local and multicast ranges, the attached subnets and
//! every network that the host routes, apart from the default route. The DNS
//! forward address stays open on port 53.
//!
//! There are two renderings: an nftables ruleset, which the launcher loads from
//! outside the sandbox, and `ip rule` commands for hosts without nft. The second
//! one does not stop a socket that is bound to an interface.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAddress {
    /// As `ip` prints it: the rules carry this text.
    text: String,
    address: IpAddr,
    prefix: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub nft_ruleset: String,
    /// One `ip` invocation per entry.
    pub ip_commands: Vec<Vec<String>>,
}

pub struct PolicyInput<'a> {
    pub host_addresses: &'a [HostAddress],
    pub routed_subnets: &'a [String],
    pub allow_local_network: bool,
    pub dns_forward: Option<&'a str>,
}

const LOCAL_V4: [&str; 8] = [
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "224.0.0.0/4",
    "240.0.0.0/4",
];
const LOCAL_V6: [&str; 3] = ["fc00::/7", "fe80::/10", "ff00::/8"];

fn max_prefix(address: &IpAddr) -> u8 {
    if address.is_ipv4() { 32 } else { 128 }
}

/// `ip -j addr show`. `None` when the output is not the expected list: a launch
/// must not go on with a host set that nobody read.
pub fn parse_host_addresses(json: &str) -> Option<Vec<HostAddress>> {
    let interfaces: Vec<Value> = serde_json::from_str(json).ok()?;
    let entries = interfaces
        .iter()
        .filter_map(|interface| interface.get("addr_info")?.as_array())
        .flatten();
    Some(
        entries
            .filter(|item| item.get("scope").and_then(Value::as_str) != Some("host"))
            .filter_map(|item| {
                let text = item.get("local")?.as_str()?;
                let address: IpAddr = text.parse().ok()?;
                let prefix = u8::try_from(item.get("prefixlen")?.as_u64()?).ok()?;
                (prefix <= max_prefix(&address)).then(|| HostAddress {
                    text: text.to_string(),
                    address,
                    prefix,
                })
            })
            .collect(),
    )
}

/// The network of an address, or `None` for a prefix so short that it is not a
/// local network: it would block most of the Internet.
fn subnet(text: &str, address: IpAddr, prefix: u8) -> Option<String> {
    match address {
        IpAddr::V4(v4) => {
            if !(8..=32).contains(&prefix) {
                return None;
            }
            let mask = u32::MAX << (32 - u32::from(prefix));
            Some(format!("{}/{prefix}", Ipv4Addr::from(u32::from(v4) & mask)))
        }
        IpAddr::V6(v6) => {
            // an embedded IPv4 tail is not an interface subnet
            if !(16..=128).contains(&prefix) || text.contains('.') {
                return None;
            }
            let mask = u128::MAX << (128 - u32::from(prefix));
            let network = Ipv6Addr::from(u128::from(v6) & mask);
            let groups = network.segments().map(|group| format!("{group:x}"));
            Some(format!("{}/{prefix}", groups.join(":")))
        }
    }
}

/// `ip -j route show`, either family: every route but the default one. `None`
/// when the output is not the expected list.
pub fn parse_route_subnets(json: &str) -> Option<Vec<String>> {
    let routes: Vec<Value> = serde_json::from_str(json).ok()?;
    let text =
        |route: &Value, key: &str| route.get(key).and_then(Value::as_str).map(str::to_string);
    Some(
        routes
            .iter()
            .filter(|route| text(route, "dev").as_deref() != Some("lo"))
            .filter(|route| match route.get("type") {
                None => true,
                Some(kind) => kind.as_str() == Some("unicast"),
            })
            .filter_map(|route| network_subnet(&text(route, "dst")?))
            .collect(),
    )
}

fn network_subnet(network: &str) -> Option<String> {
    let (text, prefix) = match network.split_once('/') {
        Some((text, prefix)) => (text, Some(prefix.parse::<u8>().ok()?)),
        None => (network, None),
    };
    let address: IpAddr = text.parse().ok()?;
    let prefix = prefix.unwrap_or(max_prefix(&address));
    subnet(text, address, prefix)
}

/// Keeps the first of the entries that name one network: two notations of the
/// same IPv6 network make `ip rule add` fail.
fn unique(networks: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    networks
        .into_iter()
        .filter(|network| seen.insert(network_subnet(network).unwrap_or_else(|| network.clone())))
        .collect()
}

pub fn build_policy(input: &PolicyInput) -> Policy {
    let blocked = |v4: bool| -> Vec<String> {
        let own: Vec<&HostAddress> = input
            .host_addresses
            .iter()
            .filter(|entry| entry.address.is_ipv4() == v4)
            .collect();
        let mut networks: Vec<String> = own
            .iter()
            .map(|entry| format!("{}/{}", entry.text, max_prefix(&entry.address)))
            .collect();
        if !input.allow_local_network {
            let ranges: &[&str] = if v4 { &LOCAL_V4 } else { &LOCAL_V6 };
            networks.extend(ranges.iter().map(|range| range.to_string()));
            networks.extend(
                own.iter()
                    .filter_map(|entry| subnet(&entry.text, entry.address, entry.prefix)),
            );
            networks.extend(
                input
                    .routed_subnets
                    .iter()
                    .filter(|network| network.contains(':') != v4)
                    .cloned(),
            );
        }
        unique(networks)
    };
    let blocked_v4 = blocked(true);
    let blocked_v6 = blocked(false);
    let dns = input
        .dns_forward
        .filter(|address| address.parse::<Ipv4Addr>().is_ok());

    let mut nft = String::from(
        "table inet hydra_egress {\n  chain output {\n    type filter hook output priority 0; policy accept;\n    oifname \"lo\" accept\n",
    );
    if let Some(dns) = dns {
        for protocol in ["udp", "tcp"] {
            nft += &format!("    ip daddr {dns} {protocol} dport 53 accept\n");
        }
    }
    // Neighbour discovery must survive the link-local and multicast rejects.
    nft +=
        "    icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-solicit } accept\n";
    // The TCP reset comes first: a socket bound to the uplink ignores the ICMP
    // error of a plain reject, and its connect stays pending.
    for (family, networks) in [("ip", &blocked_v4), ("ip6", &blocked_v6)] {
        for network in networks {
            nft += &format!(
                "    {family} daddr {network} meta l4proto tcp reject with tcp reset\n    {family} daddr {network} reject\n"
            );
        }
    }
    nft += "  }\n}\n";

    let command = |words: &str| words.split(' ').map(str::to_string).collect::<Vec<_>>();
    let mut ip_commands = Vec::new();
    if let Some(dns) = dns {
        for (protocol, priority) in [("udp", 100), ("tcp", 101)] {
            ip_commands.push(command(&format!(
                "rule add priority {priority} to {dns}/32 ipproto {protocol} dport 53 lookup main"
            )));
        }
    }
    for network in &blocked_v4 {
        ip_commands.push(command(&format!(
            "rule add priority 200 to {network} prohibit"
        )));
    }
    for network in &blocked_v6 {
        ip_commands.push(command(&format!(
            "-6 rule add priority 200 to {network} prohibit"
        )));
    }

    Policy {
        nft_ruleset: nft,
        ip_commands,
    }
}
