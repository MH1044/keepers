//! Application settings, `data/settings.json` (`docs/ARCHITECTURE.md` §4): read with the defaults
//! for whatever is missing, and written keeping every key this build does not know (the settings
//! of later modules, or of a newer Keepers), so saving never narrows the file. Apart from the
//! cache, this is the only place in the core that writes into the data folder outside the
//! journal and the logs.
//!
//! The cull defaults are read exactly as `keepers cull` reads them
//! ([`crate::rank::parse_settings_json`]), so the app and the CLI agree on every file.

use std::fmt;
use std::fs;
use std::io;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::paths::DataDir;
use crate::rank::{CullSettings, SettingsError, parse_settings_json, settings_path};

/// The `version` this build reads and writes.
pub const SETTINGS_FILE_VERSION: u32 = 1;
/// The most worker threads a person may ask for (0 means one per logical CPU).
pub const MAX_THREADS: u32 = 64;

/// The settings the app shows and saves. Serialised as
/// `{"version","threads","advance_after_flag","update_check","cull_defaults"}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Always [`SETTINGS_FILE_VERSION`].
    pub version: u32,
    /// Worker threads for the analysis, 0 to 64; 0 is one per logical CPU.
    pub threads: u32,
    /// Move to the next frame after flagging one.
    pub advance_after_flag: bool,
    /// Look for a new release at start (module 11; stored only until then).
    pub update_check: bool,
    /// The cull settings of a shoot that has none recorded yet.
    pub cull_defaults: CullSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: SETTINGS_FILE_VERSION,
            threads: 0,
            advance_after_flag: true,
            update_check: true,
            cull_defaults: CullSettings::default(),
        }
    }
}

impl Settings {
    /// Checks every value; the message names the field: "version must be 1 (got 2)", "threads
    /// must be between 0 and 64", "cull_defaults: keep must be between 1 and 100 (got 0)".
    pub fn validate(&self) -> Result<(), String> {
        if self.version != SETTINGS_FILE_VERSION {
            return Err(format!(
                "version must be {SETTINGS_FILE_VERSION} (got {})",
                self.version
            ));
        }
        if self.threads > MAX_THREADS {
            return Err(format!("threads must be between 0 and {MAX_THREADS}"));
        }
        self.cull_defaults.validate().map_err(|e| {
            let detail = match e {
                SettingsError::Invalid(detail) => detail,
                other => other.to_string(),
            };
            format!("cull_defaults: {detail}")
        })
    }
}

/// One top-level field over its default: absent or `null` keeps the default.
fn field<T: DeserializeOwned>(
    root: &Map<String, Value>,
    key: &str,
    default: T,
) -> Result<T, SettingsError> {
    match root.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|e| SettingsError::Invalid(format!("{key}: {e}"))),
    }
}

/// The text of a `settings.json` as an object, a leading byte-order mark allowed.
fn object_of(text: &str) -> Result<Map<String, Value>, SettingsError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(root)) => Ok(root),
        Ok(_) => Err(SettingsError::Invalid(
            "the file is not a JSON object".into(),
        )),
        Err(e) => Err(SettingsError::Invalid(e.to_string())),
    }
}

/// The settings of a `settings.json` text, field by field over the defaults; unknown keys are
/// ignored. Anything of the wrong kind or out of range is [`SettingsError::Invalid`].
pub fn parse(text: &str) -> Result<Settings, SettingsError> {
    let cull_defaults = parse_settings_json(text)?;
    let root = object_of(text)?;
    let defaults = Settings::default();
    let settings = Settings {
        version: field(&root, "version", defaults.version)?,
        threads: field(&root, "threads", defaults.threads)?,
        advance_after_flag: field(&root, "advance_after_flag", defaults.advance_after_flag)?,
        update_check: field(&root, "update_check", defaults.update_check)?,
        cull_defaults,
    };
    settings.validate().map_err(SettingsError::Invalid)?;
    Ok(settings)
}

/// The settings of `data/settings.json`; the defaults when the file does not exist.
pub fn read(data: &DataDir) -> Result<Settings, SettingsError> {
    match fs::read_to_string(settings_path(data)) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(SettingsError::Invalid(format!("it could not be read: {e}"))),
    }
}

/// Why settings were not saved.
#[derive(Debug)]
pub enum SaveError {
    /// A value is out of range; the message names the field ([`Settings::validate`]).
    Invalid(String),
    /// The existing file is not valid JSON: it is left as it is rather than replaced, since it
    /// may hold settings this build does not know.
    Unreadable(SettingsError),
    /// The data folder could not be written.
    Io(io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::Invalid(detail) => f.write_str(detail),
            SaveError::Unreadable(e) => write!(f, "{e}"),
            SaveError::Io(e) => write!(f, "The settings could not be saved: {e}"),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        SaveError::Io(e)
    }
}

/// Checks `settings`, then writes them into `data/settings.json`: every key of the existing file
/// stays where it is, the five known ones take the new values (`-0` written as 0). The file is
/// written beside its place first and moved there, so a failed write never leaves half a file.
/// Returns the settings as written.
pub fn save(data: &DataDir, settings: &Settings) -> Result<Settings, SaveError> {
    settings.validate().map_err(SaveError::Invalid)?;
    let settings = Settings {
        cull_defaults: settings.cull_defaults.clone().normalised(),
        ..settings.clone()
    };
    let path = settings_path(data);
    let mut root = match fs::read(&path) {
        Ok(bytes) => object_of(&String::from_utf8_lossy(&bytes)).map_err(SaveError::Unreadable)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(SaveError::Io(e)),
    };
    let Value::Object(known) = serde_json::to_value(&settings).expect("settings serialise") else {
        unreachable!("settings serialise as an object");
    };
    for (key, value) in known {
        root.insert(key, value);
    }
    let mut text =
        serde_json::to_string_pretty(&Value::Object(root)).expect("settings serialise as JSON");
    text.push('\n');
    fs::create_dir_all(&data.data)?;
    let tmp = data.data.join("settings.json.tmp");
    let written = fs::write(&tmp, text.as_bytes()).and_then(|()| fs::rename(&tmp, &path));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(SaveError::Io(e));
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rank::FocusLevel;

    #[test]
    fn missing_settings_are_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        assert_eq!(read(&data).unwrap(), Settings::default());
        let json = serde_json::to_value(Settings::default()).unwrap();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "version",
                "threads",
                "advance_after_flag",
                "update_check",
                "cull_defaults"
            ]
        );
        assert_eq!(json["advance_after_flag"], true);
        assert_eq!(json["threads"], 0);
    }

    #[test]
    fn a_file_is_read_field_by_field_and_checked() {
        let s = parse(
            "\u{feff}{\"threads\":4,\"advance_after_flag\":false,\"accelerator\":\"cpu\",\
             \"cull_defaults\":{\"focus\":\"strict\"}}",
        )
        .unwrap();
        assert_eq!(s.threads, 4);
        assert!(!s.advance_after_flag);
        assert!(s.update_check);
        assert_eq!(s.cull_defaults.focus, FocusLevel::Strict);
        let message = |text: &str| parse(text).unwrap_err().to_string();
        assert_eq!(
            message(r#"{"threads":65}"#),
            "settings.json is not valid: threads must be between 0 and 64"
        );
        assert!(
            message(r#"{"threads":"many"}"#).starts_with("settings.json is not valid: threads: ")
        );
        assert_eq!(
            message(r#"{"version":2}"#),
            "settings.json is not valid: version must be 1 (got 2)"
        );
        assert_eq!(
            message(r#"{"cull_defaults":{"keep_percent":0}}"#),
            "settings.json is not valid: cull_defaults: keep must be between 1 and 100 (got 0)"
        );
        assert_eq!(
            message("[]"),
            "settings.json is not valid: the file is not a JSON object"
        );
    }

    #[test]
    fn validation_names_the_field() {
        let mut s = Settings {
            threads: 65,
            ..Settings::default()
        };
        assert_eq!(
            s.validate().unwrap_err(),
            "threads must be between 0 and 64"
        );
        s.threads = 64;
        assert!(s.validate().is_ok());
        s.cull_defaults.keep_percent = 0;
        assert_eq!(
            s.validate().unwrap_err(),
            "cull_defaults: keep must be between 1 and 100 (got 0)"
        );
        s.cull_defaults.keep_percent = 30;
        s.cull_defaults.burst_gap_s = 61.0;
        assert_eq!(
            s.validate().unwrap_err(),
            "cull_defaults: burst_gap_s must be within 0 to 60 (got 61)"
        );
        s.cull_defaults.burst_gap_s = 2.0;
        s.version = 3;
        assert_eq!(s.validate().unwrap_err(), "version must be 1 (got 3)");
    }

    #[test]
    fn saving_keeps_every_key_it_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path().join("data"));
        // Nothing there yet: the five keys are written, the folder made.
        let saved = save(&data, &Settings::default()).unwrap();
        assert_eq!(saved, Settings::default());
        assert_eq!(read(&data).unwrap(), Settings::default());

        let path = settings_path(&data);
        fs::write(
            &path,
            "{\"version\":1,\"second_opinion\":{\"enabled\":false,\"provider\":null},\
             \"threads\":0,\"style\":{\"enabled\":true}}",
        )
        .unwrap();
        let mut wanted = Settings {
            threads: 8,
            update_check: false,
            ..Settings::default()
        };
        wanted.cull_defaults.min_composite = -0.0;
        let saved = save(&data, &wanted).unwrap();
        assert!(saved.cull_defaults.min_composite.is_sign_positive());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        let root: Value = serde_json::from_str(&text).unwrap();
        let keys: Vec<&str> = root
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "version",
                "second_opinion",
                "threads",
                "style",
                "advance_after_flag",
                "update_check",
                "cull_defaults"
            ],
            "known keys keep their place; new ones follow"
        );
        assert_eq!(root["second_opinion"]["provider"], Value::Null);
        assert_eq!(root["style"]["enabled"], true);
        assert_eq!(root["threads"], 8);
        assert_eq!(read(&data).unwrap(), saved);
        assert!(!data.data.join("settings.json.tmp").exists());

        // Out of range: nothing is written.
        let before = fs::read(&path).unwrap();
        let err = save(
            &data,
            &Settings {
                threads: 65,
                ..Settings::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "threads must be between 0 and 64");
        assert_eq!(fs::read(&path).unwrap(), before);

        // A file that is not JSON is left alone.
        fs::write(&path, "{not json").unwrap();
        let err = save(&data, &Settings::default()).unwrap_err();
        assert!(matches!(err, SaveError::Unreadable(_)));
        assert!(err.to_string().starts_with("settings.json is not valid: "));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{not json");
    }
}
