//! Arsenal — a terminal UI for agent skills, agents, commands, and rules.

mod ai;
mod app;
mod asset;
mod bundled;
mod config;
mod context;
mod editor;
mod history;
mod install;
mod integrations;
mod keys;
mod lint;
mod mcp;
mod prompt;
mod runs;
mod search;
mod suggest;
mod sync;
mod transfer;
mod ui;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::Engine;
use clap::{Parser, Subcommand};
use crossterm::event::{self, Event};
use fuzzy_matcher::skim::SkimMatcherV2;
use ratatui::DefaultTerminal;
use serde::Serialize;

use crate::app::{App, Effect};
use crate::asset::{Asset, Kind};
use crate::config::{Config, Level, Source};
use crate::search::SortMode;

#[derive(Parser)]
#[command(
    name = "arsenal",
    version,
    about = "Terminal UI for cataloging, searching, and authoring agent skills, agents, commands, and rules",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Configuration file [default: ~/.config/arsenal/config.toml]
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Replace configured sources with KIND=PATH (repeatable)
    #[arg(long = "root", global = true, value_name = "KIND=PATH")]
    roots: Vec<String>,

    /// Initial fuzzy search query (`#tag` filters tags)
    #[arg(long, global = true, value_name = "QUERY")]
    query: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Print assets without launching the TUI
    List {
        /// Emit JSON (one object per asset) for scripting
        #[arg(long)]
        json: bool,
        /// Restrict to one kind: skill, agent, command, rule, snippet
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Sort order: kind, name, modified, path
        #[arg(long, value_name = "MODE", default_value = "kind")]
        sort: String,
        /// Search document bodies in addition to names, tags, and descriptions
        #[arg(long)]
        content: bool,
    },
    /// Clone a skill or other asset from GitHub/git into a source root
    Install {
        /// GitHub repository, tree, or blob URL, or owner/repo
        source: String,
        /// Asset kind: skill, agent, command, rule, snippet
        #[arg(long, value_name = "KIND", default_value = "skill")]
        kind: String,
        /// Destination root (default: first configured source for the kind)
        #[arg(long, value_name = "PATH")]
        dest: Option<PathBuf>,
        /// Destination integration id (repeatable; `all` targets every supporting integration)
        #[arg(long, value_name = "ID")]
        integration: Vec<String>,
        /// Override the installed name
        #[arg(long)]
        name: Option<String>,
        /// Git branch, tag, or commit
        #[arg(long = "ref", value_name = "REF")]
        reference: Option<String>,
        /// Path inside the repository
        #[arg(long, value_name = "PATH")]
        subdir: Option<String>,
        /// Replace an existing destination (moves it to trash)
        #[arg(long)]
        force: bool,
    },
    /// Serve assets to an AI agent over the Model Context Protocol (stdio)
    Mcp {
        #[command(subcommand)]
        action: Option<McpAction>,
    },
    /// Remove an installed asset (moves it to trash by default)
    Remove {
        /// Asset name or path; omit to choose interactively
        asset: Option<String>,
        /// Restrict removal to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Permanently delete instead of moving to trash
        #[arg(long)]
        purge: bool,
    },
    /// Validate assets against their kind's conventions
    Lint {
        /// Asset name, path, or fuzzy query (omit to validate all)
        query: Option<String>,
        /// Restrict to one kind: skill, agent, command, rule, snippet
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Emit JSON lines
        #[arg(long)]
        json: bool,
        /// Treat warnings as failures
        #[arg(long)]
        strict: bool,
    },
    /// Show snapshot history for an asset
    History {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Emit JSON lines
        #[arg(long)]
        json: bool,
    },
    /// Diff a snapshot against the working tree or another snapshot
    Diff {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Old version (default: newest snapshot)
        #[arg(long, value_name = "N")]
        from: Option<u32>,
        /// New version (default: working tree)
        #[arg(long, value_name = "N")]
        to: Option<u32>,
    },
    /// Restore an asset from a snapshot
    Restore {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Version number to restore
        #[arg(long, value_name = "N")]
        version: u32,
    },
    /// Export an asset as a zip archive or directory
    Export {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Destination directory or file (default: current directory)
        #[arg(long, value_name = "PATH")]
        to: Option<PathBuf>,
        /// Output format: zip or dir
        #[arg(long, value_name = "FORMAT", default_value = "zip")]
        format: String,
        /// Replace an existing destination
        #[arg(long)]
        force: bool,
    },
    /// Import skills or flat assets from a directory, Markdown file, or zip
    Import {
        /// Source directory, Markdown file, or zip
        path: PathBuf,
        /// Asset kind: skill, agent, command, rule, snippet
        #[arg(long, value_name = "KIND", default_value = "skill")]
        kind: String,
        /// Destination root (default: first configured source for the kind)
        #[arg(long, value_name = "PATH")]
        dest: Option<PathBuf>,
        /// Destination integration id (repeatable; `all` targets every supporting integration)
        #[arg(long, value_name = "ID")]
        integration: Vec<String>,
        /// Conflict policy: skip, overwrite, rename
        #[arg(long, value_name = "POLICY", default_value = "skip")]
        on_conflict: String,
        /// Report what would happen without writing
        #[arg(long)]
        dry_run: bool,
        /// Import even when lint reports errors
        #[arg(long)]
        allow_invalid: bool,
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// Run a skill against an OpenAI-compatible model and record telemetry
    Test {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Model identifier (default: [ai].model)
        #[arg(long)]
        model: Option<String>,
        /// User message for the test
        #[arg(long)]
        message: String,
        /// Placeholder value, e.g. --arg ARGUMENTS=tests
        #[arg(long = "arg", value_name = "KEY=VALUE")]
        args: Vec<String>,
        /// Emit one JSON object instead of text
        #[arg(long)]
        json: bool,
        /// Do not print streamed chunks
        #[arg(long)]
        no_stream: bool,
    },
    /// List recorded test runs for an asset
    Runs {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Emit JSON lines
        #[arg(long)]
        json: bool,
    },
    /// Uninstall Arsenal itself
    Uninstall,
    /// Rank installed assets for a prompt
    Suggest {
        /// Prompt text (multiple words may be passed as separate arguments)
        #[arg(required = true, num_args = 1.., value_name = "PROMPT")]
        prompt: Vec<String>,
        /// Restrict to one kind: skill, agent, command, rule, snippet, or all
        #[arg(long, value_name = "KIND", default_value = "skill")]
        kind: String,
        /// Maximum number of suggestions (1-50)
        #[arg(long, value_name = "N", default_value_t = 5)]
        limit: usize,
        /// Language context for matching (repeatable)
        #[arg(long = "language", value_name = "LANG")]
        language: Vec<String>,
        /// Principle context for matching (repeatable)
        #[arg(long = "principle", value_name = "NAME")]
        principle: Vec<String>,
        /// Workspace path context; language is detected from paths (repeatable)
        #[arg(long = "path", value_name = "PATH")]
        path: Vec<PathBuf>,
        /// Add changed files from the current git workspace to path context
        #[arg(long)]
        changed: bool,
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// Print agent instructions for using skill discovery
    Instructions {
        /// Integration whose instruction file hint to tailor (e.g. claude, omp)
        #[arg(long, value_name = "ID")]
        integration: Option<String>,
    },
    /// Create a new asset from a template
    New {
        /// Asset kind: skill, agent, command, rule, snippet
        #[arg(value_name = "KIND")]
        kind: String,
        /// Asset name
        #[arg(value_name = "NAME")]
        name: String,
        /// Description written into frontmatter
        #[arg(long, value_name = "TEXT", default_value = "")]
        description: String,
        /// Destination integration id: omp, claude, opencode, codex, pi, gemini, agents
        #[arg(long, value_name = "ID")]
        integration: Option<String>,
        /// Destination root (mutually exclusive with --integration)
        #[arg(long, value_name = "PATH")]
        dest: Option<PathBuf>,
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// Open an existing asset in the configured editor
    Edit {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
    },
    /// Find assets with identical content across sources
    Duplicates {
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// Synchronize an asset into one or more destinations
    Sync {
        /// Asset name or path
        asset: String,
        /// Restrict to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Source path to disambiguate when duplicate asset names exist
        #[arg(long = "from", value_name = "PATH")]
        from: Option<PathBuf>,
        /// Destination integration id (repeatable; `all` targets every supporting integration)
        #[arg(long, value_name = "ID")]
        integration: Vec<String>,
        /// Destination root (repeatable)
        #[arg(long, value_name = "PATH")]
        dest: Vec<PathBuf>,
        /// Conflict policy: skip, overwrite, rename
        #[arg(long, value_name = "POLICY", default_value = "skip")]
        on_conflict: String,
        /// Report what would happen without writing
        #[arg(long)]
        dry_run: bool,
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// Open the bundled skill picker in the TUI
    Setup,
    /// Install Arsenal's bundled skills into agent integrations
    Bundled {
        /// List bundled skill destinations and status instead of installing
        #[arg(long, alias = "status")]
        list: bool,
        /// Integration id (repeatable; `all` targets every supporting integration)
        #[arg(long, value_name = "ID")]
        integration: Vec<String>,
        /// Destination skills root (mutually exclusive with --integration)
        #[arg(long, value_name = "PATH")]
        dest: Option<PathBuf>,
        /// Overwrite an existing copy
        #[arg(long)]
        force: bool,
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// List supported agent-tool integration roots
    Integrations {
        /// Emit JSON (one object per root) for scripting
        #[arg(long)]
        json: bool,
    },
    /// Inspect or initialize the configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage extra source folders (.sources.toml overlay)
    Sources {
        #[command(subcommand)]
        action: SourcesAction,
    },
}

#[derive(Subcommand)]
enum SourcesAction {
    /// List effective sources
    List {
        /// Emit JSON for scripting
        #[arg(long)]
        json: bool,
        /// Include missing integration roots hidden by default
        #[arg(long)]
        all: bool,
    },
    /// Remove missing documented integration roots from config files
    Prune {
        /// Report what would be removed without writing files
        #[arg(long)]
        dry_run: bool,
        /// Emit JSON for scripting
        #[arg(long)]
        json: bool,
    },
    /// Add an existing folder as a source
    Add {
        /// Directory to scan
        path: String,
        /// Asset kind: skill, agent, command, rule, snippet
        #[arg(long, value_name = "KIND", default_value = "skill")]
        kind: String,
    },
    /// Remove a source added with `sources add`
    Remove {
        /// Directory path used when adding
        path: String,
        /// Restrict removal to one kind
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
    },
}

#[derive(Subcommand)]
enum McpAction {
    /// Check configuration and source roots without starting the server
    Health {
        /// Emit JSON for scripting
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the configuration file path
    Path,
    /// Write a commented default configuration
    Init {
        /// Overwrite an existing file
        #[arg(long)]
        force: bool,
    },
    /// Parse the configuration and report warnings
    Validate,
}

fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli) {
        eprintln!("arsenal: {error:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let config_path = config::config_path(cli.config.as_deref());
    match cli.command {
        Some(Command::Integrations { json }) => integrations_command(json),
        Some(Command::Config { action }) => config_command(&action, &config_path),
        Some(Command::Sources { action }) => sources_command(&action, &config_path, &cli.roots),
        Some(Command::List {
            json,
            kind,
            sort,
            content,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let kind = match kind {
                Some(value) => Some(Kind::parse_loose(&value).ok_or_else(|| {
                    anyhow::anyhow!("unknown kind `{value}` (skill, agent, command, rule, snippet)")
                })?),
                None => None,
            };
            let sort = SortMode::parse(&sort).ok_or_else(|| {
                anyhow::anyhow!("unknown sort `{sort}` (kind, name, modified, path)")
            })?;
            list_assets(
                &cfg,
                cli.query.as_deref().unwrap_or(""),
                kind,
                sort,
                content || cfg.search.content,
                json,
            )
        }
        Some(Command::Install {
            source,
            kind,
            dest,
            integration,
            name,
            reference,
            subdir,
            force,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let kind = Kind::parse_loose(&kind).ok_or_else(|| {
                anyhow::anyhow!("unknown kind `{kind}` (skill, agent, command, rule, snippet)")
            })?;
            let destinations = resolve_cli_destinations(&cfg, kind, dest, &integration, true)?;
            let request = install::Request {
                url: source,
                kind,
                dest: destinations[0].clone(),
                name,
                reference,
                subdir,
                force,
                trash_dir: None,
            };
            let installed = install::install_many(&request, &destinations)?;
            for item in installed {
                println!(
                    "installed {} `{}` ({} file(s)) -> {}",
                    item.kind.as_str(),
                    item.name,
                    item.files,
                    item.path.display()
                );
            }
            Ok(())
        }
        Some(Command::Remove { asset, kind, purge }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let kind = match kind {
                Some(value) => Some(Kind::parse_loose(&value).ok_or_else(|| {
                    anyhow::anyhow!("unknown kind `{value}` (skill, agent, command, rule, snippet)")
                })?),
                None => None,
            };
            remove_asset(&cfg, asset.as_deref(), kind, purge)
        }
        Some(Command::Lint {
            query,
            kind,
            json,
            strict,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            lint_command(&cfg, query.as_deref(), parse_kind(kind)?, json, strict)
        }
        Some(Command::History { asset, kind, json }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            history_command(&cfg, &asset, parse_kind(kind)?, json)
        }
        Some(Command::Diff {
            asset,
            kind,
            from,
            to,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            diff_command(&cfg, &asset, parse_kind(kind)?, from, to)
        }
        Some(Command::Restore {
            asset,
            kind,
            version,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            restore_command(&cfg, &asset, parse_kind(kind)?, version)
        }
        Some(Command::Export {
            asset,
            kind,
            to,
            format,
            force,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            export_command(&cfg, &asset, parse_kind(kind)?, to, &format, force)
        }
        Some(Command::Import {
            path,
            kind,
            dest,
            integration,
            on_conflict,
            dry_run,
            allow_invalid,
            json,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let kind =
                parse_kind(Some(kind))?.ok_or_else(|| anyhow::anyhow!("--kind is required"))?;
            let destinations = resolve_cli_destinations(&cfg, kind, dest, &integration, true)?;
            let sources: Vec<Source> = destinations
                .iter()
                .map(|path| Source::new(kind, path.to_string_lossy().into_owned()))
                .collect();
            import_command(
                &cfg,
                &path,
                kind,
                &sources,
                &on_conflict,
                dry_run,
                allow_invalid,
                json,
            )
        }
        Some(Command::Suggest {
            prompt,
            kind,
            limit,
            language,
            principle,
            path,
            changed,
            json,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let request = context::ContextRequest {
                languages: language,
                principles: principle,
                paths: path,
                changed,
            };
            let cwd = std::env::current_dir()?;
            let resolved = context::resolve(&cwd, &request);
            suggest_command(&cfg, &prompt.join(" "), &kind, limit, &resolved, json)
        }
        Some(Command::Instructions { integration }) => instructions_command(integration.as_deref()),
        Some(Command::New {
            kind,
            name,
            description,
            integration,
            dest,
            json,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            new_command(
                &cfg,
                &kind,
                &name,
                &description,
                integration.as_deref(),
                dest,
                json,
            )
        }
        Some(Command::Edit { asset, kind }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            edit_command(&cfg, &asset, parse_kind(kind)?)
        }
        Some(Command::Duplicates { kind, json }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            duplicates_command(&cfg, parse_kind(kind)?, json)
        }
        Some(Command::Sync {
            asset,
            kind,
            from,
            integration,
            dest,
            on_conflict,
            dry_run,
            json,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let lookup = from
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or(asset);
            sync_command(
                &cfg,
                &lookup,
                parse_kind(kind)?,
                &integration,
                &dest,
                &on_conflict,
                dry_run,
                json,
            )
        }
        Some(Command::Test {
            asset,
            kind,
            model,
            message,
            args,
            json,
            no_stream,
        }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            test_command(
                &cfg,
                &asset,
                parse_kind(kind)?,
                model.as_deref(),
                &message,
                &args,
                json,
                no_stream,
            )
        }
        Some(Command::Runs { asset, kind, json }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            runs_command(&cfg, &asset, parse_kind(kind)?, json)
        }
        Some(Command::Mcp { action }) => {
            let (cfg, warnings) = load_config(&config_path, &cli.roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            match action {
                Some(McpAction::Health { json }) => {
                    if !mcp::health(&cfg, &config_path, json)? {
                        std::process::exit(1);
                    }
                    Ok(())
                }
                None => mcp::serve(cfg, config_path),
            }
        }
        Some(Command::Bundled {
            list,
            integration,
            dest,
            force,
            json,
        }) => bundled_command(list, integration, dest, force, json),
        Some(Command::Setup) => launch_tui(&config_path, &cli.roots, cli.query.clone(), true),
        Some(Command::Uninstall) => uninstall_self(),
        None => launch_tui(&config_path, &cli.roots, cli.query.clone(), false),
    }
}

#[derive(Serialize)]
struct SourceOut {
    kind: &'static str,
    path: String,
    resolved: String,
    exists: bool,
}

fn integrations_command(json: bool) -> Result<()> {
    #[derive(Serialize)]
    struct Root {
        id: &'static str,
        integration: &'static str,
        kind: &'static str,
        path: String,
        exists: bool,
    }

    let roots = integrations::roots();
    if json {
        for root in roots {
            let row = Root {
                id: root.integration.id,
                integration: root.integration.name,
                kind: root.kind.as_str(),
                path: compact_home(&root.path),
                exists: root.exists,
            };
            println!("{}", serde_json::to_string(&row)?);
        }
        return Ok(());
    }

    println!("{:<12} {:<8} {:<8} PATH", "INTEGRATION", "KIND", "STATUS");
    for root in roots {
        println!(
            "{:<12} {:<8} {:<8} {}",
            root.integration.name,
            root.kind.as_str(),
            if root.exists { "ok" } else { "missing" },
            compact_home(&root.path)
        );
    }
    Ok(())
}

fn integration_destinations(
    kind: Kind,
    integrations: &[String],
    allow_all: bool,
) -> Result<Vec<(PathBuf, &'static str)>> {
    let mut destinations: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for raw in integrations {
        let id = raw.trim();
        if id.eq_ignore_ascii_case("all") {
            if !allow_all {
                anyhow::bail!("`--integration all` is not supported for this command");
            }
            let mut matched = false;
            for integration in integrations::INTEGRATIONS {
                let Some(dir) = integration.dir_for(kind) else {
                    continue;
                };
                let Some(base) = integration.user_bases.first() else {
                    continue;
                };
                matched = true;
                let path = config::expand_path(&format!("{base}/{dir}"));
                if seen.insert(path.clone()) {
                    destinations.push((path, integration.name));
                }
            }
            if !matched {
                anyhow::bail!("no integrations support {}s", kind.plural());
            }
            continue;
        }
        let integration = integrations::find(id).ok_or_else(|| {
            anyhow::anyhow!("unknown integration `{id}` ({})", integrations::ids())
        })?;
        let dir = integration.dir_for(kind).ok_or_else(|| {
            anyhow::anyhow!(
                "integration {} does not support {}s",
                integration.name,
                kind.plural()
            )
        })?;
        let base = integration.user_bases.first().ok_or_else(|| {
            anyhow::anyhow!(
                "integration {} has no user-level {} root; pass --dest",
                integration.name,
                kind.plural()
            )
        })?;
        let path = config::expand_path(&format!("{base}/{dir}"));
        if seen.insert(path.clone()) {
            destinations.push((path, integration.name));
        }
    }
    Ok(destinations)
}

fn resolve_destinations_for_kind(
    kind: Kind,
    dest: Option<PathBuf>,
    integrations: &[String],
    allow_all: bool,
) -> Result<Vec<PathBuf>> {
    if dest.is_some() && !integrations.is_empty() {
        anyhow::bail!("pass either --dest or --integration, not both");
    }
    if let Some(path) = dest {
        return Ok(vec![config::expand_path(&path.to_string_lossy())]);
    }
    Ok(integration_destinations(kind, integrations, allow_all)?
        .into_iter()
        .map(|(path, _)| path)
        .collect())
}

fn resolve_cli_destinations(
    cfg: &Config,
    kind: Kind,
    dest: Option<PathBuf>,
    integrations: &[String],
    allow_all: bool,
) -> Result<Vec<PathBuf>> {
    if dest.is_none() && integrations.is_empty() {
        return cfg
            .install_source(kind)
            .map(Source::resolved)
            .map(|path| vec![path])
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no source configured for {}s; add [[sources]] or pass --dest",
                    kind.plural()
                )
            });
    }
    resolve_destinations_for_kind(kind, dest, integrations, allow_all)
}

#[derive(Serialize)]
struct BundledListOut {
    name: &'static str,
    integration: &'static str,
    root: String,
    path: String,
    status: &'static str,
}

fn bundled_list_command(
    integrations_filter: &[String],
    dest: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    if dest.is_some() {
        anyhow::bail!("--dest cannot be used with --list");
    }
    let mut wanted: Option<HashSet<&'static str>> = None;
    for raw in integrations_filter {
        let id = raw.trim();
        if id.eq_ignore_ascii_case("all") {
            wanted = None;
            continue;
        }
        let integration = integrations::find(id).ok_or_else(|| {
            anyhow::anyhow!("unknown integration `{id}` ({})", integrations::ids())
        })?;
        wanted
            .get_or_insert_with(HashSet::new)
            .insert(integration.name);
    }
    let destinations: Vec<bundled::Destination> = bundled::skill_destinations()
        .into_iter()
        .filter(|destination| {
            wanted
                .as_ref()
                .is_none_or(|names| names.contains(destination.integration))
        })
        .collect();
    if json {
        let items: Vec<BundledListOut> = destinations
            .iter()
            .flat_map(|destination| {
                bundled::SKILLS.iter().map(|skill| BundledListOut {
                    name: skill.name,
                    integration: destination.integration,
                    root: destination.root.clone(),
                    path: destination.path.display().to_string(),
                    status: bundled::destination_status(&destination.path, skill).as_str(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(());
    }
    println!("{:<14} {:<16} {:<9} PATH", "INTEGRATION", "SKILL", "STATUS");
    for destination in &destinations {
        for skill in bundled::SKILLS {
            let status = bundled::destination_status(&destination.path, skill);
            println!(
                "{:<14} {:<16} {:<9} {}",
                destination.integration,
                skill.name,
                status.as_str(),
                compact_home(&destination.path)
            );
        }
    }
    Ok(())
}

fn bundled_command(
    list: bool,
    integration: Vec<String>,
    dest: Option<PathBuf>,
    force: bool,
    json: bool,
) -> Result<()> {
    if list {
        return bundled_list_command(&integration, dest, json);
    }
    if dest.is_none() && integration.is_empty() {
        anyhow::bail!(
            "pass --integration ID or --dest PATH (integrations: {})",
            integrations::ids()
        );
    }
    let roots = resolve_destinations_for_kind(Kind::Skill, dest, &integration, true)?;
    if roots.is_empty() {
        anyhow::bail!(
            "pass --integration ID or --dest PATH (integrations: {})",
            integrations::ids()
        );
    }
    let root_current: Vec<bool> = roots
        .iter()
        .map(|root| {
            bundled::SKILLS.iter().all(|skill| {
                bundled::destination_status(root, skill) == bundled::BundledStatus::Current
            })
        })
        .collect();
    if !force && root_current.iter().all(|current| *current) {
        if let [root] = roots.as_slice() {
            anyhow::bail!(
                "bundled skills in {} are already current (use --force to reinstall)",
                root.display()
            );
        }
        anyhow::bail!(
            "bundled skills are already current in all {} destinations (use --force to reinstall)",
            roots.len()
        );
    }
    let mut installed = Vec::new();
    for (root, root_current) in roots.iter().zip(root_current) {
        if !force && root_current {
            continue;
        }
        for skill in bundled::SKILLS {
            let status = bundled::destination_status(root, skill);
            if status == bundled::BundledStatus::Current && !force {
                continue;
            }
            let overwrite = force || status == bundled::BundledStatus::Outdated;
            let path = bundled::install(skill, root, overwrite)?;
            installed.push((skill, path));
        }
    }
    if json {
        let items: Vec<_> = installed
            .iter()
            .map(|(skill, path)| {
                serde_json::json!({
                    "name": skill.name,
                    "path": path.display().to_string(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        for (skill, path) in installed {
            println!("installed skill `{}` -> {}", skill.name, path.display());
        }
    }
    Ok(())
}

fn suggest_command(
    cfg: &Config,
    prompt: &str,
    kind: &str,
    limit: usize,
    context: &suggest::SuggestContext,
    json: bool,
) -> Result<()> {
    let kind = if kind.trim().eq_ignore_ascii_case("all") {
        None
    } else {
        Some(Kind::parse_loose(kind).ok_or_else(|| {
            anyhow::anyhow!("unknown kind `{kind}` (skill, agent, command, rule, snippet, all)")
        })?)
    };
    let limit = limit.clamp(1, 50);
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let suggestions = suggest::rank_with_context(&report.assets, prompt, kind, context, limit);
    if json {
        #[derive(Serialize)]
        struct SuggestOut {
            name: String,
            kind: &'static str,
            score: i64,
            confidence: &'static str,
            path: String,
            source: String,
            description: String,
            matched: Vec<String>,
        }
        let items: Vec<SuggestOut> = suggestions
            .into_iter()
            .map(|suggestion| {
                let asset = &report.assets[suggestion.index];
                SuggestOut {
                    name: asset.name.clone(),
                    kind: asset.kind.as_str(),
                    score: suggestion.score,
                    confidence: suggestion.confidence.as_str(),
                    path: asset.path.display().to_string(),
                    source: asset.source.clone(),
                    description: asset.description.clone(),
                    matched: suggestion.matched,
                }
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(());
    }
    if suggestions.is_empty() {
        println!("no matching assets for prompt");
        return Ok(());
    }
    for suggestion in suggestions {
        let asset = &report.assets[suggestion.index];
        println!(
            "{:<8}  {:<10}  {:<34}  {:>5}  {}",
            asset.kind.as_str(),
            suggestion.confidence.as_str(),
            truncate(&asset.name, 34),
            suggestion.score,
            asset.path.display()
        );
        if !suggestion.matched.is_empty() {
            println!("  matched: {}", suggestion.matched.join(", "));
        }
    }
    Ok(())
}

fn instructions_command(integration: Option<&str>) -> Result<()> {
    let integration = match integration {
        Some(id) => Some(integrations::find(id).ok_or_else(|| {
            anyhow::anyhow!("unknown integration `{id}` ({})", integrations::ids())
        })?),
        None => None,
    };
    let instruction_file = match integration {
        Some(integration) if integration.id == "claude" => "CLAUDE.md",
        Some(_) => "AGENTS.md",
        None => "your agent's project instruction file (for example CLAUDE.md or AGENTS.md)",
    };
    let target = integration
        .map(|integration| format!("{} ({})", integration.name, instruction_file))
        .unwrap_or_else(|| instruction_file.to_string());
    println!(
        "## Skill discovery\n\n\
         Before starting a task, run skill discovery so you use the workspace's best matching skills, agents, commands, and rules.\n\n\
         Add this guidance to {target}:\n\n\
         - Before any task, call the Arsenal MCP tool `suggest_skills` with the task prompt plus context: \
         `languages`, `principles`, `paths`, and `changed: true` for uncommitted workspace changes. \
         Without MCP, run `arsenal suggest \"<task>\" --changed --json` (and add `--language`, `--principle`, or `--path`).\n\
         - Read the `confidence` of each match and use `high` or `medium` confidence results; ignore `low` matches unless nothing better fits.\n\
         - Announce the skills you use before proceeding, and explain briefly why the top match fits the task."
    );
    Ok(())
}

fn new_command(
    cfg: &Config,
    kind: &str,
    name: &str,
    description: &str,
    integration: Option<&str>,
    dest: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let kind = Kind::parse_loose(kind).ok_or_else(|| {
        anyhow::anyhow!("unknown kind `{kind}` (skill, agent, command, rule, snippet)")
    })?;
    let ids: Vec<String> = integration.map(str::to_string).into_iter().collect();
    let destinations = resolve_cli_destinations(cfg, kind, dest, &ids, false)?;
    let root = destinations
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no destination for {}", kind.plural()))?;
    let source = Source::new(kind, root.to_string_lossy().into_owned());
    let path = asset::create_asset(&source, kind, name, description)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "kind": kind.as_str(),
                "name": name,
                "path": path.display().to_string(),
            }))?
        );
    } else {
        println!("created {} `{}` -> {}", kind.as_str(), name, path.display());
    }
    Ok(())
}

fn edit_command(cfg: &Config, query: &str, kind: Option<Kind>) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    editor::open(&asset.path, 1, &cfg.editor)
}

fn duplicates_command(cfg: &Config, kind: Option<Kind>, json: bool) -> Result<()> {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let groups = crate::sync::find_duplicates(&report.assets, kind)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&groups)?);
        return Ok(());
    }
    if groups.is_empty() {
        println!("no duplicate assets");
        return Ok(());
    }
    for group in &groups {
        println!(
            "duplicate {} ({} copies, hash {}):",
            group.kind,
            group.assets.len(),
            group.hash
        );
        for asset in &group.assets {
            println!(
                "  {:<8}  {:<32}  {} ({})",
                asset.kind,
                truncate(&asset.name, 32),
                asset.path,
                asset.source
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn sync_command(
    cfg: &Config,
    query: &str,
    kind: Option<Kind>,
    integrations: &[String],
    dests: &[PathBuf],
    on_conflict: &str,
    dry_run: bool,
    json: bool,
) -> Result<()> {
    let conflict = transfer::Conflict::parse(on_conflict).ok_or_else(|| {
        anyhow::anyhow!("unknown conflict policy `{on_conflict}` (skip, overwrite, rename)")
    })?;
    let asset = resolve_asset(cfg, query, kind)?;
    let mut targets: Vec<Source> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    if !integrations.is_empty() {
        for (path, label) in integration_destinations(asset.kind, integrations, true)? {
            if seen.insert(path.clone()) {
                let mut source = Source::new(asset.kind, path.to_string_lossy().into_owned());
                source.label = Some(label.to_string());
                targets.push(source);
            }
        }
    }
    for dest in dests {
        let path = config::expand_path(&dest.to_string_lossy());
        if seen.insert(path.clone()) {
            targets.push(Source::new(asset.kind, path.to_string_lossy().into_owned()));
        }
    }
    if targets.is_empty() {
        anyhow::bail!(
            "pass at least one --integration ID or --dest PATH (integrations: {})",
            integrations::ids()
        );
    }
    let report = crate::sync::sync_asset(
        &asset,
        &targets,
        conflict,
        dry_run,
        &cfg.lint,
        &cfg.history,
        &history_root(),
        &config::data_dir(),
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for item in &report.items {
            println!(
                "{:<9} {:<8} {:<10} {} -> {}",
                item.action,
                item.target.kind,
                item.conflict,
                item.target.label.as_deref().unwrap_or(&item.target.root),
                item.path.as_deref().unwrap_or(&item.target.root)
            );
            if let Some(error) = &item.error {
                println!("  error: {error}");
            }
        }
        if report.dry_run {
            println!(
                "{} planned, {} skipped, {} failed (dry run)",
                report.planned, report.skipped, report.failed
            );
        } else {
            println!(
                "{} synced, {} skipped, {} failed",
                report.synced, report.skipped, report.failed
            );
        }
    }
    if report.failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn parse_kind(value: Option<String>) -> Result<Option<Kind>> {
    match value {
        Some(value) => Kind::parse_loose(&value).map(Some).ok_or_else(|| {
            anyhow::anyhow!("unknown kind `{value}` (skill, agent, command, rule, snippet)")
        }),
        None => Ok(None),
    }
}

fn history_root() -> PathBuf {
    config::data_dir().join("history")
}

fn runs_root() -> PathBuf {
    config::data_dir().join("runs")
}

fn trash_root() -> PathBuf {
    config::data_dir().join("trash")
}

fn resolve_asset(cfg: &Config, query: &str, kind: Option<Kind>) -> Result<Asset> {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let query = query.trim();
    if query.is_empty() {
        anyhow::bail!("asset name or path is required");
    }
    let target = config::expand_path(query);
    let target_path = canonical_or(&target);
    let mut exact: Vec<&Asset> = report
        .assets
        .iter()
        .filter(|asset| kind.is_none_or(|kind| asset.kind == kind))
        .filter(|asset| {
            asset.name.eq_ignore_ascii_case(query)
                || canonical_or(&asset.path) == target_path
                || (asset.kind == Kind::Skill
                    && asset
                        .path
                        .parent()
                        .is_some_and(|parent| canonical_or(parent) == target_path))
        })
        .collect();
    exact.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.name.cmp(&right.name))
    });
    if let [asset] = exact.as_slice() {
        return Ok((*asset).clone());
    }
    if exact.len() > 1 {
        anyhow::bail!("multiple assets match `{query}`; narrow with --kind");
    }

    let matcher = SkimMatcherV2::default();
    let ids = search::select(&report.assets, kind, query, SortMode::Kind, false, &matcher);
    match ids.as_slice() {
        [] => anyhow::bail!("no asset matches `{query}`"),
        [index] => Ok(report.assets[*index].clone()),
        many => {
            let listing = many
                .iter()
                .take(10)
                .map(|index| {
                    let asset = &report.assets[*index];
                    format!("  {}  {}", asset.kind.as_str(), asset.name)
                })
                .collect::<Vec<_>>()
                .join("\n");
            anyhow::bail!("multiple assets match `{query}`; narrow with --kind:\n{listing}")
        }
    }
}

fn lint_command(
    cfg: &Config,
    query: Option<&str>,
    kind: Option<Kind>,
    json: bool,
    strict: bool,
) -> Result<()> {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let indices: Vec<usize> =
        if let Some(query) = query.map(str::trim).filter(|query| !query.is_empty()) {
            let target = canonical_or(&config::expand_path(query));
            let exact: Vec<usize> = report
                .assets
                .iter()
                .enumerate()
                .filter(|(_, asset)| kind.is_none_or(|kind| asset.kind == kind))
                .filter(|(_, asset)| {
                    asset.name.eq_ignore_ascii_case(query)
                        || canonical_or(&asset.path) == target
                        || (asset.kind == Kind::Skill
                            && asset
                                .path
                                .parent()
                                .is_some_and(|parent| canonical_or(parent) == target))
                })
                .map(|(index, _)| index)
                .collect();
            if exact.is_empty() {
                let matcher = SkimMatcherV2::default();
                search::select(&report.assets, kind, query, SortMode::Kind, false, &matcher)
            } else {
                exact
            }
        } else {
            report
                .assets
                .iter()
                .enumerate()
                .filter(|(_, asset)| kind.is_none_or(|kind| asset.kind == kind))
                .map(|(index, _)| index)
                .collect()
        };
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut reported = 0usize;
    for index in indices {
        let asset = &report.assets[index];
        let linted = lint::lint(asset, &cfg.lint);
        if linted.diagnostics.is_empty() {
            continue;
        }
        reported += 1;
        errors += linted.errors;
        warnings += linted.warnings;
        if json {
            println!(
                "{}",
                serde_json::to_string(&serde_json::json!({
                    "kind": asset.kind.as_str(),
                    "name": asset.name,
                    "path": asset.path.display().to_string(),
                    "errors": linted.errors,
                    "warnings": linted.warnings,
                    "diagnostics": linted.diagnostics,
                }))?
            );
        } else {
            println!(
                "{} {} — {}",
                asset.kind.as_str(),
                asset.name,
                asset.path.display()
            );
            for diagnostic in &linted.diagnostics {
                let label = match diagnostic.severity {
                    lint::Severity::Error => "error",
                    lint::Severity::Warning => "warning",
                };
                println!("  {label:<7} {}: {}", diagnostic.field, diagnostic.message);
            }
        }
    }
    if !json {
        if reported == 0 {
            println!("no lint issues");
        } else {
            println!("{reported} asset(s): {errors} error(s), {warnings} warning(s)");
        }
    }
    if errors > 0 || (strict && warnings > 0) {
        std::process::exit(1);
    }
    Ok(())
}

fn history_command(cfg: &Config, query: &str, kind: Option<Kind>, json: bool) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    let snapshots = history::list(&history_root(), &asset.path, asset.is_bundle())
        .with_context(|| format!("reading history for {}", asset.path.display()))?;
    if json {
        for snapshot in &snapshots {
            println!("{}", serde_json::to_string(snapshot)?);
        }
        return Ok(());
    }
    if snapshots.is_empty() {
        println!("no history for {}", asset.path.display());
        return Ok(());
    }
    for snapshot in &snapshots {
        println!(
            "v{:<4} {:<12} {:<28} {} file(s)",
            snapshot.version,
            history::format_at(snapshot.at),
            snapshot.summary,
            snapshot.files.len()
        );
    }
    Ok(())
}

fn diff_command(
    cfg: &Config,
    query: &str,
    kind: Option<Kind>,
    from: Option<u32>,
    to: Option<u32>,
) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    let diff = history::diff(
        &history_root(),
        &asset.path,
        asset.is_bundle(),
        from,
        to,
        false,
    )?;
    print!("{diff}");
    if !diff.ends_with('\n') {
        println!();
    }
    Ok(())
}

fn restore_command(cfg: &Config, query: &str, kind: Option<Kind>, version: u32) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    let existed = asset.path.exists();
    let snapshot = history::restore(
        &history_root(),
        &asset.path,
        asset.is_bundle(),
        version,
        &cfg.history,
        &config::data_dir(),
    )?;
    println!(
        "restored {} {} to v{} ({} file(s))",
        asset.kind.as_str(),
        asset.name,
        snapshot.version,
        snapshot.files.len()
    );
    if existed {
        println!("previous state was moved to {}", trash_root().display());
    } else {
        println!("recreated from snapshot; there was no previous working state");
    }
    Ok(())
}

fn export_command(
    cfg: &Config,
    query: &str,
    kind: Option<Kind>,
    to: Option<PathBuf>,
    format: &str,
    force: bool,
) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    let format = transfer::Format::parse(format)
        .ok_or_else(|| anyhow::anyhow!("unknown format `{format}` (zip or dir)"))?;
    let destination =
        to.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let path = transfer::export_asset(&asset, &destination, format, force, &config::data_dir())?;
    println!(
        "exported {} {} -> {}",
        asset.kind.as_str(),
        asset.name,
        path.display()
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn import_command(
    cfg: &Config,
    source: &Path,
    kind: Kind,
    destinations: &[Source],
    on_conflict: &str,
    dry_run: bool,
    allow_invalid: bool,
    json: bool,
) -> Result<()> {
    let conflict = transfer::Conflict::parse(on_conflict).ok_or_else(|| {
        anyhow::anyhow!("unknown conflict policy `{on_conflict}` (skip, overwrite, rename)")
    })?;
    let report = transfer::import_path_many(
        source,
        kind,
        destinations,
        conflict,
        dry_run,
        allow_invalid,
        &cfg.lint,
        &cfg.history,
        &history_root(),
        &config::data_dir(),
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for item in &report.imported {
            println!(
                "{:<12} {} {}",
                item.action,
                item.kind,
                item.path.as_deref().unwrap_or(&item.source)
            );
            for diagnostic in &item.diagnostics {
                let label = match diagnostic.severity {
                    lint::Severity::Error => "error",
                    lint::Severity::Warning => "warning",
                };
                println!("  {label:<7} {}: {}", diagnostic.field, diagnostic.message);
            }
        }
        println!(
            "{} imported, {} skipped, {} failed{}",
            report
                .imported
                .len()
                .saturating_sub(report.failed + report.skipped),
            report.skipped,
            report.failed,
            if report.dry_run { " (dry run)" } else { "" }
        );
    }
    if report.failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_args(values: &[String]) -> Result<BTreeMap<String, String>> {
    let mut args = BTreeMap::new();
    for value in values {
        let (key, value) = value
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expected KEY=VALUE, got `{value}`"))?;
        let key = key.trim().trim_start_matches('$').to_ascii_uppercase();
        if key.is_empty() {
            anyhow::bail!("placeholder name is empty in `{value}`");
        }
        args.insert(key, value.to_string());
    }
    Ok(args)
}

fn format_ms(value: Option<u64>) -> String {
    match value {
        Some(value) => format!("{:.1}s", value as f64 / 1000.0),
        None => "—".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn test_command(
    cfg: &Config,
    query: &str,
    kind: Option<Kind>,
    model: Option<&str>,
    message: &str,
    arg_values: &[String],
    json: bool,
    no_stream: bool,
) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    let model = model.unwrap_or(&cfg.ai.model).trim().to_string();
    if model.is_empty() {
        anyhow::bail!("model is empty; pass --model or set [ai].model");
    }
    let args = parse_args(arg_values)?;
    let prompt = prompt::build(&asset, &args, &cfg.ai)?;
    let prompt_hash = prompt::prompt_hash(&prompt.system);
    let started = Instant::now();

    let result = ai::run(&asset, &cfg.ai, &model, &args, message, &mut |chunk| {
        if !json && !no_stream {
            print!("{chunk}");
            let _ = io::stdout().flush();
        }
    });

    match result {
        Ok(outcome) => {
            let record = runs::RunRecord {
                at: now_ms(),
                kind: asset.kind,
                name: asset.name.clone(),
                asset_path: asset.path.display().to_string(),
                model: model.clone(),
                prompt_hash,
                prompt_bytes: outcome.prompt.len(),
                args: args.clone(),
                user_message: message.to_string(),
                response: outcome.completion.text.clone(),
                prompt_tokens: outcome.completion.usage.prompt_tokens,
                completion_tokens: outcome.completion.usage.completion_tokens,
                total_tokens: outcome.completion.usage.total_tokens,
                latency_ms: outcome.completion.latency_ms,
                ttft_ms: outcome.completion.ttft_ms,
                status: "completed".into(),
                error: None,
            };
            let path = runs::record(&runs_root(), &asset, record.clone())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "run": record,
                        "path": path.display().to_string(),
                        "inlined_files": outcome.stats.inlined,
                        "summarized_files": outcome.stats.summarized,
                        "placeholders": outcome.stats.placeholders,
                    }))?
                );
            } else {
                if !no_stream {
                    println!();
                }
                println!(
                    "model: {}  prompt: {} bytes  placeholders: {}",
                    model,
                    outcome.prompt.len(),
                    if outcome.stats.placeholders.is_empty() {
                        "none".into()
                    } else {
                        outcome.stats.placeholders.join(", ")
                    }
                );
                println!(
                    "tokens: prompt {}  completion {}  total {}",
                    outcome.completion.usage.prompt_tokens.unwrap_or(0),
                    outcome.completion.usage.completion_tokens.unwrap_or(0),
                    outcome.completion.usage.total_tokens.unwrap_or(0)
                );
                println!(
                    "latency: {}  ttft: {}  files: {} inlined, {} summarized",
                    format_ms(Some(outcome.completion.latency_ms)),
                    format_ms(outcome.completion.ttft_ms),
                    outcome.stats.inlined,
                    outcome.stats.summarized
                );
                println!("recorded: {}", path.display());
            }
            Ok(())
        }
        Err(error) => {
            let record = runs::RunRecord {
                at: now_ms(),
                kind: asset.kind,
                name: asset.name.clone(),
                asset_path: asset.path.display().to_string(),
                model,
                prompt_hash,
                prompt_bytes: prompt.system.len(),
                args,
                user_message: message.to_string(),
                response: String::new(),
                prompt_tokens: None,
                completion_tokens: None,
                total_tokens: None,
                latency_ms: started.elapsed().as_millis() as u64,
                ttft_ms: None,
                status: "error".into(),
                error: Some(format!("{error:#}")),
            };
            let _ = runs::record(&runs_root(), &asset, record);
            Err(error)
        }
    }
}

fn runs_command(cfg: &Config, query: &str, kind: Option<Kind>, json: bool) -> Result<()> {
    let asset = resolve_asset(cfg, query, kind)?;
    let records = runs::list(&runs_root(), &asset)?;
    if json {
        for record in &records {
            println!("{}", serde_json::to_string(record)?);
        }
        return Ok(());
    }
    if records.is_empty() {
        println!("no test runs for {}", asset.path.display());
        return Ok(());
    }
    for record in &records {
        println!(
            "{:<20} {:<28} {:<10} {:>8} {:>9} {:>8}",
            history::format_at(record.at / 1000),
            record.model,
            record.status,
            record
                .total_tokens
                .map_or("—".to_string(), |tokens| tokens.to_string()),
            format_ms(Some(record.latency_ms)),
            format_ms(record.ttft_ms)
        );
        if let Some(error) = &record.error {
            println!("  error: {error}");
        }
    }
    Ok(())
}

fn compact_home(path: &Path) -> String {
    let home = config::home_dir();
    match path.strip_prefix(&home) {
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => path.display().to_string(),
    }
}

fn uninstall_self() -> Result<()> {
    let exe = std::env::current_exe().context("resolving the Arsenal executable")?;
    let normalized = exe.to_string_lossy().replace('\\', "/");
    if normalized.contains("/target/debug/") || normalized.contains("/target/release/") {
        anyhow::bail!(
            "refusing to remove development build {}; use cargo clean or delete it manually",
            exe.display()
        );
    }

    let from_launcher =
        std::env::var_os("ARSENAL_LAUNCHER").is_some() || normalized.contains("/arsenal/bin/");
    if from_launcher {
        let mut package_removed = false;
        for (program, args) in [
            ("npm", ["uninstall", "-g", "arsenal-tui"]),
            ("bun", ["remove", "-g", "arsenal-tui"]),
        ] {
            match std::process::Command::new(program).args(args).status() {
                Ok(status) if status.success() => {
                    package_removed = true;
                    break;
                }
                _ => {}
            }
        }
        if !package_removed {
            eprintln!(
                "warning: could not remove the arsenal-tui package; remove it with your package manager"
            );
        }
        if let Some(cache) = arsenal_cache_root()
            && cache.exists()
        {
            fs::remove_dir_all(&cache)
                .with_context(|| format!("removing cache {}", cache.display()))?;
        }
    }

    match fs::remove_file(&exe) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("removing {}", exe.display()));
        }
    }
    println!("uninstalled Arsenal from {}", exe.display());
    println!("configuration and managed assets were left in place.");
    Ok(())
}

fn arsenal_cache_root() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ARSENAL_CACHE_DIR") {
        return Some(PathBuf::from(path));
    }
    if cfg!(target_os = "macos") {
        return Some(config::home_dir().join("Library/Caches/arsenal/bin"));
    }
    if cfg!(target_os = "windows") {
        return std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|path| path.join("arsenal/bin"));
    }
    Some(
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| config::home_dir().join(".cache"))
            .join("arsenal/bin"),
    )
}

fn canonical_or(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn removal_target(asset: &Asset) -> PathBuf {
    if asset.kind == Kind::Skill
        && asset
            .path
            .file_name()
            .is_some_and(|name| name == "SKILL.md")
        && let Some(parent) = asset.path.parent()
        && canonical_or(parent) != canonical_or(&config::expand_path(&asset.source))
    {
        return parent.to_path_buf();
    }
    asset.path.clone()
}

fn remove_asset(cfg: &Config, query: Option<&str>, kind: Option<Kind>, purge: bool) -> Result<()> {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let mut candidates: Vec<&Asset> = report
        .assets
        .iter()
        .filter(|asset| kind.is_none_or(|kind| asset.kind == kind))
        .collect();
    if candidates.is_empty() {
        anyhow::bail!("no installed assets found");
    }
    candidates.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.path.cmp(&right.path))
    });

    let selected = if let Some(query) = query {
        let query = query.trim();
        if query.is_empty() {
            anyhow::bail!("asset name or path is empty");
        }
        let target = config::expand_path(query);
        let target_path = canonical_or(&target);
        let mut matches: Vec<&Asset> = candidates
            .iter()
            .copied()
            .filter(|asset| {
                asset.name.eq_ignore_ascii_case(query)
                    || canonical_or(&asset.path) == target_path
                    || (asset.kind == Kind::Skill
                        && asset
                            .path
                            .parent()
                            .is_some_and(|parent| canonical_or(parent) == target_path))
            })
            .collect();
        matches.sort_by(|left, right| {
            left.kind
                .cmp(&right.kind)
                .then_with(|| left.name.cmp(&right.name))
        });
        match matches.as_slice() {
            [] => anyhow::bail!("no asset matches `{query}`"),
            [asset] => *asset,
            many => {
                let listing = many
                    .iter()
                    .map(|asset| {
                        format!(
                            "  {}  {}\n    {}",
                            asset.kind.as_str(),
                            asset.name,
                            asset.path.display()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                anyhow::bail!(
                    "multiple assets match `{query}`; narrow with --kind or use a path:\n{listing}"
                );
            }
        }
    } else {
        if !io::stdin().is_terminal() {
            anyhow::bail!("asset name or path is required when stdin is not a terminal");
        }
        println!("Installed assets:");
        for (index, asset) in candidates.iter().enumerate() {
            println!(
                "  {:>2}. {:<8} {:<32} {}",
                index + 1,
                asset.kind.as_str(),
                asset.name,
                asset.path.display()
            );
        }
        print!(
            "Remove which asset? [1-{}] (empty cancels): ",
            candidates.len()
        );
        io::stdout().flush().context("writing prompt")?;
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .context("reading selection")?;
        let Some(position) = parse_remove_selection(&line, candidates.len())? else {
            println!("cancelled");
            return Ok(());
        };
        candidates[position]
    };

    remove_selected(cfg, selected, purge)
}

/// Parse a one-based interactive selection. Returns `None` for an empty line
/// (cancel), and rejects zero or out-of-range numbers instead of wrapping.
fn parse_remove_selection(line: &str, count: usize) -> Result<Option<usize>> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    let index: usize = line
        .parse()
        .with_context(|| format!("invalid selection `{line}`"))?;
    let position = index
        .checked_sub(1)
        .filter(|position| *position < count)
        .ok_or_else(|| anyhow::anyhow!("selection {index} is out of range (expected 1-{count})"))?;
    Ok(Some(position))
}

fn remove_selected(cfg: &Config, asset: &Asset, purge: bool) -> Result<()> {
    let target = removal_target(asset);
    let trashed = if purge || !cfg.behavior.trash {
        if target.is_dir() {
            fs::remove_dir_all(&target)
                .with_context(|| format!("removing {}", target.display()))?;
        } else {
            fs::remove_file(&target).with_context(|| format!("removing {}", target.display()))?;
        }
        None
    } else {
        Some(asset::trash_path(&target, &config::data_dir()).map_err(anyhow::Error::msg)?)
    };
    println!(
        "uninstalled {} `{}` from {}{}",
        asset.kind.as_str(),
        asset.name,
        target.display(),
        trashed
            .map(|path| format!(" (trash: {})", path.display()))
            .unwrap_or_default()
    );
    Ok(())
}

fn sources_command(action: &SourcesAction, config_path: &Path, roots: &[String]) -> Result<()> {
    match action {
        SourcesAction::List { json, all } => {
            let (config, warnings) = load_config_read_only(config_path, roots)?;
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let items: Vec<SourceOut> = config
                .sources
                .iter()
                .filter(|source| *all || config.source_visible(source))
                .map(|source| SourceOut {
                    kind: source.kind.as_str(),
                    path: source.path.clone(),
                    resolved: source.resolved().display().to_string(),
                    exists: source.resolved().is_dir(),
                })
                .collect();
            if *json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else {
                println!("{:<8} {:<8} PATH", "KIND", "STATUS");
                for item in &items {
                    println!(
                        "{:<8} {:<8} {}",
                        item.kind,
                        if item.exists { "ok" } else { "missing" },
                        item.path
                    );
                }
            }
        }
        SourcesAction::Prune { dry_run, json } => {
            // Prune edits persisted config files, so ephemeral `--root`
            // overrides do not apply; dry runs must not create a default config.
            let (_, warnings) = if *dry_run {
                load_config_read_only(config_path, &[])?
            } else {
                load_config(config_path, &[])?
            };
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            let report =
                config::prune_missing_sources(config_path, *dry_run).map_err(anyhow::Error::msg)?;
            if *json {
                let removed: Vec<_> = report
                    .removed
                    .iter()
                    .map(|source| {
                        serde_json::json!({
                            "kind": source.kind.as_str(),
                            "path": source.path,
                            "label": source.label,
                        })
                    })
                    .collect();
                let payload = serde_json::json!({
                    "removed": removed,
                    "kept": report.kept,
                    "dry_run": report.dry_run,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                for source in &report.removed {
                    println!("removed {} {}", source.kind.as_str(), source.path);
                }
                if report.removed.is_empty() {
                    println!(
                        "no missing documented sources to remove (kept {})",
                        report.kept
                    );
                } else if report.dry_run {
                    println!(
                        "dry run: would remove {} source entr{}; kept {}",
                        report.removed.len(),
                        if report.removed.len() == 1 {
                            "y"
                        } else {
                            "ies"
                        },
                        report.kept
                    );
                } else {
                    println!(
                        "removed {} source entr{}; kept {}",
                        report.removed.len(),
                        if report.removed.len() == 1 {
                            "y"
                        } else {
                            "ies"
                        },
                        report.kept
                    );
                }
            }
        }
        SourcesAction::Add { path, kind } => {
            let kind = Kind::parse_loose(kind).ok_or_else(|| {
                anyhow::anyhow!("unknown kind `{kind}` (skill, agent, command, rule, snippet)")
            })?;
            let path = path.trim();
            if path.is_empty() {
                anyhow::bail!("source path is empty");
            }
            let source = Source::new(kind, path);
            if !source.resolved().is_dir() {
                anyhow::bail!("not a directory: {}", source.resolved().display());
            }
            match config::add_source(config_path, &source).map_err(anyhow::Error::msg)? {
                true => println!(
                    "added {} source {} (managed in {})",
                    kind.as_str(),
                    path,
                    config::sources_path(config_path).display()
                ),
                false => println!("source already configured: {path}"),
            }
        }
        SourcesAction::Remove { path, kind } => {
            let kind = match kind {
                Some(value) => Some(Kind::parse_loose(value).ok_or_else(|| {
                    anyhow::anyhow!("unknown kind `{value}` (skill, agent, command, rule, snippet)")
                })?),
                None => None,
            };
            let removed =
                config::remove_source(config_path, path, kind).map_err(anyhow::Error::msg)?;
            println!(
                "removed {removed} source entr{} from {}",
                if removed == 1 { "y" } else { "ies" },
                config::sources_path(config_path).display()
            );
        }
    }
    Ok(())
}

fn config_command(action: &ConfigAction, path: &Path) -> Result<()> {
    match action {
        ConfigAction::Path => {
            println!("{}", path.display());
            Ok(())
        }
        ConfigAction::Init { force } => {
            config::write_default(path, *force)?;
            println!("wrote {}", path.display());
            Ok(())
        }
        ConfigAction::Validate => {
            let path = if path.exists() {
                path
            } else {
                anyhow::bail!("no configuration at {}", path.display());
            };
            let (cfg, warnings) = config::load(path)?;
            println!("ok {}", path.display());
            for warning in &warnings {
                eprintln!("warning: {warning}");
            }
            let (_, key_warnings) = keys::Keymap::from_map(&cfg.keys);
            for warning in &key_warnings {
                eprintln!("warning: {warning}");
            }
            Ok(())
        }
    }
}

/// Load configuration, creating a documented default on first run. Scan and
/// parse problems that are non-fatal come back as warnings.
fn load_config(path: &Path, roots: &[String]) -> Result<(Config, Vec<String>)> {
    load_config_inner(path, roots, true)
}

/// Load configuration without creating a default file when it is missing.
fn load_config_read_only(path: &Path, roots: &[String]) -> Result<(Config, Vec<String>)> {
    load_config_inner(path, roots, false)
}

fn load_config_inner(
    path: &Path,
    roots: &[String],
    create_default: bool,
) -> Result<(Config, Vec<String>)> {
    let mut extra_warnings = Vec::new();
    let (mut cfg, warnings) = if path.exists() {
        config::load(path)?
    } else if create_default {
        let cfg = Config::default();
        let mut warnings = Vec::new();
        match config::write_default(path, false) {
            Ok(()) => warnings.push(format!(
                "created default configuration at {}",
                path.display()
            )),
            Err(error) => warnings.push(format!(
                "configuration {} is unavailable ({error:#}); using built-in defaults",
                path.display()
            )),
        }
        (cfg, warnings)
    } else {
        (
            Config::default(),
            vec![format!(
                "configuration {} does not exist; using built-in defaults",
                path.display()
            )],
        )
    };
    extra_warnings.extend(warnings);

    if !roots.is_empty() {
        let mut sources = Vec::with_capacity(roots.len());
        for spec in roots {
            sources.push(Source::parse_root(spec)?);
        }
        cfg.sources = sources;
    }

    Ok((cfg, extra_warnings))
}

#[derive(Serialize)]
struct ListedAsset {
    kind: &'static str,
    name: String,
    description: String,
    tags: Vec<String>,
    path: String,
    source: String,
    modified: Option<u64>,
}

fn list_assets(
    cfg: &Config,
    query: &str,
    kind: Option<Kind>,
    sort: SortMode,
    content: bool,
    json: bool,
) -> Result<()> {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let matcher = SkimMatcherV2::default();
    let indices = search::select(&report.assets, kind, query, sort, content, &matcher);

    if json {
        let items: Vec<ListedAsset> = indices
            .iter()
            .map(|&index| {
                let asset = &report.assets[index];
                ListedAsset {
                    kind: asset.kind.as_str(),
                    name: asset.name.clone(),
                    description: asset.description.clone(),
                    tags: asset.tags.clone(),
                    path: asset.path.display().to_string(),
                    source: asset.source.clone(),
                    modified: asset.modified.and_then(|time| {
                        time.duration_since(UNIX_EPOCH)
                            .ok()
                            .map(|duration| duration.as_secs())
                    }),
                }
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        for index in indices {
            let asset = &report.assets[index];
            println!(
                "{:<8}  {:<34}  {}",
                asset.kind.as_str(),
                truncate(&asset.name, 34),
                asset.path.display()
            );
        }
    }

    if !report.warnings.is_empty() {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for asset in &report.assets {
            *counts.entry(asset.kind.as_str()).or_default() += 1;
        }
        eprintln!(
            "scanned {} asset(s): {}",
            report.assets.len(),
            counts
                .iter()
                .map(|(kind, count)| format!("{count} {kind}(s)"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn launch_tui(
    config_path: &Path,
    roots: &[String],
    query: Option<String>,
    force_bundled: bool,
) -> Result<()> {
    let first_run = !config_path.exists();
    let (cfg, warnings) = load_config(config_path, roots)?;
    let mut app = App::new(
        cfg,
        config_path.to_path_buf(),
        warnings,
        query.unwrap_or_default(),
    );
    if force_bundled || first_run {
        app.open_bundled();
    }
    run_tui(app)
}

fn run_tui(app: App) -> Result<()> {
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        ratatui::restore();
        original_hook(info);
    }));

    let mut terminal = ratatui::try_init().context("initializing terminal")?;
    let result = event_loop(&mut terminal, app);
    let _ = ratatui::try_restore();
    result
}

fn event_loop(terminal: &mut DefaultTerminal, mut app: App) -> Result<()> {
    loop {
        app.tick();
        terminal.draw(|frame| ui::draw(frame, &mut app))?;
        if app.quit {
            return Ok(());
        }

        if event::poll(Duration::from_millis(250))? {
            match event::read()? {
                Event::Key(key) => app.on_key(key),
                Event::Paste(text) => app.on_paste(&text),
                _ => {}
            }
            handle_effects(terminal, &mut app)?;
            if let Some(text) = app.take_copy() {
                match write_osc52(&text) {
                    Ok(()) => app.set_status("OSC 52 copy sent", Level::Success),
                    Err(error) => {
                        app.set_status(format!("Clipboard failed: {error}"), Level::Error)
                    }
                }
            }
        }
    }
}

fn handle_effects(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    while let Some(effect) = app.take_effect() {
        match effect {
            Effect::EditAsset { path, line } => {
                let _ = ratatui::try_restore();
                let outcome = editor::open(&path, line, &app.cfg.editor);
                *terminal = ratatui::try_init().context("re-initializing terminal")?;
                app.after_edit(false);
                if let Err(error) = outcome {
                    app.set_status(format!("Editor: {error:#}"), Level::Error);
                }
            }
            Effect::EditConfig => {
                let _ = ratatui::try_restore();
                let outcome = editor::open(&app.config_path, 1, &app.cfg.editor);
                *terminal = ratatui::try_init().context("re-initializing terminal")?;
                app.after_edit(true);
                if let Err(error) = outcome {
                    app.set_status(format!("Editor: {error:#}"), Level::Error);
                }
            }
            Effect::Reveal(path) => {
                if let Err(error) = editor::reveal(&path) {
                    app.set_status(format!("Reveal failed: {error:#}"), Level::Error);
                }
            }
            Effect::Install(request) => app.start_install(request),
        }
    }
    Ok(())
}

fn write_osc52(text: &str) -> io::Result<()> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    let sequence = format!("\x1b]52;c;{encoded}\x07");
    let mut stdout = io::stdout();
    stdout.write_all(sequence.as_bytes())?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_integrations_expand_supported_kind_destinations() {
        let destinations =
            resolve_destinations_for_kind(Kind::Skill, None, &["all".into()], true).unwrap();
        let expected: Vec<PathBuf> = [
            "~/.omp/agent",
            "~/.claude",
            "~/.config/opencode",
            "~/.codex",
            "~/.pi/agent",
            "~/.gemini",
            "~/.agents",
        ]
        .iter()
        .map(|base| config::expand_path(&format!("{base}/skills")))
        .collect();
        assert_eq!(destinations, expected);
    }

    #[test]
    fn integration_destinations_use_per_kind_dirs_and_dedupe() {
        let agents =
            resolve_destinations_for_kind(Kind::Agent, None, &["claude".into()], false).unwrap();
        assert_eq!(agents, vec![config::expand_path("~/.claude/agents")]);

        let commands =
            resolve_destinations_for_kind(Kind::Command, None, &["pi".into()], false).unwrap();
        assert_eq!(commands, vec![config::expand_path("~/.pi/agent/prompts")]);

        let deduped = resolve_destinations_for_kind(
            Kind::Skill,
            None,
            &["claude".into(), "Claude Code".into(), "CLAUDE".into()],
            true,
        )
        .unwrap();
        assert_eq!(deduped, vec![config::expand_path("~/.claude/skills")]);
    }

    #[test]
    fn integration_destination_errors_are_explicit() {
        let error =
            resolve_destinations_for_kind(Kind::Skill, None, &["does-not-exist".into()], true)
                .unwrap_err();
        assert!(error.to_string().contains("unknown integration"));
        assert!(error.to_string().contains("omp"));

        let error =
            resolve_destinations_for_kind(Kind::Agent, None, &["pi".into()], true).unwrap_err();
        assert!(error.to_string().contains("does not support agents"));

        let error =
            resolve_destinations_for_kind(Kind::Skill, None, &["all".into()], false).unwrap_err();
        assert!(error.to_string().contains("not supported"));
    }

    #[test]
    fn dest_and_integration_are_mutually_exclusive() {
        let error = resolve_destinations_for_kind(
            Kind::Skill,
            Some(PathBuf::from("~/custom-skills")),
            &["claude".into()],
            true,
        )
        .unwrap_err();
        assert!(error.to_string().contains("either --dest or --integration"));
    }
}
