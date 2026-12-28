//! Content-addressed snapshots for assets and skill bundles.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::TextDiff;
use walkdir::WalkDir;

use crate::asset;
use crate::config::HistoryCfg;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub hash: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    /// Unix seconds.
    pub at: u64,
    pub summary: String,
    pub hash: String,
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub dirs: Vec<DirEntry>,
    #[serde(default)]
    pub root_mode: Option<u32>,
}

struct Target {
    /// Directory containing the index and blobs for this asset.
    key: String,
    /// Skill directory, or the file itself for flat assets.
    path: PathBuf,
    bundle: bool,
}

fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn target(path: &Path, bundle: bool) -> Result<Target> {
    let absolute = crate::config::canonicalize_lenient(path)
        .or_else(|| std::path::absolute(path).ok())
        .with_context(|| format!("resolving {}", path.display()))?;
    let base = if bundle {
        if absolute.is_dir() {
            absolute.clone()
        } else if absolute.file_name().is_some_and(|name| name == "SKILL.md") {
            absolute
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent directory"))?
        } else {
            bail!(
                "bundle target `{}` is not a directory or SKILL.md",
                path.display()
            );
        }
    } else {
        absolute.clone()
    };
    Ok(Target {
        key: hash_bytes(base.to_string_lossy().as_bytes()),
        path: base,
        bundle,
    })
}

fn index_dir(root: &Path, target: &Target) -> PathBuf {
    root.join("assets").join(&target.key)
}

fn blobs_dir(root: &Path) -> PathBuf {
    root.join("blobs")
}

fn lock_history(root: &Path, shared: bool) -> Result<std::fs::File> {
    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let path = root.join(".lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    if shared {
        fs2::FileExt::lock_shared(&file)
    } else {
        fs2::FileExt::lock_exclusive(&file)
    }
    .with_context(|| format!("locking {}", path.display()))?;
    Ok(file)
}

fn read_index(root: &Path, target: &Target) -> Result<Vec<Snapshot>> {
    let path = index_dir(root, target).join("index.jsonl");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let mut out = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Snapshot>(line) {
            Ok(snapshot) => out.push(snapshot),
            Err(error) => {
                bail!(
                    "{} line {}: invalid history record: {error}",
                    path.display(),
                    number + 1
                )
            }
        }
    }
    Ok(out)
}

fn write_index(root: &Path, target: &Target, snapshots: &[Snapshot]) -> Result<()> {
    let dir = index_dir(root, target);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut text = String::new();
    for snapshot in snapshots {
        text.push_str(&serde_json::to_string(snapshot)?);
        text.push('\n');
    }
    asset::write_atomic(&dir.join("index.jsonl"), &text)
        .with_context(|| format!("writing history index for {}", target.path.display()))
}

fn collect_files(
    target: &Target,
    cfg: &HistoryCfg,
) -> Result<Vec<(String, PathBuf, fs::Metadata)>> {
    if !target.bundle {
        let metadata = fs::metadata(&target.path)
            .with_context(|| format!("reading {}", target.path.display()))?;
        if !metadata.is_file() {
            bail!("{} is not a file", target.path.display());
        }
        let name = target
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "asset.md".into());
        return Ok(vec![(name, target.path.clone(), metadata)]);
    }

    let mut files = Vec::new();
    let walker = WalkDir::new(&target.path)
        .min_depth(1)
        .max_depth(12)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            let hidden = entry.depth() > 0 && name.starts_with('.');
            !hidden
                && !matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "vendor" | "dist" | "build" | ".git"
                )
        });
    for entry in walker {
        let entry = entry.with_context(|| format!("walking {}", target.path.display()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let metadata = entry
            .metadata()
            .with_context(|| format!("reading {}", entry.path().display()))?;
        if metadata.len() > cfg.max_file_bytes {
            bail!(
                "{} is {} bytes; the history limit is {} (raise `history.max_file_bytes`)",
                entry.path().display(),
                metadata.len(),
                cfg.max_file_bytes
            );
        }
        let relative = entry
            .path()
            .strip_prefix(&target.path)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| entry.file_name().to_string_lossy().into_owned());
        files.push((relative, entry.path().to_path_buf(), metadata));
    }
    if files.is_empty() {
        bail!("{} contains no files to snapshot", target.path.display());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Snapshot `path` before a write or delete. Returns `None` when history is
/// disabled or the content is identical to the newest snapshot.
pub fn snapshot(
    root: &Path,
    path: &Path,
    bundle: bool,
    summary: &str,
    cfg: &HistoryCfg,
) -> Result<Option<Snapshot>> {
    if !cfg.enabled {
        return Ok(None);
    }
    let _lock = lock_history(root, false)?;
    snapshot_locked(root, path, bundle, summary, cfg)
}

fn collect_dirs(target: &Target) -> Result<Vec<DirEntry>> {
    if !target.bundle {
        return Ok(Vec::new());
    }
    let mut dirs = Vec::new();
    for entry in WalkDir::new(&target.path)
        .min_depth(1)
        .max_depth(12)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.depth() > 0 && name.starts_with('.'))
                && !matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "vendor" | "dist" | "build" | ".git"
                )
        })
    {
        let entry = entry.with_context(|| format!("walking {}", target.path.display()))?;
        if !entry.file_type().is_dir() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&target.path)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if relative.is_empty() {
            continue;
        }
        dirs.push(DirEntry {
            path: relative,
            mode: entry.metadata().ok().as_ref().and_then(file_mode),
        });
    }
    dirs.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(dirs)
}

fn snapshot_locked(
    root: &Path,
    path: &Path,
    bundle: bool,
    summary: &str,
    cfg: &HistoryCfg,
) -> Result<Option<Snapshot>> {
    let target = target(path, bundle)?;
    let files = collect_files(&target, cfg)?;
    let dirs = collect_dirs(&target)?;
    let root_mode = if target.bundle {
        fs::metadata(&target.path).ok().as_ref().and_then(file_mode)
    } else {
        None
    };
    let blob_dir = blobs_dir(root);
    fs::create_dir_all(&blob_dir).with_context(|| format!("creating {}", blob_dir.display()))?;

    let mut entries = Vec::with_capacity(files.len());
    for (relative, absolute, metadata) in files {
        let bytes =
            fs::read(&absolute).with_context(|| format!("reading {}", absolute.display()))?;
        let hash = hash_bytes(&bytes);
        let blob = blob_dir.join(&hash);
        if !blob.is_file() {
            write_bytes_atomic(&blob, &bytes)
                .with_context(|| format!("writing blob {}", blob.display()))?;
        }
        let mode = file_mode(&metadata);
        entries.push(FileEntry {
            path: relative,
            hash,
            size: metadata.len(),
            mode,
        });
    }

    let mut hasher = Sha256::new();
    for entry in &entries {
        hasher.update(entry.path.as_bytes());
        hasher.update([0]);
        hasher.update(entry.hash.as_bytes());
        hasher.update([0]);
        hasher.update(entry.mode.unwrap_or(0).to_le_bytes());
    }
    for dir in &dirs {
        hasher.update(dir.path.as_bytes());
        hasher.update([0]);
        hasher.update(dir.mode.unwrap_or(0).to_le_bytes());
    }
    hasher.update(root_mode.unwrap_or(0).to_le_bytes());
    let hash = format!("{:x}", hasher.finalize());

    let mut snapshots = read_index(root, &target)?;
    if snapshots.last().is_some_and(|last| last.hash == hash) {
        return Ok(None);
    }
    let version = snapshots.last().map_or(1, |last| last.version + 1);
    let snapshot = Snapshot {
        version,
        at: now_secs(),
        summary: summary.to_string(),
        hash,
        files: entries,
        dirs,
        root_mode,
    };
    snapshots.push(snapshot.clone());

    // Prune by count and age, then rewrite the index once.
    let before = snapshots.len();
    if snapshots.len() > cfg.max_versions {
        let keep = snapshots.len() - cfg.max_versions;
        snapshots.drain(0..keep);
    }
    if cfg.max_age_days > 0 {
        let cutoff = now_secs().saturating_sub(cfg.max_age_days * 86_400);
        snapshots.retain(|snapshot| snapshot.at >= cutoff);
    }
    write_index(root, &target, &snapshots)?;
    if snapshots.len() != before {
        collect_garbage(root)?;
    }
    Ok(Some(snapshot))
}

#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode())
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> Option<u32> {
    None
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn collect_garbage(root: &Path) -> Result<()> {
    let mut referenced = BTreeSet::new();
    let assets = root.join("assets");
    let directories = match fs::read_dir(&assets) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", assets.display())),
    };
    for directory in directories.flatten() {
        if !directory.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let index = directory.path().join("index.jsonl");
        let text = match fs::read_to_string(&index) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", index.display()));
            }
        };
        for (number, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let snapshot: Snapshot = serde_json::from_str(line).with_context(|| {
                format!(
                    "{} line {}: invalid history record",
                    index.display(),
                    number + 1
                )
            })?;
            for file in snapshot.files {
                referenced.insert(file.hash);
            }
        }
    }
    let blobs = blobs_dir(root);
    let entries = match fs::read_dir(&blobs) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", blobs.display())),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !referenced.contains(&name) {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Versions for `path`, newest first.
pub fn list(root: &Path, path: &Path, bundle: bool) -> Result<Vec<Snapshot>> {
    let _lock = lock_history(root, true)?;
    let target = target(path, bundle)?;
    let mut snapshots = read_index(root, &target)?;
    snapshots.reverse();
    Ok(snapshots)
}

fn read_blob(root: &Path, hash: &str) -> Result<Vec<u8>> {
    if hash.len() != 64 || !hash.chars().all(|character| character.is_ascii_hexdigit()) {
        bail!("snapshot contains an invalid blob hash");
    }
    let path = blobs_dir(root).join(hash);
    fs::read(&path).with_context(|| format!("reading blob {}", path.display()))
}

fn read_blob_text(root: &Path, hash: &str) -> Result<String> {
    Ok(String::from_utf8_lossy(&read_blob(root, hash)?).into_owned())
}

fn current_contents(target: &Target) -> Result<Vec<(String, String)>> {
    if !target.bundle {
        let text = String::from_utf8_lossy(
            &fs::read(&target.path)
                .with_context(|| format!("reading {}", target.path.display()))?,
        )
        .into_owned();
        let name = target
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "asset.md".into());
        return Ok(vec![(name, text)]);
    }
    let mut out = Vec::new();
    for entry in WalkDir::new(&target.path)
        .min_depth(1)
        .max_depth(12)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.depth() > 0 && name.starts_with('.'))
                && !matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "vendor" | "dist" | "build" | ".git"
                )
        })
    {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&target.path)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        out.push((
            relative,
            String::from_utf8_lossy(&fs::read(entry.path())?).into_owned(),
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn snapshot_contents(root: &Path, snapshot: &Snapshot) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for file in &snapshot.files {
        out.push((file.path.clone(), read_blob_text(root, &file.hash)?));
    }
    Ok(out)
}

/// Unified diff between a snapshot and the working tree (or two snapshots).
pub fn diff(
    root: &Path,
    path: &Path,
    bundle: bool,
    from: Option<u32>,
    to: Option<u32>,
    redact_bundle: bool,
) -> Result<String> {
    let _lock = lock_history(root, true)?;
    let target = target(path, bundle)?;
    let snapshots = read_index(root, &target)?;
    if snapshots.is_empty() {
        bail!("no history for {}", path.display());
    }
    let resolve = |version: Option<u32>, fallback: usize| -> Result<Snapshot> {
        match version {
            Some(version) => snapshots
                .iter()
                .find(|snapshot| snapshot.version == version)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("version {version} not found")),
            None => snapshots
                .get(fallback)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no history for {}", path.display())),
        }
    };
    let to_snapshot = match to {
        Some(version) => Some(resolve(Some(version), 0)?),
        None => None,
    };
    let from_snapshot = match from {
        Some(version) => resolve(Some(version), 0)?,
        None => {
            if let Some(to) = &to_snapshot {
                let position = snapshots
                    .iter()
                    .position(|snapshot| snapshot.version == to.version)
                    .unwrap_or(0);
                snapshots
                    .get(position.saturating_sub(1))
                    .or_else(|| snapshots.first())
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("no history for {}", path.display()))?
            } else {
                snapshots
                    .last()
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("no history for {}", path.display()))?
            }
        }
    };

    let left = snapshot_contents(root, &from_snapshot)?;
    let right = match &to_snapshot {
        Some(snapshot) => snapshot_contents(root, snapshot)?,
        None => current_contents(&target)?,
    };
    let left_map: std::collections::BTreeMap<_, _> = left.into_iter().collect();
    let right_map: std::collections::BTreeMap<_, _> = right.into_iter().collect();
    let mut paths: BTreeSet<String> = BTreeSet::new();
    paths.extend(left_map.keys().cloned());
    paths.extend(right_map.keys().cloned());

    let mut out = String::new();
    for file in paths {
        let old = left_map.get(&file).map(String::as_str).unwrap_or("");
        let new = right_map.get(&file).map(String::as_str).unwrap_or("");
        if old == new {
            continue;
        }
        if redact_bundle && file != "SKILL.md" {
            let right_label = match &to_snapshot {
                Some(snapshot) => format!("v{}:{file}", snapshot.version),
                None => format!("working:{file}"),
            };
            out.push_str(&format!(
                "--- v{}:{file}\n+++ {right_label}\n@@ content redacted for MCP @@\n",
                from_snapshot.version
            ));
            continue;
        }
        let diff = TextDiff::from_lines(old, new);
        out.push_str(
            &diff
                .unified_diff()
                .context_radius(3)
                .header(
                    &format!("v{}:{file}", from_snapshot.version),
                    &match &to_snapshot {
                        Some(snapshot) => format!("v{}:{file}", snapshot.version),
                        None => format!("working:{file}"),
                    },
                )
                .to_string(),
        );
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    if out.is_empty() {
        bail!("no changes between the selected versions");
    }
    Ok(out)
}

/// Restore a snapshot, first snapshotting the current state.
pub fn restore(
    root: &Path,
    path: &Path,
    bundle: bool,
    version: u32,
    cfg: &HistoryCfg,
    trash: &Path,
) -> Result<Snapshot> {
    let _lock = lock_history(root, false)?;
    let target = target(path, bundle)?;
    let snapshots = read_index(root, &target)?;
    let record = snapshots
        .iter()
        .find(|snapshot| snapshot.version == version)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("version {version} not found"))?;

    if target.bundle {
        let parent = target
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("skill directory has no parent"))?;
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        let temporary = tempfile::Builder::new()
            .prefix(".arsenal-restore-")
            .tempdir_in(parent)?;
        for file in &record.files {
            let relative = safe_relative(&file.path)
                .ok_or_else(|| anyhow::anyhow!("snapshot contains unsafe path `{}`", file.path))?;
            let destination = temporary.path().join(relative);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = read_blob(root, &file.hash)?;
            write_bytes_atomic(&destination, &bytes)?;
            set_mode(&destination, file.mode)?;
        }
        for dir in &record.dirs {
            let relative = safe_relative(&dir.path)
                .ok_or_else(|| anyhow::anyhow!("snapshot contains unsafe path `{}`", dir.path))?;
            let destination = temporary.path().join(relative);
            fs::create_dir_all(&destination)?;
            set_mode(&destination, dir.mode)?;
        }
        if let Some(mode) = record.root_mode {
            set_mode(temporary.path(), Some(mode))?;
        }
        if target.path.exists() {
            if cfg.enabled {
                let _ = snapshot_locked(root, &target.path, true, "before restore", cfg);
            }
            asset::trash_path(&target.path, trash).map_err(anyhow::Error::msg)?;
        }
        fs::rename(temporary.path(), &target.path)
            .with_context(|| format!("moving restored snapshot into {}", target.path.display()))?;
    } else {
        let file = record
            .files
            .first()
            .ok_or_else(|| anyhow::anyhow!("snapshot contains no files"))?;
        let bytes = read_blob(root, &file.hash)?;
        let parent = target
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.flush()?;
        set_mode(temporary.path(), file.mode)?;
        if target.path.exists() {
            if cfg.enabled {
                let _ = snapshot_locked(root, &target.path, false, "before restore", cfg);
            }
            asset::trash_path(&target.path, trash).map_err(anyhow::Error::msg)?;
        }
        temporary
            .persist(&target.path)
            .map_err(|error| error.error)?;
    }
    Ok(record)
}

fn safe_relative(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("setting permissions on {}", path.display()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: Option<u32>) -> Result<()> {
    Ok(())
}

/// Move all snapshots recorded under an asset's old path to its new path after
/// a rename. Existing snapshots at the destination are merged and renumbered.
pub fn migrate(root: &Path, old_path: &Path, new_path: &Path, bundle: bool) -> Result<usize> {
    let old = target(old_path, bundle)?;
    let new = target(new_path, bundle)?;
    if old.key == new.key {
        return Ok(0);
    }
    let _lock = lock_history(root, false)?;
    let mut old_snapshots = read_index(root, &old)?;
    if old_snapshots.is_empty() {
        return Ok(0);
    }
    let moved = old_snapshots.len();
    let mut combined = read_index(root, &new)?;
    combined.append(&mut old_snapshots);
    combined.sort_by_key(|snapshot| (snapshot.at, snapshot.version));
    for (index, snapshot) in combined.iter_mut().enumerate() {
        snapshot.version = index as u32 + 1;
    }
    write_index(root, &new, &combined)?;
    let old_dir = index_dir(root, &old);
    match fs::remove_dir_all(&old_dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("removing {}", old_dir.display()));
        }
    }
    Ok(moved)
}

/// Record a snapshot before an asset write. Failures are reported but never
/// block the write itself.
pub fn snapshot_before_write(
    root: &Path,
    path: &Path,
    bundle: bool,
    summary: &str,
    cfg: &HistoryCfg,
) -> Option<String> {
    if !cfg.enabled {
        return None;
    }
    match snapshot(root, path, bundle, summary, cfg) {
        Ok(Some(snapshot)) => Some(format!("snapshot v{}", snapshot.version)),
        Ok(None) => None,
        Err(error) => Some(format!("history unavailable: {error:#}")),
    }
}

fn timestamp(at: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(at)
}

pub fn format_at(at: u64) -> String {
    asset::format_age(Some(timestamp(at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let skill = work.path().join("demo");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: demo\n---\n\none\n").unwrap();
        fs::write(skill.join("scripts/run.sh"), "echo one\n").unwrap();
        (root, work, skill.join("SKILL.md"))
    }

    #[test]
    fn snapshots_are_deduplicated_and_listed() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg::default();
        let first = snapshot(root.path(), &path, true, "create", &cfg)
            .unwrap()
            .unwrap();
        assert_eq!(first.version, 1);
        assert_eq!(first.files.len(), 2);
        assert!(
            snapshot(root.path(), &path, true, "noop", &cfg)
                .unwrap()
                .is_none()
        );

        fs::write(
            path.parent().unwrap().join("SKILL.md"),
            "---\nname: demo\n---\n\ntwo\n",
        )
        .unwrap();
        let second = snapshot(root.path(), &path, true, "edit", &cfg)
            .unwrap()
            .unwrap();
        assert_eq!(second.version, 2);

        let versions = list(root.path(), &path, true).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2);
    }

    #[test]
    fn diff_and_restore_round_trip() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg::default();
        snapshot(root.path(), &path, true, "create", &cfg).unwrap();
        fs::write(
            path.parent().unwrap().join("SKILL.md"),
            "---\nname: demo\n---\n\ntwo\n",
        )
        .unwrap();

        let diff = diff(root.path(), &path, true, None, None, false).unwrap();
        assert!(diff.contains("-one"));
        assert!(diff.contains("+two"));

        let restored = restore(root.path(), &path, true, 1, &cfg, root.path()).unwrap();
        assert_eq!(restored.version, 1);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("one"));
    }

    #[test]
    fn skill_directories_and_skill_md_share_history() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg::default();
        let directory = path.parent().unwrap();
        snapshot(root.path(), directory, true, "import", &cfg)
            .unwrap()
            .unwrap();
        let versions = list(root.path(), &path, true).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].summary, "import");
    }

    #[test]
    fn pruning_one_asset_keeps_other_assets_blobs() {
        let (root, work, path) = setup();
        let other = work.path().join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("SKILL.md"),
            "---\nname: other\n---\n\nother body\n",
        )
        .unwrap();
        let other_path = other.join("SKILL.md");
        let keep = HistoryCfg::default();
        snapshot(root.path(), &other_path, true, "create", &keep).unwrap();
        snapshot(root.path(), &path, true, "create", &keep).unwrap();

        let prune = HistoryCfg {
            max_versions: 1,
            ..HistoryCfg::default()
        };
        for value in ["two", "three"] {
            fs::write(
                path.parent().unwrap().join("SKILL.md"),
                format!("---\nname: demo\n---\n\n{value}\n"),
            )
            .unwrap();
            snapshot(root.path(), &path, true, value, &prune).unwrap();
        }
        let versions = list(root.path(), &other_path, true).unwrap();
        assert_eq!(versions.len(), 1);
        restore(root.path(), &other_path, true, 1, &keep, root.path()).unwrap();
        assert!(
            fs::read_to_string(&other_path)
                .unwrap()
                .contains("other body")
        );
    }

    #[test]
    fn restore_rejects_unsafe_snapshot_paths() {
        let (root, work, path) = setup();
        let cfg = HistoryCfg::default();
        snapshot(root.path(), &path, true, "create", &cfg).unwrap();

        let asset_dir = fs::read_dir(root.path().join("assets"))
            .unwrap()
            .flatten()
            .next()
            .unwrap()
            .path();
        let index = asset_dir.join("index.jsonl");
        let line = fs::read_to_string(&index).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        let hash = value["files"][0]["hash"].as_str().unwrap().to_string();
        value["files"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "path": "../../escape.md",
                "hash": hash,
                "size": 3,
                "mode": 420
            }));
        fs::write(
            &index,
            format!("{}\n", serde_json::to_string(&value).unwrap()),
        )
        .unwrap();

        let error = restore(root.path(), &path, true, 1, &cfg, root.path()).unwrap_err();
        assert!(error.to_string().contains("unsafe path"), "{error:#}");
        assert!(path.is_file());
        assert!(!work.path().join("escape.md").exists());
    }

    #[test]
    fn flat_skill_at_source_root_does_not_snapshot_siblings() {
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        let skills = root.path().join("skills");
        let sibling = skills.join("other");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(
            skills.join("SKILL.md"),
            "---\nname: root-skill\n---\n\nroot body\n",
        )
        .unwrap();
        fs::write(
            sibling.join("SKILL.md"),
            "---\nname: other\n---\n\nsibling body\n",
        )
        .unwrap();
        let asset = asset::Asset::load(
            &skills.join("SKILL.md"),
            crate::asset::Kind::Skill,
            &skills.to_string_lossy(),
        )
        .unwrap();
        assert!(!asset.is_bundle());
        let cfg = HistoryCfg::default();
        snapshot_before_write(history.path(), &asset.path, false, "create", &cfg);
        fs::write(
            skills.join("SKILL.md"),
            "---\nname: root-skill\n---\n\nnew root body\n",
        )
        .unwrap();
        snapshot_before_write(history.path(), &asset.path, false, "edit", &cfg);
        restore(history.path(), &asset.path, false, 1, &cfg, root.path()).unwrap();
        assert!(skills.join("SKILL.md").is_file());
        assert_eq!(
            fs::read_to_string(sibling.join("SKILL.md")).unwrap(),
            "---\nname: other\n---\n\nsibling body\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn file_and_directory_modes_are_versioned_and_restored() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        let skill = root.path().join("demo");
        let scripts = skill.join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: demo\n---\n\nbody\n").unwrap();
        fs::set_permissions(&skill, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&scripts, fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(skill.join("SKILL.md"), fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = HistoryCfg::default();
        let path = skill.join("SKILL.md");
        snapshot(history.path(), &path, true, "create", &cfg).unwrap();

        fs::set_permissions(skill.join("SKILL.md"), fs::Permissions::from_mode(0o640)).unwrap();
        let changed = snapshot(history.path(), &path, true, "chmod", &cfg)
            .unwrap()
            .expect("mode-only change creates a version");
        assert_eq!(changed.version, 2);

        restore(history.path(), &path, true, 1, &cfg, root.path()).unwrap();
        let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let dir_mode = fs::metadata(&skill).unwrap().permissions().mode() & 0o777;
        let scripts_mode = fs::metadata(&scripts).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
        assert_eq!(scripts_mode, 0o750);
    }

    #[test]
    fn mcp_diffs_redact_non_entrypoint_files() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg::default();
        snapshot(root.path(), &path, true, "create", &cfg).unwrap();
        fs::write(
            path.parent().unwrap().join("scripts/run.sh"),
            "echo SUPERSECRET\n",
        )
        .unwrap();
        let full = diff(root.path(), &path, true, None, None, false).unwrap();
        assert!(full.contains("SUPERSECRET"));
        let redacted = diff(root.path(), &path, true, None, None, true).unwrap();
        assert!(redacted.contains("content redacted"));
        assert!(!redacted.contains("SUPERSECRET"));
    }

    #[test]
    fn migrate_moves_snapshots_to_the_renamed_path() {
        let root = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let old = work.path().join("old.md");
        let new = work.path().join("new.md");
        fs::write(&old, "first\n").unwrap();
        let cfg = HistoryCfg {
            enabled: true,
            max_versions: 10,
            max_age_days: 0,
            max_file_bytes: 25_000_000,
        };
        snapshot_before_write(root.path(), &old, false, "first", &cfg).unwrap();
        fs::write(&old, "second\n").unwrap();
        snapshot_before_write(root.path(), &old, false, "second", &cfg).unwrap();
        fs::rename(&old, &new).unwrap();
        let moved = migrate(root.path(), &old, &new, false).unwrap();
        assert_eq!(moved, 2);
        assert!(list(root.path(), &old, false).unwrap().is_empty());
        let versions = list(root.path(), &new, false).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2);
        assert_eq!(versions[1].version, 1);
        fs::write(&new, "third\n").unwrap();
        let third = snapshot_before_write(root.path(), &new, false, "third", &cfg);
        assert_eq!(third.as_deref(), Some("snapshot v3"));
    }

    #[test]
    fn prunes_old_versions() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg {
            max_versions: 2,
            ..HistoryCfg::default()
        };
        for value in ["one", "two", "three"] {
            fs::write(
                path.parent().unwrap().join("SKILL.md"),
                format!("---\nname: demo\n---\n\n{value}\n"),
            )
            .unwrap();
            snapshot(root.path(), &path, true, value, &cfg).unwrap();
        }
        let versions = list(root.path(), &path, true).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 3);
    }
}
