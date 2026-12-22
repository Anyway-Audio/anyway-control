// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AMWA IS-04 schemas of each version, compiled once.

use std::collections::BTreeMap;

use serde_json::Value;

use super::schema_files::{self, SchemaFile};
use super::version::{ApiVersion, ResourceType, VERSIONS};

fn files(v: ApiVersion) -> &'static [SchemaFile] {
    match v.minor {
        0 => schema_files::V1_0,
        1 => schema_files::V1_1,
        2 => schema_files::V1_2,
        _ => schema_files::V1_3,
    }
}

fn url(v: ApiVersion, file: &str) -> String {
    // Never fetched: every file is added as a resource first.
    format!("http://amwa.schemas.invalid/is-04/{v}/{file}")
}

/// What a schema is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Schema {
    /// A resource of this kind (`node.json`, ...).
    Resource(ResourceType),
    /// The body of `POST /subscriptions`.
    SubscriptionRequest,
}

impl Schema {
    fn file(self, v: ApiVersion) -> String {
        match self {
            Schema::Resource(kind) => format!("{}.json", kind.singular()),
            Schema::SubscriptionRequest if v == ApiVersion::V1_0 => {
                "queryapi-v1.0-subscriptions-post-request.json".into()
            }
            Schema::SubscriptionRequest => "queryapi-subscriptions-post-request.json".into(),
        }
    }
}

/// A validator over the schemas of every served version.
pub(crate) struct Validator {
    schemas: boon::Schemas,
    index: BTreeMap<(ApiVersion, Schema), boon::SchemaIndex>,
}

/// The most bytes of a schema error given back.
pub(crate) const MAX_ERROR_BYTES: usize = 2048;

impl Validator {
    /// Compiles the schemas. An error names the file that did not compile,
    /// which cannot happen with the files this crate is built with (the
    /// tests compile them).
    pub(crate) fn new() -> Result<Validator, String> {
        let mut compiler = boon::Compiler::new();
        compiler.set_default_draft(boon::Draft::V4);
        compiler.enable_format_assertions();
        for v in VERSIONS {
            for (name, text) in files(v) {
                let value: Value =
                    serde_json::from_str(text).map_err(|e| format!("{v} {name}: {e}"))?;
                compiler
                    .add_resource(&url(v, name), value)
                    .map_err(|e| format!("{v} {name}: {e}"))?;
            }
        }
        let mut schemas = boon::Schemas::new();
        let mut index = BTreeMap::new();
        for v in VERSIONS {
            let mut wanted: Vec<Schema> = ResourceType::ALL
                .into_iter()
                .map(Schema::Resource)
                .collect();
            wanted.push(Schema::SubscriptionRequest);
            for s in wanted {
                let file = s.file(v);
                let i = compiler
                    .compile(&url(v, &file), &mut schemas)
                    .map_err(|e| format!("{v} {file}: {e}"))?;
                index.insert((v, s), i);
            }
        }
        Ok(Validator { schemas, index })
    }

    /// Checks `value` against a schema of version `v`; the error says where
    /// it fails.
    pub(crate) fn check(&self, v: ApiVersion, schema: Schema, value: &Value) -> Result<(), String> {
        let Some(i) = self.index.get(&(v, schema)) else {
            return Err(format!("no schema for {v}"));
        };
        self.schemas.validate(value, *i).map_err(|e| {
            // The whole report repeats the value at each fault: megabytes
            // for a large body. The start says what is wrong.
            let mut text = format!("{e:#}");
            if text.len() > MAX_ERROR_BYTES {
                let mut cut = MAX_ERROR_BYTES;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                text.push_str(" ...");
            }
            text
        })
    }
}
