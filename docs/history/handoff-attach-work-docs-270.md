# Handoff: attach memor to a work docs vault (read-only trial)

Date 2026-12-01. Attached memor to a real, active work project as a
**read-only docs vault** (270 Markdown notes, no authored notes in this vault).
No commits, pushes, tags, or version bumps. No tracked project file changed.

## State delta

- This handoff adds: `docs/history/handoff-attach-work-docs-270.md` (this file).
  Git-ignored companion (counts + project-specific detail):
  `docs/private/handoff-<project-label>-attach.md`.
- Vault + wiring touched nothing tracked: project `.git/info/exclude` gained two
  local lines (index dir + untracked wiring file); project `git status` clean.
- Eval: 3 misses appended to `eval/dogfood-log.md` (generic labels, 2026-12-01).

## 1. Setup (counts only)

- Reinstall approved: binary `0.1.0 (de5cf9f-dirty)` → rebuilt from clean repo
  HEAD `2348f41` with `--features embed`; `--version` now `0.1.0 (2348f41)`.
  No `watch --embed` process existed (recorded, nothing to restart); one Notes
  MCP child stopped for the replace and respawns on demand.
- Model-cache check redone with a loading command on a 1-note throwaway vault:
  cache-dir env unset + model endpoint pointed at an unreachable address →
  embed succeeded from the existing per-user cache, no download, no
  cwd-relative cache dir. Throwaway removed.
- Corpus: 270 indexed notes (2.6 MB) + 1905 package-doc `.md` excluded by
  default (no custom ignore file). Hygiene: 0 BOM, 0 empty, 0 heading-less;
  line endings 177 CRLF / 93 LF — both chunk correctly (first real-data test).
- Index: **270 notes, 3854 chunks** (~1.4/KB vs ~3/KB guide), 0 changed on
  rescan; 13 zero-token chunks (all `---` rules, benign); no empty-text chunks.
- Embed: **3854/3854 vectors** (`bge-small-en-v1.5`), `doctor`/`validate` clean.
  DB ~17.8 MB, backed up with matching SHA256 to the local backups area.
- Wiring: untracked project-root JSON, V1 shape `mcp.<name>`, server exactly
  `memor`, read-only MCP command with vault path + cache-dir env (field set
  copied from the existing global entry). Throwaway test proved both candidate
  locations merge next to a tracked config; chose the simpler verified one.
  `mcp list`: `memor` connected on the project vault, other server unaffected.

## 2. Retrieval probe (12 questions, generic shape)

- 3 exact identifiers: all rank 1, citations faithful.
- 2 paraphrases: both rank 1, citations faithful.
- 2 heading-specific: both rank 1, citations faithful.
- 1 cross-file: rank 1 partial (right files, needs combination with rank 2).
- 1 stale/superseded: stale verdict NOT in top 3 (mechanics docs outrank the
  authoritative row) — needs an identifier follow-up + direct read.
- 1 unanswerable: only placeholder hits (no committed secret) — correct answer
  is "not in the vault"; vector-only noise at ~0.016 must not be cited.
- 1 answer living only in the single largest note (388 KB, 230 chunks): rank 1
  correct note, but the same chunk appears twice in the top 2 (within-note
  duplicate crowding).
- 1 plan-vs-decision: plan outranks the decision (ranks 1–2 plan, rank 3
  decision) — agent must state the decision's "design-only / deliberately
  deferred" constraint, not the plan's bolder language.
- Isolation: a nonsense-token probe returns only vector-only noise (~0.016,
  no FTS) — never an answer. Delete without required flags refused (exit 2);
  MCP runs with the read-only flag hiding/rejecting all 5 mutators.

## 3. Observations for tuning (generic)

1. Env-map conflict across docs: rank 1 maps an IP to the wrong environment
   vs the runbook. Candidate: conflict surfacing (contradictory env facts).
2. Zero-token `---` chunks (13 here): harmless but citable-looking. Candidate:
   skip rule-only chunks at index or demote them at rank.
3. Within-note duplicate crowding (same chunk twice in top 2 of a 230-chunk
   note): collapse identical chunk IDs before display.

## 4. Weekly retro template (adjusted for read-only docs trial)

- Period / hours of real project work: ____ / ____
- Questions asked through the agent: ____
- Found a decision I'd otherwise have re-explained: ____
- Wrong or stale answer acted on, and its cost: ____ / ____
- "Not found" that was actually findable: ____
- Time spent on upkeep (scan/embed/doctor/backups): ____
- Times I wanted the agent to write a note: N/A (read-only trial, no authored notes)
- Answer lived only in non-Markdown content (code, YAML, SQL): ____
- Misses logged in `eval/dogfood-log.md` (generic labels): ____
- Stop conditions hit: ____
- Memor candidates (at most two, each with triggering signal):
  1. ____ (signal: ____)
  2. ____ (signal: ____)
