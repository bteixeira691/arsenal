# Development

Arsenal is a single Rust binary crate: edition 2024, MSRV 1.88. There is no
async runtime and no logging framework; the TUI is ratatui, the CLI is clap,
and the MCP server is hand-written JSON-RPC over stdio.

See [Architecture](architecture.md) for how the modules fit together and
[MCP server](mcp.md) for protocol details.

## Build and test

```sh
cargo run                 # launch the TUI
cargo run -- --help       # CLI
cargo test                # unit tests + MCP end-to-end test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

`rustfmt.toml` sets `max_width = 100`. CI treats clippy warnings as errors, so
run clippy before opening a pull request.

## Repository layout

```text
arsenal/
├── src/                 # the whole application, split into submodules
│                        #   app.rs + app/ · ui.rs + ui/ · mcp.rs + mcp/ · …
├── tests/mcp_stdio.rs   # end-to-end MCP test over the real binary
├── packaging/
│   ├── npm/             # arsenal-tui launcher (bin/arsenal.js)
│   └── README.md        # release and publishing notes
├── images/              # TUI screenshot used by the README
├── .github/workflows/   # ci.yml and release-bun.yml
├── Cargo.toml
└── README.md
```

## Where to start reading

For a first pass through the code:

1. `asset.rs` and `config.rs` — the data model and where assets come from.
2. `search.rs` and `lint.rs` — pure functions over the model.
3. `main.rs` — the CLI surface and the TUI event loop.
4. `app.rs` + `ui.rs` + `keys.rs` — the TUI state machine and rendering.
5. `mcp.rs` — the agent-facing frontend.
6. `history.rs`, `install.rs`, `transfer.rs` — persistence and file operations.

## Testing strategy

- Unit tests live inline in each module under `#[cfg(test)]`. `app.rs` and
  `keys.rs` have the largest suites; the TUI tests act as executable specs for
  save, external-change refusal, discard prompts, undo/redo, key sequences, and
  delete flows.
- `tests/mcp_stdio.rs` is the only integration test: it spawns the built binary
  with a temporary config and drives the MCP protocol end to end.
- Run one test with `cargo test <name>`; the MCP test needs a built binary,
  which `cargo test` provides.

When changing behavior, prefer adding a test next to the existing ones in the
same module. When changing the MCP surface, extend `tests/mcp_stdio.rs` too.

## CI

`.github/workflows/ci.yml` runs on pushes to `main` and on pull requests,
split into four jobs so a failure points at the cause:

- `test` (Ubuntu) — the full gate:

  ```sh
  cargo fmt --all -- --check
  cargo clippy --all-targets -- -D warnings
  cargo test --locked
  cargo build --release --locked
  node --check packaging/npm/bin/arsenal.js
  (cd packaging/npm && npm pack --dry-run)
  ```

- `check` (macOS and Windows) — `cargo check --all-targets --locked` on each
  OS, catching platform-specific compile breakage without a full test run on
  every runner.
- `msrv` (Ubuntu) — `cargo check --locked` on Rust 1.88, the MSRV declared in
  `Cargo.toml`.
- `audit` (Ubuntu) — `cargo audit` against the RustSec advisory database;
  fails on any vulnerable dependency.

## Release

Versions must agree in three places: the git tag, `Cargo.toml`, and
`packaging/npm/package.json`.

```mermaid
flowchart TD
    Tag["git tag vX.Y.Z + push"] --> V["validate job<br/>fmt · clippy · test<br/>tag == Cargo == npm version<br/>PUBLISH_BUN/NPM_TOKEN check"]
    V --> B["build matrix<br/>linux x64/arm64 · macOS arm64/x64 · windows x64"]
    B --> S["binary + .sha256 artifacts"]
    S --> R["GitHub release<br/>generated notes"]
    R --> P{"PUBLISH_BUN == true?"}
    P -->|yes| N["bun publish arsenal-tui<br/>NPM_CONFIG_TOKEN"]
    P -->|no| Stop["Done"]
```

The Windows build is static MSVC (`+crt-static` in `.cargo/config.toml`), so it
needs no Visual C++ Redistributable.

### The npm launcher

`packaging/npm` has no install scripts. On first run `bin/arsenal.js`
downloads the matching release binary, verifies its SHA-256, caches it, and
execs it. Runtime overrides: `ARSENAL_REPO`, `ARSENAL_RELEASE_BASE_URL`,
`ARSENAL_CACHE_DIR`, `ARSENAL_BINARY`. See
[packaging/README.md](../packaging/README.md) for publishing details.

## Conventions and invariants

These are the patterns the codebase relies on; new code should follow them.

- **Three frontends, one core.** TUI, CLI, and MCP must call the same service
  functions (`asset`, `search`, `lint`, `history`, `install`, `transfer`,
  `prompt`, `ai`, `runs`) rather than reimplementing behavior.
- **Snapshot before write.** Every mutating path takes a history snapshot
  first (`history::snapshot_before_write`, which never blocks a write).
- **Atomic persistence.** Use `asset::write_atomic` (`NamedTempFile` +
  `persist`); never write in place.
- **Stage, then rename.** Multi-file operations (import, restore, dir export)
  stage into a temp directory and swap, with best-effort rollback.
- **Advisory locks.** Cross-process coordination uses `fs2` locks; they only
  protect cooperating processes.
- **Managed overlays.** Never rewrite `config.toml`. User edits go to
  `config.keys.toml` / `config.sources.toml`.
- **Literal paths at the MCP boundary.** Use `literal_path`, not `expand_path`,
  so server environment variables are never expanded into client-visible
  paths.
- **Errors.** `anyhow::Result` at the top level; `String` or `ToolError` at
  library/MCP boundaries. Warnings go to stderr, never stdout in MCP mode.
- **No `unwrap` on user input.** File and network operations return errors.

## Extending

### Add an MCP tool

1. Add the JSON schema to `tools()` in `mcp.rs`.
2. Add the name to dispatch in `call_tool`.
3. Implement the handler: resolve paths through `resolve_asset` /
   `choose_source`, take a lock for mutations, snapshot before writing.
4. Add coverage: a unit test in `mcp.rs` or a step in `tests/mcp_stdio.rs`.

### Add a configuration field

1. Add it to the relevant struct with `#[serde(default)]`.
2. Set the default in that struct's `Default` impl.
3. Clamp/validate it in `Config::normalize`, warning instead of failing.
4. Document it in the README configuration block and, if structural, in
   `docs/architecture.md`.

### Add an asset kind

`Kind` is matched in many places: `ALL`, `KIND_LETTERS`, `as_str`/`plural`,
scan layout, templates, lint rules, TUI colors and counts, and MCP schemas.
Grep for `Kind::Snippet` (the last variant) to find every match that needs a new
arm.
