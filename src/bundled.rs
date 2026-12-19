//! Skills shipped inside the Arsenal binary.
//!
//! The repository copy under `skills/` is embedded at compile time so every
//! installation of Arsenal can offer it to a chosen agent integration without
//! depending on the working directory or a network fetch.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::asset::Kind;
use crate::config;
use crate::integrations;

pub struct BundledSkill {
    pub name: &'static str,
    pub content: &'static str,
}

pub const SKILLS: &[BundledSkill] = &[
    BundledSkill {
        name: "discovery-skills",
        content: include_str!("../skills/discovery-skills/SKILL.md"),
    },
    BundledSkill {
        name: "skill-creator",
        content: include_str!("../skills/skill-creator/SKILL.md"),
    },
];

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum BundledStatus {
    Missing,
    Current,
    Outdated,
}

impl BundledStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            BundledStatus::Missing => "missing",
            BundledStatus::Current => "current",
            BundledStatus::Outdated => "outdated",
        }
    }
}

/// A user-level skills root for an integration that supports skills.
#[derive(Clone, Debug)]
pub struct Destination {
    pub integration: &'static str,
    /// Path as configured, e.g. `~/.claude/skills`.
    pub root: String,
    /// Expanded filesystem path.
    pub path: PathBuf,
    pub exists: bool,
    pub status: BundledStatus,
}

/// Compare the installed `<root>/<skill>/SKILL.md` bytes with the embedded skill.
pub fn destination_status(root: &Path, skill: &BundledSkill) -> BundledStatus {
    let directory = root.join(skill.name);
    match fs::symlink_metadata(&directory) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return BundledStatus::Outdated;
        }
        Ok(_) => {}
        Err(_) => return BundledStatus::Missing,
    }
    let path = directory.join("SKILL.md");
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return BundledStatus::Outdated;
        }
        Ok(_) => {}
        Err(_) => return BundledStatus::Missing,
    }
    match fs::read(&path) {
        Ok(bytes) if bytes == skill.content.as_bytes() => BundledStatus::Current,
        Ok(_) => BundledStatus::Outdated,
        Err(_) => BundledStatus::Missing,
    }
}

/// Aggregate status for every bundled skill under `<root>`.
///
/// Missing if any skill is missing, else Outdated if any skill is outdated,
/// else Current.
pub fn destination_bundle_status(root: &Path) -> BundledStatus {
    let mut outdated = false;
    for skill in SKILLS {
        match destination_status(root, skill) {
            BundledStatus::Missing => return BundledStatus::Missing,
            BundledStatus::Outdated => outdated = true,
            BundledStatus::Current => {}
        }
    }
    if outdated {
        BundledStatus::Outdated
    } else {
        BundledStatus::Current
    }
}

/// User-level skill roots offered for bundled-skill installation.
pub fn skill_destinations() -> Vec<Destination> {
    integrations::INTEGRATIONS
        .iter()
        .filter_map(|integration| {
            if !integration.kinds.contains(&Kind::Skill) {
                return None;
            }
            let base = integration.user_bases.first()?;
            let root = format!("{base}/skills");
            let path = config::expand_path(&root);
            let exists = path.is_dir();
            let status = destination_bundle_status(&path);
            Some(Destination {
                integration: integration.name,
                root,
                path,
                exists,
                status,
            })
        })
        .collect()
}

/// Write a bundled skill into `<root>/<name>/SKILL.md`.
pub fn install(skill: &BundledSkill, root: &Path, force: bool) -> Result<PathBuf> {
    let directory = root.join(skill.name);
    let path = directory.join("SKILL.md");

    let directory_exists = match fs::symlink_metadata(&directory) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            bail!(
                "{} is a symbolic link; refusing to install through it",
                directory.display()
            );
        }
        Ok(metadata) if !metadata.is_dir() => {
            bail!("{} is not a directory", directory.display());
        }
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).with_context(|| format!("checking {}", directory.display()));
        }
    };

    if directory_exists {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!(
                    "{} is a symbolic link; refusing to install through it",
                    path.display()
                );
            }
            Ok(metadata) if !metadata.is_file() => {
                bail!("{} is not a regular file", path.display());
            }
            Ok(_) if !force => {
                bail!(
                    "{} already exists (use --force to overwrite)",
                    path.display()
                );
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("checking {}", path.display()));
            }
        }
    }

    fs::create_dir_all(&directory).with_context(|| format!("creating {}", directory.display()))?;
    // Re-check after ensuring the directory exists so a symlink swapped in
    // underneath us is never followed.
    if fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        bail!(
            "{} is a symbolic link; refusing to install through it",
            directory.display()
        );
    }
    if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        bail!(
            "{} is a symbolic link; refusing to install through it",
            path.display()
        );
    }

    let mut temporary = tempfile::NamedTempFile::new_in(&directory)
        .with_context(|| format!("staging in {}", directory.display()))?;
    temporary
        .write_all(skill.content.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    temporary
        .as_file()
        .sync_all()
        .with_context(|| format!("syncing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::symlink_metadata(&path)
            .ok()
            .filter(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
            .map(|metadata| metadata.permissions().mode() & 0o777)
            .unwrap_or(0o644);
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(mode))
            .with_context(|| format!("setting permissions on {}", path.display()))?;
        temporary
            .persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    #[cfg(windows)]
    {
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("replacing {}", path.display()))?;
        }
        temporary
            .persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        temporary
            .persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_include_major_integrations() {
        let destinations = skill_destinations();
        for name in [
            "OMP",
            "Claude Code",
            "OpenCode",
            "Codex",
            "Pi",
            "Gemini CLI",
            "Agents",
        ] {
            let destination = destinations
                .iter()
                .find(|destination| destination.integration == name)
                .unwrap_or_else(|| panic!("missing destination for {name}"));
            assert!(destination.root.ends_with("/skills"));
        }
        assert!(
            destinations
                .iter()
                .all(|destination| destination.integration != "GitHub")
        );
    }

    #[test]
    fn install_writes_skill_and_honors_force() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        let skill = &SKILLS[0];
        let path = install(skill, &root, false).unwrap();
        assert_eq!(path, root.join("discovery-skills").join("SKILL.md"));
        assert_eq!(fs::read_to_string(&path).unwrap(), skill.content);

        let error = install(skill, &root, false).unwrap_err();
        assert!(error.to_string().contains("already exists"));

        fs::write(&path, "custom").unwrap();
        install(skill, &root, true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), skill.content);
    }

    #[test]
    fn destination_status_detects_missing_current_and_outdated() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        let skill = &SKILLS[0];
        assert_eq!(destination_status(&root, skill), BundledStatus::Missing);
        assert_eq!(BundledStatus::Missing.as_str(), "missing");

        install(skill, &root, false).unwrap();
        assert_eq!(destination_status(&root, skill), BundledStatus::Current);
        assert_eq!(BundledStatus::Current.as_str(), "current");

        fs::write(root.join(skill.name).join("SKILL.md"), "old content").unwrap();
        assert_eq!(destination_status(&root, skill), BundledStatus::Outdated);
        assert_eq!(BundledStatus::Outdated.as_str(), "outdated");

        fs::remove_dir_all(&root).unwrap();
        assert_eq!(destination_status(&root, skill), BundledStatus::Missing);
    }

    #[test]
    fn bundled_skills_lint_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        for skill in SKILLS {
            let directory = temp.path().join(skill.name);
            fs::create_dir_all(&directory).unwrap();
            let path = directory.join("SKILL.md");
            fs::write(&path, skill.content).unwrap();
            let asset = crate::asset::Asset::load(&path, Kind::Skill, "test").unwrap();
            let report = crate::lint::lint(&asset, &crate::config::LintCfg::default());
            assert_eq!(report.errors, 0, "{}: {:?}", skill.name, report.diagnostics);
        }
    }

    #[test]
    fn bundle_status_aggregates_every_skill() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        assert_eq!(destination_bundle_status(&root), BundledStatus::Missing);

        install(&SKILLS[0], &root, false).unwrap();
        assert_eq!(destination_bundle_status(&root), BundledStatus::Missing);

        install(&SKILLS[1], &root, false).unwrap();
        assert_eq!(destination_bundle_status(&root), BundledStatus::Current);

        fs::write(root.join(SKILLS[1].name).join("SKILL.md"), "old content").unwrap();
        assert_eq!(destination_bundle_status(&root), BundledStatus::Outdated);

        fs::remove_dir_all(root.join(SKILLS[0].name)).unwrap();
        assert_eq!(destination_bundle_status(&root), BundledStatus::Missing);
    }

    #[test]
    fn install_writes_every_bundled_skill() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        for skill in SKILLS {
            let path = install(skill, &root, false).unwrap();
            assert_eq!(path, root.join(skill.name).join("SKILL.md"));
            assert_eq!(fs::read_to_string(&path).unwrap(), skill.content);
            assert_eq!(destination_status(&root, skill), BundledStatus::Current);
        }
        assert_eq!(destination_bundle_status(&root), BundledStatus::Current);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_overwrite_through_symlinked_skill_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        let skill = &SKILLS[0];
        let directory = root.join(skill.name);
        fs::create_dir_all(&directory).unwrap();
        let victim = temp.path().join("victim.md");
        fs::write(&victim, "VICTIM").unwrap();
        let link = directory.join("SKILL.md");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        let error = install(skill, &root, true).unwrap_err().to_string();
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "VICTIM");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let error = install(skill, &root, false).unwrap_err().to_string();
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "VICTIM");

        fs::write(&victim, skill.content).unwrap();
        assert_eq!(destination_status(&root, skill), BundledStatus::Outdated);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_install_through_symlinked_skill_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        let skill = &SKILLS[0];
        let victim_dir = temp.path().join("victim");
        fs::create_dir_all(&victim_dir).unwrap();
        let victim = victim_dir.join("SKILL.md");
        fs::write(&victim, "VICTIM").unwrap();
        let link = root.join(skill.name);
        std::os::unix::fs::symlink(&victim_dir, &link).unwrap();

        let error = install(skill, &root, true).unwrap_err().to_string();
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "VICTIM");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let error = install(skill, &root, false).unwrap_err().to_string();
        assert!(error.contains("symbolic link"), "{error}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "VICTIM");
        assert_eq!(destination_status(&root, skill), BundledStatus::Outdated);
    }
}
