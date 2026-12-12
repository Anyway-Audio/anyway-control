use std::path::Path;

fn main() {
    // TEMPORARY until Task 6: `aes70-gen --temp-types` regenerates the data
    // types and class tables of aes70-model from the reference model, by fixed workspace paths.
    if std::env::args().nth(1).as_deref() == Some("--temp-types") {
        temporary_generate_types();
        return;
    }
    eprintln!("usage: aes70-gen <model.xmi> <output-dir> [--docs]");
    std::process::exit(2);
}

// TEMPORARY until Task 6.
fn temporary_generate_types() {
    use aes70_gen::{emit, resolve, xmi};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fail = |errs: Vec<String>| -> ! {
        for e in errs {
            eprintln!("error: {e}");
        }
        std::process::exit(1);
    };
    let raw = xmi::read_xmi(&root.join("reference/AES70-2-2024-AnnexA.xmi"))
        .unwrap_or_else(|e| fail(vec![e.to_string()]));
    let ov = resolve::load_overrides(&root.join("tools/aes70-gen/overrides.toml"))
        .unwrap_or_else(|e| fail(vec![e]));
    let model = resolve::resolve(&raw, &ov).unwrap_or_else(|e| fail(e));
    let types = emit::emit_types(&model, false).unwrap_or_else(|e| fail(e));
    let classes = emit::emit_classes(&model, false).unwrap_or_else(|e| fail(e));
    let out = root.join("crates/aes70-model/src/generated");
    std::fs::create_dir_all(&out).unwrap_or_else(|e| fail(vec![e.to_string()]));
    std::fs::write(out.join("mod.rs"), emit::emit_mod())
        .unwrap_or_else(|e| fail(vec![e.to_string()]));
    std::fs::write(out.join("types.rs"), types).unwrap_or_else(|e| fail(vec![e.to_string()]));
    std::fs::write(out.join("classes.rs"), classes).unwrap_or_else(|e| fail(vec![e.to_string()]));
}
