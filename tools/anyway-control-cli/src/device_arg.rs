// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The device argument of every command: `host:port`, `tcp://host:port`,
//! `ws://host[:port][/path]`, or a device's name (found by DNS-SD).

use crate::print::escape_arg;
use anyway_control_net::controller::check_ws_url;
use std::fmt;
use std::str::FromStr;

/// The device argument as typed. Read in this order: a scheme, then
/// `host:port`, then a name ([`DeviceArg::read`]); with `--instance`, a
/// name whatever it looks like. Parsing never fails here, so that
/// `--instance` can take what would be a malformed address: the address's
/// error is kept for [`DeviceArg::read`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceArg {
    text: String,
    read: Result<Read, String>,
}

/// What a device argument names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// An address: a device to connect to.
    Address(Device),
    /// An instance name, to find by DNS-SD.
    Name(String),
}

/// A device to connect to: "host:port" (OCP.1 over TCP) or a `ws://` URL
/// (OCP.1 over WebSocket).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    addr: String,
    ws: bool,
    /// How messages name it, when not by its address: a device found by
    /// name, as `"Name" (address)`.
    shown: Option<String>,
}

impl Device {
    /// OCP.1 over TCP to "host:port".
    pub fn tcp(addr: String) -> Device {
        Device {
            addr,
            ws: false,
            shown: None,
        }
    }

    /// OCP.1 over WebSocket to `url`.
    pub fn ws(url: String) -> Device {
        Device {
            addr: url,
            ws: true,
            shown: None,
        }
    }

    /// The same, named in messages as the device found by `name`.
    pub fn found_as(self, name: &str) -> Device {
        let shown = format!("\"{}\" ({})", escape_arg(name), escape_arg(&self.addr));
        Device {
            shown: Some(shown),
            ..self
        }
    }

    /// "host:port", for the resolver; for a WebSocket device, its URL as
    /// written.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Whether this is a `ws://` URL (OCP.1 over WebSocket).
    pub fn is_ws(&self) -> bool {
        self.ws
    }
}

impl fmt::Display for Device {
    /// A TCP address without a scheme, what messages have always shown; a
    /// WebSocket device as its URL; a device found by name as `"Name"
    /// (address)`. As visible ASCII ([`escape_arg`]): a TCP address is
    /// not checked for what a terminal acts on, and messages print it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.shown {
            Some(shown) => f.write_str(shown),
            None => f.write_str(&escape_arg(&self.addr)),
        }
    }
}

impl DeviceArg {
    /// What the argument names: with `instance` (`--instance`), a name
    /// whatever it looks like.
    ///
    /// # Errors
    ///
    /// Without `instance`, an argument that is not an address and cannot
    /// be a name (it has a scheme, a colon or a slash): bad usage.
    pub fn read(&self, instance: bool) -> Result<Read, String> {
        if instance {
            if self.text.is_empty() {
                return Err(format!("no device given: a device is {FORMS}"));
            }
            return Ok(Read::Name(self.text.clone()));
        }
        self.read.clone()
    }

    /// As typed, as visible ASCII.
    pub fn shown(&self) -> String {
        escape_arg(&self.text).into_owned()
    }
}

const FORMS: &str = "host:port, tcp://host:port, ws://host[:port][/path] or a device's name";

impl FromStr for DeviceArg {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        Ok(DeviceArg {
            text: text.to_string(),
            read: read(text),
        })
    }
}

/// An IP address without a port: IPv4, IPv6 bare or in brackets.
fn is_ip_literal(addr: &str) -> bool {
    let bare = addr
        .strip_prefix('[')
        .and_then(|a| a.strip_suffix(']'))
        .unwrap_or(addr);
    bare.parse::<std::net::IpAddr>().is_ok()
}

/// Made of what a host name is made of: ASCII letters, digits, `-` and
/// `.` (`localhost`, `amp-1.local`, `192.0.2.10`).
fn is_host_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// A scheme, then host:port, then a name. A name is looked up only when
/// the argument cannot be an address or a host name: no scheme, colon
/// or slash, and a character no host name has (a space, `_`, `(`, a
/// letter outside ASCII). A host name or an IP address without its port
/// is bad usage, never a multicast query.
fn read(text: &str) -> Result<Read, String> {
    let addr = match text.split_once("://") {
        Some((scheme, rest)) => {
            let scheme = scheme.to_ascii_lowercase();
            match scheme.as_str() {
                "tcp" => rest,
                "ws" => {
                    check_ws_url(text).map_err(|e| format!("{e}; a device is {FORMS}"))?;
                    return Ok(Read::Address(Device::ws(text.to_string())));
                }
                "wss" => {
                    return Err(format!(
                        "wss:// is not supported: TLS is not supported by this client; use {FORMS}"
                    ))
                }
                "udp" => return Err(format!("{scheme}:// is not supported yet; use {FORMS}")),
                _ => {
                    return Err(format!(
                        "unknown scheme {}; use {FORMS}",
                        scheme.escape_default()
                    ))
                }
            }
        }
        None => text,
    };
    if addr.is_empty() {
        return Err(format!("no device given: a device is {FORMS}"));
    }
    if is_ip_literal(addr) || (!addr.contains(':') && !addr.contains('/') && is_host_name(addr)) {
        return Err(format!(
            "{} is an address or a host name with no port: it needs :port, or use --instance NAME to look a device up by name (a device is {FORMS})",
            escape_arg(addr)
        ));
    }
    if addr.contains('/') {
        return Err(format!(
            "not a device address (no path after host:port): a device is {FORMS} (--instance reads it as a name)"
        ));
    }
    let Some((_, port)) = addr.rsplit_once(':') else {
        // Without a scheme or a colon it is a device's name.
        if addr.len() == text.len() {
            return Ok(Read::Name(text.to_string()));
        }
        return Err(format!(
            "not a device address (no port after the host): a device is {FORMS}"
        ));
    };
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err()
    {
        return Err(format!(
            "not a device address (the port must be a number from 0 to 65535): a device is {FORMS} (--instance reads it as a name)"
        ));
    }
    Ok(Read::Address(Device::tcp(addr.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> Device {
        match text.parse::<DeviceArg>().unwrap().read(false) {
            Ok(Read::Address(d)) => d,
            other => panic!("{text:?}: {other:?}"),
        }
    }

    fn error(text: &str) -> String {
        text.parse::<DeviceArg>().unwrap().read(false).unwrap_err()
    }

    /// A TCP host is not checked: what a terminal acts on is escaped
    /// where the argument is printed, the address itself kept for the
    /// resolver.
    #[test]
    fn prints_as_visible_ascii() {
        let d = address("amp\u{1b}[2J\u{e4}:65000");
        assert_eq!(d.addr(), "amp\u{1b}[2J\u{e4}:65000");
        assert_eq!(d.to_string(), "amp\\u{1b}[2J\\u{e4}:65000");
        // Found by name: named in messages by its name and address.
        let d = Device::tcp("192.0.2.10:65000".into()).found_as("Amp\u{1b}");
        assert_eq!(d.to_string(), "\"Amp\\u{1b}\" (192.0.2.10:65000)");
        assert_eq!(d.addr(), "192.0.2.10:65000");
    }

    #[test]
    fn parses() {
        for (text, addr) in [
            ("amp.local:65000", "amp.local:65000"),
            ("tcp://10.0.0.5:65000", "10.0.0.5:65000"),
            ("TCP://[::1]:65000", "[::1]:65000"),
        ] {
            let d = address(text);
            assert_eq!(d.addr(), addr);
            assert_eq!(d.to_string(), addr);
            assert!(!d.is_ws());
        }
        // A WebSocket device is its URL, as written.
        for url in [
            "ws://10.0.0.5:65080/",
            "ws://10.0.0.5",
            "WS://Amp.local:65080/aes70?x=1",
            "ws://[::1]:65080",
        ] {
            let d = address(url);
            assert!(d.is_ws(), "{url}");
            assert_eq!(d.addr(), url);
            assert_eq!(d.to_string(), url);
        }
        for bad in [
            "udp://h:1",
            "wss://h:1",
            "ws://",
            "ws://h:0",
            "ws://u@h:1/",
            "ws://h:1/#f",
            "ws://127.1/",
            "http://h:1",
            "tcp://",
            "tcp://h:1/x",
            "://h:1",
            "",
            "h:port",
            "h:65536",
        ] {
            assert!(
                bad.parse::<DeviceArg>().unwrap().read(false).is_err(),
                "{bad}"
            );
        }
        assert!(error("udp://h:1").contains("not supported yet"));
        // wss:// says TLS, and every WebSocket error names the forms.
        let e = error("wss://h:1/");
        assert!(
            e.contains("TLS is not supported") && e.contains(FORMS),
            "{e}"
        );
        let e = error("ws://h:1/#f");
        assert!(e.contains("fragment") && e.contains(FORMS), "{e}");
        let e = error("ws://h:99999/");
        assert!(e.contains("port") && e.contains(FORMS), "{e}");
        // An address that is only malformed is not taken for a name, and
        // the port's range is named only when the port is what is wrong.
        for (bad, says) in [
            ("", "no device given"),
            ("tcp://", "no device given"),
            ("a/b", "no path"),
            ("tcp://h:1/x", "no path"),
            ("tcp://h", "no port"),
            ("h:", "the port must be a number from 0 to 65535"),
            ("h:port", "the port must be a number from 0 to 65535"),
            ("h:65536", "the port must be a number from 0 to 65535"),
        ] {
            let e = error(bad);
            assert!(e.contains(FORMS), "{bad:?}: {e}");
            assert!(e.contains(says), "{bad:?}: {e}");
            if !says.contains("port must") {
                assert!(!e.contains("65535"), "{bad:?}: {e}");
            }
        }
    }

    /// Read in this order: a scheme, then host:port, then a name. What
    /// has neither scheme, colon nor slash is a name, dots and spaces
    /// and all; what has a colon is an address, good or bad.
    #[test]
    fn name_after_host_port() {
        for name in [
            "Amp 1",
            "Virtual Amp (2)",
            "Front of House._oca._tcp.local.",
            "B\u{fc}hne",
        ] {
            let arg: DeviceArg = name.parse().unwrap();
            assert_eq!(arg.read(false), Ok(Read::Name(name.into())), "{name}");
        }
        assert!(matches!(
            "amp.local:65000".parse::<DeviceArg>().unwrap().read(false),
            Ok(Read::Address(_))
        ));
        assert!(matches!(
            "192.0.2.10:65000".parse::<DeviceArg>().unwrap().read(false),
            Ok(Read::Address(_))
        ));
        // A colon makes it an address: "Amp: Left" is a bad one, and the
        // message says how to give it as a name.
        let e = error("Amp: Left");
        assert!(e.contains("port must") && e.contains("--instance"), "{e}");
    }

    /// What could be an address or a host name, its port forgotten, is
    /// bad usage, never a multicast query: an IPv4 or IPv6 literal,
    /// `localhost`, any word of host-name characters (letters, digits,
    /// `-`, `.`). A name lookup needs a character no host name has (a
    /// space, say), or `--instance`.
    #[test]
    fn a_host_without_port_is_exit_64_not_a_lookup() {
        for text in [
            "192.0.2.10",
            "localhost",
            "LOCALHOST",
            "amp.local",
            "amp-1",
            "Amp1",
            "[::1]",
            "::1",
            "2001:db8::1",
        ] {
            let e = error(text);
            assert!(
                e.contains("needs :port, or use --instance NAME to look a device up by name"),
                "{text}: {e}"
            );
            // With --instance, a name.
            let arg: DeviceArg = text.parse().unwrap();
            assert_eq!(arg.read(true), Ok(Read::Name(text.into())), "{text}");
        }
    }

    /// `--instance` reads any argument as a name: one with a colon, a
    /// slash or a scheme, one that is a good address too.
    #[test]
    fn instance_flag() {
        for text in [
            "Amp: Left",
            "Rack 1/Amp",
            "192.0.2.10:65000",
            "tcp://x",
            "Amp 1",
        ] {
            let arg: DeviceArg = text.parse().unwrap();
            assert_eq!(arg.read(true), Ok(Read::Name(text.into())), "{text}");
        }
        let e = "".parse::<DeviceArg>().unwrap().read(true).unwrap_err();
        assert!(e.contains("no device given"), "{e}");
        // Every command takes it, after the device or before; the
        // argument is then read as a name, never as an address.
        use clap::Parser;
        for args in [
            &["anyway-control", "info", "--instance", "Amp: Left"][..],
            &["anyway-control", "tree", "Amp: Left", "--instance"][..],
            &[
                "anyway-control",
                "get",
                "--instance",
                "Amp: Left",
                "Ch 1/Gain",
                "Gain",
            ][..],
            &[
                "anyway-control",
                "set",
                "--instance",
                "Amp: Left",
                "Ch 1/Gain",
                "Gain",
                "-6",
            ][..],
            &[
                "anyway-control",
                "call",
                "--instance",
                "Amp: Left",
                "Ch 1/Gain",
                "GetGain",
            ][..],
        ] {
            let cli = crate::Cli::try_parse_from(args).unwrap();
            let target = match &cli.command {
                crate::Command::Info(t) => t,
                crate::Command::Tree(t) => &t.target,
                crate::Command::Get(g) => &g.target,
                crate::Command::Set(s) => &s.target,
                crate::Command::Call(c) => &c.target,
                _ => unreachable!(),
            };
            assert!(target.instance, "{args:?}");
            assert_eq!(
                crate::read_device(&target.device, target.instance).unwrap(),
                Read::Name("Amp: Left".into())
            );
        }
        // Without it, the same argument is bad usage (exit 64), before
        // anything touches the network.
        let cli = crate::Cli::try_parse_from(["anyway-control", "info", "Amp: Left"]).unwrap();
        let crate::Command::Info(t) = &cli.command else {
            unreachable!()
        };
        let f = crate::read_device(&t.device, t.instance).unwrap_err();
        assert_eq!(f.code, 64);
        assert!(f.message.contains("--instance"), "{}", f.message);
    }
}
