// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Which address a request really came from, for rate limits.
//!
//! Behind a reverse proxy every connection comes from the proxy, so the visitor's
//! address has to be read from a header. A header is only believable when it was
//! written by a proxy we trust, so there are three modes:
//!
//! - **Fly**: `Fly-Client-IP` is trusted (set when `FLY_APP_NAME` is).
//! - **Proxies**: `EMBER_TRUSTED_PROXY` lists addresses or CIDR ranges. When the
//!   connection comes from one of them, `X-Forwarded-For` is read from the right,
//!   skipping trusted proxies; the first other entry is the visitor.
//! - **Direct**: no header is trusted. The connection's own address is used.

use axum::http::HeaderMap;
use std::net::IpAddr;

/// One trusted address or range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Net {
    fn parse(s: &str) -> Result<Net, String> {
        let (ip, prefix) = match s.split_once('/') {
            Some((ip, p)) => (ip, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = ip
            .trim()
            .parse()
            .map_err(|_| format!("`{s}` is not an IP address or CIDR range"))?;
        let addr = addr.to_canonical();
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => max,
            Some(p) => p
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("`{s}` has a bad prefix length (0 to {max})"))?,
        };
        Ok(Net { addr, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                let mask = u32::MAX.checked_shl(32 - self.prefix as u32).unwrap_or(0);
                u32::from(a) & mask == u32::from(b) & mask
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                let mask = u128::MAX.checked_shl(128 - self.prefix as u32).unwrap_or(0);
                u128::from(a) & mask == u128::from(b) & mask
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub enum ClientAddr {
    /// Trust no forwarded header.
    #[default]
    Direct,
    /// Trust `Fly-Client-IP`.
    Fly,
    /// Trust `X-Forwarded-For` from these proxies.
    Proxies { nets: Vec<Net>, text: String },
}

impl ClientAddr {
    /// `list` is the value of `EMBER_TRUSTED_PROXY`. When it is set it wins over Fly.
    pub fn from_settings(on_fly: bool, list: Option<&str>) -> Result<ClientAddr, String> {
        let mut nets = Vec::new();
        for part in list.unwrap_or("").split(',') {
            let part = part.trim();
            if !part.is_empty() {
                nets.push(Net::parse(part)?);
            }
        }
        Ok(if !nets.is_empty() {
            let text = list.unwrap_or("").split(',').map(str::trim);
            let text = text
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            ClientAddr::Proxies { nets, text }
        } else if on_fly {
            ClientAddr::Fly
        } else {
            ClientAddr::Direct
        })
    }

    /// The line printed at start-up.
    pub fn describe(&self) -> String {
        match self {
            ClientAddr::Fly => "Visitor address: Fly-Client-IP header (running on Fly)".into(),
            ClientAddr::Proxies { text, .. } => {
                format!("Visitor address: X-Forwarded-For from trusted proxies {text}")
            }
            ClientAddr::Direct => "Visitor address: direct connection, no proxy trusted \
                 (behind a reverse proxy, set EMBER_TRUSTED_PROXY)"
                .into(),
        }
    }

    /// True in direct mode: the caller may tell the operator that a proxy is in front.
    pub fn is_direct(&self) -> bool {
        matches!(self, ClientAddr::Direct)
    }

    /// The name to rate-limit this request under: the visitor's address, or for
    /// IPv6 its /64. One home or phone gets a whole /64, so limiting single
    /// IPv6 addresses would limit nobody.
    pub fn limit_key(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> String {
        let visitor = self.visitor(peer, headers);
        match visitor.parse() {
            Ok(IpAddr::V6(ip)) => {
                let [a, b, c, d, ..] = ip.segments();
                format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
            }
            _ => visitor,
        }
    }

    /// The address this request came from. Empty if nothing is known.
    pub fn visitor(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> String {
        let peer_text = peer.map(|p| p.to_canonical().to_string());
        match self {
            ClientAddr::Direct => peer_text.unwrap_or_default(),
            ClientAddr::Fly => headers
                .get("fly-client-ip")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
                .or(peer_text)
                .unwrap_or_default(),
            ClientAddr::Proxies { nets, .. } => {
                let trusted = |ip: IpAddr| nets.iter().any(|n| n.contains(ip));
                match peer {
                    Some(p) if trusted(p) => forwarded(headers, &trusted)
                        .map(|ip| ip.to_string())
                        .or(peer_text)
                        .unwrap_or_default(),
                    _ => peer_text.unwrap_or_default(),
                }
            }
        }
    }
}

/// Walk `X-Forwarded-For` from the right, past trusted proxies. None if the header
/// is missing or unreadable, or holds nothing but trusted proxies.
fn forwarded(headers: &HeaderMap, trusted: &dyn Fn(IpAddr) -> bool) -> Option<IpAddr> {
    let mut parts: Vec<&str> = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        parts.extend(value.to_str().ok()?.split(',').map(str::trim));
    }
    // Walk from the right, where our own proxy wrote. The first address that is
    // not a trusted proxy is the visitor; nothing to its left was written by us,
    // so an unreadable entry there cannot matter.
    for part in parts.into_iter().rev() {
        let ip = entry_ip(part)?;
        if !trusted(ip) {
            return Some(ip);
        }
    }
    None
}

/// An address as a proxy writes it: `1.2.3.4`, `1.2.3.4:5`, `::1`, `[::1]:5`.
fn entry_ip(s: &str) -> Option<IpAddr> {
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(ip.to_canonical());
    }
    s.parse::<std::net::SocketAddr>()
        .ok()
        .map(|a| a.ip().to_canonical())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn proxies(list: &str) -> ClientAddr {
        ClientAddr::from_settings(false, Some(list)).unwrap()
    }

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    fn xff(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        h
    }

    #[test]
    fn modes() {
        assert!(matches!(
            ClientAddr::from_settings(false, None).unwrap(),
            ClientAddr::Direct
        ));
        assert!(matches!(
            ClientAddr::from_settings(false, Some("  ")).unwrap(),
            ClientAddr::Direct
        ));
        assert!(matches!(
            ClientAddr::from_settings(true, None).unwrap(),
            ClientAddr::Fly
        ));
        assert!(matches!(
            ClientAddr::from_settings(true, Some("10.0.0.1")).unwrap(),
            ClientAddr::Proxies { .. }
        ));
        assert!(ClientAddr::from_settings(false, Some("10.0.0.1, nope")).is_err());
        assert!(ClientAddr::from_settings(false, Some("10.0.0.0/33")).is_err());
        assert!(ClientAddr::from_settings(false, Some("::/129")).is_err());
        assert!(proxies("10.0.0.1, fd00::/8")
            .describe()
            .contains("10.0.0.1, fd00::/8"));
    }

    #[test]
    fn ranges() {
        let n = Net::parse("10.1.0.0/16").unwrap();
        assert!(n.contains("10.1.200.3".parse().unwrap()));
        assert!(!n.contains("10.2.0.1".parse().unwrap()));
        assert!(!n.contains("fd00::1".parse().unwrap()));
        let all = Net::parse("0.0.0.0/0").unwrap();
        assert!(all.contains("8.8.8.8".parse().unwrap()));
        let v6 = Net::parse("fd00::/8").unwrap();
        assert!(v6.contains("fdab::1".parse().unwrap()));
        assert!(!v6.contains("fe80::1".parse().unwrap()));
        // An IPv4 peer that arrives as an IPv4-mapped IPv6 address still matches.
        assert!(Net::parse("10.0.0.1")
            .unwrap()
            .contains("::ffff:10.0.0.1".parse().unwrap()));
    }

    #[test]
    fn direct_ignores_the_header() {
        let c = ClientAddr::Direct;
        assert_eq!(c.visitor(ip("203.0.113.9"), &xff("1.2.3.4")), "203.0.113.9");
    }

    #[test]
    fn untrusted_peer_cannot_pick_its_address() {
        let c = proxies("10.0.0.1");
        assert_eq!(c.visitor(ip("203.0.113.9"), &xff("1.2.3.4")), "203.0.113.9");
    }

    #[test]
    fn trusted_peer_is_believed() {
        let c = proxies("10.0.0.1");
        assert_eq!(
            c.visitor(ip("10.0.0.1"), &xff("198.51.100.7")),
            "198.51.100.7"
        );
    }

    #[test]
    fn spoofed_left_most_entry_does_not_win() {
        let c = proxies("10.0.0.1");
        // The visitor sent "6.6.6.6"; the proxy appended the real address.
        assert_eq!(
            c.visitor(ip("10.0.0.1"), &xff("6.6.6.6, 198.51.100.7")),
            "198.51.100.7"
        );
    }

    #[test]
    fn junk_left_of_the_visitor_is_ignored() {
        let c = proxies("10.0.0.1");
        assert_eq!(
            c.visitor(ip("10.0.0.1"), &xff("x, 198.51.100.7")),
            "198.51.100.7"
        );
    }

    #[test]
    fn two_trusted_hops() {
        let c = proxies("10.0.0.0/24");
        assert_eq!(
            c.visitor(ip("10.0.0.1"), &xff("6.6.6.6, 198.51.100.7, 10.0.0.2")),
            "198.51.100.7"
        );
    }

    #[test]
    fn ipv6_visitor() {
        let c = proxies("10.0.0.1");
        assert_eq!(
            c.visitor(ip("10.0.0.1"), &xff("2001:db8::1")),
            "2001:db8::1"
        );
        assert_eq!(
            c.visitor(ip("10.0.0.1"), &xff("[2001:db8::2]:443")),
            "2001:db8::2"
        );
    }

    #[test]
    fn one_ipv6_network_is_one_visitor() {
        let c = proxies("10.0.0.1");
        let key = |a: &str| c.limit_key(ip("10.0.0.1"), &xff(a));
        assert_eq!(key("2001:db8:1:2::1"), key("2001:db8:1:2:ffff::9"));
        assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"));
        assert_eq!(key("198.51.100.7"), "198.51.100.7");
    }

    #[test]
    fn bad_header_falls_back_to_the_peer() {
        let c = proxies("10.0.0.1");
        for bad in ["not-an-ip", "1.2.3.4,", "198.51.100.7, garbage", ""] {
            assert_eq!(c.visitor(ip("10.0.0.1"), &xff(bad)), "10.0.0.1", "{bad:?}");
        }
        let mut h = HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap(),
        );
        assert_eq!(c.visitor(ip("10.0.0.1"), &h), "10.0.0.1");
        assert_eq!(c.visitor(ip("10.0.0.1"), &HeaderMap::new()), "10.0.0.1");
        // Only trusted proxies listed: nobody to blame but the peer.
        assert_eq!(c.visitor(ip("10.0.0.1"), &xff("10.0.0.1")), "10.0.0.1");
    }

    #[test]
    fn fly_is_unchanged() {
        let c = ClientAddr::Fly;
        let mut h = HeaderMap::new();
        h.insert("fly-client-ip", HeaderValue::from_static("198.51.100.7"));
        assert_eq!(c.visitor(ip("172.16.0.1"), &h), "198.51.100.7");
        assert_eq!(c.visitor(ip("172.16.0.1"), &xff("1.2.3.4")), "172.16.0.1");
        assert_eq!(c.visitor(None, &HeaderMap::new()), "");
    }
}
