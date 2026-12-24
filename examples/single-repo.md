# Single repository

Use this when all skills (and optionally agents, commands, rules, or snippets)
live in one Git repository and you want Arsenal to read and edit them directly
without copying them into `~/.claude`, `~/.omp`, or another integration folder.

## Layout

```text
skills-repo/
  skills/
    code-review/
      SKILL.md
    rust-security-review/
      SKILL.md
    skill-creator/
      SKILL.md
```

Point Arsenal at the directory that contains the skill folders, usually
`<repo>/skills`.

## Option A: per-command `--root`

```sh
export SKILLS_REPO="$HOME/work/skills-repo"

arsenal --root skill="$SKILLS_REPO/skills" list
arsenal --root skill="$SKILLS_REPO/skills"
arsenal --root skill="$SKILLS_REPO/skills" suggest "review my code" \
  --changed --principle security --json
```

For MCP, pin the same root in the server arguments:

```json
{
  "mcpServers": {
    "arsenal": {
      "command": "arsenal",
      "args": ["--root", "skill=/absolute/path/to/skills-repo/skills", "mcp"]
    }
  }
}
```

## Option B: repo-local config

Create `.arsenal.toml` in the repository:

```toml
[[sources]]
kind = "skill"
path = "/absolute/path/to/skills-repo/skills"
```

Arsenal discovers `.arsenal.toml` in the current directory or nearest ancestor.
You can also select it explicitly with `--config` or `ARSENAL_CONFIG`:

```sh
export ARSENAL_CONFIG="$SKILLS_REPO/.arsenal.toml"

arsenal list
arsenal                       # TUI
arsenal mcp                   # MCP server
```

Use absolute paths in repo-local configs when the process may start from a
different working directory. A relative path resolves from the current working
directory, not from the config file location.

## Layout of the flow

```mermaid
---
title: Single skills repository with Arsenal
---
flowchart LR
  Repo["skills-repo/skills"] --> Source["Arsenal source: kind skill"]
  Config["--root or .arsenal.toml"] --> Source
  Source --> Scan["Scan SKILL.md bundles"]
  Scan --> TUI["TUI: browse, create, edit"]
  Scan --> CLI["CLI: list, lint, suggest, duplicates"]
  Scan --> MCP["MCP server: agent tools"]
  TUI --> Repo
  MCP -->|"writes allowed inside configured source"| Repo
```

## What works once configured

- **TUI**: browse, search, preview, create, edit, lint, view history, and sync
  assets in the repo.
- **CLI**: `list`, `suggest`, `lint`, `new`, `edit`, `duplicates`, `history`,
  `export`, and `import` use the repo as a configured source.
- **MCP**: agents can call `list_assets`, `read_asset`, `suggest_skills`,
  `create_asset`, `write_asset`, `lint_asset`, and other tools against the repo.
  MCP writes are restricted to configured sources, so the repo remains the
  writable boundary.
- **Bundled skills**: if you also want `discovery-skills` and `skill-creator`
  available to the agent, install them into its integration root or call MCP
  `install_bundled_skill`.

## Adding other kinds

If the repository also has agents, commands, rules, or snippets:

```sh
arsenal \
  --root skill="$SKILLS_REPO/skills" \
  --root agent="$SKILLS_REPO/agents" \
  --root command="$SKILLS_REPO/commands" \
  list
```

Or add one `[[sources]]` block per kind in `.arsenal.toml`:

```toml
[[sources]]
kind = "skill"
path = "/absolute/path/to/skills-repo/skills"

[[sources]]
kind = "agent"
path = "/absolute/path/to/skills-repo/agents"
```

## Notes

- `--root` replaces the normal configured sources. If you want the repo plus
  your existing user and project roots, see [Multiple repositories](multi-repo.md)
  and add sources instead of replacing them.
- Skills inherit context-aware routing automatically when they declare optional
  frontmatter fields such as `languages`, `principles`, `tasks`, and
  `applies_to`; legacy `tags` and descriptions still participate.
- Arsenal does not need the repo to be cloned into an integration directory.
  For MCP-only access, the repo configured as a source is enough.
