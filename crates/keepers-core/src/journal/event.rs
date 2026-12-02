//! Journal lines (`docs/ARCHITECTURE.md` §4). Keys are written in the order `v`, `seq`, `ts`,
//! `type`, then the event's own fields. This version writes the `shoot` and `frames_added` events.

use serde::Serialize;

use crate::ingest::{FrameId, ShootId};

/// The journal format version this build writes.
pub const JOURNAL_VERSION: u32 = 1;

/// `app` in a `shoot` line: `"keepers <version>"`.
pub fn app_name() -> String {
    format!("keepers {}", crate::VERSION)
}

/// One event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The first line of a journal: the shoot and its frames when first seen (sorted).
    Shoot {
        shoot_id: ShootId,
        app: String,
        frames: Vec<FrameId>,
    },
    /// Frames new to a known shoot (sorted).
    FramesAdded { frames: Vec<FrameId> },
}

/// One line: the envelope and the event, flattened so `type` follows `ts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Line {
    pub v: u32,
    pub seq: u64,
    pub ts: String,
    #[serde(flatten)]
    pub event: Event,
}

impl Line {
    /// The line as JSON, without the trailing newline.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a journal line serialises")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_follow_the_architecture_order() {
        let shoot = Line {
            v: JOURNAL_VERSION,
            seq: 0,
            ts: "2026-06-13T21:04:10.512Z".into(),
            event: Event::Shoot {
                shoot_id: ShootId("5c1f0e9a2b7d4c61a0e3f9b28d7c4e15".into()),
                app: "keepers 0.1.0".into(),
                frames: vec![FrameId("0b6f3a9c1d2e4f5061728394a5b6c7d8".into())],
            },
        };
        assert_eq!(
            shoot.to_json(),
            r#"{"v":1,"seq":0,"ts":"2026-06-13T21:04:10.512Z","type":"shoot","shoot_id":"5c1f0e9a2b7d4c61a0e3f9b28d7c4e15","app":"keepers 0.1.0","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"]}"#
        );
        let added = Line {
            v: JOURNAL_VERSION,
            seq: 8,
            ts: "2026-06-14T08:00:00.000Z".into(),
            event: Event::FramesAdded {
                frames: vec![FrameId("2c3d4e5f60718293a4b5c6d7e8f90a1b".into())],
            },
        };
        assert_eq!(
            added.to_json(),
            r#"{"v":1,"seq":8,"ts":"2026-06-14T08:00:00.000Z","type":"frames_added","frames":["2c3d4e5f60718293a4b5c6d7e8f90a1b"]}"#
        );
        assert_eq!(app_name(), format!("keepers {}", crate::VERSION));
    }
}
