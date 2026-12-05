//! Candidate pairs and their confirmation (Scopes 3 and 4). A pair of frames becomes a candidate
//! when they were taken close together (a burst) or their difference hashes are close (a
//! near-duplicate taken minutes apart); a candidate is confirmed by CLIP similarity when the model
//! is ready, else by a tighter hash distance.

use std::collections::BTreeSet;

use super::clip::cosine;
use super::dhash::hamming;
use super::{GroupSettings, GroupingMode};

/// A hash candidate's frames differ in at most this many bits.
pub const HASH_CANDIDATE_BITS: u32 = 12;
/// A hash candidate's capture times are at most this far apart (when both have one).
pub const HASH_CANDIDATE_WINDOW_MS: u64 = 300_000;

/// One frame's signals, the slice position being the frame's index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameSignals {
    /// Capture time in milliseconds (camera local time read as UTC), if the frame has one.
    pub capture_ms: Option<i64>,
    /// The `dhash@1` of its working image, unless its preview did not decode.
    pub dhash: Option<u64>,
    /// Its L2-normalised CLIP embedding, in `clip` mode only.
    pub embedding: Option<Vec<f32>>,
}

/// Whether two capture times are at most `limit_ms` apart, compared in f64 so a fractional
/// burst gap counts as given.
fn within(a: i64, b: i64, limit_ms: f64) -> bool {
    (a.abs_diff(b) as f64) <= limit_ms
}

/// Every candidate pair (i < j by index), sorted and unique: adjacent frames that both have a
/// capture time at most `burst_gap_s` seconds apart, and any pair whose hashes are both present
/// and differ in at most 12 bits, taken at most 300 s apart or both without a capture time.
pub fn candidate_pairs(frames: &[FrameSignals], burst_gap_s: f64) -> Vec<(usize, usize)> {
    let mut pairs = BTreeSet::new();
    let burst_ms = burst_gap_s * 1000.0;
    for (i, pair) in frames.windows(2).enumerate() {
        if let (Some(a), Some(b)) = (pair[0].capture_ms, pair[1].capture_ms)
            && within(a, b, burst_ms)
        {
            pairs.insert((i, i + 1));
        }
    }
    let window = HASH_CANDIDATE_WINDOW_MS as f64;
    for (i, a) in frames.iter().enumerate() {
        let Some(ha) = a.dhash else { continue };
        for (j, b) in frames.iter().enumerate().skip(i + 1) {
            let Some(hb) = b.dhash else { continue };
            if hamming(ha, hb) > HASH_CANDIDATE_BITS {
                continue;
            }
            let close = match (a.capture_ms, b.capture_ms) {
                (Some(ta), Some(tb)) => within(ta, tb, window),
                (None, None) => true,
                _ => false,
            };
            if close {
                pairs.insert((i, j));
            }
        }
    }
    pairs.into_iter().collect()
}

/// Whether a candidate pair is the same picture: in `clip` mode both frames have an embedding and
/// their cosine reaches the strictness's threshold; in `hash_only` mode both have a hash within
/// its distance.
pub(crate) fn confirms(
    a: &FrameSignals,
    b: &FrameSignals,
    settings: &GroupSettings,
    mode: GroupingMode,
) -> bool {
    match mode {
        GroupingMode::Clip => match (&a.embedding, &b.embedding) {
            (Some(ea), Some(eb)) => cosine(ea, eb) >= settings.strictness.min_cosine(),
            _ => false,
        },
        GroupingMode::HashOnly => match (a.dhash, b.dhash) {
            (Some(ha), Some(hb)) => hamming(ha, hb) <= settings.strictness.max_hash_bits(),
            _ => false,
        },
    }
}

/// The candidate pairs that are confirmed, sorted by (i, j).
pub fn confirmed_pairs(
    frames: &[FrameSignals],
    settings: &GroupSettings,
    mode: GroupingMode,
) -> Vec<(usize, usize)> {
    candidate_pairs(frames, settings.burst_gap_s)
        .into_iter()
        .filter(|&(i, j)| confirms(&frames[i], &frames[j], settings, mode))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group::Strictness;

    fn frame(ms: Option<i64>, hash: Option<u64>) -> FrameSignals {
        FrameSignals {
            capture_ms: ms,
            dhash: hash,
            embedding: None,
        }
    }

    /// A hash `bits` bits away from 0.
    fn bits(n: u32) -> Option<u64> {
        Some(if n == 0 { 0 } else { u64::MAX >> (64 - n) })
    }

    #[test]
    fn adjacent_frames_within_the_gap_are_candidates() {
        let frames = [
            frame(Some(0), None),
            frame(Some(2000), None),
            frame(Some(4001), None),
            frame(None, None),
            frame(Some(4500), None),
        ];
        assert_eq!(candidate_pairs(&frames, 2.0), [(0, 1)]);
        assert_eq!(candidate_pairs(&frames, 2.5), [(0, 1), (1, 2)]);
        // Only neighbours: 0 and 2 are 4 s apart but never compared by time.
        assert_eq!(candidate_pairs(&frames, 0.0), Vec::<(usize, usize)>::new());
    }

    #[test]
    fn close_hashes_are_candidates_within_five_minutes_or_both_untimed() {
        let frames = [
            frame(Some(0), bits(0)),
            frame(Some(300_000), bits(12)),
            frame(Some(300_001), bits(1)),
            frame(None, bits(2)),
            frame(None, bits(13)),
            frame(None, None),
        ];
        // (0,1): 12 bits, 300 s. (0,2): 301 s. (1,2): 11 bits, 1 ms. (3,4): 11 bits, untimed.
        // A timed frame never pairs with an untimed one by hash.
        assert_eq!(candidate_pairs(&frames, 0.0), [(0, 1), (1, 2), (3, 4)]);
        // The burst rule adds (1, 2) again and (2, 3) not at all (3 is untimed): still unique.
        assert_eq!(candidate_pairs(&frames, 1.0), [(0, 1), (1, 2), (3, 4)]);
    }

    #[test]
    fn confirmation_follows_the_mode_and_the_strictness() {
        let s = |strictness| GroupSettings {
            strictness,
            ..GroupSettings::default()
        };
        let frames = [frame(Some(0), bits(0)), frame(Some(100), bits(10))];
        let hash_only = GroupingMode::HashOnly;
        assert_eq!(
            confirmed_pairs(&frames, &s(Strictness::Loose), hash_only),
            [(0, 1)]
        );
        assert_eq!(
            confirmed_pairs(&frames, &s(Strictness::Normal), hash_only),
            [(0, 1)]
        );
        assert!(confirmed_pairs(&frames, &s(Strictness::Strict), hash_only).is_empty());
        // In clip mode a pair without embeddings is never confirmed, however close its hashes.
        assert!(confirmed_pairs(&frames, &s(Strictness::Loose), GroupingMode::Clip).is_empty());

        let with = |v: [f32; 2]| FrameSignals {
            capture_ms: Some(0),
            dhash: None,
            embedding: Some(v.to_vec()),
        };
        // cos = 0.93: confirmed when loose or normal, not when strict.
        let a = with([1.0, 0.0]);
        let b = with([0.93, (1.0f64 - 0.93 * 0.93).sqrt() as f32]);
        let pair = [a, b];
        let clip = GroupingMode::Clip;
        assert_eq!(
            confirmed_pairs(&pair, &s(Strictness::Loose), clip),
            [(0, 1)]
        );
        assert_eq!(
            confirmed_pairs(&pair, &s(Strictness::Normal), clip),
            [(0, 1)]
        );
        assert!(confirmed_pairs(&pair, &s(Strictness::Strict), clip).is_empty());
        // In hash-only mode embeddings are not looked at.
        assert!(confirmed_pairs(&pair, &s(Strictness::Loose), hash_only).is_empty());
    }
}
