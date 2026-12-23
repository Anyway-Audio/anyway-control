// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Who may connect to a server's listeners ([`PeerFilter`]), what an
//! admitted session may do ([`PeerInfo`], [`Admission`] and the access
//! policy), and the report of a refused connection ([`Refused`]).

use crate::device::{Bound, ListenerKind};
use anyway_control_device::{Access, Grant, Principal, Role, Via};
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// An IP prefix: an address and how many of its leading bits count
/// (`192.0.2.0/24`, `2001:db8::/32`). The bits past the prefix are zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IpPrefix {
    addr: IpAddr,
    len: u8,
}

impl IpPrefix {
    /// 127.0.0.0/8, IPv4 loopback.
    pub const LOOPBACK_V4: IpPrefix = IpPrefix {
        addr: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)),
        len: 8,
    };
    /// ::1/128, IPv6 loopback.
    pub const LOOPBACK_V6: IpPrefix = IpPrefix {
        addr: IpAddr::V6(Ipv6Addr::LOCALHOST),
        len: 128,
    };

    /// The prefix of `len` bits holding `addr` (its bits past `len` are
    /// cleared); `None` when `len` passes the address's width (32 or
    /// 128). An IPv4-mapped IPv6 address is taken as the IPv4 address,
    /// with `len` counted in the IPv6 address (at least 96).
    pub fn new(addr: IpAddr, len: u8) -> Option<IpPrefix> {
        let (addr, len) = match addr {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => (IpAddr::V4(v4), len.checked_sub(96)?),
                None => (addr, len),
            },
            IpAddr::V4(_) => (addr, len),
        };
        let addr = match addr {
            IpAddr::V4(v4) if len <= 32 => IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask32(len))),
            IpAddr::V6(v6) if len <= 128 => {
                IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask128(len)))
            }
            _ => return None,
        };
        Some(IpPrefix { addr, len })
    }

    /// The prefix of an interface's address and netmask, as an operating
    /// system lists them (192.0.2.10 and 255.255.255.0 give
    /// 192.0.2.0/24). `None` when the two are of different families or
    /// the mask's ones are not contiguous from the top.
    pub fn from_netmask(addr: IpAddr, mask: IpAddr) -> Option<IpPrefix> {
        let len = match (addr, mask) {
            (IpAddr::V4(_), IpAddr::V4(m)) => contiguous(u128::from(u32::from(m)) << 96)?,
            (IpAddr::V6(_), IpAddr::V6(m)) => contiguous(u128::from(m))?,
            _ => return None,
        };
        IpPrefix::new(addr, len)
    }

    /// The prefix's first address (its other bits zero).
    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    /// How many leading bits count.
    pub fn prefix_len(&self) -> u8 {
        self.len
    }

    /// Whether `ip` is in the prefix. An IPv4-mapped IPv6 address
    /// (`::ffff:192.0.2.1`, as a dual-stack listener sees an IPv4 peer)
    /// counts as its IPv4 address.
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => u32::from(b) & mask32(self.len) == u32::from(a),
            (IpAddr::V6(a), IpAddr::V6(b)) => u128::from(b) & mask128(self.len) == u128::from(a),
            _ => false,
        }
    }

    /// The prefixes of this machine's interfaces now: one per address,
    /// from its netmask, loopback included, IPv4 and IPv6. Read with the
    /// `if-addrs` crate (`getifaddrs` on Linux and macOS,
    /// `GetAdaptersAddresses` on Windows). Link-local IPv6 addresses
    /// (fe80::/10) are left out, every interface having one:
    /// [`PeerFilter::LocalSubnets`] accepts link-local peers by its own
    /// rule. A prefix shorter than /8 (IPv4) or /16 (IPv6) is left
    /// out: no interface on a local network has one, and it would let in
    /// a large part of the Internet.
    pub fn local_subnets() -> io::Result<Vec<IpPrefix>> {
        let mut prefixes = Vec::new();
        for interface in if_addrs::get_if_addrs()? {
            let prefix = match &interface.addr {
                if_addrs::IfAddr::V4(v4) => {
                    IpPrefix::from_netmask(IpAddr::V4(v4.ip), IpAddr::V4(v4.netmask))
                }
                if_addrs::IfAddr::V6(v6) if v6.is_link_local() => continue,
                if_addrs::IfAddr::V6(v6) => {
                    IpPrefix::from_netmask(IpAddr::V6(v6.ip), IpAddr::V6(v6.netmask))
                }
            };
            let Some(prefix) = prefix else {
                continue;
            };
            let shortest = if prefix.addr.is_ipv4() { 8 } else { 16 };
            if prefix.len >= shortest && !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
        Ok(prefixes)
    }
}

impl fmt::Display for IpPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.len)
    }
}

/// A mask of `len` leading ones in 32 bits (`len` at most 32).
fn mask32(len: u8) -> u32 {
    u32::MAX
        .checked_shl(32 - u32::from(len.min(32)))
        .unwrap_or(0)
}

/// A mask of `len` leading ones in 128 bits (`len` at most 128).
fn mask128(len: u8) -> u128 {
    u128::MAX
        .checked_shl(128 - u32::from(len.min(128)))
        .unwrap_or(0)
}

/// The number of leading ones of `mask` when every one is leading.
fn contiguous(mask: u128) -> Option<u8> {
    let ones = mask.leading_ones();
    (mask.count_ones() == ones).then(|| u8::try_from(ones).unwrap_or(128))
}

/// Which peers a server's listeners accept: checked as each connection is
/// accepted, before anything is read from it or written to it, on TCP and
/// web listeners alike. A refused connection is closed at once, counted
/// ([`DeviceHandle::refused_connections`](crate::device::DeviceHandle::refused_connections))
/// and reported ([`ServerBuilder::on_refused`](crate::device::ServerBuilder::on_refused)).
/// Streams handed to the server
/// ([`DeviceHandle::accept_stream`](crate::device::DeviceHandle::accept_stream))
/// have no address and are not filtered: their maker decides.
///
/// The default is [`PeerFilter::LocalSubnets`]. It is not a firewall: it
/// trusts the peer's source address, which a host on the same network can
/// forge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PeerFilter {
    /// Every peer, as every server accepted before the filter existed:
    /// the opt-out, for a device that must be reached across routers (a
    /// controller on another subnet, a VPN).
    Any,
    /// Loopback peers only (127.0.0.0/8, ::1): this machine.
    Loopback,
    /// Loopback peers, and peers on the same subnet as the address the
    /// connection arrived at: some interface of this machine holds a
    /// prefix (address and netmask, [`IpPrefix::local_subnets`]) holding
    /// both the peer and the connection's local address. Link-local peers
    /// (169.254.0.0/16, fe80::/10) on a connection that arrived at a
    /// link-local address of the same family are accepted too (link-local
    /// addresses are not routed). The interfaces are read again at most
    /// once a second, so a new address counts within about a second; while
    /// they cannot be read, the last list read is used (none: loopback and
    /// link-local only).
    #[default]
    LocalSubnets,
    /// Peers in any of these prefixes, and no others (add
    /// [`IpPrefix::LOOPBACK_V4`] and [`IpPrefix::LOOPBACK_V6`] for this
    /// machine). An IPv4 peer on a dual-stack listener counts as its IPv4
    /// address, so an IPv6 prefix (even `::/0`) never holds it: list IPv4
    /// prefixes for IPv4 peers.
    Prefixes(Vec<IpPrefix>),
}

/// Whether `ip` is link-local: 169.254.0.0/16 or fe80::/10.
fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// Whether `peer`, connected to `local`, passes `filter`, given the
/// interface prefixes `subnets` (for `LocalSubnets`).
pub(crate) fn allows(
    filter: &PeerFilter,
    peer: IpAddr,
    local: Option<IpAddr>,
    subnets: &[IpPrefix],
) -> bool {
    let peer = peer.to_canonical();
    match filter {
        PeerFilter::Any => true,
        PeerFilter::Loopback => peer.is_loopback(),
        PeerFilter::Prefixes(prefixes) => prefixes.iter().any(|p| p.contains(peer)),
        PeerFilter::LocalSubnets => {
            if peer.is_loopback() {
                return true;
            }
            let Some(local) = local.map(|l| l.to_canonical()) else {
                return false;
            };
            if is_link_local(peer) && is_link_local(local) && peer.is_ipv4() == local.is_ipv4() {
                return true;
            }
            subnets
                .iter()
                .any(|p| p.contains(peer) && p.contains(local))
        }
    }
}

/// A refused connection, as reported to the function given to
/// [`ServerBuilder::on_refused`](crate::device::ServerBuilder::on_refused).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refused {
    /// The peer's address.
    pub peer: SocketAddr,
    /// The listener it connected to.
    pub listener: Bound,
    /// Refusals since the previous report that were not reported (the
    /// reports are rate-limited).
    pub unreported: u64,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.listener.kind {
            ListenerKind::Tcp => "OCP.1",
            #[cfg(feature = "web")]
            ListenerKind::WebSocket => "web",
            #[cfg(feature = "secure")]
            ListenerKind::Tls => "secure",
        };
        write!(
            f,
            "refused a connection from {} on the {kind} listener {}: not allowed by the peer filter",
            self.peer, self.listener.addr
        )?;
        if self.unreported > 0 {
            write!(
                f,
                " ({} more refused since the last report)",
                self.unreported
            )?;
        }
        Ok(())
    }
}

/// The shortest time between two refusal reports. PROVISIONAL.
pub(crate) const REPORT_INTERVAL: Duration = Duration::from_secs(10);

/// How often, at most, [`PeerFilter::LocalSubnets`] reads the interfaces.
const SUBNETS_TTL: Duration = Duration::from_secs(1);

/// What a refused connection is reported to.
pub(crate) type Reporter = Box<dyn FnMut(&Refused) + Send>;

/// The default report: one line on standard error.
pub(crate) fn report_to_stderr() -> Reporter {
    Box::new(|r: &Refused| eprintln!("anyway-control-net: {r}"))
}

/// What an admitted connection's session may do, from its peer: the
/// access policy's answer
/// ([`ServerBuilder::access_policy`](crate::device::ServerBuilder::access_policy)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeerInfo {
    /// The peer's address (an IPv4-mapped IPv6 address as its IPv4
    /// address).
    pub addr: IpAddr,
    /// The listener it connected to.
    pub listener: Bound,
}

/// What the access policy is asked with as each accepted session opens
/// ([`ServerBuilder::admission_policy`](crate::device::ServerBuilder::admission_policy)):
/// the peer, the listener, the page's `Origin` and the peer's key. Not `Copy`, so that later fields (a credential, a certificate
/// chain) need not be. (Provisional.)
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Admission<'a> {
    /// The peer's address and the listener it connected to.
    pub peer: PeerInfo,
    /// The peer's port.
    pub port: u16,
    /// The WebSocket upgrade's `Origin` exactly as received, when it had
    /// one (a page in a browser); `None` over TCP. It has passed the web
    /// listener's origin rule already. Not normalised: case and the
    /// default port are as the browser wrote them, so a policy that
    /// compares origins must not use `==` on this text but compare the
    /// forms `web::normalise_origin` gives (feature `web`), which is the
    /// rule the listener's own check and `web::OriginList` use. The default
    /// policy does not read it.
    pub origin: Option<&'a str>,
    /// The fingerprint of the key the peer proved it holds, over the secure
    /// transport (feature `secure`); `None` over any other. Proved, not
    /// approved: `secure::Security` holds who is.
    pub peer_key: Option<[u8; 32]>,
}

impl Admission<'_> {
    /// The kind of listener the peer connected to.
    pub fn listener(&self) -> ListenerKind {
        self.peer.listener.kind
    }

    /// The peer's address and port.
    pub fn peer_addr(&self) -> SocketAddr {
        SocketAddr::new(self.peer.addr, self.port)
    }

    /// The grant of `access` to this peer, as a server gives it today: a
    /// [`Principal::local`] from loopback, else [`Principal::anonymous`];
    /// the role of `access` (viewer or admin); [`Via::Tcp`] or
    /// [`Via::WebSocket`] by the listener, [`Via::Tls`] or
    /// [`Via::WebSocketTls`] where a key was proved; the peer's address. `Local`
    /// is a label for loopback, not proof of a local program (see
    /// `PrincipalKind::Local`).
    pub fn grant(&self, access: Access) -> Grant {
        let mut principal = if self.peer.addr.is_loopback() {
            Principal::local()
        } else {
            Principal::anonymous()
        };
        let via = match self.listener() {
            ListenerKind::Tcp => Via::Tcp,
            #[cfg(feature = "web")]
            ListenerKind::WebSocket if self.peer_key.is_some() => Via::WebSocketTls,
            #[cfg(feature = "web")]
            ListenerKind::WebSocket => Via::WebSocket,
            #[cfg(feature = "secure")]
            ListenerKind::Tls => Via::Tls,
        };
        principal.id = self.peer_key;
        Grant::new(principal, Role::from(access), via).with_peer(self.peer_addr())
    }
}

/// The access policy of a server.
pub(crate) type Policy = Box<dyn Fn(&Admission<'_>) -> Grant + Send>;

/// The server's side of the filter: the filter, the interfaces read, the
/// count and the reports of refusals.
pub(crate) struct Gate {
    filter: PeerFilter,
    subnets: Vec<IpPrefix>,
    read_at: Option<Instant>,
    refused: Arc<AtomicU64>,
    reporter: Reporter,
    reported_at: Option<Instant>,
    unreported: u64,
}

impl Gate {
    pub(crate) fn new(filter: PeerFilter, reporter: Reporter, refused: Arc<AtomicU64>) -> Gate {
        Gate {
            filter,
            subnets: Vec::new(),
            read_at: None,
            refused,
            reporter,
            reported_at: None,
            unreported: 0,
        }
    }

    /// Whether a connection from `peer` to `local` is let in; a refusal is
    /// counted and reported (at most one report per [`REPORT_INTERVAL`],
    /// carrying the count of those not reported).
    pub(crate) fn admit(
        &mut self,
        peer: SocketAddr,
        local: Option<SocketAddr>,
        listener: Bound,
    ) -> bool {
        if self.filter == PeerFilter::LocalSubnets {
            self.refresh();
        }
        if allows(
            &self.filter,
            peer.ip(),
            local.map(|l| l.ip()),
            &self.subnets,
        ) {
            return true;
        }
        self.refused.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        if self
            .reported_at
            .is_some_and(|at| now.saturating_duration_since(at) < REPORT_INTERVAL)
        {
            self.unreported = self.unreported.saturating_add(1);
            return false;
        }
        let report = Refused {
            peer,
            listener,
            unreported: core::mem::take(&mut self.unreported),
        };
        self.reported_at = Some(now);
        (self.reporter)(&report);
        false
    }

    /// Counts a connection refused for another reason than the filter.
    #[cfg(feature = "secure")]
    pub(crate) fn count(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether this machine may connect to a listener at `local`.
    #[cfg(feature = "secure")]
    pub(crate) fn admits_this_machine(&self, local: IpAddr) -> bool {
        let here = [
            IpAddr::from(Ipv4Addr::LOCALHOST),
            IpAddr::from(Ipv6Addr::LOCALHOST),
        ];
        here.iter().any(|&here| {
            (local == here || (local.is_unspecified() && local.is_ipv4() == here.is_ipv4()))
                && allows(&self.filter, here, Some(here), &[])
        })
    }

    /// Reads the interfaces again when the last read is older than
    /// [`SUBNETS_TTL`]; a failed read keeps the last list.
    fn refresh(&mut self) {
        let now = Instant::now();
        if self
            .read_at
            .is_some_and(|at| now.saturating_duration_since(at) < SUBNETS_TTL)
        {
            return;
        }
        self.read_at = Some(now);
        if let Ok(subnets) = IpPrefix::local_subnets() {
            self.subnets = subnets;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn prefix(s: &str) -> IpPrefix {
        let (a, l) = s.split_once('/').unwrap();
        IpPrefix::new(ip(a), l.parse().unwrap()).unwrap()
    }

    #[test]
    fn prefixes_are_masked_and_contain() {
        let p = IpPrefix::new(ip("192.0.2.77"), 24).unwrap();
        assert_eq!(p.to_string(), "192.0.2.0/24");
        assert!(p.contains(ip("192.0.2.1")));
        assert!(p.contains(ip("::ffff:192.0.2.200")));
        assert!(!p.contains(ip("198.51.100.1")));
        assert!(!p.contains(ip("2001:db8::1")));
        let p6 = prefix("2001:db8:1::/48");
        assert!(p6.contains(ip("2001:db8:1:2::3")));
        assert!(!p6.contains(ip("2001:db8:2::1")));
        assert_eq!(IpPrefix::new(ip("192.0.2.1"), 33), None);
        assert_eq!(
            IpPrefix::new(ip("::ffff:192.0.2.1"), 120),
            Some(prefix("192.0.2.0/24"))
        );
        assert!(prefix("0.0.0.0/0").contains(ip("203.0.113.9")));
        assert!(IpPrefix::LOOPBACK_V4.contains(ip("127.0.0.2")));
        assert!(IpPrefix::LOOPBACK_V6.contains(ip("::1")));
    }

    #[test]
    fn netmasks_give_prefixes() {
        let p = IpPrefix::from_netmask(ip("198.51.100.20"), ip("255.255.255.128")).unwrap();
        assert_eq!(p, prefix("198.51.100.0/25"));
        let p = IpPrefix::from_netmask(ip("2001:db8::5"), ip("ffff:ffff:ffff:ffff::")).unwrap();
        assert_eq!(p, prefix("2001:db8::/64"));
        assert_eq!(
            IpPrefix::from_netmask(ip("192.0.2.1"), ip("255.0.255.0")),
            None
        );
        assert_eq!(IpPrefix::from_netmask(ip("192.0.2.1"), ip("ffff::")), None);
        assert_eq!(
            IpPrefix::from_netmask(ip("192.0.2.1"), ip("255.255.255.255")),
            Some(prefix("192.0.2.1/32"))
        );
    }

    #[test]
    fn local_subnets_take_the_arrival_address_into_account() {
        let subnets = [
            prefix("192.0.2.0/24"),
            prefix("198.51.100.0/24"),
            prefix("2001:db8::/64"),
        ];
        let f = PeerFilter::LocalSubnets;
        let ok = |peer: &str, local: &str| allows(&f, ip(peer), Some(ip(local)), &subnets);
        assert!(ok("192.0.2.9", "192.0.2.1"));
        assert!(ok("::ffff:192.0.2.9", "::ffff:192.0.2.1"));
        assert!(ok("2001:db8::9", "2001:db8::1"));
        assert!(ok("127.0.0.1", "127.0.0.1"));
        assert!(ok("::1", "::1"));
        // A local subnet, but not that of the address it arrived at.
        assert!(!ok("198.51.100.9", "192.0.2.1"));
        assert!(!ok("203.0.113.9", "192.0.2.1"));
        assert!(!ok("2001:db8:1::9", "2001:db8::1"));
        // Link-local to link-local, whatever the list.
        assert!(ok("169.254.10.20", "169.254.3.4"));
        assert!(ok("fe80::2", "fe80::1"));
        assert!(!ok("169.254.10.20", "192.0.2.1"));
        assert!(!allows(&f, ip("192.0.2.9"), None, &subnets));
        assert!(!allows(&f, ip("192.0.2.9"), Some(ip("192.0.2.1")), &[]));
    }

    #[test]
    fn the_other_filters() {
        let any = PeerFilter::Any;
        assert!(allows(&any, ip("203.0.113.9"), None, &[]));
        let lo = PeerFilter::Loopback;
        assert!(allows(&lo, ip("127.0.0.5"), None, &[]));
        assert!(allows(&lo, ip("::ffff:127.0.0.1"), None, &[]));
        assert!(!allows(
            &lo,
            ip("192.0.2.1"),
            Some(ip("192.0.2.2")),
            &[prefix("192.0.2.0/24")]
        ));
        let some = PeerFilter::Prefixes(vec![prefix("203.0.113.0/24")]);
        assert!(allows(&some, ip("203.0.113.9"), None, &[]));
        assert!(!allows(&some, ip("127.0.0.1"), None, &[]));
        assert_eq!(PeerFilter::default(), PeerFilter::LocalSubnets);
    }

    /// Reads this machine's interfaces (nothing is bound): loopback is
    /// among them on Linux. UNVERIFIED here on macOS and Windows, whose
    /// interface listing is `if-addrs`'s own code.
    #[test]
    fn this_machine_has_a_loopback_subnet() {
        let subnets = IpPrefix::local_subnets().unwrap();
        assert!(
            subnets.iter().any(|p| p.contains(ip("127.0.0.1"))),
            "{subnets:?}"
        );
        assert!(subnets
            .iter()
            .all(|p| p.prefix_len() >= if p.addr().is_ipv4() { 8 } else { 16 }));
        assert!(!subnets.iter().any(|p| p.contains(ip("fe80::1"))));
    }

    #[test]
    fn a_refusal_reads_as_a_line() {
        let r = Refused {
            peer: "203.0.113.9:40000".parse().unwrap(),
            listener: Bound {
                kind: ListenerKind::Tcp,
                addr: "0.0.0.0:65000".parse().unwrap(),
                private: false,
            },
            unreported: 3,
        };
        assert_eq!(
            r.to_string(),
            "refused a connection from 203.0.113.9:40000 on the OCP.1 listener 0.0.0.0:65000: \
             not allowed by the peer filter (3 more refused since the last report)"
        );
    }
}
