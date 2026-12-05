//! The `bursts/` set (module 04): 18 frames of 768 × 512 whose groups and scenes are known by
//! construction.
//!
//! Every frame is a shifted copy: a 768 × 512 window, moved by 0 to 4 px on each axis, of a scene
//! drawn 8 px larger in each direction, plus seeded noise of at most ±3 levels per channel. Every
//! scene is its own draw of the base scene from the set's stream `set_seed(seed, "bursts")`; the
//! scenes are drawn first, then each frame's shift and noise in capture order. File names follow
//! capture order, so a frame's index is its position in time.
//!
//! - Burst A: 5 copies of scene 0, 0.2 s apart from 10:00:00.000 (indices 0 to 4).
//! - Burst B: 3 copies of scene 1, 0.2 s apart from 10:00:10.000 (5 to 7).
//! - Burst C: 4 copies of scene 2, 0.2 s apart from 10:00:20.000 (8 to 11).
//! - Four distinct scenes 3 to 6, 30 s apart from 10:00:50.000 (12 to 15).
//! - A near-duplicate pair, two copies of scene 7 at 10:03:00.000 and 10:06:20.000 (16, 17).
//!
//! `long_burst` reuses the timeline types and the writer.

use std::fs;
use std::io;
use std::path::Path;

use image::{Rgb, RgbImage};
use sha2::{Digest, Sha256};

use crate::exif_writer::{self, ExifFields};
use crate::scene::{self, Rng};
use crate::truth::{self, Toml};
use crate::{JPEG_QUALITY, encode_jpeg};

/// The set's folder name and the name its random stream is derived from.
pub const SET: &str = "bursts";

/// Frame width of both module 04 sets.
pub const WIDTH: u32 = 768;
/// Frame height of both module 04 sets.
pub const HEIGHT: u32 = 512;
/// How much larger than a frame each scene is drawn, in each direction.
pub const MARGIN: u32 = 8;
/// The largest shift of a copy's window, in pixels, on each axis.
pub const MAX_SHIFT: u32 = 4;
/// The largest noise added to a channel, in levels either way.
pub const NOISE: u32 = 3;

pub const MAKE: &str = "Keepers Fixtures";
pub const MODEL: &str = "Generator 1";
pub const OFFSET: &str = "+01:00";

/// The capture date of both sets, as `DateTimeOriginal` writes it.
const EXIF_DATE: &str = "2026:06:13";
/// The capture date as the scan prints it.
const ISO_DATE: &str = "2026-06-13";
/// The timeline starts at 10:00:00.000 local time.
const START_MS: u64 = 10 * 3_600_000;

/// The canonical settings of Scope 8 with the defaults in hash-only mode, hashed into
/// [`EXPECTED_SETTINGS_HASH`] by the specification.
pub const DEFAULT_SETTINGS: &str =
    r#"{"burst_gap_s":2.0,"grouping":"hash_only","max_group":40,"strictness":"normal"}"#;

/// One frame of a timeline: which scene it copies and when it was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    /// The scene's position in the order the scenes are drawn.
    pub scene: usize,
    /// Milliseconds after 10:00:00.000.
    pub offset_ms: u64,
}

/// What the scenes of the set are, in the order they are drawn.
pub const SCENES: [&str; 8] = [
    "burst A", "burst B", "burst C", "single 1", "single 2", "single 3", "single 4", "pair",
];

/// The 18 frames in capture order.
pub fn timeline() -> Vec<Shot> {
    let mut shots = Vec::new();
    let burst = |shots: &mut Vec<Shot>, scene: usize, from_ms: u64, count: u64| {
        for i in 0..count {
            shots.push(Shot {
                scene,
                offset_ms: from_ms + 200 * i,
            });
        }
    };
    burst(&mut shots, 0, 0, 5);
    burst(&mut shots, 1, 10_000, 3);
    burst(&mut shots, 2, 20_000, 4);
    for i in 0..4u64 {
        shots.push(Shot {
            scene: 3 + i as usize,
            offset_ms: 50_000 + 30_000 * i,
        });
    }
    shots.push(Shot {
        scene: 7,
        offset_ms: 180_000,
    });
    shots.push(Shot {
        scene: 7,
        offset_ms: 380_000,
    });
    shots
}

/// A short name per frame: the burst's letter and the copy's number (`A1` … `C4`), `S1` … `S4`
/// for the distinct scenes and `P1`, `P2` for the pair.
pub fn label(shots: &[Shot], index: usize) -> String {
    let scene = shots[index].scene;
    let copy = shots[..index].iter().filter(|s| s.scene == scene).count() + 1;
    match scene {
        0 => format!("A{copy}"),
        1 => format!("B{copy}"),
        2 => format!("C{copy}"),
        3..=6 => format!("S{}", scene - 2),
        _ => format!("P{copy}"),
    }
}

/// The expected groups under the defaults in hash-only mode (docs/modules/04, Design notes
/// "Fixtures"): every burst, and the pair through its hash candidate (200 s ≤ 300 s).
pub const EXPECTED_GROUPS: [&[u32]; 4] = [&[0, 1, 2, 3, 4], &[5, 6, 7], &[8, 9, 10, 11], &[16, 17]];
/// The frames in no group.
pub const EXPECTED_SINGLETONS: [u32; 4] = [12, 13, 14, 15];
/// The expected scenes (id, first, last): the only gap over 60 s is the pair's 200 s.
pub const EXPECTED_SCENES: [(&str, u32, u32); 2] = [("s001", 0, 16), ("s002", 17, 17)];
/// SHA-256 of [`DEFAULT_SETTINGS`], first 16 hex digits, as Scope 8 states it.
pub const EXPECTED_SETTINGS_HASH: &str = "8d543f4ea86421a4";

/// The file name of the frame at `index` (0-based): `IMG_0001.jpg` onward.
pub fn file_name(index: usize) -> String {
    format!("IMG_{:04}.jpg", index + 1)
}

/// Hours, minutes, seconds and milliseconds of a timeline offset.
fn clock(offset_ms: u64) -> (u64, u64, u64, u64) {
    let t = START_MS + offset_ms;
    (t / 3_600_000, t / 60_000 % 60, t / 1_000 % 60, t % 1_000)
}

/// `DateTimeOriginal` of a timeline offset, `2026:06:13 HH:MM:SS`.
pub fn date_time_original(offset_ms: u64) -> String {
    let (h, m, s, _) = clock(offset_ms);
    format!("{EXIF_DATE} {h:02}:{m:02}:{s:02}")
}

/// The three-digit `SubSecTimeOriginal` of a timeline offset.
pub fn sub_sec_time_original(offset_ms: u64) -> String {
    format!("{:03}", clock(offset_ms).3)
}

/// The capture time the scan reports, `2026-06-13THH:MM:SS.mmm`.
pub fn capture_time(offset_ms: u64) -> String {
    let (h, m, s, ms) = clock(offset_ms);
    format!("{ISO_DATE}T{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// A scene for frames of `width` × `height`: the base scene drawn [`MARGIN`] px larger in each
/// direction.
pub fn draw_scene(width: u32, height: u32, rng: &mut Rng) -> RgbImage {
    scene::base_scene(width + MARGIN, height + MARGIN, rng)
}

/// A shift of 0 to [`MAX_SHIFT`] px on each axis.
pub fn draw_shift(rng: &mut Rng) -> (u32, u32) {
    let x = rng.below(MAX_SHIFT + 1);
    let y = rng.below(MAX_SHIFT + 1);
    (x, y)
}

/// The `width` × `height` window of `scene` whose top-left corner is `shift`, plus noise of
/// `rng.below(2 · NOISE + 1) − NOISE` levels per channel (row by row, R, G, B), clamped to 0..=255.
pub fn shifted_copy(
    scene: &RgbImage,
    width: u32,
    height: u32,
    shift: (u32, u32),
    rng: &mut Rng,
) -> RgbImage {
    assert!(
        shift.0 + width <= scene.width() && shift.1 + height <= scene.height(),
        "the window lies inside the scene"
    );
    let mut out = RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let source = scene.get_pixel(x + shift.0, y + shift.1).0;
            let mut pixel = [0u8; 3];
            for (value, &level) in pixel.iter_mut().zip(&source) {
                let noise = rng.below(2 * NOISE + 1) as i32 - NOISE as i32;
                *value = (i32::from(level) + noise).clamp(0, 255) as u8;
            }
            out.put_pixel(x, y, Rgb(pixel));
        }
    }
    out
}

/// One frame built in memory.
pub struct Frame {
    pub shot: Shot,
    pub shift: (u32, u32),
    pub image: RgbImage,
}

/// Builds every frame of `shots` from `rng`: first one scene per scene index (as many as the
/// largest index plus one, in order), then each frame's shift and noise in timeline order.
/// `visit` receives the frames one at a time, so a long set never holds every frame at once.
pub fn build_each(
    width: u32,
    height: u32,
    shots: &[Shot],
    rng: &mut Rng,
    mut visit: impl FnMut(usize, Frame) -> io::Result<()>,
) -> io::Result<()> {
    let count = shots.iter().map(|s| s.scene + 1).max().unwrap_or(0);
    let scenes: Vec<RgbImage> = (0..count).map(|_| draw_scene(width, height, rng)).collect();
    for (index, shot) in shots.iter().enumerate() {
        let shift = draw_shift(rng);
        let image = shifted_copy(&scenes[shot.scene], width, height, shift, rng);
        visit(
            index,
            Frame {
                shot: *shot,
                shift,
                image,
            },
        )?;
    }
    Ok(())
}

/// Every frame of `shots` in memory, drawn from the stream `set_seed(seed, set)`. Code tests call
/// this at smaller sizes to build the same construction in memory.
pub fn frames(width: u32, height: u32, shots: &[Shot], set: &str, seed: u64) -> Vec<Frame> {
    let mut rng = Rng::new(scene::set_seed(seed, set));
    let mut out = Vec::new();
    build_each(width, height, shots, &mut rng, |_, frame| {
        out.push(frame);
        Ok(())
    })
    .expect("building in memory does not fail");
    out
}

/// The stream name of [`distinct_frames`].
pub const DISTINCT: &str = "distinct";

/// One shifted copy of each of `count` distinct scenes, every scene its own draw from the stream
/// `set_seed(seed, "distinct")`, each followed by its copy's shift and noise. Code tests use them
/// at the sets' size, [`WIDTH`] × [`HEIGHT`], to check that distinct scenes are never merged:
/// much smaller, the base scene's shapes (up to 320 px) can cover a whole frame, and two flat
/// frames have the same dHash.
pub fn distinct_frames(width: u32, height: u32, count: usize, seed: u64) -> Vec<RgbImage> {
    let mut rng = Rng::new(scene::set_seed(seed, DISTINCT));
    (0..count)
        .map(|_| {
            let scene = draw_scene(width, height, &mut rng);
            let shift = draw_shift(&mut rng);
            shifted_copy(&scene, width, height, shift, &mut rng)
        })
        .collect()
}

/// The canonical settings text with another strictness and gap (Scope 8): keys sorted, no
/// spaces, the gap as `serde_json` writes an `f64` (for the whole numbers and halves used here,
/// one decimal at least).
pub fn settings_text(
    burst_gap_s: &str,
    grouping: &str,
    max_group: u32,
    strictness: &str,
) -> String {
    format!(
        r#"{{"burst_gap_s":{burst_gap_s},"grouping":"{grouping}","max_group":{max_group},"strictness":"{strictness}"}}"#
    )
}

/// The first 16 hex digits of SHA-256 over `text` (FIPS 180-4).
pub fn settings_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One frame as written, with what its `truth.toml` entry records.
pub struct Written {
    pub index: usize,
    pub file: String,
    pub frame_id: String,
    pub size_bytes: usize,
    pub shot: Shot,
    pub shift: (u32, u32),
}

/// Writes every frame of `shots` as `IMG_0001.jpg` onward at [`WIDTH`] × [`HEIGHT`], drawn from
/// the stream `set_seed(seed, set)`, with Make, Model, orientation 1, DateTimeOriginal, a
/// three-digit SubSecTimeOriginal and OffsetTimeOriginal.
pub fn write_frames(dir: &Path, shots: &[Shot], set: &str, seed: u64) -> io::Result<Vec<Written>> {
    fs::create_dir_all(dir)?;
    let mut rng = Rng::new(scene::set_seed(seed, set));
    let mut written = Vec::new();
    build_each(WIDTH, HEIGHT, shots, &mut rng, |index, frame| {
        let date = date_time_original(frame.shot.offset_ms);
        let sub_sec = sub_sec_time_original(frame.shot.offset_ms);
        let exif = ExifFields {
            make: MAKE,
            model: MODEL,
            orientation: 1,
            date_time_original: &date,
            sub_sec_time_original: &sub_sec,
            offset_time_original: OFFSET,
        };
        let bytes = exif_writer::insert_app1(&encode_jpeg(&frame.image)?, &exif);
        let file = file_name(index);
        fs::write(dir.join(&file), &bytes)?;
        written.push(Written {
            index,
            file,
            frame_id: truth::file_id(&bytes),
            size_bytes: bytes.len(),
            shot: frame.shot,
            shift: frame.shift,
        });
        Ok(())
    })?;
    Ok(written)
}

/// What a module 04 set expects under the defaults in hash-only mode.
pub struct Expected<'a> {
    pub groups: &'a [&'a [u32]],
    pub singletons: &'a [u32],
    pub scenes: &'a [(&'a str, u32, u32)],
}

/// The text of a module 04 `truth.toml`: the construction (seed, sizes, scenes, every frame's
/// index, file, label, frame id, size, capture time, scene draw and shift), the shoot id, and
/// the expected groups, singletons and scenes with the settings hash they are stored with.
pub fn truth_text(
    comment: &str,
    set: &str,
    seed: u64,
    scenes: &[&str],
    written: &[Written],
    labels: &[String],
    expected: &Expected<'_>,
) -> String {
    let frame_ids: Vec<String> = written.iter().map(|w| w.frame_id.clone()).collect();
    let mut t = Toml::new(comment);
    t.int("schema", 1);
    t.str("set", set);
    t.int("seed", seed as i64);
    t.int("width", i64::from(WIDTH));
    t.int("height", i64::from(HEIGHT));
    t.int("scene_width", i64::from(WIDTH + MARGIN));
    t.int("scene_height", i64::from(HEIGHT + MARGIN));
    t.int("max_shift", i64::from(MAX_SHIFT));
    t.int("noise", i64::from(NOISE));
    t.int("jpeg_quality", i64::from(JPEG_QUALITY));
    t.int("frame_count", written.len() as i64);
    t.str("shoot_id", &truth::shoot_id(&frame_ids));
    t.table("[exif]");
    t.str("make", MAKE);
    t.str("model", MODEL);
    t.int("orientation", 1);
    t.str("offset_time_original", OFFSET);
    for (draw, name) in scenes.iter().enumerate() {
        t.table("[[scene]]");
        t.int("draw", draw as i64);
        t.str("name", name);
    }
    for (w, label) in written.iter().zip(labels) {
        let time = capture_time(w.shot.offset_ms);
        t.table("[[frame]]");
        t.int("index", w.index as i64);
        t.str("file", &w.file);
        t.str("label", label);
        t.str("frame_id", &w.frame_id);
        t.int("size_bytes", w.size_bytes as i64);
        t.str("capture_time", &time);
        t.int("capture_ms", truth::capture_ms(&time));
        t.str("date_time_original", &date_time_original(w.shot.offset_ms));
        t.str(
            "sub_sec_time_original",
            &sub_sec_time_original(w.shot.offset_ms),
        );
        t.int("scene", w.shot.scene as i64);
        t.int("shift_x", i64::from(w.shift.0));
        t.int("shift_y", i64::from(w.shift.1));
    }
    t.table("[expected]");
    t.comment(
        "Under the defaults in hash-only mode (docs/modules/04-groups-and-duplicates.md, Scope 3\n\
         to 8, applied by hand to the timeline above): copies of one scene are confirmed pairs,\n\
         distinct scenes never are; scenes break where two frames are more than 60 s apart.",
    );
    t.str("grouping", "hash_only");
    t.str("strictness", "normal");
    t.raw("burst_gap_s = 2.0");
    t.int("max_group", 40);
    t.str("settings", DEFAULT_SETTINGS);
    t.str("settings_hash", &settings_hash(DEFAULT_SETTINGS));
    let singletons: Vec<i64> = expected.singletons.iter().map(|&i| i64::from(i)).collect();
    t.ints("singletons", &singletons);
    for (n, members) in expected.groups.iter().enumerate() {
        let members: Vec<i64> = members.iter().map(|&i| i64::from(i)).collect();
        t.table("[[expected.group]]");
        t.str("id", &format!("g{:04}", n + 1));
        t.ints("members", &members);
    }
    for (id, first, last) in expected.scenes {
        t.table("[[expected.scene]]");
        t.str("id", id);
        t.int("first", i64::from(*first));
        t.int("last", i64::from(*last));
    }
    t.finish()
}

/// Writes the 18 JPEGs and `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    let shots = timeline();
    let written = write_frames(dir, &shots, SET, seed)?;
    let labels: Vec<String> = (0..shots.len()).map(|i| label(&shots, i)).collect();
    let text = truth_text(
        "Facts the bursts set was built from. Expected results come from these, never from running\n\
         Keepers. Every frame is a 768 x 512 window, moved by shift_x and shift_y (0 to 4 px), of\n\
         a scene drawn 8 px larger in each direction, plus seeded noise of at most 3 levels per\n\
         channel. The scenes are drawn in order from the stream set_seed(seed, \"bursts\"), then\n\
         each frame's shift and noise in capture order. File names follow capture order.",
        SET,
        seed,
        &SCENES,
        &written,
        &labels,
        &Expected {
            groups: &EXPECTED_GROUPS,
            singletons: &EXPECTED_SINGLETONS,
            scenes: &EXPECTED_SCENES,
        },
    );
    fs::write(dir.join("truth.toml"), text)?;
    Ok(written.len() + 1)
}

/// dHash transcribed from docs/modules/04-groups-and-duplicates.md, Scope 1, for checking the
/// construction's margins: luma `(54R + 183G + 19B + 128) >> 8`, resized to 9 × 8 with
/// `Triangle` (an input already 9 × 8 is used as it is), bit `63 − (8y + x)` set when
/// `p(x, y) > p(x + 1, y)`.
#[cfg(test)]
pub(crate) fn reference_dhash(img: &RgbImage) -> u64 {
    use image::imageops::{self, FilterType};
    use image::{GrayImage, Luma};
    let luma = GrayImage::from_fn(img.width(), img.height(), |x, y| {
        let [r, g, b] = img.get_pixel(x, y).0;
        let y = (54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128) >> 8;
        Luma([y as u8])
    });
    let small = if luma.dimensions() == (9, 8) {
        luma
    } else {
        imageops::resize(&luma, 9, 8, FilterType::Triangle)
    };
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            if small.get_pixel(x, y).0[0] > small.get_pixel(x + 1, y).0[0] {
                hash |= 1 << (63 - (8 * y + x));
            }
        }
    }
    hash
}

/// The frames of `shots` as the scan sees them: built, JPEG-encoded at the set's quality and
/// decoded again.
#[cfg(test)]
pub(crate) fn round_tripped(shots: &[Shot], set: &str, seed: u64) -> Vec<RgbImage> {
    frames(WIDTH, HEIGHT, shots, set, seed)
        .iter()
        .map(|f| {
            let bytes = encode_jpeg(&f.image).unwrap();
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
                .unwrap()
                .to_rgb8()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeline_follows_the_design_notes() {
        let shots = timeline();
        assert_eq!(shots.len(), 18);
        let offsets: Vec<u64> = shots.iter().map(|s| s.offset_ms).collect();
        assert_eq!(
            offsets,
            [
                0, 200, 400, 600, 800, 10_000, 10_200, 10_400, 20_000, 20_200, 20_400, 20_600,
                50_000, 80_000, 110_000, 140_000, 180_000, 380_000
            ]
        );
        let scenes: Vec<usize> = shots.iter().map(|s| s.scene).collect();
        assert_eq!(
            scenes,
            [0, 0, 0, 0, 0, 1, 1, 1, 2, 2, 2, 2, 3, 4, 5, 6, 7, 7]
        );
        let labels: Vec<String> = (0..18).map(|i| label(&shots, i)).collect();
        assert_eq!(
            labels,
            [
                "A1", "A2", "A3", "A4", "A5", "B1", "B2", "B3", "C1", "C2", "C3", "C4", "S1", "S2",
                "S3", "S4", "P1", "P2"
            ]
        );
        assert_eq!(file_name(0), "IMG_0001.jpg");
        assert_eq!(file_name(17), "IMG_0018.jpg");
        assert_eq!(capture_time(0), "2026-06-13T10:00:00.000");
        assert_eq!(capture_time(20_600), "2026-06-13T10:00:20.600");
        assert_eq!(capture_time(180_000), "2026-06-13T10:03:00.000");
        assert_eq!(capture_time(380_000), "2026-06-13T10:06:20.000");
        assert_eq!(date_time_original(10_200), "2026:06:13 10:00:10");
        assert_eq!(sub_sec_time_original(10_200), "200");
        assert_eq!(sub_sec_time_original(50_000), "000");
        assert_eq!(
            truth::capture_ms(&capture_time(380_000)) - truth::capture_ms(&capture_time(180_000)),
            200_000
        );
    }

    /// The expected groups, singletons and scenes follow from the timeline by the rules of
    /// Scope 3 to 7 when copies of one scene are always confirmed and distinct scenes never are
    /// (the margins test below): a scene with two or more copies is a group (every pair of its
    /// copies is within 300 s, so a hash candidate), the rest are singletons, and scenes break
    /// where two neighbours are more than 60 s apart.
    #[test]
    fn the_expected_results_follow_from_the_timeline() {
        let shots = timeline();
        let mut groups: Vec<Vec<u32>> = Vec::new();
        for scene in 0..SCENES.len() {
            let members: Vec<u32> = (0..shots.len() as u32)
                .filter(|&i| shots[i as usize].scene == scene)
                .collect();
            let first = shots[members[0] as usize].offset_ms;
            let last = shots[*members.last().unwrap() as usize].offset_ms;
            assert!(last - first <= 300_000, "scene {scene}");
            if members.len() > 1 {
                groups.push(members);
            }
        }
        let expected: Vec<Vec<u32>> = EXPECTED_GROUPS.iter().map(|g| g.to_vec()).collect();
        assert_eq!(groups, expected);
        let grouped: Vec<u32> = groups.concat();
        let singletons: Vec<u32> = (0..18).filter(|i| !grouped.contains(i)).collect();
        assert_eq!(singletons, EXPECTED_SINGLETONS);

        let mut scenes = Vec::new();
        let mut first = 0u32;
        for i in 1..shots.len() {
            if shots[i].offset_ms - shots[i - 1].offset_ms > 60_000 {
                scenes.push((first, i as u32 - 1));
                first = i as u32;
            }
        }
        scenes.push((first, shots.len() as u32 - 1));
        let expected: Vec<(u32, u32)> = EXPECTED_SCENES.iter().map(|s| (s.1, s.2)).collect();
        assert_eq!(scenes, expected);

        // Time candidates (adjacent, at most 2 s apart) never cross from one scene to another.
        for pair in shots.windows(2) {
            if pair[1].offset_ms - pair[0].offset_ms <= 2_000 {
                assert_eq!(pair[0].scene, pair[1].scene);
            }
        }
    }

    #[test]
    fn a_shifted_copy_is_the_window_plus_bounded_noise() {
        let mut rng = Rng::new(5);
        let scene = draw_scene(40, 24, &mut rng);
        assert_eq!(scene.dimensions(), (48, 32));
        let copy = shifted_copy(&scene, 40, 24, (3, 1), &mut Rng::new(9));
        assert_eq!(copy.dimensions(), (40, 24));
        let again = shifted_copy(&scene, 40, 24, (3, 1), &mut Rng::new(9));
        assert_eq!(
            copy.as_raw(),
            again.as_raw(),
            "the same stream gives the same copy"
        );
        let mut seen = std::collections::BTreeSet::new();
        for (x, y, p) in copy.enumerate_pixels() {
            let s = scene.get_pixel(x + 3, y + 1).0;
            for (c, (&got, &level)) in p.0.iter().zip(&s).enumerate() {
                let d = i32::from(got) - i32::from(level);
                assert!(d.abs() <= NOISE as i32, "({x}, {y}) channel {c}: {d}");
                if (3..=252).contains(&level) {
                    seen.insert(d);
                }
            }
        }
        assert_eq!(
            seen.len(),
            7,
            "every noise level from -3 to 3 occurs: {seen:?}"
        );
        for _ in 0..200 {
            let (x, y) = draw_shift(&mut rng);
            assert!(x <= MAX_SHIFT && y <= MAX_SHIFT);
        }
    }

    #[test]
    fn the_settings_hash_of_the_defaults_is_the_one_scope_8_states() {
        assert_eq!(
            settings_text("2.0", "hash_only", 40, "normal"),
            DEFAULT_SETTINGS
        );
        assert_eq!(settings_hash(DEFAULT_SETTINGS), EXPECTED_SETTINGS_HASH);
        // SHA-256("abc"), FIPS 180-4 appendix B.1, first 16 hex digits.
        assert_eq!(settings_hash("abc"), "ba7816bf8f01cfea");
    }

    /// The reference dHash of hand-built 9 × 8 images: rows falling left to right set every
    /// bit, rising rows none.
    #[test]
    fn the_reference_dhash_reads_bits_msb_first() {
        let falling = RgbImage::from_fn(9, 8, |x, _| Rgb([(200 - 20 * x) as u8; 3]));
        assert_eq!(reference_dhash(&falling), u64::MAX);
        let rising = RgbImage::from_fn(9, 8, |x, _| Rgb([(20 + 20 * x) as u8; 3]));
        assert_eq!(reference_dhash(&rising), 0);
        // Rising rows, except that the first pixel of the first row is bright: only the first
        // comparison of the first row falls, bit 63; the same pixel in the last row gives bit 7.
        let one = RgbImage::from_fn(9, 8, |x, y| {
            Rgb([if (x, y) == (0, 0) { 250 } else { 10 + x as u8 }; 3])
        });
        assert_eq!(reference_dhash(&one), 1 << 63);
        let last = RgbImage::from_fn(9, 8, |x, y| {
            Rgb([if (x, y) == (0, 7) { 250 } else { 10 + x as u8 }; 3])
        });
        assert_eq!(reference_dhash(&last), 1 << 7);
    }

    /// The margins the expected groups rest on, measured on the frames as the scan decodes them
    /// (JPEG at quality 95) with the reference dHash: copies of one scene lie within the
    /// strict threshold (6) and distinct scenes far beyond the hash candidate's 12.
    #[test]
    fn copies_are_close_and_distinct_scenes_far_apart_by_dhash() {
        let shots = timeline();
        let hashes: Vec<u64> = round_tripped(&shots, SET, 1)
            .iter()
            .map(reference_dhash)
            .collect();
        let mut same = Vec::new();
        let mut distinct = Vec::new();
        for i in 0..hashes.len() {
            for j in i + 1..hashes.len() {
                let d = (hashes[i] ^ hashes[j]).count_ones();
                if shots[i].scene == shots[j].scene {
                    same.push((i, j, d));
                } else {
                    distinct.push((i, j, d));
                }
            }
        }
        println!("same scene: {same:?}");
        println!("distinct: min {:?}", distinct.iter().map(|t| t.2).min());
        assert!(same.iter().all(|t| t.2 <= 6), "{same:?}");
        assert!(distinct.iter().all(|t| t.2 >= 20), "{distinct:?}");
    }

    /// The margin acceptance 5 rests on: for seeds 1 to 20, the ten distinct frames of
    /// `distinct_frames` at 768 × 512 lie beyond the hash candidate's 12 bits from each other by
    /// the reference dHash (the nearest pair is 17 bits apart).
    #[test]
    fn distinct_frames_are_far_apart_by_dhash() {
        let mut nearest = u32::MAX;
        for seed in 1..=20 {
            let frames = distinct_frames(WIDTH, HEIGHT, 10, seed);
            assert_eq!(frames.len(), 10);
            assert!(frames.iter().all(|f| f.dimensions() == (WIDTH, HEIGHT)));
            let hashes: Vec<u64> = frames.iter().map(reference_dhash).collect();
            for i in 0..hashes.len() {
                for j in i + 1..hashes.len() {
                    nearest = nearest.min((hashes[i] ^ hashes[j]).count_ones());
                }
            }
        }
        println!("nearest distinct pair: {nearest} bits");
        assert!(nearest >= 16, "nearest distinct pair {nearest} bits");
    }

    #[test]
    fn write_produces_the_frames_and_a_truth_file_that_names_them() {
        let tmp = std::env::temp_dir().join(format!("keepers-bursts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(write(&tmp, 1).unwrap(), 19);
        let text = fs::read_to_string(tmp.join("truth.toml")).unwrap();
        let mut ids = Vec::new();
        for index in 0..18 {
            let bytes = fs::read(tmp.join(file_name(index))).unwrap();
            assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
            let id = truth::file_id(&bytes);
            assert!(text.contains(&format!("frame_id = \"{id}\"")), "{index}");
            assert!(text.contains(&format!("size_bytes = {}", bytes.len())));
            ids.push(id);
        }
        assert!(text.contains(&format!("shoot_id = \"{}\"", truth::shoot_id(&ids))));
        assert!(text.contains("settings_hash = \"8d543f4ea86421a4\""));
        assert!(text.contains("singletons = [12, 13, 14, 15]"));
        assert!(text.contains("members = [16, 17]"));
        assert!(text.contains("[[expected.scene]]\nid = \"s002\"\nfirst = 17\nlast = 17\n"));
        let again = std::env::temp_dir().join(format!("keepers-bursts-b-{}", std::process::id()));
        let _ = fs::remove_dir_all(&again);
        write(&again, 1).unwrap();
        assert_eq!(
            fs::read(again.join("IMG_0007.jpg")).unwrap(),
            fs::read(tmp.join("IMG_0007.jpg")).unwrap()
        );
        let _ = fs::remove_dir_all(&tmp);
        let _ = fs::remove_dir_all(&again);
    }
}
