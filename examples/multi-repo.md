# Multiple repositories

Use this when skills are spread across several repositories, for example a team
catalog, a personal catalog, and project-specific skills. Arsenal scans all
configured sources together, exposes them through one TUI/CLI/MCP surface, and
can find duplicates or synchronize copies.

## Configuration

A repo-local or global config can list several sources:

```toml
[[sources]]
kind = "skill"
path = "/absolute/path/to/team-skills/skills"

[[sources]]
kind = "skill"
path = "/absolute/path/to/personal-skills/skills"

[[sources]]
kind = "skill"
path = "/absolute/path/to/project-skills/skills"
```

Use it with:

```sh
export ARSENAL_CONFIG="$HOME/work/combined-skills/.arsenal.toml"
arsenal list
arsenal                   # TUI, Sources tab shows all roots
arsenal mcp               # MCP server uses all configured roots
```

## Add sources to the global Arsenal config

Instead of a separate config file, add sources to the Arsenal overlay
(`~/.config/arsenal/config.sources.toml`):

```sh
arsenal sources add /absolute/path/to/team-skills/skills --kind skill
arsenal sources add /absolute/path/to/personal-skills/skills --kind skill
arsenal sources list
```

Remove one later with:

```sh
arsenal sources remove /absolute/path/to/personal-skills/skills --kind skill
```

## Per-command `--root`

You can also pass several roots explicitly. Remember that roots replace the
default configured sources for that command:

```sh
arsenal \
  --root skill=/absolute/path/to/team-skills/skills \
  --root skill=/absolute/path/to/personal-skills/skills \
  suggest "review my code" --changed --principle security --json
```

For MCP, pin the same roots in the server arguments:

```json
{
  "mcpServers": {
    "arsenal": {
      "command": "arsenal",
      "args": [
        "--root", "skill=/absolute/path/to/team-skills/skills",
        "--root", "skill=/absolute/path/to/personal-skills/skills",
        "mcp"
      ]
    }
  }
}
```

## Flow

```mermaid
---
title: Multiple skills repositories in one Arsenal catalog
---
flowchart LR
  Team["Team skills repo"] --> A["Source: team/skills"]
  Personal["Personal skills repo"] --> B["Source: personal/skills"]
  Project["Project skills repo"] --> C["Source: project/skills"]

  A --> Arsenal["Arsenal catalog"]
  B --> Arsenal
  C --> Arsenal

  Arsenal --> TUI["TUI: Sources tab and merged asset list"]
  Arsenal --> CLI["CLI: list, suggest, lint, duplicates, sync"]
  Arsenal --> MCP["MCP: list_sources, suggest_skills, read_asset"]
  Arsenal --> Dup["duplicates: find identical bundles"]
  Dup --> Sync["sync: copy to another configured root"]
```

## Working with duplicates and drift

When the same asset exists in more than one source, inspect duplicates before
editing or syncing:

```sh
arsenal duplicates --json
arsenal sync rust-security-review --from /absolute/path/to/team-skills/skills/rust-security-review \
  --integration claude --dry-run
```

`sync` copies to other configured roots, honors `--on-conflict
skip|overwrite|rename`, and snapshots history before overwriting. Use
`--from PATH` when duplicate names exist across sources so the source copy is
unambiguous.

## Discovery across sources

`suggest` and MCP `suggest_skills` scan all configured skill sources together.
Context from the current project is resolved from the process working directory,
so run the command or MCP server from the project root and pass `--changed` /
`changed: true` as needed:

```sh
arsenal --config "$ARSENAL_CONFIG" suggest "review my code" \
  --changed --principle security --json
```

```json
{
  "prompt": "review my code",
  "changed": true,
  "principles": ["security"],
  "limit": 5
}
```

The result includes the resolved `context.languages` and `context.principles`,
per-result `confidence`, `matched` reasons, `best_confidence`, and `confident`.

## Notes

- Prefer distinct asset names across repos; `arsenal duplicates` catches
  identical copies while `--from` resolves named duplicates during sync.
- `arsenal sources list --all` also shows hidden missing integration roots;
  default output hides them according to `show_missing_sources`.
- MCP writes are limited to configured sources, so every repo you want agents
  to edit must be present in the config or `--root` list.
