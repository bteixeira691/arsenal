//! Per-kind validation for Markdown assets.

use std::collections::HashSet;

use regex::Regex;
use serde::Serialize;

use crate::asset::{Asset, Kind};
use crate::config::LintCfg;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub field: String,
    pub message: String,
}

impl Diagnostic {
    fn error(field: &str, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Error,
            field: field.to_string(),
            message: message.into(),
        }
    }

    fn warning(field: &str, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            field: field.to_string(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub errors: usize,
    pub warnings: usize,
}

impl Report {
    pub fn valid(&self) -> bool {
        self.errors == 0
    }

    fn finish(mut self) -> Self {
        self.errors = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        self.warnings = self.diagnostics.len() - self.errors;
        self
    }
}

fn is_blank(value: &str) -> bool {
    value.trim().is_empty()
}

fn has_xml_brackets(value: &str) -> bool {
    value.contains('<') || value.contains('>')
}

/// Validate one asset against its kind's conventions plus the configurable
/// limits in `[lint]`. Unknown frontmatter keys are preserved, never flagged.
pub fn lint(asset: &Asset, cfg: &LintCfg) -> Report {
    let mut diagnostics = Vec::new();
    let name = asset.fields.get("name").map(String::as_str).unwrap_or("");
    let description = asset
        .fields
        .get("description")
        .map(String::as_str)
        .unwrap_or("");
    let name_required = matches!(asset.kind, Kind::Skill | Kind::Agent | Kind::Snippet);
    let description_required = matches!(
        asset.kind,
        Kind::Skill | Kind::Agent | Kind::Command | Kind::Rule | Kind::Snippet
    );

    if asset.fields.is_empty() {
        diagnostics.push(Diagnostic::warning(
            "frontmatter",
            "no YAML frontmatter found",
        ));
    }

    if name_required && is_blank(name) {
        diagnostics.push(Diagnostic::error("name", "name is required"));
    }
    if !is_blank(name) {
        if name.chars().count() > cfg.max_name {
            diagnostics.push(Diagnostic::error(
                "name",
                format!(
                    "name is {} characters; the limit is {}",
                    name.chars().count(),
                    cfg.max_name
                ),
            ));
        }
        if has_xml_brackets(name) {
            diagnostics.push(Diagnostic::error(
                "name",
                "name must not contain XML angle brackets",
            ));
        }
        let lower = name.to_ascii_lowercase();
        if let Some(reserved) = cfg
            .reserved
            .iter()
            .find(|word| !word.is_empty() && lower.contains(&word.to_ascii_lowercase()))
        {
            diagnostics.push(Diagnostic::error(
                "name",
                format!("name contains reserved word `{reserved}`"),
            ));
        }
        let kebab = Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").expect("static regex");
        if !kebab.is_match(name) {
            diagnostics.push(Diagnostic::warning(
                "name",
                "name should be lowercase kebab-case",
            ));
        }
        if asset.kind == Kind::Skill
            && asset.is_bundle()
            && let Some(directory) = asset.path.parent().and_then(|p| p.file_name())
        {
            let directory = directory.to_string_lossy();
            if crate::asset::slugify(name) != directory {
                diagnostics.push(Diagnostic::warning(
                    "name",
                    format!("name does not match the skill directory `{directory}`"),
                ));
            }
        }
    }

    if description_required && is_blank(description) {
        diagnostics.push(Diagnostic::error("description", "description is required"));
    }
    if !is_blank(description) {
        if description.chars().count() > cfg.max_description {
            diagnostics.push(Diagnostic::error(
                "description",
                format!(
                    "description is {} characters; the limit is {}",
                    description.chars().count(),
                    cfg.max_description
                ),
            ));
        }
        if has_xml_brackets(description) {
            diagnostics.push(Diagnostic::error(
                "description",
                "description must not contain XML angle brackets",
            ));
        }
    }

    if is_blank(&asset.body) {
        diagnostics.push(Diagnostic::error("body", "document body is empty"));
    } else if asset.body.trim().chars().count() < cfg.min_body {
        diagnostics.push(Diagnostic::warning(
            "body",
            format!(
                "body is very short ({} characters); add usage details",
                asset.body.trim().chars().count()
            ),
        ));
    }

    if let Some(tags) = asset
        .fields
        .get("tags")
        .or_else(|| asset.fields.get("keywords"))
    {
        let mut seen = HashSet::new();
        for tag in tags.split(',').map(str::trim).filter(|tag| !tag.is_empty()) {
            let key = tag.to_ascii_lowercase();
            if !seen.insert(key) {
                diagnostics.push(Diagnostic::warning(
                    "tags",
                    format!("duplicate tag `{tag}`"),
                ));
            }
        }
    } else if matches!(asset.kind, Kind::Skill | Kind::Agent) {
        diagnostics.push(Diagnostic::warning(
            "tags",
            "no tags; tags improve discovery",
        ));
    }

    if let Some(pattern) = asset.fields.get("model_pattern")
        && !pattern.trim().is_empty()
        && let Err(error) = Regex::new(pattern)
    {
        diagnostics.push(Diagnostic::error(
            "model_pattern",
            format!("model pattern is not a valid regular expression: {error}"),
        ));
    }

    match asset.kind {
        Kind::Agent => {
            if asset
                .fields
                .get("tools")
                .is_some_and(|tools| tools.trim().is_empty())
            {
                diagnostics.push(Diagnostic::warning("tools", "tools is present but empty"));
            }
        }
        Kind::Rule => {
            if asset
                .fields
                .get("globs")
                .is_some_and(|globs| globs.trim().is_empty())
            {
                diagnostics.push(Diagnostic::warning("globs", "globs is present but empty"));
            }
            if let Some(value) = asset.fields.get("alwaysApply")
                && !matches!(value.trim(), "true" | "false")
            {
                diagnostics.push(Diagnostic::warning(
                    "alwaysApply",
                    "alwaysApply should be true or false",
                ));
            }
        }
        _ => {}
    }

    Report {
        diagnostics,
        errors: 0,
        warnings: 0,
    }
    .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::{Asset, Fingerprint, Kind};
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::SystemTime;

    fn asset(kind: Kind, name: &str, description: &str, body: &str) -> Asset {
        let mut fields = BTreeMap::new();
        if !name.is_empty() {
            fields.insert("name".into(), name.into());
        }
        if !description.is_empty() {
            fields.insert("description".into(), description.into());
        }
        Asset {
            path: PathBuf::from("/tmp/skills/demo-skill/SKILL.md"),
            kind,
            source: "/tmp/skills".into(),
            name: name.into(),
            description: description.into(),
            tags: Vec::new(),
            fields,
            body: body.into(),
            modified: Some(SystemTime::now()),
            size: Some(body.len() as u64),
            fingerprint: Fingerprint::default(),
        }
    }

    #[test]
    fn valid_skill_has_no_errors() {
        let asset = asset(
            Kind::Skill,
            "demo-skill",
            "Use when the demo needs a runbook",
            "# Demo\n\nA sufficiently detailed body for the skill.",
        );
        let report = lint(&asset, &LintCfg::default());
        assert!(report.valid(), "{:?}", report.diagnostics);
    }

    #[test]
    fn missing_name_is_an_error_for_skills() {
        let asset = asset(Kind::Skill, "", "Use when", "# Body\n\nEnough detail here.");
        let report = lint(&asset, &LintCfg::default());
        assert!(!report.valid());
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "name" && d.severity == Severity::Error)
        );
    }

    #[test]
    fn invalid_model_pattern_is_an_error() {
        let mut asset = asset(
            Kind::Skill,
            "demo-skill",
            "Use when",
            "# Body\n\nEnough detail here.",
        );
        asset.fields.insert("model_pattern".into(), "(".into());
        let report = lint(&asset, &LintCfg::default());
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "model_pattern" && d.severity == Severity::Error)
        );
    }

    #[test]
    fn limits_and_reserved_words_are_configurable() {
        let cfg = LintCfg {
            max_name: 4,
            reserved: vec!["demo".into()],
            ..LintCfg::default()
        };
        let asset = asset(
            Kind::Skill,
            "demo-skill",
            "Use when",
            "# Body\n\nEnough detail here.",
        );
        let report = lint(&asset, &cfg);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "name" && d.message.contains("limit"))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "name" && d.message.contains("reserved"))
        );
    }

    #[test]
    fn flat_skills_do_not_get_a_directory_mismatch_warning() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("flat.md");
        std::fs::write(
            &path,
            "---\nname: flat\ndescription: Use when flat\ntags: test\n---\n\nA sufficiently detailed body for the flat skill.",
        )
        .unwrap();
        let asset = Asset::load(&path, Kind::Skill, &directory.path().to_string_lossy()).unwrap();
        let report = lint(&asset, &LintCfg::default());
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("does not match")),
            "{:?}",
            report.diagnostics
        );
    }

    #[test]
    fn description_is_not_required_for_rules_but_body_is() {
        let mut asset = asset(Kind::Rule, "", "", "");
        asset.fields.insert("description".into(), "".into());
        let report = lint(&asset, &LintCfg::default());
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "body" && d.severity == Severity::Error)
        );
    }
}
