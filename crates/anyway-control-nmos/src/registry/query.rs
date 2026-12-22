// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Query API's query parameters (IS-04 "APIs: Query Parameters"):
//! basic queries, downgrade, RQL, ancestry and paging.

use serde_json::Value;

use super::version::ApiVersion;
use crate::id::Uuid;
use crate::is05::NmosError;
use crate::tai::TaiTime;

/// The longest RQL expression read.
pub(crate) const MAX_RQL_BYTES: usize = 2048;
/// The deepest nesting of RQL calls read.
pub(crate) const MAX_RQL_DEPTH: usize = 16;
/// The most generations an ancestry query walks.
pub(crate) const MAX_GENERATIONS: usize = 64;
/// The generations walked when a query names none.
pub(crate) const DEFAULT_GENERATIONS: usize = 16;
/// The longest attribute path of a basic query or an RQL comparison, in
/// bytes. (The longest in IS-04 v1.3 is under 60.)
pub(crate) const MAX_PATH_BYTES: usize = 256;
/// The most parts (`a.b.c` has three) of an attribute path.
pub(crate) const MAX_PATH_DEPTH: usize = 16;
/// The longest value a basic query compares with, in bytes.
pub(crate) const MAX_VALUE_BYTES: usize = 2048;

/// A dotted attribute path, split once when the query is read, so that
/// matching a resource costs the path's depth and not its text again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Path(Vec<String>);

impl Path {
    /// 400 for a path over [`MAX_PATH_BYTES`] or [`MAX_PATH_DEPTH`].
    pub(crate) fn parse(text: &str) -> Result<Path, NmosError> {
        if text.len() > MAX_PATH_BYTES {
            return Err(NmosError::bad_request(format!(
                "an attribute path may be {MAX_PATH_BYTES} bytes at most"
            )));
        }
        let parts: Vec<String> = text.split('.').map(str::to_string).collect();
        if parts.len() > MAX_PATH_DEPTH {
            return Err(NmosError::bad_request(format!(
                "an attribute path may have {MAX_PATH_DEPTH} parts at most"
            )));
        }
        Ok(Path(parts))
    }
}

/// Splits a request target into its path and its raw query string.
pub(crate) fn split_target(target: &str) -> (&str, &str) {
    match target.split_once('?') {
        Some((path, query)) => (path, query.split('#').next().unwrap_or("")),
        None => (target.split('#').next().unwrap_or(""), ""),
    }
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes. `plus_is_space`: as in a form-encoded query string. A
/// `%` not followed by two hex digits is kept; bytes that are not UTF-8
/// become U+FFFD.
pub(crate) fn decode(raw: &str, plus_is_space: bool) -> String {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match (hex(b[i + 1]), hex(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            b'+' if plus_is_space => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The `key=value` pairs of a raw query string: keys decoded, values raw.
pub(crate) fn pairs(raw: &str) -> Vec<(String, String)> {
    raw.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k, true), v.to_string())
        })
        .collect()
}

/// Which timestamp pages are cut by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Order {
    /// The time of the last registration of the resource.
    Update,
    /// The time of its first registration.
    Create,
}

/// An ancestry query (Sources and Flows).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ancestry {
    pub id: Uuid,
    /// True for `children`, false for `parents`.
    pub children: bool,
    pub generations: usize,
}

/// The parsed query parameters of one request or subscription.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Query {
    /// Basic queries: a dotted path and the text its value must equal.
    pub filters: Vec<(Path, String)>,
    pub downgrade: Option<ApiVersion>,
    pub rql: Option<Rql>,
    pub ancestry: Option<Ancestry>,
    pub since: Option<TaiTime>,
    pub until: Option<TaiTime>,
    pub limit: Option<usize>,
    pub order: Option<Order>,
    /// The pairs other than `paging.since`, `paging.until` and
    /// `paging.limit`, raw, for the `Link` header.
    pub kept: Vec<(String, String)>,
}

/// A query key or value written for a URL: every byte but the unreserved
/// ones (RFC 3986 section 2.3) as `%XX`.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn bad(what: &str, value: &str) -> NmosError {
    NmosError::bad_request(format!("{what} is not valid")).with_debug(value.to_string())
}

fn unsupported(what: &str) -> NmosError {
    NmosError::new(501, format!("{what} is not supported"))
}

impl Query {
    /// Reads the pairs of a query string (values raw) for a request at API
    /// version `asked`. 400 for a value that cannot be read, 501 for a
    /// parameter this registry does not have.
    pub(crate) fn parse(raw: &[(String, String)], asked: ApiVersion) -> Result<Query, NmosError> {
        Query::read(raw, asked, true)
    }

    /// As [`parse`](Self::parse), for the `params` of a subscription:
    /// values that are already plain text (only an RQL expression is
    /// still decoded, part by part).
    pub(crate) fn of_params(
        params: &[(String, String)],
        asked: ApiVersion,
    ) -> Result<Query, NmosError> {
        Query::read(params, asked, false)
    }

    fn read(
        raw: &[(String, String)],
        asked: ApiVersion,
        encoded: bool,
    ) -> Result<Query, NmosError> {
        let mut q = Query::default();
        let mut ancestry_id = None;
        let mut ancestry_children = None;
        let mut ancestry_generations = None;
        for (key, raw_value) in raw {
            let value = if encoded {
                decode(raw_value, true)
            } else {
                raw_value.clone()
            };
            let paging = matches!(
                key.as_str(),
                "paging.since" | "paging.until" | "paging.limit"
            );
            if !paging {
                q.kept.push((key.clone(), raw_value.clone()));
            }
            match key.as_str() {
                "paging.since" => q.since = Some(value.parse().map_err(|_| bad(key, &value))?),
                "paging.until" => q.until = Some(value.parse().map_err(|_| bad(key, &value))?),
                "paging.limit" => {
                    // Zero is a page of nothing, with its cursors.
                    q.limit = Some(value.parse().map_err(|_| bad(key, &value))?);
                }
                "paging.order" => {
                    q.order = Some(match value.as_str() {
                        "update" => Order::Update,
                        "create" => Order::Create,
                        _ => return Err(bad(key, &value)),
                    })
                }
                "query.downgrade" => {
                    let d: ApiVersion = value.parse().map_err(|_| bad(key, &value))?;
                    if d.major != asked.major {
                        return Err(NmosError::bad_request(
                            "a downgrade cannot cross major API versions",
                        ));
                    }
                    q.downgrade = Some(d);
                }
                "query.rql" => q.rql = Some(Rql::parse(raw_value)?),
                "query.ancestry_id" => {
                    ancestry_id = Some(value.parse::<Uuid>().map_err(|_| bad(key, &value))?)
                }
                "query.ancestry_type" => {
                    ancestry_children = Some(match value.as_str() {
                        "children" => true,
                        "parents" => false,
                        _ => return Err(bad(key, &value)),
                    })
                }
                "query.ancestry_generations" => {
                    let n: usize = value.parse().map_err(|_| bad(key, &value))?;
                    if n == 0 || n > MAX_GENERATIONS {
                        return Err(NmosError::bad_request(format!(
                            "query.ancestry_generations must be 1 to {MAX_GENERATIONS}"
                        )));
                    }
                    ancestry_generations = Some(n);
                }
                k if k.starts_with("query.") || k.starts_with("paging.") => {
                    return Err(unsupported(k));
                }
                _ => {
                    if value.len() > MAX_VALUE_BYTES {
                        return Err(NmosError::bad_request(format!(
                            "the value of a query parameter may be {MAX_VALUE_BYTES} bytes at most"
                        )));
                    }
                    q.filters.push((Path::parse(key)?, value))
                }
            }
        }
        if let (Some(since), Some(until)) = (q.since, q.until) {
            if since > until {
                return Err(NmosError::bad_request(
                    "paging.since is later than paging.until",
                ));
            }
        }
        match (ancestry_id, ancestry_children) {
            (Some(id), Some(children)) => {
                q.ancestry = Some(Ancestry {
                    id,
                    children,
                    generations: ancestry_generations.unwrap_or(DEFAULT_GENERATIONS),
                })
            }
            (None, None) if ancestry_generations.is_none() => {}
            _ => {
                return Err(NmosError::bad_request(
                    "an ancestry query needs both query.ancestry_id and query.ancestry_type",
                ))
            }
        }
        Ok(q)
    }

    /// Whether a resource passes the basic queries and the RQL query.
    pub(crate) fn matches(&self, v: &Value) -> bool {
        self.filters.iter().all(|(path, want)| {
            let mut found = Vec::new();
            find(v, &path.0, &mut found);
            found.iter().any(|x| text_eq(x, want))
        }) && self.rql.as_ref().is_none_or(|r| r.matches(v))
    }
}

/// The values at a dotted path: into objects by key, through arrays to each
/// element; an array at the end gives its elements.
fn find<'a>(v: &'a Value, path: &[String], out: &mut Vec<&'a Value>) {
    match v {
        Value::Array(items) => {
            for item in items {
                find(item, path, out);
            }
        }
        _ if path.is_empty() => out.push(v),
        Value::Object(o) => {
            if let Some(next) = o.get(path[0].as_str()) {
                find(next, &path[1..], out);
            }
        }
        _ => {}
    }
}

fn text_eq(v: &Value, want: &str) -> bool {
    match v {
        Value::String(s) => s == want,
        Value::Number(n) => n.to_string() == want,
        Value::Bool(b) => want == if *b { "true" } else { "false" },
        Value::Null => want == "null",
        _ => false,
    }
}

/// A comparison operator of RQL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

/// A parsed RQL query: the operators IS-04 suggests ("Advanced (RQL)
/// Queries", "Constraints"), without `select()`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Rql {
    And(Vec<Rql>),
    Or(Vec<Rql>),
    Not(Box<Rql>),
    Compare(Op, Path, String),
    /// `in()`, or `out()` when the flag is true.
    In(Path, Vec<String>, bool),
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
}

fn syntax(at: usize) -> NmosError {
    NmosError::bad_request("query.rql could not be read").with_debug(format!("at byte {at}"))
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn expect(&mut self, c: u8) -> Result<(), NmosError> {
        if self.peek() == Some(c) {
            self.at += 1;
            Ok(())
        } else {
            Err(syntax(self.at))
        }
    }

    /// A value or a path: up to the next `,`, `(` or `)`, decoded. A
    /// `string:` prefix is dropped (every value is compared as text or as
    /// a number, by what the resource holds).
    fn token(&mut self) -> Result<String, NmosError> {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| !matches!(c, b',' | b'(' | b')'))
        {
            self.at += 1;
        }
        if self.at == start {
            return Err(syntax(start));
        }
        let raw = std::str::from_utf8(&self.b[start..self.at]).map_err(|_| syntax(start))?;
        let text = decode(raw, false);
        Ok(match text.strip_prefix("string:") {
            Some(rest) => rest.to_string(),
            None => text,
        })
    }

    fn call(&mut self, depth: usize) -> Result<Rql, NmosError> {
        if depth > MAX_RQL_DEPTH {
            return Err(NmosError::bad_request("query.rql is nested too deeply"));
        }
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        {
            self.at += 1;
        }
        let name = std::str::from_utf8(&self.b[start..self.at]).map_err(|_| syntax(start))?;
        if name.is_empty() {
            return Err(syntax(start));
        }
        let name = name.to_string();
        self.expect(b'(')?;
        let out = match name.as_str() {
            "and" | "or" => {
                let mut items = vec![self.call(depth + 1)?];
                while self.peek() == Some(b',') {
                    self.at += 1;
                    items.push(self.call(depth + 1)?);
                }
                if name == "and" {
                    Rql::And(items)
                } else {
                    Rql::Or(items)
                }
            }
            "not" => Rql::Not(Box::new(self.call(depth + 1)?)),
            "eq" | "ne" | "gt" | "ge" | "lt" | "le" => {
                let path = Path::parse(&self.token()?)?;
                self.expect(b',')?;
                let value = self.token()?;
                let op = match name.as_str() {
                    "eq" => Op::Eq,
                    "ne" => Op::Ne,
                    "gt" => Op::Gt,
                    "ge" => Op::Ge,
                    "lt" => Op::Lt,
                    _ => Op::Le,
                };
                Rql::Compare(op, path, value)
            }
            "in" | "out" => {
                let path = Path::parse(&self.token()?)?;
                self.expect(b',')?;
                self.expect(b'(')?;
                let mut values = vec![self.token()?];
                while self.peek() == Some(b',') {
                    self.at += 1;
                    values.push(self.token()?);
                }
                self.expect(b')')?;
                Rql::In(path, values, name == "out")
            }
            other => {
                return Err(NmosError::new(
                    501,
                    format!("the RQL operator {other}() is not supported"),
                ))
            }
        };
        self.expect(b')')?;
        Ok(out)
    }
}

fn order(v: &Value, want: &str) -> Option<std::cmp::Ordering> {
    match v {
        Value::Number(n) => n.as_f64()?.partial_cmp(&want.parse::<f64>().ok()?),
        Value::String(s) => match (s.parse::<TaiTime>(), want.parse::<TaiTime>()) {
            // Versions (`<seconds>:<nanoseconds>`) compare as times.
            (Ok(a), Ok(b)) => Some(a.cmp(&b)),
            _ => Some(s.as_str().cmp(want)),
        },
        _ => None,
    }
}

impl Rql {
    /// Parses the raw (still percent-encoded) value of `query.rql`.
    pub(crate) fn parse(raw: &str) -> Result<Rql, NmosError> {
        if raw.len() > MAX_RQL_BYTES {
            return Err(NmosError::bad_request("query.rql is too long"));
        }
        // The call structure is read before decoding, so that an encoded
        // comma or bracket in a value stays part of the value. A client
        // that encoded the brackets and commas of the structure too is
        // read after one decoding.
        let once = decode(raw, true);
        let text = if raw.contains('(') {
            raw
        } else {
            once.as_str()
        };
        let mut p = Parser {
            b: text.as_bytes(),
            at: 0,
        };
        let out = p.call(0)?;
        if p.at != p.b.len() {
            return Err(syntax(p.at));
        }
        Ok(out)
    }

    pub(crate) fn matches(&self, v: &Value) -> bool {
        match self {
            Rql::And(items) => items.iter().all(|i| i.matches(v)),
            Rql::Or(items) => items.iter().any(|i| i.matches(v)),
            Rql::Not(inner) => !inner.matches(v),
            Rql::Compare(op, path, want) => {
                let mut found = Vec::new();
                find(v, &path.0, &mut found);
                match op {
                    Op::Eq => found.iter().any(|x| text_eq(x, want)),
                    Op::Ne => !found.iter().any(|x| text_eq(x, want)),
                    _ => found.iter().any(|x| {
                        order(x, want).is_some_and(|o| match op {
                            Op::Gt => o.is_gt(),
                            Op::Ge => o.is_ge(),
                            Op::Lt => o.is_lt(),
                            _ => o.is_le(),
                        })
                    }),
                }
            }
            Rql::In(path, values, negate) => {
                let mut found = Vec::new();
                find(v, &path.0, &mut found);
                let any = found.iter().any(|x| values.iter().any(|w| text_eq(x, w)));
                any != *negate
            }
        }
    }
}

/// One page of a collection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page<T> {
    /// The items, newest first.
    pub items: Vec<T>,
    /// `X-Paging-Since`: every item is later than this.
    pub since: TaiTime,
    /// `X-Paging-Until`: no item is later than this.
    pub until: TaiTime,
}

/// Cuts a page from `sorted` (oldest first, by the paging timestamp), as
/// the examples of IS-04 "Pagination" do. `latest` is the newest timestamp
/// of the whole collection, before any filter.
pub(crate) fn page<T>(
    sorted: Vec<(TaiTime, T)>,
    latest: TaiTime,
    since: Option<TaiTime>,
    until: Option<TaiTime>,
    limit: usize,
) -> Page<T> {
    let zero = TaiTime::default();
    // An `until` later than anything held is the end of what is held: a
    // page that claimed to reach a time yet to come would make the client
    // skip what is registered before then.
    let until = until.map(|u| u.min(latest.max(since.unwrap_or(zero))));
    let mut within: Vec<(TaiTime, T)> = sorted
        .into_iter()
        .filter(|(t, _)| since.is_none_or(|s| *t > s) && until.is_none_or(|u| *t <= u))
        .collect();
    let truncated = within.len() > limit;
    let (since_out, until_out) = match since {
        // `since` takes precedence: the oldest `limit` after it.
        Some(s) => {
            within.truncate(limit);
            let until_out = if truncated {
                within.last().map_or(s, |(t, _)| *t)
            } else {
                until.unwrap_or(latest).max(s)
            };
            (s, until_out)
        }
        // The newest `limit` up to `until` (or the end).
        None => {
            let cut = within.len().saturating_sub(limit);
            let since_out = if limit == 0 {
                // Nothing is returned: the page is the empty range at
                // its upper end.
                until.unwrap_or(latest)
            } else if truncated {
                within[cut - 1].0
            } else {
                zero
            };
            within.drain(..cut);
            (since_out, until.unwrap_or(latest).max(since_out))
        }
    };
    within.reverse();
    Page {
        items: within.into_iter().map(|(_, v)| v).collect(),
        since: since_out,
        until: until_out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(n: u32) -> TaiTime {
        TaiTime::new(0, n).unwrap()
    }

    fn nodes(range: std::ops::RangeInclusive<u32>) -> Vec<(TaiTime, u32)> {
        range.map(|n| (t(n), n)).collect()
    }

    fn list(a: u32, b: u32) -> Vec<u32> {
        (b..=a).rev().collect()
    }

    // IS-04 "APIs: Query Parameters", "Pagination", Examples 1 to 5.
    #[test]
    fn paging_follows_the_specification_examples() {
        let p = page(nodes(1..=20), t(20), None, None, 10);
        assert_eq!((p.items, p.since, p.until), (list(20, 11), t(10), t(20)));
        let p = page(nodes(1..=20), t(20), None, None, 5);
        assert_eq!((p.items, p.since, p.until), (list(20, 16), t(15), t(20)));
        let p = page(nodes(1..=20), t(20), Some(t(4)), None, 10);
        assert_eq!((p.items, p.since, p.until), (list(14, 5), t(4), t(14)));
        let p = page(nodes(1..=20), t(20), None, Some(t(16)), 10);
        assert_eq!((p.items, p.since, p.until), (list(16, 7), t(6), t(16)));
        let p = page(nodes(1..=20), t(20), Some(t(4)), Some(t(16)), 10);
        assert_eq!((p.items, p.since, p.until), (list(14, 5), t(4), t(14)));
    }

    #[test]
    fn a_page_of_nothing_keeps_its_place() {
        let p = page(nodes(1..=20), t(20), Some(t(4)), None, 0);
        assert_eq!((p.items, p.since, p.until), (vec![], t(4), t(4)));
        let p = page(nodes(1..=20), t(20), None, None, 0);
        assert_eq!((p.items, p.since, p.until), (vec![], t(20), t(20)));
        let p = page(nodes(1..=20), t(20), None, Some(t(7)), 0);
        assert_eq!((p.items, p.since, p.until), (vec![], t(7), t(7)));
    }

    // The same page, "Edge Cases", Examples 1 to 4.
    #[test]
    fn paging_follows_the_edge_cases() {
        let p = page(nodes(21..=22), t(22), None, Some(t(20)), 10);
        assert_eq!((p.items, p.since, p.until), (vec![], t(0), t(20)));
        let p = page(nodes(19..=20), t(20), Some(t(20)), None, 10);
        assert_eq!((p.items, p.since, p.until), (vec![], t(20), t(20)));
        let p = page(vec![(t(15), 15)], t(20), None, None, 10);
        assert_eq!((p.items, p.since, p.until), (vec![15], t(0), t(20)));
        let p = page(Vec::<(TaiTime, u32)>::new(), t(20), None, None, 10);
        assert_eq!((p.items, p.since, p.until), (vec![], t(0), t(20)));
    }

    #[test]
    fn paging_walks_a_collection_both_ways_without_gaps() {
        // Forward from the start with the `next` cursor (since = until).
        let mut seen = Vec::new();
        let mut since = t(0);
        loop {
            let p = page(nodes(1..=23), t(23), Some(since), None, 10);
            if p.items.is_empty() {
                break;
            }
            seen.extend(p.items.iter().rev().copied());
            since = p.until;
        }
        assert_eq!(seen, (1..=23).collect::<Vec<_>>());
        // Backward from the end with the `prev` cursor (until = since).
        let mut seen = Vec::new();
        let mut until = None;
        loop {
            let p = page(nodes(1..=23), t(23), None, until, 10);
            if p.items.is_empty() {
                break;
            }
            seen.extend(p.items.iter().copied());
            until = Some(p.since);
        }
        assert_eq!(seen, (1..=23).rev().collect::<Vec<_>>());
    }

    fn parse(q: &str) -> Result<Query, NmosError> {
        Query::parse(&pairs(q), ApiVersion::V1_3)
    }

    #[test]
    fn basic_queries_reach_into_objects_and_arrays() {
        let node = json!({
            "label": "My Node",
            "tags": {"studio": ["HQ1", "HQ2"]},
            "services": [{"type": "urn:x-manufacturer:service:tally"}, {"type": "other"}],
            "subscription": {"active": true, "sender_id": null},
            "sample_rate": {"numerator": 48000},
        });
        for (q, want) in [
            ("label=My+Node", true),
            ("label=My%20Node", true),
            ("label=My", false),
            ("tags.studio=HQ2", true),
            ("tags.studio=HQ3", false),
            ("services.type=urn:x-manufacturer:service:tally", true),
            (
                "services.type=urn%3Ax-manufacturer%3Aservice%3Atally&label=My+Node",
                true,
            ),
            ("services.type=other&label=No", false),
            ("subscription.active=true", true),
            ("subscription.active=false", false),
            ("sample_rate.numerator=48000", true),
            ("no.such.key=1", false),
            ("tags=HQ1", false),
        ] {
            assert_eq!(parse(q).unwrap().matches(&node), want, "{q}");
        }
    }

    #[test]
    fn parameters_are_checked() {
        assert_eq!(parse("paging.limit=x").unwrap_err().code, 400);
        assert_eq!(parse("paging.limit=0").unwrap().limit, Some(0));
        assert_eq!(parse("paging.limit=-1").unwrap_err().code, 400);
        assert_eq!(parse("paging.since=12").unwrap_err().code, 400);
        assert_eq!(parse("paging.order=sideways").unwrap_err().code, 400);
        assert_eq!(
            parse("paging.since=2:0&paging.until=1:0").unwrap_err().code,
            400
        );
        assert!(parse("paging.since=1:0&paging.until=1:0").is_ok());
        assert_eq!(parse("query.downgrade=v2.0").unwrap_err().code, 400);
        assert_eq!(parse("query.downgrade=1.0").unwrap_err().code, 400);
        assert_eq!(parse("query.other=1").unwrap_err().code, 501);
        assert_eq!(parse("query.ancestry_id=x").unwrap_err().code, 400);
        assert_eq!(
            parse("query.ancestry_id=3b8be755-08ff-452b-b217-c9151eb21193")
                .unwrap_err()
                .code,
            400
        );
        let q = parse(
            "query.ancestry_id=3b8be755-08ff-452b-b217-c9151eb21193&query.ancestry_type=children",
        )
        .unwrap();
        assert_eq!(q.ancestry.unwrap().generations, DEFAULT_GENERATIONS);
        let q = parse("paging.limit=5&label=a&paging.order=create&query.downgrade=v1.1").unwrap();
        assert_eq!(q.limit, Some(5));
        assert_eq!(q.order, Some(Order::Create));
        assert_eq!(q.downgrade, Some(ApiVersion::V1_1));
        assert_eq!(q.kept.len(), 3);
    }

    #[test]
    fn rql_reads_the_suggested_operators() {
        let source = json!({
            "format": "urn:x-nmos:format:video",
            "tags": {"location": ["Salford"]},
            "version": "1441716120:318744030",
            "channels": [{"label": "L"}, {"label": "R"}],
            "bit_depth": 24,
            "label": "a,b (c)",
        });
        for (q, want) in [
            ("eq(format,urn%3Ax-nmos%3Aformat%3Avideo)", true),
            ("eq(format,urn:x-nmos:format:video)", true),
            ("ne(format,urn%3Ax-nmos%3Aformat%3Avideo)", false),
            (
                "and(eq(format,urn%3Ax-nmos%3Aformat%3Avideo),in(tags.location,(Salford,London)))",
                true,
            ),
            (
                "and(eq(format,urn%3Ax-nmos%3Aformat%3Aaudio),in(tags.location,(Salford,London)))",
                false,
            ),
            ("or(eq(format,x),out(tags.location,(Leeds,London)))", true),
            ("not(eq(channels.label,R))", false),
            ("gt(bit_depth,16)", true),
            ("le(bit_depth,16)", false),
            ("ge(bit_depth,24)", true),
            ("lt(version,1441716120:318744031)", true),
            ("gt(version,1441716120:4)", true),
            ("gt(version,1441716121:0)", false),
            ("eq(label,a%2Cb%20%28c%29)", true),
            ("eq(bit_depth,string:24)", true),
            ("eq%28bit_depth%2C24%29", true),
        ] {
            let r = Rql::parse(q).unwrap_or_else(|e| panic!("{q}: {e:?}"));
            assert_eq!(r.matches(&source), want, "{q}");
        }
        for (q, code) in [
            ("eq(format", 400),
            ("eq(format,)", 400),
            ("eq(format,a))", 400),
            ("(a)", 400),
            ("", 400),
            ("select(id)", 501),
            ("sort(+id)", 501),
            ("matches(label,a)", 501),
        ] {
            assert_eq!(Rql::parse(q).unwrap_err().code, code, "{q}");
        }
        let deep = "not(".repeat(MAX_RQL_DEPTH + 2) + "eq(a,b)" + &")".repeat(MAX_RQL_DEPTH + 2);
        assert_eq!(Rql::parse(&deep).unwrap_err().code, 400);
        assert_eq!(
            Rql::parse(&"a".repeat(MAX_RQL_BYTES + 1)).unwrap_err().code,
            400
        );
    }

    #[test]
    fn decoding_keeps_what_is_not_an_escape() {
        assert_eq!(decode("a%2", true), "a%2");
        assert_eq!(decode("%zz+%41", true), "%zz A");
        assert_eq!(decode("a+b", false), "a+b");
        assert_eq!(decode("%ff", true), "\u{fffd}");
        assert_eq!(decode("%", true), "%");
    }
}
