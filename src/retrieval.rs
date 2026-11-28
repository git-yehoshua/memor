//! Hybrid retrieval: FTS5 + (future) vector search fused with RRF.
//!
//! v1 scaffold: FTS5-only retrieval with RRF-ready types. Vector search
//! plugs into `fuse()` behind the `embed` feature without changing callers.

use serde::{Deserialize, Serialize};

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
}

/// Hybrid search: FTS5 keyword results fused with vector similarity via RRF.
///
/// Without the `embed` feature (or with no vectors indexed yet / no embedder
/// supplied), this degrades gracefully to FTS5-only.
#[cfg(feature = "embed")]
pub fn hybrid_search(
    store: &crate::store::Store,
    query: &str,
    embedder: Option<&mut dyn crate::embed::EmbeddingProvider>,
    limit: usize,
) -> anyhow::Result<Vec<Hit>> {
    let qv = match embedder {
        Some(e) if store.vec_count().unwrap_or(0) > 0 => Some(e.embed_query(query)?),
        _ => None,
    };
    hybrid_search_with_vector(store, query, qv.as_deref(), limit)
}

/// Hybrid fusion with a precomputed query vector (for embedders that live on
/// a dedicated thread and can't be passed as `&mut dyn`).
#[cfg(feature = "embed")]
pub fn hybrid_search_with_vector(
    store: &crate::store::Store,
    query: &str,
    query_vec: Option<&[f32]>,
    limit: usize,
) -> anyhow::Result<Vec<Hit>> {
    let fts = store.fts_search(query, limit)?;
    let mut lists: Vec<(&str, Vec<Hit>)> = vec![("fts", fts)];
    if let Some(v) = query_vec {
        if store.vec_count().unwrap_or(0) > 0 {
            let vhits = store.vector_search_hits(v, limit)?;
            if !vhits.is_empty() {
                tracing::debug!(hits = vhits.len(), "vector results fused");
                lists.push(("vector", vhits));
            }
        }
    }
    if lists.len() == 1 {
        let (_, only) = lists.pop().unwrap_or_default();
        return Ok(only);
    }
    // Bounded: never return more than requested (§10 bounded results).
    Ok(rrf_fuse(lists, 60.0).into_iter().take(limit).collect())
}

/// Hybrid search without the `embed` feature: FTS5-only.
#[cfg(not(feature = "embed"))]
pub fn hybrid_search(
    store: &crate::store::Store,
    query: &str,
    _embedder: Option<&mut dyn crate::embed::EmbeddingProvider>,
    limit: usize,
) -> anyhow::Result<Vec<Hit>> {
    store.fts_search(query, limit)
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
    fused.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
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
}
