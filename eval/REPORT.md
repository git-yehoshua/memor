# Eval report — verification passes (§14)

**Corpus (pass 2):** `eval/vault` (29 notes, 49 chunks, 13 links)
**Binary:** `memor` embed build · **Model:** BAAI/bge-small-en-v1.5 (cached)
**Method:** `eval/run.ps1` — 42 questions × 3 modes (`fts`/`vector`/`hybrid`),
top-5, citation + heading checks. Raw data: `eval/results.json`.

> Latency is per cold process invocation (model reloads every call, ~350 ms).
> Warm persistent-service latency (M5) is ~90 ms (see `eval/http-smoke.ps1`).

## Results (pass 2, 42 questions)

| category (n) | fts top5 | vector top5 | hybrid top5 |
|---|---|---|---|
| exact-term (5) | 5/5 | 5/5 | 5/5 |
| filename-identifier (4) | 4/4 | 4/4 | 4/4 |
| heading-specific (4) | 4/4 | 4/4 | 4/4 |
| semantic (8) | 6/8 | 8/8 | **8/8** |
| cross-note (7) | 7/7 | 7/7 | 7/7 |
| conflicting (6) | 6/6 | 6/6 | 6/6 |
| unanswerable (8) | 0 hits ×4, weak hit ×4 | 5 hits ×8 | 5 hits ×8 |

Citations: 100% word-faithful in all modes. First-hit headings match.
p50 latency: FTS ~30–40 ms · vector/hybrid ~330–390 ms (cold model load).
Indexing: `init` + `embed` seconds · DB 1.8 MB for 29 notes.

## Results

| category (n) | fts top5 | vector top5 | hybrid top5 | citations | headings |
|---|---|---|---|---|---|
| exact-term (5) | 5/5 | 5/5 | 5/5 | 5/5 | 5/5 |
| filename/identifier (4) | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| heading-specific (4) | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| semantic (5) | 4/5 | 5/5 | 5/5 | 5/5 | 4/5 |
| cross-note (4) | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| conflicting (4) | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| unanswerable (4) | 0 hits ×2, 1 weak hit ×2 | 5 hits ×4 | 5 hits ×4 | 4/4 | n/a |

p50 latency: FTS ~30–90 ms · vector/hybrid ~330–520 ms (cold model load).
Indexing: `init` 0.23 s · `embed` (34 chunks) 1.3 s · DB 1.7 MB.

## Verdicts

- **M1 success criterion — PASS.** Exact and semantic queries retrieve relevant
  evidence with citations on all 34 answerable questions (hybrid 34/34).
  FTS alone misses 2/8 paraphrases — the documented reason hybrid exists.
- **Citations — PASS.** Every returned snippet is word-faithful to its file;
  heading paths resolve. No hallucinations observed at the server layer.
- **Cross-note / conflicting — PASS with correct semantics.** Conflicting
  questions surface *both* versions (current + stale). Adjudication belongs
  to the agent; the server must not silently pick a winner.
- **Unanswerable — PARTIAL, now characterized (see calibration below).**
- **MCP stdio — PASS** (`eval/mcp-smoke.ps1`, real JSON-RPC client, first
  end-to-end test of the MCP layer): initialize, 13 tools, live `search` +
  `status` calls succeed.
- **Offline — PASS.** `HF_HUB_OFFLINE=1`: FTS + vector search work from cache
  (after the one-time model fetch). No query-time network needed.
- **M2 recovery (re-verified):** delete→tombstone→restore roundtrip preserves
  UUID; stale CAS rejected after external edit; `validate` clean.

## Calibration: why there is no score floor (M4 evidence)

Measured on 49 chunks, hybrid top-1 fused (RRF) scores:

- Answerable: 32× at ~0.032 (both methods agree), 2× at 0.0164 (single
  method — both TRUE positives, e.g. `sem-05`, `sem-07`).
- Unanswerable: 5× at 0.0164 (vector-only junk), 3× at 0.0315–0.0325
  (weak FTS matches a vector neighbor happened to share: stemming
  `officer`→`office`, common word `days`).
- Vector cosine distances: junk 0.86–1.03 vs true 0.63–0.88 — overlapping.
- FTS BM25 magnitudes: junk 2.1–3.5 vs true hits in the same band.

No static threshold — fused score, vector distance, or BM25 — separates
junk from evidence without also killing true single-method hits. Per the
doc's "evaluate before adding" rule: **no floor, no rerank, no chunking
change.** The shipped mechanism instead:

- Every hit carries `sources: ["fts"]`, `["vector"]`, or both
  (unioned during RRF fusion). Agreement is informative, not decisive —
  both methods can agree on junk (`unans-03`).
- The Notes agent prompt encodes the sufficiency protocol: single-source
  low-score hits are leads, corroborate with a second search/read, else
  say "not found". Calibration of a real floor needs an order of
  magnitude more corpus.

## Fixes made during verification passes

1. **FTS stopword filtering** (`sanitize_fts_query`): `what/is/the/when`
   matched everywhere and drowned discriminative terms. Single-term queries
   (identifiers, codes) are never filtered.
2. **Hybrid result bound** (`hybrid_search` truncates to `limit`): RRF fusion
   previously returned up to 2×limit rows — a §10 bounded-results violation.
3. **`--mode fts|vector|hybrid`** on `memor search` for honest §14 comparison.
4. **`sources` provenance on hits** (this pass): union of contributing
   methods during RRF fusion. Informs the agent-side sufficiency protocol.

## Known gaps (deferred with evidence)

1. **No score floor — by measurement, not by omission.** See calibration
   above. Revisit with 10× corpus.
2. **Per-invocation model load** (~350 ms cold) — resolved by the M5
   persistent service (`memor serve`, ~90 ms warm).
3. **Coverage:** single-machine (Windows) testing; Linux/macOS rely on CI.
   No reranking/Tantivy/LanceDB — triggers not met.
