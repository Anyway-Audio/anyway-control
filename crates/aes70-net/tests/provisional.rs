// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The README and `PROVISIONAL` stay in step.

/// The bullets of the README's "Provisional rules" section, in order.
fn readme_rules() -> Vec<&'static str> {
    let readme = include_str!("../README.md");
    let (_, section) = readme
        .split_once("\n## Provisional rules\n")
        .expect("the README has a Provisional rules section");
    let section = section.split("\n## ").next().unwrap_or(section);
    section
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .collect()
}

/// The README lists every Provisional rule, word for word.
#[test]
fn readme_lists_every_provisional_rule() {
    let readme = include_str!("../README.md");
    for rule in aes70_net::PROVISIONAL {
        assert!(
            readme.contains(&format!("- {rule}\n")),
            "missing from the README: {rule}"
        );
    }
}

/// The README's list is `PROVISIONAL`, in the same order, nothing more.
#[test]
fn readme_list_equals_provisional() {
    assert_eq!(readme_rules(), aes70_net::PROVISIONAL);
}

/// One rule per entry: no entry repeats another, none is empty or spans
/// lines.
#[test]
fn provisional_entries_are_single_and_distinct() {
    let rules = aes70_net::PROVISIONAL;
    for (i, rule) in rules.iter().enumerate() {
        assert!(!rule.trim().is_empty(), "entry {i} is empty");
        assert!(!rule.contains('\n'), "entry {i} spans lines: {rule}");
        assert_eq!(rule.trim(), *rule, "entry {i} has spaces around it");
        assert!(
            !rules[..i].contains(rule),
            "entry {i} repeats an earlier one: {rule}"
        );
    }
}

/// The five published crates are one release: every dependency on a sibling
/// that carries a version carries exactly the workspace version.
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
    // ocp1 1, device 2, controller 3, net 4; the model has none.
    assert_eq!(pins, 10, "every sibling dependency of the five crates");
}

/// The README tells an alpha.4 user what to change.
#[test]
fn readme_has_the_migration_and_the_changes() {
    let readme = include_str!("../README.md");
    for heading in [
        "\n## Moving from 0.1.0-alpha.4\n",
        "\n## Changes in 0.1.0-alpha.5\n",
        "\n## Provisional rules\n",
    ] {
        assert!(readme.contains(heading), "{heading}");
    }
    let (_, migration) = readme
        .split_once("\n## Moving from 0.1.0-alpha.4\n")
        .expect("migration section");
    let migration = migration.split("\n## ").next().unwrap_or(migration);
    for word in ["Admitted", "tokio", "1.85"] {
        assert!(
            migration.contains(word),
            "the migration section lacks {word}"
        );
    }
}
