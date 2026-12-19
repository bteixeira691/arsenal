---
name: discovery-skills
description: >
  Use at the start of every user prompt to discover which available skills
  improve the result, using context-aware routing. Extracts the task and any
  explicit language or principles, gathers the workspace languages, principles,
  and changed or referenced files, ranks the skill catalog with confidence, and
  reads only confident matches before acting. Triggers: which skill, discover
  skills, skill routing, apply skills, before starting any task, find the right
  skill, skill catalog, meta-skill, choose skills, review my code.
tags: meta, routing, discovery, skills
---

# Discovery Skills

Route each user prompt to the installed skills that make the result better,
before doing the work. Use the task text plus the workspace context so a skill
is only chosen when it fits the actual language, principle, and files involved.

## Workflow

1. **Read the request.** Extract the concrete task, domain, named tools, file
   paths, deliverables, and any explicit language or engineering principle the
   user names (for example Rust, security, performance, accessibility).
2. **Gather context.** Collect the facts that narrow the match:
   - changed or open files, from version control or the files in the request;
   - detected languages, from file extensions, project manifests, or the
     prompt;
   - relevant principles, from the request and task type, such as security for
     auth or input-handling changes, testing for test work, and performance for
     hot paths.
   Keep only context that is supported by the workspace or prompt; do not
   invent languages or principles.
3. **Ask Arsenal for context-aware matches.** When the harness exposes Arsenal
   MCP or the Arsenal CLI, rank installed skills with both the prompt and the
   context gathered above:
   - MCP: call `suggest_skills` with `prompt`, `kind: "skill"`, and the
     `languages`, `principles`, `paths` (or `changed: true`) inputs. Check its
     `context` echo, `results`, `best_confidence`, and `confident` fields.
   - CLI: run
     `arsenal suggest "PROMPT" --changed --json`, adding `--language L`,
     `--principle P`, and `--path PATH` as needed.
   Prefer ranked output over manual scanning. If neither is available, use the
   harness skill catalog already in context.
4. **Read confident matches only.** Read each skill whose confidence is `high`
   or `medium` through `read skill://NAME` (or the harness's equivalent skill
   reader). When context is supplied, a result tagged `fallback:generic` in
   `matched` has no language, principle, or path specialization and is not a
   confident match. Treat `low` confidence, `fallback:generic`, and an MCP
   `confident: false` response as no confident match; do not force an unrelated
   skill onto the task. Read at most the top matching skill plus one
   complementary principle skill (for example a language review skill plus a
   security skill). Skip unrelated skills; no confident match is fine. Follow
   delegation chains only when the current task actually needs the delegated
   skill.
5. **Apply.** Follow loaded skills as authoritative for their domain alongside
   the user's request. If a skill conflicts with the user's request, the user
   wins; if two skills conflict, prefer the more specific one and state the
   tradeoff. Harness safety and approval rules always take precedence.
6. **State routing briefly.** Open the work with one line naming the skills in
   use and their confidence when useful, e.g.
   `Using skills: rust-security-review (high)`. Skip the line if nothing
   matches confidently.

## Re-check

Re-run discovery with updated context when the task moves to a new domain, a
new language, or new files; when the user names a skill not yet loaded; when a
loaded skill points to a more specific skill for the current subtask; or when
files change during the work. Re-ranking is cheap and should use the current
paths, languages, and principles rather than the original guess.
