//! The README and `PROVISIONAL` stay in step.

/// The README lists every Provisional rule, word for word.
#[test]
fn readme_lists_every_provisional_rule() {
    let readme = include_str!("../README.md");
    for rule in aes70_controller::PROVISIONAL {
        assert!(
            readme.contains(&format!("- {rule}\n")),
            "missing from the README: {rule}"
        );
    }
}
