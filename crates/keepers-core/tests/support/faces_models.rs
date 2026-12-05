//! Where the face models and the ONNX Runtime library are for the module 03 tests that need
//! them, and the labels of the CC0 face set (`tests/fixtures/cc0/labels.toml`).
//!
//! The models folder is `KEEPERS_MODELS_DIR`. The CI job `models` gives it as the absolute
//! `${{ github.workspace }}/models`, because `cargo test` runs each test binary in its crate's
//! folder; `scripts/fetch-models.sh` defaults to a relative `models`, meaning the repository
//! root, so a relative value is read against the repository root here. The runtime
//! candidates are those the CLI builds, minus the one next to the executable: `ORT_DYLIB_PATH`
//! when set, then `<models>/onnxruntime/<runtime_library_name()>`. When a face model or the
//! runtime is absent, a test prints the line `docs/modules/03-faces-and-eyes.md` gives and
//! returns.

use std::fs;
use std::path::{Path, PathBuf};

use keepers_core::models::{Group, Registry, runtime_library_name};
use serde::Deserialize;

pub fn repository_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !dir.join("docs").join("TESTING.md").is_file() {
        assert!(
            dir.pop(),
            "the repository root was not found above the crate"
        );
    }
    dir
}

/// The installed face models and the runtime candidates to load them with.
pub struct Installed {
    pub dir: PathBuf,
    pub runtime: Vec<PathBuf>,
}

/// `KEEPERS_MODELS_DIR`, relative values read against the repository root.
pub fn models_dir() -> Option<PathBuf> {
    let value = std::env::var_os("KEEPERS_MODELS_DIR").filter(|v| !v.is_empty())?;
    let dir = PathBuf::from(value);
    Some(if dir.is_absolute() {
        dir
    } else {
        repository_root().join(dir)
    })
}

/// `ORT_DYLIB_PATH` when set, then `<models>/onnxruntime/<runtime_library_name()>`.
pub fn runtime_candidates(models: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(path));
    }
    candidates.push(models.join("onnxruntime").join(runtime_library_name()));
    candidates
}

/// The installed face models and runtime, or `None` after printing the skip line.
pub fn installed() -> Option<Installed> {
    let registry = Registry::builtin();
    let faces = registry.group(Group::Faces);
    assert!(!faces.is_empty(), "the registry has no faces model");
    let Some(dir) = models_dir() else {
        println!(
            "skipped: model {} not installed (scripts/fetch-models.sh)",
            faces[0].id
        );
        return None;
    };
    for entry in &faces {
        if !dir.join(&entry.id).join(&entry.file).is_file() {
            println!(
                "skipped: model {} not installed (scripts/fetch-models.sh)",
                entry.id
            );
            return None;
        }
    }
    let runtime = runtime_candidates(&dir);
    if !runtime.iter().any(|path| path.is_file()) {
        println!("skipped: ONNX Runtime not installed (scripts/fetch-models.sh)");
        return None;
    }
    Some(Installed { dir, runtime })
}

// ---------------------------------------------------------------------------------------------
// The CC0 face set
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Labels {
    pub schema: u32,
    pub image: Vec<LabelledImage>,
}

#[derive(Deserialize)]
pub struct LabelledImage {
    pub file: String,
    /// Every face frontal and wider than 80 px, so the count is certain.
    pub clear: bool,
    pub faces: usize,
    #[serde(default)]
    pub face: Vec<LabelledFace>,
}

#[derive(Deserialize)]
pub struct LabelledFace {
    /// The face's centre as fractions of the image's width and height (about ±0.05).
    pub centre: [f64; 2],
    /// `open`, `closed`, or `unsure` (left out of eye scoring).
    pub eyes: String,
}

pub fn cc0_dir() -> PathBuf {
    repository_root().join("tests").join("fixtures").join("cc0")
}

/// `labels.toml`, checked for the shape its header describes.
pub fn labels() -> Labels {
    let path = cc0_dir().join("labels.toml");
    let text = fs::read_to_string(&path).expect("tests/fixtures/cc0/labels.toml reads");
    let labels: Labels = toml::from_str(&text).expect("labels.toml parses");
    assert_eq!(labels.schema, 1, "labels.toml schema");
    assert!(labels.image.len() >= 8, "the CC0 set holds 8 to 12 images");
    for image in &labels.image {
        assert!(
            image.face.len() <= image.faces,
            "{}: more labelled faces than faces",
            image.file
        );
        assert!(
            cc0_dir().join(&image.file).is_file(),
            "{} is missing",
            image.file
        );
    }
    labels
}
