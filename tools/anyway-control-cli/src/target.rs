// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Finding the object a command names: by object number, or by role path
//! from the root block.

use crate::print::escape_arg;
use crate::walk::{walk, Node, WalkLimits};
use crate::{exit_code, notes, walk_failed, Failure};
use anyway_control_client::generic::class_of;
use anyway_control_client::model::{OCA_BLOCK, ROOT_BLOCK_ONO};
use anyway_control_client::role_path::{self, RolePathError};
use anyway_control_client::{resolve_class, Caller, Resolved};
use anyway_control_net::controller::Client;

/// The object `target` names, and its class: `"#4097"` or `"4097"` (an
/// object number, whose class is read from the object), `"/"` for the
/// root block, or a role path such as `"Ch 1/Gain"` from the root block down,
/// read from the tree by the rule of [`role_path`] (the mirror's rule
/// too): each segment a role, matched exactly, else in any case when only
/// one member matches so; an empty segment matches an empty role. A path
/// that matches nothing, or more than one object at any step, fails with
/// exit 1.
pub async fn find_object(client: &Client, target: &str) -> Result<(u32, Resolved), Failure> {
    let number = target.strip_prefix('#').unwrap_or(target);
    if let Ok(ono) = number.parse::<u32>() {
        let class_id = client.call(class_of(ono)).await.map_err(|e| Failure {
            code: exit_code(&e),
            message: format!("#{ono}: cannot read its class: {e}"),
        })?;
        return Ok((ono, resolve_class(&class_id)));
    }
    if target == "/" {
        return Ok((ROOT_BLOCK_ONO, resolve_class(OCA_BLOCK.class_id)));
    }
    let walked = walk(client, WalkLimits::default())
        .await
        .map_err(walk_failed)?;
    notes(&walked);
    let node = find(&walked.root, target).map_err(|e| path_failure(target, &e))?;
    Ok((node.ono, node.class))
}

/// The object under `root` at `path`, by the rule of [`role_path`].
fn find<'a>(root: &'a Node, path: &str) -> Result<&'a Node, RolePathError> {
    role_path::resolve(
        root,
        path,
        |n: &'a Node| n.members.iter(),
        |n| n.ono,
        |n| n.role.as_deref(),
    )
}

/// The failure (exit 1) for a role path that names no single object.
pub fn path_failure(path: &str, e: &RolePathError) -> Failure {
    // The path is the user's, its segments too: escaped as printed.
    let path = &*escape_arg(path);
    let message = match e {
        RolePathError::Ambiguous {
            segment,
            candidates,
        } => {
            let onos: Vec<String> = candidates.iter().map(|o| format!("#{o}")).collect();
            let segments: Vec<&str> = path.split('/').collect();
            let named = if segment + 1 < segments.len() {
                format!("\"{}\" in \"{path}\"", segments[..=*segment].join("/"))
            } else {
                format!("\"{path}\"")
            };
            format!(
                "{named} names {} objects: {}; give an object number instead",
                candidates.len(),
                onos.join(", ")
            )
        }
        _ => format!("no object at \"{path}\""),
    };
    Failure { code: 1, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyway_control_client::mirror::MirrorState;
    use anyway_control_client::Limits;
    use anyway_control_device::controls::Mute;
    use anyway_control_device::{Block, Device, DeviceInfo};
    use anyway_control_net::controller::{connect_tcp, mirror_tcp, MirrorOptions};
    use anyway_control_net::device::Server;
    use std::time::Duration;

    /// Serves `dev` on an ephemeral port of 127.0.0.1, from a thread of its
    /// own for the rest of the test process.
    fn serve(dev: Device) -> std::net::SocketAddr {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let (server, _handle) = Server::open_to_everyone(dev)
                    .tcp("127.0.0.1:0".parse().unwrap())
                    .start()
                    .await
                    .unwrap();
                tx.send(server.local_addr()).unwrap();
                server.run().await.unwrap();
            });
        });
        rx.recv().unwrap()
    }

    /// The same device, walked as `anyway-control get` walks it and mirrored as
    /// `anyway-control watch` mirrors it: every path resolves to the same object or
    /// the same error.
    #[tokio::test]
    async fn oca_and_the_mirror_agree_on_the_same_tree() {
        let mut dev = Device::new(DeviceInfo::default(), {
            let mut l = anyway_control_device::Limits::default();
            l.unique_roles = false;
            l
        });
        let root = dev.root();
        let ch = dev.add(root, "Ch 1", Block::new()).unwrap();
        for role in ["Gain", "gain", "Mute"] {
            dev.add(ch, role, Mute::new("", false)).unwrap();
        }
        let twin = dev.add(root, "Twin", Block::new()).unwrap();
        dev.add(twin, "X", Mute::new("", false)).unwrap();
        dev.add(root, "Twin", Mute::new("", false)).unwrap();
        dev.add(root, "MIX", Mute::new("", false)).unwrap();
        dev.add(root, "mix", Mute::new("", false)).unwrap();
        let addr = serve(dev);
        let client = connect_tcp(addr, Limits::default()).await.unwrap();
        let walked = tokio::time::timeout(
            Duration::from_secs(30),
            walk(&client, WalkLimits::default()),
        )
        .await
        .expect("the walk ends")
        .unwrap();
        let mirror = mirror_tcp(addr.to_string(), MirrorOptions::default());
        tokio::time::timeout(Duration::from_secs(30), async {
            // changed() is ready while changes wait: take them each time.
            while mirror.read(|m| m.state()) != MirrorState::Live {
                mirror.take_changes();
                mirror.changed().await;
            }
        })
        .await
        .expect("the mirror goes live");

        let paths = [
            "Ch 1/Gain",
            "Ch 1/gain",
            "Ch 1/MUTE",
            "CH 1/mute",
            "Ch 1/GAIN",
            "Twin",
            "twin",
            "Twin/X",
            "MIX",
            "Mix",
            "/Inner",
            "/inner",
            "Nope",
            "Ch 1/Gain/More",
            "",
        ];
        let mut outcomes = Vec::new();
        for path in paths {
            let by_oca = find(&walked.root, path).map(|n| n.ono);
            let by_mirror = mirror.read(|m| m.find(path));
            assert_eq!(by_oca, by_mirror, "{path:?}");
            outcomes.push(by_oca.map_err(|e| matches!(e, RolePathError::Ambiguous { .. })));
        }
        // The tree has every kind of outcome: found, ambiguous, not found.
        assert!(outcomes.iter().any(|o| o.is_ok()));
        assert!(outcomes.contains(&Err(true)));
        assert!(outcomes.contains(&Err(false)));
    }

    #[test]
    fn failure_messages() {
        let two = RolePathError::Ambiguous {
            segment: 0,
            candidates: vec![4096, 4097],
        };
        assert_eq!(
            path_failure("G", &two).message,
            "\"G\" names 2 objects: #4096, #4097; give an object number instead"
        );
        assert_eq!(
            path_failure("G/Gain", &two).message,
            "\"G\" in \"G/Gain\" names 2 objects: #4096, #4097; give an object number instead"
        );
        let f = path_failure("Ch 3/Gain", &RolePathError::NotFound);
        assert_eq!(
            (f.code, f.message.as_str()),
            (1, "no object at \"Ch 3/Gain\"")
        );
    }
}
