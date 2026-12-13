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

/// The crate and the cores it is built on are one release.
#[test]
fn versions_agree() {
    let manifest = include_str!("../Cargo.toml");
    let pin = format!("version = \"={}\"", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        manifest.matches(&pin).count(),
        4,
        "two dependencies and two dev-dependencies pin {pin}"
    );
    assert_eq!(env!("CARGO_PKG_VERSION"), "0.1.0-alpha.5");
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
}
