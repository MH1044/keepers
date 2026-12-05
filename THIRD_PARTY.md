# Third-party software, models and datasets

Every direct dependency, model and dataset with its licence and source. Transitive dependencies
are checked by the licence gate (`deny.toml` and the npm check in `app/package.json`) on every
push; `Cargo.lock` and `app/package-lock.json` list them with their versions.

## Rust crates

| Crate | Used for | Licence | Source |
|---|---|---|---|
| clap 4 | command-line parsing for `keepers` and `keepers-fixtures` | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| serde 1 | the documents the CLI and the app exchange | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| serde_json 1 (`preserve_order` and `float_roundtrip` in the core) | JSON output and golden comparison; score values keep their field order and their exact value through the cache | MIT OR Apache-2.0 | https://github.com/serde-rs/json |
| image 0.25 (`jpeg` feature only) | JPEG encoding of generated fixtures; decoding embedded previews, orienting and resizing them, and encoding thumbnails | MIT OR Apache-2.0 | https://github.com/image-rs/image |
| libm 0.2 | the Gaussian taps, the sRGB curve and the exposure factor of the fixture generator, the motion scorer's `atan2`, and the face crop's rotation and YuNet's box sizes (`atan2`, `sin`, `cos`, `exp`), identical on every platform | MIT | https://github.com/rust-lang/compiler-builtins |
| rayon 1 | scoring frames in parallel on a pool local to each call, results collected in frame order | MIT OR Apache-2.0 | https://github.com/rayon-rs/rayon |
| sha2 0.10 | the fixture manifest; file, frame and shoot identities; model checksums | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| rusqlite 0.42 (`bundled`) | the per-shoot cache and the shoot index; SQLite itself is compiled in and is public domain | MIT | https://github.com/rusqlite/rusqlite |
| tracing 0.1 | log events from the core (stages, counts, error codes; never content) | MIT | https://github.com/tokio-rs/tracing |
| tracing-subscriber 0.3 (`fmt` and `std` only) | formatting log events into `logs/keepers.log` | MIT | https://github.com/tokio-rs/tracing |
| toml 1 | the compiled-in model registry; reading `case.toml` and `deny.toml` in tests | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| ort 2.0.0-rc.15 (`std` and `load-dynamic` only) | running the face models on ONNX Runtime, loaded from a library file at run time; it brings `libloading` (ISC) | MIT OR Apache-2.0 | https://github.com/pykeio/ort |
| ureq 3 (`rustls-no-provider` only) | downloading models from the registry's URLs, on the user's command | MIT OR Apache-2.0 | https://github.com/algesten/ureq |
| rustls 0.23 (`ring`, `std`, `tls12`) | TLS for model downloads, with the `ring` crypto provider (ring: Apache-2.0 AND ISC) | Apache-2.0 OR ISC OR MIT | https://github.com/rustls/rustls |
| rustls-native-certs 0.8 | the operating system's root certificates for model downloads, instead of a bundled list | Apache-2.0 OR ISC OR MIT | https://github.com/rustls/rustls-native-certs |
| ctrlc 3 | Ctrl-C cancels a running `keepers` command cleanly | MIT OR Apache-2.0 | https://github.com/Detegr/rust-ctrlc |
| quick-xml 0.42 | reading XMP sidecars event by event with their byte positions, so a merge replaces only Keepers' own values and copies every other byte | MIT | https://github.com/tafia/quick-xml |
| libc 0.2 (Unix only) | `statvfs`: the free space at an export destination | MIT OR Apache-2.0 | https://github.com/rust-lang/libc |
| windows-sys 0.61 (`Win32_Storage_FileSystem`, Windows only) | `GetDiskFreeSpaceExW`: the free space at an export destination | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| tauri 2 | the desktop host | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| tauri-build 2 | build script of the desktop host | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| tauri-plugin-dialog 2 | the native folder picker behind "Open folder…" | Apache-2.0 OR MIT | https://github.com/tauri-apps/plugins-workspace |

Test-only crates:

| Crate | Used for | Licence | Source |
|---|---|---|---|
| regex 1 | the source-hygiene test and the golden harness's `[match]` rules | MIT OR Apache-2.0 | https://github.com/rust-lang/regex |
| toml 1 | reading `case.toml` and `deny.toml` in the CLI's tests; reading `truth.toml` in the desktop host's tests | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| tempfile 3 | a fresh data directory per golden case, per core test and per desktop host test | MIT OR Apache-2.0 | https://github.com/Stebalien/tempfile |
| tiny_http 0.12 | a localhost fake server for the model download tests | MIT OR Apache-2.0 | https://github.com/tiny-http/tiny-http |
| proptest 1 | property tests: random and mutated bytes fed to every container parser | MIT OR Apache-2.0 | https://github.com/proptest-rs/proptest |
| ignore 0.4 | the hygiene test's walk when git is unavailable | Unlicense OR MIT | https://github.com/BurntSushi/ripgrep |

Tools (not linked into any binary): cargo-deny (MIT OR Apache-2.0,
https://github.com/EmbarkStudios/cargo-deny), rustfmt and clippy (part of the Rust toolchain), and,
in the launch smoke job only, tauri-driver (Apache-2.0 OR MIT, https://github.com/tauri-apps/tauri)
with the distribution's WebKitWebDriver.

## npm packages

Shipped in the window:

| Package | Used for | Licence | Source |
|---|---|---|---|
| react 19 | the window | MIT | https://github.com/facebook/react |
| react-dom 19 | the window | MIT | https://github.com/facebook/react |
| @tauri-apps/api 2 | calling the host's commands | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| @tanstack/react-virtual 3 | the virtualised grid: thousands of cells without thousands of DOM nodes | MIT | https://github.com/TanStack/virtual |
| @tauri-apps/plugin-dialog 2 | the window's side of the native folder picker | Apache-2.0 OR MIT | https://github.com/tauri-apps/plugins-workspace |

Development only (never distributed):

| Package | Used for | Licence | Source |
|---|---|---|---|
| vite 8 | building and serving the window | MIT | https://github.com/vitejs/vite |
| @vitejs/plugin-react 6 | React support in Vite | MIT | https://github.com/vitejs/vite-plugin-react |
| typescript 5 | type checking | Apache-2.0 | https://github.com/microsoft/TypeScript |
| @types/react 19, @types/react-dom 19 | type definitions | MIT | https://github.com/DefinitelyTyped/DefinitelyTyped |
| eslint 10, @eslint/js 10 | linting | MIT | https://github.com/eslint/eslint |
| typescript-eslint 8 | TypeScript rules for ESLint | MIT | https://github.com/typescript-eslint/typescript-eslint |
| eslint-plugin-react-hooks 7 | the rules of hooks | MIT | https://github.com/facebook/react |
| prettier 3 | formatting | MIT | https://github.com/prettier/prettier |
| vitest 5 | unit tests of the window's logic | MIT | https://github.com/vitest-dev/vitest |
| jsdom 30 | a DOM for Vitest | MIT | https://github.com/jsdom/jsdom |
| @testing-library/react 16, @testing-library/dom 10 | rendering components in tests | MIT | https://github.com/testing-library |
| license-checker-rseidelsohn 5 | the npm licence check | BSD-3-Clause | https://github.com/RSeidelsohn/license-checker-rseidelsohn |
| @tauri-apps/cli 2 | `npm run tauri dev` | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |

## Models

Downloaded on the user's command from the URL pinned in `crates/keepers-core/registry/models.toml`
and checked against its SHA-256 there; never committed (`docs/adr/0004-model-set.md`).

| Model | Used for | Licence | Source |
|---|---|---|---|
| YuNet 2026may (`face_detection_yunet_2026may.onnx`, 229,738 bytes) | finding faces | MIT (the model folder's README) | OpenCV Zoo, https://github.com/opencv/opencv_zoo/tree/26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/face_detection_yunet |
| MediaPipe Face Mesh V2, ONNX conversion (`face_landmarks.onnx`, 4,920,979 bytes) | the 478 face points the eye aspect ratio is measured on | Apache-2.0 (MediaPipe's model and the conversion) | Google MediaPipe Face Landmarker, converted to ONNX by QtMeshEditor: https://huggingface.co/fernandotonon/QtMeshEditor-facemesh-onnx |
| CLIP ViT-B/32 image encoder, ONNX export (`model.onnx`, 351,686,194 bytes) | optional: grouping near-duplicates and cutting scenes by content (module 04) | MIT | OpenAI CLIP, exported by Qdrant: https://huggingface.co/Qdrant/clip-ViT-B-32-vision |

Runtime library, loaded at run time and not linked into any binary:

| Library | Used for | Licence | Source |
|---|---|---|---|
| ONNX Runtime 1.32.0 (`onnxruntime.dll`, `libonnxruntime.so`) | running the models on the CPU | MIT | Microsoft, https://github.com/microsoft/onnxruntime; the C API library inside the `onnxruntime` 1.32.0 wheels on PyPI, pinned by SHA-256 in the registry |

## Ported code

| What | Where | Licence | Source |
|---|---|---|---|
| The YuNet output decoding of OpenCV's `FaceDetectorYN` (anchor grid, score, box and keypoint formulas), ported to Rust | `crates/keepers-core/src/faces/yunet.rs` | Apache-2.0 | OpenCV, `modules/objdetect/src/face_detect.cpp`, https://github.com/opencv/opencv |

## Datasets

The CC0 face set `tests/fixtures/cc0/` (module 03): 1280-pixel-wide copies of public photos with
their metadata removed, labelled in `labels.toml` for the face-count and eye-state tests. Every
image is CC0 1.0 (public domain dedication) on its Wikimedia Commons page.

| File | Licence | Source |
|---|---|---|
| `always-smile.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Always_smile_(Unsplash).jpg |
| `quiet-moment.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Finding_A_Quiet_Moment_(Unsplash).jpg |
| `closed-eye-smile.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Closed_eye_smile_(Unsplash).jpg |
| `closed-eyes-beard.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Closed_Eyes_(Unsplash).jpg |
| `curly-hair-close-up.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Curly_hair_and_freckles_man_(Unsplash).jpg |
| `grey-hair-glasses.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Gray-haired_man_portrait_(Unsplash).jpg |
| `hat-and-wrinkles.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Man_with_wrinkles_and_cap_(Unsplash).jpg |
| `backs-to-camera.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Couple_Goals_(Unsplash).jpg |
| `school-friends.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Good_Old_School_Friends_(Unsplash).jpg |
| `father-and-daughter.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Father_and_Daughter_(Unsplash).jpg |
| `over-the-shoulder.jpg` | CC0 1.0 | https://commons.wikimedia.org/wiki/File:Outdoor_portrait_(Unsplash).jpg |

Real RAW samples are downloaded by checksum in continuous integration and never committed.

## Generated fixtures

`tests/fixtures/gen/` is written by `crates/keepers-fixtures` from a seed; nothing in it comes from
a real photograph. The placeholder window icons in `app/src-tauri/icons/` are drawn by the project
and carry no third-party content.
