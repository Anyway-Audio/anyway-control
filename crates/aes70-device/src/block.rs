use crate::generated::{OcaBlock, OcaRoot, OcaWorker};
use crate::{impl_object, Context, Tree};
use aes70_model::{
    OcaBlockMember, OcaClassID, OcaClassIdentification, OcaObjectIdentification, OcaStatus,
};
use alloc::vec::Vec;

/// A ready-made `OcaBlock`: lists its members, flat (3.5) and recursively
/// (3.6), from the device's tree. Members are added with `Device::add`;
/// everything else answers `NotImplemented`.
#[derive(Debug, Default)]
pub struct Block {
    _private: (),
}

impl Block {
    /// An empty block.
    pub fn new() -> Block {
        Block { _private: () }
    }
}

/// Object `ono` as an `OcaObjectIdentification`; `None` when the tree
/// does not have it.
fn identification(tree: &Tree, ono: u32) -> Option<OcaObjectIdentification> {
    let class = tree.class(ono)?;
    Some(OcaObjectIdentification {
        o_no: ono,
        class_identification: OcaClassIdentification {
            class_id: OcaClassID::from(class.class_id),
            class_version: class.version,
        },
    })
}

impl OcaRoot for Block {}
impl OcaWorker for Block {}

impl OcaBlock for Block {
    fn get_action_objects(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Vec<OcaObjectIdentification>, OcaStatus> {
        let tree = cx.tree();
        Ok(tree
            .children(cx.this())
            .iter()
            .filter_map(|&ono| identification(tree, ono))
            .collect())
    }

    /// Depth first, each block before its members.
    fn get_action_objects_recursive(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Vec<OcaBlockMember>, OcaStatus> {
        let tree = cx.tree();
        let mut found = Vec::new();
        // Members still to visit, the next one last.
        let mut todo: Vec<(u32, u32)> = tree
            .children(cx.this())
            .iter()
            .rev()
            .map(|&ono| (ono, cx.this()))
            .collect();
        while let Some((ono, container)) = todo.pop() {
            if let Some(id) = identification(tree, ono) {
                found.push(OcaBlockMember {
                    member_object_identification: id,
                    container_object_number: container,
                });
            }
            todo.extend(tree.children(ono).iter().rev().map(|&child| (child, ono)));
        }
        Ok(found)
    }
}

impl_object!(Block, OcaBlock, aes70_model::OCA_BLOCK);
