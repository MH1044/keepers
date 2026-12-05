//! Where Keepers keeps its state (`docs/ARCHITECTURE.md` §4). This module only computes paths;
//! it never touches the file system.

use std::path::PathBuf;

use crate::ingest::{FrameId, ShootId};

/// The two roots of Keepers' state: `data` (precious and derived state) and `cache` (derived
/// state that can always be deleted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDir {
    /// The data root: journals, the shoot index, logs.
    pub data: PathBuf,
    /// The cache root: per-shoot caches and thumbnails.
    pub cache: PathBuf,
}

impl DataDir {
    /// `--data-dir D` and `KEEPERS_DATA_DIR=D`: data at `D`, cache at `D/cache`.
    pub fn under(root: impl Into<PathBuf>) -> DataDir {
        let data = root.into();
        let cache = data.join("cache");
        DataDir { data, cache }
    }

    /// `data/index.sqlite`, the list of shoots and their frames.
    pub fn index_path(&self) -> PathBuf {
        self.data.join("index.sqlite")
    }

    /// `data/decisions/`, the folder of decision journals.
    pub fn decisions_dir(&self) -> PathBuf {
        self.data.join("decisions")
    }

    /// `data/decisions/<shoot>.jsonl`, the decision journal of one shoot.
    pub fn journal_path(&self, shoot: &ShootId) -> PathBuf {
        self.decisions_dir().join(format!("{}.jsonl", shoot.0))
    }

    /// `data/logs/`.
    pub fn logs_dir(&self) -> PathBuf {
        self.data.join("logs")
    }

    /// `data/logs/keepers.log`.
    pub fn log_path(&self) -> PathBuf {
        self.logs_dir().join("keepers.log")
    }

    /// `data/models/`, the default models folder (`KEEPERS_MODELS_DIR` overrides it).
    pub fn models_dir(&self) -> PathBuf {
        self.data.join("models")
    }

    /// `cache/shoots/`.
    pub fn shoots_dir(&self) -> PathBuf {
        self.cache.join("shoots")
    }

    /// `cache/shoots/<shoot>/`.
    pub fn shoot_dir(&self, shoot: &ShootId) -> PathBuf {
        self.shoots_dir().join(&shoot.0)
    }

    /// `cache/shoots/<shoot>/cache.sqlite`.
    pub fn cache_db_path(&self, shoot: &ShootId) -> PathBuf {
        self.shoot_dir(shoot).join("cache.sqlite")
    }

    /// `cache/shoots/<shoot>/thumbs/`.
    pub fn thumbs_dir(&self, shoot: &ShootId) -> PathBuf {
        self.shoot_dir(shoot).join("thumbs")
    }

    /// `cache/shoots/<shoot>/thumbs/<frame>.jpg`.
    pub fn thumb_path(&self, shoot: &ShootId, frame: &FrameId) -> PathBuf {
        self.thumbs_dir(shoot).join(format!("{}.jpg", frame.0))
    }

    /// `cache/shoots/<shoot>/tmp/`, where files are written before they are moved into place.
    pub fn tmp_dir(&self, shoot: &ShootId) -> PathBuf {
        self.shoot_dir(shoot).join("tmp")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_follows_the_architecture() {
        let d = DataDir::under("root");
        let shoot = ShootId("s".repeat(32));
        let frame = FrameId("f".repeat(32));
        let root = PathBuf::from("root");
        assert_eq!(d.data, root);
        assert_eq!(d.cache, root.join("cache"));
        assert_eq!(d.index_path(), root.join("index.sqlite"));
        assert_eq!(
            d.journal_path(&shoot),
            root.join("decisions").join(format!("{}.jsonl", shoot.0))
        );
        assert_eq!(d.log_path(), root.join("logs").join("keepers.log"));
        assert_eq!(d.models_dir(), root.join("models"));
        let shoot_dir = root.join("cache").join("shoots").join(&shoot.0);
        assert_eq!(d.shoot_dir(&shoot), shoot_dir);
        assert_eq!(d.cache_db_path(&shoot), shoot_dir.join("cache.sqlite"));
        assert_eq!(
            d.thumb_path(&shoot, &frame),
            shoot_dir.join("thumbs").join(format!("{}.jpg", frame.0))
        );
        assert_eq!(d.tmp_dir(&shoot), shoot_dir.join("tmp"));
    }
}
