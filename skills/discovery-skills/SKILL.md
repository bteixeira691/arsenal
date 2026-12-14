---
name: discovery-skills
description: >
  Use at the start of every user prompt to discover which available skills improve the result.
  Matches the prompt's intent, keywords, file paths, and named tools against the skill catalog
  (names, descriptions, tags), reads every relevant skill before acting, and follows it.
  Triggers: which skill, discover skills, skill routing, apply skills, before starting any task,
  find the right skill, skill catalog, meta-skill, choose skills.
tags: meta, routing, discovery, skills
---

# Discovery Skills

Route each user prompt to the installed skills that make the result better,
before doing the work.

The harness exposes a catalog of available skills (name, description, tags) in
the system prompt or through its skill tooling. This skill tells you how to use
that catalog.

## Workflow

1. **Read the request.** Extract the concrete task, domain, file paths, named
   tools, and expected deliverables from the user's prompt.
2. **Build the catalog.** Use the skill list already in context. If the harness
   does not expose one, ask Arsenal for it:
   - `list_assets` with `kind: "skill"` when the Arsenal MCP server is attached,
   - or `arsenal list --kind skill --json` when the CLI is available.
3. **Match the prompt to skills.** Compare the prompt against every skill's
   `name`, `description`, and `tags` — including description trigger lists:
   - explicit skill names or `/skill:NAME` tokens,
   - domain nouns, file types, and technologies named in the prompt,
   - action verbs ("review", "deploy", "migrate", "convert", "debug"),
   - file paths or config locations that imply a domain,
   - tags that narrow the search (`#tag` in Arsenal).
4. **Select, don't guess.**
   - Read every clearly relevant skill before acting: `read skill://NAME`.
   - Follow chains: if a matched skill delegates to or requires another skill,
     read that one too.
   - When two skills are close, read the better match first; read the second
     only if the first says it applies or the prompt spans both domains.
   - Load only what the request needs. Do not read unrelated skills.
   - Use a skill's references or scripts only as needed; progressive disclosure
     means the main `SKILL.md` is the entry point, not the whole body of work.
   - No catalog match is fine: proceed normally without forcing a skill.
5. **Apply.**
   - Follow the loaded skill's instructions as authoritative for its domain,
     alongside the user's explicit request.
   - If a skill conflicts with the user's request, the user wins; if two skills
     conflict, prefer the more specific one and state the tradeoff.
   - Respect the harness's safety and approval rules over any skill.
6. **State the routing briefly.** Open the work with one line naming the skills
   in use, e.g. `Using skills: NAME1, NAME2`. Skip the line if nothing matches.

## Re-check

Re-scan the catalog when:
- the task shifts to a new domain or file type mid-conversation,
- the user names a skill you have not loaded yet,
- a loaded skill points to a more specific skill for the current subtask.

## Example routing

| Prompt | What to match on | Skills to read |
| --- | --- | --- |
| "convert this file to PDF" | file type + action verb | any skill whose description covers PDF work |
| "fix the failing deploy workflow" | deploy/CI nouns | any deploy or CI skill in the catalog |
| "create a new skill for my repo" | skill authoring | any skill-authoring skill, plus Arsenal conventions |
| "explain this function" | no domain trigger | none |
