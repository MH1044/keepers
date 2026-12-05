# ADR-0004: YuNet, MediaPipe face landmarks with the eye aspect ratio, CLIP ViT-B/32; no aesthetic model in v1

- **Status:** Proposed until module 04 (the face models, the landmark conversion's licence and
  the runtime were settled at 03, see "Settled at module 03"; the CLIP export is chosen at 04)
- **Date:** 2026-10-27; updated 2026-12-03 (module 03)

## Context

Keepers needs three learned pieces: finding faces, judging whether eyes are open, and measuring
visual similarity between frames for near-duplicate grouping (`docs/PRODUCT.md` §4, F4 and F6).
Everything runs on the CPU of a laptop at hundreds of frames a minute, so the models must be
small. ADR-0002 forbids non-commercial or research-only weights, which rules out several popular
face stacks. The eye-state gate is numeric: at least 90% of judged eyes correct on the labelled
CC0 set (`docs/TESTING.md` §6).

## Decision

- **Faces**: YuNet from the OpenCV Zoo (the model folder's README states MIT), decoded as
  OpenCV's `FaceDetectorYN` does (Apache-2.0, ported with attribution), run through ONNX Runtime
  on the 1024 px working image.
- **Eyes**: the MediaPipe face-landmark model (Apache-2.0 upstream) as ONNX, and the eye aspect
  ratio of Soukupová and Čech (2016) on the landmarks, with thresholds for open, closed and
  uncertain; faces too small to judge are reported as such.
- **Similarity**: the CLIP ViT-B/32 image encoder (MIT upstream) as ONNX, L2-normalised
  embeddings, beside dHash and capture-time gaps.
- **No aesthetic model in v1**: no permissively licensed one of adequate quality exists, and a
  score nobody can explain contradicts the "reasons on every decision" promise.

Each model is a row in `THIRD_PARTY.md` and an entry in the registry (`models.toml`) with URL,
SHA-256 and size; the app downloads on the user's click and never ships weights. Without the
face models everything else still works and the app says faces were not checked.

## Consequences

- Three small models, about 100 MB in total, downloaded once.
- The landmark conversion's licence must be recorded at module 03 before it is used; if no
  permissively licensed conversion exists, the eye check needs another route (below).
- The eye aspect ratio is a geometric rule, so it is explainable and cheap, but it is weaker
  than a trained eye classifier on squinting faces and extreme angles. If it fails the 90% gate,
  the maintainer decides between accepting a weaker check (more "uncertain" answers) and funding
  a small classifier trained on a licensed set; that decision supersedes this record.
- CLIP embeddings are stored per frame (512 floats); they describe content, not identity, and
  the schema has no face vector.

## Settled at module 03

- **Face detector**: YuNet 2026may from the OpenCV Zoo, the dynamic-input-shape export, pinned
  to commit `26cc381e` (MIT, from the model folder's README). It runs at two scales of the
  working image (long edge 640 and 320) and is decoded as OpenCV's `FaceDetectorYN` does.
- **Landmarks**: MediaPipe Face Mesh V2, the 478-point graph of the Face Landmarker with a
  256 × 256 input, as the ONNX conversion published by QtMeshEditor on Hugging Face (pinned to
  revision `32714088`). The conversion is published under Apache-2.0, the licence of MediaPipe's
  own model, with a numerical-parity check against MediaPipe; a permissively licensed conversion
  exists, so the eye check needs no other route. It replaces the 192 × 192 Face Mesh V1 assumed
  at planning, so face crops are 256 × 256. Only the 478 points are used; the model's
  face-presence output is not.
- **Eye state**: the eye aspect ratio on six points per eye, closed under 0.18 and open from
  0.25, with "uncertain" in between, for a turned head, or when the points cannot be computed.
  The 90% gate is measured on the CC0 set (`docs/TESTING.md` §6).
- **Runtime**: ONNX Runtime 1.32.0 (MIT), used through `ort` 2.0.0-rc.15 with `load-dynamic`:
  the library is a file loaded when faces are first checked (from `ORT_DYLIB_PATH`, the models
  folder, or next to the program), not linked at build time. `ort`'s build-time download of
  binaries was rejected because its TLS stack pulls a root-certificate crate under
  CDLA-Permissive-2.0, which is outside the allow list of ADR-0002. Until installers bring the
  library (module 11), `scripts/fetch-models.sh` takes it from the published `onnxruntime` wheel,
  pinned by SHA-256 in the registry. Every session runs one intra-op and one inter-op thread, on
  the CPU, so results do not depend on how many frames run at once; ONNX Runtime's telemetry is
  switched off.
- **Downloads**: `ureq` with rustls and the operating system's root certificates, only on the
  user's command, to a part file that is resumed, hashed and only then renamed into place.

## Alternatives considered

- **InsightFace (RetinaFace, ArcFace)**: excellent accuracy. Rejected because its weights are
  non-commercial.
- **A trained eye-state classifier**: more robust than the aspect ratio. Deferred because it needs
  a licensed training set and a labelling effort; kept as the fallback the maintainer can fund.
- **An aesthetic model (NIMA and successors)**: would rank "nice" frames. Rejected for v1 on
  licence availability and explainability; listed under "Later" in `docs/PRODUCT.md`.
- **dHash only for similarity**: no model download. Rejected because a perceptual hash merges
  frames that merely share a layout and misses the same moment under a different exposure;
  dHash stays as the cheap first pass.
