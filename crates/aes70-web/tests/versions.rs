// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! This crate is one release with its siblings. The test reads the
//! workspace's manifest, which is not in this crate's package, so
//! `Cargo.toml` leaves the file out of the package (`exclude`); it runs in
//! the repository.

/// The crate carries the workspace version, and every dependency on a
/// sibling carries exactly that version.
#[test]
fn versions_agree() {
    let root = include_str!("../../../Cargo.toml");
    let workspace_version = root
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|l| l.strip_suffix('"'))
        .expect("the root Cargo.toml has a workspace version");
    assert_eq!(env!("CARGO_PKG_VERSION"), workspace_version);
    let pin = format!("version = \"={workspace_version}\"");
    let mut pins = 0;
    for line in include_str!("../Cargo.toml").lines().map(str::trim) {
        if line.starts_with('#') || !line.starts_with("aes70-") {
            continue;
        }
        assert!(line.contains(&pin), "{line} must carry {pin}");
        pins += 1;
    }
    // aes70-controller, and as dev-dependencies aes70-controller and
    // aes70-device.
    assert_eq!(pins, 3, "every sibling dependency");
}
