//! Content-addressed snapshots for assets and skill bundles.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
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
pub struct Snapshot {
    pub version: u32,
    /// Unix seconds.
    pub at: u64,
    pub summary: String,
    pub hash: String,
    pub files: Vec<FileEntry>,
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

fn target(path: &Path) -> Result<Target> {
    let absolute = if path.exists() {
        fs::canonicalize(path).with_context(|| format!("resolving {}", path.display()))?
    } else {
        std::path::absolute(path).with_context(|| format!("resolving {}", path.display()))?
    };
    let bundle = if absolute.is_dir() {
        absolute.join("SKILL.md").is_file()
    } else {
        absolute.file_name().is_some_and(|name| name == "SKILL.md")
            && absolute
                .parent()
                .is_some_and(|parent| parent.join("SKILL.md").is_file())
    };
    let base = if bundle {
        if absolute.is_dir() {
            absolute.clone()
        } else {
            absolute
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent directory"))?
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
    summary: &str,
    cfg: &HistoryCfg,
) -> Result<Option<Snapshot>> {
    if !cfg.enabled {
        return Ok(None);
    }
    let target = target(path)?;
    let files = collect_files(&target, cfg)?;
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
    }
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
        collect_garbage(root, &snapshots)?;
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

fn collect_garbage(root: &Path, snapshots: &[Snapshot]) -> Result<()> {
    let mut referenced = BTreeSet::new();
    for snapshot in snapshots {
        for file in &snapshot.files {
            referenced.insert(file.hash.clone());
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
pub fn list(root: &Path, path: &Path) -> Result<Vec<Snapshot>> {
    let target = target(path)?;
    let mut snapshots = read_index(root, &target)?;
    snapshots.reverse();
    Ok(snapshots)
}

fn read_blob(root: &Path, hash: &str) -> Result<Vec<u8>> {
    let path = blobs_dir(root).join(hash);
    fs::read(&path).with_context(|| format!("reading blob {}", path.display()))
}

fn read_blob_text(root: &Path, hash: &str) -> Result<String> {
    Ok(String::from_utf8_lossy(&read_blob(root, hash)?).into_owned())
}

fn current_contents(target: &Target) -> Result<Vec<(String, String)>> {
    if !target.bundle {
        let text = fs::read_to_string(&target.path)
            .with_context(|| format!("reading {}", target.path.display()))?;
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
        out.push((relative, fs::read_to_string(entry.path())?));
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
pub fn diff(root: &Path, path: &Path, from: Option<u32>, to: Option<u32>) -> Result<String> {
    let target = target(path)?;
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
    version: u32,
    cfg: &HistoryCfg,
    trash: &Path,
) -> Result<Snapshot> {
    let target = target(path)?;
    let snapshots = read_index(root, &target)?;
    let record = snapshots
        .iter()
        .find(|snapshot| snapshot.version == version)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("version {version} not found"))?;

    if target.bundle {
        if target.path.exists() {
            let _ = snapshot(root, &target.path.join("SKILL.md"), "before restore", cfg);
            asset::trash_path(&target.path, trash).map_err(anyhow::Error::msg)?;
        }
        let parent = target
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("skill directory has no parent"))?;
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        let temporary = tempfile::Builder::new()
            .prefix(".arsenal-restore-")
            .tempdir_in(parent)?;
        for file in &record.files {
            let destination = temporary.path().join(&file.path);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = read_blob(root, &file.hash)?;
            write_bytes_atomic(&destination, &bytes)?;
            set_mode(&destination, file.mode)?;
        }
        fs::rename(temporary.path(), &target.path)
            .with_context(|| format!("moving restored snapshot into {}", target.path.display()))?;
    } else {
        if target.path.exists() {
            let _ = snapshot(root, &target.path, "before restore", cfg);
        }
        let file = record
            .files
            .first()
            .ok_or_else(|| anyhow::anyhow!("snapshot contains no files"))?;
        let bytes = read_blob(root, &file.hash)?;
        write_bytes_atomic(&target.path, &bytes)?;
        set_mode(&target.path, file.mode)?;
    }
    Ok(record)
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

/// Record a snapshot before an asset write. Failures are reported but never
/// block the write itself.
pub fn snapshot_before_write(
    root: &Path,
    path: &Path,
    summary: &str,
    cfg: &HistoryCfg,
) -> Option<String> {
    if !cfg.enabled {
        return None;
    }
    match snapshot(root, path, summary, cfg) {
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
        let first = snapshot(root.path(), &path, "create", &cfg)
            .unwrap()
            .unwrap();
        assert_eq!(first.version, 1);
        assert_eq!(first.files.len(), 2);
        assert!(
            snapshot(root.path(), &path, "noop", &cfg)
                .unwrap()
                .is_none()
        );

        fs::write(
            path.parent().unwrap().join("SKILL.md"),
            "---\nname: demo\n---\n\ntwo\n",
        )
        .unwrap();
        let second = snapshot(root.path(), &path, "edit", &cfg).unwrap().unwrap();
        assert_eq!(second.version, 2);

        let versions = list(root.path(), &path).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2);
    }

    #[test]
    fn diff_and_restore_round_trip() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg::default();
        snapshot(root.path(), &path, "create", &cfg).unwrap();
        fs::write(
            path.parent().unwrap().join("SKILL.md"),
            "---\nname: demo\n---\n\ntwo\n",
        )
        .unwrap();

        let diff = diff(root.path(), &path, None, None).unwrap();
        assert!(diff.contains("-one"));
        assert!(diff.contains("+two"));

        let restored = restore(root.path(), &path, 1, &cfg, &root.path().join("trash")).unwrap();
        assert_eq!(restored.version, 1);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("one"));
    }

    #[test]
    fn skill_directories_and_skill_md_share_history() {
        let (root, _work, path) = setup();
        let cfg = HistoryCfg::default();
        let directory = path.parent().unwrap();
        snapshot(root.path(), directory, "import", &cfg)
            .unwrap()
            .unwrap();
        let versions = list(root.path(), &path).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].summary, "import");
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
            snapshot(root.path(), &path, value, &cfg).unwrap();
        }
        let versions = list(root.path(), &path).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 3);
    }
}
