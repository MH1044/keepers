//! Thumbnails: 256 px long edge, JPEG quality 80, written to `thumbs/<frame_id>.jpg` through
//! `tmp/` and a rename, so a cancelled or crashed run never leaves half a file in `thumbs/`.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;

use super::preview::{decode_oriented, fit_long_edge};
use super::{FrameId, ShootId};
use crate::paths::DataDir;

/// The thumbnail's long edge.
pub(crate) const THUMB_EDGE: u32 = 256;
/// The thumbnail's JPEG quality.
pub(crate) const THUMB_QUALITY: u8 = 80;

/// Decodes a preview, orients it, fits it to 256 px and encodes it. `None` when the preview
/// does not decode.
pub(crate) fn encode_thumbnail(preview_jpeg: &[u8], orientation: u8) -> Option<Vec<u8>> {
    let img = fit_long_edge(decode_oriented(preview_jpeg, orientation)?, THUMB_EDGE);
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY)
        .encode_image(&img)
        .ok()?;
    Some(out)
}

/// Whether the frame's thumbnail is in place.
pub(crate) fn thumbnail_exists(data: &DataDir, shoot: &ShootId, frame: &FrameId) -> bool {
    data.thumb_path(shoot, frame).is_file()
}

/// Writes `bytes` to `tmp/<name>` and moves the file to `target`. On failure the temporary file
/// is removed.
fn write_through_tmp(tmp_dir: &Path, name: &str, target: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(tmp_dir)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_dir.join(name);
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        fs::rename(&tmp, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Writes a frame's thumbnail.
pub(crate) fn write_thumbnail(
    data: &DataDir,
    shoot: &ShootId,
    frame: &FrameId,
    bytes: &[u8],
) -> io::Result<()> {
    write_through_tmp(
        &data.tmp_dir(shoot),
        &format!("{}.jpg", frame.0),
        &data.thumb_path(shoot, frame),
        bytes,
    )
}

/// Copies a frame's thumbnail from one shoot's cache to another's.
pub(crate) fn copy_thumbnail(
    data: &DataDir,
    from: &ShootId,
    to: &ShootId,
    frame: &FrameId,
) -> io::Result<()> {
    let bytes = fs::read(data.thumb_path(from, frame))?;
    write_thumbnail(data, to, frame, &bytes)
}

/// Removes anything left in a shoot's `tmp/` (after a crash or a cancelled run).
pub(crate) fn clear_tmp(data: &DataDir, shoot: &ShootId) -> io::Result<()> {
    let tmp = data.tmp_dir(shoot);
    let entries = match fs::read_dir(&tmp) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let img = RgbImage::from_pixel(width, height, Rgb([120, 130, 140]));
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&img)
            .unwrap();
        out
    }

    #[test]
    fn thumbnails_are_256_on_the_long_edge_and_oriented() {
        let thumb = encode_thumbnail(&jpeg(600, 400), 6).unwrap();
        let img = image::load_from_memory(&thumb).unwrap();
        assert_eq!((img.width(), img.height()), (171, 256));
        let small = encode_thumbnail(&jpeg(200, 100), 1).unwrap();
        let img = image::load_from_memory(&small).unwrap();
        assert_eq!((img.width(), img.height()), (200, 100));
        assert!(encode_thumbnail(b"not a jpeg", 1).is_none());
    }

    #[test]
    fn writes_through_tmp_and_leaves_it_empty() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("s".repeat(32));
        let frame = FrameId("f".repeat(32));
        write_thumbnail(&data, &shoot, &frame, b"bytes").unwrap();
        assert!(thumbnail_exists(&data, &shoot, &frame));
        assert_eq!(fs::read_dir(data.tmp_dir(&shoot)).unwrap().count(), 0);
        let other = ShootId("o".repeat(32));
        copy_thumbnail(&data, &shoot, &other, &frame).unwrap();
        assert_eq!(fs::read(data.thumb_path(&other, &frame)).unwrap(), b"bytes");
        fs::write(data.tmp_dir(&shoot).join("left.jpg"), b"x").unwrap();
        clear_tmp(&data, &shoot).unwrap();
        assert_eq!(fs::read_dir(data.tmp_dir(&shoot)).unwrap().count(), 0);
        clear_tmp(&data, &ShootId("missing".into())).unwrap();
    }
}
