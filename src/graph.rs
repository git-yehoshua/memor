//! Deterministic graph layout for the local web UI (`/api/graph`).
//!
//! Positions are a pure function of the note/link structure. The node set is
//! sorted by stable note id and a single-threaded force layout runs from a
//! seeded circular start, so the same vault yields the same picture on every
//! reload, resize, and theme change. The server caches the result keyed by
//! `structure_hash`, so it is computed once per structure change.

use crate::model::Note;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, serde::Serialize)]
pub struct GraphNode {
    pub id: String,
    pub path: String,
    pub title: String,
    pub folder: String,
    pub x: f64,
    pub y: f64,
    pub stale: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// Stable fingerprint of the thing that affects positions: the live note set
/// (ids + stale flags) and the raw stored links. Sorting both sides keeps it
/// independent of SQLite row order.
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

pub fn build(notes: &[Note], links: &[(String, String)]) -> Graph {
    let mut sorted: Vec<&Note> = notes.iter().collect();
    sorted.sort_by_key(|a| a.id);
    let n = sorted.len();
    if n == 0 {
        return Graph::default();
    }

    let ids: Vec<String> = sorted.iter().map(|x| x.id.to_string()).collect();
    let id_to_idx: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let path_to_idx: HashMap<&str, usize> = sorted
        .iter()
        .enumerate()
        .map(|(i, note)| (note.path.as_str(), i))
        .collect();

    // Undirected, deduplicated edges between two live notes.
    let mut edge_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (src_id, dest_path) in links {
        let Some(&a) = id_to_idx.get(src_id.as_str()) else {
            continue;
        };
        let src_dir = sorted[a]
            .path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        let Some(b) = resolve_dest(dest_path, src_dir, &path_to_idx) else {
            continue;
        };
        if a != b {
            edge_set.insert(if a < b { (a, b) } else { (b, a) });
        }
    }
    let edge_pairs: Vec<(usize, usize)> = edge_set.into_iter().collect();

    let mut pos: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let angle = std::f64::consts::TAU * (i as f64) / (n as f64);
            let r = 0.35 + 0.05 * unit(&ids[i]);
            (r * angle.cos(), r * angle.sin())
        })
        .collect();

    if n > 1 {
        layout(&mut pos, &edge_pairs);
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

    let nodes = sorted
        .iter()
        .enumerate()
        .map(|(i, note)| {
            let x = ox + (pos[i].0 - minx) * scale;
            let y = oy + (pos[i].1 - miny) * scale;
            GraphNode {
                id: ids[i].clone(),
                path: note.path.clone(),
                title: note.title.clone(),
                folder: folder_of(&note.path),
                x: (x * 100.0).round() / 100.0,
                y: (y * 100.0).round() / 100.0,
                stale: note.is_stale,
            }
        })
        .collect();

    let edges = edge_pairs
        .iter()
        .map(|&(a, b)| GraphEdge {
            source: ids[a].clone(),
            target: ids[b].clone(),
        })
        .collect();

    Graph { nodes, edges }
}

/// Resolve a stored `dest_path` to a live note index. Exact match first, then
/// undo a doubled source-directory prefix left by older indexers that read
/// `[[notes/x.md]]` from inside `notes/` as `notes/notes/x.md`.
fn resolve_dest(dest: &str, src_dir: &str, path_to_idx: &HashMap<&str, usize>) -> Option<usize> {
    if let Some(&i) = path_to_idx.get(dest) {
        return Some(i);
    }
    if !src_dir.is_empty() {
        if let Some(rest) = dest.strip_prefix(src_dir).and_then(|r| r.strip_prefix('/')) {
            if let Some(&i) = path_to_idx.get(rest) {
                return Some(i);
            }
        }
    }
    None
}

/// Fruchterman–Reingold on the normalized unit area, deterministic because the
/// start positions are seeded from note ids and node/edge order is sorted.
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
