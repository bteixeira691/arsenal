# Arsenal examples

Practical usage patterns for running Arsenal against skills repositories and
exposing them to coding agents through the CLI, TUI, and MCP server. ACP and
A2A command examples live in the main [README](../README.md#acp-server).

Diagrams use Mermaid syntax compatible with [Pele](https://pele.run/) (Pele
renders Mermaid diagrams with its own layout engine).

## Examples

| Guide | What it covers |
| --- | --- |
| [Single repository](single-repo.md) | Point Arsenal at one skills repository with `--root` or a repo-local config |
| [Multiple repositories](multi-repo.md) | Combine several skill sources, inspect duplicates, and sync |
| [MCP server](mcp-server.md) | Register `arsenal mcp` with an agent and pin sources |
| [Create a skill over MCP](mcp-create-skill.md) | Author, lint, and maintain skills with MCP tools |
| [Discover skills over MCP](mcp-discovery.md) | Route a prompt with language/principle context and confidence |

Related: [real-project routing validation](../docs/real-project-routing-validation.md)
records MCP and TUI runs from real C#, JS/Node, TypeScript, and Rust projects.

## Common assumptions

- `arsenal` is installed and on `PATH`. Replace `arsenal` with an absolute
  binary path if running from a checkout, for example
  `/path/to/arsenal/target/debug/arsenal`.
- A skill is a directory containing `SKILL.md`:

  ```text
  skills-repo/
    skills/
      rust-security-review/
        SKILL.md
      code-review/
        SKILL.md
  ```

- Global flags such as `--root`, `--config`, and `--query` go **before** the
  subcommand:

  ```sh
  arsenal --root skill=/absolute/path/to/skills-repo/skills list
  ```

- `--root` replaces the normal configured sources. Use a config file or
  `arsenal sources add` when you want to keep other sources alongside the repo.

## Choosing an approach

```mermaid
---
title: Choosing how to use Arsenal with a skills repository
---
flowchart TD
  Start["Skills repository"] --> Q1{"How should agents access it?"}
  Q1 -->|"One repo, shell/TUI"| Root["arsenal --root skill=/path/to/repo/skills"]
  Q1 -->|"One repo, persistent"| Config["Repo-local .arsenal.toml"]
  Q1 -->|"Several repos"| Multi["Multiple sources in config or sources add"]
  Q1 -->|"Agent integration"| MCP["arsenal mcp with pinned root or config"]
  Root --> TUI["TUI, CLI, suggest, lint"]
  Config --> TUI
  Config --> MCP
  Multi --> Sources["sources list, duplicates, sync"]
  Sources --> TUI
  Sources --> MCP
  MCP --> Agent["Agent tools: suggest_skills, read_asset, create_asset, lint_asset"]
```
