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
//! controller's side is [`constraint_sets`], [`evaluate`] and
//! [`evaluate_caps`].
//!
//! # What a controller does not understand
//!
//! A Receiver's `caps` are written by somebody else. A verdict here is
//! [`Verdict::Satisfied`] only when every constraint of a set was
//! evaluated and met, and [`Verdict::NotSatisfied`] only when every
//! enabled set has a constraint that was evaluated and failed. Anything
//! else is [`Verdict::Unknown`], which names what was not evaluated: a
//! constraint on a parameter this crate has no name for (a maker's, or
//! one of a later specification), a keyword it does not know
//! (`multipleOf`, a misspelt `minimum`), a value of the wrong type for
//! its parameter (a sample rate written `48000.0` or `"48000"`), a zero
//! denominator, a list longer than [`MAX_ENUM_VALUES`], a parameter of
//! the stream that is not known (or is no value: a packet time of zero,
//! say). One part that was read and fails is a no all the same,
//! whatever else of its constraint or its set could not be read; and a
//! constraint with no keyword is met by anything, known or not. One set that cannot be read does not
//! spoil the others: it is kept in its place, marked
//! ([`ConstraintSet::malformed`]).
//!
//! # Packet times
//!
//! `a=ptime` is written in decimal milliseconds, and nobody writes
//! 1.0884353741 for 48 frames at 44.1 kHz. So a packet time is compared
//! in whole frames (the nearest) when the stream's sample rate is known:
//! 1.09 ms and 1.088 ms at 44.1 kHz are both 48 frames, and equal. When
//! the rate is not known, two packet times within 0.5 % of each other
//! are taken as equal, and a range's ends are widened by as much.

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
/// The prefix of every attribute BCP-004-01 and its register define.
pub const CAP_PREFIX: &str = "urn:x-nmos:cap:";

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

/// The most values of one `enum` that are read. A longer list is not
/// evaluated ([`NotUnderstood::TooLarge`]): every verdict would walk it.
pub const MAX_ENUM_VALUES: usize = 256;
/// The most Parameter Constraints of one set that are read; a set with
/// more is [`ConstraintSet::malformed`].
pub const MAX_CONSTRAINTS: usize = 64;
/// The most Constraint Sets of one Receiver that are read. With more,
/// the verdict can be [`Verdict::Satisfied`] or [`Verdict::Unknown`],
/// never "not satisfied": a set that was not read might have fitted.
pub const MAX_SETS: usize = 64;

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
#[non_exhaustive]
pub enum CapsError {
    /// `constraint_sets` is not an array (reading), or a set has no
    /// constraint (writing).
    Sets,
}

impl core::fmt::Display for CapsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CapsError::Sets => write!(f, "constraint_sets is not a list of Constraint Sets"),
        }
    }
}

impl std::error::Error for CapsError {}

/// Why a Parameter Constraint, as it was read, cannot be evaluated.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotUnderstood {
    /// It has a keyword other than `enum`, `minimum` and `maximum`
    /// (named, cut to 64 characters).
    Keyword(String),
    /// It is not an object, or a value is not of the type of its
    /// parameter (or, for a parameter with no name here, of one type),
    /// or a rational has a zero denominator, or an `enum` is empty.
    Value,
    /// Its `enum` has more than [`MAX_ENUM_VALUES`] values.
    TooLarge,
}

/// One Parameter Constraint: every keyword given must hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamConstraint {
    /// The values taken; empty means the keyword is absent.
    pub any_of: Vec<ParamValue>,
    /// The least value taken (inclusive).
    pub minimum: Option<ParamValue>,
    /// The greatest value taken (inclusive).
    pub maximum: Option<ParamValue>,
    /// Set when the constraint was read and cannot be evaluated: the
    /// other fields then hold what could be read, for showing only.
    pub not_understood: Option<NotUnderstood>,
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
            not_understood: None,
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

    /// Reads a constraint as it was written by somebody else. It never
    /// fails: what cannot be evaluated is marked
    /// ([`ParamConstraint::not_understood`]).
    fn read(urn: &str, v: &Value) -> ParamConstraint {
        let mut c = ParamConstraint::default();
        let Some(o) = v.as_object() else {
            c.not_understood = Some(NotUnderstood::Value);
            return c;
        };
        let mut fault: Option<NotUnderstood> = None;
        let expected = Type::of(urn);
        let mut seen: Option<Type> = expected;
        let mut value = |v: &Value, fault: &mut Option<NotUnderstood>| -> Option<ParamValue> {
            let read = Type::read(v).filter(|(t, _)| match seen {
                // Of the parameter's type; or, with no name here, of the
                // type of the values before it.
                Some(want) => want.takes(*t),
                None => true,
            });
            match read {
                Some((t, value)) => {
                    seen.get_or_insert(t);
                    Some(value)
                }
                None => {
                    fault.get_or_insert(NotUnderstood::Value);
                    None
                }
            }
        };
        for (key, v) in o {
            match key.as_str() {
                "enum" => match v.as_array() {
                    Some(list) if list.len() > MAX_ENUM_VALUES => {
                        fault.get_or_insert(NotUnderstood::TooLarge);
                    }
                    Some(list) if !list.is_empty() => {
                        c.any_of = list.iter().filter_map(|v| value(v, &mut fault)).collect();
                        // A list with a value lost says nothing: the
                        // one lost might have been the one.
                        if c.any_of.len() != list.len() {
                            c.any_of.clear();
                        }
                    }
                    _ => {
                        fault.get_or_insert(NotUnderstood::Value);
                    }
                },
                "minimum" => c.minimum = value(v, &mut fault),
                "maximum" => c.maximum = value(v, &mut fault),
                other => {
                    let name = other.chars().take(MAX_SHOWN).collect();
                    fault.get_or_insert(NotUnderstood::Keyword(name));
                }
            }
        }
        // A range is of numbers or rationals only.
        for end in c.minimum.iter().chain(&c.maximum) {
            if matches!(end, ParamValue::String(_) | ParamValue::Boolean(_)) {
                fault.get_or_insert(NotUnderstood::Value);
            }
        }
        c.not_understood = fault;
        c
    }
}

/// The type of a parameter's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    String,
    Integer,
    Number,
    Boolean,
    Rational,
}

impl Type {
    /// The type of the parameters this crate has a name for
    /// (BCP-004-01 "Parameter Constraints" and the Capabilities
    /// register).
    fn of(urn: &str) -> Option<Type> {
        match urn {
            MEDIA_TYPE => Some(Type::String),
            CHANNEL_COUNT | SAMPLE_DEPTH => Some(Type::Integer),
            SAMPLE_RATE => Some(Type::Rational),
            PACKET_TIME | MAX_PACKET_TIME => Some(Type::Number),
            _ => None,
        }
    }

    /// Whether a value read as `read` is one of this type. A number may
    /// be written as an integer; nothing else crosses.
    fn takes(self, read: Type) -> bool {
        self == read || (self == Type::Number && read == Type::Integer)
    }

    /// A JSON value as a parameter value, with the type it was written
    /// in: `48000` is an integer and `48000.0` a number, as their
    /// schemas tell them apart.
    fn read(v: &Value) -> Option<(Type, ParamValue)> {
        Some(match v {
            Value::String(s) => (Type::String, ParamValue::String(s.clone())),
            Value::Bool(b) => (Type::Boolean, ParamValue::Boolean(*b)),
            Value::Number(n) if n.is_i64() => (Type::Integer, ParamValue::Integer(n.as_i64()?)),
            Value::Number(n) => {
                let f = n.as_f64().filter(|f| f.is_finite())?;
                (Type::Number, ParamValue::Number(f))
            }
            Value::Object(o) => {
                let numerator = o.get("numerator").filter(|n| n.is_i64())?.as_i64()?;
                let denominator = match o.get("denominator") {
                    None => None,
                    Some(d) => Some(d.as_i64().filter(|d| *d != 0 && o.len() == 2)?),
                };
                if denominator.is_none() && o.len() != 1 {
                    return None;
                }
                let rational = Rational {
                    numerator,
                    denominator,
                };
                (Type::Rational, ParamValue::Rational(rational))
            }
            _ => return None,
        })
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
    /// The set could not be read (it is not an object, it is empty, its
    /// metadata is of the wrong type, it has more than
    /// [`MAX_CONSTRAINTS`] constraints), or it stands for sets past
    /// [`MAX_SETS`]. It is kept so that the others keep their places and
    /// their verdicts; a stream is never said to satisfy it or to fail
    /// it.
    pub malformed: bool,
}

impl Default for ConstraintSet {
    fn default() -> ConstraintSet {
        ConstraintSet {
            label: None,
            preference: 0,
            enabled: true,
            constraints: BTreeMap::new(),
            malformed: false,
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

    /// Reads a set as somebody else wrote it. It never fails: a set
    /// that cannot be read is given back marked
    /// ([`ConstraintSet::malformed`]), and a constraint that cannot be
    /// evaluated is kept, marked too.
    ///
    /// An attribute that is not a `urn:x-nmos:cap:` one (a maker's own)
    /// is read as a constraint when it has the form of one (an object),
    /// and is passed over when it has not: a maker's plain note beside
    /// the constraints says nothing about what the Receiver takes.
    pub fn from_json(v: &Value) -> ConstraintSet {
        let unread = || ConstraintSet {
            malformed: true,
            ..ConstraintSet::default()
        };
        let Some(o) = v.as_object().filter(|o| !o.is_empty()) else {
            return unread();
        };
        let mut set = ConstraintSet::default();
        for (key, value) in o {
            match key.as_str() {
                META_LABEL => match value.as_str() {
                    Some(label) => set.label = Some(label.into()),
                    None => set.malformed = true,
                },
                META_PREFERENCE => match value.as_i64().filter(|p| (-100..=100).contains(p)) {
                    Some(p) => set.preference = p as i8,
                    None => set.malformed = true,
                },
                META_ENABLED => match value.as_bool() {
                    Some(enabled) => set.enabled = enabled,
                    None => set.malformed = true,
                },
                // Metadata of a later version: not a constraint.
                k if k.starts_with(META_PREFIX) => {}
                k if !k.starts_with(CAP_PREFIX) && !value.is_object() => {}
                k => {
                    if set.constraints.len() >= MAX_CONSTRAINTS {
                        set.malformed = true;
                        break;
                    }
                    set.constraints
                        .insert(k.to_string(), ParamConstraint::read(k, value));
                }
            }
        }
        if set.constraints.is_empty() {
            set.malformed = true;
        }
        set
    }
}

/// Writes `sets` and their `version` into a Receiver's `caps`
/// ("Behaviour: Receivers": both attributes, or neither). `version` is
/// when the capabilities last changed, which is not later than the
/// Receiver's own version. A set with no constraint, or one that was
/// read from somebody else and not understood, is refused.
pub fn set_constraint_sets(
    caps: &mut ReceiverCaps,
    sets: &[ConstraintSet],
    version: TaiTime,
) -> Result<(), CapsError> {
    let unwritable = |s: &ConstraintSet| {
        s.malformed
            || s.constraints.is_empty()
            || s.constraints.values().any(|c| c.not_understood.is_some())
    };
    if sets.iter().any(unwritable) {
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

/// A Receiver's Constraint Sets as read, and the `version` of its `caps`
/// when that is a TAI time.
pub type ReadSets = (Vec<ConstraintSet>, Option<TaiTime>);

/// A Receiver's Constraint Sets and their version; `Ok(None)` when the
/// Receiver does not use BCP-004-01.
///
/// The sets are given as far as they can be read: a set that cannot be
/// is kept in its place, marked ([`ConstraintSet::malformed`]). At most
/// [`MAX_SETS`] are read; when there are more, one marked set stands
/// for the rest. A `version` that is missing or is no TAI time is
/// `None` (the sets are still what the Receiver says). Only a
/// `constraint_sets` that is not a list is an error.
pub fn constraint_sets(caps: &ReceiverCaps) -> Result<Option<ReadSets>, CapsError> {
    let Some(sets) = caps.other.get("constraint_sets") else {
        return Ok(None);
    };
    let version = caps
        .other
        .get("version")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<TaiTime>().ok());
    let listed = sets.as_array().ok_or(CapsError::Sets)?;
    let mut sets: Vec<ConstraintSet> = listed
        .iter()
        .take(MAX_SETS)
        .map(ConstraintSet::from_json)
        .collect();
    if listed.len() > MAX_SETS {
        sets.push(ConstraintSet {
            malformed: true,
            ..ConstraintSet::default()
        });
    }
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

    /// Sets what an SDP says of the packet time: its `a=ptime` and its
    /// `a=maxptime`, in milliseconds. One the SDP does not give is left
    /// as it was; a constraint on it then stays not evaluated.
    pub fn set_packet_times(&mut self, ptime_ms: Option<f64>, maxptime_ms: Option<f64>) {
        if let Some(t) = ptime_ms {
            self.0.insert(PACKET_TIME.into(), ParamValue::Number(t));
        }
        if let Some(t) = maxptime_ms {
            self.0.insert(MAX_PACKET_TIME.into(), ParamValue::Number(t));
        }
    }
}

/// Whether a stream satisfies a Receiver's Constraint Sets.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// An enabled set is satisfied: every one of its constraints was
    /// evaluated and met. The one of highest preference (the first of
    /// equals) is named.
    Satisfied {
        /// The set's place in the list; `None` when the Receiver lists
        /// no Constraint Sets ([`evaluate_caps`]): it says nothing
        /// against the stream.
        set: Option<usize>,
        /// Its preference.
        preference: i8,
    },
    /// No enabled set is known to be satisfied, and at least one could
    /// not be shown unsatisfied: the Receiver may take the stream, and
    /// this crate cannot tell. Not a yes: a controller says so to the
    /// person, with what was not evaluated.
    Unknown {
        /// The set that came nearest to an answer (the fewest
        /// constraints not evaluated, then the preferred, then the
        /// first); `None` as for [`Verdict::Satisfied`], or when the
        /// `caps` themselves could not be read.
        set: Option<usize>,
        /// What was not evaluated in it, and why: at most
        /// [`MAX_NOT_EVALUATED`] entries.
        not_evaluated: Vec<Unevaluated>,
    },
    /// Every enabled set has a constraint that was evaluated and that
    /// the stream fails, or there is no enabled set. What was not met is
    /// said, for a person.
    NotSatisfied(Unmet),
}

/// The most entries of [`Verdict::Unknown::not_evaluated`].
pub const MAX_NOT_EVALUATED: usize = 16;

/// A constraint that was not evaluated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unevaluated {
    /// The URN of the parameter (cut to 128 characters); empty when it
    /// is a whole set, or the `caps`, that could not be read.
    pub parameter: String,
    /// Why.
    pub why: Why,
}

/// Why a constraint was not evaluated.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// The stream's value of the parameter is not known (no SDP was
    /// read, say), or is no value (a rate with a zero denominator).
    NoStreamValue,
    /// This crate has no name for the parameter, and the caller gave no
    /// value for it: a maker's constraint, or one of a specification
    /// this crate does not have.
    UnknownParameter,
    /// The constraint as written cannot be evaluated.
    Constraint(NotUnderstood),
    /// The set, or the `caps`, could not be read (or there are more sets
    /// than are read).
    MalformedSet,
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
    /// The set's place in the list; `None` when it is the Receiver's
    /// `caps.media_types` that the stream failed ([`evaluate_caps`]).
    pub set: Option<usize>,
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
            // A number is written in full when that is short (1e300 in
            // full is 301 digits), and by its exponent when it is not.
            ParamValue::Number(n) => {
                let plain = format!("{n}");
                if plain.len() <= 24 {
                    f.write_str(&plain)
                } else {
                    write!(f, "{n:e}")
                }
            }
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
    /// Whether the Receiver says it takes the stream: only
    /// [`Verdict::Satisfied`]. An [`Verdict::Unknown`] is not a yes.
    pub fn is_satisfied(&self) -> bool {
        matches!(self, Verdict::Satisfied { .. })
    }

    /// Whether the Receiver says it does not take the stream: only
    /// [`Verdict::NotSatisfied`].
    pub fn is_refused(&self) -> bool {
        matches!(self, Verdict::NotSatisfied(_))
    }

    /// Whether this is the one doubt that reading the stream's SDP
    /// settles: [`Verdict::Unknown`], nothing failed in the nearest set,
    /// and all that was not evaluated in it is the packet time
    /// ([`PACKET_TIME`], [`MAX_PACKET_TIME`]) for want of the stream's
    /// value. A screen may show this lighter than any other doubt, and
    /// evaluate again with the packet time once a person asks.
    ///
    /// `false` when the list of what was not evaluated is full
    /// ([`MAX_NOT_EVALUATED`]): something else may have been cut off it.
    pub fn only_packet_time_unknown(&self) -> bool {
        match self {
            Verdict::Unknown { not_evaluated, .. } => {
                !not_evaluated.is_empty()
                    && not_evaluated.len() < MAX_NOT_EVALUATED
                    && not_evaluated.iter().all(|u| {
                        u.why == Why::NoStreamValue
                            && (u.parameter == PACKET_TIME || u.parameter == MAX_PACKET_TIME)
                    })
            }
            _ => false,
        }
    }
}

/// What came of one set.
enum SetOutcome {
    Met,
    Unknown(Vec<Unevaluated>),
    Failed(Failed),
}

/// Evaluates `stream` against a Receiver's `caps`: its `media_types`
/// (IS-04), then its Constraint Sets, if it has any.
///
/// A stream whose media type is not among `caps.media_types` is not
/// satisfied, whatever the sets say. A Receiver with no Constraint Sets
/// says nothing more, and the verdict is `Satisfied` with no set (or
/// `Unknown` when the stream's media type is not known).
pub fn evaluate_caps(caps: &ReceiverCaps, stream: &StreamParams) -> Verdict {
    let mut media_unknown = None;
    if let Some(types) = &caps.media_types {
        match stream.0.get(MEDIA_TYPE) {
            Some(had @ ParamValue::String(media)) => {
                if !types.iter().any(|t| t == media) {
                    let takes = types
                        .iter()
                        .take(MAX_ENUM_VALUES)
                        .map(|t| ParamValue::String(t.clone()));
                    return Verdict::NotSatisfied(Unmet {
                        nearest: Some(Failed {
                            set: None,
                            parameter: MEDIA_TYPE.into(),
                            had: had.clone(),
                            takes: ParamConstraint::any_of(takes),
                            failed: 1,
                        }),
                        disabled_fit: None,
                    });
                }
            }
            _ => {
                media_unknown = Some(Unevaluated {
                    parameter: MEDIA_TYPE.into(),
                    why: Why::NoStreamValue,
                });
            }
        }
    }
    let verdict = match constraint_sets(caps) {
        Err(_) => Verdict::Unknown {
            set: None,
            not_evaluated: vec![Unevaluated {
                parameter: String::new(),
                why: Why::MalformedSet,
            }],
        },
        Ok(None) => Verdict::Satisfied {
            set: None,
            preference: 0,
        },
        Ok(Some((sets, _))) => evaluate(&sets, stream),
    };
    match (verdict, media_unknown) {
        (Verdict::Satisfied { set, .. }, Some(media)) => Verdict::Unknown {
            set,
            not_evaluated: vec![media],
        },
        (verdict, _) => verdict,
    }
}

/// Evaluates `stream` against `sets`. A set that is not enabled is not
/// considered. See the module for what is `Satisfied`, what is
/// `NotSatisfied`, and what is neither.
pub fn evaluate(sets: &[ConstraintSet], stream: &StreamParams) -> Verdict {
    let mut best: Option<(usize, i8)> = None;
    let mut unknown: Option<(usize, Vec<Unevaluated>)> = None;
    let mut nearest: Option<Failed> = None;
    let mut disabled_fit: Option<(usize, i8)> = None;
    for (i, set) in sets.iter().enumerate() {
        let outcome = outcome(i, set, stream);
        if !set.enabled {
            // It only counts as a hint, and only when the stream was
            // seen to fit all of it.
            if matches!(outcome, SetOutcome::Met)
                && disabled_fit.is_none_or(|(_, p)| set.preference > p)
            {
                disabled_fit = Some((i, set.preference));
            }
            continue;
        }
        match outcome {
            SetOutcome::Met => {
                if best.is_none_or(|(_, p)| set.preference > p) {
                    best = Some((i, set.preference));
                }
            }
            SetOutcome::Unknown(list) => {
                // The nearest to an answer: the fewest not evaluated,
                // then the preferred, then the first.
                let nearer = unknown.as_ref().is_none_or(|(at, held)| {
                    list.len() < held.len()
                        || (list.len() == held.len() && set.preference > sets[*at].preference)
                });
                if nearer {
                    unknown = Some((i, list));
                }
            }
            SetOutcome::Failed(f) => {
                // The nearest: the fewest failures, then the preferred,
                // then the first.
                let nearer = nearest.as_ref().is_none_or(|n| {
                    let held = n.set.map_or(0, |at| sets[at].preference);
                    f.failed < n.failed || (f.failed == n.failed && set.preference > held)
                });
                if nearer {
                    nearest = Some(f);
                }
            }
        }
    }
    match (best, unknown) {
        (Some((set, preference)), _) => Verdict::Satisfied {
            set: Some(set),
            preference,
        },
        (None, Some((set, mut not_evaluated))) => {
            not_evaluated.truncate(MAX_NOT_EVALUATED);
            Verdict::Unknown {
                set: Some(set),
                not_evaluated,
            }
        }
        (None, None) => Verdict::NotSatisfied(Unmet {
            nearest,
            disabled_fit: disabled_fit.map(|(i, _)| i),
        }),
    }
}

/// A value as a number, when it is one.
fn number(v: &ParamValue) -> Option<f64> {
    match v {
        ParamValue::Integer(i) => Some(*i as f64),
        ParamValue::Number(n) => Some(*n),
        ParamValue::Rational(r) => {
            let d = r.denominator.unwrap_or(1);
            (d != 0).then_some(r.numerator as f64 / d as f64)
        }
        _ => None,
    }
}

/// How far two packet times may differ and be taken as one, when the
/// sample rate is not known: 0.5 %.
const PACKET_TIME_TOLERANCE: f64 = 0.005;

/// Whether a packet time satisfies its constraint (see the module,
/// "Packet times"). `rate` is the stream's sample rate in hertz, when
/// known. `None` when a value is no number.
fn packet_time_admitted(
    c: &ParamConstraint,
    value: &ParamValue,
    rate: Option<f64>,
) -> Option<bool> {
    // A time that is none (zero, negative, not finite, or under one
    // frame at the stream's rate) is a value not known: it must not pass
    // under a maximum.
    let had = number(value).filter(|ms| ms.is_finite() && *ms > 0.0)?;
    if rate.is_some_and(|hz| (had * hz / 1000.0).round() < 1.0) {
        return None;
    }
    // In whole frames when the rate is known.
    let frames = |ms: f64| rate.map_or(ms, |hz| (ms * hz / 1000.0).round());
    let same = |a: f64, b: f64| match rate {
        Some(_) => frames(a) == frames(b),
        None => (a - b).abs() <= PACKET_TIME_TOLERANCE * a.abs().max(b.abs()),
    };
    let mut ok = true;
    if !c.any_of.is_empty() {
        let mut any = false;
        for v in &c.any_of {
            any |= same(had, number(v)?);
        }
        ok &= any;
    }
    if let Some(min) = &c.minimum {
        let min = number(min)?;
        ok &= same(had, min) || frames(had) >= frames(min);
    }
    if let Some(max) = &c.maximum {
        let max = number(max)?;
        ok &= same(had, max) || frames(had) <= frames(max);
    }
    Some(ok)
}

/// Whether `value` can be compared with every value of `c`.
fn comparable(c: &ParamConstraint, value: &ParamValue) -> bool {
    c.any_of
        .iter()
        .chain(&c.minimum)
        .chain(&c.maximum)
        .all(|v| compare(value, v).is_some())
}

/// What came of `set`: met, failed (the first failure, with how many
/// constraints failed), or not known (what was not evaluated).
fn outcome(index: usize, set: &ConstraintSet, stream: &StreamParams) -> SetOutcome {
    let unevaluated = |urn: &str, why: Why| Unevaluated {
        parameter: urn.chars().take(128).collect(),
        why,
    };
    let rate = stream
        .0
        .get(SAMPLE_RATE)
        .and_then(number)
        .filter(|hz| *hz > 0.0);
    let mut unknown = Vec::new();
    let mut failed: Vec<(&String, &ParamConstraint, &ParamValue)> = Vec::new();
    for (urn, c) in &set.constraints {
        // No keyword at all: unconstrained, whatever the stream has.
        let bare = c.any_of.is_empty() && c.minimum.is_none() && c.maximum.is_none();
        if bare && c.not_understood.is_none() {
            continue;
        }
        // What was read of the constraint, against the stream's value.
        // `None`: no value, or one that is no value (a zero
        // denominator), or of another type than the constraint's.
        let value = stream.0.get(urn);
        let admitted = value.and_then(|v| {
            if urn == PACKET_TIME || urn == MAX_PACKET_TIME {
                packet_time_admitted(c, v, rate)
            } else if comparable(c, v) {
                Some(c.admits(v))
            } else {
                None
            }
        });
        match (admitted, value, &c.not_understood) {
            // One part that was read fails: a no, whatever else of the
            // constraint could not be read.
            (Some(false), Some(v), _) => failed.push((urn, c, v)),
            (_, _, Some(fault)) => unknown.push(unevaluated(urn, Why::Constraint(fault.clone()))),
            (Some(_), _, None) => {}
            (None, None, None) if Type::of(urn).is_none() => {
                unknown.push(unevaluated(urn, Why::UnknownParameter));
            }
            (None, _, None) => unknown.push(unevaluated(urn, Why::NoStreamValue)),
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
    unknown.sort_by_key(|u| place(&u.parameter));
    let count = failed.len();
    match failed.first() {
        Some((urn, c, v)) => SetOutcome::Failed(Failed {
            set: Some(index),
            parameter: (*urn).clone(),
            had: (*v).clone(),
            takes: (*c).clone(),
            failed: count,
        }),
        // Nothing read of the set fails, and the set itself could not
        // be read whole.
        None if set.malformed => SetOutcome::Unknown(vec![unevaluated("", Why::MalformedSet)]),
        None if unknown.is_empty() => SetOutcome::Met,
        None => SetOutcome::Unknown(unknown),
    }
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
                set: Some(0),
                preference: 0
            }
        );
        assert_eq!(
            evaluate(&sets, &stream(8, 96000, 0.125)),
            Verdict::Satisfied {
                set: Some(1),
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
                set: Some(1),
                preference: 5
            }
        );
        // No set, and no enabled set: not satisfied.
        assert!(!evaluate(&[], &stream(2, 48000, 1.0)).is_satisfied());
        let mut off = sets.clone();
        off[0].enabled = false;
        assert!(!evaluate(&off, &stream(2, 48000, 1.0)).is_satisfied());
    }

    fn unknown(sets: &[ConstraintSet], stream: &StreamParams) -> (Option<usize>, Vec<Unevaluated>) {
        match evaluate(sets, stream) {
            Verdict::Unknown { set, not_evaluated } => (set, not_evaluated),
            other => panic!("not unknown: {other:?}"),
        }
    }

    fn l24(channels: u32, rate: i64, ptime: Option<f64>) -> StreamParams {
        StreamParams::audio("audio/L24", channels, Rational::new(rate, 1), 24, ptime)
    }

    #[test]
    fn what_cannot_be_evaluated_is_neither_yes_nor_no() {
        let sets = two_sets();
        // The packet time is not known (no SDP): the rest fits, and the
        // verdict says what is missing. Not a yes.
        let (set, missing) = unknown(&sets, &l24(2, 48000, None));
        assert_eq!(set, Some(1), "the preferred of two equally near");
        assert_eq!(
            missing,
            [Unevaluated {
                parameter: PACKET_TIME.into(),
                why: Why::NoStreamValue
            }]
        );
        let verdict = evaluate(&sets, &l24(2, 48000, None));
        assert!(!verdict.is_satisfied() && !verdict.is_refused());
        // What is known to fail still fails, whatever is not known.
        assert!(evaluate(&sets, &l24(2, 44100, None)).is_refused());
        // Nothing known at all: every constraint is named.
        let (set, missing) = unknown(&sets, &StreamParams::default());
        assert_eq!((set, missing.len()), (Some(1), 3));
        // A satisfied set beats an unknown one of higher preference.
        let mut known = two_sets();
        known[1] = known[1].clone().with(
            "urn:x-example:cap:colour",
            ParamConstraint::any_of([ParamValue::String("blue".into())]),
        );
        assert_eq!(
            evaluate(&known, &l24(2, 48000, Some(1.0))),
            Verdict::Satisfied {
                set: Some(0),
                preference: 0
            }
        );
    }

    #[test]
    fn a_known_constraint_beside_an_unknown_urn_is_not_a_yes() {
        // Review of 12-22, finding 1: this was "Satisfied".
        for urn in [
            "urn:x-example:cap:colour",
            "urn:x-nmos:cap:transport:hkep",
            "urn:x-nmos:cap:transport:privacy",
            "urn:x-nmos:cap:format:something_new",
        ] {
            let set = takes().with(urn, ParamConstraint::any_of([ParamValue::Boolean(true)]));
            let (at, missing) = unknown(&[set], &l24(2, 48000, Some(1.0)));
            assert_eq!(at, Some(0));
            assert_eq!(
                missing,
                [Unevaluated {
                    parameter: urn.into(),
                    why: Why::UnknownParameter
                }],
                "{urn}"
            );
        }
        // The caller knows the parameter and gives it: it is evaluated.
        let set = takes().with(
            "urn:x-nmos:cap:transport:hkep",
            ParamConstraint::any_of([ParamValue::Boolean(true)]),
        );
        let mut stream = l24(2, 48000, Some(1.0));
        let hkep = "urn:x-nmos:cap:transport:hkep".to_string();
        stream.0.insert(hkep.clone(), ParamValue::Boolean(true));
        assert!(evaluate(core::slice::from_ref(&set), &stream).is_satisfied());
        stream.0.insert(hkep, ParamValue::Boolean(false));
        assert!(evaluate(&[set], &stream).is_refused());
    }

    #[test]
    fn an_unknown_keyword_is_unknown_not_ignored() {
        // Finding 1: `multipleOf` and a misspelt `minimum` were dropped,
        // and the constraint then took anything.
        for (constraint, keyword) in [
            (json!({"multipleOf": 8}), "multipleOf"),
            (json!({"minimun": 16, "maximum": 24}), "minimun"),
            (json!({"enum": [24], "pattern": "x"}), "pattern"),
        ] {
            let set = ConstraintSet::from_json(&json!({
                MEDIA_TYPE: {"enum": ["audio/L24"]},
                SAMPLE_DEPTH: constraint,
            }));
            assert!(!set.malformed);
            let (_, missing) = unknown(&[set], &l24(2, 48000, Some(1.0)));
            assert_eq!(
                missing,
                [Unevaluated {
                    parameter: SAMPLE_DEPTH.into(),
                    why: Why::Constraint(NotUnderstood::Keyword(keyword.into()))
                }]
            );
        }
        // A keyword's name is a device's text: it is cut.
        let long = "k".repeat(500);
        let set = ConstraintSet::from_json(&json!({SAMPLE_DEPTH: {long: 1}}));
        let Some(NotUnderstood::Keyword(k)) = &set.constraints[SAMPLE_DEPTH].not_understood else {
            panic!("understood");
        };
        assert_eq!(k.len(), 64);
    }

    #[test]
    fn what_is_only_malformed_is_unknown_not_a_refusal() {
        // Finding 2: each of these was "NotSatisfied" for a 48 kHz stream.
        for rate in [
            json!({"enum": [48000.0]}),
            json!({"enum": ["48000"]}),
            json!({"enum": [{"numerator": 48000, "denominator": 0}]}),
            json!({"enum": [{"numerator": 48000.5}]}),
            json!({"enum": [{"numerator": 48000, "denominator": 1, "extra": 1}]}),
            json!({"enum": [{"denominator": 1}]}),
            json!({"enum": []}),
            json!({"enum": 48000}),
            json!({"minimum": "a"}),
            json!(48000),
            // One good value does not carry a bad one.
            json!({"enum": [{"numerator": 48000}, 48000.0]}),
        ] {
            let set = ConstraintSet::from_json(&json!({SAMPLE_RATE: rate}));
            let (_, missing) = unknown(&[set], &l24(2, 48000, Some(1.0)));
            assert_eq!(
                missing,
                [Unevaluated {
                    parameter: SAMPLE_RATE.into(),
                    why: Why::Constraint(NotUnderstood::Value)
                }],
                "{rate}"
            );
        }
        // An integer for a channel count written as a number, a string
        // for a depth, a number for a media type.
        for (urn, constraint) in [
            (CHANNEL_COUNT, json!({"maximum": 8.5})),
            (SAMPLE_DEPTH, json!({"enum": ["24"]})),
            (MEDIA_TYPE, json!({"enum": [24]})),
            (PACKET_TIME, json!({"enum": ["1"]})),
        ] {
            let set = ConstraintSet::from_json(&json!({urn: constraint}));
            assert!(set.constraints[urn].not_understood.is_some(), "{urn}");
        }
        // A packet time may be written as an integer.
        let set = ConstraintSet::from_json(&json!({PACKET_TIME: {"enum": [1, 0.125]}}));
        assert_eq!(set.constraints[PACKET_TIME].not_understood, None);
        // A parameter with no name here: values of one type only.
        let set = ConstraintSet::from_json(&json!({"urn:x-example:cap:a": {"enum": [1, "b"]}}));
        assert!(set.constraints["urn:x-example:cap:a"]
            .not_understood
            .is_some());
        // The stream's own rate with a zero denominator is no value.
        let mut stream = l24(2, 48000, Some(1.0));
        stream.0.insert(SAMPLE_RATE.into(), r(48000, 0));
        let (_, missing) = unknown(&[takes()], &stream);
        assert_eq!(missing[0].parameter, SAMPLE_RATE);
        assert_eq!(missing[0].why, Why::NoStreamValue);
    }

    #[test]
    fn one_bad_set_or_a_makers_note_does_not_spoil_the_rest() {
        // Finding 2: any of these made all the caps an error.
        let good = takes().to_json();
        let mut caps = ReceiverCaps::default();
        caps.other.insert("version".into(), json!("1800000000:0"));
        for bad in [
            json!({}),
            json!(7),
            json!({META_PREFERENCE: 101, SAMPLE_DEPTH: {"enum": [24]}}),
            json!({META_ENABLED: "yes", SAMPLE_DEPTH: {"enum": [24]}}),
            json!({META_LABEL: 3, SAMPLE_DEPTH: {"enum": [24]}}),
            json!({META_LABEL: "only a label"}),
        ] {
            caps.other
                .insert("constraint_sets".into(), json!([bad, good]));
            let (sets, _) = constraint_sets(&caps).unwrap().unwrap();
            assert!(sets[0].malformed && !sets[1].malformed, "{bad}");
            // The good set still gives its yes, in its own place...
            assert_eq!(
                evaluate(&sets, &l24(2, 48000, Some(1.0))),
                Verdict::Satisfied {
                    set: Some(1),
                    preference: 0
                },
                "{bad}"
            );
            // ...and the bad one stands in the way of a no.
            let (at, missing) = unknown(&sets, &l24(8, 48000, Some(1.0)));
            assert_eq!((at, missing[0].why.clone()), (Some(0), Why::MalformedSet));
        }
        // A maker's plain attribute beside the constraints is passed over;
        // a maker's constraint is kept.
        let mut noted = takes().to_json();
        noted["x-maker-note"] = json!("rev B");
        noted["urn:x-maker:serial"] = json!(12);
        let set = ConstraintSet::from_json(&noted);
        assert_eq!(set, takes());
        noted["urn:x-maker:cap:mode"] = json!({"enum": ["a"]});
        assert_eq!(ConstraintSet::from_json(&noted).constraints.len(), 6);
        // A plain value under BCP-004-01's own prefix is a fault, though.
        let set = ConstraintSet::from_json(&json!({SAMPLE_DEPTH: 24}));
        assert_eq!(
            set.constraints[SAMPLE_DEPTH].not_understood,
            Some(NotUnderstood::Value)
        );
        // Later metadata is passed over.
        let s = ConstraintSet::from_json(&json!({"urn:x-nmos:cap:meta:new": 1, SAMPLE_DEPTH: {}}));
        assert_eq!((s.constraints.len(), s.malformed), (1, false));
        // Only a `constraint_sets` that is no list is an error.
        caps.other.insert("constraint_sets".into(), json!({}));
        assert_eq!(constraint_sets(&caps), Err(CapsError::Sets));
    }

    #[test]
    fn caps_media_types_are_checked() {
        // Finding 1: L16 only, with an L24 stream, was "Satisfied".
        let mut caps = ReceiverCaps {
            media_types: Some(vec!["audio/L16".into()]),
            ..ReceiverCaps::default()
        };
        let stream = l24(2, 48000, Some(1.0));
        let Verdict::NotSatisfied(u) = evaluate_caps(&caps, &stream) else {
            panic!("an L24 stream into an L16 Receiver");
        };
        let f = u.nearest.unwrap();
        assert_eq!((f.set, f.parameter.as_str()), (None, MEDIA_TYPE));
        assert_eq!(f.takes.to_string(), "audio/L16");
        // Whatever the sets say.
        let sets = [ConstraintSet::labelled("any").channel_count(1, 8)];
        set_constraint_sets(&mut caps, &sets, TaiTime::new(1, 0).unwrap()).unwrap();
        assert!(evaluate_caps(&caps, &stream).is_refused());
        // Listed: the sets decide.
        caps.media_types = Some(vec!["audio/L16".into(), "audio/L24".into()]);
        assert_eq!(
            evaluate_caps(&caps, &stream),
            Verdict::Satisfied {
                set: Some(0),
                preference: 0
            }
        );
        assert!(evaluate_caps(&caps, &l24(16, 48000, Some(1.0))).is_refused());
        // The stream's media type not known: not a yes.
        let mut blind = stream.clone();
        blind.0.remove(MEDIA_TYPE);
        let Verdict::Unknown { not_evaluated, .. } = evaluate_caps(&caps, &blind) else {
            panic!("a yes without the media type");
        };
        assert_eq!(not_evaluated[0].parameter, MEDIA_TYPE);
        // No sets and no media types: the Receiver says nothing against it.
        assert_eq!(
            evaluate_caps(&ReceiverCaps::default(), &stream),
            Verdict::Satisfied {
                set: None,
                preference: 0
            }
        );
        // Caps that cannot be read at all: unknown.
        let mut broken = ReceiverCaps::default();
        broken.other.insert("constraint_sets".into(), json!("x"));
        assert!(matches!(
            evaluate_caps(&broken, &stream),
            Verdict::Unknown { set: None, .. }
        ));
    }

    #[test]
    fn packet_times_compare_in_whole_frames() {
        // Finding 3: 1.09 failed 1.088, and 0.33 failed 0.333.
        let at = |rate: i64, ptime: f64| {
            StreamParams::audio("audio/L24", 2, Rational::new(rate, 1), 24, Some(ptime))
        };
        let takes = |ms: &[f64]| [ConstraintSet::labelled("p").packet_times(ms)];
        // 48 frames at 44.1 kHz, written three ways.
        for (c, had) in [(1.088, 1.09), (1.09, 1.088), (1.0884, 1.09), (1.09, 1.0884)] {
            assert!(
                evaluate(&takes(&[c]), &at(44100, had)).is_satisfied(),
                "{c} {had}"
            );
        }
        // 16 frames at 48 kHz.
        assert!(evaluate(&takes(&[0.333]), &at(48000, 0.33)).is_satisfied());
        assert!(evaluate(&takes(&[0.333]), &at(48000, 0.3333333)).is_satisfied());
        // Another number of frames is another packet time: 6, 12, 48.
        assert!(evaluate(&takes(&[0.125]), &at(48000, 0.25)).is_refused());
        assert!(evaluate(&takes(&[1.0]), &at(48000, 0.125)).is_refused());
        assert!(
            evaluate(&takes(&[1.0]), &at(48000, 1.02)).is_refused(),
            "49 frames"
        );
        // 44.1 kHz: 1 ms is 44 frames and 1.09 ms is 48.
        assert!(evaluate(&takes(&[1.0]), &at(44100, 1.09)).is_refused());
        // A range, in frames too.
        let range = [ConstraintSet::labelled("r").with(
            PACKET_TIME,
            ParamConstraint::range(
                Some(ParamValue::Number(0.125)),
                Some(ParamValue::Number(1.09)),
            ),
        )];
        assert!(evaluate(&range, &at(44100, 1.0884)).is_satisfied());
        assert!(evaluate(&range, &at(44100, 1.088)).is_satisfied());
        assert!(evaluate(&range, &at(44100, 4.0)).is_refused());
        assert!(evaluate(&range, &at(48000, 0.1)).is_refused());
        // The rate not known: within 0.5 %.
        let mut blind = at(48000, 1.09);
        blind.0.remove(SAMPLE_RATE);
        assert!(evaluate(&takes(&[1.088]), &blind).is_satisfied());
        assert!(evaluate(&takes(&[1.0884353741]), &blind).is_satisfied());
        assert!(evaluate(&takes(&[1.0]), &blind).is_refused());
        assert!(evaluate(&takes(&[1.08]), &blind).is_refused(), "0.9 % off");
        // The maximum packet time is compared the same way.
        let max = [ConstraintSet::labelled("m").with(
            MAX_PACKET_TIME,
            ParamConstraint::range(None, Some(ParamValue::Number(1.088))),
        )];
        let mut stream = at(44100, 1.09);
        stream
            .0
            .insert(MAX_PACKET_TIME.into(), ParamValue::Number(1.09));
        assert!(evaluate(&max, &stream).is_satisfied());
    }

    #[test]
    fn one_part_that_fails_decides_whatever_else_cannot_be_read() {
        // Second review of 12-22, point 1: each of these was "Unknown".
        let stream = l24(8, 48000, Some(1.0));
        // 8 channels against a maximum of 2, beside an unknown keyword.
        let set = ConstraintSet::from_json(&json!({
            CHANNEL_COUNT: {"maximum": 2, "multipleOf": 2},
        }));
        let f = unmet(&[set], &stream).nearest.unwrap();
        assert_eq!((f.parameter.as_str(), f.failed), (CHANNEL_COUNT, 1));
        // ...and beside a value that cannot be read.
        let set = ConstraintSet::from_json(&json!({
            CHANNEL_COUNT: {"minimum": "one", "maximum": 2},
        }));
        assert!(evaluate(&[set], &stream).is_refused());
        // A whole `enum` beside an unknown keyword decides too.
        let set = ConstraintSet::from_json(&json!({
            SAMPLE_DEPTH: {"enum": [16], "pattern": "x"},
        }));
        assert!(evaluate(&[set], &stream).is_refused());
        // An L16-only set with a bad label: the stream is L24.
        let set = ConstraintSet::from_json(&json!({
            META_LABEL: 3,
            MEDIA_TYPE: {"enum": ["audio/L16"]},
        }));
        assert!(set.malformed);
        let f = unmet(&[set], &stream).nearest.unwrap();
        assert_eq!(f.parameter, MEDIA_TYPE);
        // A failed part beside a parameter nobody here knows.
        let set = ConstraintSet::labelled("x").channel_count(1, 2).with(
            "urn:x-example:cap:colour",
            ParamConstraint::any_of([ParamValue::String("blue".into())]),
        );
        assert!(evaluate(&[set], &stream).is_refused());

        // But what passes the parts that were read is still not a yes...
        let two = l24(2, 48000, Some(1.0));
        let set = ConstraintSet::from_json(&json!({
            CHANNEL_COUNT: {"maximum": 2, "multipleOf": 2},
        }));
        let (_, missing) = unknown(&[set], &two);
        assert_eq!(
            missing[0].why,
            Why::Constraint(NotUnderstood::Keyword("multipleOf".into()))
        );
        let set = ConstraintSet::from_json(&json!({
            META_LABEL: 3,
            MEDIA_TYPE: {"enum": ["audio/L24"]},
        }));
        assert_eq!(unknown(&[set], &two).1[0].why, Why::MalformedSet);
        // ...and an `enum` of which a value could not be read decides
        // nothing: the value lost might have been the one.
        let set = ConstraintSet::from_json(&json!({
            SAMPLE_DEPTH: {"enum": [16, "24"]},
        }));
        assert!(set.constraints[SAMPLE_DEPTH].any_of.is_empty());
        assert!(!evaluate(&[set], &two).is_refused());
    }

    #[test]
    fn a_constraint_with_no_keyword_is_met_by_anything() {
        // Point 1, the clear yes: `{}` constrains nothing ("Constraint
        // Keywords"), whether the stream's value is known or not, and
        // whether this crate knows the parameter or not.
        let set = ConstraintSet::from_json(&json!({
            MEDIA_TYPE: {"enum": ["audio/L24"]},
            PACKET_TIME: {},
            "urn:x-nmos:cap:transport:hkep": {},
            "urn:x-example:cap:colour": {},
        }));
        assert_eq!(
            evaluate(&[set], &l24(2, 48000, None)),
            Verdict::Satisfied {
                set: Some(0),
                preference: 0
            }
        );
    }

    #[test]
    fn only_the_packet_time_not_known_is_a_doubt_of_its_own() {
        let ptime_sets = || {
            [ConstraintSet::labelled("p")
                .sample_rates(&[48000])
                .packet_times(&[1.0])
                .with(
                    MAX_PACKET_TIME,
                    ParamConstraint::range(None, Some(ParamValue::Number(1.0))),
                )]
        };
        let ptime = ptime_sets();
        // No SDP read: both packet time constraints wait for it.
        let v = evaluate(&ptime, &l24(2, 48000, None));
        assert!(matches!(&v, Verdict::Unknown { not_evaluated, .. } if not_evaluated.len() == 2));
        assert!(v.only_packet_time_unknown());
        // With what the SDP says, a yes or a no, and neither is this
        // doubt.
        let read = |ptime: f64, maxptime: Option<f64>| {
            let mut s = l24(2, 48000, None);
            s.set_packet_times(Some(ptime), maxptime);
            evaluate(&ptime_sets(), &s)
        };
        assert!(read(1.0, Some(1.0)).is_satisfied());
        assert!(read(4.0, Some(4.0)).is_refused());
        // An SDP with no `a=maxptime`: that constraint still waits, and
        // it is still this doubt (nothing else is in the way).
        let v = read(1.0, None);
        assert!(matches!(&v, Verdict::Unknown { not_evaluated, .. } if not_evaluated.len() == 1));
        assert!(v.only_packet_time_unknown());
        // Something failed besides: a no, not this doubt.
        assert!(!evaluate(&ptime, &l24(2, 44100, None)).only_packet_time_unknown());
        // Another doubt beside it (a maker's parameter): the heavy one.
        let more = [ptime[0].clone().with(
            "urn:x-example:cap:format:thing",
            ParamConstraint::any_of([ParamValue::Integer(1)]),
        )];
        let v = evaluate(&more, &l24(2, 48000, None));
        assert!(matches!(v, Verdict::Unknown { .. }) && !v.only_packet_time_unknown());
        // Another parameter of the stream not known: also the heavy one.
        let mut s = l24(2, 48000, None);
        s.0.remove(SAMPLE_RATE);
        let v = evaluate(&ptime, &s);
        assert!(matches!(v, Verdict::Unknown { .. }) && !v.only_packet_time_unknown());
        // A packet time constraint that cannot be read is not settled by
        // an SDP.
        let odd = [ConstraintSet::from_json(&serde_json::json!({
            "urn:x-nmos:cap:transport:packet_time": {"pattern": "x"}
        }))];
        let v = evaluate(&odd, &l24(2, 48000, None));
        assert!(!v.only_packet_time_unknown(), "{v:?}");
    }

    #[test]
    fn a_packet_time_that_is_no_time_is_not_known() {
        // Point 2: each of these was a yes under `maximum: 1`.
        let max = [ConstraintSet::labelled("m").with(
            PACKET_TIME,
            ParamConstraint::range(None, Some(ParamValue::Number(1.0))),
        )];
        let with = |rate: Option<i64>, ptime: f64| {
            let mut s = l24(2, rate.unwrap_or(48000), Some(ptime));
            if rate.is_none() {
                s.0.remove(SAMPLE_RATE);
            }
            s
        };
        for (rate, ptime) in [
            (Some(48000), -1.0),
            (Some(48000), 0.0),
            (None, -1.0),
            (None, 0.0),
            (None, f64::INFINITY),
            (None, f64::NEG_INFINITY),
            (None, f64::NAN),
            (Some(48000), f64::NAN),
            // A rate so low that the time is no whole frame.
            (Some(1), 1.0),
            (Some(100), 4.0),
        ] {
            let (_, missing) = unknown(&max, &with(rate, ptime));
            assert_eq!(
                missing,
                [Unevaluated {
                    parameter: PACKET_TIME.into(),
                    why: Why::NoStreamValue
                }],
                "{rate:?} {ptime}"
            );
        }
        // An integer packet time is a time; one frame is a time.
        let mut s = l24(2, 48000, None);
        s.0.insert(PACKET_TIME.into(), ParamValue::Integer(1));
        assert!(evaluate(&max, &s).is_satisfied());
        s.0.insert(PACKET_TIME.into(), ParamValue::Integer(0));
        assert!(!evaluate(&max, &s).is_satisfied());
        assert!(evaluate(&max, &with(Some(1000), 1.0)).is_satisfied());
        assert!(evaluate(&max, &with(Some(48000), 2.0)).is_refused());
    }

    #[test]
    fn counts_are_bounded() {
        // Finding 3: a 240 KB `enum` was walked for every verdict.
        let many: Vec<i64> = (0..=MAX_ENUM_VALUES as i64).collect();
        let set = ConstraintSet::from_json(&json!({SAMPLE_DEPTH: {"enum": many}}));
        let c = &set.constraints[SAMPLE_DEPTH];
        assert_eq!(c.not_understood, Some(NotUnderstood::TooLarge));
        assert!(c.any_of.is_empty(), "not kept");
        let (_, missing) = unknown(&[set], &l24(2, 48000, Some(1.0)));
        assert_eq!(missing[0].why, Why::Constraint(NotUnderstood::TooLarge));
        // At the bound it is read.
        let set = ConstraintSet::from_json(&json!({SAMPLE_DEPTH: {"enum": many[1..]}}));
        assert_eq!(set.constraints[SAMPLE_DEPTH].any_of.len(), MAX_ENUM_VALUES);
        assert!(evaluate(&[set], &l24(2, 48000, Some(1.0))).is_satisfied());
        // Too many constraints in a set: the set is not read further.
        let mut wide = Map::new();
        for i in 0..=MAX_CONSTRAINTS {
            wide.insert(format!("urn:x-example:cap:{i:03}"), json!({"enum": [1]}));
        }
        let set = ConstraintSet::from_json(&Value::Object(wide));
        assert!(set.malformed && set.constraints.len() == MAX_CONSTRAINTS);
        // Too many sets: the rest is one set nobody can say no to.
        let mut caps = ReceiverCaps::default();
        let narrow = ConstraintSet::labelled("mono")
            .channel_count(1, 1)
            .to_json();
        caps.other.insert(
            "constraint_sets".into(),
            Value::Array(vec![narrow; MAX_SETS + 5]),
        );
        let (sets, version) = constraint_sets(&caps).unwrap().unwrap();
        assert_eq!((sets.len(), version), (MAX_SETS + 1, None));
        assert!(sets[MAX_SETS].malformed);
        let verdict = evaluate(&sets, &l24(2, 48000, Some(1.0)));
        assert!(!verdict.is_refused() && !verdict.is_satisfied());
        // What is named as not evaluated is bounded too.
        let mut set = ConstraintSet::labelled("odd");
        for i in 0..40 {
            let urn = format!("urn:x-example:cap:{i:03}{}", "x".repeat(300));
            set = set.with(&urn, ParamConstraint::any_of([ParamValue::Integer(1)]));
        }
        let (_, missing) = unknown(&[set], &l24(2, 48000, Some(1.0)));
        assert_eq!(missing.len(), MAX_NOT_EVALUATED);
        assert!(missing.iter().all(|m| m.parameter.chars().count() == 128));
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
        assert_eq!(
            constraint_sets(&caps),
            Ok(Some((two_sets(), Some(version))))
        );
        // Without its version the sets are still what the Receiver says.
        caps.other.remove("version");
        assert_eq!(constraint_sets(&caps), Ok(Some((two_sets(), None))));
        // What was read and not understood is not written again.
        let read = ConstraintSet::from_json(&json!({SAMPLE_DEPTH: {"multipleOf": 8}}));
        assert_eq!(
            set_constraint_sets(&mut caps, &[read], version),
            Err(CapsError::Sets)
        );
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
        assert_eq!(
            (f.set, f.parameter.as_str(), f.failed),
            (Some(0), MEDIA_TYPE, 5)
        );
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
            (Some(1), CHANNEL_COUNT, 1)
        );
        assert_eq!(f.had, ParamValue::Integer(8));
        // Of two equally near, the more preferred; then the first.
        let mut liked = takes();
        liked.preference = 10;
        liked.label = Some("liked".into());
        let f = unmet(&[near.clone(), liked], &stream).nearest.unwrap();
        assert_eq!(f.set, Some(1));
        let f = unmet(&[near.clone(), near], &stream).nearest.unwrap();
        assert_eq!(f.set, Some(0));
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
        // A number is never hundreds of digits (finding 9).
        for n in [
            1e300,
            -1e300,
            1e-300,
            f64::MAX,
            f64::MIN_POSITIVE,
            123456789.125,
        ] {
            let shown = ParamValue::Number(n).to_string();
            assert!(shown.len() <= 24, "{shown}");
            assert_eq!(shown.parse::<f64>().unwrap(), n);
        }
        assert_eq!(ParamValue::Number(1e300).to_string(), "1e300");
        assert_eq!(ParamValue::Integer(i64::MIN).to_string().len(), 20);
        // A device's own text is shown cut and without control characters.
        let long = ParamValue::String(format!("a\u{0}b\n{}", "x".repeat(300)));
        let shown = long.to_string();
        assert!(shown.starts_with("a b ") && shown.chars().count() <= 64);
    }
}
