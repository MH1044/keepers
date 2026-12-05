//! The `wedding-mini/` set (module 05): 40 JPEGs of 1536 × 1024 in three scenes, built so that
//! the automatic cull at the default settings, without models (hash-only grouping, faces not
//! checked), follows from the construction (`docs/modules/05-ranking-and-auto-cull.md`, Design
//! notes "`wedding-mini/` fixture").
//!
//! Every frame is made in four steps:
//!
//! 1. A background: the base scene drawn from the set's stream `set_seed(seed, "wedding-mini")`,
//!    one draw per distinct frame or burst in capture order, every channel mapped linearly from
//!    0..=255 into 20..=235 ([`compress`]), so nothing is clipped or crushed.
//! 2. The focus target, the same in every frame: a checkerboard of 8-pixel squares in greys 20
//!    and 235 over the 256 × 192 rectangle whose top-left corner is (160, 96), 16-pixel aligned.
//!    In the 1024 × 683 working image of module 02 it spans columns 106.7 to 277.3 and rows 64 to
//!    192, so it holds the whole of tile (1, 1) of the 8 × 8 grid (columns 128 to 255, rows 85 to
//!    169) with a margin of 21 working pixels on every side. The JPEG blocks (8 × 8, no chroma
//!    subsampling) that the tile and its Laplacian neighbours read lie inside the target, farther
//!    from its edge than any ladder blur reaches, so frames of equal blur decode to the same tile
//!    and have the same `tile_max`.
//! 3. The frame's blur: a Gaussian of σ from [`LADDER_SIGMAS_MILLI`] (step 0 is unblurred), or
//!    σ 8 for an out-of-focus fault (the generator's own `gaussian_blur`).
//! 4. For an exposure fault, +3 EV in linear light (`exposure_shift`), unblurred.
//!
//! Bursts are pixel-identical copies 0.2 s apart; every other frame is at least 4.4 s from its
//! neighbours; the three scenes are 120 s apart. File names follow capture order, so a frame's
//! index is its position in time. The generator's own tests measure, with module 02's sharpness,
//! motion and exposure transcribed and applied to the frames as the scan decodes them, every
//! margin the expected cull rests on, and check the expected cull of [`expected`] against the
//! rules of module 05 applied to those measurements.

use std::fs;
use std::io;
use std::path::Path;

use image::{Rgb, RgbImage};

use crate::blur;
use crate::bursts::settings_hash;
use crate::exif_writer::{self, ExifFields};
use crate::scene::{self, Rng};
use crate::truth::{self, Toml};
use crate::{JPEG_QUALITY, SCENE_HEIGHT, SCENE_WIDTH, encode_jpeg};

/// The set's folder name and the name its random stream is derived from.
pub const SET: &str = "wedding-mini";

/// Frame width and height: the size of the base scene.
pub const WIDTH: u32 = SCENE_WIDTH;
pub const HEIGHT: u32 = SCENE_HEIGHT;

/// The darkest and brightest channel value of a frame without an exposure fault.
pub const LOW: u8 = 20;
pub const HIGH: u8 = 235;

/// The focus target: its top-left corner, size and square size, in frame pixels.
pub const TARGET_X: u32 = 160;
pub const TARGET_Y: u32 = 96;
pub const TARGET_WIDTH: u32 = 256;
pub const TARGET_HEIGHT: u32 = 192;
pub const TARGET_SQUARE: u32 = 8;

/// The working-image tile the target holds, `(i, j)` in the 8 × 8 grid of module 02.
pub const TARGET_TILE: (u32, u32) = (1, 1);

/// The blur ladder of frames without a fault, in thousandths of a pixel, step 0 first.
pub const LADDER_SIGMAS_MILLI: [u32; 5] = [0, 400, 500, 600, 700];

/// The blur of an out-of-focus fault.
pub const OUT_OF_FOCUS_SIGMA_MILLI: u32 = 8_000;

/// The exposure shift of an overexposed fault, in thousandths of a stop.
pub const OVEREXPOSED_EV_MILLI: i32 = 3_000;

/// How a frame looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// A step of the blur ladder; step 0 is unblurred.
    Ladder(usize),
    /// Gaussian σ 8: expected `out_of_focus`.
    OutOfFocus,
    /// Unblurred and +3 EV: overexposed, not rejected at the default settings, ranked below the
    /// ladder.
    Overexposed,
}

impl Look {
    /// The Gaussian blur in thousandths of a pixel.
    pub fn sigma_milli(self) -> u32 {
        match self {
            Look::Ladder(step) => LADDER_SIGMAS_MILLI[step],
            Look::OutOfFocus => OUT_OF_FOCUS_SIGMA_MILLI,
            Look::Overexposed => 0,
        }
    }

    /// The exposure shift in thousandths of a stop.
    pub fn ev_milli(self) -> i32 {
        match self {
            Look::Overexposed => OVEREXPOSED_EV_MILLI,
            _ => 0,
        }
    }

    /// The name `truth.toml` gives it.
    pub fn name(self) -> String {
        match self {
            Look::Ladder(step) => format!("ladder {step}"),
            Look::OutOfFocus => "out of focus".to_string(),
            Look::Overexposed => "overexposed".to_string(),
        }
    }
}

/// One shot of a scene: a look and the number of copies (1 for a single frame, 2 or more for a
/// burst of pixel-identical copies).
type Item = (Look, usize);

const L0: Look = Look::Ladder(0);
const L1: Look = Look::Ladder(1);
const L2: Look = Look::Ladder(2);
const L3: Look = Look::Ladder(3);
const L4: Look = Look::Ladder(4);
const OOF: Look = Look::OutOfFocus;
const EV: Look = Look::Overexposed;

/// The three scenes, each a list of shots in capture order: 12, 14 and 14 frames.
pub const SCENES: [&[Item]; 3] = [
    &[
        (L0, 1),
        (L2, 1),
        (L1, 3),
        (OOF, 1),
        (L3, 1),
        (EV, 1),
        (L0, 1),
        (L4, 1),
        (L1, 1),
        (L2, 1),
    ],
    &[
        (L0, 1),
        (L0, 4),
        (L1, 1),
        (OOF, 1),
        (L3, 1),
        (L2, 1),
        (EV, 1),
        (L4, 1),
        (L1, 1),
        (OOF, 1),
        (L2, 1),
    ],
    &[
        (L2, 1),
        (L0, 1),
        (L3, 2),
        (L1, 1),
        (OOF, 1),
        (L0, 1),
        (L4, 1),
        (L2, 3),
        (L2, 1),
        (EV, 1),
        (L1, 1),
    ],
];

/// Each shot of a scene starts this long after the previous shot's start.
pub const SHOT_STEP_MS: u64 = 5_000;
/// Copies of a burst are this far apart.
pub const BURST_STEP_MS: u64 = 200;
/// A scene starts this long after the previous scene's last frame.
pub const SCENE_GAP_MS: u64 = 120_000;

pub const MAKE: &str = "Keepers Fixtures";
pub const MODEL: &str = "Generator 1";
pub const OFFSET: &str = "+01:00";

/// The capture date as `DateTimeOriginal` writes it and as the scan prints it.
const EXIF_DATE: &str = "2026:06:20";
const ISO_DATE: &str = "2026-06-20";
/// The timeline starts at 14:00:00.000 local time.
const START_MS: u64 = 14 * 3_600_000;

/// One frame of the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    /// The scene, 0 to 2.
    pub scene: usize,
    /// The background draw, in capture order (copies of a burst share one).
    pub draw: usize,
    /// How the frame looks.
    pub look: Look,
    /// The burst (0-based, in capture order) and the copy (0-based), for a burst copy.
    pub burst: Option<(usize, usize)>,
    /// Milliseconds after 14:00:00.000.
    pub offset_ms: u64,
}

/// The 40 frames in capture order.
pub fn timeline() -> Vec<Shot> {
    let mut shots: Vec<Shot> = Vec::new();
    let mut draw = 0;
    let mut burst = 0;
    let mut scene_start = 0u64;
    for (scene, items) in SCENES.iter().enumerate() {
        if let Some(last) = shots.last() {
            scene_start = last.offset_ms + SCENE_GAP_MS;
        }
        for (k, &(look, copies)) in items.iter().enumerate() {
            let start = scene_start + SHOT_STEP_MS * k as u64;
            for copy in 0..copies {
                shots.push(Shot {
                    scene,
                    draw,
                    look,
                    burst: (copies > 1).then_some((burst, copy)),
                    offset_ms: start + BURST_STEP_MS * copy as u64,
                });
            }
            draw += 1;
            if copies > 1 {
                burst += 1;
            }
        }
    }
    shots
}

/// The file name of the frame at `index` (0-based): `IMG_0001.jpg` onward.
pub fn file_name(index: usize) -> String {
    format!("IMG_{:04}.jpg", index + 1)
}

/// Hours, minutes, seconds and milliseconds of a timeline offset.
fn clock(offset_ms: u64) -> (u64, u64, u64, u64) {
    let t = START_MS + offset_ms;
    (t / 3_600_000, t / 60_000 % 60, t / 1_000 % 60, t % 1_000)
}

/// `DateTimeOriginal` of a timeline offset, `2026:06:20 HH:MM:SS`.
pub fn date_time_original(offset_ms: u64) -> String {
    let (h, m, s, _) = clock(offset_ms);
    format!("{EXIF_DATE} {h:02}:{m:02}:{s:02}")
}

/// The three-digit `SubSecTimeOriginal` of a timeline offset.
pub fn sub_sec_time_original(offset_ms: u64) -> String {
    format!("{:03}", clock(offset_ms).3)
}

/// The capture time the scan reports, `2026-06-20THH:MM:SS.mmm`.
pub fn capture_time(offset_ms: u64) -> String {
    let (h, m, s, ms) = clock(offset_ms);
    format!("{ISO_DATE}T{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// A channel value mapped linearly from 0..=255 into [`LOW`]..=[`HIGH`], rounded half up.
pub fn compress(value: u8) -> u8 {
    let span = u32::from(HIGH - LOW);
    (u32::from(LOW) + (u32::from(value) * span + 127) / 255) as u8
}

/// A background: the base scene drawn from `rng`, every channel compressed into 20..=235.
pub fn background(rng: &mut Rng) -> RgbImage {
    let mut img = scene::base_scene(WIDTH, HEIGHT, rng);
    for value in img.iter_mut() {
        *value = compress(*value);
    }
    img
}

/// Whether frame pixel `(x, y)` lies on the focus target, and its grey there.
pub fn target_value(x: u32, y: u32) -> Option<u8> {
    let inside = (TARGET_X..TARGET_X + TARGET_WIDTH).contains(&x)
        && (TARGET_Y..TARGET_Y + TARGET_HEIGHT).contains(&y);
    inside.then(|| {
        let square = (x - TARGET_X) / TARGET_SQUARE + (y - TARGET_Y) / TARGET_SQUARE;
        if square.is_multiple_of(2) { LOW } else { HIGH }
    })
}

/// A frame: the background with the focus target drawn over it, blurred and shifted as `look`
/// says.
pub fn frame_image(background: &RgbImage, look: Look) -> RgbImage {
    let mut img = background.clone();
    for y in TARGET_Y..TARGET_Y + TARGET_HEIGHT {
        for x in TARGET_X..TARGET_X + TARGET_WIDTH {
            let grey = target_value(x, y).expect("inside the target");
            img.put_pixel(x, y, Rgb([grey; 3]));
        }
    }
    let sigma = look.sigma_milli();
    if sigma > 0 {
        img = blur::gaussian_blur(&img, sigma);
    }
    let ev = look.ev_milli();
    if ev != 0 {
        img = scene::exposure_shift(&img, ev);
    }
    img
}

/// Builds every distinct image of `shots` from the stream `set_seed(seed, SET)`, one background
/// per draw in capture order, and hands each frame to `visit` (copies of a burst get the same
/// image), so the set never holds more than one image at a time.
pub fn build_each(
    shots: &[Shot],
    seed: u64,
    mut visit: impl FnMut(usize, &RgbImage) -> io::Result<()>,
) -> io::Result<()> {
    let mut rng = Rng::new(scene::set_seed(seed, SET));
    let mut current: Option<(usize, RgbImage)> = None;
    for (index, shot) in shots.iter().enumerate() {
        if current.as_ref().is_none_or(|(draw, _)| *draw != shot.draw) {
            let bg = background(&mut rng);
            current = Some((shot.draw, frame_image(&bg, shot.look)));
        }
        let (_, img) = current.as_ref().expect("built above");
        visit(index, img)?;
    }
    Ok(())
}

/// The expected automatic decision of one frame at the default settings without models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedFrame {
    /// `pick`, `reject` or `none`.
    pub flag: &'static str,
    /// The reason codes in the order module 05 lists them.
    pub reasons: Vec<&'static str>,
    /// For a not-best burst copy, the best member's index.
    pub best: Option<u32>,
    /// For a candidate of the keep target, its 1-based rank among its scene's candidates and
    /// their number.
    pub rank: Option<(u32, u32)>,
}

/// The scenes as `(id, first, last)`.
pub const EXPECTED_SCENES: [(&str, u32, u32); 3] =
    [("s001", 0, 11), ("s002", 12, 25), ("s003", 26, 39)];

/// The groups as `(id, members)`; the best of each is its first member.
pub const EXPECTED_GROUPS: [(&str, &[u32]); 4] = [
    ("g0001", &[2, 3, 4]),
    ("g0002", &[13, 14, 15, 16]),
    ("g0003", &[28, 29]),
    ("g0004", &[34, 35, 36]),
];

/// The canonical CullSettings of the defaults (Scope 7), as module 05's Design notes write them.
pub const DEFAULT_CULL_SETTINGS: &str = r#"{"burst_gap_s":2.0,"focus":"normal","keep_percent":30,"min_composite":0.6,"mode":"keep_percent","one_per_group":true,"per":"scene","reject_closed_eyes":true,"reject_exposure":false,"strictness":"normal","style":false,"version":1}"#;

/// The expected cull, worked out by hand from the construction and module 05's rules at the
/// default settings without models (faces not checked, so `eyes` is 1 and `face_focus` null):
///
/// - Components: `focus = min(1, tile_max / P90)`, P90 by nearest rank over the 40 frames (rank
///   `(9 · 40 + 9) / 10 = 36` of the ascending sort). Nine frames are unblurred (indices 0, 8,
///   12 to 16, 27, 32) and nothing has a larger `tile_max`, so ranks 32 to 40 hold the unblurred
///   value and P90 is it: unblurred frames have focus 1 and each ladder step a lower one, every
///   step above 0.40 with a margin. `exposure` is 1 for every frame without a fault (nothing
///   clipped or crushed, mean luma within 0.20 to 0.70) and 0 for the overexposed ones (more than
///   10% clipped). So the composite `0.5 focus + 0.5` falls step by step down the ladder, and the
///   overexposed frames (`0.5 focus + 0.3`) fall below the last step.
/// - Rules: no frame reaches anisotropy 3, so no `motion_blur`; the σ 8 frames (5, 18, 24, 31)
///   have focus far below 0.40: `out_of_focus`, rejected. Eyes do not count without faces and
///   exposure faults are not rejected at the defaults.
/// - Groups: the bursts are groups g0001 to g0004 (pixel-identical copies, 0.2 s apart); their
///   copies tie exactly, so the first is `best_in_group` and the others `not_best_in_group`
///   with `better_by: "order"`.
/// - Keep target: K = (30 n + 50) / 100 = 4 for every scene (n = 12, 14, 14); candidates by
///   composite, then index: s001 0, 8 | 2, 10 | 1, 11 | 6 | 9 | 7; s002 12, 13 | 17, 23 | 20,
///   25 | 19 | 22 | 21; s003 27, 32 | 30, 39 | 26, 34, 37 | 28 | 33 | 38. The first four of each
///   scene are `top_percent` picks, the rest `below_keep_target`; every boundary falls between
///   two ladder steps.
pub fn expected() -> Vec<ExpectedFrame> {
    let pick = |rank: u32, of: u32| ExpectedFrame {
        flag: "pick",
        reasons: vec!["top_percent"],
        best: None,
        rank: Some((rank, of)),
    };
    let none = |rank: u32, of: u32| ExpectedFrame {
        flag: "none",
        reasons: vec!["below_keep_target"],
        best: None,
        rank: Some((rank, of)),
    };
    let best_pick = |rank: u32, of: u32| ExpectedFrame {
        flag: "pick",
        reasons: vec!["best_in_group", "top_percent"],
        best: None,
        rank: Some((rank, of)),
    };
    let best_none = |rank: u32, of: u32| ExpectedFrame {
        flag: "none",
        reasons: vec!["best_in_group", "below_keep_target"],
        best: None,
        rank: Some((rank, of)),
    };
    let copy = |best: u32| ExpectedFrame {
        flag: "reject",
        reasons: vec!["not_best_in_group"],
        best: Some(best),
        rank: None,
    };
    let out_of_focus = || ExpectedFrame {
        flag: "reject",
        reasons: vec!["out_of_focus"],
        best: None,
        rank: None,
    };
    vec![
        // s001: n 12, K 4, 9 candidates.
        pick(1, 9),
        none(5, 9),
        best_pick(3, 9),
        copy(2),
        copy(2),
        out_of_focus(),
        none(7, 9),
        none(9, 9),
        pick(2, 9),
        none(8, 9),
        pick(4, 9),
        none(6, 9),
        // s002: n 14, K 4, 9 candidates.
        pick(1, 9),
        best_pick(2, 9),
        copy(13),
        copy(13),
        copy(13),
        pick(3, 9),
        out_of_focus(),
        none(7, 9),
        none(5, 9),
        none(9, 9),
        none(8, 9),
        pick(4, 9),
        out_of_focus(),
        none(6, 9),
        // s003: n 14, K 4, 10 candidates.
        none(5, 10),
        pick(1, 10),
        best_none(8, 10),
        copy(28),
        pick(3, 10),
        out_of_focus(),
        pick(2, 10),
        none(9, 10),
        best_none(6, 10),
        copy(34),
        copy(34),
        none(7, 10),
        none(10, 10),
        pick(4, 10),
    ]
}

/// One frame as written.
pub struct Written {
    pub file: String,
    pub frame_id: String,
    pub size_bytes: usize,
}

/// Writes the 40 JPEGs and `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let shots = timeline();
    let mut written = Vec::new();
    build_each(&shots, seed, |index, img| {
        let shot = &shots[index];
        let date = date_time_original(shot.offset_ms);
        let sub_sec = sub_sec_time_original(shot.offset_ms);
        let exif = ExifFields {
            make: MAKE,
            model: MODEL,
            orientation: 1,
            date_time_original: &date,
            sub_sec_time_original: &sub_sec,
            offset_time_original: OFFSET,
        };
        let bytes = exif_writer::insert_app1(&encode_jpeg(img)?, &exif);
        let file = file_name(index);
        fs::write(dir.join(&file), &bytes)?;
        written.push(Written {
            file,
            frame_id: truth::file_id(&bytes),
            size_bytes: bytes.len(),
        });
        Ok(())
    })?;
    fs::write(dir.join("truth.toml"), truth_text(seed, &shots, &written))?;
    Ok(written.len() + 1)
}

/// The text of `truth.toml`.
pub fn truth_text(seed: u64, shots: &[Shot], written: &[Written]) -> String {
    let frame_ids: Vec<String> = written.iter().map(|w| w.frame_id.clone()).collect();
    let expected = expected();
    let (working_width, working_height) = truth::scaled(WIDTH, HEIGHT, 1024);
    let mut t = Toml::new(
        "Facts the wedding-mini set was built from. Expected results come from these, never from\n\
         running Keepers. Every frame is a background (the base scene drawn from the stream\n\
         set_seed(seed, \"wedding-mini\"), one draw per distinct frame or burst in capture order,\n\
         every channel mapped linearly into 20..235) with the focus target drawn over it (a\n\
         checkerboard of 8 px squares in greys 20 and 235 over the 256 x 192 rectangle at\n\
         (160, 96)), then blurred with the generator's gaussian_blur by blur_sigma_milli and\n\
         shifted by ev_milli in linear light. Burst copies are pixel-identical, 0.2 s apart;\n\
         other frames are at least 4.4 s apart; scenes are 120 s apart. File names follow\n\
         capture order.",
    );
    t.int("schema", 1);
    t.str("set", SET);
    t.int("seed", seed as i64);
    t.int("width", i64::from(WIDTH));
    t.int("height", i64::from(HEIGHT));
    t.int("working_width", i64::from(working_width));
    t.int("working_height", i64::from(working_height));
    t.int("jpeg_quality", i64::from(JPEG_QUALITY));
    t.int("frame_count", written.len() as i64);
    t.str("shoot_id", &truth::shoot_id(&frame_ids));
    t.strs(
        "frame_ids",
        &frame_ids.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    t.table("[exif]");
    t.str("make", MAKE);
    t.str("model", MODEL);
    t.int("orientation", 1);
    t.str("offset_time_original", OFFSET);
    t.table("[target]");
    t.comment(
        "The focus target in frame pixels, and the working-image tile it holds (i, j of the\n\
         8 x 8 grid of module 02: columns 128 to 255, rows 85 to 169 of the 1024 x 683 image).",
    );
    t.int("x", i64::from(TARGET_X));
    t.int("y", i64::from(TARGET_Y));
    t.int("width", i64::from(TARGET_WIDTH));
    t.int("height", i64::from(TARGET_HEIGHT));
    t.int("square", i64::from(TARGET_SQUARE));
    t.ints("values", &[i64::from(LOW), i64::from(HIGH)]);
    t.ints(
        "tile",
        &[i64::from(TARGET_TILE.0), i64::from(TARGET_TILE.1)],
    );
    t.table("[ladder]");
    t.comment("The blur of each ladder step in thousandths of a pixel, step 0 first.");
    let sigmas: Vec<i64> = LADDER_SIGMAS_MILLI.iter().map(|&s| i64::from(s)).collect();
    t.ints("sigma_milli", &sigmas);
    t.int(
        "out_of_focus_sigma_milli",
        i64::from(OUT_OF_FOCUS_SIGMA_MILLI),
    );
    t.int("overexposed_ev_milli", i64::from(OVEREXPOSED_EV_MILLI));
    for (index, ((shot, w), e)) in shots.iter().zip(written).zip(&expected).enumerate() {
        let time = capture_time(shot.offset_ms);
        t.table("[[frame]]");
        t.int("index", index as i64);
        t.str("file", &w.file);
        t.str("frame_id", &w.frame_id);
        t.int("size_bytes", w.size_bytes as i64);
        t.str("capture_time", &time);
        t.int("capture_ms", truth::capture_ms(&time));
        t.str("date_time_original", &date_time_original(shot.offset_ms));
        t.str(
            "sub_sec_time_original",
            &sub_sec_time_original(shot.offset_ms),
        );
        t.str("scene", EXPECTED_SCENES[shot.scene].0);
        t.int("draw", shot.draw as i64);
        t.str("content", &shot.look.name());
        if let Look::Ladder(step) = shot.look {
            t.int("ladder_step", step as i64);
        }
        t.int("blur_sigma_milli", i64::from(shot.look.sigma_milli()));
        t.int("ev_milli", i64::from(shot.look.ev_milli()));
        if let Some((burst, copy)) = shot.burst {
            t.str("burst", EXPECTED_GROUPS[burst].0);
            t.int("burst_copy", copy as i64);
        }
        t.str("expected_flag", e.flag);
        t.strs("expected_reasons", &e.reasons);
        if let Some(best) = e.best {
            t.int("expected_best", i64::from(best));
        }
        if let Some((rank, of)) = e.rank {
            t.int("expected_rank", i64::from(rank));
            t.int("expected_of", i64::from(of));
        }
    }
    t.table("[expected]");
    t.comment(
        "At the default settings without models (docs/modules/05-ranking-and-auto-cull.md, the\n\
         rules applied by hand to the construction above): hash-only grouping, faces not checked.\n\
         K = (30 n + 50) / 100 per scene, n every frame of the scene.",
    );
    t.str("grouping", "hash_only");
    t.str("settings", DEFAULT_CULL_SETTINGS);
    t.str("settings_hash", &settings_hash(DEFAULT_CULL_SETTINGS));
    let count = |flag: &str| expected.iter().filter(|e| e.flag == flag).count() as i64;
    t.int("pick", count("pick"));
    t.int("reject", count("reject"));
    t.int("none", count("none"));
    for (id, first, last) in EXPECTED_SCENES {
        let n = i64::from(last - first + 1);
        t.table("[[expected.scene]]");
        t.str("id", id);
        t.int("first", i64::from(first));
        t.int("last", i64::from(last));
        t.int("keep", (30 * n + 50) / 100);
    }
    for (id, members) in EXPECTED_GROUPS {
        let members: Vec<i64> = members.iter().map(|&i| i64::from(i)).collect();
        t.table("[[expected.group]]");
        t.str("id", id);
        t.ints("members", &members);
        t.int("best", members[0]);
    }
    t.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    use image::imageops::{self, FilterType};

    /// Module 02, Scope 1 and "Behaviour fixed at planning", transcribed for checking the
    /// construction: luma `(54R + 183G + 19B + 128) >> 8` over 255 on the working image.
    struct Plane {
        w: usize,
        h: usize,
        v: Vec<f64>,
    }

    impl Plane {
        fn of(img: &RgbImage) -> Plane {
            let (w, h) = (img.width() as usize, img.height() as usize);
            let v = img
                .pixels()
                .map(|p| {
                    let [r, g, b] = p.0;
                    let y = (54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128) >> 8;
                    f64::from(y) / 255.0
                })
                .collect();
            Plane { w, h, v }
        }

        fn p(&self, x: usize, y: usize) -> f64 {
            self.v[y * self.w + x]
        }

        fn interior(&self, x: usize, y: usize) -> bool {
            x >= 1 && y >= 1 && x + 2 <= self.w && y + 2 <= self.h
        }

        fn laplacian(&self, x: usize, y: usize) -> f64 {
            self.p(x - 1, y) + self.p(x + 1, y) + self.p(x, y - 1) + self.p(x, y + 1)
                - 4.0 * self.p(x, y)
        }

        fn sobel(&self, x: usize, y: usize) -> (f64, f64) {
            let gx = (self.p(x + 1, y - 1) + 2.0 * self.p(x + 1, y) + self.p(x + 1, y + 1))
                - (self.p(x - 1, y - 1) + 2.0 * self.p(x - 1, y) + self.p(x - 1, y + 1));
            let gy = (self.p(x - 1, y - 1) + 2.0 * self.p(x, y - 1) + self.p(x + 1, y - 1))
                - (self.p(x - 1, y + 1) + 2.0 * self.p(x, y + 1) + self.p(x + 1, y + 1));
            (gx, gy)
        }
    }

    /// Population variance in two passes.
    fn variance(values: &[f64]) -> f64 {
        if values.is_empty() {
            return 0.0;
        }
        let n = values.len() as f64;
        let mean = values.iter().sum::<f64>() / n;
        values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n
    }

    /// Module 02 Scope 2: the Laplacian variance of every tile of the 8 × 8 grid, `[j][i]`.
    fn tile_variances(p: &Plane) -> [[f64; 8]; 8] {
        let (tw, th) = (p.w / 8, p.h / 8);
        let mut out = [[0.0; 8]; 8];
        for (j, row) in out.iter_mut().enumerate() {
            for (i, cell) in row.iter_mut().enumerate() {
                let mut values = Vec::new();
                for y in j * th..(j + 1) * th {
                    for x in i * tw..(i + 1) * tw {
                        if p.interior(x, y) {
                            values.push(p.laplacian(x, y));
                        }
                    }
                }
                *cell = variance(&values);
            }
        }
        out
    }

    /// Module 02 Scope 3: `λ1 / max(λ2, 1e-12)` of the structure tensor of the Sobel gradients.
    fn anisotropy(p: &Plane) -> f64 {
        let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
        for y in 1..p.h - 1 {
            for x in 1..p.w - 1 {
                let (gx, gy) = p.sobel(x, y);
                sxx += gx * gx;
                syy += gy * gy;
                sxy += gx * gy;
            }
        }
        let half = (sxx + syy) / 2.0;
        let root = (((sxx - syy) / 2.0) * ((sxx - syy) / 2.0) + sxy * sxy).sqrt();
        (half + root) / (half - root).max(1e-12)
    }

    /// Module 02 Scope 4: mean luma, and the clipped and crushed percentages.
    fn exposure(img: &RgbImage) -> (f64, f64, f64) {
        let n = f64::from(img.width() * img.height());
        let (mut sum, mut clip, mut crush) = (0u64, 0u64, 0u64);
        for p in img.pixels() {
            let [r, g, b] = p.0;
            let y = (54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128) >> 8;
            sum += u64::from(y);
            if r.max(g).max(b) >= 250 {
                clip += 1;
            }
            if y <= 5 {
                crush += 1;
            }
        }
        (
            sum as f64 / 255.0 / n,
            100.0 * clip as f64 / n,
            100.0 * crush as f64 / n,
        )
    }

    /// The working image of module 02: the JPEG as the scan decodes it, resized to a 1024 px long
    /// edge with `Triangle`.
    fn working(img: &RgbImage) -> RgbImage {
        let bytes = encode_jpeg(img).unwrap();
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let (w, h) = truth::scaled(WIDTH, HEIGHT, 1024);
        imageops::resize(&decoded, w, h, FilterType::Triangle)
    }

    /// What module 02 and module 04 measure on one frame, as far as the cull reads it.
    #[derive(Clone, Debug)]
    struct Measured {
        tiles: [[f64; 8]; 8],
        tile_max: f64,
        anisotropy: f64,
        mean_luma: f64,
        clip_high_pct: f64,
        crush_low_pct: f64,
        dhash: u64,
    }

    fn measure(img: &RgbImage) -> Measured {
        let w = working(img);
        let p = Plane::of(&w);
        let tiles = tile_variances(&p);
        let tile_max = tiles.iter().flatten().fold(0.0f64, |a, &b| a.max(b));
        let (mean_luma, clip_high_pct, crush_low_pct) = exposure(&w);
        Measured {
            tiles,
            tile_max,
            anisotropy: anisotropy(&p),
            mean_luma,
            clip_high_pct,
            crush_low_pct,
            dhash: crate::bursts::reference_dhash(&w),
        }
    }

    /// Every frame of the set at seed 1, measured on its image as the scan decodes it, in index
    /// order. Copies of a burst are built from one image (the write test checks that their
    /// files decode to the same pixels), so each image is measured once.
    fn measured() -> &'static [Measured] {
        static SET: std::sync::OnceLock<Vec<Measured>> = std::sync::OnceLock::new();
        SET.get_or_init(|| {
            let shots = timeline();
            let mut out: Vec<Measured> = Vec::new();
            build_each(&shots, 1, |index, img| {
                let same_draw = index > 0 && shots[index - 1].draw == shots[index].draw;
                let m = if same_draw {
                    out[index - 1].clone()
                } else {
                    measure(img)
                };
                out.push(m);
                Ok(())
            })
            .unwrap();
            out
        })
    }

    /// Nearest-rank P90 (module 05, Design notes): the value at rank `(9n + 9) / 10` of the
    /// ascending sort.
    fn p90(values: &[f64]) -> f64 {
        let mut sorted = values.to_vec();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        // (9n + 9) / 10 in integers is ⌈0.9 n⌉.
        sorted[(9 * sorted.len()).div_ceil(10) - 1]
    }

    /// Module 05 Scope 1 and 2 without faces: focus, exposure and the composite of every frame.
    fn components(m: &[Measured]) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let tile_max: Vec<f64> = m.iter().map(|x| x.tile_max).collect();
        let p90 = p90(&tile_max);
        let focus: Vec<f64> = tile_max
            .iter()
            .map(|t| (t / p90.max(1e-9)).min(1.0))
            .collect();
        let exposure: Vec<f64> = m
            .iter()
            .map(|x| {
                let off = ((x.mean_luma - 0.45).abs() - 0.25).max(0.0);
                (1.0 - x.clip_high_pct / 10.0 - x.crush_low_pct / 40.0 - off).clamp(0.0, 1.0)
            })
            .collect();
        let composite: Vec<f64> = focus
            .iter()
            .zip(&exposure)
            .map(|(f, e)| 0.5 * f + 0.2 * e + 0.3)
            .collect();
        (focus, exposure, composite)
    }

    /// Module 05 Scope 3 to 6 at the default settings without faces (focus normal: T 0.40,
    /// M 0.60; eyes and exposure rules do not fire; one per group; 30% per scene), applied to the
    /// measurements: the flags, reason codes, best members and ranks of every frame.
    fn reference_cull(shots: &[Shot], m: &[Measured]) -> Vec<ExpectedFrame> {
        let n = shots.len();
        let (focus, _, composite) = components(m);
        let mut out: Vec<ExpectedFrame> = (0..n)
            .map(|_| ExpectedFrame {
                flag: "none",
                reasons: Vec::new(),
                best: None,
                rank: None,
            })
            .collect();
        let mut rejected = vec![false; n];
        for i in 0..n {
            if m[i].anisotropy >= 3.0 && focus[i] < 0.60 {
                out[i].reasons.push("motion_blur");
            } else if focus[i] < 0.40 {
                out[i].reasons.push("out_of_focus");
            }
            if !out[i].reasons.is_empty() {
                out[i].flag = "reject";
                rejected[i] = true;
            }
        }
        let bursts = shots.iter().filter_map(|s| s.burst).map(|b| b.0).max();
        for burst in 0..bursts.map_or(0, |b| b + 1) {
            let alive: Vec<usize> = (0..n)
                .filter(|&i| shots[i].burst.is_some_and(|b| b.0 == burst) && !rejected[i])
                .collect();
            let Some(&first) = alive.first() else {
                continue;
            };
            let best = alive.iter().fold(
                first,
                |b, &i| {
                    if composite[i] > composite[b] { i } else { b }
                },
            );
            for &i in &alive {
                if i == best {
                    out[i].reasons.push("best_in_group");
                } else {
                    out[i].reasons.push("not_best_in_group");
                    out[i].flag = "reject";
                    out[i].best = Some(best as u32);
                    rejected[i] = true;
                }
            }
        }
        for scene in 0..SCENES.len() {
            let members: Vec<usize> = (0..n).filter(|&i| shots[i].scene == scene).collect();
            let keep = ((30 * members.len() + 50) / 100).max(1);
            let mut candidates: Vec<usize> =
                members.into_iter().filter(|&i| !rejected[i]).collect();
            candidates.sort_by(|&a, &b| {
                composite[b]
                    .partial_cmp(&composite[a])
                    .unwrap()
                    .then(a.cmp(&b))
            });
            let of = candidates.len() as u32;
            for (r, &i) in candidates.iter().enumerate() {
                out[i].rank = Some((r as u32 + 1, of));
                if r < keep {
                    out[i].flag = "pick";
                    out[i].reasons.push("top_percent");
                } else {
                    out[i].reasons.push("below_keep_target");
                }
            }
        }
        out
    }

    #[test]
    fn the_timeline_follows_the_design_notes() {
        let shots = timeline();
        assert_eq!(shots.len(), 40);
        let per_scene: Vec<usize> = (0..3)
            .map(|s| shots.iter().filter(|x| x.scene == s).count())
            .collect();
        assert_eq!(per_scene, [12, 14, 14]);
        for (scene, (_, first, last)) in EXPECTED_SCENES.iter().enumerate() {
            assert_eq!(shots[*first as usize].scene, scene);
            assert_eq!(shots[*last as usize].scene, scene);
        }
        for pair in shots.windows(2) {
            let gap = pair[1].offset_ms - pair[0].offset_ms;
            if pair[0].scene != pair[1].scene {
                assert_eq!(gap, SCENE_GAP_MS, "scenes are 120 s apart");
            } else if pair[0].draw == pair[1].draw {
                assert_eq!(gap, BURST_STEP_MS, "copies are 0.2 s apart");
            } else {
                assert!(gap >= 3_000, "other frames at least 3 s apart: {gap}");
                assert!(gap <= 60_000, "no scene cut inside a scene: {gap}");
            }
        }
        // Copies of one draw are exactly the bursts, in capture order.
        let mut groups: Vec<Vec<u32>> = Vec::new();
        for (i, shot) in shots.iter().enumerate() {
            match shot.burst {
                Some((burst, copy)) => {
                    if copy == 0 {
                        assert_eq!(groups.len(), burst);
                        groups.push(Vec::new());
                    }
                    groups[burst].push(i as u32);
                }
                None => assert!(shots.iter().filter(|s| s.draw == shot.draw).count() == 1),
            }
        }
        let groups_expected: Vec<Vec<u32>> = EXPECTED_GROUPS.iter().map(|g| g.1.to_vec()).collect();
        assert_eq!(groups, groups_expected);
        assert_eq!(shots.last().unwrap().draw, 31, "32 backgrounds");
        assert_eq!(
            shots[5].look,
            Look::OutOfFocus,
            "frame 5 is an automatic reject"
        );
        let unblurred = shots.iter().filter(|s| s.look == Look::Ladder(0)).count();
        assert_eq!(unblurred, 9, "at least five unblurred frames");
        assert_eq!(expected().len(), 40);
        assert_eq!(file_name(0), "IMG_0001.jpg");
        assert_eq!(file_name(39), "IMG_0040.jpg");
        assert_eq!(capture_time(0), "2026-06-20T14:00:00.000");
        assert_eq!(capture_time(shots[3].offset_ms), "2026-06-20T14:00:10.200");
        assert_eq!(capture_time(shots[12].offset_ms), "2026-06-20T14:02:45.000");
        assert_eq!(capture_time(shots[26].offset_ms), "2026-06-20T14:05:35.000");
        assert_eq!(
            date_time_original(shots[4].offset_ms),
            "2026:06:20 14:00:10"
        );
        assert_eq!(sub_sec_time_original(shots[4].offset_ms), "400");
    }

    #[test]
    fn backgrounds_stay_within_20_to_235_and_the_target_is_a_checkerboard() {
        assert_eq!(compress(0), LOW);
        assert_eq!(compress(255), HIGH);
        assert_eq!(compress(128), 128);
        assert!(
            (0..=255u8)
                .map(compress)
                .collect::<Vec<_>>()
                .windows(2)
                .all(|w| w[0] <= w[1])
        );
        let bg = background(&mut Rng::new(3));
        assert!(bg.iter().all(|&v| (LOW..=HIGH).contains(&v)));
        for value in [TARGET_X, TARGET_Y, TARGET_WIDTH, TARGET_HEIGHT] {
            assert_eq!(value % 16, 0, "16-pixel aligned");
        }
        assert_eq!(target_value(TARGET_X, TARGET_Y), Some(LOW));
        assert_eq!(target_value(TARGET_X + 7, TARGET_Y + 7), Some(LOW));
        assert_eq!(target_value(TARGET_X + 8, TARGET_Y), Some(HIGH));
        assert_eq!(target_value(TARGET_X, TARGET_Y + 8), Some(HIGH));
        assert_eq!(target_value(TARGET_X + 8, TARGET_Y + 8), Some(LOW));
        assert_eq!(target_value(TARGET_X - 1, TARGET_Y), None);
        assert_eq!(target_value(TARGET_X + TARGET_WIDTH, TARGET_Y), None);
        assert_eq!(target_value(TARGET_X, TARGET_Y + TARGET_HEIGHT), None);
        let img = frame_image(&bg, Look::Ladder(0));
        assert_eq!(img.get_pixel(TARGET_X + 9, TARGET_Y + 1).0, [HIGH; 3]);
        assert_eq!(img.get_pixel(0, 0), bg.get_pixel(0, 0));
    }

    /// The pixels tile (1, 1) and its Laplacian neighbours read lie inside the target: the
    /// working columns 127 to 256 and rows 84 to 170 read, through the `Triangle` resize
    /// (support one source step either side of the sample centre `(x + 0.5) × scale`), frame
    /// columns 189 to 386 and rows 125 to 257; the 8 × 8 JPEG blocks holding those span columns
    /// 184 to 391 and rows 120 to 263; the largest ladder blur (σ 0.7, radius ⌈3σ⌉ = 3) reaches
    /// 3 pixels further. The target spans columns 160 to 415 and rows 96 to 287, 21 pixels beyond
    /// on every side.
    #[test]
    fn the_target_holds_a_whole_working_tile_with_a_margin() {
        let (ww, wh) = truth::scaled(WIDTH, HEIGHT, 1024);
        assert_eq!((ww, wh), (1024, 683));
        let (tw, th) = (ww / 8, wh / 8);
        let (i, j) = TARGET_TILE;
        let columns = (i * tw - 1, (i + 1) * tw);
        let rows = (j * th - 1, (j + 1) * th);
        assert_eq!((columns, rows), ((127, 256), (84, 170)));
        let reach = |lo: u32, hi: u32, from: u32, to: u32| -> (u32, u32) {
            let scale = f64::from(from) / f64::from(to);
            let first = libm::floor((f64::from(lo) + 0.5) * scale - scale) as u32;
            let last = libm::ceil((f64::from(hi) + 0.5) * scale + scale) as u32 - 1;
            (first, last)
        };
        let (x0, x1) = reach(columns.0, columns.1, WIDTH, ww);
        let (y0, y1) = reach(rows.0, rows.1, HEIGHT, wh);
        assert_eq!(((x0, x1), (y0, y1)), ((189, 386), (125, 257)));
        let blocks = |lo: u32, hi: u32| (lo / 8 * 8, hi / 8 * 8 + 7);
        let (bx0, bx1) = blocks(x0, x1);
        let (by0, by1) = blocks(y0, y1);
        assert_eq!(((bx0, bx1), (by0, by1)), ((184, 391), (120, 263)));
        let largest = *LADDER_SIGMAS_MILLI.iter().max().unwrap();
        let radius = libm::ceil(3.0 * f64::from(largest) / 1_000.0) as u32;
        assert_eq!(radius, 3);
        let margins = [
            bx0 - radius - TARGET_X,
            TARGET_X + TARGET_WIDTH - 1 - (bx1 + radius),
            by0 - radius - TARGET_Y,
            TARGET_Y + TARGET_HEIGHT - 1 - (by1 + radius),
        ];
        assert_eq!(margins, [21, 21, 21, 21]);
    }

    /// The margins the expected cull rests on, measured at seed 1 on every frame as the scan
    /// decodes it (JPEG at quality 95, resized to 1024 × 683 with `Triangle`) with module 02's
    /// sharpness, motion and exposure transcribed above. Measured: the target tile is the
    /// largest tile of every frame without a σ 8 blur, and the largest tile clear of the target
    /// is at most 2.2% of it; ladder focus 1, 0.869, 0.702, 0.560, 0.467 (steps at least 0.093
    /// apart, the last 0.067 above 0.40), the same for every background; σ 8 frames at most
    /// 0.0002; overexposed frames focus 0.764 with at least 97% clipped (exposure 0), composite
    /// 0.682 against 0.733 for the last ladder step; anisotropy at most 1.15; frames without a
    /// fault have nothing clipped or crushed and mean luma 0.47 to 0.53.
    #[test]
    fn the_margins_the_expected_cull_rests_on() {
        let shots = timeline();
        let m = measured();
        let (focus, exposure, composite) = components(m);
        let unblurred = m[0].tile_max;
        // Frames of equal blur have equal tile_max, exactly; the target tile is their largest.
        let mut step_focus = [0.0f64; 5];
        let mut overexposed: Option<(f64, f64)> = None;
        let (mut most_anisotropic, mut clearest, mut sharpest_fault) = (0.0f64, 0.0f64, 0.0f64);
        let (mut darkest, mut brightest, mut least_clipped) = (1.0f64, 0.0f64, 100.0f64);
        for (i, shot) in shots.iter().enumerate() {
            let target = m[i].tiles[TARGET_TILE.1 as usize][TARGET_TILE.0 as usize];
            match shot.look {
                Look::Ladder(step) => {
                    assert_eq!(
                        m[i].tile_max, target,
                        "frame {i}: the target tile is the largest"
                    );
                    if step_focus[step] == 0.0 {
                        step_focus[step] = m[i].tile_max / unblurred;
                    }
                    assert_eq!(m[i].tile_max / unblurred, step_focus[step], "frame {i}");
                    assert_eq!(m[i].clip_high_pct, 0.0, "frame {i}");
                    assert_eq!(m[i].crush_low_pct, 0.0, "frame {i}");
                    assert!(
                        (0.20..=0.70).contains(&m[i].mean_luma),
                        "frame {i}: {}",
                        m[i].mean_luma
                    );
                    assert_eq!(exposure[i], 1.0, "frame {i}");
                    darkest = darkest.min(m[i].mean_luma);
                    brightest = brightest.max(m[i].mean_luma);
                }
                Look::Overexposed => {
                    assert_eq!(
                        m[i].tile_max, target,
                        "frame {i}: the target tile is the largest"
                    );
                    let seen = (focus[i], composite[i]);
                    assert_eq!(*overexposed.get_or_insert(seen), seen, "frame {i}");
                    assert!(
                        m[i].clip_high_pct > 10.0,
                        "frame {i}: {}",
                        m[i].clip_high_pct
                    );
                    assert_eq!(exposure[i], 0.0, "frame {i}");
                    least_clipped = least_clipped.min(m[i].clip_high_pct);
                }
                Look::OutOfFocus => {
                    assert!(focus[i] <= 0.01, "frame {i}: {}", focus[i]);
                    sharpest_fault = sharpest_fault.max(focus[i]);
                    assert_eq!(exposure[i], 1.0, "frame {i}");
                }
            }
            if shot.look != Look::OutOfFocus {
                let clear = m[i]
                    .tiles
                    .iter()
                    .enumerate()
                    .flat_map(|(j, row)| row.iter().enumerate().map(move |(t, v)| (t, j, *v)))
                    .filter(|&(t, j, _)| t > 2 || j > 2)
                    .map(|(_, _, v)| v)
                    .fold(0.0f64, f64::max);
                assert!(clear <= 0.05 * m[i].tile_max, "frame {i}: {clear}");
                clearest = clearest.max(clear / m[i].tile_max);
            }
            assert!(
                m[i].anisotropy < 2.0,
                "frame {i}: anisotropy {}",
                m[i].anisotropy
            );
            most_anisotropic = most_anisotropic.max(m[i].anisotropy);
        }
        println!("ladder focus {step_focus:?}, overexposed {overexposed:?}");
        println!(
            "anisotropy at most {most_anisotropic}, clear tiles at most {clearest} of the target, \
             sigma 8 focus at most {sharpest_fault}, mean luma {darkest} to {brightest}, \
             overexposed clipped at least {least_clipped}%"
        );
        assert_eq!(step_focus[0], 1.0);
        for pair in step_focus.windows(2) {
            assert!(pair[0] - pair[1] >= 0.05, "{step_focus:?}");
        }
        assert!(step_focus[4] >= 0.45, "{step_focus:?}");
        // At the strict focus setting (T 0.55) steps 0 to 3 stay in focus and step 4 does not.
        assert!(step_focus[3] >= 0.555, "{step_focus:?}");
        assert!(step_focus[4] <= 0.545, "{step_focus:?}");
        let (ev_focus, ev_composite) = overexposed.unwrap();
        assert!(ev_focus >= 0.45, "{ev_focus}");
        let last_step = 0.5 * step_focus[4] + 0.5;
        assert!(
            ev_composite + 0.02 <= last_step,
            "{ev_composite} {last_step}"
        );
        // P90 over the 40 frames is the unblurred value.
        let tile_max: Vec<f64> = m.iter().map(|x| x.tile_max).collect();
        assert_eq!(p90(&tile_max), unblurred);
        assert!(tile_max.iter().all(|&t| t <= unblurred));
    }

    /// Distinct frames lie far beyond the hash candidate's 12 bits from each other (module 04,
    /// Scope 3), so only the bursts group; copies of a burst are one image. Measured with the
    /// reference dHash on the working images: the nearest two distinct frames are 17 bits apart.
    #[test]
    fn distinct_frames_are_far_apart_by_dhash() {
        let shots = timeline();
        let m = measured();
        let mut nearest = u32::MAX;
        for i in 0..shots.len() {
            for j in i + 1..shots.len() {
                let d = (m[i].dhash ^ m[j].dhash).count_ones();
                if shots[i].draw == shots[j].draw {
                    assert_eq!(d, 0);
                } else {
                    nearest = nearest.min(d);
                }
            }
        }
        println!("nearest distinct pair: {nearest} bits");
        assert!(nearest > 14, "nearest distinct pair {nearest} bits");
    }

    /// The hand-written expected cull of [`expected`] is what module 05's rules give on the
    /// measurements, and every keep-target boundary falls between two ladder steps: the last
    /// pick of each scene is at least 0.04 above the first candidate left out (measured 0.083 in
    /// each scene: half the focus step from 0.869 to 0.702).
    #[test]
    fn the_expected_cull_follows_from_the_rules_applied_to_the_measurements() {
        let shots = timeline();
        let m = measured();
        let reference = reference_cull(&shots, m);
        assert_eq!(reference, expected());
        let (_, _, composite) = components(m);
        for scene in 0..SCENES.len() {
            let mut picked = f64::INFINITY;
            let mut left = f64::NEG_INFINITY;
            for (i, e) in expected().iter().enumerate() {
                if shots[i].scene != scene || e.rank.is_none() {
                    continue;
                }
                if e.flag == "pick" {
                    picked = picked.min(composite[i]);
                } else {
                    left = left.max(composite[i]);
                }
            }
            assert!(picked - left >= 0.04, "scene {scene}: {picked} {left}");
        }
    }

    #[test]
    fn the_settings_hash_of_the_defaults_is_the_one_the_design_notes_state() {
        assert_eq!(settings_hash(DEFAULT_CULL_SETTINGS), "689dbfbc94876b60");
    }

    #[test]
    fn write_produces_the_frames_and_a_truth_file_that_names_them() {
        let tmp = std::env::temp_dir().join(format!("keepers-wedding-mini-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(write(&tmp, 1).unwrap(), 41);
        let text = fs::read_to_string(tmp.join("truth.toml")).unwrap();
        let mut ids = Vec::new();
        for index in 0..40 {
            let bytes = fs::read(tmp.join(file_name(index))).unwrap();
            assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
            let id = truth::file_id(&bytes);
            assert!(text.contains(&format!("frame_id = \"{id}\"")), "{index}");
            assert!(text.contains(&format!("size_bytes = {}", bytes.len())));
            ids.push(id);
        }
        let unique: std::collections::BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), 40, "every frame has its own id");
        assert!(text.contains(&format!("shoot_id = \"{}\"", truth::shoot_id(&ids))));
        assert!(text.contains("settings_hash = \"689dbfbc94876b60\""));
        assert!(text.contains("pick = 12\nreject = 12\nnone = 16\n"));
        assert!(text.contains(
            "[[expected.group]]\nid = \"g0002\"\nmembers = [13, 14, 15, 16]\nbest = 13\n"
        ));
        assert!(
            text.contains("[[expected.scene]]\nid = \"s003\"\nfirst = 26\nlast = 39\nkeep = 4\n")
        );
        assert!(text.contains("index = 5\nfile = \"IMG_0006.jpg\""));
        // Copies of a burst differ in their EXIF times only: their pixels decode identically.
        let decode = |index: usize| {
            let bytes = fs::read(tmp.join(file_name(index))).unwrap();
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
                .unwrap()
                .to_rgb8()
        };
        for (_, members) in EXPECTED_GROUPS {
            let first = decode(members[0] as usize);
            for &other in &members[1..] {
                assert_eq!(first.as_raw(), decode(other as usize).as_raw(), "{other}");
            }
        }
        assert_ne!(decode(0).as_raw(), decode(8).as_raw());
        let _ = fs::remove_dir_all(&tmp);
    }
}
