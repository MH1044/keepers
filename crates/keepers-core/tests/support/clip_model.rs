//! Where the similarity model (the registry's `image_embedding` row of the `similarity` group,
//! `clip-vit-b32`) and the ONNX Runtime library are for the module 04 tests that need them.
//!
//! The models folder is `KEEPERS_MODELS_DIR`; a relative value is read against the repository
//! root, where `scripts/fetch-models.sh` puts `models`, and an empty value counts as unset. The
//! runtime candidates are those the CLI builds, minus the one next to the executable:
//! `ORT_DYLIB_PATH` when set, then `<models>/onnxruntime/<runtime_library_name()>`. When the
//! model or the runtime is absent, the caller prints the skip line `docs/TESTING.md` gives.

use std::path::{Path, PathBuf};

use keepers_core::models::{Group, Registry, Task, runtime_library_name};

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

/// The installed similarity model's folder and the runtime candidates to load it with.
pub struct Installed {
    pub dir: PathBuf,
    pub runtime: Vec<PathBuf>,
}

/// `KEEPERS_MODELS_DIR`, a relative value read against the repository root.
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

/// The id of the built-in registry's similarity model (`clip-vit-b32`).
pub fn similarity_id() -> String {
    let registry = Registry::builtin();
    let rows = registry.group(Group::Similarity);
    let row = rows
        .iter()
        .find(|e| e.task == Task::ImageEmbedding)
        .expect("the registry has an image_embedding row in the similarity group");
    row.id.clone()
}

/// The installed similarity model and runtime, or the skip line to print.
pub fn installed() -> Result<Installed, String> {
    let id = similarity_id();
    let skip_model = format!("skipped: model {id} not installed (scripts/fetch-models.sh)");
    let Some(dir) = models_dir() else {
        return Err(skip_model);
    };
    let registry = Registry::builtin();
    let entry = registry
        .entry(&id)
        .expect("the similarity row is in the registry");
    if !dir.join(&entry.id).join(&entry.file).is_file() {
        return Err(skip_model);
    }
    let runtime = runtime_candidates(&dir);
    if !runtime.iter().any(|path| path.is_file()) {
        return Err("skipped: ONNX Runtime not installed (scripts/fetch-models.sh)".to_string());
    }
    Ok(Installed { dir, runtime })
}
