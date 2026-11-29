# Handoff: reinstall memor + single `memor` MCP server

No source edits (Rust untouched). No commits, tags, or version bump.
`--read-only` flag kept in code; just not wired to OpenCode anymore.

## Binary before/after (`C:\Users\Admin\.cargo\bin\memor.exe`)

| | Before | After |
|---|---|---|
| Size | 41006592 | 41006592 (identical — tree already built; see note) |
| mtime | 2026-11-29 15:28:23 | 2026-11-29 15:28:23 (unchanged, same reason) |
| `--version` | memor 0.1.0 | memor 0.1.0 |
| `scan --help` | lists `--exclude` + `--verbose` | same (adoption fixes present throughout) |
| `embed --help` | `--limit` unbounded default | same |

Note: the previous task had already reinstalled the adoption-fixes binary,
so this run's `cargo install --path . --features embed --locked` (exit 0,
~39 s, "Replaced package memor v0.1.0") reproduced byte-identical output —
`target/release/memor.exe` kept its 15:28:23 stamp (docs-only repo changes
since don't trigger a relink). The required property — installed copy has
the fixes — holds: `--exclude` present, embed loop + skipped report verified
below.

## Config before/after

Backups (kept): `opencode.jsonc.pre-single-server.bak`,
`agents/build.md.pre-single-server.bak`,
`agents/notes.md.pre-single-server.bak` (repo `docs/opencode.md` /
`eval/mcp-smoke.ps1` originals recoverable via `git diff`; temp in-repo
`.bak` copies removed after green verification).

- `~/.config/opencode/opencode.jsonc` — before: `mcp` had `Roblox_Studio`,
  `memor` (full), `memor-ro` (`mcp --read-only`). After: `memor-ro` block
  removed; single `memor` entry (same vault path, same
  `FASTEMBED_CACHE_DIR`). Nothing else touched.
- `agents/build.md` — before: 13 `memor_*` denies (all tools). After: only
  the 5 mutators (`memor_create_note/update_note/move_note/delete_note/
  restore_note: false`); readers stay allowed. Comment updated to say new
  mutating tools must be added to the list (no wildcard in V1 map).
- `agents/notes.md` — before: 8 `memor-ro_*` denies + no shell/edit/web.
  After: the 8 lines removed; `read/glob/grep: true`,
  `bash/edit/write/webfetch/websearch: false` unchanged. Full tool set via
  the single server.
- `docs/opencode.md` (§§1, 1b, 2, 3 rewritten) — single-server setup, the
  5-mutator deny-list guard, and a note that `memor mcp --read-only`
  (and `serve --read-only`) remains in code for a future client.
- `eval/mcp-smoke.ps1` — comment added above the `13 tools listed`
  assertion: a new tool means updating `build.md`/`notes.md` denies.
  No logic change.

## Commands + results

- Pre: 3× `memor.exe` (PIDs 45196 + 186328 `... mcp`, PID 64236
  `... mcp --read-only`); **no `watch --embed`** running.
- `Stop-Process 45196,64236,186328` → CIM `Name='memor.exe'` empty.
- `cargo install --path . --features embed --locked` → exit 0, 39 s.
- Temp vault `$env:TEMP\memor-reinstall-check` (README, `node_modules\x\r.md`,
  `.github\c.md`, `note.txt`, BOM `# Bom Title` file): `init` → 3 notes /
  3 chunks + `skipped: 3 (excluded dirs 2, non-markdown 1)`; `list` shows
  README / bom (`Bom Title`, BOM stripped) / `.github/c.md`, **no
  `node_modules`**; one `embed` → `3/3`; `doctor` → `ok: true`. Dir deleted.
- `opencode mcp list` → `✓ memor` connected (installed path),
  **no `memor-ro`** (2 servers incl. Roblox_Studio).
- `opencode debug agent build` → exactly the 5 mutator denies.
- `opencode debug agent notes` → full set, zero `memor_*`/`memor-ro_*`
  entries, `bash/edit/write/webfetch/websearch` denied.
- Live: `opencode run --agent build -m opencode/big-pickle "Use the
  memor_search tool ... 'welcome' ..."` → `memor_search {limit 3}` ran,
  top hit `` `notes/welcome.md` — "Welcome to your vault" ``. Succeeds.
- `eval\mcp-smoke.ps1` (uses `target/debug` binary) → **all green, 0 FAIL**:
  13 tools, garden.md search, status counts; read-only block: 8 tools,
  5 mutators hidden, search works, `create_note` rejected with structured
  read-only error.

## Real vault (`Documents\Notes`, status/doctor only)

| | Before | After |
|---|---|---|
| notes / chunks / revisions / deleted / links | 71 / 1714 / 73 / 1 / 15 | 71 / 1714 / 73 / 1 / 15 |
| `doctor` | `ok: true` | `ok: true` |

No `.memorignore` in vault; default excludes apply; counts unchanged.

## Watch restore

`watch --embed` was **not** running before → left off (post-check CIM shows
no `memor.exe`; MCP stdio servers are opencode-spawned on demand, verified
working via `mcp list` + live run).

## Follow-ups (out of scope, not fixed)

Stale `memor-ro` mentions remain in `docs/STATUS.md` (3, §wiring),
`README.md` (1), `docs/USAGE.md` (2) — e.g. two-server shape, "8
`memor-ro_*` tools". `docs/USAGE.md` also has pre-existing working-tree
modifications from the adoption branch. Suggest a small docs pass; no
behavioral impact (verified live against the single server).
