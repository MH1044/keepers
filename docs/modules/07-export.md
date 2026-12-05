# 07: Export

## Goal

The cull lands in the photographer's editor: ratings, colour labels and rejects are written as XMP
sidecars that Lightroom Classic, Capture One or darktable read, existing sidecars are merged without
losing anything Keepers does not own, prior versions are backed up, and the last export can be undone.
Keepers can also copy or move the keepers (and optionally the rejects) to another folder. Nothing is
written before the user has seen a dry-run summary, and no original file is ever changed.

## Depends on

05, 06.

## Scope

1. Targets (ADR-0005; the sources that settled each row are under Design notes):

   | Target | Sidecar name | JPEG and DNG frames | Rating | Label | Reject (default `reject_as`) |
   |---|---|---|---|---|---|
   | `lightroom` (Lightroom Classic and LightCraft) | `<stem>.xmp` beside the primary; a RAW + JPEG pair has one | not written (`embedded_only`) | `xmp:Rating` 0–5 | `xmp:Label` Red, Yellow, Green, Blue, Purple | `red`: rating 0 and `xmp:Label="Red"` (Lightroom Classic does not read `xmp:Rating="-1"` as rejected) |
   | `captureone` | `<stem>.xmp` beside the primary; a RAW + JPEG pair has one | written | `xmp:Rating` 0–5 | `xmp:Label`, the same five names | `red` (Capture One has no reject state; its own guide marks rejects with the red tag) |
   | `darktable` | `<name>.<ext>.xmp` beside every file of the frame | written | `xmp:Rating` 0–5 | `darktable:colorlabels` Seq, red 0, yellow 1, green 2, blue 3, purple 4 | `rating`: `xmp:Rating="-1"` |

2. Mapping options: `unrated_pick_stars` (0 to 5, default 1: a pick with 0 stars is written with this
   rating); `reject_as` `rating` (−1) | `red` (rating 0 and label Red) | `none` (a reject is written like an
   unflagged frame: its own stars and label); default per target in the table. Rating is always written
   for an exported frame; a label only when the frame has one (or `reject_as red` gives it Red); Keepers
   never deletes a field.
3. New sidecars are byte-exact per the templates below (UTF-8, no BOM, LF, final newline,
   `x:xmptk="Keepers XMP 1"`).
4. Merge into an existing sidecar with `quick-xml` events, by the exact rules under Interfaces: an owned
   property present as an attribute or as an element has only its value replaced; an absent one is added
   to the first `rdf:Description` (declaring its namespace if needed; a self-closing Description is opened
   for `darktable:colorlabels`); every other byte is copied unchanged. A sidecar that is not well-formed is
   left alone (`sidecar_unreadable`).
5. Backups and log: before any change to an existing sidecar, a copy goes to
   `data/backups/<shoot>/<export_id>/<seq>-<file name>`; an export log
   `data/exports/<shoot>/<export_id>.jsonl` records every operation (`sidecar_create`, `sidecar_merge`,
   `copy`, `move`) with paths and SHA-256, one line appended and synced after each operation.
6. `export undo <export_id>`: operations reversed in reverse order when the current file still has the
   hash the log recorded; otherwise it is left and reported (`undo_conflict`); an export is undone once.
7. Selection on effective decisions: `picks` (default; flag pick), `picks-and-rejects`, `all`, `stars:N`
   (N 1 to 5: not rejected and at least N stars).
8. Copy or move keepers (selected frames whose flag is not reject) to a destination, and with
   `rejects_to` every rejected frame to a second one: RAW, companion and the frame's existing sidecars
   travel together, keeping their path relative to the shoot folder; collision-safe names
   `IMG_0001 (2).CR3`; identical content already there is skipped (`already_there`); every copy is
   synced and its SHA-256 checked; a move is a rename, and where the rename crosses volumes a copy, sync,
   SHA-256 check, then delete; a free space check first. Keepers' sidecars go to `source`, `destination`
   or `both` (default: `source` without copy or move, `destination` with either).
9. Plan then run: `plan_export` records each source file's and existing sidecar's size and mtime and
   returns the plan with its summary; `run_export` refuses a stale plan before writing anything.
10. Guards: never write a path equal to any original's path (`target_is_original`); destinations must be
    outside the shoot folder (`destination_inside_source`).
11. CLI `keepers export <dir> --target <t> [--select …] [--unrated-pick-stars N] [--reject-as …]
    [--copy-to D | --move-to D --confirm-move] [--rejects-to D] [--sidecars …] [--dry-run] --json`,
    `keepers export undo <export_id> --json`, `keepers export list <dir> --json`.
12. The export dialog (PRODUCT §5) with the dry-run summary, a move confirmation, progress with Cancel,
    the result with "Undo this export", and Ctrl+E; Tauri commands `export_plan`, `export_run`,
    `export_undo`.

Templates (Adobe targets, a pick with 0 stars and a green label):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Keepers XMP 1">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:xmp="http://ns.adobe.com/xap/1.0/"
        xmp:Rating="1"
        xmp:Label="Green"/>
  </rdf:RDF>
</x:xmpmeta>
```

darktable, the same frame (`IMG_0001.CR3.xmp`; namespace `http://darktable.sf.net/` as darktable
itself writes it):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Keepers XMP 1">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:xmp="http://ns.adobe.com/xap/1.0/"
        xmlns:darktable="http://darktable.sf.net/"
        xmp:Rating="1">
      <darktable:colorlabels>
        <rdf:Seq>
          <rdf:li>2</rdf:li>
        </rdf:Seq>
      </darktable:colorlabels>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
```

A frame with no label: the Adobe template with `xmp:Rating="<r>"/>` and no `xmp:Label` line; the
darktable template with `xmp:Rating="<r>"/>` closing the Description start tag, no
`xmlns:darktable` line, no `darktable:colorlabels` element and no `</rdf:Description>` line. Every
other variant only changes the values: `<r>` is the rating (`-1` to `5`), the label is one of `Red`,
`Yellow`, `Green`, `Blue`, `Purple` (Adobe) or `0` to `4` (darktable).

Messages: `embedded_only` "{name}: Lightroom Classic reads ratings inside JPEG and DNG files, not from
sidecars; not written."; `sidecar_name_conflict` "{name}: another file uses the sidecar
name {sidecar}; not written."; `sidecar_unreadable` "{name}: the existing sidecar is not valid XMP; left
unchanged."; `destination_inside_source` "Choose a destination outside the shoot folder.";
`not_enough_space` "Not enough free space at the destination: {need} needed, {free} free.";
`plan_stale` "Files changed since the export was planned. Plan again."; `move_verify_failed` "{name}:
the copy did not match the original, so the original was kept."; `copy_verify_failed` "{name}: the
copy did not match the original and was removed."; `undo_conflict` "{path} changed after the export;
left as it is."; `target_is_original` "{path} is one of the shoot's originals; Keepers never writes
it."; `not_found` (undo) "No export {export_id}."; `already_undone` "Export {export_id} was already
undone."; `io` (per file) "{name}: {error}"; CLI `confirm_move_required` "Moving needs --confirm-move.";
CLI `invalid_argument` for `--select` "--select takes picks, picks-and-rejects, all or stars:N with N
from 1 to 5."; dry-run summary "Will write {new} new sidecars and update {merged} (backing up
{merged}), copy {copies} files ({size}) to {dest}. No original file is changed." (the copy clause reads
"move {moves} files ({size}) to {dest}" for a move, `{dest}` is "{destination} and {rejects
destination}" when both are given, and the clause is left out, with its comma, when nothing is copied
or moved); move confirmation "Move {n} files? They will be removed from the shoot folder after each copy
is verified." `{name}` is the frame's primary file path relative to the shoot folder with `/`;
`{sidecar}` the sidecar's path the same way; `{path}` an absolute path; sizes `{need}`, `{free}` and
`{size}` are `format!("{:.1} MB", bytes as f64 / 1e6)`, as `keepers models` prints them.

## Files

- `crates/keepers-core/src/export/{mod.rs,plan.rs,targets.rs,xmp_write.rs,xmp_merge.rs,copy.rs,log.rs,undo.rs,fs.rs}`
- `crates/keepers-core/src/view/export.rs` (the open shoot's export source, the dialog's types)
- `crates/keepers-cli/src/commands/export.rs`
- `app/src-tauri/src/commands.rs`, `app/src-tauri/src/state.rs` (plans kept per shoot, the export job)
- `app/src/api.ts`, `app/src/types.ts`, `app/src/state/export.ts`, `app/src/views/ExportDialog.tsx`,
  `app/src/state/store.ts` (`openExport`), `app/src/App.tsx`
- Tests: `crates/keepers-core/tests/07_export.rs`, `crates/keepers-core/tests/originals_untouched.rs`
  (export added), `tests/cases/07-export/`, `crates/keepers-fixtures/src/export_set.rs` (and its line in
  the generator's `main.rs` and `lib.rs`), `crates/keepers-cli/tests/golden.rs` (gains `before`),
  `crates/keepers-cli/tests/07_export_cli.rs`, `app/src-tauri/tests/export.rs`,
  `app/src/state/export.test.ts`, `app/src/views/export.test.tsx`, `app/src/fixtures/types.json` and
  `app/src/types.test.ts` (the new result types)
- `docs/adr/0005-sidecars-per-editor.md` (Accepted, with sources)

## Interfaces

### Core (`keepers_core::export`)

```rust
pub enum Target { Lightroom, CaptureOne, Darktable }          // serde: "lightroom" | "captureone" | "darktable"
pub enum Selection { Picks, PicksAndRejects, All, Stars(u8) }  // text: "picks" | "picks-and-rejects" | "all" | "stars:N"
pub enum RejectAs { Rating, Red, None }                        // serde: "rating" | "red" | "none"
pub enum SidecarPlace { Source, Destination, Both }            // serde: "source" | "destination" | "both"
impl Target { pub fn default_reject_as(self) -> RejectAs; }
impl FromStr for Selection { .. }  impl Display for Selection { .. }  // serde as the text form

/// The options object of the window and the CLI. Every key always present in JSON;
/// `reject_as: null` and `sidecars: null` take the defaults.
pub struct ExportOptions {
    pub target: Target, pub selection: Selection, pub unrated_pick_stars: u8,
    pub reject_as: Option<RejectAs>, pub copy_to: Option<PathBuf>, pub move_to: Option<PathBuf>,
    pub rejects_to: Option<PathBuf>, pub sidecars: Option<SidecarPlace>,
}
impl Default for ExportOptions  // lightroom, picks, 1, None, None, None, None, None

pub struct ExportFrame { pub index: u32, pub frame_id: FrameId, pub files: Vec<FileRef>, pub decision: FrameDecision }
pub struct ExportSource { pub shoot_id: ShootId, pub root: PathBuf, pub frames: Vec<ExportFrame> }
/// The open or culled shoot's frames with their files and effective decisions.
pub fn source_of(root: &Path, scan: &ScanResult, culled: &CulledShoot) -> ExportSource;

/// The owned values of one sidecar.
pub struct OwnedProps { pub rating: i8, pub label: Option<Label> }
pub enum XmpError { Unreadable }
pub fn new_sidecar(props: &OwnedProps, target: Target) -> Vec<u8>;
pub fn merge_sidecar(existing: &[u8], props: &OwnedProps, target: Target) -> Result<Vec<u8>, XmpError>;
/// Rating and label read back from a sidecar (owned properties only), for round trips and tests.
pub fn read_owned(bytes: &[u8], target: Target) -> Result<OwnedProps, XmpError>;
/// What a frame's sidecar carries under the options; `None` when the frame is not selected.
pub fn owned_props(decision: &FrameDecision, opts: &ExportOptions) -> Option<OwnedProps>;

/// Everything export does to files, injected so tests can fake free space or a bad copy.
pub trait ExportFs: Send + Sync {
    fn meta(&self, path: &Path) -> io::Result<Option<FsMeta>>;   // None: missing; links not followed
    fn list(&self, dir: &Path) -> io::Result<Vec<String>>;       // file names; a missing folder is empty
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn sha256(&self, path: &Path) -> io::Result<String>;         // lowercase hex, streamed
    fn available_space(&self, dir: &Path) -> io::Result<u64>;    // of the nearest existing ancestor
    fn create_dir_all(&self, dir: &Path) -> io::Result<()>;
    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;   // fails if it exists; synced
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;     // temp file beside it, synced, renamed over
    fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()>;       // fails if `to` exists; synced
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;         // ErrorKind::CrossesDevices across volumes
    fn remove(&self, path: &Path) -> io::Result<()>;
}
pub struct FsMeta { pub is_file: bool, pub size: u64, pub mtime_ns: i64 }
pub struct RealFs;   // std::fs; free space by statvfs (libc) and GetDiskFreeSpaceExW (windows-sys)

pub struct ExportPlan { .. }   // the operations, private; Clone
impl ExportPlan { pub fn document(&self) -> &PlanDocument; pub fn shoot_id(&self) -> &ShootId; }
pub fn plan_export(source: &ExportSource, opts: &ExportOptions, fs: &dyn ExportFs) -> Result<ExportPlan, ExportError>;
/// `Err(PlanStale)` when any recorded file changed since planning.
pub fn check_plan(plan: &ExportPlan, fs: &dyn ExportFs) -> Result<(), ExportError>;
pub fn run_export(plan: &ExportPlan, data: &DataDir, env: &Env, fs: &dyn ExportFs,
    progress: &dyn Progress, cancel: &CancelToken) -> Result<ExportReport, ExportError>;
pub fn undo_export(data: &DataDir, export_id: &str, env: &Env, fs: &dyn ExportFs) -> Result<UndoReport, ExportError>;
pub fn list_exports(data: &DataDir, shoot: &ShootId) -> Result<Vec<ExportSummary>, ExportError>;

pub enum ExportError {
    DestinationInsideSource, NotEnoughSpace { need: u64, free: u64 }, PlanStale,
    TargetIsOriginal { path: PathBuf }, NotFound { export_id: String },
    AlreadyUndone { export_id: String }, Io(String),
}
impl ExportError { pub fn code(&self) -> &'static str; }   // Display is the message above
```

`source_rules.rs` already allows write-capable file APIs in `export/`; `fs.rs` is the only file of
`export/` that calls `std::fs`.

### Documents (JSON; every key always present; paths relative to the shoot folder with `/` unless absolute is said)

- `PlanDocument`, CLI schema `keepers.export.plan/1`: `{"schema","plan_id","target","selection",
  "frames","sidecars_new","sidecars_merged","backups","embedded_only","conflicts":[{"path","code",
  "message"}],"copies","moves","bytes","destination","summary"}`. `frames`: selected frames;
  `sidecars_new`/`sidecars_merged`: sidecar operations (source and destination); `backups` =
  `sidecars_merged`; `embedded_only`: frames counted so; `conflicts`: every `embedded_only`,
  `sidecar_name_conflict` and `sidecar_unreadable`, by path then code (`path` is the frame's primary);
  `copies`/`moves`: files to copy or move (`already_there` ones excluded); `bytes`: their total size;
  `destination`: `copy_to` or `move_to` as given, else `null`; `plan_id`: the first 16 hex digits of
  SHA-256 over the plan's operations and recorded sizes and mtimes, so the same files and options give
  the same id.
- `ExportReport`, `keepers.export.report/1`: `{"schema","export_id","written","merged","backed_up",
  "copied","moved","skipped":[{"path","code"}],"errors":[{"path","code","message"}],"cancelled"}`.
  `skipped`: the plan's conflicts and each `already_there` file (its source path), by path then code;
  `errors`: run-time failures (`move_verify_failed`, `copy_verify_failed`, `io`, `target_is_original`).
- `UndoReport`, `keepers.export.undo/1`: `{"schema","export_id","restored","removed","moved_back",
  "errors":[{"path","code","message"}]}` (absolute paths).
- `ExportSummary`, `keepers.export.list/1` `{"schema","shoot_id","exports":[ExportSummary]}`:
  `{"export_id","target","created","operations","undone"}`, oldest first.
- The window receives the same objects without `schema`.

`export_id` = the shoot id's first 8 hex digits, `-`, then a 4-digit number one above the highest of
that shoot's existing logs (`5c1f0e9a-0001`), so it is unique, sortable and needs no clock.

### Export log (`data/exports/<shoot>/<export_id>.jsonl`; absolute native paths)

```jsonl
{"op":"export","export_id":"5c1f0e9a-0001","shoot_id":"…","target":"lightroom","plan_id":"…","ts":"…"}
{"op":"sidecar_create","seq":1,"path":"…","sha256":"…"}
{"op":"sidecar_merge","seq":2,"path":"…","backup":"…","sha256_before":"…","sha256_after":"…"}
{"op":"copy","seq":3,"from":"…","to":"…","sha256":"…"}
{"op":"move","seq":4,"from":"…","to":"…","sha256":"…","method":"rename"}
{"op":"undo","ts":"…"}
```

`method` is `rename` or `copy_delete`. The `undo` line is appended when the export is undone; an
export whose log has it gives `already_undone`. Undo, newest operation first: `sidecar_create` and
`copy` remove the file when its hash is the logged one (a missing file is fine, anything else is an
`undo_conflict`); `sidecar_merge` writes the backup back when the file's hash is `sha256_after`;
`move` moves `to` back to `from` (rename, else copy, sync, check, delete) when `to` has the logged hash
and nothing is at `from`. Folders created at a destination are left.

### Planning rules

- Selected frames get `owned_props`: pick → stars, or `unrated_pick_stars` when stars are 0; none →
  stars; reject → by `reject_as` (`rating`: −1 and the frame's label; `red`: 0 and Red; `none`: stars
  and label). The label is the frame's own unless `red` replaces it.
- Sidecar paths per the table. An existing sidecar is found case-insensitively in the file's folder
  (`IMG_0001.XMP` counts); two names that differ only in case, or a sidecar path that exists and is
  not a file, or two planned sidecars on one path, give `sidecar_name_conflict` and nothing is
  written for that frame. An existing sidecar is read at planning: well-formed → `sidecar_merge`,
  else `sidecar_unreadable`.
- A frame's existing sidecars are the files in its folder named, case-insensitively, `<stem>.xmp` or
  `<file name>.xmp` for any of its files. With a copy or move they travel with the frame, renamed with
  it (`IMG_0001 (2).xmp`, `IMG_0001 (2).CR3.xmp`).
- Destination names: the frame keeps its relative path when every target file of the frame is
  missing or has the same SHA-256 as its source (those are `already_there` and skipped); otherwise the
  stem gains ` (2)`, ` (3)`, … until that holds. The same check applies to the rejects destination.
- Order: by frame index; per frame the source sidecar operation, then the copies or moves (primary,
  companions, existing sidecars, by name), then the destination sidecar operation, which merges into
  the travelled sidecar (with a backup) or creates a new one.
- Free space: per destination, the bytes of its copies and moves plus 64 KiB per sidecar written
  there, against `available_space`; short → `not_enough_space` for the plan.
- Guards: destinations are made absolute and compared by path components, case-insensitively, with
  the shoot folder; equal or inside → `destination_inside_source`. Every planned write (sidecar,
  copy or move target, backup excluded) is compared the same way with every original's absolute path
  → `target_is_original`, at planning (the plan is refused) and again before each write at run.
- Stale check: the plan records size and mtime of every file of every selected or travelling frame
  and of every existing sidecar it reads, and that each planned new sidecar was missing; any change →
  `plan_stale`, nothing written.
- Run: a failure of one operation is an `errors` entry and the frame's remaining operations are
  skipped; the next frame goes on. Cancel is checked between frames (`cancelled: true`). Progress
  stage `export`, total = operations.

### XMP merge rules (exact bytes)

Matching is by namespace URI and local name, whatever the prefix: `xmp` =
`http://ns.adobe.com/xap/1.0/`, `darktable` = `http://darktable.sf.net/`, `rdf` =
`http://www.w3.org/1999/02/22-rdf-syntax-ns#`. Owned: `xmp:Rating` always; `xmp:Label` (Adobe
targets) or `darktable:colorlabels` (darktable) when the frame has a label.

1. Well-formed means: UTF-8, quick-xml reads to the end without an error, every start tag is closed,
   and there is an `rdf:RDF` element with at least one `rdf:Description` in it. Otherwise
   `Unreadable` and the file is not touched.
2. D = the first `rdf:Description` in document order.
3. Every occurrence of an owned property as an attribute of any element: only the bytes between its
   quotes change. As an element with text content (`<xmp:Rating>2</xmp:Rating>`): only the text
   changes. `darktable:colorlabels` as an element: everything between its start and end tags becomes
   `\n{e}  <rdf:Seq>\n{e}    <rdf:li>N</rdf:li>\n{e}  </rdf:Seq>\n{e}`, where `{e}` is the spaces and
   tabs before the element's `<` on its line (a self-closing `<darktable:colorlabels/>` becomes the
   start tag, that content and the end tag).
4. An absent `xmp:Rating` or `xmp:Label` is added to D's start tag right after its last attribute (or
   its name), as ` xmp:Rating="4"` (one space before), declarations first: ` xmlns:xmp="…"` when no
   prefix is bound to the namespace at D (prefix `xmp`, or `xmp2`, `xmp3`, … when `xmp` is bound to
   something else), then Rating, then Label. An existing prefix bound to the namespace is used.
5. An absent `darktable:colorlabels` is added as D's first child. With `{d}` the spaces and tabs before
   D's `<` on its line, the block is `{d}  <darktable:colorlabels>\n{d}    <rdf:Seq>\n{d}      <rdf:li>N</rdf:li>\n{d}    </rdf:Seq>\n{d}  </darktable:colorlabels>`;
   it goes right after D's start tag `>` as `\n` + block; a self-closing D has its `/>` replaced by
   `>` + `\n` + block + `\n{d}</rdf:Description>` (whitespace before `/>` stays). Its namespace is
   declared on D by rule 4 when needed.

### CLI

`keepers export <dir> --target lightroom|captureone|darktable [--select picks|picks-and-rejects|all|stars:N]
[--unrated-pick-stars 0..5] [--reject-as rating|red|none] [--copy-to D | --move-to D --confirm-move]
[--rejects-to D] [--sidecars source|destination|both] [--dry-run] [--data-dir D] [--threads N]
[--progress jsonl] [--json]`; `keepers export undo <export_id> [--data-dir D] [--json]`;
`keepers export list <dir> [--data-dir D] [--json]` (a folder named `undo` or `list` is given as
`./undo`). The export runs the cached pipeline of `keepers cull` with the recorded settings first (as
`keepers decide` does), then plans; `--dry-run` prints the plan, otherwise it runs and prints the
report. Usage errors (exit 1): `--copy-to` with `--move-to`, `--rejects-to` without either,
`--move-to` without `--confirm-move` (`confirm_move_required`), a bad `--select` (`invalid_argument`).
Exit codes: `destination_inside_source`, `not_found`, `io` 1; `not_enough_space`, `plan_stale`,
`target_is_original`, `already_undone`, and a report or undo report with any `errors` entry 6 (the
document is still printed on stdout); a cancelled run 5. Text output (without `--json`): the plan's
summary sentence; "Export {export_id}: wrote {written} new sidecars, updated {merged}, copied {copied}
files, moved {moved} files." then one line `{path}: {message}` per error; "Export {export_id} undone:
restored {restored}, removed {removed}, moved back {moved_back}."; one line per export
"{export_id} {created} {target} {operations} operations" with ", undone" when it was.

### Window

Commands (`keepers_app::commands`, `&AppState` first, `Result<T, ApiError>`):

| Command | Arguments | Result | Errors |
|---|---|---|---|
| `export_plan` | `shoot_id, options: ExportOptions` | `ExportPlan` (= `PlanDocument` without `schema`); the host keeps the latest plan of each shoot | `shoot_not_open`, `not_ready` (before analysis), `invalid_argument` (`copy_to` with `move_to`, `rejects_to` alone, stars out of range), `destination_inside_source`, `not_enough_space`, `target_is_original`, `io` |
| `export_run` | `plan_id` | `JobStarted`; progress events; `keepers://job-done` `{job_id, ok, error, export}` with `export` the `ExportReport` (null for every other job) | `not_found` (no kept plan with that id), `plan_stale` (checked before the job starts), `job_running` |
| `export_undo` | `export_id` | `UndoReport` | `not_found`, `already_undone`, `io` |

`JobDone` gains `export: ExportReport | null` (Rust `Option<ExportReport>`, `null` for analysis and
model jobs). New result types in `types.ts` `TYPE_KEYS` and `fixtures/types.json`: `ExportPlan`,
`ExportConflict {path, code, message}`, `ExportReport`, `ExportSkip {path, code}`, `ExportFileError
{path, code, message}`, `UndoReport`; `ExportOptions` is an argument type.

`api.ts`: `exportPlan(shootId, options) → call('export_plan', {shoot_id, options})`,
`exportRun(planId) → call('export_run', {plan_id})`, `exportUndo(exportId) → call('export_undo',
{export_id})`.

`state/export.ts` (pure):

```ts
export type FramesChoice = 'picks' | 'picks-and-rejects' | 'all' | 'stars'
export type Transfer = 'none' | 'copy' | 'move'
export interface ExportForm {
  target: ExportTarget; frames: FramesChoice; minStars: number; unratedPickStars: number
  rejectAs: 'rating' | 'red' | 'none' | null; transfer: Transfer; destination: string
  rejectsFolder: string; sidecars: 'source' | 'destination' | 'both' | null
}
export const DEFAULT_FORM: ExportForm   // lightroom, picks, 3, 1, null, 'none', '', '', null
export function buildOptions(form: ExportForm): ExportOptions
export function formProblem(form: ExportForm): string | null
export function moveConfirmation(n: number): string
export function reportText(report: ExportReport): string
```

`buildOptions`: `selection` is `form.frames`, or `stars:${minStars}` for `stars`; `copy_to` /
`move_to` is the trimmed destination for `copy` / `move` (else `null`); `rejects_to` the trimmed
rejects folder when transferring and not empty, else `null`; `reject_as`, `sidecars` and
`unrated_pick_stars` as in the form (`sidecars` `null` when `transfer` is `none`). `formProblem`:
"Choose a destination folder." when transferring with an empty destination, else `null`.
`reportText`: "Wrote {written} new sidecars, updated {merged}, copied {copied} files, moved {moved}
files." `moveConfirmation(n)`: the move confirmation sentence.

`ExportDialog` (`views/ExportDialog.tsx`, props `{shootId: string, onClose: () => void}`):
`role="dialog"` named "Export"; radio group "Editor" with "Lightroom Classic", "Capture One",
"darktable", and under it the chosen editor's help line in `data-testid="target-help"`: "Lightroom
Classic and LightCraft read these sidecars. Rejects get the red label unless you choose Rating −1.",
"Capture One reads these sidecars when its sidecar sync is set to Load or Full Sync, or with Load
Metadata.", "darktable reads these sidecars when it imports the photos."; select "Which frames" (Picks, Picks and rejects, All frames, Rated at least…) and, for
the last, number input "Minimum stars"; number input "Stars for a pick without stars"; select "Write
rejects as" (Default for this editor, Rating −1, Red label, Not written); select "Copy or move"
(Leave the files where they are, Copy to a folder, Move to a folder); when transferring, text input
"Destination folder" with a "Choose…" button (`pickFolder`), text input "Rejects folder (optional)",
and select "Sidecars" (Default, Beside the originals, At the destination, Both). Buttons: "Preview"
(plans; disabled while `formProblem` is not null), "Export" (disabled until a plan exists for the
current form; any change clears the plan), "Cancel" (closes; while running, cancels the job). The
plan shows `summary` in `data-testid="export-summary"` and each conflict as `{message}` in a list
`data-testid="export-conflicts"`. Export with `moves > 0` first shows `role="alertdialog"` with
`moveConfirmation(moves)` and buttons "Move" and "Don't move". Running shows "Exporting…" with the
progress; when the job ends: `reportText` in `data-testid="export-report"`, each error message in a
list, and buttons "Undo this export" (calls `exportUndo`, then shows "Export undone.") and "Close".
Errors from a command show in `role="alert"`. Ctrl+E (`openExport`) opens it when a shoot is
open; Escape closes it when nothing runs.

## Out of scope

- Writing metadata into JPEG, DNG or any original (a later ADR); keywords, captions and GPS; pick
  and reject flags as `xmpDM:pick` for Lightroom Classic 13.2 and later (a later idea, see Design
  notes); importing ratings from existing sidecars; an export history screen in the window (the CLI's
  `export list` has it).

## Design notes

Sources for each row, all read on 2026-12-05 (helpx.adobe.com and support.captureone.com refuse
automated reading, so their sentences were taken from the search engines' excerpts of those pages):

- **Sidecar name `<stem>.xmp`** (Adobe targets): XMP Specification Part 3 (2020), "look in the same
  directory for a file with the same name as the main document but with an .xmp extension"
  (github.com/adobe/XMP-Toolkit-SDK, `docs/XMPSpecificationPart3.pdf`).
- **Lightroom Classic and JPEG or DNG**: it reads JPEG metadata only from inside the file
  (community.adobe.com, "importing a jpg with metadata in xmp sidecar", 2024; FastRawViewer manual,
  "Adobe Lightroom ignores XMP sidecar files for JPEG files", fastrawviewer.com/usermanual15/xmp-metadata).
  Beside a DNG it reads a sidecar only when the sidecar is newer than the file (community.adobe.com,
  "LrC reads metadata for a DNG from an associated sidecar"), which is too fragile to rely on, so DNG
  stays `embedded_only` too.
- **Lightroom Classic and rejects**: no Adobe page says `xmp:Rating="-1"` is read as rejected; Bridge's
  −1 rejects do not show as rejects in Lightroom (lightroomqueen.com community, "Rejected files from
  Adobe Bridge"), and the reject flag "is not imported from XMP" (fastrawviewer.com/node/359). Since
  Lightroom Classic 13.2 (February 2024) flags are read and written as `xmpDM:pick` (−1 rejected,
  lightroomqueen.com "What's new in Lightroom 2024-02"; community.adobe.com "LrC v13.2 and flags in
  XMP"). So, as planned for this case, the default `reject_as` of `lightroom` is `red`; writing
  `xmpDM:pick` is a later idea (Out of scope).
- **Lightroom Classic labels**: matched by name against the active colour label set; the default
  English set is Red, Yellow, Green, Blue, Purple (help.narrative.so, "Color labels are not showing in
  Lightroom Classic"; community.adobe.com, "Troubleshooting color labels").
- **Capture One**: reads `<stem>.xmp`, shared by a RAW and its JPEG, and writes sidecars for JPEGs too
  (support.captureone.com, "Pairing RAW and JPG files in Capture One"); rating `xmp:Rating`, colour tag
  `xmp:Label` by exact English name from Red, Orange, Yellow, Green, Blue, Pink, Purple
  (fastrawviewer.com/node/659 and /node/485); no reject state, its own guide uses "red tag for
  'reject'" (captureone.com blog, "Sessions 103"); sidecars are read when the "Auto Sync Sidecar XMP"
  preference is Load or Full Sync, or by Load Metadata (support.captureone.com, "Metadata in XMP
  sidecar files"). So JPEG and DNG frames are written for `captureone`, and the default reject is Red.
- **darktable** (its user manual, docs.darktable.org/usermanual/5.8, "sidecar files" and
  "sidecar-import"; the property names from third-party write-ups, never darktable's source):
  `<basename>.<extension>.xmp` for every image; it imports ratings and colour labels from foreign
  sidecars (Lightroom's included) when it imports a photo, after which its database wins unless "look
  for updated XMP files on startup" is on; rejected is `xmp:Rating="-1"` (bugs.kde.org 464273);
  `darktable:colorlabels` is an `rdf:Seq` of 0 red to 4 purple (digikam-users list, September 2013);
  namespace `http://darktable.sf.net/` (RapidRAW issue 1627).
- **LightCraft** (github.com/storytold/lightcraft, MIT OR Apache-2.0, `main` at cf15fb8,
  `docs/xmp-interop.md` and `crates/engine/src/sidecar.rs`): reads `<stem>.xmp` by default (also
  `<name>.<ext>.xmp`, `.xmp` in any case), `xmp:Rating` 0–5 with any negative value read as its reject
  flag, `xmp:Label` Red to Purple case-insensitively, and its own `lc:flag`. The `lightroom` target
  serves it, so no `lightcraft` row: the dialog's help text says "Lightroom Classic and LightCraft",
  and with Rating −1 LightCraft sees rejects as rejected. The release checklist gains the step "open
  an exported shoot in LightCraft and see the ratings and rejects".
- ADR-0005 is Accepted on these sources; opening a real export in each editor is a step of the
  release checklist (`docs/TESTING.md` §10).

### Further decisions

Taken during implementation, where the rules above leave a choice:

- **Which frames travel.** The keepers (selected frames not rejected) go to `copy_to`/`move_to`;
  with `rejects_to`, every rejected frame goes there, selected or not. A travelling frame that is
  not selected gets no Keepers sidecar, but its existing sidecars travel. A selected frame that
  does not travel gets a sidecar only when the place includes the source.
- **Conflicts.** `sidecar_name_conflict` drops every operation of the frame, copies and moves
  included. `sidecar_unreadable` drops only that sidecar: the frame's files still travel, and an
  unreadable travelling sidecar is neither merged nor replaced at the destination.
- **Destination sidecars** merge into the travelled sidecar, else into one already at the
  destination (found case-insensitively, read at planning), else are created. Their names count
  when ` (k)` is chosen, so two frames never plan one destination file.
- **Stale check** also records each destination target (missing, or the size and time of an
  identical file already there): a file that appears at a destination after the preview makes the
  plan stale. A move whose target already holds identical content is `already_there` and the
  original stays: Keepers removes an original only right after verifying its own copy. When
  that original cannot be deleted (another program holds it) and is still there unchanged, the
  copy is removed again and the frame reports `io`; when it has gone all the same, the move counts
  as done and is logged; in any other case both files are kept.
- **Moves with `sidecars: both`.** The source sidecar operation runs first; a sidecar that existed
  at planning then travels (and is merged again at the destination); one created by the export
  stays in the shoot folder.
- **Options a person cannot plan** are refused by the window with `invalid_argument`: "Choose
  either a folder to copy to or a folder to move to, not both.", "A rejects folder needs a folder
  to copy or move the keepers to.", "The minimum stars must be from 1 to 5.", "The stars for a
  pick without stars must be from 0 to 5." `stars:N` with N outside 1 to 5 is read from the
  window's JSON so this sentence can be given (the text form and `--select` refuse it). Given a
  copy and a move together, `plan_export` copies; without either, `rejects_to` and `sidecars`
  are ignored.
- **Merge edges.** An owned simple property written as an element with child elements is left as
  it is (and counts as present); a self-closing `<xmp:Rating/>` becomes a start tag, the value and
  an end tag; a colour label written as an attribute gets the number. `{e}` and `{d}` are the
  spaces and tabs that start the line holding the `<`. The `rdf:Seq` block uses the prefix bound
  to the RDF namespace there (declared on the `Seq` when none is). With several prefixes bound to
  a namespace, `xmp` (or `darktable`) is used when it is one of them, else the innermost. A UTF-8
  byte order mark is kept; added lines end in LF whatever the file uses.
- **`read_owned`** reads the first occurrence in document order; no rating reads as 0, a label
  name compares case-insensitively, darktable's label is its first `rdf:li`.
- **Log and backups.** `seq` is the operation's position in the plan, from 1, so a failed or
  skipped operation leaves a gap; backups are named `<seq>-<file name>`. Backups are written
  through `ExportFs` from the bytes read for the merge; the logs, in Keepers' data folder, use the
  file system directly. A log line that cannot be written stops the run with `io`. An id not of
  the form `<prefix>-<number>` names no export (`not_found`).
- **Undo** checks a backup against `sha256_before` before writing it back; its `io` messages are
  "{path}: {error}" with the absolute path; a move back whose copy does not match is
  `move_verify_failed`.
- **Free space** counts a merge at a destination like a new sidecar (64 KiB); a destination with
  nothing to write is not checked. A planning error reading a file is `io` "{path}: {error}".
- **`plan_id`** also covers the shoot id and the options object.
- **CLI.** A cancelled run prints its report (`cancelled: true`) and exits 5. `keepers export
  undo` prints `{path}: {message}` per error, as the report does. `keepers export list` scans the
  folder to name the shoot (nothing is scored) and prints nothing when there is no export.
- **Window.** One export of a shoot runs at a time (`job_running`); `export_plan` is `not_ready`
  while an analysis runs, as the cull panel is; `export_run` of an unknown plan is `not_found` "no
  export plan {plan_id}". A cancelled export job ends `ok: false` with `cancelled` "The export was
  cancelled." and still carries its report. Export progress shows in the dialog, not in the status
  bar. The conflicts list is shown (possibly empty) with every plan; Escape with the move question
  open answers "Don't move"; a cancelled run says "The export was cancelled before it finished."
  above its report; Ctrl+E is in the shortcut list.

## Acceptance tests

Golden cases in `tests/cases/07-export/` (`copy_fixture = true`, `[files]` byte comparisons, `before`
steps that set decisions with `keepers decide`); code tests in `crates/keepers-core/tests/07_export.rs`
and `crates/keepers-cli/tests/07_export_cli.rs`; host tests in `app/src-tauri/tests/export.rs`;
Vitest in `app/src/state/export.test.ts` and `app/src/views/export.test.tsx`. References: the templates
and merge rules above (by construction), ISO 16684-1, and the fixture's planted existing sidecars.

The harness's `case.toml` gains `before = [[…args…], …]`: each list is run with the case's
substitutions and environment before `args`, and must exit 0. Every case first sets every frame's flag
to none (`decide {fixture} --frame 0 … --frame 8 --flag none`) so no automatic flag counts.

Fixture `export/` (`crates/keepers-fixtures/src/export_set.rs`): nine frames of distinct seeded
scenes, 768 × 512 previews, capture times 60 s apart in this order, so the index is the number minus
one: `IMG_0001.CR3` + `IMG_0001.JPG` (a pair); `IMG_0002.CR3` with `IMG_0002.xmp` as Lightroom Classic
writes it (a `crs:` develop block, `dc:subject` keywords, an XML comment, `xmp:Rating="3"` as an
attribute); `IMG_0003.CR3` with `IMG_0003.xmp` holding `<xmp:Rating>2</xmp:Rating>` as an element;
`IMG_0004.CR3` with `IMG_0004.xmp` that has no `xmp` namespace at all (only `crs:` attributes);
`IMG_0005.CR3` with `IMG_0005.CR3.xmp` whose Description is self-closing with `xmp:Rating="1"` and
`darktable:` attributes; `IMG_0006.CR3` with `IMG_0006.xmp` holding `xmp:Rating="2"` and
`xmp:Label="Blue"`; `IMG_0007.CR3` with `IMG_0007.xmp` that has `<x:xmpmeta` without its closing tag;
`IMG_0008.DNG`; `IMG_0009.JPG`. `truth.toml` lists each file and the bytes of each planted sidecar's
SHA-256.

1. `lightroom-new`: frame 0 pick, label green → `IMG_0001.xmp` equals the Adobe template byte for byte;
   the report counts `written` 1.
2. `lightroom-reject`: frame 0 reject, `--select picks-and-rejects` → the default for `lightroom`,
   `xmp:Rating="0"` and `xmp:Label="Red"`; `lightroom-reject-rating` with `--reject-as rating` gives the
   no-label variant with `xmp:Rating="-1"`; `darktable-reject` gives `xmp:Rating="-1"` by default.
3. `darktable-new`: frame 0 pick, green → `IMG_0001.CR3.xmp` equals the darktable template, and
   `IMG_0001.JPG.xmp` has the same bytes.
4. `captureone-new` equals the Adobe template (same bytes as case 1).
5. `merge-lightroom`: frame 1 pick with 4 stars → `IMG_0002.xmp` differs from the planted input only in
   the value `3` → `4` (expected file made by hand from the input).
6. `merge-variants`: frame 2 pick 3 stars (element `2` → `3`, in place); frame 3 pick (rating `1`
   added with its `xmlns:xmp` declaration); frame 5 pick with no label (`xmp:Label="Blue"` stays, rating
   `2` → `1`); `merge-darktable`: frame 4 pick with 2 stars, green, `--target darktable` (rating `1` →
   `2`, the self-closing Description opened with the colorlabels block).
7. `unreadable`: frame 6 pick → `IMG_0007.xmp` byte-identical; the report's `skipped` has
   `sidecar_unreadable`.
8. Round trip (code): every sidecar written in cases 1 to 6 parses with `quick-xml` and `read_owned` gives
   the planned rating and label; a property test over ratings −1 to 5 and every label for both
   template families.
9. `embedded-only`: frames 7 and 8 pick, lightroom → `--dry-run` counts `embedded_only` 2 with the message
   in `conflicts`; `embedded-darktable` writes `IMG_0008.DNG.xmp` and `IMG_0009.JPG.xmp`;
   `embedded-captureone` writes `IMG_0008.xmp` and `IMG_0009.xmp`.
10. Backups and undo (code): exporting over two existing sidecars backs both up (backup bytes equal the
    planted files); `undo_export` restores them byte for byte and removes the new ones; editing one file
    after export makes undo report `undo_conflict` for it and restore the rest; a second undo gives
    `already_undone`; `list_exports` shows it undone.
11. Copy (code): `copy_to` D with `D/IMG_0001.CR3` already present with other content writes
    `IMG_0001 (2).CR3`, its companion `IMG_0001 (2).JPG` and sidecar `IMG_0001 (2).xmp`; with the same
    content present it is skipped as `already_there`.
12. Move (code): a same-volume move uses rename (source gone, hash at destination equal, log `method`
    `rename`); with an `ExportFs` whose rename returns `CrossesDevices` and whose copy corrupts one byte,
    the original stays and the report has `move_verify_failed`; `--move-to` without `--confirm-move`
    exits 1 with "Moving needs --confirm-move." (CLI).
13. Guards (code): `copy_to` `<shoot>/sub` gives `destination_inside_source`; an `ExportFs` reporting
    1,000 bytes free gives `not_enough_space` with the message; an `ExportSource` in which a frame's file
    is named `IMG_0010.xmp` and another frame `IMG_0010.CR3` is exported for Lightroom is refused with
    `target_is_original`.
14. Plan then run (code): changing a source file's mtime between plan and run gives `plan_stale` and
    writes nothing (no log, no sidecar).
15. Dry run (golden and code): the tree hash of the fixture copy and of the data directory's `exports`
    and `backups` are unchanged, and the summary sentence has the planned counts.
16. `originals_untouched.rs`: after a lightroom, a captureone and a darktable export, a copy and a move
    of the export set, originals are unchanged (moved ones checked at their destination).
17. Window: Vitest (`api` mocked): choosing darktable and "Picks and rejects" builds the options object
    exactly; `moveConfirmation(3)` is exact; **Export** is disabled until a plan exists and again after
    an option changes; the move confirmation appears before `exportRun` is called. Host: `export_plan`
    before analysis is `not_ready`; after analysis plan, run and undo work and the job-done payload
    carries the report; a stale plan is refused by `export_run`.

## Status

Done (2026-12-05)
