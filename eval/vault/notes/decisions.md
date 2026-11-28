# Decision log

## ADR-001: SQLite FTS5 first

Use SQLite FTS5 with BM25 for keyword search. Revisit Tantivy only when
measured latency, index size, or ranking quality fails requirements.

## ADR-002: Markdown only

The first version indexes Markdown only. PDF, Office, and web pages wait
for separate ingestion adapters.
