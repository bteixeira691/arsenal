//! Zip/directory export and import for assets.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::asset::{self, Asset, Kind};
use crate::config::{LintCfg, Source};
use crate::history;
use crate::lint::{self, Diagnostic};

const MAX_ZIP_ENTRIES: usize = 20_000;
const MAX_ZIP_FILE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: u64 = 500 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Zip,
    Dir,
}

impl Format {
    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "zip" => Some(Format::Zip),
            "dir" | "directory" | "folder" => Some(Format::Dir),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conflict {
    Skip,
    Overwrite,
    Rename,
}

impl Conflict {
    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "skip" => Some(Conflict::Skip),
            "overwrite" | "replace" => Some(Conflict::Overwrite),
            "rename" | "suffix" => Some(Conflict::Rename),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Imported {
    pub kind: &'static str,
    pub name: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub action: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportReport {
    pub imported: Vec<Imported>,
    pub skipped: usize,
    pub failed: usize,
    pub dry_run: bool,
}

fn slug_for(asset: &Asset) -> String {
    let slug = asset::slugify(&asset.name);
    if !slug.is_empty() {
        return slug;
    }
    match asset.kind {
        Kind::Skill => asset
            .path
            .parent()
            .and_then(Path::file_name)
            .map(|name| asset::slugify(&name.to_string_lossy()))
            .filter(|slug| !slug.is_empty())
            .unwrap_or_else(|| "asset".into()),
        _ => asset
            .path
            .file_stem()
            .map(|name| asset::slugify(&name.to_string_lossy()))
            .filter(|slug| !slug.is_empty())
            .unwrap_or_else(|| "asset".into()),
    }
}

fn is_skill_bundle(asset: &Asset) -> bool {
    asset.kind == Kind::Skill
        && asset
            .path
            .file_name()
            .is_some_and(|name| name == "SKILL.md")
        && asset.path.parent().is_some()
}

fn bundle_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in WalkDir::new(directory)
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
        })
    {
        let entry = entry?;
        if entry.file_type().is_file() {
            files.push(entry.path().to_path_buf());
        }
    }
    files.sort();
    Ok(files)
}

fn clean_join(root: &Path, relative: &Path) -> Option<PathBuf> {
    if relative.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(root.join(clean))
    }
}

fn normalized_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    if let Ok(canonical) = fs::canonicalize(&normalized) {
        return canonical;
    }
    let mut existing = normalized.as_path();
    let mut suffix: Vec<&std::ffi::OsStr> = Vec::new();
    while let Some(parent) = existing.parent() {
        if let Some(name) = existing.file_name() {
            suffix.push(name);
        }
        existing = parent;
        if let Ok(mut canonical) = fs::canonicalize(existing) {
            for part in suffix.iter().rev() {
                canonical.push(part);
            }
            return canonical;
        }
    }
    normalized
}

fn ensure_export_destination_safe(asset: &Asset, destination: &Path) -> Result<()> {
    let source = if asset.kind == Kind::Skill && is_skill_bundle(asset) {
        asset
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent directory"))?
    } else {
        asset.path.as_path()
    };
    let source_abs = normalized_path(source);
    let destination_abs = normalized_path(destination);
    if destination_abs == source_abs
        || destination_abs.starts_with(&source_abs)
        || source_abs.starts_with(&destination_abs)
    {
        bail!(
            "refusing to export {} over its own source {}",
            destination.display(),
            source.display()
        );
    }
    Ok(())
}

fn restore_trashed(previous: &Path, destination: &Path) -> io::Result<()> {
    match fs::rename(previous, destination) {
        Ok(()) => Ok(()),
        Err(_) => {
            if previous.is_dir() {
                asset::copy_tree(previous, destination)
                    .map(|_| ())
                    .map_err(io::Error::other)?;
                fs::remove_dir_all(previous)
            } else {
                fs::copy(previous, destination)?;
                fs::remove_file(previous)
            }
        }
    }
}

fn commit_staged(staged: &Path, destination: &Path, force: bool, trash: &Path) -> Result<()> {
    let existed = fs::symlink_metadata(destination).is_ok();
    if existed && !force {
        bail!(
            "{} already exists; pass --force to replace it",
            destination.display()
        );
    }
    let previous = if existed {
        Some(
            asset::trash_path(destination, trash)
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("replacing {}", destination.display()))?,
        )
    } else {
        None
    };
    match fs::rename(staged, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            if let Some(previous) = previous {
                let _ = restore_trashed(&previous, destination);
            }
            Err(error).with_context(|| format!("installing {}", destination.display()))
        }
    }
}

/// Export one asset as a zip archive or a directory.
pub fn export_asset(
    asset: &Asset,
    dest: &Path,
    format: Format,
    force: bool,
    trash: &Path,
) -> Result<PathBuf> {
    let slug = slug_for(asset);
    let destination = match format {
        Format::Zip => {
            if dest.extension().is_some_and(|ext| ext == "zip") {
                dest.to_path_buf()
            } else {
                dest.join(format!("{slug}.zip"))
            }
        }
        Format::Dir => {
            if asset.kind == Kind::Skill {
                dest.join(&slug)
            } else if dest.extension().is_some_and(|ext| ext == "md") {
                dest.to_path_buf()
            } else {
                dest.join(format!("{slug}.md"))
            }
        }
    };
    ensure_export_destination_safe(asset, &destination)?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    if fs::symlink_metadata(&destination).is_ok() && !force {
        bail!(
            "{} already exists; pass --force to replace it",
            destination.display()
        );
    }

    match format {
        Format::Zip => export_zip(asset, &destination, &slug, force, trash)?,
        Format::Dir => export_dir(asset, &destination, force, trash)?,
    }
    Ok(destination)
}

fn export_dir(asset: &Asset, destination: &Path, force: bool, trash: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    if asset.kind == Kind::Skill {
        let staging = tempfile::Builder::new()
            .prefix(".arsenal-export-")
            .tempdir_in(parent)?;
        if is_skill_bundle(asset) {
            let source = asset
                .path
                .parent()
                .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent directory"))?;
            asset::copy_tree(source, staging.path()).map_err(anyhow::Error::msg)?;
        } else {
            fs::copy(&asset.path, staging.path().join("SKILL.md")).with_context(|| {
                format!(
                    "copying {} to {}",
                    asset.path.display(),
                    staging.path().display()
                )
            })?;
        }
        commit_staged(staging.path(), destination, force, trash)?;
        let _ = staging.keep();
    } else {
        let temporary = tempfile::NamedTempFile::new_in(parent)?;
        fs::copy(&asset.path, temporary.path()).with_context(|| {
            format!(
                "copying {} to {}",
                asset.path.display(),
                destination.display()
            )
        })?;
        commit_staged(temporary.path(), destination, force, trash)?;
        let _ = temporary.keep();
    }
    Ok(())
}

fn export_zip(
    asset: &Asset,
    destination: &Path,
    slug: &str,
    force: bool,
    trash: &Path,
) -> Result<()> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let temporary = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = ZipWriter::new(temporary.as_file());

        if is_skill_bundle(asset) {
            let source = asset
                .path
                .parent()
                .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent directory"))?;
            for path in bundle_files(source)? {
                let relative = path
                    .strip_prefix(source)
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                writer
                    .start_file(format!("{slug}/{relative}"), zip_options(&path))
                    .with_context(|| format!("adding {relative}"))?;
                let bytes = fs::read(&path)?;
                writer.write_all(&bytes)?;
            }
        } else if asset.kind == Kind::Skill {
            writer
                .start_file(format!("{slug}/SKILL.md"), zip_options(&asset.path))
                .with_context(|| format!("adding {slug}/SKILL.md"))?;
            writer.write_all(&fs::read(&asset.path)?)?;
        } else {
            writer
                .start_file(format!("{slug}.md"), zip_options(&asset.path))
                .with_context(|| format!("adding {slug}.md"))?;
            writer.write_all(&fs::read(&asset.path)?)?;
        }
        writer.finish().context("finalizing zip archive")?;
    }
    commit_staged(temporary.path(), destination, force, trash)?;
    let _ = temporary.keep();
    Ok(())
}

fn zip_options(path: &Path) -> SimpleFileOptions {
    let mut options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);
    #[cfg(unix)]
    if let Ok(metadata) = fs::metadata(path) {
        use std::os::unix::fs::PermissionsExt;
        options = options.unix_permissions(metadata.permissions().mode() & 0o777);
    }
    options
}

fn extract_zip(source: &Path, destination: &Path) -> Result<()> {
    extract_zip_with_limits(
        source,
        destination,
        MAX_ZIP_ENTRIES,
        MAX_ZIP_FILE_BYTES,
        MAX_ZIP_TOTAL_BYTES,
    )
}

fn extract_zip_with_limits(
    source: &Path,
    destination: &Path,
    max_entries: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<()> {
    let file = File::open(source).with_context(|| format!("opening {}", source.display()))?;
    let mut archive = ZipArchive::new(file).context("reading zip archive")?;
    if archive.len() > max_entries {
        bail!(
            "archive has {} entries; the limit is {max_entries}",
            archive.len()
        );
    }
    let mut declared_total = 0u64;
    let mut total = 0u64;
    let mut extracted = 0usize;
    let mut seen = HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        if entry.name().contains('\0') {
            bail!("archive entry contains a NUL byte");
        }
        let Some(relative) = entry.enclosed_name() else {
            bail!(
                "archive entry `{}` escapes the extraction root",
                entry.name()
            );
        };
        if !seen.insert(relative.clone()) {
            bail!("archive contains duplicate entry `{}`", entry.name());
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 == 0o120000
        {
            bail!("archive entry `{}` is a symbolic link", entry.name());
        }
        if entry.size() > max_file_bytes {
            bail!(
                "archive entry `{}` is {} bytes; the limit is {max_file_bytes}",
                entry.name(),
                entry.size()
            );
        }
        declared_total = declared_total.saturating_add(entry.size());
        if declared_total > max_total_bytes {
            bail!("archive expands beyond {max_total_bytes} bytes");
        }
        let target = clean_join(destination, &relative)
            .ok_or_else(|| anyhow::anyhow!("unsafe archive path `{}`", entry.name()))?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mode = entry.unix_mode();
        let mut output =
            File::create(&target).with_context(|| format!("creating {}", target.display()))?;
        let mut limited = std::io::Read::take(&mut entry, max_file_bytes.saturating_add(1));
        let written = io::copy(&mut limited, &mut output)
            .with_context(|| format!("extracting {}", entry.name()))?;
        if written > max_file_bytes {
            bail!(
                "archive entry `{}` expands beyond {max_file_bytes} bytes",
                entry.name()
            );
        }
        total = total.saturating_add(written);
        if total > max_total_bytes {
            bail!("archive expands beyond {max_total_bytes} bytes");
        }
        extracted += 1;
        drop(output);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    if extracted == 0 {
        bail!("archive contains no files");
    }
    Ok(())
}

fn collect_candidates(root: &Path, kind: Kind) -> Result<Vec<PathBuf>> {
    let mut candidates = Vec::new();
    if kind == Kind::Skill {
        if root.join("SKILL.md").is_file() {
            candidates.push(root.join("SKILL.md"));
            return Ok(candidates);
        }
        for entry in WalkDir::new(root)
            .min_depth(1)
            .max_depth(6)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                let name = entry.file_name().to_string_lossy();
                !(entry.depth() > 0 && name.starts_with('.'))
            })
        {
            let entry = entry?;
            if entry.file_type().is_dir() && entry.path().join("SKILL.md").is_file() {
                candidates.push(entry.path().join("SKILL.md"));
            }
        }
    } else {
        if root.is_file() {
            if kind == Kind::Skill || !asset::is_markdown_path(root) {
                bail!("{} is not a Markdown file", root.display());
            }
            candidates.push(root.to_path_buf());
        } else {
            for entry in WalkDir::new(root)
                .min_depth(1)
                .max_depth(3)
                .follow_links(false)
                .into_iter()
                .filter_entry(|entry| {
                    let name = entry.file_name().to_string_lossy();
                    !(entry.depth() > 0 && name.starts_with('.'))
                })
            {
                let entry = entry?;
                if entry.file_type().is_file() && asset::is_markdown_path(entry.path()) {
                    candidates.push(entry.path().to_path_buf());
                }
            }
        }
    }
    candidates.sort();
    Ok(candidates)
}

fn unique_destination(base: PathBuf, kind: Kind) -> PathBuf {
    if !base.exists() {
        return base;
    }
    let stem = if kind == Kind::Skill {
        base.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "asset".into())
    } else {
        base.file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "asset".into())
    };
    for suffix in 2..10_000 {
        let candidate = if kind == Kind::Skill {
            base.with_file_name(format!("{stem}-{suffix}"))
        } else {
            base.with_file_name(format!("{stem}-{suffix}.md"))
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    base
}

/// Import skills or flat assets from a directory, Markdown file, or zip.
#[allow(clippy::too_many_arguments)]
pub fn import_path(
    source: &Path,
    kind: Kind,
    dest: &Source,
    conflict: Conflict,
    dry_run: bool,
    allow_invalid: bool,
    lint_cfg: &LintCfg,
    history_cfg: &crate::config::HistoryCfg,
    history_root: &Path,
    trash: &Path,
) -> Result<ImportReport> {
    import_path_many(
        source,
        kind,
        std::slice::from_ref(dest),
        conflict,
        dry_run,
        allow_invalid,
        lint_cfg,
        history_cfg,
        history_root,
        trash,
    )
}

/// Import skills or flat assets from a directory, Markdown file, or zip into
/// multiple destination roots. The source is extracted, enumerated, loaded,
/// and linted once; conflicts and writes are applied per destination.
#[allow(clippy::too_many_arguments)]
pub fn import_path_many(
    source: &Path,
    kind: Kind,
    destinations: &[Source],
    conflict: Conflict,
    dry_run: bool,
    allow_invalid: bool,
    lint_cfg: &LintCfg,
    history_cfg: &crate::config::HistoryCfg,
    history_root: &Path,
    trash: &Path,
) -> Result<ImportReport> {
    if destinations.is_empty() {
        bail!("at least one destination is required");
    }
    let staging = tempfile::tempdir().context("creating import staging directory")?;
    let root = if source.is_dir() {
        source.to_path_buf()
    } else if source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        extract_zip(source, staging.path())?;
        staging.path().to_path_buf()
    } else if source.is_file() && asset::is_markdown_path(source) {
        let staged = if kind == Kind::Skill {
            staging.path().join("SKILL.md")
        } else {
            let file_name = source
                .file_name()
                .ok_or_else(|| anyhow::anyhow!("input has no file name"))?;
            staging.path().join(file_name)
        };
        fs::copy(source, staged)?;
        staging.path().to_path_buf()
    } else {
        bail!(
            "{} is not a directory, Markdown file, or zip",
            source.display()
        );
    };

    let candidates = collect_candidates(&root, kind)?;
    if candidates.is_empty() {
        bail!("no {} assets found at {}", kind.as_str(), source.display());
    }
    for candidate in &candidates {
        if fs::symlink_metadata(candidate).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            bail!(
                "{} is a symbolic link; refusing to import it",
                candidate.display()
            );
        }
    }

    let dest_roots: Vec<PathBuf> = destinations.iter().map(Source::resolved).collect();
    let mut report = ImportReport {
        imported: Vec::new(),
        skipped: 0,
        failed: 0,
        dry_run,
    };

    for candidate in candidates {
        let source_display = candidate.display().to_string();
        let asset = match Asset::load(&candidate, kind, "import") {
            Ok(asset) => asset,
            Err(error) => {
                report.failed += 1;
                report.imported.push(Imported {
                    kind: kind.as_str(),
                    name: candidate
                        .file_stem()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "asset".into()),
                    source: source_display,
                    path: None,
                    action: "failed".into(),
                    diagnostics: vec![Diagnostic {
                        severity: lint::Severity::Error,
                        field: "path".into(),
                        message: error,
                    }],
                });
                continue;
            }
        };
        let diagnostics = lint::lint(&asset, lint_cfg);
        if !allow_invalid && !diagnostics.valid() {
            report.failed += 1;
            report.imported.push(Imported {
                kind: kind.as_str(),
                name: asset.name.clone(),
                source: source_display,
                path: None,
                action: "invalid".into(),
                diagnostics: diagnostics.diagnostics,
            });
            continue;
        }

        let slug = slug_for(&asset);
        for dest_root in &dest_roots {
            let base = if kind == Kind::Skill {
                dest_root.join(&slug)
            } else {
                dest_root.join(format!("{slug}.md"))
            };
            let mut destination = base.clone();
            if destination.exists() {
                match conflict {
                    Conflict::Skip => {
                        report.skipped += 1;
                        report.imported.push(Imported {
                            kind: kind.as_str(),
                            name: asset.name.clone(),
                            source: source_display.clone(),
                            path: Some(destination.display().to_string()),
                            action: "skipped".into(),
                            diagnostics: diagnostics.diagnostics.clone(),
                        });
                        continue;
                    }
                    Conflict::Overwrite => {}
                    Conflict::Rename => {
                        destination = unique_destination(base.clone(), kind);
                    }
                }
            }

            let existed = destination.exists();
            let action = if existed {
                "overwritten"
            } else if destination != base {
                "renamed"
            } else {
                "imported"
            };
            if !dry_run
                && let Err(error) = install_candidate(
                    &candidate,
                    kind,
                    &destination,
                    existed,
                    dest_root,
                    history_root,
                    history_cfg,
                    trash,
                )
            {
                report.failed += 1;
                report.imported.push(Imported {
                    kind: kind.as_str(),
                    name: asset.name.clone(),
                    source: source_display.clone(),
                    path: None,
                    action: "failed".into(),
                    diagnostics: vec![Diagnostic {
                        severity: lint::Severity::Error,
                        field: "copy".into(),
                        message: format!("{error:#}"),
                    }],
                });
                continue;
            }
            report.imported.push(Imported {
                kind: kind.as_str(),
                name: asset.name.clone(),
                source: source_display.clone(),
                path: Some(destination.display().to_string()),
                action: if dry_run {
                    format!("would-{action}")
                } else {
                    action.into()
                },
                diagnostics: diagnostics.diagnostics.clone(),
            });
        }
    }

    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn install_candidate(
    candidate: &Path,
    kind: Kind,
    destination: &Path,
    existed: bool,
    dest_root: &Path,
    history_root: &Path,
    history_cfg: &crate::config::HistoryCfg,
    trash: &Path,
) -> Result<()> {
    fs::create_dir_all(dest_root).with_context(|| format!("creating {}", dest_root.display()))?;
    if kind == Kind::Skill {
        let source = candidate
            .parent()
            .ok_or_else(|| anyhow::anyhow!("SKILL.md has no parent"))?;
        let staging = tempfile::Builder::new()
            .prefix(".arsenal-import-")
            .tempdir_in(dest_root)?;
        asset::copy_tree(source, staging.path())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("staging {}", source.display()))?;
        let trashed = if existed {
            let _ = history::snapshot_before_write(
                history_root,
                destination,
                true,
                "before import overwrite",
                history_cfg,
            );
            Some(
                asset::trash_path(destination, trash)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("trashing {}", destination.display()))?,
            )
        } else {
            None
        };
        match fs::rename(staging.path(), destination) {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(previous) = trashed {
                    let _ = fs::rename(previous, destination);
                }
                Err(error).with_context(|| format!("installing {}", destination.display()))
            }
        }
    } else {
        let temporary = tempfile::NamedTempFile::new_in(dest_root)?;
        fs::copy(candidate, temporary.path())
            .with_context(|| format!("staging {}", candidate.display()))?;
        let trashed = if existed {
            let _ = history::snapshot_before_write(
                history_root,
                destination,
                false,
                "before import overwrite",
                history_cfg,
            );
            Some(
                asset::trash_path(destination, trash)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("trashing {}", destination.display()))?,
            )
        } else {
            None
        };
        match temporary.persist(destination) {
            Ok(_) => Ok(()),
            Err(error) => {
                if let Some(previous) = trashed {
                    let _ = fs::rename(previous, destination);
                }
                Err(error.error).with_context(|| format!("installing {}", destination.display()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_skill(root: &Path) -> PathBuf {
        let skill = root.join("demo");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: Use when testing\n---\n\n# Demo\n\nA sufficiently detailed body.",
        )
        .unwrap();
        fs::write(skill.join("scripts/run.sh"), "echo hi\n").unwrap();
        skill.join("SKILL.md")
    }

    fn asset(path: &Path) -> Asset {
        Asset::load(path, Kind::Skill, "test").unwrap()
    }

    #[test]
    fn zip_export_contains_bundle_and_is_safe_to_import() {
        let work = tempfile::tempdir().unwrap();
        let path = setup_skill(work.path());
        let asset = asset(&path);
        let out = work.path().join("out.zip");
        export_asset(&asset, &out, Format::Zip, false, &work.path().join("trash")).unwrap();
        assert!(out.is_file());

        let archive = File::open(&out).unwrap();
        let mut zip = ZipArchive::new(archive).unwrap();
        let names: Vec<String> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().to_string())
            .collect();
        assert!(names.contains(&"demo/SKILL.md".to_string()));
        assert!(names.contains(&"demo/scripts/run.sh".to_string()));
        let _ = &mut zip;
    }

    #[test]
    fn import_from_directory_validates_and_renames() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        fs::create_dir_all(&source_root).unwrap();
        setup_skill(&source_root);
        let dest = tempfile::tempdir().unwrap();
        let source = Source::new(Kind::Skill, dest.path().to_string_lossy());
        let cfg = LintCfg::default();
        let history = crate::config::HistoryCfg::default();
        let trash = work.path().join("trash");

        let report = import_path(
            &source_root,
            Kind::Skill,
            &source,
            Conflict::Skip,
            false,
            false,
            &cfg,
            &history,
            &work.path().join("history"),
            &trash,
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported.len(), 1);
        assert!(dest.path().join("demo/SKILL.md").is_file());

        let report = import_path(
            &source_root,
            Kind::Skill,
            &source,
            Conflict::Rename,
            false,
            false,
            &cfg,
            &history,
            &work.path().join("history"),
            &trash,
        )
        .unwrap();
        assert_eq!(report.imported[0].action, "renamed");
        assert!(dest.path().join("demo-2/SKILL.md").is_file());
    }

    #[test]
    fn rejects_zip_slip_and_symlinks() {
        let work = tempfile::tempdir().unwrap();
        let out = work.path().join("evil.zip");
        let file = File::create(&out).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("../escape.md", options).unwrap();
        writer.write_all(b"bad").unwrap();
        writer.finish().unwrap();
        let staging_parent = work.path().join("staging");
        fs::create_dir_all(&staging_parent).unwrap();
        let staging = staging_parent.join("root");
        fs::create_dir_all(&staging).unwrap();
        assert!(extract_zip(&out, &staging).is_err());
        assert!(!staging_parent.join("escape.md").exists());
        assert!(!staging.join("escape.md").exists());
    }

    #[test]
    fn rejects_zip_absolute_path_entry() {
        let work = tempfile::tempdir().unwrap();
        let out = work.path().join("absolute.zip");
        let escaped = work.path().join("escaped.md");
        let entry_name = escaped.to_string_lossy().replace('\\', "/");
        let file = File::create(&out).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file(entry_name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"bad").unwrap();
        writer.finish().unwrap();
        let staging = work.path().join("staging/root");
        fs::create_dir_all(&staging).unwrap();
        let error = extract_zip(&out, &staging).unwrap_err();
        assert!(error.to_string().contains("archive"), "{error}");
        assert!(!escaped.exists());
        assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_zip_symlink_entry() {
        let work = tempfile::tempdir().unwrap();
        let out = work.path().join("symlink.zip");
        let file = File::create(&out).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .add_symlink("link.md", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        writer.finish().unwrap();
        let staging = work.path().join("staging/root");
        fs::create_dir_all(&staging).unwrap();
        let error = extract_zip(&out, &staging).unwrap_err();
        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert!(fs::symlink_metadata(staging.join("link.md")).is_err());
    }

    #[test]
    fn zip_limits_count_each_entry_once() {
        let work = tempfile::tempdir().unwrap();
        let out = work.path().join("two.zip");
        let file = File::create(&out).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for name in ["a.txt", "b.txt"] {
            writer.start_file(name, options).unwrap();
            writer.write_all(b"0123456789").unwrap();
        }
        writer.finish().unwrap();

        let exact = work.path().join("exact");
        extract_zip_with_limits(&out, &exact, 2, 10, 20).unwrap();
        assert_eq!(fs::read(exact.join("a.txt")).unwrap(), b"0123456789");
        assert_eq!(fs::read(exact.join("b.txt")).unwrap(), b"0123456789");

        let too_small = work.path().join("too-small");
        let error = extract_zip_with_limits(&out, &too_small, 2, 10, 19).unwrap_err();
        assert!(error.to_string().contains("expands beyond 19"), "{error}");

        let file_limit = work.path().join("file-limit");
        assert!(extract_zip_with_limits(&out, &file_limit, 2, 9, 20).is_err());

        let entry_limit = work.path().join("entry-limit");
        let error = extract_zip_with_limits(&out, &entry_limit, 1, 10, 20).unwrap_err();
        assert!(
            error.to_string().contains("archive has 2 entries"),
            "{error}"
        );
    }

    #[test]
    fn flat_skills_export_as_skill_md_bundles() {
        let work = tempfile::tempdir().unwrap();
        let file = work.path().join("flat.md");
        fs::write(
            &file,
            "---\nname: flat\ndescription: Use when flat\n---\n\nA long enough body for the flat skill.",
        )
        .unwrap();
        let asset = Asset::load(&file, Kind::Skill, "test").unwrap();
        let out = work.path().join("out.zip");
        export_asset(&asset, &out, Format::Zip, false, &work.path().join("trash")).unwrap();
        let archive = File::open(&out).unwrap();
        let mut zip = ZipArchive::new(archive).unwrap();
        let names: Vec<String> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().to_string())
            .collect();
        assert!(names.contains(&"flat/SKILL.md".to_string()));
    }

    #[test]
    fn importing_a_skill_into_its_own_root_overwrites_safely() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        let path = setup_skill(&root);
        fs::write(path.parent().unwrap().join("keep.txt"), "KEEP").unwrap();
        let source = Source::new(Kind::Skill, root.to_string_lossy());
        let report = import_path(
            &root,
            Kind::Skill,
            &source,
            Conflict::Overwrite,
            false,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("data"),
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported[0].action, "overwritten");
        assert!(root.join("demo/SKILL.md").is_file());
        assert_eq!(
            fs::read_to_string(root.join("demo/keep.txt")).unwrap(),
            "KEEP"
        );
    }

    #[cfg(unix)]
    #[test]
    fn export_ignores_staging_symlink() {
        let work = tempfile::tempdir().unwrap();
        let file = work.path().join("helper.md");
        fs::write(&file, "---\nname: helper\ndescription: test\n---\n\nbody").unwrap();
        let asset = Asset::load(&file, Kind::Agent, "test").unwrap();
        let destination = work.path().join("exports");
        fs::create_dir_all(&destination).unwrap();
        let victim = work.path().join("victim.md");
        fs::write(&victim, "KEEP-ME").unwrap();
        let staging = destination.join("helper.arsenal-export");
        std::os::unix::fs::symlink(&victim, &staging).unwrap();
        let exported = export_asset(
            &asset,
            &destination.join("helper.zip"),
            Format::Zip,
            false,
            &work.path().join("trash"),
        )
        .unwrap();
        assert!(exported.is_file());
        assert!(!exported.is_symlink());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "KEEP-ME");
    }

    #[test]
    fn flat_assets_export_and_import() {
        let work = tempfile::tempdir().unwrap();
        let file = work.path().join("reviewer.md");
        fs::write(
            &file,
            "---\nname: reviewer\ndescription: Reviews code\n---\n\nReview the diff.",
        )
        .unwrap();
        let asset = Asset::load(&file, Kind::Agent, "test").unwrap();
        let out = work.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let exported =
            export_asset(&asset, &out, Format::Zip, false, &work.path().join("trash")).unwrap();
        assert!(exported.is_file());

        let dest = tempfile::tempdir().unwrap();
        let source = Source::new(Kind::Agent, dest.path().to_string_lossy());
        let report = import_path(
            &exported,
            Kind::Agent,
            &source,
            Conflict::Skip,
            false,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("trash"),
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert!(dest.path().join("reviewer.md").is_file());
    }

    #[test]
    fn imports_skill_bundle_references_to_multiple_destinations() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        fs::create_dir_all(&source_root).unwrap();
        let manifest = setup_skill(&source_root);
        let skill_dir = manifest.parent().unwrap();
        fs::create_dir_all(skill_dir.join("references")).unwrap();
        fs::write(skill_dir.join("references/guide.md"), "GUIDE\n").unwrap();

        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let destinations = vec![
            Source::new(Kind::Skill, first.path().to_string_lossy()),
            Source::new(Kind::Skill, second.path().to_string_lossy()),
        ];
        let report = import_path_many(
            &source_root,
            Kind::Skill,
            &destinations,
            Conflict::Skip,
            false,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("trash"),
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.imported.len(), 2);
        for item in &report.imported {
            assert_eq!(item.action, "imported");
        }
        for root in [first.path(), second.path()] {
            let installed = root.join("demo");
            assert!(installed.join("SKILL.md").is_file());
            assert_eq!(
                fs::read_to_string(installed.join("scripts/run.sh")).unwrap(),
                "echo hi\n"
            );
            assert_eq!(
                fs::read_to_string(installed.join("references/guide.md")).unwrap(),
                "GUIDE\n"
            );
        }

        let asset = Asset::load(&manifest, Kind::Skill, "test").unwrap();
        let archive = work.path().join("demo.zip");
        export_asset(
            &asset,
            &archive,
            Format::Zip,
            false,
            &work.path().join("trash"),
        )
        .unwrap();
        let third = tempfile::tempdir().unwrap();
        let fourth = tempfile::tempdir().unwrap();
        let destinations = vec![
            Source::new(Kind::Skill, third.path().to_string_lossy()),
            Source::new(Kind::Skill, fourth.path().to_string_lossy()),
        ];
        let report = import_path_many(
            &archive,
            Kind::Skill,
            &destinations,
            Conflict::Skip,
            false,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("trash"),
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported.len(), 2);
        for root in [third.path(), fourth.path()] {
            assert!(root.join("demo/SKILL.md").is_file());
            assert_eq!(
                fs::read_to_string(root.join("demo/references/guide.md")).unwrap(),
                "GUIDE\n"
            );
            assert_eq!(
                fs::read_to_string(root.join("demo/scripts/run.sh")).unwrap(),
                "echo hi\n"
            );
        }
    }

    #[test]
    fn conflicts_apply_per_destination() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        fs::create_dir_all(&source_root).unwrap();
        let manifest = setup_skill(&source_root);
        let fresh_content = fs::read_to_string(&manifest).unwrap();

        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let third = tempfile::tempdir().unwrap();
        fs::create_dir_all(first.path().join("demo")).unwrap();
        fs::write(first.path().join("demo/SKILL.md"), "OLD-ONE").unwrap();
        fs::write(second.path().join("keep.txt"), "unrelated").unwrap();

        let history_root = work.path().join("history");
        let trash = work.path().join("trash");
        let cfg = LintCfg::default();
        let history_cfg = crate::config::HistoryCfg::default();
        let dest = |root: &Path| Source::new(Kind::Skill, root.to_string_lossy());

        let report = import_path_many(
            &source_root,
            Kind::Skill,
            &[dest(first.path()), dest(second.path())],
            Conflict::Skip,
            false,
            false,
            &cfg,
            &history_cfg,
            &history_root,
            &trash,
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.imported.len(), 2);
        assert_eq!(
            fs::read_to_string(first.path().join("demo/SKILL.md")).unwrap(),
            "OLD-ONE"
        );
        assert_eq!(
            fs::read_to_string(second.path().join("demo/SKILL.md")).unwrap(),
            fresh_content
        );

        let report = import_path_many(
            &source_root,
            Kind::Skill,
            &[dest(first.path()), dest(third.path())],
            Conflict::Rename,
            false,
            false,
            &cfg,
            &history_cfg,
            &history_root,
            &trash,
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported.len(), 2);
        assert!(first.path().join("demo-2/SKILL.md").is_file());
        assert!(third.path().join("demo/SKILL.md").is_file());
        assert!(report.imported.iter().any(|item| item.action == "renamed"));
        assert!(report.imported.iter().any(|item| item.action == "imported"));

        fs::write(second.path().join("demo/SKILL.md"), "OLD-TWO").unwrap();
        let report = import_path_many(
            &source_root,
            Kind::Skill,
            &[dest(first.path()), dest(second.path())],
            Conflict::Overwrite,
            false,
            false,
            &cfg,
            &history_cfg,
            &history_root,
            &trash,
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported.len(), 2);
        assert!(
            report
                .imported
                .iter()
                .all(|item| item.action == "overwritten")
        );
        assert_eq!(
            fs::read_to_string(first.path().join("demo/SKILL.md")).unwrap(),
            fresh_content
        );
        assert_eq!(
            fs::read_to_string(second.path().join("demo/SKILL.md")).unwrap(),
            fresh_content
        );
        for root in [first.path(), second.path()] {
            let snapshots = history::list(&history_root, &root.join("demo"), true).unwrap();
            assert!(!snapshots.is_empty());
            assert!(
                snapshots
                    .iter()
                    .any(|snapshot| snapshot.files.iter().any(|file| file.path == "SKILL.md"))
            );
        }
    }

    #[test]
    fn multi_destination_dry_run_writes_nothing() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        fs::create_dir_all(&source_root).unwrap();
        setup_skill(&source_root);
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let destinations = [
            Source::new(Kind::Skill, first.path().to_string_lossy()),
            Source::new(Kind::Skill, second.path().to_string_lossy()),
        ];
        let report = import_path_many(
            &source_root,
            Kind::Skill,
            &destinations,
            Conflict::Skip,
            true,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("trash"),
        )
        .unwrap();
        assert!(report.dry_run);
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported.len(), 2);
        assert!(
            report
                .imported
                .iter()
                .all(|item| item.action == "would-imported")
        );
        assert!(!first.path().join("demo").exists());
        assert!(!second.path().join("demo").exists());
    }

    #[test]
    fn lint_failure_prevents_all_destination_writes() {
        let work = tempfile::tempdir().unwrap();
        let source_root = work.path().join("source");
        fs::create_dir_all(source_root.join("bad")).unwrap();
        fs::write(
            source_root.join("bad/SKILL.md"),
            "---\nname: bad\n---\n\nA body long enough to pass the body check.",
        )
        .unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let destinations = [
            Source::new(Kind::Skill, first.path().to_string_lossy()),
            Source::new(Kind::Skill, second.path().to_string_lossy()),
        ];
        let report = import_path_many(
            &source_root,
            Kind::Skill,
            &destinations,
            Conflict::Skip,
            false,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("trash"),
        )
        .unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].action, "invalid");
        assert!(report.imported[0].path.is_none());
        assert!(report.imported[0].diagnostics.iter().any(|diagnostic| {
            diagnostic.field == "description" && diagnostic.severity == lint::Severity::Error
        }));
        assert!(!first.path().join("bad").exists());
        assert!(!second.path().join("bad").exists());
    }

    #[test]
    fn export_refuses_to_replace_its_own_source() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        let manifest = setup_skill(&root);
        let skill = asset(&manifest);
        let trash = work.path().join("trash");

        let error = export_asset(&skill, &root, Format::Dir, true, &trash)
            .unwrap_err()
            .to_string();
        assert!(error.contains("own source"), "{error}");
        assert!(manifest.is_file());
        assert!(root.join("demo/scripts/run.sh").is_file());
        assert!(!root.join("demo/demo").exists());

        let nested = root.join("demo/out");
        let error = export_asset(&skill, &nested, Format::Dir, true, &trash)
            .unwrap_err()
            .to_string();
        assert!(error.contains("own source"), "{error}");
        assert!(root.join("demo/scripts/run.sh").is_file());
        assert!(!nested.exists());

        let zip_inside = root.join("demo");
        let error = export_asset(&skill, &zip_inside, Format::Zip, true, &trash)
            .unwrap_err()
            .to_string();
        assert!(error.contains("own source"), "{error}");
        assert!(root.join("demo/scripts/run.sh").is_file());

        let flat = work.path().join("flat.md");
        let flat_contents =
            "---\nname: flat\ndescription: Use when flat\n---\n\nA long enough body.";
        fs::write(&flat, flat_contents).unwrap();
        let flat_asset = Asset::load(&flat, Kind::Agent, "test").unwrap();
        let error = export_asset(&flat_asset, &flat, Format::Dir, true, &trash)
            .unwrap_err()
            .to_string();
        assert!(error.contains("own source"), "{error}");
        assert_eq!(fs::read_to_string(&flat).unwrap(), flat_contents);

        #[cfg(unix)]
        {
            let link = work.path().join("linked");
            std::os::unix::fs::symlink(work.path(), &link).unwrap();
            let via_link = link.join("flat.md");
            let error = export_asset(&flat_asset, &via_link, Format::Dir, true, &trash)
                .unwrap_err()
                .to_string();
            assert!(error.contains("own source"), "{error}");
            assert_eq!(fs::read_to_string(&flat).unwrap(), flat_contents);
        }
    }

    #[test]
    fn failed_force_export_leaves_existing_destination_intact() {
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("source.md");
        fs::write(
            &source,
            "---\nname: flat\ndescription: Use when flat\n---\n\nA long enough body.",
        )
        .unwrap();
        let flat_asset = Asset::load(&source, Kind::Agent, "test").unwrap();
        let destination_root = work.path().join("out");
        fs::create_dir_all(&destination_root).unwrap();
        let destination = destination_root.join("flat.md");
        fs::write(&destination, "KEEP-ME").unwrap();
        fs::remove_file(&source).unwrap();

        let error = export_asset(
            &flat_asset,
            &destination_root,
            Format::Dir,
            true,
            &work.path().join("trash"),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("copying"), "{error}");
        assert_eq!(fs::read_to_string(&destination).unwrap(), "KEEP-ME");
        let leftovers = fs::read_dir(&destination_root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".arsenal-export-")
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn imports_flat_markdown_as_skill_bundle() {
        let work = tempfile::tempdir().unwrap();
        let file = work.path().join("input.md");
        let contents = "---\nname: flat-import\ndescription: Use when importing flat skills\n---\n\nA long enough body for the flat skill.";
        fs::write(&file, contents).unwrap();
        let dest = tempfile::tempdir().unwrap();
        let source = Source::new(Kind::Skill, dest.path().to_string_lossy());
        let report = import_path(
            &file,
            Kind::Skill,
            &source,
            Conflict::Skip,
            false,
            false,
            &LintCfg::default(),
            &crate::config::HistoryCfg::default(),
            &work.path().join("history"),
            &work.path().join("trash"),
        )
        .unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].name, "flat-import");
        assert_eq!(report.imported[0].action, "imported");
        let installed = dest.path().join("flat-import/SKILL.md");
        assert!(installed.is_file());
        assert_eq!(fs::read_to_string(&installed).unwrap(), contents);
    }
}
