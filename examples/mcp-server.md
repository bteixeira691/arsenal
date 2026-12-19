# Using the MCP server

`arsenal mcp` exposes the same configured catalog to coding agents over the
Model Context Protocol (stdio). The agent can inspect, suggest, create, edit,
lint, snapshot, export/import, and sync assets without shelling out to Arsenal.

## Register the server

For Claude Code:

```sh
claude mcp add arsenal -- arsenal mcp
```

With a pinned skills repository (recommended for a single repo):

```sh
claude mcp add arsenal -- arsenal \
  --root skill=/absolute/path/to/skills-repo/skills mcp
```

For Claude Desktop or another `mcpServers` client:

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

With a repo-local config:

```json
{
  "mcpServers": {
    "arsenal": {
      "command": "arsenal",
      "args": ["--config", "/absolute/path/to/skills-repo/.arsenal.toml", "mcp"]
    }
  }
}
```

If the server starts in a different directory than the project, pass explicit
`paths`, `languages`, and `principles` in `suggest_skills` instead of relying on
`changed: true` workspace detection.

## Flow

```mermaid
---
title: Agent to Arsenal MCP server
---
sequenceDiagram
  participant A as Coding agent
  participant M as MCP client
  participant S as arsenal mcp
  participant C as Config and sources
  participant R as Assets and ranking

  A->>M: call ask / task
  M->>S: initialize MCP session
  S->>C: load config, root overrides, source roots
  C-->>S: visible sources and skill catalog
  M->>S: tools/call suggest_skills with prompt and context
  S->>R: scan assets, resolve context, rank
  R-->>S: results, confidence, matched reasons
  S-->>M: JSON result
  M-->>A: ranked candidates
  A->>M: tools/call read_asset
  M->>S: read SKILL.md
  S-->>M: asset content
  M-->>A: skill instructions to apply
```

## Main tools

| Tool | When to use |
| --- | --- |
| `list_sources` | Confirm which roots exist and are writable |
| `list_assets` | Search or list assets by kind/query/tag |
| `read_asset` | Read a skill or asset before applying it |
| `suggest_skills` | Rank assets for a prompt with language/principle/path context |
| `create_asset` | Create a new asset in a configured source root |
| `write_asset` | Replace an existing asset's Markdown |
| `lint_asset` | Validate frontmatter, body, metadata, and lint limits |
| `test_asset` / `list_test_runs` | Optionally run a model test and inspect telemetry |
| `list_versions` / `diff_version` / `restore_version` | Inspect or restore snapshots |
| `sync_asset` | Copy an asset to other configured roots |
| `list_duplicates` | Find identical assets before creating another copy |
| `export_asset` / `import_asset` | Move bundles as zip or directory |
| `install_bundled_skill` | Install `discovery-skills` and `skill-creator` into an integration root |
| `server_health` | Check version, sources, asset counts, and bundled skill installs |

## Security and boundaries

- MCP writes (`create_asset`, `write_asset`, `delete_asset`, `sync_asset`,
  `install_asset`, `import_asset`) are restricted to configured source roots or
  the Arsenal exports directory.
- `export_asset` and `import_asset` do not accept arbitrary paths outside those
  locations. `install_asset` rejects `file://`, loopback, and private hosts.
- Symlinked skill entrypoints and bundle files are rejected during
  install/import.
- Use the CLI/TUI when you intentionally need to read or write elsewhere.

## Make agents call discovery

Installing the bundled `discovery-skills` skill is not enough in every harness:
some models only invoke skills when their description matches or when instructed.
Print the routing guidance and add it to the project/agent instructions:

```sh
arsenal instructions --integration claude
```

Paste the snippet into `CLAUDE.md` for Claude Code or `AGENTS.md` for Codex,
OMP, Pi, OpenCode, and similar agents. Then agents call `suggest_skills` before
work and read only high/medium-confidence matches. See
[Discover skills over MCP](mcp-discovery.md) for the full flow.

## Example MCP call

```json
{
  "name": "suggest_skills",
  "arguments": {
    "prompt": "review my code",
    "languages": ["rust"],
    "principles": ["security"],
    "paths": ["src/lib.rs"],
    "limit": 5
  }
}
```

See [Create a skill over MCP](mcp-create-skill.md) for the authoring flow and
[Discover skills over MCP](mcp-discovery.md) for the ranking/confidence flow.
