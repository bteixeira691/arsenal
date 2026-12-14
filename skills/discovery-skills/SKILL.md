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

## Workflow

1. **Read the request.** Extract the concrete task, domain, named tools, file
   paths, and deliverables from the prompt.
2. **Rank skills.** When the harness exposes Arsenal MCP or the Arsenal CLI, ask
   Arsenal to rank installed skills against the prompt:
   - MCP: call `suggest_skills` with the prompt text and `kind: "skill"`,
   - CLI: run `arsenal suggest "PROMPT" --json`.
   Prefer the ranked output over manual scanning. Otherwise, use the harness
   skill catalog already available in context.
3. **Read matches.** For every clearly relevant skill, read `read skill://NAME`
   (or the harness's equivalent skill reader) before acting. Follow chains: if a
   matched skill delegates to another, read that one too. Skip unrelated skills;
   no match is fine.
4. **Apply.** Follow loaded skills as authoritative for their domain alongside
   the user's request. If a skill conflicts with the user's request, the user
   wins; if two skills conflict, prefer the more specific one and state the
   tradeoff. Harness safety and approval rules always take precedence.
5. **State routing briefly.** Open the work with one line naming the skills in
   use, e.g. `Using skills: NAME1, NAME2`. Skip the line if nothing matches.

## Re-check

Re-rank or re-scan when the task shifts to a new domain or file type, when the
user names a skill not yet loaded, or when a loaded skill points to a more
specific skill for the current subtask.
