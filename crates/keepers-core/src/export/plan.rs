//! Plan then run (the module spec's "Planning rules").
//!
//! [`plan_export`] reads the shoot folder and the destinations without writing anything: it picks
//! the frames, finds their existing sidecars (case-insensitively, `IMG_0001.XMP` counts), reads
//! each one it would merge into, chooses collision-safe destination names, checks free space and
//! the guards, and records the size and modification time of every file it relied on.
//! [`check_plan`] compares those records with the folder; [`run_export`] refuses a stale plan
//! before writing anything, then performs the operations frame by frame, logging each one.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

use sha2::{Digest, Sha256};

use super::copy::{TransferError, copy_verified, move_verified};
use super::fs::{ExportFs, FsMeta, hex, sha256_bytes};
use super::log::{ExportLog, LogLine, backup_dir, path_text};
use super::targets::stem;
use super::xmp_merge::is_readable;
use super::{
    ExportConflict, ExportError, ExportFileError, ExportOptions, ExportReport, ExportSkip,
    ExportSource, OwnedProps, PlanDocument, SidecarPlace, Target, megabytes, merge_sidecar,
    new_sidecar, owned_props,
};
use crate::env::{CancelToken, Env};
use crate::ingest::ShootId;
use crate::paths::DataDir;
use crate::progress::{Progress, ProgressEvent};
use crate::rank::Flag;

/// The progress stage of a run.
const STAGE: &str = "export";
/// Room counted per sidecar written at a destination by the free space check.
const SIDECAR_ROOM: u64 = 64 * 1024;
/// The most ` (k)` suffixes tried for one frame before the plan gives up.
const MAX_SUFFIX: u32 = 10_000;

/// A path compared by components, case-insensitively.
type PathKey = Vec<String>;

/// An absolute path with `.` and `..` resolved lexically.
fn absolute(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// How the guards compare paths: absolute, by components, case-insensitively (a verbatim
/// `\\?\C:` prefix reads as `C:`).
fn path_key(path: &Path) -> PathKey {
    absolute(path)
        .components()
        .map(|c| match c {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                    format!("{}:", char::from(d).to_ascii_lowercase())
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
                    "//{}/{}",
                    server.to_string_lossy().to_lowercase(),
                    share.to_string_lossy().to_lowercase()
                ),
                _ => p.as_os_str().to_string_lossy().to_lowercase(),
            },
            Component::RootDir => "/".to_string(),
            other => other.as_os_str().to_string_lossy().to_lowercase(),
        })
        .collect()
}

/// `dir/name` with `/`, or `name` for the shoot folder itself.
fn rel_join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// A relative path with `/` under `root`, as a native path.
fn native(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .fold(root.to_path_buf(), |p, s| p.join(s))
}

/// A file name with ` (k)` after the frame's stem: `IMG_0001.CR3` → `IMG_0001 (2).CR3`, and its
/// sidecars `IMG_0001 (2).xmp`, `IMG_0001 (2).CR3.xmp`. `k` 1 keeps the name.
fn renamed(name: &str, frame_stem: &str, k: u32) -> String {
    if k <= 1 {
        return name.to_string();
    }
    let n = frame_stem.len();
    let at = if name.len() >= n
        && name.is_char_boundary(n)
        && name[..n].to_lowercase() == frame_stem.to_lowercase()
    {
        n
    } else {
        stem(name).len()
    };
    format!("{} ({k}){}", &name[..at], &name[at..])
}

/// What was at a path when the plan looked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum State {
    Missing,
    File {
        size: u64,
        mtime_ns: i64,
    },
    /// A folder, a link or anything else that is not a regular file.
    Other,
}

impl State {
    fn of(meta: Option<FsMeta>) -> State {
        match meta {
            None => State::Missing,
            Some(m) if m.is_file => State::File {
                size: m.size,
                mtime_ns: m.mtime_ns,
            },
            Some(_) => State::Other,
        }
    }
}

/// What one operation does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum OpKind {
    Create(OwnedProps),
    Merge(OwnedProps),
    Copy { from: PathBuf },
    Move { from: PathBuf },
}

/// One planned operation; `path` is the file it writes (the sidecar, or the copy's target).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Op {
    /// Its position in the plan, from 1: the log's `seq` and a backup's name prefix.
    seq: u32,
    kind: OpKind,
    path: PathBuf,
    /// The size of the file copied or moved.
    size: u64,
}

/// A frame's operations, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannedFrame {
    /// The primary file, relative to the shoot folder with `/`: `{name}` in messages.
    name: String,
    ops: Vec<Op>,
}

/// An export plan: the operations (private) and the document a person reads before anything
/// is written.
#[derive(Clone, Debug)]
pub struct ExportPlan {
    shoot_id: ShootId,
    target: Target,
    frames: Vec<PlannedFrame>,
    /// Every path the plan relied on, with what was there.
    recorded: BTreeMap<PathBuf, State>,
    originals: BTreeSet<PathKey>,
    skipped: Vec<ExportSkip>,
    document: PlanDocument,
}

impl ExportPlan {
    /// What the plan will do, for the dry run and the window.
    pub fn document(&self) -> &PlanDocument {
        &self.document
    }

    /// The shoot it exports.
    pub fn shoot_id(&self) -> &ShootId {
        &self.shoot_id
    }

    fn operations(&self) -> usize {
        self.frames.iter().map(|f| f.ops.len()).sum()
    }
}

/// Where the frames go, when they travel.
struct Transfer {
    moving: bool,
    keepers: PathBuf,
    rejects: Option<PathBuf>,
    /// The destinations as given, for the summary.
    shown: String,
}

/// Reads the folders a plan needs, once each, and records what it relied on.
struct Planner<'a> {
    fs: &'a dyn ExportFs,
    originals: BTreeSet<PathKey>,
    listings: BTreeMap<PathBuf, Vec<String>>,
    readable: BTreeMap<PathBuf, bool>,
    hashes: BTreeMap<PathBuf, String>,
    recorded: BTreeMap<PathBuf, State>,
}

fn io_error(path: &Path, e: &io::Error) -> ExportError {
    ExportError::Io(format!("{}: {e}", path.display()))
}

/// What is found at a sidecar's name in its folder.
enum Found {
    Missing(PathBuf),
    One(PathBuf),
    Many,
}

impl Planner<'_> {
    fn meta(&self, path: &Path) -> Result<Option<FsMeta>, ExportError> {
        self.fs.meta(path).map_err(|e| io_error(path, &e))
    }

    /// Looks at a path and records what is there.
    fn record(&mut self, path: &Path) -> Result<State, ExportError> {
        let state = State::of(self.meta(path)?);
        self.recorded.insert(path.to_path_buf(), state);
        Ok(state)
    }

    fn listing(&mut self, dir: &Path) -> Result<&[String], ExportError> {
        if !self.listings.contains_key(dir) {
            let mut names = self.fs.list(dir).map_err(|e| io_error(dir, &e))?;
            names.sort();
            self.listings.insert(dir.to_path_buf(), names);
        }
        Ok(&self.listings[dir])
    }

    /// The names in `dir` equal to `name` but for case.
    fn matches(&mut self, dir: &Path, name: &str) -> Result<Vec<String>, ExportError> {
        let wanted = name.to_lowercase();
        Ok(self
            .listing(dir)?
            .iter()
            .filter(|n| n.to_lowercase() == wanted)
            .cloned()
            .collect())
    }

    fn find(&mut self, dir: &Path, name: &str) -> Result<Found, ExportError> {
        let found = self.matches(dir, name)?;
        Ok(match found.as_slice() {
            [] => Found::Missing(dir.join(name)),
            [one] => Found::One(dir.join(one)),
            _ => Found::Many,
        })
    }

    /// Whether the sidecar at `path` is one Keepers can merge into (read once).
    fn readable(&mut self, path: &Path) -> Result<bool, ExportError> {
        if let Some(&known) = self.readable.get(path) {
            return Ok(known);
        }
        let bytes = self.fs.read(path).map_err(|e| io_error(path, &e))?;
        let ok = is_readable(&bytes);
        self.readable.insert(path.to_path_buf(), ok);
        Ok(ok)
    }

    fn sha(&mut self, path: &Path) -> Result<String, ExportError> {
        if let Some(known) = self.hashes.get(path) {
            return Ok(known.clone());
        }
        let sha = self.fs.sha256(path).map_err(|e| io_error(path, &e))?;
        self.hashes.insert(path.to_path_buf(), sha.clone());
        Ok(sha)
    }

    fn is_original(&self, path: &Path) -> bool {
        self.originals.contains(&path_key(path))
    }

    /// `target_is_original` for a planned write onto one of the shoot's originals.
    fn guard(&self, path: &Path) -> Result<(), ExportError> {
        if self.is_original(path) {
            Err(ExportError::TargetIsOriginal {
                path: path.to_path_buf(),
            })
        } else {
            Ok(())
        }
    }
}

/// The plan's sentence: "Will write {new} new sidecars and update {merged} (backing up
/// {merged}), copy {n} files ({size}) to {dest}. No original file is changed."; the copy clause
/// reads "move …" for a move and is left out, with its comma, when nothing travels.
fn summary(
    new: u32,
    merged: u32,
    travelling: u32,
    bytes: u64,
    transfer: Option<&Transfer>,
) -> String {
    let mut s = format!("Will write {new} new sidecars and update {merged} (backing up {merged})");
    if let Some(t) = transfer.filter(|_| travelling > 0) {
        let verb = if t.moving { "move" } else { "copy" };
        s.push_str(&format!(
            ", {verb} {travelling} files ({}) to {}",
            megabytes(bytes),
            t.shown
        ));
    }
    s.push_str(". No original file is changed.");
    s
}

/// The conflict message of each code.
fn conflict(name: &str, code: &str, sidecar: Option<&str>) -> ExportConflict {
    let message = match code {
        "embedded_only" => format!(
            "{name}: Lightroom Classic reads ratings inside JPEG and DNG files, not from sidecars; not written."
        ),
        "sidecar_name_conflict" => format!(
            "{name}: another file uses the sidecar name {}; not written.",
            sidecar.unwrap_or_default()
        ),
        _ => format!("{name}: the existing sidecar is not valid XMP; left unchanged."),
    };
    ExportConflict {
        path: name.to_string(),
        code: code.to_string(),
        message,
    }
}

/// One frame's files: where they are and what they are called.
struct FrameFiles {
    /// The folder of the frame relative to the shoot folder, with `/` (empty at the top).
    rel_dir: String,
    dir: PathBuf,
    names: Vec<String>,
    paths: Vec<PathBuf>,
}

impl FrameFiles {
    fn of(root: &Path, files: &[crate::ingest::FileRef]) -> FrameFiles {
        let rel_dir = files[0]
            .path
            .rsplit_once('/')
            .map_or(String::new(), |(d, _)| d.to_string());
        let names = files
            .iter()
            .map(|f| f.path.rsplit('/').next().unwrap_or(&f.path).to_string())
            .collect();
        let paths = files.iter().map(|f| native(root, &f.path)).collect();
        FrameFiles {
            dir: native(root, &rel_dir),
            rel_dir,
            names,
            paths,
        }
    }
}

/// Plans an export: nothing is written. Refused with `destination_inside_source` for a
/// destination in the shoot folder, `target_is_original` when a planned write is an original,
/// and `not_enough_space` when a destination is short.
pub fn plan_export(
    source: &ExportSource,
    opts: &ExportOptions,
    fs: &dyn ExportFs,
) -> Result<ExportPlan, ExportError> {
    let target = opts.target;
    let root = absolute(&source.root);
    let root_key = path_key(&root);

    // A copy and a move together cannot be planned by a person (the CLI and the window refuse
    // it); here the copy wins, since it removes nothing.
    let transfer = match (&opts.copy_to, &opts.move_to) {
        (Some(d), _) => Some((false, d)),
        (None, Some(d)) => Some((true, d)),
        (None, None) => None,
    }
    .map(|(moving, d)| {
        let shown = match &opts.rejects_to {
            Some(r) => format!("{} and {}", d.display(), r.display()),
            None => d.display().to_string(),
        };
        Transfer {
            moving,
            keepers: absolute(d),
            rejects: opts.rejects_to.as_deref().map(absolute),
            shown,
        }
    });
    if let Some(t) = &transfer {
        for dest in std::iter::once(&t.keepers).chain(t.rejects.as_ref()) {
            if path_key(dest).starts_with(&root_key) {
                return Err(ExportError::DestinationInsideSource);
            }
        }
    }
    let place = match (&transfer, opts.sidecars) {
        (None, _) => SidecarPlace::Source,
        (Some(_), Some(place)) => place,
        (Some(_), None) => SidecarPlace::Destination,
    };
    let at_source = matches!(place, SidecarPlace::Source | SidecarPlace::Both);
    let at_destination = matches!(place, SidecarPlace::Destination | SidecarPlace::Both);

    // Operations go by frame index.
    let mut frames: Vec<_> = source
        .frames
        .iter()
        .filter(|f| !f.files.is_empty())
        .collect();
    frames.sort_by_key(|f| f.index);
    let mut planner = Planner {
        fs,
        originals: frames
            .iter()
            .flat_map(|f| {
                f.files
                    .iter()
                    .map(|file| path_key(&native(&root, &file.path)))
            })
            .collect(),
        listings: BTreeMap::new(),
        readable: BTreeMap::new(),
        hashes: BTreeMap::new(),
        recorded: BTreeMap::new(),
    };

    // Two frames planning one sidecar path (an `IMG_0001.CR3` and an `IMG_0001.NEF` for an Adobe
    // target) both get `sidecar_name_conflict`.
    let writes_sidecars = |f: &super::ExportFrame| {
        owned_props(&f.decision, opts).is_some() && !target.embedded_only(f.files[0].format)
    };
    let mut planned_count: BTreeMap<PathKey, u32> = BTreeMap::new();
    if at_source {
        for f in frames.iter().copied().filter(|f| writes_sidecars(f)) {
            let files = FrameFiles::of(&root, &f.files);
            for name in target.sidecar_names(&files.names) {
                *planned_count
                    .entry(path_key(&files.dir.join(name)))
                    .or_default() += 1;
            }
        }
    }

    let mut selected = 0u32;
    let mut embedded_only = 0u32;
    let mut conflicts: Vec<ExportConflict> = Vec::new();
    let mut skipped: Vec<ExportSkip> = Vec::new();
    let mut planned: Vec<PlannedFrame> = Vec::new();
    let mut claimed: BTreeSet<PathKey> = BTreeSet::new();
    // Bytes and sidecars per destination: the keepers' (0) and the rejects' (1).
    let mut need = [0u64; 2];

    for frame in &frames {
        let props = owned_props(&frame.decision, opts);
        let reject = frame.decision.flag == Flag::Reject;
        let destination = match &transfer {
            Some(t) if props.is_some() && !reject => Some((0, &t.keepers)),
            Some(t) if reject => t.rejects.as_ref().map(|r| (1, r)),
            _ => None,
        };
        if props.is_none() && destination.is_none() {
            continue;
        }
        let files = FrameFiles::of(&root, &frame.files);
        let name = frame.files[0].path.clone();
        for path in &files.paths {
            planner.record(path)?;
        }
        if props.is_some() {
            selected += 1;
        }
        let embedded = props.is_some() && target.embedded_only(frame.files[0].format);
        if embedded {
            embedded_only += 1;
            conflicts.push(conflict(&name, "embedded_only", None));
        }
        let sidecar_props = props.filter(|_| !embedded);

        let mut frame_conflicts: Vec<ExportConflict> = Vec::new();
        let mut name_conflict = false;
        let mut source_ops: Vec<Op> = Vec::new();
        let mut transfer_ops: Vec<Op> = Vec::new();
        let mut dest_ops: Vec<Op> = Vec::new();
        let mut frame_skips: Vec<ExportSkip> = Vec::new();
        let mut frame_claims: Vec<PathKey> = Vec::new();
        let mut frame_need = 0u64;

        // The source sidecars.
        if let (Some(p), true) = (sidecar_props, at_source) {
            for sidecar in target.sidecar_names(&files.names) {
                let rel = rel_join(&files.rel_dir, &sidecar);
                let wanted = files.dir.join(&sidecar);
                planner.guard(&wanted)?;
                if planned_count.get(&path_key(&wanted)).copied().unwrap_or(0) > 1 {
                    name_conflict = true;
                    frame_conflicts.push(conflict(&name, "sidecar_name_conflict", Some(&rel)));
                    continue;
                }
                match planner.find(&files.dir, &sidecar)? {
                    Found::Missing(path) => {
                        planner.record(&path)?;
                        source_ops.push(Op {
                            seq: 0,
                            kind: OpKind::Create(p),
                            path,
                            size: 0,
                        });
                    }
                    Found::One(path) => {
                        planner.guard(&path)?;
                        match planner.record(&path)? {
                            State::Other => {
                                name_conflict = true;
                                frame_conflicts.push(conflict(
                                    &name,
                                    "sidecar_name_conflict",
                                    Some(&rel),
                                ));
                            }
                            // Gone since the folder was listed: written new.
                            State::Missing => source_ops.push(Op {
                                seq: 0,
                                kind: OpKind::Create(p),
                                path,
                                size: 0,
                            }),
                            State::File { .. } if planner.readable(&path)? => source_ops.push(Op {
                                seq: 0,
                                kind: OpKind::Merge(p),
                                path,
                                size: 0,
                            }),
                            State::File { .. } => {
                                frame_conflicts.push(conflict(&name, "sidecar_unreadable", None))
                            }
                        }
                    }
                    Found::Many => {
                        name_conflict = true;
                        frame_conflicts.push(conflict(&name, "sidecar_name_conflict", Some(&rel)));
                    }
                }
            }
        }

        // The copy or move, with the frame's existing sidecars.
        if let (Some((slot, dest_root)), Some(t)) = (destination, &transfer) {
            let file_count = files.names.len();
            let mut wanted: BTreeSet<String> = BTreeSet::new();
            for n in &files.names {
                wanted.insert(format!("{}.xmp", stem(n)).to_lowercase());
                wanted.insert(format!("{n}.xmp").to_lowercase());
            }
            let candidates: Vec<String> = planner
                .listing(&files.dir)?
                .iter()
                .filter(|n| wanted.contains(&n.to_lowercase()))
                .cloned()
                .collect();
            let mut names = files.names.clone();
            let mut froms = files.paths.clone();
            for n in candidates {
                let path = files.dir.join(&n);
                if planner.is_original(&path) || planner.record(&path)? == State::Other {
                    continue;
                }
                names.push(n);
                froms.push(path);
            }
            let frame_stem = stem(&files.names[0]).to_string();
            let dest_dir = native(dest_root, &files.rel_dir);
            let mut chosen = None;
            for k in 1..=MAX_SUFFIX {
                let these: Vec<String> = names.iter().map(|n| renamed(n, &frame_stem, k)).collect();
                let targets: Vec<PathBuf> = these.iter().map(|n| dest_dir.join(n)).collect();
                let sidecars: Vec<String> = match (sidecar_props, at_destination) {
                    (Some(_), true) => target.sidecar_names(&these[..file_count]),
                    _ => Vec::new(),
                };
                let keys: Vec<PathKey> = targets
                    .iter()
                    .cloned()
                    .chain(sidecars.iter().map(|s| dest_dir.join(s)))
                    .map(|p| path_key(&p))
                    .collect();
                if keys.iter().any(|key| claimed.contains(key)) {
                    continue;
                }
                let mut there = Vec::with_capacity(targets.len());
                let mut fits = true;
                for (from, to) in froms.iter().zip(&targets) {
                    match State::of(planner.meta(to)?) {
                        State::Missing => there.push(false),
                        State::File { .. } if planner.sha(from)? == planner.sha(to)? => {
                            there.push(true)
                        }
                        _ => {
                            fits = false;
                            break;
                        }
                    }
                }
                if fits {
                    chosen = Some((these, targets, sidecars, keys, there));
                    break;
                }
            }
            let Some((these, targets, sidecars, keys, there)) = chosen else {
                return Err(ExportError::Io(format!(
                    "{name}: no free name at the destination."
                )));
            };
            frame_claims = keys;
            for ((from, to), already) in froms.iter().zip(&targets).zip(&there) {
                planner.guard(to)?;
                planner.record(to)?;
                let rel = from
                    .strip_prefix(&root)
                    .map(|r| {
                        r.components()
                            .map(|c| c.as_os_str().to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                    .unwrap_or_else(|_| path_text(from));
                if *already {
                    frame_skips.push(ExportSkip {
                        path: rel,
                        code: "already_there".into(),
                    });
                    continue;
                }
                let size = match State::of(planner.meta(from)?) {
                    State::File { size, .. } => size,
                    _ => 0,
                };
                frame_need += size;
                transfer_ops.push(Op {
                    seq: 0,
                    kind: if t.moving {
                        OpKind::Move { from: from.clone() }
                    } else {
                        OpKind::Copy { from: from.clone() }
                    },
                    path: to.clone(),
                    size,
                });
            }

            // The destination sidecars: merged into the travelled one, or into one already
            // there, else created.
            if let Some(p) = sidecar_props {
                for sidecar in sidecars {
                    let rel = rel_join(&files.rel_dir, &sidecar);
                    let travelled = (file_count..these.len())
                        .find(|&j| these[j].to_lowercase() == sidecar.to_lowercase());
                    let kind = match travelled {
                        Some(j) => {
                            if planner.readable(&froms[j])? {
                                Some((OpKind::Merge(p), targets[j].clone()))
                            } else {
                                frame_conflicts.push(conflict(&name, "sidecar_unreadable", None));
                                None
                            }
                        }
                        None => match planner.find(&dest_dir, &sidecar)? {
                            Found::Missing(path) => {
                                planner.record(&path)?;
                                Some((OpKind::Create(p), path))
                            }
                            Found::One(path) => match planner.record(&path)? {
                                State::Other => {
                                    name_conflict = true;
                                    frame_conflicts.push(conflict(
                                        &name,
                                        "sidecar_name_conflict",
                                        Some(&rel),
                                    ));
                                    None
                                }
                                _ if planner.readable(&path)? => Some((OpKind::Merge(p), path)),
                                _ => {
                                    frame_conflicts.push(conflict(
                                        &name,
                                        "sidecar_unreadable",
                                        None,
                                    ));
                                    None
                                }
                            },
                            Found::Many => {
                                name_conflict = true;
                                frame_conflicts.push(conflict(
                                    &name,
                                    "sidecar_name_conflict",
                                    Some(&rel),
                                ));
                                None
                            }
                        },
                    };
                    if let Some((kind, path)) = kind {
                        planner.guard(&path)?;
                        frame_need += SIDECAR_ROOM;
                        dest_ops.push(Op {
                            seq: 0,
                            kind,
                            path,
                            size: 0,
                        });
                    }
                }
            }
            if !name_conflict {
                need[slot] += frame_need;
            }
        }

        conflicts.extend(frame_conflicts);
        if name_conflict {
            // Nothing is written for a frame with a sidecar name conflict.
            continue;
        }
        claimed.extend(frame_claims);
        skipped.extend(frame_skips);
        let ops: Vec<Op> = source_ops
            .into_iter()
            .chain(transfer_ops)
            .chain(dest_ops)
            .collect();
        if !ops.is_empty() {
            planned.push(PlannedFrame { name, ops });
        }
    }

    // Free space at each destination: its copies and moves, plus room for its sidecars.
    if let Some(t) = &transfer {
        for (slot, dest) in std::iter::once(&t.keepers)
            .chain(t.rejects.as_ref())
            .enumerate()
        {
            if need[slot] == 0 {
                continue;
            }
            let free = fs.available_space(dest).map_err(|e| io_error(dest, &e))?;
            if need[slot] > free {
                return Err(ExportError::NotEnoughSpace {
                    need: need[slot],
                    free,
                });
            }
        }
    }

    let mut seq = 0u32;
    for op in planned.iter_mut().flat_map(|f| f.ops.iter_mut()) {
        seq += 1;
        op.seq = seq;
    }
    let ops = || planned.iter().flat_map(|f| f.ops.iter());
    let count = |pred: fn(&OpKind) -> bool| ops().filter(|o| pred(&o.kind)).count() as u32;
    let sidecars_new = count(|k| matches!(k, OpKind::Create(_)));
    let sidecars_merged = count(|k| matches!(k, OpKind::Merge(_)));
    let copies = count(|k| matches!(k, OpKind::Copy { .. }));
    let moves = count(|k| matches!(k, OpKind::Move { .. }));
    let bytes: u64 = ops().map(|o| o.size).sum();

    conflicts.sort();
    conflicts.dedup();
    for c in &conflicts {
        skipped.push(ExportSkip {
            path: c.path.clone(),
            code: c.code.clone(),
        });
    }
    skipped.sort();
    skipped.dedup();

    let plan_id = plan_id(&source.shoot_id, opts, &planned, &planner.recorded);
    let document = PlanDocument {
        plan_id,
        target,
        selection: opts.selection,
        frames: selected,
        sidecars_new,
        sidecars_merged,
        backups: sidecars_merged,
        embedded_only,
        conflicts,
        copies,
        moves,
        bytes,
        destination: opts
            .copy_to
            .as_ref()
            .or(opts.move_to.as_ref())
            .map(|d| d.display().to_string()),
        summary: summary(
            sidecars_new,
            sidecars_merged,
            copies + moves,
            bytes,
            transfer.as_ref(),
        ),
    };
    Ok(ExportPlan {
        shoot_id: source.shoot_id.clone(),
        target,
        frames: planned,
        recorded: planner.recorded,
        originals: planner.originals,
        skipped,
        document,
    })
}

/// The first 16 hex digits of SHA-256 over the shoot, the options, every operation and every
/// recorded size and time: the same files and options give the same id.
fn plan_id(
    shoot: &ShootId,
    opts: &ExportOptions,
    frames: &[PlannedFrame],
    recorded: &BTreeMap<PathBuf, State>,
) -> String {
    let mut h = Sha256::new();
    let mut line = |text: String| {
        h.update(text.as_bytes());
        h.update(b"\n");
    };
    line("keepers-export-plan-v1".into());
    line(shoot.0.clone());
    line(serde_json::to_string(opts).expect("options serialise"));
    for frame in frames {
        line(format!("frame\t{}", frame.name));
        for op in &frame.ops {
            let what = match &op.kind {
                OpKind::Create(p) => format!("create\t{}\t{:?}", p.rating, p.label),
                OpKind::Merge(p) => format!("merge\t{}\t{:?}", p.rating, p.label),
                OpKind::Copy { from } => format!("copy\t{}", path_text(from)),
                OpKind::Move { from } => format!("move\t{}", path_text(from)),
            };
            line(format!(
                "{}\t{what}\t{}\t{}",
                op.seq,
                path_text(&op.path),
                op.size
            ));
        }
    }
    for (path, state) in recorded {
        let state = match state {
            State::Missing => "missing".to_string(),
            State::File { size, mtime_ns } => format!("{size}\t{mtime_ns}"),
            State::Other => "other".to_string(),
        };
        line(format!("{}\t{state}", path_text(path)));
    }
    hex(&h.finalize())[..16].to_string()
}

/// `Err(PlanStale)` when any recorded file changed since planning.
pub fn check_plan(plan: &ExportPlan, fs: &dyn ExportFs) -> Result<(), ExportError> {
    for (path, then) in &plan.recorded {
        let now = State::of(fs.meta(path).map_err(|e| io_error(path, &e))?);
        if now != *then {
            return Err(ExportError::PlanStale);
        }
    }
    Ok(())
}

/// What running one operation needs besides the operation.
struct Runner<'a> {
    plan: &'a ExportPlan,
    data: &'a DataDir,
    fs: &'a dyn ExportFs,
    export_id: String,
}

/// What a finished operation adds to the report.
enum Done {
    Written,
    Merged,
    Copied,
    Moved,
}

impl Runner<'_> {
    fn io(&self, name: &str, e: impl std::fmt::Display) -> ExportFileError {
        ExportFileError {
            path: name.to_string(),
            code: "io".into(),
            message: format!("{name}: {e}"),
        }
    }

    /// Runs one operation and returns its log line.
    fn run(&self, name: &str, op: &Op) -> Result<(LogLine, Done), ExportFileError> {
        let fs = self.fs;
        if self.plan.originals.contains(&path_key(&op.path)) {
            let e = ExportError::TargetIsOriginal {
                path: op.path.clone(),
            };
            return Err(ExportFileError {
                path: name.to_string(),
                code: e.code().into(),
                message: e.to_string(),
            });
        }
        let failed = |e: io::Error| self.io(name, e);
        match &op.kind {
            OpKind::Create(props) => {
                let bytes = new_sidecar(props, self.plan.target);
                if let Some(dir) = op.path.parent() {
                    fs.create_dir_all(dir).map_err(failed)?;
                }
                fs.write_new(&op.path, &bytes).map_err(failed)?;
                Ok((
                    LogLine::SidecarCreate {
                        seq: op.seq,
                        path: path_text(&op.path),
                        sha256: sha256_bytes(&bytes),
                    },
                    Done::Written,
                ))
            }
            OpKind::Merge(props) => {
                let before = fs.read(&op.path).map_err(failed)?;
                let after = merge_sidecar(&before, props, self.plan.target)
                    .map_err(|e| self.io(name, e))?;
                let dir = backup_dir(self.data, &self.plan.shoot_id, &self.export_id);
                fs.create_dir_all(&dir).map_err(failed)?;
                let file_name = op
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let backup = dir.join(format!("{}-{file_name}", op.seq));
                fs.write_new(&backup, &before).map_err(failed)?;
                fs.replace(&op.path, &after).map_err(failed)?;
                Ok((
                    LogLine::SidecarMerge {
                        seq: op.seq,
                        path: path_text(&op.path),
                        backup: path_text(&backup),
                        sha256_before: sha256_bytes(&before),
                        sha256_after: sha256_bytes(&after),
                    },
                    Done::Merged,
                ))
            }
            OpKind::Copy { from } => {
                let sha = fs.sha256(from).map_err(failed)?;
                copy_verified(fs, from, &op.path, &sha).map_err(|e| match e {
                    TransferError::Mismatch => ExportFileError {
                        path: name.to_string(),
                        code: "copy_verify_failed".into(),
                        message: format!(
                            "{name}: the copy did not match the original and was removed."
                        ),
                    },
                    TransferError::Io(e) => self.io(name, e),
                })?;
                Ok((
                    LogLine::Copy {
                        seq: op.seq,
                        from: path_text(from),
                        to: path_text(&op.path),
                        sha256: sha,
                    },
                    Done::Copied,
                ))
            }
            OpKind::Move { from } => {
                let sha = fs.sha256(from).map_err(failed)?;
                let method = move_verified(fs, from, &op.path, &sha).map_err(|e| match e {
                    TransferError::Mismatch => ExportFileError {
                        path: name.to_string(),
                        code: "move_verify_failed".into(),
                        message: format!(
                            "{name}: the copy did not match the original, so the original was kept."
                        ),
                    },
                    TransferError::Io(e) => self.io(name, e),
                })?;
                Ok((
                    LogLine::Move {
                        seq: op.seq,
                        from: path_text(from),
                        to: path_text(&op.path),
                        sha256: sha,
                        method,
                    },
                    Done::Moved,
                ))
            }
        }
    }
}

/// Runs a plan: refused with `plan_stale` before anything is written when a recorded file
/// changed. Each operation is logged and synced as it finishes; a failed one is an `errors`
/// entry and the rest of its frame is skipped; cancel is checked between frames. Progress stage
/// `export`, total = operations.
pub fn run_export(
    plan: &ExportPlan,
    data: &DataDir,
    env: &Env,
    fs: &dyn ExportFs,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<ExportReport, ExportError> {
    check_plan(plan, fs)?;
    let ts = env.clock.now_utc().to_string();
    let log = ExportLog::create(
        data,
        &plan.shoot_id,
        plan.target,
        &plan.document.plan_id,
        &ts,
    )?;
    let runner = Runner {
        plan,
        data,
        fs,
        export_id: log.export_id().to_string(),
    };
    let total = plan.operations() as u64;
    progress.report(&ProgressEvent::Stage {
        stage: STAGE.into(),
        total,
    });
    let mut report = ExportReport {
        export_id: runner.export_id.clone(),
        written: 0,
        merged: 0,
        backed_up: 0,
        copied: 0,
        moved: 0,
        skipped: plan.skipped.clone(),
        errors: Vec::new(),
        cancelled: false,
    };
    let mut done = 0u64;
    for frame in &plan.frames {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let mut failed = false;
        for op in &frame.ops {
            if !failed {
                match runner.run(&frame.name, op) {
                    Ok((line, what)) => {
                        log.append(&line)?;
                        match what {
                            Done::Written => report.written += 1,
                            Done::Merged => {
                                report.merged += 1;
                                report.backed_up += 1;
                            }
                            Done::Copied => report.copied += 1,
                            Done::Moved => report.moved += 1,
                        }
                    }
                    Err(error) => {
                        report.errors.push(error);
                        failed = true;
                    }
                }
            }
            done += 1;
            progress.report(&ProgressEvent::Progress {
                stage: STAGE.into(),
                done,
                total,
            });
        }
    }
    if !report.cancelled {
        progress.report(&ProgressEvent::Done {
            stage: STAGE.into(),
        });
    }
    let codes: BTreeSet<&str> = report.errors.iter().map(|e| e.code.as_str()).collect();
    tracing::info!(
        stage = STAGE,
        operations = total,
        written = report.written,
        merged = report.merged,
        copied = report.copied,
        moved = report.moved,
        skipped = report.skipped.len(),
        errors = report.errors.len(),
        error_codes = ?codes,
        cancelled = report.cancelled,
        "stage end"
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{ExportFrame, RealFs, Selection, read_owned};
    use crate::ingest::{FileRef, Format, FrameId, Role};
    use crate::journal::{FrameDecision, Label, Source};
    use crate::progress::NoProgress;

    fn decision(flag: Flag, stars: u8, label: Option<Label>) -> FrameDecision {
        FrameDecision {
            flag,
            stars,
            label,
            source: Source::User,
        }
    }

    fn file(path: &str, format: Format, role: Role) -> FileRef {
        FileRef {
            path: path.into(),
            format,
            role,
        }
    }

    struct Shoot {
        dir: tempfile::TempDir,
        source: ExportSource,
        data: DataDir,
    }

    impl Shoot {
        /// A shoot folder with the files of `frames` written (each its own name as content).
        fn new(frames: Vec<(Vec<FileRef>, FrameDecision)>) -> Shoot {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("shoot");
            for (files, _) in &frames {
                for f in files {
                    let path = native(&root, &f.path);
                    RealFs.create_dir_all(path.parent().unwrap()).unwrap();
                    RealFs.write_new(&path, f.path.as_bytes()).unwrap();
                }
            }
            let source = ExportSource {
                shoot_id: ShootId("5c1f0e9a2b7d4c61a0e3f9b28d7c4e15".into()),
                root,
                frames: frames
                    .into_iter()
                    .enumerate()
                    .map(|(i, (files, decision))| ExportFrame {
                        index: i as u32,
                        frame_id: FrameId(format!("{i:032x}")),
                        files,
                        decision,
                    })
                    .collect(),
            };
            let data = DataDir::under(dir.path().join("data"));
            Shoot { dir, source, data }
        }

        fn root(&self) -> &Path {
            &self.source.root
        }

        fn put(&self, rel: &str, bytes: &[u8]) {
            let path = native(self.root(), rel);
            RealFs.write_new(&path, bytes).unwrap();
        }

        fn run(&self, opts: &ExportOptions) -> ExportReport {
            let plan = plan_export(&self.source, opts, &RealFs).unwrap();
            run_export(
                &plan,
                &self.data,
                &Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
                &RealFs,
                &NoProgress,
                &CancelToken::new(),
            )
            .unwrap()
        }
    }

    fn pick(path: &str) -> (Vec<FileRef>, FrameDecision) {
        (
            vec![file(path, Format::Cr3, Role::Primary)],
            decision(Flag::Pick, 0, Some(Label::Green)),
        )
    }

    #[test]
    fn names_gain_a_number_after_the_frame_stem() {
        assert_eq!(renamed("IMG_0001.CR3", "IMG_0001", 1), "IMG_0001.CR3");
        assert_eq!(renamed("IMG_0001.CR3", "IMG_0001", 2), "IMG_0001 (2).CR3");
        assert_eq!(renamed("img_0001.jpg", "IMG_0001", 3), "img_0001 (3).jpg");
        assert_eq!(renamed("IMG_0001.xmp", "IMG_0001", 2), "IMG_0001 (2).xmp");
        assert_eq!(
            renamed("IMG_0001.CR3.xmp", "IMG_0001", 2),
            "IMG_0001 (2).CR3.xmp"
        );
        assert_eq!(renamed("other.xmp", "IMG_0001", 2), "other (2).xmp");
    }

    #[test]
    fn paths_compare_by_component_whatever_the_case() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("Shoot").join("IMG_0001.CR3");
        let b = dir
            .path()
            .join("shoot")
            .join(".")
            .join("x")
            .join("..")
            .join("img_0001.cr3");
        assert_eq!(path_key(&a), path_key(&b));
        let inside = path_key(&dir.path().join("SHOOT").join("sub"));
        assert!(inside.starts_with(&path_key(&dir.path().join("shoot"))));
        assert!(
            !path_key(&dir.path().join("shoot2")).starts_with(&path_key(&dir.path().join("shoot")))
        );
    }

    #[test]
    fn the_summary_sentence_follows_the_spec() {
        assert_eq!(
            summary(2, 1, 0, 0, None),
            "Will write 2 new sidecars and update 1 (backing up 1). No original file is changed."
        );
        let copy = Transfer {
            moving: false,
            keepers: PathBuf::from("out"),
            rejects: None,
            shown: "D:/Keepers".into(),
        };
        assert_eq!(
            summary(1, 0, 3, 25_400_000, Some(&copy)),
            "Will write 1 new sidecars and update 0 (backing up 0), copy 3 files (25.4 MB) to D:/Keepers. No original file is changed."
        );
        let mv = Transfer {
            moving: true,
            shown: "out and rejects".into(),
            ..copy
        };
        assert_eq!(
            summary(0, 0, 2, 1_000_000, Some(&mv)),
            "Will write 0 new sidecars and update 0 (backing up 0), move 2 files (1.0 MB) to out and rejects. No original file is changed."
        );
        assert_eq!(
            summary(0, 0, 0, 0, Some(&mv)),
            "Will write 0 new sidecars and update 0 (backing up 0). No original file is changed."
        );
    }

    #[test]
    fn a_plan_writes_new_sidecars_and_merges_existing_ones() {
        let shoot = Shoot::new(vec![
            pick("IMG_0001.CR3"),
            pick("IMG_0002.CR3"),
            (
                vec![file("IMG_0003.CR3", Format::Cr3, Role::Primary)],
                decision(Flag::None, 5, None),
            ),
            (
                vec![file("IMG_0004.JPG", Format::Jpeg, Role::Primary)],
                decision(Flag::Pick, 2, None),
            ),
        ]);
        let existing = new_sidecar(
            &OwnedProps {
                rating: 3,
                label: None,
            },
            Target::Lightroom,
        );
        shoot.put("IMG_0002.XMP", &existing);
        let plan = plan_export(&shoot.source, &ExportOptions::default(), &RealFs).unwrap();
        let doc = plan.document();
        assert_eq!(doc.frames, 3);
        assert_eq!(
            (doc.sidecars_new, doc.sidecars_merged, doc.backups),
            (1, 1, 1)
        );
        assert_eq!(doc.embedded_only, 1);
        assert_eq!(doc.conflicts.len(), 1);
        assert_eq!(doc.conflicts[0].code, "embedded_only");
        assert_eq!(
            doc.conflicts[0].message,
            "IMG_0004.JPG: Lightroom Classic reads ratings inside JPEG and DNG files, not from sidecars; not written."
        );
        assert_eq!(doc.destination, None);
        assert_eq!(doc.plan_id.len(), 16);
        // Planning again over the same files gives the same id.
        let again = plan_export(&shoot.source, &ExportOptions::default(), &RealFs).unwrap();
        assert_eq!(again.document().plan_id, doc.plan_id);

        let report = shoot.run(&ExportOptions::default());
        assert_eq!(report.export_id, "5c1f0e9a-0001");
        assert_eq!((report.written, report.merged, report.backed_up), (1, 1, 1));
        assert!(report.errors.is_empty());
        assert_eq!(
            report.skipped,
            [ExportSkip {
                path: "IMG_0004.JPG".into(),
                code: "embedded_only".into()
            }]
        );
        let new = RealFs.read(&shoot.root().join("IMG_0001.xmp")).unwrap();
        assert_eq!(read_owned(&new, Target::Lightroom).unwrap().rating, 1);
        let merged = RealFs.read(&shoot.root().join("IMG_0002.XMP")).unwrap();
        assert_eq!(
            read_owned(&merged, Target::Lightroom).unwrap(),
            OwnedProps {
                rating: 1,
                label: Some(Label::Green)
            }
        );
        let backup = shoot
            .data
            .data
            .join("backups")
            .join(&shoot.source.shoot_id.0)
            .join("5c1f0e9a-0001")
            .join("2-IMG_0002.XMP");
        assert_eq!(RealFs.read(&backup).unwrap(), existing);
        // The originals are untouched.
        assert_eq!(
            RealFs.read(&shoot.root().join("IMG_0001.CR3")).unwrap(),
            b"IMG_0001.CR3"
        );
    }

    #[test]
    fn name_conflicts_and_unreadable_sidecars_write_nothing_for_their_frame() {
        let shoot = Shoot::new(vec![
            pick("IMG_0001.CR3"),
            pick("IMG_0001.NEF"),
            pick("IMG_0002.CR3"),
            pick("IMG_0003.CR3"),
        ]);
        shoot.put("IMG_0002.xmp", b"<x:xmpmeta");
        let plan = plan_export(&shoot.source, &ExportOptions::default(), &RealFs).unwrap();
        let codes: Vec<(&str, &str)> = plan
            .document()
            .conflicts
            .iter()
            .map(|c| (c.path.as_str(), c.code.as_str()))
            .collect();
        assert_eq!(
            codes,
            [
                ("IMG_0001.CR3", "sidecar_name_conflict"),
                ("IMG_0001.NEF", "sidecar_name_conflict"),
                ("IMG_0002.CR3", "sidecar_unreadable"),
            ]
        );
        assert_eq!(
            plan.document().conflicts[0].message,
            "IMG_0001.CR3: another file uses the sidecar name IMG_0001.xmp; not written."
        );
        assert_eq!(
            plan.document().conflicts[2].message,
            "IMG_0002.CR3: the existing sidecar is not valid XMP; left unchanged."
        );
        assert_eq!(plan.document().sidecars_new, 1);
    }

    #[test]
    fn guards_refuse_destinations_inside_the_shoot_and_writes_onto_originals() {
        let shoot = Shoot::new(vec![
            pick("IMG_0010.CR3"),
            (
                vec![file("IMG_0010.xmp", Format::Jpeg, Role::Primary)],
                decision(Flag::None, 0, None),
            ),
        ]);
        let err = plan_export(&shoot.source, &ExportOptions::default(), &RealFs).unwrap_err();
        assert_eq!(err.code(), "target_is_original");
        assert_eq!(
            err,
            ExportError::TargetIsOriginal {
                path: absolute(&shoot.root().join("IMG_0010.xmp"))
            }
        );
        let inside = ExportOptions {
            copy_to: Some(shoot.root().join("sub")),
            ..ExportOptions::default()
        };
        assert_eq!(
            plan_export(&shoot.source, &inside, &RealFs).unwrap_err(),
            ExportError::DestinationInsideSource
        );
        let itself = ExportOptions {
            move_to: Some(shoot.root().to_path_buf()),
            ..ExportOptions::default()
        };
        assert_eq!(
            plan_export(&shoot.source, &itself, &RealFs).unwrap_err(),
            ExportError::DestinationInsideSource
        );
    }

    #[test]
    fn copies_keep_their_path_rename_on_collision_and_skip_identical_files() {
        let shoot = Shoot::new(vec![
            (
                vec![
                    file("day1/IMG_0001.CR3", Format::Cr3, Role::Primary),
                    file("day1/IMG_0001.JPG", Format::Jpeg, Role::Companion),
                ],
                decision(Flag::Pick, 4, None),
            ),
            pick("day1/IMG_0002.CR3"),
            (
                vec![file("day1/IMG_0003.CR3", Format::Cr3, Role::Primary)],
                decision(Flag::Reject, 0, None),
            ),
        ]);
        shoot.put(
            "day1/IMG_0001.xmp",
            b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>",
        );
        let out = shoot.dir.path().join("out");
        RealFs.create_dir_all(&out.join("day1")).unwrap();
        // Other content under IMG_0001.CR3; the same content under IMG_0002.CR3.
        RealFs
            .write_new(&out.join("day1").join("IMG_0001.CR3"), b"other")
            .unwrap();
        RealFs
            .write_new(&out.join("day1").join("IMG_0002.CR3"), b"day1/IMG_0002.CR3")
            .unwrap();
        let opts = ExportOptions {
            copy_to: Some(out.clone()),
            ..ExportOptions::default()
        };
        let plan = plan_export(&shoot.source, &opts, &RealFs).unwrap();
        let doc = plan.document();
        assert_eq!(
            doc.copies, 3,
            "IMG_0001's three files; IMG_0002 is already there"
        );
        assert_eq!(doc.destination, Some(out.display().to_string()));
        // Sidecars go to the destination by default: merged into the travelled (unreadable)
        // one is impossible, so IMG_0001 has a conflict; IMG_0002 gets a new one.
        assert_eq!(doc.sidecars_new, 1);
        let report = shoot.run(&opts);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let day1 = out.join("day1");
        assert_eq!(
            RealFs.read(&day1.join("IMG_0001 (2).CR3")).unwrap(),
            b"day1/IMG_0001.CR3"
        );
        assert_eq!(
            RealFs.read(&day1.join("IMG_0001 (2).JPG")).unwrap(),
            b"day1/IMG_0001.JPG"
        );
        assert!(
            RealFs
                .meta(&day1.join("IMG_0001 (2).xmp"))
                .unwrap()
                .is_some()
        );
        assert_eq!(RealFs.read(&day1.join("IMG_0001.CR3")).unwrap(), b"other");
        assert!(RealFs.meta(&day1.join("IMG_0002.xmp")).unwrap().is_some());
        assert!(
            report.skipped.contains(&ExportSkip {
                path: "day1/IMG_0002.CR3".into(),
                code: "already_there".into()
            }),
            "{:?}",
            report.skipped
        );
        // The reject did not travel: no rejects folder was given.
        assert!(RealFs.meta(&day1.join("IMG_0003.CR3")).unwrap().is_none());
        assert_eq!(report.copied, 3);
    }

    #[test]
    fn moves_rename_and_rejects_go_to_their_own_folder() {
        let shoot = Shoot::new(vec![
            pick("IMG_0001.CR3"),
            (
                vec![file("IMG_0002.CR3", Format::Cr3, Role::Primary)],
                decision(Flag::Reject, 0, None),
            ),
        ]);
        let out = shoot.dir.path().join("out");
        let rejects = shoot.dir.path().join("rejects");
        let opts = ExportOptions {
            selection: Selection::PicksAndRejects,
            target: Target::Darktable,
            move_to: Some(out.clone()),
            rejects_to: Some(rejects.clone()),
            ..ExportOptions::default()
        };
        let plan = plan_export(&shoot.source, &opts, &RealFs).unwrap();
        assert_eq!(plan.document().moves, 2);
        assert!(plan.document().summary.contains(&format!(
            "move 2 files (0.0 MB) to {} and {}",
            out.display(),
            rejects.display()
        )));
        let report = shoot.run(&opts);
        assert_eq!(report.moved, 2);
        assert_eq!(report.written, 2);
        assert!(
            RealFs
                .meta(&shoot.root().join("IMG_0001.CR3"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            RealFs.read(&out.join("IMG_0001.CR3")).unwrap(),
            b"IMG_0001.CR3"
        );
        let reject = RealFs.read(&rejects.join("IMG_0002.CR3.xmp")).unwrap();
        assert_eq!(read_owned(&reject, Target::Darktable).unwrap().rating, -1);
    }

    /// The real file system reporting little free space.
    struct Full;

    impl ExportFs for Full {
        fn meta(&self, path: &Path) -> io::Result<Option<FsMeta>> {
            RealFs.meta(path)
        }
        fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
            RealFs.list(dir)
        }
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            RealFs.read(path)
        }
        fn sha256(&self, path: &Path) -> io::Result<String> {
            RealFs.sha256(path)
        }
        fn available_space(&self, _dir: &Path) -> io::Result<u64> {
            Ok(1_000)
        }
        fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
            RealFs.create_dir_all(dir)
        }
        fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
            RealFs.write_new(path, bytes)
        }
        fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
            RealFs.replace(path, bytes)
        }
        fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()> {
            RealFs.copy_new(from, to)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            RealFs.rename(from, to)
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            RealFs.remove(path)
        }
    }

    #[test]
    fn a_short_destination_refuses_the_plan() {
        let shoot = Shoot::new(vec![pick("IMG_0001.CR3")]);
        let opts = ExportOptions {
            copy_to: Some(shoot.dir.path().join("out")),
            ..ExportOptions::default()
        };
        let err = plan_export(&shoot.source, &opts, &Full).unwrap_err();
        assert_eq!(
            err,
            ExportError::NotEnoughSpace {
                need: 12 + SIDECAR_ROOM,
                free: 1_000
            }
        );
        // Without a copy nothing is checked.
        assert!(plan_export(&shoot.source, &ExportOptions::default(), &Full).is_ok());
    }

    #[test]
    fn a_stale_plan_writes_nothing() {
        let shoot = Shoot::new(vec![pick("IMG_0001.CR3")]);
        let plan = plan_export(&shoot.source, &ExportOptions::default(), &RealFs).unwrap();
        assert!(check_plan(&plan, &RealFs).is_ok());
        RealFs
            .replace(&shoot.root().join("IMG_0001.CR3"), b"changed, longer")
            .unwrap();
        assert_eq!(check_plan(&plan, &RealFs), Err(ExportError::PlanStale));
        let err = run_export(
            &plan,
            &shoot.data,
            &Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
            &RealFs,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap_err();
        assert_eq!(err, ExportError::PlanStale);
        assert!(
            RealFs
                .meta(&shoot.root().join("IMG_0001.xmp"))
                .unwrap()
                .is_none()
        );
        assert!(
            RealFs
                .meta(&shoot.data.data.join("exports"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_cancelled_run_stops_between_frames() {
        let shoot = Shoot::new(vec![pick("IMG_0001.CR3"), pick("IMG_0002.CR3")]);
        let plan = plan_export(&shoot.source, &ExportOptions::default(), &RealFs).unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let report = run_export(
            &plan,
            &shoot.data,
            &Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
            &RealFs,
            &NoProgress,
            &cancel,
        )
        .unwrap();
        assert!(report.cancelled);
        assert_eq!(report.written, 0);
    }
}
