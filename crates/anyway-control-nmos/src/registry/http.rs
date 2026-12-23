// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Registration API and the Query API as a request handler: a parsed
//! request in, a response out.

use serde_json::{json, Map, Value};

use super::query::{self, Order, Query};
use super::subscription::Subscription;
use super::validate::Schema;
use super::version::{view_ref, ApiVersion, ResourceType, VERSIONS};
use super::{Now, Registered, Registry};
use crate::api::{HttpResponse, Request};
use crate::guard;
use crate::id::Uuid;
use crate::is05::NmosError;
use crate::is09;
use crate::json_memory::check_body;
use crate::tai::TaiTime;

const READ: &[&str] = &["GET", "HEAD", "OPTIONS"];

fn list(items: &[&str]) -> HttpResponse {
    HttpResponse::json(200, &items)
}

fn err(e: NmosError) -> HttpResponse {
    HttpResponse::error(&e)
}

fn not_found(what: &str) -> HttpResponse {
    err(NmosError::not_found(what))
}

fn not_allowed(allow: &[&str]) -> HttpResponse {
    let mut r = err(NmosError::new(405, "the path does not have this method"));
    r.headers.push(("Allow", allow.join(", ")));
    r
}

/// A 409 whose `debug` is the API version the resource is held at (as the
/// registry's own functions give it) gets the `Location` of that version.
fn with_location(e: NmosError, location: impl Fn(&str) -> String) -> HttpResponse {
    let mut r = HttpResponse::error(&e);
    if e.code == 409 {
        if let Some(v) = &e.debug {
            r.headers.push(("Location", location(v)));
        }
    }
    r
}

fn body_type(req: &Request<'_>) -> Result<(), NmosError> {
    guard::check_body_type(&guard::Checked {
        method: req.method,
        host: req.host,
        origin: req.origin,
        content_type: req.content_type,
    })
}

fn json_body(req: &Request<'_>) -> Result<Value, NmosError> {
    body_type(req)?;
    check_body(req.body)?;
    serde_json::from_slice(req.body)
        .map_err(|e| NmosError::bad_request("the body is not JSON").with_debug(e.to_string()))
}

impl Registry {
    /// Answers one request to the Registration API or the Query API at
    /// time `now`. A WebSocket request for a subscription is not for
    /// this function: see [`Registry::websocket_target`].
    pub fn handle(&mut self, req: &Request<'_>, now: Now) -> HttpResponse {
        let checked = guard::Checked {
            method: req.method,
            host: req.host,
            origin: req.origin,
            content_type: req.content_type,
        };
        let (path, raw_query) = query::split_target(req.target);
        if let Some(global) = &self.config.system {
            let mut seg = path.split('/').filter(|s| !s.is_empty());
            if (seg.next(), seg.next()) == (Some("x-nmos"), Some("system")) {
                return is09::handle(req, global, &self.config.cors, &self.config.host_names);
            }
        }
        let mut r = match guard::check_source(&checked, &self.config.cors, &self.config.host_names)
        {
            Err(e) => err(e),
            Ok(()) => {
                if path.starts_with('/') {
                    let seg: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
                    self.route(req, &seg, raw_query, now)
                } else {
                    not_found("no such path")
                }
            }
        };
        if req.method == "HEAD" {
            r.send_body = false;
        }
        if let Some(origin) = req.origin {
            if let Some(allow) = self.config.cors.allows(origin, req.method) {
                r.headers.push(("Access-Control-Allow-Origin", allow));
                r.headers.push((
                    "Access-Control-Expose-Headers",
                    "Location, Link, X-Paging-Limit, X-Paging-Since, X-Paging-Until, X-Ancestry-Generations, Content-Length".into(),
                ));
                r.headers.push(("Vary", "Origin".into()));
            }
        }
        r
    }

    /// The answer for a path that only reads.
    fn read(&self, req: &Request<'_>, get: HttpResponse) -> HttpResponse {
        match req.method {
            "OPTIONS" => self.config.cors.preflight(req.origin, READ),
            "GET" | "HEAD" => get,
            _ => not_allowed(READ),
        }
    }

    fn route(
        &mut self,
        req: &Request<'_>,
        seg: &[&str],
        raw_query: &str,
        now: Now,
    ) -> HttpResponse {
        let versions: Vec<String> = VERSIONS.iter().map(|v| format!("{v}/")).collect();
        let versions: Vec<&str> = versions.iter().map(String::as_str).collect();
        match seg {
            [] => self.read(req, list(&["x-nmos/"])),
            ["x-nmos"] => {
                let mut all = vec!["query/", "registration/"];
                all.extend(self.config.system.as_ref().map(|_| "system/"));
                self.read(req, list(&all))
            }
            ["x-nmos", "registration"] | ["x-nmos", "query"] => self.read(req, list(&versions)),
            ["x-nmos", api @ ("registration" | "query"), v, rest @ ..] => {
                let Some(v) = v
                    .parse::<ApiVersion>()
                    .ok()
                    .filter(|v| VERSIONS.contains(v))
                else {
                    return not_found("no such API version");
                };
                if *api == "registration" {
                    self.registration(req, v, rest, now)
                } else {
                    self.query(req, v, rest, raw_query, now)
                }
            }
            _ => not_found("no such path"),
        }
    }

    fn registration(
        &mut self,
        req: &Request<'_>,
        v: ApiVersion,
        rest: &[&str],
        now: Now,
    ) -> HttpResponse {
        match rest {
            [] => self.read(req, list(&["resource/", "health/"])),
            ["resource"] => {
                const ALLOW: &[&str] = &["POST", "OPTIONS"];
                match req.method {
                    "OPTIONS" => self.config.cors.preflight(req.origin, ALLOW),
                    "POST" => self.post_resource(req, v, now),
                    _ => not_allowed(ALLOW),
                }
            }
            ["resource", kind, id] => {
                const ALLOW: &[&str] = &["GET", "HEAD", "DELETE", "OPTIONS"];
                let (Some(kind), Ok(id)) = (ResourceType::from_plural(kind), id.parse::<Uuid>())
                else {
                    return not_found("no such resource");
                };
                let location = |held: &str| {
                    format!(
                        "/x-nmos/registration/{held}/resource/{}/{id}",
                        kind.plural()
                    )
                };
                match req.method {
                    "OPTIONS" => self.config.cors.preflight(req.origin, ALLOW),
                    "GET" | "HEAD" => match self.held(v, kind, id) {
                        Ok(s) => HttpResponse::json(200, &s.data),
                        Err(e) => with_location(e, location),
                    },
                    "DELETE" => match self.unregister(v, kind, id) {
                        Ok(()) => HttpResponse::new(204),
                        Err(e) => with_location(e, location),
                    },
                    _ => not_allowed(ALLOW),
                }
            }
            ["health"] => self.read(req, list(&["nodes/"])),
            ["health", "nodes", id] => {
                const ALLOW: &[&str] = &["GET", "HEAD", "POST", "OPTIONS"];
                let Ok(id) = id.parse::<Uuid>() else {
                    return not_found("no such Node");
                };
                let location =
                    |held: &str| format!("/x-nmos/registration/{held}/health/nodes/{id}");
                let answer = |r: Result<u64, NmosError>| match r {
                    Ok(secs) => HttpResponse::json(200, &json!({"health": secs.to_string()})),
                    Err(e) => with_location(e, location),
                };
                match req.method {
                    "OPTIONS" => self.config.cors.preflight(req.origin, ALLOW),
                    "GET" | "HEAD" => answer(self.health(v, id)),
                    // No body, so no Content-Type is asked for.
                    "POST" => answer(self.heartbeat(v, id, now)),
                    _ => not_allowed(ALLOW),
                }
            }
            _ => not_found("no such path"),
        }
    }

    fn post_resource(&mut self, req: &Request<'_>, v: ApiVersion, now: Now) -> HttpResponse {
        let body = match json_body(req) {
            Ok(b) => b,
            Err(e) => return err(e),
        };
        let kind = body
            .get("type")
            .and_then(Value::as_str)
            .and_then(ResourceType::from_singular);
        let (Some(kind), Some(data)) = (kind, body.get("data").filter(|d| d.is_object())) else {
            return err(NmosError::bad_request(
                "a registration is an object with a type (node, device, source, flow, sender, receiver) and its data",
            ));
        };
        let id = data
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let location =
            |at: &str| format!("/x-nmos/registration/{at}/resource/{}/{id}", kind.plural());
        match self.register(v, kind, data, now) {
            Ok(done) => {
                let status = if done == Registered::Created {
                    201
                } else {
                    200
                };
                let mut r = HttpResponse::json(status, data);
                r.headers.push(("Location", location(&v.to_string())));
                r
            }
            Err(e) => with_location(e, location),
        }
    }

    fn query(
        &mut self,
        req: &Request<'_>,
        v: ApiVersion,
        rest: &[&str],
        raw_query: &str,
        now: Now,
    ) -> HttpResponse {
        match rest {
            [] => self.read(
                req,
                list(&[
                    "nodes/",
                    "sources/",
                    "flows/",
                    "devices/",
                    "senders/",
                    "receivers/",
                    "subscriptions/",
                ]),
            ),
            ["subscriptions"] => {
                const ALLOW: &[&str] = &["GET", "HEAD", "POST", "OPTIONS"];
                match req.method {
                    "OPTIONS" => self.config.cors.preflight(req.origin, ALLOW),
                    "GET" | "HEAD" => {
                        let host = req.host.unwrap_or(&self.config.default_host);
                        let all: Vec<Value> = self
                            .subscriptions
                            .iter()
                            .filter(|s| s.api == v)
                            .map(|s| s.json(host))
                            .collect();
                        HttpResponse::json(200, &all)
                    }
                    "POST" => self.post_subscription(req, v, now),
                    _ => not_allowed(ALLOW),
                }
            }
            ["subscriptions", id] => {
                const ALLOW: &[&str] = &["GET", "HEAD", "DELETE", "OPTIONS"];
                let Ok(id) = id.parse::<Uuid>() else {
                    return not_found("no such subscription");
                };
                if req.method == "OPTIONS" {
                    return self.config.cors.preflight(req.origin, ALLOW);
                }
                if !matches!(req.method, "GET" | "HEAD" | "DELETE") {
                    return not_allowed(ALLOW);
                }
                let Some(i) = self.subscriptions.iter().position(|s| s.id == id) else {
                    return not_found("no such subscription");
                };
                let s = &self.subscriptions[i];
                if s.api != v {
                    let mut r = err(NmosError::new(
                        409,
                        format!("the subscription was made at {}", s.api),
                    ));
                    r.headers.push((
                        "Location",
                        format!("/x-nmos/query/{}/subscriptions/{id}", s.api),
                    ));
                    return r;
                }
                if req.method != "DELETE" {
                    let host = req.host.unwrap_or(&self.config.default_host);
                    return HttpResponse::json(200, &s.json(host));
                }
                if !s.persist {
                    // "Subscriptions": a non-persistent one is the
                    // registry's to remove; DELETE MUST get 403.
                    return err(NmosError::new(
                        403,
                        "a subscription that is not persistent cannot be deleted",
                    ));
                }
                let gone = self.subscriptions.remove(i);
                self.closed.extend(gone.connections);
                HttpResponse::new(204)
            }
            ["subscriptions", _, "ws"] => self.read(
                req,
                err(NmosError::bad_request(
                    "this path is a WebSocket: connect with an Upgrade request",
                )),
            ),
            [kind] => match ResourceType::from_plural(kind) {
                Some(kind) => {
                    let get = match req.method {
                        "GET" | "HEAD" => self.get_list(req, v, kind, raw_query),
                        _ => HttpResponse::new(200),
                    };
                    self.read(req, get)
                }
                None => not_found("no such path"),
            },
            [kind, id] => match (ResourceType::from_plural(kind), id.parse::<Uuid>()) {
                (Some(kind), Ok(id)) => {
                    let get = match req.method {
                        "GET" | "HEAD" => self.get_one(v, kind, id, raw_query),
                        _ => HttpResponse::new(200),
                    };
                    self.read(req, get)
                }
                _ => not_found("no such resource"),
            },
            _ => not_found("no such path"),
        }
    }

    fn get_list(
        &self,
        req: &Request<'_>,
        v: ApiVersion,
        kind: ResourceType,
        raw_query: &str,
    ) -> HttpResponse {
        let q = match Query::parse(&query::pairs(raw_query), v) {
            Ok(q) => q,
            Err(e) => return err(e),
        };
        if q.ancestry.is_some() && !matches!(kind, ResourceType::Source | ResourceType::Flow) {
            return err(NmosError::new(
                501,
                "ancestry queries are for Sources and Flows",
            ));
        }
        let (found, latest) = self.select(kind, v, &q, q.order == Some(Order::Create));
        let limit = q
            .limit
            .unwrap_or(self.config.default_limit)
            .min(self.config.max_limit);
        let page = query::page(found, latest, q.since, q.until, limit);
        let shown: Vec<_> = (page.items.iter())
            .filter_map(|s| view_ref(kind, &s.data, s.api, v, q.downgrade))
            .collect();
        let mut r = HttpResponse::json(200, &shown);
        let host = req.host.unwrap_or(&self.config.default_host);
        let base = format!("http://{host}/x-nmos/query/{v}/{}", kind.plural());
        let link = |rel: &str, cursor: Option<(&str, TaiTime)>| {
            // Written again from their decoded form: nothing a client
            // put in its query can end the URL or the header value.
            let mut parts: Vec<String> = q
                .kept
                .iter()
                .map(|(k, val)| {
                    format!(
                        "{}={}",
                        query::encode(k),
                        query::encode(&query::decode(val, true))
                    )
                })
                .collect();
            if let Some((name, t)) = cursor {
                parts.push(format!("paging.{name}={t}"));
            }
            parts.push(format!("paging.limit={limit}"));
            format!("<{base}?{}>; rel=\"{rel}\"", parts.join("&"))
        };
        r.headers.push((
            "Link",
            [
                link("next", Some(("since", page.until))),
                link("prev", Some(("until", page.since))),
                link("first", Some(("since", TaiTime::default()))),
                link("last", None),
            ]
            .join(", "),
        ));
        r.headers.push(("X-Paging-Limit", limit.to_string()));
        r.headers.push(("X-Paging-Since", page.since.to_string()));
        r.headers.push(("X-Paging-Until", page.until.to_string()));
        if let Some(a) = &q.ancestry {
            r.headers
                .push(("X-Ancestry-Generations", a.generations.to_string()));
        }
        r
    }

    fn get_one(
        &self,
        v: ApiVersion,
        kind: ResourceType,
        id: Uuid,
        raw_query: &str,
    ) -> HttpResponse {
        let q = match Query::parse(&query::pairs(raw_query), v) {
            Ok(q) => q,
            Err(e) => return err(e),
        };
        let Some(s) = self.resources.get(&id).filter(|s| s.kind == kind) else {
            return not_found("no such resource");
        };
        match view_ref(kind, &s.data, s.api, v, q.downgrade) {
            Some(seen) => HttpResponse::json(200, &seen),
            None if s.api.major == v.major => {
                let mut r = err(NmosError::new(
                    409,
                    format!(
                        "the {} is registered at {}: ask there, or with query.downgrade",
                        kind.singular(),
                        s.api
                    ),
                ));
                r.headers.push((
                    "Location",
                    format!("/x-nmos/query/{}/{}/{id}", s.api, kind.plural()),
                ));
                r
            }
            None => not_found("no such resource"),
        }
    }

    fn post_subscription(&mut self, req: &Request<'_>, v: ApiVersion, now: Now) -> HttpResponse {
        let body = match json_body(req) {
            Ok(b) => b,
            Err(e) => return err(e),
        };
        if let Err(e) = self.validator.check(v, Schema::SubscriptionRequest, &body) {
            return err(NmosError::bad_request(
                "the subscription request does not meet the schema",
            )
            .with_debug(e));
        }
        let field = |k: &str| body.get(k);
        let kind = field("resource_path")
            .and_then(Value::as_str)
            .and_then(|p| p.strip_prefix('/'))
            .and_then(ResourceType::from_plural);
        let rate = field("max_update_rate_ms").and_then(Value::as_u64);
        let persist = field("persist").and_then(Value::as_bool);
        let params = field("params").and_then(Value::as_object);
        let (Some(kind), Some(rate), Some(persist), Some(params)) = (kind, rate, persist, params)
        else {
            return err(NmosError::bad_request(
                "a subscription needs resource_path, max_update_rate_ms (0 or more), persist and params",
            ));
        };
        // No TLS and no authorization yet: neither can be asked for
        // ("Subscriptions": 400 for a mode the API does not run in).
        for k in ["secure", "authorization"] {
            if field(k).and_then(Value::as_bool) == Some(true) {
                return err(NmosError::bad_request(format!(
                    "{k} subscriptions are not available from this Query API"
                )));
            }
        }
        if params.len() > self.config.max_subscription_params {
            return err(NmosError::bad_request(format!(
                "a subscription may hold {} query parameters at most",
                self.config.max_subscription_params
            )));
        }
        let pairs: Result<Vec<(String, String)>, NmosError> = params
            .iter()
            .map(|(k, val)| {
                let text = match val {
                    Value::String(s) => s.clone(),
                    Value::Number(_) | Value::Bool(_) => val.to_string(),
                    _ => {
                        return Err(NmosError::bad_request(format!(
                            "the value of the parameter {k} is not a string, a number or a boolean"
                        )))
                    }
                };
                Ok((k.clone(), text))
            })
            .collect();
        let q = match pairs.and_then(|p| Query::of_params(&p, v)) {
            Ok(q) => q,
            Err(e) => return err(e),
        };
        if q.ancestry.is_some() {
            return err(NmosError::new(
                501,
                "ancestry queries are not available in subscriptions",
            ));
        }
        // The address the asker itself reached the API at (its Host was
        // checked by the guard), never one kept from another client.
        let host = req.host.unwrap_or(&self.config.default_host).to_string();
        let answer = |s: &Subscription, status: u16| {
            let mut r = HttpResponse::json(status, &s.json(&host));
            r.headers.push((
                "Location",
                format!("/x-nmos/query/{v}/subscriptions/{}", s.id),
            ));
            r
        };
        let params: Map<String, Value> = params.clone();
        if let Some(same) = self.subscriptions.iter().find(|s| {
            s.api == v
                && s.kind == kind
                && s.persist == persist
                && s.max_update_rate_ms == rate
                && s.params == params
        }) {
            return answer(same, 200);
        }
        if self.subscriptions.len() >= self.config.max_subscriptions {
            return err(NmosError::new(503, "no more subscriptions can be held"));
        }
        self.made_subscriptions += 1;
        let id = Uuid::new_v5(
            &self.config.instance,
            format!("subscription:{}", self.made_subscriptions).as_bytes(),
        );
        let s = Subscription::new(id, v, kind, rate, persist, params, q, now.mono);
        let r = answer(&s, 201);
        self.subscriptions.push(s);
        r
    }
}
