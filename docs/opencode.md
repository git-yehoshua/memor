# OpenCode wiring (Phase 2, single-server)

Connects OpenCode (harness) to memor (knowledge layer) per §10 of the
design doc: a Notes agent with full note tools but no shell/edit access,
and a Coding agent that can read notes but can never mutate the vault.

Verified against OpenCode V1 (`opencode-ai` 1.19.x, `~/.config/opencode`).
V2 (`opencode2`) uses `action/resource/effect` permission rules instead —
see the OpenCode docs if you upgrade.

## 1. Register the MCP server (global, stdio)

`memor mcp` speaks MCP over stdio; OpenCode spawns it per session.
One entry, `memor` (full), serves all agents. The build agent is kept
from mutating notes by the 8-mutator deny list in its frontmatter (§3),
not by a second server. In `~/.config/opencode/opencode.jsonc`
(V1 `mcp.<name>` shape):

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
    }
  }
}
```

Verify: `opencode mcp list` → `✓ memor` connected (and no `memor-ro`;
2 servers with Roblox_Studio). No `FASTEMBED_CACHE_DIR` is needed on the
entry — the model cache defaults to a stable per-user folder
(`%USERPROFILE%\.cache\fastembed`); the var remains as an explicit
override (existing entries keep it).
Binary is built with `--features embed` for hybrid search; the stdio
server loads the model per call (~350 ms warm; first call after a
rebuild warms the model and can exceed OpenCode's MCP timeout — retry).
Point OpenCode at `memor serve` over Streamable HTTP instead if you want
the warm model path — not yet wired here since the local OpenCode is V1.

## 1b. Per-project vaults: reuse the name `memor`

A project that needs its own vault adds a project-level `opencode.json(c)`
in the project root with an MCP entry named exactly `memor` pointing at the
project vault. Verified (`opencode debug config`, `opencode mcp list` from
the project dir): project config MERGES with the global config but
**replaces** the `memor` entry per key — project sessions see only the
project vault, never the global Notes vault.

Why the same name matters: tool names are `<server>_<tool>` with hyphens
kept (`proj-a-memor` would expose `proj-a-memor_search`, …). Keeping the
name `memor` keeps every tool name identical (`memor_search`,
`memor_create_note`, …), so the build agent's 8-mutator deny list in §3
applies unchanged. A differently-named project server needs its own 8
deny entries — the V1 `tools` map has **no wildcard**, so the global
denies do not cover it (allow-by-default would leave that vault's
mutators open to the build agent).

## 1c. Read-only mode (kept in code, not wired)

`memor mcp --read-only` (and `memor serve --read-only`) still exists for
a future client that must never write note content. In read-only mode the
server lists 14 tools: the 8 note-mutators
(`create/update/move/delete/restore/supersede_note/accept_link/reject_link`)
are hidden from `tools/list` (and `get_tool` returns `None`) and direct
`tools/call` fails with a structured JSON-RPC `-32602` error
(`tool '<name>' is disabled in read-only mode`). Derived-index sync
(`scan_vault`, `intake_vault`, `checkpoint`) stays available, so an adopted
project vault can still be processed, verified, and checkpointed through the
sanctioned structured checkpoint API (CAS on updates).
No OpenCode entry uses it in the global setup today, but project vaults
such as Bandai PATS pin `--read-only` in their project config; the single
`memor` server above is full, and the build agent's 8-mutator deny list (§3)
is the guard.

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
---

You are the Notes agent ... (system prompt with MCP-only rules,
citation requirements, conflict surfacing).
```

No `memor_*` or `memor-ro_*` denies: the Notes agent gets the full tool
set through the single `memor` server. Verified via
`opencode debug agent notes`: no `memor_*`/`memor-ro_*` entries, no
shell/edit/write/web.

## 3. Coding-agent guardrail (`~/.config/opencode/agents/build.md`)

The build agent uses the same single `memor` server but must never
mutate notes. The V1 `tools` map has **no wildcard**
(`memor_*: false` is not expanded), so the 8 mutators are denied
individually — allow-by-default means any future mutating `memor_*`
tool must be added to this list. Readers stay allowed. Verified live:
a build session calls `memor_search` successfully and a delete request
is refused by the harness guard.

```md
---
tools:
  memor_create_note: false
  memor_update_note: false
  memor_move_note: false
  memor_delete_note: false
  memor_restore_note: false
  memor_supersede_note: false
  memor_accept_link: false
  memor_reject_link: false
---
```

`opencode debug agent build` shows exactly these 8 denies as individual
`permission: memor_* / action: deny` entries; `tools` itself lists only
builtins (MCP tools resolve at runtime, confirmed via a live build
session instead). These denies cover every server named `memor` —
including a same-name project override (§1b). A project server with any
other name needs its own 8 deny lines or its mutators stay allowed.

## 4. Dogfood loop

1. Drop real `.md` notes anywhere under the vault, `memor scan` (+ `memor embed`).
2. Ask the Notes agent (via a parent session) to summarize / find things.
3. Mutations only through MCP tools — verify with `memor audit`.
4. This real corpus becomes the M4 evaluation set (§14) once it grows.

## 5. Agent guidance (in the tools, not the server)

The `search`, `create_note`, and `update_note` tool descriptions carry
the usage guidance (when to call, how to cite, the "not found in the
indexed docs" decline). The MCP server `instructions` field is
intentionally unset: a prototype that set it verified OpenCode 1.19.x
does not surface it to the model, so only the descriptions do work.
`memor instructions` prints the same guidance as a paste-ready block
for repos whose `AGENTS.md` cannot be edited — save it to a local
instructions file and point the agent setup at that file.

## Gotchas found while wiring

- `opencode mcp add -- <cmd>` printed help in this version — hand-edit
  `opencode.jsonc` instead (V1 `mcp.<name>` shape, not `mcp.servers`).
- Agent `permissions`/`permission` keys are rejected or ignored here;
  the frontmatter `tools` map is the working mechanism.
- `opencode run --agent notes` falls back to `build` (notes is
  subagent-only) — invoke the Notes agent from a parent session instead.
- Each `opencode run --dir` spawns a fresh `memor mcp`; per-call model
  load applies (~350 ms on hybrid queries).
