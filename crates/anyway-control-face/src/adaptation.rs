// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The adaptation data of an endpoint, as UTF-8 text.
//!
//! An input endpoint (a receiver) names the stream it receives: line 1 is
//! "anyway-route-stream 1"; then "name: " and the stream's session name
//! (SDP s=), matched exactly; optionally "identity: " and the unit's
//! identity; optionally a blank line followed by the stream's last known
//! SDP description, kept as it is. Header lines may end in CRLF. Line 1
//! "cielo-stream 1" (the old name) is read as well, and never written.
//!
//! An output endpoint (a send) says what the device sends, and is only
//! read: line 1 is "anyway-route-send 1"; then "name: " and the session
//! name, "identity: " and the send's uid, "group: " and the address it is
//! sent to, "a.b.c.d:port"; then, while it is open, a blank line and the
//! description announced. "cielo-send 1" is read as the first line too,
//! never written.
//!
//! A controller never rewrites adaptation data whose first line it does
//! not know: such text is refused here, never stored.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::Ipv4Addr;

use crate::model::SendAt;
use crate::numbers::adaptation::{LEGACY_SEND, LEGACY_STREAM, SEND, STREAM};

/// The first line, which names the format and its version.
pub const FIRST_LINE: &str = STREAM;
/// The first line under the old name. Still read, never written.
pub const LEGACY_FIRST_LINE: &str = LEGACY_STREAM;
/// The first line of a send's adaptation data.
pub const SEND_FIRST_LINE: &str = SEND;
/// A send's first line under the old name: read, never written.
pub const LEGACY_SEND_FIRST_LINE: &str = LEGACY_SEND;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adaptation {
    pub name: String,
    pub identity: Option<String>,
    pub sdp: Option<String>,
}

/// The next line of the header, without its line ending; None at the end of the text.
fn next_line<'a>(rest: &mut &'a str) -> Option<&'a str> {
    if rest.is_empty() {
        return None;
    }
    let (line, after) = match rest.find('\n') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (*rest, ""),
    };
    *rest = after;
    Some(line.strip_suffix('\r').unwrap_or(line))
}

pub fn parse(bytes: &[u8]) -> Result<Adaptation, String> {
    let text = core::str::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_string())?;
    let mut rest = text;
    if !matches!(next_line(&mut rest), Some(FIRST_LINE | LEGACY_FIRST_LINE)) {
        return Err(format!("the first line is not \"{FIRST_LINE}\""));
    }
    let name = next_line(&mut rest)
        .and_then(|l| l.strip_prefix("name: "))
        .filter(|n| !n.is_empty())
        .ok_or("the second line does not name a stream (\"name: ...\")")?;
    let mut a = Adaptation {
        name: name.to_string(),
        identity: None,
        sdp: None,
    };
    while let Some(line) = next_line(&mut rest) {
        if line.is_empty() {
            a.sdp = Some(rest.to_string()).filter(|s| !s.is_empty());
            return Ok(a);
        }
        match line.strip_prefix("identity: ") {
            Some(id) if a.identity.is_none() && !id.is_empty() => a.identity = Some(id.to_string()),
            _ => return Err(format!("unexpected line \"{line}\"")),
        }
    }
    Ok(a)
}

/// `text` as one header line's value: a control character in it (a line
/// break above all) is written as U+FFFD, so that a value can never add a
/// line. The face refuses such text from a controller; this is for what a
/// host holds from before, or lets through.
fn one_line(text: &str) -> alloc::borrow::Cow<'_, str> {
    if text.chars().any(char::is_control) {
        text.chars()
            .map(|c| if c.is_control() { '\u{fffd}' } else { c })
            .collect::<String>()
            .into()
    } else {
        text.into()
    }
}

/// The adaptation data of a receiver. What it writes parses
/// ([`parse`]) whenever the name is not empty: a control character in the
/// name or the identity is written as U+FFFD.
pub fn write(a: &Adaptation) -> Vec<u8> {
    let mut text = format!("{FIRST_LINE}\nname: {}\n", one_line(&a.name));
    if let Some(id) = a.identity.as_deref().filter(|id| !id.is_empty()) {
        text.push_str(&format!("identity: {}\n", one_line(id)));
    }
    if let Some(sdp) = &a.sdp {
        text.push('\n');
        text.push_str(sdp);
    }
    text.into_bytes()
}

/// A send's adaptation data: its name, uid and address, and the description while it is open.
/// A control character in the name, the uid or the address is written as U+FFFD.
pub fn write_send(name: &str, uid: &str, destination: &str, sdp: Option<&str>) -> Vec<u8> {
    let (name, uid, destination) = (one_line(name), one_line(uid), one_line(destination));
    let mut text =
        format!("{SEND_FIRST_LINE}\nname: {name}\nidentity: {uid}\ngroup: {destination}\n");
    if let Some(sdp) = sdp {
        text.push('\n');
        text.push_str(sdp);
    }
    text.into_bytes()
}

/// A send's adaptation data as a controller gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendAdaptation {
    pub name: String,
    pub at: SendAt,
}

/// Why a send's adaptation data was refused: text that is not the format (ParameterError), or
/// a value of the format out of its range (ParameterOutOfRange).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendDataError {
    Malformed(String),
    OutOfRange(String),
}

/// Reads a send's adaptation data, "anyway-route-send 1": line 1 "anyway-route-send 1"; line 2 "name: " and
/// the session name (not empty, no control character); then, in any order and each once,
/// optional "group: " and the IPv4 address it is sent to (alone, or "a.b.c.d:port" as the engine
/// writes it): a multicast group, or a unicast address ([`unicast_destination`]), "port: " and a
/// UDP port, "session: " and an SDP session id from 1 to
/// 4294967295, and "identity: " (what the engine writes; not used). A blank line ends it; what
/// follows (the description the engine writes) is not used. Header lines may end in CRLF.
///
/// A group must be multicast and not one the stream sender refuses or keeps: 224.0.0.0/24
/// and 224.0.1.0/24 (the control blocks), 239.255.255.255 and 224.2.127.254 (SAP); or a unicast
/// address that is not 0.0.0.0/8 or 240.0.0.0/4 (255.255.255.255 among them). Who may name a
/// unicast address is the face's check at AddEndpoint (its own address only, but for a session
/// that may administer the device), not this reader's. A port must not
/// be 0, 319 or 320 (PTP) or 9875 (SAP). Numbers are plain decimal digits, with no sign and no
/// leading zero. The name line is not checked past being there and free of control
/// characters: the face does not use it (the label names the send); a host that did would
/// check it against its own limits.
pub fn parse_send(bytes: &[u8]) -> Result<SendAdaptation, SendDataError> {
    use SendDataError::{Malformed, OutOfRange};
    let text = core::str::from_utf8(bytes).map_err(|_| Malformed("not UTF-8 text".into()))?;
    let mut rest = text;
    if !matches!(
        next_line(&mut rest),
        Some(SEND_FIRST_LINE | LEGACY_SEND_FIRST_LINE)
    ) {
        return Err(Malformed(format!(
            "the first line is not \"{SEND_FIRST_LINE}\""
        )));
    }
    let name = next_line(&mut rest)
        .and_then(|l| l.strip_prefix("name: "))
        .filter(|n| !n.is_empty() && !n.chars().any(char::is_control))
        .ok_or_else(|| {
            Malformed("the second line does not name the send (\"name: ...\")".into())
        })?;
    let mut at = SendAt::default();
    // The port of "group: a.b.c.d:port", to be checked against a "port: " line.
    let mut group_port: Option<u16> = None;
    let (mut identity, mut port_line) = (false, false);
    while let Some(line) = next_line(&mut rest) {
        if line.is_empty() {
            break;
        }
        let unexpected = || Malformed(format!("unexpected line \"{line}\""));
        let (key, value) = line.split_once(": ").ok_or_else(unexpected)?;
        match key {
            "identity" if !identity => identity = true,
            "group" if at.group.is_none() => {
                let (address, port) = match value.split_once(':') {
                    Some((a, p)) => (a, Some(read_port(p).ok_or_else(unexpected)?)),
                    None => (value, None),
                };
                let group: Ipv4Addr = address.parse().map_err(|_| unexpected())?;
                if !sendable_group(group) && !unicast_destination(group) {
                    return Err(OutOfRange(format!("{group} is not a group a send may use")));
                }
                at.group = Some(group);
                group_port = port;
            }
            "port" if !port_line => {
                port_line = true;
                at.port = Some(read_port(value).ok_or_else(unexpected)?);
            }
            "session" if at.session.is_none() => {
                let id: u32 = read_decimal(value).ok_or_else(unexpected)?;
                if id == 0 {
                    return Err(OutOfRange("the session id is 0".into()));
                }
                at.session = Some(id);
            }
            _ => return Err(unexpected()),
        }
    }
    match (group_port, at.port) {
        (Some(g), Some(p)) if g != p => {
            return Err(Malformed(format!(
                "the group's port {g} and the port {p} differ"
            )))
        }
        (Some(g), _) => at.port = Some(g),
        _ => {}
    }
    if let Some(port) = at.port.filter(|&p| !sendable_port(p)) {
        return Err(OutOfRange(format!("port {port} is not one a send may use")));
    }
    Ok(SendAdaptation {
        name: name.to_string(),
        at,
    })
}

/// A number as plain decimal digits: no sign, no leading zero (but "0" itself).
fn read_decimal<T: core::str::FromStr>(text: &str) -> Option<T> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    text.parse().ok()
}

/// A UDP port; 0 and the kept ports are read (and refused later as out of range).
fn read_port(text: &str) -> Option<u16> {
    read_decimal(text)
}

/// Ports a send may not use: PTP's 319 and 320, SAP's 9875.
pub fn sendable_port(port: u16) -> bool {
    !matches!(port, 0 | 319 | 320 | 9875)
}

/// Multicast, and none of the kept groups: the control blocks 224.0.0.0/24 and 224.0.1.0/24
/// (ST 2110-10 clause 6.5; PTP's 224.0.1.129 to 224.0.1.132 are in the second), and SAP's
/// 239.255.255.255 and 224.2.127.254. The stream sender keeps the same groups.
pub fn sendable_group(g: Ipv4Addr) -> bool {
    let [a, b, c, _] = g.octets();
    let control = a == 224 && b == 0 && c <= 1;
    let sap = g == Ipv4Addr::new(239, 255, 255, 255) || g == Ipv4Addr::new(224, 2, 127, 254);
    g.is_multicast() && !control && !sap
}

/// A unicast address a send may go to (ST 2110-10 clause 6.5 allows unicast): not multicast,
/// and not 0.0.0.0/8 or 240.0.0.0/4 (the limited broadcast address 255.255.255.255 among them),
/// as Anyway Stream's sender refuses them. The broadcast address of the send interface's
/// subnet is the sender's to refuse, as only it knows that interface; a broadcast address of
/// another subnet is not told from a host's address here, nor by the sender.
pub fn unicast_destination(a: Ipv4Addr) -> bool {
    let first = a.octets()[0];
    !a.is_multicast() && first != 0 && first < 240
}

/// Whether `bytes` ask for a send to a unicast address: text under the
/// send format's first line (either name) with a header line `group: `
/// naming an IPv4 address (alone or with a port) that is not multicast.
/// Whether the rest of it is the format is not looked at: see
/// [`parse_send`].
pub fn asks_unicast(bytes: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text;
    if !matches!(
        next_line(&mut rest),
        Some(SEND_FIRST_LINE | LEGACY_SEND_FIRST_LINE)
    ) {
        return false;
    }
    while let Some(line) = next_line(&mut rest) {
        if line.is_empty() {
            break;
        }
        let Some(value) = line.strip_prefix("group: ") else {
            continue;
        };
        let address = value.split_once(':').map_or(value, |(a, _)| a);
        if address.parse::<Ipv4Addr>().is_ok_and(|a| !a.is_multicast()) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod send_tests {
    use super::*;
    use alloc::format;
    use Ipv4Addr;

    fn parsed(text: &str) -> Result<SendAdaptation, SendDataError> {
        parse_send(text.as_bytes())
    }

    fn malformed(text: &str) -> bool {
        matches!(parsed(text), Err(SendDataError::Malformed(_)))
    }

    fn out_of_range(text: &str) -> bool {
        matches!(parsed(text), Err(SendDataError::OutOfRange(_)))
    }

    #[test]
    fn a_name_alone_leaves_the_rest_to_the_host() {
        let a = parsed("anyway-route-send 1\nname: Desk\n").unwrap();
        assert_eq!(a.name, "Desk");
        assert_eq!(a.at, SendAt::default());
        // No final line ending, and CRLF lines, read the same.
        assert_eq!(parsed("anyway-route-send 1\r\nname: Desk").unwrap(), a);
    }

    #[test]
    fn group_port_and_session_are_read() {
        let a =
            parsed("anyway-route-send 1\nname: Desk\ngroup: 239.69.1.2\nport: 5006\nsession: 7\n")
                .unwrap();
        assert_eq!(
            a.at,
            SendAt {
                group: Some(Ipv4Addr::new(239, 69, 1, 2)),
                port: Some(5006),
                session: Some(7),
            }
        );
        let a = parsed("anyway-route-send 1\nname: Desk\nsession: 4294967295\n").unwrap();
        assert_eq!(a.at.session, Some(u32::MAX));
    }

    #[test]
    fn what_the_engine_writes_reads_back_as_the_same_send() {
        let written = write_send(
            "Desk",
            "0123456789abcdef0123456789abcdef",
            "239.69.1.2:5004",
            Some("v=0\r\ns=Desk\r\n"),
        );
        let a = parse_send(&written).unwrap();
        assert_eq!(a.name, "Desk");
        assert_eq!(a.at.group, Some(Ipv4Addr::new(239, 69, 1, 2)));
        assert_eq!(a.at.port, Some(5004));
        assert_eq!(a.at.session, None);
    }

    #[test]
    fn a_unicast_address_is_read_as_the_group() {
        let a = parsed("anyway-route-send 1\nname: Phone\ngroup: 192.0.2.7:50004\n").unwrap();
        assert_eq!(a.at.group, Some(Ipv4Addr::new(192, 0, 2, 7)));
        assert_eq!(a.at.port, Some(50004));
        assert!(unicast_destination(Ipv4Addr::new(192, 0, 2, 7)));
        assert!(unicast_destination(Ipv4Addr::LOCALHOST));
        assert!(!unicast_destination(Ipv4Addr::new(239, 69, 1, 2)));
        assert!(!unicast_destination(Ipv4Addr::UNSPECIFIED));
        assert!(!unicast_destination(Ipv4Addr::BROADCAST));
        // What the engine writes for a unicast send reads back as the same address.
        let written = write_send(
            "Phone",
            "0123456789abcdef0123456789abcdef",
            "192.0.2.7:50004",
            None,
        );
        assert_eq!(parse_send(&written).unwrap().at, a.at);
    }

    #[test]
    fn asks_unicast_looks_only_for_a_unicast_group_line() {
        assert!(asks_unicast(
            b"anyway-route-send 1\nname: P\ngroup: 192.0.2.7:50004\n"
        ));
        assert!(asks_unicast(
            b"cielo-send 1\nname: P\nwhat\ngroup: 192.0.2.7\n"
        ));
        assert!(asks_unicast(
            b"anyway-route-send 1\nname: P\ngroup: 0.0.0.0\n"
        ));
        assert!(!asks_unicast(
            b"anyway-route-send 1\nname: P\ngroup: 239.69.1.2:5004\n"
        ));
        assert!(!asks_unicast(
            b"anyway-route-stream 1\nname: P\ngroup: 192.0.2.7\n"
        ));
        assert!(!asks_unicast(
            b"anyway-route-send 1\nname: P\n\ngroup: 192.0.2.7\n"
        ));
        assert!(!asks_unicast(b"not the format"));
    }

    #[test]
    fn a_port_given_twice_must_agree() {
        assert!(
            parsed("anyway-route-send 1\nname: D\ngroup: 239.69.1.2:5004\nport: 5004\n").is_ok()
        );
        assert!(malformed(
            "anyway-route-send 1\nname: D\ngroup: 239.69.1.2:5004\nport: 5006\n"
        ));
    }

    #[test]
    fn text_not_of_the_format_is_malformed() {
        assert!(matches!(
            parse_send(&[0xff, 0xfe]),
            Err(SendDataError::Malformed(_))
        ));
        assert!(malformed(""));
        assert!(malformed("anyway-route-stream 1\nname: D\n"));
        assert!(malformed("anyway-route-send 2\nname: D\n"));
        assert!(malformed("anyway-route-send 1\n"));
        assert!(malformed("anyway-route-send 1\nname: \n"));
        assert!(malformed("anyway-route-send 1\nname: a\tb\n"));
        assert!(malformed(
            "anyway-route-send 1\ngroup: 239.69.1.2\nname: D\n"
        ));
        assert!(malformed("anyway-route-send 1\nname: D\ncolour: red\n"));
        assert!(malformed(
            "anyway-route-send 1\nname: D\ngroup: 239.69.1.2\ngroup: 239.69.1.3\n"
        ));
        assert!(malformed("anyway-route-send 1\nname: D\ngroup: here\n"));
        assert!(malformed(
            "anyway-route-send 1\nname: D\ngroup: 239.69.1.2:\n"
        ));
        assert!(malformed("anyway-route-send 1\nname: D\nport: x\n"));
        assert!(malformed("anyway-route-send 1\nname: D\nport: 65536\n"));
        assert!(malformed("anyway-route-send 1\nname: D\nsession: -1\n"));
        assert!(malformed(
            "anyway-route-send 1\nname: D\nsession: 4294967296\n"
        ));
        assert!(malformed("anyway-route-send 1\nname: D\nsession: +7\n"));
        assert!(malformed("anyway-route-send 1\nname: D\nsession: 007\n"));
        assert!(malformed("anyway-route-send 1\nname: D\nport: 05004\n"));
    }

    #[test]
    fn values_out_of_their_range_are_out_of_range() {
        for unusable in ["0.0.0.0", "0.1.2.3", "240.0.0.1", "255.255.255.255"] {
            assert!(out_of_range(&format!(
                "anyway-route-send 1\nname: D\ngroup: {unusable}\n"
            )));
        }
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.0.251\n"
        ));
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.1.129\n"
        ));
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.1.132\n"
        ));
        // Neither control block (224.0.0.0/24, 224.0.1.0/24).
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.0.0\n"
        ));
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.1.0\n"
        ));
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.1.10\n"
        ));
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.0.1.255\n"
        ));
        // SAPv1's group, and the ports kept for PTP and SAP.
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 224.2.127.254\n"
        ));
        for port in [319, 320, 9875] {
            assert!(out_of_range(&format!(
                "anyway-route-send 1\nname: D\nport: {port}\n"
            )));
            assert!(out_of_range(&format!(
                "anyway-route-send 1\nname: D\ngroup: 239.69.1.2:{port}\n"
            )));
        }
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 239.255.255.255\n"
        ));
        assert!(out_of_range("anyway-route-send 1\nname: D\nport: 0\n"));
        assert!(out_of_range(
            "anyway-route-send 1\nname: D\ngroup: 239.69.1.2:0\n"
        ));
        assert!(out_of_range("anyway-route-send 1\nname: D\nsession: 0\n"));
        // The neighbours of the kept groups are fine.
        assert!(parsed("anyway-route-send 1\nname: D\ngroup: 224.0.2.0\n").is_ok());
        assert!(parsed("anyway-route-send 1\nname: D\ngroup: 224.2.127.253\n").is_ok());
        assert!(parsed("anyway-route-send 1\nname: D\ngroup: 239.255.255.254\n").is_ok());
    }

    #[test]
    fn a_description_after_the_blank_line_is_not_read() {
        let a = parsed("anyway-route-send 1\nname: D\n\ngroup: 192.0.2.1\nanything\n").unwrap();
        assert_eq!(a.at, SendAt::default());
    }
}

#[cfg(test)]
mod legacy_tests {
    use super::*;

    #[test]
    fn the_old_first_lines_are_still_read() {
        let new = parse(b"anyway-route-stream 1\nname: A\nidentity: u\n").unwrap();
        let old = parse(b"cielo-stream 1\nname: A\nidentity: u\n").unwrap();
        assert_eq!(old, new);
        let new =
            parse_send(b"anyway-route-send 1\nname: D\ngroup: 239.69.1.2\nport: 5006\n").unwrap();
        let old = parse_send(b"cielo-send 1\nname: D\ngroup: 239.69.1.2\nport: 5006\n").unwrap();
        assert_eq!(old, new);
    }

    #[test]
    fn only_the_new_first_lines_are_written() {
        let a = parse(b"cielo-stream 1\nname: A\n").unwrap();
        assert!(write(&a).starts_with(b"anyway-route-stream 1\n"));
        assert!(write_send("D", "u", "239.69.1.2:5004", None).starts_with(b"anyway-route-send 1\n"));
    }

    #[test]
    fn the_two_names_are_not_mixed_between_formats() {
        assert!(parse(b"cielo-send 1\nname: A\n").is_err());
        assert!(parse_send(b"cielo-stream 1\nname: A\n").is_err());
        assert!(parse(b"cielo-stream 2\nname: A\n").is_err());
        assert!(parse_send(b"cielo-send 2\nname: A\n").is_err());
    }
}
