# Integrations and Storage

## Supported integrations

Arsenal knows the documented user and project roots for major agent tools. A source is only created for an integration root that exists by default; missing labeled roots are hidden unless `behavior.show_missing_sources = true`. Custom roots without a label are always visible.

| Integration | id | User base | Project base | Supported kinds |
| --- | --- | --- | --- | --- |
| OMP | `omp` | `~/.omp/agent` | `./.omp` | skills, agents, commands, rules |
| Claude Code | `claude` | `~/.claude` | `./.claude` | skills, agents, commands, rules |
| OpenCode | `opencode` | `~/.config/opencode` | `./.opencode` | skills, agents, commands |
| Codex | `codex` | `~/.codex` | `./.codex` | skills |
| Pi | `pi` | `~/.pi/agent` | `./.pi` | skills, commands (`prompts/` for commands) |
| Gemini CLI | `gemini` | `~/.gemini` | `./.gemini` | skills |
| Agents | `agents` | `~/.agents`, `~/.agent` | `./.agents`, `./.agent` | skills, agents, commands, rules |
| GitHub | `github` | — | `./.github` | skills |

Each root uses the tool’s normal `<kind>s/` layout, for example `~/.config/opencode/skills/<name>/SKILL.md`. Pi commands use `prompts/` instead of `commands/`.

### OMP discovery

OMP reads its native roots directly. It only reads foreign `~/.claude` user skills when `~/.omp/agent/config.yml` opts in:

```yaml
enabledProviders:
  - claude
```

Project-local `.claude` sources do not require this opt-in.

### Integration selection

- `install`, `import`, `bundled`, and `new` accept `--integration ID` (repeatable; `all` targets every supporting integration) or `--dest PATH` (mutually exclusive).
- In the TUI install/import forms, focus the Source field and press `a`/`A` to toggle all matching visible sources.
- `arsenal integrations [--json]` lists every integration root and whether it exists. JSON is emitted as one object per line with `id`, `integration`, `kind`, `path` (home abbreviated with `~`), and `exists`.
- Without `--dest`/`--integration`, `install`/`import`/`new` prefer the configured OMP native root for that kind when present, otherwise the first configured source of that kind, and fail if none exists.

## Storage layout

```text
~/.config/arsenal/                  # or $XDG_CONFIG_HOME/arsenal
├── config.toml                      # main configuration
├── config.sources.toml              # sources added via `arsenal sources add` / TUI A
├── config.keys.toml                 # key overrides from the g k editor
└── snippets/                        # default snippet root

~/.local/share/arsenal/             # or $XDG_DATA_HOME/arsenal
├── history/
│   ├── assets/<sha256-key>/index.jsonl
│   └── blobs/<sha256>
├── trash/<timestamp>/<asset-name>
├── exports/
└── a2a/
    ├── tasks.json
    └── tasks.lock

<project>/
├── .arsenal.toml                    # optional repo-local config (auto-discovered)
├── .arsenal/snippets/               # default project snippet root
└── .github/skills/                  # GitHub integration project root
```

- History blobs are content-addressed by SHA-256; each asset has an `index.jsonl` containing snapshot records with version, timestamp, summary, hash, file entries, directory entries, and root mode.
- Trash uses a timestamped directory so multiple deletes do not collide.
- Overlay filenames use the stem of the active config file; for `config.toml` they are `config.sources.toml` and `config.keys.toml`.
- History pruning runs when snapshots are written, based on `[history].max_versions` and `max_age_days`. Unreferenced blobs are garbage-collected when pruning happens.
- A2A task storage is JSON, bounded by `--max-tasks` and `--task-ttl-seconds`, and protected by an exclusive file lock (`tasks.lock`) during save.

## Environment variables

| Variable | Used by | Meaning |
| --- | --- | --- |
| `ARSENAL_CONFIG` | Arsenal | Config path when `--config` is not supplied |
| `ARSENAL_A2A_TOKEN` | `arsenal a2a` | Default bearer token when `--token` is not supplied |
| `HOME` | Arsenal | Base for `~` expansion and XDG fallbacks |
| `XDG_CONFIG_HOME` | Arsenal | Config root (default `~/.config`) |
| `XDG_DATA_HOME` | Arsenal | Data root for history, trash, exports, A2A tasks (default `~/.local/share`) |
| `XDG_CACHE_HOME` | Launcher | Cache root fallback |
| `VISUAL` | Editor | Preferred editor when `[editor].command` is empty |
| `EDITOR` | Editor | Fallback editor before `vi` |
| `ARSENAL_LAUNCHER` | `uninstall` | Marks npm/Bun launcher execution |
| `ARSENAL_CACHE_DIR` | Uninstall/launcher | Override cache root |
| `LOCALAPPDATA` | Windows uninstall | Windows cache root fallback |
| `ARSENAL_REPO` | npm/Bun launcher | Release `owner/repo` |
| `ARSENAL_RELEASE_BASE_URL` | npm/Bun launcher | Release mirror URL |
| `ARSENAL_BINARY` | npm/Bun launcher | Local binary to execute |
| `HTTPS_PROXY`, `HTTP_PROXY` | npm/Bun launcher | Proxy settings |

## Path expansion

`~`, `$VAR`, and `${VAR}` are expanded in configured source paths and editor arguments. Unknown variables are left untouched so typos remain visible. Relative source paths resolve from the process current directory.

## File safety

- Asset writes are atomic (temporary file in the same directory, fsync, rename).
- History snapshots are written before managed writes and deletes.
- Deletes honor `behavior.trash`; `--purge` or `purge: true` bypasses trash.
- MCP/ACP/A2A writes are restricted to configured sources; exports/imports are restricted to configured sources and the exports directory.
- Terminal control characters are stripped from displayed frontmatter and body text.
