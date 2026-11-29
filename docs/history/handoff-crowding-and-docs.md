# Handoff: FTS-miss audit, adversarial battery, crowding fixes, docs reorg

No commits, tags, or version bump. All probes ran in `$env:TEMP` throwaways
or the repo's own eval harnesses. Real-project repos and `Documents\Notes`
were never touched.

## 1. Phase 1 findings

### Problem A verdict: not a bug — dropped, no FTS fix

Query path (`src/store.rs`): FTS table `tokenize='porter'`; `sanitize_fts_query`
splits on whitespace (max 20 terms, strips `"`), keeps a single term verbatim
as `"term"`, otherwise drops 1-char + 52 stopwords and ORs quoted phrases.
No AND anywhere; quoting neutralizes FTS5 operators.

Synthetic probes (temp vaults, pre-fix binary):

- Clean room (25-line pointer with one CamelCase token + 5 big files with
  related words): single-token, lowercase, and NL queries all rank the
  pointer 1st (score 2.87, `<mark>` on the token). Tokenizer is fine.
- Crowded room (pointer 1 occurrence vs 8 files x 90 occurrences): all 9
  match, all scores 0.0, pointer ranks 9/9. BM25 IDF collapses when every
  doc shares the term; tf then favors the multi-occurrence files.
- Separator sweep (`reconcile_index`, `E_CONN_RESET`, `rrf_fuse`,
  `brain.vault`, `MAX_CHUNK_CHARS`): all rank 1 in isolation. No
  underscore/hyphen/dot blind spot (quoted phrase tokenizes like text).

The round-2 miss (exact token in a short pointer file absent@50 while a
46 KB principle doc ranked 2/8) reproduces as ranking/crowding, not
tokenization. Per the approved decision the battery carries a
crowded-identifier case with healthy IDF (see §3) and the miss is recorded
as a ranking finding: the pointer surfaces at rank 3 of 10 under FTS —
below the two 3-occurrence principle notes, above the log tail. The cap
does not (and is not claimed to) change single-hit rank.

### Retrieval assembly (insertion points used)

`main.rs run_search` and `mcp.rs hybrid_search` both funnel through
`retrieval::hybrid_search` / `hybrid_search_with_vector` (non-embed =
`fts_search` directly); the CLI vector branch calls
`store.vector_search_hits` directly. Shaping was inserted at exactly three
returns: end of `hybrid_search` (both cfgs), end of
`hybrid_search_with_vector`, and the CLI vector branch (new
`retrieval::shape_results`). `rrf_fuse` sort gained a path tiebreak
(HashMap order was nondeterministic on score ties).

### Docs audit (condensed; full table was in the Phase 1 report)

- Tracked grep `git grep -n -i -E "BANDAI|PATS|bnpi" -- .` : zero hits.
  Only the untracked `docs/audit-pats-real-project.md` held real-project
  names — the reason it moved to `docs/private/` first.
- Git history: no real-project audit is committed (`git log --all --
  "*audit*"` shows only the `audit` CLI/table feature commits). No rewrite
  needed or done.
- Links: the only `[..](..)` relative link in `docs/*.md` is illustrative
  (`` `[link](other.md)` `` in STATUS). All root-README, DEVELOPMENT, ci,
  STATUS, and new docs/README cross-references resolve (checked by script,
  22/22 OK). Handoffs moved to `history/` frozen; nothing links to them.
- `docs/.memor` did not exist; `.gitignore` lacked `docs/private/` and
  `docs/.memor/`.

### Battery proposal (approved as run)

13 questions: crowded-identifier, mirror pair, giant flood, 2 title
collisions, same-name revision, hybrid-leg (observe D), count-10 (condition
2 assert), 5 unanswerable (observe E). Cap default N = 2
(`MAX_HITS_PER_NOTE`), `--per-note` / `per_note`, 0 = unlimited.

## 2. Docs moves (old -> new)

| Old | New |
|---|---|
| `docs/handoff-*.md` (5 tracked, 3 untracked) | `docs/history/handoff-*.md` |
| `docs/README.old.md`, `docs/README.prev.md` | `docs/history/` (same names) |
| `docs/audit-existing-project-readiness.md` (untracked, synthetic) | `docs/history/` (same name) |
| `docs/audit-pats-real-project.md` (untracked, real-project) | `docs/private/audit-pats-real-project.md` |
| (new) | `docs/README.md` (index + destination rule) |
| (new) | `docs/.memorignore` (`history/`, `private/`, `STATUS.md` + why) |
| (new) | `docs/findings/pats-lessons.md` (sanitized, fresh numbers) |
| (new) | `docs/history/handoff-crowding-and-docs.md` (this file) |

`.gitignore` gained `docs/private/` + `docs/.memor/` FIRST, before the
private move (verified `git check-ignore -v docs/private` ->
`.gitignore:25:docs/private/`). `docs/private/` is absent from `git
status` output. Product docs updated in place: USAGE (skipped names +
`--verbose`), DEVELOPMENT (CLI `--per-note 2` + shaping paragraph),
STATUS (collapse/cap clause), root README (YAML/JSON/`.docx` line).

## 3. Battery: baseline vs after

`eval/adversarial/`: 22 committed notes + `questions.json` + `run.ps1`
(same machinery as `eval/run.ps1` + deterministic `generated-log.md`,
seed 42, ~1400 paragraphs / ~256 chunks total, git-ignored in situ).
`baseline.json` frozen pre-fix (39 rows); `results.json` re-run post-fix.

| Case x mode | Baseline | After | Verdict |
|---|---|---|---|
| mirror-01 fts/hybrid | dupes occupy slots 1+2 (13.43 x2) | 1 hit, `also_in=["dupes/alpha.md"]` | C fixed |
| giant-01 fts top-10 | log 7/10 | log 2/10, `more_in_note=45` on log hit | B fixed |
| crowded-id-01 fts | pointer rank 3/10, log 7/10 | pointer rank 3/5, log 2/5 | composition fixed; rank is a recorded ranking finding, not a fix target |
| count-10 all modes | 10 hits / 10 notes | 10/10 preserved | over-fetch (limit x5) works |
| hybridleg-01 | FTS guide absent top-5; vector guide 2nd; hybrid guide 4th | identical | D recorded, unchanged |
| unans 1-5 | FTS 0-1 hits, vector/hybrid 4-5 confident neighbors | identical (4-5 neighbors) | E recorded, unchanged |
| title x2, samename, all others | pass | pass | no regressions (WORSE: none across 39 rows) |

`more_in_note` counts surplus seen in the candidate pool only (documented
as a lower bound, "at least N more matched"). `also_in` lists folded
paths. Both gated asserts hold: shaping never shrinks distinct-note
results.

## 4. Design decisions

- Cap default N = 2: citations use 1–2 chunks per note; top-10 then spans
  >=5 distinct notes. 1 would drop heading+body pairs; >=3 re-admits
  flooding. Override both surfaces; 0 = unlimited.
- Collapse: exact `sha256(chunk text)` only, fetched by `chunk_id` (FTS
  hits carry no chunk hash today — no schema change). Highest rank
  survives; score ties broken by path sort, deterministically, at both the
  RRF and collapse layers. No similarity, no "current twin" judgment.
- Over-fetch: `candidate_pool(limit) = limit * 5`, then collapse -> cap ->
  `take(limit)`. Pool <= 250 (limits clamp at 50).
- Shape additions are `#[serde(default)]` fields (`also_in`, `more_in_note`);
  existing keys byte-identical. MCP `search` gains optional `per_note`; CLI
  `search` gains `--per-note` (default 2). Read tools untouched.
- New unit tests (3): collapse folds byte-identical twins; cap folds
  surplus into `more_in_note` (+ 0 disables); 10 distinct matches still
  return 10.
- Small fixes: skipped line names pruned dirs (`excluded dirs 2 [.memor,
  history]`, capped at 10, also in `--verbose` paths); `embed` stderr
  progress gains `(eta 12s / 3m05s / 1h02m)`; README honest line covers
  YAML/JSON/`.docx`.
- CRLF note (found while building the battery, not fixed): `chunk_note`
  splits sections on `"\n\n"`, so CRLF files pack a whole section into one
  chunk. The battery writes its generated log with LF. Real vaults with
  CRLF notes under-chunk today — candidate for a `memor report` signal,
  not this task.

## 5. Commands run with results

- `cargo fmt --check` clean; `cargo fmt` applied once mid-task.
- `cargo clippy --locked --all-targets -- -D warnings` clean (2 fixes:
  needless borrow in test helper, `#[cfg(embed)]` on `fmt_eta`);
  also clean with `--features embed`.
- `cargo test --locked` 52 passed; `--features embed` 54 passed
  (incl. 3 new shaping tests).
- `eval/mcp-smoke.ps1` all green (13 + 8 tools, read-only blocks).
- `eval/http-smoke.ps1` all green (bind refusals, warm search 52 ms,
  Origin/token/read-only matrices).
- `eval/adoption-smoke.ps1` all green (12 checks).
- `eval/run.ps1 -Vault eval/vault`: hybrid 34/34 answerable top-5
  (6+7+5+4+4+8), citations/headings as before; fixture notes unchanged.
- `eval/adversarial/run.ps1`: baseline frozen pre-fix, re-run post-fix
  (§3 table). `eval/results.json` regenerated by verification runs, then
  reverted (`git checkout -- eval/results.json`) to keep the tree minimal.

## 6. Grep / history findings (sanitized)

- Tracked tree: zero hits for real-project names (see §1).
- History: no real-project audit committed; no rewrite performed.
- `git status` shows renames (`R docs/handoff-*.md -> docs/history/...`),
  this task's edits (`.gitignore`, root `README.md`, `docs/USAGE.md`,
  `docs/DEVELOPMENT.md`, `docs/STATUS.md`, `src/retrieval.rs`,
  `src/store.rs`, `src/main.rs`, `src/mcp.rs`, `src/exclude.rs`),
  this task's new files (`docs/README.md`, `docs/.memorignore`,
  `docs/findings/`, `docs/history/handoff-crowding-and-docs.md`,
  `eval/adversarial/`), on top of pre-existing working-tree state from
  the adoption task (`M src/lib.rs, src/markdown.rs, src/watch.rs,
  docs/opencode.md, eval/mcp-smoke.ps1`; `?? src/exclude.rs,
  eval/adoption-smoke.ps1`). Nothing committed per instructions.

## 7. Indexing `memor\docs` (exact commands, NOT run)

`init` on the real docs was deliberately not run. From the repo root,
with the installed binary:

```powershell
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" init
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" embed
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" doctor
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" list --limit 100
```

Expected (verified on a throwaway copy at `$env:TEMP\memor-docs-check`):
`init` -> 8 notes, 59 chunks, `excluded dirs 2 [.memor, history]`;
`embed` 59 vectors; `doctor` ok; `list` shows only `ARCHITECTURE.md`,
`DEVELOPMENT.md`, `README.md`, `USAGE.md`, `ci.md`,
`findings/pats-lessons.md`, `opencode.md`, `vault-protection.md`
(no `history/`, no `private/`, no `STATUS.md`). Probe answers verified
in source on that copy: "how do I upgrade the binary" -> `USAGE.md`
(Upgrade exact steps); "how is the model cache configured" ->
`opencode.md` (MCP `FASTEMBED_CACHE_DIR`), also `ci.md`/`USAGE.md`;
"what does read-only mode hide" -> `opencode.md` (§1b, 5 mutating tools).
