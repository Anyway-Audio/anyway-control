// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Node API (IS-04 v1.3) and the Connection API (IS-05 v1.1 and v1.2)
//! as a request handler with no I/O: a request in, a response out.
//!
//! The caller owns the listener, the peer and Host checks and the bounds
//! on requests; it parses each HTTP request into a [`Request`] and writes
//! the [`HttpResponse`] back. The handler holds the IS-04 resources, each
//! Sender's and Receiver's [`Connection`] and what each last activated;
//! it asks the caller, through [`Face`], to check and carry out changes.
//!
//! Paths (IS-04 "APIs", "URLs: Approach to Trailing Slashes"): every
//! resource answers with or without a trailing slash, for every method,
//! so no request is redirected (`GET` and `HEAD` MUST work both ways; a
//! `301` is only allowed, and other methods SHOULD NOT get a `3xx`). The
//! query string is ignored (the Node API has no query parameters). A path
//! that does not exist answers 404, a method a path does not have 405 with
//! `Allow`. No 409 arises: every resource is served at every version this
//! handler serves.
//!
//! CORS (IS-04 "APIs: Server Side Implementation Notes"; design: listed
//! origins only): a response carries `Access-Control-Allow-Origin` only
//! when the request's `Origin` is allowed by the [`Cors`] policy. A
//! preflight (`OPTIONS`) from an origin that is not allowed answers 403;
//! one with no `Origin` answers 200 with `Allow`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::guard;
use crate::id::Uuid;
use crate::is04::{
    self, Device, Flow, Node, Receiver, ReceiverSubscription, Registration, Sender,
    SenderSubscription, Source,
};
use crate::is05::{
    parse_bulk, ActivationMode, ActivationResponse, ApiVersion, BulkItem, Connection, IpOrAuto,
    NmosError, Pending, ReceiverLeg, ReceiverPatch, ReceiverStaged, Response, SenderPatch,
    SenderStaged, Staging, TransportFile,
};
use crate::tai::TaiTime;

/// The IS-05 transport type URN base of every Sender and Receiver here.
pub const TRANSPORT_TYPE: &str = "urn:x-nmos:transport:rtp";

const NODE_BASE: &[&str] = &[
    "self/",
    "sources/",
    "flows/",
    "devices/",
    "senders/",
    "receivers/",
];
const SENDER_BASE: &[&str] = &[
    "constraints/",
    "staged/",
    "active/",
    "transportfile/",
    "transporttype/",
];
const RECEIVER_BASE: &[&str] = &["constraints/", "staged/", "active/", "transporttype/"];
const READ: &[&str] = &["GET", "HEAD", "OPTIONS"];

/// One HTTP request, as the caller's parser read it.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Request<'a> {
    /// The method, as sent (`GET`, `PATCH`...). Compared exactly, as HTTP
    /// methods are case-sensitive.
    pub method: &'a str,
    /// The request target: the path, with any query string.
    pub target: &'a str,
    /// The `Origin` header, if any.
    pub origin: Option<&'a str>,
    /// The `Access-Control-Request-Headers` header of a preflight, if any.
    /// Not echoed: a preflight is told [`guard::ALLOWED_REQUEST_HEADERS`].
    pub request_headers: Option<&'a str>,
    /// The body (empty if none).
    pub body: &'a [u8],
    /// The `Host` header, if any. A request that can change state is
    /// refused without one, and any request with one this server does not
    /// answer to ([`guard`]).
    pub host: Option<&'a str>,
    /// The `Content-Type` header, if any. A `POST`, `PATCH` or `PUT` is
    /// refused unless it is `application/json` ([`guard`]).
    pub content_type: Option<&'a str>,
}

impl<'a> Request<'a> {
    /// A request with no `Origin` and no body.
    pub fn new(method: &'a str, target: &'a str) -> Request<'a> {
        Request {
            method,
            target,
            origin: None,
            request_headers: None,
            body: b"",
            host: None,
            content_type: None,
        }
    }

    /// With a JSON body: the body, and `Content-Type: application/json`.
    pub fn with_json(mut self, body: &'a [u8]) -> Request<'a> {
        self.body = body;
        self.content_type = Some("application/json");
        self
    }

    /// With a `Host` header.
    pub fn with_host(mut self, host: &'a str) -> Request<'a> {
        self.host = Some(host);
        self
    }

    /// With a `Content-Type` header.
    pub fn with_content_type(mut self, content_type: &'a str) -> Request<'a> {
        self.content_type = Some(content_type);
        self
    }

    /// With a body.
    pub fn with_body(mut self, body: &'a [u8]) -> Request<'a> {
        self.body = body;
        self
    }

    /// With an `Origin` header.
    pub fn with_origin(mut self, origin: &'a str) -> Request<'a> {
        self.origin = Some(origin);
        self
    }
}

/// One HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    /// The status code.
    pub status: u16,
    /// The headers, other than `Content-Length` (the caller's, from the
    /// body) and the connection headers.
    pub headers: Vec<(&'static str, String)>,
    /// The body. For `HEAD` it is the body a `GET` would have: send its
    /// `Content-Length` and not the body itself (see
    /// [`send_body`](Self::send_body)).
    pub body: Vec<u8>,
    /// False for a `HEAD` request.
    pub send_body: bool,
}

impl HttpResponse {
    pub(crate) fn new(status: u16) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            send_body: true,
        }
    }

    pub(crate) fn json<T: Serialize + ?Sized>(status: u16, value: &T) -> HttpResponse {
        let mut r = HttpResponse::new(status);
        match serde_json::to_vec(value) {
            Ok(body) => {
                r.headers.push(("Content-Type", "application/json".into()));
                r.body = body;
                r
            }
            Err(e) => HttpResponse::error(
                &NmosError::internal("could not write the answer").with_debug(e.to_string()),
            ),
        }
    }

    pub(crate) fn error(e: &NmosError) -> HttpResponse {
        let mut r = HttpResponse::new(e.code);
        r.headers.push(("Content-Type", "application/json".into()));
        r.body = serde_json::to_vec(e).unwrap_or_default();
        r
    }

    /// A header's value, by name (ASCII case ignored).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Which `Origin`s (browser pages) may use the API: read its answers, and
/// change things through it. A request with no `Origin` (a controller that
/// is not a browser) is not affected. See [`guard`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cors {
    /// These origins only (compared with ASCII case ignored). Empty, the
    /// default: no browser page may read the API (controllers that are
    /// not browsers send no `Origin` and are not affected).
    Listed(Vec<String>),
    /// Any origin (`Access-Control-Allow-Origin: *`): IS-04's relaxed
    /// development setting, "possibly not suitable for production". An
    /// explicit opt-in. **Any page of any site may also change things**
    /// (after the preflight this policy answers): for a test bench only.
    Any,
    /// Any origin may read (`Access-Control-Allow-Origin: *` on answers to
    /// `GET` and `HEAD`), and only these origins may change anything. What
    /// the specifications' CORS notes ask for, without opening writes to
    /// every site.
    AnyRead(Vec<String>),
}

impl Default for Cors {
    fn default() -> Cors {
        Cors::Listed(Vec::new())
    }
}

impl Cors {
    fn listed(list: &[String], origin: &str) -> bool {
        list.iter().any(|o| o.eq_ignore_ascii_case(origin))
    }

    /// Whether a page of this origin may change things (send any method
    /// but `GET`, `HEAD` and `OPTIONS`).
    pub fn allows_write(&self, origin: &str) -> bool {
        match self {
            Cors::Any => true,
            Cors::Listed(list) | Cors::AnyRead(list) => Cors::listed(list, origin),
        }
    }

    /// The `Access-Control-Allow-Origin` for an answer to `method` asked
    /// from `origin`, if the origin may have one.
    pub(crate) fn allows(&self, origin: &str, method: &str) -> Option<String> {
        match self {
            Cors::Any => Some("*".into()),
            Cors::Listed(list) => Cors::listed(list, origin).then(|| origin.to_string()),
            Cors::AnyRead(list) => {
                if Cors::listed(list, origin) {
                    Some(origin.to_string())
                } else {
                    (!guard::changes_state(method)).then(|| "*".into())
                }
            }
        }
    }

    /// The answer to a preflight (`OPTIONS`) for a path that has the
    /// methods `allow`: 200 with `Allow` when there is no `Origin`; for an
    /// origin, the methods it may use (all of them if it may write, the
    /// reading ones under [`Cors::AnyRead`]), or 403.
    pub(crate) fn preflight(&self, origin: Option<&str>, allow: &[&str]) -> HttpResponse {
        let Some(origin) = origin else {
            let mut r = HttpResponse::new(200);
            r.headers.push(("Allow", allow.join(", ")));
            return r;
        };
        let methods: Vec<&str> = if self.allows_write(origin) {
            allow.to_vec()
        } else if matches!(self, Cors::AnyRead(_)) {
            allow
                .iter()
                .copied()
                .filter(|m| !guard::changes_state(m))
                .collect()
        } else {
            return HttpResponse::error(&NmosError::new(403, "this origin may not use the API"));
        };
        let mut r = HttpResponse::new(200);
        r.headers.push(("Allow", allow.join(", ")));
        r.headers
            .push(("Access-Control-Allow-Methods", methods.join(", ")));
        r.headers.push((
            "Access-Control-Allow-Headers",
            guard::ALLOWED_REQUEST_HEADERS.into(),
        ));
        r.headers.push(("Access-Control-Max-Age", "3600".into()));
        r
    }
}

/// What a Sender's `/transportfile` answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportFileAnswer {
    /// 200 with the SDP itself, `Content-Type: application/sdp`.
    Sdp(Vec<u8>),
    /// 307 to where the SDP is served (the IS-04 Sender's `manifest_href`).
    Redirect(String),
}

/// What a [`Face`] activation applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied<E> {
    /// The parameters now active, every `auto` resolved.
    pub params: E,
    /// The TAI time the change took effect, read after applying it.
    pub at: TaiTime,
}

/// The caller's side: the face that checks and applies changes.
///
/// Each method gets the Sender's or Receiver's ID. The checks have
/// defaults that accept everything.
pub trait Face {
    /// Checks a Sender's staged parameters as they would be after a
    /// `PATCH` (blocked groups, a unicast address on a multicast send).
    /// An error is the answer and nothing is staged.
    fn check_sender(&mut self, id: Uuid, staged: &SenderStaged) -> Result<(), NmosError> {
        let _ = (id, staged);
        Ok(())
    }

    /// The same for a Receiver.
    fn check_receiver(&mut self, id: Uuid, staged: &ReceiverStaged) -> Result<(), NmosError> {
        let _ = (id, staged);
        Ok(())
    }

    /// Reads a Receiver's transport file into one leg per media path,
    /// with the keys the file gives (this crate has no SDP parser). An
    /// error (400) is the answer.
    fn read_transport_file(
        &mut self,
        id: Uuid,
        file: &TransportFile,
    ) -> Result<Vec<ReceiverLeg>, NmosError>;

    /// Applies a Sender's parameters, due at TAI time `due` (the request's
    /// time for an immediate activation), and returns them as now active,
    /// every `auto` resolved, with the TAI time the change actually took
    /// effect (IS-05: `activation_time` "should be the time the activation
    /// actually occurred"). An error is the answer to an immediate
    /// activation, and the staged parameters go back to what they were
    /// before that request (the standard leaves open what /staged holds
    /// after a refused immediate activation; IS-05 allows a
    /// 500 for a failure caused by activation; checks in
    /// [`check_sender`](Self::check_sender) avoid most such failures).
    fn activate_sender(
        &mut self,
        id: Uuid,
        params: &SenderStaged,
        due: TaiTime,
    ) -> Result<Applied<SenderStaged>, NmosError>;

    /// The same for a Receiver.
    fn activate_receiver(
        &mut self,
        id: Uuid,
        params: &ReceiverStaged,
        due: TaiTime,
    ) -> Result<Applied<ReceiverStaged>, NmosError>;

    /// A Sender's transport file, or none (404: not configured, or not
    /// sending if the transport file is kept only while sending).
    fn sender_transport_file(&self, id: Uuid) -> Option<TransportFileAnswer>;
}

/// The Node's IS-04 resources, in the order they are listed.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeResources {
    /// The Node (`/self`).
    pub node: Node,
    /// Its Devices.
    pub devices: Vec<Device>,
    /// Its Sources.
    pub sources: Vec<Source>,
    /// Its Flows.
    pub flows: Vec<Flow>,
    /// Its Senders.
    pub senders: Vec<Sender>,
    /// Its Receivers.
    pub receivers: Vec<Receiver>,
}

impl NodeResources {
    /// Every resource as a registration, in the order a registry needs
    /// them: Node, Devices, Sources, Flows, Senders, Receivers.
    pub fn registrations(&self) -> Vec<Registration> {
        let mut out = vec![Registration::Node(self.node.clone())];
        out.extend(self.devices.iter().cloned().map(Registration::Device));
        out.extend(self.sources.iter().cloned().map(Registration::Source));
        out.extend(self.flows.iter().cloned().map(Registration::Flow));
        out.extend(self.senders.iter().cloned().map(Registration::Sender));
        out.extend(self.receivers.iter().cloned().map(Registration::Receiver));
        out
    }
}

struct Side<E: crate::is05::Endpoint> {
    connection: Connection<E>,
    active: Response<E>,
}

/// The Node API and the Connection API of one Node.
pub struct Api {
    resources: NodeResources,
    senders: BTreeMap<Uuid, Side<SenderStaged>>,
    receivers: BTreeMap<Uuid, Side<ReceiverStaged>>,
    cors: Cors,
    host_names: Vec<String>,
    other_apis: Vec<&'static str>,
    changed: Vec<Registration>,
}

/// An activation that [`Api::poll`] carried out, or that failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Activated {
    /// The Sender's or Receiver's ID.
    pub id: Uuid,
    /// The scheduled activation.
    pub pending: Pending,
    /// The TAI time it took effect, or the face's error if it refused.
    pub result: Result<TaiTime, NmosError>,
}

/// What a Sender's IS-04 subscription names as its Receiver. IS-04
/// "Behaviour: Nodes": null, but for an active Sender that sends unicast to an
/// NMOS Receiver; anyone may listen to a multicast one. IS-05's `/active`
/// shows the `receiver_id` it was given either way.
fn subscribed(active: &SenderStaged) -> Option<Uuid> {
    let to = active.transport_params.first()?.destination_ip;
    let unicast = matches!(to, Some(IpOrAuto::Ip(ip)) if !ip.is_multicast());
    active
        .receiver_id
        .filter(|_| unicast && active.master_enable)
}

impl Api {
    /// A handler for these resources and CORS policy, with no Connection
    /// API resources yet (add them with [`add_sender`](Self::add_sender)
    /// and [`add_receiver`](Self::add_receiver)).
    pub fn new(resources: NodeResources, cors: Cors) -> Api {
        Api {
            resources,
            senders: BTreeMap::new(),
            receivers: BTreeMap::new(),
            cors,
            host_names: Vec::new(),
            other_apis: Vec::new(),
            changed: Vec::new(),
        }
    }

    /// The IS-04 resources.
    pub fn resources(&self) -> &NodeResources {
        &self.resources
    }

    /// The IS-04 resources, to change (bump the `version` of what you
    /// change, and register it again).
    pub fn resources_mut(&mut self) -> &mut NodeResources {
        &mut self.resources
    }

    /// The host names this server answers to, besides IP addresses and
    /// `localhost` (see [`guard::host_allowed`]). None by default.
    pub fn set_host_names(&mut self, names: Vec<String>) {
        self.host_names = names;
    }

    /// The further APIs the program serves on the same listener with a
    /// handler of their own (`channelmapping/`), so that `/x-nmos/` lists
    /// them. None by default.
    pub fn set_other_apis(&mut self, apis: Vec<&'static str>) {
        self.other_apis = apis;
    }

    /// Replaces the CORS policy.
    pub fn set_cors(&mut self, cors: Cors) {
        self.cors = cors;
    }

    /// Serves a Sender on the Connection API: its staging and what is
    /// active now. Refused (500) if the IS-04 Sender is not among the
    /// resources.
    pub fn add_sender(
        &mut self,
        id: Uuid,
        connection: Connection<SenderStaged>,
        active: SenderStaged,
    ) -> Result<(), NmosError> {
        if !self.resources.senders.iter().any(|s| s.core.id == id) {
            return Err(NmosError::internal(format!("no IS-04 Sender {id}")));
        }
        self.senders.insert(
            id,
            Side {
                connection,
                active: Response {
                    params: active,
                    activation: ActivationResponse::NONE,
                },
            },
        );
        Ok(())
    }

    /// Serves a Receiver on the Connection API. Refused (500) if the
    /// IS-04 Receiver is not among the resources.
    pub fn add_receiver(
        &mut self,
        id: Uuid,
        connection: Connection<ReceiverStaged>,
        active: ReceiverStaged,
    ) -> Result<(), NmosError> {
        if !self.resources.receivers.iter().any(|r| r.core.id == id) {
            return Err(NmosError::internal(format!("no IS-04 Receiver {id}")));
        }
        self.receivers.insert(
            id,
            Side {
                connection,
                active: Response {
                    params: active,
                    activation: ActivationResponse::NONE,
                },
            },
        );
        Ok(())
    }

    /// Stops serving a Sender on the Connection API; the others keep all
    /// they have. False if it was not served.
    pub fn remove_sender(&mut self, id: Uuid) -> bool {
        self.senders.remove(&id).is_some()
    }

    /// The same for a Receiver.
    pub fn remove_receiver(&mut self, id: Uuid) -> bool {
        self.receivers.remove(&id).is_some()
    }

    /// A Sender's staging.
    pub fn sender(&self, id: Uuid) -> Option<&Connection<SenderStaged>> {
        self.senders.get(&id).map(|s| &s.connection)
    }

    /// A Receiver's staging.
    pub fn receiver(&self, id: Uuid) -> Option<&Connection<ReceiverStaged>> {
        self.receivers.get(&id).map(|s| &s.connection)
    }

    /// A Sender's staging, to change (a new interface: new constraints).
    pub fn sender_mut(&mut self, id: Uuid) -> Option<&mut Connection<SenderStaged>> {
        self.senders.get_mut(&id).map(|s| &mut s.connection)
    }

    /// A Receiver's staging, to change.
    pub fn receiver_mut(&mut self, id: Uuid) -> Option<&mut Connection<ReceiverStaged>> {
        self.receivers.get_mut(&id).map(|s| &mut s.connection)
    }

    /// A Sender's `/active`.
    pub fn sender_active(&self, id: Uuid) -> Option<&Response<SenderStaged>> {
        self.senders.get(&id).map(|s| &s.active)
    }

    /// A Receiver's `/active`.
    pub fn receiver_active(&self, id: Uuid) -> Option<&Response<ReceiverStaged>> {
        self.receivers.get(&id).map(|s| &s.active)
    }

    /// Records a change made outside IS-05 (another control face) as a
    /// Sender's active parameters, at TAI time `now`: `/active` shows
    /// them (with no activation), and the IS-04 subscription follows. The
    /// IS-04 version is bumped (and the Sender queued to be registered
    /// again) if the parameters differ from what was active.
    pub fn set_sender_active(&mut self, id: Uuid, params: SenderStaged, now: TaiTime) {
        if let Some(s) = self.senders.get_mut(&id) {
            let sub = SenderSubscription {
                receiver_id: subscribed(&params),
                active: params.master_enable,
            };
            let differs = s.active.params != params;
            s.active = Response {
                params,
                activation: ActivationResponse::NONE,
            };
            self.sender_subscription(id, sub, now, differs);
        }
    }

    /// The same for a Receiver.
    pub fn set_receiver_active(&mut self, id: Uuid, params: ReceiverStaged, now: TaiTime) {
        if let Some(r) = self.receivers.get_mut(&id) {
            let sub = ReceiverSubscription {
                sender_id: params.sender_id,
                active: params.master_enable,
            };
            let differs = r.active.params != params;
            r.active = Response {
                params,
                activation: ActivationResponse::NONE,
            };
            self.receiver_subscription(id, sub, now, differs);
        }
    }

    /// The IS-04 resources the handler changed since the last call, to
    /// register again (each Sender or Receiver once, newest).
    pub fn take_changed(&mut self) -> Vec<Registration> {
        std::mem::take(&mut self.changed)
    }

    /// The earliest pending activation, for the caller's timer.
    pub fn next_deadline(&self) -> Option<TaiTime> {
        let s = self
            .senders
            .values()
            .filter_map(|s| s.connection.deadline());
        let r = self
            .receivers
            .values()
            .filter_map(|r| r.connection.deadline());
        s.chain(r).min()
    }

    /// At TAI time `now`: carries out every scheduled activation that is
    /// due, through the face, and returns what was done. A refused one is
    /// still ended (IS-05 has no way to retry it); `/active` keeps what it
    /// had.
    pub fn poll(&mut self, now: TaiTime, face: &mut impl Face) -> Vec<Activated> {
        let mut out = Vec::new();
        let ids: Vec<Uuid> = self.senders.keys().copied().collect();
        for id in ids {
            let due = self
                .senders
                .get_mut(&id)
                .and_then(|s| s.connection.take_due(now));
            if let Some((params, pending)) = due {
                let result = self.activate_sender(id, &params, pending, face);
                out.push(Activated {
                    id,
                    pending,
                    result,
                });
            }
        }
        let ids: Vec<Uuid> = self.receivers.keys().copied().collect();
        for id in ids {
            let due = self
                .receivers
                .get_mut(&id)
                .and_then(|r| r.connection.take_due(now));
            if let Some((params, pending)) = due {
                let result = self.activate_receiver(id, &params, pending, face);
                out.push(Activated {
                    id,
                    pending,
                    result,
                });
            }
        }
        out
    }

    /// Answers one request at TAI time `now`.
    pub fn handle(
        &mut self,
        req: &Request<'_>,
        now: TaiTime,
        face: &mut impl Face,
    ) -> HttpResponse {
        let (cors, names) = (self.cors.clone(), std::mem::take(&mut self.host_names));
        let r = guarded(req, &cors, &names, |path| match segments(path) {
            Some(seg) => self.route(req, &seg, now, face),
            None => HttpResponse::error(&NmosError::not_found("no such path")),
        });
        self.host_names = names;
        r
    }

    fn route(
        &mut self,
        req: &Request<'_>,
        seg: &[&str],
        now: TaiTime,
        face: &mut impl Face,
    ) -> HttpResponse {
        let method = req.method;
        // Which methods the path has, and the answer to a GET.
        let (allow, get): (&[&str], Option<HttpResponse>) = match seg {
            [] => (READ, Some(list(&["x-nmos/"]))),
            ["x-nmos"] => {
                let mut all = vec!["connection/", "node/"];
                all.extend(&self.other_apis);
                (READ, Some(list(&all)))
            }
            ["x-nmos", "node"] => (READ, Some(list(&["v1.3/"]))),
            ["x-nmos", "node", v, rest @ ..] if *v == is04::API_VERSION => {
                return self.node_api(req, rest)
            }
            ["x-nmos", "connection"] => (READ, Some(list(&["v1.1/", "v1.2/"]))),
            ["x-nmos", "connection", v, rest @ ..] => match ApiVersion::from_path(v) {
                Some(_) => return self.connection_api(req, rest, now, face),
                None => return HttpResponse::error(&NmosError::not_found("no such API version")),
            },
            _ => return HttpResponse::error(&NmosError::not_found("no such path")),
        };
        self.answer(req, method, allow, get)
    }

    fn answer(
        &self,
        req: &Request<'_>,
        method: &str,
        allow: &[&str],
        get: Option<HttpResponse>,
    ) -> HttpResponse {
        match method {
            "OPTIONS" if allow.contains(&"OPTIONS") => self.preflight(req, allow),
            "GET" | "HEAD" if allow.contains(&"GET") => get
                .unwrap_or_else(|| HttpResponse::error(&NmosError::not_found("no such resource"))),
            _ => method_not_allowed(allow),
        }
    }

    fn preflight(&self, req: &Request<'_>, allow: &[&str]) -> HttpResponse {
        self.cors.preflight(req.origin, allow)
    }

    fn node_api(&mut self, req: &Request<'_>, rest: &[&str]) -> HttpResponse {
        let res = &self.resources;
        fn find<'r, T>(items: &'r [T], id: &str, core: impl Fn(&T) -> Uuid) -> Option<&'r T> {
            let id: Uuid = id.parse().ok()?;
            items.iter().find(|t| core(t) == id)
        }
        let (allow, get): (&[&str], Option<HttpResponse>) = match rest {
            [] => (READ, Some(list(NODE_BASE))),
            ["self"] => (READ, Some(HttpResponse::json(200, &res.node))),
            ["devices"] => (READ, Some(HttpResponse::json(200, &res.devices))),
            ["sources"] => (READ, Some(HttpResponse::json(200, &res.sources))),
            ["flows"] => (READ, Some(HttpResponse::json(200, &res.flows))),
            ["senders"] => (READ, Some(HttpResponse::json(200, &res.senders))),
            ["receivers"] => (READ, Some(HttpResponse::json(200, &res.receivers))),
            ["devices", id] => (
                READ,
                find(&res.devices, id, |d| d.core.id).map(|d| HttpResponse::json(200, d)),
            ),
            ["sources", id] => (
                READ,
                find(&res.sources, id, |d| d.core.id).map(|d| HttpResponse::json(200, d)),
            ),
            ["flows", id] => (
                READ,
                find(&res.flows, id, |d| d.core.id).map(|d| HttpResponse::json(200, d)),
            ),
            ["senders", id] => (
                READ,
                find(&res.senders, id, |d| d.core.id).map(|d| HttpResponse::json(200, d)),
            ),
            ["receivers", id] => (
                READ,
                find(&res.receivers, id, |d| d.core.id).map(|d| HttpResponse::json(200, d)),
            ),
            ["receivers", id, "target"] => {
                if find(&res.receivers, id, |d| d.core.id).is_none() {
                    return HttpResponse::error(&NmosError::not_found("no such Receiver"));
                }
                return match req.method {
                    "OPTIONS" => self.preflight(req, &["PUT", "OPTIONS"]),
                    // IS-04 v1.3 allows 501 for the deprecated method; IS-05
                    // is the way to connect.
                    "PUT" => HttpResponse::error(&NmosError::new(
                        501,
                        "the deprecated /target is not implemented: use the IS-05 Connection API",
                    )),
                    _ => method_not_allowed(&["PUT", "OPTIONS"]),
                };
            }
            _ => return HttpResponse::error(&NmosError::not_found("no such path")),
        };
        self.answer(req, req.method, allow, get)
    }

    fn connection_api(
        &mut self,
        req: &Request<'_>,
        rest: &[&str],
        now: TaiTime,
        face: &mut impl Face,
    ) -> HttpResponse {
        const PATCHABLE: &[&str] = &["GET", "HEAD", "PATCH", "OPTIONS"];
        const BULK: &[&str] = &["POST", "OPTIONS"];
        let (allow, get): (&[&str], Option<HttpResponse>) = match rest {
            [] => (READ, Some(list(&["bulk/", "single/"]))),
            ["single"] | ["bulk"] => (READ, Some(list(&["senders/", "receivers/"]))),
            ["single", "senders"] => (READ, Some(id_list(self.senders.keys()))),
            ["single", "receivers"] => (READ, Some(id_list(self.receivers.keys()))),
            ["single", kind @ ("senders" | "receivers"), id, sub @ ..] => {
                let Some(id) = id.parse::<Uuid>().ok().filter(|id| match *kind {
                    "senders" => self.senders.contains_key(id),
                    _ => self.receivers.contains_key(id),
                }) else {
                    return HttpResponse::error(&NmosError::not_found(
                        "no such Sender or Receiver",
                    ));
                };
                let sender = *kind == "senders";
                match sub {
                    [] => (
                        READ,
                        Some(list(if sender { SENDER_BASE } else { RECEIVER_BASE })),
                    ),
                    ["constraints"] => (
                        READ,
                        Some(if sender {
                            HttpResponse::json(200, self.senders[&id].connection.constraints())
                        } else {
                            HttpResponse::json(200, self.receivers[&id].connection.constraints())
                        }),
                    ),
                    ["staged"] => {
                        if req.method == "PATCH" {
                            if let Err(e) = body_type(req) {
                                return HttpResponse::error(&e);
                            }
                            return match self.stage(sender, id, Body::Bytes(req.body), now, face) {
                                Ok((status, body)) => HttpResponse::json(status, &body),
                                Err(e) => HttpResponse::error(&e),
                            };
                        }
                        (
                            PATCHABLE,
                            Some(if sender {
                                HttpResponse::json(
                                    200,
                                    &self.senders[&id].connection.staged_response(),
                                )
                            } else {
                                HttpResponse::json(
                                    200,
                                    &self.receivers[&id].connection.staged_response(),
                                )
                            }),
                        )
                    }
                    ["active"] => (
                        READ,
                        Some(if sender {
                            HttpResponse::json(200, &self.senders[&id].active)
                        } else {
                            HttpResponse::json(200, &self.receivers[&id].active)
                        }),
                    ),
                    ["transportfile"] if sender => {
                        (READ, Some(transport_file(face.sender_transport_file(id))))
                    }
                    ["transporttype"] => (READ, Some(HttpResponse::json(200, TRANSPORT_TYPE))),
                    _ => return HttpResponse::error(&NmosError::not_found("no such path")),
                }
            }
            ["bulk", kind @ ("senders" | "receivers")] => {
                if req.method == "POST" {
                    if let Err(e) = body_type(req) {
                        return HttpResponse::error(&e);
                    }
                    let sender = *kind == "senders";
                    let items = match parse_bulk(req.body) {
                        Ok(items) => items,
                        Err(e) => return HttpResponse::error(&e),
                    };
                    let results = BulkItem::run_all(items, |id, params| {
                        self.stage(sender, id, Body::Value(params), now, face)
                            .map(|(s, _)| s)
                    });
                    return HttpResponse::json(200, &results);
                }
                (BULK, None)
            }
            _ => return HttpResponse::error(&NmosError::not_found("no such path")),
        };
        self.answer(req, req.method, allow, get)
    }

    /// One `PATCH /staged`, single or bulk: the status and the body.
    fn stage(
        &mut self,
        sender: bool,
        id: Uuid,
        body: Body<'_>,
        now: TaiTime,
        face: &mut impl Face,
    ) -> Result<(u16, Value), NmosError> {
        if sender {
            let patch = match body {
                Body::Bytes(b) => SenderPatch::from_json(b)?,
                Body::Value(v) => SenderPatch::from_value(v)?,
            };
            let side = self
                .senders
                .get_mut(&id)
                .ok_or_else(|| NmosError::not_found("no such Sender"))?;
            let before = side.connection.staged().clone();
            let staging = side
                .connection
                .patch_with(&patch, now, |m| face.check_sender(id, m))?;
            let status = staging.status();
            let out = match staging {
                Staging::Immediate(params) => {
                    let at = match self.activate_sender(id, &params, immediate(now), face) {
                        Ok(at) => at,
                        Err(e) => {
                            // Refused: staged goes back to before this request.
                            if let Some(s) = self.senders.get_mut(&id) {
                                s.connection.staged_back(before, &params);
                            }
                            return Err(e);
                        }
                    };
                    self.senders[&id].connection.immediate_response(at)
                }
                _ => side.connection.staged_response(),
            };
            Ok((status, to_value(&out)?))
        } else {
            let mut patch = match body {
                Body::Bytes(b) => ReceiverPatch::from_json(b)?,
                Body::Value(v) => ReceiverPatch::from_value(v)?,
            };
            let side = self
                .receivers
                .get_mut(&id)
                .ok_or_else(|| NmosError::not_found("no such Receiver"))?;
            let cancels = matches!(patch.activation, Some(a) if a.mode.is_none());
            if side.connection.locked() && !cancels {
                return Err(NmosError::locked());
            }
            if let Some(file) = patch.transport_file.clone().filter(|f| f.data.is_some()) {
                file.check()?;
                let legs = face.read_transport_file(id, &file)?;
                patch.fill_from_transport_file(side.connection.leg_count(), legs);
            }
            let before = side.connection.staged().clone();
            let staging = side
                .connection
                .patch_with(&patch, now, |m| face.check_receiver(id, m))?;
            let status = staging.status();
            let out = match staging {
                Staging::Immediate(params) => {
                    let at = match self.activate_receiver(id, &params, immediate(now), face) {
                        Ok(at) => at,
                        Err(e) => {
                            // Refused: staged goes back to before this request.
                            if let Some(r) = self.receivers.get_mut(&id) {
                                r.connection.staged_back(before, &params);
                            }
                            return Err(e);
                        }
                    };
                    self.receivers[&id].connection.immediate_response(at)
                }
                _ => side.connection.staged_response(),
            };
            Ok((status, to_value(&out)?))
        }
    }

    /// Applies through the face; returns the time it took effect.
    fn activate_sender(
        &mut self,
        id: Uuid,
        params: &SenderStaged,
        p: Pending,
        face: &mut impl Face,
    ) -> Result<TaiTime, NmosError> {
        let Applied { params: active, at } = face.activate_sender(id, params, p.activation_time)?;
        let sub = SenderSubscription {
            receiver_id: subscribed(&active),
            active: active.master_enable,
        };
        if let Some(s) = self.senders.get_mut(&id) {
            s.active = Response {
                params: active,
                activation: activation_of(p, at),
            };
        }
        self.sender_subscription(id, sub, at, true);
        Ok(at)
    }

    fn activate_receiver(
        &mut self,
        id: Uuid,
        params: &ReceiverStaged,
        p: Pending,
        face: &mut impl Face,
    ) -> Result<TaiTime, NmosError> {
        let Applied { params: active, at } =
            face.activate_receiver(id, params, p.activation_time)?;
        let sub = ReceiverSubscription {
            sender_id: active.sender_id,
            active: active.master_enable,
        };
        if let Some(r) = self.receivers.get_mut(&id) {
            r.active = Response {
                params: active,
                activation: activation_of(p, at),
            };
        }
        self.receiver_subscription(id, sub, at, true);
        Ok(at)
    }

    /// IS-05 "Interoperability - IS-04": the activated parameters fill the
    /// IS-04 subscription, and the version is bumped "when the active
    /// parameters ... are modified, or when a re-activation of the same
    /// parameters is performed" (`always`), or else when the subscription
    /// changes; the resource is queued to be registered again.
    fn sender_subscription(
        &mut self,
        id: Uuid,
        sub: SenderSubscription,
        now: TaiTime,
        always: bool,
    ) {
        if let Some(s) = self.resources.senders.iter_mut().find(|s| s.core.id == id) {
            if always || s.subscription != sub {
                s.subscription = sub;
                s.core.version = s.core.version.next_version(now);
                let reg = Registration::Sender(s.clone());
                self.changed.retain(|c| c.core().id != id);
                self.changed.push(reg);
            }
        }
    }

    fn receiver_subscription(
        &mut self,
        id: Uuid,
        sub: ReceiverSubscription,
        now: TaiTime,
        always: bool,
    ) {
        if let Some(r) = self
            .resources
            .receivers
            .iter_mut()
            .find(|r| r.core.id == id)
        {
            if always || r.subscription != sub {
                r.subscription = sub;
                r.core.version = r.core.version.next_version(now);
                let reg = Registration::Receiver(r.clone());
                self.changed.retain(|c| c.core().id != id);
                self.changed.push(reg);
            }
        }
    }
}

/// What every handler here does around its own answer: the checks of
/// [`guard`] first (the Host, the Origin and the Content-Type), then
/// `answer` for the path (no query), then `HEAD` and the CORS headers.
pub(crate) fn guarded(
    req: &Request<'_>,
    cors: &Cors,
    host_names: &[String],
    answer: impl FnOnce(&str) -> HttpResponse,
) -> HttpResponse {
    let path = req.target.split(['?', '#']).next().unwrap_or("");
    let checked = guard::Checked {
        method: req.method,
        host: req.host,
        origin: req.origin,
        content_type: req.content_type,
    };
    let mut r = match guard::check_source(&checked, cors, host_names) {
        Err(e) => HttpResponse::error(&e),
        Ok(()) => answer(path),
    };
    if req.method == "HEAD" {
        r.send_body = false;
    }
    if let Some(origin) = req.origin {
        if let Some(allow) = cors.allows(origin, req.method) {
            r.headers.push(("Access-Control-Allow-Origin", allow));
            r.headers.push((
                "Access-Control-Expose-Headers",
                "Location, Content-Length".into(),
            ));
            r.headers.push(("Vary", "Origin".into()));
        }
    }
    r
}

enum Body<'a> {
    Bytes(&'a [u8]),
    Value(Value),
}

/// `/active`'s `activation` after `p` took effect at `at`: an immediate
/// one has a null `requested_time`.
fn activation_of(p: Pending, at: TaiTime) -> ActivationResponse {
    match p.mode {
        ActivationMode::Immediate => ActivationResponse::immediate(at),
        _ => Pending {
            activation_time: at,
            ..p
        }
        .response(),
    }
}

fn immediate(now: TaiTime) -> Pending {
    Pending {
        mode: ActivationMode::Immediate,
        requested_time: now,
        activation_time: now,
    }
}

fn to_value<T: Serialize>(v: &T) -> Result<Value, NmosError> {
    serde_json::to_value(v)
        .map_err(|e| NmosError::internal("could not write the answer").with_debug(e.to_string()))
}

/// The path's segments, with one trailing slash ignored; `None` for an
/// empty segment (`//`) or a path that does not start with `/`.
pub(crate) fn segments(path: &str) -> Option<Vec<&str>> {
    let rest = path.strip_prefix('/')?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let seg: Vec<&str> = rest.split('/').collect();
    if seg.iter().any(|s| s.is_empty()) {
        return None;
    }
    Some(seg)
}

pub(crate) fn list(items: &[&str]) -> HttpResponse {
    HttpResponse::json(200, items)
}

fn id_list<'a>(ids: impl Iterator<Item = &'a Uuid>) -> HttpResponse {
    let v: Vec<String> = ids.map(|id| format!("{id}/")).collect();
    HttpResponse::json(200, &v)
}

/// 415 unless the body is said to be JSON (see [`guard`]).
pub(crate) fn body_type(req: &Request<'_>) -> Result<(), NmosError> {
    guard::check_body_type(&guard::Checked {
        method: req.method,
        host: req.host,
        origin: req.origin,
        content_type: req.content_type,
    })
}

pub(crate) fn method_not_allowed(allow: &[&str]) -> HttpResponse {
    let mut r = HttpResponse::error(&NmosError::new(405, "method not allowed on this path"));
    r.headers.push(("Allow", allow.join(", ")));
    r
}

fn transport_file(answer: Option<TransportFileAnswer>) -> HttpResponse {
    match answer {
        Some(TransportFileAnswer::Sdp(sdp)) => {
            let mut r = HttpResponse::new(200);
            r.headers.push(("Content-Type", "application/sdp".into()));
            // IS-05 "Transport Files & Caching".
            r.headers.push(("Cache-Control", "no-cache".into()));
            r.body = sdp;
            r
        }
        Some(TransportFileAnswer::Redirect(to)) => {
            let mut r = HttpResponse::new(307);
            r.headers.push(("Location", to));
            r
        }
        None => HttpResponse::error(&NmosError::not_found(
            "no transport file: the Sender is not configured",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_ignore_one_trailing_slash() {
        assert_eq!(segments("/"), Some(vec![]));
        assert_eq!(segments("/x-nmos/"), Some(vec!["x-nmos"]));
        assert_eq!(segments("/x-nmos"), Some(vec!["x-nmos"]));
        assert_eq!(segments("/x-nmos//node"), None);
        assert_eq!(segments("/x-nmos/node//"), None);
        assert_eq!(segments("x-nmos"), None);
        assert_eq!(segments(""), None);
    }

    #[test]
    fn cors_policies() {
        let a = "http://a.example";
        assert_eq!(Cors::default().allows(a, "GET"), None);
        assert!(!Cors::default().allows_write(a));
        assert_eq!(Cors::Any.allows(a, "PATCH").as_deref(), Some("*"));
        assert!(Cors::Any.allows_write(a));
        let l = Cors::Listed(vec![a.into()]);
        assert_eq!(
            l.allows("HTTP://A.example", "GET").as_deref(),
            Some("HTTP://A.example")
        );
        assert_eq!(l.allows("http://b.example", "GET"), None);
        assert_eq!(l.allows("null", "GET"), None);
        // AnyRead: everyone reads, the listed write.
        let r = Cors::AnyRead(vec![a.into()]);
        assert_eq!(r.allows("http://b.example", "GET").as_deref(), Some("*"));
        assert_eq!(r.allows("http://b.example", "PATCH"), None);
        assert_eq!(r.allows(a, "PATCH").as_deref(), Some(a));
        assert!(r.allows_write(a) && !r.allows_write("http://b.example"));
        let pre = r.preflight(
            Some("http://b.example"),
            &["GET", "HEAD", "PATCH", "OPTIONS"],
        );
        assert_eq!(
            (pre.status, pre.header("Access-Control-Allow-Methods")),
            (200, Some("GET, HEAD, OPTIONS"))
        );
        let pre = r.preflight(Some(a), &["POST", "OPTIONS"]);
        assert_eq!(
            pre.header("Access-Control-Allow-Methods"),
            Some("POST, OPTIONS")
        );
    }
}
