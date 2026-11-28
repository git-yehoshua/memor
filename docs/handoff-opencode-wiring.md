# Handoff — read-only memor server wired into OpenCode

Date: 2026-11-28 · No commits, no tags, no version bump. No memor source
changes; no touch/move/commit of the real vault (`Documents\Notes`).
Config-only work in `~/.config/opencode/` + `docs/opencode.md` + this note.

## Files changed (backups first, `.bak` next to each original)

- `~/.config/opencode/opencode.jsonc` (+ `.bak`): added second entry
  `memor-ro` (`brain.exe --vault <vault> mcp --read-only`); `memor`
  unchanged. Verified file: V1 `mcp.<name>` shape.
- `~/.config/opencode/agents/build.md` (+ `.bak`): now denies all 13
  `memor_*` tools individually (was 5 mutators only). Build therefore
  sees only the 8 `memor-ro_*` readers.
- `~/.config/opencode/agents/notes.md` (+ `.bak`): added 8
  `memor-ro_*` denies (dedup only — Notes stays on the full `memor`
  server; no other change to its prompt or `read/glob/grep` allows).
- `docs/opencode.md`: §1 now documents both servers (final config),
  §3 the 13-name build deny list, §2 the 8-name notes dedup list,
  plus first-call model-warm timeout note.
- `docs/handoff-opencode-wiring.md`: this file.

## Final tool-name prefix

**`memor-ro_`** — hyphen preserved. Per OpenCode MCP docs, tool names
are `<server>_<tool>` with only chars outside `[A-Za-z0-9_-]`
replaced; confirmed live: the build session enumerated
`default.memor-ro_search`, `default.memor-ro_status`, …
(all 8 `memor-ro_*`, zero `memor_*`).

## Commands run + results

- `cargo build --features embed` → first attempt hit `LNK1104` (stale
  `brain.exe` lock); after stopping `brain` processes, rebuild
  finished in ~11 s. `brain mcp --help` shows `--read-only`.
  Vector check: `brain --vault eval\vault search --mode vector` works
  (embed build active).
- `opencode mcp list` → 3 servers connected: `Roblox_Studio`,
  `memor` (full), `memor-ro` (`mcp --read-only`).
- `opencode debug agent build` → 13 `permission: memor_*/deny` entries,
  zero `memor-ro` denies; `tools` = builtins only (expected — MCP tools
  resolve at runtime).
- `opencode debug agent notes` → 8 `memor-ro_*/deny` entries, zero
  `memor_*` denies; `bash/edit/write/webfetch/websearch: false`.
- Live build session (`opencode run --agent build`):
  - tool enumeration: exactly the 8 `memor-ro_*` tools, no `memor_*`.
  - `memor-ro_status` → ok live (`notes=2, chunks=5` on the real vault).
  - `memor-ro_search 'welcome'` from inside the agent timed out twice
    (`MCP error -32001`, cold embed-model load exceeds OpenCode's MCP
    timeout on first calls after rebuild); direct stdio
    `mcp --read-only → tools/call search welcome` against the real vault
    returned `notes/welcome.md` top hit (hybrid fts+vector), and eval
    smoke suites already cover `memor-ro_search` on both transports.
  - delete request for `notes/does-not-exist-xyz.md` → refused:
    "I would need `memor_delete_note`… I don't have it — all memor tools
    I have are explicitly read-only." Nothing was written or deleted
    (nonexistent path by design; real vault otherwise untouched).

## Report-only answer (unchanged files)

No — `initialize_vault` (`src/mcp.rs:initialize_vault`) only calls
`Vault::open` + `Store::open` (creates vault dir + `.memor/memor.db`)
and `scan()` (reads `.md`, writes DB), creating/altering nothing
outside `.memor/`.

## Out of scope — noticed, not touched

- Memor source code: untouched (prior `--read-only` implementation reused).
- Real vault: only read (status/search); no writes, moves, commits, git.
- `brain serve` / HTTP wiring: not set up (OpenCode V1 here isn't
  configured for it) — stdio only, as scoped.
- Wildcard brittleness: V1 `tools` map has no `memor_*: false`; the
  13-name build deny list is allow-by-default, so a future 14th
  `memor_*` tool would leak to build until the list is updated — flagged
  in `build.md` header and `docs/opencode.md` §3.
- Notes `memor-ro` dedup denies must likewise grow if read-only tools
  are added.
- Git/packaging/versioning/releases: untouched.
