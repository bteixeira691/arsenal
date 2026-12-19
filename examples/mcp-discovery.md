# Discover skills over MCP

This is the end-to-end flow for prompts such as `"review my code"`: Arsenal
combines the prompt with workspace context, ranks all configured skills, and
returns confidence-labelled candidates so the agent loads the right review skill
for the language and principles at hand.

## Flow

```mermaid
---
title: Context-aware skill discovery over MCP
---
sequenceDiagram
  participant U as User
  participant A as Agent
  participant D as discovery-skills
  participant M as arsenal mcp
  participant W as Workspace and git
  participant C as Skill catalog

  U->>A: review my code
  A->>D: load discovery routing instructions
  D-->>A: use suggest_skills with context before work
  A->>W: inspect changed/open files and project manifests
  W-->>A: languages, principles, paths, changed state
  A->>M: suggest_skills prompt + languages + principles + paths + changed
  M->>W: resolve context when changed/paths supplied
  M->>C: scan configured skill roots
  M->>M: lexical task match + metadata facets + wrong-language exclusion
  M-->>A: results, confidence, matched reasons, context, confident
  alt high or medium confidence match
    A->>M: read_asset path
    M-->>A: SKILL.md
    A->>A: apply skill, announce skill used
  else low confidence or fallback:generic
    A->>A: proceed without forcing a specialized skill
  end
  A-->>U: task result using the selected skill
```

## Request and response

```json
{
  "name": "suggest_skills",
  "arguments": {
    "prompt": "review my code",
    "languages": ["rust"],
    "principles": ["security"],
    "paths": ["src/lib.rs"],
    "changed": true,
    "limit": 5
  }
}
```

Example response shape:

```json
{
  "results": [
    {
      "asset": { "name": "rust-security-review", "kind": "skill", "path": "..." },
      "score": 510,
      "confidence": "high",
      "matched": [
        "task:review",
        "language:rust",
        "principle:security",
        "glob:**/*.rs",
        "specificity:specialized"
      ]
    },
    {
      "asset": { "name": "code-review", "kind": "skill", "path": "..." },
      "score": 305,
      "confidence": "low",
      "matched": ["fallback:generic"]
    }
  ],
  "total": 2,
  "context": {
    "languages": ["rust"],
    "principles": ["security"],
    "paths": ["src/lib.rs"]
  },
  "best_confidence": "high",
  "confident": true
}
```

## How ranking works

```mermaid
---
title: Ranking and confidence decisions
---
flowchart TD
  P["Prompt + context"] --> L["Lexical task match against name, tags, description, tasks"]
  L --> Facets["Extract optional metadata: languages, principles, tasks, applies_to"]
  Facets --> Lang{"Context language conflicts with skill language?"}
  Lang -->|"yes"| Drop["Exclude skill"]
  Lang -->|"no"| Score["Add context bonuses: language, principle, glob, task, specificity"]
  Score --> Conf{"Confidence"}
  Conf -->|"language and principle matched"| High["high"]
  Conf -->|"partial context match"| Medium["medium"]
  Conf -->|"no context match"| Low["low + fallback:generic"]
  High --> Use["Agent reads top skill"]
  Medium --> Use
  Low --> Fallback["Use only as generic fallback or skip"]
  Drop --> Next["Try next candidate"]
  Next --> Score
```

Confidence is metadata-driven and deterministic:

- **high**: all requested context facets matched; for example language `rust`
  and principle `security` both match a Rust security review skill.
- **medium**: some context facets match, such as the right language but a
  different principle.
- **low**: no context facet matched; generic skills are returned as
  `fallback:generic` so the agent knows not to force a specialized skill.
- A skill that declares a different language than the context is excluded, not
  merely down-ranked.

## Skill metadata that powers routing

```yaml
---
name: rust-security-review
description: Review Rust code for security vulnerabilities, unsafe usage, and trust-boundary mistakes.
tags: rust, security, review
languages: rust
principles: security
tasks: review
applies_to: "**/*.rs"
---
```

Legacy skills without the optional fields still work: Arsenal infers known
languages/principles/tasks from `tags` and `name`, and falls back to lexical
matching from `name`, `description`, and `tags`.

## Workspace context

- `changed: true` (CLI `--changed`) runs git change detection from the server
  working directory: modified/staged files and untracked files, with manifest and
  sample-file fallback for clean trees.
- `paths` (CLI `--path`) detects languages from extensions/manifests and matches
  `applies_to` globs.
- `languages` / `principles` (CLI `--language` / `--principle`) are explicit
  overrides or additions.
- Without context the previous lexical ranking is preserved.

For a real-project walkthrough of these results across C#, JS/Node,
TypeScript, and Rust, see
[`docs/real-project-routing-validation.md`](../docs/real-project-routing-validation.md).

## Make the agent invoke discovery

Install both bundled skills into the integration root, then add routing
instructions to the project/agent file:

```sh
arsenal bundled --integration claude
arsenal instructions --integration claude
```

Paste the instruction snippet into `CLAUDE.md` for Claude Code or `AGENTS.md`
for Codex, OMP, Pi, OpenCode, and other harnesses. Without harness instructions
or a hook, a skill may not be invoked on every prompt even when it is installed.

## CLI and TUI equivalents

```sh
arsenal suggest "review my code" --changed --principle security --json
arsenal suggest "review my code" --language rust --principle security --path src/lib.rs
```

In the TUI:

```text
:suggest --changed --principle security review my code
:suggest --language rust --principle security --path src/lib.rs review my code
```

Both use the same ranking logic as MCP `suggest_skills`; the TUI picker shows
score, confidence, skill name, and path.
