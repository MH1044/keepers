//! The model registry (`registry/models.toml`, `docs/ARCHITECTURE.md` §4): every model file and
//! every ONNX Runtime library Keepers may download, each pinned to a URL, a SHA-256 and a size.
//! The registry is compiled in, so the app never asks the network what to fetch.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The compiled-in registry text.
const BUILTIN: &str = include_str!("../../registry/models.toml");

/// The only registry format this version reads.
const SCHEMA: i64 = 1;

/// What a model is for. Serialised in snake_case (`face_detection`, …).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Task {
    /// Finds faces: YuNet.
    FaceDetection,
    /// Places points on a face: MediaPipe Face Mesh.
    FaceLandmarks,
    /// Describes a whole image as a vector, for similarity (module 04).
    ImageEmbedding,
}

/// Which download a model belongs to. Rows say `faces` or `similarity`; `All` only selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// Needed for the face and eye checks.
    Faces,
    /// Optional: near-duplicate grouping by content (module 04).
    Similarity,
    /// Every row (a selector, never a row's group).
    All,
}

/// How a model wants its input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInput {
    /// `NCHW` or `NHWC`.
    #[serde(default)]
    pub layout: String,
    /// `RGB` or `BGR`.
    #[serde(default)]
    pub colour: String,
    /// Whether the height and width may vary.
    #[serde(default)]
    pub dynamic: bool,
}

/// One `[[model]]` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    /// The folder name under the models folder, for example `yunet-2026may`.
    pub id: String,
    /// What the model does.
    pub task: Task,
    /// The file name inside `<models>/<id>/`.
    pub file: String,
    /// Where it is downloaded from, pinned to a commit or a release file.
    pub url: String,
    /// SHA-256 of the file, lowercase hex.
    pub sha256: String,
    /// Size of the file in bytes.
    pub size_bytes: u64,
    /// SPDX licence of the weights.
    #[serde(default)]
    pub licence: String,
    /// Who published it.
    #[serde(default)]
    pub source: String,
    /// Which download it belongs to.
    pub group: Group,
    /// How it wants its input.
    #[serde(default)]
    pub input: ModelInput,
}

/// One `[[runtime]]` row: an ONNX Runtime library inside a published archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeEntry {
    /// `windows-x86_64`, `linux-x86_64`, …
    pub platform: String,
    /// The archive (a Python wheel, which is a zip file).
    pub url: String,
    /// SHA-256 of the archive, lowercase hex.
    pub sha256: String,
    /// Size of the archive in bytes.
    pub size_bytes: u64,
    /// The library's path inside the archive.
    pub member: String,
    /// The name it is saved under in `<models>/onnxruntime/`.
    pub file: String,
    /// SPDX licence of the runtime.
    #[serde(default)]
    pub licence: String,
    /// Who published it.
    #[serde(default)]
    pub source: String,
}

/// The parsed registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    /// The `[[model]]` rows, in file order.
    pub models: Vec<ModelEntry>,
    /// The `[[runtime]]` rows, in file order.
    pub runtimes: Vec<RuntimeEntry>,
}

/// Why a registry text was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// Not TOML, or a row lacks a field or has a value of the wrong kind.
    Syntax(String),
    /// A `schema` other than 1 (or none).
    UnsupportedSchema(Option<i64>),
    /// A row's value cannot be used, for example a file name with a path in it.
    Invalid(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Syntax(e) => write!(f, "the model registry is not valid: {e}"),
            RegistryError::UnsupportedSchema(Some(v)) => {
                write!(
                    f,
                    "the model registry has schema {v}; this version reads schema 1"
                )
            }
            RegistryError::UnsupportedSchema(None) => {
                f.write_str("the model registry has no schema; this version reads schema 1")
            }
            RegistryError::Invalid(e) => write!(f, "the model registry is not valid: {e}"),
        }
    }
}

impl std::error::Error for RegistryError {}

#[derive(Deserialize)]
struct RawRegistry {
    #[serde(default)]
    model: Vec<ModelEntry>,
    #[serde(default)]
    runtime: Vec<RuntimeEntry>,
}

#[derive(Deserialize)]
struct SchemaOnly {
    schema: Option<i64>,
}

/// A name that is safe to join to a folder: one plain component. Downloads write to
/// `<models>/<id>/<file>`, so a row must never reach outside the models folder.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

/// 64 hex digits, returned in lowercase.
fn normalised_sha256(value: &str) -> Option<String> {
    (value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

impl Registry {
    /// The compiled-in registry.
    pub fn builtin() -> Registry {
        Registry::parse(BUILTIN).expect("the compiled-in model registry parses")
    }

    /// Parses a registry text. Only `schema = 1` is read. Ids must be unique, ids and file names
    /// plain names (no path), and checksums 64 hex digits (kept in lowercase).
    pub fn parse(text: &str) -> Result<Registry, RegistryError> {
        // The schema is checked first, so a newer registry says so rather than failing on a
        // field this version does not know.
        let schema: SchemaOnly =
            toml::from_str(text).map_err(|e| RegistryError::Syntax(e.message().to_string()))?;
        if schema.schema != Some(SCHEMA) {
            return Err(RegistryError::UnsupportedSchema(schema.schema));
        }
        let raw: RawRegistry =
            toml::from_str(text).map_err(|e| RegistryError::Syntax(e.message().to_string()))?;
        let mut models = raw.model;
        for entry in &mut models {
            if !is_plain_name(&entry.id) {
                return Err(RegistryError::Invalid(format!(
                    "model id {:?} is not a plain name",
                    entry.id
                )));
            }
            if !is_plain_name(&entry.file) {
                return Err(RegistryError::Invalid(format!(
                    "the file of {} is not a plain name",
                    entry.id
                )));
            }
            if entry.group == Group::All {
                return Err(RegistryError::Invalid(format!(
                    "{} has group \"all\", which only selects",
                    entry.id
                )));
            }
            entry.sha256 = normalised_sha256(&entry.sha256).ok_or_else(|| {
                RegistryError::Invalid(format!("the sha256 of {} is not 64 hex digits", entry.id))
            })?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &models {
            if !seen.insert(entry.id.clone()) {
                return Err(RegistryError::Invalid(format!(
                    "model id {} appears twice",
                    entry.id
                )));
            }
        }
        let mut runtimes = raw.runtime;
        for runtime in &mut runtimes {
            if !is_plain_name(&runtime.file) {
                return Err(RegistryError::Invalid(format!(
                    "the runtime file of {} is not a plain name",
                    runtime.platform
                )));
            }
            runtime.sha256 = normalised_sha256(&runtime.sha256).ok_or_else(|| {
                RegistryError::Invalid(format!(
                    "the sha256 of the {} runtime is not 64 hex digits",
                    runtime.platform
                ))
            })?;
        }
        Ok(Registry { models, runtimes })
    }

    /// The row with this id.
    pub fn entry(&self, id: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|m| m.id == id)
    }

    /// The rows of a group, in registry order; `Group::All` gives every row.
    pub fn group(&self, group: Group) -> Vec<&ModelEntry> {
        self.models
            .iter()
            .filter(|m| group == Group::All || m.group == group)
            .collect()
    }

    /// The runtime row of a platform (`windows-x86_64`, …).
    pub fn runtime(&self, platform: &str) -> Option<&RuntimeEntry> {
        self.runtimes.iter().find(|r| r.platform == platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_ROW: &str = r#"
schema = 1
[[model]]
id = "tiny"
task = "face_detection"
file = "tiny.onnx"
url = "http://127.0.0.1:1/tiny.onnx"
sha256 = "ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
size_bytes = 4
group = "faces"
"#;

    #[test]
    fn the_builtin_registry_has_the_planned_rows() {
        let r = Registry::builtin();
        let ids: Vec<&str> = r.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["yunet-2026may", "facemesh-v2", "clip-vit-b32"]);
        let yunet = r.entry("yunet-2026may").unwrap();
        assert_eq!(yunet.task, Task::FaceDetection);
        assert_eq!(yunet.size_bytes, 229_738);
        assert_eq!(yunet.licence, "MIT");
        assert_eq!(yunet.input.layout, "NCHW");
        assert_eq!(yunet.input.colour, "BGR");
        assert!(yunet.input.dynamic);
        assert_eq!(r.entry("facemesh-v2").unwrap().licence, "Apache-2.0");
        assert_eq!(r.entry("clip-vit-b32").unwrap().group, Group::Similarity);
        assert!(r.entry("nope").is_none());
        let faces: Vec<&str> = r
            .group(Group::Faces)
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(faces, ["yunet-2026may", "facemesh-v2"]);
        assert_eq!(r.group(Group::Similarity).len(), 1);
        assert_eq!(r.group(Group::All).len(), 3);
        for m in &r.models {
            assert!(m.url.starts_with("https://"), "{}", m.url);
            assert_eq!(m.sha256.len(), 64);
            assert!(
                m.sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            );
        }
        let platforms: Vec<&str> = r.runtimes.iter().map(|x| x.platform.as_str()).collect();
        assert_eq!(platforms, ["windows-x86_64", "linux-x86_64"]);
        assert_eq!(r.runtime("windows-x86_64").unwrap().file, "onnxruntime.dll");
        assert!(r.runtime("plan9-mips").is_none());
    }

    #[test]
    fn a_minimal_row_parses_with_defaults_and_a_lowercase_checksum() {
        let r = Registry::parse(ONE_ROW).unwrap();
        assert_eq!(r.models.len(), 1);
        assert!(r.runtimes.is_empty());
        let m = &r.models[0];
        assert_eq!(
            m.sha256,
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        );
        assert_eq!(m.input, ModelInput::default());
        assert_eq!(m.licence, "");
    }

    #[test]
    fn other_schemas_and_bad_rows_are_refused() {
        assert_eq!(
            Registry::parse("schema = 2\n"),
            Err(RegistryError::UnsupportedSchema(Some(2)))
        );
        assert_eq!(
            Registry::parse("[[model]]\n"),
            Err(RegistryError::UnsupportedSchema(None))
        );
        assert_eq!(
            Registry::parse("schema = 2\n").unwrap_err().to_string(),
            "the model registry has schema 2; this version reads schema 1"
        );
        assert!(matches!(
            Registry::parse("schema = "),
            Err(RegistryError::Syntax(_))
        ));
        assert!(matches!(
            Registry::parse(&ONE_ROW.replace("size_bytes = 4\n", "")),
            Err(RegistryError::Syntax(_))
        ));
        for (from, to) in [
            ("file = \"tiny.onnx\"", "file = \"../tiny.onnx\""),
            ("file = \"tiny.onnx\"", "file = \"sub/tiny.onnx\""),
            ("id = \"tiny\"", "id = \"..\""),
            ("id = \"tiny\"", "id = 'a\\b'"),
            ("id = \"tiny\"", "id = \"a\\tb\""),
            ("group = \"faces\"", "group = \"all\""),
            ("sha256 = \"ABCDEF", "sha256 = \"ABCDEX"),
        ] {
            let text = ONE_ROW.replace(from, to);
            assert!(
                matches!(Registry::parse(&text), Err(RegistryError::Invalid(_))),
                "{to}"
            );
        }
        let twice = format!("{ONE_ROW}{}", ONE_ROW.replace("schema = 1", ""));
        assert!(matches!(
            Registry::parse(&twice),
            Err(RegistryError::Invalid(_))
        ));
    }

    #[test]
    fn tasks_and_groups_serialise_in_snake_case() {
        assert_eq!(
            serde_json::to_value(Task::FaceDetection).unwrap(),
            "face_detection"
        );
        assert_eq!(
            serde_json::to_value(Task::ImageEmbedding).unwrap(),
            "image_embedding"
        );
        assert_eq!(
            serde_json::to_value(Group::Similarity).unwrap(),
            "similarity"
        );
    }
}
