# Keepers handbook

The user guide. It grows one module at a time, and every example in it has been run.

## Where things stand

Keepers is pre-alpha. The build, the tests and the command line exist, and `keepers scan` opens
a shoot: it lists every photo in a folder with its EXIF, a stable identity and a thumbnail. Nothing
culls yet. The chapters below are added as the roadmap (`ROADMAP.md`) progresses: technical
scores (02), faces and eyes (03), bursts and near-duplicates (04), the automatic cull and its
reasons (05), the review window (06), export to your editor (07), speed and hardware (08), the
optional second opinion (09), learning your style (10), and installing (11).

## The command line today

`keepers` prints its version as a JSON document:

```sh
keepers --version --json
```

```json
{"schema":"keepers.version/1","name":"keepers","version":"0.1.0"}
```

Every document Keepers prints starts with a `schema` field, so a script can tell what it is
reading. A command Keepers does not know is a usage error, exit code 1:

```sh
keepers frobnicate --json
```

```json
{"schema":"keepers.error/1","code":"usage","message":"unknown command 'frobnicate'. Run keepers --help."}
```

## Opening a shoot: `keepers scan`

Point Keepers at a folder or a memory card:

```sh
keepers scan tests/fixtures/gen/basic --data-dir keepers-data
```

```text
3 frames in new shoot 4c2a2d8e6d55f081851e466879afbc0e; 0 files skipped.
```

Keepers looks at JPEG, CR2, CR3, NEF, ARW, RAF, ORF, RW2 and DNG files (the extension decides,
in any case), in the folder and up to 16 folders below it. It skips names starting with a dot,
`@eaDir`, `$RECYCLE.BIN` and `System Volume Information`, and never follows a shortcut or a
symbolic link. A RAW and a JPEG with the same name in the same folder (`IMG_0001.CR3` and
`IMG_0001.JPG`) are one frame: the RAW is the primary, the JPEG its companion.

Your files are only ever opened for reading. Keepers reads the preview the camera embedded in each
file (it never develops the RAW), makes a 256-pixel thumbnail from it, and keeps everything it
learns in its own data folder:

- `--data-dir D`, or the `KEEPERS_DATA_DIR` environment variable, puts it all in `D`.
- Otherwise the data goes to `%LOCALAPPDATA%\keepers` on Windows, `~/Library/Application
  Support/keepers` on macOS and `$XDG_DATA_HOME/keepers` (or `~/.local/share/keepers`) on Linux,
  and the thumbnails to the platform's cache folder.

Scanning the same folder again is quick: a file whose size and modification time have not changed
is not read again. Each shoot gets an identity from the photos themselves, so renaming or moving
the folder, or copying a second card into it, keeps the same shoot (the scan then says `existing`).

With `--json` the scan prints the `keepers.scan/1` document. Shortened here to its first frame:

```sh
keepers scan tests/fixtures/gen/basic --data-dir keepers-data --json
```

```json
{"schema":"keepers.scan/1","shoot_id":"4c2a2d8e6d55f081851e466879afbc0e","matched":"existing","frame_count":3,
 "frames":[{"index":0,"frame_id":"5848f12455c641d990c1e56af9376328",
  "files":[{"path":"IMG_0001.jpg","format":"jpeg","role":"primary"}],
  "capture_time":"2026-06-13T15:02:11.340","capture_offset":"+01:00","make":"Keepers Fixtures",
  "model":"Generator 1","lens":null,"focal_mm":null,"shutter_s":null,"aperture":null,"iso":null,
  "orientation":1,"preview":{"width":1536,"height":1024,"source":"jpeg:file"}}, …],
 "errors":[]}
```

Frames are numbered in the order they were taken (by the camera's clock; photos without a date
come last). `capture_time` is the camera's local time; `preview` is the size of the embedded
preview after rotation and where in the file it was found.

`--progress jsonl` reports progress on stderr, one JSON object per line:

```text
{"event":"stage","stage":"scan","total":3}
{"event":"progress","stage":"scan","done":1,"total":3}
{"event":"progress","stage":"scan","done":2,"total":3}
{"event":"progress","stage":"scan","done":3,"total":3}
{"event":"done","stage":"scan"}
```

A file Keepers cannot use is skipped and listed under `errors`, and the scan carries on:

```json
{"path":"broken/truncated.cr3","code":"truncated_file","message":"broken/truncated.cr3: the file ends early (truncated); skipped."}
```

The codes are `unsupported_format` (the contents do not match the extension), `truncated_file`,
`corrupt_container`, `no_preview`, `unreadable` and `duplicate_file` (a byte-identical copy of
another file in the folder). The scan still exits with 0; add `--strict` to exit with 2 when any
file was skipped. A path that is not a folder, or a folder without photos, stops the scan with
exit code 1:

```sh
keepers scan README.md --data-dir keepers-data --json
```

```json
{"schema":"keepers.error/1","code":"not_a_folder","message":"Not a folder: README.md"}
```

Ctrl-C stops a scan between two files and exits with 5 (`"code":"cancelled"`); thumbnails are
written whole or not at all, so nothing half-finished is left behind.

## The window today

The desktop app opens a window titled "Keepers" showing "Keepers 0.1.0". Opening a folder comes
in the window with the review window (module 06).
