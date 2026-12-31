# Release Notes

## Arsenal 0.8.1

This release adds in-place asset renaming across the CLI, TUI, and protocol servers, plus distribution documentation for Winget and a public privacy policy.

### Added

- **Asset rename**:
  - CLI `arsenal rename <ASSET> <NEW_NAME> [--kind KIND] [--json]`.
  - TUI `r` and `:rename NEW_NAME`.
  - MCP `rename_asset` tool (19 tools total), also available through ACP/A2A.
  - Skills move as whole directories, flat assets rename their file, frontmatter `name` updates in place, and snapshot history migrates to the new path.
  - Existing destinations are never overwritten; symlinks and invalid names are rejected.
- **Winget distribution docs**: install, upgrade, and uninstall instructions for `Bteixeira.Arsenal`.
- **Privacy policy**: `PRIVACY.md` documents local storage, user-initiated network access, token handling, retention/deletion, and user controls.

### Changed

- ACP maps `rename_asset` to the `edit` tool kind.

### Release files

- `Cargo.toml`: `version = "0.8.1"`
- `packaging/npm/package.json`: `"version": "0.8.1"`
- `packaging/README.md`: `v0.8.1` release tag
- `CHANGELOG.md`

## Arsenal 0.8.0

This release removes the built-in model-testing surface and adds ACP and A2A protocol support on top of the existing MCP tool layer.

### Added

- **ACP v1 server** (`arsenal acp`):
  - stdio newline-delimited JSON-RPC;
  - `initialize`, `session/new`, `session/list`, `session/prompt`, `session/cancel`, `session/close`;
  - `session/update` notifications for `tool_call`, `tool_call_update`, and `agent_message_chunk`;
  - per-prompt cancellation flags, 32-worker prompt cap, session cwd tracking.
- **A2A v1 HTTP server** (`arsenal a2a`):
  - Agent Card at `/.well-known/agent-card.json` with ETag/cache headers and `/agent.json` alias;
  - `SendMessage`, `SendStreamingMessage` (SSE), `GetTask`, `ListTasks`, `CancelTask`, `GetExtendedAgentCard`;
  - legacy method aliases (`message/send`, `tasks/get`, etc.);
  - bearer authentication (`--token` or `ARSENAL_A2A_TOKEN`), loopback auto-generated token, non-loopback safety requirements;
  - `Host`/`Origin`/`Content-Type` validation, `Expect: 100-continue`, connection cap, 8 MiB body limit;
  - persistent bounded task store (`--max-tasks`, `--task-ttl-seconds`) with cross-process locking;
  - Unix `SIGINT`/`SIGTERM` graceful shutdown;
  - structured JSON request logs on stderr for A2A, ACP, and MCP.
- **MCP improvements**:
  - `structuredContent` on object results;
  - cursor pagination for `tools/list` and `resources/list`;
  - `mcp::TOOL_NAMES` is the shared protocol tool registry with a parity test.
- **Skill validation**:
  - optional `license`, `metadata`, `allowed-tools`, `compatibility` checks;
  - `SKILL.md` body >500 lines warning;
  - missing relative `references/`/`scripts/`/`assets/` file warnings.
- **Repo-local config discovery**: `.arsenal.toml` in the current directory or nearest ancestor.
- **Real scenario tests**:
  - `tests/real_scenarios.rs` — CLI/MCP/ACP/A2A workflows, git install/export/import/sync, path boundaries, bundled catalog, repo-local config;
  - `tests/tui_scenarios.rs` — PTY-driven TUI render, query filter, search/sources/help, create/delete flows.

### Changed

- Configuration no longer has an `[ai]` section.
- A2A Agent Card includes `securitySchemes.bearerAuth` when auth is enabled and advertises `extendedAgentCard: true`.
- `Show sources`/source rows reserve width for labels and preserve path basenames when truncating.
- History and context path resolution now canonicalize missing paths through the longest existing ancestor (fixes symlinked temp directories on macOS).
- README includes a protocol architecture diagram plus ACP and A2A sequence diagrams.
- Wiki documentation added under `wiki/`.

### Removed

- `arsenal test` and `arsenal runs` commands.
- MCP tools `test_asset` and `list_test_runs`.
- `src/ai.rs`, `src/prompt.rs`, `src/runs.rs`.
- `ureq` dependency.
- `[ai]` configuration (`base_url`, `model`, `api_key_env`, `timeout_seconds`, `max_tokens`, `temperature`, `resource_inline_threshold`, `preview_lines`).
- `test_asset` from `skills/skill-creator/SKILL.md` and related examples/docs.

### Migration from 0.7.x

1. Remove any `[ai]` section from `config.toml` (it is ignored if left in place, but no longer used).
2. Replace model-based skill testing with an external model runner; Arsenal no longer makes outbound model calls.
3. If you used `arsenal test`/`arsenal runs`, the old `~/.local/share/arsenal/runs/` directory can be deleted manually.
4. If you registered MCP clients, restart them to pick up the updated tool list (18 tools instead of 20).
5. For A2A, pass `--token`/`ARSENAL_A2A_TOKEN` or read the generated loopback token from stderr. Non-loopback listens require an explicit token and `--public-url` when bound to an unspecified address.

### Release files

- `Cargo.toml`: `version = "0.8.0"`
- `packaging/npm/package.json`: `"version": "0.8.0"`
- `packaging/README.md`: `v0.8.0` release tag
- `CHANGELOG.md`
