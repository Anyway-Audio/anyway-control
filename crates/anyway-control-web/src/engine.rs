// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! [`Engine`]: a [`Session`] behind the JavaScript-facing API, every value
//! crossing as JSON text, names instead of IDs. The wasm exports
//! (feature `wasm`) are this type, one call each, with the text turned
//! into JavaScript values by `JSON.parse`; here it is plain Rust, tested
//! natively.

use crate::json::{self, Json, Obj};
use crate::session::{Answered, Event, Options, Reason, RequestId, Session, State, TransportId};
use crate::value;
use anyway_control_client::generic;
use anyway_control_client::mirror::{Change, ObjectEntry, PropertyEntry, ValueState};
use anyway_control_client::model::{
    ClassInfo, EventId, EventInfo, MethodId, MethodInfo, PropertyId, PropertyInfo, TypeDesc,
};
use anyway_control_client::ocp1::{decode_value, Reader, Value};
use anyway_control_client::{property_changed, Error, Notification};

/// The largest whole number a JavaScript number holds exactly, 2^53 - 1.
pub const MAX_SAFE: u64 = (1 << 53) - 1;

/// A JavaScript number given for `what` as a whole number in `0..=max`:
/// an error for NaN, an infinity, a negative number, a fraction, or one
/// past `max` (JavaScript's own conversion would wrap these silently).
pub fn whole(what: &str, n: f64, max: u64) -> Result<u64, String> {
    let max = max.min(MAX_SAFE);
    if n.is_nan() {
        Err(format!("{what}: expected a whole number, given NaN"))
    } else if n.is_infinite() {
        Err(format!("{what}: expected a whole number, given {n}"))
    } else if n < 0.0 {
        Err(format!("{what}: {n} is negative"))
    } else if n.fract() != 0.0 {
        Err(format!("{what}: {n} is not a whole number"))
    } else if n > max as f64 {
        Err(format!("{what}: {n} is more than {max}"))
    } else {
        Ok(n as u64)
    }
}

/// The host's clock (`performance.now()`) in whole milliseconds, the
/// fraction dropped: `performance.now()` has one, so it is not an error
/// here. NaN, an infinity, a negative time or one past 2^53 - 1 is.
pub fn time(now: f64) -> Result<u64, String> {
    whole(
        "now",
        if now.is_finite() { now.floor() } else { now },
        MAX_SAFE,
    )
}

/// An object number (or a transport ID): `0..=4294967295`.
fn u32_arg(what: &str, n: f64) -> Result<u32, String> {
    whole(what, n, u64::from(u32::MAX)).map(|v| v as u32)
}

fn ono_arg(n: f64) -> Result<u32, String> {
    u32_arg("ono", n)
}

/// What a request was for: how to name its answer's values.
enum Asked {
    Property(&'static PropertyInfo),
    Method(&'static MethodInfo),
    Raw,
}

/// One device for a web page. See the crate's README, "The JavaScript
/// API", for each method's JSON.
pub struct Engine {
    session: Session,
    /// What each open request was for (a vector: few, and a map type
    /// costs its own code in the module).
    asked: Vec<(RequestId, Asked)>,
    /// The session's role on the device, when the host knows it
    /// ([`Engine::set_role`]): carried by every refusal.
    role: Option<&'static str>,
}

/// `class` and its ancestors, nearest first.
fn lineage(class: &'static ClassInfo) -> impl Iterator<Item = &'static ClassInfo> {
    std::iter::successors(Some(class), |c| c.parent)
}

/// `"4.1"` as a level and an index.
fn dotted(spec: &str) -> Option<(u16, u16)> {
    let (l, i) = spec.split_once('.')?;
    Some((l.parse().ok()?, i.parse().ok()?))
}

/// A property of `class` by name (`"Gain"`, `"OcaGain.Gain"`) or ID
/// (`"4.1"`).
pub fn property_of(class: &'static ClassInfo, spec: &str) -> Result<&'static PropertyInfo, String> {
    let found = match dotted(spec) {
        Some((level, index)) => generic::property_by_id(class, PropertyId { level, index }),
        None => generic::property_by_name(class, spec),
    };
    found.ok_or_else(|| format!("{} has no property \"{spec}\"", class.name))
}

/// A method of `class` by name (`"SetGain"`) or ID (`"4.2"`).
pub fn method_of(class: &'static ClassInfo, spec: &str) -> Result<&'static MethodInfo, String> {
    let found = match dotted(spec) {
        Some((level, index)) => {
            let id = MethodId { level, index };
            lineage(class).find_map(|c| {
                c.methods
                    .iter()
                    .filter(|m| m.id == id)
                    .min_by_key(|m| m.alias_of.is_some())
            })
        }
        None => generic::method_by_name(class, spec).map(|(_, m)| m),
    };
    found.ok_or_else(|| format!("{} has no method \"{spec}\"", class.name))
}

/// An event of `class` by name (`"PropertyChanged"`) or ID (`"1.1"`).
pub fn event_of(class: &'static ClassInfo, spec: &str) -> Result<&'static EventInfo, String> {
    let found = match dotted(spec) {
        Some((level, index)) => {
            let id = EventId { level, index };
            lineage(class).find_map(|c| c.events.iter().find(|e| e.id == id))
        }
        None => lineage(class).find_map(|c| {
            c.events
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(spec) && e.alias_of.is_none())
        }),
    };
    found.ok_or_else(|| format!("{} has no event \"{spec}\"", class.name))
}

fn id_text(level: u16, index: u16) -> String {
    format!("{level}.{index}")
}

fn opt_str(o: &mut Obj<'_>, name: &str, s: Option<&str>) {
    match s {
        Some(s) => {
            o.str(name, s);
        }
        None => {
            o.raw(name, "null");
        }
    }
}

fn error_text(e: &Error) -> String {
    e.to_string()
}

/// `"property", "id", "state"` and, as the state has them, `"value"`,
/// `"error"`, `"min"`, `"max"`: a watched property's members.
fn entry_members(o: &mut Obj<'_>, p: &PropertyEntry) {
    o.str("property", p.info.name)
        .str("id", &id_text(p.info.id.level, p.info.id.index));
    let ty = Some(&p.info.ty);
    match &p.state {
        ValueState::Current(v) => {
            o.str("state", "current");
            value::write(o.key("value"), v, ty);
        }
        ValueState::Stale(v) => {
            o.str("state", "stale");
            value::write(o.key("value"), v, ty);
        }
        ValueState::Unreadable(e) => {
            o.str("state", "unreadable");
            json::error_members(o, e);
        }
        ValueState::NotRead => {
            o.str("state", "notRead");
        }
        _ => {
            o.str("state", "unknown");
        }
    }
    if let Some(min) = &p.min {
        value::write(o.key("min"), min, ty);
    }
    if let Some(max) = &p.max {
        value::write(o.key("max"), max, ty);
    }
}

fn write_object(out: &mut String, e: &ObjectEntry, path: Option<&str>) {
    let mut o = Obj::new(out);
    o.num("ono", e.ono);
    opt_str(&mut o, "path", path);
    opt_str(&mut o, "role", e.role.as_deref());
    opt_str(&mut o, "label", e.label.as_deref());
    o.str("class", e.class.name);
    value::write(o.key("classId"), &Value::ClassId(e.class_id.clone()), None);
    o.bool("exactClass", e.exact_class);
    match e.owner {
        Some(owner) => o.num("owner", owner),
        None => o.raw("owner", "null"),
    };
    match &e.members {
        Some(m) => {
            let list = Value::List(m.iter().map(|&n| Value::U32(n)).collect());
            value::write(o.key("members"), &list, None);
        }
        None => {
            o.raw("members", "null");
        }
    }
    o.bool("membersRead", e.members_read)
        .bool("watched", e.watched)
        .bool("followed", e.followed);
    o.end();
}

/// The JSON of `options` (all members optional): `keepAliveMs`,
/// `commandTimeoutMs`, `firstRetryMs`, `maxRetryMs`, `connectTimeoutMs`,
/// `reconnect`, `seed`, `maxObjects`, `maxTotalBytes`, `readLabels`,
/// `recheckMs`, `quietRecheckMs`, `maxEvents`, `maxChanges` (the mirror's change feed). `seed` replaces the `seed` given (the wasm exports give
/// a random one).
pub fn options_from_json(text: &str, seed: u64) -> Result<Options, String> {
    let mut options = Options::new(seed);
    if text.trim().is_empty() {
        return Ok(options);
    }
    let j = json::parse(text)?;
    let Json::Object(members) = &j else {
        return Err("options: expected an object".into());
    };
    for (name, v) in members {
        let what = format!("options.{name}");
        let num = || match v.as_f64() {
            Some(f) => whole(&what, f, MAX_SAFE),
            None => Err(format!("{what}: expected a whole number")),
        };
        // A size: within the target's usize too (32 bits in wasm32), so
        // that 2^32 is an error there, not 0.
        let size = || match v.as_f64() {
            Some(f) => whole(&what, f, usize::MAX as u64).map(|n| n as usize),
            None => Err(format!("{what}: expected a whole number")),
        };
        let flag = || match v {
            Json::Bool(b) => Ok(*b),
            _ => Err(format!("options.{name}: expected a boolean")),
        };
        match name.as_str() {
            "keepAliveMs" => {
                options.limits.keep_alive_ms = match v.as_f64() {
                    Some(f) => u32_arg(&what, f)?,
                    None => return Err(format!("{what}: expected a whole number")),
                }
            }
            "commandTimeoutMs" => options.limits.command_timeout_ms = num()?,
            "firstRetryMs" => options.first_retry_ms = num()?,
            "maxRetryMs" => options.max_retry_ms = num()?,
            "connectTimeoutMs" => options.connect_timeout_ms = num()?,
            "reconnect" => options.reconnect = flag()?,
            "seed" => options.seed = num()?,
            "maxObjects" => options.mirror.max_objects = size()?,
            "maxTotalBytes" => options.mirror.max_total_bytes = size()?,
            "maxChanges" => options.mirror.max_changes = size()?,
            "readLabels" => options.mirror.read_labels = flag()?,
            "recheckMs" => options.mirror.recheck_ms = num()?,
            "quietRecheckMs" => options.mirror.quiet_recheck_ms = num()?,
            "maxEvents" => options.max_events = size()?,
            other => return Err(format!("options: unknown member \"{other}\"")),
        }
    }
    Ok(options)
}

impl Engine {
    /// A session made at `now` with the options in `options` (JSON text,
    /// see [`options_from_json`]; empty for the defaults), its jitter
    /// seeded by `seed` unless the options give one.
    pub fn new(options: &str, seed: u64, now: f64) -> Result<Engine, String> {
        Engine::with_options(options_from_json(options, seed)?, now)
    }

    /// A session made at `now` with `options`.
    pub fn with_options(options: Options, now: f64) -> Result<Engine, String> {
        Ok(Engine {
            session: Session::new(options, time(now)?),
            asked: Vec::new(),
            role: None,
        })
    }

    /// Tells the engine the session's role on the device, as the device
    /// said it: `"viewer"`, `"operator"` or `"admin"`, or `""` for not
    /// known (the default). Every refusal the engine reports then carries
    /// it (`"role"`), so that the page can say why and grey what the role
    /// cannot use. The engine does not ask the device itself: AES70 has no
    /// method for it. (Provisional.)
    pub fn set_role(&mut self, role: &str) -> Result<(), String> {
        self.role = match role {
            "" => None,
            "viewer" => Some("viewer"),
            "operator" => Some("operator"),
            "admin" => Some("admin"),
            _ => return Err(format!("role: {role:?} is not viewer, operator or admin")),
        };
        Ok(())
    }

    /// `"refused"` (`"permissionDenied"` or `"locked"`) and `"role"` (the
    /// session's, or `null`), when `e` is a refusal; nothing otherwise.
    fn refusal_members(&self, o: &mut Obj<'_>, e: &Error) {
        if let Some(r) = e.refusal() {
            o.str("refused", r.name());
            opt_str(o, "role", self.role);
        }
    }

    /// The session underneath.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The transport wanted open, as a number; `None` for none.
    pub fn transport(&self) -> Option<u32> {
        self.session.transport().map(TransportId::get)
    }

    pub fn opened(&mut self, transport: f64, now: f64) -> Result<(), String> {
        let id = u32_arg("transport", transport)?;
        self.session.transport_opened(id.into(), time(now)?);
        Ok(())
    }

    pub fn receive(&mut self, transport: f64, bytes: &[u8], now: f64) -> Result<(), String> {
        let id = u32_arg("transport", transport)?;
        self.session.receive(id.into(), bytes, time(now)?);
        Ok(())
    }

    pub fn closed(&mut self, transport: f64, now: f64) -> Result<(), String> {
        let id = u32_arg("transport", transport)?;
        self.session.transport_closed(id.into(), time(now)?);
        Ok(())
    }

    pub fn transmit(&mut self) -> Vec<u8> {
        self.session.transmit()
    }

    pub fn handle_timeout(&mut self, now: f64) -> Result<(), String> {
        self.session.handle_timeout(time(now)?);
        Ok(())
    }

    /// The next deadline in the host's milliseconds.
    pub fn next_deadline(&self) -> Option<f64> {
        self.session.next_deadline().map(|t| t as f64)
    }

    pub fn retry_now(&mut self, now: f64) -> Result<(), String> {
        self.session.retry_now(time(now)?);
        Ok(())
    }

    /// The keep-alive interval, `0..=4294967295` ms.
    pub fn set_keep_alive(&mut self, ms: f64, now: f64) -> Result<(), String> {
        let ms = u32_arg("ms", ms)?;
        self.session.set_keep_alive(ms, time(now)?);
        Ok(())
    }

    pub fn close(&mut self, now: f64) -> Result<(), String> {
        self.session.close(time(now)?);
        Ok(())
    }

    /// `{"state": "waiting", "reason": "...", "retryAt": 1234,
    /// "failedAttempts": 2, "keepAliveMs": 1000, "truncated": false,
    /// "droppedNotifications": 0, "droppedEvents": 0}`; `reason` and
    /// `retryAt` are `null` when there is none.
    pub fn state(&self) -> String {
        let s = &self.session;
        let mut out = String::new();
        let mut o = Obj::new(&mut out);
        o.str("state", s.state().name());
        opt_str(
            &mut o,
            "reason",
            s.reason().map(Reason::to_string).as_deref(),
        );
        match s.retry_at() {
            Some(t) => o.num("retryAt", t),
            None => o.raw("retryAt", "null"),
        };
        o.num("failedAttempts", s.failed_attempts())
            .num("keepAliveMs", s.keep_alive_ms())
            .bool("truncated", s.mirror().truncated())
            .num("droppedNotifications", s.dropped_notifications())
            .num("droppedEvents", s.dropped_events());
        o.end();
        out
    }

    /// `{"name", "model", "manufacturer", "serial", "version"}`, empty
    /// strings until read.
    pub fn identity(&self) -> String {
        let id = self.session.mirror().identity();
        let mut out = String::new();
        let mut o = Obj::new(&mut out);
        o.str("name", &id.name)
            .str("model", &id.model)
            .str("manufacturer", &id.manufacturer)
            .str("serial", &id.serial)
            .str("version", &id.version);
        o.end();
        out
    }

    /// The object at role path `path` (`"Ch 1/Gain"`).
    pub fn find(&self, path: &str) -> Result<u32, String> {
        self.session
            .mirror()
            .find(path)
            .map_err(|e| format!("\"{path}\": {e}"))
    }

    /// Moves when an object comes or goes, a role or a member list
    /// changes: rebuild what `objects()` gave only then.
    pub fn tree_generation(&self) -> f64 {
        self.session.mirror().tree_generation() as f64
    }

    /// Every object the mirror holds, in object-number order, each as
    /// [`Engine::object`] gives it, with its role path (`null` for one
    /// that has none that names it alone).
    pub fn objects(&self) -> String {
        let mirror = self.session.mirror();
        let paths = mirror.role_paths();
        let mut out = String::from("[");
        for (i, e) in mirror.objects().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write_object(&mut out, e, paths.get(&e.ono).map(String::as_str));
        }
        out.push(']');
        out
    }

    /// `{"ono", "path", "role", "label", "class", "classId", "exactClass",
    /// "owner", "members", "membersRead", "watched", "followed"}`, or
    /// `null` for an object the mirror does not hold.
    pub fn object(&self, ono: f64) -> Result<String, String> {
        let mirror = self.session.mirror();
        Ok(match mirror.object(ono_arg(ono)?) {
            Some(e) => {
                let mut out = String::new();
                write_object(&mut out, e, None);
                out
            }
            None => "null".into(),
        })
    }

    /// The class of object `ono` as the model has it: `{"name",
    /// "classId", "properties": [{"name", "id", "type", "get", "set"}],
    /// "methods": [{"name", "id", "inputs": [{"name", "type"}],
    /// "outputs"}], "events": [{"name", "id", "type"}]}`, ancestors'
    /// members included, nearest class last.
    pub fn class(&self, ono: f64) -> Result<String, String> {
        let ono = ono_arg(ono)?;
        let entry = self
            .session
            .mirror()
            .object(ono)
            .ok_or_else(|| format!("no object {ono}"))?;
        let mut classes: Vec<&'static ClassInfo> = lineage(entry.class).collect();
        classes.reverse();
        let mut out = String::new();
        let mut o = Obj::new(&mut out);
        o.str("name", entry.class.name);
        let class_id = Value::ClassId(entry.class.class_id.to_vec());
        value::write(o.key("classId"), &class_id, None);
        let list = |out: &mut String, items: &mut dyn Iterator<Item = String>| {
            out.push('[');
            for (i, item) in items.enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&item);
            }
            out.push(']');
        };
        let params = |ps: &[anyway_control_client::model::ParamInfo]| {
            let mut out = String::from("[");
            for (i, p) in ps.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let mut o = Obj::new(&mut out);
                o.str("name", p.name).str("type", p.type_name);
                o.end();
            }
            out.push(']');
            out
        };
        list(
            o.key("properties"),
            &mut classes
                .iter()
                .flat_map(|c| c.properties.iter().filter(|p| p.alias_of.is_none()))
                .map(|p| {
                    let mut s = String::new();
                    let mut o = Obj::new(&mut s);
                    o.str("name", p.name)
                        .str("id", &id_text(p.id.level, p.id.index))
                        .str("type", p.type_name)
                        .bool("get", p.getter.is_some())
                        .bool("set", p.setter.is_some());
                    o.end();
                    s
                }),
        );
        list(
            o.key("methods"),
            &mut classes
                .iter()
                .flat_map(|c| c.methods.iter().filter(|m| m.alias_of.is_none()))
                .map(|m| {
                    let mut s = String::new();
                    let mut o = Obj::new(&mut s);
                    o.str("name", m.name)
                        .str("id", &id_text(m.id.level, m.id.index))
                        .raw("inputs", &params(m.inputs))
                        .raw("outputs", &params(m.outputs));
                    o.end();
                    s
                }),
        );
        list(
            o.key("events"),
            &mut classes
                .iter()
                .flat_map(|c| c.events.iter().filter(|e| e.alias_of.is_none()))
                .map(|e| {
                    let mut s = String::new();
                    let mut o = Obj::new(&mut s);
                    o.str("name", e.name)
                        .str("id", &id_text(e.id.level, e.id.index))
                        .str("type", e.data_type_name);
                    o.end();
                    s
                }),
        );
        o.end();
        Ok(out)
    }

    pub fn watch(&mut self, ono: f64, now: f64) -> Result<(), String> {
        let ono = ono_arg(ono)?;
        self.session.watch(ono, time(now)?);
        Ok(())
    }

    pub fn unwatch(&mut self, ono: f64, now: f64) -> Result<(), String> {
        let ono = ono_arg(ono)?;
        self.session.unwatch(ono, time(now)?);
        Ok(())
    }

    pub fn watch_all(&mut self, now: f64) -> Result<(), String> {
        self.session.watch_all(time(now)?);
        Ok(())
    }

    fn class_of(&self, ono: u32) -> Result<&'static ClassInfo, String> {
        self.session
            .mirror()
            .object(ono)
            .map(|o| o.class)
            .ok_or_else(|| format!("no object {ono}"))
    }

    /// A watched property's value as the mirror holds it: `{"property",
    /// "id", "state", "value", "min", "max"}`; an error for an object not held or not watched.
    pub fn value(&self, ono: f64, property: &str) -> Result<String, String> {
        let ono = ono_arg(ono)?;
        let class = self.class_of(ono)?;
        let p = property_of(class, property)?;
        let entry = self
            .session
            .mirror()
            .object(ono)
            .and_then(|o| o.property(p.id))
            .ok_or_else(|| format!("object {ono} is not watched"))?;
        let mut out = String::new();
        let mut o = Obj::new(&mut out);
        entry_members(&mut o, entry);
        o.end();
        Ok(out)
    }

    /// Writes `value` (JSON text) to a property through the mirror.
    pub fn set(&mut self, ono: f64, property: &str, value: &str, now: f64) -> Result<(), String> {
        let ono = ono_arg(ono)?;
        let now = time(now)?;
        let class = self.class_of(ono)?;
        let p = property_of(class, property)?;
        let v = value::from_json(&json::parse(value)?, &p.ty)?;
        self.session
            .set(ono, p.id, v, now)
            .map_err(|e| error_text(&e))
    }

    /// Reads a property once; the answer comes in `take_changes`.
    pub fn read(&mut self, ono: f64, property: &str, now: f64) -> Result<u32, String> {
        let ono = ono_arg(ono)?;
        let now = time(now)?;
        let class = self.class_of(ono)?;
        let p = property_of(class, property)?;
        let r = self
            .session
            .read(ono, p.id, now)
            .map_err(|e| error_text(&e))?;
        self.asked.push((r, Asked::Property(p)));
        Ok(r.get())
    }

    /// Calls a method with `args`, a JSON array of its inputs in model
    /// order; the answer comes in `take_changes`.
    pub fn call(&mut self, ono: f64, method: &str, args: &str, now: f64) -> Result<u32, String> {
        let ono = ono_arg(ono)?;
        let now = time(now)?;
        let class = self.class_of(ono)?;
        let m = method_of(class, method)?;
        let args = if args.trim().is_empty() {
            Json::Array(Vec::new())
        } else {
            json::parse(args)?
        };
        let Json::Array(items) = &args else {
            return Err(format!("{}: the arguments are an array", m.name));
        };
        if items.len() != m.inputs.len() {
            return Err(format!(
                "{} takes {} inputs, given {}",
                m.name,
                m.inputs.len(),
                items.len()
            ));
        }
        let mut inputs = Vec::with_capacity(items.len());
        for (j, p) in items.iter().zip(m.inputs) {
            inputs.push(value::from_json(j, &p.ty).map_err(|e| format!("{}: {e}", p.name))?);
        }
        let r = self
            .session
            .call(ono, m, &inputs, now)
            .map_err(|e| error_text(&e))?;
        self.asked.push((r, Asked::Method(m)));
        Ok(r.get())
    }

    /// Calls method `level.index` with parameters already encoded.
    pub fn call_raw(
        &mut self,
        ono: f64,
        level: f64,
        index: f64,
        param_count: f64,
        params: &[u8],
        now: f64,
    ) -> Result<u32, String> {
        let ono = ono_arg(ono)?;
        let level = whole("level", level, u16::MAX.into())? as u16;
        let index = whole("index", index, u16::MAX.into())? as u16;
        let param_count = whole("paramCount", param_count, u8::MAX.into())? as u8;
        let now = time(now)?;
        let r = self
            .session
            .call_raw(
                ono,
                MethodId { level, index },
                param_count,
                params.to_vec(),
                now,
            )
            .map_err(|e| error_text(&e))?;
        self.asked.push((r, Asked::Raw));
        Ok(r.get())
    }

    /// Subscribes to an event by name or ID (`"1.1"`; an ID for an object
    /// the mirror does not hold yet).
    pub fn subscribe(&mut self, ono: f64, event: &str, now: f64) -> Result<(), String> {
        let ono = ono_arg(ono)?;
        let now = time(now)?;
        let id = self.event_id(ono, event)?;
        self.session
            .subscribe(ono, id, now)
            .map_err(|e| error_text(&e))
    }

    pub fn unsubscribe(&mut self, ono: f64, event: &str, now: f64) -> Result<(), String> {
        let ono = ono_arg(ono)?;
        let now = time(now)?;
        let id = self.event_id(ono, event)?;
        self.session.unsubscribe(ono, id, now);
        Ok(())
    }

    fn event_id(&self, ono: u32, event: &str) -> Result<EventId, String> {
        if let Some((level, index)) = dotted(event) {
            return Ok(EventId { level, index });
        }
        Ok(event_of(self.class_of(ono)?, event)?.id)
    }

    /// Every event waiting, as a JSON array of objects, each with a
    /// `type`; see the README, "Changes".
    pub fn take_changes(&mut self) -> String {
        let mut out = String::from("[");
        let mut first = true;
        while let Some(event) = self.session.poll_event() {
            if !std::mem::take(&mut first) {
                out.push(',');
            }
            self.write_event(&mut out, &event);
        }
        out.push(']');
        out
    }

    fn write_event(&mut self, out: &mut String, event: &Event) {
        let mut o = Obj::new(out);
        match event {
            Event::State {
                state,
                reason,
                retry_at,
            } => {
                o.str("type", "state").str("state", state.name());
                if matches!(state, State::Waiting | State::Closed) {
                    let reason = reason.as_ref().map(Reason::to_string);
                    opt_str(&mut o, "reason", reason.as_deref());
                }
                if let Some(t) = retry_at {
                    o.num("retryAt", t);
                }
            }
            Event::Dropped {
                notifications,
                events,
            } => {
                o.str("type", "dropped")
                    .num("notifications", notifications)
                    .num("events", events);
            }
            Event::Lapse { due, now } => {
                o.str("type", "lapse")
                    .num("due", due)
                    .num("now", now)
                    .num("lateMs", now.saturating_sub(*due));
            }
            Event::Answer { request, result } => {
                o.str("type", "answer").num("request", request.get());
                let asked = self
                    .asked
                    .iter()
                    .position(|(r, _)| r == request)
                    .map(|at| self.asked.swap_remove(at).1);
                match result {
                    Err(e) => {
                        o.bool("ok", false);
                        json::error_members(&mut o, e);
                        self.refusal_members(&mut o, e);
                    }
                    Ok(Answered::Reading(r)) => {
                        o.bool("ok", true);
                        let ty = match asked {
                            Some(Asked::Property(p)) => Some(&p.ty),
                            _ => None,
                        };
                        value::write(o.key("value"), &r.value, ty);
                        if let Some(min) = &r.min {
                            value::write(o.key("min"), min, ty);
                        }
                        if let Some(max) = &r.max {
                            value::write(o.key("max"), max, ty);
                        }
                    }
                    Ok(Answered::Outputs(values)) => {
                        o.bool("ok", true);
                        let outputs = match asked {
                            Some(Asked::Method(m)) => m.outputs,
                            _ => &[],
                        };
                        let out = o.key("outputs");
                        out.push('[');
                        for (i, v) in values.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            value::write(out, v, outputs.get(i).map(|p| &p.ty));
                        }
                        out.push(']');
                    }
                    Ok(Answered::Raw(a)) => {
                        o.bool("ok", true).num("paramCount", a.param_count);
                        value::write(o.key("bytes"), &Value::Bytes(a.params.clone()), None);
                    }
                    // A kind of answer added to the session later.
                    Ok(_) => {
                        o.bool("ok", true);
                    }
                }
            }
            Event::Subscribed {
                emitter,
                event,
                result,
            } => {
                o.str("type", "subscribed")
                    .num("ono", emitter)
                    .str("event", &id_text(event.level, event.index));
                match result {
                    Ok(()) => {
                        o.bool("ok", true);
                    }
                    Err(e) => {
                        o.bool("ok", false);
                        json::error_members(&mut o, e);
                        self.refusal_members(&mut o, e);
                    }
                };
            }
            Event::Notification(n) => {
                o.str("type", "notification").num("ono", n.emitter);
                self.write_notification(&mut o, n);
            }
            Event::Mirror(change) => self.write_change(&mut o, change),
            // A kind of event added to the session later.
            _ => {
                o.str("type", "unknown");
            }
        }
        o.end();
    }

    fn write_notification(&self, o: &mut Obj<'_>, n: &Notification) {
        o.str("event", &id_text(n.event.level, n.event.index));
        let class = self.session.mirror().object(n.emitter).map(|e| e.class);
        let raw = |o: &mut Obj<'_>| {
            value::write(o.key("data"), &Value::Bytes(n.data.clone()), None);
        };
        if n.exception {
            o.bool("exception", true);
            raw(o);
            return;
        }
        let Some(class) = class else {
            raw(o);
            return;
        };
        if n.event == (EventId { level: 1, index: 1 }) {
            if let Ok((id, v)) = property_changed(n, class) {
                let p = generic::property_by_id(class, id);
                o.str("name", "PropertyChanged")
                    .str("property", p.map_or("", |p| p.name))
                    .str("id", &id_text(id.level, id.index));
                value::write(o.key("value"), &v, p.map(|p| &p.ty));
                return;
            }
            raw(o);
            return;
        }
        let Ok(info) = event_of(class, &id_text(n.event.level, n.event.index)) else {
            raw(o);
            return;
        };
        o.str("name", info.name);
        let mut r = Reader::new(&n.data);
        match decode_value(&info.data, &mut r) {
            Ok(v) if !matches!(info.data, TypeDesc::AnyValue) => {
                value::write(o.key("value"), &v, Some(&info.data));
            }
            _ => raw(o),
        }
    }

    fn write_change(&self, o: &mut Obj<'_>, change: &Change) {
        match change {
            Change::Identity => {
                o.str("type", "identity");
            }
            Change::ObjectAdded(ono) => {
                o.str("type", "objectAdded").num("ono", ono);
            }
            Change::ObjectRemoved(ono) => {
                o.str("type", "objectRemoved").num("ono", ono);
            }
            Change::Object(ono) => {
                o.str("type", "object").num("ono", ono);
            }
            Change::Property { ono, id } => {
                o.str("type", "property").num("ono", ono);
                let entry = self
                    .session
                    .mirror()
                    .object(*ono)
                    .and_then(|e| e.property(*id));
                match entry {
                    Some(p) => entry_members(o, p),
                    None => {
                        o.str("id", &id_text(id.level, id.index));
                    }
                }
            }
            Change::WriteFailed { ono, id, error } => {
                let name = self
                    .session
                    .mirror()
                    .object(*ono)
                    .and_then(|e| generic::property_by_id(e.class, *id))
                    .map_or("", |p| p.name);
                o.str("type", "writeFailed")
                    .num("ono", ono)
                    .str("property", name)
                    .str("id", &id_text(id.level, id.index));
                json::error_members(o, error);
                self.refusal_members(o, error);
            }
            Change::Exception(ono) => {
                o.str("type", "exception").num("ono", ono);
            }
            Change::Notifications { on } => {
                o.str("type", "notifications").bool("on", *on);
            }
            Change::Locked { ono, locked } => {
                o.str("type", "locked")
                    .num("ono", ono)
                    .bool("locked", *locked);
            }
            Change::Overflow => {
                o.str("type", "overflow");
            }
            Change::Truncated => {
                o.str("type", "truncated");
            }
            Change::Ended => {
                o.str("type", "ended");
            }
            _ => {
                o.str("type", "other");
            }
        }
    }
}
