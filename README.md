# Arsenal

A terminal UI for the Markdown assets used by coding agents: **skills**,
**agents**, **commands**, **rules**, and **snippets**. Browse, search, preview,
create, edit, delete, and install them from one place.

Arsenal is local-first. Assets stay as plain Markdown on disk. In the TUI and
ordinary commands, Arsenal only writes assets inside the source roots you
configure (replaced or deleted assets move to the trash when enabled). Commands
given explicit paths — `--dest`, `--integration`, `export --to`, `import`,
`sync`, and `bundled`, including `--force` replacements — write to those
destinations. Arsenal also keeps its own state under
`${XDG_CONFIG_HOME:-~/.config}/arsenal` (configuration) and
`${XDG_DATA_HOME:-~/.local/share}/arsenal` (history, trash, and exports).

The same catalog can be served to agents over [MCP](#mcp-server),
[ACP](#acp-server), and [A2A](#a2a-server).

Full documentation for every configuration option, CLI command, TUI feature,
and protocol is in [`wiki/`](wiki/Home.md). Release notes are in
[CHANGELOG.md](CHANGELOG.md) (current release: 0.8.1).

![Arsenal TUI](images/layout.jpg)

## Install

### Windows Package Manager (winget)

```powershell
winget install --id Bteixeira.Arsenal --exact
arsenal
```

Arsenal is available in the Winget community repository as the
[`Bteixeira.Arsenal`](https://github.com/microsoft/winget-pkgs/tree/master/manifests/b/Bteixeira/Arsenal)
package. The package installs the portable Windows x64 binary and exposes the
`arsenal` command.

### Bun or npm

```sh
bun install -g arsenal-tui
# or
npm install -g arsenal-tui

arsenal
```

The first run downloads the matching release binary, verifies its SHA-256,
caches it, and executes it.

The launcher retries downloads and falls back to `curl` on macOS/Linux or
PowerShell/`curl.exe` on Windows when `fetch` cannot reach GitHub. For a proxy,
set `HTTPS_PROXY`/`HTTP_PROXY`, point `ARSENAL_RELEASE_BASE_URL` at a mirror, or
set `ARSENAL_BINARY` to a local build.

Supported targets:

- macOS arm64 and x64
- Linux arm64 and x64 (glibc)
- Windows x64 — Winget or Bun/npm; static MSVC runtime, no Visual C++ Redistributable required

### From source

Requires Rust 1.88+.

```sh
cargo install --path . --root "$HOME/.local"
arsenal
```

For development:

```sh
cargo run -- --help
```

## Quick start

```sh
arsenal                                  # use the configured sources
arsenal --root skill=./skills --root agent=./agents
arsenal --query deploy                   # start with a search filter
arsenal list --json | jq                 # scriptable, no TUI

arsenal install https://github.com/anthropics/skills/tree/main/skills/pdf
arsenal remove pdf                       # move an asset to the trash
arsenal suggest "deploy a service"       # rank skills for a prompt
arsenal suggest "review my code" --changed --principle security --json
arsenal instructions --integration claude  # print harness routing snippet
arsenal new skill incident-runbook --description "Incident response"
arsenal rename incident-runbook incident-playbook

arsenal duplicates                       # find identical assets
arsenal sync incident-runbook --integration claude --dry-run
arsenal sources prune --dry-run          # preview removing missing integration roots
arsenal mcp                              # expose assets to an agent over MCP
arsenal acp                              # serve asset tools over ACP (stdio)
arsenal a2a                              # serve asset tools over A2A (HTTP)
arsenal uninstall                        # remove Arsenal itself
```

Inside the TUI, `:suggest deploy a service` opens the same ranking in a picker.

On first launch Arsenal writes a commented configuration to
`~/.config/arsenal/config.toml` and scans the conventional source roots.

## Examples

[`examples/`](examples/README.md) contains usage guides with Pele-compatible
Mermaid diagrams for single-repository and multi-repository setups, running the
MCP server, creating a skill over MCP, and discovering skills with
language/principle context. The protocol sections below include ACP and A2A
transport diagrams.

## Bundled skills

This repository ships two embedded skills:

- [`skills/discovery-skills`](skills/discovery-skills/SKILL.md) routes each
  prompt to the installed skills that improve the result, using the task plus
  workspace context (languages, principles, and changed or referenced files).
- [`skills/skill-creator`](skills/skill-creator/SKILL.md) guides agents to
  create and maintain skills with Arsenal's MCP server tools (`list_assets`,
  `read_asset`, `create_asset`, `write_asset`, `lint_asset`,
  `list_versions`, `diff_version`, `restore_version`, `sync_asset`,
  `list_duplicates`, `export_asset`, and `import_asset`) or the CLI fallback
  (`arsenal new`, `edit`, `lint`, `sync`).

Both skills are embedded in the Arsenal binary: on first launch Arsenal opens
an integration picker so you can install them into OMP, Claude Code, OpenCode,
Codex, Pi, Gemini CLI, or Agents. Reopen the picker anytime with `:bundled` or
`arsenal setup`, or install from the shell:

```mermaid
flowchart TD
    A["First run · arsenal setup · :bundled"] --> B["Choose integration: OMP, Claude Code, OpenCode, Codex, Pi, Gemini CLI, Agents"]
    B --> C["Install discovery-skills and skill-creator into the chosen skills root"]
    C --> D["Agent receives a user prompt"]
    D --> E["Gather context: task, languages, principles, changed/open files"]
    E --> F["Rank installed assets with context-aware suggest_skills · arsenal suggest · harness catalog"]
    F -->|high or medium confidence| G["Read matched skill via skill://NAME and follow it"]
    F -->|no confident match| H["Answer without a skill"]
```

```sh
arsenal bundled --integration claude
arsenal bundled --integration pi --integration codex
arsenal bundled --integration all
arsenal bundled --integration pi --force
arsenal bundled --dest ~/.custom/skills
arsenal bundled --list                   # show destinations, skills, and status
arsenal bundled --status                 # alias for --list
# or from a checkout
arsenal import ./skills/discovery-skills --integration codex
arsenal import ./skills/skill-creator --integration codex
```

Over MCP, the `install_bundled_skill` tool performs the same bundled-skills
install into a documented integration root.

`bundled`, `install`, and `import` accept `--integration <id>` instead of
`--dest`; `--integration` is repeatable and the special id `all` targets every
integration that supports the asset's kind. `--dest` cannot be combined with
`--integration`. `arsenal bundled --list` reports one entry per bundled skill
and destination with its status (`missing`, `current`, or `outdated`), and
`--json` is available for scripting. The TUI picker shows each destination's
aggregate status: missing if any bundled skill is missing, outdated if any is
outdated, otherwise current. Installing installs missing skills and updates
outdated ones automatically, skipping current copies; use `--force` to
reinstall every bundled skill. Installing fails with an `already current`
message when every bundled skill is current and `--force` was not passed.

## Harness instructions

Installing `discovery-skills` makes it available, but agents do not always
auto-invoke it: auto-invocation is not guaranteed unless harness instructions or
hooks call discovery. Print the ready-to-paste routing snippet with:

```sh
arsenal instructions
arsenal instructions --integration claude
```

The command prints a `## Skill discovery` snippet; it does not modify files.
`--integration ID` tailors the target file hint: `CLAUDE.md` for Claude Code and
`AGENTS.md` for other integrations, such as Codex, OMP, OpenCode, Pi, Gemini
CLI, and Agents. Add the snippet to that file so the agent calls the MCP
`suggest_skills` tool (with `languages`, `principles`, `paths`, and
`changed: true`) or `arsenal suggest "PROMPT" --changed --json` before a task,
reads the confidence, and uses only high/medium results. You can instead wire a
hook or startup command that invokes the same discovery flow.

## Integrations

Arsenal discovers the documented user and project roots for the major agent
tools. Existing sources are labeled by integration in the Sources tab and the
install/create forms.

| Integration | User root | Project root | Kinds |
| --- | --- | --- | --- |
| OMP | `~/.omp/agent` | `./.omp` | skills, agents, commands, rules |
| Claude Code | `~/.claude` | `./.claude` | skills, agents, commands, rules |
| OpenCode | `~/.config/opencode` | `./.opencode` | skills, agents, commands |
| Codex | `~/.codex` | `./.codex` | skills |
| Pi | `~/.pi/agent` | `./.pi` | skills, commands |
| Gemini CLI | `~/.gemini` | `./.gemini` | skills |
| Agents | `~/.agents`, `~/.agent` | `./.agents`, `./.agent` | skills, agents, commands, rules |
| GitHub | — | `./.github` | skills |

Each root uses the tool's normal `<kind>s/` layout, for example
`~/.config/opencode/skills/<name>/SKILL.md`. Pi commands are stored under its
`prompts` directory: `~/.pi/agent/prompts` for the user root and `./.pi/prompts`
for the project root (skills use `skills`).

Integration ids (`omp`, `claude`, `opencode`, `codex`, `pi`, `gemini`,
`agents`) select a destination with `--integration` on `install`, `import`,
and `bundled`. Pass `--integration` more than once to target several
integrations, or use `--integration all` to target every matching integration;
`--dest` remains mutually exclusive with `--integration`.

When more than one destination exists, the create and install forms start at
`choose integration`; select the target with `←`/`→` before submitting. With one
destination it is preselected.

`arsenal integrations` prints every supported integration root and whether it
exists; `--json` is available for scripting.

### OMP discovery

OMP reads its native roots directly. It only reads foreign `~/.claude` user
skills when `~/.omp/agent/config.yml` opts in:

```yaml
enabledProviders:
  - claude
```

Project-local `.claude` sources do not require this opt-in. In the CLI,
`install`, `import`, and `new` without `--dest` or `--integration` prefer the
configured OMP native root for that kind when present, and otherwise use the
first configured source of that kind; they fail with an error when no source of
that kind is configured. The TUI requires a destination when several sources
exist.

## Asset conventions

| Kind | Layout | Frontmatter |
| --- | --- | --- |
| `skill` | `<root>/<name>/SKILL.md` | `name`, `description`, `tags`, optional `languages`, `principles`, `tasks`, `applies_to` |
| `agent` | `<root>/<name>.md` | `name`, `description`, `tools` |
| `command` | `<root>/<name>.md` | `description` |
| `rule` | `<root>/<name>.md` | `description`, `globs` |
| `snippet` | `<root>/<name>.md` | `name`, `description` |

- Skills are directories containing `SKILL.md`; flat `*.md` files directly in a
  skill root are also accepted.
- Other kinds are `*.md` files scanned recursively up to the configured
  `behavior.scan_depth`.
- Frontmatter is YAML between `---` lines. If parsing fails, a lenient
  `key: value` parser keeps the file usable. `tags`/`keywords` accepts a comma
  list, an inline list, or a block list.
- Displayed name: frontmatter `name`, then the directory name/file stem.
- Displayed description: frontmatter `description`, then the first prose line.
- Skills can optionally declare routing metadata (`languages`, `principles`,
  `tasks`, `applies_to`); skills without it still participate through legacy
  inference from `name`, `description`, and `tags`.

## Keymaps

Vim-style sequences are supported (`g g` is a sequence, not two independent
keys). Every binding is remappable.

| Key | Action |
| --- | --- |
| `j` / `k` / `↓` / `↑` | Move down / up |
| `g g` / `G` / `home` / `end` | Top / bottom |
| `ctrl-d` / `ctrl-u` | Half page down / up |
| `ctrl-f` / `ctrl-b` / `pgdn` / `pgup` | Page down / up |
| `J` / `K` | Scroll preview |
| `/` | Focus search |
| `ctrl-h` | Focus search |
| `ctrl-l` | Focus preview |
| `n` / `N` | Next / previous match |
| `0`–`5` | All kinds, skills, agents, commands, rules, snippets |
| `6` | Sources tab |
| `s` | Cycle sort |
| `F` | Toggle content search |
| `t` | Toggle preview |
| `T` | Cycle theme |
| `a` | Create an asset |
| `i` | Install from git |
| `L` | Lint the selected asset |
| `H` | Snapshot history |
| `x` | Export the selected asset as a zip |
| `I` | Import from a directory or zip |
| `A` | Add a source folder |
| `enter` | Edit in the built-in editor |
| `e` | Edit in `$EDITOR` |
| `d` | Delete (confirmation, moves to trash) |
| `r` | Rename the selected asset |
| `y` | Copy path with OSC 52 |
| `o` | Reveal in file manager |
| `R` | Rescan sources |
| `g c` | Edit the configuration |
| `g k` | Edit key bindings |
| `:` | Command palette |
| `?` | Help |
| `q` | Quit |

`ctrl-c` quits outside the inline editor; inside the editor it is copy. `esc`
clears the pending sequence or active search.

On macOS Terminal, `ctrl-h` arrives as Backspace; Arsenal treats Backspace in
Normal mode as focus-search. `ctrl-left` and `ctrl-right` also focus the search
and preview panes.

The preview can be focused with `ctrl-l`; `j`/`k`, arrows, `g g`/`G`, page keys,
and `ctrl-d`/`ctrl-u` then scroll the preview instead of moving the selection.

## Search

The search bar sits below the header. Press `/` (or `ctrl-h`) to focus it; the
list and counts update live. `enter` keeps the query, `esc` restores the previous
query, and `ctrl-l` moves to the preview with the query preserved.

Terms are ANDed and fuzzy-matched against name, kind, tags, and description. A
term prefixed with `#` filters tags:

```text
/railway
/#ops deploy
```

Press `F` or use `:content on` to search document bodies too. Matching preview
lines are underlined.

## Installing assets

Press `i` or run:

```sh
arsenal install <URL|owner/repo> [--kind KIND]
                [--integration ID | --dest PATH]
                [--name NAME] [--ref REF] [--subdir PATH] [--force]
```

`--integration` is repeatable and also accepts `all`; it cannot be combined
with `--dest`.

GitHub `tree/<ref>/<path>` and `blob/<ref>/<path>` URLs work, as do `owner/repo`
and git/ssh/file URLs.

- The repository is shallow-cloned into a temporary directory; only the selected
  asset is copied.
- Skills are copied as whole directories, including scripts and references.
- Agents, commands, rules, and snippets install a single Markdown file.
- The TUI shows clone/copy progress and closes automatically on success.
- `--force` replaces an existing destination by moving the old copy to trash.

In the TUI install and import forms, focus the Source field and press `a` (or
`A`) to toggle all matching visible sources for the selected kind; the field
displays `all matching sources (N)`. Submitting runs the operation against
every visible source of that kind, and the status line reports the destination
count, for example `Import: 3 imported, 0 skipped, 0 failed (3 destinations)`
or ``Installed skill `name` (4 file(s)) → 3 destinations``.

## Suggesting, creating, and editing assets

Rank the assets that best match a prompt:

```sh
arsenal suggest "review this diff" --kind skill --limit 5
arsenal suggest deploy --kind command --json
```

`--kind` defaults to `skill` and `--limit` to `5`. Ranking normalizes plurals
and gerunds and matches a small set of synonyms, but exact matches always
outrank synonym matches.

### Context-aware routing

Pass workspace context so the best-fitting skill wins:

```sh
arsenal suggest "review my code" --changed --json
arsenal suggest "review my code" --language rust --principle security \
  --path src/auth.rs --kind skill --limit 3 --json
```

- `--language`, `--principle`, and `--path` are repeatable. Language and
  principle values are split on commas or whitespace and canonicalized (for example
  `rs` becomes `rust`, `ts` becomes `typescript`, `a11y` becomes
  `accessibility`); paths are matched against `applies_to` globs and used to
  detect languages from extensions and manifest filenames.
- `--changed` scans the current git workspace for staged, unstaged, and
  untracked changes relative to `HEAD`. On a clean tree or when git metadata is
  unavailable, it samples workspace files and project manifests (such as
  `Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, `Gemfile`,
  `pom.xml`, `build.gradle`, `composer.json`, and `Package.swift`) to infer
  languages.
- Explicit flags are merged with derived context and deduplicated.
- Text output includes a confidence column, and `--json` items add
  `confidence` (`high`, `medium`, or `low`).

For example, `review my code` in a Rust workspace with changed files and a
security principle supplies `languages: [rust]` and `principles: [security]`, so
`rust-security-review` ranks first with high confidence.

### Skill routing metadata

Skills may declare optional routing metadata in frontmatter:

```yaml
---
name: rust-security-review
description: Review Rust changes for security issues and unsafe-code risks.
tags: [review, security]
languages: [rust]
principles: [security, testing]
tasks: [review, audit]
applies_to:
  - "**/*.rs"
  - "Cargo.toml"
---
```

- `languages`: known language names, canonicalized (for example `rust`,
  `python`, `typescript`).
- `principles`: known engineering principles (for example `security`,
  `performance`, `testing`, `accessibility`).
- `tasks`: task or intent phrases that should match the skill.
- `applies_to`: glob patterns matched against explicit and changed paths.

All four fields are optional. Legacy skills without them are still inferred
from `name`, `description`, and `tags`, so existing `SKILL.md` files keep
working. `arsenal lint` reports warnings for unknown custom languages or
principles, empty or duplicate entries, and invalid `applies_to` globs; values
are canonicalized before comparison.

### Ranking and confidence

Ranking combines lexical task matching (normalized tokens, synonyms, and
phrases) with context bonuses:

- a matching declared language, principle, `applies_to` glob, or `tasks` term
  adds a bonus and a reason such as `language:rust`, `principle:security`,
  `glob:**/*.rs`, or `task:review`;
- a skill whose language, principle, or glob matches receives a
  `specificity:specialized` bonus over broad generic skills;
- results with no language, principle, or glob specialization are tagged
  `fallback:generic` in `matched`;
- a skill that declares languages and matches none of the supplied languages is
  excluded outright (hard wrong-language exclusion).

Confidence is:

- `high`: every requested context category matched (or, without context, a
  strong lexical score);
- `medium`: partial context match;
- `low`: no context match, weak lexical match, or a generic fallback.

The MCP response exposes `best_confidence` and `confident`; `confident` is true
when the best result is `high` or `medium`. With empty context, ranking
preserves the previous lexical scores, order, and count exactly for existing
prompts and callers; confidence is still reported.

Create an asset from the shell without opening the TUI:

```sh
arsenal new skill incident-runbook --description "Incident response" \
  --integration claude
arsenal new command deploy --dest ~/.config/opencode/commands --json
```

`new` accepts `--integration ID` or `--dest PATH`, but not both. Edit an
existing asset from the shell with `arsenal edit <ASSET> [--kind KIND]`.

Press `a` or use `:new agent` in the TUI:

```text
╭ New skill ─────────────────────────────────────────────╮
│ kind        skill                                      │
│ name        incident-runbook                           │
│ description Step-by-step incident response for on-call │
│ source      choose integration                         │
│ enter creates the file; tab cycles fields              │
╰────────────────────────────────────────────────────────╯
```

`tab`/`shift-tab` move between fields, `←`/`→` change kind and destination, and
`enter` writes the scaffold and selects it. Existing files are never
overwritten.

In the TUI, `:suggest [--changed] [--language L] [--principle P] [--path PATH]... <PROMPT>`
ranks assets with the same context-aware matcher (skills first), opens a
picker, and shows each result's confidence label. `:duplicates` opens the
picker on duplicate groups.

In any picker, `j`/`k` or the arrow keys move, `enter` reveals the selected
asset, and `esc` closes it.

## Duplicates and syncing

Find assets with identical content across sources:

```sh
arsenal duplicates [--kind KIND] [--json]
```

Sync an asset to one or more destinations:

```sh
arsenal sync deploy --kind skill --integration claude
arsenal sync deploy --kind skill --integration claude --integration omp
arsenal sync deploy --kind skill --dest ~/.custom/skills --dry-run --json
arsenal sync deploy --kind skill --integration claude --on-conflict rename
arsenal sync deploy --kind skill --from ~/.omp/agent/skills/deploy --integration pi
```

`--integration` and `--dest` are repeatable and may be combined; duplicate
target roots are deduplicated. When duplicate asset names exist across roots,
`--from PATH` selects the authoritative source. Conflicts default to `skip`;
`--on-conflict` chooses `skip`, `overwrite`, or `rename`, and `--dry-run`
reports the plan without writing.

In the TUI, `:duplicates` opens the duplicate picker, and `:sync [ASSET]` syncs
the current (or an exact named) asset into every other visible same-kind root,
excluding the asset's own source. It uses `skip` conflict handling and reports
the sync counts in the status line.

## Renaming assets

Rename an asset within its source root:

```sh
arsenal rename <name|path> <new-name> --kind skill
arsenal rename <name|path> <new-name> --json
```

Skills move as whole directories; flat assets rename their file. Frontmatter
`name` updates to the new slug, snapshot history follows the asset to its new
path, and an existing destination is never overwritten. In the TUI press `r`
and enter the new name (`:rename NAME` works from the command palette).

## Removing assets and Arsenal

Remove one managed asset:

```sh
arsenal remove                 # choose from the installed asset list
arsenal remove <name|path>
arsenal remove <name|path> --kind skill
arsenal remove <name|path> --purge
```

By default assets move to `~/.local/share/arsenal/trash`. `--purge` deletes
permanently. Skills are removed as whole directories.

Remove Arsenal itself:

```sh
arsenal uninstall
```

This removes the running binary, the launcher cache, and the global
`arsenal-tui` package when launched through npm/Bun. Configuration and managed
assets are preserved.

## Editing

`enter` opens the selected Markdown file in a full-pane editor with line
numbers. `ctrl-s` saves atomically; dirty buffers ask before discard. `ctrl-z` /
`ctrl-r` undo and redo. `e` still opens the document in `$EDITOR`.

## Validation

`L` lints the selected asset; the preview shows a one-line summary and the
modal lists each diagnostic. `arsenal lint` does the same from the shell and
exits non-zero on errors (`--strict` also fails on warnings):

```sh
arsenal lint
arsenal lint deploy --kind skill --json
```

Rules are per kind and configurable under `[lint]`: required `name`/
`description`, length limits, kebab-case, XML angle brackets, reserved words,
tags, body length, `model_pattern` regex, and rule `globs`/`alwaysApply`.
Skill routing metadata is checked too: unknown custom `languages`/`principles`,
empty or duplicate entries, and invalid `applies_to` globs are reported as
warnings.

Agent Skills metadata is validated as well: empty `license`, `metadata`, or
`allowed-tools`, an empty or over-500-character `compatibility`, a
`SKILL.md` body over 500 lines, and references to missing `references/`,
`scripts/`, or `assets/` files are reported.

## History

Every Arsenal write snapshots the asset first in
`~/.local/share/arsenal/history/` (content-addressed blobs plus a per-asset
index). Skills are snapshotted as whole bundles, including scripts and
reference files.

```mermaid
flowchart TD
    W["Write: editor · MCP · import · restore"] --> E{"history.enabled?"}
    E -->|no| A["Atomic write"]
    E -->|yes| R["Read current bundle"]
    R --> H["SHA-256 each file and the bundle"]
    H --> D{"Same as newest snapshot?"}
    D -->|yes| A
    D -->|no| B["Store missing blobs<br/>history/blobs/sha256"]
    B --> I["Append version<br/>history/assets/key/index.jsonl"]
    I --> P{"Exceeds max_versions<br/>or max_age_days?"}
    P -->|no| A
    P -->|yes| G["Rewrite index<br/>GC unreferenced blobs"]
    G --> A
```

`key` is the SHA-256 of the canonical asset path; renaming or moving a skill
starts a new history. Identical bundles are ignored, and version numbers only
advance when the bundle changes. File and directory modes are part of the
snapshot hash and are restored; index updates are serialized with a lock.

```sh
arsenal history deploy
arsenal diff deploy --from 2
arsenal restore deploy --version 2
```

`H` opens the same history in the TUI; `r` then `y` restores the selected
version. The current state is snapshotted and moved to the trash before a
restore. History is pruned by `[history].max_versions` and `max_age_days`.

## Export and import

`x` exports the selected asset to the current directory as a zip. The shell
version supports zip or directory output:

```sh
arsenal export deploy --to ~/backups
arsenal export deploy --to ~/backups --format dir --force
```

Import accepts a directory, a Markdown file, or a zip. Skills are validated
first; `--allow-invalid` overrides lint errors, and conflicts default to skip:

```sh
arsenal import ~/backups/deploy.zip --dest ~/.claude/skills
arsenal import ./skills --on-conflict rename --dry-run
```

Zip extraction rejects absolute paths, `..`, symbolic links, oversized files,
and archives that expand beyond the configured limits.

## Sources

Press `6` for the Sources tab. It shows every configured root with its
integration label, kind, existence, and asset count. `/` filters sources; `y`
copies the path; `o` opens it.

Add a source from the TUI with `A`, or from the shell:

```sh
arsenal sources add ~/extra-skills
arsenal sources add ~/work/agent-assets --kind agent
arsenal sources list [--json] [--all]
arsenal sources remove ~/extra-skills
arsenal sources prune [--dry-run] [--json]
```

Sources added this way are stored in `config.sources.toml` next to the main
config; `config.toml` is not rewritten.

`arsenal sources list` hides missing labeled integration roots by default;
`--all` includes them. `arsenal sources prune` removes missing documented
integration roots from both `config.toml` and `config.sources.toml`, preserving
comments, custom paths, and existing directories. `--dry-run` reports what
would be removed without writing; `--json` emits
`{removed: [{kind, path, label}], kept, dry_run}`.

By default the Sources tab and source pickers hide missing labeled integration
roots; set `[behavior].show_missing_sources = true` to show them. Custom missing
paths are always shown.

## CLI

```text
arsenal [--config PATH] [--root KIND=PATH]... [--query QUERY]
arsenal list [--json] [--kind KIND] [--sort MODE] [--content]
arsenal install <URL|owner/repo> [--kind KIND]
                [--integration ID... | --dest PATH] [--name NAME] [--ref REF]
                [--subdir PATH] [--force]
arsenal remove [NAME|PATH] [--kind KIND] [--purge]
arsenal suggest <PROMPT>... [--kind KIND] [--limit N]
                [--language L]... [--principle P]... [--path PATH]...
                [--changed] [--json]
arsenal new <KIND> <NAME> [--description TEXT]
             [--integration ID | --dest PATH] [--json]
arsenal edit <ASSET> [--kind KIND]
arsenal rename <ASSET> <NEW_NAME> [--kind KIND] [--json]
arsenal duplicates [--kind KIND] [--json]
arsenal sync <ASSET> [--kind KIND] [--from PATH] [--integration ID...]
             [--dest PATH...] [--on-conflict skip|overwrite|rename]
             [--dry-run] [--json]
arsenal lint [QUERY] [--kind KIND] [--json] [--strict]
arsenal history <ASSET> [--kind KIND] [--json]
arsenal diff <ASSET> [--kind KIND] [--from N] [--to N]
arsenal restore <ASSET> --version N [--kind KIND]
arsenal export <ASSET> [--to PATH] [--format zip|dir] [--force]
arsenal import <PATH> [--kind KIND]
                [--integration ID... | --dest PATH]
                [--on-conflict skip|overwrite|rename] [--dry-run]
                [--allow-invalid] [--json]
arsenal bundled [--integration ID... | --dest PATH] [--list] [--status]
                [--force] [--json]
arsenal setup
arsenal instructions [--integration ID]
arsenal mcp
arsenal mcp health [--json]
arsenal acp
arsenal a2a [--listen ADDR] [--public-url URL] [--token TOKEN]
             [--max-tasks N] [--task-ttl-seconds SECONDS]
arsenal uninstall
arsenal sources list [--json] [--all]
arsenal sources add <PATH> [--kind KIND]
arsenal sources remove <PATH> [--kind KIND]
arsenal sources prune [--dry-run] [--json]
arsenal integrations [--json]
arsenal config path
arsenal config init [--force]
arsenal config validate
```

`list` prints `kind name path`; `--json` emits one object per asset with `kind`,
`name`, `description`, `tags`, `path`, `source`, and `modified` (Unix seconds).

## Protocol servers

Arsenal exposes the same asset catalog over three agent protocols:

- `arsenal mcp` — Model Context Protocol over stdio (tools and `file://` resources)
- `arsenal acp` — Agent Client Protocol v1 over stdio
- `arsenal a2a` — Agent2Agent v1 over HTTP JSON-RPC and SSE

```mermaid
flowchart LR
    Interfaces["TUI · CLI · MCP · ACP · A2A"]
    MCP["MCP server · stdio JSON-RPC"]
    ACP["ACP server · stdio JSON-RPC"]
    A2A["A2A server · HTTP JSON-RPC + SSE"]
    Card["Agent Card · /.well-known/agent-card.json"]
    Parser["Shared command parser · JSON command · tool_name JSON · plain-text suggest_skills"]
    Tools["MCP tool layer · list · read · create · write · delete · lint · history · sync · export · import · install · suggest · duplicates · bundled · sources · health"]
    Roots["Configured source roots · skills · agents · commands · rules · snippets"]
    State["Arsenal data directory · history · trash · exports"]
    Interfaces --> MCP
    Interfaces --> ACP
    Interfaces --> A2A
    ACP --> Parser
    A2A --> Parser
    A2A --> Card
    Parser --> Tools
    MCP --> Tools
    Tools --> Roots
    Tools --> State
```

ACP and A2A accept the same deterministic command forms:

- a structured JSON object: `{"tool":"list_assets","arguments":{"kind":"skill"}}`;
- a tool name plus JSON arguments: `list_assets {"kind":"skill"}`;
- any other text, which is ranked with `suggest_skills` (for example
  `review my code`).

Both adapters call the same in-process MCP tool layer, so source-root,
path-boundary, lint, history, and trash behavior is identical to MCP.

## MCP server

`arsenal mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io)
server over stdio, so an agent can inspect and change the same assets the TUI
manages. It uses the same configuration, `--root` overrides, and source roots;
stdout carries JSON-RPC only and warnings go to stderr.

MCP is stricter than the CLI about filesystem boundaries: `export_asset` may
only write inside a configured source or the Arsenal exports directory
(`${XDG_DATA_HOME:-~/.local/share}/arsenal/exports`), `import_asset` may only
read from those locations, and `install_asset` accepts only public
HTTP(S)/SSH/git repositories (no `file://`, loopback, or private hosts).
Symlinked skill entrypoints and bundle files are rejected during install/import.
Use the CLI when you intentionally need to read or write elsewhere.

Register it with any stdio MCP client. For Claude Code:

```sh
claude mcp add arsenal -- arsenal mcp
```

For Claude Desktop or another `mcpServers` config:

```json
{
  "mcpServers": {
    "arsenal": {
      "command": "arsenal",
      "args": ["mcp"]
    }
  }
}
```

Add global flags before the subcommand to pin roots:

```json
{
  "mcpServers": {
    "arsenal": {
      "command": "arsenal",
      "args": ["--root", "skill=/absolute/path/to/skills", "mcp"]
    }
  }
}
```

Tools:

| Tool | Purpose |
| --- | --- |
| `list_assets` | Filter by kind, fuzzy query, `#tag`, or body content |
| `read_asset` | Read Markdown, metadata, and a skill's file list |
| `create_asset` | Scaffold or write a new asset in a configured root (`integration` supported) |
| `write_asset` | Replace an existing asset's full Markdown document |
| `rename_asset` | Rename an asset within its source root, updating its path, frontmatter name, and history |
| `delete_asset` | Move an asset to the trash, or `purge` it |
| `install_asset` | Clone a GitHub/git asset into a configured root (`integration` supported) |
| `suggest_skills` | Rank skills using a prompt plus optional language, principle, path, and changed-file context; returns scores, matched terms, and confidence |
| `list_duplicates` | Find assets with identical content across sources |
| `sync_asset` | Sync an asset to integrations or destinations with conflict handling |
| `lint_asset` | Validate an asset and return diagnostics |
| `list_versions` | Snapshot history for an asset |
| `diff_version` | Unified diff between snapshots or the working tree |
| `restore_version` | Restore a snapshot (current state is trashed) |
| `export_asset` | Export an asset as zip or directory |
| `import_asset` | Import from a directory, Markdown file, or zip (`integration` supported) |
| `list_sources` | Show configured roots, kinds, and existence (visible sources only) |
| `server_health` | Version, protocol, source status, asset counts, bundled skill installations, warnings |
| `install_bundled_skill` | Install or update all bundled skills into a documented integration root (`integration` required; optional `force`) |

`suggest_skills` accepts `{prompt, kind?, limit?, languages?: string[],
principles?: string[], paths?: string[], changed?: bool}` and returns:

```json
{
  "results": [{"asset": {}, "score": 0, "matched": [], "confidence": "high"}],
  "total": 1,
  "context": {"languages": ["rust"], "principles": ["security"], "paths": ["src/lib.rs"]},
  "best_confidence": "high",
  "confident": true
}
```

`best_confidence` is the confidence of the top result (`high`, `medium`, `low`,
or `none` when there are no results); `confident` is true when it is `high` or
`medium`. Without context inputs the previous lexical ranking is preserved.

- Tools return both text content and `structuredContent` for object results;
  `tools/list` and `resources/list` accept opaque `cursor` pagination.
- `install_bundled_skill` requires `integration`, resolves that integration's
documented user skill root, and adds it to the source overlay
(`config.sources.toml`) if it is not configured yet. It installs missing
bundled skills and updates outdated ones there (`force` defaults to `false` and
reinstalls current copies too) and returns
`{integration, root, source_added, skills: [{name, path, status_before, status_after}]}`.
Onboarding therefore works even when the integration root has not been
configured before. `list_sources` and `server_health` report only visible
sources, respecting `show_missing_sources`.

Health checks:

- MCP `ping` returns an empty result while the server is accepting requests.
- `arsenal mcp health` runs a one-shot preflight without starting the server.
  It reports `ok`, `degraded` (scan warnings), or `unhealthy` (no source
  directories exist), and exits non-zero only when unhealthy. Add `--json` for
  monitoring.
- The `server_health` tool returns the same report to an agent.

Assets are also exposed as `file://` resources via `resources/list` and
`resources/read`. Writes are restricted to assets found in configured source
roots; creation and installation only target configured roots. Deletes honor
`behavior.trash` and move to `~/.local/share/arsenal/trash` by default.

## ACP server

`arsenal acp` runs an [Agent Client Protocol](https://agentclientprotocol.com)
v1 server over stdio. It exposes the same deterministic asset-management tools
as MCP and never calls a language model. The server supports `initialize`,
`session/new`, `session/list`, `session/prompt`, `session/cancel`, and
`session/close`. Prompts use the shared [command forms](#protocol-servers) and
emit `session/update` notifications for `tool_call`, `tool_call_update`,
and `agent_message_chunk`.

```mermaid
sequenceDiagram
    participant Client as ACP client
    participant Server as arsenal acp
    participant Tools as MCP tool layer
    participant Disk as Source roots and data dir
    Client->>Server: initialize { protocolVersion: 1 }
    Server-->>Client: protocolVersion, agentInfo, agentCapabilities
    Client->>Server: session/new { cwd, mcpServers }
    Server-->>Client: result { sessionId }
    Client->>Server: session/prompt { sessionId, prompt: [text] }
    Note over Server: Parse JSON command, tool_name {json}, or plain text
    Server-->>Client: session/update { update: tool_call, status: pending }
    Server->>Tools: invoke_tool(tool, arguments)
    Tools->>Disk: read, write, lint, sync, install, export, import
    Disk-->>Tools: files and results
    Tools-->>Server: JSON result
    Server-->>Client: session/update { update: tool_call_update, status: completed }
    Server-->>Client: session/update { update: agent_message_chunk }
    Server-->>Client: result { stopReason: "end_turn" }
    Client--)Server: session/cancel (notification)
    Note over Server: Active prompt flags stop at the next tool boundary
    Client->>Server: session/close { sessionId }
    Server-->>Client: result {}
```

`session/new` requires an absolute `cwd`; `mcpServers` is accepted and ignored
because Arsenal does not connect to other MCP servers. Up to 32 prompt workers
run concurrently; excess requests receive a `-32000` error. `session/cancel`
marks every active prompt for that session and `session/close` cancels and
removes the session. Unsupported prompt block types and sessions missing from
the server return JSON-RPC errors.

## A2A server

`arsenal a2a` runs an [Agent2Agent](https://a2a-protocol.org) v1 JSON-RPC
server over HTTP. It binds `127.0.0.1:8787` by default and prints the listening
URL:

```sh
export ARSENAL_A2A_TOKEN=secret
arsenal a2a --listen 127.0.0.1:8787
arsenal a2a --listen 0.0.0.0:8787 --public-url https://arsenal.example.com
arsenal a2a
```

```mermaid
sequenceDiagram
    participant Remote as Remote A2A agent
    participant Server as arsenal a2a
    participant Tools as MCP tool layer
    participant Disk as Source roots and data dir
    Remote->>Server: GET /.well-known/agent-card.json
    Server-->>Remote: AgentCard { supportedInterfaces, skills }
    Note over Remote,Server: Authorization: Bearer token when --token or ARSENAL_A2A_TOKEN is set
    Remote->>Server: POST /a2a SendMessage { message.parts }
    Note over Server: Validate Host, Origin, Content-Type and parse command
    Server->>Tools: invoke_tool(tool, arguments)
    Tools->>Disk: manage assets
    Disk-->>Tools: files and results
    Tools-->>Server: JSON result
    Note over Server: Persist task in data_dir/a2a/tasks.json (bounded by max-tasks and task-ttl-seconds)
    Server-->>Remote: result { task: TASK_STATE_COMPLETED, artifacts, history }
    Remote->>Server: POST /a2a GetTask { id }
    Server-->>Remote: result { task }
    Remote->>Server: POST /a2a SendStreamingMessage
    Server-->>Remote: text/event-stream · data: { result: { task } }
```

- `GET /.well-known/agent-card.json` serves the Agent Card (with `ETag`,
  `Cache-Control`, and `If-None-Match` support); `/.well-known/agent.json` is
  an alias.
- `POST /a2a` accepts A2A JSON-RPC methods `SendMessage`,
  `SendStreamingMessage` (SSE), `GetTask`, `ListTasks`, and `CancelTask`.
  Legacy method aliases such as `message/send` and `tasks/get` are accepted.
- Message parts use the same [command forms](#protocol-servers): a `data` part
  containing `{"tool":"...","arguments":{...}}`, or `text` containing either a
  command or plain text for `suggest_skills`. Tasks complete synchronously.
- Tasks are persisted to
  `${XDG_DATA_HOME:-~/.local/share}/arsenal/a2a/tasks.json`. The store keeps
  at most 500 tasks for 7 days by default; `--max-tasks` and
  `--task-ttl-seconds 0` override those limits. `GetTask` and `ListTasks` read
  this persistent store.
- `GET /health` returns basic server status. `GetExtendedAgentCard` returns the
  authenticated Agent Card and the card advertises `extendedAgentCard: true`.
  Push notifications are not advertised: push calls return `-32003`
  `PUSH_NOTIFICATION_NOT_SUPPORTED`. `SubscribeToTask` returns `-32004`
  because tasks complete synchronously.
- RPC requests must send `Content-Type: application/json` or
  `application/a2a+json`. The HTTP server validates the `Host` header and any
  `Origin` header against the listener/public URL, so browser-originated
  cross-site requests are rejected.
- Bearer authentication is required on RPC calls. Pass `--token` or
  `ARSENAL_A2A_TOKEN`; on a loopback listener with neither set, Arsenal
  generates a token and prints it to stderr. The Agent Card stays public and
  advertises `bearerAuth`. Non-loopback listeners require an explicit token,
  and an unspecified listen address requires `--public-url`.
- Writes go through the same MCP tool boundaries and configured source roots.
  Binding to a non-loopback address should sit behind TLS or a trusted reverse
  proxy.
- MCP, ACP, and A2A write one structured JSON log line per request to stderr
  (`ts`, `component`, `method`, `status`, `duration_ms`); stdout remains
  protocol-only. On Unix, `SIGINT`/`SIGTERM` stop `arsenal a2a` gracefully and
  join active connections.

## Configuration

Resolution order:

1. `--config PATH`
2. `$ARSENAL_CONFIG`
3. `.arsenal.toml` in the current directory or nearest ancestor
4. `$XDG_CONFIG_HOME/arsenal/config.toml`
5. `~/.config/arsenal/config.toml`

The file is created on first use. `arsenal config init --force` rewrites it.

```toml
[editor]
command = ""                 # empty: $VISUAL, $EDITOR, then vi
args = ["+{line}", "{file}"]

[layout]
list_width = 38
show_preview = true

[search]
content = false              # search bodies by default

[behavior]
scan_depth = 4
confirm_delete = true
trash = true                 # move deletes to the trash directory
show_missing_sources = false # hide missing labeled integration roots in Sources, pickers, sources list, and protocol servers

[lint]
max_name = 64
max_description = 1024
min_body = 40
reserved = []                # words rejected in skill/agent/snippet names

[history]
enabled = true
max_versions = 50
max_age_days = 180
max_file_bytes = 26214400

[theme]
preset = "dark"              # dark | light | mono
# accent = "cyan"
# border = "darkgray"
# muted = "gray"
# success = "green"
# warning = "yellow"
# error = "red"
# skill = "cyan"
# agent = "magenta"
# command = "green"
# rule = "yellow"
# snippet = "blue"

[keys]
# "quit" = "q"
# "search" = "/"
# "focus_preview" = "ctrl-l"
```

Keys changed in the `g k` editor are stored in `config.keys.toml`. Sources added
with `A` or `arsenal sources add` are stored in `config.sources.toml`.
`arsenal sources prune` removes missing documented integration roots from both
`config.toml` and `config.sources.toml` while preserving comments, custom
paths, and existing directories.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run
```

Golden routing tests in the test suite pin representative prompt-plus-context
cases (languages, principles, paths, changed files, fallback, and no-context
compatibility) to expected skills and confidence labels. See
[`docs/real-project-routing-validation.md`](docs/real-project-routing-validation.md)
for MCP and TUI validation in real C#, JS/Node, TypeScript, and Rust projects,
with Pele-compatible Mermaid diagrams. `tests/real_scenarios.rs` exercises CLI,
MCP, ACP, and A2A end to end against the compiled binary and real files;
`tests/tui_scenarios.rs` drives the TUI through a PTY for interactive search,
sources, help, preview, create, and delete flows.

The repository has two CI workflows:

- `ci.yml` — format, clippy, tests, release build, and packaging checks.
- `release-bun.yml` — tag-triggered binary build, GitHub release, and Bun/npm
  publish.

## License

MIT. See [LICENSE](LICENSE). Arsenal's data practices are described in
[PRIVACY.md](PRIVACY.md).
