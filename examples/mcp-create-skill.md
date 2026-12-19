# Create a skill over MCP

Agents can create and maintain skills with Arsenal's MCP tools. The bundled
`skill-creator` skill documents this workflow for agents; you can install it
with:

```sh
arsenal bundled --integration claude
# or over MCP:
# tools/call install_bundled_skill { "integration": "claude" }
```

It installs both `discovery-skills` and `skill-creator` into the chosen
integration root.

## Workflow

```mermaid
---
title: Create and validate a skill over MCP
---
flowchart TD
  Start["Agent needs a new skill"] --> Sources["list_sources: choose configured skill root"]
  Sources --> Check["list_assets: search for duplicates and conventions"]
  Check --> Read["read_asset: inspect a nearby skill"]
  Read --> Design["Design name, description, triggers, and optional routing metadata"]
  Design --> Create["create_asset: kind skill, name, description, content, integration/dest"]
  Create --> Lint["lint_asset: validate frontmatter, body, metadata, globs"]
  Lint -->|"errors or avoidable warnings"| Edit["write_asset: replace complete Markdown"]
  Edit --> Lint
  Lint -->|"clean"| Test{"Need behavioral evidence?"}
  Test -->|"yes"| Run["test_asset: optional model run and telemetry"]
  Test -->|"no"| Share["sync_asset / export_asset as needed"]
  Run --> Share
  Share --> Done["Report path and lint result"]
```

## Tool sequence

1. **Inspect sources and existing assets.**

   ```json
   { "name": "list_sources", "arguments": {} }
   ```

   ```json
   { "name": "list_assets", "arguments": { "kind": "skill", "query": "review" } }
   ```

2. **Read a neighboring skill for local conventions.**

   ```json
   { "name": "read_asset", "arguments": { "path": "/path/to/skills/code-review" } }
   ```

3. **Design the skill contract.**

   - `name`: lowercase kebab-case, matching the directory name.
   - `description`: state what it does and when to use it, with explicit trigger
     phrases.
   - `tags`: discovery keywords.
   - Optional routing metadata:
     - `languages`: known language slugs, such as `rust, python`.
     - `principles`: engineering principles, such as `security, performance`.
     - `tasks`: task keywords, such as `review, migration`.
     - `applies_to`: comma-separated path globs, such as `**/*.rs`.
   - Avoid XML angle brackets in `name` and `description`.
   - Do not add routing metadata the skill does not actually specialize in.

   Example `SKILL.md`:

   ```markdown
   ---
   name: rust-security-review
   description: Review Rust code for security vulnerabilities, unsafe usage, and trust-boundary mistakes.
   tags: rust, security, review
   languages: rust
   principles: security
   tasks: review
   applies_to: "**/*.rs"
   ---

   Inspect Rust code for security issues including unsafe blocks, unchecked
   inputs, injection paths, unsafe FFI, and secret handling. Report severity,
   evidence, and a safe minimal fix for each finding.
   ```

4. **Create the skill with the complete document.**

   ```json
   {
     "name": "create_asset",
     "arguments": {
       "kind": "skill",
       "name": "rust-security-review",
       "description": "Review Rust code for security vulnerabilities, unsafe usage, and trust-boundary mistakes.",
       "integration": "claude",
       "content": "---\nname: rust-security-review\n...\n---\n\nInspect Rust code ..."
     }
   }
   ```

   Use `integration` or `dest` (mutually exclusive) selected from `list_sources`.
   Without `content`, `create_asset` creates scaffolding; supplying complete
   Markdown is preferable. Set `overwrite: true` only to intentionally replace
   an existing asset.

5. **Lint until clean.**

   ```json
   {
     "name": "lint_asset",
     "arguments": { "path": "/path/to/skills/rust-security-review" }
   }
   ```

   Fix errors (required frontmatter, body, size limits, XML angle brackets) and
   avoidable warnings (missing/duplicate tags, unknown languages/principles,
   invalid globs, short body).

6. **Modify with full replacement documents.**

   ```json
   {
     "name": "write_asset",
     "arguments": {
       "path": "/path/to/skills/rust-security-review",
       "content": "---\nname: rust-security-review\n...\n---\n\nUpdated instructions ..."
     }
   }
   ```

   Read the latest content first; do not rewrite from memory.

7. **Optional operations.**
   - `test_asset` with a representative `message` checks behavior and records
     token/latency metrics.
   - `sync_asset` copies to other configured roots with conflict handling.
   - `list_duplicates` checks identical copies.
   - `list_versions`, `diff_version`, `restore_version` manage snapshots.
   - `export_asset` and `import_asset` move zip/directory bundles.

## Sequence

```mermaid
---
title: MCP skill authoring sequence
---
sequenceDiagram
  participant U as User
  participant A as Agent
  participant M as arsenal mcp
  participant F as Configured skill root

  U->>A: Create a review skill for this repo
  A->>M: list_sources
  M-->>A: visible roots and integrations
  A->>M: list_assets kind skill query review
  M-->>A: existing skills
  A->>M: create_asset kind skill name description content
  M->>F: write NAME/SKILL.md
  M-->>A: created path
  A->>M: lint_asset path
  M-->>A: diagnostics
  alt diagnostics need fixes
    A->>M: write_asset path content
    M->>F: replace SKILL.md
    A->>M: lint_asset path
    M-->>A: clean
  end
  A->>M: sync_asset or report path
  M-->>A: final state
  A-->>U: Skill created, linted, and available
```

## Boundaries

MCP writes are restricted to configured sources. If the skill should live in a
repository root, configure that root first with `--root skill=/path/to/skills` or
a `[[sources]]` block in the config used by `arsenal mcp`. If you want to edit
outside configured sources, use the CLI/TUI intentionally.

See [MCP server](mcp-server.md) for registration and [Discover skills over
MCP](mcp-discovery.md) for using the skill after it is created.
