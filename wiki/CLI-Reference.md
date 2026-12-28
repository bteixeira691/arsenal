# CLI Reference

Arsenal 0.8.0 command-line reference. Run `arsenal --help` or `arsenal <command> --help` for the built-in summary.

## Global options

```text
arsenal [--config PATH] [--root KIND=PATH]... [--query QUERY] [COMMAND]
```

| Option | Meaning |
| --- | --- |
| `--config PATH` | Configuration file to use instead of resolution order |
| `--root KIND=PATH` | Replace all configured sources for this invocation (repeatable). `KIND` is `skill`, `agent`, `command`, `rule`, or `snippet`. |
| `--query QUERY` | Initial fuzzy search query for the TUI (and equivalent search input for commands that accept it) |

Global options may appear before the subcommand (and clap accepts them after in most positions).

## Full command synopsis

```text
arsenal [--config PATH] [--root KIND=PATH]... [--query QUERY]
arsenal list [--json] [--kind KIND] [--sort kind|name|modified|path] [--content]
arsenal install <SOURCE> [--kind KIND] [--dest PATH | --integration ID...]
                [--name NAME] [--ref REF] [--subdir PATH] [--force]
arsenal remove [ASSET] [--kind KIND] [--purge]
arsenal lint [QUERY] [--kind KIND] [--json] [--strict]
arsenal history <ASSET> [--kind KIND] [--json]
arsenal diff <ASSET> [--kind KIND] [--from N] [--to N]
arsenal restore <ASSET> --version N [--kind KIND]
arsenal export <ASSET> [--kind KIND] [--to PATH] [--format zip|dir] [--force]
arsenal import <PATH> [--kind KIND] [--dest PATH | --integration ID...]
                [--on-conflict skip|overwrite|rename] [--dry-run]
                [--allow-invalid] [--json]
arsenal suggest <PROMPT>... [--kind KIND] [--limit N]
                [--language LANG]... [--principle NAME]...
                [--path PATH]... [--changed] [--json]
arsenal instructions [--integration ID]
arsenal new <KIND> <NAME> [--description TEXT]
                [--integration ID | --dest PATH] [--json]
arsenal edit <ASSET> [--kind KIND]
arsenal rename <ASSET> <NEW_NAME> [--kind KIND] [--json]
arsenal duplicates [--kind KIND] [--json]
arsenal sync <ASSET> [--kind KIND] [--from PATH]
             [--integration ID...] [--dest PATH...]
             [--on-conflict skip|overwrite|rename] [--dry-run] [--json]
arsenal setup
arsenal bundled [--list|--status] [--integration ID... | --dest PATH]
                [--force] [--json]
arsenal integrations [--json]
arsenal config path
arsenal config init [--force]
arsenal config validate
arsenal sources list [--json] [--all]
arsenal sources add <PATH> [--kind KIND]
arsenal sources remove <PATH> [--kind KIND]
arsenal sources prune [--dry-run] [--json]
arsenal mcp
arsenal mcp health [--json]
arsenal acp
arsenal a2a [--listen ADDR] [--public-url URL] [--token TOKEN]
             [--max-tasks N] [--task-ttl-seconds SECONDS]
arsenal uninstall
```

Running `arsenal` with no command launches the TUI. Running `arsenal setup` launches the TUI with the bundled-skill picker open.

## Reading assets

### `arsenal list`

Prints assets without launching the TUI.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--json` | false | Emit a JSON array (one object per asset) |
| `--kind KIND` | none | Restrict to `skill`, `agent`, `command`, `rule`, or `snippet` |
| `--sort MODE` | `kind` | Sort by `kind`, `name`, `modified`, or `path` |
| `--content` | false | Search document bodies in addition to names, tags, and descriptions |

Text output is `kind  name  path`. JSON objects contain `kind`, `name`, `description`, `tags`, `path`, `source`, and `modified` (Unix seconds).

`--query` is global and is applied as the search query.

### `arsenal suggest`

Ranks installed assets for a prompt.

| Flag | Default | Meaning |
| --- | --- | --- |
| prompt (positional, one or more words) | required | Task text |
| `--kind KIND` | `skill` | `skill`, `agent`, `command`, `rule`, `snippet`, or `all` |
| `--limit N` | `5` | 1–50 |
| `--language LANG` | none | Repeatable language context |
| `--principle NAME` | none | Repeatable principle context |
| `--path PATH` | none | Repeatable workspace path; language is inferred from extensions/manifests |
| `--changed` | false | Add staged, unstaged, and untracked files from current Git workspace |
| `--json` | false | Emit a JSON array |

JSON items contain `name`, `kind`, `score`, `confidence` (`high`, `medium`, `low`), `path`, `source`, `description`, and `matched` (reasons such as `language:rust`, `principle:security`, `glob:src/**/*.rs`, `task:review`, `specificity:specialized`, `fallback:generic`).

### `arsenal instructions`

Prints the “## Skill discovery” routing snippet for a harness. `--integration ID` chooses the target hint:

- Claude Code: `CLAUDE.md`
- Other integrations: `AGENTS.md`

It does not modify files.

## Creating and editing assets

### `arsenal new <KIND> <NAME>`

Creates an asset from the kind template.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--description TEXT` | `""` | Written into frontmatter |
| `--integration ID` | none | Target integration’s user root (mutually exclusive with `--dest`) |
| `--dest PATH` | none | Explicit destination root |
| `--json` | false | Emit JSON |

### `arsenal edit <ASSET> [--kind KIND]`

Opens an existing asset in the configured external editor (`[editor].command`, else `$VISUAL`, `$EDITOR`, `vi`). `{file}` and `{line}` placeholders in `[editor].args` are substituted.

### `arsenal rename <ASSET> <NEW_NAME> [--kind KIND] [--json]`

Renames an asset within its current source root. Skills move as whole
directories; flat assets rename their Markdown file. The frontmatter `name`
field updates to the new slug (when the document already has frontmatter), the
asset's snapshot history moves to the new path, and an existing destination is
never overwritten. `--json` emits `kind`, `old_name`, `name`, `old_path`,
`path`, and `history`.

### `arsenal remove [ASSET]`

Removes an asset. With no asset it reads assets from the configured sources and asks for a one-based selection on a terminal (`1..N`, empty cancels, `0` and out-of-range values are rejected). Skills are removed as whole directories. By default the asset moves to `~/.local/share/arsenal/trash`; `--purge` deletes permanently. `--kind` filters candidates.

## Validation and history

### `arsenal lint [QUERY] --kind KIND --json --strict`

Lints one asset (exact name/path/fuzzy query) or all assets. `--json` emits one JSON object per asset with diagnostics (JSON lines). `--strict` exits non-zero on warnings. See the full rule table in [Assets and Skills](Assets-and-Skills#lint-rules).

### `arsenal history <ASSET> [--kind KIND] [--json]`

Lists snapshots newest first. `--json` emits one snapshot JSON object per line.

### `arsenal diff <ASSET> [--kind KIND] [--from N] [--to N]`

Prints a unified diff. Defaults: newest snapshot to working tree. `--from`/`--to` select versions.

### `arsenal restore <ASSET> --version N [--kind KIND]`

Restores a snapshot. The current working state is snapshotted and moved to trash first. Prints restored version and trash location.

## Transfer

### `arsenal export <ASSET> [--to PATH] [--format zip|dir] [--force]`

Exports a skill bundle or flat asset. Default format is `zip`; default destination is the current directory. `--force` replaces an existing destination.

### `arsenal import <PATH> [--kind KIND]`

Imports from a directory, Markdown file, or zip.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--kind KIND` | `skill` | Asset kind |
| `--dest PATH` | configured source for kind | Destination root (single path; use `--integration` for multiple) |
| `--integration ID` | none | Integration user root; repeatable, `all` supported; mutually exclusive with `--dest` |
| `--on-conflict POLICY` | `skip` | `skip`, `overwrite`, or `rename` |
| `--dry-run` | false | Report without writing |
| `--allow-invalid` | false | Import even when lint reports errors |
| `--json` | false | Emit JSON report |

`--integration` and `--dest` are mutually exclusive.

### `arsenal duplicates [--kind KIND] [--json]`

Finds groups of same-kind assets with identical content across configured sources.

### `arsenal sync <ASSET> [--kind KIND] [--from PATH]`

Copies an asset into one or more destinations/integrations.

| Flag | Meaning |
| --- | --- |
| `--from PATH` | Source path used to disambiguate duplicate asset names |
| `--integration ID` | Repeatable; `all` supported |
| `--dest PATH` | Repeatable; may be combined with `--integration` |
| `--on-conflict POLICY` | `skip` (default), `overwrite`, or `rename` |
| `--dry-run` | Report the plan without writing |
| `--json` | Emit JSON report |

Target roots are deduplicated. A conflict defaults to `skip`. The command exits non-zero if any item failed.

## Installing from git

### `arsenal install <SOURCE>`

`SOURCE` can be a GitHub repository URL, GitHub `tree/<ref>/<path>` or `blob/<ref>/<path>` URL, `owner/repo`, or an HTTP(S)/SSH/git/file URL.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--kind KIND` | `skill` | Asset kind |
| `--dest PATH` | configured source | Destination root; mutually exclusive with `--integration` |
| `--integration ID` | none | Repeatable; `all` supported; mutually exclusive with `--dest` |
| `--name NAME` | derived | Override the installed name |
| `--ref REF` | default branch | Branch, tag, or commit |
| `--subdir PATH` | repository root | Subdirectory inside the repository |
| `--force` | false | Replace an existing destination (moves old copy to trash) |

The source repository is shallow-cloned into a temporary directory; only the selected asset is copied. MCP `install_asset` rejects `file://`, loopback, and private hosts, while the CLI accepts local git URLs for development.

## Bundled skills and integrations

### `arsenal bundled [--list|--status] [--integration ID... | --dest PATH] [--force] [--json]`

Installs or updates the embedded `discovery-skills` and `skill-creator`.

- `--list` / `--status`: show destinations, skills, paths, and status (`missing`, `current`, `outdated`).
- `--integration ID`: repeatable; `all` targets every integration supporting skills.
- `--dest PATH`: direct skills root (mutually exclusive with `--integration`).
- `--force`: reinstall even when current.
- `--json`: machine-readable output.

Installing when all skills are already current fails with an `already current` message unless `--force` is passed. See [Bundled Skills](Bundled-Skills).

### `arsenal integrations [--json]`

Lists supported integration roots with id/name/kind/path and whether each exists. `--json` emits objects with `id`, `name`, `kind`, `path`, `exists` (see [Integrations and Storage](Integrations-and-Storage)).

## Configuration

### `arsenal config path`

Prints the resolved config file path.

### `arsenal config init [--force]`

Writes the commented default config. Without `--force`, refuses if it already exists.

### `arsenal config validate`

Parses an existing config, prints `ok <path>`, and reports warnings for invalid values, unknown key actions, and bad key sequences as stderr `warning:` lines. Exits non-zero if the config cannot be parsed or does not exist.

## Sources

### `arsenal sources list [--json] [--all]`

Lists effective sources with kind, status, and path. By default hides missing labeled integration roots; `--all` includes them.

### `arsenal sources add <PATH> [--kind KIND]`

Validates that `PATH` is a directory and appends it to `config.sources.toml` (`--kind` defaults to `skill`). Prints whether it was added or already configured.

### `arsenal sources remove <PATH> [--kind KIND]`

Removes matching entries from the sources overlay (main `config.toml` is not modified).

### `arsenal sources prune [--dry-run] [--json]`

Removes missing documented integration roots from both `config.toml` and `config.sources.toml`, preserving comments and custom paths. JSON shape: `{removed: [{kind, path, label}], kept, dry_run}`.

## Protocol servers

### `arsenal mcp [health]`

- `arsenal mcp`: serves MCP over stdio (JSON-RPC 2.0).
- `arsenal mcp health [--json]`: one-shot preflight; exits non-zero only when unhealthy. See [MCP Server](MCP-Server).

### `arsenal acp`

Serves ACP v1 over stdio. See [ACP Server](ACP-Server).

### `arsenal a2a`

Serves A2A v1 JSON-RPC over HTTP. Flags:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--listen ADDR` | `127.0.0.1:8787` | Bind address |
| `--public-url URL` | derived from listen | Public base URL in the Agent Card |
| `--token TOKEN` | `$ARSENAL_A2A_TOKEN` | Bearer token for RPC calls; loopback generates one if absent |
| `--max-tasks N` | `500` | Maximum tasks retained |
| `--task-ttl-seconds SECONDS` | `604800` | Drop tasks older than this; `0` keeps forever |

See [A2A Server](A2A-Server).

## Uninstall

### `arsenal uninstall`

Removes the Arsenal executable; with the npm/Bun launcher it removes the launcher cache and attempts to uninstall the global package. It refuses to remove binaries under `target/debug/` or `target/release/`.

## Exit codes and output conventions

- `0` on success.
- `1` on an error, including:
  - unknown kind/query/sort/conflict policy;
  - failed lint errors;
  - `lint --strict` with warnings;
  - import/sync failures;
  - `mcp health` when status is `unhealthy`;
  - missing config for `config validate`;
  - invalid destinations or mutually exclusive options.
- Most human output goes to stdout; warnings and errors use stderr (`arsenal: <error>`).
- JSON modes: `list`, `suggest`, `duplicates`, `export`/`import` reports, `sync` reports, `bundled`, `integrations`, `sources list/prune`, `history`, `lint`, and `new` have `--json` where documented.
