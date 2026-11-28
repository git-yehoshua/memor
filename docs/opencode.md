# OpenCode wiring (Phase 2)

Connects OpenCode (harness) to memor (knowledge layer) per §10 of the
design doc: a Notes agent with full note tools but no shell/edit access,
and a Coding agent that can read notes but can never mutate the vault.

Verified against OpenCode V1 (`opencode-ai` 1.19.x, `~/.config/opencode`).
V2 (`opencode2`) uses `action/resource/effect` permission rules instead —
see the OpenCode docs if you upgrade.

## 1. Register the MCP server (global, stdio)

`brain mcp` speaks MCP over stdio; OpenCode spawns it per session.
In `~/.config/opencode/opencode.jsonc`:

```jsonc
{
  "mcp": {
    "memor": {
      "type": "local",
      "command": [
        "C:\\path\\to\\brain.exe",
        "--vault",
        "C:\\Users\\Admin\\Documents\\Notes",
        "mcp"
      ],
      "enabled": true
    }
  }
}
```

Verify: `opencode mcp list` → `✓ memor connected`.
(Rebuild the binary with `--features embed` for hybrid search; the stdio
server loads the model per call. Point OpenCode at `brain serve` over
Streamable HTTP instead if you want the warm model path — not yet
wired here since the local OpenCode is V1.)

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

## 3. Coding-agent guardrail (`~/.config/opencode/agents/build.md`)

Override with denies only — they merge with the builtin. Verified live:
the build agent enumerates exactly the 8 non-mutation memor tools
(`status`, `list_notes`, `read_note`, `read_section`, `search`,
`scan_vault`, `get_backlinks`, `initialize_vault`) and refuses a delete
request instead of executing it.

```md
---
tools:
  memor_create_note: false
  memor_update_note: false
  memor_move_note: false
  memor_delete_note: false
  memor_restore_note: false
---
```

## 4. Dogfood loop

1. Drop real `.md` notes anywhere under the vault, `brain scan` (+ `brain embed`).
2. Ask the Notes agent (via a parent session) to summarize / find things.
3. Mutations only through MCP tools — verify with `brain audit`.
4. This real corpus becomes the M4 evaluation set (§14) once it grows.

## Gotchas found while wiring

- `opencode mcp add -- <cmd>` printed help in this version — hand-edit
  `opencode.jsonc` instead (V1 `mcp.<name>` shape, not `mcp.servers`).
- Agent `permissions`/`permission` keys are rejected or ignored here;
  the frontmatter `tools` map is the working mechanism.
- `opencode run --agent notes` falls back to `build` (notes is
  subagent-only) — invoke the Notes agent from a parent session instead.
- Each `opencode run --dir` spawns a fresh `brain mcp`; per-call model
  load applies (~350 ms on hybrid queries).
