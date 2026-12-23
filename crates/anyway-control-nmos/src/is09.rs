// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-09 v1.0 system parameters: the System API's `/global` resource,
//! served ([`handle`]) and read ([`Reader`]), and what a node takes from
//! it.
//!
//! Nothing here changes a clock. The PTP domain is reported when it
//! differs from the node's own; applying it is never automatic. A System
//! API found on the network has proved nothing about who runs it, so what
//! it says is never put over what a person has set.

use core::time::Duration;

use serde::{Deserialize, Serialize};

use crate::api::{guarded, list, method_not_allowed, segments, Cors, HttpResponse, Request};
use crate::id::Uuid;
use crate::is04::ResourceCore;
use crate::is05::NmosError;
use crate::json_memory::check_body;
use crate::registration::first_of_each;
use crate::tai::Version;

/// The System API version read.
pub const API_VERSION: &str = "v1.0";

/// The DNS-SD service type of a System API ("Discovery").
pub const SERVICE_TYPE: &str = "_nmos-system._tcp";

/// The path of the global resource.
pub const GLOBAL_PATH: &str = "/x-nmos/system/v1.0/global";

/// The longest `/global` answer to read.
pub const MAX_GLOBAL_BYTES: usize = 64 * 1024;

/// The heartbeat interval when no System API is found (IS-04's default
/// and IS-09's `default`).
pub const DEFAULT_HEARTBEAT_INTERVAL: u32 = 5;

/// `is04` of the global resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Is04Params {
    /// Seconds between heartbeats to the Registration API, 1 to 1000.
    pub heartbeat_interval: u32,
}

/// `ptp` of the global resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtpParams {
    /// Announce intervals before an Announce timeout, 2 to 10.
    pub announce_receipt_timeout: u8,
    /// The system's PTP domain, 0 to 127.
    pub domain_number: u8,
}

/// `syslog` or `syslogv2` of the global resource.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyslogParams {
    /// The server's host name or address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Its port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// The System API's global configuration resource (`global.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Global {
    /// The common keys: `id` and `version` identify the system and its
    /// configuration's age.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// IS-04 parameters.
    pub is04: Is04Params,
    /// PTP parameters.
    pub ptp: PtpParams,
    /// A syslog v2 (TLS) server, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syslogv2: Option<SyslogParams>,
    /// A syslog v1 (UDP) server, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syslog: Option<SyslogParams>,
}

/// A global resource out of the schema's bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlobalError {
    /// `heartbeat_interval` outside 1 to 1000.
    HeartbeatInterval(u32),
    /// `announce_receipt_timeout` outside 2 to 10.
    AnnounceReceiptTimeout(u8),
    /// `domain_number` above 127.
    DomainNumber(u8),
    /// A syslog port of 0.
    SyslogPort,
}

impl core::fmt::Display for GlobalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GlobalError::HeartbeatInterval(v) => {
                write!(f, "heartbeat_interval {v} is outside 1 to 1000")
            }
            GlobalError::AnnounceReceiptTimeout(v) => {
                write!(f, "announce_receipt_timeout {v} is outside 2 to 10")
            }
            GlobalError::DomainNumber(v) => write!(f, "domain_number {v} is above 127"),
            GlobalError::SyslogPort => f.write_str("a syslog port of 0"),
        }
    }
}

impl std::error::Error for GlobalError {}

impl Global {
    /// Reads a `/global` body of at most [`MAX_GLOBAL_BYTES`] and checks the
    /// schema's bounds.
    pub fn from_json(body: &[u8]) -> Result<Global, String> {
        if body.len() > MAX_GLOBAL_BYTES {
            return Err(format!("longer than {MAX_GLOBAL_BYTES} bytes"));
        }
        check_body(body).map_err(|e| e.error)?;
        let g: Global = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        g.check().map_err(|e| e.to_string())?;
        Ok(g)
    }

    /// The schema's bounds, which the types alone do not hold.
    pub fn check(&self) -> Result<(), GlobalError> {
        if !(1..=1000).contains(&self.is04.heartbeat_interval) {
            return Err(GlobalError::HeartbeatInterval(self.is04.heartbeat_interval));
        }
        if !(2..=10).contains(&self.ptp.announce_receipt_timeout) {
            return Err(GlobalError::AnnounceReceiptTimeout(
                self.ptp.announce_receipt_timeout,
            ));
        }
        if self.ptp.domain_number > 127 {
            return Err(GlobalError::DomainNumber(self.ptp.domain_number));
        }
        for s in [&self.syslog, &self.syslogv2].into_iter().flatten() {
            if s.port == Some(0) {
                return Err(GlobalError::SyslogPort);
            }
        }
        Ok(())
    }

    /// The heartbeat interval to use, up to 1000 s as the system says it. A
    /// registry that keeps a Node for less forgets it in between:
    /// [`Registrar`](crate::registration::Registrar) then goes back to 5 s.
    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.is04.heartbeat_interval))
    }

    /// The system's identity, to store and compare at the next start.
    pub fn system(&self) -> SystemIdentity {
        SystemIdentity {
            id: self.core.id,
            version: self.core.version,
        }
    }

    /// The system's PTP domain when it is not `ours`: a report for the
    /// history, never a change.
    pub fn domain_mismatch(&self, ours: u8) -> Option<DomainMismatch> {
        (self.ptp.domain_number != ours).then_some(DomainMismatch {
            system: self.ptp.domain_number,
            ours,
        })
    }
}

/// The system's PTP domain differs from the node's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainMismatch {
    /// The system's domain.
    pub system: u8,
    /// The node's domain.
    pub ours: u8,
}

/// Which system a node was configured in: the global resource's `id` and
/// `version`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemIdentity {
    /// The system's ID.
    pub id: Uuid,
    /// The time of its configuration's last change.
    pub version: Version,
}

/// How the system found at start compares with the one stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemChange {
    /// Nothing stored: the first system this node has seen.
    First,
    /// The same system, the same configuration.
    Same,
    /// The same system, a newer configuration.
    Updated,
    /// The same system, an older configuration (the system's own clock
    /// or a restore; reported, treated as the same system).
    Older,
    /// Another system: the node was moved, or someone else answers. To be
    /// said, and nothing held or changed for it.
    Other,
}

impl SystemChange {
    /// Compares the system found with the one stored.
    pub fn compare(stored: Option<SystemIdentity>, found: SystemIdentity) -> SystemChange {
        match stored {
            None => SystemChange::First,
            Some(s) if s.id != found.id => SystemChange::Other,
            Some(s) if found.version > s.version => SystemChange::Updated,
            Some(s) if found.version < s.version => SystemChange::Older,
            Some(_) => SystemChange::Same,
        }
    }
}

/// Answers one request to the System API (`/x-nmos/system...`), which is
/// read only: `global`, as it is.
pub fn handle(
    req: &Request<'_>,
    global: &Global,
    cors: &Cors,
    host_names: &[String],
) -> HttpResponse {
    guarded(req, cors, host_names, |path| {
        let seg = segments(path).unwrap_or_default();
        route(
            req,
            seg.get(2..).unwrap_or_default(),
            seg.get(..2),
            global,
            cors,
        )
    })
}

fn route(
    req: &Request<'_>,
    rest: &[&str],
    base: Option<&[&str]>,
    global: &Global,
    cors: &Cors,
) -> HttpResponse {
    const READ: &[&str] = &["GET", "HEAD", "OPTIONS"];
    let get = match (base, rest) {
        (Some(["x-nmos", "system"]), []) => list(&["v1.0/"]),
        (Some(["x-nmos", "system"]), [API_VERSION]) => list(&["global/"]),
        (Some(["x-nmos", "system"]), [API_VERSION, "global"]) => HttpResponse::json(200, global),
        _ => return HttpResponse::error(&NmosError::not_found("no such path")),
    };
    match req.method {
        "OPTIONS" => cors.preflight(req.origin, READ),
        "GET" | "HEAD" => get,
        _ => method_not_allowed(READ),
    }
}

/// A System API found by DNS-SD, as its TXT records describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct System {
    /// The caller's name for it (the DNS-SD instance).
    pub name: String,
    /// TXT `pri`: lower is preferred.
    pub pri: u32,
}

impl System {
    /// Reads the TXT records of "Discovery: Operation": `api_proto`,
    /// `api_ver` and `pri`. `None` for one this crate cannot read (not
    /// v1.0, HTTPS, or asking for authorization), one with a record
    /// missing, and, unless `development`, one of priority 100 or more. Of
    /// a key given twice the first counts (RFC 6763 section 6.4).
    pub fn from_txt<'a>(
        name: impl Into<String>,
        txt: impl IntoIterator<Item = (&'a str, &'a str)>,
        development: bool,
    ) -> Option<System> {
        let txt = first_of_each(txt);
        let pri: u32 = txt.get("pri")?.trim().parse().ok()?;
        let version = txt
            .get("api_ver")?
            .split(',')
            .any(|v| v.trim() == API_VERSION);
        let plain = *txt.get("api_proto")? == "http" && txt.get("api_auth") != Some(&"true");
        (version && plain && (pri < 100 || development)).then(|| System {
            name: name.into(),
            pri,
        })
    }
}

/// The start-up read of "Behaviour: Node Start-Up", with no I/O: the best
/// System API is asked for `/global`, the next one if it fails, and all of
/// them again after a wait that doubles. Once one has answered, nothing
/// more is asked until the program starts again.
#[derive(Debug, Default)]
pub struct Reader {
    systems: Vec<System>,
    tried: Vec<String>,
    asking: Option<String>,
    again: Option<Duration>,
    wait: Duration,
    seed: u64,
    done: bool,
}

/// The first wait after every System API failed.
pub const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest.
pub const RETRY_MAX: Duration = Duration::from_secs(64);

impl Reader {
    /// One that knows no System API yet. `seed` chooses among those of one
    /// priority.
    pub fn new(seed: u64) -> Reader {
        Reader {
            wait: RETRY_FIRST,
            seed,
            ..Reader::default()
        }
    }

    /// The System APIs found now.
    pub fn set_systems(&mut self, systems: Vec<System>) {
        self.systems = systems;
    }

    /// The System API to ask for [`GLOBAL_PATH`] at monotonic time `now`,
    /// if one is due. Answer with [`answer`](Self::answer) before asking
    /// again.
    pub fn poll(&mut self, now: Duration) -> Option<String> {
        if self.done || self.asking.is_some() || self.again.is_some_and(|t| now < t) {
            return None;
        }
        self.again = None;
        if !self.systems.is_empty() && self.round_over(now) {
            // The last one left to ask was withdrawn before it was asked.
            return None;
        }
        let left = |s: &&System| !self.tried.contains(&s.name);
        let best = self.systems.iter().filter(left).map(|s| s.pri).min()?;
        let same: Vec<&System> = self
            .systems
            .iter()
            .filter(left)
            .filter(|s| s.pri == best)
            .collect();
        let pick = same[(self.seed % same.len() as u64) as usize].name.clone();
        self.asking = Some(pick.clone());
        Some(pick)
    }

    /// What came of the call [`poll`](Self::poll) asked for: the resource
    /// was read, or not.
    pub fn answer(&mut self, now: Duration, read: bool) {
        let Some(asked) = self.asking.take() else {
            return;
        };
        if read {
            self.done = true;
            return;
        }
        self.tried.push(asked);
        self.round_over(now);
    }

    /// Whether every System API found has been asked: all of them are again,
    /// after the wait.
    fn round_over(&mut self, now: Duration) -> bool {
        let over = self.systems.iter().all(|s| self.tried.contains(&s.name));
        if over {
            self.tried.clear();
            self.again = Some(now + self.wait);
            self.wait = (self.wait * 2).min(RETRY_MAX);
        }
        over
    }

    /// Whether the resource has been read.
    pub fn is_done(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(hb: u32, art: u8, dom: u8) -> Global {
        Global {
            core: ResourceCore::new(
                Uuid::new_v4([1; 16]),
                Version::new(10, 0).unwrap(),
                "System",
            ),
            is04: Is04Params {
                heartbeat_interval: hb,
            },
            ptp: PtpParams {
                announce_receipt_timeout: art,
                domain_number: dom,
            },
            syslogv2: None,
            syslog: None,
        }
    }

    #[test]
    fn bounds() {
        assert!(global(5, 3, 0).check().is_ok());
        assert!(global(1000, 10, 127).check().is_ok());
        assert_eq!(
            global(0, 3, 0).check(),
            Err(GlobalError::HeartbeatInterval(0))
        );
        assert_eq!(
            global(1001, 3, 0).check(),
            Err(GlobalError::HeartbeatInterval(1001))
        );
        assert_eq!(
            global(5, 1, 0).check(),
            Err(GlobalError::AnnounceReceiptTimeout(1))
        );
        assert_eq!(
            global(5, 11, 0).check(),
            Err(GlobalError::AnnounceReceiptTimeout(11))
        );
        assert_eq!(
            global(5, 3, 128).check(),
            Err(GlobalError::DomainNumber(128))
        );
        let mut g = global(5, 3, 0);
        g.syslog = Some(SyslogParams {
            hostname: None,
            port: Some(0),
        });
        assert_eq!(g.check(), Err(GlobalError::SyslogPort));
        assert!(Global::from_json(br#"{"id":"x"}"#).is_err());
    }

    #[test]
    fn domain_is_reported_not_applied() {
        let g = global(8, 3, 127);
        assert_eq!(g.heartbeat_interval(), Duration::from_secs(8));
        assert_eq!(g.domain_mismatch(127), None);
        assert_eq!(
            g.domain_mismatch(0),
            Some(DomainMismatch {
                system: 127,
                ours: 0
            })
        );
    }

    #[test]
    fn system_changes() {
        let a = SystemIdentity {
            id: Uuid::new_v4([1; 16]),
            version: Version::new(10, 0).unwrap(),
        };
        let newer = SystemIdentity {
            version: Version::new(11, 0).unwrap(),
            ..a
        };
        let older = SystemIdentity {
            version: Version::new(9, 0).unwrap(),
            ..a
        };
        let other = SystemIdentity {
            id: Uuid::new_v4([2; 16]),
            ..a
        };
        assert_eq!(SystemChange::compare(None, a), SystemChange::First);
        assert_eq!(SystemChange::compare(Some(a), a), SystemChange::Same);
        assert_eq!(SystemChange::compare(Some(a), newer), SystemChange::Updated);
        assert_eq!(SystemChange::compare(Some(a), older), SystemChange::Older);
        assert_eq!(SystemChange::compare(Some(a), other), SystemChange::Other);
    }

    fn named(name: &str, pri: u32) -> System {
        System {
            name: name.into(),
            pri,
        }
    }

    #[test]
    fn txt_records() {
        let txt = |proto, ver, pri| [("api_proto", proto), ("api_ver", ver), ("pri", pri)];
        let read = |t: [(&'static str, &'static str); 3], dev| System::from_txt("s", t, dev);
        assert_eq!(
            read(txt("http", "v1.0,v2.0", "7"), false),
            Some(named("s", 7))
        );
        assert_eq!(read(txt("https", "v1.0", "7"), false), None);
        assert_eq!(read(txt("http", "v1.1", "7"), false), None);
        assert_eq!(read(txt("http", "v1.0", "x"), false), None);
        assert_eq!(read(txt("http", "v1.0", "100"), false), None);
        assert!(read(txt("http", "v1.0", "100"), true).is_some());
        assert_eq!(System::from_txt("s", [("pri", "1")], false), None);
        let twice = txt("http", "v1.0", "7").into_iter().chain([("pri", "3")]);
        assert_eq!(System::from_txt("s", twice, false), Some(named("s", 7)));
        let auth = txt("http", "v1.0", "7")
            .into_iter()
            .chain([("api_auth", "true")]);
        assert_eq!(System::from_txt("s", auth, false), None);
    }

    #[test]
    fn the_best_is_asked_then_the_next_then_all_again_later() {
        let s = Duration::from_secs;
        let mut r = Reader::new(0);
        assert_eq!(r.poll(s(0)), None, "none found");
        r.set_systems(vec![named("b", 20), named("a", 10)]);
        assert_eq!(r.poll(s(0)).as_deref(), Some("a"));
        assert_eq!(r.poll(s(0)), None, "one call at a time");
        r.answer(s(0), false);
        assert_eq!(r.poll(s(0)).as_deref(), Some("b"));
        r.answer(s(1), false);
        assert_eq!(r.poll(s(1)), None);
        assert_eq!(r.poll(s(2)).as_deref(), Some("a"));
        r.answer(s(2), false);
        assert_eq!(r.poll(s(2)).as_deref(), Some("b"));
        r.answer(s(2), false);
        assert_eq!(r.poll(s(3)), None, "the wait doubles");
        assert_eq!(r.poll(s(4)).as_deref(), Some("a"));
        r.answer(s(4), true);
        assert!(r.is_done());
        assert_eq!(r.poll(s(1000)), None, "read once");
    }

    #[test]
    fn one_withdrawn_before_it_was_asked_does_not_end_the_asking() {
        let s = Duration::from_secs;
        let mut r = Reader::new(0);
        r.set_systems(vec![named("a", 10), named("b", 20)]);
        assert_eq!(r.poll(s(0)).as_deref(), Some("a"));
        r.answer(s(0), false);
        r.set_systems(vec![named("a", 10)]);
        assert_eq!(r.poll(s(0)), None, "after a wait, as when all have failed");
        assert_eq!(r.poll(s(1)).as_deref(), Some("a"));
        r.answer(s(1), false);
        // All gone, and one back later.
        r.set_systems(Vec::new());
        assert_eq!(r.poll(s(60)), None);
        r.set_systems(vec![named("a", 10)]);
        assert_eq!(r.poll(s(120)).as_deref(), Some("a"));
        r.answer(s(120), true);
        assert!(r.is_done());
    }

    #[test]
    fn a_hostile_answer_is_refused_before_it_is_read() {
        let long = format!("{{\"x\":\"{}\"}}", "a".repeat(MAX_GLOBAL_BYTES));
        assert!(Global::from_json(long.as_bytes())
            .unwrap_err()
            .contains("longer"));
    }

    #[test]
    fn the_system_api() {
        let g = global(8, 3, 127);
        let ask = |method, path| {
            let req = Request::new(method, path).with_host("192.0.2.1");
            handle(&req, &g, &Cors::default(), &[])
        };
        let body = |path| String::from_utf8(ask("GET", path).body).unwrap();
        assert_eq!(body("/x-nmos/system/"), r#"["v1.0/"]"#);
        assert_eq!(body("/x-nmos/system/v1.0"), r#"["global/"]"#);
        assert_eq!(
            Global::from_json(body(GLOBAL_PATH).as_bytes()),
            Ok(g.clone())
        );
        for gone in [
            "/",
            "/x-nmos",
            "/x-nmos/system/v1.1/",
            "/x-nmos/system/v1.0/x",
        ] {
            assert_eq!(ask("GET", gone).status, 404, "{gone}");
        }
        assert_eq!(ask("OPTIONS", GLOBAL_PATH).status, 200);
        let put = Request::new("PUT", GLOBAL_PATH)
            .with_host("192.0.2.1")
            .with_json(b"{}");
        assert_eq!(handle(&put, &g, &Cors::default(), &[]).status, 405);
    }
}
