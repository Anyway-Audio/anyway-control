// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A virtual amplifier served over TCP on all interfaces. The root block
//! holds two channel blocks, "Ch 1" and "Ch 2"; each holds a gain "Gain"
//! (-80 to +12 dB, starting at 0 dB), a mute "Mute" and a level sensor
//! "Level" (-120 to +20 dB).
//!
//! The example's own code, not the library, couples them: ten times a
//! second it sets each channel's level to
//! `-18 + 12 sin(2 pi t / 4 s + channel pi / 2) + gain` dB (channel 0 or 1),
//! or -120 dB when the channel is muted, through `DeviceHandle::with`, so
//! that subscribed controllers see a moving meter.
//!
//! `cargo run -p anyway-control-net --features device --example virtual-amp -- [--port N] [--bind IP] [--announce] [--web ADDR [--page DIR]]`
//!
//! Listens on port 65000 unless `--port` says otherwise; `--port 0` lets
//! the system choose. `--bind IP` is the address of the TCP listener
//! (default 0.0.0.0, all interfaces). Prints `listening on <port>` once it
//! accepts connections. Ctrl-C stops it (and says goodbye on the network).
//!
//! With `--announce` it announces its TCP listener by DNS-SD (`_oca._tcp`, multicast DNS on
//! every IPv4 interface that can multicast, through
//! `anyway_control_discovery::net::announce_server` and anyway-dns), under its
//! device name, "Virtual Amp", renamed "Virtual Amp (2)" and so on when
//! another device on the network holds that name, and prints `announced
//! as "<name>"` once the name is won; `anyway-control browse` lists it. Without
//! `--announce` (the default: no example announces without being asked),
//! or when `--bind` is a loopback or IPv6 address (the announcement is
//! IPv4 only and leaves loopback out), no multicast DNS is started at all.
//! The web listener is not announced.
//!
//! With `--web ADDR` (an address and port, as `127.0.0.1:0`; needs the
//! feature `web`: `--features web`) it also runs a web listener there:
//! the WebSocket upgrade to OCP.1 at `/`, for controllers such as
//! `anyway-control ws://127.0.0.1:PORT/` and the control page, and prints
//! `web listening on <port>`. The listener's rules about `Host` and
//! `Origin` are the library's defaults (see `anyway_control_net::web`): the page
//! must be loaded from this listener to control the device.
//!
//! `--page DIR` (with `--web`) serves the control page from `DIR`, as
//! `scripts/web-page.sh` builds it: the five files of [`page::FILES`],
//! read once at start, each also served gzipped when `DIR` has it with
//! `.gz` added. Nothing else in `DIR` is served: the table is built from
//! those names only, so no request reaches any other file. `DIR` is
//! trusted as the operator's own: its files are served as they are, and
//! symbolic links in it are followed. A `.gz` is served only when it is
//! not older than its plain file and the length its gzip trailer records
//! (ISIZE, the last four bytes) is the plain file's; otherwise the plain
//! file alone is served and one warning line says which. Without
//! `--page` the listener serves a built-in page (embedded, two files)
//! that says how to build the real one. The page itself is in
//! `examples/virtual-amp-page` (see its README).

use anyway_control_device::controls::{Gain, LevelSensor, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Handle, Limits};
use anyway_control_discovery::net::{
    announce_server, Announcement, AnnouncementEnd, AnnouncementState, AnywayEngine,
    ServerAnnounceOptions,
};
use anyway_control_net::device::{DeviceHandle, Server};
use std::f32::consts::PI;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{interval, Instant, MissedTickBehavior};

const DEFAULT_PORT: u16 = 65000;

/// How often the levels are updated.
const METER_PERIOD: Duration = Duration::from_millis(100);

/// One channel's objects.
#[derive(Clone, Copy)]
struct Channel {
    gain: Handle<Gain>,
    mute: Handle<Mute>,
    level: Handle<LevelSensor>,
}

/// What the command line asks for.
struct Options {
    port: u16,
    bind: IpAddr,
    web: Option<SocketAddr>,
    page: Option<PathBuf>,
    /// Announce the TCP listener by DNS-SD (`--announce`).
    announce: bool,
}

const USAGE: &str =
    "usage: virtual-amp [--port N] [--bind IP] [--announce] [--web ADDR [--page DIR]]
  --announce: announce the TCP listener by DNS-SD on the local network
  (without it no multicast DNS is started)
  --page DIR: the control page, as scripts/web-page.sh builds it; DIR is
  trusted as the operator's (its files served as they are, symbolic links
  followed)";

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        port: DEFAULT_PORT,
        bind: Ipv4Addr::UNSPECIFIED.into(),
        web: None,
        page: None,
        announce: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--announce" => options.announce = true,
            "--port" => {
                let value = args.next().ok_or("--port needs a value")?;
                options.port = value
                    .parse()
                    .map_err(|_| format!("not a port number: {value}"))?;
            }
            "--bind" => {
                let value = args.next().ok_or("--bind needs a value")?;
                options.bind = value
                    .parse()
                    .map_err(|_| format!("not an IP address: {value}"))?;
            }
            "--web" => {
                let value = args.next().ok_or("--web needs a value")?;
                options.web = Some(
                    value
                        .parse()
                        .map_err(|_| format!("not an address and port: {value}"))?,
                );
            }
            "--page" => {
                let value = args.next().ok_or("--page needs a directory")?;
                options.page = Some(PathBuf::from(value));
            }
            _ => return Err(format!("unknown argument: {}", arg.escape_debug())),
        }
    }
    if options.page.is_some() && options.web.is_none() {
        return Err("--page needs --web".into());
    }
    Ok(options)
}

/// The server: TCP on `bind:port`, and the web listener when asked for.
async fn serve(device: Device, o: &Options) -> Result<(Server, DeviceHandle), String> {
    let tcp = SocketAddr::new(o.bind, o.port);
    match o.web {
        None => Server::open_to_everyone(device).tcp(tcp).start()
            .await
            .map_err(|e| format!("cannot listen on {tcp}: {e}")),
        #[cfg(feature = "web")]
        Some(web) => {
            let files = match &o.page {
                Some(dir) => {
                    let loaded = page::load(dir)?;
                    if let Some(warning) = loaded.warning {
                        eprintln!("virtual-amp: warning: {warning}");
                    }
                    loaded.files
                }
                None => &page::HELP,
            };
            Server::open_to_everyone(device)
                .tcp(tcp)
                .web(web, anyway_control_net::web::WebOptions::new(files))
                .start()
                .await
                .map_err(|e| format!("cannot listen on {tcp} and {web}: {e}"))
        }
        #[cfg(not(feature = "web"))]
        Some(_) => Err("--web needs the feature web: cargo run -p anyway-control-net --features web --example virtual-amp".into()),
    }
}

/// The announcement, when asked for (`--announce`): started on every
/// IPv4 interface that can multicast. None (and no multicast DNS)
/// without `--announce`, or for a listener on a loopback or IPv6
/// address, which would not be announced.
fn announce(
    o: &Options,
    server: &Server,
    handle: &DeviceHandle,
) -> Option<(AnywayEngine, Announcement)> {
    if !o.announce {
        return None;
    }
    if o.bind.is_loopback() || !o.bind.is_ipv4() {
        println!("not announced: {} is not announced by DNS-SD", o.bind);
        return None;
    }
    let engine = match AnywayEngine::start(Default::default()) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("virtual-amp: warning: not announced: cannot start multicast DNS: {e}");
            return None;
        }
    };
    let announcement = announce_server(&engine, server, handle, ServerAnnounceOptions::default());
    Some((engine, announcement))
}

/// Says the name the announcement holds each time it is won, and why it
/// ended if not by Ctrl-C.
async fn report(mut state: watch::Receiver<AnnouncementState>) {
    let mut said: Option<String> = None;
    loop {
        let s = state.borrow_and_update().clone();
        if s.live && s.instance != said {
            if let Some(name) = &s.instance {
                println!("announced as {name:?}");
            }
            said = s.instance.clone();
        }
        if s.stopped {
            match s.ended {
                Some(AnnouncementEnd::Closed) | None => {}
                Some(why) => eprintln!("virtual-amp: warning: no longer announced: {why:?}"),
            }
            return;
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

/// The control page's files for the web listener.
#[cfg(feature = "web")]
mod page {
    use anyway_control_net::web::File;
    use std::io::ErrorKind;
    use std::path::Path;
    use std::time::SystemTime;

    const HTML: &str = "text/html; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    const JS: &str = "text/javascript; charset=utf-8";
    const WASM: &str = "application/wasm";

    /// The page's files: the path served, the file's name in the page's
    /// directory, its type. Nothing else is ever read or served.
    pub const FILES: [(&str, &str, &str); 5] = [
        ("/index.html", "index.html", HTML),
        ("/page.css", "page.css", CSS),
        ("/page.mjs", "page.mjs", JS),
        ("/anyway_control_web.js", "anyway_control_web.js", JS),
        (
            "/anyway_control_web_bg.wasm",
            "anyway_control_web_bg.wasm",
            WASM,
        ),
    ];

    /// A file of the page larger than this is refused (the module is about
    /// 560 KB).
    const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

    /// Without `--page`: a page that says how to build the real one.
    pub static HELP: [File; 2] = [
        File::new(
            "/index.html",
            HTML,
            include_bytes!("virtual-amp-page/help.html"),
        ),
        File::new(
            "/page.css",
            CSS,
            include_bytes!("virtual-amp-page/page.css"),
        ),
    ];

    /// A file's bytes, and its modification time when the system has one.
    type Read = (&'static [u8], Option<SystemTime>);

    /// `path`'s bytes and its modification time (when the system has
    /// one), or `None` when it does not exist (only when `optional`).
    fn read(path: &Path, optional: bool) -> Result<Option<Read>, String> {
        let shown = path.display();
        let meta = match std::fs::metadata(path) {
            Err(e) if optional && e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {shown}: {e}")),
            Ok(meta) => meta,
        };
        if !meta.is_file() {
            return Err(format!("{shown} is not a file"));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(format!("{shown} is larger than {MAX_FILE_BYTES} bytes"));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read {shown}: {e}"))?;
        // Read once, served until the process ends.
        Ok(Some((
            Box::leak(bytes.into_boxed_slice()),
            meta.modified().ok(),
        )))
    }

    /// Whether `gz` is the gzip of a file of `plain_len` bytes, as far as
    /// it can tell without decompressing: the gzip magic, and the
    /// trailer's ISIZE (the last four bytes, little-endian: the length
    /// modulo 2^32) equal to `plain_len`.
    pub fn gzip_of(gz: &[u8], plain_len: usize) -> bool {
        // A header (10 bytes), an empty deflate stream (2), CRC and ISIZE (8).
        if gz.len() < 20 || gz[..2] != [0x1f, 0x8b] {
            return false;
        }
        let isize = u32::from_le_bytes([
            gz[gz.len() - 4],
            gz[gz.len() - 3],
            gz[gz.len() - 2],
            gz[gz.len() - 1],
        ]);
        // ISIZE is the length modulo 2^32 (the files are under 8 MiB).
        u64::from(isize) == plain_len as u64 % (1 << 32)
    }

    /// The page as loaded: its files, and a warning about any `.gz` left
    /// out.
    pub struct Loaded {
        pub files: &'static [File],
        pub warning: Option<String>,
    }

    /// The page in `dir`: each file of [`FILES`] (all needed), and its
    /// gzipped form when `dir` has it (`index.html.gz`), is not older than
    /// the file and records the file's length ([`gzip_of`]); a `.gz` that
    /// fails either is left out, named in the warning.
    pub fn load(dir: &Path) -> Result<Loaded, String> {
        let mut files = Vec::new();
        let mut stale = Vec::new();
        for (path, name, ty) in FILES {
            let Some((plain, plain_time)) = read(&dir.join(name), false)? else {
                return Err(format!("cannot read {}", dir.join(name).display()));
            };
            files.push(File::new(path, ty, plain));
            let gz_name = format!("{name}.gz");
            if let Some((gz, gz_time)) = read(&dir.join(&gz_name), true)? {
                // Times compared only when the system has both.
                let older = matches!((gz_time, plain_time), (Some(g), Some(p)) if g < p);
                if older || !gzip_of(gz, plain.len()) {
                    stale.push(gz_name);
                } else {
                    files.push(File::gzip(path, ty, gz));
                }
            }
        }
        let warning = (!stale.is_empty()).then(|| {
            format!(
                "not serving {} (older than its plain file, or not its gzip): the plain \
                 file is served instead; scripts/web-page.sh rebuilds them",
                stale.join(", ")
            )
        });
        Ok(Loaded {
            files: Box::leak(files.into_boxed_slice()),
            warning,
        })
    }
}

fn virtual_amp() -> (Device, Vec<Channel>) {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Anyway Audio".into();
    info.serial = "0001".into();
    info.name = "Virtual Amp".into();
    info.version = env!("CARGO_PKG_VERSION").into();
    let mut device = Device::new(info, Limits::default());
    let root = device.root();
    let mut channels = Vec::new();
    for role in ["Ch 1", "Ch 2"] {
        // Adding to a block of this device never fails.
        let block = device.add(root, role, Block::new()).expect("a new block");
        let gain = device
            .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .expect("a new gain");
        let mute = device
            .add(block, "Mute", Mute::new("Mute", false))
            .expect("a new mute");
        let level = device
            .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
            .expect("a new level sensor");
        channels.push(Channel { gain, mute, level });
    }
    (device, channels)
}

/// The level of channel `index` at `t` seconds: a slow sine plus the gain
/// in dB, or the bottom of the range when muted.
fn level(index: usize, t: f32, gain: f32, muted: bool) -> f32 {
    if muted {
        return -120.0;
    }
    let phase = 2.0 * PI * t / 4.0 + index as f32 * PI / 2.0;
    -18.0 + 12.0 * phase.sin() + gain
}

/// Updates every channel's level ten times a second, until the server
/// stops.
async fn meter(handle: DeviceHandle, channels: Vec<Channel>) {
    let start = Instant::now();
    let mut tick = interval(METER_PERIOD);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let t = start.elapsed().as_secs_f32();
        let channels = channels.clone();
        let running = handle
            .with(move |device| {
                for (index, c) in channels.iter().enumerate() {
                    let gain = device.with(c.gain, |g, _| g.get());
                    let muted = device.with(c.mute, |m, _| m.is_muted());
                    let reading = level(index, t, gain, muted);
                    device.with(c.level, |l, cx| l.set_reading(cx, reading));
                }
            })
            .await;
        if running.is_none() {
            return;
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let options = match options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("virtual-amp: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let (device, channels) = virtual_amp();
    let (server, handle) = match serve(device, &options).await {
        Ok(served) => served,
        Err(e) => {
            eprintln!("virtual-amp: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("listening on {}", server.local_addr().port());
    for bound in server.bound() {
        #[cfg(feature = "web")]
        if bound.kind == anyway_control_net::device::ListenerKind::WebSocket {
            println!("web listening on {}", bound.addr.port());
            match &options.page {
                Some(dir) => println!("control page from {}", dir.display()),
                None => {
                    println!("no --page: serving a page that says how to build the control page")
                }
            }
        }
        let _ = bound;
    }
    let announced = announce(&options, &server, &handle);
    if let Some((_, a)) = &announced {
        tokio::spawn(report(a.subscribe()));
    }
    let code = tokio::select! {
        result = server.run() => match result {
            Err(e) => {
                eprintln!("virtual-amp: stopped: {e}");
                ExitCode::FAILURE
            }
            Ok(()) => ExitCode::SUCCESS,
        },
        () = meter(handle, channels) => {
            eprintln!("virtual-amp: the server stopped");
            ExitCode::FAILURE
        }
        result = tokio::signal::ctrl_c() => match result {
            Err(e) => {
                eprintln!("virtual-amp: cannot wait for Ctrl-C: {e}");
                ExitCode::FAILURE
            }
            Ok(()) => {
                println!("stopped");
                ExitCode::SUCCESS
            }
        },
    };
    // The goodbyes, before the process ends: the announcement's thread
    // withdraws, then the last handle of the driver sends them (at most
    // 1.5 s).
    if let Some((engine, announcement)) = announced {
        let _ = tokio::task::spawn_blocking(move || {
            announcement.close();
            drop(engine);
        })
        .await;
    }
    code
}

/// The web listener as `main` starts it (the same `options` and `serve`),
/// on 127.0.0.1: the page's files with their types, the security headers,
/// gzip where the page directory has it, and nothing outside the list.
#[cfg(all(test, feature = "web"))]
mod tests {
    use super::*;
    use anyway_control_net::device::ListenerKind;
    use anyway_control_net::web::CONTENT_SECURITY_POLICY;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    const SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/virtual-amp-page");

    /// A page directory: the real index.html, page.css and page.mjs, a
    /// stand-in module and glue, gzipped forms of two files, and files
    /// that must never be served.
    fn page_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("virtual-amp-page-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for name in ["index.html", "page.css", "page.mjs"] {
            std::fs::copy(Path::new(SOURCE).join(name), dir.join(name)).unwrap();
        }
        std::fs::write(
            dir.join("anyway_control_web.js"),
            b"export default async function init() {}\n",
        )
        .unwrap();
        std::fs::write(dir.join("anyway_control_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
        for name in ["page.mjs", "anyway_control_web_bg.wasm"] {
            let plain = std::fs::read(dir.join(name)).unwrap();
            std::fs::write(dir.join(format!("{name}.gz")), gzip_stored(&plain)).unwrap();
        }
        std::fs::write(dir.join("secret.txt"), b"not served").unwrap();
        std::fs::write(dir.join("sub/index.html"), b"not served").unwrap();
        dir
    }

    /// `data` as a gzip file with one stored (uncompressed) deflate block:
    /// a real gzip, without a compressor.
    fn gzip_stored(data: &[u8]) -> Vec<u8> {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        let len = u16::try_from(data.len()).expect("a stored block holds 65535 bytes");
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff, 1];
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(data);
        out.extend_from_slice(&(!crc).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out
    }

    /// The trailer's length is checked, not the bytes: a stand-in that
    /// records the right length passes, one that does not, or is too
    /// short to be gzip, or lacks the magic, fails.
    #[test]
    fn a_gzip_records_the_plain_length() {
        let g = gzip_stored(b"hello, page");
        // The CRC-32 of the text (as zlib.crc32 gives it).
        assert_eq!(
            &g[g.len() - 8..g.len() - 4],
            &0x7252_7198u32.to_le_bytes()[..],
            "crc32"
        );
        assert!(page::gzip_of(&g, 11));
        assert!(!page::gzip_of(&g, 12));
        assert!(!page::gzip_of(&g[..19], 0));
        let mut no_magic = g.clone();
        no_magic[0] = 0;
        assert!(!page::gzip_of(&no_magic, 11));
    }

    /// A `.gz` older than its file, or of another length, is not served:
    /// the plain file is, and one warning names them.
    #[tokio::test]
    async fn a_stale_or_wrong_gzip_is_not_served() {
        let dir = page_dir("stale");
        // Another length: the gzip of an earlier page.mjs.
        std::fs::write(dir.join("page.mjs.gz"), gzip_stored(b"an older page.mjs")).unwrap();
        // Older: anyway_control_web.js.gz made, then the file changed after it.
        let js = std::fs::read(dir.join("anyway_control_web.js")).unwrap();
        std::fs::write(dir.join("anyway_control_web.js.gz"), gzip_stored(&js)).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(dir.join("anyway_control_web.js.gz"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let loaded = page::load(&dir).unwrap();
        let warning = loaded.warning.expect("a warning");
        assert_eq!(warning.lines().count(), 1, "{warning}");
        assert!(
            warning.contains("page.mjs.gz, anyway_control_web.js.gz"),
            "{warning}"
        );
        assert!(!warning.contains("wasm"), "{warning}");
        let gz: Vec<&str> = loaded
            .files
            .iter()
            .filter(|f| f.gzip)
            .map(|f| f.path)
            .collect();
        assert_eq!(gz, ["/anyway_control_web_bg.wasm"]);
        let d = dir.to_str().unwrap();
        let o = args(&[
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--web",
            "127.0.0.1:0",
            "--page",
            d,
        ]);
        let web = start(&o).await;
        for name in ["page.mjs", "anyway_control_web.js"] {
            let plain = std::fs::read(dir.join(name)).unwrap();
            let (status, head, body) =
                get(web, "GET", &format!("/{name}"), "Accept-Encoding: gzip\r\n").await;
            assert_eq!(status, "HTTP/1.1 200 OK");
            let ty = "text/javascript; charset=utf-8";
            assert_file(&head, &body, ty, &plain, false, false);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn args(list: &[&str]) -> Options {
        options(list.iter().map(|s| s.to_string())).unwrap()
    }

    /// Starts the server as `main` does; the web listener's address.
    async fn start(o: &Options) -> SocketAddr {
        let (server, _handle) = serve(virtual_amp().0, o).await.unwrap();
        let web = server
            .bound()
            .iter()
            .find(|b| b.kind == ListenerKind::WebSocket)
            .expect("a web listener")
            .addr;
        assert!(web.ip().is_loopback());
        tokio::spawn(server.run());
        web
    }

    /// One request; the status line, the header lines and the body.
    async fn get(
        addr: SocketAddr,
        method: &str,
        path: &str,
        extra: &str,
    ) -> (String, Vec<String>, Vec<u8>) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut all = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut all))
            .await
            .expect("an answer in time")
            .unwrap();
        let end = all
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("a whole head");
        let head = String::from_utf8(all[..end].to_vec()).unwrap();
        let mut lines = head.split("\r\n").map(str::to_string);
        let status = lines.next().unwrap();
        (status, lines.collect(), all[end + 4..].to_vec())
    }

    /// The header lines every file is served with, beside its type,
    /// length and encoding: unchanged from the library's.
    fn security_headers() -> Vec<String> {
        vec![
            format!("Content-Security-Policy: {CONTENT_SECURITY_POLICY}"),
            "Cache-Control: no-cache".into(),
            "X-Content-Type-Options: nosniff".into(),
            "Referrer-Policy: no-referrer".into(),
            "Cross-Origin-Resource-Policy: same-origin".into(),
            "Connection: close".into(),
        ]
    }

    fn assert_file(head: &[String], body: &[u8], ty: &str, want: &[u8], gzip: bool, vary: bool) {
        let mut expected = vec![format!("Content-Type: {ty}")];
        if gzip {
            expected.push("Content-Encoding: gzip".into());
        }
        if vary {
            expected.push("Vary: Accept-Encoding".into());
        }
        expected.push(security_headers()[0].clone());
        expected.push(format!("Content-Length: {}", want.len()));
        expected.extend(security_headers().into_iter().skip(1));
        // First, the tag of the bytes sent: their length, then a hash.
        let tag = format!("ETag: \"{:x}-", want.len());
        assert!(
            head[0].starts_with(&tag) && head[0].len() == tag.len() + 17,
            "{}",
            head[0]
        );
        assert_eq!(&head[1..], expected.as_slice());
        assert_eq!(body, want);
    }

    #[tokio::test]
    async fn serves_the_page_and_nothing_else() {
        let dir = page_dir("serve");
        let d = dir.to_str().unwrap();
        let o = args(&[
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--web",
            "127.0.0.1:0",
            "--page",
            d,
        ]);
        let web = start(&o).await;
        let gzipped = ["page.mjs", "anyway_control_web_bg.wasm"];
        for (path, name, ty) in page::FILES {
            let plain = std::fs::read(dir.join(name)).unwrap();
            let has_gz = gzipped.contains(&name);
            let (status, head, body) = get(web, "GET", path, "").await;
            assert_eq!(status, "HTTP/1.1 200 OK", "{path}");
            assert_file(&head, &body, ty, &plain, false, has_gz);
            // gzip where the directory has it; the plain file elsewhere.
            let (status, head, body) = get(web, "GET", path, "Accept-Encoding: gzip, br\r\n").await;
            assert_eq!(status, "HTTP/1.1 200 OK", "{path}");
            if has_gz {
                let gz = std::fs::read(dir.join(format!("{name}.gz"))).unwrap();
                assert_file(&head, &body, ty, &gz, true, true);
            } else {
                assert_file(&head, &body, ty, &plain, false, false);
            }
            let (status, head, body) = get(web, "HEAD", path, "").await;
            assert_eq!(status, "HTTP/1.1 200 OK", "{path}");
            assert!(head.contains(&format!("Content-Length: {}", plain.len())));
            assert!(body.is_empty());
        }
        let (status, head, body) = get(web, "GET", "/", "").await;
        assert_eq!(status, "HTTP/1.1 200 OK");
        assert_file(
            &head,
            &body,
            "text/html; charset=utf-8",
            &std::fs::read(dir.join("index.html")).unwrap(),
            false,
            false,
        );
        // The types the browser needs: a module script, the WebAssembly.
        assert!(page::FILES.contains(&("/page.mjs", "page.mjs", "text/javascript; charset=utf-8")));
        assert!(page::FILES.contains(&(
            "/anyway_control_web_bg.wasm",
            "anyway_control_web_bg.wasm",
            "application/wasm"
        )));
        for path in [
            "/secret.txt",
            "/sub/index.html",
            "/page.mjs.gz",
            "/anyway_control_web_bg.wasm.gz",
            "/../Cargo.toml",
            "/%2e%2e/Cargo.toml",
            "/./index.html",
            "//index.html",
            "/index.html/",
            "/INDEX.HTML",
            "/help.html",
            "/virtual-amp.rs",
            "/favicon.ico",
        ] {
            let (status, _, _) = get(web, "GET", path, "").await;
            assert_eq!(status, "HTTP/1.1 404 Not Found", "{path}");
        }
        let (status, _, _) = get(web, "POST", "/index.html", "Content-Length: 0\r\n").await;
        assert_eq!(status, "HTTP/1.1 405 Method Not Allowed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn without_a_page_it_says_how_to_build_one() {
        let o = args(&["--bind", "127.0.0.1", "--port", "0", "--web", "127.0.0.1:0"]);
        let web = start(&o).await;
        let (status, head, body) = get(web, "GET", "/", "").await;
        assert_eq!(status, "HTTP/1.1 200 OK");
        let help = std::fs::read(Path::new(SOURCE).join("help.html")).unwrap();
        assert_file(
            &head,
            &body,
            "text/html; charset=utf-8",
            &help,
            false,
            false,
        );
        assert!(String::from_utf8(body)
            .unwrap()
            .contains("scripts/web-page.sh"));
        let css = std::fs::read(Path::new(SOURCE).join("page.css")).unwrap();
        let (status, head, body) = get(web, "GET", "/page.css", "").await;
        assert_eq!(status, "HTTP/1.1 200 OK");
        assert_file(&head, &body, "text/css; charset=utf-8", &css, false, false);
        for path in [
            "/page.mjs",
            "/anyway_control_web.js",
            "/anyway_control_web_bg.wasm",
            "/help.html",
        ] {
            let (status, _, _) = get(web, "GET", path, "").await;
            assert_eq!(status, "HTTP/1.1 404 Not Found", "{path}");
        }
    }

    #[tokio::test]
    async fn a_page_directory_missing_a_file_is_refused() {
        let dir = page_dir("missing");
        std::fs::remove_file(dir.join("anyway_control_web_bg.wasm")).unwrap();
        let d = dir.to_str().unwrap();
        let o = args(&[
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--web",
            "127.0.0.1:0",
            "--page",
            d,
        ]);
        let Err(e) = serve(virtual_amp().0, &o).await else {
            panic!("served without the module");
        };
        assert!(e.contains("anyway_control_web_bg.wasm"), "{e}");
        // A directory where a file should be.
        std::fs::create_dir(dir.join("anyway_control_web_bg.wasm")).unwrap();
        let Err(e) = serve(virtual_amp().0, &o).await else {
            panic!("served with a directory for the module");
        };
        assert!(e.contains("is not a file"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_needs_web() {
        let e = options(["--page", "x"].iter().map(|s| s.to_string()))
            .err()
            .unwrap();
        assert_eq!(e, "--page needs --web");
        let e = options(["--bogus\u{1b}[2J"].iter().map(|s| s.to_string()))
            .err()
            .unwrap();
        assert!(!e.contains('\u{1b}'), "{e}");
    }

    /// Announced only with --announce, and never from a loopback
    /// listener. Neither case starts multicast DNS: `announce` returns
    /// before it. (No test here starts a real driver.)
    #[tokio::test]
    async fn announces_only_when_asked_and_never_from_loopback() {
        let args = |list: &[&str]| options(list.iter().map(|s| s.to_string())).unwrap();
        assert!(!args(&[]).announce, "announcing must be off by default");
        assert!(!args(&["--port", "0", "--web", "127.0.0.1:0"]).announce);
        let (device, _) = virtual_amp();
        let o = args(&["--bind", "127.0.0.1", "--port", "0"]);
        let (server, handle) = serve(device, &o).await.unwrap();
        assert!(announce(&o, &server, &handle).is_none());
        let o = args(&["--announce", "--bind", "127.0.0.1", "--port", "0"]);
        assert!(o.announce);
        assert!(announce(&o, &server, &handle).is_none());
    }
}
