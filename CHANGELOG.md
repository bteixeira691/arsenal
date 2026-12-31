# Changelog

## 0.8.1

### Added

- `arsenal rename <ASSET> <NEW_NAME>` renames assets within their source root,
  moves skill directories as a unit, updates frontmatter `name`, and migrates
  snapshot history to the new path (TUI `r` / `:rename`, MCP `rename_asset`).
- Winget package publishing as `Bteixeira.Arsenal`, with installation, upgrade,
  and uninstall instructions in the README and wiki.
- Public privacy policy in `PRIVACY.md`, linked from the README.

## 0.8.0

### Added

- Agent Client Protocol (ACP) v1 server: `arsenal acp` over stdio, with
  `initialize`, `session/new`, `session/list`, `session/prompt`,
  `session/cancel`, and `session/close`; emits `tool_call`,
  `tool_call_update`, and `agent_message_chunk` updates.
- Agent2Agent (A2A) v1 JSON-RPC server: `arsenal a2a` over HTTP with an
  Agent Card at `/.well-known/agent-card.json`, `SendMessage`,
  `SendStreamingMessage` (SSE), `GetTask`, `ListTasks`, `CancelTask`, and
  `GetExtendedAgentCard`.
- A2A bearer authentication via `--token` or `ARSENAL_A2A_TOKEN`; loopback
  servers generate a token when none is supplied.
- Persistent, bounded A2A task storage under
  `${XDG_DATA_HOME:-~/.local/share}/arsenal/a2a/tasks.json` with
  `--max-tasks`, `--task-ttl-seconds`, and cross-process file locking.
- A2A HTTP request validation for `Host`, `Origin`, `Content-Type`, and
  `Expect: 100-continue`, plus connection limits and graceful shutdown on Unix.
- Structured JSON request logs on stderr for MCP, ACP, and A2A.
- Agent Skills lint checks for optional fields, progressive disclosure, and
  missing relative references.
- MCP `structuredContent` on object results and cursor pagination for
  `tools/list` and `resources/list`.
- Repository-local `.arsenal.toml` automatic discovery from the current
  directory or nearest ancestor.

### Changed

- Configuration no longer contains an `[ai]` section.
- A2A Agent Card advertises bearer auth when a token is configured and
  advertises the authenticated extended card capability.
- ACP source rows reserve width for integration labels and preserve path
  basenames when truncating.
- Added real end-to-end scenario tests for CLI, MCP, ACP, A2A, and the TUI.

### Removed

- `arsenal test` and `arsenal runs` commands.
- MCP tools `test_asset` and `list_test_runs`.
- The `src/ai.rs`, `src/prompt.rs`, and `src/runs.rs` modules and the `ureq`
  dependency.
