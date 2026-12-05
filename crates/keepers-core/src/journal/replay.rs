//! Replaying a journal: the shoot's frames, the last cull settings, every decision event and
//! which are undone, and from them each frame's user state.
//!
//! Lines that are not valid JSON (a torn write) are skipped wherever they are. A valid JSON line
//! that is not a valid version 1 event makes the journal read-only; the valid events are still
//! applied. Decision events (`flag`, `stars`, `label`, `reset`, `accept_auto`) are applied in
//! file order unless an `undo` names their `seq`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::event::{EventBody, Label, Line};
use crate::ingest::FrameId;
use crate::rank::{CullSettings, Flag};

/// Where a frame's flag comes from. Serialised as `auto` or `user`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The automatic cull.
    #[default]
    Auto,
    /// The photographer.
    User,
}

/// A frame's effective decision. Serialised as `{"flag","stars","label","source"}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameDecision {
    /// The user flag when set, else the automatic flag.
    pub flag: Flag,
    /// Stars, 0 to 5.
    pub stars: u8,
    /// The colour label, if any.
    pub label: Option<Label>,
    /// Where the flag comes from.
    pub source: Source,
}

/// What the photographer decided for one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct UserState {
    flag: Option<Flag>,
    stars: u8,
    label: Option<Label>,
}

/// One decision event as read or written.
#[derive(Clone, Debug, PartialEq)]
struct Decision {
    seq: u64,
    body: EventBody,
}

/// The state a journal replays to. Kept current by [`super::Journal`] after every append.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Replay {
    /// A valid JSON line was not a valid version 1 event: nothing may be appended.
    pub read_only: bool,
    /// Lines that are not valid JSON, skipped.
    pub skipped: usize,
    /// The `seq` of the next line: one more than the largest valid `seq`, 0 when there is none.
    pub next_seq: u64,
    /// Every frame of the shoot (`shoot` and every `frames_added`).
    pub frames: BTreeSet<FrameId>,
    /// The settings of the last `cull_settings` event.
    pub cull_settings: Option<CullSettings>,
    /// Valid events applied.
    events: usize,
    /// Decision events in file order.
    decisions: Vec<Decision>,
    /// The `seq` of every undone decision event.
    undone: BTreeSet<u64>,
    /// Undone events that redo can bring back, the most recent last.
    redoable: Vec<u64>,
    /// Each frame's user state.
    state: BTreeMap<FrameId, UserState>,
}

impl Replay {
    /// Replays the text of a journal.
    pub fn parse(text: &str) -> Replay {
        let mut replay = Replay::default();
        for raw in text.split('\n') {
            if raw.trim().is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
                replay.skipped += 1;
                continue;
            };
            match Line::from_value(&value) {
                Some(line) => replay.apply(line.seq, line.body, line.redo),
                None => replay.read_only = true,
            }
        }
        replay.rebuild();
        if replay.skipped > 0 {
            tracing::warn!(
                skipped = replay.skipped,
                "journal lines that are not valid JSON were skipped"
            );
        }
        if replay.read_only {
            tracing::warn!("the journal holds events of a newer format; it is read-only");
        }
        replay
    }

    /// Whether any valid event was read (a journal without one has no `shoot` line yet).
    pub fn is_empty(&self) -> bool {
        self.events == 0
    }

    /// Applies one valid event; [`Replay::rebuild`] brings the frame states up to date after.
    pub(crate) fn apply(&mut self, seq: u64, body: EventBody, redo: Option<u64>) {
        self.events += 1;
        self.next_seq = self.next_seq.max(seq.saturating_add(1));
        match body {
            EventBody::Shoot { ref frames, .. } | EventBody::FramesAdded { ref frames } => {
                self.frames.extend(frames.iter().cloned());
            }
            EventBody::CullSettings { settings } => self.cull_settings = Some(settings),
            EventBody::Undo { target } => {
                let known = self.decisions.iter().any(|d| d.seq == target);
                if known && self.undone.insert(target) {
                    self.redoable.push(target);
                }
            }
            body => {
                // A decision event: a redo of the most recently undone event takes it off the
                // stack; any other decision ends what can be redone.
                if redo.is_some() && redo == self.redoable.last().copied() {
                    self.redoable.pop();
                } else {
                    self.redoable.clear();
                }
                self.decisions.push(Decision { seq, body });
            }
        }
    }

    /// Recomputes every frame's state from the decision events not undone, in file order.
    pub(crate) fn rebuild(&mut self) {
        let mut state: BTreeMap<FrameId, UserState> = BTreeMap::new();
        for d in self
            .decisions
            .iter()
            .filter(|d| !self.undone.contains(&d.seq))
        {
            match &d.body {
                EventBody::Flag { frames, value, .. } => {
                    for f in frames {
                        state.entry(f.clone()).or_default().flag = Some(*value);
                    }
                }
                EventBody::AcceptAuto { items } => {
                    for item in items {
                        state.entry(item.frame.clone()).or_default().flag = Some(item.flag);
                    }
                }
                EventBody::Reset { frames } => {
                    for f in frames {
                        state.entry(f.clone()).or_default().flag = None;
                    }
                }
                EventBody::Stars { frames, value } => {
                    for f in frames {
                        state.entry(f.clone()).or_default().stars = *value;
                    }
                }
                EventBody::Label { frames, value } => {
                    for f in frames {
                        state.entry(f.clone()).or_default().label = *value;
                    }
                }
                _ => {}
            }
        }
        self.state = state;
    }

    /// The latest decision event not undone: what undo takes back.
    pub(crate) fn latest_undoable(&self) -> Option<(u64, &EventBody)> {
        self.decisions
            .iter()
            .rev()
            .find(|d| !self.undone.contains(&d.seq))
            .map(|d| (d.seq, &d.body))
    }

    /// The most recently undone event that redo can bring back.
    pub(crate) fn next_redo(&self) -> Option<(u64, &EventBody)> {
        let seq = *self.redoable.last()?;
        self.decisions
            .iter()
            .find(|d| d.seq == seq)
            .map(|d| (d.seq, &d.body))
    }

    /// Whether the photographer set this frame's flag.
    pub fn has_user_flag(&self, frame: &FrameId) -> bool {
        self.state.get(frame).is_some_and(|s| s.flag.is_some())
    }
}

/// A frame's effective decision: the user flag with source `user` when set, else the automatic
/// flag with source `auto`; stars 0 and no label unless the photographer set them.
pub fn effective(replay: &Replay, frame: &FrameId, auto: Flag) -> FrameDecision {
    let state = replay.state.get(frame).copied().unwrap_or_default();
    FrameDecision {
        flag: state.flag.unwrap_or(auto),
        stars: state.stars,
        label: state.label,
        source: if state.flag.is_some() {
            Source::User
        } else {
            Source::Auto
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0b6f3a9c1d2e4f5061728394a5b6c7d8";
    const B: &str = "19a2b3c4d5e6f708192a3b4c5d6e7f80";
    const C: &str = "2c3d4e5f60718293a4b5c6d7e8f90a1b";

    /// The ten lines of `docs/ARCHITECTURE.md` §4.
    fn example() -> String {
        [
            r#"{"v":1,"seq":0,"ts":"2026-06-13T21:04:10.512Z","type":"shoot","shoot_id":"5c1f0e9a2b7d4c61a0e3f9b28d7c4e15","app":"keepers 0.1.0","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8","19a2b3c4d5e6f708192a3b4c5d6e7f80"]}"#,
            r#"{"v":1,"seq":1,"ts":"2026-06-13T21:09:44.020Z","type":"flag","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"],"value":"pick"}"#,
            r#"{"v":1,"seq":2,"ts":"2026-06-13T21:09:45.101Z","type":"stars","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"],"value":4}"#,
            r#"{"v":1,"seq":3,"ts":"2026-06-13T21:09:47.300Z","type":"label","frames":["19a2b3c4d5e6f708192a3b4c5d6e7f80"],"value":"green"}"#,
            r#"{"v":1,"seq":4,"ts":"2026-06-13T21:10:02.000Z","type":"undo","target":3}"#,
            r#"{"v":1,"seq":5,"ts":"2026-06-13T21:11:30.000Z","type":"cull_settings","settings":{"version":1,"mode":"keep_percent","keep_percent":25,"min_composite":0.6,"per":"scene","one_per_group":true,"reject_closed_eyes":true,"focus":"normal","reject_exposure":false,"strictness":"normal","burst_gap_s":2.0,"style":false}}"#,
            r#"{"v":1,"seq":6,"ts":"2026-06-13T21:12:00.000Z","type":"reset","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"]}"#,
            r#"{"v":1,"seq":7,"ts":"2026-06-13T21:15:00.000Z","type":"accept_auto","items":[{"frame":"19a2b3c4d5e6f708192a3b4c5d6e7f80","flag":"reject"}]}"#,
            r#"{"v":1,"seq":8,"ts":"2026-06-14T08:00:00.000Z","type":"frames_added","frames":["2c3d4e5f60718293a4b5c6d7e8f90a1b"]}"#,
            r#"{"v":1,"seq":9,"ts":"2026-06-14T08:01:00.000Z","type":"flag","frames":["2c3d4e5f60718293a4b5c6d7e8f90a1b"],"value":"pick","via":"second_opinion"}"#,
        ]
        .join("\n")
            + "\n"
    }

    fn id(s: &str) -> FrameId {
        FrameId(s.into())
    }

    #[test]
    fn the_architecture_example_replays_by_hand() {
        let r = Replay::parse(&example());
        assert!(!r.read_only);
        assert_eq!((r.skipped, r.next_seq, r.frames.len()), (0, 10, 3));
        assert_eq!(r.cull_settings.as_ref().unwrap().keep_percent, 25);
        // A: picked, starred, then reset: its automatic flag with the stars.
        assert_eq!(
            effective(&r, &id(A), Flag::None),
            FrameDecision {
                flag: Flag::None,
                stars: 4,
                label: None,
                source: Source::Auto
            }
        );
        // B: the label was undone; the automatic reject was accepted.
        assert_eq!(
            effective(&r, &id(B), Flag::Pick),
            FrameDecision {
                flag: Flag::Reject,
                stars: 0,
                label: None,
                source: Source::User
            }
        );
        // C: picked after a second opinion.
        assert_eq!(effective(&r, &id(C), Flag::Reject).flag, Flag::Pick);
        assert_eq!(effective(&r, &id(C), Flag::Reject).source, Source::User);
        // The reset at seq 6 ended what could be redone.
        assert!(r.next_redo().is_none());
        assert_eq!(r.latest_undoable().unwrap().0, 9);
    }

    #[test]
    fn torn_and_newer_lines() {
        let torn = example() + r#"{"v":1,"seq":10,"ts":"x","ty"#;
        let r = Replay::parse(&torn);
        assert_eq!((r.skipped, r.next_seq, r.read_only), (1, 10, false));
        let newer = example() + r#"{"v":2,"seq":10,"ts":"x","type":"rating","frames":[]}"# + "\n";
        let r = Replay::parse(&newer);
        assert!(r.read_only);
        assert_eq!(r.next_seq, 10, "the valid events still apply");
        assert_eq!(effective(&r, &id(C), Flag::None).flag, Flag::Pick);
        assert!(Replay::parse("").is_empty());
        assert_eq!(Replay::parse("").next_seq, 0);
    }

    #[test]
    fn redo_follows_the_stack() {
        let mut r = Replay::default();
        let flag = |v| EventBody::Flag {
            frames: vec![id(A)],
            value: v,
            via: None,
        };
        r.apply(0, flag(Flag::Pick), None);
        r.apply(
            1,
            EventBody::Stars {
                frames: vec![id(A)],
                value: 3,
            },
            None,
        );
        r.apply(2, EventBody::Undo { target: 1 }, None);
        r.apply(3, EventBody::Undo { target: 0 }, None);
        r.rebuild();
        assert_eq!(effective(&r, &id(A), Flag::None).source, Source::Auto);
        assert_eq!(r.next_redo().unwrap().0, 0);
        // Redo the flag, then the stars; then nothing is left.
        r.apply(4, flag(Flag::Pick), Some(0));
        assert_eq!(r.next_redo().unwrap().0, 1);
        r.apply(
            5,
            EventBody::Stars {
                frames: vec![id(A)],
                value: 3,
            },
            Some(1),
        );
        r.rebuild();
        assert!(r.next_redo().is_none());
        assert_eq!(effective(&r, &id(A), Flag::None).stars, 3);
        // A new decision after an undo ends what can be redone.
        r.apply(6, EventBody::Undo { target: 5 }, None);
        r.apply(7, flag(Flag::Reject), None);
        assert!(r.next_redo().is_none());
        // Other events leave the stack alone; an undo of an unknown seq does nothing.
        r.apply(8, EventBody::Undo { target: 7 }, None);
        r.apply(9, EventBody::FramesAdded { frames: Vec::new() }, None);
        r.apply(10, EventBody::Undo { target: 99 }, None);
        assert_eq!(r.next_redo().unwrap().0, 7);
    }
}
