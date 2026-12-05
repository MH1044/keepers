# Keepers

Keepers culls a photo shoot on your own computer. It flags blur, closed eyes and bad exposure,
groups bursts and near-duplicates, marks the best frame of each, explains every decision, and
writes ratings that Lightroom Classic, Capture One and darktable read. Your original files are
never written.

**Status: pre-alpha.** The repository, build, tests and continuous integration exist;
`keepers scan` lists every photo in a folder with its EXIF, a stable identity and a thumbnail
taken from the preview embedded in the file, `keepers score` measures the sharpness, motion
blur, exposure and noise of each one, `keepers faces` finds the faces in each and says whose
eyes are closed, with models downloaded on request by `keepers models`, `keepers group`
gathers bursts and near-duplicates into groups and cuts the shoot into scenes, and `keepers
analyse` runs all of that and culls: every frame becomes a pick, a reject or unflagged, with a
reason, and `keepers decide`, `undo` and `redo` record your own decisions, which always win.
The desktop window reviews a shoot from the keyboard: a grid that folds bursts into their best
frame, a loupe with face boxes and eye states, compare 2 to 4 up, filters, and a cull panel that
steers the automatic cull. `keepers export` and the window's export dialog write the cull as XMP
sidecars that Lightroom Classic, Capture One or darktable read, merging into the sidecars already
there and backing them up, copy or move the keepers to another folder, and undo an export
(modules 00 to 07 of 12). `docs/ROADMAP.md` lists what comes next and in which order.

## What it replaces

The culling subscriptions: Aftershoot Select, Narrative Select, FilterPixel, and the culling half
of Photo Mechanic. Culling runs on the photographer's computer in all of them, so a free local app
gives up nothing. Keepers adds what none of the open source cullers has: previews from the JPEG
embedded in each RAW so a 3,000-frame card is on screen in seconds, a reason on every automatic
decision, decisions kept in an append-only journal that survives anything, originals never opened
for writing, a keyboard-first review built for 6,000 frames, and export with merge, backup and
undo. `docs/PRODUCT.md` has the features, the screens and the evidence.

## Build from source

Prerequisites:

- Rust, through [rustup](https://rustup.rs). The toolchain in `rust-toolchain.toml` installs itself
  on first use.
- [cargo-deny](https://github.com/EmbarkStudios/cargo-deny): `cargo install cargo-deny --locked`.
- Node.js 24 and npm.
- Windows: the Visual Studio C++ Build Tools and the WebView2 runtime (part of Windows 11).
- Linux (Debian or Ubuntu): `libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev
  libssl-dev libayatana-appindicator3-dev librsvg2-dev`. Other distributions: Tauri's
  [prerequisites page](https://tauri.app/start/prerequisites/).
- macOS builds come with module 11.

Then:

```sh
git clone https://github.com/MH1044/keepers
cd keepers
npm ci --prefix app
sh scripts/verify.sh
```

`verify` runs everything continuous integration runs: the front-end build, type check, lint,
format check and tests; Rust format, clippy, the licence gate, the npm licence check, the
fixture generator against its manifest, and every Rust test. On Windows, `scripts\verify.ps1` does
the same from PowerShell.

The command line:

```sh
cargo run -q -p keepers-cli -- --version --json
```

prints `{"schema":"keepers.version/1","name":"keepers","version":"0.1.0"}`. To scan a folder
(here the generated test set, after `cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1`):

```sh
cargo run -q -p keepers-cli -- scan tests/fixtures/gen/basic --data-dir target/keepers-data
```

prints `3 frames in new shoot 4c2a2d8e6d55f081851e466879afbc0e; 0 files skipped.`; add `--json`
for the full `keepers.scan/1` document. To score a folder (it is scanned first):

```sh
cargo run -q -p keepers-cli -- score tests/fixtures/gen/blur-ladder --data-dir target/keepers-data
```

prints `6 of 6 frames scored, 6 recomputed; 0 errors.`; the scores are cached, so a second run
says `0 recomputed`. Add `--json` for the `keepers.scores/1` document.

Face and eye checks need two small models (about 5 MB) and the ONNX Runtime library, none of
which is in the repository. Fetch them, checksum-verified, into `models/`, then check the CC0
test photos:

```sh
sh scripts/fetch-models.sh
KEEPERS_MODELS_DIR=models cargo run -q -p keepers-cli -- faces tests/fixtures/cc0 --data-dir target/keepers-data
```

prints `11 of 11 frames checked for faces, 11 recomputed; 0 errors.`; add `--json` for the
`keepers.faces/1` document with every face, its sharpness and its eye state. Without the models
every frame says `faces not checked` and one line on stderr says why. `keepers models list`
shows what is installed.

To group bursts and near-duplicates and cut the shoot into scenes:

```sh
cargo run -q -p keepers-cli -- group tests/fixtures/gen/blur-ladder --data-dir target/keepers-data
```

prints `1 group, 0 singletons, 1 scene; grouped by hash only.`, after one line on stderr saying
that the optional similarity model is not installed. With it (351.7 MB: `sh scripts/fetch-models.sh
--group similarity`, then `KEEPERS_MODELS_DIR=models` as above) frames are compared by content
and the line ends `grouped by clip similarity.`; add `--json` for the `keepers.groups/1` document.

To cull a folder, run the whole pipeline (scan, score, faces when the models are installed,
group, cull) in one command:

```sh
cargo run -q -p keepers-cli -- analyse tests/fixtures/gen/blur-ladder --data-dir target/keepers-data
```

prints `6 frames: 1 pick, 5 rejects, 0 unflagged.` after the stderr lines about the optional
models. Add `--json` for the `keepers.cull/1` document, where every frame carries its scores and
the reasons for its flag ("a sharper frame of this burst was kept", "out of focus"). `keepers
cull` takes the same command with settings such as `--keep 20` or `--focus strict`, and remembers
them for the shoot. Your own decisions always win over the automatic ones:

```sh
cargo run -q -p keepers-cli -- decide tests/fixtures/gen/blur-ladder --frame 1 --flag pick --data-dir target/keepers-data
```

prints `1 frame changed.`; `keepers undo` and `keepers redo` step through them. They are kept in
an append-only journal in the data folder, so deleting the cache loses nothing.
`docs/HANDBOOK.md` explains the options and the output.

Export writes into the shoot folder, so try it on a copy:

```sh
cp -r tests/fixtures/gen/containers my-shoot
cargo run -q -p keepers-cli -- decide my-shoot --frame 0 --frame 3 --flag pick --data-dir target/keepers-data
cargo run -q -p keepers-cli -- export my-shoot --target lightroom --dry-run --data-dir target/keepers-data
```

prints `Will write 2 new sidecars and update 0 (backing up 0). No original file is changed.`
(the DNG gets none: Lightroom Classic reads its rating from inside the file). Without
`--dry-run` it writes them and prints `Export 4dc14f71-0001: wrote 2 new sidecars, updated 0,
copied 0 files, moved 0 files.`; `keepers export undo 4dc14f71-0001` takes it back. `--target
captureone` and `--target darktable` write for those editors, `--copy-to D` or `--move-to D
--confirm-move` take the keepers to another folder, and `keepers export list my-shoot` lists the
exports.

The desktop window:

```sh
npm --prefix app run build
cargo run -p keepers-app --features tauri/custom-protocol
```

opens on Home: **Open folder…**, drop a folder on the window, or pick a recent shoot. The grid
fills when the scan has found every frame and the analysis runs in the background, its progress
in the status bar; then P, X and U pick, reject and unflag, 0 to 5 rate, 6 to 9 label, Space opens
the loupe, C compares, Ctrl+E opens the export dialog and ? lists every key. `docs/HANDBOOK.md`
("The review window") has the screens, the keys, the filters, the cull panel and export. For
development with live reload of the window: `npm --prefix app run tauri dev`.

## Layout

| Path | What it is |
|---|---|
| `crates/keepers-core/` | the library: everything that decides anything |
| `crates/keepers-cli/` | the `keepers` command; `tests/golden.rs` is the golden harness |
| `crates/keepers-fixtures/` | the seeded fixture generator, bit-identical on Windows and Linux |
| `app/` | the React window; `app/src-tauri/` the Tauri host that only marshals |
| `tests/cases/` | golden cases, one directory per module |
| `tests/fixtures/` | the fixture manifest and the CC0 face photos; generated files are not committed |
| `scripts/` | `verify.sh`, `verify.ps1`, `release-check.sh`, `fetch-raw-samples.sh`, `fetch-models.sh` |
| `models/` | not committed: model files and the ONNX Runtime library fetched by `fetch-models.sh` |
| `docs/` | product, architecture, testing, roadmap, one spec per module, decision records |

## Documents

`docs/PRODUCT.md` (what and for whom), `docs/ARCHITECTURE.md` (stack, data model, interfaces,
invariants), `docs/TESTING.md` (test layers, fixtures, the source-hygiene test),
`docs/ROADMAP.md` (modules and status), `docs/modules/` (one specification per module),
`docs/adr/` (decision records), `docs/HANDBOOK.md` (the user guide, grown with each module),
`docs/PUBLIK-INTEGRATION.md` and `docs/PUBLIK-CONTRACT.md` (the optional second opinion through
the Publik API). `CONTRIBUTING.md` has the rules for changes; `SECURITY.md` lists every network
request the app can make; `RELEASING.md` says how a release is cut.

## Licence

MIT OR Apache-2.0, at your option: `LICENSE-MIT` and `LICENSE-APACHE`. Dependencies, models and
datasets are listed with their licences in `THIRD_PARTY.md`.
