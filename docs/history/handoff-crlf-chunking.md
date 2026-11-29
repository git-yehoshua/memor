# Handoff: CRLF chunking fix, cap-cost battery case, tool-description pass

No commits, tags, or version bump. All probes ran in `$env:TEMP` throwaways
or the repo's own eval harnesses. `Documents\Notes` was only byte-counted
(read-only); `memor\docs` untouched. Fixtures and tests are synthetic only.

## 1. Phase 1 findings

### Condition 1: the two reassembly sites

- `store.rs:687` (`read_section`): joins that section's chunk texts with
  `"\n\n"` into the MCP/CLI response string. **Display-only** — never
  written to disk, never hashed. No round-trip test needed; stated here.
- `store.rs:1393` (`reconstruct_from_chunks`): joins **all** chunk texts of
  a note with `'\n'`, and the result **is written to disk and re-hashed**
  (`restore_note` → `write_note_bytes` + `apply_new_revision`), but only on
  the trash-missing fallback path (normal restore renames the parked trash
  file byte-for-byte). Per the condition a test was added: a single-chunk
  CRLF note (`# T\r\n\r\nBody here.`, no trailing newline so the trimmed
  chunk equals the file bytes) round-trips **byte-identical** through
  delete → trash-file removal → restore-from-chunks
  (`crlf_note_round_trips_through_chunk_reassembly`, passes).

### Chunker audit (every `\n` dependency)

| Location | CRLF effect |
|---|---|
| Line-start table (`b == b'\n'`) | OK — `\n` still delimits; search citations on CRLF report valid lines |
| pulldown-cmark heading parse | OK — titles/headings parse (`Meadow`, `FM Title`) |
| `body.trim()` | OK — strips `\r` too |
| **`body.split("\n\n")`** | **BROKEN — `\r\n\r\n` never matches; whole section → 1 chunk** |
| Rejoin `"\n\n"`, fence check, front-matter `lines()` | OK / latent / OK |
| Mixed endings | split only at LF breaks (4 of 7 separators worked in probe) |

Reproduction (same 1619-byte text, 8 paragraphs): LF → 2 chunks
(1021 + 595); CRLF → 1 chunk (1634, whole section). FTS still finds CRLF
content; damage is coarse chunks, not misses. Chunk offsets are
section-level everywhere (kept that way — see §2).

### Offsets, hashes, re-chunk

- `start/end_byte` (BOM-rebased once) and `start/end_line` untouched by the
  fix; chunk `text` keeps original endings (verbatim snippets); hashes stay
  over raw file bytes. Per-chunk precision deliberately **not** added —
  logged as an M4 candidate (§6).
- No chunker version stored anywhere (`meta`: `schema_version`,
  `embedding_model/dims` only); byte-identical files skip re-chunking on
  `scan`. Smallest mechanism, as recommended: **document `memor rebuild`
  in USAGE — no code change, no schema change.** `doctor` has a "run
  rebuild" precedent (`fts-drift`) but no marker to key a new warning off.
- Demo of the consequence, found during verification: the battery runner's
  `scan` after the fix reported "0 changed notes" — the new chunking only
  took effect after `rebuild` (26 notes, 263 → 264 chunks).

### Tool descriptions (before)

- MCP `search` (live `tools/list` captured): "Hybrid keyword + semantic
  search over the vault with exact citations. Read-only." `per_note`:
  "Max chunks per note in the returned hits (default 2, 0 = unlimited).
  Surplus chunks fold into `more_in_note` on that note's hit."
- CLI `search --help`: same per-note content with `--per-note 0`.
- Gaps: tool text never mentioned the cap; `more_in_note` never "at
  least"; `also_in` nowhere. Fixed with the condition-5 wording (§3).

### Real-vault exposure (read-only)

`Documents\Notes`, `.md` excluding `.memor`, byte-scanned for `0D 0A`:
**total 71, containing CRLF 6** (~8%). Bounded blast radius; 6 files
re-chunk on rebuild.

## 2. Designs (as implemented)

**Chunker** (`markdown.rs::chunk_note` + `normalize_line_breaks`): scratch
copy `N = body.replace("\r\n", "\n")` with an N→original index map (end
sentinel; only ASCII `0x0D` ever removed, so UTF-8 validity is preserved
by construction); the *existing* split/bucket loop runs verbatim on N
(lengths included, so CRLF buckets group exactly like the LF control);
chunk text is sliced from the **original** body via the map. LF input has
no `\r` → fast path, N == body, identity map → structurally identical
output. Mixed endings split at every blank line; lone `\r` untouched.

**Battery**: `quarry.md` committed (rare term, 3 sections A tf-6 / B
tf-2 / C tf-1 + `depth 40 meters`); `crlf-01`/`crlf-02` runner-generated
(explicit bytes, git-ignored); runner gains per-question `per_note` +
`per_note_variants` (`@pN` rows) + `snippet_contains`. Baseline appended
(39 → 51 rows, existing untouched) **before** the chunker change.

## 3. Battery baseline vs after

| Case | Baseline | After | Verdict |
|---|---|---|---|
| crlf-01 chunk count | 1 (whole section) | 2 (1031 + 599), control 2 (1021 + 595) — same count, text equal modulo `\r` | fixed; crlf-01/crlf-02 rankings now identical |
| crlf-02 | 2 chunks | 2 chunks, unchanged | control stable |
| capcost-01@p2 fts | `more_on_expected=1`, answer (`40 meters`) hidden | identical | cost documented, escape hatch works |
| capcost-01@p0 fts | answer surfaced | identical | escape hatch works |
| capcost vector/hybrid | answer visible even capped (vector ranks C higher) | identical | recorded; gate is on fts |
| all 39 prior rows | pass | pass | WORSE: none (51/51 compared) |
| count-10 | 10/10 | 10/10 | over-fetch intact |

Unit tests (new, all pass): LF hand-computed golden (`["# T\n\naaa",
"bbbb\n\ncc"]` at max 10 — any LF behavior change breaks it); LF/CRLF
same boundaries + same text modulo endings + no bare `\n` in CRLF chunks
(condition 2 assert inside); CRLF offsets slice original bytes; CRLF+BOM
rebase; mixed endings; lone-`\r` pinned untouched; CRLF
delete/restore round-trip (§1).

## 4. Commands run with results

- `cargo fmt --check` clean; `cargo clippy --locked --all-targets -- -D
  warnings` clean (default + `--features embed`).
- `cargo test --locked` 59 passed; `--features embed` 61 passed.
- `eval/mcp-smoke.ps1` green (incl. new `tools/list search mentions
  per_note` assert); `eval/http-smoke.ps1` green; `eval/adoption-smoke.ps1`
  green (12 checks).
- `eval/run.ps1 -Vault eval/vault`: hybrid 34/34 answerable (fixture notes
  unchanged; `eval/results.json` reverted afterwards).
- Adversarial: baseline 51 rows frozen pre-fix; `rebuild` required to apply
  new chunking (scan alone: 0 changed); post-rebuild 264 chunks, re-embed,
  §3 table. `eval/results.json` regenerated by verification runs
  (untracked `eval/adversarial/` dir holds both files).
- Throwaway CRLF copy of the fixture vault: LF copy 29 notes/49 chunks,
  CRLF copy 29 notes/49 chunks, **per-note diffs NONE**; `doctor` clean
  after embed on the CRLF copy.

## 5. Exact commands for me (NOT run — print-only)

Stop the running instance, reinstall, then re-chunk **each** vault
(rebuild invalidates vectors via new chunk IDs, so `embed` must follow):

```powershell
Get-Process -Name "memor" -ErrorAction SilentlyContinue | Stop-Process
cargo install --path . --features embed --locked
& "$env:USERPROFILE\.cargo\bin\memor.exe" --version
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" rebuild
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" embed
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Notes" doctor
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" rebuild
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" embed
& "$env:USERPROFILE\.cargo\bin\memor.exe" --vault "C:\Users\Admin\Documents\Projects\Personal Projects\memor\docs" doctor
```

Expected: only the 6 CRLF notes (Notes vault) change chunk counts;
everything else re-chunks identically (LF golden). `doctor` clean.

## 6. Noticed but not touched

- **Per-chunk citation precision (M4 candidate):** chunk offsets are still
  section-level (whole-section lines/bytes on every hit). The fix keeps
  them valid but coarse; finer citations need per-paragraph offset
  tracking.
- **`rebuild` orphans vector rows:** post-rebuild the adversarial vault
  showed `vectors: 527` for 264 chunks (pre-rebuild rows keyed by dead
  chunk IDs; harmless — vector search joins live chunks, and `embed`
  re-fills). A `VACUUM`/purge of dead vec rows belongs to a future
  maintenance pass, not this task.
- `read_section` joins chunk texts for display (§1) — no change needed.
- New MCP/CLI search wording (condition 5, verbatim): "Hybrid keyword +
  semantic search with exact citations. Read-only. Results are capped per
  note (default 2); more_in_note means at least that many more matching
  chunks exist in that note, so re-query with per_note 0 to see them.
  also_in lists other files with identical text." Mirrored in CLI
  `--per-note` help (flag spelling `--per-note 0`).
