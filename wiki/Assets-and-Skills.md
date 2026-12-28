# Assets and Skills

Arsenal manages five Markdown asset kinds. Every asset is a plain file on disk; Arsenal never moves assets into a proprietary database.

## Kinds and layouts

| Kind | Default layout | Required frontmatter | Optional/common frontmatter |
| --- | --- | --- | --- |
| `skill` | `<root>/<name>/SKILL.md` (or flat `<root>/<name>.md`) | `name`, `description` | `tags`/`keywords`, `languages`, `principles`, `tasks`, `applies_to`, `license`, `compatibility`, `metadata`, `allowed-tools` |
| `agent` | `<root>/<name>.md` | `name`, `description` | `tags`, `tools`, `model`, `model_pattern` |
| `command` | `<root>/<name>.md` | `description` | `tags` |
| `rule` | `<root>/<name>.md` | `description` | `tags`, `globs`, `alwaysApply` |
| `snippet` | `<root>/<name>.md` | `name`, `description` | `tags` |

- Skills are directories containing `SKILL.md`. Flat `*.md` files directly in a skill root are also accepted.
- Non-skill kinds are `*.md` files scanned recursively up to `behavior.scan_depth` (default 4) or a source-specific `depth`.
- Hidden files/directories (starting with `.`) are skipped.
- Symlinked skill entrypoints and bundle files are rejected by install/import and write boundaries.
- Names are case-insensitive and can be singular or plural in CLI flags (`skill`/`skills`).

## Display name and description

- Displayed name: frontmatter `name`, then directory name/file stem.
- Displayed description: frontmatter `description`, then the first prose line of the body.
- `tags` and `keywords` accept a comma list, inline YAML list, or block list. Leading `#` is stripped.
- Frontmatter is YAML between `---` lines. If YAML parsing fails, a lenient `key: value` parser keeps the file usable.
- Terminal control characters are stripped from displayed names/descriptions and bodies.

## Skill bundle conventions

```text
my-skill/
├── SKILL.md          # required: metadata + instructions
├── scripts/          # optional: executable helpers
├── references/       # optional: detailed docs loaded on demand
├── assets/           # optional: templates, data, images
└── ...               # any additional files are preserved on install/export/sync
```

Arsenal recommends progressive disclosure in the [Agent Skills specification](https://agentskills.io/specification) style: keep `SKILL.md` focused and move detail to `references/` or `scripts/`.

### Agent Skills optional frontmatter

The lint engine recognizes these optional fields:

| Field | Rule |
| --- | --- |
| `license` | Optional license name or reference; an empty value warns. |
| `compatibility` | Optional environment requirements; empty warns, longer than 500 characters is an error. |
| `metadata` | Optional string key/value map; an empty value warns. |
| `allowed-tools` | Experimental space-separated tool list; an empty value warns. |

## Skill routing metadata

Skills can declare optional metadata used by `suggest` and `suggest_skills`:

```yaml
---
name: rust-security-review
description: Review Rust changes for security issues.
tags: [review, security]
languages: [rust]
principles: [security, testing]
tasks: [review, audit]
applies_to:
  - "**/*.rs"
  - "Cargo.toml"
---
```

| Field | Purpose |
| --- | --- |
| `languages` | Known language names, canonicalized |
| `principles` | Known engineering principles, canonicalized |
| `tasks` | Task or intent phrases that match the prompt |
| `applies_to` | Glob patterns matched against explicit and changed workspace paths |

Known languages:

`rust`, `python`, `javascript`, `typescript`, `go`, `java`, `kotlin`, `ruby`, `php`, `csharp`, `cpp`, `c`, `swift`, `scala`, `shell`, `sql`, `html`, `css`, `lua`, `r`, `dart`, `elixir`, `haskell`, `zig`.

Known principles:

`correctness`, `security`, `performance`, `reliability`, `maintainability`, `readability`, `style`, `accessibility`, `testing`, `documentation`, `architecture`, `observability`, `compatibility`, `safety`.

Common aliases are canonicalized, for example `rs` → `rust`, `ts` → `typescript`, `py` → `python`, `a11y` → `accessibility`, `docs` → `documentation`, `perf` → `performance`, `test` → `testing`.

Skills without routing metadata still participate through legacy inference from `name`, `description`, and `tags`.

## Search and sorting

- Search terms are ANDed and fuzzy-matched against name, kind, tags, and description.
- `#tag` filters by tag: `/#ops deploy` means tag `ops` AND fuzzy `deploy`.
- Content search (`F` in the TUI, `--content` on `list`, `content: true` on MCP tools) also matches document bodies.
- Sort modes: `kind` (default), `name`, `modified`, `path`.

## Lint rules

Run `arsenal lint [QUERY] [--kind KIND] [--json] [--strict]`, or press `L` in the TUI. `--strict` makes warnings fail the command.

| Rule | Field | Severity | Details |
| --- | --- | --- | --- |
| Missing frontmatter | `frontmatter` | warning | No YAML frontmatter found |
| Missing name | `name` | error | Required for skill, agent, snippet |
| Name length | `name` | error | Greater than `[lint].max_name` (default 64) |
| XML angle brackets | `name`, `description` | error | `<` or `>` is rejected |
| Reserved word | `name` | error | Contains a word from `[lint].reserved` |
| Kebab-case | `name` | warning | Name should match `^[a-z0-9]+(?:-[a-z0-9]+)*$` |
| Directory mismatch | `name` | warning | Skill bundle name should match directory slug |
| Missing description | `description` | error | Required for every kind |
| Description length | `description` | error | Greater than `[lint].max_description` (default 1024) |
| Empty body | `body` | error | Document body is empty |
| Short body | `body` | warning | Body shorter than `[lint].min_body` (default 40) |
| Duplicate tags | `tags` | warning | Case-insensitive duplicate tag |
| Missing tags | `tags` | warning | Missing tags on skill or agent |
| Invalid `model_pattern` | `model_pattern` | error | Not a valid regular expression |
| Empty agent `tools` | `tools` | warning | `tools` is present but empty |
| Invalid rule `alwaysApply` | `alwaysApply` | warning | Must be `true` or `false` |
| Unknown language | `languages`/`language` | warning | Not a known language |
| Duplicate/empty language | `languages`/`language` | warning | Duplicate or empty entry |
| Unknown principle | `principles`/`principle` | warning | Not a known principle |
| Duplicate/empty principle | `principles`/`principle` | warning | Duplicate or empty entry |
| Empty tasks | `tasks`/`task` | warning | Present but no terms |
| Duplicate task | `tasks`/`task` | warning | Case-insensitive duplicate term |
| Empty globs | `applies_to`/`globs` | warning | Present but no patterns |
| Invalid glob | `applies_to`/`globs` | warning | Invalid glob pattern |
| Optional skill field empty | `license`, `metadata`, `allowed-tools` | warning | Present but blank |
| Compatibility length | `compatibility` | error | More than 500 characters |
| Long skill body | `body` | warning | `SKILL.md` body over 500 lines |
| Missing skill reference | `body` | warning | A `references/`, `scripts/`, or `assets/` path in the body does not exist beside `SKILL.md` |

## Asset lifecycle and commands

| Task | CLI | TUI | MCP tool |
| --- | --- | --- | --- |
| List/search | `arsenal list` | list + search bar | `list_assets` |
| Read | `arsenal list --json` / TUI preview | preview pane | `read_asset` |
| Create | `arsenal new KIND NAME` | `a` | `create_asset` |
| Edit | `arsenal edit ASSET` | `enter` inline / `e` external | `write_asset` |
| Rename | `arsenal rename ASSET NEW_NAME` | `r` / `:rename NAME` | `rename_asset` |
| Delete | `arsenal remove ASSET` | `d` | `delete_asset` |
| Lint | `arsenal lint` | `L` | `lint_asset` |
| History | `arsenal history` | `H` | `list_versions` |
| Diff | `arsenal diff` | history modal | `diff_version` |
| Restore | `arsenal restore` | history modal `r` then `y` | `restore_version` |
| Export | `arsenal export` | `x` | `export_asset` |
| Import | `arsenal import` | `I` | `import_asset` |
| Sync | `arsenal sync` | `:sync [ASSET]` | `sync_asset` |
| Find duplicates | `arsenal duplicates` | `:duplicates` | `list_duplicates` |
| Install from git | `arsenal install` | `i` | `install_asset` |
| Rank for prompt | `arsenal suggest` | `:suggest` | `suggest_skills` |
| Show sources | `arsenal sources list` | `6` | `list_sources` |
| Health | `arsenal mcp health` | — | `server_health` |

## Install behavior

`arsenal install <URL|owner/repo>` supports GitHub `tree/<ref>/<path>` and `blob/<ref>/<path>` URLs, `owner/repo`, and git URLs. It shallow-clones into a temporary directory, resolves the selected asset, and copies only that asset. Skills are copied as whole directories including scripts and references; other kinds install a single Markdown file.

Use `--force` to replace an existing destination; the old copy moves to trash.

## Import/export behavior

- `export` creates a zip by default, or a directory with `--format dir`.
- `import` accepts a directory, Markdown file, or zip.
- Import validates skills first unless `--allow-invalid`.
- Conflict policy is `skip` (default), `overwrite`, or `rename`.
- Zip extraction rejects absolute paths, `..`, symlinks, oversized files, and archives exceeding limits.
- MCP restricts import/export paths to configured sources and Arsenal’s exports directory; the CLI allows explicit `--dest`/`--to` paths.

## Duplicate and sync behavior

- `duplicates` groups assets with identical contents within the same kind across all configured sources.
- `sync` copies an asset into configured integration roots and/or explicit destination roots. Conflict policy defaults to `skip` and supports `overwrite` and `rename`.
- `--from PATH` disambiguates duplicate names.

## Template scaffolds

`arsenal new KIND NAME --description TEXT` writes the scaffold for the kind:

- **skill**: `name`, `description`, headings for “When to use”, “Procedure”, and “Verification”.
- **agent**: `name`, `description`, `tools: [read, grep, glob, bash]`, `model: inherit`, responsibilities/output sections.
- **command**: `description` plus an empty body.
- **rule**: `description`, `globs: ["**/*"]`, `alwaysApply: false`.
- **snippet**: `name` and `description`.

Existing files are never overwritten by the create form; MCP `create_asset` supports `overwrite: true`.
