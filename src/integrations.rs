//! Known agent-tool layouts.
//!
//! Each integration contributes user and project roots for the asset kinds it
//! supports. The paths intentionally mirror the tools' documented discovery
//! roots; a missing root is harmless and simply produces no assets.

use std::path::PathBuf;

use crate::asset::Kind;
use crate::config::Source;

#[derive(Clone, Copy, Debug)]
pub struct Integration {
    pub id: &'static str,
    pub name: &'static str,
    pub user_bases: &'static [&'static str],
    pub project_bases: &'static [&'static str],
    pub kinds: &'static [Kind],
}

impl Integration {
    /// Subdirectory for `kind` under each user/project base, or `None` when
    /// this integration does not support that asset kind.
    pub fn dir_for(&self, kind: Kind) -> Option<&'static str> {
        if !self.kinds.contains(&kind) {
            return None;
        }
        match (self.id, kind) {
            // Pi prompt templates live in `prompts/` rather than `commands/`;
            // their YAML frontmatter (`description`, `argument-hint`) and
            // Markdown body are compatible with Arsenal Command lint.
            ("pi", Kind::Command) => Some("prompts"),
            _ => Some(kind.plural()),
        }
    }
}

pub const INTEGRATIONS: &[Integration] = &[
    Integration {
        id: "omp",
        name: "OMP",
        user_bases: &["~/.omp/agent"],
        project_bases: &["./.omp"],
        kinds: &[Kind::Skill, Kind::Agent, Kind::Command, Kind::Rule],
    },
    Integration {
        id: "claude",
        name: "Claude Code",
        user_bases: &["~/.claude"],
        project_bases: &["./.claude"],
        kinds: &[Kind::Skill, Kind::Agent, Kind::Command, Kind::Rule],
    },
    Integration {
        id: "opencode",
        name: "OpenCode",
        user_bases: &["~/.config/opencode"],
        project_bases: &["./.opencode"],
        kinds: &[Kind::Skill, Kind::Agent, Kind::Command],
    },
    Integration {
        id: "codex",
        name: "Codex",
        user_bases: &["~/.codex"],
        project_bases: &["./.codex"],
        kinds: &[Kind::Skill],
    },
    Integration {
        id: "pi",
        name: "Pi",
        user_bases: &["~/.pi/agent"],
        project_bases: &["./.pi"],
        kinds: &[Kind::Skill, Kind::Command],
    },
    Integration {
        id: "gemini",
        name: "Gemini CLI",
        user_bases: &["~/.gemini"],
        project_bases: &["./.gemini"],
        kinds: &[Kind::Skill],
    },
    Integration {
        id: "agents",
        name: "Agents",
        user_bases: &["~/.agents", "~/.agent"],
        project_bases: &["./.agents", "./.agent"],
        kinds: &[Kind::Skill, Kind::Agent, Kind::Command, Kind::Rule],
    },
    Integration {
        id: "github",
        name: "GitHub",
        user_bases: &[],
        project_bases: &["./.github"],
        kinds: &[Kind::Skill],
    },
];

/// Resolve an integration by id or display name (case-insensitive).
pub fn find(id: &str) -> Option<Integration> {
    let needle = id.trim().to_ascii_lowercase();
    INTEGRATIONS.iter().copied().find(|integration| {
        integration.id.eq_ignore_ascii_case(&needle)
            || integration.name.eq_ignore_ascii_case(&needle)
            || integration
                .name
                .replace(' ', "-")
                .eq_ignore_ascii_case(&needle)
    })
}

/// Comma-separated integration ids for error messages.
pub fn ids() -> String {
    INTEGRATIONS
        .iter()
        .map(|integration| integration.id)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every documented integration root, as a labeled source.
pub fn sources() -> Vec<Source> {
    sources_for_base(|_| true)
}

/// Integration roots whose base directory exists on disk, as a labeled source.
/// Used for default configuration so a fresh install does not list absent tools.
pub fn existing_sources() -> Vec<Source> {
    sources()
        .into_iter()
        .filter(|source| {
            let base = source
                .path
                .rsplit_once('/')
                .map(|(base, _)| base)
                .unwrap_or(&source.path);
            crate::config::expand_path(base).is_dir()
        })
        .collect()
}

/// True only for exact documented integration roots (user or project bases),
/// matching both the configured path and its expanded filesystem path.
pub fn is_documented_source(source: &Source) -> bool {
    INTEGRATIONS.iter().any(|integration| {
        if !integration.kinds.contains(&source.kind) {
            return false;
        }
        let Some(dir) = integration.dir_for(source.kind) else {
            return false;
        };
        integration
            .user_bases
            .iter()
            .chain(integration.project_bases.iter())
            .any(|base| {
                let path = format!("{base}/{dir}");
                source.path == path || source.resolved() == crate::config::expand_path(&path)
            })
    })
}

fn sources_for_base(mut include_base: impl FnMut(&str) -> bool) -> Vec<Source> {
    let mut sources = Vec::new();
    for integration in INTEGRATIONS {
        for base in integration
            .user_bases
            .iter()
            .chain(integration.project_bases.iter())
        {
            if !include_base(base) {
                continue;
            }
            for kind in integration.kinds {
                let Some(dir) = integration.dir_for(*kind) else {
                    continue;
                };
                let mut source = Source::new(*kind, format!("{base}/{dir}"));
                source.label = Some(integration.name.to_string());
                sources.push(source);
            }
        }
    }
    sources
}

/// Infer the integration name for an existing source path. Custom paths still
/// have no label.
pub fn label_for_path(path: &str) -> Option<&'static str> {
    let normalized = format!("/{}", path.replace('\\', "/"));
    let normalized = normalized.trim_end_matches('/');
    if normalized.contains("/.omp/agent/") || normalized.contains("/.omp/") {
        Some("OMP")
    } else if normalized.contains("/.claude/") {
        Some("Claude Code")
    } else if normalized.contains("/.config/opencode/") || normalized.contains("/.opencode/") {
        Some("OpenCode")
    } else if normalized.contains("/.codex/") {
        Some("Codex")
    } else if normalized.contains("/.pi/") {
        Some("Pi")
    } else if normalized.contains("/.gemini/") {
        Some("Gemini CLI")
    } else if normalized.contains("/.agents/") || normalized.contains("/.agent/") {
        Some("Agents")
    } else if normalized.contains("/.github/") {
        Some("GitHub")
    } else {
        None
    }
}

#[derive(Clone, Debug)]
pub struct IntegrationRoot {
    pub integration: Integration,
    pub kind: Kind,
    pub path: PathBuf,
    pub exists: bool,
}

/// Paths shown by `arsenal integrations`.
pub fn roots() -> Vec<IntegrationRoot> {
    let mut roots = Vec::new();
    for integration in INTEGRATIONS {
        for base in integration
            .user_bases
            .iter()
            .chain(integration.project_bases.iter())
        {
            for kind in integration.kinds {
                let Some(dir) = integration.dir_for(*kind) else {
                    continue;
                };
                let path = crate::config::expand_path(&format!("{base}/{dir}"));
                let exists = path.is_dir();
                roots.push(IntegrationRoot {
                    integration: *integration,
                    kind: *kind,
                    path,
                    exists,
                });
            }
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integration_sources_are_labeled_and_unique() {
        let sources = sources();
        assert!(sources.iter().any(|source| {
            source.label.as_deref() == Some("OpenCode")
                && source.kind == Kind::Skill
                && source.path == "~/.config/opencode/skills"
        }));
        assert!(sources.iter().any(|source| {
            source.label.as_deref() == Some("Claude Code")
                && source.kind == Kind::Command
                && source.path == "~/.claude/commands"
        }));
        let mut seen = std::collections::BTreeSet::new();
        for source in sources {
            assert!(seen.insert((source.kind, source.path)));
        }
    }

    #[test]
    fn labels_are_inferred_from_common_paths() {
        assert_eq!(label_for_path("~/.omp/agent/skills"), Some("OMP"));
        assert_eq!(label_for_path("./.claude/agents"), Some("Claude Code"));
        assert_eq!(
            label_for_path("~/.config/opencode/commands"),
            Some("OpenCode")
        );
        assert_eq!(label_for_path("~/.codex/skills"), Some("Codex"));
        assert_eq!(label_for_path("~/.pi/agent/skills"), Some("Pi"));
        assert_eq!(label_for_path("./.pi/skills"), Some("Pi"));
        assert_eq!(label_for_path("./.github/skills"), Some("GitHub"));
        assert_eq!(label_for_path("~/custom/skills"), None);
    }

    #[test]
    fn pi_integration_supports_user_and_project_skills_and_prompts() {
        let pi = find("pi").unwrap();
        assert_eq!(pi.name, "Pi");
        assert_eq!(pi.user_bases, &["~/.pi/agent"]);
        assert_eq!(pi.project_bases, &["./.pi"]);
        assert!(pi.kinds.contains(&Kind::Skill));
        assert!(pi.kinds.contains(&Kind::Command));
        assert_eq!(pi.dir_for(Kind::Skill), Some("skills"));
        assert_eq!(pi.dir_for(Kind::Command), Some("prompts"));
        assert_eq!(pi.dir_for(Kind::Rule), None);
        assert!(sources().iter().any(|source| {
            source.kind == Kind::Skill
                && source.path == "~/.pi/agent/skills"
                && source.label.as_deref() == Some("Pi")
        }));
        assert!(sources().iter().any(|source| {
            source.kind == Kind::Command
                && source.path == "~/.pi/agent/prompts"
                && source.label.as_deref() == Some("Pi")
        }));
        assert!(roots().iter().any(|root| {
            root.integration.id == "pi"
                && root.kind == Kind::Command
                && root.path.ends_with(".pi/agent/prompts")
        }));
    }

    #[test]
    fn existing_sources_include_only_present_bases() {
        let filtered = sources_for_base(|base| base == "~/.pi/agent");
        assert!(!filtered.is_empty());
        assert!(
            filtered
                .iter()
                .all(|source| source.path.starts_with("~/.pi/agent/"))
        );
        assert!(
            filtered
                .iter()
                .any(|source| source.path == "~/.pi/agent/prompts")
        );
        let existing = existing_sources();
        for integration in INTEGRATIONS {
            for base in integration
                .user_bases
                .iter()
                .chain(integration.project_bases.iter())
            {
                let should_exist = crate::config::expand_path(base).is_dir();
                let present = existing.iter().any(|source| {
                    source.label.as_deref() == Some(integration.name)
                        && source.path.starts_with(&format!("{base}/"))
                });
                assert_eq!(present, should_exist, "base {base}");
            }
        }
    }

    #[test]
    fn documented_sources_match_only_integration_roots() {
        let pi_user = Source::new(Kind::Skill, "~/.pi/agent/skills");
        let pi_prompts = Source::new(Kind::Command, "~/.pi/agent/prompts");
        let project = Source::new(Kind::Skill, "./.pi/skills");
        let custom = Source::new(Kind::Skill, "~/custom/skills");
        let wrong_kind = Source::new(Kind::Agent, "~/.pi/agent/skills");
        assert!(is_documented_source(&pi_user));
        assert!(is_documented_source(&pi_prompts));
        assert!(is_documented_source(&project));
        assert!(!is_documented_source(&custom));
        assert!(!is_documented_source(&wrong_kind));
    }

    #[test]
    fn find_matches_id_and_display_name() {
        assert_eq!(find("claude").unwrap().id, "claude");
        assert_eq!(find("Claude Code").unwrap().id, "claude");
        assert!(find("open-code").is_none());
        assert!(find("opencode").is_some());
        assert!(find("nope").is_none());
    }
}
