// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Which peers a listener answers.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

/// An address prefix, `a.b.c.d/len` or `x:y::/len`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefix {
    address: IpAddr,
    len: u8,
}

/// Text that is not a prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixError;

impl fmt::Display for PrefixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an address prefix (a.b.c.d/len)")
    }
}

impl std::error::Error for PrefixError {}

fn bits(ip: IpAddr) -> (u128, u8) {
    match ip {
        IpAddr::V4(a) => (u128::from(u32::from(a)) << 96, 32),
        IpAddr::V6(a) => (u128::from(a), 128),
    }
}

impl Prefix {
    /// The prefix of `len` bits that holds `address`; `None` if `len` is
    /// longer than the address.
    pub fn new(address: IpAddr, len: u8) -> Option<Prefix> {
        (len <= bits(address).1).then_some(Prefix { address, len })
    }

    /// Whether `ip` is inside the prefix (an IPv4-mapped IPv6 address
    /// counts as its IPv4 address).
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        if ip.is_ipv4() != self.address.is_ipv4() {
            return false;
        }
        if self.len == 0 {
            return true;
        }
        let mask = u128::MAX << (128 - u32::from(self.len));
        (bits(ip).0 & mask) == (bits(self.address).0 & mask)
    }
}

impl fmt::Display for Prefix {
    /// With what is behind the prefix set to 0: `10.2.3.0/24`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mask = u128::MAX
            .checked_shl(128 - u32::from(self.len))
            .unwrap_or(0);
        let bits = bits(self.address).0 & mask;
        match self.address {
            IpAddr::V4(_) => {
                let [a, b, c, d, ..] = bits.to_be_bytes();
                write!(f, "{}/{}", std::net::Ipv4Addr::new(a, b, c, d), self.len)
            }
            IpAddr::V6(_) => write!(f, "{}/{}", std::net::Ipv6Addr::from(bits), self.len),
        }
    }
}

impl FromStr for Prefix {
    type Err = PrefixError;

    fn from_str(s: &str) -> Result<Prefix, PrefixError> {
        let (address, len) = s.split_once('/').ok_or(PrefixError)?;
        let address: IpAddr = address.parse().map_err(|_| PrefixError)?;
        if len.is_empty() || len.len() > 3 || !len.bytes().all(|b| b.is_ascii_digit()) {
            return Err(PrefixError);
        }
        Prefix::new(address, len.parse().map_err(|_| PrefixError)?).ok_or(PrefixError)
    }
}

/// An IPv4-mapped IPv6 address as its IPv4 address.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(a) => a.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// The peers a listener answers: loopback always; the subnets of this
/// machine's interfaces unless switched off; and the prefixes added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerFilter {
    /// Whether peers on the subnets of this machine's interfaces are
    /// answered (read when each connection arrives).
    pub local_subnets: bool,
    /// Further prefixes that are answered.
    pub allow: Vec<Prefix>,
}

impl Default for PeerFilter {
    fn default() -> PeerFilter {
        PeerFilter {
            local_subnets: true,
            allow: Vec::new(),
        }
    }
}

impl PeerFilter {
    /// Loopback only.
    pub fn loopback() -> PeerFilter {
        PeerFilter {
            local_subnets: false,
            allow: Vec::new(),
        }
    }

    /// Whether a connection from `peer` is answered.
    pub fn admits(&self, peer: IpAddr) -> bool {
        let peer = canonical(peer);
        if peer.is_loopback() || self.allow.iter().any(|p| p.contains(peer)) {
            return true;
        }
        self.local_subnets && local_prefixes().iter().any(|p| p.contains(peer))
    }
}

/// The prefixes of this machine's interfaces (none if they cannot be read),
/// but for link-local IPv6 ones: every interface has that prefix, and who is
/// in it is not known by it. (`if-addrs` lists them where some crate of the
/// build turns on its feature `link-local`.)
fn local_prefixes() -> Vec<Prefix> {
    let Ok(all) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    all.into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) => Prefix::new(IpAddr::V4(a.ip), a.prefixlen),
            if_addrs::IfAddr::V6(a) if a.is_link_local() => None,
            if_addrs::IfAddr::V6(a) => Prefix::new(IpAddr::V6(a.ip), a.prefixlen),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        let p: Prefix = "192.0.2.0/24".parse().unwrap();
        assert!(p.contains("192.0.2.200".parse().unwrap()));
        assert!(p.contains("::ffff:192.0.2.7".parse().unwrap()));
        assert!(!p.contains("192.0.3.1".parse().unwrap()));
        assert!(!p.contains("2001:db8::1".parse().unwrap()));
        let all: Prefix = "0.0.0.0/0".parse().unwrap();
        assert!(all.contains("203.0.113.9".parse().unwrap()));
        let v6: Prefix = "2001:db8::/32".parse().unwrap();
        assert!(v6.contains("2001:db8:1::1".parse().unwrap()));
        assert!(!v6.contains("2001:db9::1".parse().unwrap()));
        for (text, shown) in [
            ("192.0.2.77/24", "192.0.2.0/24"),
            ("192.0.2.77/32", "192.0.2.77/32"),
            ("192.0.2.77/0", "0.0.0.0/0"),
            ("2001:db8:1::1/32", "2001:db8::/32"),
        ] {
            assert_eq!(text.parse::<Prefix>().unwrap().to_string(), shown);
        }
        for bad in [
            "192.0.2.0",
            "192.0.2.0/33",
            "192.0.2.0/",
            "x/8",
            "192.0.2.0/+8",
            "::/129",
        ] {
            assert_eq!(bad.parse::<Prefix>(), Err(PrefixError), "{bad}");
        }
    }

    #[test]
    fn the_filter_admits_loopback_and_what_is_listed() {
        let mut f = PeerFilter::loopback();
        assert!(f.admits("127.0.0.1".parse().unwrap()));
        assert!(f.admits("::1".parse().unwrap()));
        assert!(f.admits("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!f.admits("203.0.113.9".parse().unwrap()));
        f.allow.push("203.0.113.0/24".parse().unwrap());
        assert!(f.admits("203.0.113.9".parse().unwrap()));
        assert!(!f.admits("198.51.100.1".parse().unwrap()));
    }

    /// Though this machine's interfaces have such addresses.
    #[test]
    fn a_link_local_ipv6_peer_is_not_local_by_its_prefix() {
        let peer = "fe80::1234".parse().unwrap();
        assert!(!PeerFilter::default().admits(peer));
        let mut f = PeerFilter::loopback();
        f.allow.push("fe80::/10".parse().unwrap());
        assert!(f.admits(peer), "a person's word is another matter");
    }
}
