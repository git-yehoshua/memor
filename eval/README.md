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
