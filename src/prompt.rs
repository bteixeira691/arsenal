//! Skill prompt assembly: placeholders, bundled files, and progressive disclosure.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Result, bail};
use regex::Regex;
use walkdir::WalkDir;

use crate::asset::{Asset, Kind};
use crate::config::AiCfg;

const MAX_INLINE_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PROMPT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct PromptFile {
    pub path: String,
    pub content: String,
    pub script: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PromptStats {
    pub placeholders: Vec<String>,
    pub inlined: usize,
    pub summarized: usize,
}

#[derive(Clone, Debug)]
pub struct Prompt {
    pub system: String,
    pub stats: PromptStats,
}

pub fn detect_placeholders(content: &str) -> Vec<String> {
    let re = Regex::new(r"\$([A-Z][A-Z0-9_]*)").expect("static regex");
    let mut names = BTreeSet::new();
    for capture in re.captures_iter(content) {
        if let Some(name) = capture.get(1) {
            names.insert(name.as_str().to_string());
        }
    }
    names.into_iter().collect()
}

pub fn substitute(content: &str, values: &BTreeMap<String, String>) -> String {
    let re = Regex::new(r"\$([A-Z][A-Z0-9_]*)").expect("static regex");
    re.replace_all(content, |captures: &regex::Captures<'_>| {
        let name = captures.get(1).map(|m| m.as_str()).unwrap_or_default();
        values.get(name).cloned().unwrap_or_else(|| {
            captures
                .get(0)
                .map(|m| m.as_str())
                .unwrap_or("")
                .to_string()
        })
    })
    .into_owned()
}

fn skill_files(asset: &Asset) -> Vec<PromptFile> {
    if asset.kind != Kind::Skill || !asset.is_bundle() {
        return Vec::new();
    }
    let path = &asset.path;
    if !path.file_name().is_some_and(|name| name == "SKILL.md") {
        return Vec::new();
    }
    let Some(directory) = path.parent() else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in WalkDir::new(directory)
        .min_depth(1)
        .max_depth(12)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            let hidden = entry.depth() > 0 && name.starts_with('.');
            let skipped = entry.depth() > 0
                && matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "vendor" | "dist" | "build" | ".git"
                );
            !hidden && !skipped
        })
    {
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(directory)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if relative == "SKILL.md" {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > MAX_INLINE_FILE_BYTES {
            continue;
        }
        let Ok(content) = fs::read_to_string(entry.path()) else {
            continue;
        };
        files.push(PromptFile {
            script: relative.starts_with("scripts/"),
            path: relative,
            content,
        });
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files
}

fn referenced(content: &str, path: &str) -> bool {
    if content.contains(path) {
        return true;
    }
    let file = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    !file.is_empty() && file != path && content.contains(&file)
}

fn file_section(file: &PromptFile, content: &str, cfg: &AiCfg) -> (String, bool) {
    let lines: Vec<&str> = file.content.split('\n').collect();
    let total = lines.len();
    let should_summarize =
        !file.script && !referenced(content, &file.path) && total > cfg.resource_inline_threshold;
    if should_summarize {
        let preview = lines
            .iter()
            .take(cfg.preview_lines)
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        let remaining = total.saturating_sub(cfg.preview_lines);
        (
            format!(
                "### File: {} (reference)\n> Showing first {} of {} lines. {} additional lines omitted for brevity.\n\n```\n{}\n```",
                file.path, cfg.preview_lines, total, remaining, preview
            ),
            true,
        )
    } else {
        (
            format!(
                "### File: {} ({})\n```\n{}\n```",
                file.path,
                if file.script { "script" } else { "reference" },
                file.content
            ),
            false,
        )
    }
}

/// Build the system prompt for a test run. The asset body is authoritative;
/// bundled files are appended with progressive disclosure.
pub fn build(asset: &Asset, args: &BTreeMap<String, String>, cfg: &AiCfg) -> Result<Prompt> {
    let placeholders = detect_placeholders(&asset.body);
    let resolved = substitute(&asset.body, args);
    let files = skill_files(asset);
    let mut stats = PromptStats {
        placeholders,
        ..PromptStats::default()
    };
    if files.is_empty() {
        if resolved.len() > MAX_PROMPT_BYTES {
            bail!("skill prompt exceeds the {MAX_PROMPT_BYTES}-byte limit");
        }
        return Ok(Prompt {
            system: resolved,
            stats,
        });
    }
    let mut sections = Vec::new();
    for file in &files {
        let (section, summarized) = file_section(file, &resolved, cfg);
        if summarized {
            stats.summarized += 1;
        } else {
            stats.inlined += 1;
        }
        sections.push(section);
    }
    let system = format!(
        "{resolved}\n\n---\n\n## Skill Reference Files\n\nThe following {} file(s) are bundled with this skill:\n\n{}",
        files.len(),
        sections.join("\n\n")
    );
    if system.len() > MAX_PROMPT_BYTES {
        bail!("skill prompt exceeds the {MAX_PROMPT_BYTES}-byte limit");
    }
    Ok(Prompt { system, stats })
}

pub fn prompt_hash(prompt: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(prompt.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_substitutes_named_placeholders() {
        let text = "Run $ARGUMENTS against $FILE_PATH, not $lower.";
        assert_eq!(
            detect_placeholders(text),
            vec!["ARGUMENTS".to_string(), "FILE_PATH".to_string()]
        );
        let mut values = BTreeMap::new();
        values.insert("ARGUMENTS".into(), "tests".into());
        let out = substitute(text, &values);
        assert_eq!(out, "Run tests against $FILE_PATH, not $lower.");
    }

    #[test]
    fn flat_skills_do_not_inline_source_root_files() {
        let root = tempfile::tempdir().unwrap();
        let skill = root.path();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: flat\n---\n\nUse this skill.",
        )
        .unwrap();
        fs::write(skill.join("settings.txt"), "CUSTOMER_TOKEN=secret").unwrap();
        fs::create_dir_all(skill.join("other")).unwrap();
        fs::write(skill.join("other/SKILL.md"), "sibling").unwrap();
        let asset = Asset::load(
            &skill.join("SKILL.md"),
            Kind::Skill,
            &skill.to_string_lossy(),
        )
        .unwrap();
        assert!(!asset.is_bundle());
        let prompt = build(&asset, &BTreeMap::new(), &AiCfg::default()).unwrap();
        assert!(!prompt.system.contains("CUSTOMER_TOKEN"));
        assert!(!prompt.system.contains("sibling"));
    }

    #[test]
    fn prompt_size_limit_applies_without_bundled_files() {
        let asset = Asset {
            path: std::path::PathBuf::from("flat.md"),
            kind: Kind::Skill,
            source: "test".into(),
            name: "flat".into(),
            description: "Large body".into(),
            tags: Vec::new(),
            fields: BTreeMap::new(),
            body: "x".repeat(MAX_PROMPT_BYTES + 1),
            modified: None,
            size: None,
            fingerprint: 0,
        };
        let error = build(&asset, &BTreeMap::new(), &AiCfg::default()).unwrap_err();
        assert!(error.to_string().contains("exceeds"), "{error}");
    }

    #[test]
    fn progressive_disclosure_summarizes_large_unreferenced_files() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("demo");
        fs::create_dir_all(skill.join("references")).unwrap();
        fs::create_dir_all(skill.join("scripts")).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\n---\n\nUse this skill.",
        )
        .unwrap();
        let large = (0..150)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(skill.join("references/big.md"), &large).unwrap();
        fs::write(skill.join("scripts/run.sh"), "echo hi").unwrap();
        let asset = Asset::load(&skill.join("SKILL.md"), Kind::Skill, "test").unwrap();
        let cfg = AiCfg::default();
        let prompt = build(&asset, &BTreeMap::new(), &cfg).unwrap();
        assert!(prompt.system.contains("scripts/run.sh"));
        assert!(prompt.system.contains("additional lines omitted"));
        assert_eq!(prompt.stats.summarized, 1);
        assert_eq!(prompt.stats.inlined, 1);
    }
}
