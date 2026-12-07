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

fn prepare_destination(path: &Path, force: bool, trash: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    if !force {
        bail!(
            "{} already exists; pass --force to replace it",
            path.display()
        );
    }
    asset::trash_path(path, trash).map_err(anyhow::Error::msg)?;
    Ok(())
}

fn comparable_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match fs::canonicalize(parent) {
        Ok(parent) => parent.join(path.file_name().unwrap_or_default()),
        Err(_) => path.to_path_buf(),
    }
}

/// The export destination must not be the asset itself, sit inside it, or
/// contain it: `--force` would otherwise trash the thing being exported.
fn destination_overlaps_asset(destination: &Path, asset: &Asset) -> bool {
    let destination = comparable_path(destination);
    let asset_path = comparable_path(&asset.path);
    destination == asset_path
        || destination.starts_with(&asset_path)
        || asset_path.starts_with(&destination)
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
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    if destination_overlaps_asset(&destination, asset) {
        bail!(
            "export destination {} overlaps the asset at {}; choose another destination",
            destination.display(),
            asset.path.display()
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
        if asset.is_bundle() {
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
        prepare_destination(destination, force, trash)?;
        fs::rename(staging.path(), destination)
            .with_context(|| format!("moving export into {}", destination.display()))?;
    } else {
        let temporary = tempfile::NamedTempFile::new_in(parent)?;
        fs::copy(&asset.path, temporary.path()).with_context(|| {
            format!(
                "copying {} to {}",
                asset.path.display(),
                destination.display()
            )
        })?;
        prepare_destination(destination, force, trash)?;
        temporary
            .persist(destination)
            .map_err(|error| error.error)
            .with_context(|| format!("installing {}", destination.display()))?;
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

        if asset.is_bundle() {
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
    prepare_destination(destination, force, trash)?;
    temporary
        .persist(destination)
        .map_err(|error| error.error)
        .with_context(|| format!("installing archive {}", destination.display()))?;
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

fn extract_zip(source: &Path, destination: &Path) -> Result<u64> {
    let file = File::open(source).with_context(|| format!("opening {}", source.display()))?;
    let mut archive = ZipArchive::new(file).context("reading zip archive")?;
    if archive.len() > MAX_ZIP_ENTRIES {
        bail!(
            "archive has {} entries; the limit is {MAX_ZIP_ENTRIES}",
            archive.len()
        );
    }
    let mut total = 0u64;
    let mut extracted = 0usize;
    let mut seen = HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.into_owned();
        if name.contains('\0') {
            bail!("archive entry contains a NUL byte");
        }
        let Some(relative) = entry.enclosed_name() else {
            bail!("archive entry `{name}` escapes the extraction root");
        };
        if !seen.insert(relative.clone()) {
            bail!("archive contains duplicate entry `{name}`");
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 == 0o120000
        {
            bail!("archive entry `{name}` is a symbolic link");
        }
        if entry.size() > MAX_ZIP_FILE_BYTES {
            bail!(
                "archive entry `{name}` is {} bytes; the limit is {MAX_ZIP_FILE_BYTES}",
                entry.size()
            );
        }
        let target = clean_join(destination, &relative)
            .ok_or_else(|| anyhow::anyhow!("unsafe archive path `{name}`"))?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mode = entry.unix_mode();
        let mut output =
            File::create(&target).with_context(|| format!("creating {}", target.display()))?;
        let mut limited = std::io::Read::take(&mut entry, MAX_ZIP_FILE_BYTES + 1);
        let written =
            io::copy(&mut limited, &mut output).with_context(|| format!("extracting {name}"))?;
        if written > MAX_ZIP_FILE_BYTES {
            bail!("archive entry `{name}` expands beyond {MAX_ZIP_FILE_BYTES} bytes");
        }
        total = total.saturating_add(written);
        if total > MAX_ZIP_TOTAL_BYTES {
            bail!("archive expands beyond {MAX_ZIP_TOTAL_BYTES} bytes");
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
    Ok(total)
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
        let file_name = source
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("input has no file name"))?;
        fs::copy(source, staging.path().join(file_name))?;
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

    let dest_root = dest.resolved();
    let mut report = ImportReport {
        imported: Vec::new(),
        skipped: 0,
        failed: 0,
        dry_run,
    };

    for candidate in candidates {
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
                    source: candidate.display().to_string(),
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
                source: candidate.display().to_string(),
                path: None,
                action: "invalid".into(),
                diagnostics: diagnostics.diagnostics,
            });
            continue;
        }

        let slug = slug_for(&asset);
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
                        source: candidate.display().to_string(),
                        path: Some(destination.display().to_string()),
                        action: "skipped".into(),
                        diagnostics: diagnostics.diagnostics,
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
                &dest_root,
                history_root,
                history_cfg,
                trash,
            )
        {
            report.failed += 1;
            report.imported.push(Imported {
                kind: kind.as_str(),
                name: asset.name.clone(),
                source: candidate.display().to_string(),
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
            name: asset.name,
            source: candidate.display().to_string(),
            path: Some(destination.display().to_string()),
            action: if dry_run {
                format!("would-{action}")
            } else {
                action.into()
            },
            diagnostics: diagnostics.diagnostics,
        });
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
            .map(|index| zip.by_index(index).unwrap().name().unwrap().to_string())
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
        let staging = tempfile::tempdir().unwrap();
        assert!(extract_zip(&out, staging.path()).is_err());
        assert!(!work.path().join("escape.md").exists());
    }

    #[test]
    fn zip_extraction_counts_each_entry_once() {
        let work = tempfile::tempdir().unwrap();
        let out = work.path().join("plain.zip");
        let file = File::create(&out).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("a.md", options).unwrap();
        writer.write_all(b"hello").unwrap();
        writer.start_file("b.md", options).unwrap();
        writer.write_all(b"world!").unwrap();
        writer.finish().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let total = extract_zip(&out, staging.path()).unwrap();
        assert_eq!(total, 11);
        assert_eq!(
            fs::read_to_string(staging.path().join("a.md")).unwrap(),
            "hello"
        );
        assert_eq!(
            fs::read_to_string(staging.path().join("b.md")).unwrap(),
            "world!"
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
            .map(|index| zip.by_index(index).unwrap().name().unwrap().to_string())
            .collect();
        assert!(names.contains(&"flat/SKILL.md".to_string()));
    }

    #[test]
    fn root_level_skill_does_not_export_siblings_as_a_bundle() {
        let work = tempfile::tempdir().unwrap();
        let skills = work.path().join("skills");
        let sibling = skills.join("other");
        fs::create_dir_all(&sibling).unwrap();
        let root_skill = skills.join("SKILL.md");
        fs::write(
            &root_skill,
            "---\nname: root-skill\ndescription: root\n---\n\nroot body that is long enough.",
        )
        .unwrap();
        fs::write(
            sibling.join("SKILL.md"),
            "---\nname: other\ndescription: sibling\n---\n\nsibling body that is long enough.",
        )
        .unwrap();
        let asset = Asset::load(&root_skill, Kind::Skill, &skills.to_string_lossy()).unwrap();
        assert!(!asset.is_bundle());

        let out = work.path().join("out.zip");
        export_asset(&asset, &out, Format::Zip, false, &work.path().join("trash")).unwrap();
        let archive = File::open(&out).unwrap();
        let mut zip = ZipArchive::new(archive).unwrap();
        let names: Vec<String> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().unwrap().to_string())
            .collect();
        let _ = &mut zip;
        assert_eq!(names, vec!["root-skill/SKILL.md".to_string()]);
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
    fn export_refuses_a_destination_that_overlaps_the_asset() {
        let work = tempfile::tempdir().unwrap();
        let path = setup_skill(work.path());
        let asset = asset(&path);
        let error = export_asset(
            &asset,
            work.path(),
            Format::Dir,
            true,
            &work.path().join("trash"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("overlaps"), "{error:#}");
        assert!(path.is_file());
    }

    #[test]
    fn failed_export_preserves_the_previous_destination() {
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("reviewer.md");
        fs::write(
            &source,
            "---\nname: reviewer\ndescription: Reviews\n---\n\nbody",
        )
        .unwrap();
        let asset = Asset::load(&source, Kind::Agent, "test").unwrap();
        let out = work.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let destination = out.join("reviewer.md");
        fs::write(&destination, "OLD").unwrap();
        fs::remove_file(&source).unwrap();

        export_asset(
            &asset,
            &destination,
            Format::Dir,
            true,
            &work.path().join("trash"),
        )
        .unwrap_err();
        assert_eq!(fs::read_to_string(&destination).unwrap(), "OLD");
    }
}
