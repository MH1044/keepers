-- cache/shoots/<shoot>/cache.sqlite (docs/ARCHITECTURE.md §4). Derived: a user_version mismatch
-- deletes and rebuilds it. Later modules add their tables.
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE files (file_id TEXT PRIMARY KEY, frame_id TEXT NOT NULL, rel_path TEXT NOT NULL UNIQUE,
  format TEXT NOT NULL CHECK (format IN ('jpeg','cr2','cr3','nef','arw','raf','orf','rw2','dng')),
  role TEXT NOT NULL CHECK (role IN ('primary','companion')), size_bytes INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL);
CREATE INDEX files_frame ON files(frame_id);
CREATE TABLE frames (frame_id TEXT PRIMARY KEY, idx INTEGER NOT NULL UNIQUE,
  capture_time TEXT, capture_offset TEXT, capture_ms INTEGER,
  make TEXT, model TEXT, lens TEXT, focal_mm REAL, shutter_s REAL, aperture REAL, iso INTEGER,
  orientation INTEGER NOT NULL DEFAULT 1 CHECK (orientation BETWEEN 1 AND 8),
  preview_file_id TEXT NOT NULL, preview_offset INTEGER NOT NULL, preview_length INTEGER NOT NULL,
  preview_source TEXT NOT NULL, preview_w INTEGER NOT NULL, preview_h INTEGER NOT NULL,
  thumb_ok INTEGER NOT NULL DEFAULT 0);
CREATE INDEX frames_time ON frames(capture_ms);
-- size_bytes, mtime_ns and file_id let a rescan skip a skipped file that has not changed.
CREATE TABLE file_errors (rel_path TEXT PRIMARY KEY, code TEXT NOT NULL, message TEXT NOT NULL,
  size_bytes INTEGER, mtime_ns INTEGER, file_id TEXT);
-- Module 02. Foreign keys are not enforced (no PRAGMA foreign_keys): the scan's store deletes the
-- score rows of removed frames, and of frames whose preview or orientation changed, itself.
CREATE TABLE scores (frame_id TEXT NOT NULL REFERENCES frames ON DELETE CASCADE,
  scorer TEXT NOT NULL, version INTEGER NOT NULL, value TEXT NOT NULL,  -- JSON per scorer
  PRIMARY KEY (frame_id, scorer));
-- Module 03. Boxes, measurements and eye states only: no face vector is ever computed or stored.
-- Like scores, the scan's store deletes the rows of removed frames and of frames whose preview or
-- orientation changed.
CREATE TABLE faces (frame_id TEXT NOT NULL REFERENCES frames ON DELETE CASCADE, n INTEGER NOT NULL,
  x REAL NOT NULL, y REAL NOT NULL, w REAL NOT NULL, h REAL NOT NULL,   -- 0..1, oriented preview
  det_score REAL NOT NULL, sharpness REAL, ear_left REAL, ear_right REAL,
  eyes TEXT NOT NULL CHECK (eyes IN ('open','closed','uncertain','too_small')),
  version INTEGER NOT NULL, PRIMARY KEY (frame_id, n));
CREATE INDEX faces_eyes ON faces(eyes);
-- Module 04. Hashes and embeddings are kept per frame while its preview and orientation are
-- unchanged: the scan's store deletes those of removed frames and of frames whose preview or
-- orientation changed. Groups, members and scenes are recomputed on every run; the scan's store
-- deletes every one of their rows. dhash holds the u64's bits as a signed integer.
CREATE TABLE hashes (frame_id TEXT PRIMARY KEY, dhash INTEGER NOT NULL, version INTEGER NOT NULL);
CREATE TABLE embeddings (frame_id TEXT PRIMARY KEY, model TEXT NOT NULL, dim INTEGER NOT NULL,
  vector BLOB NOT NULL);                                                 -- f32 LE, L2-normalised
CREATE TABLE groups (group_id TEXT PRIMARY KEY, settings_hash TEXT NOT NULL, best_frame_id TEXT NOT NULL);
CREATE TABLE group_members (group_id TEXT NOT NULL REFERENCES groups ON DELETE CASCADE,
  frame_id TEXT NOT NULL UNIQUE, rank INTEGER NOT NULL, PRIMARY KEY (group_id, frame_id));
CREATE TABLE scenes (scene_id TEXT PRIMARY KEY, first_idx INTEGER NOT NULL, last_idx INTEGER NOT NULL);
-- Module 05. The automatic decision of every scored frame, made from the scores, faces and groups
-- above with the settings of settings_hash; reasons is the JSON array as printed. Every cull run
-- replaces all of its rows, and the scan's store deletes every one of them, like the groups.
CREATE TABLE cull (frame_id TEXT PRIMARY KEY, settings_hash TEXT NOT NULL, composite REAL NOT NULL,
  flag TEXT NOT NULL CHECK (flag IN ('pick','reject','none')), reasons TEXT NOT NULL);
