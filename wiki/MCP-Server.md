# MCP Server

`arsenal mcp` runs a Model Context Protocol server over stdio, exposing the configured asset catalog as tools and `file://` resources.

```sh
arsenal mcp
arsenal mcp health [--json]
```

- Transport: newline-delimited JSON-RPC 2.0 on stdin/stdout.
- Stdout carries protocol messages only; warnings and structured request logs go to stderr.
- `arsenal mcp health` is a one-shot preflight; it exits non-zero only when status is `unhealthy`.

## Protocol versions

`arsenal mcp` advertises protocol version `2025-11-25` and accepts:

```text
2024-11-05
2025-03-26
2025-06-18
2025-11-25
```

During `initialize`, it echoes the requested version if supported, otherwise responds with `2025-11-25`. JSON-RPC batch requests are supported for `2024-11-05` and `2025-03-26` and rejected for later versions.

## Methods

| Method | Behavior |
| --- | --- |
| `initialize` | Returns protocol version, capabilities (`tools.listChanged: false`, `resources.subscribe: false`, `resources.listChanged: false`), server info, and instructions |
| `ping` | Returns `{}` |
| `tools/list` | Returns 19 tool definitions; supports opaque cursor pagination via `nextCursor` |
| `tools/call` | Executes a tool by `name` with `arguments`; object results include both text content and `structuredContent` |
| `resources/list` | Lists every asset as a `file://` resource; supports cursor pagination |
| `resources/templates/list` | Returns an empty template list |
| `resources/read` | Reads a `file://` resource returned by `resources/list` |
| `logging/setLevel` | Acceptance stub returning `{}` |
| `completion/complete` | Returns an empty completion list |

Limits: `MAX_MESSAGE_BYTES = 8 MiB`, `MAX_READ_BYTES = 8 MiB`, `MAX_LIST = 1000`, `MAX_SKILL_FILES = 200`, at most 4 concurrent long-running calls (`install_asset`, `import_asset`, `export_asset`, `restore_version`).

## Tools

All tools validate arguments and return MCP content blocks. Success payloads are pretty-printed JSON in a `text` block, and object results also populate `structuredContent`.

### Read-only tools

| Tool | Arguments | Result |
| --- | --- | --- |
| `list_assets` | `kind?`, `query?`, `content?` (default config), `limit?` (1–1000, default 100) | `{total, returned, truncated, assets[]}`; each asset has `kind`, `name`, `description`, `tags`, `path`, `source`, `modified`, `size` |
| `read_asset` | `path` or `name`, optional `kind` | `{asset, content}` plus `files` for skill bundles |
| `lint_asset` | `path` or `name`, optional `kind` | `{asset, valid, errors, warnings, diagnostics}` |
| `list_versions` | `path` or `name`, optional `kind` | `{asset, versions[]}` |
| `diff_version` | `path` or `name`, optional `kind`, `from?`, `to?` | `{asset, from, to, diff}` |
| `suggest_skills` | `prompt` required; `kind?`, `limit?` (1–50, default 5), `languages?`, `principles?`, `paths?`, `changed?` | `{results[{asset, score, matched[], confidence}], total, context, best_confidence, confident}` |
| `list_duplicates` | `kind?` | Duplicate groups within the same kind |
| `list_sources` | none | Visible configured sources with kind, path, resolved, label, existence, asset count |
| `server_health` | none | Version, protocol, config path, source status, asset counts, bundled skill installations, warnings |

### Write and management tools

| Tool | Arguments | Result / notes |
| --- | --- | --- |
| `create_asset` | `kind`, `name` required; `description?`, `content?`, `dest?`, `integration?`, `overwrite?` | Creates scaffold or exact Markdown; `dest` and `integration` are mutually exclusive |
| `write_asset` | `path` or `name`; `content` required; `kind?` | Replaces the whole document; checks the file fingerprint since read |
| `rename_asset` | `path` or `name`; `new_name` required; `kind?` | Renames within the source root, moving skill directories and preserving history; refuses existing destinations |
| `delete_asset` | `path` or `name`; `kind?`, `purge?` | Moves to trash unless `purge: true`; skills are removed as whole directories |
| `install_asset` | `url` required; `kind?`, `dest?`, `integration?`, `name?`, `ref?`, `subdir?`, `force?` | Clones only public HTTP(S)/SSH/git repositories; rejects `file://`, loopback, private hosts |
| `export_asset` | `path` or `name`; `dest` required; `kind?`, `format?` (`zip`/`dir`), `force?` | Destination must be inside a configured source or the Arsenal exports directory |
| `import_asset` | `path` required; `kind?`, `dest?`, `integration?`, `on_conflict?` (`skip`/`overwrite`/`rename`), `dry_run?`, `allow_invalid?` | Source must be inside a configured source or exports directory |
| `restore_version` | `path` or `name`; `version` required; `kind?` | Snapshots and trashes current state before restoring |
| `sync_asset` | `path` or `name`; `kind?`, `integrations?`, `dest?` (string or array), `conflict?` (`skip`/`overwrite`/`rename`), `dry_run?` | Targets must be configured sources for the kind |
| `install_bundled_skill` | `integration` required; `force?` | Installs/updates both bundled skills into the integration’s user-level skills root and adds it to `config.sources.toml` if needed |

Tool annotations declare `readOnlyHint`, `destructiveHint`, `idempotentHint`, and `openWorldHint` where applicable.

## Resources

- `resources/list` returns every asset as:
  ```json
  {
    "uri": "file:///absolute/path/to/asset/SKILL.md",
    "name": "skill: deploy-service",
    "description": "...",
    "mimeType": "text/markdown",
    "size": 1234
  }
  ```
- `resources/read` accepts a `file://` URI from `resources/list` and returns:
  ```json
  {
    "contents": [{ "uri": "file:///...", "mimeType": "text/markdown", "text": "..." }]
  }
  ```
- `resources/read` rejects non-`file://` URIs, paths not matching a scanned asset, and files over 8 MiB.
- Skill bundles expose their entrypoint `SKILL.md`; the `read_asset` tool additionally lists all files in the skill directory.

## Security boundaries

MCP is stricter than the CLI:

- Writes are restricted to assets found in configured source roots.
- `export_asset` may only write inside a configured source or `${XDG_DATA_HOME:-~/.local/share}/arsenal/exports`.
- `import_asset` may only read from a configured source or the exports directory.
- `install_asset` only accepts public HTTP(S)/SSH/git repositories; `file://`, loopback, and private addresses are rejected.
- Symlinked skill entrypoints and bundle files are rejected during install/import.
- Deletes honor `behavior.trash` and move to `~/.local/share/arsenal/trash` by default.
- All writes use atomic writes and the same lock/history/trash mechanism as the TUI.

## Health report

`arsenal mcp health --json` and the `server_health` tool return:

```json
{
  "status": "ok",
  "healthy": true,
  "version": "0.8.0",
  "protocol": "2025-11-25",
  "config": "/path/to/config.toml",
  "sources_active": 2,
  "sources_total": 2,
  "sources": [
    { "kind": "skill", "path": "...", "resolved": "...", "label": "...", "exists": true, "assets": 3 }
  ],
  "asset_total": 3,
  "assets": { "skill": 3, "agent": 0, "command": 0, "rule": 0, "snippet": 0 },
  "bundled_skills": [
    { "name": "discovery-skills", "installations": [{ "integration": "OMP", "root": "~/.omp/agent/skills", "path": "...", "status": "missing" }] }
  ],
  "warnings": []
}
```

- `status`: `ok` (no scan warnings), `degraded` (scan warnings), or `unhealthy` (no active source directories).
- `arsenal mcp health` exits `0` for `ok`/`degraded` and `1` for `unhealthy`.

## Client registration examples

Claude Code:

```sh
claude mcp add arsenal -- arsenal mcp
```

Claude Desktop or another `mcpServers` client:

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

Pin roots explicitly:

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
