use aes70_model::ClassInfo;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// One object as the tree records it.
#[derive(Debug)]
struct Node {
    class: &'static ClassInfo,
    role: String,
    parent: Option<u32>,
    children: Vec<u32>,
    lockable: bool,
}

/// The device's object tree: per object its class, role, the block holding
/// it and, for a block, its members in the order they were added. Managers
/// are in the tree but are members of no block.
#[derive(Debug)]
pub struct Tree {
    nodes: BTreeMap<u32, Node>,
}

impl Tree {
    /// An empty tree.
    pub(crate) const fn new() -> Tree {
        Tree {
            nodes: BTreeMap::new(),
        }
    }

    /// The class of object `ono`; `None` when there is no such object.
    pub fn class(&self, ono: u32) -> Option<&'static ClassInfo> {
        self.nodes.get(&ono).map(|n| n.class)
    }

    /// The role (the name within its block) of object `ono`.
    pub fn role(&self, ono: u32) -> Option<&str> {
        self.nodes.get(&ono).map(|n| n.role.as_str())
    }

    /// The block holding object `ono`; `None` for the root block, a
    /// manager, or an unknown object.
    pub fn parent(&self, ono: u32) -> Option<u32> {
        self.nodes.get(&ono).and_then(|n| n.parent)
    }

    /// The members of block `ono` in the order they were added; empty for
    /// an object that is not a block or does not exist.
    pub fn children(&self, ono: u32) -> &[u32] {
        self.nodes.get(&ono).map_or(&[], |n| n.children.as_slice())
    }

    /// Whether object `ono` can be locked.
    pub fn lockable(&self, ono: u32) -> Option<bool> {
        self.nodes.get(&ono).map(|n| n.lockable)
    }

    /// Every object number in the tree, ascending.
    pub fn objects(&self) -> impl Iterator<Item = u32> + '_ {
        self.nodes.keys().copied()
    }

    /// Whether object `ono` exists.
    pub(crate) fn contains(&self, ono: u32) -> bool {
        self.nodes.contains_key(&ono)
    }

    /// Records object `ono`, as the last member of `parent` when given.
    /// The caller has checked that `ono` is free and `parent` exists.
    pub(crate) fn insert(
        &mut self,
        ono: u32,
        class: &'static ClassInfo,
        role: String,
        parent: Option<u32>,
    ) {
        if let Some(p) = parent.and_then(|p| self.nodes.get_mut(&p)) {
            p.children.push(ono);
        }
        self.nodes.insert(
            ono,
            Node {
                class,
                role,
                parent,
                children: Vec::new(),
                // Locks arrive with lock handling; until then nothing is lockable.
                lockable: false,
            },
        );
    }
}
