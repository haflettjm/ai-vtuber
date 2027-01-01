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

<!-- Written by the beads-superpowers plugin (safety net).
     Your session hook injects a curated beads context, so `bd prime` here
     returns this lean pointer instead of the full memory dump.
     To restore full `bd prime` output: delete this file.
     To stop it being recreated: bd config set custom.prime-safety-net false -->
# Beads Workflow (lean pointer)
Session context is injected by the beads-superpowers hook.
- Work queue: `bd ready -n 10` · commands: `bd human` · syntax: `bd <cmd> --help` first (the binary is SSOT)
- Memories: `bd memories <keyword>` · one memory: `bd recall <key>`
- Full default prime content: `bd prime --export`
