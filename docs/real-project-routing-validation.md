# Real-project routing validation

Validation run of context-aware `suggest` through both Arsenal MCP and the Arsenal
TUI, executed from real project working directories. Diagrams use Mermaid syntax
compatible with [Pele](https://pele.run/) (Pele renders Mermaid with its own
layout engine).

## Scope and method

- Real projects used as the process working directory:
  - C#: `~/Projects/NinjaBotCore`, `~/Projects/test02`
  - JS/Node: `~/projects/MtcElsa`
  - TypeScript/Node: `~/Projects/VetSaaS/frontend`
  - Rust: `~/projects/arsenal`
- Arsenal was pointed at a temporary skill catalog containing generic
  `code-review`, C# review/security, JavaScript review/security, TypeScript
  review/security, and Rust review/performance skills. No real project files or
  user skill roots were modified.
- MCP test: started `arsenal mcp` with each project as `cwd`, initialized
  protocol `2025-11-25`, then called `suggest_skills` with
  `{ "prompt": "review my code", "changed": true, "principles": ["security"], "limit": 3 }`.
- TUI test: launched `arsenal` in tmux with each project as `cwd`, ran
  `:suggest --changed --principle security review my code`, and verified the
  picker opened with the expected top match and confidence.

## Results

| Project | Stack | Detected languages | MCP top match | Confidence | TUI picker | TUI top match |
| --- | --- | --- | --- | --- | --- | --- |
| NinjaBotCore | C# / .NET | `csharp`, `shell` | `csharp-security-review` (510) | high | opened | `csharp-security-review` (high, 510) |
| test02 | C# / ASP.NET | `csharp` | `csharp-security-review` (510) | high | opened | `csharp-security-review` (high, 510) |
| MtcElsa | JS / Node / Vite | `html`, `javascript`, `typescript` | `javascript-security-review` (510) | high | opened | `javascript-security-review` (high, 510) |
| VetSaaS frontend | TypeScript / Node / Vite | `typescript` | `typescript-security-review` (470) | high | opened | `typescript-security-review` (high, 470) |
| arsenal | Rust | `rust` | `rust-security-review` (510) | high | opened | `rust-security-review` (high, 510) |

Observations:

- Every MCP call returned `confident: true` and `best_confidence: "high"`.
- Every TUI picker opened and ranked the same top skill as MCP.
- Clean-tree fallback explores multiple source files, so mixed/extra languages
  can appear in `context.languages` (for example `html` in MtcElsa or `shell` in
  NinjaBotCore). The specialized security skill for the primary language still
  ranked first.
- Generic `code-review` appeared below specialized matches with `low`
  confidence and `fallback:generic`, as designed.

## Test flow

```mermaid
---
title: Real-project routing validation flow
---
flowchart LR
  subgraph Projects
    CS["C# projects"]
    JS["JS/Node project"]
    TS["TS/Node project"]
    RS["Rust project"]
  end

  subgraph Arsenal
    MCP["arsenal mcp suggest_skills"]
    TUI[":suggest command in TUI"]
    CTX["context::resolve"]
    RANK["suggest::rank_with_context"]
    SKILLS["Skill metadata and globs"]
  end

  CS --> MCP
  JS --> MCP
  TS --> MCP
  RS --> MCP
  CS --> TUI
  JS --> TUI
  TS --> TUI
  RS --> TUI
  MCP --> CTX
  TUI --> CTX
  CTX -->|"changed files, manifests, paths"| RANK
  SKILLS --> RANK
  RANK -->|"top match plus confidence and matched reasons"| OUT["Validated picker / MCP result"]
```

## MCP and TUI sequence

```mermaid
---
title: MCP and TUI validation sequence
---
sequenceDiagram
  participant P as Real project cwd
  participant M as Arsenal MCP server
  participant U as Arsenal TUI
  participant C as context resolver
  participant R as ranker

  Note over P,M: MCP path
  P->>M: initialize protocol 2025-11-25
  P->>M: tools/call suggest_skills
  M->>C: resolve changed files, principles
  C-->>M: languages, principles, paths
  M->>R: rank_with_context
  R-->>M: top skills, confidence, reasons
  M-->>P: context, best_confidence, confident

  Note over P,U: TUI path in tmux
  P->>U: launch in project cwd
  P->>U: :suggest --changed --principle security review my code
  U->>C: resolve changed files, principles
  C-->>U: languages, principles, paths
  U->>R: rank_with_context
  R-->>U: top skills, confidence, reasons
  U-->>P: picker shows top match
```

## Language routing outcomes

```mermaid
---
title: Detected context to selected skill
---
flowchart TB
  subgraph CSharp["C# / .NET"]
    C1["NinjaBotCore: csharp, shell"]
    C2["test02: csharp"]
  end
  subgraph Node["JS / Node"]
    J1["MtcElsa: javascript, typescript, html"]
    T1["VetSaaS frontend: typescript"]
  end
  subgraph Rust["Rust"]
    R1["arsenal: rust"]
  end

  C1 --> CS["csharp-security-review high"]
  C2 --> CS
  J1 --> JS["javascript-security-review high"]
  T1 --> TS["typescript-security-review high"]
  R1 --> RS["rust-security-review high"]
  CS --> Fallback["generic code-review low fallback:generic"]
  JS --> Fallback
  TS --> Fallback
  RS --> Fallback
```
