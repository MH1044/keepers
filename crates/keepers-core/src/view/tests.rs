//! An open shoot over a small generated folder: five JPEGs, four of their own content and one
//! re-encoding of the third, so grouping by hash finds exactly one pair.

use std::fs;
use std::path::PathBuf;

use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use serde_json::json;

use super::*;
use crate::env::CancelToken;
use crate::progress::NoProgress;

/// A blocky pseudo-random picture (so distinct seeds have unrelated hashes) with a checker
/// square whose sharpness depends on `blur`.
fn jpeg(seed: u32, blur: u32, quality: u8) -> Vec<u8> {
    let block = |bx: u32, by: u32| {
        let mut h = seed.wrapping_mul(0x9E37_79B1)
            ^ bx.wrapping_mul(0x85EB_CA77)
            ^ by.wrapping_mul(0xC2B2_AE3D);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2C1B_3C6D);
        h ^= h >> 12;
        h % 200 + 20
    };
    let img = RgbImage::from_fn(96, 64, |x, y| {
        let v = if (36..60).contains(&x) && (20..44).contains(&y) {
            if ((x / (1 + blur)) + (y / (1 + blur))).is_multiple_of(2) {
                30
            } else {
                220
            }
        } else {
            block(x / 12, y / 8)
        };
        Rgb([v as u8, v as u8, v as u8])
    });
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&img)
        .unwrap();
    out
}

struct Fixture {
    _dir: tempfile::TempDir,
    photos: PathBuf,
    config: ViewConfig,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("photos");
    fs::create_dir_all(&photos).unwrap();
    for (i, blur) in [0u32, 0, 0, 1].iter().enumerate() {
        fs::write(
            photos.join(format!("f{i}.jpg")),
            jpeg(i as u32 + 1, *blur, 95),
        )
        .unwrap();
    }
    // The same picture as f2, encoded again: another file, nearly the same hash.
    fs::write(photos.join("f4.jpg"), jpeg(3, 0, 90)).unwrap();
    let models_dir = dir.path().join("models");
    Fixture {
        config: ViewConfig {
            data: DataDir::under(dir.path().join("data")),
            models_dir,
            runtime_candidates: Vec::new(),
            env: Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
            threads: 2,
        },
        photos,
        _dir: dir,
    }
}

impl Fixture {
    fn open(&self) -> OpenShoot {
        open_folder(&self.config, self.photos.to_str().unwrap())
            .unwrap()
            .0
    }

    fn analysed(&self) -> OpenShoot {
        let mut shoot = self.open();
        let analysis =
            analyse(&self.config, shoot.root(), &NoProgress, &CancelToken::new()).unwrap();
        shoot.finish_analysis(analysis).unwrap();
        shoot
    }

    fn journal(&self, shoot: &OpenShoot) -> String {
        fs::read_to_string(
            self.config
                .data
                .journal_path(&crate::ingest::ShootId(shoot.shoot_id().into())),
        )
        .unwrap()
    }
}

fn change(v: serde_json::Value) -> DecisionChange {
    serde_json::from_value(v).unwrap()
}

fn all(shoot: &OpenShoot, collapse: bool, expand: &[String]) -> FramesPage {
    shoot
        .page(0, 500, &Filter::default(), collapse, expand)
        .unwrap()
}

#[test]
fn a_scanned_shoot_lists_every_frame_and_takes_decisions_before_analysis() {
    let fx = fixture();
    let (mut shoot, matched) = open_folder(&fx.config, fx.photos.to_str().unwrap()).unwrap();
    assert_eq!(matched, Matched::New);
    assert!(!shoot.is_analysed());
    let opened = shoot.opened(matched, None);
    assert_eq!((opened.name.as_str(), opened.frame_count), ("photos", 5));
    let json = serde_json::to_value(&opened).unwrap();
    assert_eq!(json["matched"], "new");
    assert_eq!(json["job_id"], serde_json::Value::Null);

    let page = all(&shoot, true, &[]);
    assert_eq!(
        (page.total, page.frames, page.picks, page.rejects),
        (5, 5, 0, 0)
    );
    for (i, row) in page.rows.iter().enumerate() {
        assert_eq!(row.index, i as u32);
        assert_eq!(row.auto_flag, Flag::None);
        assert_eq!(row.reason, None);
        assert_eq!(
            (row.group.as_ref(), row.group_size, row.best),
            (None, None, false)
        );
        assert_eq!((row.faces, row.eyes_closed), (None, None));
        assert!(row.thumb);
        assert_eq!(row.path, format!("f{i}.jpg"));
    }
    let status = shoot.status(None);
    assert!(!status.analysed);
    assert_eq!(
        (status.faces, status.similarity, status.grouping),
        (None, None, None)
    );
    assert_eq!(status.root_path, fx.photos.to_string_lossy());
    assert_eq!(status.settings, CullSettings::default());
    assert!(status.errors.is_empty());

    let detail = shoot.frame_detail(0).unwrap();
    assert_eq!(detail.auto, None);
    assert_eq!((detail.components, detail.composite), (None, None));
    assert_eq!((detail.scene, detail.faces), (None, None));
    assert_eq!(
        (
            detail.orientation,
            detail.preview_width,
            detail.preview_height
        ),
        (1, 96, 64)
    );
    let e = shoot.frame_detail(5).unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("not_found", "no frame 5 in this shoot")
    );

    // Decisions work before any analysis.
    let id = page.rows[1].frame_id.clone();
    let changed = shoot
        .decide(std::slice::from_ref(&id), &change(json!({"flag": "pick"})))
        .unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].index, 1);
    assert_eq!(changed[0].decision.flag, Flag::Pick);
    assert_eq!(changed[0].decision.source, Source::User);
    let picks = shoot
        .page(
            0,
            500,
            &Filter {
                flag: Some(Flag::Pick),
                ..Filter::default()
            },
            true,
            &[],
        )
        .unwrap();
    assert_eq!((picks.total, picks.frames, picks.picks), (1, 1, 1));
    let both = [page.rows[3].frame_id.clone(), page.rows[0].frame_id.clone()];
    let changed = shoot.decide(&both, &change(json!({"stars": 4}))).unwrap();
    assert_eq!(
        changed.iter().map(|c| c.index).collect::<Vec<_>>(),
        [0, 3],
        "index order"
    );

    let e = shoot
        .decide(&["nope".into()], &change(json!({"flag": "pick"})))
        .unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("invalid_argument", "no frame nope in this shoot")
    );
    let e = shoot
        .decide(&[], &change(json!({"flag": "pick"})))
        .unwrap_err();
    assert_eq!(e.message, "no frames given");
    let e = shoot
        .decide(std::slice::from_ref(&id), &change(json!({"stars": 6})))
        .unwrap_err();
    assert_eq!(e.code, "invalid_argument");

    let undone = shoot.undo().unwrap();
    assert_eq!(undone.iter().map(|c| c.index).collect::<Vec<_>>(), [0, 3]);
    assert_eq!(undone[0].decision.stars, 0);
    let undone = shoot.undo().unwrap();
    assert_eq!(undone[0].decision.flag, Flag::None);
    assert_eq!(undone[0].decision.source, Source::Auto);
    let e = shoot.undo().unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("nothing_to_undo", "Nothing to undo.")
    );
    let redone = shoot.redo().unwrap();
    assert_eq!(redone[0].decision.flag, Flag::Pick);
    shoot.redo().unwrap();
    assert_eq!(shoot.redo().unwrap_err().code, "nothing_to_redo");

    // Pages: bounds and the limit.
    let window = shoot.page(1, 2, &Filter::default(), true, &[]).unwrap();
    assert_eq!(window.total, 5);
    assert_eq!(
        window.rows.iter().map(|r| r.index).collect::<Vec<_>>(),
        [1, 2]
    );
    let past = shoot.page(9, 10, &Filter::default(), true, &[]).unwrap();
    assert_eq!((past.total, past.rows.len()), (5, 0));
    let e = shoot
        .page(0, 501, &Filter::default(), true, &[])
        .unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("invalid_argument", "limit must be at most 500")
    );
}

#[test]
fn an_analysis_keeps_decisions_taken_during_it_and_groups_collapse() {
    let fx = fixture();
    let mut shoot = fx.open();
    let ids: Vec<String> = all(&shoot, false, &[])
        .rows
        .iter()
        .map(|r| r.frame_id.clone())
        .collect();
    let analysis = analyse(&fx.config, shoot.root(), &NoProgress, &CancelToken::new()).unwrap();
    // Taken while the analysis ran, on the state it replaces.
    shoot
        .decide(&[ids[0].clone()], &change(json!({"stars": 3})))
        .unwrap();
    shoot.finish_analysis(analysis).unwrap();
    assert!(shoot.is_analysed());
    assert_eq!(shoot.frame_detail(0).unwrap().decision.stars, 3);
    assert_eq!(fx.journal(&shoot).matches("\"cull_settings\"").count(), 1);

    let status = shoot.status(Some("job-1".into()));
    assert!(status.analysed);
    assert_eq!(status.job_id.as_deref(), Some("job-1"));
    assert_eq!(status.faces.as_deref(), Some("models_missing"));
    assert_eq!(status.similarity.as_deref(), Some("model_missing"));
    assert_eq!(status.grouping.as_deref(), Some("hash_only"));
    assert_eq!(status.summary.frames, 5);
    assert_eq!(
        status.summary.pick + status.summary.reject + status.summary.none,
        5
    );

    let flat = all(&shoot, false, &[]);
    assert_eq!(flat.total, 5);
    let grouped: Vec<&FrameRow> = flat.rows.iter().filter(|r| r.group.is_some()).collect();
    assert_eq!(
        grouped.iter().map(|r| r.index).collect::<Vec<_>>(),
        [2, 4],
        "the re-encoded pair"
    );
    let group_id = grouped[0].group.clone().unwrap();
    let best: Vec<u32> = grouped.iter().filter(|r| r.best).map(|r| r.index).collect();
    assert_eq!(best.len(), 1);
    let other = if best[0] == 2 { 4 } else { 2 };
    assert!(
        flat.rows
            .iter()
            .all(|r| r.group_size.is_none() && r.reason.is_some())
    );

    let collapsed = all(&shoot, true, &[]);
    assert_eq!(collapsed.total, 4);
    assert_eq!(
        collapsed.frames, 5,
        "frames count matching frames, not rows"
    );
    let stand_in = collapsed.rows.iter().find(|r| r.group.is_some()).unwrap();
    assert_eq!((stand_in.index, stand_in.group_size), (best[0], Some(2)));
    let expanded = all(&shoot, true, std::slice::from_ref(&group_id));
    assert_eq!(expanded.total, 5);
    assert!(expanded.rows.iter().all(|r| r.group_size.is_none()));

    let detail = shoot.group_detail(&group_id).unwrap();
    assert_eq!(detail.members, [best[0], other]);
    assert_eq!(detail.best, Some(best[0]));
    assert_eq!(
        detail.rows.iter().map(|r| r.index).collect::<Vec<_>>(),
        detail.members
    );
    let e = shoot.group_detail("g9999").unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("not_found", "no group g9999 in this shoot")
    );

    let loser = shoot.frame_detail(other).unwrap();
    let auto = loser.auto.unwrap();
    assert_eq!(auto.flag, Flag::Reject);
    assert_eq!(auto.reasons[0].code, "not_best_in_group");
    assert!(loser.components.is_some() && loser.composite.is_some());
    assert_eq!(loser.scene.as_deref(), Some("s001"));
    assert_eq!(loser.group.as_deref(), Some(group_id.as_str()));
    assert_eq!(loser.faces, None, "faces were not checked");

    let by_reason = shoot
        .page(
            0,
            500,
            &Filter {
                reason: Some("not_best_in_group".into()),
                ..Filter::default()
            },
            true,
            &[],
        )
        .unwrap();
    assert_eq!(
        by_reason.rows.iter().map(|r| r.index).collect::<Vec<_>>(),
        [other]
    );
    assert_eq!(
        by_reason.rows[0].group_size,
        Some(2),
        "it stands for its group"
    );
    let in_groups = shoot
        .page(
            0,
            500,
            &Filter {
                group_only: Some(true),
                ..Filter::default()
            },
            false,
            &[],
        )
        .unwrap();
    assert_eq!(in_groups.frames, 2);
    let with_faces = shoot
        .page(
            0,
            500,
            &Filter {
                has_faces: Some(true),
                ..Filter::default()
            },
            false,
            &[],
        )
        .unwrap();
    assert_eq!(with_faces.frames, 0);
}

#[test]
fn a_new_cull_takes_every_setting_records_it_and_counts_changed_flags() {
    let fx = fixture();
    let mut shoot = fx.analysed();
    assert_eq!(shoot.cull_settings(), CullSettings::default());
    let flags = |s: &OpenShoot| -> Vec<Flag> {
        all(s, false, &[])
            .rows
            .iter()
            .map(|r| r.decision.flag)
            .collect()
    };
    // A decision of the photographer survives every setting.
    let id = all(&shoot, false, &[]).rows[0].frame_id.clone();
    shoot
        .decide(&[id], &change(json!({"flag": "reject"})))
        .unwrap();
    let before = flags(&shoot);

    let wanted = CullSettings {
        keep_percent: 80,
        one_per_group: false,
        ..CullSettings::default()
    };
    let analysis = recull(
        &fx.config,
        shoot.root(),
        &wanted,
        &NoProgress,
        &CancelToken::new(),
    )
    .unwrap();
    let update = shoot.apply_cull(analysis).unwrap();
    assert_eq!(update.settings, wanted);
    assert_eq!(shoot.cull_settings(), wanted);
    assert_eq!(update.summary.frames, 5);
    let after = flags(&shoot);
    assert_eq!(after[0], Flag::Reject);
    let differ = before.iter().zip(&after).filter(|(a, b)| a != b).count() as u32;
    assert_eq!(update.changed, differ);
    assert!(update.changed > 0, "keeping 80% picks more frames");
    assert_eq!(fx.journal(&shoot).matches("\"cull_settings\"").count(), 2);
    // Without one per group there is no best.
    assert!(all(&shoot, false, &[]).rows.iter().all(|r| !r.best));

    let bad = CullSettings {
        keep_percent: 0,
        ..CullSettings::default()
    };
    let e = check_cull_settings(&bad).unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("invalid_argument", "keep must be between 1 and 100 (got 0)")
    );
    let e = recull(
        &fx.config,
        shoot.root(),
        &CullSettings {
            burst_gap_s: 61.0,
            ..CullSettings::default()
        },
        &NoProgress,
        &CancelToken::new(),
    )
    .unwrap_err();
    assert_eq!(e.message, "burst_gap_s must be within 0 to 60 (got 61)");
}

#[test]
fn a_cancelled_analysis_names_its_stage() {
    let fx = fixture();
    let shoot = fx.open();
    let cancel = CancelToken::new();
    cancel.cancel();
    let e = analyse(&fx.config, shoot.root(), &NoProgress, &cancel).unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("cancelled", "The scan was cancelled.")
    );
}

#[test]
fn images_are_served_from_the_cache_and_the_original() {
    let fx = fixture();
    let shoot = fx.analysed();
    let row = all(&shoot, false, &[]).rows[0].clone();
    let images = shoot.frame_images(&row.frame_id).unwrap();
    let thumb = images.serve(&ImageKind::Thumb).unwrap();
    let path = fx.config.data.thumb_path(
        &crate::ingest::ShootId(shoot.shoot_id().into()),
        &crate::ingest::FrameId(row.frame_id.clone()),
    );
    assert_eq!(thumb.jpeg, fs::read(path).unwrap());
    assert_eq!(thumb.orientation, None);
    let preview = images.serve(&ImageKind::Preview).unwrap();
    assert_eq!(preview.orientation, Some(1));
    assert_eq!(preview.jpeg, fs::read(fx.photos.join("f0.jpg")).unwrap());
    assert!(matches!(
        images.serve(&ImageKind::Face(0)),
        Err(ImageError::NotFound)
    ));
    assert!(shoot.frame_images(&"0".repeat(32)).is_none());
}

#[test]
#[allow(clippy::permissions_set_readonly_false)]
fn a_journal_that_cannot_be_written_is_reported() {
    let fx = fixture();
    let mut shoot = fx.open();
    let id = all(&shoot, false, &[]).rows[0].frame_id.clone();
    let path = fx
        .config
        .data
        .journal_path(&crate::ingest::ShootId(shoot.shoot_id().into()));
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions.clone()).unwrap();
    let result = shoot.decide(&[id], &change(json!({"flag": "pick"})));
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
    let e = result.unwrap_err();
    assert_eq!(e.code, "journal_write_failed");
    assert!(
        e.message
            .starts_with("The decision journal could not be read or written: "),
        "{}",
        e.message
    );
}

#[test]
fn the_recent_list_and_forgetting_leave_the_journal() {
    let fx = fixture();
    let shoot = fx.open();
    let recent = recent_shoots(&fx.config.data).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].shoot_id, shoot.shoot_id());
    assert_eq!(recent[0].name, "photos");
    assert_eq!(recent[0].frame_count, 5);
    assert_eq!(recent[0].last_opened, "2026-01-01T00:00:00.000Z");
    assert!(recent[0].folder_found);
    assert_eq!(
        recent[0].root_path.as_deref(),
        Some(shoot.root().to_string_lossy().as_ref())
    );
    let journal = fx.journal(&shoot);

    forget_shoot(&fx.config.data, shoot.shoot_id()).unwrap();
    assert!(recent_shoots(&fx.config.data).unwrap().is_empty());
    assert_eq!(fx.journal(&shoot), journal);
    assert!(
        !fx.config
            .data
            .shoot_dir(&crate::ingest::ShootId(shoot.shoot_id().into()))
            .exists()
    );
    let e = forget_shoot(&fx.config.data, shoot.shoot_id()).unwrap_err();
    assert_eq!(e.code, "not_found");

    // A folder that moved is listed as not found.
    let again = fx.open();
    fs::rename(&fx.photos, fx.photos.with_file_name("moved")).unwrap();
    let recent = recent_shoots(&fx.config.data).unwrap();
    assert_eq!(recent[0].shoot_id, again.shoot_id());
    assert!(!recent[0].folder_found);
}

#[test]
fn opening_a_missing_folder_is_not_a_folder() {
    let fx = fixture();
    let missing = fx.photos.with_file_name("nowhere");
    let e = open_folder(&fx.config, missing.to_str().unwrap()).unwrap_err();
    assert_eq!(e.code, "not_a_folder");
    assert_eq!(e.message, format!("Not a folder: {}", missing.display()));
    let empty = fx.photos.with_file_name("empty");
    fs::create_dir_all(&empty).unwrap();
    let e = open_folder(&fx.config, empty.to_str().unwrap()).unwrap_err();
    assert_eq!(e.code, "no_supported_files");
}

/// Runs `f` while `path` is read-only, then makes it writable again.
#[allow(clippy::permissions_set_readonly_false)]
fn while_read_only<T>(path: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions.clone()).unwrap();
    let out = f();
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions).unwrap();
    out
}

fn journal_path(fx: &Fixture, shoot: &OpenShoot) -> PathBuf {
    fx.config
        .data
        .journal_path(&crate::ingest::ShootId(shoot.shoot_id().into()))
}

#[test]
fn an_analysis_of_another_folder_is_not_taken_over() {
    let fx = fixture();
    let mut shoot = fx.open();
    let other = fx.photos.with_file_name("other");
    fs::create_dir_all(&other).unwrap();
    for i in 0..3u32 {
        fs::write(other.join(format!("g{i}.jpg")), jpeg(20 + i, 0, 95)).unwrap();
    }
    let cancel = CancelToken::new();
    let analysis = analyse(&fx.config, &other, &NoProgress, &cancel).unwrap();
    let e = shoot.finish_analysis(analysis).unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        (
            "folder_changed",
            "The folder changed while it was analysed. Open it again."
        )
    );
    assert!(!shoot.is_analysed());
    assert_eq!(shoot.frame_count(), 5);
    let culled = recull(
        &fx.config,
        &other,
        &CullSettings::default(),
        &NoProgress,
        &cancel,
    )
    .unwrap();
    assert_eq!(shoot.apply_cull(culled).unwrap_err().code, "folder_changed");
    assert_eq!(all(&shoot, false, &[]).total, 5);
}

#[test]
fn a_broken_settings_file_does_not_stop_opening_but_stops_the_analysis() {
    let fx = fixture();
    fs::create_dir_all(&fx.config.data.data).unwrap();
    fs::write(crate::rank::settings_path(&fx.config.data), "{").unwrap();
    let shoot = fx.open();
    assert_eq!(shoot.cull_settings(), CullSettings::default());
    let e = analyse(&fx.config, shoot.root(), &NoProgress, &CancelToken::new()).unwrap_err();
    let cli = crate::rank::read_settings_file(&fx.config.data)
        .unwrap_err()
        .to_string();
    assert!(cli.starts_with("settings.json is not valid: "), "{cli}");
    assert_eq!((e.code.as_str(), e.message), ("settings_invalid", cli));
}

#[test]
fn a_new_cull_whose_settings_cannot_be_recorded_changes_nothing() {
    let fx = fixture();
    let mut shoot = fx.analysed();
    let flags = |s: &OpenShoot| -> Vec<Flag> {
        all(s, false, &[])
            .rows
            .iter()
            .map(|r| r.decision.flag)
            .collect()
    };
    let (settings, before) = (shoot.cull_settings(), flags(&shoot));
    let wanted = CullSettings {
        keep_percent: 80,
        one_per_group: false,
        ..CullSettings::default()
    };
    let analysis = recull(
        &fx.config,
        shoot.root(),
        &wanted,
        &NoProgress,
        &CancelToken::new(),
    )
    .unwrap();
    let path = journal_path(&fx, &shoot);
    let e = while_read_only(&path, || shoot.apply_cull(analysis)).unwrap_err();
    assert_eq!(e.code, "journal_write_failed");
    // The operating system's own words follow the journal's sentence.
    assert!(
        e.message
            .starts_with("The decision journal could not be read or written: ")
            && e.message.ends_with('.'),
        "{}",
        e.message
    );
    assert_eq!(shoot.cull_settings(), settings);
    assert_eq!(flags(&shoot), before);
    assert_eq!(fx.journal(&shoot).matches("\"cull_settings\"").count(), 1);
}

#[test]
fn an_unreadable_thumbnail_is_not_served() {
    let fx = fixture();
    let shoot = fx.open();
    let frame = all(&shoot, false, &[]).rows[0].frame_id.clone();
    let thumb = fx.config.data.thumb_path(
        &crate::ingest::ShootId(shoot.shoot_id().into()),
        &crate::ingest::FrameId(frame.clone()),
    );
    fs::remove_file(&thumb).unwrap();
    let images = shoot.frame_images(&frame).unwrap();
    assert!(matches!(
        images.serve(&ImageKind::Thumb),
        Err(ImageError::NotFound)
    ));
    // Something that is not a file where the thumbnail should be cannot be read.
    fs::create_dir_all(&thumb).unwrap();
    assert!(matches!(
        images.serve(&ImageKind::Thumb),
        Err(ImageError::Unreadable(_))
    ));
}

#[test]
fn a_face_is_cut_from_the_preview_at_512_pixels() {
    let fx = fixture();
    let shoot = fx.open();
    let frame = all(&shoot, false, &[]).rows[0].frame_id.clone();
    let mut images = shoot.frame_images(&frame).unwrap();
    images.faces = Some(vec![crate::cache::faces::FaceRow {
        n: 0,
        x: 0.25,
        y: 0.2,
        w: 0.3,
        h: 0.45,
        det_score: 0.9,
        sharpness: Some(10.0),
        ear_left: None,
        ear_right: None,
        eyes: "open".into(),
        version: 1,
    }]);
    let face = images.serve(&ImageKind::Face(0)).unwrap();
    assert_eq!(face.orientation, None);
    let decoded =
        image::load_from_memory_with_format(&face.jpeg, image::ImageFormat::Jpeg).unwrap();
    assert_eq!(
        (decoded.width(), decoded.height()),
        (FACE_CROP_SIZE, FACE_CROP_SIZE)
    );
    assert!(matches!(
        images.serve(&ImageKind::Face(1)),
        Err(ImageError::NotFound)
    ));
}

#[test]
fn accepting_the_automatic_flags_waits_for_the_analysis() {
    let fx = fixture();
    let mut shoot = fx.open();
    let id = all(&shoot, false, &[]).rows[0].frame_id.clone();
    let accept = change(json!({"accept_auto": true}));
    let e = shoot
        .decide(std::slice::from_ref(&id), &accept)
        .unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("not_ready", "Available when analysis finishes.")
    );
    assert!(!fx.journal(&shoot).contains("accept_auto"));
    // Other decisions work before the analysis.
    shoot
        .decide(std::slice::from_ref(&id), &change(json!({"stars": 1})))
        .unwrap();

    let analysis = analyse(&fx.config, shoot.root(), &NoProgress, &CancelToken::new()).unwrap();
    shoot.finish_analysis(analysis).unwrap();
    let auto = all(&shoot, false, &[]).rows[0].auto_flag;
    let changed = shoot.decide(std::slice::from_ref(&id), &accept).unwrap();
    assert_eq!(changed[0].decision.flag, auto);
    assert_eq!(changed[0].decision.source, Source::User);
    assert_eq!(changed[0].decision.stars, 1);
}

#[test]
fn a_rebuilt_state_reads_decisions_taken_on_the_one_it_replaces() {
    let fx = fixture();
    let mut old = fx.open();
    let mut rebuilt = fx.open();
    let id = all(&old, false, &[]).rows[0].frame_id.clone();
    old.decide(std::slice::from_ref(&id), &change(json!({"stars": 2})))
        .unwrap();
    assert_eq!(rebuilt.frame_detail(0).unwrap().decision.stars, 0);
    rebuilt.reload_journal().unwrap();
    assert_eq!(rebuilt.frame_detail(0).unwrap().decision.stars, 2);
    rebuilt
        .decide(std::slice::from_ref(&id), &change(json!({"flag": "pick"})))
        .unwrap();
    let seqs: Vec<u64> = fx
        .journal(&rebuilt)
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["seq"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(seqs, [0, 1, 2]);
}
