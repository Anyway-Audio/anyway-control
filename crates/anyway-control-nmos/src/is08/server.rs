// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Channel Mapping API as a request handler: a request in, a response
//! out.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::model::{input_part, output_part, Action, Io};
use super::API_VERSION;
use crate::api::{
    body_type, guarded, list, method_not_allowed, segments, Cors, HttpResponse, Request,
};
use crate::id::Uuid;
use crate::is05::{Activation, ActivationMode, ActivationResponse, NmosError};
use crate::json_memory::check_body;
use crate::tai::TaiTime;

/// The most scheduled activations pending at once; one more is answered 503.
pub const MAX_PENDING: usize = 64;

const READ: &[&str] = &["GET", "HEAD", "OPTIONS"];

/// The platform's side: the Device as it is, and the way to change it.
pub trait MapFace {
    /// The Inputs, the Outputs and the active map, now.
    fn io(&mut self) -> Io;

    /// `action` with each Input by its identifier now, for a platform whose
    /// Input got another one while it stayed the same (a client may hold a
    /// map read before). Asked before each check; what it returns is
    /// checked, made and answered. As it is, unless the platform says else.
    fn renamed(&mut self, action: Action) -> Action {
        action
    }

    /// Makes every entry of `action` (already checked against
    /// [`io`](Self::io)), **or none of them**, due at TAI time `due`, and
    /// returns the time it took effect. An error is the answer to an
    /// immediate activation.
    fn apply(&mut self, action: &Action, due: TaiTime) -> Result<TaiTime, NmosError>;
}

struct Pending {
    id: String,
    mode: ActivationMode,
    requested_time: TaiTime,
    activation_time: TaiTime,
    action: Action,
}

impl Pending {
    fn activation(&self, at: TaiTime) -> ActivationResponse {
        ActivationResponse {
            mode: Some(self.mode),
            requested_time: Some(self.requested_time),
            activation_time: Some(at),
        }
    }

    fn json(&self) -> Value {
        json!({
            "activation": self.activation(self.activation_time),
            "action": self.action.json(),
        })
    }
}

/// A scheduled activation that [`ChannelMapping::poll`] carried out, or
/// that failed. A failed one is gone, and the map is as it was: IS-08 has
/// no way to tell the client, so say it where a person looks.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct MapActivated {
    /// The activation's identifier.
    pub id: String,
    /// The time it took effect, or why it did not.
    pub result: Result<TaiTime, NmosError>,
}

/// The Channel Mapping API of one Node: its pending activations and the
/// last one made. The map itself is the platform's ([`MapFace`]).
pub struct ChannelMapping {
    seed: Uuid,
    made: u64,
    pending: Vec<Pending>,
    /// Made by [`handle`](Self::handle), not told by [`poll`](Self::poll) yet.
    made_since: Vec<MapActivated>,
    last: ActivationResponse,
    cors: Cors,
    host_names: Vec<String>,
}

/// Whether a request target is the Channel Mapping API's
/// (`/x-nmos/channelmapping...`), for a listener that serves several.
pub fn is_channel_mapping(target: &str) -> bool {
    let path = target.split(['?', '#']).next().unwrap_or("");
    path.strip_prefix("/x-nmos/channelmapping")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl ChannelMapping {
    /// A handler with nothing pending. `seed` must differ from one run of
    /// the program to the next: activation identifiers are made from it and
    /// are not to repeat "for all time".
    pub fn new(seed: Uuid, cors: Cors) -> ChannelMapping {
        ChannelMapping {
            seed,
            made: 0,
            pending: Vec::new(),
            made_since: Vec::new(),
            last: ActivationResponse::NONE,
            cors,
            host_names: Vec::new(),
        }
    }

    /// The host names this server answers to, besides IP addresses and
    /// `localhost` (see [`crate::guard`]).
    pub fn set_host_names(&mut self, names: Vec<String>) {
        self.host_names = names;
    }

    /// How many scheduled activations are pending.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// When to call [`poll`](Self::poll), for the caller's timer: the
    /// earliest pending activation, or a time long past if one was carried
    /// out that `poll` has yet to tell of.
    pub fn next_deadline(&self) -> Option<TaiTime> {
        if !self.made_since.is_empty() {
            return TaiTime::new(0, 0);
        }
        self.pending.iter().map(|p| p.activation_time).min()
    }

    /// At TAI time `now`: makes every scheduled activation that is due, the
    /// earliest first. Each is checked again against the Device as it is
    /// now; one that no longer fits is dropped whole. Tells of these and of
    /// those a request found due before: the last [`MAX_PENDING`] of them, so
    /// a program that never calls this misses the older ones.
    pub fn poll(&mut self, now: TaiTime, face: &mut impl MapFace) -> Vec<MapActivated> {
        self.make_due(now, face);
        std::mem::take(&mut self.made_since)
    }

    fn make_due(&mut self, now: TaiTime, face: &mut impl MapFace) {
        while let Some(i) = (0..self.pending.len())
            .filter(|&i| self.pending[i].activation_time <= now)
            .min_by_key(|&i| (self.pending[i].activation_time, i))
        {
            let mut p = self.pending.remove(i);
            p.action = face.renamed(p.action);
            let result = face
                .io()
                .check(&p.action)
                .and_then(|()| face.apply(&p.action, p.activation_time));
            if let Ok(at) = &result {
                self.last = p.activation(*at);
            }
            if self.made_since.len() >= MAX_PENDING {
                self.made_since.remove(0);
            }
            self.made_since.push(MapActivated { id: p.id, result });
        }
    }

    /// Answers one request at TAI time `now`. What was due by then is made
    /// first, so that a request sees it and comes after it;
    /// [`poll`](Self::poll) tells of it.
    pub fn handle(
        &mut self,
        req: &Request<'_>,
        now: TaiTime,
        face: &mut impl MapFace,
    ) -> HttpResponse {
        let (cors, names) = (self.cors.clone(), std::mem::take(&mut self.host_names));
        let r = guarded(req, &cors, &names, |path| match segments(path).as_deref() {
            Some(["x-nmos", "channelmapping", rest @ ..]) => {
                self.make_due(now, face);
                self.route(req, rest, now, face)
            }
            _ => no_path(),
        });
        self.host_names = names;
        r
    }

    fn route(
        &mut self,
        req: &Request<'_>,
        rest: &[&str],
        now: TaiTime,
        face: &mut impl MapFace,
    ) -> HttpResponse {
        let rest = match rest {
            [] => return self.read(req, || Some(list(&["v1.0/"]))),
            [v, rest @ ..] if *v == API_VERSION => rest,
            _ => return HttpResponse::error(&NmosError::not_found("no such API version")),
        };
        match rest {
            [] => self.read(req, || Some(list(&["inputs/", "outputs/", "map/", "io/"]))),
            ["io"] => self.read(req, || Some(ok(&face.io().json()))),
            ["inputs"] => self.read(req, || Some(ids(face.io().inputs.keys()))),
            ["outputs"] => self.read(req, || Some(ids(face.io().outputs.keys()))),
            ["inputs", id] => self.read(req, || {
                face.io().inputs.get(*id)?;
                Some(list(&["properties/", "parent/", "channels/", "caps/"]))
            }),
            ["outputs", id] => self.read(req, || {
                face.io().outputs.get(*id)?;
                Some(list(&["properties/", "sourceid/", "channels/", "caps/"]))
            }),
            ["inputs", id, part] => self.read(req, || {
                Some(ok(&input_part(face.io().inputs.get(*id)?, part)?))
            }),
            ["outputs", id, part] => self.read(req, || {
                Some(ok(&output_part(face.io().outputs.get(*id)?, part)?))
            }),
            ["map"] => self.read(req, || Some(list(&["activations/", "active/"]))),
            ["map", "active"] => {
                let last = self.last;
                self.read(req, || {
                    Some(ok(
                        &json!({"activation": last, "map": face.io().map_json()}),
                    ))
                })
            }
            ["map", "active", id] => {
                let last = self.last;
                self.read(req, || {
                    let map = face.io().outputs.get(*id)?.map_json();
                    let map: BTreeMap<&str, Value> = [(*id, map)].into();
                    Some(ok(&json!({"activation": last, "map": map})))
                })
            }
            ["map", "activations"] => self.activations(req, now, face),
            ["map", "activations", id] => self.activation(req, id),
            _ => no_path(),
        }
    }

    fn read(&self, req: &Request<'_>, get: impl FnOnce() -> Option<HttpResponse>) -> HttpResponse {
        match req.method {
            "OPTIONS" => self.cors.preflight(req.origin, READ),
            "GET" | "HEAD" => get()
                .unwrap_or_else(|| HttpResponse::error(&NmosError::not_found("no such resource"))),
            _ => method_not_allowed(READ),
        }
    }

    fn activations(
        &mut self,
        req: &Request<'_>,
        now: TaiTime,
        face: &mut impl MapFace,
    ) -> HttpResponse {
        const ALLOW: &[&str] = &["GET", "HEAD", "POST", "OPTIONS"];
        match req.method {
            "OPTIONS" => self.cors.preflight(req.origin, ALLOW),
            "GET" | "HEAD" => {
                let all: BTreeMap<&str, Value> = self
                    .pending
                    .iter()
                    .map(|p| (p.id.as_str(), p.json()))
                    .collect();
                ok(&json!(all))
            }
            "POST" => match body_type(req).and_then(|()| self.post(req.body, now, face)) {
                Ok((status, body)) => HttpResponse::json(status, &body),
                Err(e) => HttpResponse::error(&e),
            },
            _ => method_not_allowed(ALLOW),
        }
    }

    fn activation(&mut self, req: &Request<'_>, id: &str) -> HttpResponse {
        const ALLOW: &[&str] = &["GET", "HEAD", "DELETE", "OPTIONS"];
        let at = self.pending.iter().position(|p| p.id == id);
        match (req.method, at) {
            ("OPTIONS", _) => self.cors.preflight(req.origin, ALLOW),
            ("GET" | "HEAD", Some(i)) => ok(&self.pending[i].json()),
            ("DELETE", Some(i)) => {
                self.pending.remove(i);
                HttpResponse::new(204)
            }
            ("GET" | "HEAD" | "DELETE", None) => {
                HttpResponse::error(&NmosError::not_found("no such pending activation"))
            }
            _ => method_not_allowed(ALLOW),
        }
    }

    /// `POST /map/activations`: the status and the body.
    fn post(
        &mut self,
        body: &[u8],
        now: TaiTime,
        face: &mut impl MapFace,
    ) -> Result<(u16, Value), NmosError> {
        let (activation, action) = read_request(body)?;
        let action = face.renamed(action);
        let mode = activation
            .mode
            .ok_or_else(|| NmosError::bad_request("activation mode is not to be null here"))?;
        if let Some(o) = action.outputs().find(|o| {
            self.pending
                .iter()
                .any(|p| p.action.outputs().any(|held| held == *o))
        }) {
            return Err(NmosError::new(
                423,
                format!("Output {o} is locked by a scheduled activation: nothing was changed"),
            ));
        }
        face.io().check(&action)?;
        if mode == ActivationMode::Immediate {
            let at = face.apply(&action, now)?;
            let done = ActivationResponse::immediate(at);
            self.last = done;
            let id = self.next_id();
            let body = BTreeMap::from([(id, json!({"activation": done, "action": action.json()}))]);
            return Ok((200, json!(body)));
        }
        if action.is_empty() {
            return Err(NmosError::bad_request(
                "a scheduled activation has to name a channel",
            ));
        }
        let requested_time = activation
            .requested_time
            .ok_or_else(|| NmosError::bad_request("a scheduled activation needs requested_time"))?;
        let activation_time = if mode == ActivationMode::ScheduledRelative {
            now.checked_add(requested_time).ok_or_else(|| {
                NmosError::bad_request("requested_time: the relative time overflows")
            })?
        } else {
            // A time already past is due at once (as for IS-05).
            requested_time.max(now)
        };
        if self.pending.len() >= MAX_PENDING {
            return Err(NmosError::new(
                503,
                format!("{MAX_PENDING} activations are scheduled already"),
            ));
        }
        let p = Pending {
            id: self.next_id(),
            mode,
            requested_time,
            activation_time,
            action,
        };
        let body = BTreeMap::from([(p.id.clone(), p.json())]);
        self.pending.push(p);
        Ok((202, json!(body)))
    }

    fn next_id(&mut self) -> String {
        self.made += 1;
        Uuid::new_v5(&self.seed, format!("activation:{}", self.made).as_bytes()).to_string()
    }
}

/// The body of an activation request (`map-activations-post-request-schema.json`).
fn read_request(body: &[u8]) -> Result<(Activation, Action), NmosError> {
    check_body(body)?;
    let mut v: Value = serde_json::from_slice(body)
        .map_err(|e| NmosError::bad_request("the body is not JSON").with_debug(e.to_string()))?;
    let mut part = |key| v.as_object_mut().and_then(|o| o.remove(key));
    let (Some(activation), Some(action)) = (part("activation"), part("action")) else {
        return Err(NmosError::bad_request(
            "an activation request is an object with activation and action",
        ));
    };
    let activation = serde_json::from_value(activation).map_err(|e| {
        NmosError::bad_request("activation does not meet its schema").with_debug(e.to_string())
    })?;
    Ok((activation, Action::from_value(&action)?))
}

fn ok(v: &Value) -> HttpResponse {
    HttpResponse::json(200, v)
}

fn no_path() -> HttpResponse {
    HttpResponse::error(&NmosError::not_found("no such path"))
}

fn ids<'a>(all: impl Iterator<Item = &'a String>) -> HttpResponse {
    let v: Vec<String> = all.map(|id| format!("{id}/")).collect();
    HttpResponse::json(200, &v)
}
