// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `/bulk/senders` and `/bulk/receivers` (`bulk-sender-post-schema.json`,
//! `bulk-receiver-post-schema.json`, `bulk-response-schema.json`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::NmosError;
use crate::id::Uuid;
use crate::json_memory::check_body;

/// One element of a bulk request: a resource and its patch, the patch not
/// yet read (each is read and checked on its own, and a bad one fails only
/// its element).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(remote = "Self")]
pub struct BulkItem {
    /// The Sender or Receiver.
    pub id: Uuid,
    /// Its `PATCH /staged` body.
    pub params: Value,
}
crate::serde_util::object_only!(BulkItem);

/// One element of a bulk answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkResult {
    /// The Sender or Receiver.
    pub id: Uuid,
    /// The status its own `PATCH` would have had.
    pub code: u16,
    /// The message, for an error only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Debug detail, for an error only (written as null when it has none).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::serde_util::absent_or_null"
    )]
    pub debug: Option<Option<String>>,
}

impl BulkResult {
    /// The element's result: its status, or its error.
    pub fn of(id: Uuid, result: Result<u16, NmosError>) -> BulkResult {
        match result {
            Ok(code) => BulkResult {
                id,
                code,
                error: None,
                debug: None,
            },
            Err(e) => BulkResult {
                id,
                code: e.code,
                error: Some(e.error),
                debug: Some(e.debug),
            },
        }
    }
}

/// Reads a bulk request body. The whole body is refused (400) only if it
/// is not an array of objects with an `id` and `params` and nothing else.
/// `params` is not looked at here, whatever it holds (an array, a
/// string): the RAML validates the body "ignoring the content of the
/// `params` field", which each element reads and fails on its own, so a
/// bad `params` is that element's 400 in the 200 answer. A body that would
/// take more than 8 MiB of memory once read is refused before it is (413).
pub fn parse_bulk(body: &[u8]) -> Result<Vec<BulkItem>, NmosError> {
    check_body(body)?;
    let items: Vec<BulkItem> = serde_json::from_slice(body).map_err(|e| {
        NmosError::bad_request("the bulk request is not an array of {id, params}")
            .with_debug(e.to_string())
    })?;
    Ok(items)
}

impl BulkItem {
    /// Runs each element in order through `stage` (which reads the patch,
    /// finds the resource, stages and activates as for a single `PATCH`,
    /// and returns the status), each with its own result. The same ID twice
    /// is run twice, in order, so the last one wins (IS-05 leaves this to
    /// the implementation).
    pub fn run_all<F>(items: Vec<BulkItem>, mut stage: F) -> Vec<BulkResult>
    where
        F: FnMut(Uuid, Value) -> Result<u16, NmosError>,
    {
        items
            .into_iter()
            .map(|i| BulkResult::of(i.id, stage(i.id, i.params)))
            .collect()
    }
}
