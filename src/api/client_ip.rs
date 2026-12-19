// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Client IP behind a reverse proxy or ingress.
//!
//! By default the client is the TCP peer, exactly as before. When `VEYRON_TRUSTED_PROXIES`
//! lists the proxies in front of the API (comma-separated IPs and CIDRs), and only when the
//! peer is one of them, the client is read from `X-Forwarded-For` by walking the header from
//! the right and stopping at the first entry that is not a trusted proxy. Everything to the
//! left of that entry is client-controlled and is never used. A header from a peer that is not
//! trusted is ignored. Anything malformed falls back to the peer address.

use std::net::IpAddr;

/// Longest `X-Forwarded-For` value (all header lines together) that is looked at.
pub const MAX_XFF_LEN: usize = 2048;
/// Most hops that are walked.
pub const MAX_XFF_HOPS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn parse(s: &str) -> Option<Self> {
        let (ip, prefix) = match s.split_once('/') {
            Some((ip, p)) => (ip.trim(), Some(p.trim().parse::<u8>().ok()?)),
            None => (s.trim(), None),
        };
        let addr = canonical(ip.parse::<IpAddr>().ok()?);
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(Self { addr, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, canonical(ip)) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                mask_eq(u32::from(a) as u128, u32::from(b) as u128, 32, self.prefix)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                mask_eq(u128::from(a), u128::from(b), 128, self.prefix)
            }
            _ => false,
        }
    }
}

fn mask_eq(a: u128, b: u128, bits: u32, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let shift = bits - prefix as u32;
    (a >> shift) == (b >> shift)
}

/// IPv4-mapped IPv6 (`::ffff:1.2.3.4`) is the IPv4 address.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

/// The set of proxies whose `X-Forwarded-For` is believed. Empty (the default) trusts none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    nets: Vec<Cidr>,
}

impl TrustedProxies {
    /// Parse a comma-separated list of IPs and CIDRs. Entries that do not parse are skipped
    /// (fewer trusted proxies is the safe direction) and returned so the caller can warn.
    pub fn parse(list: &str) -> (Self, Vec<String>) {
        let mut nets = Vec::new();
        let mut bad = Vec::new();
        for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match Cidr::parse(item) {
                Some(c) => nets.push(c),
                None => bad.push(item.to_string()),
            }
        }
        (Self { nets }, bad)
    }

    /// From `VEYRON_TRUSTED_PROXIES`. Logs (the entry text only) what it skipped.
    pub fn from_env() -> Self {
        let raw = std::env::var("VEYRON_TRUSTED_PROXIES").unwrap_or_default();
        let (t, bad) = Self::parse(&raw);
        for b in bad {
            log::warn!("VEYRON_TRUSTED_PROXIES: ignoring unparsable entry {b:?}");
        }
        if !t.is_empty() {
            log::info!(
                "trusting X-Forwarded-For from {} proxy range(s) (VEYRON_TRUSTED_PROXIES)",
                t.nets.len()
            );
        }
        t
    }

    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        self.nets.iter().any(|n| n.contains(ip))
    }

    /// The client address of a request from `peer` carrying `forwarded_for` header values
    /// (one string per header line, in order).
    pub fn client_ip(&self, peer: IpAddr, forwarded_for: &[&str]) -> IpAddr {
        let peer = canonical(peer);
        if self.is_empty() || !self.contains(peer) {
            return peer;
        }
        let total: usize = forwarded_for.iter().map(|v| v.len() + 1).sum();
        if total == 0 || total > MAX_XFF_LEN {
            return peer;
        }
        let hops: Vec<&str> = forwarded_for
            .iter()
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .collect();
        if hops.len() > MAX_XFF_HOPS {
            return peer;
        }
        let mut leftmost = None;
        for hop in hops.iter().rev() {
            let Some(ip) = parse_hop(hop) else {
                return peer;
            };
            if !self.contains(ip) {
                return ip;
            }
            leftmost = Some(ip);
        }
        // Every hop was one of our own proxies: the left-most is as far back as it goes.
        leftmost.unwrap_or(peer)
    }
}

/// One `X-Forwarded-For` entry: an IP, optionally with a port (`1.2.3.4:80`, `[::1]:80`)
/// or brackets.
fn parse_hop(s: &str) -> Option<IpAddr> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(canonical(ip));
    }
    if let Ok(sa) = s.parse::<std::net::SocketAddr>() {
        return Some(canonical(sa.ip()));
    }
    s.strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .and_then(|r| r.parse::<IpAddr>().ok())
        .map(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tp(s: &str) -> TrustedProxies {
        let (t, bad) = TrustedProxies::parse(s);
        assert!(bad.is_empty(), "{bad:?}");
        t
    }
    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn empty_config_always_uses_the_peer() {
        let t = TrustedProxies::default();
        assert!(t.is_empty());
        assert_eq!(t.client_ip(ip("10.0.0.1"), &["1.2.3.4"]), ip("10.0.0.1"));
        assert_eq!(
            tp("").client_ip(ip("10.0.0.1"), &["1.2.3.4"]),
            ip("10.0.0.1")
        );
        assert_eq!(
            tp(" , ,").client_ip(ip("10.0.0.1"), &["1.2.3.4"]),
            ip("10.0.0.1")
        );
    }

    #[test]
    fn untrusted_peer_cannot_spoof() {
        let t = tp("10.0.0.0/8");
        assert_eq!(
            t.client_ip(ip("203.0.113.9"), &["1.2.3.4"]),
            ip("203.0.113.9")
        );
        assert_eq!(
            t.client_ip(ip("203.0.113.9"), &["10.0.0.1, 1.2.3.4"]),
            ip("203.0.113.9")
        );
    }

    #[test]
    fn trusted_peer_uses_the_header() {
        let t = tp("10.0.0.0/8");
        assert_eq!(
            t.client_ip(ip("10.1.1.1"), &["198.51.100.7"]),
            ip("198.51.100.7")
        );
        // No header: the peer itself.
        assert_eq!(t.client_ip(ip("10.1.1.1"), &[]), ip("10.1.1.1"));
    }

    #[test]
    fn walks_from_the_right_so_a_spoofed_left_entry_is_ignored() {
        let t = tp("10.0.0.0/8, 192.168.5.5");
        // The client sent "6.6.6.6"; the edge proxy appended the real client, the inner proxy its hop.
        let h = "6.6.6.6, 198.51.100.7, 10.2.2.2, 192.168.5.5";
        assert_eq!(t.client_ip(ip("10.1.1.1"), &[h]), ip("198.51.100.7"));
        // Same chain split over several header lines.
        assert_eq!(
            t.client_ip(
                ip("10.1.1.1"),
                &["6.6.6.6", "198.51.100.7, 10.2.2.2", "192.168.5.5"]
            ),
            ip("198.51.100.7")
        );
        // A forged trusted-looking entry on the left changes nothing.
        assert_eq!(
            t.client_ip(ip("10.1.1.1"), &["10.9.9.9, 198.51.100.7"]),
            ip("198.51.100.7")
        );
    }

    #[test]
    fn all_trusted_chain_gives_the_leftmost() {
        let t = tp("10.0.0.0/8");
        assert_eq!(
            t.client_ip(ip("10.1.1.1"), &["10.3.3.3, 10.2.2.2"]),
            ip("10.3.3.3")
        );
    }

    #[test]
    fn malformed_entries_fall_back_to_the_peer() {
        let t = tp("10.0.0.0/8");
        for bad in [
            "unknown",
            "198.51.100.7, garbage",
            "198.51.100.7,",
            "198.51.100.7, 999.1.1.1",
            "198.51.100.7; for=x",
            "",
        ] {
            assert_eq!(
                t.client_ip(ip("10.1.1.1"), &[bad]),
                ip("10.1.1.1"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn header_length_and_hop_caps() {
        let t = tp("10.0.0.0/8");
        let long = format!("{}198.51.100.7", "1.1.1.1, ".repeat(400));
        assert!(long.len() > MAX_XFF_LEN);
        assert_eq!(t.client_ip(ip("10.1.1.1"), &[&long]), ip("10.1.1.1"));
        let many = format!("{}198.51.100.7", "1.1.1.1,".repeat(40));
        assert!(many.len() < MAX_XFF_LEN);
        assert_eq!(t.client_ip(ip("10.1.1.1"), &[&many]), ip("10.1.1.1"));
    }

    #[test]
    fn ipv6_peers_hops_and_cidrs() {
        let t = tp("fd00::/8, 2001:db8:1::/48");
        assert_eq!(
            t.client_ip(ip("fd00::5"), &["2001:db8:ffff::9, 2001:db8:1::7"]),
            ip("2001:db8:ffff::9")
        );
        assert_eq!(
            t.client_ip(ip("fd00::5"), &["[2001:db8:ffff::9]:443"]),
            ip("2001:db8:ffff::9")
        );
        assert_eq!(
            t.client_ip(ip("fd00::5"), &["[2001:db8:ffff::9]"]),
            ip("2001:db8:ffff::9")
        );
        // An IPv6 peer outside the list is not trusted.
        assert_eq!(
            t.client_ip(ip("2001:db8:2::1"), &["1.2.3.4"]),
            ip("2001:db8:2::1")
        );
        // Mixed families: a v4 proxy list does not trust a v6 peer.
        assert_eq!(
            tp("10.0.0.0/8").client_ip(ip("fd00::5"), &["1.2.3.4"]),
            ip("fd00::5")
        );
    }

    #[test]
    fn ipv4_mapped_addresses_match_ipv4_rules() {
        let t = tp("10.0.0.0/8");
        assert_eq!(
            t.client_ip(ip("::ffff:10.0.0.9"), &["198.51.100.7:4711"]),
            ip("198.51.100.7")
        );
        assert_eq!(
            t.client_ip(ip("::ffff:1.2.3.4"), &["9.9.9.9"]),
            ip("1.2.3.4")
        );
    }

    #[test]
    fn parse_reports_bad_entries_and_keeps_good_ones() {
        let (t, bad) = TrustedProxies::parse("10.0.0.0/8, nope, 10.0.0.0/33, 1.2.3.4/32, ::1");
        assert_eq!(bad, vec!["nope", "10.0.0.0/33"]);
        assert!(t.contains(ip("10.9.9.9")) && t.contains(ip("1.2.3.4")) && t.contains(ip("::1")));
        assert!(!t.contains(ip("1.2.3.5")));
        // /0 trusts everything of that family.
        assert!(tp("0.0.0.0/0").contains(ip("8.8.8.8")));
        assert!(!tp("0.0.0.0/0").contains(ip("::1")));
    }
}
