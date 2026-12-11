# Graph Layer — Step 1 Audit

- **Date:** 2026-12-11
- **Scope:** Measure explicit-link and edge potential across the available vaults, per `graph-layer-design-decisions.md` §10 step 1.
- **Nature:** Audit only. No notes, vault files, DB schema, or code were changed. One file added: this report.
- **Method:** read-only SQLite (`sqlite3` mode=ro via Python 3.13) against each vault's `.memor/memor.db`, raw Markdown text parsing, and `memor doctor` where the schema is current. Link resolution mirrors `graph::resolve_dest` (exact path, then strip the source-directory prefix). No `rebuild` was run.

## Vaults found

| Vault | Path | Schema | Status |
|---|---|---|---|
| Main notes | `C:\Users\Admin\Documents\Notes` | 2 | Audited |
| Roblox game | `C:\Users\Admin\Documents\BOPLUX\knowledge` | **1 (older)** | Audited read-only via SQL only |
| Eval fixture | `...\memor\eval\vault` | 2 | Audited |

`memor doctor`: main `ok:true` (duplicate-title warnings only); eval `ok:true`. The Roblox vault was **not** opened with the current binary because its schema is v1 and opening may migrate it; that would violate the no-schema-change rule. All Roblox numbers come from read-only SQL.

## Measurements

| # | Measurement | Main notes | Roblox game | Eval fixture |
|---|---|---|---|---|
| 1 | Notes / chunks | 77 live (78 rows, 1 deleted) / 1,768 live chunks (1,769 total) | 7 / 22 | 29 / 49 |
| 2 | Explicit links: DB rows / unique resolved src→tgt pairs / raw syntax split | 26 rows / 25 pairs / 13 `[[wiki]]` (13 `.md`) + 18 `[md]` (17 `.md`) | 0 / 0 / 0 + 0 | 13 rows / 13 pairs / 0 `[[wiki]]` + 13 `[md]` (13 `.md`) |
| 3 | Unresolved targets → ghost nodes | 1 (`notes/other.md`) | 0 | 0 |
| 4 | Orphan notes (no inbound and no outbound explicit link), share | 63 / 77 = **81.8%** | 7 / 7 = **100%** | 13 / 29 = **44.8%** |
| 5 | Notes with tags / aliases; most common tags | 1 note tagged (2 tags: `memor`, `start-here`); 1 note with 1 alias | 0 / 0; no tags | 1 note tagged (`cooking`, `weeknight`); 0 aliases |
| 6 | Title/alias unlinked mentions (heuristic) | 17 target notes, 25 mention pairs | 0 | 0 |
| 7 | Shared-tag note pairs | 0 | 0 | 0 |
| 8 | Boilerplate headings (≥3 notes) | `references` in 7 notes; 11 more headings in 4 notes each | none | none |
| 9 | Near-duplicate candidates | exact content-hash: 1 group / 2 notes; lexical 5-gram Jaccard ≥0.5: 9 pairs | 0 | 0 |
| 10 | Hidden-link recovery viable? | **No** — 25 explicit edges | **No** — 0 edges | **No** — 13 edges |

Notes on the table:
- DB link rows are deduplicated per `(src_note, dest_path)`; raw syntax counts are occurrences before dedup, so 13 wiki + 18 md (31) collapse to 26 unique rows.
- Main: 26 rows = 25 resolved + 1 unresolved. Eval: 13 rows, all resolved.
- Chunk counts are SQLite chunks joined to live notes; main has 1 extra chunk on the deleted note.

### Measurement 9 detail — near-duplicate candidates (Main)
Exact content-hash duplicate: 1 group / 2 notes. Lexical near-duplicates (5-gram Jaccard ≥ 0.5), which are almost entirely duplicate imports:

| Jaccard | A | B |
|---|---|---|
| 1.00 | `notes/Open_Questions_Resolutions_v1 (1).md` | `notes/Open_Questions_Resolutions_v1.md` |
| 0.87 | `notes/demand-plan-build-spec (2).md` | `notes/demand-plan-build-spec (3).md` |
| 0.74 | `notes/START_PROMPT (1).md` | `notes/START_PROMPT.md` |
| 0.66 | `notes/production_workflow_reference (1).md` | `notes/production_workflow_reference.md` |
| 0.64 | `notes/demand-plan-build-spec (1).md` | `notes/demand-plan-build-spec (2).md` |
| 0.62 | `notes/ARCHITECTURE (1).md` | `notes/ARCHITECTURE.md` |
| 0.60 | `notes/demand-plan-build-spec (1).md` | `notes/demand-plan-build-spec.md` |
| 0.58 | `notes/demand-plan-build-spec (1).md` | `notes/demand-plan-build-spec (3).md` |
| 0.52 | `notes/demand-plan-build-spec (2).md` | `notes/demand-plan-build-spec.md` |

Existing embeddings (`BAAI/bge-small-en-v1.5`, all vaults) could not be queried read-only because the `sqlite-vec` virtual table requires extension access that plain SQLite does not have. The table above is a **cheap lexical proxy**, not the semantic kNN the plan calls for.

## Findings by layer

### Explicit
- The graph is sparse because the notes are sparse, **not** because the UI fails to draw edges. The main vault has 25 resolved explicit edges across 77 notes (0.32 edges/note) and **81.8% orphans**. The Roblox vault has zero links; the eval fixture has 13, all markdown-style.
- Ghost-node support has almost nothing to exercise: only **one** unresolved target exists (`notes/other.md`).
- **Latent parser limitation:** `normalize_link_target` only accepts targets ending in `.md` (`src/markdown.rs:388-390`). No current links are affected (all wiki links in these vaults end in `.md`), but Obsidian-style `[[Note Title]]` wiki links would be silently ignored. This is an explicit-layer recall risk for future note-writing, not a current-vault defect.
- Duplicate imports (`(1)`, `(2)`, `(3)` copies) exist in the main vault and inflate similarity; doctor also warns about duplicate titles.

### Lexical
- **Shared tags are effectively unusable as a source:** 1 tagged note in main, 1 in eval, 0 in Roblox → 0 shared-tag pairs. Tags will not seed lexical edges in these vaults.
- **Title/alias mentions are the only meaningful lexical signal here.** In main, 17 target notes are mentioned unlinked, forming 25 unlinked mention pairs — roughly doubling connectivity versus the 25 explicit edges. Eval and Roblox yield none.
- Aliases are nearly absent (1 in main, 0 elsewhere), so alias matching adds little today.
- Heuristic and its false-positive risk: case-insensitive, word-boundary match of each note's title/alias (length ≥ 8 chars) inside other notes' text, excluding pairs already resolved as explicit links. Short/common titles are excluded, but repeated headings and boilerplate prose can still create false matches; treat these as candidates, not confirmed edges.

### Semantic
- Embeddings exist for all vaults, so the semantic layer is the most likely source of additional connectivity — but it is **unmeasured here** because the vectors were not queryable read-only (see above).
- The 9 lexical near-duplicate pairs (mostly duplicated imports) indicate the "overlap" edge type from the design (§5) is needed before similarity tuning, or these notes should be deduped first; otherwise near-duplicates will dominate semantic neighbours.
- Hidden-link recovery cannot carry the evaluation: with 25/13/0 explicit edges there are too few links to hide and measure recall. The **hand-labelled pair set (§9) must be the primary gate.**

## Recommendation

**Proceed to Step 2 (explicit + lexical edges + ghost nodes) as designed, with three adjustments:**

1. **Do not size the evaluation on hidden-link recovery.** With 25, 13, and 0 explicit edges, hiding a fraction leaves too few held-out links to be a stable signal. Build the labelled pair set (Step 3) as the gate, and use lexical mentions as free pseudo-labels as the plan already allows.
2. **Decide the wiki-link resolution rule before Step 2.** Either accept and document the `.md`-only rule, or resolve `[[Title]]` via title/alias. The latter meaningfully raises explicit recall for human-written notes but changes parser behavior and should be an explicit decision.
3. **Handle duplicate imports first.** The near-duplicate pairs and duplicate-title warnings mean the semantic layer needs the "overlap" edge type (or a dedupe pass) before its thresholds are trustworthy.

Minor:
- Ghost nodes: implement, but expect one node in the current main vault and none elsewhere; do not judge the feature by these vaults.
- The Roblox vault (7 notes, schema v1, 0 links) contributes nothing yet. Either migrate it deliberately in a later step or exclude it from graph work for now.

**Assumed hidden-link threshold and why:** hidden-link recovery becomes usable at roughly **~100 resolved explicit edges** (about 1.3 per note at current sizes) and at least **5-10 held-out links per fold** so recall@k is not noise. All three vaults are far below this (25 / 13 / 0).

## Open questions for the owner

1. **Wiki-link resolution:** keep `.md`-only targets, or resolve `[[Note Title]]` through title/alias? This is the single biggest lever on explicit recall.
2. **Duplicate imports:** dedupe/merge the `(1)`/`(2)`/`(3)` notes and duplicate-title pairs before semantic work, or represent them only as "overlap" edges?
3. **Roblox vault scope:** migrate its v1 schema and include it, or leave it out of the graph layer for now?
4. **Labelled set size:** is a ~30-pair hand-labelled set enough to gate semantic vs lexical at these vault sizes, or do we need more?
5. **Tags:** since tags are essentially unused, should the lexical layer rely on title/alias mentions only (dropping shared tags from the initial implementation)?
6. **Ghost nodes:** build the UI/data path now for the one unresolved target, or defer until real vaults produce more unresolved links?

## Method limitations

- Link-type split (`[[wiki]]` vs `[md]`) is raw-occurrence based, not resolved; DB counts are the deduplicated truth.
- Mention measurement (#6) and boilerplate (#8) are heuristics as described; counts are evidence of potential, not confirmed edges.
- Near-duplicates (#9) use exact content hashes plus a 5-gram Jaccard proxy, **not** the stored embeddings.
- The Roblox vault's v1 schema was read via SQL only; `doctor` was not run there to avoid an implicit migration.
