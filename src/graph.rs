//! Deterministic graph layout for the local web UI (`/api/graph`).
//!
//! Positions are a pure function of the node/edge structure. Live notes are
//! laid out per connected component (weighted springs), components are packed
//! into the stage, and ghost targets are tethered to their source note. The
//! same vault yields the same picture on every reload, resize, and theme
//! change. Callers cache the result by a structure hash.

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
    pub community: Option<String>,
    pub community_label: Option<String>,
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
    pub community: Option<String>,
    pub community_label: Option<String>,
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
    let mut node_keys: Vec<(&str, &str, bool, bool, Option<&str>)> = nodes
        .iter()
        .map(|n| {
            (
                n.id.as_str(),
                n.path.as_str(),
                n.stale,
                n.ghost,
                n.community.as_deref(),
            )
        })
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
const GUTTER: f64 = 18.0;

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
            community: None,
            community_label: None,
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

fn spring_weight(e: &EdgeSpec) -> f64 {
    let base = match e.layer.as_str() {
        "explicit" => 1.0,
        "lexical" => 0.333,
        "semantic" => match e.kind.as_str() {
            "overlap" => 0.4,
            "weak" => 0.083,
            _ => 0.2,
        },
        _ => 0.1,
    };
    (base * e.weight.clamp(0.05, 1.5)).max(0.01)
}

/// Lay out live notes plus ghosts. Live notes are force-laid-out per connected
/// component with weighted springs, components are shelf-packed into the stage,
/// and ghosts are tethered near their source note.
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
    let mut spring: Vec<(usize, usize, f64)> = Vec::new();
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
        spring.push((lo, hi, spring_weight(e)));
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

    let live_idx: Vec<usize> = sorted
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.ghost)
        .map(|(i, _)| i)
        .collect();

    // Connected components over live nodes.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            let nxt = p[x];
            p[x] = p[nxt];
            x = nxt;
        }
        x
    }
    fn union(p: &mut [usize], a: usize, b: usize) {
        let (ra, rb) = (find(p, a), find(p, b));
        if ra != rb {
            p[rb] = ra;
        }
    }
    for &(a, b, _) in &spring {
        if !sorted[a].ghost && !sorted[b].ghost {
            union(&mut parent, a, b);
        }
    }
    let mut comp_map: HashMap<usize, Vec<usize>> = HashMap::new();
    for &i in &live_idx {
        let r = find(&mut parent, i);
        comp_map.entry(r).or_default().push(i);
    }
    let mut comps: Vec<Vec<usize>> = comp_map.into_values().collect();
    comps.sort_by(|a, b| {
        b.len().cmp(&a.len()).then_with(|| {
            a.iter()
                .map(|&i| sorted[i].id.as_str())
                .min()
                .cmp(&b.iter().map(|&i| sorted[i].id.as_str()).min())
        })
    });

    // Per-component force layout, normalized to the unit square (aspect-kept).
    struct CompLocal {
        members: Vec<usize>,
        unit: Vec<(f64, f64)>,
        aspect: f64,
    }
    let mut locals: Vec<CompLocal> = Vec::with_capacity(comps.len());
    for members in comps {
        if members.len() == 1 {
            locals.push(CompLocal {
                members,
                unit: vec![(0.5, 0.5)],
                aspect: 1.0,
            });
            continue;
        }
        let local_of: HashMap<usize, usize> = members
            .iter()
            .enumerate()
            .map(|(li, &gi)| (gi, li))
            .collect();
        let ledges: Vec<(usize, usize, f64)> = spring
            .iter()
            .filter_map(|&(a, b, w)| {
                let (la, lb) = (*local_of.get(&a)?, *local_of.get(&b)?);
                Some((la, lb, w))
            })
            .collect();
        let m = members.len();
        let mut pos: Vec<(f64, f64)> = (0..m)
            .map(|i| {
                let angle = std::f64::consts::TAU * (i as f64) / (m as f64);
                let r = 0.35 + 0.05 * unit(sorted[members[i]].id.as_str());
                (r * angle.cos(), r * angle.sin())
            })
            .collect();
        layout(&mut pos, &ledges);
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
        let (unit, aspect) = if span_x < 1e-9 && span_y < 1e-9 {
            (pos.iter().map(|_| (0.5, 0.5)).collect::<Vec<_>>(), 1.0)
        } else {
            let s = 1.0 / span_x.max(span_y).max(1e-9);
            let uw = span_x * s;
            let uh = span_y * s;
            let ox = (1.0 - uw) / 2.0;
            let oy = (1.0 - uh) / 2.0;
            let unit = pos
                .iter()
                .map(|(x, y)| (ox + (x - minx) * s, oy + (y - miny) * s))
                .collect::<Vec<_>>();
            let aspect = (span_x / span_y.max(1e-9)).clamp(0.35, 2.8);
            (unit, aspect)
        };
        locals.push(CompLocal {
            members,
            unit,
            aspect,
        });
    }

    // Shelf-pack components into the stage, scaled to fit if needed.
    let inner_w = W - 2.0 * PAD;
    let inner_h = H - 2.0 * PAD;
    let total_nodes = live_idx.len().max(1) as f64;
    let mut desired: Vec<(f64, f64)> = Vec::with_capacity(locals.len());
    for c in &locals {
        let want_area = inner_w * inner_h * (c.members.len() as f64 / total_nodes);
        let mut h = (want_area / c.aspect).sqrt();
        let mut w = c.aspect * h;
        if w > inner_w {
            w = inner_w;
            h = w / c.aspect;
        }
        w = w.max(30.0);
        h = h.max(30.0);
        desired.push((w, h));
    }
    let pack = |scale: f64| -> (Vec<(f64, f64, f64, f64)>, f64) {
        let mut placed: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(locals.len());
        let (mut x, mut y, mut row_h) = (PAD, PAD, 0.0f64);
        for &(dw, dh) in &desired {
            let (w, h) = (dw * scale, dh * scale);
            if x + w > W - PAD {
                x = PAD;
                y += row_h + GUTTER;
                row_h = 0.0;
            }
            placed.push((x, y, w, h));
            x += w + GUTTER;
            row_h = row_h.max(h);
        }
        (placed, y + row_h - PAD)
    };
    let mut scale = 1.0f64;
    let (mut boxes, mut total_h) = pack(scale);
    for _ in 0..3 {
        if total_h <= 0.0 || (total_h - inner_h).abs() < 2.0 {
            break;
        }
        let next = (scale * inner_h / total_h).clamp(0.2, 2.4);
        if (next - scale).abs() < 0.01 {
            break;
        }
        scale = next;
        (boxes, total_h) = pack(scale);
        if total_h > inner_h {
            scale *= inner_h / total_h;
            (boxes, total_h) = pack(scale);
            break;
        }
    }
    // Stretch the packed rows to fill the stage height (positions only;
    // letterboxing below preserves each component's aspect).
    if total_h > 1.0 {
        let sy = (inner_h / total_h).clamp(0.5, 2.0);
        for b in &mut boxes {
            b.1 = PAD + (b.1 - PAD) * sy;
            b.3 *= sy;
        }
    }

    let mut final_pos = vec![(0.0f64, 0.0f64); n];
    for (ci, comp) in locals.iter().enumerate() {
        let (bx, by, bw, bh) = boxes[ci];
        for (li, &gi) in comp.members.iter().enumerate() {
            let (ux, uy) = comp.unit[li];
            final_pos[gi] = (bx + ux * bw, by + uy * bh);
        }
    }

    // Ghost tethers: place each ghost near its (first) live neighbour.
    let mut ghost_count: HashMap<usize, usize> = HashMap::new();
    for (gi, spec) in sorted.iter().enumerate() {
        if !spec.ghost {
            continue;
        }
        let neighbour = out_edges.iter().find_map(|edge| {
            if edge.source == spec.id {
                id_to_idx.get(edge.target.as_str()).copied()
            } else if edge.target == spec.id {
                id_to_idx.get(edge.source.as_str()).copied()
            } else {
                None
            }
        });
        let (nx, ny) = neighbour.map_or((24.0, 24.0), |k| final_pos[k]);
        let anchor = neighbour.unwrap_or(0);
        let idx_here = ghost_count.entry(anchor).or_insert(0);
        let angle = unit(spec.id.as_str()) * std::f64::consts::TAU + (*idx_here as f64) * 0.9;
        *idx_here += 1;
        let dist = 26.0;
        final_pos[gi] = (
            (nx + angle.cos() * dist).clamp(14.0, W - 14.0),
            (ny + angle.sin() * dist).clamp(14.0, H - 14.0),
        );
    }

    let nodes_out = sorted
        .iter()
        .enumerate()
        .map(|(i, spec)| GraphNode {
            id: spec.id.clone(),
            path: spec.path.clone(),
            title: spec.title.clone(),
            folder: folder_of(&spec.path),
            x: (final_pos[i].0 * 100.0).round() / 100.0,
            y: (final_pos[i].1 * 100.0).round() / 100.0,
            stale: spec.stale,
            ghost: spec.ghost,
            community: spec.community.clone(),
            community_label: spec.community_label.clone(),
        })
        .collect();

    Graph {
        nodes: nodes_out,
        edges: out_edges,
    }
}

/// Fruchterman–Reingold on the normalized unit area with weighted springs.
fn layout(pos: &mut [(f64, f64)], edges: &[(usize, usize, f64)]) {
    let n = pos.len();
    if n == 0 {
        return;
    }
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

        for &(a, b, w) in edges {
            let dx = pos[a].0 - pos[b].0;
            let dy = pos[a].1 - pos[b].1;
            let d = (dx * dx + dy * dy).sqrt().max(1e-6);
            let f = w * d * d / k;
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
            community: None,
            community_label: None,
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
    fn disconnected_components_stay_in_viewbox() {
        let nodes = vec![
            spec("a1", "a1.md", false),
            spec("a2", "a2.md", false),
            spec("b1", "b1.md", false),
            spec("b2", "b2.md", false),
        ];
        let edges = vec![
            edge("a1", "a2", "explicit", "link"),
            edge("b1", "b2", "explicit", "link"),
        ];
        let g1 = build_layered(&nodes, &edges);
        let g2 = build_layered(&nodes, &edges);
        assert_eq!(g1.nodes.len(), 4);
        for (x, y) in g1.nodes.iter().zip(g2.nodes.iter()) {
            assert_eq!(
                (x.x, x.y),
                (y.x, y.y),
                "packed layout must be deterministic"
            );
            assert!(x.x >= 0.0 && x.x <= W && x.y >= 0.0 && x.y <= H);
        }
    }

    #[test]
    fn ghost_stays_tethered_near_its_source() {
        let nodes = vec![spec("a", "a.md", false), spec("ghost:x", "x.md", true)];
        let edges = vec![edge("a", "ghost:x", "explicit", "link")];
        let g = build_layered(&nodes, &edges);
        let a = g.nodes.iter().find(|n| n.id == "a").unwrap();
        let gh = g.nodes.iter().find(|n| n.ghost).unwrap();
        let dist = ((a.x - gh.x).powi(2) + (a.y - gh.y).powi(2)).sqrt();
        assert!(dist < 80.0, "ghost too far from source: {dist}");
        assert!(gh.x >= 0.0 && gh.x <= W && gh.y >= 0.0 && gh.y <= H);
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
