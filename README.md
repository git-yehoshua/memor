<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/branding/memor-logo-name-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/branding/memor-logo-name.svg">
    <img src="assets/branding/memor-logo-name.svg" alt="Memor" width="280">
  </picture>
</p>

Memor is a second brain for one person: your Markdown notes, searchable by you and by your AI agent.
It exists so your agent finds what you already wrote instead of guessing or asking you again.

The project is called `memor`. The command you type is `memor`. Everything below uses `memor`.

## What it is (and is not)

Memor is a folder of plain Markdown files you own, plus a search index built over them.
Your notes stay readable in any editor; the search index is derived and can always be
rebuilt. Rebuilds preserve note IDs, revision history, tombstones, the audit log,
and trash — and snapshot the DB to `.memor/backups/` first.
It is not a chatbot and it does not write for you — it finds your notes and shows each hit with a citation.

## Quick start

Needs stable Rust via [rustup](https://rustup.rs) plus the C++ build tools on
Windows (a C compiler elsewhere). Run the commands below from the repo root.

Five steps, ending in a successful search. Below, `memor` means
`cargo run -p memor --bin memor --`:

```sh
cargo build -p memor --bin memor
memor --vault ./vault init
memor --vault ./vault create notes/hello.md --content "Roses get pruned in late winter."
memor --vault ./vault scan
memor --vault ./vault search "pruning roses"
```

The default build is keyword-only. For search by meaning, build with
`--features embed` and run `embed` once (first run downloads the model,
~40 MB download / ~64 MB on disk, then works offline):

```sh
cargo build -p memor --bin memor --features embed
memor --vault ./vault embed
```

Tip: after `cargo install --path . --locked` (add `--features embed` for
meaning search) you can type `memor` directly — see `docs/USAGE.md` for
the PATH fix.

## Connect an agent (manual, about 10 minutes)

Three things, all edits to files outside this repo — see
`docs/opencode.md` for the steps:

- an MCP entry pointing OpenCode at `memor mcp` (stdio);
- a Notes agent with the full tools;
- the coding agent in read-only mode (`memor-ro`, two agent files).

No `FASTEMBED_CACHE_DIR` setup is needed: the model cache defaults to a
stable per-user folder (`%USERPROFILE%\.cache\fastembed`), so first
searches reuse one download instead of re-downloading per session. The
env var remains as an explicit override (existing MCP entries keep it).

## What you can do

- Find notes by exact words, and by meaning once local embeddings are enabled.
- Read notes and sections, list notes, and follow links between notes.
- Write through guarded tools: creates refuse overwrites, edits need the current version.
- Give an agent the same tools, or read-only tools that cannot change note content.
- Checkpoint with `memor checkpoint`: scan + intake + verified status, failing while embeddings are pending or semantic data is stale; MCP intake is bounded and single-flight so agent calls stay responsive on large backlogs; optionally writes a checkpoint note with commit, branch, verification, and follow-ups.
- Check health with `status` (summary first: reliable recall, blockers, last intake), `doctor`, and `validate`; review every change with `audit`.

## How it fits together

Your Markdown files are the truth. Memor builds a catalog and search index from them,
and `rebuild` can recreate that index from scratch at any time.
Agents work through guarded tools; your editors (VS Code, Obsidian, Notepad) can
still edit the same files, and outside edits are detected and reconciled.

## Safety

Guarded against silent overwrites: updates need the current revision, deletes need confirmation
and park notes in trash where `restore` can bring them back, outside edits are detected and
reconciled rather than clobbered, and agents that should only look get a read-only mode
where direct note-changing tools are hidden and rejected; `memor_checkpoint` stays available as the single structured, CAS-guarded checkpoint note path plus sync/verify.

## Honest limitations

- Tested by hand on Windows; Linux and macOS compile in CI but have not had real use yet.
- English notes and Markdown files only — no PDFs, Office docs, or web pages. Only `.md` files are indexed and searchable: YAML, JSON, and `.docx` files are skipped.
- No installer: you build it with stable Rust and run it in a terminal or through an agent.
- One person, one vault at a time: no sharing, sync, or accounts.

## Where to go next

- `docs/USAGE.md` — daily use: install, keeping the index fresh, troubleshooting.
- `docs/STATUS.md` — what works today, with measured numbers.
- `docs/DEVELOPMENT.md` — building, feature flags, tests, and internals.
- `docs/opencode.md` — wiring an OpenCode agent to your vault.
- `docs/ci.md` — what CI runs and how to read a failure.
- `docs/ARCHITECTURE.md` — how the pieces fit.
