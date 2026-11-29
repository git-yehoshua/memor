# Handoff — README quick pass + small docs fixes

Date: 2026-11-29. No commits, no tags, no version bump. All changes left
uncommitted in the working tree (on top of the still-uncommitted rename).

## Files changed

| File | Change |
|---|---|
| `README.md` | 65 → 91 lines. Prereq line (rustup link + C++ build tools); "Five steps, ending in a successful search" + define-once sentence; quickstart collapsed to short `memor` lines; keyword-only note + 2 embed commands; install tip + USAGE.md PATH link; new "Connect an agent" section; 2 accuracy rewordings; USAGE.md first in nav |
| `docs/README.prev.md` | **new** — byte-identical backup of the 65-line pre-pass README |
| `docs/USAGE.md` | 190 → 174 lines. `~66 MB` cold-load → `~40 MB` (matches README + all other live docs); verify-command block moved out, replaced with one-line link to DEVELOPMENT.md |
| `docs/DEVELOPMENT.md` | 133 → 154 lines. New "Verification checklist" section (commands only, no dates/claims) after "Test commands" |

Not touched: STATUS.md, ARCHITECTURE.md, opencode.md (no link breaks — all 6 README links + both USAGE.md links resolve), real vault, OpenCode configs, any code.

## Before/after line counts

- README.md: 65 → 91 (under the ~120 cap; opening 3 lines unchanged; no emoji)
- docs/USAGE.md: 190 → 174
- docs/DEVELOPMENT.md: 133 → 154

## Commands run + results (throwaway vaults under `%TEMP%`, repo untouched)

- Quickstart in order (`cargo build -p memor --bin memor`, then `init` / `create notes/hello.md` / `scan` / `search "pruning roses"` via `cargo run -p memor --bin memor -- --vault <tmp>`): all exit 0; final search returns the `notes/hello.md` hit (`method: fts`, keyword-only default build — matches the new README note).
- Embed note (`cargo build --features embed`, `embed` once): `embedded: 1, model: BAAI/bge-small-en-v1.5`; search still hits with `method: hybrid:fts`, `sources: ["fts","vector"]` — vector now contributes.
- `cargo install --path . --locked --root <tmp>\instroot`: exit 0, `memor.exe` 10.6 MB (release, no embed), `--version` → `memor 0.1.0`. `~/.cargo/bin` untouched (tip command valid as written).
- Link check: all 6 relative links in README.md resolve (`ARCHITECTURE`, `ci`, `DEVELOPMENT`, `opencode`, `STATUS`, `USAGE`); USAGE.md's DEVELOPMENT/dogfood-log refs resolve.
- Note: `cargo` is not on PATH in this shell — all cargo invocations used `$env:USERPROFILE\.cargo\bin\cargo.exe` (pre-existing condition, also documented in USAGE.md).

## Confirmed model size

`C:\Users\Admin\.cache\fastembed` = **64.1 MB, 11 files**: `model_optimized.onnx` **63.39 MB** + `tokenizer.json` 0.68 MB + lock/metadata files ~0. Repo `.fastembed_cache` is an identical copy. Docs say **~40 MB** = the HuggingFace transfer size; ~64 MB = on disk. All live docs now read ~40 MB consistently (`README`, `USAGE` ×2, `STATUS`, `DEVELOPMENT`, `ci`); remaining ~66 MB mentions are only in the frozen `dogfood-log.md` day-1 entry (history, left as-is).

## Noticed but not touched (out of scope)

- `target/debug\brain.exe` (stale, pre-rename) still sits next to `memor.exe`; harmless, not on PATH.
- `eval/results.json` shows modified from the prior rename verify run — left as-is (this pass ran no evals).
- README "Honest limitations" still says "No installer" while README + USAGE.md now document `cargo install` — flag for a future pass; wording change was out of scope.
- `cargo install` tip validates without `--features embed` (10.6 MB binary); meaning search needs the embed flag per the tip's own parenthetical.
