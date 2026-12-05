//! Paging the grid: which frames a filter keeps, and how each group collapses to one row.

use std::collections::{BTreeMap, BTreeSet};

use super::error::ApiError;
use super::types::Filter;
use crate::group::Group;
use crate::journal::FrameDecision;
use crate::rank::Reason;

/// The most rows one page holds.
pub const MAX_PAGE_ROWS: u32 = 500;

/// What the filter looks at of one frame.
#[derive(Clone, Debug)]
pub(crate) struct Facts<'a> {
    /// The effective decision.
    pub decision: FrameDecision,
    /// The automatic reasons (none before analysis).
    pub reasons: &'a [Reason],
    /// Whether the frame is in a group.
    pub in_group: bool,
    /// Faces found and faces with closed eyes, when faces were checked.
    pub faces: Option<(u32, u32)>,
}

/// Checks a page request: at most 500 rows, `min_stars` 0 to 5.
pub(crate) fn check_request(limit: u32, filter: &Filter) -> Result<(), ApiError> {
    if limit > MAX_PAGE_ROWS {
        return Err(ApiError::invalid(format!(
            "limit must be at most {MAX_PAGE_ROWS}"
        )));
    }
    if filter.min_stars.is_some_and(|n| n > 5) {
        return Err(ApiError::invalid("min_stars must be between 0 and 5"));
    }
    Ok(())
}

impl Filter {
    /// Whether every given key matches this frame.
    pub(crate) fn keeps(&self, f: &Facts<'_>) -> bool {
        let on = |v: Option<bool>| v == Some(true);
        self.flag.is_none_or(|flag| f.decision.flag == flag)
            && self
                .min_stars
                .is_none_or(|n| u32::from(f.decision.stars) >= n)
            && self.label.is_none_or(|l| f.decision.label == Some(l))
            && self
                .reason
                .as_deref()
                .is_none_or(|code| f.reasons.iter().any(|r| r.code == code))
            && (!on(self.group_only) || f.in_group)
            && (!on(self.has_faces) || f.faces.is_some_and(|(count, _)| count >= 1))
            && (!on(self.eyes_closed) || f.faces.is_some_and(|(_, closed)| closed >= 1))
    }
}

/// The rows the grid shows for the matching frames (ascending indices), each with its group's
/// member count when it stands for a collapsed group. With `collapse`, each group not in
/// `expand` is shown by one row: its best frame when that matches, else its lowest-index
/// matching member; a group with no matching member shows nothing. Rows stay in index order.
pub(crate) fn visible_rows(
    matching: &[u32],
    groups: &[Group],
    bests: &BTreeMap<String, u32>,
    expand: &[String],
    collapse: bool,
) -> Vec<(u32, Option<u32>)> {
    if !collapse {
        return matching.iter().map(|&i| (i, None)).collect();
    }
    let kept: BTreeSet<u32> = matching.iter().copied().collect();
    let expanded: BTreeSet<&str> = expand.iter().map(String::as_str).collect();
    // Index → (the row that stands for its group, the group's size), for collapsed groups.
    let mut stands_for: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for g in groups.iter().filter(|g| !expanded.contains(g.id.as_str())) {
        let best = bests.get(&g.id).copied().filter(|b| kept.contains(b));
        let first = g.members.iter().copied().filter(|m| kept.contains(m)).min();
        if let Some(row) = best.or(first) {
            for &m in &g.members {
                stands_for.insert(m, (row, g.members.len() as u32));
            }
        }
    }
    matching
        .iter()
        .filter_map(|&i| match stands_for.get(&i) {
            Some(&(row, size)) if row == i => Some((i, Some(size))),
            Some(_) => None,
            None => Some((i, None)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{Label, Source};
    use crate::rank::Flag;

    fn decision(flag: Flag, stars: u8, label: Option<Label>) -> FrameDecision {
        FrameDecision {
            flag,
            stars,
            label,
            source: Source::Auto,
        }
    }

    fn facts<'a>(d: FrameDecision, reasons: &'a [Reason]) -> Facts<'a> {
        Facts {
            decision: d,
            reasons,
            in_group: false,
            faces: None,
        }
    }

    #[test]
    fn each_filter_key_narrows_and_keys_combine_with_and() {
        let reasons = [Reason::new("out_of_focus", "out of focus")];
        let plain = facts(decision(Flag::Pick, 2, Some(Label::Green)), &[]);
        let all = Filter::default();
        assert!(all.keeps(&plain));
        let f = |filter: Filter, facts: &Facts<'_>| filter.keeps(facts);
        assert!(f(
            Filter {
                flag: Some(Flag::Pick),
                ..Filter::default()
            },
            &plain
        ));
        assert!(!f(
            Filter {
                flag: Some(Flag::Reject),
                ..Filter::default()
            },
            &plain
        ));
        assert!(f(
            Filter {
                min_stars: Some(2),
                ..Filter::default()
            },
            &plain
        ));
        assert!(!f(
            Filter {
                min_stars: Some(3),
                ..Filter::default()
            },
            &plain
        ));
        assert!(f(
            Filter {
                min_stars: Some(0),
                ..Filter::default()
            },
            &plain
        ));
        assert!(f(
            Filter {
                label: Some(Label::Green),
                ..Filter::default()
            },
            &plain
        ));
        assert!(!f(
            Filter {
                label: Some(Label::Red),
                ..Filter::default()
            },
            &plain
        ));
        let reason = Filter {
            reason: Some("out_of_focus".into()),
            ..Filter::default()
        };
        assert!(!reason.keeps(&plain));
        assert!(reason.keeps(&facts(decision(Flag::Reject, 0, None), &reasons)));

        let group_only = Filter {
            group_only: Some(true),
            ..Filter::default()
        };
        assert!(!group_only.keeps(&plain));
        assert!(group_only.keeps(&Facts {
            in_group: true,
            ..plain.clone()
        }));
        // A switch that is off does not narrow.
        assert!(
            Filter {
                group_only: Some(false),
                ..Filter::default()
            }
            .keeps(&plain)
        );

        let has_faces = Filter {
            has_faces: Some(true),
            ..Filter::default()
        };
        let closed = Filter {
            eyes_closed: Some(true),
            ..Filter::default()
        };
        assert!(!has_faces.keeps(&plain), "faces not checked");
        assert!(!has_faces.keeps(&Facts {
            faces: Some((0, 0)),
            ..plain.clone()
        }));
        assert!(has_faces.keeps(&Facts {
            faces: Some((2, 0)),
            ..plain.clone()
        }));
        assert!(!closed.keeps(&Facts {
            faces: Some((2, 0)),
            ..plain.clone()
        }));
        assert!(closed.keeps(&Facts {
            faces: Some((2, 1)),
            ..plain.clone()
        }));
        assert!(!closed.keeps(&plain));

        let combined = Filter {
            flag: Some(Flag::Pick),
            eyes_closed: Some(true),
            min_stars: Some(2),
            ..Filter::default()
        };
        assert!(combined.keeps(&Facts {
            faces: Some((1, 1)),
            ..plain.clone()
        }));
        assert!(!combined.keeps(&Facts {
            faces: Some((1, 0)),
            ..plain.clone()
        }));
        let starless = facts(decision(Flag::Pick, 1, None), &[]);
        assert!(!combined.keeps(&Facts {
            faces: Some((1, 1)),
            ..starless
        }));
    }

    #[test]
    fn the_limit_and_the_stars_are_checked() {
        assert!(check_request(500, &Filter::default()).is_ok());
        let e = check_request(501, &Filter::default()).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "limit must be at most 500")
        );
        let stars = Filter {
            min_stars: Some(6),
            ..Filter::default()
        };
        let e = check_request(10, &stars).unwrap_err();
        assert_eq!(e.message, "min_stars must be between 0 and 5");
        assert!(
            check_request(
                0,
                &Filter {
                    min_stars: Some(5),
                    ..Filter::default()
                }
            )
            .is_ok()
        );
    }

    fn group(id: &str, members: &[u32]) -> Group {
        Group {
            id: id.into(),
            members: members.to_vec(),
        }
    }

    #[test]
    fn groups_collapse_to_their_best_or_first_matching_member() {
        let groups = [group("g0001", &[1, 2, 3]), group("g0002", &[5, 6])];
        let bests: BTreeMap<String, u32> = [("g0001".to_string(), 2), ("g0002".to_string(), 5)]
            .into_iter()
            .collect();
        let all: Vec<u32> = (0..8).collect();
        assert_eq!(
            visible_rows(&all, &groups, &bests, &[], true),
            [(0, None), (2, Some(3)), (4, None), (5, Some(2)), (7, None)]
        );
        // Not collapsing: every matching frame, no sizes.
        assert_eq!(visible_rows(&all, &groups, &bests, &[], false).len(), 8);
        assert!(
            visible_rows(&all, &groups, &bests, &[], false)
                .iter()
                .all(|r| r.1.is_none())
        );
        // An expanded group shows every member, without a size.
        assert_eq!(
            visible_rows(&all, &groups, &bests, &["g0001".into()], true),
            [
                (0, None),
                (1, None),
                (2, None),
                (3, None),
                (4, None),
                (5, Some(2)),
                (7, None)
            ]
        );
        // The best does not match: the lowest matching member stands in; a group with no
        // matching member shows nothing.
        let some = [0, 1, 3, 4, 7];
        assert_eq!(
            visible_rows(&some, &groups, &bests, &[], true),
            [(0, None), (1, Some(3)), (4, None), (7, None)]
        );
        // No best (one per group off): the first member.
        assert_eq!(
            visible_rows(&all, &groups, &BTreeMap::new(), &[], true),
            [(0, None), (1, Some(3)), (4, None), (5, Some(2)), (7, None)]
        );
    }
}
