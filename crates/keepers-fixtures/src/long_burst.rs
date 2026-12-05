//! The `long-burst/` set (module 04): 50 shifted copies of one scene, 768 × 512, 0.1 s apart from
//! 10:00:00.000 except a 0.5 s gap between indices 24 and 25. The copies form one component of 50
//! frames, more than `max_group` (40), which the split rule of Scope 5 cuts at that gap into
//! {0–24} and {25–49}; every gap is under 60 s, so it is one scene.
//!
//! The construction is that of `bursts` (the same shifted copies, writer and truth layout) with
//! its own stream `set_seed(seed, "long-burst")`.

use std::fs;
use std::io;
use std::path::Path;

use crate::bursts::{self, Expected, Shot};

/// The set's folder name and the name its random stream is derived from.
pub const SET: &str = "long-burst";

/// Frames in the set.
pub const FRAMES: usize = 50;

/// The index after which the one longer gap falls.
pub const GAP_AFTER: usize = 24;

/// The usual spacing and the one longer gap, in milliseconds.
pub const STEP_MS: u64 = 100;
pub const GAP_MS: u64 = 500;

/// The expected groups: the 50-frame component cut at the 0.5 s gap.
pub const EXPECTED_GROUPS: [&[u32]; 2] = [
    &[
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
    ],
    &[
        25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
        48, 49,
    ],
];
/// No frame is left alone.
pub const EXPECTED_SINGLETONS: [u32; 0] = [];
/// One scene.
pub const EXPECTED_SCENES: [(&str, u32, u32); 1] = [("s001", 0, 49)];

/// The 50 frames in capture order, all copies of scene 0.
pub fn timeline() -> Vec<Shot> {
    (0..FRAMES as u64)
        .map(|i| Shot {
            scene: 0,
            offset_ms: if i as usize <= GAP_AFTER {
                STEP_MS * i
            } else {
                STEP_MS * i + (GAP_MS - STEP_MS)
            },
        })
        .collect()
}

/// `L1` … `L50`.
pub fn label(index: usize) -> String {
    format!("L{}", index + 1)
}

/// Writes the 50 JPEGs and `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    let shots = timeline();
    let written = bursts::write_frames(dir, &shots, SET, seed)?;
    let labels: Vec<String> = (0..shots.len()).map(label).collect();
    let text = bursts::truth_text(
        "Facts the long-burst set was built from. Expected results come from these, never from\n\
         running Keepers. Every frame is a 768 x 512 window, moved by shift_x and shift_y (0 to\n\
         4 px), of one scene drawn 8 px larger in each direction, plus seeded noise of at most 3\n\
         levels per channel, from the stream set_seed(seed, \"long-burst\"). Frames are 0.1 s apart\n\
         except a 0.5 s gap between indices 24 and 25. File names follow capture order.",
        SET,
        seed,
        &["long burst"],
        &written,
        &labels,
        &Expected {
            groups: &EXPECTED_GROUPS,
            singletons: &EXPECTED_SINGLETONS,
            scenes: &EXPECTED_SCENES,
        },
    );
    fs::write(dir.join("truth.toml"), text)?;
    Ok(written.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bursts::{capture_time, reference_dhash, round_tripped};

    #[test]
    fn the_timeline_has_one_longer_gap_after_index_24() {
        let shots = timeline();
        assert_eq!(shots.len(), 50);
        assert!(shots.iter().all(|s| s.scene == 0));
        let gaps: Vec<u64> = shots
            .windows(2)
            .map(|p| p[1].offset_ms - p[0].offset_ms)
            .collect();
        for (i, gap) in gaps.iter().enumerate() {
            let expected = if i == GAP_AFTER { 500 } else { 100 };
            assert_eq!(*gap, expected, "gap after index {i}");
        }
        assert_eq!(capture_time(shots[24].offset_ms), "2026-06-13T10:00:02.400");
        assert_eq!(capture_time(shots[25].offset_ms), "2026-06-13T10:00:02.900");
        assert_eq!(capture_time(shots[49].offset_ms), "2026-06-13T10:00:05.300");
        assert_eq!(label(0), "L1");
        assert_eq!(label(49), "L50");
    }

    /// Scope 5 by hand: the component of all 50 frames has 49 gaps, all 100 ms but the 500 ms
    /// one after index 24, so the first cut falls after member 24; both parts have 25 ≤ 40
    /// frames and need no further cut. Every gap is under 60 s, so one scene.
    #[test]
    fn the_expected_groups_follow_from_the_split_rule() {
        let shots = timeline();
        let gaps: Vec<u64> = shots
            .windows(2)
            .map(|p| p[1].offset_ms - p[0].offset_ms)
            .collect();
        let largest = *gaps.iter().max().unwrap();
        let cut = gaps.iter().position(|&g| g == largest).unwrap();
        assert_eq!(cut, GAP_AFTER);
        let first: Vec<u32> = (0..=cut as u32).collect();
        let second: Vec<u32> = (cut as u32 + 1..FRAMES as u32).collect();
        assert_eq!(first.as_slice(), EXPECTED_GROUPS[0]);
        assert_eq!(second.as_slice(), EXPECTED_GROUPS[1]);
        assert!(first.len() <= 40 && second.len() <= 40);
        assert!(gaps.iter().all(|&g| g <= 60_000));
        assert_eq!(EXPECTED_SCENES, [("s001", 0, 49)]);
    }

    /// The margin the single component rests on: every copy lies within the strict threshold
    /// (6) of every other by the reference dHash, on the frames as the scan decodes them.
    #[test]
    fn every_copy_is_close_to_every_other_by_dhash() {
        let hashes: Vec<u64> = round_tripped(&timeline(), SET, 1)
            .iter()
            .map(reference_dhash)
            .collect();
        let mut worst = 0;
        for i in 0..hashes.len() {
            for j in i + 1..hashes.len() {
                worst = worst.max((hashes[i] ^ hashes[j]).count_ones());
            }
        }
        println!("largest distance between two copies: {worst}");
        assert!(worst <= 6, "largest distance {worst}");
    }
}
