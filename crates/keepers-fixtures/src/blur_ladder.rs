//! The `blur-ladder/` set (module 02): the base scene, 1536 × 1024, at Gaussian σ 0, 0.5, 1, 2, 4
//! and 8 pixels (the generator's own `gaussian_blur`), with the EXIF of `basic/` and
//! DateTimeOriginal one second apart, so a frame's index follows its σ. It proves that the
//! sharpness measures order frames by blur and is the input of the score golden case.

use std::fs;
use std::io;
use std::path::Path;

use image::RgbImage;

use crate::blur;
use crate::exif_writer::{self, ExifFields};
use crate::scene::{self, Rng};
use crate::truth::{self, Toml};
use crate::{JPEG_QUALITY, SCENE_HEIGHT, SCENE_WIDTH, encode_jpeg};

/// The set's folder name and the name its random stream is derived from.
pub const SET: &str = "blur-ladder";

/// The blur of each frame in thousandths of a pixel, in index order.
pub const SIGMAS_MILLI: [u32; 6] = [0, 500, 1_000, 2_000, 4_000, 8_000];

const MAKE: &str = "Keepers Fixtures";
const MODEL: &str = "Generator 1";
const SUB_SEC: &str = "340";
const OFFSET: &str = "+01:00";

/// The file name of the frame at `index` (0-based): `IMG_0001.jpg` to `IMG_0006.jpg`.
pub fn file_name(index: usize) -> String {
    format!("IMG_{:04}.jpg", index + 1)
}

/// DateTimeOriginal of the frame at `index`: one second apart.
pub fn date_time_original(index: usize) -> String {
    format!("2026:06:13 16:00:{:02}", 10 + index)
}

/// The base scene drawn from the set's own stream, then blurred with every σ of
/// [`SIGMAS_MILLI`], in that order. The first image is the base scene itself (σ 0 is the
/// identity). Code tests call this at other sizes and seeds to build ladders in memory.
pub fn ladder(width: u32, height: u32, seed: u64) -> Vec<RgbImage> {
    let mut rng = Rng::new(scene::set_seed(seed, SET));
    let base = scene::base_scene(width, height, &mut rng);
    SIGMAS_MILLI
        .iter()
        .map(|&sigma| blur::gaussian_blur(&base, sigma))
        .collect()
}

/// Writes the six JPEGs and `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let images = ladder(SCENE_WIDTH, SCENE_HEIGHT, seed);
    let mut files = Vec::new();
    for (index, img) in images.iter().enumerate() {
        let date = date_time_original(index);
        let exif = ExifFields {
            make: MAKE,
            model: MODEL,
            orientation: 1,
            date_time_original: &date,
            sub_sec_time_original: SUB_SEC,
            offset_time_original: OFFSET,
        };
        let bytes = exif_writer::insert_app1(&encode_jpeg(img)?, &exif);
        fs::write(dir.join(file_name(index)), &bytes)?;
        files.push((date, bytes));
    }

    let frame_ids: Vec<String> = files.iter().map(|(_, b)| truth::file_id(b)).collect();
    let (working_width, working_height) = truth::scaled(SCENE_WIDTH, SCENE_HEIGHT, 1024);
    let mut t = Toml::new(
        "Facts the blur-ladder set was built from. Expected results come from these, never from\n\
         running Keepers. The base scene is drawn from the stream set_seed(seed, \"blur-ladder\")\n\
         and blurred with the generator's gaussian_blur; capture times one second apart make a\n\
         frame's index follow its sigma.",
    );
    t.int("schema", 1);
    t.str("set", SET);
    t.int("seed", seed as i64);
    t.int("width", i64::from(SCENE_WIDTH));
    t.int("height", i64::from(SCENE_HEIGHT));
    t.int("working_width", i64::from(working_width));
    t.int("working_height", i64::from(working_height));
    t.int("jpeg_quality", i64::from(JPEG_QUALITY));
    t.int("frame_count", images.len() as i64);
    t.str("shoot_id", &truth::shoot_id(&frame_ids));
    t.table("[exif]");
    t.str("make", MAKE);
    t.str("model", MODEL);
    t.int("orientation", 1);
    t.str("sub_sec_time_original", SUB_SEC);
    t.str("offset_time_original", OFFSET);
    for (index, ((date, bytes), frame_id)) in files.iter().zip(&frame_ids).enumerate() {
        t.table("[[frame]]");
        t.int("index", index as i64);
        t.str("file", &file_name(index));
        t.str("frame_id", frame_id);
        t.int("size_bytes", bytes.len() as i64);
        t.int("blur_sigma_milli", i64::from(SIGMAS_MILLI[index]));
        t.str("date_time_original", date);
    }
    fs::write(dir.join("truth.toml"), t.finish())?;
    Ok(images.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_starts_with_the_base_scene_and_each_step_differs() {
        let images = ladder(96, 64, 1);
        assert_eq!(images.len(), SIGMAS_MILLI.len());
        let mut rng = Rng::new(scene::set_seed(1, SET));
        let base = scene::base_scene(96, 64, &mut rng);
        assert_eq!(images[0].as_raw(), base.as_raw(), "σ 0 is the identity");
        for pair in images.windows(2) {
            assert_ne!(pair[0].as_raw(), pair[1].as_raw());
        }
        assert_eq!(ladder(96, 64, 1)[3].as_raw(), images[3].as_raw());
        assert_ne!(ladder(96, 64, 2)[0].as_raw(), images[0].as_raw());
    }

    /// The sum of absolute horizontal differences falls with every step of the ladder: a larger
    /// σ removes more of the fine detail.
    #[test]
    fn detail_falls_along_the_ladder() {
        let detail = |img: &RgbImage| -> u64 {
            let (w, h) = img.dimensions();
            let mut sum = 0u64;
            for y in 0..h {
                for x in 1..w {
                    let a = img.get_pixel(x - 1, y).0;
                    let b = img.get_pixel(x, y).0;
                    sum += (0..3).map(|c| u64::from(a[c].abs_diff(b[c]))).sum::<u64>();
                }
            }
            sum
        };
        let images = ladder(192, 128, 1);
        let values: Vec<u64> = images.iter().map(detail).collect();
        assert!(values.windows(2).all(|w| w[0] > w[1]), "{values:?}");
    }

    #[test]
    fn names_and_times_follow_the_index() {
        assert_eq!(file_name(0), "IMG_0001.jpg");
        assert_eq!(file_name(5), "IMG_0006.jpg");
        assert_eq!(date_time_original(0), "2026:06:13 16:00:10");
        assert_eq!(date_time_original(5), "2026:06:13 16:00:15");
    }
}
