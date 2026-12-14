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
/// spaces and white space is trimmed from both ends; a name that is then
/// empty is not usable. The name is cut to [`MAX_INSTANCE_LEN`] bytes on a
/// character boundary, and trimmed again at its end. Provisional (see
/// [`PROVISIONAL`](crate::PROVISIONAL)).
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

/// Control characters as spaces, white space trimmed from both ends.
fn clean(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    String::from(spaced.trim())
}

/// The longest start of `name` of at most `max` bytes that ends on a
/// character boundary, with white space trimmed from its end.
fn cut(name: &str, max: usize) -> String {
    let mut end = name.len().min(max);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    String::from(name[..end].trim_end())
}
