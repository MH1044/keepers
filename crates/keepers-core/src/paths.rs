//! Where Keepers keeps its state (`docs/ARCHITECTURE.md` §4). This module only computes paths;
//! it never touches the file system.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::ErrorDocument;
use crate::ingest::{FrameId, ShootId};

/// The operating system family, which decides the default data folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    OtherUnix,
}

impl Platform {
    /// The family this build runs on.
    pub fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::OtherUnix
        }
    }
}

fn non_empty(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The data and cache roots: `flag` (`--data-dir`), then `KEEPERS_DATA_DIR`, then the platform
/// default of `docs/ARCHITECTURE.md` §4 (data in the local data folder, cache in the cache
/// folder). `env_var` reads an environment variable, so tests and the app pass their own.
pub fn resolve_data_dir(
    flag: Option<&Path>,
    env_var: &dyn Fn(&str) -> Option<OsString>,
    platform: Platform,
) -> Result<DataDir, ErrorDocument> {
    if let Some(dir) = flag.filter(|d| !d.as_os_str().is_empty()) {
        return Ok(DataDir::under(dir));
    }
    if let Some(dir) = non_empty(env_var("KEEPERS_DATA_DIR")) {
        return Ok(DataDir::under(dir));
    }
    let home = || non_empty(env_var("HOME"));
    let xdg = |name: &str| non_empty(env_var(name)).filter(|p| p.is_absolute());
    let roots = match platform {
        Platform::Windows => non_empty(env_var("LOCALAPPDATA")).map(|base| (base.clone(), base)),
        Platform::MacOs => home().map(|h| {
            let library = h.join("Library");
            (library.join("Application Support"), library.join("Caches"))
        }),
        Platform::OtherUnix => {
            let data =
                xdg("XDG_DATA_HOME").or_else(|| home().map(|h| h.join(".local").join("share")));
            let cache = xdg("XDG_CACHE_HOME").or_else(|| home().map(|h| h.join(".cache")));
            data.zip(cache)
        }
    };
    match roots {
        Some((data, cache)) => Ok(DataDir {
            data: data.join("keepers"),
            cache: cache.join("keepers"),
        }),
        None => Err(ErrorDocument::new(
            "no_data_dir",
            "Could not find a folder for Keepers' data. Pass --data-dir or set KEEPERS_DATA_DIR.",
        )),
    }
}

/// The models folder: `KEEPERS_MODELS_DIR` when set, else `<data>/models` with the data folder
/// of [`resolve_data_dir`].
pub fn resolve_models_dir(
    data_dir: Option<&Path>,
    env_var: &dyn Fn(&str) -> Option<OsString>,
    platform: Platform,
) -> Result<PathBuf, ErrorDocument> {
    if let Some(dir) = non_empty(env_var("KEEPERS_MODELS_DIR")) {
        return Ok(dir);
    }
    Ok(resolve_data_dir(data_dir, env_var, platform)?.models_dir())
}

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
