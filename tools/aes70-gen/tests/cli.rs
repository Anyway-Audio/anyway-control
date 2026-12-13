// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_gen::xmi::real_model_for_test;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_aes70-gen");

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn mini() -> PathBuf {
    manifest().join("tests/fixtures/mini.xmi")
}

/// A unique scratch directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("aes70-gen-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    /// An empty overrides file.
    fn empty_overrides(&self) -> PathBuf {
        let p = self.path("overrides.toml");
        std::fs::write(&p, "").unwrap();
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(xmi: &Path, overrides: &Path, out: &Path, extra: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--xmi")
        .arg(xmi)
        .arg("--overrides")
        .arg(overrides)
        .arg("--out")
        .arg(out)
        .args(extra)
        .output()
        .unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn writes_four_files() {
    let s = Scratch::new("writes");
    let out = s.path("out");
    let o = run(&mini(), &s.empty_overrides(), &out, &[]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    for f in ["mod.rs", "types.rs", "classes.rs", "desc.rs"] {
        assert!(out.join(f).is_file(), "{f} missing");
    }
}

#[test]
fn codecs_written_only_with_ocp1_out() {
    let s = Scratch::new("ocp1");
    let ov = s.empty_overrides();
    let (out, ocp1) = (s.path("out"), s.path("ocp1"));
    assert_eq!(run(&mini(), &ov, &out, &[]).status.code(), Some(0));
    assert!(!out.join("generated.rs").exists() && !ocp1.exists());
    let flag = ["--ocp1-out", ocp1.to_str().unwrap()];
    let o = run(&mini(), &ov, &out, &flag);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(ocp1.join("generated.rs").is_file());
    assert!(!out.join("generated.rs").exists());
}

#[test]
fn traits_written_only_with_device_out() {
    let s = Scratch::new("device");
    let ov = s.empty_overrides();
    let (out, ocp1, device) = (s.path("out"), s.path("ocp1"), s.path("device"));
    let o1 = ["--ocp1-out", ocp1.to_str().unwrap()];
    assert_eq!(run(&mini(), &ov, &out, &o1).status.code(), Some(0));
    assert!(!device.exists());
    let both = [
        "--ocp1-out",
        ocp1.to_str().unwrap(),
        "--device-out",
        device.to_str().unwrap(),
    ];
    let o = run(&mini(), &ov, &out, &both);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let traits = std::fs::read_to_string(device.join("generated.rs")).unwrap();
    assert!(traits.contains("pub trait OcaMute: OcaRoot"), "{traits}");
    // The codecs are not the traits.
    assert_ne!(
        std::fs::read(ocp1.join("generated.rs")).unwrap(),
        traits.as_bytes()
    );
    // --check covers the traits too.
    let mut check = both.to_vec();
    check.push("--check");
    assert_eq!(run(&mini(), &ov, &out, &check).status.code(), Some(0));
    std::fs::write(device.join("generated.rs"), format!("{traits} ")).unwrap();
    let o = run(&mini(), &ov, &out, &check);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert!(stderr(&o).contains("device"), "{}", stderr(&o));
}

#[test]
fn check_covers_the_codecs() {
    let s = Scratch::new("ocp1check");
    let ov = s.empty_overrides();
    let (out, ocp1) = (s.path("out"), s.path("ocp1"));
    let flag = ["--ocp1-out", ocp1.to_str().unwrap()];
    let check = ["--ocp1-out", ocp1.to_str().unwrap(), "--check"];
    assert_eq!(run(&mini(), &ov, &out, &flag).status.code(), Some(0));
    assert_eq!(run(&mini(), &ov, &out, &check).status.code(), Some(0));
    let codecs = ocp1.join("generated.rs");
    let mut edited = std::fs::read(&codecs).unwrap();
    edited.push(b' ');
    std::fs::write(&codecs, &edited).unwrap();
    let o = run(&mini(), &ov, &out, &check);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert!(stderr(&o).contains("generated.rs"), "{}", stderr(&o));
    assert!(!stderr(&o).contains("types.rs"), "{}", stderr(&o));
    // Without the flag the codecs are not checked.
    assert_eq!(run(&mini(), &ov, &out, &["--check"]).status.code(), Some(0));
}

#[test]
fn second_run_is_byte_identical() {
    let s = Scratch::new("identical");
    let ov = s.empty_overrides();
    let (a, b) = (s.path("a"), s.path("b"));
    assert_eq!(run(&mini(), &ov, &a, &[]).status.code(), Some(0));
    assert_eq!(run(&mini(), &ov, &b, &[]).status.code(), Some(0));
    for f in ["mod.rs", "types.rs", "classes.rs", "desc.rs"] {
        assert_eq!(
            std::fs::read(a.join(f)).unwrap(),
            std::fs::read(b.join(f)).unwrap(),
            "{f}"
        );
    }
}

#[test]
fn check_passes_then_detects_edit() {
    let s = Scratch::new("check");
    let ov = s.empty_overrides();
    let out = s.path("out");
    assert_eq!(run(&mini(), &ov, &out, &[]).status.code(), Some(0));
    assert_eq!(run(&mini(), &ov, &out, &["--check"]).status.code(), Some(0));

    let types = out.join("types.rs");
    let mut edited = std::fs::read(&types).unwrap();
    edited.push(b' ');
    std::fs::write(&types, &edited).unwrap();
    let o = run(&mini(), &ov, &out, &["--check"]);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert!(stderr(&o).contains("types.rs"), "{}", stderr(&o));
    assert!(!stderr(&o).contains("classes.rs"), "{}", stderr(&o));
    assert_eq!(std::fs::read(&types).unwrap(), edited, "--check wrote");
}

#[test]
fn check_reports_missing_files_and_writes_nothing() {
    let s = Scratch::new("missing");
    let out = s.path("out");
    let o = run(&mini(), &s.empty_overrides(), &out, &["--check"]);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    for f in ["mod.rs", "types.rs", "classes.rs", "desc.rs"] {
        assert!(stderr(&o).contains(f), "{}", stderr(&o));
    }
    assert!(!out.exists());
}

#[test]
fn mod_rs_names_the_model_by_its_sha256() {
    use sha2::{Digest, Sha256};
    let s = Scratch::new("sha");
    let out = s.path("out");
    assert_eq!(
        run(&mini(), &s.empty_overrides(), &out, &[]).status.code(),
        Some(0)
    );
    let text = std::fs::read_to_string(out.join("mod.rs")).unwrap();
    let hex: String = Sha256::digest(std::fs::read(mini()).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        text.lines().nth(1),
        Some(format!("// model sha256: {hex}").as_str())
    );
    let types = std::fs::read_to_string(out.join("types.rs")).unwrap();
    assert!(!types.contains("sha256"));
}

#[test]
fn check_reports_stale_for_a_different_model_file() {
    let s = Scratch::new("othermodel");
    let ov = s.empty_overrides();
    let out = s.path("out");
    assert_eq!(run(&mini(), &ov, &out, &[]).status.code(), Some(0));
    // Same model content, different bytes.
    let mut bytes = std::fs::read(mini()).unwrap();
    bytes.extend_from_slice(b"\n");
    let other = s.path("other.xmi");
    std::fs::write(&other, bytes).unwrap();
    let o = run(&other, &ov, &out, &["--check"]);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert!(stderr(&o).contains("mod.rs"), "{}", stderr(&o));
    assert!(!stderr(&o).contains("types.rs"), "{}", stderr(&o));
}

#[test]
fn missing_model_exits_1_with_path() {
    let s = Scratch::new("nomodel");
    let o = run(
        Path::new("/nonexistent/x.xmi"),
        &s.empty_overrides(),
        &s.path("out"),
        &[],
    );
    assert_eq!(o.status.code(), Some(1));
    let e = stderr(&o);
    assert!(e.contains("/nonexistent/x.xmi"), "{e}");
    assert!(!e.contains("panicked") && !e.contains("backtrace"), "{e}");
}

#[test]
fn resolve_errors_are_all_listed() {
    let s = Scratch::new("broken");
    // The file is windows-1252: work on bytes, never through a String.
    let mut bytes = std::fs::read(mini()).unwrap();
    let needle = b"type=\"OcaString\"";
    for replacement in [&b"type=\"OcaNopeOne\""[..], &b"type=\"OcaNopeTwo\""[..]] {
        let at = bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("fixture has two OcaString references");
        bytes.splice(at..at + needle.len(), replacement.iter().copied());
    }
    let broken = s.path("broken.xmi");
    std::fs::write(&broken, bytes).unwrap();
    let o = run(&broken, &s.empty_overrides(), &s.path("out"), &[]);
    assert_eq!(o.status.code(), Some(1));
    let e = stderr(&o);
    assert!(e.contains("OcaNopeOne") && e.contains("OcaNopeTwo"), "{e}");
    assert!(!e.contains("panicked") && !e.contains("backtrace"), "{e}");
    assert!(!s.path("out").exists());
}

#[test]
fn committed_model_is_current() {
    let Some(p) = real_model_for_test() else {
        return;
    };
    let out = manifest().join("../../crates/aes70-model/src/generated");
    let ocp1 = manifest().join("../../crates/aes70-ocp1/src");
    let device = manifest().join("../../crates/aes70-device/src");
    let overrides = manifest().join("overrides.toml");
    let o = run(
        &p,
        &overrides,
        &out,
        &[
            "--ocp1-out",
            ocp1.to_str().unwrap(),
            "--device-out",
            device.to_str().unwrap(),
            "--check",
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
}
