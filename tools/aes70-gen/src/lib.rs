//! Generator library for the AES70 object model.
pub mod emit;
pub mod ir;
pub mod resolve;
pub mod typeref;
pub mod xmi;

use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// What to generate, from where, and where to.
pub struct Options {
    pub xmi: PathBuf,
    pub overrides: PathBuf,
    pub out: PathBuf,
    pub docs: bool,
    pub check: bool,
}

/// What `generate` did.
#[derive(Debug)]
pub enum Outcome {
    /// Files written (all four, in order).
    Written(Vec<PathBuf>),
    /// `--check`: everything on disk matches.
    UpToDate,
    /// `--check`: these files differ or are missing.
    Stale(Vec<PathBuf>),
}

/// Runs the pipeline. Every message of a failing stage is in the `Err`, one per line.
pub fn generate(o: &Options) -> Result<Outcome, String> {
    let raw = xmi::read_xmi(&o.xmi).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&o.xmi).map_err(|e| format!("{}: {e}", o.xmi.display()))?;
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let ov = resolve::load_overrides(&o.overrides)?;
    let model = resolve::resolve(&raw, &ov).map_err(|e| e.join("\n"))?;
    let types = emit::emit_types(&model, o.docs).map_err(|e| e.join("\n"))?;
    let classes = emit::emit_classes(&model, o.docs).map_err(|e| e.join("\n"))?;
    let desc = emit::emit_desc(&model).map_err(|e| e.join("\n"))?;
    let files = [
        ("mod.rs", emit::emit_mod(&sha)),
        ("types.rs", types),
        ("classes.rs", classes),
        ("desc.rs", desc),
    ];
    if o.check {
        let stale: Vec<PathBuf> = files
            .iter()
            .map(|(name, text)| (o.out.join(name), text))
            .filter(|(path, text)| std::fs::read(path).ok().as_deref() != Some(text.as_bytes()))
            .map(|(path, _)| path)
            .collect();
        return Ok(if stale.is_empty() {
            Outcome::UpToDate
        } else {
            Outcome::Stale(stale)
        });
    }
    std::fs::create_dir_all(&o.out).map_err(|e| format!("{}: {e}", o.out.display()))?;
    let mut written = Vec::new();
    for (name, text) in &files {
        let path = o.out.join(name);
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    Ok(Outcome::Written(written))
}
