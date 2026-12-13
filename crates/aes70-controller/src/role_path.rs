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
        segment: usize,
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
            let mut found: Vec<(u32, N)> = Vec::new();
            for m in members(at) {
                let o = ono(m);
                if role(m).is_some_and(same) && !found.iter().any(|f| f.0 == o) {
                    found.push((o, m));
                }
            }
            found
        };
        let mut found = pick(&|r| r == segment);
        if found.is_empty() {
            found = pick(&|r| same_in_any_case(r, segment));
        }
        match found[..] {
            [] => return Err(RolePathError::NotFound),
            [(_, m)] => at = m,
            _ => {
                let mut candidates: Vec<u32> = found.iter().map(|f| f.0).collect();
                candidates.sort_unstable();
                return Err(RolePathError::Ambiguous {
                    segment: i,
                    candidates,
                });
            }
        }
    }
    Ok(at)
}

/// Whether `a` and `b` are the same in Unicode lower case.
fn same_in_any_case(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
