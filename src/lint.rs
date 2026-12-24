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

    validate_languages(&asset.fields, &mut diagnostics);
    validate_principles(&asset.fields, &mut diagnostics);
    validate_tasks(&asset.fields, &mut diagnostics);
    validate_globs(&asset.fields, &mut diagnostics);
    validate_skill_spec(asset, &mut diagnostics);

    Report {
        diagnostics,
        errors: 0,
        warnings: 0,
    }
    .finish()
}

fn split_terms(value: &str) -> Vec<&str> {
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|term| !term.is_empty())
        .collect()
}

fn validate_skill_spec(asset: &Asset, diagnostics: &mut Vec<Diagnostic>) {
    if asset.kind != Kind::Skill {
        return;
    }
    for field in ["license", "metadata", "allowed-tools"] {
        if let Some(value) = asset.fields.get(field)
            && value.trim().is_empty()
        {
            diagnostics.push(Diagnostic::warning(
                field,
                format!("{field} is present but empty"),
            ));
        }
    }
    if let Some(value) = asset.fields.get("compatibility") {
        let value = value.trim();
        if value.is_empty() {
            diagnostics.push(Diagnostic::warning(
                "compatibility",
                "compatibility is present but empty",
            ));
        } else if value.chars().count() > 500 {
            diagnostics.push(Diagnostic::error(
                "compatibility",
                format!(
                    "compatibility is {} characters; the limit is 500",
                    value.chars().count()
                ),
            ));
        }
    }
    let lines = asset.body.lines().count();
    if lines > 500 {
        diagnostics.push(Diagnostic::warning(
            "body",
            format!(
                "SKILL.md body is {lines} lines; keep it under 500 lines and move detail to references/"
            ),
        ));
    }
    if !asset.is_bundle() {
        return;
    }
    let Some(directory) = asset.path.parent() else {
        return;
    };
    let reference = Regex::new(r"(?:references|scripts|assets)/[A-Za-z0-9._/-]+")
        .expect("static reference regex");
    let mut seen = HashSet::new();
    for found in reference.find_iter(&asset.body).map(|found| found.as_str()) {
        let path = found.trim_end_matches(['.', ',', ';', ':', ')', ']', '`']);
        if path.is_empty() || !seen.insert(path.to_string()) {
            continue;
        }
        if !directory.join(path).exists() {
            diagnostics.push(Diagnostic::warning(
                "body",
                format!("referenced file `{path}` does not exist"),
            ));
        }
    }
}

fn validate_languages(
    fields: &std::collections::BTreeMap<String, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for key in ["languages", "language"] {
        let Some(value) = fields.get(key) else {
            continue;
        };
        let terms = split_terms(value);
        if terms.is_empty() {
            diagnostics.push(Diagnostic::warning(
                key,
                format!("{key} is present but empty"),
            ));
            continue;
        }
        let mut seen = HashSet::new();
        for term in terms {
            if !crate::context::is_known_language(term) {
                diagnostics.push(Diagnostic::warning(
                    key,
                    format!("unknown language `{term}`"),
                ));
            }
            let canonical = crate::context::canonical_language(term);
            if !seen.insert(canonical.clone()) {
                diagnostics.push(Diagnostic::warning(
                    key,
                    format!("duplicate language `{canonical}`"),
                ));
            }
        }
    }
}

fn validate_principles(
    fields: &std::collections::BTreeMap<String, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for key in ["principles", "principle"] {
        let Some(value) = fields.get(key) else {
            continue;
        };
        let terms = split_terms(value);
        if terms.is_empty() {
            diagnostics.push(Diagnostic::warning(
                key,
                format!("{key} is present but empty"),
            ));
            continue;
        }
        let mut seen = HashSet::new();
        for term in terms {
            if !crate::context::is_known_principle(term) {
                diagnostics.push(Diagnostic::warning(
                    key,
                    format!("unknown principle `{term}`"),
                ));
            }
            let canonical = crate::context::canonical_principle(term);
            if !seen.insert(canonical.clone()) {
                diagnostics.push(Diagnostic::warning(
                    key,
                    format!("duplicate principle `{canonical}`"),
                ));
            }
        }
    }
}

fn validate_tasks(
    fields: &std::collections::BTreeMap<String, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for key in ["tasks", "task"] {
        let Some(value) = fields.get(key) else {
            continue;
        };
        let terms = split_terms(value);
        if terms.is_empty() {
            diagnostics.push(Diagnostic::warning(
                key,
                format!("{key} is present but empty"),
            ));
            continue;
        }
        let mut seen = HashSet::new();
        for term in terms {
            let normalized = term.to_lowercase();
            if !seen.insert(normalized.clone()) {
                diagnostics.push(Diagnostic::warning(
                    key,
                    format!("duplicate task `{normalized}`"),
                ));
            }
        }
    }
}

fn validate_globs(
    fields: &std::collections::BTreeMap<String, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for key in ["applies_to", "globs"] {
        let Some(value) = fields.get(key) else {
            continue;
        };
        let patterns: Vec<&str> = value
            .split(',')
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty())
            .collect();
        if patterns.is_empty() {
            diagnostics.push(Diagnostic::warning(
                key,
                format!("{key} is present but empty"),
            ));
            continue;
        }
        for pattern in patterns {
            if !crate::context::glob_is_valid(pattern) {
                diagnostics.push(Diagnostic::warning(
                    key,
                    format!("invalid glob pattern `{pattern}`"),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::{Asset, Kind};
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
            fingerprint: 0,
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

    fn routed_skill() -> Asset {
        let mut asset = asset(
            Kind::Skill,
            "demo-skill",
            "Use when the demo needs a runbook",
            "# Demo\n\nA sufficiently detailed body for the skill.",
        );
        asset.fields.insert("tags".into(), "rust, review".into());
        asset
    }

    #[test]
    fn valid_structured_routing_metadata_adds_no_diagnostics() {
        let mut asset = routed_skill();
        asset.fields.insert("languages".into(), "rust".into());
        asset.fields.insert("tasks".into(), "review, audit".into());
        asset.fields.insert("applies_to".into(), "**/*.rs".into());
        let report = lint(&asset, &LintCfg::default());
        assert!(
            report.diagnostics.iter().all(|d| !matches!(
                d.field.as_str(),
                "language"
                    | "languages"
                    | "principle"
                    | "principles"
                    | "task"
                    | "tasks"
                    | "applies_to"
                    | "globs"
            )),
            "{:?}",
            report.diagnostics
        );
    }

    #[test]
    fn unknown_language_and_principle_warn() {
        let mut asset = routed_skill();
        asset
            .fields
            .insert("language".into(), "zzz-not-a-language".into());
        asset
            .fields
            .insert("principle".into(), "zzz-not-a-principle".into());
        let report = lint(&asset, &LintCfg::default());
        assert_eq!(report.errors, 0);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "language"
                    && d.message == "unknown language `zzz-not-a-language`")
        );
        assert!(
            report.diagnostics.iter().any(|d| d.field == "principle"
                && d.message == "unknown principle `zzz-not-a-principle`")
        );
    }

    #[test]
    fn duplicate_language_principle_and_task_warn() {
        let mut asset = routed_skill();
        asset.fields.insert("languages".into(), "RUST, rust".into());
        asset
            .fields
            .insert("principles".into(), "KISS, kiss".into());
        asset.fields.insert("tasks".into(), "Review, review".into());
        let report = lint(&asset, &LintCfg::default());
        assert_eq!(report.errors, 0);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "languages" && d.message.starts_with("duplicate language"))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "principles" && d.message.starts_with("duplicate principle"))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "tasks" && d.message == "duplicate task `review`")
        );
    }

    #[test]
    fn skill_spec_optional_fields_validate() {
        let mut asset = routed_skill();
        asset.fields.insert("license".into(), "MIT".into());
        asset.fields.insert("compatibility".into(), "x".repeat(501));
        asset.fields.insert("allowed-tools".into(), "  ".into());
        asset.fields.insert("metadata".into(), "".into());
        let report = lint(&asset, &LintCfg::default());
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "compatibility" && d.severity == Severity::Error)
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "allowed-tools" && d.severity == Severity::Warning)
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "metadata" && d.severity == Severity::Warning)
        );
    }

    #[test]
    fn skill_progressive_disclosure_and_references_warn() {
        let directory = tempfile::tempdir().unwrap();
        let skill_dir = directory.path().join("demo");
        std::fs::create_dir_all(skill_dir.join("references")).unwrap();
        std::fs::write(skill_dir.join("references/present.md"), "present").unwrap();
        let mut body = String::from("# Demo\n\n");
        for index in 0..501 {
            body.push_str(&format!("line {index}\n"));
        }
        body.push_str("See references/present.md and references/missing.md.\n");
        let path = skill_dir.join("SKILL.md");
        std::fs::write(
            &path,
            format!(
                "---\nname: demo\ndescription: Use when testing skill lint\ntags: demo\n---\n\n{body}"
            ),
        )
        .unwrap();
        let asset = Asset::load(&path, Kind::Skill, &directory.path().to_string_lossy()).unwrap();
        let report = lint(&asset, &LintCfg::default());
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "body" && d.message.contains("500 lines"))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.message.contains("references/missing.md"))
        );
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|d| d.message.contains("references/present.md"))
        );
    }

    #[test]
    fn invalid_and_empty_globs_warn_without_error() {
        let mut asset = routed_skill();
        asset.fields.insert("applies_to".into(), "[".into());
        asset.fields.insert("globs".into(), String::new());
        let report = lint(&asset, &LintCfg::default());
        assert_eq!(report.errors, 0);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "applies_to" && d.message == "invalid glob pattern `[`")
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.field == "globs" && d.message == "globs is present but empty")
        );
    }
}
