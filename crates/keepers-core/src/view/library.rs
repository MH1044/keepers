//! What the window asks for outside an open shoot: the recent shoots, forgetting one, the
//! models and their download, and the application settings.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use super::error::ApiError;
use super::images::is_id;
use super::types::RecentShoot;
use crate::cache::{self, index};
use crate::env::CancelToken;
use crate::ingest::ShootId;
use crate::models::{self, HttpGet, ModelEntry, ModelStatus, Registry};
use crate::paths::DataDir;
use crate::progress::{Progress, ProgressEvent};
use crate::settings::{self, SaveError, Settings};

/// The stage name of a download.
const DOWNLOAD: &str = "download";

/// Every shoot of the index, most recently opened first.
pub fn recent_shoots(data: &DataDir) -> Result<Vec<RecentShoot>, ApiError> {
    let shoots = index::recent(data).map_err(|e| ApiError::from_cache(&e))?;
    Ok(shoots
        .into_iter()
        .map(|s| RecentShoot {
            folder_found: s
                .root_path
                .as_deref()
                .is_some_and(|p| Path::new(p).is_dir()),
            shoot_id: s.shoot_id.0,
            name: s.display_name,
            root_path: s.root_path,
            frame_count: s.frame_count,
            last_opened: s.last_opened,
        })
        .collect())
}

/// Forgets a shoot: its cache folder and its index rows go, its journal stays. A shoot the
/// index does not know is `not_found` "no shoot {id}".
pub fn forget_shoot(data: &DataDir, shoot_id: &str) -> Result<(), ApiError> {
    let not_found = || ApiError::not_found(format!("no shoot {shoot_id}"));
    // Checked before the id becomes part of a path.
    if !is_id(shoot_id) {
        return Err(not_found());
    }
    match cache::forget_shoot(data, &ShootId(shoot_id.to_string())) {
        Ok(true) => Ok(()),
        Ok(false) => Err(not_found()),
        Err(e) => Err(ApiError::from_cache(&e)),
    }
}

/// Every model of the registry with its state, in registry order. Nothing is hashed.
pub fn models_status(models_dir: &Path) -> Vec<ModelStatus> {
    models::status(&Registry::builtin(), models_dir)
}

/// Checks the ids of a download: at least one, each in the registry ("unknown model {id}").
pub fn check_model_ids(ids: &[String]) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Err(ApiError::invalid("no models given"));
    }
    let registry = Registry::builtin();
    match ids.iter().find(|id| registry.entry(id).is_none()) {
        Some(id) => Err(ApiError::invalid(format!("unknown model {id}"))),
        None => Ok(()),
    }
}

/// Downloads each named model that is not verified, as `keepers models download` does.
/// Progress is one `download` stage over the whole job, in bytes: it starts at 0 of the sizes
/// of the models still to verify or fetch, counts each fetched model's bytes on top of those
/// before it, and ends at the total.
pub fn download_models(
    models_dir: &Path,
    ids: &[String],
    http: &dyn HttpGet,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<(), ApiError> {
    check_model_ids(ids)?;
    let registry = Registry::builtin();
    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
    let total: u64 = models::status(&registry, models_dir)
        .iter()
        .filter(|s| names.contains(&s.id.as_str()) && !s.verified)
        .map(|s| s.size_bytes)
        .sum();
    progress.report(&ProgressEvent::Stage {
        stage: DOWNLOAD.into(),
        total,
    });
    // (bytes of the models fetched before this one, size of this one).
    let tally = Mutex::new((0u64, 0u64));
    let whole = |event: &ProgressEvent| {
        if let ProgressEvent::Progress { done, .. } = event {
            let before = tally.lock().unwrap_or_else(PoisonError::into_inner).0;
            progress.report(&ProgressEvent::Progress {
                stage: DOWNLOAD.into(),
                done: (before + done).min(total),
                total,
            });
        }
    };
    let next = |entry: &ModelEntry| {
        let mut t = tally.lock().unwrap_or_else(PoisonError::into_inner);
        t.0 += t.1;
        t.1 = entry.size_bytes;
    };
    models::download_ids(&registry, models_dir, &names, http, &whole, cancel, &next)
        .map_err(|e| ApiError::from_model(&e))?;
    progress.report(&ProgressEvent::Progress {
        stage: DOWNLOAD.into(),
        done: total,
        total,
    });
    Ok(())
}

/// `data/settings.json`, the defaults when it does not exist. A file that cannot be read as
/// settings is `settings_invalid`, as the CLI reports it.
pub fn settings_get(data: &DataDir) -> Result<Settings, ApiError> {
    settings::read(data).map_err(|e| ApiError::from_settings(&e))
}

/// Checks and saves settings, keeping every key of the file this build does not know; returns
/// them as saved. Out of range is `invalid_argument`, a data folder that cannot be written `io`,
/// and an existing file that is not valid JSON `settings_invalid` (it is not replaced).
pub fn settings_set(data: &DataDir, wanted: &Settings) -> Result<Settings, ApiError> {
    settings::save(data, wanted).map_err(|e| match &e {
        SaveError::Invalid(detail) => ApiError::invalid(detail.clone()),
        SaveError::Unreadable(inner) => ApiError::from_settings(inner),
        SaveError::Io(_) => ApiError::new("io", e.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{HttpError, HttpResponse};

    struct Offline;

    impl HttpGet for Offline {
        fn get(&self, _url: &str, _offset: u64) -> Result<HttpResponse, HttpError> {
            Err(HttpError::Offline)
        }
    }

    #[test]
    fn model_ids_are_checked_before_anything_runs() {
        let first = Registry::builtin().models[0].id.clone();
        assert!(check_model_ids(std::slice::from_ref(&first)).is_ok());
        let e = check_model_ids(&[first.clone(), "nonesuch".into()]).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "unknown model nonesuch")
        );
        let e = check_model_ids(&[]).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "no models given")
        );
    }

    #[test]
    fn a_download_without_a_connection_ends_offline_after_one_stage_event() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::builtin();
        let ids: Vec<String> = registry
            .group(models::Group::Faces)
            .iter()
            .map(|e| e.id.clone())
            .collect();
        let seen = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| seen.lock().unwrap().push(e.clone());
        let e =
            download_models(dir.path(), &ids, &Offline, &record, &CancelToken::new()).unwrap_err();
        assert_eq!(e.code, "offline");
        let total: u64 = registry
            .group(models::Group::Faces)
            .iter()
            .map(|e| e.size_bytes)
            .sum();
        assert_eq!(
            seen.into_inner().unwrap(),
            [ProgressEvent::Stage {
                stage: "download".into(),
                total
            }]
        );
        assert!(models_status(dir.path()).iter().all(|m| !m.installed));
    }

    #[test]
    fn settings_round_trip_and_report_their_errors() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        assert_eq!(settings_get(&data).unwrap(), Settings::default());
        std::fs::write(
            crate::rank::settings_path(&data),
            r#"{"second_opinion":{"enabled":true},"threads":2}"#,
        )
        .unwrap();
        let mut s = settings_get(&data).unwrap();
        assert_eq!(s.threads, 2);
        s.advance_after_flag = false;
        assert_eq!(settings_set(&data, &s).unwrap(), s);
        let text = std::fs::read_to_string(crate::rank::settings_path(&data)).unwrap();
        assert!(text.contains("second_opinion"));
        s.threads = 65;
        let e = settings_set(&data, &s).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "threads must be between 0 and 64")
        );
        std::fs::write(crate::rank::settings_path(&data), "{").unwrap();
        assert_eq!(settings_get(&data).unwrap_err().code, "settings_invalid");
    }

    #[test]
    fn forgetting_an_unknown_or_malformed_shoot_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        for id in ["..", "0123456789abcdef0123456789abcdef"] {
            let e = forget_shoot(&data, id).unwrap_err();
            assert_eq!(
                (e.code.as_str(), e.message),
                ("not_found", format!("no shoot {id}"))
            );
        }
        assert!(recent_shoots(&data).unwrap().is_empty());
    }
}
