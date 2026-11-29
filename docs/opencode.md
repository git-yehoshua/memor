# OpenCode wiring (Phase 2)

Connects OpenCode (harness) to memor (knowledge layer) per §10 of the
design doc: a Notes agent with full note tools but no shell/edit access,
and a Coding agent that can read notes but can never mutate the vault.

Verified against OpenCode V1 (`opencode-ai` 1.19.x, `~/.config/opencode`).
V2 (`opencode2`) uses `action/resource/effect` permission rules instead —
see the OpenCode docs if you upgrade.

## 1. Register the MCP servers (global, stdio)

`memor mcp` speaks MCP over stdio; OpenCode spawns it per session.
Two entries share one binary: `memor` (full) for the Notes agent and
`memor-ro` (`mcp --read-only`) for the Coding agent. In
`~/.config/opencode/opencode.jsonc` (V1 `mcp.<name>` shape):

```jsonc
{
  "mcp": {
    "memor": {
      "type": "local",
      "command": [
        "C:\\path\\to\\memor.exe",
        "--vault",
        "C:\\Users\\Admin\\Documents\\Notes",
        "mcp"
      ],
      "enabled": true
    },
    "memor-ro": {
      "type": "local",
      "command": [
        "C:\\path\\to\\memor.exe",
        "--vault",
        "C:\\Users\\Admin\\Documents\\Notes",
        "mcp",
        "--read-only"
      ],
      "enabled": true
    }
  }
}
```

Verify: `opencode mcp list` → `✓ memor` + `✓ memor-ro` connected
(3 servers with Roblox_Studio).
Binary is built with `--features embed` for hybrid search; the stdio
server loads the model per call (~350 ms warm; first call after a
rebuild warms the model and can exceed OpenCode's MCP timeout — retry).
Point OpenCode at `memor serve` over Streamable HTTP instead if you want
the warm model path — not yet wired here since the local OpenCode is V1.

## 1b. Read-only mode (server-side enforcement)

The frontmatter `tools` map in §2–§3 is a **second layer, not the only
one**. The server itself enforces read-only:

```jsonc
{ "mcp": { "memor": {
  "type": "local",
  "command": [
    "C:\\path\\to\\memor.exe", "--vault",
    "C:\\Users\\Admin\\Documents\\Notes",
    "mcp", "--read-only"
  ],
  "enabled": true
} } }
```

`memor serve --read-only` is the HTTP equivalent. In read-only mode the
server lists only the 8 non-mutating tools (`status`, `list_notes`,
`read_note`, `read_section`, `search`, `scan_vault`, `get_backlinks`,
`initialize_vault`); the 5 mutators (`create/update/move/delete/
restore_note`) are hidden from `tools/list` (and `get_tool` returns
`None`) and direct `tools/call` fails with a structured JSON-RPC
`-32602` error (`tool '<name>' is disabled in read-only mode`).
Use this for any agent that must never write (e.g. the Coding agent),
and keep the `tools: memor_*_note: false` denies as defense in depth —
a harness misconfiguration alone can no longer cause a mutation.

## 2. Notes agent (`~/.config/opencode/agents/notes.md`)

Subagent, full `memor_*` tools, no shell/edit/web. Enforcement in this
OpenCode version is the frontmatter `tools` map (verified via
`opencode debug agent <name>` — the resolved `tools` map must show the
denies):

```md
---
description: Local-notes specialist. ...
mode: subagent
tools:
  read: true
  glob: true
  grep: true
  bash: false
  edit: false
  write: false
  webfetch: false
  websearch: false
  memor-ro_initialize_vault: false
  memor-ro_scan_vault: false
  memor-ro_status: false
  memor-ro_list_notes: false
  memor-ro_read_note: false
  memor-ro_read_section: false
  memor-ro_search: false
  memor-ro_get_backlinks: false
---

You are the Notes agent ... (system prompt with MCP-only rules,
citation requirements, conflict surfacing).
```

The 8 `memor-ro_*` denies are dedup-only: the Notes agent uses the
full `memor` server, so the read-only mirror's copies are hidden to
keep one of each tool. Verified via `opencode debug agent notes`:
no `memor_*` denies, 8 `memor-ro_*` denies, no shell/edit/write/web.

## 3. Coding-agent guardrail (`~/.config/opencode/agents/build.md`)

The build agent must see **only** the read-only `memor-ro` server. The
V1 `tools` map has **no wildcard** (`memor_*: false` is not expanded),
so all 13 `memor_*` names are denied individually — allow-by-default
means any future 14th `memor_*` tool would leak to build until this
list is updated. Server-side `--read-only` remains the enforcement
point; this list is defense in depth. Verified live: the build session
enumerates exactly the 8 `memor-ro_*` tools (`default.memor-ro_search`,
etc. — final prefix is `memor-ro_` with the hyphen preserved) and no
`memor_*` tools, and refuses a delete request ("I don't have
`memor_delete_note` — all memor tools I have are explicitly read-only").

```md
---
tools:
  memor_initialize_vault: false
  memor_scan_vault: false
  memor_status: false
  memor_list_notes: false
  memor_read_note: false
  memor_read_section: false
  memor_search: false
  memor_get_backlinks: false
  memor_create_note: false
  memor_update_note: false
  memor_move_note: false
  memor_delete_note: false
  memor_restore_note: false
---
```

`opencode debug agent build` shows the 13 denies as individual
`permission: memor_* / action: deny` entries; `tools` itself lists only
builtins (MCP tools resolve at runtime, confirmed via a live build
session instead).

## 4. Dogfood loop

1. Drop real `.md` notes anywhere under the vault, `memor scan` (+ `memor embed`).
2. Ask the Notes agent (via a parent session) to summarize / find things.
3. Mutations only through MCP tools — verify with `memor audit`.
4. This real corpus becomes the M4 evaluation set (§14) once it grows.

## Gotchas found while wiring

- `opencode mcp add -- <cmd>` printed help in this version — hand-edit
  `opencode.jsonc` instead (V1 `mcp.<name>` shape, not `mcp.servers`).
- Agent `permissions`/`permission` keys are rejected or ignored here;
  the frontmatter `tools` map is the working mechanism.
- `opencode run --agent notes` falls back to `build` (notes is
  subagent-only) — invoke the Notes agent from a parent session instead.
- Each `opencode run --dir` spawns a fresh `memor mcp`; per-call model
  load applies (~350 ms on hybrid queries).
