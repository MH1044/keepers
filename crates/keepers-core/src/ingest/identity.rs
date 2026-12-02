//! Content identities (ADR-0006): `file_id`, frame pairing and `frame_id`, and shoot matching.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

macro_rules! hex_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// The identity as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

hex_id!(
    /// A shoot: 32 lowercase hex digits.
    ShootId
);
hex_id!(
    /// A frame: its primary file's `file_id`.
    FrameId
);
hex_id!(
    /// A file: 32 lowercase hex digits over its size, head and tail.
    FileId
);

/// Files up to this size are hashed whole.
pub(crate) const WHOLE_FILE_MAX: u64 = 131_072;
/// Larger files are hashed over their first and last this many bytes.
pub(crate) const HEAD_TAIL: u64 = 65_536;

fn hex16(digest: &[u8]) -> String {
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// `file_id` = the first 16 bytes, as lowercase hex, of SHA-256 over `"keepers-file-v1\n"`, the
/// size as a little-endian u64 and the content: the whole file up to 131,072 bytes, otherwise its
/// first 65,536 bytes followed by its last 65,536.
pub fn file_id(size: u64, head_and_tail: &[u8]) -> FileId {
    let mut hasher = Sha256::new();
    hasher.update(b"keepers-file-v1\n");
    hasher.update(size.to_le_bytes());
    hasher.update(head_and_tail);
    FileId(hex16(&hasher.finalize()))
}

/// The byte ranges `file_id` hashes for a file of `size` bytes.
pub(crate) fn identity_ranges(size: u64) -> Vec<(u64, usize)> {
    if size <= WHOLE_FILE_MAX {
        vec![(0, size as usize)]
    } else {
        vec![
            (0, HEAD_TAIL as usize),
            (size - HEAD_TAIL, HEAD_TAIL as usize),
        ]
    }
}

/// A new shoot's id: SHA-256 over `"keepers-shoot-v1\n"` and the sorted frame ids joined by `\n`.
pub(crate) fn new_shoot_id(sorted_frames: &[FrameId]) -> ShootId {
    let mut hasher = Sha256::new();
    hasher.update(b"keepers-shoot-v1\n");
    for (i, frame) in sorted_frames.iter().enumerate() {
        if i > 0 {
            hasher.update(b"\n");
        }
        hasher.update(frame.0.as_bytes());
    }
    ShootId(hex16(&hasher.finalize()))
}

/// How one stored shoot overlaps the folder's frame set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Overlap {
    pub shoot: ShootId,
    /// `|F ∩ S|`.
    pub common: usize,
    /// `|S|`.
    pub size: usize,
    /// When the shoot was first seen (RFC 3339, so it sorts as text).
    pub first_seen: String,
}

/// Picks the stored shoot to match: among shoots with `|F∩S| ≥ 0.9 × min(|F|,|S|)` (and at least
/// one frame in common), the largest overlap; ties go to the earliest `first_seen`, then the
/// smallest `shoot_id`.
pub(crate) fn choose_match(folder_frames: usize, candidates: &[Overlap]) -> Option<ShootId> {
    candidates
        .iter()
        .filter(|c| c.common > 0 && c.common * 10 >= 9 * folder_frames.min(c.size))
        .min_by(|a, b| {
            b.common
                .cmp(&a.common)
                .then_with(|| a.first_seen.cmp(&b.first_seen))
                .then_with(|| a.shoot.cmp(&b.shoot))
        })
        .map(|c| c.shoot.clone())
}

/// Pairs the files of one folder that share a case-insensitive stem. `kinds[i]` says whether
/// file `i` is a RAW. Exactly one RAW and exactly one JPEG form one frame (RAW primary, JPEG
/// companion); otherwise every file is its own frame. Each frame lists its primary first.
pub(crate) fn pair_group(raw: &[bool]) -> Vec<Vec<(usize, super::Role)>> {
    use super::Role;
    let raws: Vec<usize> = (0..raw.len()).filter(|&i| raw[i]).collect();
    let jpegs: Vec<usize> = (0..raw.len()).filter(|&i| !raw[i]).collect();
    if raws.len() == 1 && jpegs.len() == 1 {
        vec![vec![(raws[0], Role::Primary), (jpegs[0], Role::Companion)]]
    } else {
        (0..raw.len()).map(|i| vec![(i, Role::Primary)]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::Role;

    fn sha_hex16(parts: &[&[u8]]) -> String {
        let mut h = Sha256::new();
        for p in parts {
            h.update(p);
        }
        hex16(&h.finalize())
    }

    #[test]
    fn file_id_follows_the_definition() {
        let content = [7u8; 100];
        let expected = sha_hex16(&[b"keepers-file-v1\n", &100u64.to_le_bytes(), &content]);
        let id = file_id(100, &content);
        assert_eq!(id.0, expected);
        assert_eq!(id.0.len(), 32);
        assert!(
            id.0.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(identity_ranges(100), vec![(0, 100)]);
        assert_eq!(identity_ranges(131_072), vec![(0, 131_072)]);
        assert_eq!(
            identity_ranges(300_000),
            vec![(0, 65_536), (300_000 - 65_536, 65_536)]
        );
    }

    #[test]
    fn shoot_id_joins_sorted_frames_with_newlines() {
        let frames = vec![FrameId("a".repeat(32)), FrameId("b".repeat(32))];
        let joined = format!("{}\n{}", frames[0], frames[1]);
        let expected = sha_hex16(&[b"keepers-shoot-v1\n", joined.as_bytes()]);
        assert_eq!(new_shoot_id(&frames).0, expected);
    }

    fn overlap(id: &str, common: usize, size: usize, first: &str) -> Overlap {
        Overlap {
            shoot: ShootId(id.into()),
            common,
            size,
            first_seen: first.into(),
        }
    }

    #[test]
    fn matching_needs_ninety_percent_of_the_smaller_set() {
        // Folder of 100 frames; a shoot of 90 fully inside it matches.
        let c = [overlap("a", 90, 90, "2026")];
        assert_eq!(choose_match(100, &c), Some(ShootId("a".into())));
        // 89 of 100 in common with a 100-frame shoot does not.
        let c = [overlap("a", 89, 100, "2026")];
        assert_eq!(choose_match(100, &c), None);
        // 90 of 100 does.
        let c = [overlap("a", 90, 100, "2026")];
        assert_eq!(choose_match(100, &c), Some(ShootId("a".into())));
        assert_eq!(choose_match(0, &[overlap("a", 0, 0, "2026")]), None);
    }

    #[test]
    fn ties_go_to_the_earliest_then_the_smallest_id() {
        let c = [
            overlap("b", 10, 10, "2026-01-02"),
            overlap("c", 10, 10, "2026-01-01"),
            overlap("a", 10, 10, "2026-01-01"),
            overlap("z", 9, 9, "2025-01-01"),
        ];
        assert_eq!(choose_match(10, &c), Some(ShootId("a".into())));
    }

    #[test]
    fn exactly_one_raw_and_one_jpeg_pair() {
        assert_eq!(
            pair_group(&[false, true]),
            vec![vec![(1, Role::Primary), (0, Role::Companion)]]
        );
        assert_eq!(pair_group(&[true, true, false]).len(), 3);
        assert_eq!(pair_group(&[true, false, false]).len(), 3);
        assert_eq!(pair_group(&[false]), vec![vec![(0, Role::Primary)]]);
    }
}
