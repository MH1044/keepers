//! The images the window shows, served through the `keepers` URI scheme: a frame's thumbnail
//! from the cache, its embedded preview as stored in the original, and a crop of one face.
//!
//! Requests name a shoot and a frame by their ids, which must be 32 lowercase hex digits (and a
//! face by its decimal number), so no request can name a path outside the cache. A frame is
//! served only when it belongs to an open shoot.

use std::fs;
use std::io;

use image::codecs::jpeg::JpegEncoder;

use crate::cache::ShootCache;
use crate::cache::faces::FaceRow;
use crate::env::Env;
use crate::faces::{self, crop_geometry, sample_crop};
use crate::ingest::{self, FrameId, PreviewError, ShootId};
use crate::paths::DataDir;

/// The side of a face crop, in pixels.
pub const FACE_CROP_SIZE: u32 = 512;
/// The JPEG quality of a face crop.
const FACE_CROP_QUALITY: u8 = 90;

/// Whether `text` is a shoot or frame id: exactly 32 lowercase hex digits.
pub fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What a `keepers://` request asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageKind {
    /// `thumb/<shoot>/<frame>`: the cached thumbnail.
    Thumb,
    /// `preview/<shoot>/<frame>`: the embedded preview, with its orientation.
    Preview,
    /// `face/<shoot>/<frame>/<n>`: a 512 px crop of face `n`.
    Face(u32),
}

/// A request of the `keepers` scheme, its ids checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRequest {
    pub kind: ImageKind,
    pub shoot_id: String,
    pub frame_id: String,
}

impl ImageRequest {
    /// Reads a request path (with or without its leading `/`). Anything but the three forms
    /// with well-formed ids is `None`.
    pub fn parse(path: &str) -> Option<ImageRequest> {
        let path = path.strip_prefix('/').unwrap_or(path);
        let parts: Vec<&str> = path.split('/').collect();
        let (kind, shoot, frame) = match parts.as_slice() {
            ["thumb", shoot, frame] => (ImageKind::Thumb, shoot, frame),
            ["preview", shoot, frame] => (ImageKind::Preview, shoot, frame),
            ["face", shoot, frame, n]
                if !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()) =>
            {
                (ImageKind::Face(n.parse().ok()?), shoot, frame)
            }
            _ => return None,
        };
        if !is_id(shoot) || !is_id(frame) {
            return None;
        }
        Some(ImageRequest {
            kind,
            shoot_id: shoot.to_string(),
            frame_id: frame.to_string(),
        })
    }
}

/// Why an image was not served.
#[derive(Debug)]
pub enum ImageError {
    /// No such thumbnail or face: the request names nothing that exists.
    NotFound,
    /// The thumbnail, the original or its preview could not be read; what went wrong.
    Unreadable(String),
}

/// Bytes to send: a JPEG, and for a preview the EXIF orientation to show it with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub jpeg: Vec<u8>,
    pub orientation: Option<u8>,
}

/// One frame of an open shoot, with what serving its images needs; taken from the shoot so the
/// files are read without holding it.
#[derive(Clone, Debug)]
pub struct FrameImages {
    pub(crate) data: DataDir,
    pub(crate) env: Env,
    pub(crate) shoot: ShootId,
    pub(crate) frame: FrameId,
    /// The frame's faces when they were checked.
    pub(crate) faces: Option<Vec<FaceRow>>,
}

impl FrameImages {
    /// Serves one kind of image of this frame.
    pub fn serve(&self, kind: &ImageKind) -> Result<Image, ImageError> {
        match kind {
            ImageKind::Thumb => self.thumb(),
            ImageKind::Preview => self.preview(),
            ImageKind::Face(n) => self.face(*n),
        }
    }

    /// The cache's thumbnail, byte for byte.
    fn thumb(&self) -> Result<Image, ImageError> {
        match fs::read(self.data.thumb_path(&self.shoot, &self.frame)) {
            Ok(jpeg) => Ok(Image {
                jpeg,
                orientation: None,
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(ImageError::NotFound),
            Err(e) => Err(ImageError::Unreadable(e.to_string())),
        }
    }

    fn preview_bytes(&self) -> Result<(Vec<u8>, u8), ImageError> {
        let cache = ShootCache::open(&self.data, &self.shoot, &self.env)
            .map_err(|e| ImageError::Unreadable(e.to_string()))?;
        match ingest::read_preview_bytes(&cache, &self.frame) {
            Ok((bytes, orientation)) => Ok((bytes, orientation.0)),
            Err(PreviewError::NotFound) => Err(ImageError::NotFound),
            Err(e) => Err(ImageError::Unreadable(e.to_string())),
        }
    }

    /// The embedded preview, as stored, and its orientation.
    fn preview(&self) -> Result<Image, ImageError> {
        let (jpeg, orientation) = self.preview_bytes()?;
        Ok(Image {
            jpeg,
            orientation: Some(orientation),
        })
    }

    /// Face `n` cut from the oriented preview: the square of the face check (1.5 × the box's
    /// longer side, centred on the box) sampled at 512 px. The eye line is not stored, so the
    /// crop is not turned.
    fn face(&self, n: u32) -> Result<Image, ImageError> {
        let row = self
            .faces
            .as_ref()
            .and_then(|rows| rows.iter().find(|r| r.n == n))
            .ok_or(ImageError::NotFound)?;
        let (bytes, orientation) = self.preview_bytes()?;
        let preview = ingest::decode_oriented(&bytes, orientation)
            .ok_or_else(|| ImageError::Unreadable(PreviewError::Decode.to_string()))?;
        let (width, height) = (f64::from(preview.width()), f64::from(preview.height()));
        let (x, y, w, h) = (row.x * width, row.y * height, row.w * width, row.h * height);
        let level_eyes = (y + h / 2.0, y + h / 2.0);
        let geometry = crop_geometry(&faces::FaceBox {
            x,
            y,
            w,
            h,
            score: row.det_score,
            right_eye: (x, level_eyes.0),
            left_eye: (x + w, level_eyes.1),
        });
        let crop = sample_crop(&preview, &geometry, FACE_CROP_SIZE);
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, FACE_CROP_QUALITY)
            .encode_image(&crop)
            .map_err(|e| ImageError::Unreadable(e.to_string()))?;
        Ok(Image {
            jpeg,
            orientation: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "0123456789abcdef0123456789abcdef";
    const F: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn ids_are_32_lowercase_hex_digits() {
        assert!(is_id(S));
        assert!(!is_id(&S.to_uppercase()));
        assert!(!is_id(&S[..31]));
        assert!(!is_id(&format!("{S}0")));
        assert!(!is_id("../../../../../../../../etc/pass"));
        assert!(!is_id("0123456789abcdef0123456789abcdeg"));
    }

    #[test]
    fn requests_parse_only_the_three_forms() {
        assert_eq!(
            ImageRequest::parse(&format!("/thumb/{S}/{F}")),
            Some(ImageRequest {
                kind: ImageKind::Thumb,
                shoot_id: S.into(),
                frame_id: F.into(),
            })
        );
        assert_eq!(
            ImageRequest::parse(&format!("preview/{S}/{F}"))
                .unwrap()
                .kind,
            ImageKind::Preview
        );
        assert_eq!(
            ImageRequest::parse(&format!("face/{S}/{F}/12"))
                .unwrap()
                .kind,
            ImageKind::Face(12)
        );
        for bad in [
            String::new(),
            "/".into(),
            format!("thumb/{S}"),
            format!("thumb/{S}/{F}/0"),
            format!("thumbs/{S}/{F}"),
            format!("thumb/{S}/../{F}"),
            format!("thumb/{S}/{}", F.to_uppercase()),
            format!("preview/{S}/{F}.jpg"),
            format!("face/{S}/{F}"),
            format!("face/{S}/{F}/"),
            format!("face/{S}/{F}/-1"),
            format!("face/{S}/{F}/+1"),
            format!("face/{S}/{F}/1x"),
            format!("face/{S}/{F}/9999999999"),
            format!("thumb/{S}/{F}?x=1"),
            format!("thumb//{S}/{F}"),
        ] {
            assert_eq!(ImageRequest::parse(&bad), None, "{bad}");
        }
    }
}
