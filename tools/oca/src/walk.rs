//! Reading a device's object tree, from the root block down.

use aes70_controller::generated::calls::{oca_block, oca_root};
use aes70_controller::model::{OcaObjectIdentification, OCA_BLOCK, ROOT_BLOCK_ONO};
use aes70_controller::tcp::Client;
use aes70_controller::{resolve_class, Caller, Error, Resolved};
use std::collections::VecDeque;
use tokio::task::JoinSet;

/// The walk stops adding objects past this many, the root block included.
pub const MAX_OBJECTS: usize = 100_000;

/// The members of a block this deep (the root block is depth 0) are not
/// read.
pub const MAX_DEPTH: usize = 64;

/// Commands the walk has outstanding at once, at most.
const MAX_IN_FLIGHT: usize = 8;

/// One object of the tree.
#[derive(Debug)]
pub struct Node {
    pub ono: u32,
    /// `None` when the device did not give it.
    pub role: Option<String>,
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
    /// One line per thing left out: members not read, limits reached.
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

/// Reads the tree under the root block: each block's members (`OcaBlock`
/// method 3.5), then each object's role (`OcaRoot` method 1.5).
pub async fn walk(client: &Client) -> Result<Walk, WalkError> {
    let mut entries = vec![Entry::new(ROOT_BLOCK_ONO, OCA_BLOCK.class_id.to_vec(), 0)];
    let mut notes = Vec::new();
    let mut queue = VecDeque::from([Job::Role(0), Job::Members(0)]);
    let mut running = JoinSet::new();
    let mut full = false;
    loop {
        while running.len() < MAX_IN_FLIGHT {
            let Some(job) = queue.pop_front() else { break };
            let client = client.clone();
            match job {
                Job::Role(i) => {
                    let call = oca_root::get_role(entries[i].ono);
                    running.spawn(async move { Done::Role(i, client.call(call).await) });
                }
                Job::Members(i) => {
                    let call = oca_block::get_action_objects(entries[i].ono);
                    running.spawn(async move { Done::Members(i, client.call(call).await) });
                }
            }
        }
        let Some(done) = running.join_next().await else {
            break;
        };
        let done = done.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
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
                    if entries.len() >= MAX_OBJECTS {
                        if !full {
                            full = true;
                            notes.push(format!("stopped at {MAX_OBJECTS} objects"));
                            queue.retain(|job| matches!(job, Job::Role(_)));
                        }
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
                        if depth < MAX_DEPTH {
                            queue.push_back(Job::Members(n));
                        } else {
                            notes.push(format!(
                                "not reading the members of #{}: depth {MAX_DEPTH}",
                                member.o_no
                            ));
                        }
                    }
                }
            }
        }
    }
    let count = entries.len();
    let mut slots: Vec<Option<Entry>> = entries.into_iter().map(Some).collect();
    Ok(Walk {
        root: build(&mut slots, 0),
        count,
        notes,
    })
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
        class_id: entry.class_id,
        class: entry.class,
        members: entry.members.iter().map(|&m| build(slots, m)).collect(),
    }
}
