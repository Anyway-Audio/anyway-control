// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The device argument of every command: `host:port` or `tcp://host:port`.

use std::fmt;
use std::str::FromStr;

/// The device argument: "host:port" or "tcp://host:port".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceArg {
    addr: String,
}

impl DeviceArg {
    /// "host:port", for the resolver.
    pub fn addr(&self) -> &str {
        &self.addr
    }
}

impl fmt::Display for DeviceArg {
    /// The address without a scheme: what messages have always shown.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.addr)
    }
}

const FORMS: &str = "host:port or tcp://host:port";

impl FromStr for DeviceArg {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let addr = match text.split_once("://") {
            Some((scheme, rest)) => {
                let scheme = scheme.to_ascii_lowercase();
                match scheme.as_str() {
                    "tcp" => rest,
                    "udp" | "ws" => {
                        return Err(format!("{scheme}:// is not supported yet; use {FORMS}"))
                    }
                    _ => return Err(format!("unknown scheme {scheme}; use {FORMS}")),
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }
        for bad in [
            "udp://h:1",
            "ws://h:1",
            "wss://h:1",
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
