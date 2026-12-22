// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What a device keeps and reads back, or is handed to keep: the face's
//! adaptation data of a receiver and of a send (stored by the host, served
//! to every controller) and a firmware image's header. The first byte
//! chooses the reader. What parses is written again and parses to the
//! same (a control character in a name or an identity as U+FFFD, the
//! writer's rule); what the writers make always parses.

#![no_main]

use anyway_control_device::firmware::ImageHeader;
use anyway_control_face::adaptation::{self, Adaptation};
use libfuzzer_sys::fuzz_target;

/// `text` with each control character as U+FFFD, as `adaptation::write`
/// writes a header line's value.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

fuzz_target!(|data: &[u8]| {
    let Some((&pick, bytes)) = data.split_first() else {
        return;
    };
    match pick % 4 {
        0 => {
            if let Ok(a) = adaptation::parse(bytes) {
                let again = adaptation::parse(&adaptation::write(&a))
                    .expect("written adaptation data parses");
                // A control character in the name or the identity (which
                // `parse` takes from stored data; the face refuses it from
                // a controller) is written as U+FFFD, and no other way.
                assert_eq!(again.name, one_line(&a.name));
                assert_eq!(again.identity, a.identity.as_deref().map(one_line));
                assert_eq!(again.sdp, a.sdp);
                // Written once more, nothing changes.
                assert_eq!(adaptation::write(&again), adaptation::write(&a));
            }
        }
        1 => {
            let _ = adaptation::parse_send(bytes);
            let _ = adaptation::asks_unicast(bytes);
        }
        2 => {
            // Any text at all as a name and an identity: what is written
            // parses, whatever a host held from before.
            let text = String::from_utf8_lossy(bytes);
            let middle = text
                .char_indices()
                .nth(text.chars().count() / 2)
                .map_or(text.len(), |(i, _)| i);
            let (name, identity) = text.split_at(middle);
            if !name.is_empty() {
                let a = Adaptation {
                    name: name.to_string(),
                    identity: Some(identity.to_string()),
                    sdp: None,
                };
                adaptation::parse(&adaptation::write(&a)).expect("what is written parses");
            }
        }
        _ => {
            if let Ok(h) = ImageHeader::parse(bytes) {
                let again = ImageHeader::parse(&h.to_bytes()).expect("a written header parses");
                assert_eq!(again, h);
            }
        }
    }
});
