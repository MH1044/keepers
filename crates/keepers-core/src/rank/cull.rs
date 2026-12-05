//! The automatic cull (Scopes 3 to 6): rules, the group rule and the keep target applied to the
//! scored frames of a shoot, one decision with its reasons per frame. A pure function of its
//! inputs, single-threaded, so the same shoot and settings always give the same decisions.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::composite::{Components, FrameFeatures, components, composite};
use super::reasons::{BetterBy, Reason};
use super::rules::{closed_faces, rule_reasons};
use super::settings::{CullSettings, Mode, Per};
use crate::group::{Group, Scene};

/// A flag. Serialised as `pick`, `reject` or `none`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    /// Keep.
    Pick,
    /// Drop.
    Reject,
    /// Neither: unflagged.
    #[default]
    None,
}

impl Flag {
    /// The name used in JSON, in the journal and in the cache.
    pub fn as_str(self) -> &'static str {
        match self {
            Flag::Pick => "pick",
            Flag::Reject => "reject",
            Flag::None => "none",
        }
    }

    /// The flag named `text`, if any.
    pub fn parse(text: &str) -> Option<Flag> {
        [Flag::Pick, Flag::Reject, Flag::None]
            .into_iter()
            .find(|f| f.as_str() == text)
    }
}

/// The automatic decision for one scored frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoDecision {
    /// The frame's index.
    pub index: u32,
    /// Its components.
    pub components: Components,
    /// `0.5 × focus + 0.2 × exposure + 0.3 × eyes`.
    pub composite: f64,
    /// The automatic flag.
    pub flag: Flag,
    /// Why: rule reasons in table order, then the group reason, then the keep-target reason; a
    /// frame rejected by a rule carries its rule reasons only.
    pub reasons: Vec<Reason>,
}

/// Every frame index the inputs name: the scored frames, every scene range and every group
/// member. Unscored frames count here, as they count in a scene's or the shoot's size.
fn named_frames(frames: &[FrameFeatures], groups: &[Group], scenes: &[Scene]) -> BTreeSet<u32> {
    let mut all: BTreeSet<u32> = frames.iter().map(|f| f.index).collect();
    for s in scenes {
        all.extend(s.first..=s.last);
    }
    for g in groups {
        all.extend(g.members.iter().copied());
    }
    all
}

/// The component the best member of a group leads `other` by most, weighted as in the
/// composite; ties go to focus, then eyes, then exposure; `order` when none leads.
fn better_by(best: &Components, other: &Components) -> BetterBy {
    let leads = [
        (BetterBy::Focus, 0.5 * (best.focus - other.focus)),
        (BetterBy::Eyes, 0.3 * (best.eyes - other.eyes)),
        (BetterBy::Exposure, 0.2 * (best.exposure - other.exposure)),
    ];
    let mut out = BetterBy::Order;
    let mut largest = 0.0;
    for (which, lead) in leads {
        if lead > largest {
            largest = lead;
            out = which;
        }
    }
    out
}

/// One scope of the keep target: its candidates (positions in `frames`) and its frame count.
struct Scope {
    candidates: Vec<usize>,
    n: u64,
}

/// The automatic cull. One decision per input frame, in input order. `frames` are the scored
/// frames; group members and scene ranges may name indices that are not in `frames` (unscored
/// frames): they count in `n` but take no part otherwise.
pub fn cull(
    frames: &[FrameFeatures],
    groups: &[Group],
    scenes: &[Scene],
    s: &CullSettings,
) -> Vec<AutoDecision> {
    let comps = components(frames);
    let composites: Vec<f64> = comps.iter().map(composite).collect();
    let position: BTreeMap<u32, usize> = frames
        .iter()
        .enumerate()
        .map(|(i, f)| (f.index, i))
        .collect();
    let scored_members = |g: &Group| -> Vec<usize> {
        g.members
            .iter()
            .filter_map(|m| position.get(m).copied())
            .collect()
    };

    // Scope 3, the eyes exception: in a group where every scored member has closed eyes, none
    // is rejected for them.
    let mut eyes_exempt = vec![false; frames.len()];
    for g in groups {
        let members = scored_members(g);
        if !members.is_empty() && members.iter().all(|&i| closed_faces(&frames[i]) >= 1) {
            for i in members {
                eyes_exempt[i] = true;
            }
        }
    }
    let rules: Vec<Vec<Reason>> = frames
        .iter()
        .zip(&comps)
        .zip(&eyes_exempt)
        .map(|((f, c), &exempt)| rule_reasons(f, c, s, exempt))
        .collect();
    let rejected_by_rule = |i: usize| !rules[i].is_empty();

    // Scope 4, the group rule.
    let mut group_reason: Vec<Option<Reason>> = vec![None; frames.len()];
    let mut rejected_by_group = vec![false; frames.len()];
    if s.one_per_group {
        for g in groups {
            let eligible: Vec<usize> = scored_members(g)
                .into_iter()
                .filter(|&i| !rejected_by_rule(i))
                .collect();
            let best = eligible.iter().copied().reduce(|a, b| {
                let better = composites[b] > composites[a]
                    || (composites[b] == composites[a] && frames[b].index < frames[a].index);
                if better { b } else { a }
            });
            let Some(best) = best else {
                continue;
            };
            let size = g.members.len() as u32;
            for i in eligible {
                if i == best {
                    group_reason[i] = Some(Reason::best_in_group(&g.id, size));
                } else {
                    let by = better_by(&comps[best], &comps[i]);
                    group_reason[i] =
                        Some(Reason::not_best_in_group(&g.id, frames[best].index, by));
                    rejected_by_group[i] = true;
                }
            }
        }
    }

    // Scope 5, the keep target over the candidates.
    let is_candidate = |i: usize| !rejected_by_rule(i) && !rejected_by_group[i];
    let mut keep_reason: Vec<Option<(Flag, Reason)>> = vec![None; frames.len()];
    match s.mode {
        Mode::Threshold => {
            for i in (0..frames.len()).filter(|&i| is_candidate(i)) {
                let c = composites[i];
                keep_reason[i] = Some(if c >= s.min_composite {
                    (Flag::Pick, Reason::above_threshold(c, s.min_composite))
                } else {
                    (Flag::None, Reason::below_threshold(c, s.min_composite))
                });
            }
        }
        Mode::KeepPercent => {
            let mut scopes: Vec<Scope> = Vec::new();
            if s.per == Per::Shoot || scenes.is_empty() {
                scopes.push(Scope {
                    candidates: (0..frames.len()).filter(|&i| is_candidate(i)).collect(),
                    n: named_frames(frames, groups, scenes).len() as u64,
                });
            } else {
                let mut placed = vec![false; frames.len()];
                for scene in scenes {
                    let inside: Vec<usize> = (0..frames.len())
                        .filter(|&i| (scene.first..=scene.last).contains(&frames[i].index))
                        .collect();
                    for &i in &inside {
                        placed[i] = true;
                    }
                    scopes.push(Scope {
                        candidates: inside.into_iter().filter(|&i| is_candidate(i)).collect(),
                        n: u64::from(scene.last.saturating_sub(scene.first)) + 1,
                    });
                }
                // Frames outside every scene keep their own share together.
                let outside: Vec<usize> = (0..frames.len()).filter(|&i| !placed[i]).collect();
                if !outside.is_empty() {
                    scopes.push(Scope {
                        n: outside.len() as u64,
                        candidates: outside.into_iter().filter(|&i| is_candidate(i)).collect(),
                    });
                }
            }
            let per_shoot = s.per == Per::Shoot;
            for mut scope in scopes {
                let k = ((u64::from(s.keep_percent) * scope.n + 50) / 100).max(1);
                scope.candidates.sort_by(|&a, &b| {
                    composites[b]
                        .total_cmp(&composites[a])
                        .then(frames[a].index.cmp(&frames[b].index))
                });
                let of = scope.candidates.len() as u32;
                for (r, &i) in scope.candidates.iter().enumerate() {
                    let rank = r as u32 + 1;
                    keep_reason[i] = Some(if (r as u64) < k {
                        (
                            Flag::Pick,
                            Reason::top_percent(s.keep_percent, per_shoot, rank, of),
                        )
                    } else {
                        (Flag::None, Reason::below_keep_target(rank, of))
                    });
                }
            }
        }
    }

    // Scope 6, the reasons in order.
    frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let (flag, reasons) = if rejected_by_rule(i) {
                (Flag::Reject, rules[i].clone())
            } else if rejected_by_group[i] {
                (Flag::Reject, group_reason[i].iter().cloned().collect())
            } else {
                let mut reasons: Vec<Reason> = group_reason[i].iter().cloned().collect();
                let (flag, keep) = keep_reason[i]
                    .clone()
                    .expect("every candidate is in a keep scope");
                reasons.push(keep);
                (flag, reasons)
            };
            AutoDecision {
                index: f.index,
                components: comps[i].clone(),
                composite: composites[i],
                flag,
                reasons,
            }
        })
        .collect()
}

/// The best member of each group under these decisions (the frame with `best_in_group`), by
/// group id.
pub(crate) fn group_bests(decisions: &[AutoDecision]) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    for d in decisions {
        for r in d.reasons.iter().filter(|r| r.code == "best_in_group") {
            if let Some(group) = r.extra.get("group").and_then(|g| g.as_str()) {
                out.insert(group.to_string(), d.index);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::faces::FacesValue;
    use crate::rank::settings::FocusLevel;
    use crate::score::Exposure;

    fn grey() -> Exposure {
        Exposure {
            mean_luma: 0.45,
            clip_high_pct: 0.0,
            crush_low_pct: 0.0,
            flags: Vec::new(),
        }
    }

    fn frame(index: u32, tile_max: f64) -> FrameFeatures {
        FrameFeatures {
            index,
            tile_max,
            anisotropy: 1.0,
            angle_deg: 90.0,
            exposure: grey(),
            faces: None,
        }
    }

    fn closed_face() -> FacesValue {
        FacesValue {
            checked: true,
            count: 1,
            judged: 1,
            closed: 1,
            uncertain: 0,
            too_small: 0,
            max_face_sharpness: Some(10.0),
        }
    }

    fn codes(d: &AutoDecision) -> Vec<&str> {
        d.reasons.iter().map(|r| r.code.as_str()).collect()
    }

    fn scene(first: u32, last: u32) -> Scene {
        Scene {
            id: format!("s{first:03}"),
            first,
            last,
        }
    }

    #[test]
    fn keep_target_picks_the_best_share_of_each_scene() {
        // 40 frames of distinct sharpness, all above the focus threshold.
        let frames: Vec<FrameFeatures> = (0..40).map(|i| frame(i, 60.0 + f64::from(i))).collect();
        let d = cull(&frames, &[], &[scene(0, 39)], &CullSettings::default());
        let picks: Vec<u32> = d
            .iter()
            .filter(|d| d.flag == Flag::Pick)
            .map(|d| d.index)
            .collect();
        assert_eq!(picks, (28..40).collect::<Vec<u32>>());
        // Frames 35 to 39 are at or above the P90 and tie at focus 1: the lowest index ranks first.
        assert_eq!(d[35].reasons[0].extra["rank"], 1);
        assert_eq!(d[39].reasons[0].extra["rank"], 5);
        assert_eq!(d[39].reasons[0].extra["of"], 40);
        assert_eq!(codes(&d[0]), ["below_keep_target"]);
        // Scenes of 12 and 14 keep 4 each; a scene of one frame keeps it.
        let d = cull(
            &frames[..27],
            &[],
            &[scene(0, 11), scene(12, 25), scene(26, 26)],
            &CullSettings::default(),
        );
        let count = |a: u32, b: u32| {
            d.iter()
                .filter(|d| d.flag == Flag::Pick && (a..=b).contains(&d.index))
                .count()
        };
        assert_eq!((count(0, 11), count(12, 25), count(26, 26)), (4, 4, 1));
        // Per shoot: 30% of all 40.
        let per_shoot = CullSettings {
            per: Per::Shoot,
            ..CullSettings::default()
        };
        let d = cull(&frames, &[], &[scene(0, 19), scene(20, 39)], &per_shoot);
        assert_eq!(d.iter().filter(|d| d.flag == Flag::Pick).count(), 12);
        assert_eq!(d[39].reasons[0].text, "in the top 30% of the shoot");
    }

    #[test]
    fn unscored_frames_count_in_the_scene_size() {
        // Ten frames in the scene, only two scored: K = round(3.0) = 3, so both are picks.
        let frames = [frame(0, 10.0), frame(5, 9.0)];
        let d = cull(&frames, &[], &[scene(0, 9)], &CullSettings::default());
        assert!(d.iter().all(|d| d.flag == Flag::Pick));
    }

    #[test]
    fn the_group_rule_keeps_one_and_says_why() {
        let mut frames: Vec<FrameFeatures> = (0..3).map(|i| frame(i, 100.0)).collect();
        frames[1].tile_max = 50.0;
        let groups = [Group {
            id: "g0001".into(),
            members: vec![0, 1, 2],
        }];
        let d = cull(&frames, &groups, &[scene(0, 2)], &CullSettings::default());
        assert_eq!(d[0].flag, Flag::Pick);
        assert_eq!(codes(&d[0]), ["best_in_group", "top_percent"]);
        assert_eq!(d[0].reasons[0].text, "best of a burst of 3");
        assert_eq!(d[1].flag, Flag::Reject);
        assert_eq!(codes(&d[1]), ["not_best_in_group"]);
        assert_eq!(d[1].reasons[0].extra["better_by"], "focus");
        assert_eq!(d[1].reasons[0].extra["best"], 0);
        assert_eq!(d[2].reasons[0].extra["better_by"], "order");
        assert_eq!(group_bests(&d)["g0001"], 0);
        let off = CullSettings {
            one_per_group: false,
            ..CullSettings::default()
        };
        let d = cull(&frames, &groups, &[scene(0, 2)], &off);
        assert!(d.iter().all(|d| d.reasons.len() == 1));
        assert!(group_bests(&d).is_empty());
    }

    #[test]
    fn a_group_of_closed_eyes_is_not_rejected_for_them() {
        let mut frames: Vec<FrameFeatures> = (0..3).map(|i| frame(i, 100.0)).collect();
        for f in &mut frames {
            f.faces = Some(closed_face());
        }
        frames[2].tile_max = 90.0;
        let groups = [Group {
            id: "g0001".into(),
            members: vec![0, 1, 2],
        }];
        let d = cull(&frames, &groups, &[scene(0, 2)], &CullSettings::default());
        assert!(d.iter().all(|d| !codes(d).contains(&"eyes_closed")));
        assert_eq!(d[0].flag, Flag::Pick);
        // Alone, a frame with closed eyes is rejected for them.
        let d = cull(&frames[..1], &[], &[], &CullSettings::default());
        assert_eq!(codes(&d[0]), ["eyes_closed"]);
        assert_eq!(d[0].flag, Flag::Reject);
    }

    #[test]
    fn a_group_rejected_by_rules_has_no_best() {
        let frames: Vec<FrameFeatures> = vec![frame(0, 100.0), frame(1, 1.0), frame(2, 1.0)];
        let groups = [Group {
            id: "g0001".into(),
            members: vec![1, 2],
        }];
        let d = cull(&frames, &groups, &[], &CullSettings::default());
        assert_eq!(codes(&d[1]), ["out_of_focus"]);
        assert_eq!(codes(&d[2]), ["out_of_focus"]);
        assert!(group_bests(&d).is_empty());
    }

    #[test]
    fn threshold_mode_compares_the_composite() {
        let frames = [frame(0, 100.0), frame(1, 50.0)];
        let s = CullSettings {
            mode: Mode::Threshold,
            min_composite: 0.8,
            ..CullSettings::default()
        };
        let d = cull(&frames, &[], &[], &s);
        assert_eq!(d[0].flag, Flag::Pick);
        assert_eq!(
            d[0].reasons[0].text,
            "score 1.00 is above the threshold 0.80"
        );
        assert_eq!(d[1].flag, Flag::None);
        assert_eq!(codes(&d[1]), ["below_threshold"]);
    }

    #[test]
    fn stricter_focus_rejects_a_superset() {
        let frames: Vec<FrameFeatures> = (0..20).map(|i| frame(i, f64::from(i + 1))).collect();
        let rejected = |level: FocusLevel| -> BTreeSet<u32> {
            let s = CullSettings {
                focus: level,
                ..CullSettings::default()
            };
            cull(&frames, &[], &[], &s)
                .iter()
                .filter(|d| d.flag == Flag::Reject)
                .map(|d| d.index)
                .collect()
        };
        let (l, n, s) = (
            rejected(FocusLevel::Lenient),
            rejected(FocusLevel::Normal),
            rejected(FocusLevel::Strict),
        );
        assert!(l.is_subset(&n) && n.is_subset(&s) && l.len() < s.len());
    }

    #[test]
    fn flags_serialise_in_lowercase() {
        assert_eq!(serde_json::to_value(Flag::Pick).unwrap(), "pick");
        assert_eq!(serde_json::to_value(Flag::None).unwrap(), "none");
        assert_eq!(Flag::parse("reject"), Some(Flag::Reject));
        assert_eq!(Flag::parse("maybe"), None);
    }
}
