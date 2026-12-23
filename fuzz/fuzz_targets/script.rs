// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! An input read as a script: one byte for each choice, and texts that are
//! templates, whole or damaged, or the input's own bytes. When it has run
//! out every choice is the first.

#[derive(Clone)]
pub struct Script<'a>(&'a [u8]);

impl<'a> Script<'a> {
    pub fn new(data: &'a [u8]) -> Script<'a> {
        Script(data)
    }

    pub fn is_over(&self) -> bool {
        self.0.is_empty()
    }

    pub fn byte(&mut self) -> u8 {
        let Some((first, rest)) = self.0.split_first() else {
            return 0;
        };
        self.0 = rest;
        *first
    }

    pub fn below(&mut self, n: usize) -> usize {
        usize::from(self.byte()) % n.max(1)
    }

    fn own(&mut self) -> &'a [u8] {
        let n = usize::from(self.byte()) * 4 + usize::from(self.byte() & 3);
        let (own, rest) = self.0.split_at(n.min(self.0.len()));
        self.0 = rest;
        own
    }

    /// One of the templates, as it is, with some bytes put in the place of
    /// others, or cut short; or bytes of the input's own.
    pub fn text(&mut self, templates: &[&str]) -> Vec<u8> {
        let how = self.byte();
        if how >= 224 || templates.is_empty() {
            return self.own().to_vec();
        }
        let mut text = templates[usize::from(how & 31) % templates.len()]
            .as_bytes()
            .to_vec();
        match how >> 5 {
            5 => {
                let at = usize::from(self.byte()) * 256 + usize::from(self.byte());
                let at = at % (text.len() + 1);
                let gone = self.below(16).min(text.len() - at);
                let own = self.own();
                text.splice(at..at + gone, own.iter().copied());
            }
            6 => {
                let at = usize::from(self.byte()) * 256 + usize::from(self.byte());
                text.truncate(at % (text.len() + 1));
            }
            _ => {}
        }
        text
    }
}
