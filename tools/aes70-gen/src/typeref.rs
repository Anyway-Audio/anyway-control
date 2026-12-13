// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Type strings as written in the model, such as `OcaList<OcaPort>` or
//! `OcaMap<OcaONo,OcaList<OcaMediaClockRate>>`, parsed into a tree.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeRef {
    Named(String),
    Generic {
        name: String,
        args: Vec<TypeRef>,
    },
    Void,
    /// A numeric generic argument, such as the 16 in `OcaBlobFixedLen<16>`.
    /// Valid only as a generic argument.
    Const(u32),
}

/// Parse a type string. Leading/trailing blanks, and blanks around `<`, `,`
/// and `>`, are ignored. `void` is [`TypeRef::Void`]. A number is accepted
/// only as a generic argument.
pub fn parse_type(s: &str) -> Result<TypeRef, String> {
    let mut p = Parser { s, pos: 0 };
    let t = p
        .ty(false)
        .map_err(|e| format!("bad type string {s:?}: {e}"))?;
    p.skip_blanks();
    if p.pos != s.len() {
        return Err(format!(
            "bad type string {s:?}: unexpected {:?} at byte {}",
            &s[p.pos..],
            p.pos
        ));
    }
    Ok(t)
}

struct Parser<'a> {
    s: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn skip_blanks(&mut self) {
        let rest = &self.s[self.pos..];
        self.pos += rest.len() - rest.trim_start().len();
    }

    fn eat(&mut self, c: char) -> bool {
        self.skip_blanks();
        if self.s[self.pos..].starts_with(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn ident(&mut self) -> Result<&str, String> {
        self.skip_blanks();
        let rest = &self.s[self.pos..];
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        if len == 0 {
            return Err(format!("expected a type name at byte {}", self.pos));
        }
        self.pos += len;
        Ok(&rest[..len])
    }

    fn ty(&mut self, is_arg: bool) -> Result<TypeRef, String> {
        let start = self.pos;
        let name = self.ident()?.to_string();
        if name.starts_with(|c: char| c.is_ascii_digit()) {
            return match name.parse::<u32>() {
                Ok(n) if is_arg => Ok(TypeRef::Const(n)),
                Ok(_) => Err(format!("a number is not a type (byte {start})")),
                Err(_) => Err(format!("bad name {name:?} at byte {start}")),
            };
        }
        if !self.eat('<') {
            return Ok(if name == "void" {
                TypeRef::Void
            } else {
                TypeRef::Named(name)
            });
        }
        let mut args = vec![self.ty(true)?];
        while self.eat(',') {
            args.push(self.ty(true)?);
        }
        if !self.eat('>') {
            return Err(format!("expected ',' or '>' at byte {}", self.pos));
        }
        Ok(TypeRef::Generic { name, args })
    }
}
