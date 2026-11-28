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
}

/// Reciprocal Rank Fusion: score = sum(1 / (k + rank)) over result lists.
pub fn rrf_fuse(lists: Vec<Vec<Hit>>, k: f64) -> Vec<Hit> {
    use std::collections::HashMap;
    let mut scores: HashMap<String, (f64, Hit)> = HashMap::new();
    for list in lists {
        for (rank, mut hit) in list.into_iter().enumerate() {
            let s = 1.0 / (k + rank as f64 + 1.0);
            hit.method = format!("hybrid:{}", hit.method);
            scores
                .entry(hit.chunk_id.clone())
                .and_modify(|(acc, _)| *acc += s)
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
        }
    }

    #[test]
    fn rrf_prefers_common_hits() {
        let fused = rrf_fuse(
            vec![vec![hit("a"), hit("b")], vec![hit("b"), hit("a")]],
            60.0,
        );
        assert_eq!(fused.len(), 2);
    }
}
