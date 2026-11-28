# Retrieval regression set (skeleton for Milestone 1)

30 real-world questions against your own vault. Categories:

- exact-term (5): product names, error strings, API names, versions, dates
- semantic/paraphrase (5)
- filename/identifier (4)
- heading-specific (4)
- cross-note (4)
- unanswerable (4)
- conflicting/stale (4)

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
