//! Finds ESPHome nodes over mDNS and remembers every address announced for each.
//!
//! A node can be announced with several addresses at once, and not all of them have to work: on a
//! machine in two networks, a router may keep announcing the address a node had before it moved to
//! the other one. This browses with `mdns-sd` directly because `esphome-client`'s discovery hands
//! out one arbitrary address per announcement.

use crate::node::{Discovered, normalize_name};
use mdns_sd::{Receiver, ResolvedService, ServiceDaemon, ServiceEvent};
use std::collections::BTreeMap;
use std::net::IpAddr;

const SERVICE: &str = "_esphomelib._tcp.local.";
/// Addresses remembered per node; the ones learned longest ago are forgotten first.
const MAX_ADDRESSES: usize = 6;

/// A running mDNS search; dropping it stops the search.
pub struct Browser {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
}

impl Browser {
    /// # Errors
    /// When the mDNS daemon cannot be started.
    pub fn start() -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        match daemon.browse(SERVICE) {
            Ok(events) => Ok(Self { daemon, events }),
            Err(e) => {
                stop(&daemon);
                Err(e)
            }
        }
    }

    /// The next announcement, or `None` when the search stopped.
    pub async fn next(&self) -> Option<Discovered> {
        loop {
            if let ServiceEvent::ServiceResolved(info) = self.events.recv_async().await.ok()?
                && let Some(found) = to_discovered(&info)
            {
                return Some(found);
            }
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        stop(&self.daemon);
    }
}

fn stop(daemon: &ServiceDaemon) {
    // `Again` means the daemon's command queue is full right now.
    for _ in 0..5 {
        if !matches!(daemon.shutdown(), Err(mdns_sd::Error::Again)) {
            return;
        }
    }
}

fn to_discovered(info: &ResolvedService) -> Option<Discovered> {
    let ips = usable(
        info.get_addresses()
            .iter()
            .map(mdns_sd::ScopedIp::to_ip_addr),
    );
    (!ips.is_empty()).then(|| Discovered {
        name: normalize_name(info.get_hostname()),
        ips,
        port: info.get_port(),
        encrypted: info.get_property("api_encryption").is_some(),
        friendly_name: info
            .get_property_val_str("friendly_name")
            .unwrap_or_default()
            .to_owned(),
    })
}

/// Sorted (IPv4 first) without IPv6 link-local addresses, which need an interface to connect to.
fn usable(ips: impl Iterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = ips
        .filter(|ip| !matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()))
        .collect();
    ips.sort_unstable();
    ips.dedup();
    ips
}

/// Adds an announcement to the known nodes. Addresses learned earlier are kept behind new ones,
/// because announcements from two networks can replace each other. Returns whether anything
/// changed; repeating known addresses in any order does not.
pub fn remember(known: &mut BTreeMap<String, Discovered>, mut found: Discovered) -> bool {
    if let Some(old) = known.get(&found.name) {
        let mut ips: Vec<IpAddr> = found
            .ips
            .iter()
            .filter(|ip| !old.ips.contains(ip))
            .chain(&old.ips)
            .copied()
            .collect();
        ips.truncate(MAX_ADDRESSES);
        found.ips = ips;
        if *old == found {
            return false;
        }
    }
    known.insert(found.name.clone(), found);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ips(list: &[&str]) -> Vec<IpAddr> {
        list.iter().map(|ip| ip.parse().unwrap()).collect()
    }

    fn found(list: &[&str]) -> Discovered {
        Discovered {
            name: "desk".into(),
            ips: ips(list),
            port: 6053,
            encrypted: false,
            friendly_name: String::new(),
        }
    }

    #[test]
    fn reads_every_address_of_an_announcement() {
        let info = mdns_sd::ServiceInfo::new(
            SERVICE,
            "desk",
            "Desk.local.",
            "192.168.2.105,192.168.179.4,fe80::1",
            6053,
            &[("api_encryption", "x"), ("friendly_name", "My Desk")][..],
        )
        .unwrap()
        .as_resolved_service();
        let d = to_discovered(&info).unwrap();
        assert_eq!(d.name, "desk");
        assert_eq!(d.ips, ips(&["192.168.2.105", "192.168.179.4"]));
        assert_eq!((d.port, d.encrypted), (6053, true));
        assert_eq!(d.friendly_name, "My Desk");
    }

    #[test]
    fn alternating_announcements_settle() {
        let mut known = BTreeMap::new();
        assert!(remember(&mut known, found(&["10.0.0.1"])));
        assert!(remember(&mut known, found(&["10.0.1.1"])));
        assert_eq!(
            known["desk"].ips,
            ips(&["10.0.1.1", "10.0.0.1"]),
            "newest first"
        );
        for again in ["10.0.0.1", "10.0.1.1", "10.0.0.1"] {
            assert!(!remember(&mut known, found(&[again])), "{again}");
        }
    }

    #[test]
    fn oldest_addresses_are_forgotten() {
        let mut known = BTreeMap::new();
        for i in 0..20 {
            assert!(remember(&mut known, found(&[&format!("10.0.0.{i}")])));
        }
        let kept = &known["desk"].ips;
        assert_eq!(kept.len(), MAX_ADDRESSES);
        assert_eq!(kept[0], ips(&["10.0.0.19"])[0]);
    }
}
