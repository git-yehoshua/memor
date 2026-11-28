# Eval report — first verification pass (§14)

**Date:** 2026-11-28 · **Corpus:** `eval/vault` (16 notes, 34 chunks, 7 links)
**Binary:** `brain` embed build · **Model:** BAAI/bge-small-en-v1.5 (cached)
**Method:** `eval/run.ps1` — 30 questions × 3 modes (`fts`/`vector`/`hybrid`),
top-5, citation + heading checks. Raw data: `eval/results.json`.

> Latency is per cold process invocation (model reloads every call, ~350 ms).
> Warm persistent-service latency (M5) will be lower.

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
  evidence with citations on all 26 answerable questions (hybrid 26/26).
  The single FTS miss (`sem-01`, pure paraphrase) is exactly the case vectors
  cover — the hybrid story holds on real data.
- **Citations — PASS.** Every returned snippet is word-faithful to its file;
  heading paths resolve. No hallucinated content observed at the server layer.
- **Cross-note / conflicting — PASS with correct semantics.** Conflicting
  questions surface *both* versions (current + stale), e.g. retry-count 3
  (`sync.md`) alongside 5 (`deprecated-cache.md`). Adjudication belongs to
  the agent; the server must not silently pick a winner.
- **Unanswerable — PARTIAL (known gap, see below).**
- **MCP stdio — PASS** (`eval/mcp-smoke.ps1`, real JSON-RPC client, first
  end-to-end test of the MCP layer): initialize, 13 tools listed, live
  `search` + `status` calls succeed.
- **Offline — PASS.** `HF_HUB_OFFLINE=1`: FTS + vector search work from cache
  (after the one-time model fetch). No query-time network needed.
- **M2 recovery (re-verified this pass):** delete→tombstone→restore roundtrip
  preserves UUID; stale CAS rejected after external edit; `validate` clean.

## Fixes made during this pass

1. **FTS stopword filtering** (`sanitize_fts_query`): `what/is/the/when`
   matched everywhere and drowned discriminative terms. Single-term queries
   (identifiers, codes) are never filtered. Unanswerable FTS went 4×5 hits → 2×0 hits.
2. **Hybrid result bound** (`hybrid_search` truncates to `limit`): RRF fusion
   previously returned up to 2×limit rows — a §10 bounded-results violation.
3. **`--mode fts|vector|hybrid`** on `brain search` for honest §14 comparison.

## Known gaps (do not fix yet — M4 calibration work)

1. **No "no good evidence" signal.** Vector search always returns k neighbors;
   hybrid top scores for unanswerable queries (~0.016 RRF) overlap weak-but-real
   matches. Options: score-floor calibration on a larger corpus, or agent-side
   rule ("scores below X / empty FTS ⇒ say not found"). Needs more data first.
2. **Weak FTS hits on 2/4 unanswerable questions**: Porter stemming
   (`officer`→`office`, score 3.03) and a common-word match (`days`, 2.90).
   Both are explainable; a score floor (gap 1) would also cover these.
3. **Per-invocation model load** (~350 ms of every vector/hybrid call) is the
   measured motivation for the M5 persistent localhost service.
4. **Coverage:** single-machine (Windows) testing only; Linux/macOS rely on the
   CI matrix. No reranking/Tantivy work — correctly deferred, no evidence yet.
