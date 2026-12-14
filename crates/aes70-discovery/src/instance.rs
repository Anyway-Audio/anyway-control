// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instance names (RFC 6763 §4.1.1) and their renaming (RFC 6763
//! appendix D).

use alloc::format;
use alloc::string::String;

/// The longest instance name, in bytes: one DNS label (RFC 6763 §4.1.1).
pub const MAX_INSTANCE_LEN: usize = 63;

/// The instance name of a device with no usable device or model name.
pub const DEFAULT_INSTANCE: &str = "AES70 device";

/// The instance name a device announces: its device name, else its model
/// name, else [`DEFAULT_INSTANCE`]. In each, control characters become
/// spaces, and characters that show nothing are trimmed from both ends:
/// white space, controls, the zero-width U+200B to U+200D, U+2060 and
/// U+FEFF, and the bidirectional controls (U+061C, U+200E, U+200F, U+202A
/// to U+202E, U+2066 to U+2069). A name that is then empty, one with no
/// visible character, is not usable. The name is cut to
/// [`MAX_INSTANCE_LEN`] bytes on a character boundary, and trimmed again
/// at its end. Provisional (see [`PROVISIONAL`](crate::PROVISIONAL)).
///
/// The cut does not leave a character without the combining marks that
/// follow it: it falls before that character instead. With no Unicode
/// tables this is best effort: the marks are those of U+0300 to U+036F,
/// U+1AB0 to U+1AFF, U+1DC0 to U+1DFF, U+20D0 to U+20FF, U+FE20 to U+FE2F,
/// the variation selectors (U+FE00 to U+FE0F, U+E0100 to U+E01EF), the
/// emoji skin tones (U+1F3FB to U+1F3FF) and the zero-width joiner U+200D.
/// A name that would be left empty that way (one character and nothing
/// but marks to the cut) is cut between marks.
///
/// The name is not put in Unicode normal form C, which RFC 6763 §4.1.3
/// recommends: that needs tables this crate does not carry.
///
/// ```
/// use aes70_discovery::instance_name;
///
/// assert_eq!(instance_name("Stage Left Amp", "Model 2"), "Stage Left Amp");
/// assert_eq!(instance_name("  ", "Model 2"), "Model 2");
/// assert_eq!(instance_name("", ""), "AES70 device");
/// assert_eq!(instance_name(&"\u{e9}".repeat(40), "").len(), 62);
/// ```
pub fn instance_name(device_name: &str, model_name: &str) -> String {
    [device_name, model_name]
        .into_iter()
        .map(|n| cut(&clean(n), MAX_INSTANCE_LEN))
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_INSTANCE))
}

/// The `n`th name for an instance whose name `base` is taken (RFC 6763
/// appendix D): `base` itself for `n` of 0 or 1, else `base (n)`, with
/// `base` cut on a character boundary so that the whole fits in
/// [`MAX_INSTANCE_LEN`] bytes. `base` is first cleaned as
/// [`instance_name`] cleans a device name ([`DEFAULT_INSTANCE`] if
/// nothing is left).
///
/// ```
/// use aes70_discovery::numbered_instance;
///
/// assert_eq!(numbered_instance("Stage Left Amp", 2), "Stage Left Amp (2)");
/// let long = numbered_instance(&"x".repeat(63), 2);
/// assert_eq!(long.len(), 63);
/// assert!(long.ends_with("x (2)"));
/// ```
pub fn numbered_instance(base: &str, n: u32) -> String {
    let base = instance_name(base, "");
    if n <= 1 {
        return base;
    }
    let suffix = format!(" ({n})");
    // The suffix is at most 13 bytes (" (4294967295)"), so at least 50
    // remain: the first character of any name fits, and the stem is never
    // empty.
    let mut name = cut(&base, MAX_INSTANCE_LEN - suffix.len());
    name.push_str(&suffix);
    name
}

/// Control characters as spaces, invisible characters trimmed from both
/// ends.
fn clean(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    String::from(spaced.trim_matches(invisible))
}

/// A character that shows nothing: trimmed from the ends of a name.
fn invisible(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c as u32,
            0x200b..=0x200f | 0x2060 | 0xfeff | 0x061c | 0x202a..=0x202e | 0x2066..=0x2069
        )
}

/// A character that belongs with the one before it (best effort, see
/// [`instance_name`]).
fn attached(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036f
            | 0x1ab0..=0x1aff
            | 0x1dc0..=0x1dff
            | 0x20d0..=0x20ff
            | 0xfe20..=0xfe2f
            | 0xfe00..=0xfe0f
            | 0xe0100..=0xe01ef
            | 0x1f3fb..=0x1f3ff
            | 0x200d
    )
}

/// The longest start of `name` of at most `max` bytes that ends on a
/// character boundary and not just before a mark (see [`instance_name`]),
/// with invisible characters trimmed from its end.
fn cut(name: &str, max: usize) -> String {
    let mut end = name.len().min(max);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let plain = end;
    // Back over the marks that would be cut off, then over their base.
    while end > 0 && name[end..].chars().next().is_some_and(attached) {
        end = name[..end].char_indices().next_back().map_or(0, |(i, _)| i);
    }
    if end == 0 {
        end = plain;
    }
    String::from(name[..end].trim_end_matches(invisible))
}
