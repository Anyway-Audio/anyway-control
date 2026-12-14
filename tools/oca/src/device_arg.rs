// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The device argument of every command: `host:port`, `tcp://host:port` or
//! `ws://host[:port][/path]`.

use crate::print::escape_arg;
use aes70_net::controller::check_ws_url;
use std::fmt;
use std::str::FromStr;

/// The device argument: "host:port" or "tcp://host:port" (OCP.1 over TCP),
/// or "ws://host[:port][/path]" (OCP.1 over WebSocket).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceArg {
    addr: String,
    ws: bool,
}

impl DeviceArg {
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

impl fmt::Display for DeviceArg {
    /// A TCP address without a scheme, what messages have always shown; a
    /// WebSocket device as its URL. As visible ASCII ([`escape_arg`]): a
    /// TCP address is not checked for what a terminal acts on, and
    /// messages print it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&escape_arg(&self.addr))
    }
}

const FORMS: &str = "host:port, tcp://host:port or ws://host[:port][/path]";

impl FromStr for DeviceArg {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let addr = match text.split_once("://") {
            Some((scheme, rest)) => {
                let scheme = scheme.to_ascii_lowercase();
                match scheme.as_str() {
                    "tcp" => rest,
                    "ws" => {
                        check_ws_url(text).map_err(|e| format!("{e}; a device is {FORMS}"))?;
                        return Ok(DeviceArg {
                            addr: text.to_string(),
                            ws: true,
                        });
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
        if addr.contains('/') {
            return Err(format!(
                "not a device address (no path after host:port): a device is {FORMS}"
            ));
        }
        let Some((_, port)) = addr.rsplit_once(':') else {
            // Without a scheme or a colon it reads as a device's name.
            if addr.len() == text.len() {
                return Err(format!(
                    "a device is {FORMS}; finding devices by name is not supported yet"
                ));
            }
            return Err(format!(
                "not a device address (no port after the host): a device is {FORMS}"
            ));
        };
        if port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().is_err()
        {
            return Err(format!(
                "not a device address (the port must be a number from 0 to 65535): a device is {FORMS}"
            ));
        }
        Ok(DeviceArg {
            addr: addr.to_string(),
            ws: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TCP host is not checked: what a terminal acts on is escaped
    /// where the argument is printed, the address itself kept for the
    /// resolver.
    #[test]
    fn prints_as_visible_ascii() {
        let d: DeviceArg = "amp\u{1b}[2J\u{e4}:65000".parse().unwrap();
        assert_eq!(d.addr(), "amp\u{1b}[2J\u{e4}:65000");
        assert_eq!(d.to_string(), "amp\\u{1b}[2J\\u{e4}:65000");
    }

    #[test]
    fn parses() {
        for (text, addr) in [
            ("amp.local:65000", "amp.local:65000"),
            ("tcp://10.0.0.5:65000", "10.0.0.5:65000"),
            ("TCP://[::1]:65000", "[::1]:65000"),
        ] {
            let d: DeviceArg = text.parse().unwrap();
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
            let d: DeviceArg = url.parse().unwrap();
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
            "Amp 1",
            "amp.local",
            "h:port",
            "h:65536",
            "Front of House._oca._tcp.local.",
        ] {
            assert!(bad.parse::<DeviceArg>().is_err(), "{bad}");
        }
        assert!("udp://h:1"
            .parse::<DeviceArg>()
            .unwrap_err()
            .contains("not supported yet"));
        assert!("Amp 1"
            .parse::<DeviceArg>()
            .unwrap_err()
            .contains("by name"));
        // wss:// says TLS, and every WebSocket error names the forms.
        let e = "wss://h:1/".parse::<DeviceArg>().unwrap_err();
        assert!(
            e.contains("TLS is not supported") && e.contains(FORMS),
            "{e}"
        );
        let e = "ws://h:1/#f".parse::<DeviceArg>().unwrap_err();
        assert!(e.contains("fragment") && e.contains(FORMS), "{e}");
        let e = "ws://h:99999/".parse::<DeviceArg>().unwrap_err();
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
            let e = bad.parse::<DeviceArg>().unwrap_err();
            assert!(!e.contains("by name"), "{bad:?}: {e}");
            assert!(e.contains(FORMS), "{bad:?}: {e}");
            assert!(e.contains(says), "{bad:?}: {e}");
            if !says.contains("port must") {
                assert!(!e.contains("65535"), "{bad:?}: {e}");
            }
        }
    }
}
