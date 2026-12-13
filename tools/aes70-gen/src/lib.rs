// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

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
    /// Where the OCP.1 codecs (`generated.rs`) go; none written when unset.
    pub ocp1_out: Option<PathBuf>,
    /// Where the device-side class traits (`generated.rs`) go; none written when unset.
    pub device_out: Option<PathBuf>,
    /// Where the controller-side call builders and proxies (`generated.rs`)
    /// go; none written when unset.
    pub controller_out: Option<PathBuf>,
    pub docs: bool,
    pub check: bool,
}

/// What `generate` did.
#[derive(Debug)]
pub enum Outcome {
    /// Files written (the four model files, then the codecs, the class
    /// traits and the controller side if asked for).
    Written(Vec<PathBuf>),
    /// `--check`: everything on disk matches.
    UpToDate,
    /// `--check`: these files differ or are missing.
    Stale(Vec<PathBuf>),
}

/// Runs the pipeline; also returns a summary line of the accessor links
/// (`accessors: N of M properties have a getter, K have a setter`). Every
/// message of a failing stage is in the `Err`, one per line.
pub fn generate(o: &Options) -> Result<(Outcome, String), String> {
    let raw = xmi::read_xmi(&o.xmi).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&o.xmi).map_err(|e| format!("{}: {e}", o.xmi.display()))?;
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let ov = resolve::load_overrides(&o.overrides)?;
    let model = resolve::resolve(&raw, &ov).map_err(|e| e.join("\n"))?;
    let (all, get, set) = model.accessor_counts();
    let summary =
        format!("accessors: {get} of {all} properties have a getter, {set} have a setter");
    let types = emit::emit_types(&model, o.docs).map_err(|e| e.join("\n"))?;
    let classes = emit::emit_classes(&model, o.docs).map_err(|e| e.join("\n"))?;
    let desc = emit::emit_desc(&model).map_err(|e| e.join("\n"))?;
    let mut files = vec![
        (o.out.join("mod.rs"), emit::emit_mod(&sha)),
        (o.out.join("types.rs"), types),
        (o.out.join("classes.rs"), classes),
        (o.out.join("desc.rs"), desc),
    ];
    if let Some(dir) = &o.ocp1_out {
        let codecs = emit::emit_codecs(&model).map_err(|e| e.join("\n"))?;
        files.push((dir.join("generated.rs"), codecs));
    }
    if let Some(dir) = &o.device_out {
        let traits = emit::emit_device(&model, o.docs).map_err(|e| e.join("\n"))?;
        files.push((dir.join("generated.rs"), traits));
    }
    if let Some(dir) = &o.controller_out {
        let proxies = emit::emit_controller(&model, o.docs).map_err(|e| e.join("\n"))?;
        files.push((dir.join("generated.rs"), proxies));
    }
    if o.check {
        let stale: Vec<PathBuf> = files
            .iter()
            .filter(|(path, text)| std::fs::read(path).ok().as_deref() != Some(text.as_bytes()))
            .map(|(path, _)| path.clone())
            .collect();
        let outcome = if stale.is_empty() {
            Outcome::UpToDate
        } else {
            Outcome::Stale(stale)
        };
        return Ok((outcome, summary));
    }
    let mut written = Vec::new();
    for (path, text) in files {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    Ok((Outcome::Written(written), summary))
}
