# Keepers handbook

The user guide. It grows one module at a time, and every example in it has been run.

## Where things stand

Keepers is pre-alpha. The build, the tests and the command line exist. `keepers scan` opens a
shoot: it lists every photo in a folder with its EXIF, a stable identity and a thumbnail.
`keepers score` measures each photo's sharpness, motion blur, exposure and noise. `keepers faces`
finds the faces in each photo and says whose eyes are closed, with the models `keepers models`
downloads on request. `keepers group` gathers bursts and near-duplicates into groups and cuts the
shoot into scenes. `keepers analyse` runs all of that and culls: every frame becomes a pick, a
reject or unflagged, each with its reasons, and `keepers decide`, `undo` and `redo` record your
own decisions, which always win. The desktop window does all of that from the keyboard: open a
folder, watch the analysis, steer the cull, check faces in the loupe, compare near-identical
frames, and flag, rate and label them. `keepers export` and the window's export dialog then write
the cull as sidecars Lightroom Classic, Capture One or darktable read, copy or move the keepers to
another folder, and undo an export. The chapters below are added as the roadmap (`ROADMAP.md`)
progresses: speed and hardware (08), the optional second opinion (09), learning your style (10),
and installing (11).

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

## Measuring each photo: `keepers score`

`keepers score` scans the folder exactly as `keepers scan` does (same data-folder rules, same
errors, same exit codes), then measures every frame:

```sh
keepers score tests/fixtures/gen/blur-ladder --data-dir keepers-data
```

```text
6 of 6 frames scored, 6 recomputed; 0 errors.
```

Each frame's embedded preview is decoded once, turned upright and reduced to 1024 pixels on its
long edge, and four measurements are taken from it. They are numbers, not verdicts: the automatic
cull (module 05) turns them into decisions with reasons. Compare them between frames of the same
scene; a bright, busy scene and a dark, plain one do not score alike even when both are sharp.

- **sharpness**: `lap_var` is how much fine detail the whole frame holds (the variance of the
  Laplacian); `tile_max` is the same measure in the sharpest of 64 tiles (an 8 × 8 grid), so a sharp
  subject against a soft background still scores high; `tenengrad` is the average edge strength.
  Higher is sharper for all three.
- **motion**: `anisotropy` is how one-sided the remaining detail is. A frame blurred by camera
  shake or a moving subject keeps detail across the blur and loses it along it, so it scores
  higher than a steady frame of the same scene. `angle_deg` is the direction of that blur: 0 is
  horizontal, 90 vertical, 45 from bottom left to top right, 135 from top left to bottom right.
- **exposure**: `mean_luma` is the average brightness, from 0 (black) to 1 (white);
  `clip_high_pct` is the percentage of pixels with a colour channel at 250 or more (blown
  highlights); `crush_low_pct` the percentage whose brightness is 5 or less on the 0 to 255 scale
  (blocked shadows). `flags` says `overexposed` when more than 5% is blown, `underexposed` when
  more than 20% is blocked or the average is under 0.10, and is empty otherwise.
- **noise**: `sigma` is the estimated noise, in levels of the 0 to 255 scale. Smooth, clean
  frames score near 0; high-ISO frames score higher.

Scores are kept in the shoot's cache with the version of the measurement that made them, so
scoring the same folder again is quick and prints the same numbers with `0 recomputed`. A frame is
measured again only when it has no score yet, when Keepers changes how a score is computed, or when
a rescan finds its preview elsewhere (a JPEG added next to a RAW, for example) or its orientation
changed. Frames are measured in parallel, by default as many at once as the computer has logical
processors; `--threads N` sets how many, and the numbers are the same whatever the count.

With `--json` the command prints the `keepers.scores/1` document. Its shape, shortened to one
frame (every number is a full-precision decimal):

```json
{"schema":"keepers.scores/1","shoot_id":"…",
 "frames":[{"index":0,"frame_id":"…",
  "sharpness":{"lap_var":…,"tile_max":…,"tenengrad":…},
  "motion":{"anisotropy":…,"angle_deg":…},
  "exposure":{"mean_luma":…,"clip_high_pct":…,"crush_low_pct":…,"flags":[]},
  "noise":{"sigma":…}}, …],
 "errors":[],
 "summary":{"frames":6,"scored":6,"recomputed":6}}
```

`summary.frames` counts the frames in the shoot, `scored` those with all four scores, and
`recomputed` those measured in this run. `errors` lists the files the scan skipped (with the
scan's codes) together with frames that could not be measured, sorted by path. A frame whose
embedded preview cannot be decoded is listed in this form, with its own file name:

```json
{"path":"IMG_0042.CR3","code":"preview_decode_failed","message":"IMG_0042.CR3: the embedded preview could not be decoded; not scored."}
```

and tried again next time; the other frames are scored and the command still exits with 0.

`--progress jsonl` reports the scan's events, then a `score` stage with one event per frame:

```text
{"event":"stage","stage":"score","total":6}
{"event":"progress","stage":"score","done":1,"total":6}
…
{"event":"progress","stage":"score","done":6,"total":6}
{"event":"done","stage":"score"}
```

Ctrl-C stops scoring before the next frame and exits with 5 (`"message":"Scoring was
cancelled."`); the frames already measured are kept. When Keepers' own data cannot be read or
written, the command exits with 1 and code `io` ("Scoring could not read or write Keepers' data:
…").

## The models: `keepers models`

Finding faces and judging eyes needs two small models, which Keepers downloads only when you ask,
shows the size of first, and checks against a SHA-256 fixed in Keepers itself. A third, larger
model is for grouping similar frames by content (module 04). List them:

```sh
keepers models list --data-dir keepers-data
```

```text
yunet-2026may: face detection, group faces, 0.2 MB, MIT; not installed.
facemesh-v2: face landmarks, group faces, 4.9 MB, Apache-2.0; not installed.
clip-vit-b32: image embedding, group similarity, 351.7 MB, MIT; not installed.
```

With `--json` this is the `keepers.models/1` document:

```json
{"schema":"keepers.models/1","models":[{"id":"yunet-2026may","task":"face_detection","group":"faces",
 "size_bytes":229738,"installed":false,"verified":false,"licence":"MIT"}, …]}
```

`installed` says the file is there; `verified` says its checksum matched and the file has not
changed since. Listing never reads the files, so it is instant.

The models live in the `models` folder of Keepers' data (`--data-dir`, `KEEPERS_DATA_DIR` or the
platform's data folder, as for `keepers scan`), one folder per model; the `KEEPERS_MODELS_DIR`
environment variable puts them anywhere else. `keepers models download` fetches the face models
that are not verified yet; `--group similarity` fetches the large one and `--group all` both.
Before each file it names the model and its size on stderr:

```sh
keepers models download --data-dir keepers-data
```

```text
Downloading yunet-2026may (0.2 MB).
Downloading facemesh-v2 (4.9 MB).
yunet-2026may: face detection, group faces, 0.2 MB, MIT; installed and verified.
facemesh-v2: face landmarks, group faces, 4.9 MB, Apache-2.0; installed and verified.
clip-vit-b32: image embedding, group similarity, 351.7 MB, MIT; not installed.
```

Each file is written beside its final name first and only takes that name once its checksum
matches; an interrupted download continues where it stopped next time, and a file that does not
match is deleted:

```json
{"schema":"keepers.error/1","code":"checksum_mismatch","message":"The download of facemesh-v2 did not match its checksum and was deleted. Try again."}
```

Other failures are `offline` ("Could not download models: no connection."), `http` ("Could not
download facemesh-v2: the server answered 404.") and `io`; each exits with 3, and Ctrl-C exits
with 5 ("The download was cancelled."). `--progress jsonl` reports the bytes written, one line per
MiB. A model you copied into the folder yourself is checked rather than fetched again.

`keepers models verify` reads every installed model again and compares its checksum:

```sh
keepers models verify
```

```text
yunet-2026may: face detection, group faces, 0.2 MB, MIT; installed and verified.
facemesh-v2: face landmarks, group faces, 4.9 MB, Apache-2.0; installed and verified.
clip-vit-b32: image embedding, group similarity, 351.7 MB, MIT; not installed.
```

A file that no longer matches is named on stderr ("Model facemesh-v2 is damaged (checksum
mismatch). Download it again in Settings > Models.") and the command exits with 3.

The models run on ONNX Runtime 1.32, a library that is not part of Keepers yet: the installers
will bring it (module 11). Until then Keepers looks for it at the path in `ORT_DYLIB_PATH`, then
in the models folder's `onnxruntime` folder, then next to the `keepers` program. From a copy of
the source, `sh scripts/fetch-models.sh` downloads the face models and the library for Windows or
Linux into `models/`, checking every checksum; `--group similarity` fetches the similarity model
and `--group all` everything.

## Faces and eyes: `keepers faces`

`keepers faces` scans the folder exactly as `keepers scan` does, then looks for faces in every
frame:

```sh
KEEPERS_MODELS_DIR=models keepers faces tests/fixtures/cc0 --data-dir keepers-data
```

```text
11 of 11 frames checked for faces, 11 recomputed; 0 errors.
```

Faces are found on the 1024-pixel working image, looked at twice (reduced to 640 and to 320
pixels) so that small faces in a group and a face filling the frame are both found. Each face is
then cut out of the full embedded preview, turned so its eyes are level, and measured:

- **sharpness**: how much fine detail the face holds, the same measure as the frame's `lap_var`
  but on the face alone, so a sharp background cannot hide a soft face. Compare it between
  frames of the same person.
- **eyes**: `open`, `closed`, `uncertain` or `too_small`. Each eye's openness is its height over
  its width (the eye aspect ratio, `ear_left` and `ear_right` for the person's own left and right
  eye): under 0.18 is closed, 0.25 or more is open. A face is `closed` when both eyes are closed,
  `open` when both are open, and `uncertain` otherwise, and also when the head is turned so far
  that one eye looks less than half as wide as the other. A face whose crop would be under 64
  pixels of the preview is `too_small` and gets no sharpness and no eye judgement.

With `--json` the command prints the `keepers.faces/1` document. One frame of it, shortened:

```json
{"schema":"keepers.faces/1","shoot_id":"c88d5fcfffcfe2db1c417d29b322542d","checked":true,"reason":null,
 "frames":[{"index":0,"frame_id":"902d29d026115894c09245d116d771ca","checked":true,"reason":null,
  "count":1,"judged":1,"closed":0,"uncertain":0,"too_small":0,"summary":"1 face, 0 with eyes closed",
  "faces":[{"n":0,"box":[0.4176…,0.1993…,0.1407…,0.2076…],"det_score":0.9370…,"sharpness":0.0211…,
   "ear_left":0.2853…,"ear_right":0.2782…,"eyes":"open"}]}, …],
 "errors":[],"summary":{"frames":11,"checked":11,"recomputed":11}}
```

`box` is the face's left edge, top, width and height as fractions of the upright preview, so it
fits a picture of any size. Faces are numbered from left to right. `judged` counts the faces whose
eyes are open or closed; `summary` reads "no faces", "1 face, 0 with eyes closed" or "3 faces, 1
with eyes closed". Keepers never recognises who a face belongs to and stores no description of
a face, only its box, its measurements and its eye state.

Results are kept in the shoot's cache like the scores, so checking the same folder again is quick
and says `0 recomputed`; `--threads N` and `--progress jsonl` (a `faces` stage) work as for
`keepers score`, and the numbers are the same whatever the thread count. A frame whose embedded
preview cannot be decoded is listed under `errors` with code `preview_decode_failed` ("…: the
embedded preview could not be decoded; faces not checked.") and tried again next time.

Without the models, or without the ONNX Runtime library, everything else still works: every frame
says `"checked":false`, a `reason` (`models_missing`, `model_damaged` or `runtime_missing`) and
`"summary":"faces not checked"`, the command exits with 0, and one line on stderr says what to do:

```text
Face and eye checks are off: the face models are not installed. Download them with `keepers models download`.
```

The other two lines are "Model … is damaged (checksum mismatch). Download it again in Settings >
Models." and "Face and eye checks are off: the ONNX Runtime library was not found. Put it in the
models folder or next to Keepers."

Ctrl-C stops the face checks before the next frame and exits with 5 (`"message":"Face and eye
checks were cancelled."`); the frames already checked are kept. When Keepers' own data cannot be
read or written, the command exits with 1 and code `io` ("Face checks could not read or write
Keepers' data: …"); a verified model that fails to run exits with 10 and code `model_failed`.

## Group bursts and near-duplicates: `keepers group`

`keepers group` scans the folder exactly as `keepers scan` does, then gathers the frames that show
the same picture into groups, so that later only the best frame of each needs a look, and cuts
the shoot into scenes:

```sh
keepers group tests/fixtures/gen/blur-ladder --data-dir keepers-data
```

```text
Grouping by similarity is limited: the similarity model is not installed. Download it with `keepers models download --group similarity` for better groups.
1 group, 0 singletons, 1 scene; grouped by hash only.
```

The six frames of the blur ladder are one scene at six blur levels, a second apart: one group.
Two frames become a candidate pair when they are neighbours taken at most 2 seconds apart (a
burst), or when their difference hashes, a 64-bit fingerprint of each picture's light and dark
pattern, differ in at most 12 bits and they were taken at most 5 minutes apart (a near-duplicate,
say the same pose shot again). A candidate is confirmed by the similarity model when it is
installed: CLIP describes each frame as 512 numbers, and two frames whose descriptions point the
same way (cosine 0.92 or more) are the same picture. Without the model Keepers confirms by the
hash alone (at most 10 differing bits) and says so on stderr, as above; the `grouping` field says
`clip` or `hash_only`. The similarity model is 351.7 MB, downloaded only when you ask with
`keepers models download --group similarity`:

```sh
KEEPERS_MODELS_DIR=models keepers group tests/fixtures/gen/blur-ladder --data-dir keepers-data
```

```text
1 group, 0 singletons, 1 scene; grouped by clip similarity.
```

Frames linked by confirmed pairs form a group; a single frame is never a group (a singleton). A
group holds at most 40 frames: a longer run is cut at its longest pause (of equally long pauses,
the one nearest the middle, so a burst shot at an even rate splits in halves), again until every
part fits. A new scene starts after a pause of more than a minute, and with the similarity model also
where two neighbouring frames look different (cosine under 0.75); frames without a capture time
sort last and form the last scene.

- `--strictness loose|normal|strict` (default `normal`) says how alike frames must be: a cosine
  of 0.88, 0.92 or 0.95, or at most 14, 10 or 6 differing hash bits.
- `--gap SECONDS` (0 to 60, default 2.0) is the longest pause inside a burst.
- `--threads N` and `--progress jsonl` (a `group` stage) work as for `keepers score`. With the
  similarity model at most two frames are described at once, since each copy of the model holds
  about 350 MB.

With `--json` the command prints the `keepers.groups/1` document, here shortened:

```json
{"schema":"keepers.groups/1","shoot_id":"7502ecf038c9937ffad9c13eed73eb0d","grouping":"hash_only",
 "settings_hash":"8d543f4ea86421a4",
 "frames":[{"index":0,"frame_id":"bb1ddf829a310b2411064a012e18bd9b","group":"g0001","rank":0,"scene":"s001"},
  {"index":1,"frame_id":"d6e1bcceb8f367d413081e792b21dacd","group":"g0001","rank":1,"scene":"s001"}, …],
 "groups":[{"id":"g0001","members":[0,1,2,3,4,5]}],
 "scenes":[{"id":"s001","first":0,"last":5}],
 "singletons":0,"errors":[],"summary":{"frames":6,"recomputed":6}}
```

Groups are numbered `g0001`, `g0002`, … in the order of their first frame, and scenes `s001`,
`s002`, …; a frame in no group has `"group":null` and `"rank":null`. `rank` is the frame's place
in its group by capture order for now; the automatic cull (module 05) will rank by quality.
`settings_hash` identifies the mode, strictness, gap and group size the groups were made with, so
`--strictness strict` gives another one.

Each frame's hash and description are kept in the shoot's cache, so grouping the same folder
again, with any strictness or gap, says `"recomputed":0` and takes a moment; the groups
themselves are worked out afresh on every run. A frame whose embedded preview cannot be decoded
is listed under `errors` with code `preview_decode_failed` ("…: the embedded preview could not be
decoded; not grouped by similarity."), is in no group, still belongs to a scene by its time, and
is tried again next time.

Without the similarity model, or without the ONNX Runtime library, grouping still works and exits
with 0. The other two lines on stderr are "Grouping by similarity is limited: model clip-vit-b32
is damaged (checksum mismatch). Download it again with `keepers models download --group
similarity`." and "Grouping by similarity is limited: the ONNX Runtime library was not found. Put
it in the models folder or next to Keepers." The face models are not needed.

A `--gap` out of range exits with 1:

```json
{"schema":"keepers.error/1","code":"usage","message":"--gap must be a number of seconds from 0 to 60, not '61'."}
```

Ctrl-C stops grouping before the next frame and exits with 5 (`"message":"Grouping was
cancelled."`); the hashes and descriptions already computed are kept, and no groups are stored.
When Keepers' own data cannot be read or written, the command exits with 1 and code `io`
("Grouping could not read or write Keepers' data: …"); a verified similarity model that fails to
run exits with 10 and code `model_failed` ("The similarity model failed to run: …").

## The automatic cull: `keepers analyse` and `keepers cull`

`keepers analyse` runs everything in one command: it scans the folder, scores every frame, checks
the faces when the face models are installed, groups bursts and near-duplicates, and culls:

```sh
keepers analyse tests/fixtures/gen/blur-ladder --data-dir keepers-data
```

```text
Face and eye checks are off: the face models are not installed. Download them with `keepers models download`.
Grouping by similarity is limited: the similarity model is not installed. Download it with `keepers models download --group similarity` for better groups.
6 frames: 1 pick, 5 rejects, 0 unflagged.
```

Every frame becomes a pick, a reject or unflagged (`none`). `keepers cull` is the same command;
use whichever name reads better. Each stage keeps its results in the shoot's cache, so running it
again, with any settings, only works out the cull itself afresh. The missing models are not
needed: without the face models no eyes are judged, and without the similarity model groups are
made from hashes, each said once on stderr as above, and the exit code is 0.

Each analysed frame gets three components between 0 and 1:

- **focus**: its sharpest tile against the shoot. A frame as sharp as the shoot's 90th percentile,
  or sharper, scores 1, so a soft frame is soft compared with the rest of the same shoot.
- **exposure**: 1, less a tenth for each percent of clipped highlights, a fortieth for each percent
  of crushed shadows, and how far the mean brightness strays outside 0.20 to 0.70.
- **eyes**: the share of open eyes among the faces whose eyes could be judged (an uncertain face
  counts half); 1 for a frame without faces, or when the faces were not checked.

`face_focus` is the sharpest face against the shoot's 90th percentile of faces, shown when a face
was judged (`null` otherwise). The **composite** is `0.5 × focus + 0.2 × exposure + 0.3 × eyes`.
Then, in order:

1. **Rules** reject a frame whatever its score: motion blur (a strongly one-directional frame whose
   focus is under 0.60), out of focus (focus under 0.40), face out of focus (the sharpest face
   under 0.40 in an otherwise sharp frame), eyes closed (a face with both eyes closed, except in a
   burst where every frame has one, so a burst is never rejected whole for it) and, only with
   `--reject-exposure`, over- and underexposed as `keepers score` flags them. These levels are
   `--focus normal`; `lenient` uses 0.25 and 0.45, `strict` 0.55 and 0.75.
2. **One per group**: of each group of bursts and near-duplicates, the frame with the highest
   composite (the earliest on a tie) is kept, and the others are rejected, each saying why.
3. **Keep target**: of the frames left, the best 30% of each scene are picks (rounded, halves up,
   and at least one per scene; frames that could not be analysed count in the scene's size). The
   rest stay unflagged.

With `--json` the command prints the `keepers.cull/1` document, here shortened to one frame:

```json
{"schema":"keepers.cull/1","shoot_id":"7502ecf038c9937ffad9c13eed73eb0d",
 "settings":{"version":1,"mode":"keep_percent","keep_percent":30,"min_composite":0.6,"per":"scene","one_per_group":true,
  "reject_closed_eyes":true,"focus":"normal","reject_exposure":false,"strictness":"normal","burst_gap_s":2.0,"style":false},
 "settings_hash":"689dbfbc94876b60","faces_checked":false,"grouping":"hash_only",
 "frames":[…,{"index":1,"frame_id":"d6e1bcceb8f367d413081e792b21dacd","path":"IMG_0002.jpg","group":"g0001","scene":"s001",
  "components":{"focus":0.6635723927782996,"exposure":1.0,"eyes":1.0,"face_focus":null},"composite":0.8317861963891497,
  "auto":{"flag":"reject","reasons":[{"code":"not_best_in_group","text":"a sharper frame of this burst was kept",
   "group":"g0001","best":0,"better_by":"focus"}]},
  "decision":{"flag":"reject","stars":0,"label":null,"source":"auto"}},…],
 "groups":[{"id":"g0001","members":[0,1,2,3,4,5],"best":0}],"scenes":[{"id":"s001","first":0,"last":5}],"errors":[],
 "summary":{"frames":6,"pick":1,"reject":5,"none":0,"user_decisions":0}}
```

`auto` is the automatic decision and `decision` the one that counts: yours when you made one
(`"source":"user"`, see the next chapter), else the automatic one. `summary` counts the decisions
that count. Every automatic decision has at least one reason, in this order: the rules that fired,
then the group, then the keep target. A frame rejected by a rule carries only its rule reasons.

| Code | Text | With |
|---|---|---|
| `motion_blur` | motion blur | `angle_deg` |
| `out_of_focus` | out of focus | `focus`, `threshold` |
| `subject_out_of_focus` | face out of focus | `face_focus`, `threshold` |
| `eyes_closed` | eyes closed: 2 of 3 faces | `closed`, `faces` |
| `overexposed` | overexposed: 7% clipped highlights | `clip_high_pct` |
| `underexposed` | underexposed: 25% crushed shadows | `crush_low_pct` |
| `not_best_in_group` | a sharper frame of this burst was kept (or: a frame with open eyes …, a better-exposed frame …, an earlier frame of this burst with the same score was kept) | `group`, `best`, `better_by` |
| `best_in_group` | best of a burst of 6 | `group`, `size` |
| `top_percent` | in the top 30% of this scene (or: of the shoot) | `percent`, `rank`, `of` |
| `below_keep_target` | below the keep target | `rank`, `of` |
| `above_threshold`, `below_threshold` | score 0.83 is above the threshold 0.80 | `composite`, `threshold` |
| `not_analysed` | could not be analysed | |

`better_by` names the component the kept frame leads by most, weighted as in the composite, or
`order` when it leads by none. A frame whose embedded preview cannot be decoded has `null`
components and composite, is unflagged with `not_analysed`, and is listed under `errors` as in
`keepers group`. `groups[].best` is the frame kept from each group, or `null` when every frame of
the group was rejected by a rule or `--no-one-per-group` is given.

The settings:

- `--keep PERCENT` (1 to 100, default 30) and `--per scene|shoot` (default `scene`): how much of
  each scene, or of the whole shoot, becomes picks.
- `--mode keep-percent|threshold` and `--min SCORE` (0 to 1, default 0.6): in threshold mode every
  frame left whose composite is at least `--min` is a pick, whatever the scene.
- `--focus lenient|normal|strict` (default `normal`): the focus levels above.
- `--reject-closed-eyes` / `--no-reject-closed-eyes` (rejected by default),
  `--reject-exposure` / `--no-reject-exposure` (not rejected by default),
  `--one-per-group` / `--no-one-per-group` (on by default).
- `--strictness loose|normal|strict`: how alike frames must be to share a group, as for
  `keepers group`.
- `--threads N` and `--progress jsonl` work as for `keepers score`; the stages are `scan`, `score`,
  `faces` (with the face models) and `group`.

Keepers remembers the settings of a shoot: the ones a cull used are recorded in its decision
journal when they changed, and the next run starts from them, so a flag only needs giving once:

```sh
keepers cull tests/fixtures/gen/blur-ladder --keep 50 --no-one-per-group --data-dir keepers-data
keepers cull tests/fixtures/gen/blur-ladder --data-dir keepers-data
```

prints, after the lines about the models on stderr:

```text
6 frames: 2 picks, 4 rejects, 0 unflagged.
6 frames: 2 picks, 4 rejects, 0 unflagged.
```

A shoot without recorded settings starts from `cull_defaults` in `settings.json` in the data
folder, read field by field over the defaults (for example `{"cull_defaults":{"keep_percent":20,
"reject_exposure":true}}`), and without one from the defaults above. `settings_hash` identifies
the settings, so two documents with the same hash were culled alike.

A value out of range exits with 1 and code `invalid_argument` before anything runs: "keep must
be between 1 and 100 (got 0)", "min must be between 0 and 1 (got 1.5)", "unknown focus setting
'blurry' (use lenient, normal or strict)". A `settings.json` that is not valid JSON, or holds a
value out of range, exits with 1 and code `settings_invalid` ("settings.json is not valid: …").
When the decision journal cannot be written the code is `journal_write_failed`. A shoot whose
journal was saved by a newer Keepers is culled and printed, but nothing is recorded in it, and
stderr says "This shoot was saved by a newer Keepers. Update Keepers to edit it." Ctrl-C and
errors of the earlier stages exit as they do in those stages' own commands.

## Your own decisions: `keepers decide`, `keepers undo` and `keepers redo`

Your decisions always win over the automatic ones and survive every later cull, whatever the
settings. `keepers decide` takes one or more frames, by index or by frame id, and one change:

```sh
keepers decide tests/fixtures/gen/blur-ladder --frame 1 --flag pick --data-dir keepers-data --json
```

```json
{"schema":"keepers.decide/1","shoot_id":"7502ecf038c9937ffad9c13eed73eb0d","changed":[{"index":1,"frame_id":"d6e1bcceb8f367d413081e792b21dacd","decision":{"flag":"pick","stars":0,"label":null,"source":"user"}}]}
```

- `--flag pick|reject|none` sets your flag; `none` means unflagged by you.
- `--stars 0` to `5` and `--label red|yellow|green|blue|purple|none` set stars and a colour label;
  they do not touch the flag.
- `--reset` drops your flag, so the frame goes back to the automatic one; stars and label stay.
- `--accept-auto` makes the frames' current automatic flags your own, so a later cull with other
  settings leaves them as they are.

Repeat `--frame` for several frames (`--frame 1 --frame 0`); each is changed once. Without
`--json` the command says how many frames changed:

```sh
keepers decide tests/fixtures/gen/blur-ladder --frame 1 --frame 0 --stars 4 --data-dir keepers-data
```

```text
2 frames changed.
```

`keepers undo` takes back the latest decision and `keepers redo` brings back the last one taken
back; both print the same document for the frames that changed:

```sh
keepers undo tests/fixtures/gen/blur-ladder --data-dir keepers-data --json
```

```json
{"schema":"keepers.decide/1","shoot_id":"7502ecf038c9937ffad9c13eed73eb0d","changed":[{"index":0,"frame_id":"bb1ddf829a310b2411064a012e18bd9b","decision":{"flag":"pick","stars":0,"label":null,"source":"auto"}},{"index":1,"frame_id":"d6e1bcceb8f367d413081e792b21dacd","decision":{"flag":"pick","stars":0,"label":null,"source":"user"}}]}
```

A new decision after an undo ends what can be redone. With nothing left the commands exit with 1:
`nothing_to_undo` ("Nothing to undo.") and `nothing_to_redo` ("Nothing to redo."). A frame that is
not in the shoot exits with 1 and code `invalid_argument` ("no frame 999 in this shoot"), and
nothing is written. A shoot saved by a newer Keepers exits with 1 and code `read_only_shoot`.

Decisions are kept in the shoot's decision journal, `decisions/<shoot_id>.jsonl` in the data
folder: one line per decision, only ever added to, written to disk before the command returns.
An undo is a line of its own and a redo a copy of the decision it brings back, so the journal is
the full history. Everything else Keepers keeps (the cache, the thumbnails, the shoot index) can
be deleted and is rebuilt: analysing the folder again gives the same document, your decisions
included. Before deciding, each of these commands runs the same cached pipeline as `keepers cull`
with the shoot's recorded settings, so `--accept-auto` accepts the flags you would see now.

## Export to your editor: `keepers export`

`keepers export` writes the cull where your editor reads it: an XMP sidecar beside each photo with
its rating, its colour label and, for a reject, the mark that editor understands. It never changes
a photo file, it keeps everything another program wrote in a sidecar that is already there, and
nothing is written until you have seen what will happen. Like `keepers decide`, it first runs the
same cached pipeline as `keepers cull` with the shoot's recorded settings, so the flags it writes
are the ones `keepers cull` shows.

Export writes into the shoot folder, so the examples use a copy: the generated `containers` set
(eight RAW files, one per camera family) in a folder named `shoot`, with a sidecar `P2006.xmp`
another program left there (a rating of 2 and a develop setting). Frames 0 and 3 are picked and
frame 0 gets 4 stars and the green label:

```sh
keepers decide shoot --frame 0 --frame 3 --flag pick --data-dir keepers-data
keepers decide shoot --frame 0 --stars 4 --data-dir keepers-data
keepers decide shoot --frame 0 --label green --data-dir keepers-data
```

Look first with `--dry-run`, which writes nothing:

```sh
keepers export shoot --target lightroom --dry-run --data-dir keepers-data
```

```text
Will write 1 new sidecars and update 1 (backing up 1). No original file is changed.
```

With `--json` it prints the plan, `keepers.export.plan/1`, with every frame it leaves out and why:

```json
{"schema":"keepers.export.plan/1","plan_id":"5d09111fd7bf5ca9","target":"lightroom","selection":"picks","frames":3,"sidecars_new":1,"sidecars_merged":1,"backups":1,"embedded_only":1,"conflicts":[{"path":"IMG_2007.DNG","code":"embedded_only","message":"IMG_2007.DNG: Lightroom Classic reads ratings inside JPEG and DNG files, not from sidecars; not written."}],"copies":0,"moves":0,"bytes":0,"destination":null,"summary":"Will write 1 new sidecars and update 1 (backing up 1). No original file is changed."}
```

The three picks are frames 0 and 3 and the automatic pick `P2006.RW2`. Without `--dry-run` the
export runs and prints what it did (`--json` gives the `keepers.export.report/1` document):

```sh
keepers export shoot --target lightroom --data-dir keepers-data
```

```text
Export 4dc14f71-0001: wrote 1 new sidecars, updated 1, copied 0 files, moved 0 files.
```

`IMG_2002.xmp` is new:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Keepers XMP 1">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:xmp="http://ns.adobe.com/xap/1.0/"
        xmp:Rating="4"
        xmp:Label="Green"/>
  </rdf:RDF>
</x:xmpmeta>
```

and in `P2006.xmp` only `xmp:Rating="2"` became `xmp:Rating="1"`: every other byte, the develop
setting included, is as it was. (`P2006.RW2` is a pick without stars, which is written with 1
star; `--unrated-pick-stars` changes that.) Its earlier version is kept in the data folder.

### Editors

| `--target` | Sidecar | JPEG and DNG frames | A reject, by default |
|---|---|---|---|
| `lightroom` (Lightroom Classic, LightCraft) | `IMG_0001.xmp`, one per frame (a RAW + JPEG pair has one) | not written (`embedded_only`): Lightroom Classic reads their metadata from inside the file | rating 0 and the red label |
| `captureone` | `IMG_0001.xmp`, one per frame | written | rating 0 and the red label (Capture One has no reject state) |
| `darktable` | `IMG_0001.CR3.xmp` beside every file of the frame | written | rating −1 |

Stars become the rating (0 to 5) and the colour label its name (Red, Yellow, Green, Blue, Purple)
or, for darktable, its number (0 red to 4 purple). A frame without a label gets none, and Keepers
never removes a field. Your editor then reads them: in Lightroom Classic with Metadata > Read
Metadata from Files; in Capture One when its sidecar sync is set to Load or Full Sync, or with Load
Metadata; darktable when it imports the folder.

### Options

- `--select picks|picks-and-rejects|all|stars:N`: which frames get a sidecar, by their decision
  now: picks (the default), picks and rejects, every frame, or frames not rejected with at least
  N stars (1 to 5).
- `--unrated-pick-stars N` (0 to 5, default 1): the rating of a pick without stars.
- `--reject-as rating|red|none`: a reject as rating −1 (with its own label), as rating 0 with the
  red label, or like an unflagged frame (its own stars and label). The default is in the table.
- `--copy-to D`, or `--move-to D --confirm-move`: the keepers (the selected frames that are not
  rejects) go to folder D with their RAW, their JPEG and the sidecars already beside them, each
  keeping its place under the shoot folder. A move needs `--confirm-move`.
- `--rejects-to R` (with a copy or a move): every rejected frame goes to folder R the same way.
- `--sidecars source|destination|both`: where Keepers' sidecars go with a copy or a move; the
  default is the destination. Without a copy or a move they go beside the originals.

```sh
keepers export shoot --target darktable --select picks-and-rejects --copy-to keepers --rejects-to rejects --dry-run --data-dir keepers-data
```

```text
Will write 8 new sidecars and update 0 (backing up 0), copy 10 files (2.1 MB) to keepers and rejects. No original file is changed.
```

Run without `--dry-run`, it fills `keepers/` with the three picks (`IMG_2002.CR3`,
`IMG_2002.CR3.xmp`, the travelling `IMG_2002.xmp`, …) and `rejects/` with the five rejects, each
with its darktable sidecar. A file already at the destination with the same content is left and
reported as `already_there`; one with other content is not overwritten: the frame's files take the
next free name, `IMG_2002 (2).CR3`, `IMG_2002 (2).xmp`. Every copy is written to disk and its
SHA-256 compared with the original's before Keepers counts it; a move is a rename, and where the
destination is on another drive a copy, that check, and only then the original's removal. A copy
that does not match is removed and reported (`copy_verify_failed`, or `move_verify_failed` with
the original kept). Free space at each destination is checked before anything is written.

### What Keepers merges and what it leaves

In a sidecar that is already there Keepers changes only the values it owns: `xmp:Rating`, and the
label (`xmp:Label`, or `darktable:colorlabels` for darktable) when the frame has one. A value
written as an attribute or as an element is replaced in place; one that is missing is added to the
first `rdf:Description`, with its namespace declared when the file does not have it. Everything
else, including other programs' settings, keywords, comments and spacing, is copied byte for byte.
A sidecar that is not valid XMP is left alone and reported (`sidecar_unreadable`); so is a frame
whose sidecar name another file uses, for example `IMG_0001.xmp` and `IMG_0001.XMP` side by side,
or two RAW files of one name for the Adobe targets (`sidecar_name_conflict`). Before a sidecar is
changed its earlier version is copied to `backups/<shoot>/<export>/` in the data folder.

### Undo and the list of exports

Every export has an id and a log, `exports/<shoot>/<export>.jsonl` in the data folder, with each
file it wrote or moved and its SHA-256. `keepers export list` shows a shoot's exports, oldest
first:

```sh
keepers export list shoot --data-dir keepers-data
```

```text
4dc14f71-0001 2026-12-05T16:57:36.614Z lightroom 2 operations
4dc14f71-0002 2026-12-05T16:57:42.588Z darktable 18 operations
```

`keepers export undo` takes one back, newest operation first: new sidecars and copies are removed,
merged sidecars get their earlier version back, moved files go back where they were. A file
changed after the export is left as it is and reported (`undo_conflict`). Folders made at a
destination stay. An export is undone once.

```sh
keepers export undo 4dc14f71-0002 --data-dir keepers-data
```

```text
Export 4dc14f71-0002 undone: restored 0, removed 18, moved back 0.
```

Its `--json` document is `keepers.export.undo/1`; afterwards `keepers export list` adds
`, undone` to its line.

### When it says no

- `--move-to` without `--confirm-move`: "Moving needs --confirm-move." (`confirm_move_required`,
  exit 1). `--copy-to` with `--move-to`, or `--rejects-to` alone, is a usage error (exit 1).
- A `--select` it does not know: "--select takes picks, picks-and-rejects, all or stars:N with N
  from 1 to 5." (`invalid_argument`, exit 1).
- A destination inside the shoot folder: "Choose a destination outside the shoot folder."
  (`destination_inside_source`, exit 1).
- Not enough room: "Not enough free space at the destination: {need} needed, {free} free.", the
  sizes in megabytes (`not_enough_space`, exit 6).
- A planned write that is one of the shoot's own files: "… is one of the shoot's originals;
  Keepers never writes it." (`target_is_original`, exit 6).
- Files that changed between the plan and the run: "Files changed since the export was planned.
  Plan again." (`plan_stale`, exit 6); nothing is written.
- An export undone before: "Export 4dc14f71-0002 was already undone." (`already_undone`, exit 6);
  an id that names no export: "No export …" (`not_found`, exit 1).

A report with any `errors` entry exits with 6 and still prints the report; Ctrl-C stops the run
between frames (exit 5), and the report says what was done so it can be undone. A folder named
`undo` or `list` is given as `./undo`.

## The review window

The window is where you cull: everything the command line does, from the keyboard, without
touching your original files. From a copy of the source, build it and start it with:

```sh
npm --prefix app run build
cargo run -p keepers-app --features tauri/custom-protocol
```

(`tauri/custom-protocol` puts the built window inside the program; without it the program looks
for the development server of `npm --prefix app run tauri dev`. Installers come with module 11.)
The window keeps its data in the same data folder as the
command line (`KEEPERS_DATA_DIR` or the platform's data folder), so a shoot analysed in a
terminal opens with its cache, its settings and your decisions, and the other way round.

### Opening a folder

The first screen, Home, says "Open a folder of photos to start. Keepers never changes your
original files." Open a shoot in any of three ways:

- **Open folder…** (or Ctrl+O, Cmd+O on macOS) shows your system's folder picker.
- Drop a folder anywhere on the window; the "Drop a folder here" box shows where.
- Click one of the **Recent shoots**: each shows its name, number of frames and when you last
  opened it. A shoot whose folder has been moved, renamed or unplugged says "folder not found";
  open the folder where it is now with **Open folder…** and Keepers recognises the shoot by its
  photos and brings back your decisions. **Forget** takes a shoot off the list and deletes what
  Keepers keeps for it in its cache (thumbnails, scores, faces, groups); its decision journal stays,
  so opening the folder again brings your decisions back.

The grid fills as soon as the scan has found every frame, and the analysis starts by itself: the
status bar reads "{frames} frames · {picks} picks · {rejects} rejects · analysing {stage} {done}
of {total}" with **Cancel** (the stages are scan, score, faces and group). Until it finishes every
frame is unflagged; then the automatic cull appears, each frame with its reasons. For the generated
`wedding-mini` set (40 frames, no models installed) the finished cull reads "40 frames · 12 picks ·
12 rejects", the counts that set was built to give. A path that is not a folder, or a folder without photos,
opens nothing and shows the message the scan gives (for example "Not a folder: …"). **Home** in
the toolbar goes back to the list.

### Models

Face and eye checks need the face models, and grouping by content the larger similarity model;
none is downloaded unless you ask. The **Models** screen (shown on Home the first time, and in
**Settings** > Models) has one row per group, "Face and eye checks" and "Similarity grouping",
each with its size, its licence and "Installed" or "Not installed", a **Download** button, and
**Skip for now**. While a download runs a bar shows the megabytes done ("1.2 MB of 4.1 MB") with
**Cancel**; a failed or cancelled download shows its message and **Try again**, which continues
where it stopped. Without a connection it says "Models need a connection to download. Keepers
works without them: faces will not be checked."

While the face models are missing the grid shows a banner: "Face and eye checks are off: the face
models are not installed." with **Download** and their size. The download then shows in the
status bar ("downloading 1.2 MB of 4.1 MB", with **Cancel**), and when it finishes the shoot is
analysed again so its faces are checked. Everything else works without the models.

### The grid

Every frame of the shoot, as thumbnails, in the order they were taken. Each shows a chip "pick"
or "reject" when it is flagged (none when it is unflagged), its stars, its colour label and its
first reason ("motion blur", "a sharper frame of this burst was kept", …). A group of bursts and
near-duplicates is folded into one frame, its best, with a badge "×5" counting its frames; G
unfolds it in place and G again folds it. Click a frame to make it the current one, double-click
to open it in the loupe. Grey cells fill in as their thumbnails arrive.

The filter bar narrows the grid; the filters combine, so a frame shows only when it matches all of
them:

- **Flag**: picks, rejects or unflagged. **Stars**: at least 1 to 5. **Label**: one colour.
- **Reason**: frames with that automatic reason, for example "eyes closed" or "out of focus".
- **In a group**, **Has faces** (faces were checked and at least one found), **Eyes closed** (at
  least one face with both eyes closed).

The status bar counts the frames that match. When none do the grid says "No frames match these
filters." with **Clear filters**. When some files could not be read, the status bar says "3 files
could not be read"; click it for the list with each file's reason. Esc closes the list.

### The loupe

Space opens the current frame large; Space or Esc goes back to the grid. Its thumbnail shows at
once, then the largest preview embedded in the file, turned upright. Z switches between the whole
frame and 100%; Shift+Z zooms to 100% on the first face and steps through the faces, one per
press. Each face found has a box with its eye state (eyes open, eyes closed, eyes uncertain, too
small to judge), in its own colour. Beside the picture: the file, the EXIF line ("1/250 s · f/2.8
· ISO 800 · 85 mm", leaving out what the camera did not record), camera and lens, the decision
(yours or automatic), **Pick**, **Reject** and **Unflag**, and every reason for the automatic
decision. When the embedded preview cannot be decoded the loupe says "The preview of this frame
could not be read." and keeps the thumbnail.

### Compare

C opens compare: with two to four frames selected in the grid (Shift and the arrows), those frames;
otherwise, on a frame of a group, the group's top four, its best frame first. With more than four
selected it says "Compare shows up to 4 frames." The active pane is outlined; ← and → (or ↑
and ↓) move it, and P, X, U, 0 to 5 and 6 to 9 act on its frame. Z zooms every pane at once,
and at 100% scrolling one pane pans the others to the same place. Each pane shows its decision,
its score (the composite, two decimals) and its reasons. Esc or Space goes back to the grid.

### Keys

| Key | Action |
|---|---|
| ← → ↑ ↓ | move (grid); previous / next frame (loupe); the active pane (compare) |
| Shift+arrows | extend the selection (grid) |
| Space | grid ↔ loupe |
| P / X / U | pick / reject / unflag |
| 0–5 | stars |
| 6 / 7 / 8 / 9 | red / yellow / green / blue label; the same key again clears it |
| Z, Shift+Z | fit ↔ 100%; the next face at 100% (loupe) |
| C | compare the selection or the group |
| G | unfold or fold the group |
| Ctrl+Z / Ctrl+Shift+Z | undo / redo (Cmd on macOS) |
| Ctrl+E | the export dialog |
| Ctrl+O | open a folder |
| Esc | close the shortcut list; back to the grid; clear the selection |
| ? | the shortcut list |

In the grid P, X, U, the digits and the labels act on the selection when there is one, else on the
current frame. With **Advance after flag** on (the default) P, X and U then move to the next frame,
in the grid when nothing is selected and in the loupe; in compare the active pane stays. Keys typed
into a filter, a setting or another field belong to that field.

Every decision is written to the shoot's journal before the window shows it, the same journal
`keepers decide` writes. If it cannot be written the frame keeps its previous decision and the
window says why: "Your decision could not be saved: …". Undo and redo step through the journal as
`keepers undo` and `keepers redo` do.

### The cull panel

Beside the grid, the controls that steer the automatic cull, the same settings as `keepers cull`:

- **Keep about** 5% to 80%, in steps of 5 (`--keep`), **Per scene** or **Whole shoot** (`--per`).
- **Focus**: Lenient, Normal or Strict (`--focus`).
- **Reject closed eyes** (`--reject-closed-eyes`) and **One per burst** (`--one-per-group`).
- **Grouping**: Loose, Normal or Strict (`--strictness`), how alike frames must be to share a group.

Each change runs the cull again from the cached analysis ("Updating the cull…") and says how many
decisions changed ("12 decisions changed"); the grid and the counts follow. Your own decisions
never change. The settings are remembered for the shoot, as `keepers cull` remembers them. Until
the first analysis has finished the controls are off: "Available when analysis finishes."

### Export

Ctrl+E (Cmd+E on macOS) opens the export dialog over the open shoot, the window's
`keepers export`. Choose the **Editor** (Lightroom Classic, Capture One or darktable; the line
under it says how that editor reads the sidecars), **Which frames** (Picks, Picks and rejects, All
frames, or Rated at least… with **Minimum stars**), **Stars for a pick without stars**, **Write
rejects as** (Default for this editor, Rating −1, Red label, Not written) and **Copy or move**
(Leave the files where they are, Copy to a folder, Move to a folder). To copy or move, give the
**Destination folder** (typed, or **Choose…**), optionally a **Rejects folder**, and where the
**Sidecars** go (Default, Beside the originals, At the destination, Both).

**Preview** asks the core for the plan and shows its sentence (for the shoot of the export chapter,
"Will write 1 new sidecars and update 1 (backing up 1). No original file is changed.") and every
frame it leaves out, with the reason. **Export** runs that plan; it is available once there is a
preview, and any change to the options asks for a new one. A move first asks "Move 5 files? They
will be removed from the shoot folder after each copy is verified." with **Move** and **Don't
move**. While it runs the dialog shows "Exporting…" with its progress and **Cancel**; then what was
done ("Wrote 1 new sidecars, updated 1, copied 0 files, moved 0 files."), any file that failed,
**Undo this export** (then "Export undone.") and **Close**. Errors (a destination inside the shoot
folder, files changed since the preview) show in the dialog. Esc closes it, except while an export
runs.

### Settings

**Settings** in the toolbar has two tabs. General: **Threads** (how many frames are analysed at
once, 0 to 64; 0 = automatic), **Advance after flag**, and **Check for updates** (kept for when
updates arrive with module 11; Keepers makes no request now). Models: the Models screen above.
They are kept in `settings.json` in the data folder, together with the `cull_defaults` a new shoot
starts from; a value out of range is refused with its reason ("threads must be between 0 and 64").
Esc or **Close** closes them.
