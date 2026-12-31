# Development and Testing

## Requirements

- Rust 1.88+ (edition 2024)
- Git for install tests and local development

## Source layout

| Path | Responsibility |
| --- | --- |
| `src/main.rs` | CLI definitions/dispatch, TUI entry, output formatting |
| `src/app.rs` | TUI application state, modes, key handling, forms, effects |
| `src/ui.rs` | Rendering (header, list, preview, modals, help, forms) |
| `src/asset.rs` | Asset kinds, frontmatter parsing, scanning, atomic writes, trash paths, templates |
| `src/config.rs` | Configuration model/defaults/normalization, path resolution, themes, overlays |
| `src/keys.rs` | Key chords, sequences, 45 actions, default keymap, keymap resolver |
| `src/search.rs` | Fuzzy/tag/content search and sort modes |
| `src/suggest.rs` | Lexical ranking, routing metadata, confidence scoring |
| `src/context.rs` | Workspace context detection (languages, principles, paths, changed files) |
| `src/lint.rs` | Per-kind validation and Agent Skills checks |
| `src/history.rs` | Content-addressed snapshots, diff, restore, pruning, garbage collection |
| `src/sync.rs` | Copying assets between sources with conflict handling |
| `src/rename.rs` | Renaming assets with frontmatter update and history migration |
| `src/transfer.rs` | Export/import zip and directory bundles with safety limits |
| `src/install.rs` | Git clone/install resolution and copy |
| `src/integrations.rs` | Known integration roots and kinds |
| `src/bundled.rs` | Embedded skills and bundled-skill installation/status |
| `src/editor.rs` | External editor invocation and file-manager reveal |
| `src/mcp.rs` | MCP JSON-RPC server, 19 tools, resources, health |
| `src/protocol.rs` | Shared ACP/A2A command parser and MCP tool bridge |
| `src/acp.rs` | ACP v1 stdio server |
| `src/a2a/mod.rs` | A2A v1 JSON-RPC server, task store, Agent Card binding |
| `src/a2a/card.rs` | Agent Card construction |
| `src/a2a/http.rs` | HTTP/1.1 parsing, host/origin/content-type checks, SSE, graceful shutdown |
| `src/a2a/time.rs` | ISO-8601 UTC timestamp helpers |

## Build and run

```sh
cargo run -- --help
cargo run --                          # TUI
cargo build --release --locked
cargo install --path . --root "$HOME/.local" --force --locked
```

## Formatting and linting

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

## Test suites

```sh
cargo test --locked
cargo test --locked --no-fail-fast
```

| Test file | What it covers |
| --- | --- |
| `src/**` unit tests | Config, assets, lint, history, transfer, sync, MCP, ACP, A2A, UI state, routing |
| `tests/cli.rs` | Real CLI workflows including PTY interactive remove on Unix |
| `tests/mcp_stdio.rs` | Real `arsenal mcp` stdio JSON-RPC round trips |
| `tests/acp_stdio.rs` | Real `arsenal acp` stdio session, tool updates, CRUD, cancellation |
| `tests/a2a_http.rs` | Real `arsenal a2a` HTTP JSON-RPC, auth, SSE, persistence, validation, graceful shutdown |
| `tests/routing.rs` | Golden context-aware skill routing cases |
| `tests/real_scenarios.rs` | End-to-end team catalog across CLI/MCP/ACP/A2A, git install/export/import/sync, path boundaries, bundled catalog, repo-local config |
| `tests/tui_scenarios.rs` | PTY-driven TUI scenarios: initial render/preview, query filtering, interactive search/sources/help, create/delete |

The TUI PTY tests are gated to Unix (`#![cfg(unix)]`) because they use `script` and a terminal PTY.

## CI

`.github/workflows/ci.yml` runs on `ubuntu-latest`:

- `cargo fmt --all -- --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test --locked`
- `cargo build --release --locked`
- `node --check packaging/npm/bin/arsenal.js`
- `cd packaging/npm && npm pack --dry-run`

`.github/workflows/release-bun.yml` is tag-triggered (`v*`), validates the tag against `Cargo.toml` and `packaging/npm/package.json`, runs format/clippy/tests, builds platform binaries, writes `.sha256` checksums, publishes the GitHub release, and publishes the Bun/npm package when enabled.

## Release process (0.8.1)

Files bumped for this release:

- `Cargo.toml`: `version = "0.8.1"`
- `packaging/npm/package.json`: `"version": "0.8.1"`
- `packaging/README.md`: tag example `v0.8.1`
- `Cargo.lock`: package version updated by Cargo
- `CHANGELOG.md`: 0.8.1 notes

Typical release steps:

```sh
cargo test --locked
cargo build --release --locked
git tag v0.8.1
git push origin v0.8.1
```

## Adding a new feature

1. Keep asset/path safety in `src/asset.rs` or `src/mcp.rs` as the single boundary; ACP and A2A must call through `src/protocol.rs`/`mcp::Server`.
2. If adding an MCP tool, update `TOOL_NAMES` in `src/mcp.rs`; the test `declared_tool_names_match_the_tools_list` enforces parity.
3. Add a real scenario to `tests/real_scenarios.rs` or the protocol-specific test file, plus unit tests for edge cases.
4. Update this wiki and `README.md` for user-facing behavior and configuration.
