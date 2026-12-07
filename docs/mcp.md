# MCP server

`arsenal mcp` exposes the same skills, agents, commands, rules, and snippets the
TUI manages to any [Model Context Protocol](https://modelcontextprotocol.io)
client. It is a stdio server: newline-delimited JSON-RPC 2.0 on stdin/stdout,
with warnings on stderr.

The [README](../README.md#mcp-server) covers registration for Claude Code and
Claude Desktop. In short:

```sh
claude mcp add arsenal -- arsenal mcp
```

or, in an `mcpServers` config:

```json
{ "mcpServers": { "arsenal": { "command": "arsenal", "args": ["mcp"] } } }
```

Global flags go before the subcommand: `arsenal --root skill=/abs/path mcp`
replaces the configured source list for that server process.

## How it fits together

```mermaid
flowchart LR
    Agent["MCP client<br/>(agent)"]
    SubAgents["Subagent workers<br/>(max 4 long calls)"]
    Server["arsenal mcp<br/>mcp.rs"]
    Core["Core services<br/>asset · search · lint · history<br/>install · transfer · prompt · ai · runs"]
    Sources[("Configured source roots<br/>Markdown assets")]
    Data[("data dir<br/>trash · history · runs · exports · locks")]
    Model["OpenAI-compatible<br/>model endpoint"]

    Agent <-->|"JSON-RPC over stdio"| Server
    Server --> SubAgents
    Server --> Core
    SubAgents --> Core
    Core <--> Sources
    Core <--> Data
    Core -->|"test_asset only"| Model
```

The server holds one `Config` and reuses the configuration, `--root` overrides,
and source roots of the other frontends. It adds stricter path and network
boundaries than the CLI (see [Security boundaries](#security-boundaries)).

## Transport and protocol

- **Framing:** one JSON-RPC message per line; no `Content-Length` headers.
  Output is compact JSON plus `\n`, flushed per message.
- **Line limit:** 8 MiB. Oversized lines are fully consumed to keep the stream
  in sync and answered with `-32600`; the request id is not recovered (the
  error carries `id: null`).
- **Malformed input:** invalid UTF-8 or invalid JSON → `-32700`.
- **Supported protocol versions:** `2024-11-05`, `2025-03-26`, `2025-06-18`,
  `2025-11-25`. `initialize` echoes the client's version when supported,
  otherwise it answers with `2025-11-25`.
- **Batches:** accepted only for `2024-11-05` and `2025-03-26`; rejected with
  `-32600` for newer versions. Empty batches are rejected.
- **Notifications:** requests without an `id` are accepted and produce no
  response (this is how `notifications/initialized` is handled).
- **Methods:** `initialize`, `ping`, `tools/list`, `tools/call`,
  `resources/list`, `resources/templates/list` (always empty), `resources/read`,
  `logging/setLevel` (no-op), `completion/complete` (empty values). Anything
  else → `-32601`.
- **Capabilities:** `tools.listChanged=false`, `resources.subscribe=false`,
  `resources.listChanged=false`.

There is no initialization state machine: tools and resources work before
`initialize`, and `initialize` may be repeated.

## Request lifecycle

```mermaid
sequenceDiagram
    autonumber
    participant Client as MCP client (agent)
    participant Srv as arsenal mcp
    participant Core as core services
    participant Disk as Source roots
    Client->>Srv: initialize { protocolVersion, capabilities }
    Srv-->>Client: result { serverInfo: arsenal, protocolVersion, instructions }
    Client->>Srv: notifications/initialized
    Note over Srv: notification → no response
    Client->>Srv: tools/list
    Srv-->>Client: 16 tool schemas
    Client->>Srv: tools/call { name: list_assets, arguments }
    Srv->>Core: scan + search
    Core->>Disk: read Markdown
    Disk-->>Core: assets
    Core-->>Srv: results
    Srv-->>Client: content [{ type: text, text }]
    Client->>Srv: tools/call { name: install_asset }
    Srv->>Srv: spawn worker (max 4 concurrent long calls)
    Srv->>Core: install under named lock
    Core-->>Srv: installed
    Srv-->>Client: result
```

Long-running calls (`test_asset`, `install_asset`, `import_asset`,
`export_asset`, `restore_version`) are spawned on threads with a cloned server
state; at most four run at once and excess calls get `-32600`. Long calls inside
a batch run synchronously on the main loop. Workers are joined at EOF.

## Tools

Sixteen tools are exposed (`tools/list`), all returning MCP `text` content
blocks.

| Area | Tool | Purpose |
| --- | --- | --- |
| Catalog | `list_assets` | Filter by kind, fuzzy query, `#tag`, or body content; `limit` 1–1000 |
| | `read_asset` | Markdown, metadata, and the file list of a skill bundle |
| | `list_sources` | Configured roots, kinds, existence |
| | `server_health` | Version, protocol, source status, asset counts, warnings |
| Authoring | `create_asset` | Scaffold or write a new asset in a configured root |
| | `write_asset` | Replace an existing asset (fingerprint-checked) |
| | `delete_asset` | Move to trash, or `purge` |
| | `lint_asset` | Validate and return diagnostics |
| Versions | `list_versions` | Snapshot history |
| | `diff_version` | Unified diff between snapshots or the working tree |
| | `restore_version` | Restore a snapshot (current state is trashed) |
| Transfer | `install_asset` | Clone a GitHub/git asset into a configured root |
| | `export_asset` | Export as zip or directory |
| | `import_asset` | Import a directory, Markdown file, or zip |
| Testing | `test_asset` | Run a skill test and record metrics |
| | `list_test_runs` | Recorded runs for an asset |

Unknown tool names are protocol errors (`-32602`). Tool errors have two shapes:

- `ToolError::Failed` → a normal result with `isError: true`.
- `ToolError::Invalid` → `isError: true` for protocol `2025-11-25`, but the older
  `-32602` protocol error for earlier versions.

## Resources

Every scanned asset is also a `file://` resource:

- `resources/list` returns `name = "<kind>: <name>"`, a description,
  `mimeType: text/markdown`, and a size, truncated at 1000 entries (no cursor).
- `resources/read` accepts only URIs whose canonical path exactly matches a
  scanned asset, and enforces the 8 MiB read cap.
- `resources/templates/list` is always empty; there are no parameterized
  templates or subscriptions.

## Security boundaries

MCP is stricter than the CLI because its caller is an agent, not a person.

### Path policy

```mermaid
flowchart TD
    P["Client-supplied path"] --> Lit["literal_path<br/>only ~ expands; $VARS stay literal"]
    Lit --> Can["canonicalize"]
    Can --> Match{"Exactly a scanned asset file<br/>or a skill directory?"}
    Match -->|yes| OK["Allowed"]
    Match -->|no| Deny["Denied: no asset matches"]

    D["create / install destination"] --> S1{"Existing configured source<br/>of the same kind?"}
    S1 -->|yes| OK
    S1 -->|no| Def["Fall back to default install source"]

    T["export destination / import source"] --> A1{"Under a source root<br/>or data_dir/exports?"}
    A1 -->|yes| OK
    A1 -->|no| Deny
```

- Asset-targeting tools resolve names case-insensitively against the scan; there
  is no fuzzy fallback, so a client cannot reach arbitrary files.
- Paths given by clients are expanded with `literal_path` (tilde only) so the
  server never expands `$VARS` into paths or error messages.
- Destinations must canonicalize into an existing configured source of the
  matching kind; the fallback is the default install source (OMP's native root,
  then the first configured source).
- Export/import are confined to configured sources or
  `<data_dir>/exports` (created on demand).
- Per-asset advisory locks live in `<data_dir>/locks`; `write_asset` also
  verifies the content fingerprint captured at scan time.

### Install host policy

`install_asset` accepts only public repository URLs. The MCP server rejects
`file://` and hosts in loopback, private, link-local, and `.local` ranges before
invoking `git`. The CLI `install` command is deliberately less strict (it accepts
`file://`, which the tests use).

### Symlinks

Symlinked skill entrypoints and bundle files are skipped or rejected during
scan, install, and import. Zip extraction rejects symlink entries. History
restore validates every snapshot-relative path so a tampered snapshot cannot
escape the asset directory.

### Limits

| Limit | Value |
| --- | --- |
| JSON-RPC line | 8 MiB |
| File read / write content / test message | 8 MiB |
| `list_assets` results | 1000 |
| Skill file listing | 200 files, depth 12 |
| Concurrent long calls | 4 |
| Git clone | 512 MiB · 300 s (checkout 60 s) |
| Zip import | 20,000 entries · 50 MiB/file · 500 MiB total |

## Health checks

- `ping` returns an empty result while the server accepts requests.
- `arsenal mcp health [--json]` is a one-shot preflight that does not start the
  server: `ok`, `degraded` (scan warnings), or `unhealthy` (no source directories
  exist). It exits non-zero only when unhealthy, which makes it suitable for
  monitoring.
- The `server_health` tool returns the same report to an agent.

## Testing

`tests/mcp_stdio.rs` spawns the real binary with a temporary config and speaks
the protocol end to end. It covers: initialize and `ping`, `tools/list`
(exactly 16 tools), create/list/read/write round trips, `server_health`,
`resources/list`/`resources/read`, lint, version listing and diffing, zip
export/import with `rename` conflicts, empty test runs, recovery after a
malformed JSON line, unknown methods, and a purge delete followed by clean
shutdown on EOF.

Not covered end to end: network-dependent `install_asset`/`test_asset`,
batching, oversized messages, concurrent long calls, cancellation, and old
protocol negotiation (those have unit tests inside `src/mcp.rs`).
