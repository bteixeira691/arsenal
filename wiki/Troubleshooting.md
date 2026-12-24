# Troubleshooting

## `arsenal` shows the wrong version

Check which binary is first in `PATH`:

```sh
which -a arsenal
arsenal --version
```

Fix the `PATH` order or point the earlier binary at the new build. With the Bun/npm launcher, `~/.bun/bin/arsenal` may shadow a Cargo install in `~/.local/bin/arsenal`.

## Configuration is not being read

Check the resolved path:

```sh
arsenal config path
arsenal config validate
```

Resolution order is `--config`, `ARSENAL_CONFIG`, nearest `.arsenal.toml`, then XDG/user config. A repo-local `.arsenal.toml` in the current directory or an ancestor takes precedence over `~/.config/arsenal/config.toml` unless `--config`/`ARSENAL_CONFIG` is set.

If the file is missing, most commands create the default config on first use. Read-only commands (`sources list`, `sources prune --dry-run`, `mcp health`) do not.

## Lint warnings after upgrading to 0.8.0

New skill checks may report:

- `SKILL.md body is N lines; keep it under 500 lines and move detail to references/`
- `referenced file 'references/...' does not exist`
- `compatibility is N characters; the limit is 500`
- `license is present but empty`, `metadata is present but empty`, or `allowed-tools is present but empty`

Fix the file or run `arsenal lint --json` to see exact fields. `--strict` fails on warnings.

## Missing integration roots do not appear

By default, missing labeled integration roots are hidden. Enable them:

```toml
[behavior]
show_missing_sources = true
```

Custom source paths are always visible. `arsenal sources list --all` shows hidden roots without changing config.

## OMP does not see `~/.claude` skills

OMP only reads foreign `~/.claude` user skills when `~/.omp/agent/config.yml` contains:

```yaml
enabledProviders:
  - claude
```

Project-local `.claude` sources do not require this opt-in.

## History is missing after deleting a skill on macOS

Arsenal 0.8.0 normalizes missing paths under symlinked temp directories before computing history keys. If you are on an older build, upgrade. Verify history with:

```sh
arsenal history <asset> --kind skill --json
```

## `arsenal a2a` refuses to start

- **`refusing non-loopback A2A server ... without a bearer token`**: pass `--token` or set `ARSENAL_A2A_TOKEN`.
- **`--public-url is required when listening on an unspecified address`**: add `--public-url http://host:port` or `https://host`.
- **`binding ...`**: the address/port is already in use; choose another `--listen`.
- On loopback without a token, Arsenal generates one and prints it to stderr; use that value in `Authorization: Bearer <token>`.

## A2A returns 401/403/415/404

| Response | Cause | Fix |
| --- | --- | --- |
| `401 Unauthorized` | Missing/wrong `Authorization: Bearer <token>` | Pass `--token`, or use the generated token printed on stderr |
| `403 Forbidden` (`invalid host`) | `Host` differs from listener/public URL | Connect using the bound address or set `--public-url` to the host you use |
| `403 Forbidden` (`invalid origin`) | Browser `Origin` is not an allowed host | Use a non-browser client or the configured public URL |
| `415 Unsupported Media Type` | POST `Content-Type` is not JSON | Send `Content-Type: application/json` or `application/a2a+json` |
| `404 Not Found` | Wrong method/path | POST to `/a2a`, `/`, or `/rpc`; GET the Agent Card or `/health` |
| `503 Service Unavailable` | More than 64 concurrent connections | Retry after active connections finish |

Protocol-level JSON-RPC errors (HTTP 200):

- `-32009` `VERSION_NOT_SUPPORTED`: `A2A-Version` is not empty, `1.0`, or `0.3`.
- `-32001` `TASK_NOT_FOUND`: unknown task id.
- `-32002` `TASK_NOT_CANCELABLE`: task is already terminal.
- `-32003` `PUSH_NOTIFICATION_NOT_SUPPORTED`: push notification methods are not implemented.
- `-32004` `UNSUPPORTED_OPERATION`: `SubscribeToTask`, terminal-task continuation, etc.
- `-32005` `CONTENT_TYPE_NOT_SUPPORTED`: `raw`/`url` message parts.
- `-32602` `INVALID_PARAMS`: malformed command, bad `historyLength`, mismatched `contextId`, etc.

## A2A tasks disappear

Tasks are stored at `${XDG_DATA_HOME:-~/.local/share}/arsenal/a2a/tasks.json` and pruned by `--max-tasks` (default 500) and `--task-ttl-seconds` (default 604800; `0` disables TTL). Ensure `XDG_DATA_HOME` is consistent across server restarts. If the JSON file is malformed, the server logs a warning and starts with an empty store.

## A2A `SendMessage` returns a failed task

Check the task’s `status.message.parts[].text` for the tool error. Common causes:

- path outside configured sources (e.g. `write_asset` to a file not discovered under a configured root);
- invalid command JSON or unknown tool name;
- `create_asset` with both `dest` and `integration`;
- source path not configured for the requested kind.

## ACP session errors

- `-32002 Session not found`: call `session/new` first; sessions are in-memory per `arsenal acp` process.
- `-32000 too many concurrent prompts`: wait for active prompts to finish (limit 32).
- `-32602 Unsupported prompt content type`: send `text` or `resource_link` blocks only.
- `stopReason: "cancelled"`: `session/cancel` set the active prompt flag; tool calls stop at the next tool boundary.

## MCP client cannot connect

Register with the full path if `arsenal` is not on the client’s `PATH`:

```json
{
  "mcpServers": {
    "arsenal": {
      "command": "/Users/you/.local/bin/arsenal",
      "args": ["mcp"]
    }
  }
}
```

Check the server directly:

```sh
arsenal mcp health --json
```

`arsenal mcp health` exits non-zero only when status is `unhealthy` (no active source directories). `degraded` means scan warnings.

## MCP writes fail with “must stay inside a configured source”

MCP/ACP/A2A only write to assets inside configured sources (plus the exports directory for transfer operations). Add the source first:

```sh
arsenal sources add /path/to/skills --kind skill
```

or pass a persistent `--root skill=/path/to/skills` only for that command.

## Editor does not open

Configure `[editor].command` and `args`, or set `VISUAL`/`EDITOR`. The command is shell-split; quote executable paths containing spaces. See [Configuration](Configuration#editor).

## Delete did not remove the file

Default deletion moves assets to `~/.local/share/arsenal/trash/<timestamp>/<name>`. Use `--purge` on the CLI or set `behavior.trash = false`/`purge: true` in MCP. Skills are moved/deleted as whole directories.

## Tests fail on a platform that has no `script`/PTY

`tests/tui_scenarios.rs` is Unix-only and gated with `#![cfg(unix)]`. On Windows, run the other test targets or use a Unix environment. The CLI interactive remove test is also gated to Unix.

## `arsenal uninstall` refuses to remove the binary

It refuses binaries under `target/debug/` or `target/release/` to protect development builds. Remove those with `cargo clean` or delete them manually.
