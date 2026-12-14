//! Duplicate detection and asset synchronization across source roots.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::asset::{self, Asset, Kind};
use crate::config::{HistoryCfg, LintCfg, Source};
use crate::history;
use crate::lint;
use crate::transfer::Conflict;

#[derive(Clone, Debug, Serialize)]
pub struct DuplicateAsset {
    pub kind: &'static str,
    pub name: String,
    pub path: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DuplicateGroup {
    pub kind: &'static str,
    pub hash: String,
    pub assets: Vec<DuplicateAsset>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncTarget {
    pub kind: &'static str,
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncItem {
    pub target: SyncTarget,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub conflict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncReport {
    pub kind: &'static str,
    pub name: String,
    pub source_path: String,
    pub dry_run: bool,
    pub items: Vec<SyncItem>,
    pub synced: usize,
    pub skipped: usize,
    pub failed: usize,
    pub planned: usize,
}

fn is_junk(name: &str) -> bool {
    matches!(
        name,
        "node_modules" | "target" | "vendor" | "dist" | "build" | ".git"
    )
}

fn write_len_string(hasher: &mut Sha256, value: &str) {
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn file_mode(metadata: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

fn skill_bundle_dir(asset: &Asset) -> Result<PathBuf> {
    let parent = asset
        .path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent directory"))?;
    Ok(parent.to_path_buf())
}

fn hash_skill_bundle(asset: &Asset) -> Result<String> {
    let directory = skill_bundle_dir(asset)?;
    if fs::symlink_metadata(&directory)
        .with_context(|| format!("reading {}", directory.display()))?
        .file_type()
        .is_symlink()
    {
        bail!(
            "{} is a symbolic link; refusing to hash it",
            directory.display()
        );
    }

    let mut entries = Vec::new();
    for entry in WalkDir::new(&directory)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            let hidden = entry.depth() > 0 && name.starts_with('.');
            !hidden && !is_junk(&name)
        })
    {
        let entry = entry.with_context(|| format!("walking {}", directory.display()))?;
        if entry.file_type().is_symlink() {
            bail!(
                "{} is a symbolic link; refusing to hash it",
                entry.path().display()
            );
        }
        entries.push(entry);
    }
    entries.sort_by(|left, right| {
        let left = left
            .path()
            .strip_prefix(&directory)
            .unwrap_or_else(|_| left.path());
        let right = right
            .path()
            .strip_prefix(&directory)
            .unwrap_or_else(|_| right.path());
        left.cmp(right)
    });

    let mut hasher = Sha256::new();
    hasher.update(b"bundle-v1\0");
    for entry in entries {
        let relative = entry
            .path()
            .strip_prefix(&directory)
            .with_context(|| format!("hashing {}", entry.path().display()))?;
        let relative = relative.to_string_lossy().replace('\\', "/");
        let metadata = entry
            .metadata()
            .with_context(|| format!("reading metadata for {}", entry.path().display()))?;
        write_len_string(&mut hasher, &relative);
        if entry.file_type().is_dir() {
            hasher.update(*b"d");
            hasher.update(file_mode(&metadata).to_le_bytes());
        } else if entry.file_type().is_file() {
            hasher.update(*b"f");
            hasher.update(file_mode(&metadata).to_le_bytes());
            let bytes = fs::read(entry.path())
                .with_context(|| format!("reading {}", entry.path().display()))?;
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        } else {
            bail!("{} has an unsupported file type", entry.path().display());
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn hash_flat(asset: &Asset) -> Result<String> {
    let bytes =
        fs::read(&asset.path).with_context(|| format!("reading {}", asset.path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(b"file-v1\0");
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}

fn asset_hash(asset: &Asset) -> Result<String> {
    if asset.kind == Kind::Skill && asset.is_bundle() {
        hash_skill_bundle(asset)
    } else {
        if fs::symlink_metadata(&asset.path)
            .with_context(|| format!("reading {}", asset.path.display()))?
            .file_type()
            .is_symlink()
        {
            bail!(
                "{} is a symbolic link; refusing to hash it",
                asset.path.display()
            );
        }
        hash_flat(asset)
    }
}

/// Find groups of assets with identical contents within the same kind. Skill
/// bundles are hashed over their whole directory; flat assets by file bytes.
pub fn find_duplicates(assets: &[Asset], kind: Option<Kind>) -> Result<Vec<DuplicateGroup>> {
    let mut groups: BTreeMap<(usize, String), Vec<DuplicateAsset>> = BTreeMap::new();
    for asset in assets {
        if kind.is_some_and(|wanted| wanted != asset.kind) {
            continue;
        }
        let hash = asset_hash(asset)?;
        groups
            .entry((asset.kind.index(), hash))
            .or_default()
            .push(DuplicateAsset {
                kind: asset.kind.as_str(),
                name: asset.name.clone(),
                path: asset.path.display().to_string(),
                source: asset.source.clone(),
            });
    }
    let mut out = Vec::new();
    for ((_, hash), mut items) in groups {
        if items.len() < 2 {
            continue;
        }
        items.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.name.cmp(&right.name))
                .then_with(|| left.source.cmp(&right.source))
        });
        out.push(DuplicateGroup {
            kind: items[0].kind,
            hash,
            assets: items,
        });
    }
    out.sort_by(|left, right| {
        let left_kind = Kind::parse_loose(left.kind).map_or(usize::MAX, Kind::index);
        let right_kind = Kind::parse_loose(right.kind).map_or(usize::MAX, Kind::index);
        left_kind
            .cmp(&right_kind)
            .then_with(|| left.hash.cmp(&right.hash))
            .then_with(|| left.assets[0].path.cmp(&right.assets[0].path))
    });
    Ok(out)
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn reject_symlink(path: &Path, label: &str) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        bail!("{label} {} is a symbolic link", path.display());
    }
    Ok(())
}

fn same_canonical_path(source: &Path, destination: &Path) -> bool {
    if !path_exists(destination) {
        return false;
    }
    let Ok(source) = fs::canonicalize(source) else {
        return false;
    };
    let Ok(destination) = fs::canonicalize(destination) else {
        return false;
    };
    source == destination
}

fn unique_skill_destination(root: &Path, name: &str) -> PathBuf {
    let base = root.join(name);
    if !path_exists(&base) {
        return base;
    }
    for suffix in 2..10_000 {
        let candidate = root.join(format!("{name}-{suffix}"));
        if !path_exists(&candidate) {
            return candidate;
        }
    }
    root.join(format!("{name}-{}", 10_000))
}

fn unique_flat_destination(root: &Path, file_name: &str) -> PathBuf {
    let base = root.join(file_name);
    if !path_exists(&base) {
        return base;
    }
    let file = Path::new(file_name);
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    let extension = file
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    for suffix in 2..10_000 {
        let candidate = root.join(format!("{stem}-{suffix}{extension}"));
        if !path_exists(&candidate) {
            return candidate;
        }
    }
    root.join(format!("{stem}-10000{extension}"))
}

fn conflict_name(conflict: Conflict) -> &'static str {
    match conflict {
        Conflict::Skip => "skip",
        Conflict::Overwrite => "overwrite",
        Conflict::Rename => "rename",
    }
}

fn restore_trashed(previous: &Path, destination: &Path, bundle: bool) -> Result<()> {
    match fs::rename(previous, destination) {
        Ok(()) => Ok(()),
        Err(_) if bundle => {
            asset::copy_tree(previous, destination).map_err(anyhow::Error::msg)?;
            fs::remove_dir_all(previous).with_context(|| format!("removing {}", previous.display()))
        }
        Err(_) => {
            fs::copy(previous, destination)
                .with_context(|| format!("restoring {}", destination.display()))?;
            fs::remove_file(previous).with_context(|| format!("removing {}", previous.display()))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install_skill(
    source_dir: &Path,
    destination: &Path,
    existed: bool,
    history_root: &Path,
    history_cfg: &HistoryCfg,
    data_dir: &Path,
) -> Result<(Option<String>, Option<String>)> {
    let root = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!("skill destination has no parent"))?;
    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".arsenal-sync-")
        .tempdir_in(root)
        .with_context(|| format!("creating staging directory in {}", root.display()))?;
    asset::copy_tree(source_dir, staging.path())
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("staging {}", source_dir.display()))?;

    let mut snapshot = None;
    let mut trashed = None;
    if existed {
        snapshot = history::snapshot_before_write(
            history_root,
            destination,
            true,
            "before sync overwrite",
            history_cfg,
        );
        let previous = asset::trash_path(destination, data_dir)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("trashing {}", destination.display()))?;
        trashed = Some(previous.display().to_string());
        let previous_path = previous.clone();
        if let Err(error) = fs::rename(staging.path(), destination) {
            let restore = restore_trashed(&previous_path, destination, true);
            if let Err(restore_error) = restore {
                return Err(error).with_context(|| {
                    format!(
                        "installing {} (also failed to restore previous copy: {restore_error:#})",
                        destination.display()
                    )
                });
            }
            return Err(error).with_context(|| format!("installing {}", destination.display()));
        }
    } else {
        fs::rename(staging.path(), destination)
            .with_context(|| format!("installing {}", destination.display()))?;
    }
    Ok((snapshot, trashed))
}

#[allow(clippy::too_many_arguments)]
fn install_flat(
    source: &Path,
    destination: &Path,
    existed: bool,
    history_root: &Path,
    history_cfg: &HistoryCfg,
    data_dir: &Path,
) -> Result<(Option<String>, Option<String>)> {
    let root = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let temporary = tempfile::NamedTempFile::new_in(root)
        .with_context(|| format!("creating staging file in {}", root.display()))?;
    fs::copy(source, temporary.path()).with_context(|| {
        format!(
            "staging {} into {}",
            source.display(),
            temporary.path().display()
        )
    })?;

    let mut snapshot = None;
    let mut trashed = None;
    if existed {
        snapshot = history::snapshot_before_write(
            history_root,
            destination,
            false,
            "before sync overwrite",
            history_cfg,
        );
        let previous = asset::trash_path(destination, data_dir)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("trashing {}", destination.display()))?;
        trashed = Some(previous.display().to_string());
        let previous_path = previous.clone();
        match temporary.persist(destination) {
            Ok(_) => {}
            Err(error) => {
                let restore = restore_trashed(&previous_path, destination, false);
                if let Err(restore_error) = restore {
                    return Err(error.error).with_context(|| {
                        format!(
                            "installing {} (also failed to restore previous copy: {restore_error:#})",
                            destination.display()
                        )
                    });
                }
                return Err(error.error)
                    .with_context(|| format!("installing {}", destination.display()));
            }
        }
    } else {
        temporary
            .persist(destination)
            .map_err(|error| error.error)
            .with_context(|| format!("installing {}", destination.display()))?;
    }
    Ok((snapshot, trashed))
}

/// Synchronize one asset into each target root, applying the conflict policy.
#[allow(clippy::too_many_arguments)]
pub fn sync_asset(
    asset: &Asset,
    targets: &[Source],
    conflict: Conflict,
    dry_run: bool,
    lint_cfg: &LintCfg,
    history_cfg: &HistoryCfg,
    history_root: &Path,
    data_dir: &Path,
) -> Result<SyncReport> {
    let report = lint::lint(asset, lint_cfg);
    if !report.valid() {
        let messages: Vec<String> = report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == lint::Severity::Error)
            .map(|diagnostic| format!("{}: {}", diagnostic.field, diagnostic.message))
            .collect();
        bail!("asset `{}` fails lint: {}", asset.name, messages.join("; "));
    }

    let is_skill = asset.kind == Kind::Skill;
    reject_symlink(&asset.path, "source")?;
    let skill_is_bundle = is_skill && asset.is_bundle();
    let skill_dir_name = if skill_is_bundle {
        asset
            .path
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| asset::slugify(&asset.name))
    } else {
        let slug = asset::slugify(&asset.name);
        if slug.is_empty() {
            "skill".into()
        } else {
            slug
        }
    };
    if skill_is_bundle {
        let source_dir = skill_bundle_dir(asset)?;
        reject_symlink(&source_dir, "source")?;
    }
    let flat_file_name = asset
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| anyhow::anyhow!("asset path {} has no file name", asset.path.display()))?;

    let mut items = Vec::new();
    let mut synced = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut planned = 0usize;

    for target in targets {
        let target_info = SyncTarget {
            kind: target.kind.as_str(),
            root: target.path.clone(),
            label: target.label.clone(),
        };
        if target.kind != asset.kind {
            skipped += 1;
            items.push(SyncItem {
                target: target_info,
                action: "skipped".into(),
                path: None,
                conflict: "kind-mismatch".into(),
                snapshot: None,
                trashed: None,
                error: None,
            });
            continue;
        }
        let root = target.resolved();
        let base_destination = if is_skill {
            root.join(&skill_dir_name)
        } else {
            root.join(&flat_file_name)
        };
        let report_path = if is_skill {
            base_destination.join("SKILL.md")
        } else {
            base_destination.clone()
        };

        if same_canonical_path(&asset.path, &report_path) {
            skipped += 1;
            items.push(SyncItem {
                target: target_info,
                action: "skipped".into(),
                path: Some(report_path.display().to_string()),
                conflict: "same-path".into(),
                snapshot: None,
                trashed: None,
                error: None,
            });
            continue;
        }

        let existed_at_base = path_exists(&base_destination);
        let mut destination = base_destination.clone();
        if existed_at_base {
            match conflict {
                Conflict::Skip => {
                    skipped += 1;
                    items.push(SyncItem {
                        target: target_info,
                        action: "skipped".into(),
                        path: Some(report_path.display().to_string()),
                        conflict: conflict_name(conflict).into(),
                        snapshot: None,
                        trashed: None,
                        error: None,
                    });
                    continue;
                }
                Conflict::Overwrite => {}
                Conflict::Rename => {
                    destination = if is_skill {
                        unique_skill_destination(&root, &skill_dir_name)
                    } else {
                        unique_flat_destination(&root, &flat_file_name)
                    };
                }
            }
        }
        let destination_path = if is_skill {
            destination.join("SKILL.md")
        } else {
            destination.clone()
        };

        if let Err(error) = reject_symlink(&destination_path, "destination")
            .and_then(|()| reject_symlink(&destination, "destination"))
        {
            failed += 1;
            items.push(SyncItem {
                target: target_info,
                action: "failed".into(),
                path: Some(destination_path.display().to_string()),
                conflict: conflict_name(conflict).into(),
                snapshot: None,
                trashed: None,
                error: Some(format!("{error:#}")),
            });
            continue;
        }

        let existed = path_exists(&destination);
        let applied_conflict = if destination != base_destination {
            "rename"
        } else if existed {
            conflict_name(conflict)
        } else {
            "none"
        };
        let action = if conflict == Conflict::Overwrite && existed {
            "overwritten"
        } else if destination != base_destination {
            "renamed"
        } else {
            "synced"
        };
        planned += 1;

        if dry_run {
            items.push(SyncItem {
                target: target_info,
                action: "dry-run".into(),
                path: Some(destination_path.display().to_string()),
                conflict: applied_conflict.into(),
                snapshot: None,
                trashed: None,
                error: None,
            });
            continue;
        }

        let mut flat_staging = None;
        let result = if is_skill {
            let source_dir = if skill_is_bundle {
                skill_bundle_dir(asset)?
            } else {
                // A flat skill is installed as a single-file bundle.
                let staging = tempfile::Builder::new()
                    .prefix(".arsenal-sync-src-")
                    .tempdir()
                    .context("creating staging directory for flat skill")?;
                fs::copy(&asset.path, staging.path().join("SKILL.md"))
                    .with_context(|| format!("staging {}", asset.path.display()))?;
                let path = staging.path().to_path_buf();
                flat_staging = Some(staging);
                path
            };
            install_skill(
                &source_dir,
                &destination,
                existed,
                history_root,
                history_cfg,
                data_dir,
            )
        } else {
            install_flat(
                &asset.path,
                &destination,
                existed,
                history_root,
                history_cfg,
                data_dir,
            )
        };
        drop(flat_staging);

        match result {
            Ok((snapshot, trashed)) => {
                synced += 1;
                items.push(SyncItem {
                    target: target_info,
                    action: action.into(),
                    path: Some(destination_path.display().to_string()),
                    conflict: applied_conflict.into(),
                    snapshot,
                    trashed,
                    error: None,
                });
            }
            Err(error) => {
                failed += 1;
                items.push(SyncItem {
                    target: target_info,
                    action: "failed".into(),
                    path: Some(destination_path.display().to_string()),
                    conflict: applied_conflict.into(),
                    snapshot: None,
                    trashed: None,
                    error: Some(format!("{error:#}")),
                });
            }
        }
    }

    Ok(SyncReport {
        kind: asset.kind.as_str(),
        name: asset.name.clone(),
        source_path: asset.path.display().to_string(),
        dry_run,
        items,
        synced,
        skipped,
        failed,
        planned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SKILL_BODY: &str = "---\nname: demo\ndescription: Use when testing sync behavior\n---\n\n# Demo\n\nA sufficiently detailed body for lint validation.\n";

    fn write_skill(root: &Path, dir: &str, body: &str, reference: &str) -> PathBuf {
        let skill = root.join(dir);
        fs::create_dir_all(skill.join("references")).unwrap();
        fs::write(skill.join("SKILL.md"), body).unwrap();
        fs::write(skill.join("references/guide.md"), reference).unwrap();
        skill.join("SKILL.md")
    }

    fn load(path: &Path, kind: Kind, source: &str) -> Asset {
        let mut asset = Asset::load(path, kind, source).unwrap();
        // Ensure lint passes for test fixtures even when adjusted by callers.
        if asset.kind == Kind::Skill && !asset.fields.contains_key("name") {
            asset.fields.insert("name".into(), "demo".into());
        }
        asset
    }

    #[test]
    fn duplicates_cover_whole_skill_bundle_and_flat_files() {
        let work = tempfile::tempdir().unwrap();
        let a = write_skill(work.path(), "one", SKILL_BODY, "same reference");
        let b = write_skill(work.path(), "two", SKILL_BODY, "same reference");
        let c = write_skill(work.path(), "three", SKILL_BODY, "different reference");
        let flat_a = work.path().join("alpha.md");
        let flat_b = work.path().join("beta.md");
        fs::write(&flat_a, "# Same\n\nidentical flat content\n").unwrap();
        fs::write(&flat_b, "# Same\n\nidentical flat content\n").unwrap();

        let assets = vec![
            load(&a, Kind::Skill, "root-a"),
            load(&b, Kind::Skill, "root-b"),
            load(&c, Kind::Skill, "root-c"),
            load(&flat_a, Kind::Command, "root-a"),
            load(&flat_b, Kind::Command, "root-b"),
        ];
        let groups = find_duplicates(&assets, None).unwrap();
        assert_eq!(groups.len(), 2);
        let skill_group = groups.iter().find(|group| group.kind == "skill").unwrap();
        assert_eq!(skill_group.assets.len(), 2);
        assert!(
            skill_group
                .assets
                .iter()
                .all(|item| !item.path.contains("three"))
        );
        let flat_group = groups.iter().find(|group| group.kind == "command").unwrap();
        assert_eq!(flat_group.assets.len(), 2);

        // Changing a non-SKILL.md file breaks the bundle duplicate match.
        let changed = write_skill(work.path(), "changed", SKILL_BODY, "changed reference");
        let assets = vec![
            load(&a, Kind::Skill, "root-a"),
            load(&changed, Kind::Skill, "root-b"),
        ];
        assert!(
            find_duplicates(&assets, Some(Kind::Skill))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn sync_copies_skill_bundle_with_references() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        let target_root = work.path().join("target");
        let path = write_skill(&source_root, "demo", SKILL_BODY, "reference body");
        let asset = load(&path, Kind::Skill, &source_root.to_string_lossy());
        let targets = vec![Source::new(Kind::Skill, target_root.to_string_lossy())];
        let report = sync_asset(
            &asset,
            &targets,
            Conflict::Skip,
            false,
            &LintCfg::default(),
            &HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("data"),
        )
        .unwrap();
        assert_eq!(report.synced, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.items[0].action, "synced");
        assert_eq!(
            fs::read_to_string(target_root.join("demo/SKILL.md")).unwrap(),
            SKILL_BODY
        );
        assert_eq!(
            fs::read_to_string(target_root.join("demo/references/guide.md")).unwrap(),
            "reference body"
        );
    }

    #[test]
    fn sync_skips_same_canonical_path() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        let path = write_skill(&source_root, "demo", SKILL_BODY, "reference body");
        let asset = load(&path, Kind::Skill, &source_root.to_string_lossy());
        let targets = vec![Source::new(Kind::Skill, source_root.to_string_lossy())];
        let report = sync_asset(
            &asset,
            &targets,
            Conflict::Overwrite,
            false,
            &LintCfg::default(),
            &HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("data"),
        )
        .unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(report.synced, 0);
        assert_eq!(report.items[0].action, "skipped");
        assert_eq!(report.items[0].conflict, "same-path");
    }

    #[test]
    fn sync_overwrite_snapshots_and_trashes_existing() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        let target_root = work.path().join("target");
        let path = write_skill(&source_root, "demo", SKILL_BODY, "new reference");
        let asset = load(&path, Kind::Skill, &source_root.to_string_lossy());

        let old = target_root.join("demo");
        fs::create_dir_all(old.join("references")).unwrap();
        let old_skill = SKILL_BODY.replace("testing sync behavior", "old behavior");
        fs::write(old.join("SKILL.md"), &old_skill).unwrap();
        fs::write(old.join("references/guide.md"), "old reference").unwrap();

        let history_root = work.path().join("history");
        let data_root = work.path().join("data");
        let targets = vec![Source::new(Kind::Skill, target_root.to_string_lossy())];
        let history_cfg = HistoryCfg::default();
        let report = sync_asset(
            &asset,
            &targets,
            Conflict::Overwrite,
            false,
            &LintCfg::default(),
            &history_cfg,
            &history_root,
            &data_root,
        )
        .unwrap();
        assert_eq!(report.synced, 1);
        assert_eq!(report.items[0].action, "overwritten");
        assert_eq!(report.items[0].conflict, "overwrite");
        assert!(report.items[0].snapshot.is_some());
        assert!(report.items[0].trashed.is_some());
        assert_eq!(
            fs::read_to_string(old.join("SKILL.md")).unwrap(),
            SKILL_BODY
        );
        assert_eq!(
            fs::read_to_string(old.join("references/guide.md")).unwrap(),
            "new reference"
        );
        let trashed = PathBuf::from(report.items[0].trashed.as_ref().unwrap());
        assert!(trashed.join("SKILL.md").is_file());
        let snapshots = history::list(&history_root, &old, true).unwrap();
        assert!(!snapshots.is_empty());
    }

    #[test]
    fn sync_rename_picks_next_suffix() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        let target_root = work.path().join("target");
        let path = write_skill(&source_root, "demo", SKILL_BODY, "source reference");
        let asset = load(&path, Kind::Skill, &source_root.to_string_lossy());
        fs::create_dir_all(target_root.join("demo")).unwrap();
        fs::write(target_root.join("demo/SKILL.md"), "existing").unwrap();
        fs::create_dir_all(target_root.join("demo-2")).unwrap();

        let report = sync_asset(
            &asset,
            &[Source::new(Kind::Skill, target_root.to_string_lossy())],
            Conflict::Rename,
            false,
            &LintCfg::default(),
            &HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("data"),
        )
        .unwrap();
        assert_eq!(report.synced, 1);
        assert_eq!(report.items[0].action, "renamed");
        assert_eq!(report.items[0].conflict, "rename");
        assert!(report.items[0].path.as_ref().unwrap().contains("demo-3"));
        assert!(target_root.join("demo-3/SKILL.md").is_file());
        assert_eq!(
            fs::read_to_string(target_root.join("demo-3/references/guide.md")).unwrap(),
            "source reference"
        );
        assert_eq!(
            fs::read_to_string(target_root.join("demo/SKILL.md")).unwrap(),
            "existing"
        );
    }

    #[test]
    fn sync_dry_run_writes_nothing() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        let target_root = work.path().join("does-not-exist");
        let path = write_skill(&source_root, "demo", SKILL_BODY, "reference");
        let asset = load(&path, Kind::Skill, &source_root.to_string_lossy());
        let history_root = work.path().join("history");
        let data_root = work.path().join("data");
        let report = sync_asset(
            &asset,
            &[Source::new(Kind::Skill, target_root.to_string_lossy())],
            Conflict::Skip,
            true,
            &LintCfg::default(),
            &HistoryCfg::default(),
            &history_root,
            &data_root,
        )
        .unwrap();
        assert!(report.dry_run);
        assert_eq!(report.synced, 0);
        assert_eq!(report.planned, 1);
        assert_eq!(report.items[0].action, "dry-run");
        assert!(!target_root.exists());
        assert!(!history_root.exists());
        assert!(!data_root.exists());
    }

    #[test]
    fn sync_flat_asset_and_rename_preserves_extension() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        let target_root = work.path().join("target");
        fs::create_dir_all(&source_root).unwrap();
        let path = source_root.join("note.md");
        fs::write(
            &path,
            "---\nname: note\ndescription: A flat command asset\n---\n\n# Note\n\nBody.\n",
        )
        .unwrap();
        let asset = load(&path, Kind::Command, &source_root.to_string_lossy());
        fs::create_dir_all(&target_root).unwrap();
        fs::write(target_root.join("note.md"), "existing").unwrap();
        fs::write(target_root.join("note-2.md"), "existing two").unwrap();
        let report = sync_asset(
            &asset,
            &[Source::new(Kind::Command, target_root.to_string_lossy())],
            Conflict::Rename,
            false,
            &LintCfg::default(),
            &HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("data"),
        )
        .unwrap();
        assert_eq!(report.synced, 1);
        assert!(target_root.join("note-3.md").is_file());
    }

    #[test]
    fn duplicate_hash_includes_modes() {
        let work = tempfile::tempdir().unwrap();
        let a = work.path().join("a");
        let b = work.path().join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let fa = a.join("SKILL.md");
        let fb = b.join("SKILL.md");
        fs::write(&fa, SKILL_BODY).unwrap();
        fs::write(&fb, SKILL_BODY).unwrap();
        fs::set_permissions(&fa, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&fb, fs::Permissions::from_mode(0o644)).unwrap();
        let assets = vec![
            Asset::load(&fa, Kind::Skill, "a").unwrap(),
            Asset::load(&fb, Kind::Skill, "b").unwrap(),
        ];
        assert!(find_duplicates(&assets, None).unwrap().is_empty());
    }
}
