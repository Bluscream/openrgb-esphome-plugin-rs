//! Which nodes to connect to: configured entries merged with nodes found over mDNS.

use crate::settings::NodeConfig;
use std::net::{IpAddr, Ipv6Addr};

pub const DEFAULT_PORT: u16 = 6053;

/// `host[:port]` as typed by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: Option<u16>,
}

impl Endpoint {
    /// Parses `host`, `host:port`, `1.2.3.4:6053`, `[::1]:6053` or a bare IPv6 address.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (host, after) = rest.split_once(']')?;
            host.parse::<Ipv6Addr>().ok()?;
            match after {
                "" => (host, None),
                _ => (host, Some(after.strip_prefix(':')?.parse().ok()?)),
            }
        } else if text.parse::<Ipv6Addr>().is_ok() {
            (text, None)
        } else if let Some((host, port)) = text.split_once(':') {
            (host, Some(port.parse().ok()?))
        } else {
            (text, None)
        };
        let valid = !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
        valid.then(|| Self {
            host: host.to_owned(),
            port,
        })
    }

    /// Lowercase host without a trailing dot or `.local`, used to match entries and nodes.
    pub fn name_key(&self) -> String {
        normalize_name(&self.host)
    }

    fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }
}

/// `esphome-desk.local.` -> `esphome-desk`.
pub fn normalize_name(name: &str) -> String {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    name.strip_suffix(".local")
        .map_or(name.clone(), str::to_owned)
}

fn connect_string(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// A node announced over mDNS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    /// Normalized host name, e.g. `esphome-desk`.
    pub name: String,
    /// Every address announced so far, newest first. Not all of them have to work.
    pub ips: Vec<IpAddr>,
    pub port: u16,
    /// The announcement says the node wants an encryption key.
    pub encrypted: bool,
    pub friendly_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Settings,
    Discovered,
    Both,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Discovered => "mDNS",
            Self::Both => "mDNS + settings",
        }
    }
}

/// Credentials for one node. `Debug` never shows them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub encryption_key: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field(
                "encryption_key",
                &self.encryption_key.as_ref().map(|_| ".."),
            )
            .field("password", &self.password.as_ref().map(|_| ".."))
            .finish()
    }
}

/// One node the plugin knows about, connected or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Stable id: the normalized host name or address.
    pub key: String,
    /// Friendly name from mDNS, else the key.
    pub label: String,
    /// What to connect to, `host:port`, in the order to try. Never empty.
    pub addresses: Vec<String>,
    pub credentials: Credentials,
    pub source: Source,
    /// Announced as encrypted, but no key is configured: connecting would fail.
    pub needs_key: bool,
    pub enabled: bool,
}

impl Target {
    /// Should a connection be running for this node?
    pub fn runs(&self) -> bool {
        self.enabled && !self.needs_key
    }

    /// The same node with the same settings, whatever its addresses?
    pub fn same_connection(&self, other: &Self) -> bool {
        let without_addresses = |target: &Self| Self {
            addresses: Vec::new(),
            ..target.clone()
        };
        without_addresses(self) == without_addresses(other)
    }

    pub fn encryption_label(&self) -> &'static str {
        if self.credentials.encryption_key.is_some() {
            "encrypted"
        } else if self.needs_key {
            "key needed"
        } else {
            "none"
        }
    }
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

fn matches(endpoint: &Endpoint, node: &Discovered) -> bool {
    endpoint.name_key() == node.name || endpoint.ip().is_some_and(|ip| node.ips.contains(&ip))
}

/// Configured entries (with any matching discovered node folded in) followed by discovered
/// nodes that have no entry, sorted by key. Entries with an unusable address are skipped.
pub fn targets(configs: &[NodeConfig], discovered: &[Discovered]) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    let mut used = vec![false; discovered.len()];
    for config in configs {
        let Some(endpoint) = Endpoint::parse(&config.address) else {
            continue;
        };
        let found = discovered
            .iter()
            .enumerate()
            .find(|(_, d)| matches(&endpoint, d));
        let key = found.map_or_else(|| endpoint.name_key(), |(_, d)| d.name.clone());
        if out.iter().any(|t| t.key == key) {
            continue;
        }
        // A typed name may not resolve on this machine; the announced addresses do. A typed
        // address goes first.
        let mut hosts: Vec<String> = Vec::new();
        if endpoint.ip().is_some() || found.is_none() {
            hosts.push(endpoint.host.clone());
        }
        if let Some((_, d)) = found {
            let others = d.ips.iter().filter(|ip| endpoint.ip() != Some(**ip));
            hosts.extend(others.map(ToString::to_string));
        }
        let port = endpoint
            .port
            .or(found.map(|(_, d)| d.port))
            .unwrap_or(DEFAULT_PORT);
        if let Some((i, _)) = found {
            used[i] = true;
        }
        let credentials = Credentials {
            encryption_key: non_empty(&config.encryption_key),
            password: non_empty(&config.password),
        };
        out.push(Target {
            label: found
                .map(|(_, d)| d.friendly_name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| key.clone()),
            key,
            addresses: hosts.iter().map(|h| connect_string(h, port)).collect(),
            needs_key: found.is_some_and(|(_, d)| d.encrypted)
                && credentials.encryption_key.is_none(),
            credentials,
            source: if found.is_some() {
                Source::Both
            } else {
                Source::Settings
            },
            enabled: config.enabled,
        });
    }
    for (node, _) in discovered.iter().zip(&used).filter(|(_, used)| !**used) {
        if out.iter().any(|t| t.key == node.name) {
            continue;
        }
        out.push(Target {
            key: node.name.clone(),
            label: non_empty(&node.friendly_name).unwrap_or_else(|| node.name.clone()),
            addresses: node
                .ips
                .iter()
                .map(|ip| connect_string(&ip.to_string(), node.port))
                .collect(),
            credentials: Credentials::default(),
            source: Source::Discovered,
            needs_key: node.encrypted,
            enabled: true,
        });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(text: &str) -> Option<(String, Option<u16>)> {
        Endpoint::parse(text).map(|e| (e.host, e.port))
    }

    fn found(name: &str, ip: &str, encrypted: bool) -> Discovered {
        Discovered {
            name: name.into(),
            ips: ip.split(',').map(|ip| ip.parse().unwrap()).collect(),
            port: 6053,
            encrypted,
            friendly_name: format!("{name} friendly"),
        }
    }

    fn config(address: &str, key: &str) -> NodeConfig {
        NodeConfig {
            address: address.into(),
            encryption_key: key.into(),
            ..NodeConfig::default()
        }
    }

    #[test]
    fn parses_endpoints() {
        assert_eq!(ep("desk"), Some(("desk".into(), None)));
        assert_eq!(
            ep(" desk.local:6054 "),
            Some(("desk.local".into(), Some(6054)))
        );
        assert_eq!(ep("10.0.0.2:1"), Some(("10.0.0.2".into(), Some(1))));
        assert_eq!(ep("[fe80::1]:6053"), Some(("fe80::1".into(), Some(6053))));
        assert_eq!(ep("[fe80::1]"), Some(("fe80::1".into(), None)));
        assert_eq!(ep("fe80::1"), Some(("fe80::1".into(), None)));
        for bad in [
            "",
            "desk:",
            "desk:99999",
            "a b",
            "[nope]:1",
            "[::1]x",
            "http://x",
        ] {
            assert_eq!(ep(bad), None, "{bad}");
        }
    }

    #[test]
    fn normalizes_names() {
        assert_eq!(normalize_name("ESPHome-Desk.local."), "esphome-desk");
        assert_eq!(normalize_name("10.0.0.2"), "10.0.0.2");
    }

    #[test]
    fn manual_entry_without_discovery() {
        let t = targets(&[config("10.0.0.2", "")], &[]);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].key, "10.0.0.2");
        assert_eq!(t[0].addresses, ["10.0.0.2:6053"]);
        assert_eq!(t[0].source, Source::Settings);
        assert!(t[0].runs());
        assert_eq!(t[0].encryption_label(), "none");
    }

    #[test]
    fn entry_by_name_uses_announced_address_and_its_key() {
        let t = targets(
            &[config("Desk.local", "k")],
            &[found("desk", "10.0.0.7", true)],
        );
        assert_eq!(t.len(), 1, "merged");
        assert_eq!(t[0].key, "desk");
        assert_eq!(t[0].addresses, ["10.0.0.7:6053"]);
        assert_eq!(t[0].label, "desk friendly");
        assert_eq!(t[0].source, Source::Both);
        assert!(!t[0].needs_key && t[0].runs());
        assert_eq!(t[0].encryption_label(), "encrypted");
    }

    #[test]
    fn every_announced_address_is_tried() {
        let node = [found("desk", "10.0.0.7,10.0.1.7", false)];
        let by_name = &targets(&[config("desk", "")], &node)[0];
        assert_eq!(by_name.addresses, ["10.0.0.7:6053", "10.0.1.7:6053"]);
        assert_eq!(targets(&[], &node)[0].addresses, by_name.addresses);

        let by_ip = &targets(&[config("10.0.1.7", "")], &node)[0];
        assert_eq!(by_ip.key, "desk");
        assert_eq!(
            by_ip.addresses,
            ["10.0.1.7:6053", "10.0.0.7:6053"],
            "typed address first"
        );
        assert!(!by_ip.same_connection(&targets(&[config("desk", "k")], &node)[0]));
        assert!(by_ip.same_connection(by_name));
    }

    #[test]
    fn entry_by_ip_matches_and_keeps_explicit_port() {
        let t = targets(
            &[config("10.0.0.7:7000", "")],
            &[found("desk", "10.0.0.7", false)],
        );
        assert_eq!(t[0].key, "desk");
        assert_eq!(t[0].addresses, ["10.0.0.7:7000"]);
    }

    #[test]
    fn discovered_encrypted_node_without_key_does_not_run() {
        let t = targets(
            &[],
            &[found("b", "10.0.0.9", true), found("a", "10.0.0.8", false)],
        );
        let keys: Vec<_> = t.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["a", "b"], "sorted");
        assert!(t[0].runs());
        assert!(t[1].needs_key && !t[1].runs());
        assert_eq!(t[1].encryption_label(), "key needed");
    }

    #[test]
    fn disabled_entry_and_duplicates() {
        let mut off = config("desk", "");
        off.enabled = false;
        let t = targets(
            &[off, config("10.0.0.7", ""), config("bad host", "")],
            &[found("desk", "10.0.0.7", false)],
        );
        assert_eq!(
            t.len(),
            1,
            "second entry for the same node and bad entry dropped"
        );
        assert!(!t[0].enabled && !t[0].runs());
    }

    #[test]
    fn ipv6_addresses_get_brackets() {
        let t = targets(&[config("[fe80::1]:6053", "")], &[]);
        assert_eq!(t[0].addresses, ["[fe80::1]:6053"]);
    }

    #[test]
    fn credentials_debug_is_redacted() {
        let c = Credentials {
            encryption_key: Some("secret-key".into()),
            password: Some("secret-pw".into()),
        };
        let text = format!("{c:?}");
        assert!(!text.contains("secret"), "{text}");
    }
}
