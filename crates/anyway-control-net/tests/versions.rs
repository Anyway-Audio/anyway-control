// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The published crates are one release. This test reads the other crates'
//! manifests and the workspace's, which are not in this crate's package, so
//! `Cargo.toml` leaves the file out of the package (`exclude`); it runs in
//! the repository.

/// The published crates (the five, anyway-control-web and anyway-control-discovery,
/// published from 0.1.0-alpha.8) are one release: every dependency on a sibling that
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
        (
            "anyway-control-model",
            include_str!("../../anyway-control-model/Cargo.toml"),
        ),
        (
            "anyway-control-ocp1",
            include_str!("../../anyway-control-ocp1/Cargo.toml"),
        ),
        (
            "anyway-control-device",
            include_str!("../../anyway-control-device/Cargo.toml"),
        ),
        (
            "anyway-control-client",
            include_str!("../../anyway-control-client/Cargo.toml"),
        ),
        (
            "anyway-trust",
            include_str!("../../anyway-trust/Cargo.toml"),
        ),
        ("anyway-control-net", include_str!("../Cargo.toml")),
        (
            "anyway-control-web",
            include_str!("../../anyway-control-web/Cargo.toml"),
        ),
        (
            "anyway-control-discovery",
            include_str!("../../anyway-control-discovery/Cargo.toml"),
        ),
    ];
    let pin = format!("version = \"={workspace_version}\"");
    let mut pins = 0;
    for (name, manifest) in manifests {
        for line in manifest.lines().map(str::trim) {
            let sibling = line.starts_with("anyway-control-") || line.starts_with("anyway-trust ");
            if line.starts_with('#') || !sibling {
                continue;
            }
            if line.contains("version") {
                assert!(line.contains(&pin), "{name}: {line} must carry {pin}");
                pins += 1;
            }
        }
    }
    // ocp1 1, device 2, controller 3, net 5 (anyway-trust too), web 3, discovery 3 (model, and net and device
    // for its server feature); the model has none.
    assert_eq!(pins, 17, "every sibling dependency of the published crates");
}
