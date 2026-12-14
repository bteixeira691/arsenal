//! Skills shipped inside the Arsenal binary.
//!
//! The repository copy under `skills/` is embedded at compile time so every
//! installation of Arsenal can offer it to a chosen agent integration without
//! depending on the working directory or a network fetch.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::asset::Kind;
use crate::config;
use crate::integrations;

pub struct BundledSkill {
    pub name: &'static str,
    pub content: &'static str,
}

pub const SKILLS: &[BundledSkill] = &[BundledSkill {
    name: "discovery-skills",
    content: include_str!("../skills/discovery-skills/SKILL.md"),
}];

/// A user-level skills root for an integration that supports skills.
#[derive(Clone, Debug)]
pub struct Destination {
    pub integration: &'static str,
    /// Path as configured, e.g. `~/.claude/skills`.
    pub root: String,
    /// Expanded filesystem path.
    pub path: PathBuf,
    pub exists: bool,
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
            Some(Destination {
                integration: integration.name,
                root,
                path,
                exists,
            })
        })
        .collect()
}

/// Write a bundled skill into `<root>/<name>/SKILL.md`.
pub fn install(skill: &BundledSkill, root: &Path, force: bool) -> Result<PathBuf> {
    let directory = root.join(skill.name);
    let path = directory.join("SKILL.md");
    if path.exists() && !force {
        bail!(
            "{} already exists (use --force to overwrite)",
            path.display()
        );
    }
    fs::create_dir_all(&directory).with_context(|| format!("creating {}", directory.display()))?;
    fs::write(&path, skill.content).with_context(|| format!("writing {}", path.display()))?;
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
    fn bundled_skill_lints_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("SKILL.md");
        fs::write(&path, SKILLS[0].content).unwrap();
        let asset = crate::asset::Asset::load(&path, Kind::Skill, "test").unwrap();
        let report = crate::lint::lint(&asset, &crate::config::LintCfg::default());
        assert_eq!(report.errors, 0, "{:?}", report.diagnostics);
    }
}
