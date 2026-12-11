//! Deterministic graph layout for the local web UI (`/api/graph`).
//!
//! Positions are a pure function of the node/edge structure. The node set is
//! sorted by stable id and a single-threaded force layout runs from a seeded
//! circular start, so the same vault yields the same picture on every reload,
//! resize, and theme change. Callers cache the result by a structure hash.

use crate::model::Note;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, serde::Serialize)]
pub struct GraphNode {
    pub id: String,
    pub path: String,
    pub title: String,
    pub folder: String,
    pub x: f64,
    pub y: f64,
    pub stale: bool,
    pub ghost: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
    pub layer: String,
    pub kind: String,
    pub weight: f64,
    pub confidence: f64,
    pub method: String,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// Minimal node input for the layered graph (live note or ghost target).
#[derive(Clone, Debug)]
pub struct NodeSpec {
    pub id: String,
    pub path: String,
    pub title: String,
    pub stale: bool,
    pub ghost: bool,
}

/// Minimal edge input carrying its layer and provenance.
#[derive(Clone, Debug)]
pub struct EdgeSpec {
    pub source: String,
    pub target: String,
    pub layer: String,
    pub kind: String,
    pub weight: f64,
    pub confidence: f64,
    pub method: String,
}

/// Stable fingerprint of the live note set and stored links.
pub fn structure_hash(notes: &[Note], links: &[(String, String)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut note_keys: Vec<(String, bool)> = notes
        .iter()
        .map(|n| (n.id.to_string(), n.is_stale))
        .collect();
    note_keys.sort();
    let mut link_keys: Vec<(String, String)> = links.to_vec();
    link_keys.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    note_keys.hash(&mut h);
    link_keys.hash(&mut h);
    h.finish()
}

/// Stable fingerprint of the layered graph input (positions depend on it).
pub fn layered_hash(nodes: &[NodeSpec], edges: &[EdgeSpec]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut node_keys: Vec<(&str, &str, bool, bool)> = nodes
        .iter()
        .map(|n| (n.id.as_str(), n.path.as_str(), n.stale, n.ghost))
        .collect();
    node_keys.sort();
    let mut edge_keys: Vec<(&str, &str, &str, &str)> = edges
        .iter()
        .map(|e| {
            (
                e.source.as_str(),
                e.target.as_str(),
                e.layer.as_str(),
                e.kind.as_str(),
            )
        })
        .collect();
    edge_keys.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    node_keys.hash(&mut h);
    edge_keys.hash(&mut h);
    h.finish()
}

fn folder_of(path: &str) -> String {
    path.split_once('/')
        .map(|(d, _)| d.to_string())
        .unwrap_or_else(|| "(root)".to_string())
}

/// Deterministic pseudo-random in [0, 1) from a string.
fn unit(id: &str) -> f64 {
    let mut h: u32 = 2166136261;
    for b in id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    h as f64 / u32::MAX as f64
}

const W: f64 = 1000.0;
const H: f64 = 700.0;
const PAD: f64 = 48.0;

/// Build from explicit Markdown links only (tests and simple callers).
pub fn build(notes: &[Note], links: &[(String, String)]) -> Graph {
    let specs: Vec<NodeSpec> = notes
        .iter()
        .map(|n| NodeSpec {
            id: n.id.to_string(),
            path: n.path.clone(),
            title: n.title.clone(),
            stale: n.is_stale,
            ghost: false,
        })
        .collect();
    let by_id: HashMap<&str, &NodeSpec> = specs.iter().map(|s| (s.id.as_str(), s)).collect();
    let by_path: HashMap<&str, &NodeSpec> = specs.iter().map(|s| (s.path.as_str(), s)).collect();

    let mut edges = Vec::new();
    for (src_id, dest_path) in links {
        let Some(src) = by_id.get(src_id.as_str()) else {
            continue;
        };
        let src_dir = src.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let resolved = if by_path.contains_key(dest_path.as_str()) {
            Some(dest_path.as_str())
        } else if !src_dir.is_empty() {
            dest_path
                .strip_prefix(src_dir)
                .and_then(|r| r.strip_prefix('/'))
                .filter(|r| by_path.contains_key(*r))
        } else {
            None
        };
        let Some(dest) = resolved else { continue };
        if dest == src.path {
            continue;
        }
        edges.push(EdgeSpec {
            source: src.id.clone(),
            target: by_path[dest].id.clone(),
            layer: "explicit".to_string(),
            kind: "link".to_string(),
            weight: 1.0,
            confidence: 1.0,
            method: "explicit".to_string(),
        });
    }
    build_layered(&specs, &edges)
}

/// Lay out live notes plus ghosts and undirected-deduplicate edges within each
/// layer/kind, keeping the first direction as drawn input.
pub fn build_layered(nodes: &[NodeSpec], edges: &[EdgeSpec]) -> Graph {
    let mut sorted: Vec<&NodeSpec> = nodes.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let n = sorted.len();
    if n == 0 {
        return Graph::default();
    }
    let id_to_idx: HashMap<&str, usize> = sorted
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();

    let mut seen: HashSet<(usize, usize, &str, &str)> = HashSet::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut out_edges: Vec<GraphEdge> = Vec::new();
    for e in edges {
        let (Some(&a), Some(&b)) = (
            id_to_idx.get(e.source.as_str()),
            id_to_idx.get(e.target.as_str()),
        ) else {
            continue;
        };
        if a == b {
            continue;
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        if !seen.insert((lo, hi, e.layer.as_str(), e.kind.as_str())) {
            continue;
        }
        pairs.push((lo, hi));
        out_edges.push(GraphEdge {
            source: e.source.clone(),
            target: e.target.clone(),
            layer: e.layer.clone(),
            kind: e.kind.clone(),
            weight: e.weight,
            confidence: e.confidence,
            method: e.method.clone(),
        });
    }

    let ids: Vec<&str> = sorted.iter().map(|s| s.id.as_str()).collect();
    let mut pos: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let angle = std::f64::consts::TAU * (i as f64) / (n as f64);
            let r = 0.35 + 0.05 * unit(ids[i]);
            (r * angle.cos(), r * angle.sin())
        })
        .collect();
    if n > 1 {
        layout(&mut pos, &pairs);
    }

    let (mut minx, mut maxx) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut miny, mut maxy) = (f64::INFINITY, f64::NEG_INFINITY);
    for (x, y) in &pos {
        minx = minx.min(*x);
        maxx = maxx.max(*x);
        miny = miny.min(*y);
        maxy = maxy.max(*y);
    }
    let span_x = maxx - minx;
    let span_y = maxy - miny;
    let (ox, oy, scale) = if n == 1 || (span_x < 1e-9 && span_y < 1e-9) {
        (W / 2.0, H / 2.0, 0.0)
    } else {
        let sx = (W - 2.0 * PAD) / span_x.max(1e-9);
        let sy = (H - 2.0 * PAD) / span_y.max(1e-9);
        let s = sx.min(sy);
        ((W - span_x * s) / 2.0, (H - span_y * s) / 2.0, s)
    };

    let nodes_out = sorted
        .iter()
        .enumerate()
        .map(|(i, spec)| {
            let x = ox + (pos[i].0 - minx) * scale;
            let y = oy + (pos[i].1 - miny) * scale;
            GraphNode {
                id: spec.id.clone(),
                path: spec.path.clone(),
                title: spec.title.clone(),
                folder: folder_of(&spec.path),
                x: (x * 100.0).round() / 100.0,
                y: (y * 100.0).round() / 100.0,
                stale: spec.stale,
                ghost: spec.ghost,
            }
        })
        .collect();

    Graph {
        nodes: nodes_out,
        edges: out_edges,
    }
}

/// Fruchterman–Reingold on the normalized unit area, deterministic because the
/// start positions are seeded from node ids and node/edge order is sorted.
fn layout(pos: &mut [(f64, f64)], edges: &[(usize, usize)]) {
    let n = pos.len();
    let k = (1.0 / n as f64).sqrt();
    let iters = 320usize;
    let mut temp = 0.5f64;

    for _ in 0..iters {
        let mut disp = vec![(0.0f64, 0.0f64); n];

        for i in 0..n {
            for j in (i + 1)..n {
                let dx = pos[i].0 - pos[j].0;
                let dy = pos[i].1 - pos[j].1;
                let d = (dx * dx + dy * dy).sqrt().max(1e-6);
                let f = k * k / d;
                let (ux, uy) = (dx / d, dy / d);
                disp[i].0 += ux * f;
                disp[i].1 += uy * f;
                disp[j].0 -= ux * f;
                disp[j].1 -= uy * f;
            }
        }

        for &(a, b) in edges {
            let dx = pos[a].0 - pos[b].0;
            let dy = pos[a].1 - pos[b].1;
            let d = (dx * dx + dy * dy).sqrt().max(1e-6);
            let f = d * d / k;
            let (ux, uy) = (dx / d, dy / d);
            disp[a].0 -= ux * f;
            disp[a].1 -= uy * f;
            disp[b].0 += ux * f;
            disp[b].1 += uy * f;
        }

        for i in 0..n {
            disp[i].0 -= pos[i].0 * 0.03;
            disp[i].1 -= pos[i].1 * 0.03;
        }

        for i in 0..n {
            let d = (disp[i].0 * disp[i].0 + disp[i].1 * disp[i].1).sqrt();
            if d > 1e-9 {
                let lim = d.min(temp);
                pos[i].0 += disp[i].0 / d * lim;
                pos[i].1 += disp[i].1 / d * lim;
            }
        }
        temp = (temp * 0.99).max(0.001);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn note(id: u128, path: &str) -> Note {
        Note {
            id: Uuid::from_u128(id),
            path: path.to_string(),
            title: path.to_string(),
            content_hash: "h".into(),
            revision_id: Uuid::from_u128(id + 1000),
            updated_at: Utc::now(),
            deleted: false,
            tags: vec![],
            aliases: vec![],
            superseded_by: None,
            is_stale: false,
        }
    }

    fn spec(id: &str, path: &str, ghost: bool) -> NodeSpec {
        NodeSpec {
            id: id.to_string(),
            path: path.to_string(),
            title: path.to_string(),
            stale: false,
            ghost,
        }
    }

    fn edge(src: &str, dst: &str, layer: &str, kind: &str) -> EdgeSpec {
        EdgeSpec {
            source: src.to_string(),
            target: dst.to_string(),
            layer: layer.to_string(),
            kind: kind.to_string(),
            weight: 1.0,
            confidence: 1.0,
            method: layer.to_string(),
        }
    }

    #[test]
    fn empty_vault_is_empty_graph() {
        let g = build(&[], &[]);
        assert!(g.nodes.is_empty());
        assert!(g.edges.is_empty());
    }

    #[test]
    fn deterministic_positions_across_calls() {
        let notes = vec![note(1, "a/x.md"), note(2, "a/y.md"), note(3, "b/z.md")];
        let links = vec![
            (
                "00000000-0000-0000-0000-000000000001".to_string(),
                "a/y.md".to_string(),
            ),
            (
                "00000000-0000-0000-0000-000000000002".to_string(),
                "b/z.md".to_string(),
            ),
        ];
        let a = build(&notes, &links);
        let b = build(&notes, &links);
        assert_eq!(a.nodes.len(), 3);
        assert_eq!(a.edges.len(), 2);
        for (x, y) in a.nodes.iter().zip(b.nodes.iter()) {
            assert_eq!((x.x, x.y), (y.x, y.y));
        }
    }

    #[test]
    fn edges_are_undirected_and_deduped() {
        let notes = vec![note(1, "a.md"), note(2, "b.md")];
        let links = vec![
            (
                "00000000-0000-0000-0000-000000000001".to_string(),
                "b.md".to_string(),
            ),
            (
                "00000000-0000-0000-0000-000000000002".to_string(),
                "a.md".to_string(),
            ),
        ];
        let g = build(&notes, &links);
        assert_eq!(g.edges.len(), 1);
    }

    #[test]
    fn legacy_double_prefixed_links_resolve() {
        let notes = vec![note(1, "notes/a.md"), note(2, "notes/b.md")];
        let links = vec![(
            "00000000-0000-0000-0000-000000000001".to_string(),
            "notes/notes/b.md".to_string(),
        )];
        let g = build(&notes, &links);
        assert_eq!(g.edges.len(), 1);
    }

    #[test]
    fn dangling_and_self_links_are_dropped() {
        let notes = vec![note(1, "a.md")];
        let links = vec![
            (
                "00000000-0000-0000-0000-000000000001".to_string(),
                "missing.md".to_string(),
            ),
            (
                "00000000-0000-0000-0000-000000000001".to_string(),
                "a.md".to_string(),
            ),
        ];
        let g = build(&notes, &links);
        assert_eq!(g.edges.len(), 0);
    }

    #[test]
    fn positions_stay_in_viewbox() {
        let notes: Vec<Note> = (0..12).map(|i| note(i, &format!("f/{i}.md"))).collect();
        let links: Vec<(String, String)> = (0..11)
            .map(|i| (Uuid::from_u128(i).to_string(), format!("f/{}.md", i + 1)))
            .collect();
        let g = build(&notes, &links);
        for node in &g.nodes {
            assert!(node.x >= 0.0 && node.x <= W);
            assert!(node.y >= 0.0 && node.y <= H);
        }
    }

    #[test]
    fn layered_graph_keeps_ghosts_and_layers() {
        let nodes = vec![spec("a", "a.md", false), spec("ghost:x", "x.md", true)];
        let edges = vec![
            edge("a", "ghost:x", "explicit", "link"),
            edge("a", "ghost:x", "lexical", "mention"),
        ];
        let g = build_layered(&nodes, &edges);
        assert_eq!(g.nodes.len(), 2);
        assert!(g.nodes.iter().any(|n| n.ghost));
        assert_eq!(g.edges.len(), 2);
        assert!(g.edges.iter().any(|e| e.layer == "lexical"));
    }

    #[test]
    fn structure_hash_ignores_input_order() {
        let notes = vec![note(1, "a.md"), note(2, "b.md")];
        let mut links = vec![
            (
                "00000000-0000-0000-0000-000000000001".to_string(),
                "b.md".to_string(),
            ),
            (
                "00000000-0000-0000-0000-000000000002".to_string(),
                "a.md".to_string(),
            ),
        ];
        let h1 = structure_hash(&notes, &links);
        let mut notes2 = notes.clone();
        notes2.reverse();
        links.reverse();
        let h2 = structure_hash(&notes2, &links);
        assert_eq!(h1, h2);
    }
}
