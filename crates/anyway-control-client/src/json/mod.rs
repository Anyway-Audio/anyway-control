// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A small JSON reader and writer: the text that crosses to JavaScript,
//! where `JSON.parse` and `JSON.stringify` turn it into values. Small on
//! purpose (no serde): it is compiled into every page.

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

pub mod value;

use crate::Error;

/// The deepest nesting [`parse`] accepts.
pub const MAX_DEPTH: usize = 64;

/// A parsed JSON value. A number keeps its text, so that a 64-bit integer
/// is read exactly.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    /// Members in the order written; a repeated name keeps both.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// The member `name` of an object; `None` for anything else.
    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The number as an `f64`; `None` when it is not a number.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(text) => text.parse().ok(),
            _ => None,
        }
    }

    /// What kind of value this is, for error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Json::Null => "null",
            Json::Bool(_) => "a boolean",
            Json::Number(_) => "a number",
            Json::String(_) => "a string",
            Json::Array(_) => "an array",
            Json::Object(_) => "an object",
        }
    }
}

/// Reads one JSON value, nothing but white space around it.
pub fn parse(text: &str) -> Result<Json, String> {
    let mut p = Parser {
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = p.value(0)?;
    p.space();
    if p.at != p.bytes.len() {
        return Err(format!("JSON: unexpected text at byte {}", p.at));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.at) {
            self.at += 1;
        }
    }

    fn error<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("JSON: {what} at byte {}", self.at))
    }

    fn eat(&mut self, word: &str) -> bool {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return self.error("nested too deep");
        }
        self.space();
        match self.bytes.get(self.at) {
            None => self.error("unexpected end"),
            Some(b'n') if self.eat("null") => Ok(Json::Null),
            Some(b't') if self.eat("true") => Ok(Json::Bool(true)),
            Some(b'f') if self.eat("false") => Ok(Json::Bool(false)),
            Some(b'"') => self.string().map(Json::String),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.eat("]") {
                    return Ok(Json::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if self.eat(",") {
                        continue;
                    }
                    if self.eat("]") {
                        return Ok(Json::Array(items));
                    }
                    return self.error("expected , or ]");
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                self.space();
                if self.eat("}") {
                    return Ok(Json::Object(members));
                }
                loop {
                    self.space();
                    if self.bytes.get(self.at) != Some(&b'"') {
                        return self.error("expected a member name");
                    }
                    let name = self.string()?;
                    self.space();
                    if !self.eat(":") {
                        return self.error("expected :");
                    }
                    members.push((name, self.value(depth + 1)?));
                    self.space();
                    if self.eat(",") {
                        continue;
                    }
                    if self.eat("}") {
                        return Ok(Json::Object(members));
                    }
                    return self.error("expected , or }");
                }
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => self.error("unexpected character"),
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while let Some(b'0'..=b'9') = self.bytes.get(self.at) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.at;
        self.eat("-");
        if self.digits() == 0 {
            return self.error("expected a digit");
        }
        if self.eat(".") && self.digits() == 0 {
            return self.error("expected a digit after .");
        }
        if let Some(b'e' | b'E') = self.bytes.get(self.at) {
            self.at += 1;
            if let Some(b'+' | b'-') = self.bytes.get(self.at) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return self.error("expected an exponent");
            }
        }
        // Only ASCII was read.
        let text = core::str::from_utf8(&self.bytes[start..self.at]).unwrap_or("0");
        Ok(Json::Number(text.to_owned()))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let Some(digits) = self.bytes.get(self.at..self.at + 4) else {
            return self.error("short \\u escape");
        };
        let text = core::str::from_utf8(digits).map_err(|_| "JSON: bad \\u escape".to_owned())?;
        let v = u32::from_str_radix(text, 16).map_err(|_| "JSON: bad \\u escape".to_owned())?;
        self.at += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1; // the opening quote
        let mut out = Vec::new();
        loop {
            let Some(&b) = self.bytes.get(self.at) else {
                return self.error("unterminated string");
            };
            self.at += 1;
            match b {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.bytes.get(self.at) else {
                        return self.error("unterminated string");
                    };
                    self.at += 1;
                    let c = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&hi) {
                                if !self.eat("\\u") {
                                    return self.error("lone surrogate");
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return self.error("lone surrogate");
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                hi
                            };
                            match char::from_u32(code) {
                                Some(c) => c,
                                None => return self.error("lone surrogate"),
                            }
                        }
                        _ => return self.error("bad escape"),
                    };
                    let mut buf = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                0..=0x1f => return self.error("control character in string"),
                _ => out.push(b),
            }
        }
        // The input was a str and escapes add whole characters.
        String::from_utf8(out).map_err(|_| "JSON: invalid UTF-8".to_owned())
    }
}

/// Appends `s` as a JSON string, quotes included.
pub fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Writes JSON objects member by member: `{"a":1,"b":"x"}`.
pub struct Obj<'a> {
    out: &'a mut String,
    first: bool,
}

impl<'a> Obj<'a> {
    /// Opens an object in `out`.
    pub fn new(out: &'a mut String) -> Obj<'a> {
        out.push('{');
        Obj { out, first: true }
    }

    /// Starts member `name`; the caller writes its value into the string
    /// returned.
    pub fn key(&mut self, name: &str) -> &mut String {
        if !core::mem::take(&mut self.first) {
            self.out.push(',');
        }
        string(self.out, name);
        self.out.push(':');
        self.out
    }

    pub fn str(&mut self, name: &str, value: &str) -> &mut Self {
        string(self.key(name), value);
        self
    }

    pub fn num(&mut self, name: &str, value: impl core::fmt::Display) -> &mut Self {
        let _ = write!(self.key(name), "{value}");
        self
    }

    pub fn bool(&mut self, name: &str, value: bool) -> &mut Self {
        self.key(name)
            .push_str(if value { "true" } else { "false" });
        self
    }

    /// Member `name` with JSON text already written.
    pub fn raw(&mut self, name: &str, json: &str) -> &mut Self {
        self.key(name).push_str(json);
        self
    }

    pub fn end(self) {
        self.out.push('}');
    }
}

/// Writes `e` as members of `o`, the one structured form of an error:
/// `"error"`, its text for people; `"errorKind"`, [`Error::kind`]; and for
/// a device's answer, `"status"`, the `OcaStatus` by name (`"Locked"`,
/// `"PermissionDenied"`, `"DeviceError"`, ...), or `"statusCode"` for a
/// status the model does not list. A program decides on `errorKind` and
/// `status`, never on the text.
pub fn error_members(o: &mut Obj<'_>, e: &Error) {
    o.str("error", &alloc::string::ToString::to_string(e))
        .str("errorKind", e.kind());
    match e {
        Error::Status(s) => {
            o.str("status", &format!("{s:?}"));
        }
        Error::UnknownStatus(code) => {
            o.num("statusCode", code);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn members(e: &Error) -> String {
        let mut out = String::new();
        let mut o = Obj::new(&mut out);
        error_members(&mut o, e);
        o.end();
        out
    }

    #[test]
    fn errors_are_structured() {
        use crate::model::OcaStatus;
        assert_eq!(
            members(&Error::Status(OcaStatus::Locked)),
            r#"{"error":"the device answered Locked","errorKind":"status","status":"Locked"}"#
        );
        assert_eq!(
            members(&Error::UnknownStatus(200)),
            r#"{"error":"the device answered status 200, which the model does not list","errorKind":"unknownStatus","statusCode":200}"#
        );
        assert_eq!(
            members(&Error::NotLive),
            r#"{"error":"the mirror is not live","errorKind":"notLive"}"#
        );
    }

    #[test]
    fn parses_what_json_stringify_writes() {
        let v = parse(r#" {"a":[1,-2.5e3,true,null],"b":"x\"\u00e9\ud83d\ude00\n"} "#).unwrap();
        assert_eq!(
            v,
            Json::Object(vec![
                (
                    "a".into(),
                    Json::Array(vec![
                        Json::Number("1".into()),
                        Json::Number("-2.5e3".into()),
                        Json::Bool(true),
                        Json::Null
                    ])
                ),
                ("b".into(), Json::String("x\"\u{e9}\u{1F600}\n".into())),
            ])
        );
    }

    #[test]
    fn refuses_what_is_not_json() {
        for bad in [
            "",
            "[1,]",
            "{\"a\"}",
            "01x",
            "\"\\ud800\"",
            "[",
            "\"a",
            "tru",
            "1 2",
            "-",
            "1.",
            "\"\u{1}\"",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        let deep = "[".repeat(MAX_DEPTH + 2);
        assert!(parse(&deep).unwrap_err().contains("deep"));
    }

    #[test]
    fn writes_strings_that_parse_back() {
        let mut out = String::new();
        string(&mut out, "a\"b\\c\n\u{1}é");
        assert_eq!(parse(&out).unwrap(), Json::String("a\"b\\c\n\u{1}é".into()));
        let mut out = String::new();
        let mut o = Obj::new(&mut out);
        o.str("s", "x").num("n", 3).bool("b", false).raw("r", "[1]");
        o.end();
        assert_eq!(out, r#"{"s":"x","n":3,"b":false,"r":[1]}"#);
    }
}
