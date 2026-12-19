---
name: skill-creator
description: >
  Use when creating, editing, or maintaining an Arsenal skill. Guides the
  agent through inspecting existing assets, designing the name, description,
  triggers, and optional routing metadata, creating the skill with
  create_asset, iterating with read_asset and write_asset, validating with
  lint_asset until clean, optionally testing with test_asset, and managing
  snapshots, sync, duplicates, and export or import through Arsenal MCP
  tools. Triggers: create skill, new skill, author skill, write a skill, edit
  skill, improve skill, maintain skill, skill frontmatter, skill routing
  metadata, skill creator, skill authoring.
tags: meta, authoring, skills, arsenal, mcp
tasks: create-skill, author-skill, edit-skill, maintain-skill
---

# Skill Creator

Create and maintain high-quality skills with Arsenal. Prefer Arsenal's MCP
server tools as the primary path: they resolve configured source roots, write
skills in the correct layout, and validate them before use. If MCP is not
available, use the equivalent Arsenal CLI commands.

A skill is a directory `NAME/SKILL.md` inside a configured skill root, with
YAML frontmatter and a Markdown body that tells an agent when and how to do
the work.

## Workflow

1. **Inspect the workspace and existing assets.** Call `list_sources` to see
   the configured skill roots and pick the target root by `integration` or
   `dest`. Call `list_assets` with `kind: "skill"` and a query to avoid
   duplicates and match the catalog's conventions. Call `read_asset` on a
   close existing skill to learn its frontmatter style, length, and structure.
2. **Design the skill contract.** Choose:
   - a lowercase kebab-case `name` that matches the target directory name;
   - a `description` that starts with when to use the skill and ends with
     explicit `Triggers:` phrases an agent or router will recognize;
   - a focused body with workflow steps, concrete rules, examples, and a
     quality checklist;
   - useful `tags` for discovery.
   Add optional routing metadata when the skill specializes:
   - `languages`: comma-separated known languages, such as `rust, python`;
   - `principles`: comma-separated engineering principles, such as
     `security, reliability, performance`;
   - `tasks`: comma-separated task keywords, such as `review, incident,
     migration`;
   - `applies_to`: comma-separated glob patterns for matching paths, such as
     `services/**/*.rs`.
   Omit routing metadata that does not fit; legacy name, description, and tag
   inference still works. Never put XML angle brackets in `name` or
   `description`.
3. **Create the skill.** Call `create_asset` with `kind: "skill"`, the `name`,
   `description`, and `content` set to the complete Markdown document
   including frontmatter. Select the configured target root with
   `integration` or `dest` (they are mutually exclusive); use the values
   returned by `list_sources`. Without `content`, `create_asset` writes a
   scaffold; prefer supplying the complete document. Set `overwrite: true`
   only when intentionally replacing an existing skill.
4. **Iterate carefully.** Read the result with `read_asset`. For changes, call
   `write_asset` with the asset `path` or `name` and the complete replacement
   Markdown document including frontmatter. Re-read after each substantial
   edit; do not rewrite from memory.
5. **Validate until clean.** Call `lint_asset` on the skill. Fix every error
   (required name and description, body content, size limits, XML angle
   brackets) and resolve warnings where reasonable (missing or duplicate
   tags, unknown languages or principles, invalid globs, short body). Repeat
   until the report is clean. A skill that has not been linted is not done.
6. **Optionally test.** When a model is configured and behavioral evidence
   helps, call `test_asset` with the skill and a representative `message`
   (plus `arguments` for `$PLACEHOLDER` values) to inspect the response and
   recorded token, latency, and time-to-first-token metrics.
7. **Maintain and share.** As needed:
   - `list_versions` shows snapshots, `diff_version` compares a snapshot with
     the working tree or another snapshot, and `restore_version` restores an
     older snapshot;
   - `sync_asset` copies the skill into other configured destinations, using
     the conflict policy and `dry_run` to preview when useful;
   - `list_duplicates` finds identical assets before creating another copy;
   - `export_asset` packages a skill as a zip or directory, and `import_asset`
     brings one in from a configured source or the Arsenal exports directory.

## Frontmatter example

```yaml
---
name: incident-runbook
description: >
  Use when a production incident is declared or a service degrades. Guides
  triage, communication, mitigation, and a blameless follow-up. Triggers:
  incident, outage, on-call, production down, rollback.
tags: ops, incident, runbook
languages: rust, python
principles: security, reliability
tasks: incident-response, triage, mitigation
applies_to: "services/**/*.rs, services/**/*.py"
---
```

Follow the frontmatter with a focused body: purpose, triggers, numbered
workflow, concrete commands or examples, safety constraints, and a short
quality checklist.

## CLI fallback

When Arsenal MCP is unavailable, use the shell commands with the same
lifecycle:

```sh
arsenal new skill incident-runbook --description "Use when a production incident is declared" --integration claude
arsenal edit incident-runbook --kind skill
arsenal lint incident-runbook --kind skill --strict
arsenal sync incident-runbook --kind skill --integration claude --dry-run
arsenal sync incident-runbook --kind skill --integration claude
```

Use `--dest PATH` instead of `--integration ID` to target a specific
configured skill root. `arsenal new` writes the scaffold; edit the file in
your editor, then lint and sync to other roots.

## Quality checklist

- [ ] `name` is lowercase kebab-case and matches the skill directory.
- [ ] `description` says when to use it and lists concrete trigger phrases.
- [ ] No XML angle brackets in frontmatter `name` or `description`.
- [ ] Tags are present, unique, and relevant.
- [ ] Optional `languages`, `principles`, `tasks`, and `applies_to` use valid
      values and only specialize where the skill truly applies.
- [ ] Body is specific, actionable, and contains workflow steps plus examples.
- [ ] The skill avoids duplicating other skills; `list_assets` and
      `list_duplicates` confirm the catalog fit.
- [ ] `lint_asset` or `arsenal lint` reports no errors and no avoidable
      warnings.
- [ ] Changes are snapshot-safe and synced to the destinations that need them.
