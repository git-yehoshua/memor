# Handoff: memor reinstall (adoption fixes) — verify-only

No source edits. No commits, tags, or version bump.

## Binary pre/post (`C:\Users\Admin\.cargo\bin\memor.exe`)

| | Pre | Post |
|---|---|---|
| Size | 40782336 | 41006592 (+224256) |
| LastWrite | 2026-11-29 10:02:21 AM | 2026-11-29 3:28:23 PM |
| `--version` | memor 0.1.0 | memor 0.1.0 (unchanged, expected) |
| `scan --help` | no `--exclude` (only `--vault`) | lists `--exclude` + `--verbose` |
| `init --help` | no `--exclude` (only `--vault`) | lists `--exclude` + `--verbose` |
| `embed --help` | `--limit <LIMIT> [default: 1000]` | `--limit <LIMIT> Maximum chunks to embed this run (default: no bound, embed all pending)` |

## Pre-check (no changes)

- Processes: no `memor.exe` running. `Get-Process memor` empty; CIM `Name='memor.exe'` empty (only `Memory
  Compression` false positive on fuzzy match). No `watch --embed`, no MCP server procs. Recorded so
  nothing needs restarting.
- `git status --short` (repo `memor/`): adoption changes present in working tree —
  `M docs/USAGE.md, src/lib.rs, src/main.rs, src/markdown.rs, src/store.rs, src/watch.rs`;
  `?? src/exclude.rs` (16206 B), `?? docs/handoff-adoption-fixes.md`,
  `?? eval/adoption-smoke.ps1`, `?? docs/audit-existing-project-readiness.md`.

## Reinstall

- Confirmed zero `memor.exe` before install (no kill needed; OpenCode itself untouched).
- From repo root:
  `& "C:\Users\Admin\.cargo\bin\cargo.exe" install --path . --features embed --locked`
- Result: exit 0, ~86 s, `Finished release profile in 1m 25s`,
  `Replaced package memor v0.1.0 (...memor) (executable memor.exe)`.
- PATH not modified; all checks used absolute `C:\Users\Admin\.cargo\bin\memor.exe`.

## Temp-vault check (`$env:TEMP\memor-reinstall-check`, deleted afterwards)

Vault: `README.md` (# Welcome), `node_modules\x\r.md`, `.github\c.md`, `note.txt`, `bom.md`
(UTF-8 BOM + `# Bom Title`).

- `init` → `vault ready at ... (3 notes, 3 chunks)` + skipped report:
  `skipped: 3 (excluded dirs 2, excluded files 0, non-markdown 1 [.txt 1], symlink 0)` — printed by default.
- `list` → `README.md` (Welcome), `bom.md` (Bom Title — BOM stripped ✓), `.github/c.md`
  (expected: `.github` stays indexed by default per `src/exclude.rs`; only `node_modules` etc. excluded).
  `node_modules\x\r.md` absent ✓.
- `embed` (single run) → `embed progress: 3/3`, `embedded: 3`, model `BAAI/bge-small-en-v1.5` — loop completes.
- `doctor` → `ok: true, notes: 3, issues: []` — clean after one embed ✓.
- Temp dir removed (`Test-Path` → False).

## OpenCode wiring (read-only)

- `opencode mcp list`: `memor` ✓ connected —
  `C:\Users\Admin\.cargo\bin\memor.exe --vault C:\Users\Admin\Documents\Notes mcp`;
  `memor-ro` ✓ connected — same path + `mcp --read-only`. Both use the installed binary.
- `opencode debug agent build`: `tools` has zero `memor_*` entries; all 13 `memor_*` denies intact
  (`initialize_vault, scan_vault, status, list_notes, read_note, read_section, search, get_backlinks,
  create_note, update_note, move_note, delete_note, restore_note`).
- Live check: MCP session run skipped (optional, needs model). Equivalent read-only proof via same
  binary: `memor --vault Notes search welcome` → hit `notes/welcome.md` ("Welcome to your vault").
  Nothing written.

## Restore + real vault (read-only: `status`/`doctor` only)

- `watch --embed` was not running pre-check → left off. Post-check CIM `Name='memor.exe'` empty.
- Real vault `C:\Users\Admin\Documents\Notes`:
  - Pre: notes 71, chunks 1714, revisions 73, deleted 1, links 15, db 7610368, doctor ok.
  - Post: notes 71, chunks 1714, revisions 73, deleted 1, links 15, doctor `ok: true, issues: []`.
  - No `.memorignore` in vault → default excludes apply; note count unchanged (71 → 71).
