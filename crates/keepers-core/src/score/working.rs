//! The working image of one frame: its preview decoded once (`ingest::working_image`: oriented,
//! long edge 1024 px), and its luma. Every scorer the frame needs reads these two buffers.

use image::RgbImage;

use super::luma::LumaF64;
use crate::cache::ShootCache;
use crate::ingest::{self, FrameId, PreviewError};

/// A frame's working image and its luma.
pub(crate) struct Working {
    pub rgb: RgbImage,
    pub luma: LumaF64,
}

impl Working {
    /// Decodes a frame's preview into its working image and luma. Nothing is stored.
    pub fn load(cache: &ShootCache, frame: &FrameId) -> Result<Working, PreviewError> {
        let rgb = ingest::working_image(cache, frame)?;
        let luma = LumaF64::from_rgb(&rgb);
        Ok(Working { rgb, luma })
    }
}
