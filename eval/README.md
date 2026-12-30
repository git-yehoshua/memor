# Retrieval regression set (42 questions over the committed fixture vault)

42 real-world questions against `eval/vault`. Categories:

- exact-term (5): product names, error strings, API names, versions, dates
- semantic/paraphrase (8)
- filename/identifier (4)
- heading-specific (4)
- cross-note (7)
- unanswerable (8)
- conflicting/stale (6)

34 of the 42 are answerable. The CI eval gate requires hybrid search to rank
the expected note in the top 5 for all 34; the 8 unanswerable questions are
measured for behavior, not gated (see `REPORT.md` calibration).

## Metrics

- correct note in top-5
- correct section/passage
- citation correctness (file + heading + lines)
- evidence usefulness
- unanswerable behavior (must say "not found", never hallucinate)
- latency (p50/p95), indexing time, memory/disk

## Compare

- FTS-only vs vector-only vs hybrid RRF

## Format

`eval/questions.json`:

```json
[
  {
    "id": "exact-01",
    "category": "exact-term",
    "question": "What is the retry count for nightly sync?",
    "expected_paths": ["notes/sync.md"],
    "expected_headings": [["Nightly sync"]],
    "answerable": true
  }
]
```

Run: `memor search "<question>"` per item, record top-5 + citations.
Gate M4 (rerank/chunk tuning) on measured failures here — not on vibes.

## Meta task-cost battery (retro #1 eval gap)

`eval/questions.json` measures server accuracy + per-call ms, not agent
task cost. `eval/meta-questions.json` + `eval/meta-run.ps1` cover meta
queries instead: recency, timeline, enumeration, backlinks-chain, dilemma.

Run: `powershell -File eval/meta-run.ps1 -Vault eval/vault` (from repo root).
Output: `eval/meta-results.json` + table. Per task: task_type, vault
notes/chunks/DB bytes, tool calls + params, wall ms, output chars +
approx tokens (chars/4), correct?, ideal 1-2-call recipe.

## Graph-layer Step 3: labelled pairs + lexical baseline

`eval/graph-pairs.json` holds 30 pairs from the real vault: 10 curated latent
`related` (not explicitly linked), 9 `near-duplicate`, 11 sampled `unrelated`.
The labels are **proposed** (audit evidence + curated judgement) and should be
owner-confirmed before they gate the semantic layer.

Run the harness (read-only; needs a schema-3 vault):

```
python eval/graph_eval.py --vault "C:\Users\Admin\Documents\Notes"
```

It reports `explicit+lexical`, `lexical-only`, `semantic-only`, and
`semantic+lexical` precision/recall/F1 on `related` vs `unrelated`, plus
near-duplicate recall (5-gram Jaccard ≥ 0.5).

Build the semantic layer first with an embed build:

```
memor --vault <vault> graph build
```

Current live results (calibrated semantics, incl. adversarial negatives):
- explicit+lexical 0.00/0.00, lexical-only 0.00/0.00 (no shared title/alias
  mentions on the latent pairs)
- **semantic-only 1.00 precision / 0.40 recall / 0.57 F1** (4 tp, 0 fp, 6 fn)
- near-duplicate 9/9 (Jaccard; overlaps are stored separately)

Semantic clearly beats lexical-only with zero false positives on this set, so
the Step 4 gate passes. Labels remain proposed and owner-confirmable.

## Web UI smokes

- `eval/http-smoke.ps1` (CI) also asserts the read-only UI shell, the
  `/api/graph` node/edge shape, in-viewbox positions, stability across calls,
  and that the status note count matches graph nodes.
- `eval/ui-browser-smoke.ps1` (opt-in, Windows) drives real headless
  Chrome/Edge over the DevTools Protocol: graph render, orphan filter, search
  highlighting + Evidence drawer, node -> Note tab, scope cycle, Escape, and
  zero console errors. It skips cleanly (exit 0) when Chrome/Edge, Node, or a
  built/scanned fixture are unavailable.

Current baseline (`eval/vault`, 29 notes): recency-01 1 call ~33 toks
(vs 52k-token dump in retro #1), timeline/backlinks/dilemma 1 call each,
enumeration 2 calls. Correct = checks pass AND within max_tool_calls.
Token audit 2026-12-30: conflict-01 is a multi-note retrieval check only
(no `conflict_hint` required; multi-note matches are normal retrieval);
dilemma-decision-01 and prior-decision-01 check the decision-rank hint on
the top hit and that the top hit's `conflict_hint` is non-null.

## Token-budget smoke

`eval/token-smoke.ps1` sends one MCP stdio session with default arguments
(`search`, `get_context`, `list_notes`, `audit_log`) and enforces the
token-lean payload ceilings (search <= 9500 chars, get_context <= 8000,
list_notes <= 5000, audit_log <= 5000), compact hit projection, and
`standing_rules` opt-in default. Run on the live vault for the real check:

```
powershell -File eval/token-smoke.ps1 -Vault "C:\Users\Admin\Documents\Notes" -Query "current direction status residual tasks"
```

Default (`eval/vault`, fixture query) is the CI-friendly run.
