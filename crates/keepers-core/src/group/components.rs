//! Groups (Scopes 5 and 6): connected components of the confirmed pairs, found by union-find
//! (Tarjan, 1975), each component larger than `max_group` cut at its largest time gap until every
//! part fits, and parts of two or more frames numbered `g0001`, `g0002`, … by their first member.

use serde::{Deserialize, Serialize};

use super::candidates::{FrameSignals, confirmed_pairs};
use super::{GroupSettings, GroupingMode};

/// A group of frames. Serialised as `{"id","members"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// `g0001`, `g0002`, … in order of the first member's index.
    pub id: String,
    /// Frame indices, ascending; at least two.
    pub members: Vec<u32>,
}

/// Disjoint sets over `0..n` with path halving. A union keeps the smaller index as the root, so
/// the structure does not depend on anything but the pairs.
struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> UnionFind {
        UnionFind {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (low, high) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.parent[high] = low;
        }
    }
}

/// The connected components of `pairs` over `0..n` with two or more members, each sorted, in
/// order of their first member.
pub(crate) fn components(n: usize, pairs: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut sets = UnionFind::new(n);
    for &(i, j) in pairs {
        sets.union(i, j);
    }
    let mut by_root: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        let root = sets.find(i);
        by_root[root].push(i);
    }
    by_root.into_iter().filter(|c| c.len() >= 2).collect()
}

/// The gap after a member, for choosing a cut: the time to the next member when both have a
/// time; above every time gap when exactly one of them has a time (in index order only the
/// member can, as frames without a time sort last); 0 when neither has one.
fn gap(member: &FrameSignals, next: &FrameSignals) -> i128 {
    match (member.capture_ms, next.capture_ms) {
        (Some(a), Some(b)) => i128::from(b) - i128::from(a),
        (None, None) => 0,
        _ => i128::MAX,
    }
}

/// Cuts a sorted component into parts of at most `max` members (at least 1): repeatedly after
/// the member with the largest gap to the next. Among equal largest gaps the one nearest the
/// middle wins (after member k with the smallest |2(k + 1) − n|, the smaller k on a tie), so a
/// burst shot at an even rate, or without times, splits in halves instead of shedding single
/// frames.
pub(crate) fn split(members: &[usize], frames: &[FrameSignals], max: usize) -> Vec<Vec<usize>> {
    let max = max.max(1);
    let mut todo = vec![members.to_vec()];
    let mut done = Vec::new();
    while let Some(part) = todo.pop() {
        if part.len() <= max {
            done.push(part);
            continue;
        }
        let gaps: Vec<i128> = part
            .windows(2)
            .map(|w| gap(&frames[w[0]], &frames[w[1]]))
            .collect();
        let largest = gaps.iter().copied().max().unwrap_or(0);
        let n = part.len();
        let off_middle = |k: usize| (2 * (k + 1)).abs_diff(n);
        let best = (0..gaps.len())
            .filter(|&k| gaps[k] == largest)
            .min_by_key(|&k| (off_middle(k), k))
            .unwrap_or(0);
        let (head, tail) = part.split_at(best + 1);
        todo.push(tail.to_vec());
        todo.push(head.to_vec());
    }
    done.sort_by_key(|part| part[0]);
    done
}

/// The groups of a shoot: components of the confirmed pairs, split to at most `max_group`
/// frames, and only parts of two or more frames, numbered by their first member.
pub fn group_frames(
    frames: &[FrameSignals],
    settings: &GroupSettings,
    mode: GroupingMode,
) -> Vec<Group> {
    let pairs = confirmed_pairs(frames, settings, mode);
    let mut parts: Vec<Vec<usize>> = components(frames.len(), &pairs)
        .iter()
        .flat_map(|c| split(c, frames, settings.max_group))
        .filter(|part| part.len() >= 2)
        .collect();
    parts.sort_by_key(|part| part[0]);
    parts
        .into_iter()
        .enumerate()
        .map(|(n, part)| Group {
            id: format!("g{:04}", n + 1),
            members: part.into_iter().map(|i| i as u32).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(ms: &[Option<i64>]) -> Vec<FrameSignals> {
        ms.iter()
            .map(|&t| FrameSignals {
                capture_ms: t,
                dhash: Some(0),
                embedding: None,
            })
            .collect()
    }

    #[test]
    fn components_join_chains_and_drop_lone_frames() {
        let comps = components(7, &[(0, 1), (3, 5), (1, 2), (5, 6)]);
        assert_eq!(comps, [vec![0, 1, 2], vec![3, 5, 6]]);
        // The order of the pairs does not matter.
        assert_eq!(components(7, &[(5, 6), (1, 2), (3, 5), (0, 1)]), comps);
        assert!(components(3, &[]).is_empty());
    }

    #[test]
    fn a_long_component_is_cut_at_its_largest_gap() {
        // 50 frames 100 ms apart except 500 ms between 24 and 25.
        let ms: Vec<Option<i64>> = (0..50)
            .map(|i| Some(i * 100 + if i >= 25 { 400 } else { 0 }))
            .collect();
        let frames = timed(&ms);
        let all: Vec<usize> = (0..50).collect();
        let parts = split(&all, &frames, 40);
        assert_eq!(parts, [(0..25).collect::<Vec<_>>(), (25..50).collect()]);
        // Equal gaps: the one nearest the middle wins, the earlier of two equally near, so
        // evenly spaced frames split in halves: 45 → 22 + 23.
        let even = timed(&(0..45).map(|i| Some(i * 100)).collect::<Vec<_>>());
        let parts = split(&(0..45).collect::<Vec<_>>(), &even, 40);
        let sizes: Vec<usize> = parts.iter().map(Vec::len).collect();
        assert_eq!(sizes, [22, 23]);
        assert_eq!(parts[1][0], 22);
    }

    #[test]
    fn a_component_without_gaps_is_cut_in_halves() {
        // 85 → 42 + 43, then 21 + 21 and 21 + 22.
        let frames = timed(&[None; 85]);
        let parts = split(&(0..85).collect::<Vec<_>>(), &frames, 40);
        let sizes: Vec<usize> = parts.iter().map(Vec::len).collect();
        assert_eq!(sizes, [21, 21, 21, 22]);
        assert_eq!(parts[2][0], 42);
        // Same time for every frame counts as no gap too: 41 → 20 + 21.
        let same = timed(&[Some(7); 41]);
        let parts = split(&(0..41).collect::<Vec<_>>(), &same, 40);
        assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [20, 21]);
    }

    #[test]
    fn timed_and_untimed_frames_are_cut_apart_first() {
        let mut ms: Vec<Option<i64>> = (0..30).map(|i| Some(i * 10_000)).collect();
        ms.extend([None; 15]);
        let frames = timed(&ms);
        let parts = split(&(0..45).collect::<Vec<_>>(), &frames, 40);
        assert_eq!(parts, [(0..30).collect::<Vec<_>>(), (30..45).collect()]);
    }

    #[test]
    fn groups_are_numbered_by_first_member_and_lone_parts_dropped() {
        // Two bursts and a lone frame, every hash equal: hash-only mode confirms within 300 s.
        let ms = [Some(0), Some(100), Some(900_000), None, Some(900_100), None];
        let mut frames = timed(&ms);
        frames[3].dhash = None;
        let groups = group_frames(&frames, &GroupSettings::default(), GroupingMode::HashOnly);
        assert_eq!(
            groups,
            [
                Group {
                    id: "g0001".into(),
                    members: vec![0, 1]
                },
                Group {
                    id: "g0002".into(),
                    members: vec![2, 4]
                },
            ]
        );
        assert_eq!(
            serde_json::to_string(&groups[0]).unwrap(),
            r#"{"id":"g0001","members":[0,1]}"#
        );
        // A cut that leaves one frame alone makes it a singleton.
        let settings = GroupSettings {
            max_group: 1,
            ..GroupSettings::default()
        };
        assert!(group_frames(&frames, &settings, GroupingMode::HashOnly).is_empty());
    }
}
