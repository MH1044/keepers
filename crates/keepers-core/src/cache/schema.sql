-- cache/shoots/<shoot>/cache.sqlite (docs/ARCHITECTURE.md §4). Derived: a user_version mismatch
-- deletes and rebuilds it. Later modules add their tables (faces, hashes, ...).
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
