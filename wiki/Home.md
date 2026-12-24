# Arsenal Wiki

Arsenal is a local-first terminal UI and CLI for managing the Markdown assets used by coding agents: **skills**, **agents**, **commands**, **rules**, and **snippets**. It can also serve the same catalog to agents over **MCP**, **ACP**, and **A2A**.

This wiki documents **Arsenal 0.8.0**.

## What Arsenal does

- **TUI** for browsing, searching, previewing, creating, editing, linting, versioning, importing, exporting, syncing, installing, and deleting assets.
- **CLI** with machine-readable JSON output for every management operation.
- **Asset discovery** across the documented roots of OMP, Claude Code, OpenCode, Codex, Pi, Gemini CLI, Agents, and GitHub project layouts.
- **Deterministic skill routing** with language, principle, task, and workspace path context.
- **MCP server** over stdio with 18 tools and `file://` resources.
- **ACP v1 server** over stdio with tool-call updates, sessions, cancellation, and `session/list`.
- **A2A v1 JSON-RPC server** over HTTP with an Agent Card, bearer authentication, streaming SSE, and a persistent bounded task store.
- **History and safety**: content-addressed snapshots, trash, path-boundary enforcement, and atomic writes.

## Architecture

```mermaid
flowchart LR
    Interfaces["TUI · CLI · MCP · ACP · A2A"]
    MCP["MCP server · stdio JSON-RPC"]
    ACP["ACP server · stdio JSON-RPC"]
    A2A["A2A server · HTTP JSON-RPC + SSE"]
    Card["Agent Card · /.well-known/agent-card.json"]
    Parser["Shared command parser · JSON command · tool_name JSON · plain-text suggest_skills"]
    Tools["MCP tool layer"]
    Roots["Configured source roots · skills · agents · commands · rules · snippets"]
    State["Arsenal data directory · history · trash · exports · a2a tasks"]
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

## Quick start

```sh
arsenal                                  # open the TUI
arsenal list --json                     # list assets as JSON
arsenal suggest "deploy a service"      # rank skills for a prompt
arsenal mcp                              # serve assets over MCP (stdio)
arsenal acp                              # serve assets over ACP (stdio)
arsenal a2a                              # serve assets over A2A (HTTP)
```

First launch creates a commented configuration at `~/.config/arsenal/config.toml`, scans the integration roots that already exist, and opens the bundled-skill picker.

## Wiki pages

| Page | Contents |
| --- | --- |
| [Installation](Installation) | Install, upgrade, uninstall, and verify Arsenal |
| [Configuration](Configuration) | Every configuration file, key, default, range, theme, and key binding |
| [Assets and Skills](Assets-and-Skills) | Asset kinds, layouts, frontmatter, routing metadata, lint rules, and lifecycle |
| [TUI Guide](TUI-Guide) | Views, modes, every default key binding, forms, and command palette |
| [CLI Reference](CLI-Reference) | Every command, flag, JSON output, and exit behavior |
| [MCP Server](MCP-Server) | Protocol methods, all 18 tools, resources, limits, and security boundaries |
| [ACP Server](ACP-Server) | ACP v1 methods, updates, command forms, cancellation, and errors |
| [A2A Server](A2A-Server) | Agent Card, RPC methods, auth, SSE, task persistence, and limits |
| [Integrations and Storage](Integrations-and-Storage) | Integration roots, directories, environment variables, and data layout |
| [Bundled Skills](Bundled-Skills) | `discovery-skills`, `skill-creator`, `arsenal bundled`, and `arsenal instructions` |
| [Development and Testing](Development-and-Testing) | Source layout, build/test commands, CI, and release process |
| [Troubleshooting](Troubleshooting) | Common failures and exact fixes |
| [Release Notes](Release-Notes) | Arsenal 0.8.0 changes and migration notes |

## Core concepts

| Concept | Meaning |
| --- | --- |
| **Asset** | One Markdown document, either a skill bundle or a flat file |
| **Kind** | `skill`, `agent`, `command`, `rule`, or `snippet` |
| **Source** | A directory plus one kind, configured in `[[sources]]` or added with `arsenal sources add` |
| **Integration** | A known agent-tool layout such as OMP or Claude Code, resolved to user or project roots |
| `--root KIND=PATH` | Ephemeral source override for one command; replaces all configured sources |
| **Snapshot** | A content-addressed copy written before a managed change or delete |
| **Trash** | Default destination for deletes; assets are moved there instead of unlinked |

## Where Arsenal keeps state

| Purpose | Location |
| --- | --- |
| Main configuration | `$XDG_CONFIG_HOME/arsenal/config.toml` or `~/.config/arsenal/config.toml` |
| Source overlay | `config.sources.toml` next to the main config |
| Key-binding overlay | `config.keys.toml` next to the main config |
| Repo-local config | `.arsenal.toml` in the current directory or nearest ancestor |
| History | `$XDG_DATA_HOME/arsenal/history/` or `~/.local/share/arsenal/history/` |
| Trash | `$XDG_DATA_HOME/arsenal/trash/` or `~/.local/share/arsenal/trash/` |
| Exports | `$XDG_DATA_HOME/arsenal/exports/` or `~/.local/share/arsenal/exports/` |
| A2A tasks | `$XDG_DATA_HOME/arsenal/a2a/tasks.json` |

## Safety model

- In the TUI and ordinary commands, Arsenal only writes assets inside configured source roots.
- Explicit destination flags (`--dest`, `--integration`, `export --to`, `import`, `sync`, `bundled`) write to those destinations.
- MCP, ACP, and A2A share the same MCP tool layer, path-boundary checks, lint checks, history, and trash behavior.
- Deletes move assets to the trash unless `--purge` is passed or `behavior.trash = false`.
- A2A requires a bearer token for RPC calls. On loopback without an explicit token, Arsenal generates one and prints it to stderr.
- Request logs are JSON lines on stderr; protocol stdout is never polluted.

## Links

- Repository: <https://github.com/bteixeira691/arsenal>
- Issues: <https://github.com/bteixeira691/arsenal/issues>
- Examples directory: [`examples/`](https://github.com/bteixeira691/arsenal/tree/main/examples)
