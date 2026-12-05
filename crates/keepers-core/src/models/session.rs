//! ONNX Runtime and the models' sessions: the face models (`docs/modules/03-faces-and-eyes.md`,
//! Scope 4 and "Faces pipeline") and the optional similarity model
//! (`docs/modules/04-groups-and-duplicates.md`, "Availability").
//!
//! The runtime library is loaded at run time (`ort` with `load-dynamic`) from the first candidate
//! path that loads; the caller builds the candidate list, so the core reads no environment. A
//! process can load ONNX Runtime once and hold one environment, so both live in a process-wide
//! slot keyed by the path that loaded: a `Models` whose candidates do not include that path does
//! not see it. Sessions are created when first needed, each with one intra-op and one inter-op
//! thread, so a frame's numbers do not depend on how many frames run at once.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ort::environment::Environment;
use ort::logging::LogLevel;
use ort::session::Session;

use super::ModelError;
use super::download::{ensure_verified, model_path};
use super::registry::{Group, ModelEntry, Registry, Task};
use crate::faces::{Landmarks, YuNet};
use crate::group::Clip;

/// The ONNX Runtime library's file name on this platform.
pub fn runtime_library_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "libonnxruntime.dylib"
    } else {
        "libonnxruntime.so"
    }
}

/// Where the ONNX Runtime library is looked for, in order: `ORT_DYLIB_PATH` (read through
/// `env_var`), the models folder's `onnxruntime/`, and next to the executable.
pub fn runtime_candidates(
    env_var: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    models_dir: &Path,
    exe_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let name = runtime_library_name();
    let mut out = Vec::new();
    if let Some(path) = env_var("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(path));
    }
    out.push(models_dir.join("onnxruntime").join(name));
    if let Some(dir) = exe_dir {
        out.push(dir.join(name));
    }
    out
}

/// Whether the face and eye checks can run, checked in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FacesAvailability {
    /// Every face model is installed and verified, and the runtime and sessions loaded.
    Ready,
    /// A model of the `faces` group is not installed.
    ModelsMissing,
    /// A model of the `faces` group does not match its checksum (or does not load).
    ModelDamaged {
        /// The model's id.
        id: String,
    },
    /// No candidate ONNX Runtime library loads.
    RuntimeMissing,
}

impl FacesAvailability {
    /// The `reason` code of an unchecked frame; `None` when ready.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            FacesAvailability::Ready => None,
            FacesAvailability::ModelsMissing => Some("models_missing"),
            FacesAvailability::ModelDamaged { .. } => Some("model_damaged"),
            FacesAvailability::RuntimeMissing => Some("runtime_missing"),
        }
    }

    /// The one line a person reads when the checks are off; `None` when ready.
    pub fn message(&self) -> Option<String> {
        match self {
            FacesAvailability::Ready => None,
            FacesAvailability::ModelsMissing => Some(
                "Face and eye checks are off: the face models are not installed. Download them \
                 with `keepers models download`."
                    .to_string(),
            ),
            FacesAvailability::ModelDamaged { id } => {
                Some(ModelError::Damaged { id: id.clone() }.to_string())
            }
            FacesAvailability::RuntimeMissing => Some(
                "Face and eye checks are off: the ONNX Runtime library was not found. Put it in \
                 the models folder or next to Keepers."
                    .to_string(),
            ),
        }
    }
}

/// Whether grouping can use the similarity model, checked in this order. Only `Ready` groups by
/// CLIP similarity; anything else groups by hash only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimilarityAvailability {
    /// The model is installed and verified, and the runtime and its session loaded.
    Ready,
    /// No `similarity` row for image embeddings, or its file is not installed.
    ModelMissing,
    /// The model file does not match its checksum, or does not load.
    ModelDamaged {
        /// The model's id.
        id: String,
    },
    /// No candidate ONNX Runtime library loads.
    RuntimeMissing,
}

impl SimilarityAvailability {
    /// The reason code when grouping is limited to hashes; `None` when ready.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            SimilarityAvailability::Ready => None,
            SimilarityAvailability::ModelMissing => Some("model_missing"),
            SimilarityAvailability::ModelDamaged { .. } => Some("model_damaged"),
            SimilarityAvailability::RuntimeMissing => Some("runtime_missing"),
        }
    }

    /// The one line a person reads when grouping is limited to hashes; `None` when ready.
    pub fn message(&self) -> Option<String> {
        match self {
            SimilarityAvailability::Ready => None,
            SimilarityAvailability::ModelMissing => Some(
                "Grouping by similarity is limited: the similarity model is not installed. \
                 Download it with `keepers models download --group similarity` for better groups."
                    .to_string(),
            ),
            SimilarityAvailability::ModelDamaged { id } => Some(format!(
                "Grouping by similarity is limited: model {id} is damaged (checksum mismatch). \
                 Download it again with `keepers models download --group similarity`."
            )),
            SimilarityAvailability::RuntimeMissing => Some(
                "Grouping by similarity is limited: the ONNX Runtime library was not found. Put \
                 it in the models folder or next to Keepers."
                    .to_string(),
            ),
        }
    }
}

/// The library that loaded in this process, and its environment (`None` when the library
/// loaded but no environment could be made: then nothing else can be loaded either).
struct LoadedRuntime {
    path: PathBuf,
    env: Option<Environment>,
}

static RUNTIME: Mutex<Option<LoadedRuntime>> = Mutex::new(None);

/// The key a candidate is compared by: its absolute form.
fn runtime_key(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The environment of the first candidate that is an existing file and loads. A file that
/// exists but does not load counts as missing, and so does a candidate other than the library
/// this process already loaded (ONNX Runtime cannot be loaded twice).
fn runtime_environment(candidates: &[PathBuf]) -> Option<Environment> {
    let mut slot = RUNTIME.lock().unwrap_or_else(PoisonError::into_inner);
    for candidate in candidates.iter().filter(|c| c.is_file()) {
        let key = runtime_key(candidate);
        if let Some(loaded) = slot.as_ref() {
            if loaded.path == key {
                return loaded.env.clone();
            }
            continue;
        }
        let Ok(builder) = ort::init_from(&key) else {
            continue;
        };
        // ONNX Runtime's own log goes nowhere: its lines can name files, and stderr belongs to
        // the command. Telemetry is off: Keepers sends nothing anywhere unasked.
        let discard: ort::logging::LoggerFunction = Arc::new(|_, _, _, _, _| {});
        let env = builder
            .with_name("keepers")
            .with_telemetry(false)
            .with_logger(discard)
            .build()
            .ok();
        *slot = Some(LoadedRuntime {
            path: key,
            env: env.clone(),
        });
        return env;
    }
    None
}

/// Sessions of one model file: one is made when the pool is opened (proving the file loads) and
/// more as frames run in parallel; each is used by one frame at a time.
pub(crate) struct SessionPool {
    env: Environment,
    path: PathBuf,
    idle: Mutex<Vec<Session>>,
}

fn new_session(env: &Environment, path: &Path) -> Result<Session, String> {
    let mut builder = Session::builder(env)
        .and_then(|b| Ok(b.with_intra_threads(1)?))
        .and_then(|b| Ok(b.with_inter_threads(1)?))
        .and_then(|b| Ok(b.with_log_level(LogLevel::Fatal)?))
        .map_err(|e| e.to_string())?;
    builder.commit_from_file(path).map_err(|e| e.to_string())
}

impl SessionPool {
    fn open(env: &Environment, path: &Path) -> Result<SessionPool, String> {
        let first = new_session(env, path)?;
        Ok(SessionPool {
            env: env.clone(),
            path: path.to_path_buf(),
            idle: Mutex::new(vec![first]),
        })
    }

    /// Runs `job` on an idle session, making one when all are busy.
    pub(crate) fn with<R>(
        &self,
        job: impl FnOnce(&mut Session) -> Result<R, String>,
    ) -> Result<R, String> {
        let taken = self
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let mut session = match taken {
            Some(session) => session,
            None => new_session(&self.env, &self.path)?,
        };
        let result = job(&mut session);
        self.idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(session);
        result
    }
}

/// The two face models, loaded.
pub(crate) struct FaceSessions {
    pub yunet: YuNet,
    pub landmarks: Landmarks,
}

/// The models folder, the registry and the runtime candidates; sessions are made on first use.
pub struct Models {
    registry: Registry,
    dir: PathBuf,
    runtime_candidates: Vec<PathBuf>,
    sessions: OnceLock<FaceSessions>,
    clip: OnceLock<Clip>,
}

/// The key an embedding is stored under: `<id>@<first 16 hex digits of the registry sha256>`, so
/// another export of the model under the same id never reuses a stored vector.
pub(crate) fn embedding_model_key(entry: &ModelEntry) -> String {
    let short: String = entry.sha256.chars().take(16).collect();
    format!("{}@{short}", entry.id)
}

impl Models {
    /// The compiled-in registry over `models_dir`. Nothing is read until asked.
    pub fn open(models_dir: &Path, runtime_candidates: &[PathBuf]) -> Models {
        Models::open_with(Registry::builtin(), models_dir, runtime_candidates)
    }

    /// Another registry (tests) over `models_dir`.
    pub fn open_with(
        registry: Registry,
        models_dir: &Path,
        runtime_candidates: &[PathBuf],
    ) -> Models {
        Models {
            registry,
            dir: models_dir.to_path_buf(),
            runtime_candidates: runtime_candidates.to_vec(),
            sessions: OnceLock::new(),
            clip: OnceLock::new(),
        }
    }

    /// The registry in use.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The models folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Checks, in this order: every `faces` model is installed; each matches its checksum (a
    /// file whose size or modification time changed since its last verification is hashed
    /// again); a runtime candidate loads; the sessions load. Only `Ready` lets faces run.
    pub fn faces_availability(&self) -> FacesAvailability {
        let faces = self.registry.group(Group::Faces);
        if faces.is_empty() || faces.iter().any(|e| !model_path(&self.dir, e).is_file()) {
            return FacesAvailability::ModelsMissing;
        }
        for entry in &faces {
            if ensure_verified(entry, &self.dir).is_err() {
                return FacesAvailability::ModelDamaged {
                    id: entry.id.clone(),
                };
            }
        }
        let Some(env) = runtime_environment(&self.runtime_candidates) else {
            return FacesAvailability::RuntimeMissing;
        };
        if self.sessions.get().is_some() {
            return FacesAvailability::Ready;
        }
        let find = |task: Task| faces.iter().find(|e| e.task == task).copied();
        let (Some(detector), Some(marker)) = (find(Task::FaceDetection), find(Task::FaceLandmarks))
        else {
            return FacesAvailability::ModelsMissing;
        };
        let damaged = |id: &str| FacesAvailability::ModelDamaged { id: id.to_string() };
        let yunet = match SessionPool::open(&env, &model_path(&self.dir, detector)) {
            Ok(pool) => YuNet::new(pool),
            Err(_) => return damaged(&detector.id),
        };
        let landmarks = match SessionPool::open(&env, &model_path(&self.dir, marker)) {
            Ok(pool) => Landmarks::new(pool),
            Err(_) => return damaged(&marker.id),
        };
        // Two threads may get here together; either set of sessions is as good.
        let _ = self.sessions.set(FaceSessions { yunet, landmarks });
        FacesAvailability::Ready
    }

    /// The loaded sessions, once [`Models::faces_availability`] has said `Ready`.
    pub(crate) fn face_sessions(&self) -> Option<&FaceSessions> {
        self.sessions.get()
    }

    /// The face detector, once [`Models::faces_availability`] has said `Ready`.
    pub fn yunet(&self) -> Option<&YuNet> {
        self.sessions.get().map(|s| &s.yunet)
    }

    /// The registry's `similarity` row for image embeddings, if it has one.
    pub(crate) fn similarity_entry(&self) -> Option<&ModelEntry> {
        self.registry
            .models
            .iter()
            .find(|e| e.group == Group::Similarity && e.task == Task::ImageEmbedding)
    }

    /// Checks, in this order: the similarity model is installed; it matches its checksum (hashed
    /// again when its size or modification time changed since its last verification); a runtime
    /// candidate loads; its session loads. The face models are not needed. Only `Ready` lets
    /// grouping use CLIP similarity.
    pub fn similarity_availability(&self) -> SimilarityAvailability {
        let Some(entry) = self.similarity_entry() else {
            return SimilarityAvailability::ModelMissing;
        };
        let path = model_path(&self.dir, entry);
        if !path.is_file() {
            return SimilarityAvailability::ModelMissing;
        }
        let damaged = || SimilarityAvailability::ModelDamaged {
            id: entry.id.clone(),
        };
        if ensure_verified(entry, &self.dir).is_err() {
            return damaged();
        }
        let Some(env) = runtime_environment(&self.runtime_candidates) else {
            return SimilarityAvailability::RuntimeMissing;
        };
        if self.clip.get().is_some() {
            return SimilarityAvailability::Ready;
        }
        match SessionPool::open(&env, &path) {
            Ok(pool) => {
                // Two threads may get here together; either session is as good.
                let _ = self.clip.set(Clip::new(pool));
                SimilarityAvailability::Ready
            }
            Err(_) => damaged(),
        }
    }

    /// The similarity model's sessions, once [`Models::similarity_availability`] has said `Ready`.
    pub fn clip(&self) -> Option<&Clip> {
        self.clip.get()
    }
}

impl std::fmt::Debug for Models {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Models")
            .field("dir", &self.dir)
            .field("runtime_candidates", &self.runtime_candidates)
            .field("loaded", &self.sessions.get().is_some())
            .field("clip_loaded", &self.clip.get().is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelEntry, ModelInput, verify};
    use sha2::{Digest, Sha256};
    use std::fs;

    fn entry(id: &str, task: Task, bytes: &[u8]) -> ModelEntry {
        ModelEntry {
            id: id.into(),
            task,
            file: "model.onnx".into(),
            url: "http://127.0.0.1:9/model.onnx".into(),
            sha256: Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            size_bytes: bytes.len() as u64,
            licence: "MIT".into(),
            source: "test".into(),
            group: Group::Faces,
            input: ModelInput::default(),
        }
    }

    /// Two face rows whose files hold `bytes`, written into `dir` when `install` says so.
    /// Rewrites a model file as an edit would. An edit moves the modification time, which is what
    /// sends a verified file back to hashing; a rewrite within one tick of a coarse file-system
    /// clock may not, so the time is moved on explicitly.
    fn edit(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        let later =
            fs::metadata(path).unwrap().modified().unwrap() + std::time::Duration::from_secs(2);
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }

    fn fake(dir: &Path, install: bool) -> Registry {
        let detector = entry("detector", Task::FaceDetection, b"not a real detector");
        let marker = entry("marker", Task::FaceLandmarks, b"not a real landmark model");
        if install {
            for (e, bytes) in [
                (&detector, &b"not a real detector"[..]),
                (&marker, b"not a real landmark model"),
            ] {
                fs::create_dir_all(dir.join(&e.id)).unwrap();
                fs::write(model_path(dir, e), bytes).unwrap();
            }
        }
        Registry {
            models: vec![detector, marker],
            runtimes: Vec::new(),
        }
    }

    #[test]
    fn the_library_name_follows_the_platform() {
        let name = runtime_library_name();
        if cfg!(windows) {
            assert_eq!(name, "onnxruntime.dll");
        } else if cfg!(target_os = "macos") {
            assert_eq!(name, "libonnxruntime.dylib");
        } else {
            assert_eq!(name, "libonnxruntime.so");
        }
    }

    #[test]
    fn availability_is_checked_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let models = Models::open_with(fake(dir.path(), false), dir.path(), &[]);
        assert_eq!(
            models.faces_availability(),
            FacesAvailability::ModelsMissing
        );
        let builtin = Models::open(dir.path(), &[]);
        assert_eq!(
            builtin.faces_availability(),
            FacesAvailability::ModelsMissing
        );
        assert_eq!(builtin.registry().models.len(), 3);
        assert_eq!(builtin.dir(), dir.path());

        let registry = fake(dir.path(), true);
        // A file that exists but is no library counts as missing, and so does no candidate.
        let junk = dir.path().join(runtime_library_name());
        fs::write(&junk, b"no library").unwrap();
        let missing = dir.path().join("absent").join(runtime_library_name());
        for candidates in [vec![], vec![missing.clone()], vec![missing, junk]] {
            let models = Models::open_with(registry.clone(), dir.path(), &candidates);
            assert_eq!(
                models.faces_availability(),
                FacesAvailability::RuntimeMissing
            );
            assert!(models.yunet().is_none());
        }
        // The installed files were hashed and recorded on the way.
        verify(&registry.models[0], dir.path()).unwrap();

        let mut flipped = b"not a real landmark model".to_vec();
        flipped[3] ^= 0x01;
        edit(&model_path(dir.path(), &registry.models[1]), &flipped);
        let models = Models::open_with(registry, dir.path(), &[]);
        assert_eq!(
            models.faces_availability(),
            FacesAvailability::ModelDamaged {
                id: "marker".into()
            }
        );
    }

    #[test]
    fn similarity_availability_is_checked_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"not a real image encoder";
        let mut clip = entry("encoder", Task::ImageEmbedding, bytes);
        clip.group = Group::Similarity;
        let registry = Registry {
            models: vec![clip.clone()],
            runtimes: Vec::new(),
        };
        // No row at all, a face row only, and a row whose file is absent: missing.
        let none = Models::open_with(fake(dir.path(), false), dir.path(), &[]);
        assert_eq!(
            none.similarity_availability(),
            SimilarityAvailability::ModelMissing
        );
        let models = Models::open_with(registry.clone(), dir.path(), &[]);
        assert_eq!(
            models.similarity_availability(),
            SimilarityAvailability::ModelMissing
        );
        assert_eq!(
            Models::open(dir.path(), &[]).similarity_availability(),
            SimilarityAvailability::ModelMissing
        );

        // Installed and matching, but no runtime loads. The face models are not needed.
        fs::create_dir_all(dir.path().join("encoder")).unwrap();
        fs::write(model_path(dir.path(), &clip), bytes).unwrap();
        let junk = dir.path().join(runtime_library_name());
        fs::write(&junk, b"no library").unwrap();
        let models = Models::open_with(registry.clone(), dir.path(), &[junk]);
        assert_eq!(
            models.similarity_availability(),
            SimilarityAvailability::RuntimeMissing
        );
        assert!(models.clip().is_none());

        // A flipped byte: damaged, before the runtime is looked at.
        let mut flipped = bytes.to_vec();
        flipped[0] ^= 0x01;
        edit(&model_path(dir.path(), &clip), &flipped);
        let models = Models::open_with(registry, dir.path(), &[]);
        assert_eq!(
            models.similarity_availability(),
            SimilarityAvailability::ModelDamaged {
                id: "encoder".into()
            }
        );
        assert_eq!(
            embedding_model_key(&clip),
            format!("encoder@{}", &clip.sha256[..16])
        );
    }

    #[test]
    fn similarity_reasons_and_messages_follow_the_spec() {
        assert_eq!(SimilarityAvailability::Ready.reason(), None);
        assert_eq!(SimilarityAvailability::Ready.message(), None);
        assert_eq!(
            SimilarityAvailability::ModelMissing.reason(),
            Some("model_missing")
        );
        assert_eq!(
            SimilarityAvailability::ModelMissing.message().unwrap(),
            "Grouping by similarity is limited: the similarity model is not installed. Download it with `keepers models download --group similarity` for better groups."
        );
        let damaged = SimilarityAvailability::ModelDamaged {
            id: "clip-vit-b32".into(),
        };
        assert_eq!(damaged.reason(), Some("model_damaged"));
        assert_eq!(
            damaged.message().unwrap(),
            "Grouping by similarity is limited: model clip-vit-b32 is damaged (checksum mismatch). Download it again with `keepers models download --group similarity`."
        );
        assert_eq!(
            SimilarityAvailability::RuntimeMissing.reason(),
            Some("runtime_missing")
        );
        assert_eq!(
            SimilarityAvailability::RuntimeMissing.message().unwrap(),
            "Grouping by similarity is limited: the ONNX Runtime library was not found. Put it in the models folder or next to Keepers."
        );
    }

    #[test]
    fn the_builtin_similarity_row_is_clip() {
        let models = Models::open(Path::new("nowhere"), &[]);
        let entry = models.similarity_entry().unwrap();
        assert_eq!(entry.id, "clip-vit-b32");
        assert_eq!(entry.file, "model.onnx");
        assert_eq!(embedding_model_key(entry), "clip-vit-b32@c68d3d9a200ddd2a");
    }

    #[test]
    fn reasons_and_messages_follow_the_spec() {
        assert_eq!(FacesAvailability::Ready.reason(), None);
        assert_eq!(FacesAvailability::Ready.message(), None);
        assert_eq!(
            FacesAvailability::ModelsMissing.message().unwrap(),
            "Face and eye checks are off: the face models are not installed. Download them with `keepers models download`."
        );
        let damaged = FacesAvailability::ModelDamaged { id: "x".into() };
        assert_eq!(damaged.reason(), Some("model_damaged"));
        assert_eq!(
            damaged.message().unwrap(),
            "Model x is damaged (checksum mismatch). Download it again in Settings > Models."
        );
        assert_eq!(
            FacesAvailability::RuntimeMissing.reason(),
            Some("runtime_missing")
        );
        assert_eq!(
            FacesAvailability::RuntimeMissing.message().unwrap(),
            "Face and eye checks are off: the ONNX Runtime library was not found. Put it in the models folder or next to Keepers."
        );
        assert_eq!(
            FacesAvailability::ModelsMissing.reason(),
            Some("models_missing")
        );
    }
}
