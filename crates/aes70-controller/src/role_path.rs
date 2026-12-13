// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! One rule for role paths, used by [`crate::mirror::Mirror::find`] and by
//! the `oca` tool: a path is roles from the root block down, joined by `/`
//! (`"Ch 1/Gain"`), the root's own role left out.
//!
//! Segment by segment, among the members of the object reached so far:
//! the member whose role is the segment exactly; when none is, the member
//! whose role is the segment in any case (Unicode lower case). Two or more
//! candidates at a step, exact or in any case, is
//! [`RolePathError::Ambiguous`], naming their object numbers: nothing is
//! ever picked silently. An empty segment matches an empty role; an object
//! whose role is not known is never matched.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Why a role path names no single object.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RolePathError {
    /// No object has the path.
    NotFound,
    /// Segment `segment` (0 for the first) matches more than one member;
    /// their object numbers, ascending.
    Ambiguous {
        /// The segment's place in the path, 0 for the first.
        segment: usize,
        /// The object numbers it matches, ascending.
        candidates: Vec<u32>,
    },
}

impl fmt::Display for RolePathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RolePathError::NotFound => f.write_str("no object at the role path"),
            RolePathError::Ambiguous {
                segment,
                candidates,
            } => {
                write!(
                    f,
                    "segment {} of the role path matches {} objects:",
                    segment + 1,
                    candidates.len()
                )?;
                for (i, ono) in candidates.iter().enumerate() {
                    let sep = if i == 0 { " " } else { ", " };
                    write!(f, "{sep}#{ono}")?;
                }
                Ok(())
            }
        }
    }
}

impl core::error::Error for RolePathError {}

/// The object at `path` under `root`, by the rule above. The tree is
/// read through three functions: a node's members (empty for an object
/// that is not a block), its object number and its role (`None` when not
/// known). A member listed twice (same object number) counts once.
pub fn resolve<'a, N, I>(
    root: N,
    path: &str,
    members: impl Fn(N) -> I,
    ono: impl Fn(N) -> u32,
    role: impl Fn(N) -> Option<&'a str>,
) -> Result<N, RolePathError>
where
    N: Copy,
    I: IntoIterator<Item = N>,
{
    let mut at = root;
    for (i, segment) in path.split('/').enumerate() {
        let pick = |same: &dyn Fn(&str) -> bool| {
            let mut found: Vec<(u32, N)> = members(at)
                .into_iter()
                .filter(|m| role(*m).is_some_and(same))
                .map(|m| (ono(m), m))
                .collect();
            found.sort_by_key(|f| f.0);
            found.dedup_by_key(|f| f.0);
            found
        };
        let mut found = pick(&|r| r == segment);
        if found.is_empty() {
            let lower = segment.to_lowercase();
            found = pick(&|r| r.to_lowercase() == lower);
        }
        match found[..] {
            [] => return Err(RolePathError::NotFound),
            [(_, m)] => at = m,
            _ => {
                return Err(RolePathError::Ambiguous {
                    segment: i,
                    candidates: found.iter().map(|f| f.0).collect(),
                });
            }
        }
    }
    Ok(at)
}

/// The role path of every object under `root` that [`resolve`] gives
/// back as that object, by object number: in one pass, reading each
/// block's members once, so a caller printing many paths builds this once
/// instead of resolving each. Left out: the root itself, an object with
/// a role not known, one with a sibling of the same role (two members
/// with one role make every path through either ambiguous) and all under
/// it, and one whose role holds `/` (and all under it). An object listed
/// in more than one block keeps the first path found (depth first,
/// members in ascending object number). Each block's members are read
/// once and each member's role once.
pub fn index<'a, N, I>(
    root: N,
    members: impl Fn(N) -> I,
    ono: impl Fn(N) -> u32,
    role: impl Fn(N) -> Option<&'a str>,
) -> BTreeMap<u32, String>
where
    N: Copy,
    I: IntoIterator<Item = N>,
{
    let mut paths = BTreeMap::new();
    let mut seen = BTreeSet::from([ono(root)]);
    // Blocks to read, with their path (`None` for the root).
    let mut todo: Vec<(N, Option<String>)> = alloc::vec![(root, None)];
    while let Some((block, prefix)) = todo.pop() {
        let mut list: Vec<(u32, N, Option<&'a str>)> = members(block)
            .into_iter()
            .map(|m| (ono(m), m, role(m)))
            .collect();
        list.sort_by_key(|e| e.0);
        list.dedup_by_key(|e| e.0);
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for r in list.iter().filter_map(|e| e.2) {
            *count.entry(r).or_default() += 1;
        }
        let mut next = Vec::new();
        for (o, m, r) in list {
            let Some(r) = r else { continue };
            if count[r] != 1 || r.contains('/') || !seen.insert(o) {
                continue;
            }
            let path = match &prefix {
                None => String::from(r),
                Some(p) => alloc::format!("{p}/{r}"),
            };
            paths.insert(o, path.clone());
            next.push((m, Some(path)));
        }
        // Depth first, members in ascending object number.
        todo.extend(next.into_iter().rev());
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec;

    /// A test tree: (object number, role, members), the first entry the
    /// root.
    struct Tree(Vec<(u32, Option<&'static str>, Vec<u32>)>);

    impl Tree {
        fn find(&self, path: &str) -> Result<u32, RolePathError> {
            let get = |o: u32| self.0.iter().find(|e| e.0 == o);
            resolve(
                self.0[0].0,
                path,
                |o| get(o).map(|e| e.2.clone()).unwrap_or_default(),
                |o| o,
                |o| get(o).and_then(|e| e.1),
            )
        }
    }

    fn tree() -> Tree {
        Tree(vec![
            (100, Some("Root"), vec![1, 2, 3, 4, 5, 6, 7]),
            (1, Some("Ch 1"), vec![10, 11, 12]),
            (10, Some("Gain"), vec![]),
            (11, Some("gain"), vec![]),
            (12, Some("Mute"), vec![]),
            (2, Some("Twin"), vec![20]),
            (20, Some("X"), vec![]),
            (3, Some("Twin"), vec![]),
            (4, Some("MIX"), vec![]),
            (5, Some("mix"), vec![]),
            (6, Some(""), vec![60]),
            (60, Some("Inner"), vec![]),
            (7, None, vec![]),
        ])
    }

    #[test]
    fn exact_beats_case_fallback() {
        let t = tree();
        assert_eq!(t.find("Ch 1/Gain"), Ok(10));
        assert_eq!(t.find("Ch 1/gain"), Ok(11));
        assert_eq!(t.find("MIX"), Ok(4));
        assert_eq!(t.find("mix"), Ok(5));
    }

    #[test]
    fn unique_case_fallback() {
        let t = tree();
        assert_eq!(t.find("Ch 1/MUTE"), Ok(12));
        assert_eq!(t.find("/inner"), Ok(60));
    }

    #[test]
    fn exact_duplicates_are_ambiguous() {
        let t = tree();
        let twins = Err(RolePathError::Ambiguous {
            segment: 0,
            candidates: vec![2, 3],
        });
        assert_eq!(t.find("Twin"), twins);
        // Only 2 has an "X", but the first step is ambiguous all the same.
        assert_eq!(t.find("Twin/X"), twins);
        // Exact duplicates are not settled by a unique match in any case.
        assert_eq!(t.find("twin"), twins);
    }

    #[test]
    fn case_fallback_with_two_candidates_is_ambiguous() {
        let t = tree();
        assert_eq!(
            t.find("Mix"),
            Err(RolePathError::Ambiguous {
                segment: 0,
                candidates: vec![4, 5],
            })
        );
        assert_eq!(
            t.find("Ch 1/GAIN"),
            Err(RolePathError::Ambiguous {
                segment: 1,
                candidates: vec![10, 11],
            })
        );
    }

    #[test]
    fn missing_and_unknown_roles_are_not_found() {
        let t = tree();
        assert_eq!(t.find("Nope"), Err(RolePathError::NotFound));
        assert_eq!(t.find("Ch 1/Gain/More"), Err(RolePathError::NotFound));
        assert_eq!(t.find("Ch 1/Mute/X"), Err(RolePathError::NotFound));
        // An empty segment matches an empty role only.
        assert_eq!(t.find("Ch 1/"), Err(RolePathError::NotFound));
    }

    #[test]
    fn a_member_listed_twice_counts_once() {
        let t = Tree(vec![(100, None, vec![1, 1]), (1, Some("A"), vec![])]);
        assert_eq!(t.find("A"), Ok(1));
    }

    #[test]
    fn the_error_names_the_segment_and_the_candidates() {
        let e = RolePathError::Ambiguous {
            segment: 1,
            candidates: vec![10, 11],
        };
        assert_eq!(
            alloc::string::ToString::to_string(&e),
            "segment 2 of the role path matches 2 objects: #10, #11"
        );
    }

    impl Tree {
        fn index(&self) -> BTreeMap<u32, String> {
            let get = |o: u32| self.0.iter().find(|e| e.0 == o);
            index(
                self.0[0].0,
                |o| get(o).map(|e| e.2.clone()).unwrap_or_default(),
                |o| o,
                |o| get(o).and_then(|e| e.1),
            )
        }
    }

    #[test]
    fn index_gives_the_paths_find_gives_back() {
        let t = tree();
        let paths = t.index();
        // Unique all the way down.
        assert_eq!(paths.get(&10).map(String::as_str), Some("Ch 1/Gain"));
        assert_eq!(paths.get(&11).map(String::as_str), Some("Ch 1/gain"));
        assert_eq!(paths.get(&60).map(String::as_str), Some("/Inner"));
        // Same-role siblings, and what lies under them: none.
        for o in [2, 3, 20] {
            assert_eq!(paths.get(&o), None, "#{o}");
        }
        // Unknown role, and the root itself: none.
        assert_eq!(paths.get(&7), None);
        assert_eq!(paths.get(&100), None);
        for (o, p) in &paths {
            assert_eq!(t.find(p), Ok(*o), "{p}");
        }
        // Every object that find reaches by its own roles is in the index.
        for (o, r, _) in &t.0[1..] {
            let up = t.0.iter().find(|e| e.2.contains(o)).unwrap();
            let path = match up.0 {
                100 => (*r).map(String::from),
                b => paths
                    .get(&b)
                    .zip(*r)
                    .map(|(p, r)| alloc::format!("{p}/{r}")),
            };
            if let Some(path) = path {
                if t.find(&path) == Ok(*o) {
                    assert_eq!(paths.get(o), Some(&path));
                }
            }
        }
    }

    #[test]
    fn index_leaves_out_a_role_holding_the_separator() {
        let t = Tree(vec![
            (100, None, vec![1, 2]),
            (1, Some("A/B"), vec![]),
            (2, Some("A"), vec![3]),
            (3, Some("B"), vec![]),
        ]);
        let paths = t.index();
        assert_eq!(paths.get(&1), None);
        assert_eq!(paths.get(&3).map(String::as_str), Some("A/B"));
    }

    /// The index reads each block's members once and each member's role a
    /// bounded number of times, however large the block or however many
    /// members share a role.
    #[test]
    fn index_work_is_linear_in_the_tree() {
        use core::cell::Cell;
        const N: u32 = 5_000;
        let mut entries = vec![(100, None, (1..=2 * N).collect::<Vec<u32>>())];
        for o in 1..=N {
            // N members all called "Level Meter", N with roles of their own.
            entries.push((o, Some("Level Meter"), vec![]));
        }
        let names: Vec<String> = (1..=N).map(|i| alloc::format!("M{i}")).collect();
        let t = Tree(entries);
        let reads = Cell::new(0usize);
        let roles = Cell::new(0usize);
        let role_of = |o: u32| -> Option<&str> {
            roles.set(roles.get() + 1);
            if o <= N {
                Some("Level Meter")
            } else {
                Some(names[(o - N - 1) as usize].as_str())
            }
        };
        let paths = index(
            100u32,
            |o| {
                reads.set(reads.get() + 1);
                if o == 100 {
                    t.0[0].2.clone()
                } else {
                    Vec::new()
                }
            },
            |o| o,
            role_of,
        );
        assert_eq!(paths.len(), N as usize);
        let nodes = 2 * N as usize + 1;
        assert!(reads.get() <= nodes, "members read {} times", reads.get());
        assert!(roles.get() <= 2 * nodes, "roles read {} times", roles.get());
    }

    #[test]
    fn any_case_is_unicode_lower_case_of_the_whole_role() {
        // A word-final capital sigma lowers to final sigma in a string.
        let t = Tree(vec![(100, None, vec![1]), (1, Some("οδος"), vec![])]);
        assert_eq!(t.find("ΟΔΟΣ"), Ok(1));
    }
}
