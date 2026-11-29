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

Run: `brain search "<question>"` per item, record top-5 + citations.
Gate M4 (rerank/chunk tuning) on measured failures here — not on vibes.
