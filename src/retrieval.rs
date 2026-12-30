//! Hybrid retrieval: FTS5 + (future) vector search fused with RRF.
//!
//! v1 scaffold: FTS5-only retrieval with RRF-ready types. Vector search
//! plugs into `fuse()` behind the `embed` feature without changing callers.

use serde::{Deserialize, Serialize};

/// Default cap: at most this many chunks per note in the returned top-k.
/// Surplus chunks are folded into `Hit::more_in_note`, never dropped silently
/// from the candidate pool accounting. 0 = unlimited (via CLI/MCP override).
pub const MAX_HITS_PER_NOTE: usize = 2;

/// Over-fetch factor: candidate legs are pulled at `limit * N` so that
/// collapse + cap + take(limit) never shrinks the result count.
pub const CANDIDATE_MULTIPLIER: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub note_id: String,
    pub path: String,
    pub title: String,
    pub heading_path: Vec<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub chunk_id: String,
    pub method: String,
    pub score: f64,
    pub snippet: String,
    pub content_hash: String,
    pub revision_id: String,
    /// Which retrieval methods independently returned this chunk.
    /// `["fts", "vector"]` = corroborated; single entry = treat as a lead —
    /// corroborate before asserting, per the §14 unanswerable protocol.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Vault-relative paths whose chunks are byte-identical to this hit's
    /// chunk (exact `sha256(text)` match only; no similarity, no judgment
    /// about which twin is "current"). Empty when nothing collapsed.
    #[serde(default)]
    pub also_in: Vec<String>,
    /// Surplus chunks from this same note seen in the candidate pool but
    /// withheld by the per-note cap. This is a lower bound ("at least N
    /// more matched"): the note may hold further matches beyond the pool.
    #[serde(default)]
    pub more_in_note: usize,
    /// Revision recency for assembly (retro #2): note `updated_at`.
    /// Empty when unknown (backward compatible).
    #[serde(default)]
    pub updated_at: String,
    /// Backlink count for assembly (retro #2): how many live notes link here.
    #[serde(default)]
    pub backlink_count: usize,
    /// File-canonical supersede target (janitor): present = stale.
    #[serde(default)]
    pub superseded_by: Option<String>,
    /// Computed stale flag (janitor): `superseded_by.is_some()`.
    #[serde(default)]
    pub is_stale: bool,
    /// Assembly hint: set only for real signals — a stale/superseded hit
    /// (prefer the supersede target) or a decision record ranked below a
    /// non-decision top hit (state the decision constraint). Multi-note
    /// matches are normal retrieval, not conflicts (2026-12-30 token audit).
    #[serde(default)]
    pub conflict_hint: Option<String>,
}

/// Token-tight hit projection for agent-facing read tools.
///
/// The full [`Hit`] carries audit-grade provenance (note/chunk/revision IDs,
/// content hash, method, score, sources) that the model needs for writes and
/// audits, not for answering. Returning it on every hit was measured at ~70%
/// of the search payload; this view keeps citation fields (path, title,
/// heading path, line range, snippet) plus assembly signals (recency, stale,
/// backlinks, duplicates, hint). Use `provenance=true` on the MCP tool for
/// the full record.
#[derive(Debug, Clone, Serialize)]
pub struct HitView {
    pub path: String,
    pub title: String,
    pub heading_path: Vec<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub snippet: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub backlink_count: usize,
    #[serde(skip_serializing_if = "is_false")]
    pub is_stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub more_in_note: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_in: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_hint: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl From<&Hit> for HitView {
    fn from(h: &Hit) -> Self {
        Self {
            path: h.path.clone(),
            title: h.title.clone(),
            heading_path: h.heading_path.clone(),
            start_line: h.start_line,
            end_line: h.end_line,
            snippet: h.snippet.clone(),
            updated_at: h.updated_at.clone(),
            backlink_count: h.backlink_count,
            is_stale: h.is_stale,
            superseded_by: h.superseded_by.clone(),
            more_in_note: h.more_in_note,
            also_in: h.also_in.clone(),
            conflict_hint: h.conflict_hint.clone(),
        }
    }
}

/// Search payload: freshness first so pending/stale warnings travel with
/// every result set, then the bounded hits.
#[derive(Debug, Clone, Serialize)]
pub struct SearchResponse {
    pub freshness: crate::store::Freshness,
    pub hits: Vec<Hit>,
}

/// Candidate pool size for a requested `limit`: legs are over-fetched so
/// that identical-chunk collapse + per-note cap + `take(limit)` still fill
/// the top-k instead of shrinking it.
pub fn candidate_pool(limit: usize) -> usize {
    limit.saturating_mul(CANDIDATE_MULTIPLIER).max(limit)
}

/// Hybrid search: FTS5 keyword results fused with vector similarity via RRF.
///
/// Without the `embed` feature (or with no vectors indexed yet / no embedder
/// supplied), this degrades gracefully to FTS5-only.
///
/// Results are shaped (identical-chunk collapse, then per-note cap) over an
/// over-fetched candidate pool; `per_note_cap == 0` disables the cap.
#[cfg(feature = "embed")]
pub fn hybrid_search(
    store: &crate::store::Store,
    query: &str,
    embedder: Option<&mut dyn crate::embed::EmbeddingProvider>,
    limit: usize,
    per_note_cap: usize,
) -> anyhow::Result<Vec<Hit>> {
    let qv = match embedder {
        Some(e) if store.vec_count().unwrap_or(0) > 0 => Some(e.embed_query(query)?),
        _ => None,
    };
    hybrid_search_with_vector(store, query, qv.as_deref(), limit, per_note_cap)
}

/// Hybrid fusion with a precomputed query vector (for embedders that live on
/// a dedicated thread and can't be passed as `&mut dyn`).
#[cfg(feature = "embed")]
pub fn hybrid_search_with_vector(
    store: &crate::store::Store,
    query: &str,
    query_vec: Option<&[f32]>,
    limit: usize,
    per_note_cap: usize,
) -> anyhow::Result<Vec<Hit>> {
    let pool = candidate_pool(limit);
    let fts = store.fts_search(query, pool)?;
    let mut lists: Vec<(&str, Vec<Hit>)> = vec![("fts", fts)];
    if let Some(v) = query_vec {
        if store.vec_count().unwrap_or(0) > 0 {
            let vhits = store.vector_search_hits(v, pool)?;
            if !vhits.is_empty() {
                tracing::debug!(hits = vhits.len(), "vector results fused");
                lists.push(("vector", vhits));
            }
        }
    }
    if lists.len() == 1 {
        let (_, only) = lists.pop().unwrap_or_default();
        // Bounded: never return more than requested (§10 bounded results).
        return Ok(shape_results(store, only, limit, per_note_cap));
    }
    // Bounded: never return more than requested (§10 bounded results).
    Ok(shape_results(
        store,
        rrf_fuse(lists, 60.0),
        limit,
        per_note_cap,
    ))
}

/// Hybrid search without the `embed` feature: FTS5-only.
#[cfg(not(feature = "embed"))]
pub fn hybrid_search(
    store: &crate::store::Store,
    query: &str,
    _embedder: Option<&mut dyn crate::embed::EmbeddingProvider>,
    limit: usize,
    per_note_cap: usize,
) -> anyhow::Result<Vec<Hit>> {
    let pool = candidate_pool(limit);
    Ok(shape_results(
        store,
        store.fts_search(query, pool)?,
        limit,
        per_note_cap,
    ))
}

/// Shape a rank-ordered candidate pool into the returned top-k:
/// identical-chunk collapse, then per-note cap, then `take(limit)`,
/// then assembly hints (stale/superseded or decision-rank only).
/// Pure post-processing: no schema change, no judgment about twins.
pub fn shape_results(
    store: &crate::store::Store,
    hits: Vec<Hit>,
    limit: usize,
    per_note_cap: usize,
) -> Vec<Hit> {
    let collapsed = collapse_identical_chunks(store, hits);
    let capped = apply_per_note_cap(collapsed, per_note_cap);
    let mut out: Vec<Hit> = capped.into_iter().take(limit).collect();
    add_conflict_hints(&mut out);
    out
}

/// Assembly aid (retro #2c + janitor): only real signals get a hint.
///
/// - A stale hit (front-matter `superseded_by`) is flagged with its target;
///   prefer the target, never pick the stale note silently.
/// - A decision record ranked below a non-decision top hit is flagged on the
///   top hit — state the decision constraint, not plan language (dogfood
///   12-01 spike, no rank change).
///
/// Multi-note matches are normal retrieval, not conflicts: flagging them
/// forced backlink/read fan-out and dominated the get_context payload
/// (2026-12-30 token audit), so they are no longer flagged.
pub fn add_conflict_hints(hits: &mut [Hit]) {
    if let Some((path, rank)) = decision_below_top(hits) {
        if let Some(top) = hits.first_mut() {
            top.conflict_hint = Some(format!(
                "decision record {path} ranked #{rank} — state the decision constraint, not plan language"
            ));
        }
    }
    for h in hits.iter_mut() {
        if !h.is_stale {
            continue;
        }
        let stale = match h.superseded_by.as_deref() {
            Some(target) if !target.is_empty() => {
                format!("stale: superseded by {target}; prefer the target")
            }
            _ => "stale note in results — prefer superseded_by target".to_string(),
        };
        h.conflict_hint = Some(match h.conflict_hint.take() {
            Some(existing) => format!("{existing}; {stale}"),
            None => stale,
        });
    }
}

/// Spike (Phase B): first decision-like hit ranked below a non-decision
/// top hit. Decision-like = path or title contains "decision"
/// (covers `decisions.md`, "Decision log", ADR logs). Returns (path, rank).
/// Pure — unit-tested. No ranking change: hint text only.
fn decision_below_top(hits: &[Hit]) -> Option<(String, usize)> {
    if hits.is_empty() || is_decision_like(&hits[0]) {
        return None;
    }
    hits.iter()
        .enumerate()
        .find(|(_, h)| is_decision_like(h))
        .map(|(i, h)| (h.path.clone(), i + 1))
}

fn is_decision_like(h: &Hit) -> bool {
    h.path.to_ascii_lowercase().contains("decision")
        || h.title.to_ascii_lowercase().contains("decision")
}

/// Fold byte-identical chunks into one hit.
///
/// Grouping key is the exact `sha256` of the stored chunk text (fetched by
/// `chunk_id`; hits whose text is missing group alone). The highest-ranked
/// chunk survives — input order is rank order, and ties are broken by path
/// sort for determinism — and folded paths accumulate in `also_in` in rank
/// order. Scores, snippets, and methods of the survivor are untouched.
pub fn collapse_identical_chunks(store: &crate::store::Store, hits: Vec<Hit>) -> Vec<Hit> {
    use std::collections::HashMap;
    // Deterministic input order: rank first, path as tiebreak.
    let mut ordered = hits;
    ordered.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut key_of: HashMap<String, String> = HashMap::new();
    let mut out: Vec<Hit> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for mut hit in ordered {
        let text = store.chunk_text(&hit.chunk_id).unwrap_or(None);
        let key = match text {
            Some(t) => crate::model::sha256_hex(t.as_bytes()),
            None => format!("missing:{}", hit.chunk_id),
        };
        key_of.insert(hit.chunk_id.clone(), key.clone());
        if let Some(&pos) = index.get(&key) {
            let survivor = &mut out[pos];
            if !survivor.also_in.contains(&hit.path) && survivor.path != hit.path {
                survivor.also_in.push(hit.path.clone());
            }
            // Union sources so corroboration is not lost when a twin folds.
            for s in hit.sources {
                if !survivor.sources.contains(&s) {
                    survivor.sources.push(s);
                }
            }
        } else {
            hit.also_in = Vec::new();
            index.insert(key, out.len());
            out.push(hit);
        }
    }
    out
}

/// Cap chunks per note at `per_note_cap` survivors (0 = unlimited).
/// Surplus chunks are counted into the survivor's `more_in_note`
/// ("at least N more matched" — counted within the candidate pool only).
/// Input order (rank order) is preserved.
pub fn apply_per_note_cap(hits: Vec<Hit>, per_note_cap: usize) -> Vec<Hit> {
    if per_note_cap == 0 {
        return hits;
    }
    use std::collections::{HashMap, HashSet};
    let mut kept: HashMap<String, usize> = HashMap::new();
    let mut surplus: HashMap<String, usize> = HashMap::new();
    let mut first_chunk: HashMap<String, String> = HashMap::new();
    let mut out: Vec<Hit> = Vec::with_capacity(hits.len());
    for hit in hits {
        let n = kept.get(&hit.note_id).copied().unwrap_or(0);
        if n < per_note_cap {
            kept.insert(hit.note_id.clone(), n + 1);
            first_chunk
                .entry(hit.note_id.clone())
                .or_insert_with(|| hit.chunk_id.clone());
            out.push(hit);
        } else {
            *surplus.entry(hit.note_id.clone()).or_insert(0) += 1;
        }
    }
    // Only the first survivor per note carries the surplus count, so totals
    // are never double-counted across that note's survivors.
    let firsts: HashSet<String> = first_chunk.into_values().collect();
    for hit in out.iter_mut() {
        if firsts.contains(&hit.chunk_id) {
            if let Some(&s) = surplus.get(&hit.note_id) {
                hit.more_in_note = s;
            }
        }
    }
    out
}
/// Reciprocal Rank Fusion: score = sum(1 / (k + rank)) over result lists.
/// Contributing method names are unioned into each hit's `sources`.
pub fn rrf_fuse(lists: Vec<(&str, Vec<Hit>)>, k: f64) -> Vec<Hit> {
    use std::collections::HashMap;
    let mut scores: HashMap<String, (f64, Hit)> = HashMap::new();
    for (name, list) in lists {
        for (rank, mut hit) in list.into_iter().enumerate() {
            let s = 1.0 / (k + rank as f64 + 1.0);
            hit.method = format!("hybrid:{}", hit.method);
            if !hit.sources.iter().any(|s| s == name) {
                hit.sources.push(name.to_string());
            }
            scores
                .entry(hit.chunk_id.clone())
                .and_modify(|(acc, existing)| {
                    *acc += s;
                    for src in &hit.sources {
                        if !existing.sources.contains(src) {
                            existing.sources.push(src.clone());
                        }
                    }
                })
                .or_insert((s, hit));
        }
    }
    let mut fused: Vec<(f64, Hit)> = scores
        .into_values()
        .map(|(s, mut h)| {
            h.score = s;
            (s, h)
        })
        .collect();
    // Score ties break by path so fusion order is deterministic
    // (HashMap iteration order is not).
    fused.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.path.cmp(&b.1.path))
    });
    fused.into_iter().map(|(_, h)| h).collect()
}

/// Bound snippets so MCP/CLI responses stay bounded.
pub fn bound_snippet(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars {
        return s.to_string();
    }
    let mut end = max_chars;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// One note's text, bounded for inclusion in a context pack.
#[derive(Debug, Clone, Serialize)]
pub struct ContextText {
    pub path: String,
    pub title: String,
    pub text: String,
}

/// One distinct note among the hits, with its outgoing fan-out resolved:
/// who links to it, and any assembly hint attached to its hits.
#[derive(Debug, Clone, Serialize)]
pub struct AssembledNote {
    pub path: String,
    pub title: String,
    pub conflict_hint: Option<String>,
    pub backlinks: Vec<crate::store::Backlink>,
}

/// Compact recency row for the context pack.
#[derive(Debug, Clone, Serialize)]
pub struct RecentNote {
    pub path: String,
    pub title: String,
    pub updated_at: String,
}

/// Assembled session context (retro #2/#4): standing rules pinned, search
/// hits with per-note backlinks resolved, stale (superseded) notes expanded
/// to a bounded head, plus recency and audit tail — in one payload so an
/// agent can reason over interlinked memory without a manual fan-out.
/// Multi-note matches are not expanded (token audit 2026-12-30).
#[derive(Debug, Clone, Serialize)]
pub struct ContextPack {
    /// Pending/stale warning and last intake/semantic timestamps travel with
    /// the assembled pack so a session cannot mistake stale memory for current.
    pub freshness: crate::store::Freshness,
    pub standing_rules: Option<ContextText>,
    pub hits: Vec<Hit>,
    pub notes: Vec<AssembledNote>,
    pub conflicts: Vec<ContextText>,
    pub recent: Vec<RecentNote>,
    pub audit_tail: Vec<crate::store::AuditEntry>,
}

/// Assemble a [`ContextPack`] around already-computed search `hits`.
/// The caller owns search (FTS/hybrid/embedder wiring differs per surface);
/// everything else — standing rules, backlinks, stale heads, recency,
/// audit tail — is resolved here from the store.
pub fn assemble_context(
    store: &crate::store::Store,
    hits: Vec<Hit>,
) -> anyhow::Result<ContextPack> {
    use crate::store::NotesSort;

    let standing_rules = {
        let all = store.list_notes_sorted(10_000, NotesSort::Path)?;
        let found = all.iter().find(|n| {
            n.path.contains("standing-rules") || n.title.to_lowercase().contains("standing rules")
        });
        match found {
            Some(n) => store
                .read_note_by_path(&n.path)?
                .map(|(_, text)| ContextText {
                    path: n.path.clone(),
                    title: n.title.clone(),
                    text: bound_snippet(&text, 4000),
                }),
            None => None,
        }
    };

    let recent = store
        .list_notes_sorted(3, NotesSort::Updated)?
        .iter()
        .map(|n| RecentNote {
            path: n.path.clone(),
            title: n.title.clone(),
            updated_at: n.updated_at.to_rfc3339(),
        })
        .collect();

    let audit_tail = store.audit_log(3, None)?;

    let mut seen_paths: Vec<&str> = Vec::new();
    for h in &hits {
        if !seen_paths.contains(&h.path.as_str()) {
            seen_paths.push(h.path.as_str());
        }
    }
    let mut notes = Vec::new();
    let mut conflicts = Vec::new();
    for path in &seen_paths {
        let first = hits.iter().find(|h| &h.path == path).unwrap();
        let conflict_hint = hits
            .iter()
            .filter(|h| &h.path == path)
            .find_map(|h| h.conflict_hint.clone());
        let stale = hits.iter().any(|h| &h.path == path && h.is_stale);
        let backlinks = store.backlinks(path).unwrap_or_default();
        if stale {
            if let Some((note, text)) = store.read_note_by_path(path)? {
                conflicts.push(ContextText {
                    path: note.path.clone(),
                    title: note.title.clone(),
                    text: bound_snippet(&text, 600),
                });
            }
        }
        notes.push(AssembledNote {
            path: (*path).to_string(),
            title: first.title.clone(),
            conflict_hint,
            backlinks,
        });
    }

    let freshness = store.freshness()?;
    Ok(ContextPack {
        freshness,
        standing_rules,
        hits,
        notes,
        conflicts,
        recent,
        audit_tail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: &str) -> Hit {
        Hit {
            note_id: id.into(),
            path: format!("{id}.md"),
            title: id.into(),
            heading_path: vec![],
            start_line: 1,
            end_line: 1,
            chunk_id: id.into(),
            method: "fts".into(),
            score: 0.0,
            snippet: String::new(),
            content_hash: String::new(),
            revision_id: String::new(),
            sources: vec![],
            also_in: Vec::new(),
            more_in_note: 0,
            updated_at: String::new(),
            backlink_count: 0,
            superseded_by: None,
            is_stale: false,
            conflict_hint: None,
        }
    }

    #[test]
    fn rrf_prefers_common_hits() {
        let fused = rrf_fuse(
            vec![
                ("fts", vec![hit("a"), hit("b")]),
                ("vector", vec![hit("b"), hit("a")]),
            ],
            60.0,
        );
        assert_eq!(fused.len(), 2);
    }

    #[test]
    fn rrf_tracks_contributing_sources() {
        let fused = rrf_fuse(
            vec![
                ("fts", vec![hit("a"), hit("b")]),
                ("vector", vec![hit("b")]),
            ],
            60.0,
        );
        let a = fused.iter().find(|h| h.chunk_id == "a").unwrap();
        let b = fused.iter().find(|h| h.chunk_id == "b").unwrap();
        assert_eq!(a.sources, vec!["fts".to_string()]);
        let mut both = b.sources.clone();
        both.sort();
        assert_eq!(both, vec!["fts".to_string(), "vector".to_string()]);
        // Corroborated hit outranks single-source hits.
        assert!(fused[0].chunk_id == "b");
    }

    #[test]
    fn multi_note_match_is_not_a_conflict_hint() {
        let mut single = vec![hit("a")];
        add_conflict_hints(&mut single);
        assert!(single[0].conflict_hint.is_none(), "{single:?}");
        let mut multi = vec![hit("a"), hit("b")];
        multi[1].note_id = "b".to_string();
        add_conflict_hints(&mut multi);
        assert!(
            multi.iter().all(|h| h.conflict_hint.is_none()),
            "multi-note matches are normal retrieval, not conflicts: {multi:?}"
        );
    }

    #[test]
    fn stale_hit_gets_supersede_hint() {
        let mut hits = vec![hit("old"), hit("new")];
        hits[1].note_id = "new".to_string();
        hits[0].path = "notes/old.md".into();
        hits[0].is_stale = true;
        hits[0].superseded_by = Some("notes/new.md".into());
        add_conflict_hints(&mut hits);
        let msg = hits[0]
            .conflict_hint
            .clone()
            .expect("stale hit must be hinted");
        assert!(
            msg.contains("stale") && msg.contains("notes/new.md"),
            "{msg:?}"
        );
        assert!(
            hits[1].conflict_hint.is_none(),
            "current target must not be flagged: {:?}",
            hits[1]
        );
    }

    #[test]
    fn hit_view_drops_provenance_and_keeps_citations() {
        let mut h = hit("a");
        h.path = "notes/a.md".into();
        h.title = "A".into();
        h.snippet = "the evidence".into();
        h.content_hash = "deadbeef".into();
        h.revision_id = "rev-secret".into();
        h.backlink_count = 2;
        h.updated_at = "2026-12-30T00:00:00Z".into();
        let s = serde_json::to_string(&HitView::from(&h)).unwrap();
        assert!(s.contains("notes/a.md") && s.contains("the evidence"));
        assert!(s.contains("\"backlink_count\":2"));
        assert!(!s.contains("deadbeef") && !s.contains("rev-secret"));
        assert!(
            !s.contains("content_hash") && !s.contains("note_id") && !s.contains("chunk_id"),
            "compact view must drop provenance: {s}"
        );
    }

    #[test]
    fn decision_hint_fires_only_when_decision_ranked_below_plan() {
        let mut plan = hit("plan");
        plan.path = "notes/work/launch-checklist.md".to_string();
        plan.title = "Launch checklist".to_string();
        let mut decision = hit("dec");
        decision.note_id = "dec".to_string();
        decision.path = "notes/decisions.md".to_string();
        decision.title = "Decision log".to_string();
        // Plan on top, decision below → hint names the decision + rank.
        let mut hits = vec![plan.clone(), decision.clone()];
        add_conflict_hints(&mut hits);
        let msg = hits[0].conflict_hint.clone().unwrap();
        assert!(
            msg.contains("decision record notes/decisions.md ranked #2"),
            "{msg:?}"
        );
        assert!(msg.contains("decision constraint"), "{msg:?}");
        assert!(
            hits[1].conflict_hint.is_none(),
            "hint rides on the top hit only: {:?}",
            hits[1]
        );
        // Decision already top → no hint at all (multi-note is not a conflict).
        let mut top = vec![decision.clone(), plan.clone()];
        add_conflict_hints(&mut top);
        assert!(top[0].conflict_hint.is_none(), "{:?}", top[0]);
        // No decision notes at all → no hint.
        let mut plain = vec![hit("a"), hit("b")];
        plain[1].note_id = "b".to_string();
        add_conflict_hints(&mut plain);
        assert!(plain.iter().all(|h| h.conflict_hint.is_none()), "{plain:?}");
    }

    #[test]
    fn fts_hits_carry_recency_and_backlinks() {
        let (_tmp, mut store) = shaping_store("vault-assembly");
        store.create_note("a.md", "# A\n\napple red\n").unwrap();
        store
            .create_note("b.md", "# B\n\napple green\n\n[[a.md]]\n")
            .unwrap();
        let shaped = shape_results(
            &store,
            store.fts_search("apple", 10).unwrap(),
            10,
            MAX_HITS_PER_NOTE,
        );
        assert_eq!(shaped.len(), 2, "{shaped:?}");
        // Recency populated, no empty updated_at.
        assert!(
            shaped.iter().all(|h| !h.updated_at.is_empty()),
            "{shaped:?}"
        );
        // b links to a, so a has 1 backlink; b has 0.
        let a = shaped.iter().find(|h| h.path == "a.md").unwrap();
        assert_eq!(a.backlink_count, 1, "{shaped:?}");
        // Multiple notes are normal retrieval — no conflict hint anymore.
        assert!(
            shaped.iter().all(|h| h.conflict_hint.is_none()),
            "{shaped:?}"
        );
    }

    fn shaping_store(name: &str) -> (tempfile::TempDir, crate::store::Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let vault = crate::vault::Vault::open(dir.path().join(name)).expect("open vault");
        let store = crate::store::Store::open(&vault).expect("open store");
        (dir, store)
    }

    #[test]
    fn collapse_folds_byte_identical_chunks() {
        let (_tmp, mut store) = shaping_store("vault-collapse");
        let body = "# Same\n\nidentical body words here\n";
        store.create_note("d/alpha.md", body).unwrap();
        store.create_note("d/alpha-copy.md", body).unwrap();
        let hits = store.fts_search("identical", 10).unwrap();
        assert_eq!(hits.len(), 2);
        let shaped = shape_results(&store, hits, 10, MAX_HITS_PER_NOTE);
        assert_eq!(shaped.len(), 1, "{shaped:?}");
        // Survivor + folded path cover both twins; no staleness judgment.
        let mut paths = vec![shaped[0].path.clone()];
        paths.extend(shaped[0].also_in.clone());
        paths.sort();
        assert_eq!(paths, vec!["d/alpha-copy.md", "d/alpha.md"]);
        assert!(shaped[0].also_in.len() == 1);
    }

    #[test]
    fn per_note_cap_folds_surplus_into_more_in_note() {
        let (_tmp, mut store) = shaping_store("vault-cap");
        let body = "# T\n\n## A\n\nquarry stone\n\n## B\n\nquarry stone\n\n## C\n\nquarry stone\n";
        store.create_note("big.md", body).unwrap();
        store
            .create_note("small.md", "# S\n\nquarry stone\n")
            .unwrap();
        let hits = store.fts_search("quarry", 10).unwrap();
        assert!(hits.len() > MAX_HITS_PER_NOTE + 1, "{hits:?}");
        let shaped = shape_results(&store, hits, 10, MAX_HITS_PER_NOTE);
        let big: Vec<_> = shaped.iter().filter(|h| h.path == "big.md").collect();
        assert_eq!(big.len(), MAX_HITS_PER_NOTE, "{shaped:?}");
        assert!(big[0].more_in_note >= 1, "{big:?}");
        assert_eq!(big[1].more_in_note, 0);
        // Other notes are unaffected by big.md's surplus.
        assert!(shaped.iter().any(|h| h.path == "small.md"));
        // 0 disables the cap.
        let uncapped = shape_results(&store, store.fts_search("quarry", 10).unwrap(), 10, 0);
        assert!(uncapped.iter().filter(|h| h.path == "big.md").count() > MAX_HITS_PER_NOTE);
    }

    #[test]
    fn shaping_does_not_shrink_distinct_note_results() {
        let (_tmp, mut store) = shaping_store("vault-count");
        for i in 0..10 {
            store
                .create_note(
                    &format!("n{i:02}.md"),
                    &format!("# N{i:02}\n\ndecagon-marker unique{i}\n"),
                )
                .unwrap();
        }
        let hits = store
            .fts_search("decagon-marker", candidate_pool(10))
            .unwrap();
        let shaped = shape_results(&store, hits, 10, MAX_HITS_PER_NOTE);
        assert_eq!(shaped.len(), 10, "{shaped:?}");
        let mut paths: Vec<_> = shaped.iter().map(|h| h.path.clone()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 10);
    }

    #[test]
    fn assemble_context_pins_rules_and_fans_out() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vault_path = dir.path().join("ctx-vault");
        let vault = crate::vault::Vault::open(&vault_path).expect("open vault");
        let mut store = crate::store::Store::open(&vault).expect("open store");
        store
            .create_note(
                "notes/standing-rules.md",
                "# MEMOR standing rules\n\n1. Always recommendations\n",
            )
            .unwrap();
        store
            .create_note(
                "notes/a.md",
                "# Alpha\n\ngraph layout words\n\n[[notes/b.md]]\n",
            )
            .unwrap();
        store
            .create_note(
                "notes/b.md",
                "# Beta\n\ngraph layout other words\n\n[[notes/a.md]]\n",
            )
            .unwrap();
        store
            .create_note("notes/c.md", "# Latest\n\nunrelated\n")
            .unwrap();

        let mut ha = hit("a");
        ha.path = "notes/a.md".into();
        ha.title = "Alpha".into();
        ha.is_stale = true;
        ha.superseded_by = Some("notes/b.md".into());
        ha.conflict_hint = Some("stale: superseded by notes/b.md; prefer the target".into());
        let mut hb = hit("b");
        hb.path = "notes/b.md".into();
        hb.title = "Beta".into();
        // A decision-rank hint must not expand a head into `conflicts`.
        hb.conflict_hint = Some(
            "decision record notes/decisions.md ranked #2 — state the decision constraint".into(),
        );

        let pack = assemble_context(&store, vec![ha, hb]).unwrap();
        let rules = pack.standing_rules.expect("standing rules pinned");
        assert_eq!(rules.path, "notes/standing-rules.md");
        assert!(
            rules.text.contains("Always recommendations"),
            "{}",
            rules.text
        );
        let a = pack.notes.iter().find(|n| n.path == "notes/a.md").unwrap();
        assert!(
            a.backlinks.iter().any(|b| b.path == "notes/b.md"),
            "a must fan out to its backlink from b: {:?}",
            a.backlinks
        );
        assert_eq!(pack.conflicts.len(), 1);
        assert_eq!(pack.conflicts[0].path, "notes/a.md");
        assert!(pack.conflicts[0].text.contains("Alpha"));
        assert_eq!(pack.recent.len(), 3);
        assert!(
            pack.recent.iter().any(|r| r.path == "notes/c.md"),
            "recency tail must include the last-created note"
        );
        assert!(!pack.audit_tail.is_empty(), "audit tail must be present");
    }
}
