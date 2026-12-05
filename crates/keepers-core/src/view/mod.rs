//! The window's view of Keepers (`docs/modules/06-culling-ui.md`): an open shoot with its pages,
//! filters, collapsed groups, details and decisions; the recent shoots; the images served to the
//! window; the models and the application settings; and the error object every command
//! returns. The desktop host only marshals these: it holds the open shoots, runs the long ones
//! on worker threads and forwards progress, and decides nothing.

mod error;
mod export;
mod images;
mod library;
mod page;
mod shoot;
mod types;

use std::path::PathBuf;

use crate::env::Env;
use crate::paths::DataDir;

pub use error::{ApiError, JOB_RUNNING_MESSAGE, NOT_READY_MESSAGE};
pub use export::{
    ExportConflict, ExportFileError, ExportReport, ExportSkip, ExportSummary, PlanDocument,
    RejectAs, Selection, SidecarPlace, Target, UndoReport, check_export_options,
};
pub use images::{FACE_CROP_SIZE, FrameImages, Image, ImageError, ImageKind, ImageRequest, is_id};
pub use library::{
    check_model_ids, download_models, forget_shoot, models_status, recent_shoots, settings_get,
    settings_set,
};
pub use page::MAX_PAGE_ROWS;
pub use shoot::{
    Analysis, OpenShoot, absolute_folder, analyse, check_cull_settings, open_folder, recull,
};
pub use types::{
    AppInfo, AutoView, ChangedFrame, CullUpdate, DecisionChange, Exif, FaceBox, FileProblem,
    Filter, FrameDetail, FrameRow, FramesPage, GroupDetail, JobDone, JobStarted, ProgressEvent,
    RecentShoot, ShootOpened, ShootStatus,
};

pub use crate::export::ExportOptions;
pub use crate::ingest::Matched;
pub use crate::journal::{FrameDecision, Label, Source};
pub use crate::models::ModelStatus;
pub use crate::rank::{Components, CullSettings, CullSummary, Flag, Reason};
pub use crate::settings::Settings;

/// Where an open shoot keeps and finds its state, and how it runs the pipeline.
#[derive(Clone, Debug)]
pub struct ViewConfig {
    /// The data and cache roots.
    pub data: DataDir,
    /// The models folder.
    pub models_dir: PathBuf,
    /// Where the ONNX Runtime library is looked for.
    pub runtime_candidates: Vec<PathBuf>,
    /// The clock and the reader of originals.
    pub env: Env,
    /// Worker threads (0: one per logical CPU).
    pub threads: usize,
}

#[cfg(test)]
mod tests;
