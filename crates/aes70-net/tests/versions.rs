// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The published crates are one release. This test reads the other crates'
//! manifests and the workspace's, which are not in this crate's package, so
//! `Cargo.toml` leaves the file out of the package (`exclude`); it runs in
//! the repository.

/// The published crates (the five, and aes70-web, first published with
/// 0.1.0-alpha.6; aes70-discovery is read too, though not yet published)
/// are one release: every dependency on a sibling that
/// carries a version carries exactly the workspace version.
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
    let manifests = [
        ("aes70-model", include_str!("../../aes70-model/Cargo.toml")),
        ("aes70-ocp1", include_str!("../../aes70-ocp1/Cargo.toml")),
        (
            "aes70-device",
            include_str!("../../aes70-device/Cargo.toml"),
        ),
        (
            "aes70-controller",
            include_str!("../../aes70-controller/Cargo.toml"),
        ),
        ("aes70-net", include_str!("../Cargo.toml")),
        ("aes70-web", include_str!("../../aes70-web/Cargo.toml")),
        (
            "aes70-discovery",
            include_str!("../../aes70-discovery/Cargo.toml"),
        ),
    ];
    let pin = format!("version = \"={workspace_version}\"");
    let mut pins = 0;
    for (name, manifest) in manifests {
        for line in manifest.lines().map(str::trim) {
            if line.starts_with('#') || !line.starts_with("aes70-") {
                continue;
            }
            if line.contains("version") {
                assert!(line.contains(&pin), "{name}: {line} must carry {pin}");
                pins += 1;
            }
        }
    }
    // ocp1 1, device 2, controller 3, net 4, web 3; the model and discovery
    // have none.
    assert_eq!(pins, 13, "every sibling dependency of the published crates");
}
