//! The scan: walk the folder, fingerprint every supported file, pair RAW and JPEG into frames,
//! read EXIF and previews (or reuse the previous scan's rows for files that did not change),
//! match the shoot, then record the journal line, the index, the thumbnails and the cache.
//!
//! Matching happens after every frame is known, so a cancelled run that stops before it writes
//! no journal line, no index row and no cache row; thumbnails are only ever moved into place
//! complete.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use super::exif::FrameExif;
use super::identity::{choose_match, identity_ranges, new_shoot_id, pair_group};
use super::preview::{parse_source, signature_matches};
use super::source::{Fail, ReaderSource, SliceSource};
use super::thumbs;
use super::{
    FileError, FileErrorCode, FileId, FileRef, Format, FrameId, FrameInfo, Matched,
    PreviewCandidate, PreviewInfo, Role, ScanError, ScanOptions, ScanResult, ShootId, file_id,
};
use crate::cache::{self, Contents, ErrorRow, FileRow, FrameRow, index};
use crate::env::{CancelToken, DirEntryInfo, EntryKind, Env, FileMeta, OriginalReader};
use crate::journal;
use crate::paths::DataDir;
use crate::progress::{Progress, ProgressEvent};

/// Folders deeper than this below the root are not entered.
const MAX_DEPTH: usize = 16;
const STAGE: &str = "scan";

/// One supported file the walk listed.
struct Listed {
    rel: String,
    abs: PathBuf,
    format: Format,
    /// Folder (relative) and lowercase stem: files sharing it may pair.
    group: (String, String),
}

/// Names never listed or entered, files and folders alike.
fn skipped_name(name: &str) -> bool {
    name.starts_with('.')
        || ["@eaDir", "$RECYCLE.BIN", "System Volume Information"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(name))
}

fn walk_dir(
    reader: &dyn OriginalReader,
    dir: &Path,
    rel_dir: &str,
    depth: usize,
    entries: Vec<DirEntryInfo>,
    out: &mut Vec<Listed>,
) -> io::Result<()> {
    for entry in entries {
        let name = entry.name.to_string_lossy().into_owned();
        if skipped_name(&name) {
            continue;
        }
        let rel = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        match entry.kind {
            EntryKind::Dir if depth < MAX_DEPTH => {
                let sub = dir.join(&entry.name);
                let sub_entries = reader.read_dir(&sub)?;
                walk_dir(reader, &sub, &rel, depth + 1, sub_entries, out)?;
            }
            EntryKind::File => {
                let path = Path::new(&entry.name);
                let ext = path.extension().map(|e| e.to_string_lossy().into_owned());
                let Some(format) = ext.as_deref().and_then(Format::from_extension) else {
                    continue;
                };
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                out.push(Listed {
                    rel,
                    abs: dir.join(&entry.name),
                    format,
                    group: (rel_dir.to_string(), stem),
                });
            }
            // Deeper folders, symbolic links and anything else are skipped.
            _ => {}
        }
    }
    Ok(())
}

/// Lists the supported files under `root` in bytewise order of their relative path.
fn walk(reader: &dyn OriginalReader, root: &Path) -> Result<Vec<Listed>, ScanError> {
    let mut out = Vec::new();
    let entries = reader.read_dir(root).map_err(|e| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            ScanError::Io(e)
        } else {
            ScanError::NotAFolder(root.to_path_buf())
        }
    })?;
    walk_dir(reader, root, "", 0, entries, &mut out).map_err(ScanError::Io)?;
    // The raw path breaks ties, so the order never depends on how the folder was listed.
    out.sort_by(|a, b| {
        a.rel
            .cmp(&b.rel)
            .then_with(|| a.abs.as_os_str().cmp(b.abs.as_os_str()))
    });
    // Two names that only differ in invalid Unicode would print the same; keep the first.
    out.dedup_by(|b, a| a.rel == b.rel);
    Ok(out)
}

/// The folder as an absolute path with normalised separators, as the index stores it.
fn absolute_root(root: &Path) -> PathBuf {
    let abs = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    abs.components().collect()
}

/// A file that passed the identity pass.
#[derive(Clone)]
struct OkFile {
    meta: FileMeta,
    file_id: FileId,
}

/// What the identity pass learnt about one file.
struct Identity {
    meta: Option<FileMeta>,
    file_id: Option<FileId>,
    error: Option<FileError>,
}

/// Fingerprints one file. A file whose size and mtime equal its previous row (a frame's file or
/// a skipped one) is not read; an unreadable file is always tried again.
fn identify(
    reader: &dyn OriginalReader,
    l: &Listed,
    prior: Option<&FileRow>,
    prior_error: Option<&ErrorRow>,
) -> Identity {
    let meta = match reader.metadata(&l.abs) {
        Ok(m) => m,
        Err(e) => {
            return Identity {
                meta: None,
                file_id: None,
                error: Some(FileError::unreadable(&l.rel, &e.to_string())),
            };
        }
    };
    let unchanged = |size: u64, mtime_ns: i64| size == meta.size && mtime_ns == meta.mtime_ns;
    if let Some(p) = prior.filter(|p| unchanged(p.size, p.mtime_ns) && p.format == l.format) {
        return Identity {
            meta: Some(meta),
            file_id: Some(p.file_id.clone()),
            error: None,
        };
    }
    if let Some(row) = prior_error.filter(|r| {
        r.error.code != FileErrorCode::Unreadable
            && r.size.zip(r.mtime_ns).is_some_and(|(s, m)| unchanged(s, m))
    }) {
        // A duplicate is decided again from its identity, since the file it copied may have
        // changed; any other skipped file gives the same answer as last time.
        let again = row.error.code != FileErrorCode::DuplicateFile;
        if again || row.file_id.is_some() {
            return Identity {
                meta: Some(meta),
                file_id: row.file_id.clone(),
                error: again.then(|| row.error.clone()),
            };
        }
    }
    let mut content = Vec::new();
    for (offset, len) in identity_ranges(meta.size) {
        let failed = |reason: String| Identity {
            meta: Some(meta),
            file_id: None,
            error: Some(FileError::unreadable(&l.rel, &reason)),
        };
        match reader.read_at(&l.abs, offset, len) {
            Ok(bytes) if bytes.len() == len => content.extend_from_slice(&bytes),
            Ok(_) => return failed("the file changed while it was being read".into()),
            Err(e) => return failed(e.to_string()),
        }
    }
    let id = file_id(meta.size, &content);
    let head = &content[..content.len().min(16)];
    let error = match signature_matches(l.format, &SliceSource(head)) {
        Ok(true) => None,
        Ok(false) => Some(FileError::new(&l.rel, FileErrorCode::UnsupportedFormat)),
        Err(e) => Some(FileError::unreadable(&l.rel, &e.to_string())),
    };
    Identity {
        meta: Some(meta),
        file_id: Some(id),
        error,
    }
}

/// The previous scan of this folder (found through the index's `root_path`).
#[derive(Default)]
struct Prior {
    shoot: Option<ShootId>,
    by_rel: HashMap<String, FileRow>,
    frames: HashMap<FrameId, FrameRow>,
    /// Each previous frame's files as (file_id, role), sorted.
    members: HashMap<FrameId, Vec<(FileId, Role)>>,
    /// The previous scan's skipped files.
    errors_by_rel: HashMap<String, ErrorRow>,
}

impl Prior {
    fn from_contents(shoot: ShootId, contents: Contents) -> Prior {
        let mut prior = Prior {
            shoot: Some(shoot),
            ..Prior::default()
        };
        for row in contents.errors {
            prior.errors_by_rel.insert(row.error.rel_path.clone(), row);
        }
        for f in contents.files {
            prior
                .members
                .entry(f.frame_id.clone())
                .or_default()
                .push((f.file_id.clone(), f.role));
            prior.by_rel.insert(f.rel_path.clone(), f);
        }
        for list in prior.members.values_mut() {
            list.sort();
        }
        for fr in contents.frames {
            prior.frames.insert(fr.frame_id.clone(), fr);
        }
        prior
    }

    /// The previous row of a file whose content is unchanged (same path, same `file_id`).
    fn known(&self, l: &Listed, ok: &OkFile) -> Option<&FileRow> {
        self.by_rel.get(&l.rel).filter(|p| p.file_id == ok.file_id)
    }
}

/// The preview a frame shows.
#[derive(Clone, Debug)]
struct Chosen {
    /// Index (into the listing) of the file it is in.
    file: usize,
    candidate: PreviewCandidate,
}

/// The thumbnail of a frame: freshly made, or already in the previous scan's cache.
enum Thumb {
    Bytes(Vec<u8>),
    Existing,
}

/// One frame the scan produced.
struct FrameOut {
    frame_id: FrameId,
    /// Listing indices and roles, primary first.
    files: Vec<(usize, Role)>,
    exif: FrameExif,
    chosen: Chosen,
    thumb: Thumb,
}

/// What is known about one file: its EXIF (as a frame's) and its largest valid preview.
#[derive(Clone, Default)]
struct Facts {
    exif: Option<FrameExif>,
    best: Option<PreviewCandidate>,
}

/// The stored (not oriented) size of a previous frame's preview.
fn stored_candidate(fr: &FrameRow) -> PreviewCandidate {
    let (width, height) = if fr.exif.orientation >= 5 {
        (fr.preview_h, fr.preview_w)
    } else {
        (fr.preview_w, fr.preview_h)
    };
    PreviewCandidate {
        offset: fr.preview_offset,
        length: fr.preview_length,
        width,
        height,
        source: fr.preview_source.clone(),
    }
}

/// Everything the per-group work reads.
struct Ctx<'a> {
    env: &'a Env,
    data: &'a DataDir,
    listed: &'a [Listed],
    ok: &'a [Option<OkFile>],
    prior: &'a Prior,
}

impl Ctx<'_> {
    fn thumb_in_prior(&self, frame: &FrameId) -> bool {
        self.prior
            .shoot
            .as_ref()
            .is_some_and(|s| thumbs::thumbnail_exists(self.data, s, frame))
    }

    fn file(&self, i: usize) -> &OkFile {
        self.ok[i]
            .as_ref()
            .expect("grouped files passed the identity pass")
    }

    /// Reuses a previous frame whole: same files, same roles, unchanged content, and its
    /// thumbnail is in place. No byte of any of its files is read.
    fn reuse(&self, frame_id: &FrameId, files: &[(usize, Role)]) -> Option<FrameOut> {
        let fr = self.prior.frames.get(frame_id)?;
        if !fr.thumb_ok || !self.thumb_in_prior(frame_id) {
            return None;
        }
        let mut now: Vec<(FileId, Role)> = Vec::new();
        for &(i, role) in files {
            self.prior.known(&self.listed[i], self.file(i))?;
            now.push((self.file(i).file_id.clone(), role));
        }
        now.sort();
        if self.prior.members.get(frame_id) != Some(&now) {
            return None;
        }
        let file = files
            .iter()
            .find(|&&(i, _)| self.file(i).file_id == fr.preview_file_id)?
            .0;
        Some(FrameOut {
            frame_id: frame_id.clone(),
            files: files.to_vec(),
            exif: fr.exif.clone(),
            chosen: Chosen {
                file,
                candidate: stored_candidate(fr),
            },
            thumb: Thumb::Existing,
        })
    }

    /// What the previous scan already says about an unchanged file.
    fn derived(&self, i: usize) -> Facts {
        let Some(row) = self.prior.known(&self.listed[i], self.file(i)) else {
            return Facts::default();
        };
        let Some(fr) = self.prior.frames.get(&row.frame_id) else {
            return Facts::default();
        };
        Facts {
            exif: (row.role == Role::Primary).then(|| fr.exif.clone()),
            best: (fr.preview_file_id == row.file_id).then(|| stored_candidate(fr)),
        }
    }

    /// Parses one file through windows read by the injected reader.
    fn parse(&self, i: usize) -> Result<Facts, FileError> {
        let l = &self.listed[i];
        let src = ReaderSource::new(self.env.reader.as_ref(), &l.abs, self.file(i).meta.size);
        match parse_source(l.format, &src) {
            Ok(parsed) => Ok(Facts {
                exif: Some(FrameExif::from_exif(&parsed.exif)),
                best: parsed.previews.into_iter().next(),
            }),
            Err(Fail::Code(code)) => Err(FileError::new(&l.rel, code)),
            Err(Fail::Io(e)) => Err(FileError::unreadable(&l.rel, &e.to_string())),
        }
    }

    /// Reads the chosen preview and makes the thumbnail; `Ok(None)` when it does not decode.
    fn make_thumb(&self, chosen: &Chosen, orientation: u8) -> Result<Option<Vec<u8>>, FileError> {
        let l = &self.listed[chosen.file];
        let c = &chosen.candidate;
        let len = usize::try_from(c.length).unwrap_or(usize::MAX);
        let bytes = self
            .env
            .reader
            .read_at(&l.abs, c.offset, len)
            .map_err(|e| FileError::unreadable(&l.rel, &e.to_string()))?;
        if bytes.len() != len {
            return Err(FileError::new(&l.rel, FileErrorCode::TruncatedFile));
        }
        Ok(thumbs::encode_thumbnail(&bytes, orientation))
    }

    /// Turns the files of one folder that share a stem into frames. A file that fails is
    /// reported and left out, and the rest are paired again without it.
    fn process_group(&self, members: &[usize]) -> (Vec<FrameOut>, Vec<(usize, FileError)>) {
        let mut alive: Vec<usize> = members.to_vec();
        let mut parsed: HashMap<usize, Facts> = HashMap::new();
        let mut made: HashMap<(usize, u64, u8), Option<Vec<u8>>> = HashMap::new();
        let mut errors = Vec::new();
        'pairing: loop {
            let raw: Vec<bool> = alive
                .iter()
                .map(|&i| self.listed[i].format.is_raw())
                .collect();
            let mut outs = Vec::new();
            for frame in pair_group(&raw) {
                let files: Vec<(usize, Role)> =
                    frame.iter().map(|&(k, role)| (alive[k], role)).collect();
                let primary = files[0].0;
                let frame_id = FrameId(self.file(primary).file_id.0.clone());
                if let Some(out) = self.reuse(&frame_id, &files) {
                    outs.push(out);
                    continue;
                }
                // Gather each file's facts, reading a file only when the previous scan does
                // not already say what is needed.
                let mut facts: Vec<Facts> = Vec::new();
                for &(i, role) in &files {
                    let mut f = parsed.get(&i).cloned().unwrap_or_else(|| self.derived(i));
                    let missing = f.best.is_none() || (role == Role::Primary && f.exif.is_none());
                    if missing && !parsed.contains_key(&i) {
                        match self.parse(i) {
                            Ok(p) => {
                                parsed.insert(i, p.clone());
                                f = p;
                            }
                            Err(e) => {
                                errors.push((i, e));
                                alive.retain(|&a| a != i);
                                continue 'pairing;
                            }
                        }
                    }
                    facts.push(f);
                }
                let exif = facts[0].exif.clone().unwrap_or_default();
                // The largest preview over the frame's files; the primary wins a tie.
                let mut chosen: Option<Chosen> = None;
                for (&(i, _), f) in files.iter().zip(&facts) {
                    if let Some(c) = &f.best
                        && chosen
                            .as_ref()
                            .is_none_or(|b| c.pixels() > b.candidate.pixels())
                    {
                        chosen = Some(Chosen {
                            file: i,
                            candidate: c.clone(),
                        });
                    }
                }
                let Some(chosen) = chosen else {
                    // Every file that parses has a preview, so this cannot happen; refuse the
                    // primary rather than list a frame without one.
                    errors.push((
                        primary,
                        FileError::new(&self.listed[primary].rel, FileErrorCode::NoPreview),
                    ));
                    alive.retain(|&a| a != primary);
                    continue 'pairing;
                };
                let same_as_before = self.prior.frames.get(&frame_id).is_some_and(|fr| {
                    fr.thumb_ok
                        && fr.preview_file_id == self.file(chosen.file).file_id
                        && fr.preview_offset == chosen.candidate.offset
                        && fr.preview_length == chosen.candidate.length
                        && fr.exif.orientation == exif.orientation
                }) && self.thumb_in_prior(&frame_id);
                let thumb = if same_as_before {
                    Thumb::Existing
                } else {
                    let key = (chosen.file, chosen.candidate.offset, exif.orientation);
                    let result = match made.get(&key) {
                        Some(r) => Ok(r.clone()),
                        None => self.make_thumb(&chosen, exif.orientation),
                    };
                    match result {
                        Ok(Some(bytes)) => {
                            made.insert(key, Some(bytes.clone()));
                            Thumb::Bytes(bytes)
                        }
                        Ok(None) => {
                            made.insert(key, None);
                            let rel = &self.listed[chosen.file].rel;
                            errors
                                .push((chosen.file, FileError::new(rel, FileErrorCode::NoPreview)));
                            alive.retain(|&a| a != chosen.file);
                            continue 'pairing;
                        }
                        Err(e) => {
                            errors.push((chosen.file, e));
                            alive.retain(|&a| a != chosen.file);
                            continue 'pairing;
                        }
                    }
                };
                outs.push(FrameOut {
                    frame_id,
                    files,
                    exif,
                    chosen,
                    thumb,
                });
            }
            return (outs, errors);
        }
    }
}

fn cancelled_result(errors: Vec<FileError>) -> ScanResult {
    let mut errors = errors;
    errors.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    ScanResult {
        shoot_id: ShootId(String::new()),
        matched: Matched::New,
        frames: Vec::new(),
        errors,
        cancelled: true,
    }
}

/// Loads the previous scan of this folder; a cache that cannot be read is treated as absent.
fn load_prior(data: &DataDir, root_text: &str) -> Prior {
    let Ok(snapshot) = index::lookup_root(data, root_text) else {
        tracing::warn!(stage = STAGE, "the shoot index could not be read");
        return Prior::default();
    };
    let Some(shoot) = snapshot.root_shoot else {
        return Prior::default();
    };
    match cache::load(data, &shoot) {
        Ok(contents) => Prior::from_contents(shoot, contents),
        Err(_) => {
            tracing::warn!(stage = STAGE, "the previous cache could not be read");
            Prior::default()
        }
    }
}

/// Scans a folder (`docs/modules/01-ingest-and-previews.md`). Per-file problems are listed in
/// [`ScanResult::errors`] and never stop the run; folder problems are a [`ScanError`]. Originals
/// are read only through `env.reader`; no file handle or database connection stays open after
/// this returns.
pub fn scan(
    root: &Path,
    opts: &ScanOptions,
    env: &Env,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<ScanResult, ScanError> {
    let reader = env.reader.as_ref();
    let data = &opts.data_dir;
    let started = env.clock.now_utc();
    let listed = walk(reader, root)?;
    if listed.is_empty() {
        return Err(ScanError::NoSupportedFiles);
    }
    let total = listed.len() as u64;
    tracing::info!(stage = STAGE, files = total, "stage start");
    progress.report(&ProgressEvent::Stage {
        stage: STAGE.into(),
        total,
    });
    let abs_root = absolute_root(root);
    let root_text = abs_root.to_string_lossy().into_owned();
    let prior = load_prior(data, &root_text);

    // Identity: size, mtime and (for new or changed files) the head and tail.
    let mut ok: Vec<Option<OkFile>> = Vec::with_capacity(listed.len());
    let mut slot_errors: Vec<Option<FileError>> = Vec::with_capacity(listed.len());
    let mut memo: Vec<(Option<FileMeta>, Option<FileId>)> = Vec::with_capacity(listed.len());
    for l in &listed {
        if cancel.is_cancelled() {
            return Ok(cancelled_result(
                slot_errors.into_iter().flatten().collect(),
            ));
        }
        let id = identify(
            reader,
            l,
            prior.by_rel.get(&l.rel),
            prior.errors_by_rel.get(&l.rel),
        );
        let usable = match (&id.error, id.meta, &id.file_id) {
            (None, Some(meta), Some(file_id)) => Some(OkFile {
                meta,
                file_id: file_id.clone(),
            }),
            _ => None,
        };
        ok.push(usable);
        slot_errors.push(id.error);
        memo.push((id.meta, id.file_id));
    }
    // Duplicates: the first path in bytewise order is kept.
    let mut first_by_id: HashMap<FileId, usize> = HashMap::new();
    for i in 0..listed.len() {
        let Some(f) = &ok[i] else { continue };
        if let Some(&kept) = first_by_id.get(&f.file_id) {
            slot_errors[i] = Some(FileError::duplicate(&listed[i].rel, &listed[kept].rel));
            ok[i] = None;
        } else {
            first_by_id.insert(f.file_id.clone(), i);
        }
    }
    let mut groups: BTreeMap<&(String, String), Vec<usize>> = BTreeMap::new();
    for (i, l) in listed.iter().enumerate() {
        if ok[i].is_some() {
            groups.entry(&l.group).or_default().push(i);
        }
    }

    // Frames: EXIF, previews and thumbnails, one group of same-stem files at a time.
    let ctx = Ctx {
        env,
        data,
        listed: &listed,
        ok: &ok,
        prior: &prior,
    };
    let mut outs: Vec<FrameOut> = Vec::new();
    let mut handled = vec![false; listed.len()];
    let mut done = 0u64;
    let mut reused = 0usize;
    for i in 0..listed.len() {
        if handled[i] {
            continue;
        }
        if cancel.is_cancelled() {
            tracing::info!(stage = STAGE, done, total, "cancelled");
            return Ok(cancelled_result(
                slot_errors.into_iter().flatten().collect(),
            ));
        }
        let members = match &ok[i] {
            Some(_) => groups[&listed[i].group].clone(),
            None => vec![i],
        };
        if ok[i].is_some() {
            let (frames, errors) = ctx.process_group(&members);
            reused += frames
                .iter()
                .filter(|f| matches!(f.thumb, Thumb::Existing))
                .count();
            outs.extend(frames);
            for (j, e) in errors {
                slot_errors[j] = Some(e);
            }
        }
        for m in members {
            handled[m] = true;
            // A cancelled run stops reporting, even inside a pair.
            if cancel.is_cancelled() {
                continue;
            }
            done += 1;
            progress.report(&ProgressEvent::Progress {
                stage: STAGE.into(),
                done,
                total,
            });
        }
    }
    if cancel.is_cancelled() {
        tracing::info!(stage = STAGE, done, total, "cancelled");
        return Ok(cancelled_result(
            slot_errors.into_iter().flatten().collect(),
        ));
    }
    // The listing is in bytewise path order, so the errors are too.
    let error_rows: Vec<ErrorRow> = slot_errors
        .into_iter()
        .zip(memo)
        .filter_map(|(error, (meta, file_id))| {
            error.map(|error| ErrorRow {
                error,
                size: meta.map(|m| m.size),
                mtime_ns: meta.map(|m| m.mtime_ns),
                file_id,
            })
        })
        .collect();
    finish(FinishInput {
        env,
        data,
        listed: &listed,
        ok: &ok,
        prior: &prior,
        outs,
        error_rows,
        root_text,
        display_name: abs_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| abs_root.to_string_lossy().into_owned()),
        reused,
        started_ms: started.unix_ms(),
        progress,
        cancel,
    })
}

struct FinishInput<'a> {
    env: &'a Env,
    data: &'a DataDir,
    listed: &'a [Listed],
    ok: &'a [Option<OkFile>],
    prior: &'a Prior,
    outs: Vec<FrameOut>,
    error_rows: Vec<ErrorRow>,
    root_text: String,
    display_name: String,
    reused: usize,
    started_ms: i64,
    progress: &'a dyn Progress,
    cancel: &'a CancelToken,
}

fn io_err(e: cache::CacheError) -> ScanError {
    ScanError::Io(e.into())
}

/// Orders the frames, matches the shoot, and writes the journal, the index, the thumbnails and
/// the cache.
fn finish(input: FinishInput<'_>) -> Result<ScanResult, ScanError> {
    let FinishInput {
        env,
        data,
        listed,
        ok,
        prior,
        mut outs,
        error_rows,
        root_text,
        display_name,
        reused,
        started_ms,
        progress,
        cancel,
    } = input;
    let errors: Vec<FileError> = error_rows.iter().map(|r| r.error.clone()).collect();
    // Index = position in the sort by capture time (nulls last), then primary path bytewise.
    outs.sort_by(|a, b| {
        let key = |f: &FrameOut| (f.exif.capture_ms.is_none(), f.exif.capture_ms);
        key(a)
            .cmp(&key(b))
            .then_with(|| listed[a.files[0].0].rel.cmp(&listed[b.files[0].0].rel))
    });
    let mut frame_ids: Vec<FrameId> = outs.iter().map(|f| f.frame_id.clone()).collect();
    frame_ids.sort();

    let (shoot, matched) = if frame_ids.is_empty() {
        (new_shoot_id(&frame_ids), Matched::New)
    } else {
        let overlaps = index::overlaps(data, &frame_ids).map_err(io_err)?;
        match choose_match(frame_ids.len(), &overlaps) {
            Some(existing) => (existing, Matched::Existing),
            None => {
                let id = new_shoot_id(&frame_ids);
                let known = index::contains(data, &id).map_err(io_err)?;
                (
                    id,
                    if known {
                        Matched::Existing
                    } else {
                        Matched::New
                    },
                )
            }
        }
    };
    let now = env.clock.now_utc();
    let ts = now.to_string();
    let mut thumbs_written = 0usize;
    let mut stopped = false;
    let mut frames_info = Vec::with_capacity(outs.len());
    let mut frame_rows = Vec::with_capacity(outs.len());
    let mut file_rows = Vec::new();

    if !frame_ids.is_empty() {
        let before = if matched == Matched::Existing {
            index::shoot_frames(data, &shoot).map_err(io_err)?
        } else {
            Default::default()
        };
        let added: Vec<FrameId> = frame_ids
            .iter()
            .filter(|f| !before.contains(*f))
            .cloned()
            .collect();
        journal::record_scan(data, &shoot, &frame_ids, &added, &ts)
            .map_err(ScanError::JournalWrite)?;
        index::record(data, &shoot, &display_name, &root_text, &ts, &frame_ids).map_err(io_err)?;
        drop(cache::ShootCache::open(data, &shoot, env).map_err(io_err)?);
    }

    for (idx, out) in outs.into_iter().enumerate() {
        let thumb_ok = if frame_ids.is_empty() || stopped {
            false
        } else if cancel.is_cancelled() {
            stopped = true;
            false
        } else {
            let written = match &out.thumb {
                Thumb::Bytes(bytes) => thumbs::write_thumbnail(data, &shoot, &out.frame_id, bytes),
                Thumb::Existing => match &prior.shoot {
                    Some(s) if *s == shoot => Ok(()),
                    Some(s) => thumbs::copy_thumbnail(data, s, &shoot, &out.frame_id),
                    None => Err(io::Error::other("no previous thumbnail")),
                },
            };
            if written.is_ok() {
                thumbs_written += 1;
            }
            written.is_ok()
        };
        let c = &out.chosen.candidate;
        let (pw, ph) = if out.exif.orientation >= 5 {
            (c.height, c.width)
        } else {
            (c.width, c.height)
        };
        let preview_file = ok[out.chosen.file]
            .as_ref()
            .expect("framed files are identified");
        let mut files = Vec::with_capacity(out.files.len());
        for &(i, role) in &out.files {
            let f = ok[i].as_ref().expect("framed files are identified");
            files.push(FileRef {
                path: listed[i].rel.clone(),
                format: listed[i].format,
                role,
            });
            file_rows.push(FileRow {
                file_id: f.file_id.clone(),
                frame_id: out.frame_id.clone(),
                rel_path: listed[i].rel.clone(),
                format: listed[i].format,
                role,
                size: f.meta.size,
                mtime_ns: f.meta.mtime_ns,
            });
        }
        let e = &out.exif;
        frames_info.push(FrameInfo {
            index: idx as u32,
            frame_id: out.frame_id.clone(),
            files,
            capture_time: e.capture_time.clone(),
            capture_offset: e.capture_offset.clone(),
            capture_ms: e.capture_ms,
            make: e.make.clone(),
            model: e.model.clone(),
            lens: e.lens.clone(),
            focal_mm: e.focal_mm,
            shutter_s: e.shutter_s,
            aperture: e.aperture,
            iso: e.iso,
            orientation: e.orientation,
            preview: PreviewInfo {
                width: pw,
                height: ph,
                source: c.source.clone(),
            },
        });
        frame_rows.push(FrameRow {
            frame_id: out.frame_id.clone(),
            idx: idx as u32,
            exif: out.exif.clone(),
            preview_file_id: preview_file.file_id.clone(),
            preview_offset: c.offset,
            preview_length: c.length,
            preview_source: c.source.clone(),
            preview_w: pw,
            preview_h: ph,
            thumb_ok,
        });
    }

    if !frame_ids.is_empty() {
        let contents = Contents {
            files: file_rows,
            frames: frame_rows,
            errors: error_rows,
        };
        cache::store(data, &shoot, &root_text, &contents).map_err(io_err)?;
        if thumbs::clear_tmp(data, &shoot).is_err() {
            tracing::warn!(stage = STAGE, "temporary files could not be removed");
        }
    }

    let mut by_code: BTreeMap<&'static str, usize> = BTreeMap::new();
    for e in &errors {
        *by_code.entry(e.code.as_str()).or_default() += 1;
    }
    for (code, count) in &by_code {
        tracing::info!(stage = STAGE, code = *code, count = *count, "files skipped");
    }
    tracing::info!(
        stage = STAGE,
        frames = frames_info.len(),
        errors = errors.len(),
        reused,
        thumbnails = thumbs_written,
        matched = if matched == Matched::New {
            "new"
        } else {
            "existing"
        },
        elapsed_ms = now.unix_ms() - started_ms,
        cancelled = stopped,
        "stage end"
    );
    if !stopped {
        progress.report(&ProgressEvent::Done {
            stage: STAGE.into(),
        });
    }
    Ok(ScanResult {
        shoot_id: shoot,
        matched,
        frames: frames_info,
        errors,
        cancelled: stopped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{FixedClock, Timestamp};
    use crate::ingest::tiff::tests::{put, put_ifd};
    use crate::progress::NoProgress;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    /// An in-memory folder tree that counts reads per file.
    #[derive(Default)]
    pub(super) struct MemFs {
        files: Mutex<BTreeMap<PathBuf, (Vec<u8>, i64)>>,
        dirs: BTreeSet<PathBuf>,
        links: BTreeSet<PathBuf>,
        reads: Mutex<BTreeMap<PathBuf, usize>>,
        reverse: bool,
    }

    impl MemFs {
        fn add_file(&mut self, path: PathBuf, bytes: Vec<u8>) {
            let mut p = path.parent().map(Path::to_path_buf);
            while let Some(dir) = p {
                self.dirs.insert(dir.clone());
                p = dir.parent().map(Path::to_path_buf);
            }
            self.files.get_mut().unwrap().insert(path, (bytes, 1_000));
        }
        fn touch(&self, path: &Path) {
            self.files.lock().unwrap().get_mut(path).unwrap().1 += 1;
        }
        fn reads(&self) -> BTreeMap<PathBuf, usize> {
            std::mem::take(&mut *self.reads.lock().unwrap())
        }
    }

    impl OriginalReader for MemFs {
        fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
            let files = self.files.lock().unwrap();
            let (bytes, mtime) = files.get(path).ok_or(io::ErrorKind::NotFound)?;
            Ok(FileMeta {
                size: bytes.len() as u64,
                mtime_ns: *mtime,
            })
        }
        fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            *self
                .reads
                .lock()
                .unwrap()
                .entry(path.to_path_buf())
                .or_default() += 1;
            let files = self.files.lock().unwrap();
            let (bytes, _) = files.get(path).ok_or(io::ErrorKind::NotFound)?;
            let start = (offset as usize).min(bytes.len());
            let end = start.saturating_add(len).min(bytes.len());
            Ok(bytes[start..end].to_vec())
        }
        fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
            if !self.dirs.contains(path) {
                return Err(io::ErrorKind::NotFound.into());
            }
            let files = self.files.lock().unwrap();
            let child = |p: &PathBuf| p.parent() == Some(path);
            let mut out: Vec<DirEntryInfo> = Vec::new();
            for (set, kind) in [
                (
                    self.dirs.iter().filter(|p| child(p)).collect::<Vec<_>>(),
                    EntryKind::Dir,
                ),
                (files.keys().filter(|p| child(p)).collect(), EntryKind::File),
                (
                    self.links.iter().filter(|p| child(p)).collect(),
                    EntryKind::Symlink,
                ),
            ] {
                for p in set {
                    out.push(DirEntryInfo {
                        name: p.file_name().unwrap().to_owned(),
                        kind,
                    });
                }
            }
            if self.reverse {
                out.reverse();
            }
            Ok(out)
        }
    }

    /// A real JPEG with an EXIF block holding Make and, if given, DateTimeOriginal.
    pub(super) fn jpeg(w: u32, h: u32, shade: u8, date: Option<&str>) -> Vec<u8> {
        use image::codecs::jpeg::JpegEncoder;
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([shade, (x % 256) as u8, (y % 256) as u8])
        });
        let mut plain = Vec::new();
        JpegEncoder::new_with_quality(&mut plain, 85)
            .encode_image(&img)
            .unwrap();
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        let mut entries = vec![(0x010F, 2, 5, 100)];
        if date.is_some() {
            entries.push((0x8769, 4, 1, 60));
        }
        put_ifd(&mut tiff, 8, &entries, 0);
        put(&mut tiff, 100, b"Test\0");
        if let Some(d) = date {
            put_ifd(&mut tiff, 60, &[(0x9003, 2, 20, 120)], 0);
            let mut text = d.as_bytes().to_vec();
            text.push(0);
            put(&mut tiff, 120, &text);
        }
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&plain[2..]);
        out
    }

    /// A DNG whose SubIFD holds `preview` as a JPEG preview.
    pub(super) fn dng(preview: &[u8]) -> Vec<u8> {
        let mut v = b"II*\0\x08\0\0\0".to_vec();
        put_ifd(&mut v, 8, &[(0x014A, 4, 1, 200)], 0);
        let strip = [
            (0x00FE, 4, 1, 1),
            (0x0103, 3, 1, 7),
            (0x0106, 3, 1, 6),
            (0x0111, 4, 1, 1000),
            (0x0117, 4, 1, preview.len() as u32),
        ];
        put_ifd(&mut v, 200, &strip, 0);
        put(&mut v, 1000, preview);
        v
    }

    pub(super) fn root() -> PathBuf {
        absolute_root(&PathBuf::from("mem-root").join("shoot"))
    }

    pub(super) fn setup(fs: MemFs) -> (Arc<MemFs>, Env, tempfile::TempDir, ScanOptions) {
        let fs = Arc::new(fs);
        let instant: Timestamp = "2026-01-01T00:00:00.000Z".parse().unwrap();
        let env = Env {
            clock: Arc::new(FixedClock(instant)),
            reader: fs.clone(),
        };
        let dir = tempfile::tempdir().unwrap();
        let opts = ScanOptions {
            data_dir: DataDir::under(dir.path()),
            threads: 1,
        };
        (fs, env, dir, opts)
    }

    pub(super) fn sample() -> MemFs {
        let mut fs = MemFs::default();
        let r = root();
        fs.add_file(
            r.join("IMG_0002.JPG"),
            jpeg(64, 48, 10, Some("2026:06:13 10:00:01")),
        );
        fs.add_file(
            r.join("IMG_0001.jpg"),
            jpeg(64, 48, 20, Some("2026:06:13 10:00:02")),
        );
        fs.add_file(r.join("nodate.jpeg"), jpeg(48, 64, 30, None));
        fs.add_file(
            r.join("pair").join("IMG_0003.dng"),
            dng(&jpeg(80, 60, 40, None)),
        );
        fs.add_file(
            r.join("pair").join("img_0003.JPG"),
            jpeg(64, 48, 50, Some("2026:06:13 10:00:00")),
        );
        fs.add_file(
            r.join("pair").join("copy.jpg"),
            jpeg(64, 48, 20, Some("2026:06:13 10:00:02")),
        );
        fs.add_file(r.join("bad.cr2"), b"\x89PNG\r\n\x1a\n0000".to_vec());
        fs.add_file(r.join("notes.txt"), b"not a photo".to_vec());
        fs
    }

    fn run(env: &Env, opts: &ScanOptions) -> ScanResult {
        scan(&root(), opts, env, &NoProgress, &CancelToken::new()).unwrap()
    }

    #[test]
    fn lists_frames_pairs_and_errors() {
        let (_fs, env, _dir, opts) = setup(sample());
        let r = run(&env, &opts);
        assert!(!r.cancelled);
        assert_eq!(r.matched, Matched::New);
        let paths: Vec<&str> = r.frames.iter().map(|f| f.files[0].path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "IMG_0002.JPG",
                "IMG_0001.jpg",
                "nodate.jpeg",
                "pair/IMG_0003.dng"
            ]
        );
        let pair = &r.frames[3];
        assert_eq!(pair.files.len(), 2);
        assert_eq!(pair.files[0].role, Role::Primary);
        assert_eq!(pair.files[1].path, "pair/img_0003.JPG");
        assert_eq!(pair.files[1].role, Role::Companion);
        assert_eq!(pair.preview.source, "dng:subifd-strip");
        assert_eq!((pair.preview.width, pair.preview.height), (80, 60));
        assert_eq!(
            r.frames[0].capture_time.as_deref(),
            Some("2026-06-13T10:00:01")
        );
        assert_eq!(r.frames[0].make.as_deref(), Some("Test"));
        assert_eq!(r.frames[2].capture_time, None);
        let errors: Vec<(&str, FileErrorCode)> = r
            .errors
            .iter()
            .map(|e| (e.rel_path.as_str(), e.code))
            .collect();
        assert_eq!(
            errors,
            [
                ("bad.cr2", FileErrorCode::UnsupportedFormat),
                ("pair/copy.jpg", FileErrorCode::DuplicateFile)
            ]
        );
        assert_eq!(
            r.errors[1].message,
            "pair/copy.jpg: identical to IMG_0001.jpg; skipped."
        );
        let data = &opts.data_dir;
        let journal = std::fs::read_to_string(data.journal_path(&r.shoot_id)).unwrap();
        assert_eq!(journal.lines().count(), 1);
        assert!(journal.contains("\"type\":\"shoot\""));
        for f in &r.frames {
            let thumb = image::open(data.thumb_path(&r.shoot_id, &f.frame_id)).unwrap();
            assert!(thumb.width().max(thumb.height()) <= 256);
        }
        assert_eq!(
            std::fs::read_dir(data.tmp_dir(&r.shoot_id))
                .unwrap()
                .count(),
            0
        );
        let mut ids: Vec<FrameId> = r.frames.iter().map(|f| f.frame_id.clone()).collect();
        ids.sort();
        assert_eq!(r.shoot_id, new_shoot_id(&ids));
    }

    #[test]
    fn an_unchanged_rescan_reads_nothing_and_a_touch_reads_one_file() {
        let (fs, env, _dir, opts) = setup(sample());
        let first = run(&env, &opts);
        fs.reads();
        let second = run(&env, &opts);
        assert_eq!(second.shoot_id, first.shoot_id);
        assert_eq!(second.matched, Matched::Existing);
        assert_eq!(second.frames, first.frames);
        assert_eq!(second.errors, first.errors);
        // Skipped files are remembered too: nothing at all is read.
        assert_eq!(fs.reads(), BTreeMap::new());
        // The file a duplicate copied changes: the copy is read again and is now a frame.
        fs.touch(&root().join("pair").join("copy.jpg"));
        fs.files
            .lock()
            .unwrap()
            .get_mut(&root().join("IMG_0001.jpg"))
            .unwrap()
            .0
            .push(0);
        let changed = run(&env, &opts);
        assert!(
            changed
                .errors
                .iter()
                .all(|e| e.code != FileErrorCode::DuplicateFile)
        );
        // Put it back so the frames match the first scan again.
        fs.files
            .lock()
            .unwrap()
            .get_mut(&root().join("IMG_0001.jpg"))
            .unwrap()
            .0
            .pop();
        fs.touch(&root().join("IMG_0001.jpg"));
        let restored = run(&env, &opts);
        assert_eq!(restored.errors, first.errors);
        fs.reads();
        fs.touch(&root().join("pair").join("img_0003.JPG"));
        let third = run(&env, &opts);
        assert_eq!(third.frames, first.frames);
        let reads = fs.reads();
        assert!(reads.contains_key(&root().join("pair").join("img_0003.JPG")));
        assert!(!reads.contains_key(&root().join("pair").join("IMG_0003.dng")));
        assert!(!reads.contains_key(&root().join("IMG_0001.jpg")));
        // The shoot line, then one frames_added for the copy that briefly became a frame.
        let journal = std::fs::read_to_string(opts.data_dir.journal_path(&first.shoot_id)).unwrap();
        assert_eq!(journal.lines().count(), 2);
    }

    #[test]
    fn new_frames_append_one_line_and_a_lost_index_is_rebuilt() {
        let mut fs = sample();
        let (_, env, _dir, opts) = setup(sample());
        let first = run(&env, &opts);
        fs.add_file(root().join("IMG_0009.jpg"), jpeg(64, 48, 90, None));
        let fs = Arc::new(fs);
        let env2 = Env {
            clock: env.clock.clone(),
            reader: fs,
        };
        let second = run(&env2, &opts);
        assert_eq!(second.shoot_id, first.shoot_id);
        assert_eq!(second.frames.len(), 5);
        let journal = std::fs::read_to_string(opts.data_dir.journal_path(&first.shoot_id)).unwrap();
        assert_eq!(journal.lines().count(), 2);
        assert!(journal.lines().nth(1).unwrap().contains("\"seq\":1,"));
        crate::cache::index::delete_for_tests(&opts.data_dir);
        let third = run(&env2, &opts);
        assert_eq!(third.shoot_id, first.shoot_id);
        assert_eq!(third.matched, Matched::Existing);
    }

    #[test]
    fn walk_rules_and_enumeration_order() {
        let mut fs = MemFs::default();
        let r = root();
        fs.add_file(r.join("a.JPG"), jpeg(32, 32, 1, None));
        fs.add_file(r.join("b.Jpeg"), jpeg(32, 32, 2, None));
        fs.add_file(r.join(".hidden").join("c.jpg"), jpeg(32, 32, 3, None));
        fs.add_file(r.join("@EADIR").join("d.jpg"), jpeg(32, 32, 4, None));
        fs.add_file(r.join(".e.jpg"), jpeg(32, 32, 5, None));
        let mut deep = r.clone();
        for level in 0..17 {
            deep = deep.join(format!("d{level}"));
        }
        fs.add_file(deep.join("deep.jpg"), jpeg(32, 32, 6, None));
        fs.add_file(
            deep.parent().unwrap().join("ok16.jpg"),
            jpeg(32, 32, 7, None),
        );
        fs.links.insert(r.join("link"));
        let (_, env, _dir, opts) = setup(fs);
        let forward = run(&env, &opts);
        let names: Vec<&str> = forward
            .frames
            .iter()
            .map(|f| f.files[0].path.as_str())
            .collect();
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(names.contains(&"a.JPG") && names.contains(&"b.Jpeg"));
        assert!(names.iter().any(|n| n.ends_with("d15/ok16.jpg")));
        let mut reversed = MemFs {
            reverse: true,
            ..MemFs::default()
        };
        for (p, (b, _)) in sample().files.into_inner().unwrap() {
            reversed.add_file(p, b);
        }
        let (_, env_a, _d1, opts_a) = setup(sample());
        let (_, env_b, _d2, opts_b) = setup(reversed);
        let a = run(&env_a, &opts_a);
        let b = run(&env_b, &opts_b);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }

    #[test]
    fn folder_errors_and_cancellation() {
        let (_, env, _dir, opts) = setup(sample());
        let missing = scan(
            Path::new("nowhere"),
            &opts,
            &env,
            &NoProgress,
            &CancelToken::new(),
        );
        assert!(matches!(missing, Err(ScanError::NotAFolder(_))));
        let mut empty = MemFs::default();
        empty.add_file(root().join("notes.txt"), b"x".to_vec());
        let (_, env_e, _de, opts_e) = setup(empty);
        let none = scan(&root(), &opts_e, &env_e, &NoProgress, &CancelToken::new());
        assert!(matches!(none, Err(ScanError::NoSupportedFiles)));
        let token = CancelToken::new();
        let events = Mutex::new(Vec::new());
        let progress = |e: &ProgressEvent| {
            if let ProgressEvent::Progress { done: 2, .. } = e {
                token.cancel();
            }
            events.lock().unwrap().push(e.clone());
        };
        let r = scan(&root(), &opts, &env, &progress, &token).unwrap();
        assert!(r.cancelled);
        assert!(r.shoot_id.0.is_empty());
        assert!(!opts.data_dir.decisions_dir().exists());
        let events = events.into_inner().unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ProgressEvent::Done { .. }))
        );
        let (_, env2, _d2, opts2) = setup(sample());
        let events = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| events.lock().unwrap().push(e.clone());
        scan(&root(), &opts2, &env2, &record, &CancelToken::new()).unwrap();
        let events = events.into_inner().unwrap();
        assert_eq!(
            events[0],
            ProgressEvent::Stage {
                stage: "scan".into(),
                total: 7
            }
        );
        assert_eq!(
            events[events.len() - 2],
            ProgressEvent::Progress {
                stage: "scan".into(),
                done: 7,
                total: 7
            }
        );
        assert_eq!(
            events.last(),
            Some(&ProgressEvent::Done {
                stage: "scan".into()
            })
        );
    }

    #[test]
    fn working_image_and_preview_bytes_come_from_the_cache() {
        let (_, env, _dir, opts) = setup(sample());
        let r = run(&env, &opts);
        let cache = crate::cache::ShootCache::open(&opts.data_dir, &r.shoot_id, &env).unwrap();
        let pair = &r.frames[3];
        let (bytes, orientation) =
            super::super::read_preview_bytes(&cache, &pair.frame_id).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
        assert_eq!(orientation, 1);
        let img = super::super::working_image(&cache, &pair.frame_id).unwrap();
        assert_eq!(img.dimensions(), (80, 60), "never upscaled");
        let missing = super::super::working_image(&cache, &FrameId("0".repeat(32)));
        assert!(matches!(missing, Err(super::super::PreviewError::NotFound)));
    }
}
