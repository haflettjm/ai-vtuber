---
name: beads
description: Use when working in a repository that uses bd or Beads for durable project task tracking, issue dependencies, blocker management, multi-session handoff, or shared work memory. Trigger when the user asks to find ready work, claim or close tasks, create follow-up work, inspect blockers, recover project context, or choose between local planning and persistent project tracking.
---

# Beads

Use Beads as the shared project task system. Local plans, scratch files, and personal memories are useful, but they are not the durable source of truth for project work.

## First Step

Run:

```bash
bd prime
```

If that prints nothing, check whether the repository has an active Beads workspace:

```bash
bd where
```

## Preferred Route

Use the `bd` CLI when shell access is available. It is the most compact and direct Beads interface.

## Beads ticket workflow

For Beads tickets, use these phases in order. This replaces generic create, claim and close examples. Keep project permissions and quality gates.

1. **analysis** — Check for duplicates. Record expected vs actual behavior, impact, priority and one measurable acceptance check.
2. **discovery** — Reproduce or establish a baseline. Cite the command, result and relevant file or log. List unknowns.
3. **root-cause-proposal** — Link evidence to the likely cause or feature gap. Propose the smallest fix and regression check. Implement within scope, then record the diff.
4. **untested** — Hand off the exact revision, setup, check and expected result. Run the check and capture actual output.
5. **test-analysis** — Compare results to acceptance criteria and check regressions. Record commands and failures. Return to discovery for an unclear cause, proposal for rework or untested for a rerun.
6. **ready-for-review** — Only after checks pass, attach the diff, evidence and residual risks. Request review. Return changes for rework and retest. Wait here if review is pending.
7. **done** — Record reviewer approval and the verified outcome. Finish only after required children and blockers are resolved. Native closed plus the done label releases dependents.

**Small agents** — Split by independently checkable outcome. Use one parent per outcome, one child per phase attempt and one owner per assignment. Give the ticket ID, allowed files, relevant excerpt, one action, check and stop condition. Link outcomes with `bd dep add PARENT BLOCKER` before starting their phases. Parallel work needs separate write scopes. Return changed paths, command, result, blocker and next step. The coordinator verifies results and assigns the next phase. Read-only workers report back.

**Phase tickets** — Use `bd-phase new "Title" -p 2 --description "scope and check"` for each outcome, or `bd-phase start ID` for an existing outcome when picked up. This returns the active child ID. Keep external dependencies on the original parent. Leave deferred or blocked work parked. For a new workspace run `bd-phase setup` once.

Use `bd ready -u -l pipeline-step` and `bd show CHILD`. Read the parent and previous evidence. Claim with `bd update CHILD --claim -s CURRENT` using the actual phase. Respect existing owners. Give one agent this phase only. On completion run `bd-phase CHILD FROM TO "evidence and next action"`. The helper creates a linked successor, closes the phase and prints the next ID. Use that ID for the next assignment. For example, discovery-xyz hands off to plan-xyz (status root-cause-proposal). Rework gets a fresh child. Inspect history with `bd list --parent PARENT --all`.

Continue until approval or a blocker. Check the returned ticket is still open and unassigned before dispatch. Keep failed checks and review feedback in the handoff. If the helper fails, inspect history before retrying the same child transition. Never bypass review. Only `bd-phase CHILD ready-for-review done "reviewer and verified outcome"` completes the review and closes the parent with the done label. Find completed outcomes with `bd list --all -s closed -l pipeline-root -l done`.

## What Belongs In Beads

Use Beads for:

- shared project tasks
- blockers and dependencies
- discovered follow-up work
- work that must survive thread reset, compaction, or handoff
- status that another person or agent should be able to resume

Use agent-local planning tools only for the current turn's execution checklist. Do not treat them as shared project state.

## Rules

- Do not create markdown TODO files as the source of truth when Beads is available.
- Do not use `bd edit`; it opens an interactive editor. Use `bd update` flags instead.
- Prefer `--json` when parsing `bd` output programmatically.
- If hooks are installed, `bd prime` may already be injected. Run it manually when context is missing.
- Do not auto-close or mutate tasks unless the work is actually complete.
