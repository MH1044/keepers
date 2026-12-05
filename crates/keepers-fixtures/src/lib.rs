//! The fixture generator's building blocks, shared by the `keepers-fixtures` binary and by code
//! tests that build scenes in memory with exactly the generator's own maths.

pub mod blur;
pub mod blur_ladder;
pub mod bursts;
pub mod containers;
pub mod dof;
pub mod exif_sets;
pub mod exif_writer;
pub mod export_set;
pub mod exposure_sets;
pub mod long_burst;
pub mod motion;
pub mod pairs;
pub mod scene;
pub mod tiff_writer;
pub mod truth;
pub mod wedding_mini;

use std::io::{self, Cursor};

use image::RgbImage;
use image::codecs::jpeg::JpegEncoder;

/// Width of the base scene every scene-based set starts from.
pub const SCENE_WIDTH: u32 = 1536;
/// Height of the base scene every scene-based set starts from.
pub const SCENE_HEIGHT: u32 = 1024;
/// The JPEG quality of every generated JPEG that is not a container preview.
pub const JPEG_QUALITY: u8 = 95;

/// Encodes an image as a baseline JPEG at [`JPEG_QUALITY`] with the `image` encoder.
pub fn encode_jpeg(img: &RgbImage) -> io::Result<Vec<u8>> {
    let mut buffer = Cursor::new(Vec::new());
    let mut encoder = JpegEncoder::new_with_quality(&mut buffer, JPEG_QUALITY);
    encoder.encode_image(img).map_err(io::Error::other)?;
    Ok(buffer.into_inner())
}
