-- data/index.sqlite (docs/ARCHITECTURE.md §4): the shoots and their frames. Derived from the
-- journals, and rebuilt from them when missing.
CREATE TABLE shoots (shoot_id TEXT PRIMARY KEY, display_name TEXT NOT NULL, root_path TEXT,
  first_seen TEXT NOT NULL, last_opened TEXT NOT NULL, frame_count INTEGER NOT NULL);
CREATE TABLE shoot_frames (shoot_id TEXT NOT NULL, frame_id TEXT NOT NULL,
  PRIMARY KEY (shoot_id, frame_id));
CREATE INDEX shoot_frames_frame ON shoot_frames(frame_id);
