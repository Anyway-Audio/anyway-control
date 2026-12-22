// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The checks every NMOS request handler of this crate makes before it
//! does anything: the `Host` it was asked at, the `Origin` of a browser
//! page, and the `Content-Type` of a body.
//!
//! Why. CORS headers only tell a browser whether a page may *read* an
//! answer; the request itself is still sent and carried out. A page of any
//! site can send a `POST` with a `text/plain` body to an address it can
//! reach, with no preflight (the Fetch standard's "simple" requests). So a
//! handler that changes state must refuse such a request itself:
//!
//! - A request that can change state (any method but `GET`, `HEAD` and
//!   `OPTIONS`) with an `Origin` that the [`Cors`] policy does not let
//!   write is answered 403 and nothing is done.
//! - A `POST`, `PATCH` or `PUT` must say `Content-Type: application/json`
//!   (415 otherwise). A browser sends that type cross-origin only after a
//!   preflight, and the preflight is refused for an origin that may not
//!   write.
//! - The `Host` must be an IP address, `localhost`, or a name the program
//!   listed (403 otherwise, for every method): a page whose own name was
//!   re-pointed at this address (DNS rebinding) is same-origin to the
//!   browser and sends no foreign `Origin`, but it cannot change the
//!   `Host` it sends. A request that can change state and has no `Host` is
//!   refused (400).
//!
//! Reads are answered whatever the `Origin`; they carry
//! `Access-Control-Allow-Origin` only for an origin the policy lets read,
//! which is all IS-04 and IS-05 ask ("APIs: Server Side Implementation
//! Notes", "Cross-Origin Resource Sharing").

use std::net::{IpAddr, Ipv6Addr};

use crate::api::Cors;
use crate::is05::NmosError;

/// The request headers a preflight is told it may send. A fixed list: the
/// request's `Access-Control-Request-Headers` is never echoed.
pub const ALLOWED_REQUEST_HEADERS: &str = "Content-Type, Accept";

/// Whether a method can change state: every method but `GET`, `HEAD` and
/// `OPTIONS`.
pub fn changes_state(method: &str) -> bool {
    !matches!(method, "GET" | "HEAD" | "OPTIONS")
}

/// Whether a `Content-Type` is `application/json`, with or without
/// parameters (`; charset=utf-8`), ASCII case ignored.
pub fn is_json(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|c| {
        c.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/json")
    })
}

/// Whether a `Host` header names this server: an IPv4 address, an IPv6
/// address in brackets, `localhost`, a `.local` name (multicast DNS), or
/// one of `names` (ASCII case ignored, a final dot ignored), each with or
/// without a port.
pub fn host_allowed(host: &str, names: &[String]) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return false;
        };
        return inside.parse::<Ipv6Addr>().is_ok() && port_ok(after);
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) => {
                if !port_ok(&format!(":{port}")) {
                    return false;
                }
                name
            }
            None => host,
        }
    };
    if name.is_empty() {
        return false;
    }
    if name.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv4()) {
        return true;
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    // A multicast DNS name: it is answered on the link only, so a page
    // elsewhere cannot make one point here.
    let lower = name.to_ascii_lowercase();
    if let Some(labels) = lower.strip_suffix(".local") {
        let label_ok =
            |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        return labels.split('.').all(label_ok);
    }
    name.eq_ignore_ascii_case("localhost")
        || names
            .iter()
            .any(|n| n.strip_suffix('.').unwrap_or(n).eq_ignore_ascii_case(name))
}

fn port_ok(after: &str) -> bool {
    match after.strip_prefix(':') {
        None => after.is_empty(),
        Some(p) => !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// The parts of a request the checks read.
#[derive(Clone, Copy, Debug)]
pub struct Checked<'a> {
    /// The method.
    pub method: &'a str,
    /// The `Host` header, if any.
    pub host: Option<&'a str>,
    /// The `Origin` header, if any.
    pub origin: Option<&'a str>,
    /// The `Content-Type` header, if any.
    pub content_type: Option<&'a str>,
}

/// The `Host` and `Origin` checks of this module's page, made before a
/// request is looked at: `Ok` if it may be handled, else the answer to
/// refuse it with. Nothing may be done for a refused request.
pub fn check_source(req: &Checked<'_>, cors: &Cors, names: &[String]) -> Result<(), NmosError> {
    match req.host {
        Some(host) if !host_allowed(host, names) => {
            return Err(NmosError::new(403, "this Host is not served"));
        }
        None if changes_state(req.method) => {
            return Err(NmosError::bad_request("a Host header is required"));
        }
        _ => {}
    }
    if let Some(origin) = req.origin {
        if changes_state(req.method) && !cors.allows_write(origin) {
            return Err(NmosError::new(
                403,
                "this origin may not change anything through the API",
            ));
        }
    }
    Ok(())
}

/// The `Content-Type` check, made where a path takes a `POST`, `PATCH` or
/// `PUT`, before its body is read (a path that does not take the method
/// answers 405 first): 415 unless the type is `application/json`.
pub fn check_body_type(req: &Checked<'_>) -> Result<(), NmosError> {
    if matches!(req.method, "POST" | "PATCH" | "PUT") && !is_json(req.content_type) {
        return Err(NmosError::new(
            415,
            "the Content-Type must be application/json",
        ));
    }
    Ok(())
}

/// Both checks: [`check_source`], then [`check_body_type`].
pub fn check(req: &Checked<'_>, cors: &Cors, names: &[String]) -> Result<(), NmosError> {
    check_source(req, cors, names)?;
    check_body_type(req)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let names = vec!["Desk.example".to_string()];
        for ok in [
            "192.0.2.1",
            "192.0.2.1:3212",
            "[2001:db8::1]",
            "[2001:db8::1]:80",
            "localhost",
            "LOCALHOST:8080",
            "desk.example",
            "desk.example.:80",
            "studio-a.local",
            "Studio-A.LOCAL:3212",
            "a.b.local.",
        ] {
            assert!(host_allowed(ok, &names), "{ok}");
        }
        for bad in [
            "",
            "evil.example",
            "evil.example:80",
            "192.0.2.1:",
            "192.0.2.1:x",
            "192.0.2.1:123456",
            "2001:db8::1",
            "[2001:db8::1",
            "[2001:db8::1]x",
            "[192.0.2.1]",
            "localhost.evil.example",
            "desk.example.evil.example",
            ".local",
            "a..local",
            "a_b.local",
            "studio.local.evil.example",
            "studio.localx",
        ] {
            assert!(!host_allowed(bad, &names), "{bad}");
        }
    }

    #[test]
    fn json_types() {
        assert!(is_json(Some("application/json")));
        assert!(is_json(Some("Application/JSON; charset=utf-8")));
        for bad in [
            None,
            Some("text/plain"),
            Some("application/jsonx"),
            Some(""),
        ] {
            assert!(!is_json(bad), "{bad:?}");
        }
    }

    fn req<'a>(method: &'a str, origin: Option<&'a str>, ct: Option<&'a str>) -> Checked<'a> {
        Checked {
            method,
            host: Some("192.0.2.1"),
            origin,
            content_type: ct,
        }
    }

    #[test]
    fn a_page_cannot_write_without_being_let() {
        let json = Some("application/json");
        let listed = Cors::Listed(vec!["http://ok.example".into()]);
        let read_any = Cors::AnyRead(vec!["http://ok.example".into()]);
        for cors in [&listed, &read_any, &Cors::default()] {
            // The no-preflight POST of a hostile page.
            let e = check(
                &req("POST", Some("http://evil.example"), Some("text/plain")),
                cors,
                &[],
            );
            assert_eq!(e.unwrap_err().code, 403);
            // And with the right type (after a preflight it could not pass).
            let e = check(&req("PATCH", Some("http://evil.example"), json), cors, &[]);
            assert_eq!(e.unwrap_err().code, 403);
            assert_eq!(
                check(&req("DELETE", Some("null"), None), cors, &[])
                    .unwrap_err()
                    .code,
                403
            );
            // Reads are answered (without the CORS header, the handler's part).
            assert!(check(&req("GET", Some("http://evil.example"), None), cors, &[]).is_ok());
        }
        for cors in [&listed, &read_any] {
            assert!(check(&req("PATCH", Some("http://ok.example"), json), cors, &[]).is_ok());
        }
        // A controller that is not a browser sends no Origin.
        assert!(check(&req("POST", None, json), &listed, &[]).is_ok());
        // Whoever writes must say JSON, also under the open policy.
        for cors in [&listed, &Cors::Any] {
            for ct in [
                None,
                Some("text/plain"),
                Some("application/x-www-form-urlencoded"),
            ] {
                assert_eq!(
                    check(&req("POST", None, ct), cors, &[]).unwrap_err().code,
                    415
                );
                assert_eq!(
                    check(&req("PUT", None, ct), cors, &[]).unwrap_err().code,
                    415
                );
            }
        }
        assert!(check(&req("DELETE", None, None), &listed, &[]).is_ok());
    }

    #[test]
    fn the_host_is_checked_for_every_method() {
        let cors = Cors::Any;
        let mut r = req("GET", None, None);
        r.host = Some("evil.example");
        assert_eq!(check(&r, &cors, &[]).unwrap_err().code, 403);
        r.host = None;
        assert!(check(&r, &cors, &[]).is_ok());
        r.method = "DELETE";
        assert_eq!(check(&r, &cors, &[]).unwrap_err().code, 400);
    }
}
