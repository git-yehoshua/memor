//! Deterministic graph layout for the local web UI (`/api/graph`).
//!
//! Positions are a pure function of the node/edge structure. All live notes
//! lay out per connected component (weighted springs), then pack the
//! components as rigid bodies inside the zone; orphans sit in a periphery
//! band. Ghost targets are tethered to
//! their source note. The same vault yields the same picture on every
//! reload, resize, and theme change. Callers cache the result by a
//! structure hash.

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
    /// True 3D layout position for the client's orbit view (the 2D layout
    /// above is untouched; x3/y3/z3 are additive).
    pub x3: f64,
    pub y3: f64,
    pub z3: f64,
    pub stale: bool,
    pub ghost: bool,
    pub tags: Vec<String>,
    /// Degrees in the *visible* (post-filter, post-dedup) projection, so
    /// node sizing stays explainable when layers are hidden.
    pub in_degree: usize,
    pub out_degree: usize,
    pub degree: usize,
    /// Note mtime (RFC 3339) for grace-expiry scheduling in the client.
    pub updated_at: Option<String>,
    /// True when the node is shown only because of the grace window.
    pub grace: bool,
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
    pub tags: Vec<String>,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Set by `project()` when the node is kept only by the grace window.
    pub grace: bool,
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
/// Connected notes are laid out inside this inset stage rect; orphan notes
/// (degree 0 in the visible projection) are placed in the band between the
/// outer padding and this rect, so a majority-orphan vault cannot push the
/// connected graph out of the centre or define the fit bounding box.
const ZONE_INSET: f64 = 118.0;
const BAND_INSET: f64 = 74.0;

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
            tags: n.tags.clone(),
            updated_at: Some(n.updated_at),
            grace: false,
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
        "citation" => 0.5,
        "lexical" => 0.333,
        // Audit ratio 3 : 1 : 0.3, normalized to explicit = 1.
        "semantic" => match e.kind.as_str() {
            "overlap" => 0.13,
            "weak" => 0.04,
            _ => 0.1,
        },
        _ => 0.1,
    };
    (base * e.weight.clamp(0.05, 1.5)).max(0.01)
}

/// Lay out live notes plus ghosts: connected notes share one global force
/// layout (weighted springs, pairwise repulsion) centred in the stage,
/// orphan notes are placed deterministically in a periphery band, and
/// ghosts are tethered near their source note.
pub fn build_layered(nodes: &[NodeSpec], edges: &[EdgeSpec]) -> Graph {
    build_layered_sized(nodes, edges, W, H)
}

/// Same as [`build_layered`] with an explicit stage size (world units), so
/// the client can request a screen-shaped layout instead of the default
/// 1000x700. Insets scale down on short stages.
pub fn build_layered_sized(nodes: &[NodeSpec], edges: &[EdgeSpec], w: f64, h: f64) -> Graph {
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
        // Explicit links are directed: a->b and b->a are distinct edges
        // (arrows are meaningful there). Derived layers are symmetric by
        // construction, so they dedup on the unordered pair.
        let key = if e.layer == "explicit" {
            (a, b, e.layer.as_str(), e.kind.as_str())
        } else {
            (lo, hi, e.layer.as_str(), e.kind.as_str())
        };
        if !seen.insert(key) {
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

    // Visible-projection degrees decide the zone: connected notes get the
    // force layout in the centre, orphans get the periphery band. (Running
    // one global simulation over an orphan-majority graph exiles the
    // clusters to the edges: free particles settle on the boundary.)
    let mut deg = vec![0usize; n];
    for e in &out_edges {
        if let (Some(&s), Some(&tg)) = (
            id_to_idx.get(e.source.as_str()),
            id_to_idx.get(e.target.as_str()),
        ) {
            deg[s] += 1;
            deg[tg] += 1;
        }
    }
    let connected: Vec<usize> = live_idx.iter().copied().filter(|&gi| deg[gi] > 0).collect();
    let orphans: Vec<usize> = live_idx
        .iter()
        .copied()
        .filter(|&gi| deg[gi] == 0)
        .collect();

    let mut final_pos = vec![(0.0f64, 0.0f64); n];
    let mut pos3 = vec![(0.0f64, 0.0f64, 0.0f64); n];
    let zone_inset = ZONE_INSET.min(h * 0.18).max(PAD);
    let inset = if orphans.is_empty() { PAD } else { zone_inset };
    // Connected components over live springs (shared by 2D and 3D layouts).
    let comps: Vec<Vec<usize>> = {
        let conn_set: HashSet<usize> = connected.iter().copied().collect();
        let mut parent: Vec<usize> = vec![0; n];
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                let nxt = p[x];
                p[x] = p[nxt];
                x = nxt;
            }
            x
        }
        for &gi in &connected {
            parent[gi] = gi;
        }
        for &(a, b, _) in &spring {
            if conn_set.contains(&a) && conn_set.contains(&b) {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                if ra != rb {
                    parent[rb] = ra;
                }
            }
        }
        let mut comp_map: HashMap<usize, Vec<usize>> = HashMap::new();
        for &gi in &connected {
            let r = find(&mut parent, gi);
            comp_map.entry(r).or_default().push(gi);
        }
        let mut comps: Vec<Vec<usize>> = comp_map.into_values().collect();
        for c in &mut comps {
            c.sort();
        }
        comps.sort_by_key(|c| c.first().copied().unwrap_or(0));
        comps
    };

    if !connected.is_empty() {
        // Two-level layout (audit P1 "islands tray", without shelf tiles):
        // 1) lay out each connected component on its own with FR;
        // 2) pack the components as rigid bodies by their bounding circles
        //    inside the zone rect. Components therefore distribute across
        //    the centre by size instead of being exiled to the zone walls
        //    by a global box force, and no component is stretched to fill
        //    a tile.
        struct CompLayout {
            members: Vec<usize>,
            // Unit positions (max span == 1.0, centred on 0), pre-scale.
            unit: Vec<(f64, f64)>,
            span_x: f64,
            span_y: f64,
            radius: f64,
        }
        let mut layouts: Vec<CompLayout> = Vec::new();
        let mut edge_unit_sum = 0.0f64;
        let mut edge_unit_n = 0usize;
        for members in comps.iter().cloned() {
            let m = members.len();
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
            let mut pos: Vec<(f64, f64)> = (0..m)
                .map(|i| {
                    let angle = std::f64::consts::TAU * (i as f64) / (m as f64);
                    let r = 0.35 + 0.05 * unit(sorted[members[i]].id.as_str());
                    (r * angle.cos(), r * angle.sin())
                })
                .collect();
            if m > 1 {
                layout(&mut pos, &ledges);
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
            let s = 1.0 / span_x.max(span_y).max(1e-9);
            let cx = (minx + maxx) / 2.0;
            let cy = (miny + maxy) / 2.0;
            let unit_pos: Vec<(f64, f64)> = pos
                .iter()
                .map(|(x, y)| ((x - cx) * s, (y - cy) * s))
                .collect();
            for &(la, lb, _) in &ledges {
                let d = ((unit_pos[la].0 - unit_pos[lb].0).powi(2)
                    + (unit_pos[la].1 - unit_pos[lb].1).powi(2))
                .sqrt();
                edge_unit_sum += d;
                edge_unit_n += 1;
            }
            layouts.push(CompLayout {
                members,
                unit: unit_pos,
                span_x: span_x * s,
                span_y: span_y * s,
                radius: 0.0,
            });
        }

        let zone_x0 = inset;
        let zone_y0 = inset;
        let zone_x1 = w - inset;
        let zone_y1 = h - inset;
        let zone_w = zone_x1 - zone_x0;
        let zone_h = zone_y1 - zone_y0;
        let zone_cx = (zone_x0 + zone_x1) / 2.0;
        let zone_cy = (zone_y0 + zone_y1) / 2.0;

        let centroids: Vec<(f64, f64)> = if layouts.len() == 1 {
            // Single component: fill the zone aspect-preserved (no packing).
            let lay = &layouts[0];
            let sx = if lay.span_x > 1e-9 {
                zone_w / lay.span_x
            } else {
                f64::INFINITY
            };
            let sy = if lay.span_y > 1e-9 {
                zone_h / lay.span_y
            } else {
                f64::INFINITY
            };
            let scale = sx.min(sy).min(1e9);
            let scale = if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            };
            for (li, &gi) in lay.members.iter().enumerate() {
                let (ux, uy) = lay.unit[li];
                final_pos[gi] = (zone_cx + ux * scale, zone_cy + uy * scale);
            }
            Vec::new()
        } else {
            // Common internal scale: average edge length ~= 84 stage units.
            let avg_edge = if edge_unit_n > 0 {
                edge_unit_sum / edge_unit_n as f64
            } else {
                0.2
            };
            let mut scale = 84.0 / avg_edge.max(1e-6);
            for lay in &mut layouts {
                lay.radius = (0.5 * scale * lay.span_x.max(lay.span_y)).max(18.0) + 10.0;
            }
            // Shrink uniformly if the bounding circles exceed the zone area.
            let area: f64 = layouts
                .iter()
                .map(|l| std::f64::consts::PI * l.radius * l.radius)
                .sum();
            let zone_area = zone_w * zone_h;
            if area > 0.92 * zone_area {
                let shrink = (0.92 * zone_area / area).sqrt();
                scale *= shrink;
                for lay in &mut layouts {
                    lay.radius *= shrink;
                }
            }
            // Deterministic phyllotaxis seed, largest first.
            let mut order: Vec<usize> = (0..layouts.len()).collect();
            order.sort_by(|&a, &b| {
                layouts[b]
                    .radius
                    .partial_cmp(&layouts[a].radius)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| layouts[a].members[0].cmp(&layouts[b].members[0]))
            });
            let mut cents: Vec<(f64, f64)> = vec![(zone_cx, zone_cy); layouts.len()];
            let step = (zone_area / layouts.len().max(1) as f64).sqrt() * 0.55;
            for (rank, &ci) in order.iter().enumerate() {
                let ang = rank as f64 * 2.399963;
                let rad = ((rank as f64) + 0.5).sqrt() * step;
                cents[ci] = (zone_cx + ang.cos() * rad, zone_cy + ang.sin() * rad);
            }
            // Push-apart packing with zone clamping (damped, fixed iterations).
            for _ in 0..260 {
                for i in 0..layouts.len() {
                    for j in (i + 1)..layouts.len() {
                        let (ax, ay) = cents[i];
                        let (bx, by) = cents[j];
                        let dx = bx - ax;
                        let dy = by - ay;
                        let d = (dx * dx + dy * dy).sqrt();
                        let min_d = layouts[i].radius + layouts[j].radius + 12.0;
                        if d < min_d {
                            let (ux, uy) = if d > 1e-6 {
                                (dx / d, dy / d)
                            } else {
                                let a = unit(sorted[layouts[i].members[0]].id.as_str())
                                    * std::f64::consts::TAU;
                                (a.cos(), a.sin())
                            };
                            let push = (min_d - d) * 0.25;
                            cents[i] = (ax - ux * push, ay - uy * push);
                            cents[j] = (bx + ux * push, by + uy * push);
                        }
                    }
                }
                for ci in 0..layouts.len() {
                    let r = layouts[ci].radius;
                    let (mut x, mut y) = cents[ci];
                    x += (zone_cx - x) * 0.002;
                    y += (zone_cy - y) * 0.002;
                    x = if zone_w > 2.0 * r {
                        x.clamp(zone_x0 + r, zone_x1 - r)
                    } else {
                        zone_cx
                    };
                    y = if zone_h > 2.0 * r {
                        y.clamp(zone_y0 + r, zone_y1 - r)
                    } else {
                        zone_cy
                    };
                    cents[ci] = (x, y);
                }
            }
            // Apply rigid transforms.
            for (ci, lay) in layouts.iter().enumerate() {
                let (cx, cy) = cents[ci];
                for (li, &gi) in lay.members.iter().enumerate() {
                    let (ux, uy) = lay.unit[li];
                    final_pos[gi] = (
                        (cx + ux * scale).clamp(8.0, w - 8.0),
                        (cy + uy * scale).clamp(8.0, h - 8.0),
                    );
                }
            }
            cents
        };
        let _ = centroids;
    }

    // True 3D layout for the client's orbit view: per-component 3D FR, then
    // rigid-body packing of bounding spheres in the zone volume. Additive:
    // the 2D layout above is untouched.
    if !connected.is_empty() {
        struct Comp3 {
            members: Vec<usize>,
            unit: Vec<(f64, f64, f64)>,
            span_x: f64,
            span_y: f64,
            span_z: f64,
            radius: f64,
        }
        let mut layouts3: Vec<Comp3> = Vec::new();
        let (mut esum3, mut en3) = (0.0f64, 0usize);
        for members in comps.iter().cloned() {
            let m = members.len();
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
            let mut pos: Vec<(f64, f64, f64)> = if m == 1 {
                vec![(0.0, 0.0, 0.0)]
            } else {
                (0..m)
                    .map(|i| {
                        let y = 1.0 - 2.0 * ((i as f64) + 0.5) / (m as f64);
                        let r = (1.0 - y * y).max(0.0).sqrt();
                        let th = (i as f64) * 2.399963;
                        (th.cos() * r * 0.4, y * 0.4, th.sin() * r * 0.4)
                    })
                    .collect()
            };
            if m > 1 {
                layout3d(&mut pos, &ledges);
            }
            let (mut minx, mut maxx) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut miny, mut maxy) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut minz, mut maxz) = (f64::INFINITY, f64::NEG_INFINITY);
            for (x, y, z) in &pos {
                minx = minx.min(*x);
                maxx = maxx.max(*x);
                miny = miny.min(*y);
                maxy = maxy.max(*y);
                minz = minz.min(*z);
                maxz = maxz.max(*z);
            }
            let span_x = maxx - minx;
            let span_y = maxy - miny;
            let span_z = maxz - minz;
            let s = 1.0 / span_x.max(span_y).max(span_z).max(1e-9);
            let (cx, cy, cz) = (
                (minx + maxx) / 2.0,
                (miny + maxy) / 2.0,
                (minz + maxz) / 2.0,
            );
            let unit_pos: Vec<(f64, f64, f64)> = pos
                .iter()
                .map(|(x, y, z)| ((x - cx) * s, (y - cy) * s, (z - cz) * s))
                .collect();
            for &(la, lb, _) in &ledges {
                let d = ((unit_pos[la].0 - unit_pos[lb].0).powi(2)
                    + (unit_pos[la].1 - unit_pos[lb].1).powi(2)
                    + (unit_pos[la].2 - unit_pos[lb].2).powi(2))
                .sqrt();
                esum3 += d;
                en3 += 1;
            }
            layouts3.push(Comp3 {
                members,
                unit: unit_pos,
                span_x: span_x * s,
                span_y: span_y * s,
                span_z: span_z * s,
                radius: 0.0,
            });
        }

        let (zx0, zy0) = (inset, inset);
        let (zx1, zy1) = (w - inset, h - inset);
        let (zcx, zcy) = (w / 2.0, h / 2.0);
        let depth_d = (h * 0.9).min(w * 0.6);
        if layouts3.len() == 1 {
            let lay = &layouts3[0];
            let sx = if lay.span_x > 1e-9 {
                (zx1 - zx0) / lay.span_x
            } else {
                f64::INFINITY
            };
            let sy = if lay.span_y > 1e-9 {
                (zy1 - zy0) / lay.span_y
            } else {
                f64::INFINITY
            };
            let sz = if lay.span_z > 1e-9 {
                depth_d / lay.span_z
            } else {
                f64::INFINITY
            };
            let scale = sx.min(sy).min(sz).min(1e9);
            let scale = if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            };
            for (li, &gi) in lay.members.iter().enumerate() {
                let (ux, uy, uz) = lay.unit[li];
                pos3[gi] = (zcx + ux * scale, zcy + uy * scale, uz * scale);
            }
        } else {
            let avg3 = if en3 > 0 { esum3 / en3 as f64 } else { 0.2 };
            let mut scale3 = 84.0 / avg3.max(1e-6);
            for lay in &mut layouts3 {
                lay.radius =
                    (0.5 * scale3 * lay.span_x.max(lay.span_y).max(lay.span_z)).max(18.0) + 10.0;
            }
            let vol: f64 = layouts3
                .iter()
                .map(|l| 4.0 / 3.0 * std::f64::consts::PI * l.radius.powi(3))
                .sum();
            let zone_vol = (zx1 - zx0) * (zy1 - zy0) * depth_d;
            if vol > 0.55 * zone_vol && vol > 0.0 {
                let shrink = (0.55 * zone_vol / vol).powf(1.0 / 3.0);
                scale3 *= shrink;
                for lay in &mut layouts3 {
                    lay.radius *= shrink;
                }
            }
            let mut order3: Vec<usize> = (0..layouts3.len()).collect();
            order3.sort_by(|&a, &b| {
                layouts3[b]
                    .radius
                    .partial_cmp(&layouts3[a].radius)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| layouts3[a].members[0].cmp(&layouts3[b].members[0]))
            });
            let mut cents3: Vec<(f64, f64, f64)> = vec![(zcx, zcy, 0.0); layouts3.len()];
            let nc3 = layouts3.len().max(1) as f64;
            let step3 = (zone_vol / nc3).powf(1.0 / 3.0) * 0.9;
            for (rank, &ci) in order3.iter().enumerate() {
                if rank == 0 {
                    cents3[ci] = (zcx, zcy, 0.0);
                    continue;
                }
                let y = 1.0 - 2.0 * ((rank as f64) + 0.5) / nc3;
                let r = (1.0 - y * y).max(0.0).sqrt();
                let th = (rank as f64) * 2.399963;
                let dist = (rank as f64).sqrt() * step3;
                cents3[ci] = (
                    zcx + th.cos() * r * dist,
                    zcy + y * dist,
                    th.sin() * r * dist,
                );
            }
            for _ in 0..260 {
                for i in 0..layouts3.len() {
                    for j in (i + 1)..layouts3.len() {
                        let (ax, ay, az) = cents3[i];
                        let (bx, by, bz) = cents3[j];
                        let (dx, dy, dz) = (bx - ax, by - ay, bz - az);
                        let d = (dx * dx + dy * dy + dz * dz).sqrt();
                        let min_d = layouts3[i].radius + layouts3[j].radius + 12.0;
                        if d < min_d {
                            let (ux, uy, uz) = if d > 1e-6 {
                                (dx / d, dy / d, dz / d)
                            } else {
                                let a = unit(sorted[layouts3[i].members[0]].id.as_str())
                                    * std::f64::consts::TAU;
                                (a.cos(), 0.3, a.sin())
                            };
                            let push = (min_d - d) * 0.25;
                            cents3[i] = (ax - ux * push, ay - uy * push, az - uz * push);
                            cents3[j] = (bx + ux * push, by + uy * push, bz + uz * push);
                        }
                    }
                }
                for ci in 0..layouts3.len() {
                    let r = layouts3[ci].radius;
                    let (mut x, mut y, mut z) = cents3[ci];
                    x += (zcx - x) * 0.002;
                    y += (zcy - y) * 0.002;
                    z += (0.0 - z) * 0.002;
                    x = if (zx1 - zx0) > 2.0 * r {
                        x.clamp(zx0 + r, zx1 - r)
                    } else {
                        zcx
                    };
                    y = if (zy1 - zy0) > 2.0 * r {
                        y.clamp(zy0 + r, zy1 - r)
                    } else {
                        zcy
                    };
                    z = if depth_d > 2.0 * r {
                        z.clamp(-depth_d / 2.0 + r, depth_d / 2.0 - r)
                    } else {
                        0.0
                    };
                    cents3[ci] = (x, y, z);
                }
            }
            for (ci, lay) in layouts3.iter().enumerate() {
                let (cx, cy, cz) = cents3[ci];
                for (li, &gi) in lay.members.iter().enumerate() {
                    let (ux, uy, uz) = lay.unit[li];
                    pos3[gi] = (
                        (cx + ux * scale3).clamp(8.0, w - 8.0),
                        (cy + uy * scale3).clamp(8.0, h - 8.0),
                        cz + uz * scale3,
                    );
                }
            }
        }
    }

    if connected.is_empty() && !orphans.is_empty() {
        // All-orphan vault: a deterministic jittered grid over the stage.
        let m = orphans.len();
        let cols = (((m as f64) * w / h).sqrt().ceil() as usize).max(1);
        let rows = m.div_ceil(cols);
        let cell_w = (w - 2.0 * PAD) / cols as f64;
        let cell_h = (h - 2.0 * PAD) / rows as f64;
        for (i, &gi) in orphans.iter().enumerate() {
            let id = sorted[gi].id.as_str();
            let jx = (unit(id) - 0.5) * cell_w * 0.3;
            let jy = (unit(&format!("{id}#y")) - 0.5) * cell_h * 0.3;
            final_pos[gi] = (
                (PAD + cell_w * ((i % cols) as f64 + 0.5) + jx).clamp(PAD, w - PAD),
                (PAD + cell_h * ((i / cols) as f64 + 0.5) + jy).clamp(PAD, h - PAD),
            );
        }
    } else if !orphans.is_empty() {
        // Walk the mid-band rectangle perimeter clockwise from the top-left,
        // evenly spaced by arc length, with a small deterministic radial
        // jitter so the band does not read as a perfect rectangle.
        let band_inset = BAND_INSET.min(h * 0.12).max(40.0);
        let (bx0, by0) = (band_inset, band_inset);
        let (bx1, by1) = (w - band_inset, h - band_inset);
        let top_w = bx1 - bx0;
        let right_h = by1 - by0;
        let per = 2.0 * (top_w + right_h);
        let m = orphans.len() as f64;
        for (i, &gi) in orphans.iter().enumerate() {
            let arc_j = (unit(&format!("{}#arc", sorted[gi].id)) - 0.5) * (per / m) * 0.7;
            let d = (((i as f64) + 0.5) / m * per + arc_j) % per;
            let (mut x, mut y) = if d < top_w {
                (bx0 + d, by0)
            } else if d < top_w + right_h {
                (bx1, by0 + (d - top_w))
            } else if d < 2.0 * top_w + right_h {
                (bx1 - (d - top_w - right_h), by1)
            } else {
                (bx0, by1 - (d - 2.0 * top_w - right_h))
            };
            let j = (unit(sorted[gi].id.as_str()) - 0.5) * 52.0;
            let (cx, cy) = (w / 2.0 - x, h / 2.0 - y);
            let len = (cx * cx + cy * cy).sqrt().max(1.0);
            x += cx / len * j;
            y += cy / len * j;
            final_pos[gi] = (x.clamp(12.0, w - 12.0), y.clamp(12.0, h - 12.0));
        }
    }

    for &gi in &orphans {
        let id = sorted[gi].id.as_str();
        pos3[gi] = (final_pos[gi].0, final_pos[gi].1, (unit(id) - 0.5) * 160.0);
    }

    // Ghost tethers: place each ghost near its (first) live neighbour.
    let mut ghost_count: HashMap<usize, usize> = HashMap::new();
    for (gi, spec) in sorted.iter().enumerate() {
        if !spec.ghost {
            continue;
        }
        let neighbour = out_edges
            .iter()
            .filter_map(|edge| {
                if edge.source == spec.id {
                    id_to_idx.get(edge.target.as_str()).copied()
                } else if edge.target == spec.id {
                    id_to_idx.get(edge.source.as_str()).copied()
                } else {
                    None
                }
            })
            .find(|&k| !sorted[k].ghost)
            .or_else(|| {
                out_edges.iter().find_map(|edge| {
                    if edge.source == spec.id {
                        id_to_idx.get(edge.target.as_str()).copied()
                    } else if edge.target == spec.id {
                        id_to_idx.get(edge.source.as_str()).copied()
                    } else {
                        None
                    }
                })
            });
        let (nx, ny) = neighbour.map_or((24.0, 24.0), |k| final_pos[k]);
        let anchor = neighbour.unwrap_or(0);
        let idx_here = ghost_count.entry(anchor).or_insert(0);
        let angle = unit(spec.id.as_str()) * std::f64::consts::TAU + (*idx_here as f64) * 0.9;
        *idx_here += 1;
        let dist = 26.0;
        final_pos[gi] = (
            (nx + angle.cos() * dist).clamp(14.0, w - 14.0),
            (ny + angle.sin() * dist).clamp(14.0, h - 14.0),
        );
        pos3[gi] = match neighbour {
            Some(k) => {
                let hx = unit(spec.id.as_str()) - 0.5;
                let hy = unit(&format!("{}#y", spec.id)) - 0.5;
                let hz = unit(&format!("{}#z", spec.id)) - 0.5;
                let len = (hx * hx + hy * hy + hz * hz).sqrt().max(1e-6);
                (
                    pos3[k].0 + hx / len * 30.0,
                    pos3[k].1 + hy / len * 30.0,
                    pos3[k].2 + hz / len * 30.0,
                )
            }
            None => (final_pos[gi].0, final_pos[gi].1, 0.0),
        };
    }

    let mut indeg = vec![0usize; n];
    let mut outdeg = vec![0usize; n];
    for e in &out_edges {
        if let (Some(&s), Some(&tg)) = (
            id_to_idx.get(e.source.as_str()),
            id_to_idx.get(e.target.as_str()),
        ) {
            outdeg[s] += 1;
            indeg[tg] += 1;
        }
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
            x3: (pos3[i].0 * 100.0).round() / 100.0,
            y3: (pos3[i].1 * 100.0).round() / 100.0,
            z3: (pos3[i].2 * 100.0).round() / 100.0,
            stale: spec.stale,
            ghost: spec.ghost,
            tags: spec.tags.clone(),
            in_degree: indeg[i],
            out_degree: outdeg[i],
            degree: indeg[i] + outdeg[i],
            updated_at: spec.updated_at.map(|u| u.to_rfc3339()),
            grace: spec.grace,
            community: spec.community.clone(),
            community_label: spec.community_label.clone(),
        })
        .collect();

    Graph {
        nodes: nodes_out,
        edges: out_edges,
    }
}

/// Direction for local-graph expansion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalDir {
    #[default]
    Both,
    In,
    Out,
}

/// Server-side projection constraints for `/api/graph`. `layers` names are
/// `explicit`, `citation`, `lexical`, `semantic` (semantic kind != `weak`), and
/// `weak` (semantic kind == `weak`); `None` keeps every layer.
#[derive(Clone, Debug)]
pub struct ProjectionQuery {
    pub layers: Option<HashSet<String>>,
    pub include_ghosts: bool,
    pub include_orphans: bool,
    pub q: Option<String>,
    /// Centre note id or path for a bounded local graph (BFS).
    pub local: Option<String>,
    pub depth: usize,
    pub dir: LocalDir,
    /// When orphans are hidden, keep orphans updated within this many
    /// minutes (new / just-edited notes light up instead of vanishing).
    pub grace_minutes: u32,
}

impl Default for ProjectionQuery {
    fn default() -> Self {
        ProjectionQuery {
            layers: None,
            include_ghosts: true,
            include_orphans: true,
            q: None,
            local: None,
            depth: 1,
            dir: LocalDir::Both,
            grace_minutes: 0,
        }
    }
}

fn layer_included(layers: &Option<HashSet<String>>, e: &EdgeSpec) -> bool {
    let Some(set) = layers else { return true };
    let name = if e.layer == "semantic" && e.kind == "weak" {
        "weak"
    } else {
        e.layer.as_str()
    };
    set.contains(name)
}

/// Apply layer/ghost/orphan/search/local filters to a graph projection.
/// Filters run before layout, so hidden nodes exert no force and degrees
/// computed later by [`build_layered`] describe the visible graph only.
/// Links through hidden nodes are removed, not collapsed.
pub fn project(
    nodes: &[NodeSpec],
    edges: &[EdgeSpec],
    query: &ProjectionQuery,
) -> (Vec<NodeSpec>, Vec<EdgeSpec>) {
    let mut keep: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let mut fedges: Vec<EdgeSpec> = edges
        .iter()
        .filter(|e| layer_included(&query.layers, e))
        .cloned()
        .collect();

    if !query.include_ghosts {
        let ghosts: HashSet<&str> = nodes
            .iter()
            .filter(|n| n.ghost)
            .map(|n| n.id.as_str())
            .collect();
        keep.retain(|id| !ghosts.contains(id));
    }
    // Prune ghosts left with no incident edge by the filters above.
    {
        let incident: HashSet<&str> = fedges
            .iter()
            .flat_map(|e| [e.source.as_str(), e.target.as_str()])
            .collect();
        for nd in nodes {
            if nd.ghost && !incident.contains(nd.id.as_str()) {
                keep.remove(nd.id.as_str());
            }
        }
    }
    let mut graced: HashSet<&str> = HashSet::new();
    if !query.include_orphans {
        let mut deg: HashMap<&str, usize> = HashMap::new();
        for e in &fedges {
            *deg.entry(e.source.as_str()).or_default() += 1;
            *deg.entry(e.target.as_str()).or_default() += 1;
        }
        let cutoff = if query.grace_minutes > 0 {
            Some(
                chrono::Utc::now()
                    - chrono::Duration::minutes(i64::from(query.grace_minutes.min(120))),
            )
        } else {
            None
        };
        for nd in nodes {
            if nd.ghost || deg.get(nd.id.as_str()).copied().unwrap_or(0) > 0 {
                continue;
            }
            let recent = cutoff.zip(nd.updated_at).is_some_and(|(c, u)| u >= c);
            if recent {
                graced.insert(nd.id.as_str());
            } else {
                keep.remove(nd.id.as_str());
            }
        }
    }
    if let Some(q) = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let needle = q.to_lowercase();
        let matches = |nd: &NodeSpec| {
            nd.title.to_lowercase().contains(&needle)
                || nd.path.to_lowercase().contains(&needle)
                || nd.tags.iter().any(|tg| tg.to_lowercase().contains(&needle))
        };
        let hit: HashSet<&str> = nodes
            .iter()
            .filter(|nd| matches(nd))
            .map(|n| n.id.as_str())
            .collect();
        keep.retain(|id| hit.contains(id));
    }
    if let Some(local) = query.local.as_deref().filter(|s| !s.trim().is_empty()) {
        let centre = nodes
            .iter()
            .find(|n| n.id == local)
            .or_else(|| nodes.iter().find(|n| n.path == local));
        let Some(centre) = centre else {
            return (Vec::new(), Vec::new());
        };
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in &fedges {
            if !keep.contains(e.source.as_str()) || !keep.contains(e.target.as_str()) {
                continue;
            }
            match query.dir {
                LocalDir::Both | LocalDir::Out => {
                    adj.entry(e.source.as_str())
                        .or_default()
                        .push(e.target.as_str());
                }
                _ => {}
            }
            match query.dir {
                LocalDir::Both | LocalDir::In => {
                    adj.entry(e.target.as_str())
                        .or_default()
                        .push(e.source.as_str());
                }
                _ => {}
            }
        }
        let mut dist: HashMap<&str, usize> = HashMap::new();
        dist.insert(centre.id.as_str(), 0);
        let mut frontier = vec![centre.id.as_str()];
        for _ in 0..query.depth {
            let mut next = Vec::new();
            for cur in frontier {
                if let Some(nbs) = adj.get(cur) {
                    for nb in nbs {
                        if !dist.contains_key(nb) {
                            dist.insert(nb, dist.len());
                            next.push(*nb);
                        }
                    }
                }
            }
            frontier = next;
        }
        keep.retain(|id| dist.contains_key(id));
    }

    fedges.retain(|e| keep.contains(e.source.as_str()) && keep.contains(e.target.as_str()));
    let mut fnodes: Vec<NodeSpec> = nodes
        .iter()
        .filter(|n| keep.contains(n.id.as_str()))
        .cloned()
        .collect();
    if !graced.is_empty() {
        for n in &mut fnodes {
            if graced.contains(n.id.as_str()) {
                n.grace = true;
            }
        }
    }
    (fnodes, fedges)
}

/// Fruchterman-Reingold in 3D (same force model as [`layout`], unit-volume
/// ideal distance): repulsion between every pair, weighted springs, mild
/// centre pull, soft unit-cube box.
fn layout3d(pos: &mut [(f64, f64, f64)], edges: &[(usize, usize, f64)]) {
    let n = pos.len();
    if n == 0 {
        return;
    }
    let k = (1.0 / n as f64).powf(1.0 / 3.0);
    let iters = if n <= 200 {
        320
    } else if n <= 600 {
        220
    } else {
        140
    };
    let mut temp = 0.5f64;

    for _ in 0..iters {
        let mut disp = vec![(0.0f64, 0.0f64, 0.0f64); n];
        for i in 0..n {
            for j in (i + 1)..n {
                let (dx, dy, dz) = (
                    pos[i].0 - pos[j].0,
                    pos[i].1 - pos[j].1,
                    pos[i].2 - pos[j].2,
                );
                let d = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
                let f = k * k / d;
                let (ux, uy, uz) = (dx / d, dy / d, dz / d);
                disp[i].0 += ux * f;
                disp[i].1 += uy * f;
                disp[i].2 += uz * f;
                disp[j].0 -= ux * f;
                disp[j].1 -= uy * f;
                disp[j].2 -= uz * f;
            }
        }
        for &(a, b, wgt) in edges {
            let (dx, dy, dz) = (
                pos[a].0 - pos[b].0,
                pos[a].1 - pos[b].1,
                pos[a].2 - pos[b].2,
            );
            let d = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
            let f = wgt * d * d / k;
            let (ux, uy, uz) = (dx / d, dy / d, dz / d);
            disp[a].0 -= ux * f;
            disp[a].1 -= uy * f;
            disp[a].2 -= uz * f;
            disp[b].0 += ux * f;
            disp[b].1 += uy * f;
            disp[b].2 += uz * f;
        }
        for i in 0..n {
            disp[i].0 -= pos[i].0 * 0.03;
            disp[i].1 -= pos[i].1 * 0.03;
            disp[i].2 -= pos[i].2 * 0.03;
            let bx = pos[i].0.abs() - 0.5;
            if bx > 0.0 {
                disp[i].0 -= pos[i].0.signum() * bx * 3.0;
            }
            let by = pos[i].1.abs() - 0.5;
            if by > 0.0 {
                disp[i].1 -= pos[i].1.signum() * by * 3.0;
            }
            let bz = pos[i].2.abs() - 0.5;
            if bz > 0.0 {
                disp[i].2 -= pos[i].2.signum() * bz * 3.0;
            }
        }
        for i in 0..n {
            let d = (disp[i].0 * disp[i].0 + disp[i].1 * disp[i].1 + disp[i].2 * disp[i].2).sqrt();
            if d > 1e-9 {
                let lim = d.min(temp);
                pos[i].0 += disp[i].0 / d * lim;
                pos[i].1 += disp[i].1 / d * lim;
                pos[i].2 += disp[i].2 / d * lim;
            }
        }
        temp = (temp * 0.99).max(0.001);
    }
}

/// Fruchterman–Reingold on the normalized unit area with weighted springs.
fn layout(pos: &mut [(f64, f64)], edges: &[(usize, usize, f64)]) {
    let n = pos.len();
    if n == 0 {
        return;
    }
    let k = (1.0 / n as f64).sqrt();
    let iters = if n <= 200 {
        320
    } else if n <= 600 {
        220
    } else {
        140
    };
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
            // Soft bounding box around the unit area: without it, pairwise
            // repulsion pushes disconnected components many units apart and
            // the final normalization then shrinks intra-cluster spacing to
            // a knot. Beyond +/-0.5 the pull grows with the overshoot.
            let bx = pos[i].0.abs() - 0.5;
            if bx > 0.0 {
                disp[i].0 -= pos[i].0.signum() * bx * 3.0;
            }
            let by = pos[i].1.abs() - 0.5;
            if by > 0.0 {
                disp[i].1 -= pos[i].1.signum() * by * 3.0;
            }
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
            tags: vec![],
            updated_at: None,
            grace: false,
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
    fn reciprocal_explicit_links_keep_both_directions() {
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
        assert_eq!(g.edges.len(), 2);
        assert!(
            g.edges
                .iter()
                .any(|e| e.source.ends_with("0001") && e.target.ends_with("0002"))
        );
        assert!(
            g.edges
                .iter()
                .any(|e| e.source.ends_with("0002") && e.target.ends_with("0001"))
        );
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
    fn disconnected_components_settle_apart_globally() {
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
        let g = build_layered(&nodes, &edges);
        let at = |id: &str| g.nodes.iter().find(|n| n.id == id).unwrap();
        let (a1, a2, b1, b2) = (at("a1"), at("a2"), at("b1"), at("b2"));
        let ca = ((a1.x + a2.x) / 2.0, (a1.y + a2.y) / 2.0);
        let cb = ((b1.x + b2.x) / 2.0, (b1.y + b2.y) / 2.0);
        let d = ((ca.0 - cb.0).powi(2) + (ca.1 - cb.1).powi(2)).sqrt();
        assert!(d > 80.0, "component centroids too close: {d}");
    }

    #[test]
    fn orphans_spread_instead_of_collapsing() {
        let nodes: Vec<_> = (0..8)
            .map(|i| spec(&format!("o{i}"), &format!("o{i}.md"), false))
            .collect();
        let g = build_layered(&nodes, &[]);
        for i in 0..g.nodes.len() {
            for j in (i + 1)..g.nodes.len() {
                let d = ((g.nodes[i].x - g.nodes[j].x).powi(2)
                    + (g.nodes[i].y - g.nodes[j].y).powi(2))
                .sqrt();
                assert!(d > 20.0, "orphans {i} and {j} too close: {d}");
            }
        }
    }

    #[test]
    fn two_level_layout_realistic_topology_spreads() {
        // Chain + clique + hub/spokes + orphans, ids interleaved so the
        // deterministic circular seed does not pre-group the clusters.
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut seq = 0u32;
        let mut nid = |nodes: &mut Vec<NodeSpec>| {
            seq += 1;
            let id = format!("n{seq:02}");
            nodes.push(spec(&id, &format!("{id}.md"), false));
            id
        };
        let mut chain = Vec::new();
        for _ in 0..10 {
            let id = nid(&mut nodes);
            chain.push(id);
        }
        for w in chain.windows(2) {
            edges.push(edge(&w[0], &w[1], "explicit", "link"));
        }
        let clique_start = nodes.len();
        let mut clique = Vec::new();
        for _ in 0..5 {
            let id = nid(&mut nodes);
            clique.push(id);
        }
        for i in 0..clique.len() {
            for j in (i + 1)..clique.len() {
                let _ = clique_start;
                edges.push(edge(&clique[i], &clique[j], "semantic", "related"));
            }
        }
        let hub = nid(&mut nodes);
        for _ in 0..6 {
            let spoke = nid(&mut nodes);
            edges.push(edge(&hub, &spoke, "explicit", "link"));
        }
        for _ in 0..5 {
            nid(&mut nodes);
        }
        let g = build_layered(&nodes, &edges);
        assert_eq!(g.nodes.len(), nodes.len());
        for n in &g.nodes {
            assert!(
                n.x >= 0.0 && n.x <= W && n.y >= 0.0 && n.y <= H,
                "out of stage: {n:?}"
            );
        }
        // Orphans (the last five created) must sit in the periphery band,
        // outside the connected zone inset.
        for n in g
            .nodes
            .iter()
            .filter(|n| matches!(n.id.as_str(), "n23" | "n24" | "n25" | "n26" | "n27"))
        {
            assert!(
                n.x < ZONE_INSET
                    || n.x > W - ZONE_INSET
                    || n.y < ZONE_INSET
                    || n.y > H - ZONE_INSET,
                "orphan {:?} not in band: ({}, {})",
                n.id,
                n.x,
                n.y
            );
        }
        let conn: Vec<_> = g
            .nodes
            .iter()
            .filter(|n| !matches!(n.id.as_str(), "n23" | "n24" | "n25" | "n26" | "n27"))
            .collect();
        let mut min_d = f64::INFINITY;
        for i in 0..conn.len() {
            for j in (i + 1)..conn.len() {
                let d = ((conn[i].x - conn[j].x).powi(2) + (conn[i].y - conn[j].y).powi(2)).sqrt();
                min_d = min_d.min(d);
            }
        }
        let at = |id: &str| g.nodes.iter().find(|n| n.id == id).unwrap();
        let mut chain_len = 0.0;
        for w in chain.windows(2) {
            let (a, b) = (at(&w[0]), at(&w[1]));
            chain_len += ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
        }
        chain_len /= (chain.len() - 1) as f64;
        eprintln!("min pairwise {min_d:.1} avg chain edge {chain_len:.1}");
        assert!(
            min_d > 25.0,
            "nodes collapsed on top of each other: {min_d}"
        );
        assert!(
            chain_len > 30.0 && chain_len < 300.0,
            "chain knotted or stretched across stage: {chain_len}"
        );
    }

    #[test]
    fn directed_explicit_mixed_with_undirected_derived() {
        let nodes = vec![spec("a", "a.md", false), spec("b", "b.md", false)];
        let edges = vec![
            edge("a", "b", "explicit", "link"),
            edge("b", "a", "explicit", "link"),
            edge("a", "b", "semantic", "related"),
            edge("b", "a", "semantic", "related"),
            edge("a", "b", "explicit", "link"),
        ];
        let g = build_layered(&nodes, &edges);
        assert_eq!(
            g.edges.len(),
            3,
            "2 directed explicit + 1 undirected semantic: {:?}",
            g.edges
        );
    }

    #[test]
    fn visible_degrees_reflect_filtered_projection() {
        let mut hub = spec("hub", "hub.md", false);
        hub.tags = vec!["core".into()];
        let nodes = vec![
            hub,
            spec("a", "a.md", false),
            spec("b", "b.md", false),
            spec("o", "o.md", false),
        ];
        let edges = vec![
            edge("a", "hub", "explicit", "link"),
            edge("b", "hub", "semantic", "related"),
            edge("b", "hub", "semantic", "related"),
        ];
        let q = ProjectionQuery {
            layers: Some(["explicit".to_string()].into_iter().collect()),
            ..Default::default()
        };
        let (pn, pe) = project(&nodes, &edges, &q);
        let g = build_layered(&pn, &pe);
        let hubn = g.nodes.iter().find(|n| n.id == "hub").unwrap();
        assert_eq!(hubn.in_degree, 1);
        assert_eq!(hubn.out_degree, 0);
        assert_eq!(hubn.degree, 1);
        assert_eq!(hubn.tags, vec!["core".to_string()]);
        assert!(g.nodes.iter().find(|n| n.id == "a").unwrap().out_degree == 1);
    }

    #[test]
    fn project_weak_is_separate_from_semantic() {
        let nodes = vec![
            spec("a", "a.md", false),
            spec("b", "b.md", false),
            spec("c", "c.md", false),
        ];
        let edges = vec![
            edge("a", "b", "semantic", "related"),
            edge("a", "c", "semantic", "weak"),
        ];
        let q = ProjectionQuery {
            layers: Some(["semantic".to_string()].into_iter().collect()),
            ..Default::default()
        };
        let (pn, pe) = project(&nodes, &edges, &q);
        assert_eq!(pe.len(), 1);
        assert!(pn.iter().any(|n| n.id == "b"));
        // c lost its only (weak) edge but stays as an orphan: pruning
        // orphans is the separate `include_orphans` flag.
        assert!(pn.iter().any(|n| n.id == "c"));
    }

    #[test]
    fn project_local_depth_and_direction() {
        let mk = |ids: &[&str]| {
            ids.iter()
                .map(|id| spec(id, &format!("{id}.md"), false))
                .collect::<Vec<_>>()
        };
        let nodes = mk(&["a", "b", "c", "d"]);
        let edges = vec![
            edge("a", "b", "explicit", "link"),
            edge("b", "c", "explicit", "link"),
            edge("c", "d", "explicit", "link"),
        ];
        let ids = |dir: LocalDir, depth: usize| {
            let q = ProjectionQuery {
                local: Some("b.md".into()),
                depth,
                dir,
                ..Default::default()
            };
            let (pn, _) = project(&nodes, &edges, &q);
            let mut v: Vec<String> = pn.iter().map(|n| n.id.clone()).collect();
            v.sort();
            v
        };
        assert_eq!(ids(LocalDir::Both, 1), vec!["a", "b", "c"]);
        assert_eq!(ids(LocalDir::Out, 1), vec!["b", "c"]);
        assert_eq!(ids(LocalDir::In, 1), vec!["a", "b"]);
        assert_eq!(ids(LocalDir::Both, 2), vec!["a", "b", "c", "d"]);
        let q = ProjectionQuery {
            local: Some("nope.md".into()),
            ..Default::default()
        };
        let (pn, pe) = project(&nodes, &edges, &q);
        assert!(pn.is_empty() && pe.is_empty());
    }

    #[test]
    fn project_ghosts_orphans_and_q() {
        let mut tagged = spec("t", "docs/topic-one.md", false);
        tagged.tags = vec!["Research".into()];
        let nodes = vec![
            tagged,
            spec("x", "x.md", false),
            spec("o", "orphan.md", false),
            spec("ghost:gone.md", "gone.md", true),
            spec("ghost:lost.md", "lost.md", true),
        ];
        let edges = vec![
            edge("t", "x", "explicit", "link"),
            edge("t", "ghost:gone.md", "explicit", "link"),
        ];
        let q = ProjectionQuery {
            include_ghosts: false,
            include_orphans: false,
            ..Default::default()
        };
        let (pn, pe) = project(&nodes, &edges, &q);
        let ids: Vec<&str> = pn.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["t", "x"],
            "ghostless+orphanless keeps only t,x: {ids:?}"
        );
        assert_eq!(pe.len(), 1);

        let q2 = ProjectionQuery {
            q: Some("research".into()),
            ..Default::default()
        };
        let (pn2, pe2) = project(&nodes, &edges, &q2);
        assert_eq!(pn2.len(), 1);
        assert_eq!(pn2[0].id, "t");
        assert!(pe2.is_empty());
    }

    #[test]
    fn sized_layout_respects_custom_dims() {
        let nodes = vec![
            spec("a", "a.md", false),
            spec("b", "b.md", false),
            spec("c", "c.md", false),
        ];
        let edges = vec![
            edge("a", "b", "explicit", "link"),
            edge("b", "c", "explicit", "link"),
        ];
        let g = build_layered_sized(&nodes, &edges, 1600.0, 500.0);
        assert_eq!(g.nodes.len(), 3);
        for n in &g.nodes {
            assert!(
                n.x >= 0.0 && n.x <= 1600.0 && n.y >= 0.0 && n.y <= 500.0,
                "out of sized stage: {n:?}"
            );
        }
        let span_x = g.nodes.iter().map(|n| n.x).fold(0.0f64, f64::max)
            - g.nodes.iter().map(|n| n.x).fold(f64::INFINITY, f64::min);
        let span_y = g.nodes.iter().map(|n| n.y).fold(0.0f64, f64::max)
            - g.nodes.iter().map(|n| n.y).fold(f64::INFINITY, f64::min);
        assert!(
            span_x > 250.0 && span_y > 150.0,
            "single component should spread over the sized zone: span_x={span_x} span_y={span_y}"
        );
    }

    #[test]
    fn layout3d_is_volumetric_deterministic_and_bounded() {
        let nodes = vec![
            spec("a1", "a1.md", false),
            spec("a2", "a2.md", false),
            spec("a3", "a3.md", false),
            spec("a4", "a4.md", false),
            spec("b1", "b1.md", false),
            spec("b2", "b2.md", false),
            spec("o1", "o1.md", false),
        ];
        let edges = vec![
            edge("a1", "a2", "explicit", "link"),
            edge("a2", "a3", "explicit", "link"),
            edge("a3", "a4", "explicit", "link"),
            edge("a4", "a1", "explicit", "link"),
            edge("a1", "a3", "semantic", "related"),
            edge("b1", "b2", "explicit", "link"),
        ];
        let g1 = build_layered(&nodes, &edges);
        let g2 = build_layered(&nodes, &edges);
        for (x, y) in g1.nodes.iter().zip(g2.nodes.iter()) {
            assert_eq!(
                (x.x3, x.y3, x.z3),
                (y.x3, y.y3, y.z3),
                "3D layout must be deterministic"
            );
            assert!(
                x.x3 >= 0.0 && x.x3 <= W && x.y3 >= 0.0 && x.y3 <= H,
                "3D out of stage: {x:?}"
            );
        }
        let zmin = g1.nodes.iter().map(|n| n.z3).fold(f64::INFINITY, f64::min);
        let zmax = g1
            .nodes
            .iter()
            .map(|n| n.z3)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            zmax - zmin > 80.0,
            "3D layout must be volumetric: z span {}",
            zmax - zmin
        );
        let mut min_d = f64::INFINITY;
        for i in 0..g1.nodes.len() {
            for j in (i + 1)..g1.nodes.len() {
                let d = ((g1.nodes[i].x3 - g1.nodes[j].x3).powi(2)
                    + (g1.nodes[i].y3 - g1.nodes[j].y3).powi(2)
                    + (g1.nodes[i].z3 - g1.nodes[j].z3).powi(2))
                .sqrt();
                min_d = min_d.min(d);
            }
        }
        assert!(min_d > 10.0, "3D nodes collapsed: {min_d}");
    }

    #[test]
    fn project_grace_keeps_only_recent_orphans() {
        let now = chrono::Utc::now();
        let mut fresh = spec("fresh", "fresh.md", false);
        fresh.updated_at = Some(now);
        let mut stale = spec("stale", "stale.md", false);
        stale.updated_at = Some(now - chrono::Duration::minutes(30));
        let nodes = vec![
            fresh,
            stale,
            spec("a", "a.md", false),
            spec("b", "b.md", false),
        ];
        let edges = vec![edge("a", "b", "explicit", "link")];
        let q = ProjectionQuery {
            include_orphans: false,
            grace_minutes: 10,
            ..Default::default()
        };
        let (pn, _) = project(&nodes, &edges, &q);
        let ids: Vec<&str> = pn.iter().map(|n| n.id.as_str()).collect();
        assert!(
            ids.contains(&"fresh"),
            "recent orphan must be kept: {ids:?}"
        );
        assert!(
            !ids.contains(&"stale"),
            "old orphan must be dropped: {ids:?}"
        );
        assert!(
            pn.iter().find(|n| n.id == "fresh").unwrap().grace,
            "kept orphan must be marked grace"
        );
        let q0 = ProjectionQuery {
            include_orphans: false,
            ..Default::default()
        };
        let (pn0, _) = project(&nodes, &edges, &q0);
        assert_eq!(pn0.len(), 2, "only the linked pair survives without grace");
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
