// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_gen::{generate, Options, Outcome};
use clap::Parser;
use std::path::PathBuf;

/// Generates the AES70 object model crate sources from the official XMI model.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The AES70-2-2024 Annex A XMI model.
    #[arg(long)]
    xmi: PathBuf,
    /// Corrections to the official model.
    #[arg(long, default_value = "tools/aes70-gen/overrides.toml")]
    overrides: PathBuf,
    /// Directory the generated files are written to.
    #[arg(long)]
    out: PathBuf,
    /// Directory of the aes70-ocp1 sources: also write the codecs of every
    /// model type there (generated.rs).
    #[arg(long)]
    ocp1_out: Option<PathBuf>,
    /// Directory of the aes70-device sources: also write the trait of every
    /// class there (generated.rs).
    #[arg(long)]
    device_out: Option<PathBuf>,
    /// Directory of the aes70-controller sources: also write the call
    /// builders, proxies and notification readers of every class there
    /// (generated.rs).
    #[arg(long)]
    controller_out: Option<PathBuf>,
    /// Include the model's descriptive text in the generated code.
    #[arg(long)]
    docs: bool,
    /// Write nothing; exit 3 if the files on disk differ from what would be generated.
    #[arg(long)]
    check: bool,
}

fn main() {
    let cli = Cli::parse();
    let options = Options {
        xmi: cli.xmi,
        overrides: cli.overrides,
        out: cli.out,
        ocp1_out: cli.ocp1_out,
        device_out: cli.device_out,
        controller_out: cli.controller_out,
        docs: cli.docs,
        check: cli.check,
    };
    let code = match generate(&options) {
        Ok((Outcome::Written(files), summary)) => {
            for f in files {
                println!("wrote {}", f.display());
            }
            println!("{summary}");
            0
        }
        Ok((Outcome::UpToDate, _)) => {
            println!("up to date");
            0
        }
        Ok((Outcome::Stale(files), _)) => {
            for f in files {
                eprintln!("stale: {}", f.display());
            }
            3
        }
        Err(message) => {
            for line in message.lines() {
                eprintln!("error: {line}");
            }
            1
        }
    };
    std::process::exit(code);
}
