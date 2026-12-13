// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reading a device's object tree, from the root block down.

use aes70_controller::generated::calls::{oca_block, oca_root};
use aes70_controller::model::{OcaObjectIdentification, OCA_BLOCK, ROOT_BLOCK_ONO};
use aes70_controller::tcp::Client;
use aes70_controller::{generic, resolve_class, Call, Caller, Error, Resolved};
use std::collections::{HashMap, HashSet, VecDeque};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// Commands the walk has outstanding at once, at most.
const MAX_IN_FLIGHT: usize = 8;

/// How far the walk goes.
#[derive(Clone, Copy, Debug)]
pub struct WalkLimits {
    /// Objects kept, the root block included (default 100,000); past it
    /// the walk stops adding objects.
    pub max_objects: usize,
    /// The members of a block this deep (the root block is depth 0) are
    /// not read (default 64).
    pub max_depth: usize,
    /// Read each object's label, after the tree, until this instant
    /// (default `None`: no labels). A label never fails the walk.
    pub labels_until: Option<Instant>,
}

impl Default for WalkLimits {
    fn default() -> Self {
        WalkLimits {
            max_objects: 100_000,
            max_depth: 64,
            labels_until: None,
        }
    }
}

/// One object of the tree.
#[derive(Debug)]
pub struct Node {
    pub ono: u32,
    /// `None` when the device did not give it.
    pub role: Option<String>,
    /// `None` when the device did not give it, its class has no label,
    /// or labels were not read.
    pub label: Option<String>,
    /// The class ID the device reported.
    pub class_id: Vec<u16>,
    pub class: Resolved,
    /// Empty for an object that is not a block.
    pub members: Vec<Node>,
}

/// The tree, and what the walk could not do.
#[derive(Debug)]
pub struct Walk {
    pub root: Node,
    /// Objects in `root`, itself included.
    pub count: usize,
    /// One line per thing left out: members not read, limits reached,
    /// repeats skipped.
    pub notes: Vec<String>,
}

/// Why there is no tree.
#[derive(Debug)]
pub enum WalkError {
    /// The root block's members could not be read.
    RootMembers(Error),
    /// The connection closed during the walk.
    Lost(Error),
}

/// An object as the walk collects it, by index.
struct Entry {
    ono: u32,
    role: Option<String>,
    label: Option<String>,
    class_id: Vec<u16>,
    class: Resolved,
    depth: usize,
    members: Vec<usize>,
}

impl Entry {
    fn new(ono: u32, class_id: Vec<u16>, depth: usize) -> Entry {
        Entry {
            ono,
            role: None,
            label: None,
            class: resolve_class(&class_id),
            class_id,
            depth,
            members: Vec::new(),
        }
    }
}

enum Job {
    Role(usize),
    Members(usize),
}

enum Done {
    Role(usize, Result<String, Error>),
    Members(usize, Result<Vec<OcaObjectIdentification>, Error>),
}

/// `n` and the noun, plural unless `n` is 1.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Reads the tree under the root block: each block's members (`OcaBlock`
/// method 3.5), then each object's role (`OcaRoot` method 1.5), with at
/// most 8 commands outstanding; then, with `limits.labels_until`, the
/// labels (see [`read_labels`]). Answers are applied in the order the
/// commands were made, so the tree does not depend on timing. An object
/// number already in the tree is not added again: it stays where it was
/// first found (breadth first), so a block listing itself or an ancestor
/// ends there.
pub async fn walk(client: &Client, limits: WalkLimits) -> Result<Walk, WalkError> {
    let mut entries = vec![Entry::new(ROOT_BLOCK_ONO, OCA_BLOCK.class_id.to_vec(), 0)];
    let mut seen = HashSet::from([ROOT_BLOCK_ONO]);
    let mut notes = Vec::new();
    let mut queue = VecDeque::from([Job::Role(0), Job::Members(0)]);
    let mut running = JoinSet::new();
    // Answers by the sequence number of their job, applied in order.
    let mut arrived: HashMap<u64, Done> = HashMap::new();
    let (mut issued, mut applied) = (0u64, 0u64);
    let mut full = false;
    let (mut repeats, mut too_deep) = (0usize, 0usize);
    loop {
        while running.len() < MAX_IN_FLIGHT {
            let Some(job) = queue.pop_front() else { break };
            let client = client.clone();
            let seq = issued;
            issued += 1;
            match job {
                Job::Role(i) => {
                    let call = oca_root::get_role(entries[i].ono);
                    running.spawn(async move { (seq, Done::Role(i, client.call(call).await)) });
                }
                Job::Members(i) => {
                    let call = oca_block::get_action_objects(entries[i].ono);
                    running.spawn(async move { (seq, Done::Members(i, client.call(call).await)) });
                }
            }
        }
        let Some(joined) = running.join_next().await else {
            break;
        };
        let (seq, done) = joined.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        arrived.insert(seq, done);
        while let Some(done) = arrived.remove(&applied) {
            applied += 1;
            match done {
                Done::Role(i, Ok(role)) => entries[i].role = Some(role),
                Done::Role(_, Err(e @ Error::Closed(_))) => return Err(WalkError::Lost(e)),
                // Printed as unknown.
                Done::Role(_, Err(_)) => {}
                Done::Members(0, Err(e)) => return Err(WalkError::RootMembers(e)),
                Done::Members(_, Err(e @ Error::Closed(_))) => return Err(WalkError::Lost(e)),
                Done::Members(i, Err(e)) => {
                    notes.push(format!(
                        "cannot read the members of #{}: {e}",
                        entries[i].ono
                    ));
                }
                Done::Members(i, Ok(members)) => {
                    let depth = entries[i].depth + 1;
                    for member in members {
                        if full {
                            break;
                        }
                        if !seen.insert(member.o_no) {
                            repeats += 1;
                            continue;
                        }
                        if entries.len() >= limits.max_objects {
                            full = true;
                            notes.push(format!("stopped at {} objects", limits.max_objects));
                            queue.retain(|job| matches!(job, Job::Role(_)));
                            break;
                        }
                        let n = entries.len();
                        let entry =
                            Entry::new(member.o_no, member.class_identification.class_id.0, depth);
                        let block = entry.class.class.is_a(&OCA_BLOCK);
                        entries.push(entry);
                        entries[i].members.push(n);
                        queue.push_back(Job::Role(n));
                        if block {
                            if depth < limits.max_depth {
                                queue.push_back(Job::Members(n));
                            } else {
                                too_deep += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    if too_deep > 0 {
        notes.push(format!(
            "not reading the members of {} at depth {}",
            count(too_deep, "block", "blocks"),
            limits.max_depth
        ));
    }
    if repeats > 0 {
        notes.push(format!(
            "skipped {} of objects already in the tree",
            count(repeats, "repeated listing", "repeated listings")
        ));
    }
    if let Some(until) = limits.labels_until {
        notes.extend(read_labels(client, &mut entries, until).await);
    }
    let count = entries.len();
    let mut slots: Vec<Option<Entry>> = entries.into_iter().map(Some).collect();
    Ok(Walk {
        root: build(&mut slots, 0),
        count,
        notes,
    })
}

/// Reads the label of every entry whose class has one (by the class's
/// getter, [`generic::label_of`]), 8 at once, until `until`. A label
/// never fails and never delays the tree: a refusal leaves it unknown;
/// past `until`, or after a timeout or a closed connection, the labels
/// still unread are left out. Gives a note when some are left out.
async fn read_labels(client: &Client, entries: &mut [Entry], until: Instant) -> Option<String> {
    let mut todo: VecDeque<(usize, Call<String>)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| generic::label_of(e.ono, e.class.class).map(|c| (i, c)))
        .collect();
    let total = todo.len();
    let mut answered = 0usize;
    let mut stopped = None;
    let mut running = JoinSet::new();
    loop {
        while stopped.is_none() && running.len() < MAX_IN_FLIGHT {
            let Some((i, call)) = todo.pop_front() else {
                break;
            };
            let client = client.clone();
            running.spawn(async move { (i, client.call(call).await) });
        }
        let joined = match tokio::time::timeout_at(until, running.join_next()).await {
            Err(_) => {
                stopped.get_or_insert_with(|| "within the time".to_string());
                break;
            }
            Ok(None) => break,
            Ok(Some(joined)) => joined,
        };
        let (i, result) = joined.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        match result {
            Ok(label) => {
                entries[i].label = Some(label);
                answered += 1;
            }
            Err(e @ (Error::Timeout | Error::Closed(_))) => {
                stopped.get_or_insert_with(|| format!("after {e}"));
            }
            // Refused: unknown, as asked.
            Err(_) => answered += 1,
        }
    }
    // Dropping `running` aborts the reads still out.
    let missing = total - answered;
    stopped
        .filter(|_| missing > 0)
        .map(|why| format!("{missing} of {total} labels not read {why}"))
}

/// The node of entry `i`, with its members; each entry is taken once
/// (every entry but the root is the member of exactly one other).
fn build(slots: &mut [Option<Entry>], i: usize) -> Node {
    let Some(entry) = slots[i].take() else {
        unreachable!("entry {i} is the member of one block only")
    };
    Node {
        ono: entry.ono,
        role: entry.role,
        label: entry.label,
        class_id: entry.class_id,
        class: entry.class,
        members: entry.members.iter().map(|&m| build(slots, m)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{Script, BLOCK, GAIN};
    use aes70_controller::tcp::connect_tcp;
    use aes70_controller::Limits;

    async fn walk_of(script: Script, limits: WalkLimits) -> Walk {
        let client = connect_tcp(script.serve(), Limits::default())
            .await
            .unwrap();
        walk(&client, limits).await.unwrap()
    }

    fn onos(node: &Node) -> Vec<(u32, Vec<u32>)> {
        let mut out = vec![(node.ono, node.members.iter().map(|m| m.ono).collect())];
        for m in &node.members {
            out.extend(onos(m));
        }
        out
    }

    /// Blocks at the depth limit are listed, their members not read, and
    /// one note says how many.
    #[tokio::test]
    async fn depth_limit_is_reached() {
        let script = Script::new()
            .members(100, &[(4096, BLOCK)])
            .members(4096, &[(4097, BLOCK), (4098, BLOCK)])
            .members(4097, &[(4099, GAIN)])
            .members(4098, &[(4100, GAIN)]);
        let limits = WalkLimits {
            max_depth: 2,
            ..WalkLimits::default()
        };
        let w = walk_of(script, limits).await;
        assert_eq!(
            onos(&w.root),
            vec![
                (100, vec![4096]),
                (4096, vec![4097, 4098]),
                (4097, vec![]),
                (4098, vec![])
            ]
        );
        assert_eq!(w.count, 4);
        assert_eq!(w.notes, ["not reading the members of 2 blocks at depth 2"]);
    }

    /// The walk stops adding objects at the limit, with one note.
    #[tokio::test]
    async fn object_limit_is_reached() {
        let script = Script::new()
            .members(100, &[(4096, BLOCK), (4097, GAIN), (4098, GAIN)])
            .members(4096, &[(4099, GAIN), (4100, GAIN)]);
        let limits = WalkLimits {
            max_objects: 3,
            ..WalkLimits::default()
        };
        let w = walk_of(script, limits).await;
        assert_eq!(
            onos(&w.root),
            vec![(100, vec![4096, 4097]), (4096, vec![]), (4097, vec![])]
        );
        assert_eq!(w.count, 3);
        assert_eq!(w.notes, ["stopped at 3 objects"]);
    }
}
