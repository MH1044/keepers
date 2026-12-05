//! Models (`docs/modules/03-faces-and-eyes.md`): the compiled-in registry, downloads verified by
//! SHA-256, and the ONNX Runtime sessions the face checks and grouping by similarity run on.
//!
//! Nothing downloads without a command, and a model is used only after its checksum matched the
//! registry. Without the face models (or the runtime) everything else still works and faces are
//! reported as not checked; without the similarity model grouping uses hashes only.

mod download;
mod registry;
mod session;

use std::fmt;
use std::io;

use serde::Serialize;

pub use download::{
    HttpError, HttpGet, HttpResponse, ModelStatus, UreqHttp, download, download_ids, status, verify,
};
pub use registry::{Group, ModelEntry, ModelInput, Registry, RegistryError, RuntimeEntry, Task};
pub use session::{
    FacesAvailability, Models, SimilarityAvailability, runtime_candidates, runtime_library_name,
};

pub(crate) use session::{FaceSessions, SessionPool, embedding_model_key};

/// The schema name of the models document.
pub const MODELS_SCHEMA: &str = "keepers.models/1";

/// The `keepers.models/1` document: `{"schema","models":[…]}`, every registry row in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModelsDocument {
    /// Always [`MODELS_SCHEMA`].
    pub schema: &'static str,
    /// Every row's state.
    pub models: Vec<ModelStatus>,
}

impl ModelsDocument {
    /// The document of every row of `registry` in `dir`, without hashing anything.
    pub fn of(registry: &Registry, dir: &std::path::Path) -> ModelsDocument {
        ModelsDocument {
            schema: MODELS_SCHEMA,
            models: status(registry, dir),
        }
    }
}

/// Why a download or a verification failed.
#[derive(Debug)]
pub enum ModelError {
    /// There is no connection.
    Offline,
    /// The downloaded bytes did not match the registry; they were deleted.
    ChecksumMismatch {
        /// The model's id.
        id: String,
    },
    /// An installed file does not match the registry.
    Damaged {
        /// The model's id.
        id: String,
    },
    /// The models folder could not be read or written, or the transfer failed otherwise.
    Io(io::Error),
    /// The server answered with a status other than 200, 206 or 416.
    Http {
        /// The model's id.
        id: String,
        /// The status code.
        code: u16,
    },
    /// The cancellation token was cancelled; a part file stays for a later resume.
    Cancelled,
}

impl ModelError {
    /// The stable code used in `keepers.error/1`.
    pub fn code(&self) -> &'static str {
        match self {
            ModelError::Offline => "offline",
            ModelError::ChecksumMismatch { .. } => "checksum_mismatch",
            ModelError::Damaged { .. } => "model_damaged",
            ModelError::Io(_) => "io",
            ModelError::Http { .. } => "http",
            ModelError::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModelError::Offline => f.write_str("Could not download models: no connection."),
            ModelError::ChecksumMismatch { id } => write!(
                f,
                "The download of {id} did not match its checksum and was deleted. Try again."
            ),
            ModelError::Damaged { id } => write!(
                f,
                "Model {id} is damaged (checksum mismatch). Download it again in Settings > Models."
            ),
            ModelError::Io(e) => write!(f, "The models folder could not be read or written: {e}"),
            ModelError::Http { id, code } => {
                write!(f, "Could not download {id}: the server answered {code}.")
            }
            ModelError::Cancelled => f.write_str("The download was cancelled."),
        }
    }
}

impl std::error::Error for ModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ModelError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ModelError {
    fn from(e: io::Error) -> Self {
        ModelError::Io(e)
    }
}
