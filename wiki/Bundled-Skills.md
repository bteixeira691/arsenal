# Bundled Skills

Arsenal embeds two skills in the binary from the repository’s `skills/` directory:

| Skill | Purpose |
| --- | --- |
| `discovery-skills` | At the start of a prompt, extracts the task and context, calls `suggest_skills`/`arsenal suggest`, and reads only high/medium-confidence skills before acting. |
| `skill-creator` | Guides creating and maintaining skills with Arsenal MCP tools: inspect, design, `create_asset`, `read_asset`, `write_asset`, `lint_asset`, versions, sync, duplicates, export/import. |

The embedded copies are compiled with `include_str!`, so installation does not depend on the working directory or network.

## Installing bundled skills

### TUI

On first launch, Arsenal opens the bundled-skill picker. Reopen it later with:

- `:bundled` or `:bootstrap` in the command palette
- `arsenal setup` from the shell (opens the TUI with the picker)

The picker lists major integrations with aggregate status:

- `missing` — any bundled skill is missing at that root
- `outdated` — any bundled skill differs from the embedded copy
- `current` — all bundled skills match

Controls: `j`/`k` or arrows select, `enter` installs/updates, `f` forces reinstall, `esc` closes.

### CLI

```sh
arsenal bundled --list                   # show destinations, skills, status
arsenal bundled --status                 # alias for --list
arsenal bundled --integration claude     # install into Claude Code user skills
arsenal bundled --integration pi --integration codex
arsenal bundled --integration all
arsenal bundled --integration pi --force
arsenal bundled --dest ~/.custom/skills
arsenal bundled --list --json
```

Options:

| Flag | Meaning |
| --- | --- |
| `--list` / `--status` | Report destinations instead of installing |
| `--integration ID` | Repeatable; `all` targets every integration supporting skills |
| `--dest PATH` | Direct skills root; mutually exclusive with `--integration` |
| `--force` | Reinstall even when current |
| `--json` | JSON output |

`--list` reports one entry per bundled skill and destination. Installing skips current copies and updates outdated ones; it fails with an `already current` message when everything is current and `--force` was not passed.

### MCP

The `install_bundled_skill` tool does the same thing over MCP:

```json
{
  "name": "install_bundled_skill",
  "arguments": { "integration": "claude", "force": false }
}
```

It requires `integration`, resolves that integration’s documented user-level skills root, and adds that root to `config.sources.toml` if not configured. It returns `{integration, root, source_added, skills: [{name, path, status_before, status_after}]}`.

### Overlay config behavior

Installing bundled skills via `--integration` or MCP writes to the integration’s user-level skills root (for example, `~/.claude/skills`, `~/.omp/agent/skills`, `~/.pi/agent/skills`) and registers it as a configured source in the sources overlay when needed. Use `--dest`/the TUI picker to install elsewhere.

## Harness instructions

Installing `discovery-skills` makes it available, but agent harnesses may not auto-invoke it unless told. `arsenal instructions` prints a ready-to-paste snippet without modifying files:

```sh
arsenal instructions
arsenal instructions --integration claude
arsenal instructions --integration omp
```

The snippet tells the agent to:

- call MCP `suggest_skills` before a task with `languages`, `principles`, `paths`, and `changed: true`, or run `arsenal suggest "<task>" --changed --json` without MCP;
- read `confidence` and use only `high` or `medium` matches;
- announce the skills used and briefly explain the top match.

`--integration claude` tailors the hint to `CLAUDE.md`; other integrations use `AGENTS.md`. You can wire the same flow through a hook or startup command instead.

## Discovery flow

```mermaid
flowchart TD
    A["First run · arsenal setup · :bundled"] --> B["Choose integration: OMP, Claude Code, OpenCode, Codex, Pi, Gemini CLI, Agents"]
    B --> C["Install discovery-skills and skill-creator into the chosen skills root"]
    C --> D["Agent receives a user prompt"]
    D --> E["Gather context: task, languages, principles, changed/open files"]
    E --> F["Rank installed assets with suggest_skills · arsenal suggest · harness catalog"]
    F -->|high or medium confidence| G["Read matched skill via skill://NAME and follow it"]
    F -->|no confident match| H["Answer without a skill"]
```

## Import from a checkout

```sh
arsenal import ./skills/discovery-skills --integration codex
arsenal import ./skills/skill-creator --integration codex
```

## After 0.8.0

The bundled `skill-creator` no longer references the removed `test_asset` MCP tool. Use `lint_asset` for validation; model-evaluation tooling was removed in 0.8.0.
