// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The web listener's connection, as raw bytes over an in-memory pipe, and
//! its Host and Origin policy, case by case.

use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_tungstenite::tungstenite::{Bytes, Message};

/// Every `Host` case: the value, accepted or not, and why.
const HOSTS: &[(&str, bool, &str)] = &[
    ("10.0.0.1", true, "RFC 1918 10/8"),
    ("10.255.255.255", true, "RFC 1918 10/8"),
    ("172.16.0.1", true, "RFC 1918 172.16/12"),
    ("172.31.255.255", true, "RFC 1918 172.16/12, its end"),
    ("172.15.255.255", false, "just below 172.16/12"),
    ("172.32.0.0", false, "just above 172.16/12"),
    ("192.168.0.1", true, "RFC 1918 192.168/16"),
    ("169.254.0.1", true, "IPv4 link-local"),
    ("127.0.0.1", true, "loopback"),
    ("127.0.0.1:8080", true, "a port"),
    ("127.0.0.1:65535", true, "the highest port"),
    ("127.0.0.1:1", true, "the lowest port"),
    ("127.255.0.9", true, "all of 127/8"),
    ("192.0.2.1", false, "a public address (documentation)"),
    ("198.51.100.7:80", false, "a public address with a port"),
    ("203.0.113.9", false, "a public address"),
    (
        "100.64.0.1",
        false,
        "shared address space (RFC 6598) is not RFC 1918",
    ),
    ("0.0.0.0", false, "the unspecified address"),
    ("255.255.255.255", false, "broadcast"),
    ("[::1]", true, "IPv6 loopback"),
    ("[::1]:80", true, "IPv6 loopback with a port"),
    ("[fe80::1]", true, "IPv6 link-local"),
    ("[febf::1]", true, "IPv6 link-local, its end"),
    ("[fec0::1]", false, "past fe80::/10"),
    ("[fc00::1]", true, "IPv6 unique local"),
    (
        "[fd12:3456::1]:65080",
        true,
        "IPv6 unique local with a port",
    ),
    (
        "[2001:db8::1]",
        false,
        "a public IPv6 address (documentation)",
    ),
    (
        "[::ffff:10.0.0.1]",
        false,
        "IPv4-mapped: not plainly one of the forms",
    ),
    ("[::ffff:a00:1]", false, "IPv4-mapped, in hex"),
    ("[FE80::1]", false, "upper case"),
    ("[fe80::1%25eth0]", false, "a zone, percent-encoded"),
    ("[fe80::1%eth0]", false, "a zone"),
    ("[::1", false, "no closing bracket"),
    ("[::1]x", false, "text after the bracket"),
    ("[::1]:", false, "an empty port"),
    ("::1", false, "IPv6 without brackets"),
    ("[]", false, "empty brackets"),
    ("localhost", true, "localhost"),
    ("localhost:65080", true, "localhost with a port"),
    ("localhost.", false, "a trailing dot"),
    ("LOCALHOST", false, "upper case"),
    ("a.localhost", false, "only localhost itself"),
    ("engine.local", true, "a .local name"),
    ("amp-1.local:80", true, "a .local name with a port"),
    ("a.b.local", true, "a .local name of three labels"),
    (
        "127.0.0.1.local",
        true,
        "a .local name (its labels are only labels)",
    ),
    ("engine.local.", false, "a trailing dot"),
    ("Engine.local", false, "upper case"),
    ("engine.LOCAL", false, "upper case"),
    ("local", false, "no label before .local"),
    (".local", false, "an empty label"),
    ("a..local", false, "an empty label"),
    ("-a.local", false, "a label starting with a hyphen"),
    ("a-.local", false, "a label ending with a hyphen"),
    ("a_b.local", false, "an underscore"),
    ("evil.example", false, "a name not listed"),
    (
        "10.0.0.1.evil.com",
        false,
        "an address-like start of a public name",
    ),
    ("10.0.0.1@evil.com", false, "user information"),
    ("user@10.0.0.1", false, "user information"),
    (
        "user:pass@10.0.0.1",
        false,
        "user information with a password",
    ),
    ("2130706433", false, "127.0.0.1 as one decimal number"),
    ("0x7f.1", false, "hexadecimal and short form"),
    ("0x7f000001", false, "127.0.0.1 as one hexadecimal number"),
    ("0X7F000001", false, "upper-case hexadecimal"),
    ("0177.0.0.1", false, "an octal part"),
    ("127.0.0.01", false, "a leading zero"),
    ("127.1", false, "the short form"),
    ("127.0.0.1.", false, "a trailing dot"),
    ("127.0.0.256", false, "a part over 255"),
    ("127.0.0", false, "three parts"),
    ("127.0.0.1.2", false, "five parts"),
    ("1.2.3.4.5.local", true, "a .local name"),
    ("engine.1", false, "a numeric last label"),
    ("engine.0x1f", false, "a hexadecimal last label"),
    ("127.0.0.1:", false, "an empty port"),
    ("127.0.0.1:0", false, "port 0"),
    ("127.0.0.1:65536", false, "a port over 65535"),
    ("127.0.0.1:080", false, "a port with a leading zero"),
    ("127.0.0.1:+80", false, "a port with a sign"),
    ("127.0.0.1:80:80", false, "two ports"),
    (
        "127.0.0.1 ",
        false,
        "a space (the field's own spaces are trimmed first)",
    ),
    ("127.0.0.1/", false, "a path"),
    ("", false, "empty"),
    ("studio.example", true, "listed"),
    ("studio.example:8080", true, "listed, with a port"),
    ("STUDIO.example", false, "listed, but upper case"),
    ("www.studio.example", false, "only the listed name itself"),
    ("192.0.2.7", true, "a listed literal"),
    ("[2001:db8::7]", true, "a listed IPv6 literal"),
];

fn listed() -> WebOptions {
    WebOptions::default()
        .allow_host("Studio.Example")
        .allow_host("192.0.2.7")
        .allow_host("[2001:db8::7]")
}

#[test]
fn every_host_case() {
    let options = listed();
    let mut wrong = Vec::new();
    for &(host, want, why) in HOSTS {
        if host_allowed(host, &options.allowed_hosts) != want {
            wrong.push(format!("{host:?}: expected {want} ({why})"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Every `Origin` case, with the list of [`listed`].
const ORIGINS: &[(&str, bool, &str)] = &[
    ("http://127.0.0.1", true, "loopback"),
    ("http://127.0.0.1:8080", true, "a port"),
    ("http://192.168.0.1", true, "RFC 1918"),
    ("http://[fe80::1]:65080", true, "IPv6 link-local"),
    ("http://engine.local", true, ".local"),
    ("http://localhost:3000", true, "localhost"),
    ("http://studio.example", true, "listed"),
    (
        "https://127.0.0.1",
        false,
        "https (cannot reach ws:// anyway)",
    ),
    ("HTTP://127.0.0.1", false, "an upper-case scheme"),
    ("ws://127.0.0.1", false, "not http"),
    ("file://", false, "a file"),
    ("http://", false, "no host"),
    ("http://127.0.0.1/", false, "a path"),
    ("http://127.0.0.1/page", false, "a path"),
    ("http://user@127.0.0.1", false, "user information"),
    ("http://10.0.0.1.evil.com", false, "a public name"),
    ("http://10.0.0.1@evil.com", false, "user information"),
    ("http://evil.example", false, "a name not listed"),
    ("http://2130706433", false, "an address as one number"),
    ("http://0x7f.1", false, "hexadecimal"),
    ("http://engine.local.", false, "a trailing dot"),
    ("http://192.0.2.1", false, "a public address"),
    ("null", false, "null, not allowed by default"),
    ("NULL", false, "not null, not http"),
    ("", false, "empty"),
];

#[test]
fn every_origin_case() {
    let options = listed();
    let mut wrong = Vec::new();
    for &(origin, want, why) in ORIGINS {
        if origin_allowed(origin, &options) != want {
            wrong.push(format!("{origin:?}: expected {want} ({why})"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    let mut null_ok = listed();
    null_ok.allow_null_origin = true;
    assert!(origin_allowed("null", &null_ok));
    assert!(!origin_allowed("NULL", &null_ok));
}

static INDEX: &[u8] = b"<!doctype html><title>Amp</title>";
static APP_JS: &[u8] = b"console.log(1)";
/// Not a real gzip stream: the listener does not look inside.
static APP_JS_GZ: &[u8] = b"\x1f\x8b gzip of app.js";
static WASM_GZ: &[u8] = b"\x1f\x8b gzip of app.wasm";

static FILES: &[File] = &[
    File::new("/index.html", "text/html; charset=utf-8", INDEX),
    File::new("/app.js", "text/javascript", APP_JS),
    File::gzip("/app.js", "text/javascript", APP_JS_GZ),
    File::gzip("/app.wasm", "application/wasm", WASM_GZ),
];

fn options() -> WebOptions {
    WebOptions::new(FILES)
}

/// A parsed answer.
#[derive(Debug)]
struct Got {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Got {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_answer(bytes: &[u8]) -> Got {
    let mut fields = [httparse::EMPTY_HEADER; 32];
    let mut r = httparse::Response::new(&mut fields);
    let httparse::Status::Complete(n) = r.parse(bytes).expect("an HTTP answer") else {
        panic!("a partial answer: {:?}", String::from_utf8_lossy(bytes));
    };
    Got {
        status: r.code.unwrap(),
        headers: r
            .headers
            .iter()
            .map(|h| {
                (
                    h.name.to_string(),
                    String::from_utf8(h.value.to_vec()).unwrap(),
                )
            })
            .collect(),
        body: bytes[n..].to_vec(),
    }
}

/// Sends `request` to a connection served with `options`, gives the answer
/// and whether the connection became a WebSocket.
async fn exchange(request: &[u8], options: WebOptions) -> (Got, bool) {
    let (mut ours, theirs) = duplex(1 << 16);
    let server = tokio::spawn(async move { serve(theirs, &options).await.is_some() });
    ours.write_all(request).await.unwrap();
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    // An upgraded connection stays open: read until the head ends.
    loop {
        let n = ours.read(&mut buf).await.unwrap();
        out.extend_from_slice(&buf[..n]);
        if n == 0 {
            break;
        }
        if out.starts_with(b"HTTP/1.1 101") && out.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    // Closed: the server's linger ends at once.
    drop(ours);
    let upgraded = server.await.unwrap();
    (parse_answer(&out), upgraded)
}

async fn get(request: &str) -> Got {
    exchange(request.as_bytes(), options()).await.0
}

/// The headers every answer has.
fn common(g: &Got) {
    assert_eq!(g.header("connection"), Some("close"));
    assert_eq!(g.header("cache-control"), Some("no-cache"));
    assert_eq!(g.header("x-content-type-options"), Some("nosniff"));
    assert!(g.header("content-length").is_some());
}

#[tokio::test]
async fn get_the_index_and_a_file() {
    for target in ["/", "/index.html", "/index.html?x=1"] {
        let g = get(&format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")).await;
        assert_eq!(g.status, 200, "{target}");
        common(&g);
        assert_eq!(g.header("content-type"), Some("text/html; charset=utf-8"));
        assert_eq!(g.header("content-length"), Some("33"));
        assert_eq!(
            g.header("content-security-policy"),
            Some(CONTENT_SECURITY_POLICY)
        );
        assert_eq!(g.header("content-encoding"), None);
        assert_eq!(g.body, INDEX);
    }
    let g = get("GET /app.js HTTP/1.1\r\nHost: engine.local:8080\r\n\r\n").await;
    assert_eq!((g.status, &g.body[..]), (200, APP_JS));
    assert_eq!(g.header("vary"), Some("Accept-Encoding"));
}

#[tokio::test]
async fn head_has_no_body() {
    let g = get("HEAD /index.html HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert_eq!(g.status, 200);
    common(&g);
    assert_eq!(g.header("content-length"), Some("33"));
    assert!(g.body.is_empty());
    let g = get("HEAD /nothing HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert_eq!(g.status, 404);
    assert!(g.body.is_empty());
}

#[tokio::test]
async fn not_found_and_exact_paths() {
    for target in [
        "/nothing",
        "/index.html/",
        "/INDEX.HTML",
        "/%69ndex.html",
        "//index.html",
        "/./index.html",
        "/../index.html",
        "/index.html%00",
    ] {
        let g = get(&format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")).await;
        assert_eq!(g.status, 404, "{target}");
        common(&g);
        assert_eq!(g.body, b"404 Not Found\n");
    }
    // No index in the table: / is 404.
    let (g, _) = exchange(
        b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        WebOptions::default(),
    )
    .await;
    assert_eq!(g.status, 404);
}

#[tokio::test]
async fn other_methods_are_405() {
    for method in [
        "POST", "PUT", "DELETE", "OPTIONS", "PATCH", "TRACE", "CONNECT",
    ] {
        let g = get(&format!(
            "{method} /index.html HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        ))
        .await;
        assert_eq!(g.status, 405, "{method}");
        assert_eq!(g.header("allow"), Some("GET, HEAD"));
        common(&g);
    }
}

#[tokio::test]
async fn gzip_when_accepted() {
    let g = get(
        "GET /app.js HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: gzip, deflate, br\r\n\r\n",
    )
    .await;
    assert_eq!(g.status, 200);
    assert_eq!(g.header("content-encoding"), Some("gzip"));
    assert_eq!(g.header("content-type"), Some("text/javascript"));
    assert_eq!(g.header("vary"), Some("Accept-Encoding"));
    assert_eq!(g.body, APP_JS_GZ);
    // Refused by q=0: the plain one.
    let g = get("GET /app.js HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: gzip;q=0, br\r\n\r\n")
        .await;
    assert_eq!(g.header("content-encoding"), None);
    assert_eq!(g.body, APP_JS);
    // Only the gzipped one exists.
    let g = get("GET /app.wasm HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: GZIP\r\n\r\n").await;
    assert_eq!(g.status, 200);
    assert_eq!(g.header("content-type"), Some("application/wasm"));
    assert_eq!(g.body, WASM_GZ);
    let g = get("GET /app.wasm HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: *\r\n\r\n").await;
    assert_eq!(g.status, 200);
    for refusal in [
        "",
        "Accept-Encoding: br\r\n",
        "Accept-Encoding: gzip;q=0.000\r\n",
        "Accept-Encoding: *, gzip;q=0\r\n",
    ] {
        let g = get(&format!(
            "GET /app.wasm HTTP/1.1\r\nHost: 127.0.0.1\r\n{refusal}\r\n"
        ))
        .await;
        assert_eq!(g.status, 406, "{refusal:?}");
        common(&g);
    }
}

#[tokio::test]
async fn host_rules_on_files() {
    let g = get("GET / HTTP/1.1\r\n\r\n").await;
    assert_eq!(g.status, 400, "HTTP/1.1 without Host");
    let g = get("GET / HTTP/1.0\r\n\r\n").await;
    assert_eq!(g.status, 200, "HTTP/1.0 without Host");
    let g = get("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nHost: 127.0.0.1\r\n\r\n").await;
    assert_eq!(g.status, 400, "two Host fields");
    for host in [
        "evil.example",
        "10.0.0.1.evil.com",
        "192.0.2.1",
        "LOCALHOST",
        "2130706433",
    ] {
        let g = get(&format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
        assert_eq!(g.status, 403, "{host}");
        common(&g);
    }
    let g = get("GET / HTTP/1.1\r\nhOsT:   127.0.0.1  \r\n\r\n").await;
    assert_eq!(
        g.status, 200,
        "the field's name in any case, its spaces trimmed"
    );
    let (g, _) = exchange(b"GET / HTTP/1.1\r\nHost: studio.example\r\n\r\n", listed()).await;
    assert_eq!(
        g.status, 404,
        "listed: allowed (and that table has no index)"
    );
}

#[tokio::test]
async fn bad_requests_are_400() {
    for request in [
        "GARBAGE\r\n\r\n",
        "GET / HTTP/2.0\r\nHost: 127.0.0.1\r\n\r\n",
        "GET * HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        "GET http://127.0.0.1/ HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost 127.0.0.1\r\n\r\n",
    ] {
        let g = get(request).await;
        assert_eq!(g.status, 400, "{request:?}");
        common(&g);
    }
}

#[tokio::test]
async fn a_head_too_large_is_431() {
    let mut request = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX: ".to_vec();
    request.resize(MAX_HEAD_BYTES + 100, b'a');
    let g = get(std::str::from_utf8(&request).unwrap()).await;
    assert_eq!(g.status, 431);
    // Exactly 8 KiB with its blank line is read.
    let mut request = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX: ".to_vec();
    request.resize(MAX_HEAD_BYTES - 4, b'a');
    request.extend_from_slice(b"\r\n\r\n");
    let g = get(std::str::from_utf8(&request).unwrap()).await;
    assert_eq!(g.status, 200);
    // Too many fields.
    let mut request = "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n".to_string();
    for i in 0..MAX_HEADERS {
        request.push_str(&format!("X-{i}: 1\r\n"));
    }
    request.push_str("\r\n");
    let g = get(&request).await;
    assert_eq!(g.status, 431);
}

#[tokio::test(start_paused = true)]
async fn a_slow_head_is_408() {
    let (mut ours, theirs) = duplex(1 << 16);
    let options = options();
    let server = tokio::spawn(async move { serve(theirs, &options).await.is_some() });
    let started = tokio::time::Instant::now();
    // One byte every 100 ms: 50 bytes by the 5 s mark, no blank line.
    let request = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Slow: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n\r\n";
    let writer = tokio::spawn(async move {
        for b in request {
            if ours.write_all(&[*b]).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ours
    });
    assert!(!server.await.unwrap());
    let elapsed = started.elapsed();
    assert!(
        elapsed >= HEAD_TIMEOUT && elapsed < HEAD_TIMEOUT + LINGER + Duration::from_millis(200),
        "{elapsed:?}"
    );
    let mut ours = writer.await.unwrap();
    let mut out = Vec::new();
    ours.read_to_end(&mut out).await.unwrap();
    let g = parse_answer(&out);
    assert_eq!(g.status, 408);
    common(&g);
}

#[tokio::test]
async fn a_client_that_closes_early_gets_nothing() {
    let (mut ours, theirs) = duplex(1 << 16);
    let options = options();
    let server = tokio::spawn(async move { serve(theirs, &options).await.is_some() });
    ours.write_all(b"GET / HTTP/1.1\r\nHo").await.unwrap();
    ours.shutdown().await.unwrap();
    assert!(!server.await.unwrap());
    let mut out = Vec::new();
    ours.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());
}

/// An upgrade request with `extra` header lines.
fn upgrade(path: &str, extra: &str) -> Vec<u8> {
    format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:65080\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
    )
    .into_bytes()
}

#[tokio::test]
async fn the_upgrade() {
    // RFC 6455 1.3's example key and answer; the subprotocol echoed.
    let (g, upgraded) = exchange(
        &upgrade(
            "/",
            "Origin: http://192.168.0.1\r\nSec-WebSocket-Protocol: other, AES70-OCP.1\r\n",
        ),
        options(),
    )
    .await;
    assert_eq!(g.status, 101);
    assert!(upgraded);
    assert_eq!(
        g.header("sec-websocket-accept"),
        Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
    );
    assert_eq!(g.header("sec-websocket-protocol"), Some(SUBPROTOCOL));
    // No Origin (a program), no subprotocol offered: accepted, none echoed.
    let (g, upgraded) = exchange(&upgrade("/", ""), options()).await;
    assert_eq!((g.status, upgraded), (101, true));
    assert_eq!(g.header("sec-websocket-protocol"), None);
    // Origin null, allowed by the option.
    let mut null_ok = options();
    null_ok.allow_null_origin = true;
    let (g, _) = exchange(&upgrade("/", "Origin: null\r\n"), null_ok).await;
    assert_eq!(g.status, 101);
    // Another path, set in the options.
    let mut at = options();
    at.ws_path = "/ocp1";
    let (g, _) = exchange(&upgrade("/ocp1", ""), at.clone()).await;
    assert_eq!(g.status, 101);
    let (g, _) = exchange(&upgrade("/", ""), at).await;
    assert_eq!(g.status, 404);
}

#[tokio::test]
async fn upgrades_refused() {
    let cases: &[(&str, &str, u16)] = &[
        ("/", "Origin: http://evil.example\r\n", 403),
        ("/", "Origin: https://127.0.0.1\r\n", 403),
        ("/", "Origin: null\r\n", 403),
        ("/", "Origin: http://10.0.0.1@evil.com\r\n", 403),
        (
            "/",
            "Origin: http://127.0.0.1\r\nOrigin: http://127.0.0.1\r\n",
            400,
        ),
        ("/", "Sec-WebSocket-Protocol: other\r\n", 400),
        ("/index.html", "", 404),
    ];
    for &(path, extra, status) in cases {
        let (g, upgraded) = exchange(&upgrade(path, extra), options()).await;
        assert_eq!(g.status, status, "{extra:?}");
        assert!(!upgraded);
        common(&g);
    }
    let raw: &[(&str, u16)] = &[
        // Version 8.
        ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8\r\n\r\n", 426),
        // No version.
        ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n", 426),
        // No key; a bad key.
        ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\r\n", 400),
        ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: short\r\nSec-WebSocket-Version: 13\r\n\r\n", 400),
        // No Connection: Upgrade.
        ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", 400),
        // HTTP/1.0; HEAD; a bad Host; no Host.
        ("GET / HTTP/1.0\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", 400),
        ("HEAD / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", 400),
        ("GET / HTTP/1.1\r\nHost: evil.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", 403),
        ("GET / HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", 400),
    ];
    for &(request, status) in raw {
        let (g, upgraded) = exchange(request.as_bytes(), options()).await;
        assert_eq!(g.status, status, "{request:?}");
        assert!(!upgraded);
        if status == 426 {
            assert_eq!(g.header("sec-websocket-version"), Some("13"));
        }
    }
}

/// After the upgrade, what the client sent right behind its head is not
/// lost, and the stream carries binary messages both ways.
#[tokio::test]
async fn the_upgraded_stream_works() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let (ours, theirs) = duplex(1 << 16);
    let server = tokio::spawn(async move { serve(theirs, &options()).await });
    let mut request = "ws://127.0.0.1:65080/".into_client_request().unwrap();
    request
        .headers_mut()
        .insert("origin", HeaderValue::from_static("http://engine.local"));
    request.headers_mut().insert(
        "sec-websocket-protocol",
        HeaderValue::from_static(SUBPROTOCOL),
    );
    let (mut client, response) = tokio_tungstenite::client_async(request, ours)
        .await
        .unwrap();
    assert_eq!(
        response.headers().get("sec-websocket-protocol").unwrap(),
        SUBPROTOCOL
    );
    let mut ws: WsStream<Replay<DuplexStream>> = server.await.unwrap().expect("upgraded");
    client
        .send(Message::Binary(Bytes::from_static(b"abc")))
        .await
        .unwrap();
    let mut buf = [0u8; 3];
    ws.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"abc");
    ws.write_all(b"xyz").await.unwrap();
    ws.flush().await.unwrap();
    assert_eq!(
        client.next().await.unwrap().unwrap(),
        Message::Binary(Bytes::from_static(b"xyz"))
    );
}

/// A client must wait for the 101 before it sends frames (RFC 6455 4.1):
/// bytes behind the head are refused by tungstenite's handshake, and the
/// connection is closed without a session.
#[tokio::test]
async fn bytes_behind_the_head_are_refused() {
    let (mut ours, theirs) = duplex(1 << 16);
    let server = tokio::spawn(async move { serve(theirs, &options()).await.is_some() });
    let mut request = upgrade("/", "");
    // A masked binary frame "hi" (mask 0x01020304), right behind the head.
    request.extend_from_slice(&[0x82, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2]);
    ours.write_all(&request).await.unwrap();
    assert!(!server.await.unwrap());
}

#[test]
fn the_defaults() {
    let o = WebOptions::default();
    assert_eq!(o.max_head_bytes, 8192);
    assert_eq!(o.head_timeout, Duration::from_secs(5));
    assert_eq!(o.response_timeout, Duration::from_secs(30));
    assert_eq!(o.max_handshakes, 8);
    assert_eq!(o.index, "/index.html");
    assert_eq!(o.ws_path, "/");
    assert!(!o.allow_null_origin);
    assert!(o.allowed_hosts.is_empty());
    assert!(o.files.is_empty());
    assert_eq!(o.content_security_policy, CONTENT_SECURITY_POLICY);
    assert_eq!(
        WebOptions::default().allow_host("A.Example").allowed_hosts,
        ["a.example"]
    );
}
