//! Client address resolution behind trusted reverse proxies.
//!
//! The TCP peer is the only address the API can verify. `X-Forwarded-For` is
//! read only when that peer is a configured trusted proxy (`TRUSTED_PROXIES`),
//! and then only from the right: each trusted proxy appends the address it
//! received the connection from, so the rightmost entry that is not itself a
//! trusted proxy is the real client. Entries to its left were supplied by the
//! client and are ignored, which defeats spoofed headers.
//!
//! With no trusted proxies configured (the default), forwarding headers are
//! ignored entirely.

use axum::http::{header::HeaderName, HeaderMap};
use std::fmt;
use std::net::IpAddr;

static X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// Most forwarding hops examined; a longer chain falls back to the last
/// trusted hop instead of costing unbounded work per request.
const MAX_HOPS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cidr {
    network: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn parse(text: &str) -> Result<Self, String> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let address: IpAddr = address
            .parse()
            .map_err(|_| format!("invalid address {text:?}"))?;
        let address = address.to_canonical();
        let max = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("invalid prefix in {text:?}"))?,
            None => max,
        };
        if prefix == 0 {
            return Err(format!("{text:?} would trust every address"));
        }
        Ok(Self {
            network: mask(address, prefix),
            prefix,
        })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_ipv4() == self.network.is_ipv4() && mask(ip, self.prefix) == self.network
    }
}

fn mask(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let bits = u32::from(v4) & (u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0));
            IpAddr::V4(bits.into())
        }
        IpAddr::V6(v6) => {
            let bits =
                u128::from(v6) & (u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0));
            IpAddr::V6(bits.into())
        }
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

/// The set of reverse proxies whose `X-Forwarded-For` entries are believed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    ranges: Vec<Cidr>,
}

impl fmt::Debug for TrustedProxies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.ranges.iter().map(ToString::to_string))
            .finish()
    }
}

impl TrustedProxies {
    /// Parses a comma-separated list of addresses or CIDR ranges, for example
    /// `127.0.0.1, ::1, 10.0.0.0/8`. An empty string trusts no proxy.
    pub fn parse(list: &str) -> Result<Self, String> {
        let ranges = list
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(Cidr::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { ranges })
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        self.ranges.iter().any(|range| range.contains(ip))
    }

    /// The client address for a request received from `peer`.
    pub fn resolve(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = peer.to_canonical();
        if !self.is_trusted(peer) {
            return peer;
        }
        // Several X-Forwarded-For headers form one list, in order.
        let mut hops = headers
            .get_all(&X_FORWARDED_FOR)
            .iter()
            .rev()
            .flat_map(|value| value.as_bytes().rsplit(|b| *b == b','));
        let mut nearest = peer;
        for _ in 0..MAX_HOPS {
            let Some(hop) = hops.next() else {
                return nearest;
            };
            let Some(ip) = std::str::from_utf8(hop)
                .ok()
                .and_then(parse_hop)
                .map(|ip| ip.to_canonical())
            else {
                // Unparseable entry: everything from here leftwards is
                // untrustworthy, so the nearest trusted hop is the client.
                return nearest;
            };
            if !self.is_trusted(ip) {
                return ip;
            }
            nearest = ip;
        }
        nearest
    }
}

/// One `X-Forwarded-For` entry: a bare address, `[v6]`, or `[v6]:port` / `v4:port`.
fn parse_hop(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    if let Ok(ip) = text.parse() {
        return Some(ip);
    }
    if let Some(rest) = text.strip_prefix('[') {
        return rest.split_once(']').and_then(|(ip, _)| ip.parse().ok());
    }
    text.rsplit_once(':')
        .filter(|(ip, port)| !ip.contains(':') && port.parse::<u16>().is_ok())
        .and_then(|(ip, _)| ip.parse().ok())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append(&X_FORWARDED_FOR, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn untrusted_peer_ignores_forwarding_headers() {
        let none = TrustedProxies::default();
        let spoofed = headers(&["1.2.3.4"]);
        assert_eq!(none.resolve(ip("203.0.113.5"), &spoofed), ip("203.0.113.5"));

        let proxies = TrustedProxies::parse("10.0.0.0/8").unwrap();
        assert_eq!(
            proxies.resolve(ip("203.0.113.5"), &spoofed),
            ip("203.0.113.5")
        );
    }

    #[test]
    fn trusted_proxy_yields_rightmost_untrusted_hop() {
        let proxies = TrustedProxies::parse("10.0.0.0/8, 127.0.0.1").unwrap();
        // Client forged "1.2.3.4"; the edge proxy appended the real address.
        let chain = headers(&["1.2.3.4, 198.51.100.7, 10.0.0.2"]);
        assert_eq!(proxies.resolve(ip("127.0.0.1"), &chain), ip("198.51.100.7"));
        // Same chain split across several headers.
        let split = headers(&["1.2.3.4", "198.51.100.7", "10.0.0.2"]);
        assert_eq!(proxies.resolve(ip("127.0.0.1"), &split), ip("198.51.100.7"));
    }

    #[test]
    fn missing_or_garbage_header_falls_back_to_nearest_trusted_hop() {
        let proxies = TrustedProxies::parse("10.0.0.0/8").unwrap();
        assert_eq!(
            proxies.resolve(ip("10.0.0.1"), &HeaderMap::new()),
            ip("10.0.0.1")
        );
        let garbage = headers(&["198.51.100.7, not-an-ip, 10.0.0.9"]);
        assert_eq!(proxies.resolve(ip("10.0.0.1"), &garbage), ip("10.0.0.9"));
        let all_trusted = headers(&["10.0.0.3, 10.0.0.2"]);
        assert_eq!(
            proxies.resolve(ip("10.0.0.1"), &all_trusted),
            ip("10.0.0.3")
        );
    }

    #[test]
    fn long_chains_are_bounded() {
        let proxies = TrustedProxies::parse("10.0.0.0/8").unwrap();
        let mut chain = vec!["198.51.100.7".to_string()];
        chain.extend((0..100).map(|i| format!("10.0.{}.{}", i / 250, i % 250 + 1)));
        let header = headers(&[&chain.join(",")]);
        let resolved = proxies.resolve(ip("10.0.0.1"), &header);
        assert!(proxies.is_trusted(resolved), "fell back to a trusted hop");
    }

    #[test]
    fn ports_ipv6_and_mapped_addresses() {
        let proxies = TrustedProxies::parse("::1, 2001:db8::/32").unwrap();
        let chain = headers(&["[2001:db9::5]:4431"]);
        assert_eq!(proxies.resolve(ip("::1"), &chain), ip("2001:db9::5"));
        let v4_port = headers(&["198.51.100.7:5000"]);
        assert_eq!(
            proxies.resolve(ip("2001:db8::1"), &v4_port),
            ip("198.51.100.7")
        );

        let v4 = TrustedProxies::parse("127.0.0.1").unwrap();
        assert!(v4.is_trusted(ip("::ffff:127.0.0.1")));
        assert_eq!(
            v4.resolve(ip("::ffff:127.0.0.1"), &headers(&["::ffff:198.51.100.7"])),
            ip("198.51.100.7")
        );
    }

    #[test]
    fn configuration_is_validated() {
        assert!(TrustedProxies::parse("").unwrap().is_empty());
        assert!(TrustedProxies::parse("0.0.0.0/0").is_err());
        assert!(TrustedProxies::parse("::/0").is_err());
        assert!(TrustedProxies::parse("10.0.0.0/33").is_err());
        assert!(TrustedProxies::parse("example.com").is_err());
        let p = TrustedProxies::parse("10.1.2.3/8").unwrap();
        assert!(p.is_trusted(ip("10.200.0.1")));
        assert!(!p.is_trusted(ip("11.0.0.1")));
        assert_eq!(format!("{p:?}"), r#"["10.0.0.0/8"]"#);
    }
}
