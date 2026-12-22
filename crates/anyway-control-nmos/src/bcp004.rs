// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! BCP-004-01 Receiver Capabilities: Constraint Sets in a Receiver's
//! `caps`, and whether a stream satisfies them.
//!
//! A Receiver says what it truly takes as a list of Constraint Sets
//! ("Listing Constraint Sets"): the stream must satisfy any one of them,
//! and a set is satisfied when all its Parameter Constraints are. A
//! constraint is `enum`, `minimum` and `maximum` over a string, an integer,
//! a number, a boolean or a rational ("Constraint Keywords").
//!
//! The node's side is [`ConstraintSet`] and [`set_constraint_sets`]; the
//! controller's side is [`constraint_sets`] and [`evaluate`].

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use crate::is04::{Rational, ReceiverCaps};
use crate::tai::TaiTime;

/// `urn:x-nmos:cap:meta:label`: a name for the set.
pub const META_LABEL: &str = "urn:x-nmos:cap:meta:label";
/// `urn:x-nmos:cap:meta:preference`: -100 to 100; absent means 0.
pub const META_PREFERENCE: &str = "urn:x-nmos:cap:meta:preference";
/// `urn:x-nmos:cap:meta:enabled`: absent means true.
pub const META_ENABLED: &str = "urn:x-nmos:cap:meta:enabled";
/// The prefix of the metadata attributes, which are not constraints.
pub const META_PREFIX: &str = "urn:x-nmos:cap:meta:";

/// `urn:x-nmos:cap:format:media_type` (string): the Flow's `media_type`.
pub const MEDIA_TYPE: &str = "urn:x-nmos:cap:format:media_type";
/// `urn:x-nmos:cap:format:channel_count` (integer): the audio Source's
/// channels.
pub const CHANNEL_COUNT: &str = "urn:x-nmos:cap:format:channel_count";
/// `urn:x-nmos:cap:format:sample_rate` (rational): the audio Flow's
/// `sample_rate`.
pub const SAMPLE_RATE: &str = "urn:x-nmos:cap:format:sample_rate";
/// `urn:x-nmos:cap:format:sample_depth` (integer): the raw audio Flow's
/// `bit_depth`.
pub const SAMPLE_DEPTH: &str = "urn:x-nmos:cap:format:sample_depth";
/// `urn:x-nmos:cap:transport:packet_time` (number, milliseconds): the
/// SDP's `a=ptime`.
pub const PACKET_TIME: &str = "urn:x-nmos:cap:transport:packet_time";
/// `urn:x-nmos:cap:transport:max_packet_time` (number, milliseconds): the
/// SDP's `a=maxptime`.
pub const MAX_PACKET_TIME: &str = "urn:x-nmos:cap:transport:max_packet_time";

/// The value of a stream's parameter, in one of the five types.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    /// A string.
    String(String),
    /// An integer.
    Integer(i64),
    /// A number.
    Number(f64),
    /// A boolean.
    Boolean(bool),
    /// A rational.
    Rational(Rational),
}

impl ParamValue {
    fn to_json(&self) -> Value {
        match self {
            ParamValue::String(s) => json!(s),
            ParamValue::Integer(i) => json!(i),
            ParamValue::Number(n) => json!(n),
            ParamValue::Boolean(b) => json!(b),
            // Both parts written: easiest for a reader.
            ParamValue::Rational(r) => {
                json!({"numerator": r.numerator, "denominator": r.denominator.unwrap_or(1)})
            }
        }
    }
}

/// Why a `caps` object could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapsError {
    /// `constraint_sets` is not an array of objects, or a set is empty.
    Sets,
    /// `constraint_sets` without `version`, or a `version` that is not a
    /// TAI time.
    Version,
    /// A metadata attribute of the wrong type or range.
    Meta(&'static str),
    /// A Parameter Constraint that is not an object, or whose keywords are
    /// not of one type (the URN).
    Constraint(String),
}

impl core::fmt::Display for CapsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CapsError::Sets => write!(f, "constraint_sets is not a list of Constraint Sets"),
            CapsError::Version => write!(f, "caps has constraint_sets without a valid version"),
            CapsError::Meta(m) => write!(f, "{m} is not valid"),
            CapsError::Constraint(u) => write!(f, "the constraint {u} is not valid"),
        }
    }
}

impl std::error::Error for CapsError {}

/// One Parameter Constraint: every keyword given must hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamConstraint {
    /// The values taken; empty means the keyword is absent.
    pub any_of: Vec<ParamValue>,
    /// The least value taken (inclusive).
    pub minimum: Option<ParamValue>,
    /// The greatest value taken (inclusive).
    pub maximum: Option<ParamValue>,
}

/// How two values of one type compare; `None` across types.
fn compare(a: &ParamValue, b: &ParamValue) -> Option<core::cmp::Ordering> {
    use ParamValue as P;
    match (a, b) {
        (P::String(a), P::String(b)) => Some(a.cmp(b)),
        (P::Boolean(a), P::Boolean(b)) => Some(a.cmp(b)),
        (P::Integer(a), P::Integer(b)) => Some(a.cmp(b)),
        (P::Integer(a), P::Number(b)) => (*a as f64).partial_cmp(b),
        (P::Number(a), P::Integer(b)) => a.partial_cmp(&(*b as f64)),
        (P::Number(a), P::Number(b)) => a.partial_cmp(b),
        (P::Rational(a), P::Rational(b)) => {
            // Cross-multiplication, minding negative denominators
            // ("Rational Constraint Keywords").
            let (an, ad) = (a.numerator as i128, a.denominator.unwrap_or(1) as i128);
            let (bn, bd) = (b.numerator as i128, b.denominator.unwrap_or(1) as i128);
            if ad == 0 || bd == 0 {
                return None;
            }
            let (l, r) = (an * bd, bn * ad);
            Some(if (ad < 0) != (bd < 0) {
                r.cmp(&l)
            } else {
                l.cmp(&r)
            })
        }
        // An integer where a rational is meant, as n/1.
        (P::Integer(a), P::Rational(_)) => compare(&P::Rational(Rational::new(*a, 1)), b),
        (P::Rational(_), P::Integer(b)) => compare(a, &P::Rational(Rational::new(*b, 1))),
        _ => None,
    }
}

impl ParamConstraint {
    /// A constraint to the listed values.
    pub fn any_of(values: impl IntoIterator<Item = ParamValue>) -> ParamConstraint {
        ParamConstraint {
            any_of: values.into_iter().collect(),
            ..ParamConstraint::default()
        }
    }

    /// A constraint to a range, either end open.
    pub fn range(minimum: Option<ParamValue>, maximum: Option<ParamValue>) -> ParamConstraint {
        ParamConstraint {
            any_of: Vec::new(),
            minimum,
            maximum,
        }
    }

    /// Whether `value` satisfies every keyword. A value of another type
    /// than the constraint's satisfies nothing.
    pub fn admits(&self, value: &ParamValue) -> bool {
        use core::cmp::Ordering::{Equal, Greater, Less};
        if !self.any_of.is_empty() && !self.any_of.iter().any(|v| compare(value, v) == Some(Equal))
        {
            return false;
        }
        if let Some(min) = &self.minimum {
            if !matches!(compare(value, min), Some(Equal | Greater)) {
                return false;
            }
        }
        if let Some(max) = &self.maximum {
            if !matches!(compare(value, max), Some(Equal | Less)) {
                return false;
            }
        }
        true
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        if !self.any_of.is_empty() {
            m.insert(
                "enum".into(),
                Value::Array(self.any_of.iter().map(ParamValue::to_json).collect()),
            );
        }
        if let Some(v) = &self.minimum {
            m.insert("minimum".into(), v.to_json());
        }
        if let Some(v) = &self.maximum {
            m.insert("maximum".into(), v.to_json());
        }
        Value::Object(m)
    }

    fn from_json(urn: &str, v: &Value) -> Result<ParamConstraint, CapsError> {
        let bad = || CapsError::Constraint(urn.to_string());
        let o = v.as_object().ok_or_else(bad)?;
        let value = |v: &Value| -> Result<ParamValue, CapsError> {
            Ok(match v {
                Value::String(s) => ParamValue::String(s.clone()),
                Value::Bool(b) => ParamValue::Boolean(*b),
                Value::Number(n) => match n.as_i64() {
                    Some(i) => ParamValue::Integer(i),
                    None => ParamValue::Number(n.as_f64().ok_or_else(bad)?),
                },
                Value::Object(_) => {
                    ParamValue::Rational(serde_json::from_value(v.clone()).map_err(|_| bad())?)
                }
                _ => return Err(bad()),
            })
        };
        let mut c = ParamConstraint::default();
        if let Some(e) = o.get("enum") {
            let list = e.as_array().filter(|a| !a.is_empty()).ok_or_else(bad)?;
            c.any_of = list.iter().map(value).collect::<Result<_, _>>()?;
        }
        if let Some(v) = o.get("minimum") {
            c.minimum = Some(value(v)?);
        }
        if let Some(v) = o.get("maximum") {
            c.maximum = Some(value(v)?);
        }
        // A range is of numbers or rationals only.
        for end in c.minimum.iter().chain(&c.maximum) {
            if matches!(end, ParamValue::String(_) | ParamValue::Boolean(_)) {
                return Err(bad());
            }
        }
        Ok(c)
    }
}

/// One Constraint Set.
#[derive(Clone, Debug, PartialEq)]
pub struct ConstraintSet {
    /// A name for a person.
    pub label: Option<String>,
    /// The Receiver's preference for streams of this set, -100 to 100.
    pub preference: i8,
    /// Whether the set applies as the Receiver is configured now.
    pub enabled: bool,
    /// The Parameter Constraints, by URN.
    pub constraints: BTreeMap<String, ParamConstraint>,
}

impl Default for ConstraintSet {
    fn default() -> ConstraintSet {
        ConstraintSet {
            label: None,
            preference: 0,
            enabled: true,
            constraints: BTreeMap::new(),
        }
    }
}

fn integer(n: u32) -> ParamValue {
    ParamValue::Integer(i64::from(n))
}

impl ConstraintSet {
    /// An empty set with a label. A set must be given at least one
    /// constraint before it is written.
    pub fn labelled(label: &str) -> ConstraintSet {
        ConstraintSet {
            label: Some(label.to_string()),
            ..ConstraintSet::default()
        }
    }

    /// Adds or replaces a constraint.
    pub fn with(mut self, urn: &str, constraint: ParamConstraint) -> ConstraintSet {
        self.constraints.insert(urn.to_string(), constraint);
        self
    }

    /// The media types taken (`audio/L24`, ...).
    pub fn media_types(self, types: &[&str]) -> ConstraintSet {
        let values = types.iter().map(|t| ParamValue::String((*t).to_string()));
        self.with(MEDIA_TYPE, ParamConstraint::any_of(values))
    }

    /// The channel counts taken, both ends inclusive.
    pub fn channel_count(self, minimum: u32, maximum: u32) -> ConstraintSet {
        self.with(
            CHANNEL_COUNT,
            ParamConstraint::range(Some(integer(minimum)), Some(integer(maximum))),
        )
    }

    /// The sample rates taken, in hertz.
    pub fn sample_rates(self, rates: &[u32]) -> ConstraintSet {
        let values = rates
            .iter()
            .map(|r| ParamValue::Rational(Rational::new(i64::from(*r), 1)));
        self.with(SAMPLE_RATE, ParamConstraint::any_of(values))
    }

    /// The bits per sample taken.
    pub fn sample_depths(self, depths: &[u32]) -> ConstraintSet {
        self.with(
            SAMPLE_DEPTH,
            ParamConstraint::any_of(depths.iter().map(|d| integer(*d))),
        )
    }

    /// The packet times taken, in milliseconds.
    pub fn packet_times(self, ms: &[f64]) -> ConstraintSet {
        self.with(
            PACKET_TIME,
            ParamConstraint::any_of(ms.iter().map(|t| ParamValue::Number(*t))),
        )
    }

    /// The set as its JSON object.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        if let Some(l) = &self.label {
            m.insert(META_LABEL.into(), json!(l));
        }
        if self.preference != 0 {
            m.insert(META_PREFERENCE.into(), json!(self.preference));
        }
        if !self.enabled {
            m.insert(META_ENABLED.into(), json!(false));
        }
        for (urn, c) in &self.constraints {
            m.insert(urn.clone(), c.to_json());
        }
        Value::Object(m)
    }

    /// Reads a set. Attributes that are not `urn:x-nmos:cap:` ones (a
    /// maker's own) are read as constraints too when they have a
    /// constraint's form, and are refused otherwise.
    pub fn from_json(v: &Value) -> Result<ConstraintSet, CapsError> {
        let o = v
            .as_object()
            .filter(|o| !o.is_empty())
            .ok_or(CapsError::Sets)?;
        let mut set = ConstraintSet::default();
        for (key, value) in o {
            match key.as_str() {
                META_LABEL => {
                    set.label = Some(value.as_str().ok_or(CapsError::Meta(META_LABEL))?.into());
                }
                META_PREFERENCE => {
                    set.preference = value
                        .as_i64()
                        .filter(|p| (-100..=100).contains(p))
                        .ok_or(CapsError::Meta(META_PREFERENCE))?
                        as i8;
                }
                META_ENABLED => {
                    set.enabled = value.as_bool().ok_or(CapsError::Meta(META_ENABLED))?;
                }
                // Metadata of a later version: not a constraint.
                k if k.starts_with(META_PREFIX) => {}
                k => {
                    set.constraints
                        .insert(k.to_string(), ParamConstraint::from_json(k, value)?);
                }
            }
        }
        Ok(set)
    }
}

/// Writes `sets` and their `version` into a Receiver's `caps`
/// ("Behaviour: Receivers": both attributes, or neither). `version` is
/// when the capabilities last changed, which is not later than the
/// Receiver's own version. A set with no constraint is refused.
pub fn set_constraint_sets(
    caps: &mut ReceiverCaps,
    sets: &[ConstraintSet],
    version: TaiTime,
) -> Result<(), CapsError> {
    if sets.iter().any(|s| s.constraints.is_empty()) {
        return Err(CapsError::Sets);
    }
    caps.other.insert(
        "constraint_sets".into(),
        Value::Array(sets.iter().map(ConstraintSet::to_json).collect()),
    );
    caps.other
        .insert("version".into(), json!(version.to_string()));
    Ok(())
}

/// A Receiver's Constraint Sets and their version; `None` when the
/// Receiver does not use BCP-004-01.
pub fn constraint_sets(
    caps: &ReceiverCaps,
) -> Result<Option<(Vec<ConstraintSet>, TaiTime)>, CapsError> {
    let Some(sets) = caps.other.get("constraint_sets") else {
        return Ok(None);
    };
    let version = caps
        .other
        .get("version")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<TaiTime>().ok())
        .ok_or(CapsError::Version)?;
    let sets = sets
        .as_array()
        .ok_or(CapsError::Sets)?
        .iter()
        .map(ConstraintSet::from_json)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some((sets, version)))
}

/// What is known of a stream: its parameters by constraint URN. A
/// parameter left out is one that could not be found (no SDP read, say).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamParams(pub BTreeMap<String, ParamValue>);

impl StreamParams {
    /// A raw audio stream's parameters, as its Flow, Source and SDP give
    /// them. `packet_time_ms` is the SDP's `a=ptime`, when known.
    pub fn audio(
        media_type: &str,
        channels: u32,
        sample_rate: Rational,
        bit_depth: u32,
        packet_time_ms: Option<f64>,
    ) -> StreamParams {
        let mut m = BTreeMap::new();
        m.insert(MEDIA_TYPE.into(), ParamValue::String(media_type.into()));
        m.insert(CHANNEL_COUNT.into(), integer(channels));
        m.insert(SAMPLE_RATE.into(), ParamValue::Rational(sample_rate));
        m.insert(SAMPLE_DEPTH.into(), integer(bit_depth));
        if let Some(t) = packet_time_ms {
            m.insert(PACKET_TIME.into(), ParamValue::Number(t));
        }
        StreamParams(m)
    }
}

/// Whether a stream satisfies a Receiver's Constraint Sets.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// An enabled set is satisfied: the one of highest preference (the
    /// first of equals), by its place in the list.
    Satisfied {
        /// The set's place in the list.
        set: usize,
        /// Its preference.
        preference: i8,
    },
    /// No enabled set could be shown unsatisfied, but in the best of them
    /// not one constraint could be evaluated. Counted as satisfied
    /// ("Behaviour: Controllers"), and told apart for the user.
    NotEvaluated {
        /// The set's place in the list.
        set: usize,
    },
    /// Every enabled set has a constraint the stream fails, or there is no
    /// enabled set. What was not met is said, for a person.
    NotSatisfied(Unmet),
}

/// Why no Constraint Set was satisfied.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Unmet {
    /// The enabled set the stream came nearest to, and the first thing it
    /// failed there; `None` when no set is enabled.
    pub nearest: Option<Failed>,
    /// A set that is not enabled and that the stream would satisfy (the
    /// most preferred, then the first): the device could take the stream
    /// with a setting changed on it.
    pub disabled_fit: Option<usize>,
}

/// The first constraint a stream failed in one Constraint Set.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    /// The set's place in the list.
    pub set: usize,
    /// The URN of the parameter: the first that failed, in the order of
    /// [`FAILURE_ORDER`], then any other by its URN.
    pub parameter: String,
    /// What the stream has.
    pub had: ParamValue,
    /// What the set takes.
    pub takes: ParamConstraint,
    /// How many constraints of the set the stream failed.
    pub failed: usize,
}

/// The order in which a failed parameter is said: what a person would
/// put right first.
pub const FAILURE_ORDER: [&str; 6] = [
    MEDIA_TYPE,
    SAMPLE_RATE,
    CHANNEL_COUNT,
    SAMPLE_DEPTH,
    PACKET_TIME,
    MAX_PACKET_TIME,
];

/// The most characters of a value shown to a person.
const MAX_SHOWN: usize = 64;

impl core::fmt::Display for ParamValue {
    /// For a person. A string (a device's own text) is cut to 64
    /// characters, with each control character shown as a space.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ParamValue::String(s) => {
                for c in s.chars().take(MAX_SHOWN) {
                    write!(f, "{}", if c.is_control() { ' ' } else { c })?;
                }
                Ok(())
            }
            ParamValue::Integer(i) => write!(f, "{i}"),
            ParamValue::Number(n) => write!(f, "{n}"),
            ParamValue::Boolean(b) => write!(f, "{b}"),
            ParamValue::Rational(r) => match r.denominator {
                None | Some(1) => write!(f, "{}", r.numerator),
                Some(d) => write!(f, "{}/{d}", r.numerator),
            },
        }
    }
}

impl core::fmt::Display for ParamConstraint {
    /// What it takes, for a person: "48000 or 96000", "1 to 8", "at most
    /// 1". At most eight values of an `enum` are written.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut wrote = false;
        if !self.any_of.is_empty() {
            for (i, v) in self.any_of.iter().take(8).enumerate() {
                if i > 0 {
                    f.write_str(" or ")?;
                }
                write!(f, "{v}")?;
            }
            if self.any_of.len() > 8 {
                f.write_str(" or others")?;
            }
            wrote = true;
        }
        let range = match (&self.minimum, &self.maximum) {
            (Some(a), Some(b)) if a == b => Some(format!("{a}")),
            (Some(a), Some(b)) => Some(format!("{a} to {b}")),
            (Some(a), None) => Some(format!("at least {a}")),
            (None, Some(b)) => Some(format!("at most {b}")),
            (None, None) => None,
        };
        match range {
            Some(range) if wrote => write!(f, ", {range}"),
            Some(range) => f.write_str(&range),
            None if wrote => Ok(()),
            None => f.write_str("anything"),
        }
    }
}

impl Verdict {
    /// Whether the connection is one the Receiver says it takes.
    pub fn is_satisfied(&self) -> bool {
        !matches!(self, Verdict::NotSatisfied(_))
    }
}

/// Evaluates `stream` against `sets`. A constraint on a parameter the
/// stream does not give is not evaluated (it neither satisfies nor
/// fails); a set that is not enabled is not considered.
pub fn evaluate(sets: &[ConstraintSet], stream: &StreamParams) -> Verdict {
    let mut best: Option<(usize, i8)> = None;
    let mut unevaluated: Option<usize> = None;
    let mut nearest: Option<Failed> = None;
    let mut disabled_fit: Option<(usize, i8)> = None;
    for (i, set) in sets.iter().enumerate() {
        let (evaluated, failed) = failures(i, set, stream);
        match failed {
            // Not enabled: it only counts as a hint, and only when the
            // stream was seen to fit it.
            None if !set.enabled => {
                if evaluated > 0 && disabled_fit.is_none_or(|(_, p)| set.preference > p) {
                    disabled_fit = Some((i, set.preference));
                }
            }
            _ if !set.enabled => {}
            None if evaluated == 0 => {
                unevaluated.get_or_insert(i);
            }
            None => {
                if best.is_none_or(|(_, p)| set.preference > p) {
                    best = Some((i, set.preference));
                }
            }
            Some(f) => {
                // The nearest: the fewest failures, then the preferred,
                // then the first.
                let nearer = nearest.as_ref().is_none_or(|n| {
                    f.failed < n.failed
                        || (f.failed == n.failed && set.preference > sets[n.set].preference)
                });
                if nearer {
                    nearest = Some(f);
                }
            }
        }
    }
    match (best, unevaluated) {
        (Some((set, preference)), _) => Verdict::Satisfied { set, preference },
        (None, Some(set)) => Verdict::NotEvaluated { set },
        (None, None) => Verdict::NotSatisfied(Unmet {
            nearest,
            disabled_fit: disabled_fit.map(|(i, _)| i),
        }),
    }
}

/// How many of `set`'s constraints could be evaluated, and the first the
/// stream failed (with how many it failed), if any.
fn failures(index: usize, set: &ConstraintSet, stream: &StreamParams) -> (usize, Option<Failed>) {
    let mut evaluated = 0;
    let mut failed: Vec<(&String, &ParamConstraint, &ParamValue)> = Vec::new();
    for (urn, c) in &set.constraints {
        if let Some(v) = stream.0.get(urn) {
            evaluated += 1;
            if !c.admits(v) {
                failed.push((urn, c, v));
            }
        }
    }
    let place = |urn: &str| {
        FAILURE_ORDER
            .iter()
            .position(|known| *known == urn)
            .unwrap_or(FAILURE_ORDER.len())
    };
    // Stable: those with no place keep the order of their URNs.
    failed.sort_by_key(|(urn, _, _)| place(urn));
    let count = failed.len();
    let first = failed.first().map(|(urn, c, v)| Failed {
        set: index,
        parameter: (*urn).clone(),
        had: (*v).clone(),
        takes: (*c).clone(),
        failed: count,
    });
    (evaluated, first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(n: i64, d: i64) -> ParamValue {
        ParamValue::Rational(Rational::new(n, d))
    }

    #[test]
    fn keywords_all_hold_or_the_constraint_fails() {
        let c = ParamConstraint::range(Some(ParamValue::Integer(1)), Some(ParamValue::Integer(8)));
        assert!(c.admits(&ParamValue::Integer(1)) && c.admits(&ParamValue::Integer(8)));
        assert!(!c.admits(&ParamValue::Integer(0)) && !c.admits(&ParamValue::Integer(9)));
        // enum and a range together: both.
        let mut c = ParamConstraint::any_of([ParamValue::Integer(2), ParamValue::Integer(16)]);
        c.maximum = Some(ParamValue::Integer(8));
        assert!(c.admits(&ParamValue::Integer(2)));
        assert!(!c.admits(&ParamValue::Integer(16)));
        assert!(!c.admits(&ParamValue::Integer(4)));
        // No keyword: unconstrained.
        assert!(ParamConstraint::default().admits(&ParamValue::String("x".into())));
        // Another type satisfies nothing.
        let c = ParamConstraint::any_of([ParamValue::String("audio/L24".into())]);
        assert!(c.admits(&ParamValue::String("audio/L24".into())));
        assert!(!c.admits(&ParamValue::String("audio/L16".into())));
        assert!(!c.admits(&ParamValue::Integer(24)));
        // A number written as an integer is the same number.
        let c = ParamConstraint::any_of([ParamValue::Integer(1), ParamValue::Number(0.125)]);
        assert!(c.admits(&ParamValue::Number(1.0)) && c.admits(&ParamValue::Number(0.125)));
        assert!(!c.admits(&ParamValue::Number(0.25)));
    }

    #[test]
    fn rationals_compare_by_cross_multiplication() {
        let c = ParamConstraint::any_of([r(48000, 1), r(30000, 1001)]);
        assert!(c.admits(&r(96000, 2)));
        assert!(c.admits(&r(60000, 2002)));
        assert!(c.admits(&r(-48000, -1)));
        assert!(!c.admits(&r(44100, 1)));
        let c = ParamConstraint::range(Some(r(25, 1)), Some(r(60000, 1001)));
        assert!(c.admits(&r(30000, 1001)) && c.admits(&r(25, 1)) && c.admits(&r(60000, 1001)));
        assert!(!c.admits(&r(60, 1)) && !c.admits(&r(24, 1)));
        // A negative denominator turns the order.
        assert!(!c.admits(&r(30, -1)));
        // A zero denominator is no number.
        assert!(!c.admits(&r(30, 0)));
        // A rational with no denominator written is n/1.
        let bare = ParamValue::Rational(Rational {
            numerator: 48000,
            denominator: None,
        });
        assert!(ParamConstraint::any_of([r(48000, 1)]).admits(&bare));
    }

    fn two_sets() -> Vec<ConstraintSet> {
        vec![
            ConstraintSet::labelled("stereo")
                .media_types(&["audio/L24", "audio/L16"])
                .channel_count(1, 2)
                .sample_rates(&[48000])
                .packet_times(&[1.0]),
            ConstraintSet {
                preference: 10,
                ..ConstraintSet::labelled("eight at 125 us")
            }
            .channel_count(1, 8)
            .sample_rates(&[48000, 96000])
            .packet_times(&[0.125]),
        ]
    }

    #[test]
    fn any_set_satisfies_and_preference_picks() {
        let sets = two_sets();
        let stream = |ch, rate, pt| {
            StreamParams::audio("audio/L24", ch, Rational::new(rate, 1), 24, Some(pt))
        };
        assert_eq!(
            evaluate(&sets, &stream(2, 48000, 1.0)),
            Verdict::Satisfied {
                set: 0,
                preference: 0
            }
        );
        assert_eq!(
            evaluate(&sets, &stream(8, 96000, 0.125)),
            Verdict::Satisfied {
                set: 1,
                preference: 10
            }
        );
        assert!(!evaluate(&sets, &stream(8, 48000, 1.0)).is_satisfied());
        assert!(!evaluate(&sets, &stream(2, 44100, 1.0)).is_satisfied());
        // Both satisfied: the preferred one.
        let both = vec![sets[0].clone(), {
            let mut s = sets[0].clone();
            s.preference = 5;
            s
        }];
        assert_eq!(
            evaluate(&both, &stream(2, 48000, 1.0)),
            Verdict::Satisfied {
                set: 1,
                preference: 5
            }
        );
        // No set, and no enabled set: not satisfied.
        assert!(!evaluate(&[], &stream(2, 48000, 1.0)).is_satisfied());
        let mut off = sets.clone();
        off[0].enabled = false;
        assert!(!evaluate(&off, &stream(2, 48000, 1.0)).is_satisfied());
    }

    #[test]
    fn what_cannot_be_evaluated_does_not_fail() {
        let sets = two_sets();
        // The packet time is not known (no SDP): the rest decides.
        let no_ptime = StreamParams::audio("audio/L24", 2, Rational::new(48000, 1), 24, None);
        assert_eq!(
            evaluate(&sets, &no_ptime),
            Verdict::Satisfied {
                set: 1,
                preference: 10
            }
        );
        // Nothing known at all.
        assert_eq!(
            evaluate(&sets, &StreamParams::default()),
            Verdict::NotEvaluated { set: 0 }
        );
        assert!(Verdict::NotEvaluated { set: 0 }.is_satisfied());
        // A constraint nobody here knows is passed over.
        let odd = vec![sets[0].clone().with(
            "urn:x-example:cap:colour",
            ParamConstraint::any_of([ParamValue::String("blue".into())]),
        )];
        let s = StreamParams::audio("audio/L16", 2, Rational::new(48000, 1), 16, Some(1.0));
        assert!(evaluate(&odd, &s).is_satisfied());
    }

    #[test]
    fn caps_hold_both_attributes_or_neither() {
        let mut caps = ReceiverCaps::default();
        assert_eq!(constraint_sets(&caps), Ok(None));
        let version = TaiTime::new(1_800_000_000, 5).unwrap();
        assert_eq!(
            set_constraint_sets(&mut caps, &[ConstraintSet::labelled("empty")], version),
            Err(CapsError::Sets)
        );
        set_constraint_sets(&mut caps, &two_sets(), version).unwrap();
        assert_eq!(caps.other["version"], json!("1800000000:5"));
        assert_eq!(constraint_sets(&caps), Ok(Some((two_sets(), version))));
        caps.other.remove("version");
        assert_eq!(constraint_sets(&caps), Err(CapsError::Version));
    }

    #[test]
    fn what_is_refused_on_reading() {
        for (v, e) in [
            (json!({}), CapsError::Sets),
            (json!([]), CapsError::Sets),
            (
                json!({META_PREFERENCE: 101}),
                CapsError::Meta(META_PREFERENCE),
            ),
            (json!({META_ENABLED: "yes"}), CapsError::Meta(META_ENABLED)),
            (json!({META_LABEL: 3}), CapsError::Meta(META_LABEL)),
            (
                json!({SAMPLE_DEPTH: 24}),
                CapsError::Constraint(SAMPLE_DEPTH.into()),
            ),
            (
                json!({SAMPLE_DEPTH: {"enum": []}}),
                CapsError::Constraint(SAMPLE_DEPTH.into()),
            ),
            (
                json!({MEDIA_TYPE: {"minimum": "a"}}),
                CapsError::Constraint(MEDIA_TYPE.into()),
            ),
            (
                json!({SAMPLE_RATE: {"enum": [{"denominator": 1}]}}),
                CapsError::Constraint(SAMPLE_RATE.into()),
            ),
        ] {
            assert_eq!(ConstraintSet::from_json(&v), Err(e), "{v}");
        }
        // Later metadata is passed over.
        let s = ConstraintSet::from_json(&json!({"urn:x-nmos:cap:meta:new": 1, SAMPLE_DEPTH: {}}))
            .unwrap();
        assert_eq!(s.constraints.len(), 1);
    }

    /// The receiver of the screens' examples: L24, 48 kHz, 2 channels,
    /// 1 ms.
    fn takes() -> ConstraintSet {
        ConstraintSet::labelled("stereo")
            .media_types(&["audio/L24"])
            .sample_rates(&[48000])
            .channel_count(2, 2)
            .sample_depths(&[24])
            .packet_times(&[1.0])
    }

    fn unmet(sets: &[ConstraintSet], stream: &StreamParams) -> Unmet {
        match evaluate(sets, stream) {
            Verdict::NotSatisfied(u) => u,
            other => panic!("satisfied: {other:?}"),
        }
    }

    #[test]
    fn what_failed_is_said_first_failure_in_the_screens_order() {
        let sets = [takes()];
        let audio = |media: &str, ch, rate, depth, ptime| {
            StreamParams::audio(media, ch, Rational::new(rate, 1), depth, Some(ptime))
        };
        // Everything wrong at once: the media type is said.
        let u = unmet(&sets, &audio("audio/AM824", 8, 96000, 16, 0.125));
        let f = u.nearest.expect("a set to compare with");
        assert_eq!((f.set, f.parameter.as_str(), f.failed), (0, MEDIA_TYPE, 5));
        assert_eq!(f.had, ParamValue::String("audio/AM824".into()));
        assert_eq!(f.takes.any_of, [ParamValue::String("audio/L24".into())]);
        // Then, one after another as each is put right.
        for (stream, urn) in [
            (audio("audio/L24", 8, 96000, 16, 0.125), SAMPLE_RATE),
            (audio("audio/L24", 8, 48000, 16, 0.125), CHANNEL_COUNT),
            (audio("audio/L24", 2, 48000, 16, 0.125), SAMPLE_DEPTH),
            (audio("audio/L24", 2, 48000, 24, 0.125), PACKET_TIME),
        ] {
            let f = unmet(&sets, &stream).nearest.unwrap();
            assert_eq!(f.parameter, urn);
        }
        assert!(evaluate(&sets, &audio("audio/L24", 2, 48000, 24, 1.0)).is_satisfied());
        // A constraint this crate has no name for is said after the known
        // ones, by its URN.
        let odd = takes().with(
            "urn:x-example:cap:odd",
            ParamConstraint::any_of([ParamValue::Integer(1)]),
        );
        let mut stream = audio("audio/L24", 2, 48000, 24, 1.0);
        stream
            .0
            .insert("urn:x-example:cap:odd".into(), ParamValue::Integer(2));
        let f = unmet(&[odd], &stream).nearest.unwrap();
        assert_eq!(f.parameter, "urn:x-example:cap:odd");
    }

    #[test]
    fn the_words_come_from_the_nearest_set() {
        // Two sets: one fails on everything, one only on the channels.
        let far = ConstraintSet::labelled("far")
            .media_types(&["audio/L16"])
            .sample_rates(&[44100])
            .channel_count(1, 1);
        let near = takes();
        let stream = StreamParams::audio("audio/L24", 8, Rational::new(48000, 1), 24, Some(1.0));
        let f = unmet(&[far.clone(), near.clone()], &stream)
            .nearest
            .unwrap();
        assert_eq!(
            (f.set, f.parameter.as_str(), f.failed),
            (1, CHANNEL_COUNT, 1)
        );
        assert_eq!(f.had, ParamValue::Integer(8));
        // Of two equally near, the more preferred; then the first.
        let mut liked = takes();
        liked.preference = 10;
        liked.label = Some("liked".into());
        let f = unmet(&[near.clone(), liked], &stream).nearest.unwrap();
        assert_eq!(f.set, 1);
        let f = unmet(&[near.clone(), near], &stream).nearest.unwrap();
        assert_eq!(f.set, 0);
    }

    #[test]
    fn a_set_that_is_not_enabled_but_would_fit_is_said() {
        let mut off = ConstraintSet::labelled("eight")
            .media_types(&["audio/L24"])
            .channel_count(8, 8);
        off.enabled = false;
        let stream = StreamParams::audio("audio/L24", 8, Rational::new(48000, 1), 24, Some(1.0));
        let u = unmet(&[takes(), off.clone()], &stream);
        assert_eq!(u.disabled_fit, Some(1));
        assert_eq!(u.nearest.unwrap().parameter, CHANNEL_COUNT);
        // With no enabled set at all there is nothing to compare with.
        let u = unmet(&[off.clone()], &stream);
        assert_eq!((u.nearest, u.disabled_fit), (None, Some(0)));
        // A disabled set that would not fit either is not offered.
        let stream = StreamParams::audio("audio/L24", 4, Rational::new(48000, 1), 24, Some(1.0));
        assert_eq!(unmet(&[takes(), off], &stream).disabled_fit, None);
        // Nothing at all: no set, no hint.
        let u = unmet(&[], &stream);
        assert_eq!((u.nearest, u.disabled_fit), (None, None));
    }

    #[test]
    fn what_a_constraint_takes_is_written_for_a_person() {
        let c = ParamConstraint::any_of([ParamValue::String("audio/L24".into())]);
        assert_eq!(c.to_string(), "audio/L24");
        let c = ParamConstraint::any_of([r(48000, 1), r(96000, 1)]);
        assert_eq!(c.to_string(), "48000 or 96000");
        let c = ParamConstraint::range(Some(ParamValue::Integer(1)), Some(ParamValue::Integer(8)));
        assert_eq!(c.to_string(), "1 to 8");
        let c = ParamConstraint::range(Some(ParamValue::Integer(2)), Some(ParamValue::Integer(2)));
        assert_eq!(c.to_string(), "2");
        let c = ParamConstraint::range(None, Some(ParamValue::Number(1.0)));
        assert_eq!(c.to_string(), "at most 1");
        let c = ParamConstraint::range(Some(r(30000, 1001)), None);
        assert_eq!(c.to_string(), "at least 30000/1001");
        assert_eq!(ParamValue::Number(0.125).to_string(), "0.125");
        assert_eq!(ParamValue::Boolean(true).to_string(), "true");
        // A device's own text is shown cut and without control characters.
        let long = ParamValue::String(format!("a\u{0}b\n{}", "x".repeat(300)));
        let shown = long.to_string();
        assert!(shown.starts_with("a b ") && shown.chars().count() <= 64);
    }
}
