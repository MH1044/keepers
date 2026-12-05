//! Scenes (Scope 7): the shoot cut into runs of consecutive frames (ceremony, portraits,
//! reception) at long pauses, at a change of content when CLIP is ready, and before the frames
//! without a capture time, which sort last and so form the last scene.

use serde::{Deserialize, Serialize};

use super::GroupingMode;
use super::candidates::FrameSignals;
use super::clip::cosine;

/// A pause longer than this starts a new scene.
pub const SCENE_GAP_MS: u64 = 60_000;
/// In `clip` mode, neighbours less similar than this start a new scene.
pub const SCENE_MIN_COSINE: f64 = 0.75;

/// A run of consecutive frames. Serialised as `{"id","first","last"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    /// `s001`, `s002`, … in index order.
    pub id: String,
    /// Its first frame's index.
    pub first: u32,
    /// Its last frame's index.
    pub last: u32,
}

/// Whether a new scene starts between two neighbouring frames.
fn boundary(a: &FrameSignals, b: &FrameSignals, mode: GroupingMode) -> bool {
    match (a.capture_ms, b.capture_ms) {
        (Some(ta), Some(tb)) if ta.abs_diff(tb) > SCENE_GAP_MS => return true,
        (Some(_), None) => return true,
        _ => {}
    }
    if mode == GroupingMode::Clip
        && let (Some(ea), Some(eb)) = (&a.embedding, &b.embedding)
    {
        return cosine(ea, eb) < SCENE_MIN_COSINE;
    }
    false
}

/// The scenes of frames in index order; none for no frames.
pub fn scenes_of(frames: &[FrameSignals], mode: GroupingMode) -> Vec<Scene> {
    let mut scenes = Vec::new();
    let mut first = 0usize;
    for i in 0..frames.len() {
        let last = i + 1 == frames.len();
        if last || boundary(&frames[i], &frames[i + 1], mode) {
            scenes.push(Scene {
                id: format!("s{:03}", scenes.len() + 1),
                first: first as u32,
                last: i as u32,
            });
            first = i + 1;
        }
    }
    scenes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: Option<i64>) -> FrameSignals {
        FrameSignals {
            capture_ms: ms,
            dhash: None,
            embedding: None,
        }
    }

    fn spans(scenes: &[Scene]) -> Vec<(&str, u32, u32)> {
        scenes
            .iter()
            .map(|s| (s.id.as_str(), s.first, s.last))
            .collect()
    }

    #[test]
    fn long_pauses_and_missing_times_start_scenes() {
        let frames = [
            at(Some(0)),
            at(Some(30_000)),
            at(Some(90_000)),
            at(Some(180_000)),
            at(None),
            at(None),
        ];
        let scenes = scenes_of(&frames, GroupingMode::HashOnly);
        // 30 s and 60 s stay together; 90 s splits; the untimed frames come last.
        assert_eq!(
            spans(&scenes),
            [("s001", 0, 2), ("s002", 3, 3), ("s003", 4, 5)]
        );
        assert_eq!(
            serde_json::to_string(&scenes[0]).unwrap(),
            r#"{"id":"s001","first":0,"last":2}"#
        );
        assert!(scenes_of(&[], GroupingMode::HashOnly).is_empty());
        assert_eq!(
            spans(&scenes_of(&[at(None)], GroupingMode::Clip)),
            [("s001", 0, 0)]
        );
        // An untimed frame followed by a timed one (never in index order) is no boundary.
        assert_eq!(
            spans(&scenes_of(&[at(None), at(Some(0))], GroupingMode::HashOnly)),
            [("s001", 0, 1)]
        );
    }

    #[test]
    fn in_clip_mode_a_change_of_content_starts_a_scene() {
        let with = |v: [f32; 2]| FrameSignals {
            capture_ms: Some(0),
            dhash: None,
            embedding: Some(v.to_vec()),
        };
        // cos(a, b) = 0.8, cos(b, c) = 0.6.
        let frames = [with([1.0, 0.0]), with([0.8, 0.6]), with([0.0, 1.0])];
        assert_eq!(
            spans(&scenes_of(&frames, GroupingMode::Clip)),
            [("s001", 0, 1), ("s002", 2, 2)]
        );
        assert_eq!(
            spans(&scenes_of(&frames, GroupingMode::HashOnly)),
            [("s001", 0, 2)]
        );
    }
}
