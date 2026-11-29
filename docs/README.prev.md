# Memor

Memor is a second brain for one person: your Markdown notes, searchable by you and by your AI agent.
It exists so your agent finds what you already wrote instead of guessing or asking you again.

The project is called `memor`. The command you type is `memor`. Everything below uses `memor`.

## What it is (and is not)

Memor is a folder of plain Markdown files you own, plus a search index built over them.
Your notes stay readable in any editor; the index is derived and can always be rebuilt.
It is not a chatbot and it does not write for you — it finds your notes and shows each hit with a citation.

## Quick start

Five steps. Every command uses `cargo run`, so the same lines work
on Windows, Linux, and macOS. Run them from the repo root.

```sh
cargo build -p memor --bin memor
cargo run -p memor --bin memor -- --vault ./vault init
cargo run -p memor --bin memor -- --vault ./vault create notes/hello.md --content "Roses get pruned in late winter."
cargo run -p memor --bin memor -- --vault ./vault scan
cargo run -p memor --bin memor -- --vault ./vault search "pruning roses"
```

Step 5 is connecting an agent: point OpenCode at `memor mcp` (stdio) as shown in
`docs/opencode.md`, then ask it to search your vault.

## What you can do

- Find notes by exact words, and by meaning once local embeddings are enabled.
- Read notes and sections, list notes, and follow links between notes.
- Write through guarded tools: creates refuse overwrites, edits need the current version.
- Give an agent the same tools, or read-only tools that cannot change anything.
- Check health with `status`, `doctor`, and `validate`; review every change with `audit`.

## How it fits together

Your Markdown files are the truth. Memor builds a catalog and search index from them,
and `rebuild` can recreate that index from scratch at any time.
Agents never touch your files directly — they call small guarded tools over stdio or local HTTP,
and you can use those same tools from the terminal.

## Safety

Nothing is silently overwritten: updates need the current revision, deletes need confirmation
and park notes in trash where `restore` can bring them back, outside edits are detected and
reconciled rather than clobbered, and agents that should only look get a read-only mode
where the changing tools are hidden and rejected.

## Honest limitations

- Tested by hand on Windows; Linux and macOS compile in CI but have not had real use yet.
- English notes and Markdown files only — no PDFs, Office docs, or web pages.
- No installer: you build it with stable Rust and run it in a terminal or through an agent.
- One person, one vault at a time: no sharing, sync, or accounts.

## Where to go next

- `docs/STATUS.md` — what works today, with measured numbers.
- `docs/DEVELOPMENT.md` — building, feature flags, tests, and internals.
- `docs/opencode.md` — wiring an OpenCode agent to your vault.
- `docs/ci.md` — what CI runs and how to read a failure.
- `docs/ARCHITECTURE.md` — how the pieces fit.
